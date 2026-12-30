//! Phase 127: Compound Multi-Layer Assemblies (Wall / Floor / Roof / Ceiling Types)
//! with Core Boundaries, ISO 6946 Thermal R-Value / U-Value Physics, Wrapping Rules,
//! Live Element Thickness Sync, IFC4 IFCMATERIALLAYERSET Metadata, 1-Step Undo/Redo,
//! RBAC, Multi-Workset 409 Guards, MCP Tools 382-384 (381 -> 384), and Strict-CSP UI.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::{CategoryId, ElementSpec, ElementTransformRecord};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::phase5::{StudioCatalog, StudioElementMetadata};
use crate::phase125::StudioCsgVoidMeshRecord;
use crate::phase126::{GeometryJoinRecord, WallAttachmentRecord};
use crate::{
    StudioCommand, StudioState, build_native_yaw_map, ensure_workset_not_locked_by_other, ft_to_m, m_to_ft,
    require_studio_role_with_member_role, resolve_element_yaw_rad_with_map, workset_for_category,
};

pub(crate) const MAX_COMPOUND_ASSEMBLIES: usize = 128;
pub(crate) const MAX_LAYERS_PER_ASSEMBLY: usize = 24;
pub(crate) const MAX_ASSIGN_TARGETS_PER_CALL: usize = 64;
pub(crate) const MAX_SYNC_TARGETS_PER_UPDATE: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum CompoundHostCategory {
    #[serde(alias = "wall", alias = "WALL", alias = "Walls", alias = "walls", alias = "WALLS")]
    Wall,
    #[serde(alias = "floor", alias = "FLOOR", alias = "Floors", alias = "floors", alias = "FLOORS", alias = "Slab", alias = "slab")]
    Floor,
    #[serde(alias = "roof", alias = "ROOF", alias = "Roofs", alias = "roofs", alias = "ROOFS")]
    Roof,
    #[serde(alias = "ceiling", alias = "CEILING", alias = "Ceilings", alias = "ceilings", alias = "CEILINGS")]
    Ceiling,
}

impl CompoundHostCategory {
    pub fn to_category_id(self) -> CategoryId {
        match self {
            Self::Wall => CategoryId::Wall,
            Self::Floor => CategoryId::Floor,
            Self::Roof => CategoryId::Roof,
            Self::Ceiling => CategoryId::Ceiling,
        }
    }

    pub fn surface_film_resistance_m2k_w(self) -> f64 {
        // ISO 6946:2017 Table 7 standard surface resistances (R_se + R_si)
        match self {
            Self::Wall => 0.04 + 0.13,                 // horizontal heat flow = 0.17
            Self::Roof | Self::Ceiling => 0.04 + 0.10, // upward heat flow = 0.14
            Self::Floor => 0.04 + 0.17,                // downward heat flow = 0.21
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wall => "Wall",
            Self::Floor => "Floor",
            Self::Roof => "Roof",
            Self::Ceiling => "Ceiling",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum CompoundLayerFunction {
    #[serde(alias = "structure", alias = "STRUCTURE")]
    Structure,
    #[serde(alias = "substrate", alias = "SUBSTRATE")]
    Substrate,
    #[serde(alias = "thermal_air", alias = "thermalair", alias = "THERMAL_AIR")]
    ThermalAir,
    #[serde(alias = "membrane", alias = "MEMBRANE")]
    Membrane,
    #[serde(alias = "finish1", alias = "finish_1", alias = "FINISH1")]
    Finish1,
    #[serde(alias = "finish2", alias = "finish_2", alias = "FINISH2")]
    Finish2,
}

impl CompoundLayerFunction {
    pub fn priority(self) -> u8 {
        match self {
            Self::Membrane => 0,
            Self::Structure => 1,
            Self::Substrate => 2,
            Self::ThermalAir => 3,
            Self::Finish1 => 4,
            Self::Finish2 => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub enum WrappingRule {
    #[default]
    #[serde(alias = "none", alias = "NONE")]
    None,
    #[serde(alias = "exterior", alias = "EXTERIOR")]
    Exterior,
    #[serde(alias = "interior", alias = "INTERIOR")]
    Interior,
    #[serde(alias = "both", alias = "BOTH")]
    Both,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompoundLayerSpec {
    pub name: String,
    pub function: CompoundLayerFunction,
    pub function_priority: u8,
    pub material_name: String,
    pub thickness_mm: f64,
    pub thermal_conductivity_w_mk: f64,
    pub density_kg_m3: f64,
    pub structural: bool,
    pub variable: bool,
    pub wraps: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompoundAssemblyRecord {
    pub id: u32,
    pub name: String,
    pub host_category: CompoundHostCategory,
    pub layers: Vec<CompoundLayerSpec>,
    pub core_start_idx: usize,
    pub core_end_idx: usize,
    pub wrap_at_inserts: WrappingRule,
    pub wrap_at_ends: WrappingRule,
    pub total_thickness_mm: f64,
    pub core_thickness_mm: f64,
    pub r_value_m2k_w: f64,
    pub u_value_w_m2k: f64,
    pub area_mass_kg_m2: f64,
    pub ifc_material_layer_set: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CompoundElementMutation {
    pub element_id: u32,
    pub before_element: ElementSpec,
    pub after_element: ElementSpec,
    pub before_transform: Option<ElementTransformRecord>,
    pub after_transform: Option<ElementTransformRecord>,
    pub before_meta: Option<StudioElementMetadata>,
    pub after_meta: Option<StudioElementMetadata>,
    pub before_assignment: Option<u32>,
    pub after_assignment: Option<u32>,
}

#[derive(Debug, Clone)]
pub(crate) struct CompoundAssemblyUndoPayload {
    pub assembly_id: Option<u32>,
    pub before_assembly: Option<CompoundAssemblyRecord>,
    pub after_assembly: Option<CompoundAssemblyRecord>,
    pub element_mutations: Vec<CompoundElementMutation>,
    pub removed_joins: Vec<((u32, u32), GeometryJoinRecord)>,
    pub removed_attachments: Vec<((u32, String), WallAttachmentRecord)>,
    pub removed_csg_meshes: Vec<(u32, StudioCsgVoidMeshRecord)>,
    pub worksets: Vec<&'static str>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundLayerInput {
    pub name: String,
    pub function: CompoundLayerFunction,
    pub material_name: String,
    pub thickness_mm: f64,
    pub thermal_conductivity_w_mk: f64,
    pub density_kg_m3: f64,
    #[serde(default)]
    pub structural: bool,
    #[serde(default)]
    pub variable: bool,
    #[serde(default)]
    pub wraps: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundAssemblyUpsertRequest {
    #[serde(default)]
    pub id: Option<u32>,
    pub name: String,
    pub host_category: CompoundHostCategory,
    pub layers: Vec<CompoundLayerInput>,
    pub core_start_idx: usize,
    pub core_end_idx: usize,
    #[serde(default)]
    pub wrap_at_inserts: WrappingRule,
    #[serde(default)]
    pub wrap_at_ends: WrappingRule,
    #[serde(default)]
    pub apply_to_element_ids: Vec<u32>,
    #[serde(default = "default_true")]
    pub sync_thickness: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundAssemblyAssignRequest {
    #[serde(default)]
    pub assembly_id: Option<u32>,
    pub element_ids: Vec<u32>,
    #[serde(default = "default_true")]
    pub sync_thickness: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CompoundAssemblyListQuery {
    #[serde(default)]
    pub host_category: Option<CompoundHostCategory>,
}

fn default_true() -> bool {
    true
}

fn sanitize_label(raw: &str, field: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be 1..={max_len} non-whitespace characters")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} cannot contain control characters")));
    }
    Ok(trimmed.to_string())
}

fn validate_and_build_record(id: u32, req: &CompoundAssemblyUpsertRequest) -> Result<CompoundAssemblyRecord, (StatusCode, String)> {
    let name = sanitize_label(&req.name, "name", 100)?;
    if req.layers.is_empty() || req.layers.len() > MAX_LAYERS_PER_ASSEMBLY {
        return Err((StatusCode::BAD_REQUEST, format!("layers must contain 1..={MAX_LAYERS_PER_ASSEMBLY} entries")));
    }
    if req.core_start_idx > req.core_end_idx || req.core_end_idx >= req.layers.len() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("invalid core boundaries ({}..={}) for {} layers", req.core_start_idx, req.core_end_idx, req.layers.len()),
        ));
    }
    // Matching Autodesk Revit wall end-wrapping semantics: Wrapping at Ends only supports
    // None, Exterior, or Interior (Wrapping at Inserts supports Both).
    if req.wrap_at_ends == WrappingRule::Both {
        return Err((
            StatusCode::BAD_REQUEST,
            "wrap_at_ends only supports None, Exterior, or Interior (matching Revit wall end-wrapping; use wrap_at_inserts for Both)"
                .to_string(),
        ));
    }

    let mut layers = Vec::with_capacity(req.layers.len());
    let mut variable_count = 0usize;
    let mut total_thickness_mm = 0.0_f64;
    let mut core_thickness_mm = 0.0_f64;
    let mut layers_r_m2k_w = 0.0_f64;
    let mut area_mass_kg_m2 = 0.0_f64;
    let mut ifc_parts = Vec::with_capacity(req.layers.len());

    for (idx, l) in req.layers.iter().enumerate() {
        let lname = sanitize_label(&l.name, &format!("layers[{idx}].name"), 80)?;
        let mat = sanitize_label(&l.material_name, &format!("layers[{idx}].material_name"), 80)?;
        if !l.thickness_mm.is_finite() {
            return Err((StatusCode::BAD_REQUEST, format!("layers[{idx}].thickness_mm must be finite")));
        }
        if l.function == CompoundLayerFunction::Membrane {
            if !(0.0..=5.0).contains(&l.thickness_mm) {
                return Err((StatusCode::BAD_REQUEST, format!("layers[{idx}] Membrane thickness_mm must be 0.0..=5.0")));
            }
        } else if !(1.0..=2000.0).contains(&l.thickness_mm) {
            return Err((StatusCode::BAD_REQUEST, format!("layers[{idx}] non-membrane thickness_mm must be 1.0..=2000.0")));
        }
        if !l.thermal_conductivity_w_mk.is_finite() || !(0.01..=500.0).contains(&l.thermal_conductivity_w_mk) {
            return Err((StatusCode::BAD_REQUEST, format!("layers[{idx}].thermal_conductivity_w_mk must be in 0.01..=500.0")));
        }
        if !l.density_kg_m3.is_finite() || !(1.0..=20_000.0).contains(&l.density_kg_m3) {
            return Err((StatusCode::BAD_REQUEST, format!("layers[{idx}].density_kg_m3 must be in 1.0..=20000.0")));
        }
        let in_core = idx >= req.core_start_idx && idx <= req.core_end_idx;
        if in_core && l.wraps {
            return Err((StatusCode::BAD_REQUEST, format!("layers[{idx}] is inside core boundary and cannot set wraps=true")));
        }
        if l.variable {
            variable_count += 1;
            if variable_count > 1 {
                return Err((StatusCode::BAD_REQUEST, "at most 1 variable-thickness layer is allowed per compound assembly".to_string()));
            }
        }

        let d_m = l.thickness_mm / 1000.0;
        total_thickness_mm += l.thickness_mm;
        if in_core {
            core_thickness_mm += l.thickness_mm;
        }
        if d_m > 0.0 {
            layers_r_m2k_w += d_m / l.thermal_conductivity_w_mk;
            area_mass_kg_m2 += d_m * l.density_kg_m3;
        }
        let safe_mat = mat.replace('\'', "''");
        ifc_parts.push(format!("#L{} {} {:.1}mm", idx + 1, safe_mat, l.thickness_mm));

        layers.push(CompoundLayerSpec {
            name: lname,
            function: l.function,
            function_priority: l.function.priority(),
            material_name: mat,
            thickness_mm: l.thickness_mm,
            thermal_conductivity_w_mk: l.thermal_conductivity_w_mk,
            density_kg_m3: l.density_kg_m3,
            structural: l.structural,
            variable: l.variable,
            wraps: l.wraps,
        });
    }

    if !(5.0..=5000.0).contains(&total_thickness_mm) {
        return Err((StatusCode::BAD_REQUEST, format!("total_thickness_mm ({total_thickness_mm:.2}) must be within 5.0..=5000.0")));
    }

    let r_value_m2k_w = req.host_category.surface_film_resistance_m2k_w() + layers_r_m2k_w;
    let u_value_w_m2k = 1.0 / r_value_m2k_w;
    let safe_name = name.replace('\'', "''");
    let ifc_material_layer_set = format!("IFCMATERIALLAYERSET(({}), '{}')", ifc_parts.join(", "), safe_name);

    Ok(CompoundAssemblyRecord {
        id,
        name,
        host_category: req.host_category,
        layers,
        core_start_idx: req.core_start_idx,
        core_end_idx: req.core_end_idx,
        wrap_at_inserts: req.wrap_at_inserts,
        wrap_at_ends: req.wrap_at_ends,
        total_thickness_mm: (total_thickness_mm * 1000.0).round() / 1000.0,
        core_thickness_mm: (core_thickness_mm * 1000.0).round() / 1000.0,
        r_value_m2k_w: (r_value_m2k_w * 10_000.0).round() / 10_000.0,
        u_value_w_m2k: (u_value_w_m2k * 10_000.0).round() / 10_000.0,
        area_mass_kg_m2: (area_mass_kg_m2 * 1000.0).round() / 1000.0,
        ifc_material_layer_set,
    })
}

fn primary_core_material(rec: &CompoundAssemblyRecord) -> String {
    for idx in rec.core_start_idx..=rec.core_end_idx {
        if let Some(l) = rec.layers.get(idx)
            && l.structural
        {
            return l.material_name.clone();
        }
    }
    rec.layers.get(rec.core_start_idx).or_else(|| rec.layers.first()).map(|l| l.material_name.clone()).unwrap_or_default()
}

fn compute_synced_bbox(
    el: &ElementSpec,
    host_category: CompoundHostCategory,
    thickness_m: f64,
    yaw_rad: f64,
    prev_thickness_m: Option<f64>,
) -> ([f64; 3], [f64; 3]) {
    let min_m = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
    let max_m = [ft_to_m(el.bbox.max[0]), ft_to_m(el.bbox.max[1]), ft_to_m(el.bbox.max[2])];
    match host_category {
        CompoundHostCategory::Wall => {
            // In RevCraft Studio, ElementSpec.bbox and ElementTransformRecord.bbox_*_m always
            // store unrotated local OBB extents centered at (cx, cy), with yaw_rad applied on top.
            // Modifying only the local thickness axis is therefore exact and idempotent for every yaw.
            let cx = 0.5 * (min_m[0] + max_m[0]);
            let cy = 0.5 * (min_m[1] + max_m[1]);
            let dx = (max_m[0] - min_m[0]).abs();
            let dy = (max_m[1] - min_m[1]).abs();
            let yaw_mod_pi = yaw_rad.rem_euclid(std::f64::consts::PI);
            let is_axis_aligned = yaw_mod_pi <= 1e-6
                || (std::f64::consts::PI - yaw_mod_pi) <= 1e-6
                || (yaw_mod_pi - std::f64::consts::FRAC_PI_2).abs() <= 1e-6;
            let thickness_on_x = if !is_axis_aligned {
                // Rotated walls always carry length along local X and thickness along local Y.
                false
            } else if let Some(prev_t) = prev_thickness_m {
                // Preserve prior thickness axis on re-apply so short/thick wall stubs never flip 90 deg.
                let err_x = (dx - prev_t).abs();
                let err_y = (dy - prev_t).abs();
                err_x + 1e-4 < err_y
            } else {
                dx < dy
            };
            let half = 0.5 * thickness_m;
            if thickness_on_x {
                ([cx - half, min_m[1], min_m[2]], [cx + half, max_m[1], max_m[2]])
            } else {
                ([min_m[0], cy - half, min_m[2]], [max_m[0], cy + half, max_m[2]])
            }
        }
        CompoundHostCategory::Floor => {
            // Anchor Finished Floor Level (FFL = max_m[2]) and grow slab depth downward.
            ([min_m[0], min_m[1], max_m[2] - thickness_m], [max_m[0], max_m[1], max_m[2]])
        }
        CompoundHostCategory::Roof | CompoundHostCategory::Ceiling => {
            // Anchor underside / soffit (min_m[2]) and grow build-up upward.
            ([min_m[0], min_m[1], min_m[2]], [max_m[0], max_m[1], min_m[2] + thickness_m])
        }
    }
}

fn invalidate_phase126_and_capture(
    cat: &mut StudioCatalog,
    id: u32,
    removed_joins: &mut Vec<((u32, u32), GeometryJoinRecord)>,
    removed_attachments: &mut Vec<((u32, String), WallAttachmentRecord)>,
    removed_csg_meshes: &mut Vec<(u32, StudioCsgVoidMeshRecord)>,
) {
    let mut stale_join_keys = Vec::new();
    let mut partner_mesh_ids = Vec::new();
    for (&pair, rec) in &cat.geometry_joins {
        if pair.0 == id || pair.1 == id {
            stale_join_keys.push(pair);
            if rec.cut_element_id != id {
                partner_mesh_ids.push(rec.cut_element_id);
            }
        }
    }
    for k in stale_join_keys {
        if let Some(rec) = cat.geometry_joins.remove(&k) {
            removed_joins.push((k, rec));
        }
    }
    let mut stale_att_keys = Vec::new();
    for (k, rec) in &cat.wall_attachments {
        if k.0 == id || rec.target_element_id == id {
            stale_att_keys.push(k.clone());
            if k.0 != id {
                partner_mesh_ids.push(k.0);
            }
        }
    }
    for k in stale_att_keys {
        if let Some(rec) = cat.wall_attachments.remove(&k) {
            removed_attachments.push((k, rec));
        }
    }
    for pid in partner_mesh_ids {
        if let Some(mesh) = cat.csg_void_meshes.remove(&pid) {
            removed_csg_meshes.push((pid, mesh));
        }
    }
}

fn collect_affected_worksets(
    writer: &revcraft_rvt_writer::RvtWriter,
    cat: &StudioCatalog,
    host_cats: &[CompoundHostCategory],
    element_ids: &[u32],
) -> BTreeSet<&'static str> {
    let mut ws = BTreeSet::new();
    for &hc in host_cats {
        ws.insert(workset_for_category(hc.to_category_id()));
    }
    let elem_cats: BTreeMap<u32, CategoryId> = writer.elements.iter().map(|e| (e.id, e.category)).collect();
    for &eid in element_ids {
        if let Some(&cid) = elem_cats.get(&eid) {
            ws.insert(workset_for_category(cid));
        }
        if let Some(&prev_aid) = cat.element_compound_assignments.get(&eid)
            && let Some(prev_asm) = cat.compound_assemblies.get(&prev_aid)
        {
            ws.insert(workset_for_category(prev_asm.host_category.to_category_id()));
        }
        for &(a, b) in cat.geometry_joins.keys() {
            if a == eid || b == eid {
                let other = if a == eid { b } else { a };
                if let Some(&ocid) = elem_cats.get(&other) {
                    ws.insert(workset_for_category(ocid));
                }
            }
        }
        for (&(wid, _), att) in &cat.wall_attachments {
            if wid == eid || att.target_element_id == eid {
                if let Some(&wcid) = elem_cats.get(&wid) {
                    ws.insert(workset_for_category(wcid));
                }
                if let Some(&tcid) = elem_cats.get(&att.target_element_id) {
                    ws.insert(workset_for_category(tcid));
                }
            }
        }
    }
    ws
}

fn check_worksets_free(state: &StudioState, user: &str, role: Role, worksets: &BTreeSet<&'static str>) -> Result<(), (StatusCode, String)> {
    for &ws in worksets {
        let _ = role;
        ensure_workset_not_locked_by_other(state, user, ws)?;
    }
    Ok(())
}

struct ApplyElementOutcome {
    mutations: Vec<CompoundElementMutation>,
    removed_joins: Vec<((u32, u32), GeometryJoinRecord)>,
    removed_attachments: Vec<((u32, String), WallAttachmentRecord)>,
    removed_csg_meshes: Vec<(u32, StudioCsgVoidMeshRecord)>,
}

fn apply_element_assignments(
    w: &mut revcraft_rvt_writer::RvtWriter,
    cat: &mut StudioCatalog,
    element_ids: &[u32],
    assembly: Option<&CompoundAssemblyRecord>,
    sync_thickness: bool,
) -> Result<ApplyElementOutcome, (StatusCode, String)> {
    let mut seen = BTreeSet::new();
    let mut unique_ids = Vec::with_capacity(element_ids.len());
    for &eid in element_ids {
        if eid == 0 {
            return Err((StatusCode::BAD_REQUEST, "element_id must be >= 1".to_string()));
        }
        if !seen.insert(eid) {
            continue;
        }
        let el = w.elements.iter().find(|e| e.id == eid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("element #{eid} not found")))?;
        if let Some(rec) = assembly {
            let expected = rec.host_category.to_category_id();
            if el.category != expected {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "element #{eid} category {:?} does not match assembly host_category {}",
                        el.category,
                        rec.host_category.as_str()
                    ),
                ));
            }
        }
        unique_ids.push(eid);
    }

    let native_yaws = build_native_yaw_map(w);
    let mut mutations = Vec::with_capacity(unique_ids.len());
    let mut removed_joins = Vec::new();
    let mut removed_attachments = Vec::new();
    let mut removed_csg_meshes = Vec::new();

    for eid in unique_ids {
        let idx =
            w.elements.iter().position(|e| e.id == eid).ok_or_else(|| (StatusCode::NOT_FOUND, format!("element #{eid} not found")))?;
        let before_element = w.elements[idx].clone();
        let before_transform = w.element_transforms.iter().find(|t| t.element_id == eid).cloned();
        let before_meta = cat.element_meta.get(&eid).cloned();
        let before_assignment = cat.element_compound_assignments.get(&eid).copied();

        let mut after_element = before_element.clone();
        let mut after_transform = before_transform.clone();
        let after_meta = before_meta.clone();
        let after_assignment = assembly.map(|a| a.id);

        if let Some(rec) = assembly {
            let prev_thickness_m =
                before_assignment.and_then(|aid| cat.compound_assemblies.get(&aid)).map(|a| a.total_thickness_mm / 1000.0);
            let yaw = resolve_element_yaw_rad_with_map(&native_yaws, cat, eid);
            cat.element_compound_assignments.insert(eid, rec.id);
            let core_mat = primary_core_material(rec);
            let cur_min_m = [ft_to_m(before_element.bbox.min[0]), ft_to_m(before_element.bbox.min[1]), ft_to_m(before_element.bbox.min[2])];
            let cur_max_m = [ft_to_m(before_element.bbox.max[0]), ft_to_m(before_element.bbox.max[1]), ft_to_m(before_element.bbox.max[2])];
            let (new_min_m, new_max_m) = if sync_thickness {
                let thickness_m = rec.total_thickness_mm / 1000.0;
                let (nmin, nmax) = compute_synced_bbox(&before_element, rec.host_category, thickness_m, yaw, prev_thickness_m);
                let bbox_changed = (0..3).any(|i| (nmin[i] - cur_min_m[i]).abs() > 1e-6 || (nmax[i] - cur_max_m[i]).abs() > 1e-6);
                if bbox_changed {
                    after_element.bbox.min = [m_to_ft(nmin[0]), m_to_ft(nmin[1]), m_to_ft(nmin[2])];
                    after_element.bbox.max = [m_to_ft(nmax[0]), m_to_ft(nmax[1]), m_to_ft(nmax[2])];
                    w.elements[idx] = after_element.clone();
                    invalidate_phase126_and_capture(cat, eid, &mut removed_joins, &mut removed_attachments, &mut removed_csg_meshes);
                }
                (nmin, nmax)
            } else {
                (cur_min_m, cur_max_m)
            };

            let mut trf = before_transform.clone().unwrap_or(ElementTransformRecord {
                element_id: eid,
                category: before_element.category,
                partition_id: 21,
                bbox_min_m: new_min_m,
                bbox_max_m: new_max_m,
                yaw_rad: yaw,
                slope_deg: 0.0,
                arc_sagitta_m: 0.0,
                cantilever_m: 0.0,
                material_id: None,
                material_name: String::new(),
            });
            trf.bbox_min_m = new_min_m;
            trf.bbox_max_m = new_max_m;
            trf.yaw_rad = yaw;
            trf.material_name = core_mat;
            if let Some(slot) = w.element_transforms.iter_mut().find(|t| t.element_id == eid) {
                *slot = trf.clone();
            } else {
                w.element_transforms.push(trf.clone());
            }
            after_transform = Some(trf);
        } else {
            if before_assignment.is_none() {
                // No-op unassign: skip recording an empty mutation
                continue;
            }
            cat.element_compound_assignments.remove(&eid);
        }

        mutations.push(CompoundElementMutation {
            element_id: eid,
            before_element,
            after_element,
            before_transform,
            after_transform,
            before_meta,
            after_meta,
            before_assignment,
            after_assignment,
        });
    }

    Ok(ApplyElementOutcome { mutations, removed_joins, removed_attachments, removed_csg_meshes })
}

pub(crate) async fn post_compound_assembly_upsert(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CompoundAssemblyUpsertRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    upsert_compound_assembly_inner(&state, &principal.user, role, req).await.map(Json)
}

pub(crate) async fn post_compound_assembly_assign(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CompoundAssemblyAssignRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Editor)?;
    assign_compound_assembly_inner(&state, &principal.user, role, req).await.map(Json)
}

pub(crate) async fn get_compound_assemblies_list(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Query(q): Query<CompoundAssemblyListQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role_with_member_role(&state, &headers, Role::Viewer)?;
    list_compound_assemblies_inner(&state, q.host_category).map(Json)
}

pub(crate) async fn upsert_compound_assembly_inner(
    state: &StudioState,
    user: &str,
    role: Role,
    req: CompoundAssemblyUpsertRequest,
) -> Result<Value, (StatusCode, String)> {
    if req.apply_to_element_ids.len() > MAX_ASSIGN_TARGETS_PER_CALL {
        return Err((StatusCode::BAD_REQUEST, format!("apply_to_element_ids exceeds max {MAX_ASSIGN_TARGETS_PER_CALL}")));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let (assembly_id, before_assembly) = if let Some(req_id) = req.id {
        if req_id == 0 {
            return Err((StatusCode::BAD_REQUEST, "assembly id must be >= 1".to_string()));
        }
        let existing = cat
            .compound_assemblies
            .get(&req_id)
            .cloned()
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("compound assembly #{req_id} not found")))?;
        // Cannot change host_category if elements are currently assigned
        if existing.host_category != req.host_category {
            let live_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
            let has_assigned = cat.element_compound_assignments.iter().any(|(eid, &aid)| aid == req_id && live_ids.contains(eid));
            if has_assigned {
                return Err((
                    StatusCode::CONFLICT,
                    format!("cannot change host_category of assembly #{req_id} while elements are assigned"),
                ));
            }
        }
        (req_id, Some(existing))
    } else {
        if cat.compound_assemblies.len() >= MAX_COMPOUND_ASSEMBLIES {
            return Err((StatusCode::TOO_MANY_REQUESTS, format!("compound assembly cap ({MAX_COMPOUND_ASSEMBLIES}) reached")));
        }
        let next_id = cat.next_compound_assembly_id.max(1);
        (next_id, None)
    };

    let record = validate_and_build_record(assembly_id, &req)?;

    // Reject duplicate case-insensitive assembly names across different IDs
    let name_lower = record.name.to_ascii_lowercase();
    if cat.compound_assemblies.values().any(|existing| existing.id != assembly_id && existing.name.to_ascii_lowercase() == name_lower) {
        return Err((StatusCode::CONFLICT, format!("compound assembly named '{}' already exists", record.name)));
    }

    // Collect worksets for old+new host categories + explicit apply_to_element_ids + all already-assigned live elements on update
    let mut target_ids: Vec<u32> = Vec::with_capacity(req.apply_to_element_ids.len());
    let mut seen_targets = BTreeSet::new();
    for &eid in &req.apply_to_element_ids {
        if seen_targets.insert(eid) {
            target_ids.push(eid);
        }
    }
    if before_assembly.is_some() {
        let live_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();
        for (&eid, &aid) in &cat.element_compound_assignments {
            if aid == assembly_id && live_ids.contains(&eid) && seen_targets.insert(eid) {
                target_ids.push(eid);
            }
        }
    }
    if target_ids.len() > MAX_SYNC_TARGETS_PER_UPDATE {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("update affects {} elements, exceeding max {MAX_SYNC_TARGETS_PER_UPDATE}", target_ids.len()),
        ));
    }

    let mut host_cats = vec![record.host_category];
    if let Some(ref prev) = before_assembly
        && prev.host_category != record.host_category
    {
        host_cats.push(prev.host_category);
    }
    let ws_set = collect_affected_worksets(&w, &cat, &host_cats, &target_ids);
    check_worksets_free(state, user, role, &ws_set)?;

    let outcome = apply_element_assignments(&mut w, &mut cat, &target_ids, Some(&record), req.sync_thickness)?;

    if before_assembly.is_none() {
        cat.next_compound_assembly_id = assembly_id.saturating_add(1);
    }
    cat.compound_assemblies.insert(assembly_id, record.clone());

    let applied_element_ids: Vec<u32> = outcome.mutations.iter().map(|m| m.element_id).collect();
    let applied_count = applied_element_ids.len();

    hist.push_undo(StudioCommand::CompoundAssemblyUpdated(Box::new(CompoundAssemblyUndoPayload {
        assembly_id: Some(assembly_id),
        before_assembly,
        after_assembly: Some(record.clone()),
        element_mutations: outcome.mutations,
        removed_joins: outcome.removed_joins,
        removed_attachments: outcome.removed_attachments,
        removed_csg_meshes: outcome.removed_csg_meshes,
        worksets: ws_set.into_iter().collect(),
    })));
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());

    Ok(json!({
        "ok": true,
        "assembly": record,
        "applied_element_ids": applied_element_ids,
        "applied_count": applied_count,
        "undo_depth": undo_depth,
        "redo_depth": redo_depth
    }))
}

pub(crate) async fn assign_compound_assembly_inner(
    state: &StudioState,
    user: &str,
    role: Role,
    req: CompoundAssemblyAssignRequest,
) -> Result<Value, (StatusCode, String)> {
    if req.element_ids.is_empty() || req.element_ids.len() > MAX_ASSIGN_TARGETS_PER_CALL {
        return Err((StatusCode::BAD_REQUEST, format!("element_ids must contain 1..={MAX_ASSIGN_TARGETS_PER_CALL} entries")));
    }

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    let assembly = if let Some(aid) = req.assembly_id {
        if aid == 0 {
            return Err((StatusCode::BAD_REQUEST, "assembly_id must be >= 1".to_string()));
        }
        Some(
            cat.compound_assemblies
                .get(&aid)
                .cloned()
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("compound assembly #{aid} not found")))?,
        )
    } else {
        None
    };

    let host_cats: Vec<CompoundHostCategory> = assembly.iter().map(|a| a.host_category).collect();
    let ws_set = collect_affected_worksets(&w, &cat, &host_cats, &req.element_ids);
    check_worksets_free(state, user, role, &ws_set)?;

    let outcome = apply_element_assignments(&mut w, &mut cat, &req.element_ids, assembly.as_ref(), req.sync_thickness)?;
    let assigned_element_ids: Vec<u32> = outcome.mutations.iter().map(|m| m.element_id).collect();
    let assigned_count = assigned_element_ids.len();

    if !outcome.mutations.is_empty() {
        hist.push_undo(StudioCommand::CompoundAssemblyUpdated(Box::new(CompoundAssemblyUndoPayload {
            assembly_id: None,
            before_assembly: None,
            after_assembly: None,
            element_mutations: outcome.mutations,
            removed_joins: outcome.removed_joins,
            removed_attachments: outcome.removed_attachments,
            removed_csg_meshes: outcome.removed_csg_meshes,
            worksets: ws_set.into_iter().collect(),
        })));
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());

    Ok(json!({
        "ok": true,
        "assembly_id": req.assembly_id,
        "assigned_element_ids": assigned_element_ids,
        "assigned_count": assigned_count,
        "undo_depth": undo_depth,
        "redo_depth": redo_depth
    }))
}

pub(crate) fn list_compound_assemblies_inner(
    state: &StudioState,
    filter_host: Option<CompoundHostCategory>,
) -> Result<Value, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    let live_ids: BTreeSet<u32> = w.elements.iter().map(|e| e.id).collect();

    let mut assemblies = Vec::new();
    let mut total_assigned_elements = 0usize;
    for rec in cat.compound_assemblies.values() {
        if let Some(hc) = filter_host
            && rec.host_category != hc
        {
            continue;
        }
        let assigned_element_ids: Vec<u32> = cat
            .element_compound_assignments
            .iter()
            .filter_map(|(&eid, &aid)| (aid == rec.id && live_ids.contains(&eid)).then_some(eid))
            .collect();
        total_assigned_elements += assigned_element_ids.len();
        assemblies.push(json!({
            "assembly": rec,
            "assigned_element_ids": assigned_element_ids,
            "assigned_count": assigned_element_ids.len()
        }));
    }

    Ok(json!({
        "ok": true,
        "assemblies": assemblies,
        "total_assemblies": assemblies.len(),
        "total_assigned_elements": total_assigned_elements
    }))
}

pub(crate) async fn mcp_compound_assembly_upsert(
    state: &StudioState,
    user: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    let req: CompoundAssemblyUpsertRequest = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_compound_assembly_upsert args: {e}")))?;
    upsert_compound_assembly_inner(state, user, role, req).await
}

pub(crate) async fn mcp_compound_assembly_assign(
    state: &StudioState,
    user: &str,
    role: Role,
    args: Value,
) -> Result<Value, (StatusCode, String)> {
    if !args.as_object().is_some_and(|o| o.contains_key("assembly_id")) {
        return Err((
            StatusCode::BAD_REQUEST,
            "assembly_id is required (pass integer >= 1 to assign, or explicit null to unassign)".to_string(),
        ));
    }
    let req: CompoundAssemblyAssignRequest = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_compound_assembly_assign args: {e}")))?;
    assign_compound_assembly_inner(state, user, role, req).await
}

pub(crate) async fn mcp_compound_assembly_list(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let q: CompoundAssemblyListQuery = serde_json::from_value(args)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_compound_assembly_list args: {e}")))?;
    list_compound_assemblies_inner(state, q.host_category)
}

fn escape_step_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' | '\n' => out.push(' '),
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("''"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c if !c.is_control() => {
                let mut buf = [0u16; 2];
                let units = c.encode_utf16(&mut buf);
                out.push_str("\\X2\\");
                for &u in units.iter() {
                    let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{u:04X}"));
                }
                out.push_str("\\X0\\");
            }
            _ => {}
        }
    }
    out
}

fn deterministic_compound_ifc_guid(asm_id: u32, name: &str) -> String {
    const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(asm_id).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4 ^ u64::from(asm_id).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    for (i, &b) in name.as_bytes().iter().enumerate() {
        h1 = (h1 ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2 ^ u64::from(b).wrapping_add(i as u64)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut raw = [0u8; 16];
    raw[..8].copy_from_slice(&h1.to_be_bytes());
    raw[8..].copy_from_slice(&h2.to_be_bytes());
    // IFC GlobalId is 22 base64 chars representing 128 bits (first char encodes top 2 bits: 0..3)
    let mut out = String::with_capacity(22);
    out.push(ALPHABET[(raw[0] >> 6) as usize] as char);
    let mut acc: u32 = u32::from(raw[0] & 0x3f);
    let mut bits: u32 = 6;
    for &byte in &raw[1..] {
        acc = (acc << 8) | u32::from(byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            out.push(ALPHABET[((acc >> bits) & 0x3f) as usize] as char);
        }
    }
    out
}

/// Enriches a base IFC4 STEP file with ISO 16739-1 `IFCMATERIAL`, `IFCMATERIALLAYER`,
/// `IFCMATERIALLAYERSET`, `IFCMATERIALLAYERSETUSAGE`, and `IFCRELASSOCIATESMATERIAL`
/// entities for all Phase 127 compound multi-layer assemblies and their assigned elements.
pub(crate) fn enrich_ifc4_with_compound_assemblies(step_text: &str, cat: &StudioCatalog) -> String {
    if cat.compound_assemblies.is_empty() {
        return step_text.to_string();
    }
    let mut max_step_id: u64 = 0;
    let mut elem_step_by_rvt_id: BTreeMap<u32, u64> = BTreeMap::new();
    let mut in_data = false;

    for raw_line in step_text.lines() {
        let line = raw_line.trim();
        if line == "DATA;" {
            in_data = true;
            continue;
        }
        if in_data && line == "ENDSEC;" {
            in_data = false;
            continue;
        }
        if !in_data || !line.starts_with('#') {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=')
            && let Ok(sid) = lhs[1..].trim().parse::<u64>()
        {
            if sid > max_step_id {
                max_step_id = sid;
            }
            if let Some(pos) = rhs.rfind(",'RVT-") {
                let after = &rhs[pos + 6..];
                if let Some(end) = after.find('\'')
                    && matches!(after.as_bytes().get(end + 1), Some(b',') | Some(b')'))
                    && let Ok(eid) = after[..end].parse::<u32>()
                {
                    elem_step_by_rvt_id.entry(eid).or_insert(sid);
                }
            }
        }
    }

    let mut next_id = max_step_id.saturating_add(1);
    let mut alloc = || {
        let id = next_id;
        next_id = next_id.saturating_add(1);
        id
    };

    let mut mat_ids: BTreeMap<String, u64> = BTreeMap::new();
    let mut extra_lines: Vec<String> = Vec::new();

    for (&asm_id, rec) in &cat.compound_assemblies {
        let mut layer_refs: Vec<String> = Vec::with_capacity(rec.layers.len());
        for layer in &rec.layers {
            let mat_key = layer.material_name.to_ascii_lowercase();
            let mat_sid = if let Some(&existing) = mat_ids.get(&mat_key) {
                existing
            } else {
                let mid = alloc();
                let safe_mat = escape_step_string(&layer.material_name);
                extra_lines.push(format!("#{mid}=IFCMATERIAL('{safe_mat}',$,$);"));
                mat_ids.insert(mat_key, mid);
                mid
            };
            let lid = alloc();
            let thick_m = layer.thickness_mm / 1000.0;
            let safe_lname = escape_step_string(&layer.name);
            let cat_str = match layer.function {
                CompoundLayerFunction::Structure => "Structure",
                CompoundLayerFunction::Substrate => "Substrate",
                CompoundLayerFunction::ThermalAir => "ThermalAir",
                CompoundLayerFunction::Membrane => "Membrane",
                CompoundLayerFunction::Finish1 => "Finish1",
                CompoundLayerFunction::Finish2 => "Finish2",
            };
            extra_lines.push(format!("#{lid}=IFCMATERIALLAYER(#{mat_sid},{thick_m:.6},.F.,'{safe_lname}',$,'{cat_str}',$);"));
            layer_refs.push(format!("#{lid}"));
        }

        let set_sid = alloc();
        let safe_name = escape_step_string(&rec.name);
        extra_lines.push(format!("#{set_sid}=IFCMATERIALLAYERSET(({}),'{safe_name}',$);", layer_refs.join(",")));

        let mut assigned_steps: Vec<u64> = cat
            .element_compound_assignments
            .iter()
            .filter_map(|(&eid, &aid)| if aid == asm_id { elem_step_by_rvt_id.get(&eid).copied() } else { None })
            .collect();
        assigned_steps.sort_unstable();
        assigned_steps.dedup();

        if !assigned_steps.is_empty() {
            let dir_enum = match rec.host_category {
                CompoundHostCategory::Wall => ".AXIS2.",
                CompoundHostCategory::Floor | CompoundHostCategory::Roof | CompoundHostCategory::Ceiling => ".AXIS3.",
            };
            let total_m = rec.total_thickness_mm / 1000.0;
            let offset_m = match rec.host_category {
                CompoundHostCategory::Wall => -0.5 * total_m,
                CompoundHostCategory::Floor => -total_m,
                CompoundHostCategory::Roof | CompoundHostCategory::Ceiling => 0.0,
            };
            let usage_sid = alloc();
            extra_lines.push(format!("#{usage_sid}=IFCMATERIALLAYERSETUSAGE(#{set_sid},{dir_enum},.POSITIVE.,{offset_m:.6},$);"));
            let rel_sid = alloc();
            let guid = deterministic_compound_ifc_guid(asm_id, &rec.name);
            let elem_list = assigned_steps.iter().map(|s| format!("#{s}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!(
                "#{rel_sid}=IFCRELASSOCIATESMATERIAL('{guid}',$,'{safe_name}','Compound multi-layer assembly',({elem_list}),#{usage_sid});"
            ));
        }
    }

    if extra_lines.is_empty() {
        return step_text.to_string();
    }

    // Insert right before the ENDSEC; that closes DATA;
    let mut out = String::with_capacity(step_text.len() + extra_lines.len() * 96);
    let mut seen_data = false;
    let mut inserted = false;
    for line in step_text.lines() {
        let trimmed = line.trim();
        if trimmed == "DATA;" {
            seen_data = true;
        }
        if seen_data && !inserted && trimmed == "ENDSEC;" {
            for extra in &extra_lines {
                out.push_str(extra);
                out.push('\n');
            }
            inserted = true;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}
