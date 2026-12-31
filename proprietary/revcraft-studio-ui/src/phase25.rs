//! Phase 25: Revit Area Plans (BOMA / IBC Table 1004.5 Life-Safety Egress),
//! Prefabrication / Shop-Drawing Assemblies, Built-In Quantity Takeoff Engine
//! (skill: `revit-quantity-takeoff`), and Live 3-Stage IFC4 ADD2 TC1 Normative
//! Validator (skill: `ifc-core-validation`).

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{AreaSchemeKind, AreaSchemeSpec, AreaSpec, AssemblySpec, OccupancyGroup, RvtWriter};
use serde::{Deserialize, Serialize};

use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other, ft_to_m, is_3d_model_category, require_studio_role,
    workset_for_category,
};

const METERS_PER_FOOT: f64 = 0.3048;
const MAX_AREA_NAME_LEN: usize = 128;
const MAX_AREA_NUMBER_LEN: usize = 32;
const MAX_ASSEMBLY_NAME_LEN: usize = 128;
const MAX_ASSEMBLY_CODE_LEN: usize = 48;
const MAX_ASSEMBLY_MEMBERS: usize = 64;

fn escape_csv_cell(s: &str) -> String {
    let trimmed = s.trim_start();
    let needs_formula_guard = matches!(trimmed.as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'));
    let safe = if needs_formula_guard { format!("'{s}") } else { s.to_string() };
    if safe.contains([',', '"', '\n', '\r']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn format_param_value(v: &revcraft_rvt_writer::ParameterValue) -> String {
    match v {
        revcraft_rvt_writer::ParameterValue::Text(s) => s.trim().to_string(),
        revcraft_rvt_writer::ParameterValue::Integer(i) => i.to_string(),
        revcraft_rvt_writer::ParameterValue::Number(n) => format!("{n:.3}"),
        revcraft_rvt_writer::ParameterValue::LengthMeters(m) => format!("{m:.3} m"),
        revcraft_rvt_writer::ParameterValue::AreaSqMeters(a) => format!("{a:.3} m²"),
        revcraft_rvt_writer::ParameterValue::VolumeCuMeters(vol) => format!("{vol:.3} m³"),
        revcraft_rvt_writer::ParameterValue::YesNo(b) => if *b { "Yes" } else { "No" }.to_string(),
        revcraft_rvt_writer::ParameterValue::ElementRef(id) => format!("#{id}"),
    }
}

fn validate_clean_str(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
    }
    if s.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} exceeds {max_len} bytes")));
    }
    if s.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not contain control characters")));
    }
    Ok(s.to_string())
}

fn next_phase25_id(w: &RvtWriter) -> Result<u32, (StatusCode, String)> {
    w.max_used_id().max(4000).checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))
}

fn parse_area_scheme_kind(raw: Option<&str>) -> Result<AreaSchemeKind, (StatusCode, String)> {
    match raw.unwrap_or("rentable_boma").trim().to_ascii_lowercase().as_str() {
        "gross_building" | "gross" => Ok(AreaSchemeKind::GrossBuilding),
        "rentable_boma" | "rentable" | "boma" => Ok(AreaSchemeKind::RentableBoma),
        "usable" => Ok(AreaSchemeKind::Usable),
        "custom" => Ok(AreaSchemeKind::Custom),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!("invalid scheme_kind '{other}'; expected gross_building, rentable_boma, usable, or custom"),
        )),
    }
}

fn area_scheme_kind_str(kind: AreaSchemeKind) -> &'static str {
    match kind {
        AreaSchemeKind::GrossBuilding => "gross_building",
        AreaSchemeKind::RentableBoma => "rentable_boma",
        AreaSchemeKind::Usable => "usable",
        AreaSchemeKind::Custom => "custom",
    }
}

fn parse_occupancy_group(raw: &str) -> Result<OccupancyGroup, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "business" | "b" => Ok(OccupancyGroup::Business),
        "assembly_concentrated" | "a_concentrated" => Ok(OccupancyGroup::AssemblyConcentrated),
        "assembly_unconcentrated" | "a_unconcentrated" => Ok(OccupancyGroup::AssemblyUnconcentrated),
        "mercantile" | "m" => Ok(OccupancyGroup::Mercantile),
        "residential" | "r" => Ok(OccupancyGroup::Residential),
        "educational" | "e" => Ok(OccupancyGroup::Educational),
        "storage" | "s" => Ok(OccupancyGroup::Storage),
        "industrial" | "f" => Ok(OccupancyGroup::Industrial),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "invalid occupancy '{other}'; expected business, assembly_concentrated, assembly_unconcentrated, mercantile, residential, educational, storage, or industrial"
            ),
        )),
    }
}

fn occupancy_group_str(occ: OccupancyGroup) -> &'static str {
    match occ {
        OccupancyGroup::Business => "business",
        OccupancyGroup::AssemblyConcentrated => "assembly_concentrated",
        OccupancyGroup::AssemblyUnconcentrated => "assembly_unconcentrated",
        OccupancyGroup::Mercantile => "mercantile",
        OccupancyGroup::Residential => "residential",
        OccupancyGroup::Educational => "educational",
        OccupancyGroup::Storage => "storage",
        OccupancyGroup::Industrial => "industrial",
    }
}

/// IBC Table 1006.3.2 minimum exits required for a given occupant load.
pub(crate) fn ibc_min_exits_required(occupant_load: u32) -> u32 {
    match occupant_load {
        0..=49 => 1,
        50..=500 => 2,
        501..=1000 => 3,
        _ => 4,
    }
}

pub(crate) fn compute_area_egress(area: &AreaSpec) -> (f64, f64, u32, u32) {
    let net_area = area.net_area_m2();
    let lf = area.custom_load_factor_m2_per_person.unwrap_or_else(|| area.occupancy.default_load_factor_m2_per_person());
    let occ = if lf > 0.0 && net_area.is_finite() { (net_area / lf).ceil().max(1.0) as u32 } else { 1 };
    let exits = ibc_min_exits_required(occ);
    (net_area, lf, occ, exits)
}

// ============================================================================
// 1. Area Plans, BOMA Area Schemes & IBC Table 1004.5 Life-Safety Egress
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAreaPlanRequest {
    pub scheme_id: Option<u32>,
    pub scheme_name: Option<String>,
    pub scheme_kind: Option<String>,
    pub scheme_description: Option<String>,
    pub level_id: u32,
    pub name: String,
    pub number: String,
    pub occupancy: String,
    pub custom_load_factor_m2_per_person: Option<f64>,
    pub boundary_m: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AreaSchemeDto {
    pub id: u32,
    pub name: String,
    pub kind: String,
    pub description: String,
    pub area_count: usize,
    pub total_net_area_m2: f64,
    pub total_occupant_load: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct AreaPlanDto {
    pub id: u32,
    pub scheme_id: u32,
    pub scheme_name: String,
    pub level_id: u32,
    pub level_name: String,
    pub number: String,
    pub name: String,
    pub occupancy: String,
    pub occupancy_label: String,
    pub load_factor_m2_per_person: f64,
    pub net_area_m2: f64,
    pub occupant_load: u32,
    pub min_exits_required: u32,
    pub elevation_m: f64,
    pub vertex_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateAreaPlanResponse {
    pub area_id: u32,
    pub scheme_id: u32,
    pub scheme_name: String,
    pub level_id: u32,
    pub name: String,
    pub number: String,
    pub occupancy: String,
    pub net_area_m2: f64,
    pub load_factor_m2_per_person: f64,
    pub occupant_load: u32,
    pub min_exits_required: u32,
    pub scheme_count: usize,
    pub area_count: usize,
    pub undo_depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AreaScheduleResponse {
    pub scheme_count: usize,
    pub area_count: usize,
    pub total_net_area_m2: f64,
    pub total_occupant_load: u32,
    pub schemes: Vec<AreaSchemeDto>,
    pub areas: Vec<AreaPlanDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaQuery {
    pub scheme_id: Option<u32>,
    pub format: Option<String>,
}

pub(crate) async fn create_studio_area_plan(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAreaPlanRequest>,
) -> Result<(StatusCode, Json<CreateAreaPlanResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_area_plan_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_area_plan_inner(
    state: &StudioState,
    actor: &str,
    req: CreateAreaPlanRequest,
) -> Result<CreateAreaPlanResponse, (StatusCode, String)> {
    let name = validate_clean_str("name", &req.name, MAX_AREA_NAME_LEN)?;
    let number = validate_clean_str("number", &req.number, MAX_AREA_NUMBER_LEN)?;
    let occupancy = parse_occupancy_group(&req.occupancy)?;
    let scheme_kind = parse_area_scheme_kind(req.scheme_kind.as_deref())?;
    let scheme_desc = match req.scheme_description {
        Some(ref s) if !s.trim().is_empty() => validate_clean_str("scheme_description", s, 256)?,
        _ => String::new(),
    };

    if let Some(lf) = req.custom_load_factor_m2_per_person
        && (!lf.is_finite() || lf <= 0.0)
    {
        return Err((StatusCode::BAD_REQUEST, "custom_load_factor_m2_per_person must be finite and > 0".to_string()));
    }
    if req.boundary_m.len() < 3 || req.boundary_m.len() > 64 {
        return Err((StatusCode::BAD_REQUEST, "boundary_m must contain between 3 and 64 [x, y] vertices".to_string()));
    }

    // Check Architecture workset lease BEFORE acquiring write locks.
    ensure_workset_not_locked_by_other(state, actor, "Architecture")?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let level = w
        .levels
        .iter()
        .find(|l| l.id == req.level_id)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("level_id {} does not exist", req.level_id)))?;
    let elevation_m = level.elevation_feet * METERS_PER_FOOT;

    let (resolved_scheme_id, resolved_scheme_name, new_scheme_spec) = if let Some(sid) = req.scheme_id {
        let existing = w
            .area_schemes
            .iter()
            .find(|s| s.id == sid)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("scheme_id {sid} does not exist")))?;
        (existing.id, existing.name.clone(), None)
    } else {
        let sname_raw = req.scheme_name.as_deref().ok_or_else(|| {
            (StatusCode::BAD_REQUEST, "provide either an existing scheme_id or a scheme_name to create/reuse".to_string())
        })?;
        let sname = validate_clean_str("scheme_name", sname_raw, MAX_AREA_NAME_LEN)?;
        if let Some(existing) = w.area_schemes.iter().find(|s| s.name.eq_ignore_ascii_case(&sname)) {
            (existing.id, existing.name.clone(), None)
        } else {
            let sid = next_phase25_id(&w)?;
            let sspec = AreaSchemeSpec { id: sid, name: sname.clone(), kind: scheme_kind, description: scheme_desc };
            sspec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid area scheme: {e}")))?;
            (sid, sname, Some(sspec))
        }
    };

    if w.areas.iter().any(|a| a.scheme_id == resolved_scheme_id && a.number.eq_ignore_ascii_case(&number)) {
        return Err((StatusCode::CONFLICT, format!("area number '{number}' already exists in area scheme {resolved_scheme_id}")));
    }

    let base_next = next_phase25_id(&w)?;
    let area_id = if new_scheme_spec.is_some() {
        base_next.checked_add(1).ok_or_else(|| (StatusCode::CONFLICT, "element ID space exhausted".to_string()))?
    } else {
        base_next
    };

    let area_spec = AreaSpec {
        id: area_id,
        scheme_id: resolved_scheme_id,
        level_id: req.level_id,
        name: name.clone(),
        number: number.clone(),
        occupancy,
        custom_load_factor_m2_per_person: req.custom_load_factor_m2_per_person,
        boundary_m: req.boundary_m,
        elevation_m,
        partition_id: None,
    };
    area_spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid area plan: {e}")))?;

    let (net_area_m2, load_factor_m2_per_person, occupant_load, min_exits_required) = compute_area_egress(&area_spec);

    if let Some(ref sspec) = new_scheme_spec {
        w.add_area_scheme(sspec.clone());
    }
    w.add_area(area_spec.clone());
    hist.push_undo(StudioCommand::AreaCreated { scheme_spec: new_scheme_spec, area_spec });

    let scheme_count = w.area_schemes.len();
    let area_count = w.areas.len();
    let undo_depth = hist.undo_stack.len();
    drop(hist);
    drop(w);

    state.emit_studio_event("area_plan_created", actor, Some(area_id), None);

    Ok(CreateAreaPlanResponse {
        area_id,
        scheme_id: resolved_scheme_id,
        scheme_name: resolved_scheme_name,
        level_id: req.level_id,
        name,
        number,
        occupancy: occupancy_group_str(occupancy).to_string(),
        net_area_m2,
        load_factor_m2_per_person,
        occupant_load,
        min_exits_required,
        scheme_count,
        area_count,
        undo_depth,
    })
}

pub(crate) async fn get_studio_areas(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<AreaQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_areas_inner(&state, q.scheme_id)?;
    match q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase().as_str() {
        "json" => Ok(Json(resp).into_response()),
        "csv" => {
            let mut out = String::from(
                "AreaId,SchemeId,SchemeName,Level,Number,Name,Occupancy,NetArea_m2,LoadFactor_m2_per_person,OccupantLoad,MinExits\n",
            );
            for a in &resp.areas {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{:.2},{:.2},{},{}\n",
                    a.id,
                    a.scheme_id,
                    escape_csv_cell(&a.scheme_name),
                    escape_csv_cell(&a.level_name),
                    escape_csv_cell(&a.number),
                    escape_csv_cell(&a.name),
                    escape_csv_cell(&a.occupancy_label),
                    a.net_area_m2,
                    a.load_factor_m2_per_person,
                    a.occupant_load,
                    a.min_exits_required
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], out).into_response())
        }
        "md" | "markdown" => {
            let mut out = format!(
                "### Revit Area Plans & IBC Egress Schedule\n\n- **Schemes**: {}\n- **Areas**: {}\n- **Total Net Area**: {:.2} m²\n- **Total Occupant Load**: {}\n\n| Number | Name | Scheme | Level | Occupancy | Net Area (m²) | Occupants | Min Exits |\n| --- | --- | --- | --- | --- | ---: | ---: | ---: |\n",
                resp.scheme_count, resp.area_count, resp.total_net_area_m2, resp.total_occupant_load
            );
            for a in &resp.areas {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {:.2} | {} | {} |\n",
                    escape_md_cell(&a.number),
                    escape_md_cell(&a.name),
                    escape_md_cell(&a.scheme_name),
                    escape_md_cell(&a.level_name),
                    escape_md_cell(&a.occupancy_label),
                    a.net_area_m2,
                    a.occupant_load,
                    a.min_exits_required
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], out).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid format '{other}'; expected json, csv, or md"))),
    }
}

pub(crate) fn get_studio_areas_inner(state: &StudioState, scheme_id: Option<u32>) -> Result<AreaScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    if let Some(sid) = scheme_id
        && !w.area_schemes.iter().any(|s| s.id == sid)
    {
        return Err((StatusCode::NOT_FOUND, format!("area scheme {sid} not found")));
    }

    let scheme_names: BTreeMap<u32, String> = w.area_schemes.iter().map(|s| (s.id, s.name.clone())).collect();
    let level_names: BTreeMap<u32, String> = w.levels.iter().map(|l| (l.id, l.name.clone())).collect();

    let mut areas = Vec::new();
    let mut total_net_area_m2 = 0.0;
    let mut total_occupant_load = 0u32;

    for a in &w.areas {
        if let Some(sid) = scheme_id
            && a.scheme_id != sid
        {
            continue;
        }
        let (net_area_m2, lf, occ, exits) = compute_area_egress(a);
        total_net_area_m2 += net_area_m2;
        total_occupant_load = total_occupant_load.saturating_add(occ);
        areas.push(AreaPlanDto {
            id: a.id,
            scheme_id: a.scheme_id,
            scheme_name: scheme_names.get(&a.scheme_id).cloned().unwrap_or_else(|| format!("Scheme {}", a.scheme_id)),
            level_id: a.level_id,
            level_name: level_names.get(&a.level_id).cloned().unwrap_or_else(|| format!("Level {}", a.level_id)),
            number: a.number.clone(),
            name: a.name.clone(),
            occupancy: occupancy_group_str(a.occupancy).to_string(),
            occupancy_label: a.occupancy.label().to_string(),
            load_factor_m2_per_person: lf,
            net_area_m2,
            occupant_load: occ,
            min_exits_required: exits,
            elevation_m: a.elevation_m,
            vertex_count: a.boundary_m.len(),
        });
    }

    let schemes: Vec<AreaSchemeDto> = w
        .area_schemes
        .iter()
        .filter(|s| scheme_id.is_none_or(|sid| s.id == sid))
        .map(|s| {
            let matching: Vec<&AreaPlanDto> = areas.iter().filter(|a| a.scheme_id == s.id).collect();
            let s_area: f64 = matching.iter().map(|a| a.net_area_m2).sum();
            let s_occ: u32 = matching.iter().fold(0u32, |acc, a| acc.saturating_add(a.occupant_load));
            AreaSchemeDto {
                id: s.id,
                name: s.name.clone(),
                kind: area_scheme_kind_str(s.kind).to_string(),
                description: s.description.clone(),
                area_count: matching.len(),
                total_net_area_m2: s_area,
                total_occupant_load: s_occ,
            }
        })
        .collect();

    Ok(AreaScheduleResponse {
        scheme_count: schemes.len(),
        area_count: areas.len(),
        total_net_area_m2,
        total_occupant_load,
        schemes,
        areas,
    })
}

// ============================================================================
// 2. Revit Prefabrication / Shop-Drawing Assemblies
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAssemblyRequest {
    pub name: String,
    pub assembly_code: String,
    pub member_element_ids: Vec<u32>,
    pub estimated_mass_kg: f64,
    pub origin_m: Option<[f64; 3]>,
    pub sheet_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssemblyDto {
    pub id: u32,
    pub name: String,
    pub assembly_code: String,
    pub member_element_ids: Vec<u32>,
    pub member_count: usize,
    pub origin_m: [f64; 3],
    pub estimated_mass_kg: f64,
    pub sheet_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateAssemblyResponse {
    pub assembly_id: u32,
    pub name: String,
    pub assembly_code: String,
    pub member_element_ids: Vec<u32>,
    pub member_count: usize,
    pub origin_m: [f64; 3],
    pub estimated_mass_kg: f64,
    pub sheet_id: Option<u32>,
    pub assembly_count: usize,
    pub undo_depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssemblyScheduleResponse {
    pub assembly_count: usize,
    pub total_members: usize,
    pub total_estimated_mass_kg: f64,
    pub assemblies: Vec<AssemblyDto>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormatQuery {
    pub format: Option<String>,
}

pub(crate) async fn create_studio_assembly(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateAssemblyRequest>,
) -> Result<(StatusCode, Json<CreateAssemblyResponse>), (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let resp = create_studio_assembly_inner(&state, &principal.user, req)?;
    Ok((StatusCode::CREATED, Json(resp)))
}

pub(crate) fn create_studio_assembly_inner(
    state: &StudioState,
    actor: &str,
    req: CreateAssemblyRequest,
) -> Result<CreateAssemblyResponse, (StatusCode, String)> {
    let name = validate_clean_str("name", &req.name, MAX_ASSEMBLY_NAME_LEN)?;
    let assembly_code = validate_clean_str("assembly_code", &req.assembly_code, MAX_ASSEMBLY_CODE_LEN)?;
    if req.member_element_ids.is_empty() || req.member_element_ids.len() > MAX_ASSEMBLY_MEMBERS {
        return Err((StatusCode::BAD_REQUEST, format!("member_element_ids must contain 1..={MAX_ASSEMBLY_MEMBERS} element IDs")));
    }
    if !req.estimated_mass_kg.is_finite() || req.estimated_mass_kg < 0.0 {
        return Err((StatusCode::BAD_REQUEST, "estimated_mass_kg must be finite and >= 0".to_string()));
    }
    if let Some(o) = req.origin_m
        && o.iter().any(|v| !v.is_finite())
    {
        return Err((StatusCode::BAD_REQUEST, "origin_m coordinates must be finite".to_string()));
    }
    let mut seen_members = BTreeSet::new();
    for &mid in &req.member_element_ids {
        if !seen_members.insert(mid) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate member_element_id {mid}")));
        }
    }

    // Phase 1: Resolve required worksets under a short read lock (no write lock held).
    let checked_ws: BTreeSet<&'static str> = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut ws = BTreeSet::new();
        ws.insert("Architecture");
        for &mid in &req.member_element_ids {
            let elem = w
                .elements
                .iter()
                .find(|e| e.id == mid && e.placed)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("member_element_id {mid} does not exist or is not placed")))?;
            ws.insert(workset_for_category(elem.category));
        }
        ws
    };

    // Phase 2: Enforce workset leases outside write locks.
    for ws in &checked_ws {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    // Phase 3: Acquire write locks, re-verify member set & worksets, and mutate atomically.
    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;

    let mut actual_ws = BTreeSet::new();
    actual_ws.insert("Architecture");
    let mut cx = 0.0;
    let mut cy = 0.0;
    let mut cz = 0.0;
    for &mid in &req.member_element_ids {
        let elem = w
            .elements
            .iter()
            .find(|e| e.id == mid && e.placed)
            .ok_or_else(|| (StatusCode::CONFLICT, format!("member_element_id {mid} changed concurrently")))?;
        actual_ws.insert(workset_for_category(elem.category));
        cx += ft_to_m(0.5 * (elem.bbox.min[0] + elem.bbox.max[0]));
        cy += ft_to_m(0.5 * (elem.bbox.min[1] + elem.bbox.max[1]));
        cz += ft_to_m(0.5 * (elem.bbox.min[2] + elem.bbox.max[2]));
    }
    if !actual_ws.is_subset(&checked_ws) {
        return Err((StatusCode::CONFLICT, "assembly member worksets changed concurrently; retry".to_string()));
    }

    if let Some(sid) = req.sheet_id
        && !w.sheets.iter().any(|s| s.id == sid)
    {
        return Err((StatusCode::BAD_REQUEST, format!("sheet_id {sid} does not exist")));
    }

    if w.assemblies.iter().any(|a| a.assembly_code.eq_ignore_ascii_case(&assembly_code)) {
        return Err((StatusCode::CONFLICT, format!("assembly_code '{assembly_code}' already exists")));
    }

    let n = req.member_element_ids.len() as f64;
    let origin_m = req.origin_m.unwrap_or([cx / n, cy / n, cz / n]);
    let assembly_id = next_phase25_id(&w)?;

    let spec = AssemblySpec {
        id: assembly_id,
        name: name.clone(),
        assembly_code: assembly_code.clone(),
        member_ids: req.member_element_ids.clone(),
        origin_m,
        estimated_mass_kg: req.estimated_mass_kg,
        sheet_id: req.sheet_id,
        partition_id: None,
    };
    spec.validate().map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid assembly: {e}")))?;

    w.add_assembly(spec.clone());
    let worksets: Vec<&'static str> = actual_ws.into_iter().collect();
    hist.push_undo(StudioCommand::AssemblyCreated { spec, worksets });

    let assembly_count = w.assemblies.len();
    let undo_depth = hist.undo_stack.len();
    drop(hist);
    drop(w);

    state.emit_studio_event("assembly_created", actor, Some(assembly_id), None);

    Ok(CreateAssemblyResponse {
        assembly_id,
        name,
        assembly_code,
        member_count: req.member_element_ids.len(),
        member_element_ids: req.member_element_ids,
        origin_m,
        estimated_mass_kg: req.estimated_mass_kg,
        sheet_id: req.sheet_id,
        assembly_count,
        undo_depth,
    })
}

pub(crate) async fn get_studio_assemblies(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<FormatQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_assemblies_inner(&state)?;
    match q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase().as_str() {
        "json" => Ok(Json(resp).into_response()),
        "csv" => {
            let mut out = String::from("AssemblyId,Code,Name,MemberCount,EstimatedMass_kg,SheetId\n");
            for a in &resp.assemblies {
                out.push_str(&format!(
                    "{},{},{},{},{:.2},{}\n",
                    a.id,
                    escape_csv_cell(&a.assembly_code),
                    escape_csv_cell(&a.name),
                    a.member_count,
                    a.estimated_mass_kg,
                    a.sheet_id.map_or_else(String::new, |s| s.to_string())
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], out).into_response())
        }
        "md" | "markdown" => {
            let mut out = format!(
                "### Revit Prefabrication Assemblies Schedule\n\n- **Assemblies**: {}\n- **Total Members**: {}\n- **Total Estimated Mass**: {:.2} kg\n\n| Code | Name | Members | Mass (kg) | Sheet ID |\n| --- | --- | ---: | ---: | ---: |\n",
                resp.assembly_count, resp.total_members, resp.total_estimated_mass_kg
            );
            for a in &resp.assemblies {
                out.push_str(&format!(
                    "| {} | {} | {} | {:.2} | {} |\n",
                    escape_md_cell(&a.assembly_code),
                    escape_md_cell(&a.name),
                    a.member_count,
                    a.estimated_mass_kg,
                    a.sheet_id.map_or_else(|| "—".to_string(), |s| s.to_string())
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], out).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid format '{other}'; expected json, csv, or md"))),
    }
}

pub(crate) fn get_studio_assemblies_inner(state: &StudioState) -> Result<AssemblyScheduleResponse, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut total_members = 0usize;
    let mut total_estimated_mass_kg = 0.0;
    let assemblies: Vec<AssemblyDto> = w
        .assemblies
        .iter()
        .map(|a| {
            total_members = total_members.saturating_add(a.member_ids.len());
            total_estimated_mass_kg += a.estimated_mass_kg;
            AssemblyDto {
                id: a.id,
                name: a.name.clone(),
                assembly_code: a.assembly_code.clone(),
                member_count: a.member_ids.len(),
                member_element_ids: a.member_ids.clone(),
                origin_m: a.origin_m,
                estimated_mass_kg: a.estimated_mass_kg,
                sheet_id: a.sheet_id,
            }
        })
        .collect();

    Ok(AssemblyScheduleResponse { assembly_count: assemblies.len(), total_members, total_estimated_mass_kg, assemblies })
}

// ============================================================================
// 3. Built-In Quantity Takeoff Engine (skill: revit-quantity-takeoff)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuantityTakeoffQuery {
    pub group_by: Option<String>,
    pub category: Option<String>,
    pub format: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TakeoffExclusions {
    pub unplaced: usize,
    pub non_model: usize,
    pub demolished: usize,
    pub non_primary_design_options: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuantityTakeoffGroup {
    pub group_key: String,
    pub element_count: usize,
    pub total_length_m: f64,
    pub total_area_m2: f64,
    pub total_volume_m3: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuantityTakeoffResponse {
    pub group_by: String,
    pub category_filter: Option<String>,
    pub total_counted_elements: usize,
    pub total_length_m: f64,
    pub total_area_m2: f64,
    pub total_volume_m3: f64,
    pub linked_models_count: usize,
    pub excluded: TakeoffExclusions,
    pub groups: Vec<QuantityTakeoffGroup>,
}

pub(crate) async fn get_studio_quantity_takeoff(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<QuantityTakeoffQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_quantity_takeoff_inner(&state, q.group_by.as_deref(), q.category.as_deref())?;
    match q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase().as_str() {
        "json" => Ok(Json(resp).into_response()),
        "csv" => {
            let mut out = String::from("Group,Count,Length_m,Area_m2,Volume_m3\n");
            for g in &resp.groups {
                out.push_str(&format!(
                    "{},{},{:.3},{:.3},{:.3}\n",
                    escape_csv_cell(&g.group_key),
                    g.element_count,
                    g.total_length_m,
                    g.total_area_m2,
                    g.total_volume_m3
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], out).into_response())
        }
        "md" | "markdown" => {
            let mut out = format!(
                "### Revit Quantity Takeoff (grouped by {})\n\n- **Counted Elements**: {}\n- **Total Length**: {:.2} m\n- **Total Area**: {:.2} m²\n- **Total Volume**: {:.2} m³\n- **Linked Models (excluded from host QTO)**: {}\n- **Excluded**: unplaced={}, non-model={}, demolished={}, non-primary design options={}\n\n| Group | Count | Length (m) | Area (m²) | Volume (m³) |\n| --- | ---: | ---: | ---: | ---: |\n",
                resp.group_by,
                resp.total_counted_elements,
                resp.total_length_m,
                resp.total_area_m2,
                resp.total_volume_m3,
                resp.linked_models_count,
                resp.excluded.unplaced,
                resp.excluded.non_model,
                resp.excluded.demolished,
                resp.excluded.non_primary_design_options
            );
            for g in &resp.groups {
                out.push_str(&format!(
                    "| {} | {} | {:.2} | {:.2} | {:.2} |\n",
                    escape_md_cell(&g.group_key),
                    g.element_count,
                    g.total_length_m,
                    g.total_area_m2,
                    g.total_volume_m3
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], out).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid format '{other}'; expected json, csv, or md"))),
    }
}

pub(crate) fn get_studio_quantity_takeoff_inner(
    state: &StudioState,
    group_by_raw: Option<&str>,
    category_filter_raw: Option<&str>,
) -> Result<QuantityTakeoffResponse, (StatusCode, String)> {
    let group_by = match group_by_raw.unwrap_or("category").trim().to_ascii_lowercase().as_str() {
        "category" => "category",
        "level" => "level",
        "type" => "type",
        "material" => "material",
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("invalid group_by '{other}'; expected category, level, type, or material")));
        }
    };
    let category_filter = category_filter_raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let demolished_ids: BTreeSet<u32> =
        w.element_phases.iter().filter(|ep| ep.demolished_phase_id.is_some()).map(|ep| ep.element_id).collect();
    let non_primary_opt_ids: BTreeSet<u32> = w.design_options.iter().filter(|o| !o.is_primary).map(|o| o.id).collect();
    let non_primary_elem_ids: BTreeSet<u32> =
        w.element_design_options.iter().filter(|a| non_primary_opt_ids.contains(&a.design_option_id)).map(|a| a.element_id).collect();

    let mut elem_materials: BTreeMap<u32, String> = BTreeMap::new();
    for p in &w.parameters {
        if p.name.eq_ignore_ascii_case("Structural Material") {
            let formatted = format_param_value(&p.value);
            if !formatted.is_empty() {
                elem_materials.entry(p.element_id).or_insert(formatted);
            }
        }
    }
    for p in &w.parameters {
        if p.name.eq_ignore_ascii_case("Material") {
            let formatted = format_param_value(&p.value);
            if !formatted.is_empty() {
                elem_materials.insert(p.element_id, formatted);
            }
        }
    }

    let mut excluded = TakeoffExclusions::default();
    let mut agg: BTreeMap<String, (usize, f64, f64, f64)> = BTreeMap::new();
    let mut total_counted_elements = 0usize;
    let mut total_length_m = 0.0;
    let mut total_area_m2 = 0.0;
    let mut total_volume_m3 = 0.0;

    for e in &w.elements {
        if !e.placed {
            excluded.unplaced += 1;
            continue;
        }
        if !is_3d_model_category(e.category) {
            excluded.non_model += 1;
            continue;
        }
        if demolished_ids.contains(&e.id) {
            excluded.demolished += 1;
            continue;
        }
        if non_primary_elem_ids.contains(&e.id) {
            excluded.non_primary_design_options += 1;
            continue;
        }

        let cat_name = format!("{:?}", e.category);
        if let Some(ref cf) = category_filter
            && !cat_name.eq_ignore_ascii_case(cf)
        {
            continue;
        }

        let dx = ft_to_m((e.bbox.max[0] - e.bbox.min[0]).abs());
        let dy = ft_to_m((e.bbox.max[1] - e.bbox.min[1]).abs());
        let dz = ft_to_m((e.bbox.max[2] - e.bbox.min[2]).abs());
        let len_m = dx.max(dy);
        let area_m2 = match e.category {
            revcraft_rvt_writer::CategoryId::Wall | revcraft_rvt_writer::CategoryId::Door | revcraft_rvt_writer::CategoryId::Window => {
                dx.max(dy) * dz
            }
            _ => dx * dy,
        };
        let vol_m3 = dx * dy * dz;

        let key = match group_by {
            "category" => cat_name,
            "level" => {
                cat.element_meta.get(&e.id).map(|m| m.level_name.trim()).filter(|s| !s.is_empty()).unwrap_or("Unassigned").to_string()
            }
            "type" => cat
                .element_meta
                .get(&e.id)
                .and_then(|m| m.type_id)
                .and_then(|tid| cat.families.get(&tid))
                .map(|f| f.name.clone())
                .unwrap_or_else(|| format!("Default {cat_name}")),
            "material" => elem_materials.get(&e.id).cloned().unwrap_or_else(|| "By Category".to_string()),
            _ => cat_name,
        };

        let entry = agg.entry(key).or_insert((0, 0.0, 0.0, 0.0));
        entry.0 += 1;
        entry.1 += len_m;
        entry.2 += area_m2;
        entry.3 += vol_m3;

        total_counted_elements += 1;
        total_length_m += len_m;
        total_area_m2 += area_m2;
        total_volume_m3 += vol_m3;
    }

    let groups: Vec<QuantityTakeoffGroup> = agg
        .into_iter()
        .map(|(group_key, (element_count, total_length_m, total_area_m2, total_volume_m3))| QuantityTakeoffGroup {
            group_key,
            element_count,
            total_length_m,
            total_area_m2,
            total_volume_m3,
        })
        .collect();

    Ok(QuantityTakeoffResponse {
        group_by: group_by.to_string(),
        category_filter,
        total_counted_elements,
        total_length_m,
        total_area_m2,
        total_volume_m3,
        linked_models_count: w.rvt_links.len(),
        excluded,
        groups,
    })
}

// ============================================================================
// 4. Live 3-Stage IFC4 ADD2 TC1 Normative Validator (skill: ifc-core-validation)
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct Ifc4StageReport {
    pub stage: u8,
    pub name: String,
    pub passed: bool,
    pub checks_run: usize,
    pub error_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ifc4ValidationResponse {
    pub schema: String,
    pub valid: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub entity_count: usize,
    pub byte_size: usize,
    pub stages: Vec<Ifc4StageReport>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Extract `#<digits>` entity references outside single-quoted STEP string literals.
fn extract_step_refs(rhs: &str) -> Vec<u64> {
    let mut refs = Vec::new();
    let bytes = rhs.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && b == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(n) = rhs[start..end].parse::<u64>()
            {
                refs.push(n);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    refs
}

/// Returns true if `rhs` contains a standalone non-finite floating-point token
/// (`NaN`, `inf`, `INF`, `Infinity`) outside single-quoted STEP string literals.
fn has_non_finite_step_token(rhs: &str) -> bool {
    let bytes = rhs.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && b.is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let tok = &rhs[start..i];
            if tok.eq_ignore_ascii_case("nan") || tok.eq_ignore_ascii_case("inf") || tok.eq_ignore_ascii_case("infinity") {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

pub(crate) fn validate_ifc4_step_text(ifc: &str) -> Ifc4ValidationResponse {
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // Stage 1: STEP Physical File Syntax (ISO 10303-21)
    let mut s1_err = 0usize;
    let trimmed = ifc.trim();
    if !trimmed.starts_with("ISO-10303-21;") {
        errors.push("Stage 1 [ISO-10303-21]: missing opening ISO-10303-21; header".to_string());
        s1_err += 1;
    }
    if !trimmed.ends_with("END-ISO-10303-21;") {
        errors.push("Stage 1 [ISO-10303-21]: missing closing END-ISO-10303-21; footer".to_string());
        s1_err += 1;
    }
    if !ifc.contains("HEADER;") || !ifc.contains("DATA;") || !ifc.contains("ENDSEC;") {
        errors.push("Stage 1 [ISO-10303-21]: missing required HEADER;/DATA;/ENDSEC; sections".to_string());
        s1_err += 1;
    }
    if !ifc.contains("FILE_SCHEMA(('IFC4'))") {
        errors.push("Stage 1 [ISO-10303-21]: FILE_SCHEMA is not IFC4".to_string());
        s1_err += 1;
    }

    let mut entities: BTreeMap<u64, (&str, &str)> = BTreeMap::new();
    let mut in_data = false;
    for (line_no, raw_line) in ifc.lines().enumerate() {
        let line = raw_line.trim();
        if line == "DATA;" {
            in_data = true;
            continue;
        }
        if in_data && line == "ENDSEC;" {
            in_data = false;
            continue;
        }
        if !in_data || line.is_empty() || !line.starts_with('#') {
            continue;
        }
        if !line.ends_with(';') {
            errors.push(format!("Stage 1 [line {}]: entity line missing trailing ';'", line_no + 1));
            s1_err += 1;
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            errors.push(format!("Stage 1 [line {}]: malformed entity assignment", line_no + 1));
            s1_err += 1;
            continue;
        };
        let Ok(id) = lhs[1..].trim().parse::<u64>() else {
            errors.push(format!("Stage 1 [line {}]: invalid STEP entity id '{lhs}'", line_no + 1));
            s1_err += 1;
            continue;
        };
        if has_non_finite_step_token(rhs) {
            errors.push(format!("Stage 1 [#{id}]: non-finite floating-point literal in STEP output"));
            s1_err += 1;
        }
        let etype = rhs.split('(').next().unwrap_or("").trim();
        if entities.insert(id, (etype, rhs)).is_some() {
            errors.push(format!("Stage 1 [#{id}]: duplicate STEP entity ID"));
            s1_err += 1;
        }
    }

    // Stage 2: IFC4 Schema & Referential Integrity
    let mut s2_err = 0usize;
    let mut dangling_count = 0usize;
    for (&id, &(_etype, rhs)) in &entities {
        for r in extract_step_refs(rhs) {
            if !entities.contains_key(&r) {
                dangling_count += 1;
                if dangling_count <= 8 {
                    errors.push(format!("Stage 2 [#{id}]: dangling STEP reference #{r}"));
                }
                s2_err += 1;
            }
        }
    }
    if entities.is_empty() {
        errors.push("Stage 2: DATA section contains zero IFC4 entities".to_string());
        s2_err += 1;
    }

    // Stage 3: Normative Rules (PJS, SPS, WR31, PSE)
    let mut s3_err = 0usize;
    let project_ids: Vec<u64> = entities.iter().filter(|(_, (t, _))| *t == "IFCPROJECT").map(|(&id, _)| id).collect();
    if project_ids.len() != 1 {
        errors.push(format!("Stage 3 [PJS]: expected exactly 1 IFCPROJECT, found {}", project_ids.len()));
        s3_err += 1;
    }
    let has_units = entities.values().any(|(t, _)| *t == "IFCUNITASSIGNMENT");
    if !has_units {
        errors.push("Stage 3 [PJS]: missing IFCUNITASSIGNMENT".to_string());
        s3_err += 1;
    }

    let has_site = entities.values().any(|(t, _)| *t == "IFCSITE");
    let has_building = entities.values().any(|(t, _)| *t == "IFCBUILDING");
    let has_aggregates = entities.values().any(|(t, _)| *t == "IFCRELAGGREGATES");
    if !(has_site && has_building && has_aggregates) {
        errors.push("Stage 3 [SPS]: incomplete spatial hierarchy (IFCSITE / IFCBUILDING / IFCRELAGGREGATES)".to_string());
        s3_err += 1;
    }

    // WR31: each physical product in at most 1 IFCRELCONTAINEDINSPATIALSTRUCTURE, never IFCSPACE or IFCOPENINGELEMENT.
    // Parse top-level attributes (4=RelatedElements list, 5=RelatingStructure) so non-$ OwnerHistory (attr 1) is never misread.
    let space_ids: BTreeSet<u64> = entities.iter().filter(|(_, (t, _))| *t == "IFCSPACE").map(|(&id, _)| id).collect();
    let opening_ids: BTreeSet<u64> = entities.iter().filter(|(_, (t, _))| *t == "IFCOPENINGELEMENT").map(|(&id, _)| id).collect();
    let mut contained_once: BTreeSet<u64> = BTreeSet::new();
    for (&rel_id, &(etype, rhs)) in &entities {
        if etype != "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            continue;
        }
        let Some(args) = crate::phase127::split_step_top_level_args(rhs) else {
            continue;
        };
        if let (Some(related_arg), Some(struct_arg)) = (args.get(4), args.get(5))
            && crate::phase127::parse_single_step_ref(struct_arg).is_some()
        {
            for elem_ref in crate::phase127::extract_step_refs_quote_comment_aware(related_arg) {
                if space_ids.contains(&elem_ref) {
                    errors.push(format!("Stage 3 [WR31]: IFCSPACE #{elem_ref} placed in IFCRELCONTAINEDINSPATIALSTRUCTURE #{rel_id}"));
                    s3_err += 1;
                }
                if opening_ids.contains(&elem_ref) {
                    errors.push(format!(
                        "Stage 3 [WR31]: IFCOPENINGELEMENT #{elem_ref} placed in IFCRELCONTAINEDINSPATIALSTRUCTURE #{rel_id}"
                    ));
                    s3_err += 1;
                }
                if !contained_once.insert(elem_ref) {
                    errors.push(format!("Stage 3 [WR31]: product #{elem_ref} contained in multiple spatial structures"));
                    s3_err += 1;
                }
            }
        }
    }

    // Voids / Fills: ISO 16739-1 opening relationship directionality, orphan openings & SET [0:1] cardinality.
    // IfcRelVoidsElement(GlobalId, OwnerHistory, Name, Description, RelatingBuildingElement, RelatedOpeningElement)
    // IfcRelFillsElement(GlobalId, OwnerHistory, Name, Description, RelatingOpeningElement, RelatedBuildingElement)
    let mut voided_openings: BTreeSet<u64> = BTreeSet::new();
    let mut filled_openings: BTreeSet<u64> = BTreeSet::new();
    let mut filling_elements: BTreeSet<u64> = BTreeSet::new();
    for (&rel_id, &(etype, rhs)) in &entities {
        if etype == "IFCRELVOIDSELEMENT" {
            let parsed = crate::phase127::split_step_top_level_args(rhs).and_then(|args| {
                Some((crate::phase127::parse_single_step_ref(args.get(4)?)?, crate::phase127::parse_single_step_ref(args.get(5)?)?))
            });
            let Some((host_ref, open_ref)) = parsed else {
                errors.push(format!("Stage 3 [Voids]: IFCRELVOIDSELEMENT #{rel_id} missing relating/related references"));
                s3_err += 1;
                continue;
            };
            if !entities.contains_key(&host_ref) {
                errors.push(format!("Stage 3 [Voids]: IFCRELVOIDSELEMENT #{rel_id} RelatingBuildingElement #{host_ref} does not exist"));
                s3_err += 1;
            }
            if !opening_ids.contains(&open_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: IFCRELVOIDSELEMENT #{rel_id} RelatedOpeningElement #{open_ref} is not an IFCOPENINGELEMENT"
                ));
                s3_err += 1;
            } else if !voided_openings.insert(open_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: IFCOPENINGELEMENT #{open_ref} referenced by multiple IFCRELVOIDSELEMENT relationships (#{rel_id})"
                ));
                s3_err += 1;
            }
            if opening_ids.contains(&host_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: IFCRELVOIDSELEMENT #{rel_id} RelatingBuildingElement #{host_ref} cannot be an IFCOPENINGELEMENT"
                ));
                s3_err += 1;
            }
        } else if etype == "IFCRELFILLSELEMENT" {
            let parsed = crate::phase127::split_step_top_level_args(rhs).and_then(|args| {
                Some((crate::phase127::parse_single_step_ref(args.get(4)?)?, crate::phase127::parse_single_step_ref(args.get(5)?)?))
            });
            let Some((open_ref, fill_ref)) = parsed else {
                errors.push(format!("Stage 3 [Voids]: IFCRELFILLSELEMENT #{rel_id} missing relating/related references"));
                s3_err += 1;
                continue;
            };
            if !entities.contains_key(&fill_ref) {
                errors.push(format!("Stage 3 [Voids]: IFCRELFILLSELEMENT #{rel_id} RelatedBuildingElement #{fill_ref} does not exist"));
                s3_err += 1;
            }
            if !opening_ids.contains(&open_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: IFCRELFILLSELEMENT #{rel_id} RelatingOpeningElement #{open_ref} is not an IFCOPENINGELEMENT"
                ));
                s3_err += 1;
            } else if !filled_openings.insert(open_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: IFCOPENINGELEMENT #{open_ref} filled by multiple IFCRELFILLSELEMENT relationships (#{rel_id})"
                ));
                s3_err += 1;
            }
            if opening_ids.contains(&fill_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: IFCRELFILLSELEMENT #{rel_id} RelatedBuildingElement #{fill_ref} cannot be an IFCOPENINGELEMENT"
                ));
                s3_err += 1;
            } else if !filling_elements.insert(fill_ref) {
                errors.push(format!(
                    "Stage 3 [Voids]: filling element #{fill_ref} fills multiple openings via IFCRELFILLSELEMENT (#{rel_id})"
                ));
                s3_err += 1;
            }
        }
    }
    for &open_id in &opening_ids {
        if !voided_openings.contains(&open_id) {
            errors.push(format!("Stage 3 [Voids]: orphan IFCOPENINGELEMENT #{open_id} is not referenced by any IFCRELVOIDSELEMENT"));
            s3_err += 1;
        }
    }

    let is_ifc_type_entity = |et: &str| -> bool {
        !et.starts_with("IFCREL")
            && (matches!(et, "IFCTYPEOBJECT" | "IFCTYPEPRODUCT" | "IFCELEMENTTYPE" | "IFCTYPEPROCESS" | "IFCTYPERESOURCE")
                || (et.starts_with("IFC") && et.ends_with("TYPE")))
    };
    let is_ifc_property_entity = |et: &str| -> bool {
        matches!(
            et,
            "IFCPROPERTYSINGLEVALUE"
                | "IFCPROPERTYENUMERATEDVALUE"
                | "IFCPROPERTYBOUNDEDVALUE"
                | "IFCPROPERTYTABLEVALUE"
                | "IFCPROPERTYLISTVALUE"
                | "IFCPROPERTYREFERENCEVALUE"
                | "IFCCOMPLEXPROPERTY"
        )
    };
    let is_ifc_physical_quantity_entity = |et: &str| -> bool {
        matches!(
            et,
            "IFCQUANTITYLENGTH"
                | "IFCQUANTITYAREA"
                | "IFCQUANTITYVOLUME"
                | "IFCQUANTITYCOUNT"
                | "IFCQUANTITYWEIGHT"
                | "IFCQUANTITYTIME"
                | "IFCPHYSICALCOMPLEXQUANTITY"
        )
    };
    let is_ifc_pset_def_entity = |et: &str| -> bool {
        matches!(
            et,
            "IFCPROPERTYSET"
                | "IFCELEMENTQUANTITY"
                | "IFCPREDEFINEDPROPERTYSET"
                | "IFCDOORLININGPROPERTIES"
                | "IFCDOORPANELPROPERTIES"
                | "IFCWINDOWLININGPROPERTIES"
                | "IFCWINDOWPANELPROPERTIES"
                | "IFCPERMEABLECOVERINGPROPERTIES"
                | "IFCREINFORCEMENTDEFINITIONPROPERTIES"
        ) || (et.starts_with("IFC") && et.ends_with("PROPERTIES"))
    };
    let is_non_ifc_object_entity = |et: &str| -> bool {
        is_ifc_type_entity(et)
            || et.starts_with("IFCREL")
            || is_ifc_property_entity(et)
            || is_ifc_physical_quantity_entity(et)
            || is_ifc_pset_def_entity(et)
            || matches!(
                et,
                "IFCPROJECT"
                    | "IFCPROJECTLIBRARY"
                    | "IFCOWNERHISTORY"
                    | "IFCPERSON"
                    | "IFCORGANIZATION"
                    | "IFCPERSONANDORGANIZATION"
                    | "IFCAPPLICATION"
                    | "IFCSIUNIT"
                    | "IFCCONVERSIONBASEDUNIT"
                    | "IFCUNITASSIGNMENT"
                    | "IFCDIMENSIONALEXPONENTS"
                    | "IFCMATERIAL"
                    | "IFCMATERIALLAYER"
                    | "IFCMATERIALLAYERSET"
                    | "IFCMATERIALLAYERSETUSAGE"
                    | "IFCMATERIALCONSTITUENT"
                    | "IFCMATERIALCONSTITUENTSET"
                    | "IFCMATERIALPROFILE"
                    | "IFCMATERIALPROFILESET"
                    | "IFCMATERIALPROFILESETUSAGE"
                    | "IFCMATERIALLIST"
                    | "IFCCARTESIANPOINT"
                    | "IFCDIRECTION"
                    | "IFCAXIS2PLACEMENT2D"
                    | "IFCAXIS2PLACEMENT3D"
                    | "IFCLOCALPLACEMENT"
                    | "IFCGEOMETRICREPRESENTATIONCONTEXT"
                    | "IFCGEOMETRICREPRESENTATIONSUBCONTEXT"
                    | "IFCSHAPEREPRESENTATION"
                    | "IFCPRODUCTDEFINITIONSHAPE"
                    | "IFCEXTRUDEDAREASOLID"
                    | "IFCRECTANGLEPROFILEDEF"
            )
    };

    let mut pset_refs_used: BTreeSet<u64> = BTreeSet::new();
    for (&eid, &(etype, rhs)) in &entities {
        if etype == "IFCRELDEFINESBYPROPERTIES" {
            let Some(args) = crate::phase127::split_step_top_level_args(rhs) else {
                errors.push(format!("Stage 3 [Pset/RelDefinesByProperties]: IFCRELDEFINESBYPROPERTIES #{eid} has malformed arguments"));
                s3_err += 1;
                continue;
            };
            let rel_objs = args.get(4).map(|a| crate::phase127::extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
            if rel_objs.is_empty() {
                errors.push(format!(
                    "Stage 3 [Pset/RelDefinesByProperties]: IFCRELDEFINESBYPROPERTIES #{eid} has missing or empty RelatedObjects (SET [1:?])"
                ));
                s3_err += 1;
            } else {
                for obj_id in rel_objs {
                    match entities.get(&obj_id) {
                        Some(&(obj_type, _)) if is_ifc_type_entity(obj_type) => {
                            errors.push(format!(
                                "Stage 3 [Pset/NoRelatedTypeObject]: IFCRELDEFINESBYPROPERTIES #{eid} references type object #{obj_id} ({obj_type}); attach via HasPropertySets instead"
                            ));
                            s3_err += 1;
                        }
                        Some(_) => {}
                        None => {
                            errors.push(format!(
                                "Stage 3 [Pset/RelDefinesByProperties]: IFCRELDEFINESBYPROPERTIES #{eid} RelatedObjects references missing #{obj_id}"
                            ));
                            s3_err += 1;
                        }
                    }
                }
            }
            let def_refs = args.get(5).map(|a| crate::phase127::extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
            if def_refs.is_empty() {
                errors.push(format!(
                    "Stage 3 [Pset/RelDefinesByProperties]: IFCRELDEFINESBYPROPERTIES #{eid} has missing or empty RelatingPropertyDefinition"
                ));
                s3_err += 1;
            } else {
                for r in def_refs {
                    match entities.get(&r) {
                        Some(&(def_type, _)) if is_ifc_pset_def_entity(def_type) => {
                            pset_refs_used.insert(r);
                        }
                        Some(&(def_type, _)) => {
                            errors.push(format!(
                                "Stage 3 [Pset/RelDefinesByProperties]: IFCRELDEFINESBYPROPERTIES #{eid} RelatingPropertyDefinition #{r} ({def_type}) is not an IfcPropertySetDefinition"
                            ));
                            s3_err += 1;
                        }
                        None => {
                            errors.push(format!(
                                "Stage 3 [Pset/RelDefinesByProperties]: IFCRELDEFINESBYPROPERTIES #{eid} RelatingPropertyDefinition #{r} does not exist"
                            ));
                            s3_err += 1;
                        }
                    }
                }
            }
        } else if is_ifc_type_entity(etype) {
            // IfcTypeObject.HasPropertySets is top-level attribute index 5
            if let Some(args) = crate::phase127::split_step_top_level_args(rhs)
                && let Some(has_psets_arg) = args.get(5)
            {
                for r in crate::phase127::extract_step_refs_quote_comment_aware(has_psets_arg) {
                    pset_refs_used.insert(r);
                }
            }
        } else if etype == "IFCRELDEFINESBYTYPE" {
            let Some(args) = crate::phase127::split_step_top_level_args(rhs) else {
                errors.push(format!("Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} has malformed arguments"));
                s3_err += 1;
                continue;
            };
            let objs = args.get(4).map(|a| crate::phase127::extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
            if objs.is_empty() {
                errors.push(format!("Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} has empty RelatedObjects"));
                s3_err += 1;
            }
            for obj_id in objs {
                match entities.get(&obj_id) {
                    Some(&(obj_type, _)) if is_ifc_type_entity(obj_type) => {
                        errors.push(format!(
                            "Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} RelatedObjects contains type object #{obj_id} ({obj_type})"
                        ));
                        s3_err += 1;
                    }
                    Some(&(obj_type, _)) if is_non_ifc_object_entity(obj_type) => {
                        errors.push(format!(
                            "Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} RelatedObjects contains non-IfcObject #{obj_id} ({obj_type})"
                        ));
                        s3_err += 1;
                    }
                    Some(_) => {}
                    None => {
                        errors.push(format!(
                            "Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} RelatedObjects references missing #{obj_id}"
                        ));
                        s3_err += 1;
                    }
                }
            }
            let Some(rel_type) = args.get(5).and_then(|a| crate::phase127::parse_single_step_ref(a)) else {
                errors.push(format!(
                    "Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} RelatingType must be a single entity reference"
                ));
                s3_err += 1;
                continue;
            };
            match entities.get(&rel_type) {
                Some(&(t_etype, _)) if is_ifc_type_entity(t_etype) => {}
                Some(&(t_etype, _)) => {
                    errors.push(format!(
                        "Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} RelatingType #{rel_type} ({t_etype}) is not an IfcTypeObject"
                    ));
                    s3_err += 1;
                }
                None => {
                    errors.push(format!(
                        "Stage 3 [Type/RelDefinesByType]: IFCRELDEFINESBYTYPE #{eid} RelatingType #{rel_type} does not exist"
                    ));
                    s3_err += 1;
                }
            }
        }
    }

    for (&pset_id, &(etype, rhs)) in &entities {
        if etype == "IFCPROPERTYSET" {
            if !pset_refs_used.contains(&pset_id) {
                warnings.push(format!("Stage 3 [PSE]: unattached IFCPROPERTYSET #{pset_id}"));
            }
            if let Some(args) = crate::phase127::split_step_top_level_args(rhs) {
                let name_ok = args.get(2).and_then(|a| crate::phase127::unquote_step_simple_str(a)).is_some_and(|s| !s.trim().is_empty());
                if !name_ok {
                    errors.push(format!("Stage 3 [Pset/ExistsName]: IFCPROPERTYSET #{pset_id} has missing or empty Name"));
                    s3_err += 1;
                }
                let prop_refs = args.get(4).map(|a| crate::phase127::extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
                if prop_refs.is_empty() {
                    errors.push(format!(
                        "Stage 3 [Pset/HasProperties]: IFCPROPERTYSET #{pset_id} has missing or empty HasProperties (SET [1:?])"
                    ));
                    s3_err += 1;
                } else {
                    let mut seen_names: BTreeSet<String> = BTreeSet::new();
                    for pid in prop_refs {
                        match entities.get(&pid) {
                            Some(&(ptype, prhs)) if is_ifc_property_entity(ptype) => {
                                if let Some(pargs) = crate::phase127::split_step_top_level_args(prhs)
                                    && let Some(pname) = pargs.first().and_then(|a| crate::phase127::unquote_step_simple_str(a))
                                    && !seen_names.insert(pname.to_string())
                                {
                                    errors.push(format!(
                                        "Stage 3 [Pset/UniquePropertyNames]: IFCPROPERTYSET #{pset_id} has duplicate property name '{pname}'"
                                    ));
                                    s3_err += 1;
                                }
                            }
                            Some(&(ptype, _)) => {
                                errors.push(format!(
                                    "Stage 3 [Pset/HasProperties]: IFCPROPERTYSET #{pset_id} references non-IfcProperty #{pid} ({ptype})"
                                ));
                                s3_err += 1;
                            }
                            None => {
                                errors.push(format!(
                                    "Stage 3 [Pset/HasProperties]: IFCPROPERTYSET #{pset_id} references missing property #{pid}"
                                ));
                                s3_err += 1;
                            }
                        }
                    }
                }
            }
        } else if etype == "IFCELEMENTQUANTITY" {
            if !pset_refs_used.contains(&pset_id) {
                warnings.push(format!("Stage 3 [QTO]: unattached IFCELEMENTQUANTITY #{pset_id}"));
            }
            if let Some(args) = crate::phase127::split_step_top_level_args(rhs) {
                let qty_refs = args.get(5).map(|a| crate::phase127::extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
                if qty_refs.is_empty() {
                    errors.push(format!(
                        "Stage 3 [Qto/Quantities]: IFCELEMENTQUANTITY #{pset_id} has missing or empty Quantities (SET [1:?])"
                    ));
                    s3_err += 1;
                } else {
                    let mut seen_qnames: BTreeSet<String> = BTreeSet::new();
                    for qid in qty_refs {
                        match entities.get(&qid) {
                            Some(&(qtype, qrhs)) if is_ifc_physical_quantity_entity(qtype) => {
                                if let Some(qargs) = crate::phase127::split_step_top_level_args(qrhs)
                                    && let Some(qname) = qargs.first().and_then(|a| crate::phase127::unquote_step_simple_str(a))
                                    && !seen_qnames.insert(qname.to_string())
                                {
                                    errors.push(format!(
                                        "Stage 3 [Qto/UniqueQuantityNames]: IFCELEMENTQUANTITY #{pset_id} has duplicate quantity name '{qname}'"
                                    ));
                                    s3_err += 1;
                                }
                            }
                            Some(&(qtype, _)) => {
                                errors.push(format!(
                                    "Stage 3 [Qto/Quantities]: IFCELEMENTQUANTITY #{pset_id} references non-IfcPhysicalQuantity #{qid} ({qtype})"
                                ));
                                s3_err += 1;
                            }
                            None => {
                                errors.push(format!(
                                    "Stage 3 [Qto/Quantities]: IFCELEMENTQUANTITY #{pset_id} references missing quantity #{qid}"
                                ));
                                s3_err += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    // QTO / WR22: every IFC4 IfcPhysicalSimpleQuantity must carry a mandatory finite non-negative value (attr index 3).
    for (&qid, &(etype, rhs)) in &entities {
        if matches!(
            etype,
            "IFCQUANTITYLENGTH" | "IFCQUANTITYAREA" | "IFCQUANTITYVOLUME" | "IFCQUANTITYCOUNT" | "IFCQUANTITYWEIGHT" | "IFCQUANTITYTIME"
        ) {
            let val_opt = crate::phase127::split_step_top_level_args(rhs).and_then(|args| args.get(3).map(|s| s.trim().to_string()));
            match val_opt.as_deref().and_then(|s| s.parse::<f64>().ok()) {
                Some(v) if v.is_finite() && v >= 0.0 => {}
                Some(v) if v.is_finite() => {
                    errors.push(format!("Stage 3 [QTO/WR22]: {etype} #{qid} has negative value {v}"));
                    s3_err += 1;
                }
                _ => {
                    let raw = val_opt.as_deref().unwrap_or("<missing>");
                    errors.push(format!("Stage 3 [QTO/WR22]: {etype} #{qid} has invalid or missing mandatory numeric value '{raw}'"));
                    s3_err += 1;
                }
            }
        }
    }

    // MAT / MaxOneMaterialAssociation (ISO 16739-1 IfcBuildingElement WHERE rule):
    // every IFCRELASSOCIATESMATERIAL must have non-empty RelatedObjects (SET [1:?]) and valid RelatingMaterial,
    // and no element may be referenced by more than 1 IFCRELASSOCIATESMATERIAL entity.
    let mut mat_rel_by_elem: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (&rel_id, &(etype, rhs)) in &entities {
        if etype == "IFCRELASSOCIATESMATERIAL" {
            match crate::phase127::split_step_top_level_args(rhs) {
                Some(args) if args.len() >= 6 => {
                    let related = crate::phase127::extract_step_refs_quote_comment_aware(args[4]);
                    if related.is_empty() {
                        errors.push(format!("Stage 3 [MAT]: IFCRELASSOCIATESMATERIAL #{rel_id} has empty RelatedObjects (SET [1:?])"));
                        s3_err += 1;
                    }
                    let mat_ref = crate::phase127::parse_single_step_ref(args[5]);
                    if mat_ref.is_none_or(|mid| !entities.contains_key(&mid)) {
                        errors.push(format!("Stage 3 [MAT]: IFCRELASSOCIATESMATERIAL #{rel_id} has invalid or missing RelatingMaterial"));
                        s3_err += 1;
                    }
                    let mut seen_in_rel: BTreeSet<u64> = BTreeSet::new();
                    for elem_id in related {
                        if seen_in_rel.insert(elem_id) {
                            mat_rel_by_elem.entry(elem_id).or_default().push(rel_id);
                        }
                    }
                }
                _ => {
                    errors.push(format!("Stage 3 [MAT]: IFCRELASSOCIATESMATERIAL #{rel_id} has malformed attribute list"));
                    s3_err += 1;
                }
            }
        }
    }
    for (elem_id, rel_ids) in mat_rel_by_elem {
        if rel_ids.len() > 1 {
            let rels_str = rel_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
            errors.push(format!(
                "Stage 3 [MAT/MaxOneMaterialAssociation]: element #{elem_id} is associated with {} IFCRELASSOCIATESMATERIAL entities ({rels_str}); ISO 16739-1 allows at most 1",
                rel_ids.len()
            ));
            s3_err += 1;
        }
    }

    let stages = vec![
        Ifc4StageReport {
            stage: 1,
            name: "STEP Physical File Syntax (ISO 10303-21)".to_string(),
            passed: s1_err == 0,
            checks_run: 5,
            error_count: s1_err,
        },
        Ifc4StageReport {
            stage: 2,
            name: "IFC4 Schema & Referential Integrity".to_string(),
            passed: s2_err == 0,
            checks_run: entities.len().max(1),
            error_count: s2_err,
        },
        Ifc4StageReport {
            stage: 3,
            name: "Normative Rules (PJS / SPS / WR31 / Voids / Pset / Type / QTO / Mat)".to_string(),
            passed: s3_err == 0,
            checks_run: 11,
            error_count: s3_err,
        },
    ];

    Ifc4ValidationResponse {
        schema: "IFC4 ADD2 TC1".to_string(),
        valid: errors.is_empty(),
        error_count: errors.len(),
        warning_count: warnings.len(),
        entity_count: entities.len(),
        byte_size: ifc.len(),
        stages,
        errors,
        warnings,
    }
}

pub(crate) async fn get_studio_ifc4_validation(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<FormatQuery>,
) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = get_studio_ifc4_validation_inner(&state)?;
    match q.format.as_deref().unwrap_or("json").trim().to_ascii_lowercase().as_str() {
        "json" => Ok(Json(resp).into_response()),
        "md" | "markdown" => {
            let mut out = format!(
                "### IFC4 ADD2 TC1 Normative Validation\n\n- **Status**: {}\n- **Entities**: {}\n- **Payload Size**: {} bytes\n- **Errors**: {}\n- **Warnings**: {}\n\n| Stage | Name | Checks | Errors | Result |\n| ---: | --- | ---: | ---: | --- |\n",
                if resp.valid { "PASS" } else { "FAIL" },
                resp.entity_count,
                resp.byte_size,
                resp.error_count,
                resp.warning_count
            );
            for st in &resp.stages {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    st.stage,
                    st.name,
                    st.checks_run,
                    st.error_count,
                    if st.passed { "PASS" } else { "FAIL" }
                ));
            }
            Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], out).into_response())
        }
        other => Err((StatusCode::BAD_REQUEST, format!("invalid format '{other}'; expected json or md"))),
    }
}

pub(crate) fn get_studio_ifc4_validation_inner(state: &StudioState) -> Result<Ifc4ValidationResponse, (StatusCode, String)> {
    let step_text = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
        let ifc = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?;
        crate::phase127::enrich_ifc4_with_studio_semantics(&ifc.step_text, &w, &cat)
    };
    Ok(validate_ifc4_step_text(&step_text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_valid_ifc4() -> String {
        [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');",
            "FILE_NAME('test.ifc','2026-12-26T00:00:00',(''),(''),'RevCraft','RevCraft','');",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCPROJECT('0000000000000000000001',$,'Information Desk',$,$,$,$,$,#1);",
            "#3=IFCSITE('0000000000000000000002',$,'Reinforced Concrete Site',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#4=IFCBUILDING('0000000000000000000003',$,'Main',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#5=IFCRELAGGREGATES('0000000000000000000004',$,$,$,#2,(#3));",
            "#6=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#3,(#4));",
            "#7=IFCREINFORCINGBAR('0000000000000000000006',$,'Rebar #1',$,$,$,$,$,$,$,$,$,$,$);",
            "#8=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000007',$,$,$,(#7),#4);",
            "#11=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('RB-1'),$);",
            "#9=IFCPROPERTYSET('0000000000000000000008',$,'Pset_WallCommon',$,(#11));",
            "#10=IFCRELDEFINESBYPROPERTIES('0000000000000000000009',$,$,$,(#7),#9);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n")
    }

    #[test]
    fn ifc4_validator_accepts_inf_substrings_in_strings_and_entity_names() {
        let res = validate_ifc4_step_text(&minimal_valid_ifc4());
        assert!(res.valid, "expected valid IFC4, got errors: {:?}", res.errors);
        assert_eq!(res.error_count, 0);
        assert_eq!(res.warning_count, 0);
        assert!(res.stages.iter().all(|s| s.passed));
    }

    #[test]
    fn ifc4_validator_stage1_catches_syntax_and_non_finite_tokens() {
        let bad_header = "DATA;\n#1=IFCPROJECT($);\nENDSEC;";
        let r1 = validate_ifc4_step_text(bad_header);
        assert!(!r1.valid);
        assert!(!r1.stages[0].passed);
        assert!(r1.errors.iter().any(|e| e.contains("ISO-10303-21")));

        let bad_float = minimal_valid_ifc4().replace(
            "#7=IFCREINFORCINGBAR('0000000000000000000006',$,'Rebar #1',$,$,$,$,$,$,$,$,$,$,$);",
            "#7=IFCCARTESIANPOINT((NaN,-inf,INF));",
        );
        let r2 = validate_ifc4_step_text(&bad_float);
        assert!(!r2.valid);
        assert!(!r2.stages[0].passed);
        assert!(r2.errors.iter().any(|e| e.contains("non-finite floating-point")));
    }

    #[test]
    fn ifc4_validator_stage2_catches_dangling_ref_and_empty_data() {
        let dangling = minimal_valid_ifc4().replace("#1);", "#999);");
        let r1 = validate_ifc4_step_text(&dangling);
        assert!(!r1.valid);
        assert!(!r1.stages[1].passed);
        assert!(r1.errors.iter().any(|e| e.contains("dangling STEP reference #999")));

        let empty = "ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;";
        let r2 = validate_ifc4_step_text(empty);
        assert!(!r2.valid);
        assert!(!r2.stages[1].passed);
        assert!(r2.errors.iter().any(|e| e.contains("zero IFC4 entities")));
    }

    #[test]
    fn ifc4_validator_stage3_catches_pjs_sps_wr31_and_pse() {
        // Missing IFCPROJECT & IFCUNITASSIGNMENT (PJS) + missing IFCSITE (SPS)
        let missing_pjs_sps = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#4=IFCBUILDING('0000000000000000000003',$,'Main',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#11=IFCSPACE('0000000000000000000010',$,'Room 1',$,$,$,$,$,.ELEMENT.,.INTERNAL.,$);",
            "#12=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000011',$,$,$,(#11),#4);",
            "#13=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000012',$,$,$,(#11),#4);",
            "#14=IFCPROPERTYSET('0000000000000000000013',$,'Pset_Orphan',$,());",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let r = validate_ifc4_step_text(&missing_pjs_sps);
        assert!(!r.valid);
        assert!(!r.stages[2].passed);
        assert!(r.errors.iter().any(|e| e.contains("[PJS]")));
        assert!(r.errors.iter().any(|e| e.contains("[SPS]")));
        assert!(r.errors.iter().any(|e| e.contains("[WR31]: IFCSPACE #11")));
        assert!(r.errors.iter().any(|e| e.contains("[WR31]: product #11 contained in multiple")));
        assert!(r.warnings.iter().any(|w| w.contains("[PSE]: unattached IFCPROPERTYSET #14")));
    }

    #[test]
    fn ifc4_validator_stage3_catches_negative_qto_wr22_and_orphan_qto() {
        let bad_qto = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,#1);",
            "#3=IFCSITE('0000000000000000000002',$,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#4=IFCBUILDING('0000000000000000000003',$,'B',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#5=IFCRELAGGREGATES('0000000000000000000004',$,$,$,#2,(#3));",
            "#20=IFCQUANTITYLENGTH('Length',$,$,-3.5000,$);",
            "#21=IFCELEMENTQUANTITY('0000000000000000000020',$,'Qto_WallBaseQuantities',$,'RevCraft',(#20));",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let r = validate_ifc4_step_text(&bad_qto);
        assert!(!r.valid);
        assert!(!r.stages[2].passed);
        assert!(r.errors.iter().any(|e| e.contains("[QTO/WR22]") && e.contains("#20")));
        assert!(r.warnings.iter().any(|w| w.contains("[QTO]: unattached IFCELEMENTQUANTITY #21")));
    }

    #[test]
    fn ifc4_validator_stage3_catches_reversed_fills_and_contained_opening() {
        let bad_voids = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,#1);",
            "#3=IFCSITE('0000000000000000000002',$,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#4=IFCBUILDING('0000000000000000000003',$,'B',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#5=IFCRELAGGREGATES('0000000000000000000004',$,$,$,#2,(#3));",
            "#6=IFCWALL('0000000000000000000005',$,'W',$,$,$,$,'RVT-1',.STANDARD.);",
            "#7=IFCDOOR('0000000000000000000006',$,'D',$,$,$,$,'RVT-2',2.1,0.9,.DOOR.,.SINGLE_SWING_LEFT.,$);",
            "#8=IFCOPENINGELEMENT('0000000000000000000007',$,'Op',$,$,$,$,'OPEN-1',.OPENING.);",
            // Illegal: opening placed in IFCRELCONTAINEDINSPATIALSTRUCTURE (WR31)
            "#9=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000008',$,$,$,(#6,#7,#8),#4);",
            // Illegal: reversed IFCRELVOIDSELEMENT(#opening, #wall)
            "#10=IFCRELVOIDSELEMENT('0000000000000000000009',$,$,$,#8,#6);",
            // Illegal: reversed IFCRELFILLSELEMENT(#door, #opening)
            "#11=IFCRELFILLSELEMENT('0000000000000000000010',$,$,$,#7,#8);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let r = validate_ifc4_step_text(&bad_voids);
        assert!(!r.valid);
        assert!(!r.stages[2].passed);
        assert!(r.errors.iter().any(|e| e.contains("[WR31]: IFCOPENINGELEMENT #8")));
        assert!(r.errors.iter().any(|e| e.contains("[Voids]: IFCRELVOIDSELEMENT #10 RelatedOpeningElement #6")));
        assert!(r.errors.iter().any(|e| e.contains("[Voids]: IFCRELFILLSELEMENT #11 RelatingOpeningElement #7")));
    }

    #[test]
    fn ifc4_validator_stage3_handles_owner_history_and_catches_orphan_and_cardinality() {
        let valid_with_owner_history = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCOWNERHISTORY($,$,$,.NOCHANGE.,$,$,$,0);",
            "#3=IFCPROJECT('0000000000000000000001',#2,'P',$,$,$,$,$,#1);",
            "#4=IFCSITE('0000000000000000000002',#2,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#5=IFCBUILDING('0000000000000000000003',#2,'B',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#6=IFCRELAGGREGATES('0000000000000000000004',#2,$,$,#3,(#4));",
            "#7=IFCRELAGGREGATES('0000000000000000000005',#2,$,$,#4,(#5));",
            "#8=IFCWALL('0000000000000000000006',#2,'W',$,$,$,$,'RVT-1',.STANDARD.);",
            "#9=IFCDOOR('0000000000000000000007',#2,'D',$,$,$,$,'RVT-2',2.1,0.9,.DOOR.,.SINGLE_SWING_LEFT.,$);",
            "#10=IFCOPENINGELEMENT('0000000000000000000008',#2,'Op',$,$,$,$,'OPEN-1',.OPENING.);",
            "#11=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000009',#2,$,$,(#8,#9),#5);",
            "#12=IFCRELVOIDSELEMENT('0000000000000000000010',#2,$,$,#8,#10);",
            "#13=IFCRELFILLSELEMENT('0000000000000000000011',#2,$,$,#10,#9);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let ok = validate_ifc4_step_text(&valid_with_owner_history);
        assert!(ok.valid, "expected valid IFC4 with OwnerHistory, got errors: {:?}", ok.errors);
        assert_eq!(ok.error_count, 0);
        assert_eq!(ok.warning_count, 0);

        let bad_cardinality = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCOWNERHISTORY($,$,$,.NOCHANGE.,$,$,$,0);",
            "#3=IFCPROJECT('0000000000000000000001',#2,'P',$,$,$,$,$,#1);",
            "#4=IFCSITE('0000000000000000000002',#2,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#5=IFCBUILDING('0000000000000000000003',#2,'B',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#6=IFCRELAGGREGATES('0000000000000000000004',#2,$,$,#3,(#4));",
            "#7=IFCRELAGGREGATES('0000000000000000000005',#2,$,$,#4,(#5));",
            "#8=IFCWALL('0000000000000000000006',#2,'W1',$,$,$,$,'RVT-1',.STANDARD.);",
            "#9=IFCDOOR('0000000000000000000007',#2,'D1',$,$,$,$,'RVT-2',2.1,0.9,.DOOR.,.SINGLE_SWING_LEFT.,$);",
            "#10=IFCOPENINGELEMENT('0000000000000000000008',#2,'Op1',$,$,$,$,'OPEN-1',.OPENING.);",
            "#11=IFCOPENINGELEMENT('0000000000000000000009',#2,'OrphanOp',$,$,$,$,'OPEN-2',.OPENING.);",
            "#12=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000010',#2,$,$,(#8,#9),#5);",
            "#13=IFCRELVOIDSELEMENT('0000000000000000000011',#2,$,$,#8,#10);",
            "#14=IFCRELVOIDSELEMENT('0000000000000000000012',#2,$,$,#8,#10);",
            "#15=IFCRELFILLSELEMENT('0000000000000000000013',#2,$,$,#10,#9);",
            "#16=IFCRELFILLSELEMENT('0000000000000000000014',#2,$,$,#10,#9);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let r = validate_ifc4_step_text(&bad_cardinality);
        assert!(!r.valid);
        assert!(r.errors.iter().any(|e| e.contains("orphan IFCOPENINGELEMENT #11")));
        assert!(r.errors.iter().any(|e| e.contains("referenced by multiple IFCRELVOIDSELEMENT")));
        assert!(r.errors.iter().any(|e| e.contains("filled by multiple IFCRELFILLSELEMENT")));
        assert!(r.errors.iter().any(|e| e.contains("fills multiple openings via IFCRELFILLSELEMENT")));
    }

    #[test]
    fn ifc4_validator_stage3_catches_pset_type_and_qto_violations() {
        let broken = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,#1);",
            "#3=IFCSITE('0000000000000000000002',$,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#4=IFCBUILDING('0000000000000000000003',$,'B',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#5=IFCRELAGGREGATES('0000000000000000000004',$,$,$,#2,(#3));",
            "#6=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#3,(#4));",
            "#8=IFCWALL('0000000000000000000008',$,'W1',$,$,$,$,$,.STANDARD.);",
            "#9=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000009',$,$,$,(#8),#4);",
            "#10=IFCWALLTYPE('0000000000000000000010',$,'WT1',$,$,$,$,$,$,.STANDARD.);",
            "#11=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);",
            "#12=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);",
            "#13=IFCPROPERTYSET('0000000000000000000013',$,'Pset_WallCommon',$,(#11,#12));",
            "#14=IFCRELDEFINESBYPROPERTIES('0000000000000000000014',$,$,$,(#10),#13);",
            "#15=IFCPROPERTYSET('0000000000000000000015',$,$,$,(#11));",
            "#16=IFCRELDEFINESBYPROPERTIES('0000000000000000000016',$,$,$,(#8),#15);",
            "#17=IFCQUANTITYLENGTH('Width',$,$,0.2,$);",
            "#18=IFCQUANTITYLENGTH('Width',$,$,0.3,$);",
            "#19=IFCELEMENTQUANTITY('0000000000000000000019',$,'Qto_WallBaseQuantities',$,'RevCraft',(#17,#18));",
            "#20=IFCRELDEFINESBYPROPERTIES('0000000000000000000020',$,$,$,(#8),#19);",
            "#21=IFCRELDEFINESBYTYPE('0000000000000000000021',$,$,$,(#8),#8);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let r = validate_ifc4_step_text(&broken);
        assert!(!r.valid);
        assert!(r.errors.iter().any(|e| e.contains("NoRelatedTypeObject")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("UniquePropertyNames")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("ExistsName")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("UniqueQuantityNames")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("RelDefinesByType")), "{:?}", r.errors);
    }

    #[test]
    fn ifc4_validator_stage3_catches_duplicate_material_association() {
        let dup_mat = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('dup_mat.ifc','2026-12-30T00:00:00',('RevCraft'),('RevCraft'),'RevCraft','RevCraft','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,#2);
#2=IFCUNITASSIGNMENT((#3));
#3=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#4=IFCSITE('0000000000000000000002',$,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);
#5=IFCBUILDING('0000000000000000000003',$,'B',$,$,$,$,$,.ELEMENT.,$,$,$);
#6=IFCRELAGGREGATES('0000000000000000000004',$,$,$,#1,(#4));
#7=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#4,(#5));
#8=IFCWALL('0000000000000000000006',$,'W1',$,$,$,$,'RVT-1',.STANDARD.);
#9=IFCMATERIAL('Concrete',$,$);
#10=IFCMATERIAL('Brick',$,$);
#11=IFCRELASSOCIATESMATERIAL('0000000000000000000007',$,'Mat1',$,(#8),#9);
#12=IFCRELASSOCIATESMATERIAL('0000000000000000000008',$,'Mat2',$,(#8),#10);
ENDSEC;
END-ISO-10303-21;"#;
        let rep = validate_ifc4_step_text(dup_mat);
        assert!(!rep.valid, "duplicate IFCRELASSOCIATESMATERIAL must fail Stage 3");
        assert!(
            rep.errors.iter().any(|e| e.contains("MaxOneMaterialAssociation") && e.contains("#8")),
            "expected MaxOneMaterialAssociation error on #8, got {:?}",
            rep.errors
        );
    }

    #[test]
    fn ifc4_validator_stage3_round2_catches_cardinality_member_types_and_wr22_missing() {
        let bad = concat!(
            "ISO-10303-21;
",
            "HEADER;
",
            "FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
",
            "FILE_NAME('r2.ifc','2026-12-30T00:00:00',('a'),('o'),'p','p','');
",
            "FILE_SCHEMA(('IFC4'));
",
            "ENDSEC;
",
            "DATA;
",
            "#1=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,$);
",
            "#2=IFCBUILDINGSTOREY('0000000000000000000002',$,'L1',$,$,$,$,$,.ELEMENT.,0.0);
",
            "#10=IFCWALL('0000000000000000000010',$,'W1',$,$,$,$,$,.STANDARD.);
",
            "#11=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000011',$,$,$,(#10),#2);
",
            "#20=IFCPROPERTYSET('0000000000000000000020',$,'Pset_Empty',$,());
",
            "#21=IFCPROPERTYSET('0000000000000000000021',$,'Pset_BadMember',$,(#10));
",
            "#22=IFCELEMENTQUANTITY('0000000000000000000022',$,'Qto_Empty',$,$,());
",
            "#23=IFCELEMENTQUANTITY('0000000000000000000023',$,'Qto_BadMember',$,$,(#10));
",
            "#24=IFCRELDEFINESBYPROPERTIES('0000000000000000000024',$,$,$,(),#20);
",
            "#25=IFCRELDEFINESBYPROPERTIES('0000000000000000000025',$,$,$,(#10),#10);
",
            "#26=IFCWALLTYPE('0000000000000000000026',$,'WT1',$,$,$,$,$,$,.STANDARD.);
",
            "#27=IFCRELDEFINESBYTYPE('0000000000000000000027',$,$,$,(#1),#26);
",
            "#28=IFCQUANTITYLENGTH('Width',$,$,$,$);
",
            "#29=IFCQUANTITYAREA('Area',$,$,NaN,$);
",
            "#30=IFCTYPEPROCESS('0000000000000000000030',$,'TP',$,$,$,$,$,$,$);
",
            "#31=IFCRELDEFINESBYPROPERTIES('0000000000000000000031',$,$,$,(#30),#20);
",
            "ENDSEC;
",
            "END-ISO-10303-21;
"
        );
        let r = validate_ifc4_step_text(bad);
        assert!(!r.valid);
        assert!(r.errors.iter().any(|e| e.contains("[Pset/HasProperties]") && e.contains("empty HasProperties")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("[Pset/HasProperties]") && e.contains("non-IfcProperty")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("[Qto/Quantities]") && e.contains("empty Quantities")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("[Qto/Quantities]") && e.contains("non-IfcPhysicalQuantity")), "{:?}", r.errors);
        assert!(
            r.errors.iter().any(|e| e.contains("[Pset/RelDefinesByProperties]") && e.contains("empty RelatedObjects")),
            "{:?}",
            r.errors
        );
        assert!(
            r.errors.iter().any(|e| e.contains("[Pset/RelDefinesByProperties]") && e.contains("not an IfcPropertySetDefinition")),
            "{:?}",
            r.errors
        );
        assert!(r.errors.iter().any(|e| e.contains("[Type/RelDefinesByType]") && e.contains("non-IfcObject")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("[QTO/WR22]") && e.contains("#28") && e.contains("'$'")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("[QTO/WR22]") && e.contains("#29") && e.contains("'NaN'")), "{:?}", r.errors);
        assert!(r.errors.iter().any(|e| e.contains("[Pset/NoRelatedTypeObject]") && e.contains("IFCTYPEPROCESS")), "{:?}", r.errors);
    }

    #[test]
    fn ifc4_validator_stage3_accepts_type_has_property_sets_without_unattached_warning() {
        let valid_typed = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,#1);",
            "#3=IFCSITE('0000000000000000000002',$,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);",
            "#4=IFCBUILDING('0000000000000000000003',$,'B',$,$,$,$,$,.ELEMENT.,$,$,$);",
            "#5=IFCRELAGGREGATES('0000000000000000000004',$,$,$,#2,(#3));",
            "#6=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#3,(#4));",
            "#8=IFCWALL('0000000000000000000008',$,'W1',$,$,$,$,$,.STANDARD.);",
            "#9=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000009',$,$,$,(#8),#4);",
            "#10=IFCPROPERTYSINGLEVALUE('AssemblyName',$,IFCLABEL('Brick-345'),$);",
            "#11=IFCPROPERTYSET('0000000000000000000011',$,'RevCraft_AssemblyType',$,(#10));",
            "#12=IFCWALLTYPE('0000000000000000000012',$,'Brick-345',$,$,(#11),$,$,$,.STANDARD.);",
            "#13=IFCRELDEFINESBYTYPE('0000000000000000000013',$,$,$,(#8),#12);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");
        let r = validate_ifc4_step_text(&valid_typed);
        assert!(r.valid, "expected valid typed IFC4, got errors: {:?}", r.errors);
        assert_eq!(r.warning_count, 0, "expected 0 warnings, got: {:?}", r.warnings);
    }
}
