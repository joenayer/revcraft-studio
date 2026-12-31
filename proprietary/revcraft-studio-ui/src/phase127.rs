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
    let mut superseded_mat_steps: BTreeSet<u64> = BTreeSet::new();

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
            .filter_map(|(&eid, &aid)| {
                if aid == asm_id { elem_step_by_rvt_id.get(&eid).copied().filter(|sid| !superseded_mat_steps.contains(sid)) } else { None }
            })
            .collect();
        assigned_steps.sort_unstable();
        assigned_steps.dedup();

        if !assigned_steps.is_empty() {
            for &sid in &assigned_steps {
                superseded_mat_steps.insert(sid);
            }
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

    // Rewrite or drop superseded base IFCRELASSOCIATESMATERIAL lines so every element
    // obeys ISO 16739-1 IfcBuildingElement.MaxOneMaterialAssociation (<= 1 material rel),
    // then insert compound assembly entities right before the ENDSEC; that closes DATA;.
    let mut out = String::with_capacity(step_text.len() + extra_lines.len() * 96);
    let mut seen_data = false;
    let mut in_data_out = false;
    let mut inserted = false;
    for line in step_text.lines() {
        let trimmed = line.trim();
        if trimmed == "DATA;" {
            seen_data = true;
            in_data_out = true;
        }
        if seen_data && !inserted && trimmed == "ENDSEC;" {
            for extra in &extra_lines {
                out.push_str(extra);
                out.push('\n');
            }
            inserted = true;
            in_data_out = false;
        }
        if in_data_out
            && !superseded_mat_steps.is_empty()
            && trimmed.starts_with('#')
            && let Some((lhs, rhs)) = trimmed.split_once('=')
        {
            let rhs_t = rhs.trim();
            let etype = rhs_t.split('(').next().unwrap_or("").trim();
            if etype.eq_ignore_ascii_case("IFCRELASSOCIATESMATERIAL")
                && let Some(args) = split_step_top_level_args(rhs_t)
                && args.len() >= 6
            {
                let related = extract_step_refs_quote_comment_aware(args[4]);
                if related.iter().any(|r| superseded_mat_steps.contains(r)) {
                    let mut kept: Vec<u64> = Vec::with_capacity(related.len());
                    let mut seen_kept: BTreeSet<u64> = BTreeSet::new();
                    for r in related {
                        if !superseded_mat_steps.contains(&r) && seen_kept.insert(r) {
                            kept.push(r);
                        }
                    }
                    if kept.is_empty() {
                        // All targets are now bound via compound IfcMaterialLayerSetUsage;
                        // omit obsolete base relation (IfcRelAssociates.RelatedObjects is SET [1:?]).
                        continue;
                    }
                    let kept_list = kept.iter().map(|r| format!("#{r}")).collect::<Vec<_>>().join(",");
                    let lhs_t = lhs.trim();
                    let a0 = args[0].trim();
                    let a1 = args[1].trim();
                    let a2 = args[2].trim();
                    let a3 = args[3].trim();
                    let a5 = args[5].trim();
                    out.push_str(&format!("{lhs_t}=IFCRELASSOCIATESMATERIAL({a0},{a1},{a2},{a3},({kept_list}),{a5});\n"));
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Extracts `#<id>` entity references from a STEP fragment while skipping single-quoted string
/// literals (including `''` escapes) and ISO 10303-21 `/* ... */` block comments.
pub(crate) fn extract_step_refs_quote_comment_aware(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if !in_str && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(id) = s[start..end].parse::<u64>()
            {
                out.push(id);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// Splits the top-level comma-separated attribute list of a STEP entity RHS
/// (`IFCTYPE(arg0, arg1, ...);`) while respecting single-quoted strings, `''` escapes,
/// `/* ... */` comments, and nested parentheses.
pub(crate) fn split_step_top_level_args(rhs: &str) -> Option<Vec<&str>> {
    let open = rhs.find('(')?;
    let bytes = rhs.as_bytes();
    let mut in_str = false;
    let mut depth: usize = 0;
    let mut close_idx: Option<usize> = None;
    let mut args = Vec::new();
    let mut start = open + 1;
    let mut i = open + 1;
    while i < bytes.len() {
        if !in_str && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        args.push(rhs[start..i].trim());
                        close_idx = Some(i);
                        break;
                    }
                    depth -= 1;
                }
                b',' if depth == 0 => {
                    args.push(rhs[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    close_idx.map(|_| args)
}

/// Parses a single STEP entity reference argument (`#123`), returning `None` for `$`, `*`, or lists.
pub(crate) fn parse_single_step_ref(arg: &str) -> Option<u64> {
    let t = arg.trim();
    let rest = t.strip_prefix('#')?;
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) { rest.parse::<u64>().ok() } else { None }
}

pub(crate) fn unquote_step_simple_str(arg: &str) -> Option<&str> {
    let t = arg.trim();
    t.strip_prefix('\'')?.strip_suffix('\'')
}

fn unquote_step_str_unescaped(arg: &str) -> Option<String> {
    unquote_step_simple_str(arg).map(|s| s.replace("''", "'"))
}

fn axis_junction(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    let (alo, ahi) = if a0 <= a1 { (a0, a1) } else { (a1, a0) };
    let (blo, bhi) = if b0 <= b1 { (b0, b1) } else { (b1, b0) };
    let ov_lo = alo.max(blo);
    let ov_hi = ahi.min(bhi);
    if ov_lo <= ov_hi {
        0.5 * (ov_lo + ov_hi)
    } else if ahi < blo {
        0.5 * (ahi + blo)
    } else {
        0.5 * (bhi + alo)
    }
}

fn append_refs_to_step_line(line: &str, list_arg_idx: usize, new_refs: &[u64]) -> Option<String> {
    let (lhs, rhs) = line.trim().split_once('=')?;
    let etype = rhs.split_once('(')?.0.trim();
    let mut args: Vec<String> = split_step_top_level_args(rhs)?.into_iter().map(ToString::to_string).collect();
    if list_arg_idx >= args.len() {
        return None;
    }
    let mut refs = extract_step_refs_quote_comment_aware(&args[list_arg_idx]);
    let mut seen: BTreeSet<u64> = refs.iter().copied().collect();
    let mut added = false;
    for &r in new_refs {
        if seen.insert(r) {
            refs.push(r);
            added = true;
        }
    }
    if !added {
        return Some(line.to_string());
    }
    let csv = refs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
    args[list_arg_idx] = format!("({csv})");
    Some(format!("{lhs}={etype}({});", args.join(",")))
}

fn bbox_arr_finite(min_m: [f64; 3], max_m: [f64; 3]) -> bool {
    min_m.iter().all(|v| v.is_finite()) && max_m.iter().all(|v| v.is_finite())
}

/// Full Studio IFC4 semantic enrichment (Phase 127 + Wave 3):
/// 1. Phase 127 `IFCMATERIALLAYERSET` / `IFCMATERIALLAYERSETUSAGE` / `IFCRELASSOCIATESMATERIAL`
/// 2. ISO 16739-1 Opening/Void/Fill triad:
///    - `IFCOPENINGELEMENT` (with 3D `IFCLOCALPLACEMENT` + `IFCPRODUCTDEFINITIONSHAPE`, yaw-aligned
///      for oblique walls, idempotent via `Tag`, never in `IFCRELCONTAINEDINSPATIALSTRUCTURE`)
///    - `IFCRELVOIDSELEMENT(#wall, #opening)`
///    - `IFCRELFILLSELEMENT(#opening, #door_or_window)` for filled hosted + spatially matched Doors/Windows
///    - Unfilled `IFCOPENINGELEMENT` + `IFCRELVOIDSELEMENT` (no `IFCRELFILLSELEMENT`) for Phase 70 `StudioWallOpening`
/// 3. Net wall quantities (`NetSideArea`, `NetVolume`, WR22 >= 0.0, `UniqueQuantityNames`, shared-Qto
///    safe cloning, empty `()` list safe) inside every wall's `Qto_WallBaseQuantities`, matching
///    `revcraft_material_takeoff` exactly.
pub(crate) fn enrich_ifc4_with_studio_semantics(step_text: &str, writer: &revcraft_rvt_writer::RvtWriter, cat: &StudioCatalog) -> String {
    let base = enrich_ifc4_with_compound_assemblies(step_text, cat);

    let mut max_step_id: u64 = 0;
    let mut elem_step_by_rvt_id: BTreeMap<u32, u64> = BTreeMap::new();
    let mut existing_opening_tags: BTreeSet<String> = BTreeSet::new();
    let mut local_placement_ids: BTreeSet<u64> = BTreeSet::new();
    let mut geom_ctx_id: Option<u64> = None;
    let mut project_sid: Option<u64> = None;
    let mut bldg_sid: Option<u64> = None;
    let mut bldg_pl_candidate: Option<u64> = None;
    let mut default_storey_pl_candidate: Option<u64> = None;
    let mut qto_wall_ids: BTreeSet<u64> = BTreeSet::new();
    let mut qto_existing_qty_refs: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut qty_entity_names: BTreeMap<u64, String> = BTreeMap::new();
    // (rel_sid, related_objects, relating_qto_id)
    let mut rel_defines_qto_rows: Vec<(u64, Vec<u64>, u64)> = Vec::new();
    let mut existing_pset_names_by_sid: BTreeMap<u64, String> = BTreeMap::new();
    let mut existing_qto_names_by_sid: BTreeMap<u64, String> = BTreeMap::new();
    let mut existing_typed_occurrences: BTreeSet<u64> = BTreeSet::new();
    let mut existing_agg_children_by_parent: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    let mut raw_stair_rhs_by_sid: BTreeMap<u64, String> = BTreeMap::new();
    let mut qto_col_beam_ids: BTreeSet<u64> = BTreeSet::new();
    let mut pds_rep_refs_by_sid: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut default_storey_sid: Option<u64> = None;
    let mut elem_storey_by_sid: BTreeMap<u64, u64> = BTreeMap::new();
    let mut existing_nests_parents: BTreeSet<u64> = BTreeSet::new();
    let mut existing_dist_sys_ids: BTreeSet<u64> = BTreeSet::new();
    let mut rel_assigns_group_rows: Vec<(Vec<u64>, u64)> = Vec::new();
    let mut existing_curtain_wall_tags: BTreeSet<String> = BTreeSet::new();
    let mut all_space_sids: Vec<(u64, String, String)> = Vec::new();
    let mut all_zone_sids: Vec<(u64, String)> = Vec::new();
    let mut raw_roof_rhs_by_sid: BTreeMap<u64, String> = BTreeMap::new();
    let mut existing_wave7_tags: BTreeSet<String> = BTreeSet::new();
    let mut dist_sys_sid_by_enum: BTreeMap<String, u64> = BTreeMap::new();
    let mut existing_guids: BTreeSet<String> = BTreeSet::new();
    let mut existing_type_by_entity_predef: BTreeMap<(String, String), u64> = BTreeMap::new();
    let mut existing_rel_type_by_relating: BTreeMap<u64, (u64, String)> = BTreeMap::new();
    let mut existing_rel_group_by_group: BTreeMap<u64, (u64, String)> = BTreeMap::new();
    let mut existing_rel_agg_by_parent: BTreeMap<u64, (u64, String)> = BTreeMap::new();
    // Wave 8 scanner state: Grids, Railings, Ramps, Mapped Types, Classifications
    let mut existing_grid_count: usize = 0;
    let mut existing_wave8_tags: BTreeSet<String> = BTreeSet::new();
    let mut existing_railing_sids: Vec<(u64, String, String)> = Vec::new();
    let mut existing_mapped_typed_sids: BTreeMap<(String, String), Vec<u64>> = BTreeMap::new();
    let mut raw_typed_occ_rhs_by_sid: BTreeMap<u64, (String, usize)> = BTreeMap::new();
    let mut existing_penum_element_status_sid: Option<u64> = None;
    let mut existing_classification_sid: Option<u64> = None;
    let mut existing_cls_ref_by_code: BTreeMap<String, u64> = BTreeMap::new();
    let mut existing_classified_objects: BTreeSet<u64> = BTreeSet::new();
    let mut existing_rel_cls_by_ref: BTreeMap<u64, (u64, String)> = BTreeMap::new();
    let mut existing_rel_cls_pairs: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut all_classifiable_products: Vec<(u64, String)> = Vec::new();
    // Wave 9 scanner state: Georeferencing, Structural Profiles/Constituents, Construction Phasing
    let mut length_unit_sid: Option<u64> = None;
    let mut existing_projected_crs: Option<(u64, String)> = None;
    let mut existing_map_conversion_ctx_sids: BTreeSet<u64> = BTreeSet::new();
    let mut existing_material_by_name: BTreeMap<String, u64> = BTreeMap::new();
    let mut rich_material_def_sids: BTreeSet<u64> = BTreeSet::new();
    let mut existing_mat_rel_rows: Vec<(Vec<u64>, u64)> = Vec::new();
    let mut elem_name_by_sid: BTreeMap<u64, String> = BTreeMap::new();
    let mut rvt_id_by_step_sid: BTreeMap<u64, u32> = BTreeMap::new();
    let mut existing_work_plan_sid: Option<u64> = None;
    let mut existing_work_schedule_sids: Vec<u64> = Vec::new();
    // Wave 10 scanner state: Building Systems, Electrical Circuits, 5D Cost BoQ & Monetary Units
    let mut unit_assignment_row: Option<(u64, String)> = None;
    let mut existing_monetary_unit_by_curr: BTreeMap<String, u64> = BTreeMap::new();
    let mut existing_building_system_types: BTreeSet<String> = BTreeSet::new();
    let mut existing_dist_circuit_names: BTreeSet<String> = BTreeSet::new();
    let mut existing_cost_schedule_sid: Option<u64> = None;
    let mut existing_cost_value_rows: Vec<(u64, String)> = Vec::new();
    let mut existing_cost_item_rows: Vec<(u64, String)> = Vec::new();
    let mut existing_rel_ctrl_by_target: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    // Wave 11 scanner state: BEM Space Boundaries, COBie Assets/Docs, Structural Analytical Model
    let mut existing_space_boundaries: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut existing_asset_names: BTreeSet<String> = BTreeSet::new();
    let mut existing_doc_ref_ids: BTreeSet<String> = BTreeSet::new();
    let mut has_structural_analysis_model = false;
    let mut existing_si_unit_by_type: BTreeMap<String, (u64, String, String)> = BTreeMap::new();
    let mut existing_derived_unit_types: BTreeSet<String> = BTreeSet::new();
    let mut maintainable_type_rows: Vec<(u64, String, String)> = Vec::new();
    // Wave 12 scanner state: Rebar, Steel Connections, Assemblies, Model Groups, Site TIN Terrain
    let mut site_sid: Option<u64> = None;
    let mut existing_rel_connects_elements: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut existing_group_names_lc: BTreeSet<String> = BTreeSet::new();
    let mut existing_tess_shape_rep_sids: BTreeSet<u64> = BTreeSet::new();
    let mut pds_rep_refs: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    // Wave 13 scanner state: Area Plans/Zones, Design Options, RVT Links, CSI Keynotes, Fabrication Spools
    let mut existing_zone_names_lc: BTreeSet<String> = BTreeSet::new();
    let mut existing_spatial_zone_sid_by_name_lc: BTreeMap<String, u64> = BTreeMap::new();
    let mut existing_keynote_cls_sid: Option<u64> = None;
    let mut existing_cls_ref_rows: Vec<(u64, String, Option<u64>)> = Vec::new();
    let mut assembly_sid_by_code_uc: BTreeMap<String, u64> = BTreeMap::new();
    let mut assembly_sid_by_name_lc: BTreeMap<String, u64> = BTreeMap::new();
    let mut origin_pt3d_sids: BTreeSet<u64> = BTreeSet::new();
    let mut identity_ax3d_sids: BTreeSet<u64> = BTreeSet::new();
    let mut existing_world_identity_pl_sid: Option<u64> = None;
    // Wave 14/15 scanner state: Building Pads, Revision Clouds, MEP Hydraulics, Point Clouds, Title Blocks, 2D Annotations, Electrical Panels & Constraints
    let mut existing_wave14_tags: BTreeSet<String> = BTreeSet::new();
    let mut existing_annotation_names_lc: BTreeSet<String> = BTreeSet::new();
    let mut existing_doc_info_sid_by_id: BTreeMap<String, u64> = BTreeMap::new();
    let mut existing_doc_ref_sid_by_id: BTreeMap<String, u64> = BTreeMap::new();
    let mut existing_wave15_panel_tags: BTreeSet<String> = BTreeSet::new();
    let mut existing_dist_sys_names_lc: BTreeSet<String> = BTreeSet::new();
    let mut existing_metric_names_lc: BTreeSet<String> = BTreeSet::new();
    let mut existing_connects_ports_names_lc: BTreeSet<String> = BTreeSet::new();

    let mut in_data = false;
    for raw_line in base.lines() {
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
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let Ok(sid) = lhs[1..].trim().parse::<u64>() else {
            continue;
        };
        if sid > max_step_id {
            max_step_id = sid;
        }
        let etype = rhs.split_once('(').map(|(t, _)| t.trim()).unwrap_or("");
        if (etype.eq_ignore_ascii_case("IFCSLAB") || etype.eq_ignore_ascii_case("IFCGEOGRAPHICELEMENT"))
            && let Some(args) = split_step_top_level_args(rhs)
            && let Some(tag) = args.get(7).and_then(|a| unquote_step_simple_str(a))
            && (tag.starts_with("REVCRAFT_PAD:") || tag.starts_with("REVCRAFT_PC:"))
        {
            existing_wave14_tags.insert(tag.to_string());
        }
        if etype.eq_ignore_ascii_case("IFCELECTRICDISTRIBUTIONBOARD")
            && let Some(args) = split_step_top_level_args(rhs)
            && let Some(tag) = args.get(7).and_then(|a| unquote_step_simple_str(a))
            && tag.to_ascii_lowercase().starts_with("revcraft_panel:")
        {
            existing_wave15_panel_tags.insert(tag.to_ascii_lowercase());
        }
        if etype.eq_ignore_ascii_case("IFCMETRIC")
            && let Some(args) = split_step_top_level_args(rhs)
            && let Some(mname) = args.first().and_then(|a| unquote_step_simple_str(a))
        {
            existing_metric_names_lc.insert(mname.to_ascii_lowercase());
        }
        if etype.eq_ignore_ascii_case("IFCRELCONNECTSPORTS")
            && let Some(args) = split_step_top_level_args(rhs)
            && let Some(ename) = args.get(2).and_then(|a| unquote_step_str_unescaped(a))
        {
            existing_connects_ports_names_lc.insert(ename.trim().to_ascii_lowercase());
        }
        if etype.eq_ignore_ascii_case("IFCLOCALPLACEMENT") {
            local_placement_ids.insert(sid);
        } else if project_sid.is_none() && etype.eq_ignore_ascii_case("IFCPROJECT") {
            project_sid = Some(sid);
        } else if geom_ctx_id.is_none() && etype.eq_ignore_ascii_case("IFCGEOMETRICREPRESENTATIONCONTEXT") {
            geom_ctx_id = Some(sid);
        } else if etype.eq_ignore_ascii_case("IFCBUILDING") {
            if bldg_sid.is_none() {
                bldg_sid = Some(sid);
            }
            // IFCBUILDING(GlobalId, OwnerHistory, Name, Description, ObjectType, ObjectPlacement, ...)
            if bldg_pl_candidate.is_none()
                && let Some(args) = split_step_top_level_args(rhs)
                && let Some(pl_arg) = args.get(5)
                && let Some(pl) = parse_single_step_ref(pl_arg)
            {
                bldg_pl_candidate = Some(pl);
            }
        } else if etype.eq_ignore_ascii_case("IFCPROPERTYENUMERATION") {
            if existing_penum_element_status_sid.is_none()
                && let Some(args) = split_step_top_level_args(rhs)
                && args.first().and_then(|a| unquote_step_simple_str(a)) == Some("PEnum_ElementStatus")
            {
                existing_penum_element_status_sid = Some(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCELEMENTQUANTITY") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(qname) = args.get(2).and_then(|a| unquote_step_simple_str(a))
            {
                existing_qto_names_by_sid.insert(sid, qname.to_string());
                if qname == "Qto_WallBaseQuantities" {
                    qto_wall_ids.insert(sid);
                    let qty_refs = args.get(5).map(|a| extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
                    qto_existing_qty_refs.insert(sid, qty_refs);
                } else if qname == "Qto_ColumnBaseQuantities" || qname == "Qto_BeamBaseQuantities" {
                    qto_col_beam_ids.insert(sid);
                    let qty_refs = args.get(5).map(|a| extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
                    qto_existing_qty_refs.insert(sid, qty_refs);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCPROPERTYSET") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(pname) = args.get(2).and_then(|a| unquote_step_simple_str(a))
            {
                existing_pset_names_by_sid.insert(sid, pname.to_string());
            }
        } else if etype.eq_ignore_ascii_case("IFCRELDEFINESBYTYPE") {
            if let Some(args) = split_step_top_level_args(rhs) {
                if let Some(rel_objs_arg) = args.get(4) {
                    for r in extract_step_refs_quote_comment_aware(rel_objs_arg) {
                        existing_typed_occurrences.insert(r);
                    }
                }
                if let Some(type_sid) = args.get(5).and_then(|a| parse_single_step_ref(a)) {
                    existing_rel_type_by_relating.entry(type_sid).or_insert_with(|| (sid, line.to_string()));
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCRELAGGREGATES") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(parent_arg) = args.get(4)
                && let Some(parent_sid) = parse_single_step_ref(parent_arg)
            {
                existing_rel_agg_by_parent.entry(parent_sid).or_insert_with(|| (sid, line.to_string()));
                let entry = existing_agg_children_by_parent.entry(parent_sid).or_default();
                if let Some(children_arg) = args.get(5) {
                    entry.extend(extract_step_refs_quote_comment_aware(children_arg));
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCSTAIR") || etype.eq_ignore_ascii_case("IFCSTAIRFLIGHT") {
            raw_stair_rhs_by_sid.insert(sid, rhs.to_string());
        } else if etype.eq_ignore_ascii_case("IFCPRODUCTDEFINITIONSHAPE") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(reps_arg) = args.get(2)
            {
                pds_rep_refs_by_sid.insert(sid, extract_step_refs_quote_comment_aware(reps_arg));
            }
        } else if etype.eq_ignore_ascii_case("IFCSPACE") {
            // IFCSPACE(GlobalId, OwnerHistory, Name, Description, ...)
            if let Some(args) = split_step_top_level_args(rhs) {
                let name = args.get(2).and_then(|a| unquote_step_str_unescaped(a)).unwrap_or_default();
                let desc = args.get(3).and_then(|a| unquote_step_str_unescaped(a)).unwrap_or_default();
                all_space_sids.push((sid, name.clone(), desc));
                if let Some(num_s) = name.strip_prefix("Room ")
                    && let Ok(eid) = num_s.trim().parse::<u32>()
                {
                    elem_step_by_rvt_id.entry(eid).or_insert(sid);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCZONE") {
            if let Some(args) = split_step_top_level_args(rhs) {
                let name = args.get(2).and_then(|a| unquote_step_str_unescaped(a)).unwrap_or_else(|| "Zone".to_string());
                existing_zone_names_lc.insert(name.trim().to_ascii_lowercase());
                all_zone_sids.push((sid, name));
            }
        } else if etype.eq_ignore_ascii_case("IFCSPATIALZONE") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(name) = args.get(2).and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_spatial_zone_sid_by_name_lc.entry(name.trim().to_ascii_lowercase()).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCROOF") {
            raw_roof_rhs_by_sid.insert(sid, rhs.to_string());
        } else if etype.eq_ignore_ascii_case("IFCDUCTFITTING")
            || etype.eq_ignore_ascii_case("IFCPIPEFITTING")
            || etype.eq_ignore_ascii_case("IFCCABLECARRIERFITTING")
            || etype.eq_ignore_ascii_case("IFCAIRTERMINAL")
            || etype.eq_ignore_ascii_case("IFCSANITARYTERMINAL")
            || etype.eq_ignore_ascii_case("IFCLIGHTFIXTURE")
            || etype.eq_ignore_ascii_case("IFCFIRESUPPRESSIONTERMINAL")
            || etype.eq_ignore_ascii_case("IFCDISTRIBUTIONCONTROLELEMENT")
            || etype.eq_ignore_ascii_case("IFCCOVERING")
            || etype.eq_ignore_ascii_case("IFCSLAB")
        {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(tag) = args.get(7).and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_wave7_tags.insert(tag);
            }
        } else if etype.eq_ignore_ascii_case("IFCDUCTFITTINGTYPE")
            || etype.eq_ignore_ascii_case("IFCPIPEFITTINGTYPE")
            || etype.eq_ignore_ascii_case("IFCCABLECARRIERFITTINGTYPE")
            || etype.eq_ignore_ascii_case("IFCAIRTERMINALTYPE")
            || etype.eq_ignore_ascii_case("IFCSANITARYTERMINALTYPE")
            || etype.eq_ignore_ascii_case("IFCLIGHTFIXTURETYPE")
            || etype.eq_ignore_ascii_case("IFCFIRESUPPRESSIONTERMINALTYPE")
            || etype.eq_ignore_ascii_case("IFCSLABTYPE")
            || etype.eq_ignore_ascii_case("IFCCOVERINGTYPE")
            || etype.eq_ignore_ascii_case("IFCSPACETYPE")
            || etype.eq_ignore_ascii_case("IFCRAILINGTYPE")
            || etype.eq_ignore_ascii_case("IFCRAMPTYPE")
            || etype.eq_ignore_ascii_case("IFCRAMPFLIGHTTYPE")
            || etype.eq_ignore_ascii_case("IFCFURNITURETYPE")
            || etype.eq_ignore_ascii_case("IFCUNITARYEQUIPMENTTYPE")
            || etype.eq_ignore_ascii_case("IFCELECTRICDISTRIBUTIONBOARDTYPE")
            || etype.eq_ignore_ascii_case("IFCREINFORCINGBARTYPE")
            || etype.eq_ignore_ascii_case("IFCMECHANICALFASTENERTYPE")
            || etype.eq_ignore_ascii_case("IFCGEOGRAPHICELEMENTTYPE")
            || etype.eq_ignore_ascii_case("IFCELEMENTASSEMBLYTYPE")
            || etype.eq_ignore_ascii_case("IFCDUCTSEGMENTTYPE")
            || etype.eq_ignore_ascii_case("IFCPIPESEGMENTTYPE")
            || etype.eq_ignore_ascii_case("IFCMEMBERTYPE")
        {
            let predef_idx = if etype.eq_ignore_ascii_case("IFCFURNITURETYPE") { 10 } else { 9 };
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(predef) = args.get(predef_idx)
            {
                existing_type_by_entity_predef.entry((etype.to_ascii_uppercase(), predef.trim().to_string())).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCGRID") {
            existing_grid_count += 1;
        } else if etype.eq_ignore_ascii_case("IFCRAILING") {
            if let Some(args) = split_step_top_level_args(rhs) {
                let name = args.get(2).and_then(|a| unquote_step_str_unescaped(a)).unwrap_or_else(|| format!("Railing {sid}"));
                let predef = args.get(8).map(|a| a.trim().to_string()).unwrap_or_else(|| ".GUARDRAIL.".to_string());
                if let Some(tag) = args.get(7).and_then(|a| unquote_step_str_unescaped(a)) {
                    existing_wave8_tags.insert(tag);
                }
                raw_typed_occ_rhs_by_sid.insert(sid, (rhs.to_string(), 8));
                existing_railing_sids.push((sid, name, predef));
            }
        } else if etype.eq_ignore_ascii_case("IFCRAMP") || etype.eq_ignore_ascii_case("IFCRAMPFLIGHT") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(tag) = args.get(7).and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_wave8_tags.insert(tag);
            }
        } else if etype.eq_ignore_ascii_case("IFCFURNITURE")
            || etype.eq_ignore_ascii_case("IFCUNITARYEQUIPMENT")
            || etype.eq_ignore_ascii_case("IFCELECTRICDISTRIBUTIONBOARD")
            || etype.eq_ignore_ascii_case("IFCREINFORCINGBAR")
            || etype.eq_ignore_ascii_case("IFCMECHANICALFASTENER")
            || etype.eq_ignore_ascii_case("IFCGEOGRAPHICELEMENT")
            || etype.eq_ignore_ascii_case("IFCELEMENTASSEMBLY")
            || etype.eq_ignore_ascii_case("IFCDUCTSEGMENT")
            || etype.eq_ignore_ascii_case("IFCPIPESEGMENT")
            || etype.eq_ignore_ascii_case("IFCMEMBER")
        {
            let predef_idx = if etype.eq_ignore_ascii_case("IFCREINFORCINGBAR") {
                12
            } else if etype.eq_ignore_ascii_case("IFCMECHANICALFASTENER") {
                10
            } else if etype.eq_ignore_ascii_case("IFCELEMENTASSEMBLY") {
                9
            } else {
                8
            };
            if let Some(args) = split_step_top_level_args(rhs) {
                let is_synthetic_w14_w15 = (etype.eq_ignore_ascii_case("IFCGEOGRAPHICELEMENT")
                    && args.get(7).and_then(|a| unquote_step_simple_str(a)).is_some_and(|t| t.starts_with("REVCRAFT_PC:")))
                    || (etype.eq_ignore_ascii_case("IFCELECTRICDISTRIBUTIONBOARD")
                        && args
                            .get(7)
                            .and_then(|a| unquote_step_simple_str(a))
                            .is_some_and(|t| t.to_ascii_lowercase().starts_with("revcraft_panel:")));
                if !is_synthetic_w14_w15 {
                    let raw_predef = args.get(predef_idx).map(|a| a.trim().to_string()).unwrap_or_else(|| ".NOTDEFINED.".to_string());
                    let predef = if raw_predef == "$" { ".NOTDEFINED.".to_string() } else { raw_predef };
                    raw_typed_occ_rhs_by_sid.insert(sid, (rhs.to_string(), predef_idx));
                    existing_mapped_typed_sids.entry((etype.to_ascii_uppercase(), predef)).or_default().push(sid);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCSIUNIT") {
            if let Some(args) = split_step_top_level_args(rhs) {
                let ut = args.get(1).map(|a| a.trim().to_ascii_uppercase()).unwrap_or_default();
                let pre = args.get(2).map(|a| a.trim().to_ascii_uppercase()).unwrap_or_else(|| "$".to_string());
                let nm = args.get(3).map(|a| a.trim().to_ascii_uppercase()).unwrap_or_default();
                if length_unit_sid.is_none() && ut == ".LENGTHUNIT." && pre == "$" && nm == ".METRE." {
                    length_unit_sid = Some(sid);
                }
                if !ut.is_empty() {
                    existing_si_unit_by_type.entry(ut).or_insert((sid, pre, nm));
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCDERIVEDUNIT") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(ut) = args.get(1).map(|a| a.trim().to_ascii_uppercase())
            {
                existing_derived_unit_types.insert(ut);
            }
        } else if etype.eq_ignore_ascii_case("IFCPROJECTEDCRS") {
            if existing_projected_crs.is_none() {
                existing_projected_crs = Some((sid, rhs.to_string()));
            }
        } else if etype.eq_ignore_ascii_case("IFCMAPCONVERSION") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(src_ctx) = args.first().and_then(|a| parse_single_step_ref(a))
            {
                existing_map_conversion_ctx_sids.insert(src_ctx);
            }
        } else if etype.eq_ignore_ascii_case("IFCMATERIAL") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(mname) = args.first().and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_material_by_name.entry(mname.to_ascii_lowercase()).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCMATERIALLAYERSETUSAGE")
            || etype.eq_ignore_ascii_case("IFCMATERIALLAYERSET")
            || etype.eq_ignore_ascii_case("IFCMATERIALPROFILESETUSAGE")
            || etype.eq_ignore_ascii_case("IFCMATERIALPROFILESET")
            || etype.eq_ignore_ascii_case("IFCMATERIALCONSTITUENTSET")
        {
            rich_material_def_sids.insert(sid);
        } else if etype.eq_ignore_ascii_case("IFCRELASSOCIATESMATERIAL") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(objs_arg) = args.get(4)
                && let Some(mat_sid) = args.get(5).and_then(|a| parse_single_step_ref(a))
            {
                existing_mat_rel_rows.push((extract_step_refs_quote_comment_aware(objs_arg), mat_sid));
            }
        } else if etype.eq_ignore_ascii_case("IFCWORKPLAN") {
            if existing_work_plan_sid.is_none() {
                existing_work_plan_sid = Some(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCWORKSCHEDULE") {
            existing_work_schedule_sids.push(sid);
        } else if etype.eq_ignore_ascii_case("IFCUNITASSIGNMENT") {
            if unit_assignment_row.is_none() {
                unit_assignment_row = Some((sid, rhs.to_string()));
            }
        } else if etype.eq_ignore_ascii_case("IFCMONETARYUNIT") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(curr) = args.first().and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_monetary_unit_by_curr.entry(curr.to_ascii_uppercase()).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCRELSPACEBOUNDARY") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(sp_ref) = args.get(4).and_then(|a| parse_single_step_ref(a))
                && let Some(el_ref) = args.get(5).and_then(|a| parse_single_step_ref(a))
            {
                existing_space_boundaries.insert((sp_ref, el_ref));
            }
        } else if etype.eq_ignore_ascii_case("IFCASSET") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(aname) = args.get(2).and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_asset_names.insert(aname.trim().to_ascii_lowercase());
            }
        } else if etype.eq_ignore_ascii_case("IFCDOCUMENTREFERENCE") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(doc_id) = args.get(1).and_then(|a| unquote_step_str_unescaped(a))
            {
                let key = doc_id.trim().to_ascii_uppercase();
                existing_doc_ref_ids.insert(key.clone());
                existing_doc_ref_sid_by_id.entry(key).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCDOCUMENTINFORMATION") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(doc_id) = args.first().and_then(|a| unquote_step_str_unescaped(a))
            {
                let key = doc_id.trim().to_ascii_uppercase();
                existing_doc_ref_ids.insert(key.clone());
                existing_doc_info_sid_by_id.entry(key).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCANNOTATION") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(aname) = args.get(2).and_then(|a| unquote_step_str_unescaped(a))
            {
                existing_annotation_names_lc.insert(aname.trim().to_ascii_lowercase());
            }
        } else if etype.eq_ignore_ascii_case("IFCSTRUCTURALANALYSISMODEL") {
            has_structural_analysis_model = true;
        } else if matches!(
            etype.to_ascii_uppercase().as_str(),
            "IFCAIRTERMINALTYPE"
                | "IFCSANITARYTERMINALTYPE"
                | "IFCLIGHTFIXTURETYPE"
                | "IFCELECTRICDISTRIBUTIONBOARDTYPE"
                | "IFCSENSORTYPE"
                | "IFCDOORTYPE"
                | "IFCWINDOWTYPE"
                | "IFCBOILERTYPE"
                | "IFCCHILLERTYPE"
                | "IFCPUMPTYPE"
                | "IFCFANTYPE"
                | "IFCVALVETYPE"
                | "IFCDAMPERTYPE"
        ) {
            maintainable_type_rows.push((sid, etype.to_ascii_uppercase(), rhs.to_string()));
        } else if etype.eq_ignore_ascii_case("IFCBUILDINGSYSTEM") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(predef) = args.get(5).map(|a| a.trim().to_ascii_uppercase())
            {
                existing_building_system_types.insert(predef);
            }
        } else if etype.eq_ignore_ascii_case("IFCDISTRIBUTIONCIRCUIT") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(cname) = args.get(2).and_then(|a| unquote_step_str_unescaped(a))
            {
                let norm: String = cname.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase();
                existing_dist_circuit_names.insert(norm);
            }
        } else if etype.eq_ignore_ascii_case("IFCCOSTSCHEDULE") {
            let is_boq = split_step_top_level_args(rhs)
                .and_then(|a| a.get(6).copied())
                .is_some_and(|p| p.trim().eq_ignore_ascii_case(".PRICEDBILLOFQUANTITIES."));
            if existing_cost_schedule_sid.is_none() || is_boq {
                existing_cost_schedule_sid = Some(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCCOSTVALUE") {
            existing_cost_value_rows.push((sid, rhs.to_string()));
        } else if etype.eq_ignore_ascii_case("IFCCOSTITEM") {
            existing_cost_item_rows.push((sid, rhs.to_string()));
        } else if etype.eq_ignore_ascii_case("IFCRELASSIGNSTOCONTROL") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(target_sid) = args.get(6).and_then(|a| parse_single_step_ref(a))
            {
                let rel_name = args.get(2).and_then(|a| unquote_step_str_unescaped(a)).unwrap_or_default();
                let rel_type = args.get(5).map(|a| a.trim()).unwrap_or("$");
                if rel_name == "CostItemProducts" || rel_type.eq_ignore_ascii_case(".PRODUCT.") {
                    let objs = args.get(4).map(|a| extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
                    existing_rel_ctrl_by_target.entry(target_sid).or_default().extend(objs);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCCLASSIFICATION") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(name) = args.get(3).and_then(|a| unquote_step_str_unescaped(a))
            {
                let lc = name.trim().to_ascii_lowercase();
                if lc.contains("keynote") || lc.contains("masterformat") {
                    if existing_keynote_cls_sid.is_none() {
                        existing_keynote_cls_sid = Some(sid);
                    }
                } else if existing_classification_sid.is_none() {
                    existing_classification_sid = Some(sid);
                }
            } else if existing_classification_sid.is_none() {
                existing_classification_sid = Some(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCCLASSIFICATIONREFERENCE") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(code) = args.get(1).and_then(|a| unquote_step_str_unescaped(a))
            {
                let ref_src = args.get(3).and_then(|a| parse_single_step_ref(a));
                existing_cls_ref_rows.push((sid, code.clone(), ref_src));
                existing_cls_ref_by_code.entry(code).or_insert(sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCRELASSOCIATESCLASSIFICATION") {
            if let Some(args) = split_step_top_level_args(rhs) {
                let objs = args.get(4).map(|a| extract_step_refs_quote_comment_aware(a)).unwrap_or_default();
                existing_classified_objects.extend(objs.iter().copied());
                if let Some(cls_ref_sid) = args.get(5).and_then(|a| parse_single_step_ref(a)) {
                    for &obj_id in &objs {
                        existing_rel_cls_pairs.insert((obj_id, cls_ref_sid));
                    }
                    existing_rel_cls_by_ref.entry(cls_ref_sid).or_insert_with(|| (sid, line.to_string()));
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCQUANTITYAREA")
            || etype.eq_ignore_ascii_case("IFCQUANTITYVOLUME")
            || etype.eq_ignore_ascii_case("IFCQUANTITYLENGTH")
        {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(name) = args.first().and_then(|a| unquote_step_simple_str(a))
            {
                qty_entity_names.insert(sid, name.to_string());
            }
        } else if etype.eq_ignore_ascii_case("IFCRELDEFINESBYPROPERTIES") {
            // IFCRELDEFINESBYPROPERTIES(GlobalId, OwnerHistory, Name, Description, RelatedObjects, RelatingPropertyDefinition)
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(rel_objs_arg) = args.get(4)
                && let Some(qto_arg) = args.get(5)
                && let Some(qto_id) = parse_single_step_ref(qto_arg)
            {
                let rel_objs = extract_step_refs_quote_comment_aware(rel_objs_arg);
                rel_defines_qto_rows.push((sid, rel_objs, qto_id));
            }
        } else if etype.eq_ignore_ascii_case("IFCOPENINGELEMENT") {
            // IFCOPENINGELEMENT(..., Tag [attr 7], PredefinedType)
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(tag) = args.get(7).and_then(|a| unquote_step_simple_str(a))
            {
                existing_opening_tags.insert(tag.to_string());
            }
        } else if etype.eq_ignore_ascii_case("IFCBUILDINGSTOREY") {
            if default_storey_sid.is_none() {
                default_storey_sid = Some(sid);
                if let Some(args) = split_step_top_level_args(rhs)
                    && let Some(pl_arg) = args.get(5)
                    && let Some(pl) = parse_single_step_ref(pl_arg)
                {
                    default_storey_pl_candidate = Some(pl);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCRELCONTAINEDINSPATIALSTRUCTURE") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(objs_arg) = args.get(4)
                && let Some(storey_arg) = args.get(5)
                && let Some(storey_sid) = parse_single_step_ref(storey_arg)
            {
                for r in extract_step_refs_quote_comment_aware(objs_arg) {
                    elem_storey_by_sid.entry(r).or_insert(storey_sid);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCRELNESTS") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(parent_arg) = args.get(4)
                && let Some(parent_sid) = parse_single_step_ref(parent_arg)
            {
                existing_nests_parents.insert(parent_sid);
            }
        } else if etype.eq_ignore_ascii_case("IFCDISTRIBUTIONSYSTEM") {
            existing_dist_sys_ids.insert(sid);
            if let Some(args) = split_step_top_level_args(rhs) {
                if let Some(dname) = args.get(2).and_then(|a| unquote_step_str_unescaped(a)) {
                    existing_dist_sys_names_lc.insert(dname.trim().to_ascii_lowercase());
                }
                if let Some(penum) = args.get(6) {
                    dist_sys_sid_by_enum.entry(penum.trim().to_string()).or_insert(sid);
                }
            }
        } else if etype.eq_ignore_ascii_case("IFCRELASSIGNSTOGROUP") {
            if let Some(args) = split_step_top_level_args(rhs)
                && let Some(objs_arg) = args.get(4)
                && let Some(grp_arg) = args.get(6)
                && let Some(grp_sid) = parse_single_step_ref(grp_arg)
            {
                existing_rel_group_by_group.entry(grp_sid).or_insert_with(|| (sid, line.to_string()));
                rel_assigns_group_rows.push((extract_step_refs_quote_comment_aware(objs_arg), grp_sid));
            }
        } else if etype.eq_ignore_ascii_case("IFCCURTAINWALL")
            && let Some(args) = split_step_top_level_args(rhs)
            && let Some(tag) = args.get(7).and_then(|a| unquote_step_simple_str(a))
        {
            existing_curtain_wall_tags.insert(tag.to_string());
        }

        let etype_upper = etype.to_ascii_uppercase();
        let is_wave14_15_synthetic_elem =
            matches!(etype_upper.as_str(), "IFCSLAB" | "IFCGEOGRAPHICELEMENT" | "IFCELECTRICDISTRIBUTIONBOARD")
                && split_step_top_level_args(rhs)
                    .and_then(|a| {
                        a.get(7).and_then(|t| unquote_step_simple_str(t)).map(|s| {
                            s.starts_with("REVCRAFT_PAD:")
                                || s.starts_with("REVCRAFT_PC:")
                                || s.to_ascii_lowercase().starts_with("revcraft_panel:")
                        })
                    })
                    .unwrap_or(false);
        if !is_wave14_15_synthetic_elem
            && matches!(
                etype_upper.as_str(),
                "IFCWALL"
                    | "IFCSLAB"
                    | "IFCROOF"
                    | "IFCCOVERING"
                    | "IFCDOOR"
                    | "IFCWINDOW"
                    | "IFCCOLUMN"
                    | "IFCBEAM"
                    | "IFCFOOTING"
                    | "IFCSTAIR"
                    | "IFCSTAIRFLIGHT"
                    | "IFCRAMP"
                    | "IFCRAMPFLIGHT"
                    | "IFCRAILING"
                    | "IFCMEMBER"
                    | "IFCPLATE"
                    | "IFCCURTAINWALL"
                    | "IFCDUCTSEGMENT"
                    | "IFCDUCTFITTING"
                    | "IFCAIRTERMINAL"
                    | "IFCUNITARYEQUIPMENT"
                    | "IFCPIPESEGMENT"
                    | "IFCPIPEFITTING"
                    | "IFCSANITARYTERMINAL"
                    | "IFCFIRESUPPRESSIONTERMINAL"
                    | "IFCCABLECARRIERSEGMENT"
                    | "IFCCABLECARRIERFITTING"
                    | "IFCLIGHTFIXTURE"
                    | "IFCELECTRICDISTRIBUTIONBOARD"
                    | "IFCDISTRIBUTIONCONTROLELEMENT"
                    | "IFCFURNITURE"
                    | "IFCREINFORCINGBAR"
                    | "IFCMECHANICALFASTENER"
                    | "IFCELEMENTASSEMBLY"
                    | "IFCGEOGRAPHICELEMENT"
                    | "IFCSPACE"
            )
        {
            all_classifiable_products.push((sid, etype_upper));
        }

        if let Some(args) = split_step_top_level_args(rhs) {
            if site_sid.is_none() && etype.eq_ignore_ascii_case("IFCSITE") {
                site_sid = Some(sid);
            } else if etype.eq_ignore_ascii_case("IFCCARTESIANPOINT") {
                if let Some(coords_arg) = args.first() {
                    let trimmed = coords_arg.trim().trim_start_matches('(').trim_end_matches(')');
                    let nums: Vec<f64> = trimmed.split(',').filter_map(|p| p.trim().parse::<f64>().ok()).collect();
                    if nums.len() == 3 && nums.iter().all(|v| v.abs() <= 1e-9) {
                        origin_pt3d_sids.insert(sid);
                    }
                }
            } else if etype.eq_ignore_ascii_case("IFCAXIS2PLACEMENT3D") {
                if args.first().and_then(|a| parse_single_step_ref(a)).is_some_and(|p| origin_pt3d_sids.contains(&p))
                    && args.get(1).is_some_and(|a| a.trim() == "$")
                    && args.get(2).is_some_and(|a| a.trim() == "$")
                {
                    identity_ax3d_sids.insert(sid);
                }
            } else if existing_world_identity_pl_sid.is_none() && etype.eq_ignore_ascii_case("IFCLOCALPLACEMENT") {
                if args.first().is_some_and(|a| a.trim() == "$")
                    && args.get(1).and_then(|a| parse_single_step_ref(a)).is_some_and(|ax| identity_ax3d_sids.contains(&ax))
                {
                    existing_world_identity_pl_sid = Some(sid);
                }
            } else if etype.eq_ignore_ascii_case("IFCRELCONNECTSELEMENTS") {
                if let (Some(r1), Some(r2)) =
                    (args.get(5).and_then(|a| parse_single_step_ref(a)), args.get(6).and_then(|a| parse_single_step_ref(a)))
                {
                    existing_rel_connects_elements.insert((r1, r2));
                    existing_rel_connects_elements.insert((r2, r1));
                }
            } else if etype.eq_ignore_ascii_case("IFCGROUP") {
                if let Some(gname) = args.get(2).and_then(|a| unquote_step_str_unescaped(a)) {
                    existing_group_names_lc.insert(gname.trim().to_ascii_lowercase());
                }
            } else if etype.eq_ignore_ascii_case("IFCSHAPEREPRESENTATION") {
                if args.get(2).and_then(|a| unquote_step_simple_str(a)).is_some_and(|rt| rt.eq_ignore_ascii_case("Tessellation")) {
                    existing_tess_shape_rep_sids.insert(sid);
                }
            } else if etype.eq_ignore_ascii_case("IFCPRODUCTDEFINITIONSHAPE") {
                if let Some(rep_arg) = args.get(2) {
                    pds_rep_refs.insert(sid, extract_step_refs_quote_comment_aware(rep_arg));
                }
            } else if etype.eq_ignore_ascii_case("IFCELEMENTASSEMBLY") {
                if let Some(tag) = args.get(7).and_then(|a| unquote_step_str_unescaped(a)) {
                    let k = tag.trim().to_ascii_uppercase();
                    if !k.is_empty() {
                        assembly_sid_by_code_uc.entry(k).or_insert(sid);
                    }
                }
                if let Some(aname) = args.get(2).and_then(|a| unquote_step_str_unescaped(a)) {
                    let k = aname.trim().to_ascii_lowercase();
                    if !k.is_empty() {
                        assembly_sid_by_name_lc.entry(k).or_insert(sid);
                    }
                }
            }
            if matches!(
                etype.to_ascii_uppercase().as_str(),
                "IFCCOLUMN" | "IFCBEAM" | "IFCMEMBER" | "IFCDOOR" | "IFCWINDOW" | "IFCCURTAINWALL"
            ) && let Some(ename) = args.get(2).and_then(|a| unquote_step_str_unescaped(a))
            {
                elem_name_by_sid.entry(sid).or_insert(ename);
            }
            if let Some(g) = args.first().and_then(|a| unquote_step_simple_str(a))
                && g.len() == 22
            {
                existing_guids.insert(g.to_string());
            }
            // Match RVT-<id> strictly from IfcElement.Tag (attr index 7)
            if let Some(tag) = args.get(7).and_then(|a| unquote_step_simple_str(a))
                && let Some(num_s) = tag.strip_prefix("RVT-")
                && let Ok(eid) = num_s.parse::<u32>()
            {
                elem_step_by_rvt_id.entry(eid).or_insert(sid);
                rvt_id_by_step_sid.entry(sid).or_insert(eid);
            }
        }
    }

    if max_step_id == u64::MAX {
        return base;
    }

    let bldg_pl_id = bldg_pl_candidate.filter(|id| local_placement_ids.contains(id));
    let default_storey_pl_id = default_storey_pl_candidate.filter(|id| local_placement_ids.contains(id));

    // Map each wall step ID -> (rel_sid, qto_id, is_shared_qto_clone_needed)
    // If multiple walls share one Qto_WallBaseQuantities, wall #1 keeps the original qto_sid
    // in place while walls 2..N get dedicated cloned IFCELEMENTQUANTITY + IFCRELDEFINESBYPROPERTIES
    // and are removed from the shared rel's RelatedObjects list.
    let mut wall_qto_binding: BTreeMap<u64, (u64, u64, bool)> = BTreeMap::new();
    let mut qto_claimed_primary: BTreeSet<u64> = BTreeSet::new();
    for (rel_sid, rel_objs, qto_id) in &rel_defines_qto_rows {
        if !qto_wall_ids.contains(qto_id) {
            continue;
        }
        for &elem_step in rel_objs {
            if wall_qto_binding.contains_key(&elem_step) {
                continue;
            }
            let needs_clone = !qto_claimed_primary.insert(*qto_id);
            wall_qto_binding.insert(elem_step, (*rel_sid, *qto_id, needs_clone));
        }
    }

    let (deduction_by_wall, filled_pairs) = crate::phase124::resolve_wall_openings_for_ifc(writer, cat);
    let elem_by_id: BTreeMap<u32, &ElementSpec> = writer.elements.iter().filter(|e| e.placed).map(|e| (e.id, e)).collect();
    let native_yaws = build_native_yaw_map(writer);

    let mut next_id = max_step_id.saturating_add(1);
    let mut alloc = || {
        let id = next_id;
        next_id = next_id.saturating_add(1);
        id
    };
    let mut extra_lines: Vec<String> = Vec::new();
    let mut qto_additions: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut rel_removals: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    let mut line_replacements: BTreeMap<u64, String> = BTreeMap::new();
    let mut spatial_containment_removals: BTreeSet<u64> = BTreeSet::new();
    let mut candidate_superseded_pds: BTreeSet<u64> = BTreeSet::new();

    // Map single-owner Qto_ColumnBaseQuantities / Qto_BeamBaseQuantities to their element step ID
    let mut col_beam_qto_by_elem: BTreeMap<u64, u64> = BTreeMap::new();
    for (_rel_sid, rel_objs, qto_id) in &rel_defines_qto_rows {
        if qto_col_beam_ids.contains(qto_id) && rel_objs.len() == 1 {
            col_beam_qto_by_elem.entry(rel_objs[0]).or_insert(*qto_id);
        }
    }

    // Shared local axes for opening extrusions (allocated lazily only if >= 1 opening is emitted)
    let mut shared_geom: Option<(u64, u64, u64)> = None; // (dir_z, dir_x, world_cs)
    let emit_opening_geom = |center_m: [f64; 3],
                             extents_m: [f64; 3],
                             yaw_rad: f64,
                             geom_ctx: u64,
                             bldg_pl: u64,
                             shared: &mut Option<(u64, u64, u64)>,
                             extra: &mut Vec<String>,
                             alloc_fn: &mut dyn FnMut() -> u64|
     -> (u64, u64) {
        let (dir_z, dir_x, world_cs) = match *shared {
            Some(ids) => ids,
            None => {
                let dz = alloc_fn();
                extra.push(format!("#{dz}=IFCDIRECTION((0.,0.,1.));"));
                let dx = alloc_fn();
                extra.push(format!("#{dx}=IFCDIRECTION((1.,0.,0.));"));
                let orig = alloc_fn();
                extra.push(format!("#{orig}=IFCCARTESIANPOINT((0.,0.,0.));"));
                let wcs = alloc_fn();
                extra.push(format!("#{wcs}=IFCAXIS2PLACEMENT3D(#{orig},#{dz},#{dx});"));
                *shared = Some((dz, dx, wcs));
                (dz, dx, wcs)
            }
        };
        let dx = extents_m[0].abs().max(0.01);
        let dy = extents_m[1].abs().max(0.01);
        let dz = extents_m[2].abs().max(0.01);
        let ref_dir = if yaw_rad.is_finite() && yaw_rad.abs() > 1e-6 {
            let d = alloc_fn();
            extra.push(format!("#{d}=IFCDIRECTION(({:.4},{:.4},0.0000));", yaw_rad.cos(), yaw_rad.sin()));
            d
        } else {
            dir_x
        };

        let pt = alloc_fn();
        extra.push(format!("#{pt}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));", center_m[0], center_m[1], center_m[2]));
        let ax = alloc_fn();
        extra.push(format!("#{ax}=IFCAXIS2PLACEMENT3D(#{pt},#{dir_z},#{ref_dir});"));
        let lp = alloc_fn();
        extra.push(format!("#{lp}=IFCLOCALPLACEMENT(#{bldg_pl},#{ax});"));
        let prof = alloc_fn();
        extra.push(format!("#{prof}=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,{dx:.4},{dy:.4});"));
        let solid = alloc_fn();
        extra.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},#{world_cs},#{dir_z},{dz:.4});"));
        let rep = alloc_fn();
        extra.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{geom_ctx},'Body','SweptSolid',(#{solid}));"));
        let pds = alloc_fn();
        extra.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
        (lp, pds)
    };

    if let (Some(geom_ctx), Some(bldg_pl)) = (geom_ctx_id, bldg_pl_id) {
        // 1. Filled Openings: Hosted + spatially matched Doors & Windows -> Opening + Voids + Fills
        for &(wall_id, fill_id) in &filled_pairs {
            let tag = format!("OPEN-EL-{fill_id}");
            if existing_opening_tags.contains(&tag) {
                continue;
            }
            let (Some(&wall_step), Some(&fill_step)) = (elem_step_by_rvt_id.get(&wall_id), elem_step_by_rvt_id.get(&fill_id)) else {
                continue;
            };
            let (Some(&wall_el), Some(&fill_el)) = (elem_by_id.get(&wall_id), elem_by_id.get(&fill_id)) else {
                continue;
            };
            let w_min = [ft_to_m(wall_el.bbox.min[0]), ft_to_m(wall_el.bbox.min[1]), ft_to_m(wall_el.bbox.min[2])];
            let w_max = [ft_to_m(wall_el.bbox.max[0]), ft_to_m(wall_el.bbox.max[1]), ft_to_m(wall_el.bbox.max[2])];
            let f_min = [ft_to_m(fill_el.bbox.min[0]), ft_to_m(fill_el.bbox.min[1]), ft_to_m(fill_el.bbox.min[2])];
            let f_max = [ft_to_m(fill_el.bbox.max[0]), ft_to_m(fill_el.bbox.max[1]), ft_to_m(fill_el.bbox.max[2])];
            if !bbox_arr_finite(w_min, w_max) || !bbox_arr_finite(f_min, f_max) {
                continue;
            }
            let wall_yaw = resolve_element_yaw_rad_with_map(&native_yaws, cat, wall_el.id);
            let w_dx = (w_max[0] - w_min[0]).abs();
            let w_dy = (w_max[1] - w_min[1]).abs();
            let f_dx = (f_max[0] - f_min[0]).abs();
            let f_dy = (f_max[1] - f_min[1]).abs();
            let f_dz = (f_max[2] - f_min[2]).abs();
            let (center_m, extents_m, emit_yaw) = if wall_yaw.is_finite() && wall_yaw.abs() > 1e-6 {
                let wall_thick = w_dx.min(w_dy).max(0.05);
                let fill_span = f_dx.max(f_dy).max(0.05);
                (
                    [0.5 * (f_min[0] + f_max[0]), 0.5 * (f_min[1] + f_max[1]), f_min[2].min(f_max[2])],
                    [fill_span, wall_thick, f_dz],
                    wall_yaw,
                )
            } else if w_dx >= w_dy {
                ([0.5 * (f_min[0] + f_max[0]), 0.5 * (w_min[1] + w_max[1]), f_min[2].min(f_max[2])], [f_dx, w_dy, f_dz], 0.0)
            } else {
                ([0.5 * (w_min[0] + w_max[0]), 0.5 * (f_min[1] + f_max[1]), f_min[2].min(f_max[2])], [w_dx, f_dy, f_dz], 0.0)
            };
            let (lp, pds) =
                emit_opening_geom(center_m, extents_m, emit_yaw, geom_ctx, bldg_pl, &mut shared_geom, &mut extra_lines, &mut alloc);
            let open_sid = alloc();
            let open_guid = deterministic_compound_ifc_guid(fill_id, &format!("OPEN_EL:{wall_id}:{fill_id}"));
            extra_lines.push(format!(
                "#{open_sid}=IFCOPENINGELEMENT('{open_guid}',$,'Opening for RVT-{fill_id}',$,$,#{lp},#{pds},'{tag}',.OPENING.);"
            ));
            let void_sid = alloc();
            let void_guid = deterministic_compound_ifc_guid(fill_id, &format!("VOID_EL:{wall_id}:{fill_id}"));
            extra_lines.push(format!("#{void_sid}=IFCRELVOIDSELEMENT('{void_guid}',$,'WallVoid',$,#{wall_step},#{open_sid});"));
            let fill_rel_sid = alloc();
            let fill_guid = deterministic_compound_ifc_guid(fill_id, &format!("FILL_EL:{wall_id}:{fill_id}"));
            extra_lines.push(format!("#{fill_rel_sid}=IFCRELFILLSELEMENT('{fill_guid}',$,'OpeningFill',$,#{open_sid},#{fill_step});"));
            existing_opening_tags.insert(tag);
        }

        // 2. Unfilled Phase 70 architectural wall openings -> Opening + Voids (NO IfcRelFillsElement)
        for (&wo_id, wo) in &cat.wall_openings {
            let tag = format!("OPEN-WO-{wo_id}");
            if existing_opening_tags.contains(&tag) {
                continue;
            }
            let Some(&wall_step) = elem_step_by_rvt_id.get(&wo.host_element_id) else {
                continue;
            };
            let Some(&wall_el) = elem_by_id.get(&wo.host_element_id) else {
                continue;
            };
            if !wo.width_m.is_finite() || wo.width_m <= 0.0 || !wo.height_m.is_finite() || wo.height_m <= 0.0 {
                continue;
            }
            let w_min = [ft_to_m(wall_el.bbox.min[0]), ft_to_m(wall_el.bbox.min[1]), ft_to_m(wall_el.bbox.min[2])];
            let w_max = [ft_to_m(wall_el.bbox.max[0]), ft_to_m(wall_el.bbox.max[1]), ft_to_m(wall_el.bbox.max[2])];
            if !bbox_arr_finite(w_min, w_max) {
                continue;
            }
            let wall_yaw = resolve_element_yaw_rad_with_map(&native_yaws, cat, wall_el.id);
            let w_dx = (w_max[0] - w_min[0]).abs();
            let w_dy = (w_max[1] - w_min[1]).abs();
            let sill = if wo.sill_height_m.is_finite() { wo.sill_height_m.max(0.0) } else { 0.0 };
            let wall_len = w_dx.max(w_dy);
            let wall_thick = w_dx.min(w_dy).max(0.05);
            let off = if wo.offset_along_wall_m.is_finite() { wo.offset_along_wall_m.max(0.0) } else { 0.5 * wall_len };
            let (center_m, extents_m, emit_yaw) = if wall_yaw.is_finite() && wall_yaw.abs() > 1e-6 {
                let wcx = 0.5 * (w_min[0] + w_max[0]);
                let wcy = 0.5 * (w_min[1] + w_max[1]);
                let shift = off - 0.5 * wall_len;
                (
                    [wcx + shift * wall_yaw.cos(), wcy + shift * wall_yaw.sin(), w_min[2] + sill],
                    [wo.width_m, wall_thick, wo.height_m],
                    wall_yaw,
                )
            } else if w_dx >= w_dy {
                ([w_min[0] + off, 0.5 * (w_min[1] + w_max[1]), w_min[2] + sill], [wo.width_m, w_dy, wo.height_m], 0.0)
            } else {
                ([0.5 * (w_min[0] + w_max[0]), w_min[1] + off, w_min[2] + sill], [w_dx, wo.width_m, wo.height_m], 0.0)
            };
            let (lp, pds) =
                emit_opening_geom(center_m, extents_m, emit_yaw, geom_ctx, bldg_pl, &mut shared_geom, &mut extra_lines, &mut alloc);
            let open_sid = alloc();
            let open_guid = deterministic_compound_ifc_guid(wo_id, &format!("OPEN_WO:{}:{wo_id}", wo.host_element_id));
            let safe_name = escape_step_string(&wo.name);
            extra_lines.push(format!("#{open_sid}=IFCOPENINGELEMENT('{open_guid}',$,'{safe_name}',$,$,#{lp},#{pds},'{tag}',.OPENING.);"));
            let void_sid = alloc();
            let void_guid = deterministic_compound_ifc_guid(wo_id, &format!("VOID_WO:{}:{wo_id}", wo.host_element_id));
            extra_lines.push(format!("#{void_sid}=IFCRELVOIDSELEMENT('{void_guid}',$,'WallVoid',$,#{wall_step},#{open_sid});"));
            existing_opening_tags.insert(tag);
        }
    }

    // 3. Patch every Wall's Qto_WallBaseQuantities with NetSideArea & NetVolume (WR22 >= 0.0, UniqueQuantityNames)
    for el in &writer.elements {
        if !el.placed || el.category != CategoryId::Wall {
            continue;
        }
        let Some(&wall_step) = elem_step_by_rvt_id.get(&el.id) else {
            continue;
        };
        let Some(&(rel_sid, qto_sid, needs_clone)) = wall_qto_binding.get(&wall_step) else {
            continue;
        };
        let w_min = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
        let w_max = [ft_to_m(el.bbox.max[0]), ft_to_m(el.bbox.max[1]), ft_to_m(el.bbox.max[2])];
        if !bbox_arr_finite(w_min, w_max) {
            continue;
        }
        let dx = (w_max[0] - w_min[0]).abs();
        let dy = (w_max[1] - w_min[1]).abs();
        let dz = (w_max[2] - w_min[2]).abs();
        let length = dx.max(dy);
        let width = dx.min(dy);
        let height = dz;
        let gross_side_area = length * height;
        let gross_vol = length * width * height;
        let deduction = deduction_by_wall.get(&el.id).copied().unwrap_or(0.0);
        let net_side_area = if gross_side_area.is_finite() && deduction.is_finite() {
            (gross_side_area - deduction).clamp(0.0, gross_side_area.max(0.0))
        } else {
            0.0
        };
        let net_vol = if gross_vol.is_finite() && deduction.is_finite() && width.is_finite() {
            (gross_vol - deduction * width).clamp(0.0, gross_vol.max(0.0))
        } else {
            0.0
        };

        let existing_refs = qto_existing_qty_refs.get(&qto_sid).map(Vec::as_slice).unwrap_or(&[]);
        let existing_names: BTreeSet<&str> = existing_refs.iter().filter_map(|qid| qty_entity_names.get(qid).map(String::as_str)).collect();

        if needs_clone {
            // Shared Qto_WallBaseQuantities: emit dedicated cloned Qto + Rel for this wall so sibling walls stay uncorrupted.
            let mut cloned_refs: Vec<String> = existing_refs
                .iter()
                .filter(|qid| !matches!(qty_entity_names.get(qid).map(String::as_str), Some("NetSideArea" | "NetVolume")))
                .map(|qid| format!("#{qid}"))
                .collect();
            let q_net_area = alloc();
            extra_lines.push(format!("#{q_net_area}=IFCQUANTITYAREA('NetSideArea',$,$,{net_side_area:.4},$);"));
            cloned_refs.push(format!("#{q_net_area}"));
            let q_net_vol = alloc();
            extra_lines.push(format!("#{q_net_vol}=IFCQUANTITYVOLUME('NetVolume',$,$,{net_vol:.4},$);"));
            cloned_refs.push(format!("#{q_net_vol}"));
            let new_qto = alloc();
            let qto_guid = deterministic_compound_ifc_guid(el.id, &format!("QTO_WALL_CLONE:{}", el.id));
            extra_lines.push(format!(
                "#{new_qto}=IFCELEMENTQUANTITY('{qto_guid}',$,'Qto_WallBaseQuantities',$,'RevCraft Studio',({}));",
                cloned_refs.join(",")
            ));
            let new_rel = alloc();
            let rel_guid = deterministic_compound_ifc_guid(el.id, &format!("REL_QTO_CLONE:{}", el.id));
            extra_lines.push(format!("#{new_rel}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{wall_step}),#{new_qto});"));
            rel_removals.entry(rel_sid).or_default().insert(wall_step);
        } else {
            let mut added = Vec::new();
            if !existing_names.contains("NetSideArea") {
                let q_net_area = alloc();
                extra_lines.push(format!("#{q_net_area}=IFCQUANTITYAREA('NetSideArea',$,$,{net_side_area:.4},$);"));
                added.push(q_net_area);
            }
            if !existing_names.contains("NetVolume") {
                let q_net_vol = alloc();
                extra_lines.push(format!("#{q_net_vol}=IFCQUANTITYVOLUME('NetVolume',$,$,{net_vol:.4},$);"));
                added.push(q_net_vol);
            }
            if !added.is_empty() {
                qto_additions.insert(qto_sid, added);
            }
        }
    }

    // Build idempotency maps of existing Pset_* and Qto_* names per element occurrence step ID
    let mut existing_elem_psets: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut existing_elem_qtos: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    for (_rel_sid, rel_objs, def_id) in &rel_defines_qto_rows {
        if let Some(pname) = existing_pset_names_by_sid.get(def_id) {
            for &obj_sid in rel_objs {
                existing_elem_psets.entry(obj_sid).or_default().insert(pname.clone());
            }
        }
        if let Some(qname) = existing_qto_names_by_sid.get(def_id) {
            for &obj_sid in rel_objs {
                existing_elem_qtos.entry(obj_sid).or_default().insert(qname.clone());
            }
        }
    }

    // Helper closures for Wave 4: IsExternal, LoadBearing, FireRating, Reference
    let has_any_word = |text: &str, words: &[&str]| -> bool {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .any(|tok| words.iter().any(|w| tok.eq_ignore_ascii_case(w)))
    };

    let infer_wall_is_external = |el: &ElementSpec| -> bool {
        const INT_WORDS: &[&str] = &["int", "interior", "internal", "partition", "demising"];
        const EXT_WORDS: &[&str] =
            &["ext", "exterior", "external", "facade", "perimeter", "brick", "sandstone", "cladding", "curtain", "brownstone"];
        if let Some(&aid) = cat.element_compound_assignments.get(&el.id)
            && let Some(asm) = cat.compound_assemblies.get(&aid)
        {
            if has_any_word(&asm.name, INT_WORDS) {
                return false;
            }
            if has_any_word(&asm.name, EXT_WORDS)
                || asm.layers.iter().any(|l| matches!(l.function, CompoundLayerFunction::Finish1 | CompoundLayerFunction::ThermalAir))
            {
                return true;
            }
        }
        let meta_hint = cat.element_meta.get(&el.id).map(|m| format!("{} {}", m.mark, m.comments)).unwrap_or_default();
        let name_hint = cat.schedule_extra_meta.get(&el.id).and_then(|s| s.name_override.as_deref()).unwrap_or("");
        let combined = format!("{meta_hint} {name_hint}");
        if has_any_word(&combined, INT_WORDS) {
            return false;
        }
        has_any_word(&combined, EXT_WORDS)
    };

    let wall_external_map: BTreeMap<u32, bool> =
        elem_by_id.iter().filter(|(_, e)| e.category == CategoryId::Wall).map(|(&id, e)| (id, infer_wall_is_external(e))).collect();

    // Helper: lookup stair record for stair container or flight element
    let stair_rec_by_elem: BTreeMap<u32, &crate::phase5::StudioStairRecord> = cat
        .stairs
        .values()
        .flat_map(|s| std::iter::once((s.stair_element_id, s)).chain(s.run_ids.iter().map(move |&rid| (rid, s))))
        .collect();

    // Helper: lookup MEP run record & exact segment centerline length for Duct / Pipe / CableTray
    let mep_run_by_elem: BTreeMap<u32, (&crate::phase5::StudioMepRunRecord, f64)> =
        cat.mep_runs.values().flat_map(|r| r.segments.iter().map(move |&(seg_eid, seg_len)| (seg_eid, (r, seg_len)))).collect();

    // Helper: lookup curtain wall record for CurtainWallMullion / CurtainPanel children
    let curtain_wall_by_elem: BTreeMap<u32, &crate::phase5::StudioCurtainWallRecord> =
        cat.curtain_walls.values().flat_map(|cw| cw.mullion_ids.iter().chain(cw.panel_ids.iter()).map(move |&cid| (cid, cw))).collect();

    // Track elements already assigned to an existing IFCDISTRIBUTIONSYSTEM (idempotency)
    let mut existing_sys_members: BTreeSet<u64> = BTreeSet::new();
    for (objs, grp_sid) in &rel_assigns_group_rows {
        if existing_dist_sys_ids.contains(grp_sid) {
            existing_sys_members.extend(objs.iter().copied());
        }
    }

    // Helper: unified, finite-guarded, bounded stair flight step dimensions used identically by
    // Pset_StairFlightCommon, Qto_StairFlightBaseQuantities, and stepped 3D IFCSTAIRFLIGHT export.
    // Returns (flight_len, extrude_w, n_risers, n_treads, riser_m, tread_m).
    let compute_flight_steps =
        |dx: f64, dy: f64, dz: f64, srec: Option<&crate::phase5::StudioStairRecord>| -> Option<(f64, f64, u32, u32, f64, f64)> {
            if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() || dx <= 1e-3 || dy <= 1e-3 || dz <= 1e-3 {
                return None;
            }
            let (flight_len, extrude_w) = if let Some(s) = srec {
                let is_y = s.direction.eq_ignore_ascii_case("PosY") || s.direction.eq_ignore_ascii_case("NegY");
                if is_y { (dy, dx) } else { (dx, dy) }
            } else {
                (dx.max(dy), dx.min(dy))
            };
            let target_riser = srec.map(|s| s.actual_riser_m).filter(|v| v.is_finite() && *v >= 0.05).unwrap_or(0.175);
            let n_risers = (dz / target_riser).round().clamp(2.0, 200.0) as u32;
            let n_treads = n_risers.saturating_sub(1).max(1);
            let riser_m = dz / (n_risers as f64);
            let tread_m = (flight_len / (n_treads as f64)).max(0.05);
            Some((flight_len, extrude_w, n_risers, n_treads, riser_m, tread_m))
        };

    // Helper: CCW stepped flight profile polygon (non-self-intersecting, waist = 0.20 m), exact
    // cross-section area, and top tread elevation `top_y = n_treads * riser_m` (the final
    // `n_risers`-th riser steps from `top_y` up onto the upper landing/floor slab at `dz`).
    let build_stepped_flight_profile = |flight_len: f64, n_treads: u32, riser_m: f64, tread_m: f64| -> (Vec<[f64; 2]>, f64, f64) {
        let mut pts: Vec<[f64; 2]> = Vec::with_capacity((n_treads as usize) * 2 + 4);
        pts.push([0.0, 0.0]);
        for k in 0..n_treads {
            let x0 = (k as f64) * tread_m;
            let x1 = ((k + 1) as f64) * tread_m;
            let y1 = ((k + 1) as f64) * riser_m;
            pts.push([x0, y1]);
            pts.push([x1, y1]);
        }
        let top_y = (n_treads as f64) * riser_m;
        let theta = riser_m.atan2(tread_m.max(1e-4));
        let waist_m = 0.20_f64;
        let w_v = (waist_m / theta.cos().max(0.2)).min(top_y * 0.90);
        let x_heel = w_v * (tread_m / riser_m.max(1e-4));
        if x_heel > 1e-4 && x_heel < flight_len - 1e-4 && top_y - w_v > 1e-4 {
            pts.push([flight_len, top_y - w_v]);
            pts.push([x_heel, 0.0]);
        } else {
            pts.push([flight_len, 0.0]);
        }
        // Reverse tail to orient counter-clockwise (CCW) in 2D profile coordinates
        if pts.len() > 2 {
            pts[1..].reverse();
        }
        // Shoelace area
        let mut area2 = 0.0_f64;
        for i in 0..pts.len() {
            let p = pts[i];
            let q = pts[(i + 1) % pts.len()];
            area2 += p[0] * q[1] - q[0] * p[1];
        }
        (pts, 0.5 * area2.abs(), top_y)
    };

    // 4. Emit standard ISO 16739-1 Pset_*Common property sets for Wall, Floor, Roof, Door, Window,
    //    Room, Column, Beam, Stair, StairFlight, Duct, Pipe, CableTray, Footing, Member, and Plate.
    for (&eid, el) in &elem_by_id {
        let Some(&elem_step) = elem_step_by_rvt_id.get(&eid) else {
            continue;
        };
        let pset_name = match el.category {
            CategoryId::Wall => "Pset_WallCommon",
            CategoryId::Floor => "Pset_SlabCommon",
            CategoryId::Roof => "Pset_RoofCommon",
            CategoryId::Door => "Pset_DoorCommon",
            CategoryId::Window => "Pset_WindowCommon",
            CategoryId::Room => "Pset_SpaceCommon",
            CategoryId::Column | CategoryId::StructuralColumn => "Pset_ColumnCommon",
            CategoryId::Beam => "Pset_BeamCommon",
            CategoryId::Stair => "Pset_StairCommon",
            CategoryId::StairRun => "Pset_StairFlightCommon",
            CategoryId::Duct => "Pset_DuctSegmentTypeCommon",
            CategoryId::Pipe => "Pset_PipeSegmentTypeCommon",
            CategoryId::CableTray => "Pset_CableCarrierSegmentTypeCommon",
            CategoryId::StructuralFoundation => "Pset_FootingCommon",
            CategoryId::CurtainWallMullion => "Pset_MemberCommon",
            CategoryId::CurtainPanel => "Pset_PlateCommon",
            CategoryId::Ceiling => "Pset_CoveringCommon",
            CategoryId::DuctFitting => "Pset_DuctFittingTypeCommon",
            CategoryId::PipeFitting => "Pset_PipeFittingTypeCommon",
            CategoryId::CableTrayFitting => "Pset_CableCarrierFittingTypeCommon",
            CategoryId::AirTerminal => "Pset_AirTerminalTypeCommon",
            CategoryId::PlumbingFixture => "Pset_SanitaryTerminalTypeCommon",
            CategoryId::LightingFixture => "Pset_LightFixtureTypeCommon",
            CategoryId::Sprinkler => "Pset_FireSuppressionTerminalTypeCommon",
            _ => continue,
        };
        if existing_elem_psets.get(&elem_step).is_some_and(|s| s.contains(pset_name)) {
            continue;
        }

        let meta = cat.element_meta.get(&eid);
        let fam = meta.and_then(|m| m.type_id).and_then(|tid| cat.families.get(&tid));
        let asm = cat.element_compound_assignments.get(&eid).and_then(|aid| cat.compound_assemblies.get(aid));

        let reference_str: String = meta
            .map(|m| m.mark.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| asm.map(|a| a.name.trim()).filter(|s| !s.is_empty()))
            .or_else(|| fam.map(|f| f.name.trim()).filter(|s| !s.is_empty()))
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("{:?}-{}", el.category, eid));

        let fire_rating: String = cat
            .schedule_extra_meta
            .get(&eid)
            .map(|s| s.fire_rating.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| fam.map(|f| f.fire_rating.trim()).filter(|s| !s.is_empty()))
            .unwrap_or("")
            .to_string();

        let is_external = match el.category {
            CategoryId::Wall => *wall_external_map.get(&eid).unwrap_or(&false),
            CategoryId::Roof | CategoryId::Window => true,
            CategoryId::Door => {
                if let Some(host_id) = meta.and_then(|m| m.host_wall_id)
                    && let Some(&host_ext) = wall_external_map.get(&host_id)
                {
                    host_ext
                } else {
                    let hint = meta.map(|m| format!("{} {}", m.mark, m.comments).to_ascii_lowercase()).unwrap_or_default();
                    hint.contains("ext") || hint.contains("entry") || hint.contains("front") || hint.contains("patio")
                }
            }
            CategoryId::Floor => {
                let hint = meta.map(|m| format!("{} {}", m.mark, m.comments).to_ascii_lowercase()).unwrap_or_default();
                hint.contains("ext") || hint.contains("balcony") || hint.contains("terrace") || hint.contains("cantilever")
            }
            CategoryId::Room => {
                let hint = meta.map(|m| format!("{} {}", m.mark, m.comments).to_ascii_lowercase()).unwrap_or_default();
                hint.contains("courtyard") || hint.contains("terrace") || hint.contains("balcony") || hint.contains("outdoor")
            }
            CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::Stair => {
                let hint = meta.map(|m| format!("{} {}", m.mark, m.comments)).unwrap_or_default();
                has_any_word(&hint, &["ext", "exterior", "external", "facade", "perimeter", "stoop", "outdoor"])
            }
            CategoryId::CurtainWallMullion | CategoryId::CurtainPanel => {
                let hint = meta.map(|m| format!("{} {}", m.mark, m.comments)).unwrap_or_default();
                !has_any_word(&hint, &["int", "interior", "internal", "partition"])
            }
            _ => false,
        };

        let load_bearing = asm.map(|a| a.layers.iter().any(|l| l.structural)).unwrap_or_else(|| match el.category {
            CategoryId::Floor | CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::StructuralFoundation => {
                let hint = meta.map(|m| format!("{} {}", m.mark, m.comments)).unwrap_or_default();
                !has_any_word(&hint, &["nonstructural", "decorative", "ornamental"])
            }
            _ => false,
        });

        let mut prop_ids: Vec<u64> = Vec::new();
        let p_ref = alloc();
        extra_lines
            .push(format!("#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{}'),$);", escape_step_string(&reference_str)));
        prop_ids.push(p_ref);

        if !matches!(
            el.category,
            CategoryId::StairRun
                | CategoryId::Duct
                | CategoryId::Pipe
                | CategoryId::CableTray
                | CategoryId::StructuralFoundation
                | CategoryId::DuctFitting
                | CategoryId::PipeFitting
                | CategoryId::CableTrayFitting
                | CategoryId::AirTerminal
                | CategoryId::PlumbingFixture
                | CategoryId::LightingFixture
        ) {
            let p_ext = alloc();
            extra_lines.push(format!(
                "#{p_ext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN({}),$);",
                if is_external { ".T." } else { ".F." }
            ));
            prop_ids.push(p_ext);
        }

        if matches!(
            el.category,
            CategoryId::Wall
                | CategoryId::Floor
                | CategoryId::Column
                | CategoryId::StructuralColumn
                | CategoryId::Beam
                | CategoryId::StructuralFoundation
                | CategoryId::CurtainWallMullion
                | CategoryId::CurtainPanel
        ) {
            let p_lb = alloc();
            extra_lines.push(format!(
                "#{p_lb}=IFCPROPERTYSINGLEVALUE('LoadBearing',$,IFCBOOLEAN({}),$);",
                if load_bearing { ".T." } else { ".F." }
            ));
            prop_ids.push(p_lb);
        }

        if el.category == CategoryId::Beam {
            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
            let span_m = dx.max(dy);
            if span_m.is_finite() && span_m > 1e-4 {
                let p_span = alloc();
                extra_lines.push(format!("#{p_span}=IFCPROPERTYSINGLEVALUE('Span',$,IFCPOSITIVELENGTHMEASURE({span_m:.4}),$);"));
                prop_ids.push(p_span);
            }
        }

        if el.category == CategoryId::CurtainWallMullion {
            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
            let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
            let span_m = dx.max(dy).max(dz);
            if span_m.is_finite() && span_m > 1e-4 {
                let p_span = alloc();
                extra_lines.push(format!("#{p_span}=IFCPROPERTYSINGLEVALUE('Span',$,IFCPOSITIVELENGTHMEASURE({span_m:.4}),$);"));
                prop_ids.push(p_span);
            }
        }

        if el.category == CategoryId::Duct {
            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
            let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
            let mut s = [dx, dy, dz];
            s.sort_by(|a, b| a.total_cmp(b));
            let nom_w = mep_run_by_elem
                .get(&eid)
                .map(|(r, _)| r.width_m.max(r.equivalent_diameter_m))
                .filter(|v| v.is_finite() && *v > 1e-4)
                .unwrap_or(s[1]);
            if nom_w.is_finite() && nom_w > 1e-4 {
                let p_nw = alloc();
                // IFC4 ADD2 TC1 Pset_DuctSegmentTypeCommon.NominalDiameterOrWidth is P_LISTVALUE
                extra_lines
                    .push(format!("#{p_nw}=IFCPROPERTYLISTVALUE('NominalDiameterOrWidth',$,(IFCPOSITIVELENGTHMEASURE({nom_w:.4})),$);"));
                prop_ids.push(p_nw);
            }
        }

        if el.category == CategoryId::Pipe {
            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
            let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
            let mut s = [dx, dy, dz];
            s.sort_by(|a, b| a.total_cmp(b));
            let outer_d = mep_run_by_elem
                .get(&eid)
                .map(|(r, _)| r.equivalent_diameter_m.max(r.width_m))
                .filter(|v| v.is_finite() && *v > 1e-4)
                .unwrap_or(s[1]);
            if outer_d.is_finite() && outer_d > 1e-4 {
                let inner_d = (outer_d * 0.90).max(1e-4);
                let p_nd = alloc();
                extra_lines.push(format!("#{p_nd}=IFCPROPERTYSINGLEVALUE('NominalDiameter',$,IFCPOSITIVELENGTHMEASURE({outer_d:.4}),$);"));
                prop_ids.push(p_nd);
                let p_od = alloc();
                extra_lines.push(format!("#{p_od}=IFCPROPERTYSINGLEVALUE('OuterDiameter',$,IFCPOSITIVELENGTHMEASURE({outer_d:.4}),$);"));
                prop_ids.push(p_od);
                let p_id = alloc();
                extra_lines.push(format!("#{p_id}=IFCPROPERTYSINGLEVALUE('InnerDiameter',$,IFCPOSITIVELENGTHMEASURE({inner_d:.4}),$);"));
                prop_ids.push(p_id);
            }
        }

        if el.category == CategoryId::Stair
            && let Some(srec) = stair_rec_by_elem.get(&eid)
        {
            let total_treads = srec.total_risers.saturating_sub(srec.run_ids.len().max(1)).max(1);
            let p_nr = alloc();
            extra_lines.push(format!("#{p_nr}=IFCPROPERTYSINGLEVALUE('NumberOfRiser',$,IFCCOUNTMEASURE({}),$);", srec.total_risers));
            prop_ids.push(p_nr);
            let p_nt = alloc();
            extra_lines.push(format!("#{p_nt}=IFCPROPERTYSINGLEVALUE('NumberOfTreads',$,IFCCOUNTMEASURE({total_treads}),$);"));
            prop_ids.push(p_nt);
            if srec.actual_riser_m.is_finite() && srec.actual_riser_m > 1e-4 {
                let p_rh = alloc();
                extra_lines.push(format!(
                    "#{p_rh}=IFCPROPERTYSINGLEVALUE('RiserHeight',$,IFCPOSITIVELENGTHMEASURE({:.4}),$);",
                    srec.actual_riser_m
                ));
                prop_ids.push(p_rh);
            }
            if srec.tread_depth_m.is_finite() && srec.tread_depth_m > 1e-4 {
                let p_tl = alloc();
                extra_lines.push(format!(
                    "#{p_tl}=IFCPROPERTYSINGLEVALUE('TreadLength',$,IFCPOSITIVELENGTHMEASURE({:.4}),$);",
                    srec.tread_depth_m
                ));
                prop_ids.push(p_tl);
            }
            let p_wt = alloc();
            extra_lines.push(format!("#{p_wt}=IFCPROPERTYSINGLEVALUE('WaistThickness',$,IFCPOSITIVELENGTHMEASURE(0.2000),$);"));
            prop_ids.push(p_wt);
            let p_fe = alloc();
            extra_lines.push(format!(
                "#{p_fe}=IFCPROPERTYSINGLEVALUE('FireExit',$,IFCBOOLEAN({}),$);",
                if srec.code_compliant { ".T." } else { ".F." }
            ));
            prop_ids.push(p_fe);
        }

        if el.category == CategoryId::StairRun {
            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
            let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
            if let Some((_, _, n_risers, n_treads, riser_m, tread_m)) =
                compute_flight_steps(dx, dy, dz, stair_rec_by_elem.get(&eid).copied())
            {
                let p_nr = alloc();
                extra_lines.push(format!("#{p_nr}=IFCPROPERTYSINGLEVALUE('NumberOfRiser',$,IFCCOUNTMEASURE({n_risers}),$);"));
                prop_ids.push(p_nr);
                let p_nt = alloc();
                extra_lines.push(format!("#{p_nt}=IFCPROPERTYSINGLEVALUE('NumberOfTreads',$,IFCCOUNTMEASURE({n_treads}),$);"));
                prop_ids.push(p_nt);
                let p_rh = alloc();
                extra_lines.push(format!("#{p_rh}=IFCPROPERTYSINGLEVALUE('RiserHeight',$,IFCPOSITIVELENGTHMEASURE({riser_m:.4}),$);"));
                prop_ids.push(p_rh);
                let p_tl = alloc();
                extra_lines.push(format!("#{p_tl}=IFCPROPERTYSINGLEVALUE('TreadLength',$,IFCPOSITIVELENGTHMEASURE({tread_m:.4}),$);"));
                prop_ids.push(p_tl);
                let p_wt = alloc();
                extra_lines.push(format!("#{p_wt}=IFCPROPERTYSINGLEVALUE('WaistThickness',$,IFCPOSITIVELENGTHMEASURE(0.2000),$);"));
                prop_ids.push(p_wt);
            }
        }

        // Wave 10: Thermal, Fire & Acoustic performance completeness inside standard Pset_*Common
        let resolved_u_val: Option<f64> = match el.category {
            CategoryId::Wall => {
                asm.map(|a| a.u_value_w_m2k).filter(|u| u.is_finite() && *u > 0.0).or(Some(if is_external { 0.2800 } else { 1.2000 }))
            }
            CategoryId::Floor => asm.map(|a| a.u_value_w_m2k).filter(|u| u.is_finite() && *u > 0.0).or(Some(0.2500)),
            CategoryId::Roof => asm.map(|a| a.u_value_w_m2k).filter(|u| u.is_finite() && *u > 0.0).or(Some(0.1800)),
            CategoryId::Door => Some(1.8000),
            CategoryId::Window => Some(1.9000),
            _ => None,
        };
        if let Some(u_val) = resolved_u_val {
            let p_u = alloc();
            extra_lines
                .push(format!("#{p_u}=IFCPROPERTYSINGLEVALUE('ThermalTransmittance',$,IFCTHERMALTRANSMITTANCEMEASURE({u_val:.4}),$);"));
            prop_ids.push(p_u);
        }

        let resolved_fire_rating: String = if !fire_rating.is_empty() {
            fire_rating.clone()
        } else {
            match el.category {
                CategoryId::Wall => if is_external { "2HR" } else { "1HR" }.to_string(),
                CategoryId::Floor | CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam => "2HR".to_string(),
                CategoryId::Roof | CategoryId::Door => "1HR".to_string(),
                _ => String::new(),
            }
        };
        if !resolved_fire_rating.is_empty()
            && !matches!(
                el.category,
                CategoryId::Room
                    | CategoryId::StairRun
                    | CategoryId::Duct
                    | CategoryId::Pipe
                    | CategoryId::CableTray
                    | CategoryId::StructuralFoundation
            )
        {
            let p_fr = alloc();
            extra_lines.push(format!(
                "#{p_fr}=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('{}'),$);",
                escape_step_string(&resolved_fire_rating)
            ));
            prop_ids.push(p_fr);
        }

        let resolved_acoustic_rating: Option<&'static str> = match el.category {
            CategoryId::Wall => Some(if is_external { "STC 52" } else { "STC 45" }),
            CategoryId::Floor => Some("STC 55"),
            CategoryId::Roof => Some("STC 50"),
            CategoryId::Door => Some("STC 32"),
            CategoryId::Window => Some("STC 34"),
            _ => None,
        };
        if let Some(stc) = resolved_acoustic_rating {
            let p_ac = alloc();
            extra_lines.push(format!("#{p_ac}=IFCPROPERTYSINGLEVALUE('AcousticRating',$,IFCLABEL('{stc}'),$);"));
            prop_ids.push(p_ac);
        }

        if el.category == CategoryId::Room {
            let area_m2 = cat.room_geometry.get(&eid).map(|rg| rg.area_m2).filter(|a| a.is_finite() && *a > 0.0).unwrap_or_else(|| {
                let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
                let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
                (dx * dy).max(0.0)
            });
            if area_m2.is_finite() && area_m2 > 0.0 {
                let p_gpa = alloc();
                extra_lines.push(format!("#{p_gpa}=IFCPROPERTYSINGLEVALUE('GrossPlannedArea',$,IFCAREAMEASURE({area_m2:.4}),$);"));
                prop_ids.push(p_gpa);
            }
        }

        let prop_refs_csv = prop_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        let pset_sid = alloc();
        let pset_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-pset-{pset_name}-e{eid}"));
        extra_lines.push(format!("#{pset_sid}=IFCPROPERTYSET('{pset_guid}',$,'{pset_name}',$,({prop_refs_csv}));"));
        let rel_sid = alloc();
        let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-pset-{pset_name}-e{eid}"));
        extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{pset_sid});"));
        existing_elem_psets.entry(elem_step).or_default().insert(pset_name.to_string());
    }

    // 5. Emit ISO 16739-1 Type Objects (IFCWALLTYPE / IFCSLABTYPE / IFCROOFTYPE / IFCDOORTYPE /
    //    IFCWINDOWTYPE / IFCCOLUMNTYPE / IFCBEAMTYPE / IFCSTAIRTYPE / IFCSTAIRFLIGHTTYPE / IFCRAILINGTYPE)
    //    with type-level HasPropertySets (NEVER via IFCRELDEFINESBYPROPERTIES) + IFCRELDEFINESBYTYPE.
    #[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct TypeGroupKey {
        cat_ord: u8,
        source_key: String,
    }
    struct TypeGroupInfo {
        category: CategoryId,
        type_name: String,
        stair_predefined: &'static str,
        assembly_id: Option<u32>,
        family_id: Option<u32>,
        occ_steps: Vec<u64>,
    }
    let mut type_groups: BTreeMap<TypeGroupKey, TypeGroupInfo> = BTreeMap::new();
    for (&eid, el) in &elem_by_id {
        let cat_ord = match el.category {
            CategoryId::Wall => 0,
            CategoryId::Floor => 1,
            CategoryId::Roof => 2,
            CategoryId::Door => 3,
            CategoryId::Window => 4,
            CategoryId::Column | CategoryId::StructuralColumn => 5,
            CategoryId::Beam => 6,
            CategoryId::Stair => 7,
            CategoryId::StairRun => 8,
            CategoryId::Railing => 9,
            CategoryId::Duct => 10,
            CategoryId::Pipe => 11,
            CategoryId::CableTray => 12,
            CategoryId::StructuralFoundation => 13,
            CategoryId::CurtainWallMullion => 14,
            CategoryId::CurtainPanel => 15,
            CategoryId::Ceiling => 16,
            CategoryId::DuctFitting => 17,
            CategoryId::PipeFitting => 18,
            CategoryId::CableTrayFitting => 19,
            CategoryId::AirTerminal => 20,
            CategoryId::PlumbingFixture => 21,
            CategoryId::LightingFixture => 22,
            CategoryId::Sprinkler => 23,
            _ => continue,
        };
        let Some(&elem_step) = elem_step_by_rvt_id.get(&eid) else {
            continue;
        };
        if existing_typed_occurrences.contains(&elem_step) {
            continue;
        }
        let stair_predefined = if el.category == CategoryId::Stair
            && let Some(srec) = stair_rec_by_elem.get(&eid)
        {
            if srec.layout.eq_ignore_ascii_case("Switchback") {
                ".HALF_TURN_STAIR."
            } else if srec.run_ids.len() >= 2 {
                ".TWO_STRAIGHT_RUN_STAIR."
            } else {
                ".STRAIGHT_RUN_STAIR."
            }
        } else {
            ".NOTDEFINED."
        };
        let (source_key, type_name, assembly_id, family_id) = if let Some(&aid) = cat.element_compound_assignments.get(&eid)
            && let Some(asm) = cat.compound_assemblies.get(&aid)
        {
            (format!("asm:{aid}"), asm.name.clone(), Some(aid), None)
        } else if let Some(tid) = cat.element_meta.get(&eid).and_then(|m| m.type_id)
            && let Some(fam) = cat.families.get(&tid)
        {
            (format!("fam:{tid}"), fam.name.clone(), None, Some(tid))
        } else if el.category == CategoryId::Stair
            && let Some(srec) = stair_rec_by_elem.get(&eid)
        {
            (format!("stair:{}:{:.2}", srec.layout, srec.run_width_m), format!("Assembled Stair - {:.2}m", srec.run_width_m), None, None)
        } else if el.category == CategoryId::StairRun
            && let Some(srec) = stair_rec_by_elem.get(&eid)
        {
            (format!("flight:{:.2}", srec.run_width_m), format!("Straight Flight - {:.2}m", srec.run_width_m), None, None)
        } else if matches!(el.category, CategoryId::Duct | CategoryId::Pipe | CategoryId::CableTray)
            && let Some((mrun, _)) = mep_run_by_elem.get(&eid)
            && mrun.width_m.is_finite()
            && mrun.height_m.is_finite()
        {
            (
                format!("mep:{}:{:.3}x{:.3}", mrun.kind, mrun.width_m, mrun.height_m),
                format!("{} {:.0}x{:.0}mm", mrun.kind, mrun.width_m * 1000.0, mrun.height_m * 1000.0),
                None,
                None,
            )
        } else if el.category == CategoryId::CurtainWallMullion
            && let Some(cw) = curtain_wall_by_elem.get(&eid)
            && cw.mullion_width_m.is_finite()
            && cw.mullion_depth_m.is_finite()
        {
            (
                format!("cw-mullion:{:.3}x{:.3}", cw.mullion_width_m, cw.mullion_depth_m),
                format!("Curtain Wall Mullion {:.0}x{:.0}mm", cw.mullion_width_m * 1000.0, cw.mullion_depth_m * 1000.0),
                None,
                None,
            )
        } else if el.category == CategoryId::CurtainPanel
            && let Some(cw) = curtain_wall_by_elem.get(&eid)
            && cw.panel_thickness_m.is_finite()
        {
            (
                format!("cw-panel:{:.3}", cw.panel_thickness_m),
                format!("Curtain Wall Panel {:.0}mm", cw.panel_thickness_m * 1000.0),
                None,
                None,
            )
        } else {
            (format!("cat:{cat_ord}"), format!("RevCraft {:?} Type", el.category), None, None)
        };
        let entry = type_groups.entry(TypeGroupKey { cat_ord, source_key }).or_insert_with(|| TypeGroupInfo {
            category: el.category,
            type_name,
            stair_predefined,
            assembly_id,
            family_id,
            occ_steps: Vec::new(),
        });
        entry.occ_steps.push(elem_step);
    }

    for (key, mut group) in type_groups {
        group.occ_steps.sort_unstable();
        group.occ_steps.dedup();
        if group.occ_steps.is_empty() {
            continue;
        }
        let mut type_pset_refs: Vec<u64> = Vec::new();
        if let Some(aid) = group.assembly_id
            && let Some(asm) = cat.compound_assemblies.get(&aid)
        {
            let mut tp_ids: Vec<u64> = Vec::new();
            let p_name = alloc();
            extra_lines
                .push(format!("#{p_name}=IFCPROPERTYSINGLEVALUE('AssemblyName',$,IFCLABEL('{}'),$);", escape_step_string(&asm.name)));
            tp_ids.push(p_name);
            if asm.total_thickness_mm.is_finite() && asm.total_thickness_mm > 0.0 {
                let p_thk = alloc();
                extra_lines.push(format!(
                    "#{p_thk}=IFCPROPERTYSINGLEVALUE('TotalThicknessM',$,IFCLENGTHMEASURE({:.4}),$);",
                    asm.total_thickness_mm / 1000.0
                ));
                tp_ids.push(p_thk);
            }
            if asm.r_value_m2k_w.is_finite() && asm.r_value_m2k_w > 0.0 {
                let p_r = alloc();
                extra_lines.push(format!("#{p_r}=IFCPROPERTYSINGLEVALUE('ThermalResistanceR',$,IFCREAL({:.4}),$);", asm.r_value_m2k_w));
                tp_ids.push(p_r);
            }
            if asm.u_value_w_m2k.is_finite() && asm.u_value_w_m2k > 0.0 {
                let p_u = alloc();
                extra_lines.push(format!(
                    "#{p_u}=IFCPROPERTYSINGLEVALUE('ThermalTransmittanceU',$,IFCTHERMALTRANSMITTANCEMEASURE({:.4}),$);",
                    asm.u_value_w_m2k
                ));
                tp_ids.push(p_u);
            }
            let p_lc = alloc();
            extra_lines.push(format!("#{p_lc}=IFCPROPERTYSINGLEVALUE('LayerCount',$,IFCINTEGER({}),$);", asm.layers.len()));
            tp_ids.push(p_lc);

            let tp_csv = tp_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            let tpset_sid = alloc();
            let tpset_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-type-pset-asm-{}-{aid}", key.cat_ord));
            // Non-Pset_ custom prefix per ISO 16739-1 / ifc-syntax-property-sets
            extra_lines.push(format!("#{tpset_sid}=IFCPROPERTYSET('{tpset_guid}',$,'RevCraft_AssemblyType',$,({tp_csv}));"));
            type_pset_refs.push(tpset_sid);
        } else if let Some(tid) = group.family_id
            && let Some(fam) = cat.families.get(&tid)
            && !fam.fire_rating.trim().is_empty()
        {
            let p_fr = alloc();
            extra_lines.push(format!(
                "#{p_fr}=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('{}'),$);",
                escape_step_string(fam.fire_rating.trim())
            ));
            let tpset_sid = alloc();
            let tpset_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-type-pset-fam-{}-{tid}", key.cat_ord));
            extra_lines.push(format!("#{tpset_sid}=IFCPROPERTYSET('{tpset_guid}',$,'RevCraft_FamilyType',$,(#{p_fr}));"));
            type_pset_refs.push(tpset_sid);
        }

        let has_psets_str = if type_pset_refs.is_empty() {
            "$".to_string()
        } else {
            format!("({})", type_pset_refs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(","))
        };
        let type_sid = alloc();
        let type_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-type-{}-{}", key.cat_ord, key.source_key));
        let safe_type_name = escape_step_string(&group.type_name);
        let type_line = match group.category {
            CategoryId::Wall => {
                format!("#{type_sid}=IFCWALLTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.STANDARD.);")
            }
            CategoryId::Floor => format!("#{type_sid}=IFCSLABTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.FLOOR.);"),
            CategoryId::Roof => {
                format!("#{type_sid}=IFCROOFTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.FLAT_ROOF.);")
            }
            CategoryId::Door => format!(
                "#{type_sid}=IFCDOORTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.DOOR.,.SINGLE_SWING_LEFT.,.F.,$);"
            ),
            CategoryId::Window => format!(
                "#{type_sid}=IFCWINDOWTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.WINDOW.,.SINGLE_PANEL.,.F.,$);"
            ),
            CategoryId::Column | CategoryId::StructuralColumn => {
                format!("#{type_sid}=IFCCOLUMNTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.COLUMN.);")
            }
            CategoryId::Beam => {
                format!("#{type_sid}=IFCBEAMTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.BEAM.);")
            }
            CategoryId::Stair => {
                format!(
                    "#{type_sid}=IFCSTAIRTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,{});",
                    group.stair_predefined
                )
            }
            CategoryId::StairRun => {
                format!("#{type_sid}=IFCSTAIRFLIGHTTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.STRAIGHT.);")
            }
            CategoryId::Railing => {
                format!("#{type_sid}=IFCRAILINGTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.GUARDRAIL.);")
            }
            CategoryId::Duct => {
                format!("#{type_sid}=IFCDUCTSEGMENTTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.RIGIDSEGMENT.);")
            }
            CategoryId::Pipe => {
                format!("#{type_sid}=IFCPIPESEGMENTTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.RIGIDSEGMENT.);")
            }
            CategoryId::CableTray => {
                format!(
                    "#{type_sid}=IFCCABLECARRIERSEGMENTTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.CABLETRAYSEGMENT.);"
                )
            }
            CategoryId::StructuralFoundation => {
                format!("#{type_sid}=IFCFOOTINGTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.PAD_FOOTING.);")
            }
            CategoryId::CurtainWallMullion => {
                format!("#{type_sid}=IFCMEMBERTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.MULLION.);")
            }
            CategoryId::CurtainPanel => {
                format!("#{type_sid}=IFCPLATETYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.CURTAIN_PANEL.);")
            }
            CategoryId::Ceiling => {
                format!("#{type_sid}=IFCCOVERINGTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.CEILING.);")
            }
            CategoryId::DuctFitting => {
                format!("#{type_sid}=IFCDUCTFITTINGTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.BEND.);")
            }
            CategoryId::PipeFitting => {
                format!("#{type_sid}=IFCPIPEFITTINGTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.BEND.);")
            }
            CategoryId::CableTrayFitting => {
                format!("#{type_sid}=IFCCABLECARRIERFITTINGTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.BEND.);")
            }
            CategoryId::AirTerminal => {
                format!("#{type_sid}=IFCAIRTERMINALTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.DIFFUSER.);")
            }
            CategoryId::PlumbingFixture => {
                format!("#{type_sid}=IFCSANITARYTERMINALTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.SINK.);")
            }
            CategoryId::LightingFixture => {
                format!("#{type_sid}=IFCLIGHTFIXTURETYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.POINTSOURCE.);")
            }
            CategoryId::Sprinkler => {
                format!(
                    "#{type_sid}=IFCFIRESUPPRESSIONTERMINALTYPE('{type_guid}',$,'{safe_type_name}',$,$,{has_psets_str},$,$,$,.SPRINKLER.);"
                )
            }
            _ => continue,
        };
        extra_lines.push(type_line);

        let occ_csv = group.occ_steps.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        let rel_sid = alloc();
        let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-type-{}-{}", key.cat_ord, key.source_key));
        extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYTYPE('{rel_guid}',$,$,$,({occ_csv}),#{type_sid});"));
        existing_typed_occurrences.extend(group.occ_steps.iter().copied());
    }

    // 6. Emit complete standard IFC4 Qto_*BaseQuantities for Door, Window, Roof, and Space
    //    (WR22 >= 0.0, UniqueQuantityNames, idempotent).
    for (&eid, el) in &elem_by_id {
        let Some(&elem_step) = elem_step_by_rvt_id.get(&eid) else {
            continue;
        };
        let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
        let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
        let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
        if !(dx.is_finite() && dy.is_finite() && dz.is_finite()) {
            continue;
        }
        match el.category {
            CategoryId::Door | CategoryId::Window => {
                let qto_name = if el.category == CategoryId::Door { "Qto_DoorBaseQuantities" } else { "Qto_WindowBaseQuantities" };
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let width_m = dx.max(dy).max(0.0);
                let height_m = dz.max(0.0);
                let area_m2 = (width_m * height_m).max(0.0);
                let perim_m = (2.0 * (width_m + height_m)).max(0.0);
                let qw = alloc();
                let qh = alloc();
                let qa = alloc();
                let qp = alloc();
                extra_lines.push(format!("#{qw}=IFCQUANTITYLENGTH('Width',$,$,{width_m:.4},$);"));
                extra_lines.push(format!("#{qh}=IFCQUANTITYLENGTH('Height',$,$,{height_m:.4},$);"));
                extra_lines.push(format!("#{qa}=IFCQUANTITYAREA('Area',$,$,{area_m2:.4},$);"));
                extra_lines.push(format!("#{qp}=IFCQUANTITYLENGTH('Perimeter',$,$,{perim_m:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!(
                    "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{qw},#{qh},#{qa},#{qp}));"
                ));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::Roof => {
                let qto_name = "Qto_RoofBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let proj_area = (dx * dy).max(0.0);
                let gross_area = proj_area;
                let net_area = gross_area;
                let qg = alloc();
                let qn = alloc();
                let qp = alloc();
                extra_lines.push(format!("#{qg}=IFCQUANTITYAREA('GrossArea',$,$,{gross_area:.4},$);"));
                extra_lines.push(format!("#{qn}=IFCQUANTITYAREA('NetArea',$,$,{net_area:.4},$);"));
                extra_lines.push(format!("#{qp}=IFCQUANTITYAREA('ProjectedArea',$,$,{proj_area:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{qg},#{qn},#{qp}));"));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::Ceiling => {
                let qto_name = "Qto_CoveringBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let width = dz.max(0.0);
                let area = (dx * dy).max(0.0);
                let qw = alloc();
                let qga = alloc();
                let qna = alloc();
                extra_lines.push(format!("#{qw}=IFCQUANTITYLENGTH('Width',$,$,{width:.4},$);"));
                extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossArea',$,$,{area:.4},$);"));
                extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetArea',$,$,{area:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{qw},#{qga},#{qna}));"));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::Room => {
                let qto_name = "Qto_SpaceBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let (area_m2, perim_m, height_m) = if let Some(rg) = cat.room_geometry.get(&eid)
                    && rg.area_m2.is_finite()
                    && rg.perimeter_m.is_finite()
                    && rg.height_m.is_finite()
                {
                    (rg.area_m2.max(0.0), rg.perimeter_m.max(0.0), rg.height_m.max(0.0))
                } else {
                    ((dx * dy).max(0.0), (2.0 * (dx + dy)).max(0.0), dz.max(0.0))
                };
                let vol_m3 = (area_m2 * height_m).max(0.0);
                let qh = alloc();
                let qga = alloc();
                let qna = alloc();
                let qgp = alloc();
                let qgv = alloc();
                let qnv = alloc();
                extra_lines.push(format!("#{qh}=IFCQUANTITYLENGTH('Height',$,$,{height_m:.4},$);"));
                extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossFloorArea',$,$,{area_m2:.4},$);"));
                extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetFloorArea',$,$,{area_m2:.4},$);"));
                extra_lines.push(format!("#{qgp}=IFCQUANTITYLENGTH('GrossPerimeter',$,$,{perim_m:.4},$);"));
                extra_lines.push(format!("#{qgv}=IFCQUANTITYVOLUME('GrossVolume',$,$,{vol_m3:.4},$);"));
                extra_lines.push(format!("#{qnv}=IFCQUANTITYVOLUME('NetVolume',$,$,{vol_m3:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!(
                    "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{qh},#{qga},#{qna},#{qgp},#{qgv},#{qnv}));"
                ));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
                existing_elem_qtos.entry(elem_step).or_default().insert(qto_name.to_string());
            }
            CategoryId::Column | CategoryId::StructuralColumn => {
                let qto_name = "Qto_ColumnBaseQuantities";
                let length = dz.max(0.0);
                let xs_area = (dx * dy).max(0.0);
                let outer_surf = (2.0 * (dx + dy) * length).max(0.0);
                let gross_surf = (outer_surf + 2.0 * xs_area).max(0.0);
                let gross_vol = (xs_area * length).max(0.0);
                if let Some(&qto_sid) = col_beam_qto_by_elem.get(&elem_step) {
                    let existing_names: BTreeSet<&str> = qto_existing_qty_refs
                        .get(&qto_sid)
                        .into_iter()
                        .flatten()
                        .filter_map(|qid| qty_entity_names.get(qid).map(String::as_str))
                        .collect();
                    let mut added = Vec::new();
                    for (name, kind, val) in [
                        ("Length", "IFCQUANTITYLENGTH", length),
                        ("CrossSectionArea", "IFCQUANTITYAREA", xs_area),
                        ("OuterSurfaceArea", "IFCQUANTITYAREA", outer_surf),
                        ("GrossSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("NetSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                        ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ] {
                        if !existing_names.contains(name) {
                            let qid = alloc();
                            extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                            added.push(qid);
                        }
                    }
                    if !added.is_empty() {
                        qto_additions.entry(qto_sid).or_default().extend(added);
                    }
                } else if !existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    let mut qids = Vec::new();
                    for (name, kind, val) in [
                        ("Length", "IFCQUANTITYLENGTH", length),
                        ("CrossSectionArea", "IFCQUANTITYAREA", xs_area),
                        ("OuterSurfaceArea", "IFCQUANTITYAREA", outer_surf),
                        ("GrossSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("NetSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                        ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ] {
                        let qid = alloc();
                        extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                        qids.push(format!("#{qid}"));
                    }
                    let qto_sid = alloc();
                    let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                    extra_lines.push(format!(
                        "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',({}));",
                        qids.join(",")
                    ));
                    let rel_sid = alloc();
                    let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                    extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
                }
            }
            CategoryId::Beam => {
                let qto_name = "Qto_BeamBaseQuantities";
                let length = dx.max(dy).max(0.0);
                let width = dx.min(dy).max(0.0);
                let xs_area = (width * dz).max(0.0);
                let outer_surf = (2.0 * (width + dz) * length).max(0.0);
                let gross_surf = (outer_surf + 2.0 * xs_area).max(0.0);
                let gross_vol = (xs_area * length).max(0.0);
                if let Some(&qto_sid) = col_beam_qto_by_elem.get(&elem_step) {
                    let existing_names: BTreeSet<&str> = qto_existing_qty_refs
                        .get(&qto_sid)
                        .into_iter()
                        .flatten()
                        .filter_map(|qid| qty_entity_names.get(qid).map(String::as_str))
                        .collect();
                    let mut added = Vec::new();
                    for (name, kind, val) in [
                        ("Length", "IFCQUANTITYLENGTH", length),
                        ("CrossSectionArea", "IFCQUANTITYAREA", xs_area),
                        ("OuterSurfaceArea", "IFCQUANTITYAREA", outer_surf),
                        ("GrossSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("NetSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                        ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ] {
                        if !existing_names.contains(name) {
                            let qid = alloc();
                            extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                            added.push(qid);
                        }
                    }
                    if !added.is_empty() {
                        qto_additions.entry(qto_sid).or_default().extend(added);
                    }
                } else if !existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    let mut qids = Vec::new();
                    for (name, kind, val) in [
                        ("Length", "IFCQUANTITYLENGTH", length),
                        ("CrossSectionArea", "IFCQUANTITYAREA", xs_area),
                        ("OuterSurfaceArea", "IFCQUANTITYAREA", outer_surf),
                        ("GrossSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("NetSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                        ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                        ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ] {
                        let qid = alloc();
                        extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                        qids.push(format!("#{qid}"));
                    }
                    let qto_sid = alloc();
                    let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                    extra_lines.push(format!(
                        "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',({}));",
                        qids.join(",")
                    ));
                    let rel_sid = alloc();
                    let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                    extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
                }
            }
            CategoryId::StairRun => {
                let qto_name = "Qto_StairFlightBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let Some((flight_len, extrude_w, _, n_treads, riser_m, tread_m)) =
                    compute_flight_steps(dx, dy, dz, stair_rec_by_elem.get(&eid).copied())
                else {
                    continue;
                };
                let (_, prof_area, top_y) = build_stepped_flight_profile(flight_len, n_treads, riser_m, tread_m);
                let sloped_len = flight_len.hypot(top_y).max(0.0);
                let gross_vol = (prof_area * extrude_w).max(0.0);
                let ql = alloc();
                let qgv = alloc();
                let qnv = alloc();
                extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{sloped_len:.4},$);"));
                extra_lines.push(format!("#{qgv}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol:.4},$);"));
                extra_lines.push(format!("#{qnv}=IFCQUANTITYVOLUME('NetVolume',$,$,{gross_vol:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{ql},#{qgv},#{qnv}));"));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::Duct => {
                let qto_name = "Qto_DuctSegmentBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let mut s = [dx, dy, dz];
                s.sort_by(|a, b| a.total_cmp(b));
                // Prefer exact run centerline length & profile dims over sorted AABB (prevents stub-segment axis swap)
                let (length, w, h) = if let Some(&(mrun, seg_len)) = mep_run_by_elem.get(&eid)
                    && seg_len.is_finite()
                    && seg_len > 1e-4
                    && mrun.width_m.is_finite()
                    && mrun.width_m > 1e-4
                    && mrun.height_m.is_finite()
                    && mrun.height_m > 1e-4
                {
                    (seg_len, mrun.width_m, mrun.height_m)
                } else {
                    (s[2].max(0.0), s[1].max(0.0), s[0].max(0.0))
                };
                let gross_xs = (w * h).max(0.0);
                // Fallback 0.96 net/gross cross-section heuristic when sheet-metal wall gauge is unspecified
                let net_xs = (gross_xs * 0.96).max(0.0);
                let outer_surf = (2.0 * (w + h) * length).max(0.0);
                let ql = alloc();
                let qgxs = alloc();
                let qnxs = alloc();
                let qos = alloc();
                extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{length:.4},$);"));
                extra_lines.push(format!("#{qgxs}=IFCQUANTITYAREA('GrossCrossSectionArea',$,$,{gross_xs:.4},$);"));
                extra_lines.push(format!("#{qnxs}=IFCQUANTITYAREA('NetCrossSectionArea',$,$,{net_xs:.4},$);"));
                extra_lines.push(format!("#{qos}=IFCQUANTITYAREA('OuterSurfaceArea',$,$,{outer_surf:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!(
                    "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{ql},#{qgxs},#{qnxs},#{qos}));"
                ));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::Pipe => {
                let qto_name = "Qto_PipeSegmentBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let mut s = [dx, dy, dz];
                s.sort_by(|a, b| a.total_cmp(b));
                let (length, d) = if let Some(&(mrun, seg_len)) = mep_run_by_elem.get(&eid)
                    && seg_len.is_finite()
                    && seg_len > 1e-4
                {
                    let nom_d = mrun.equivalent_diameter_m.max(mrun.width_m);
                    let eff_d = if nom_d.is_finite() && nom_d > 1e-4 { nom_d } else { s[1].max(s[0]).max(0.0) };
                    (seg_len, eff_d)
                } else {
                    (s[2].max(0.0), s[1].max(s[0]).max(0.0))
                };
                let r = 0.5 * d;
                let gross_xs = (std::f64::consts::PI * r * r).max(0.0);
                // Fallback 0.81 net/gross cross-section heuristic (r_in = 0.9 * r_out) when schedule wall thickness is unspecified
                let net_xs = (gross_xs * 0.81).max(0.0);
                let outer_surf = (std::f64::consts::PI * d * length).max(0.0);
                let ql = alloc();
                let qgxs = alloc();
                let qnxs = alloc();
                let qos = alloc();
                extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{length:.4},$);"));
                extra_lines.push(format!("#{qgxs}=IFCQUANTITYAREA('GrossCrossSectionArea',$,$,{gross_xs:.4},$);"));
                extra_lines.push(format!("#{qnxs}=IFCQUANTITYAREA('NetCrossSectionArea',$,$,{net_xs:.4},$);"));
                extra_lines.push(format!("#{qos}=IFCQUANTITYAREA('OuterSurfaceArea',$,$,{outer_surf:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!(
                    "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{ql},#{qgxs},#{qnxs},#{qos}));"
                ));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::CableTray => {
                let qto_name = "Qto_CableCarrierSegmentBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let mut s = [dx, dy, dz];
                s.sort_by(|a, b| a.total_cmp(b));
                let (length, w, h) = if let Some(&(mrun, seg_len)) = mep_run_by_elem.get(&eid)
                    && seg_len.is_finite()
                    && seg_len > 1e-4
                    && mrun.width_m.is_finite()
                    && mrun.width_m > 1e-4
                    && mrun.height_m.is_finite()
                    && mrun.height_m > 1e-4
                {
                    (seg_len, mrun.width_m, mrun.height_m)
                } else {
                    (s[2].max(0.0), s[1].max(0.0), s[0].max(0.0))
                };
                let xs = (w * h).max(0.0);
                let outer_surf = (2.0 * (w + h) * length).max(0.0);
                let ql = alloc();
                let qxs = alloc();
                let qos = alloc();
                extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{length:.4},$);"));
                extra_lines.push(format!("#{qxs}=IFCQUANTITYAREA('CrossSectionArea',$,$,{xs:.4},$);"));
                extra_lines.push(format!("#{qos}=IFCQUANTITYAREA('OuterSurfaceArea',$,$,{outer_surf:.4},$);"));
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',(#{ql},#{qxs},#{qos}));"));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::StructuralFoundation => {
                let qto_name = "Qto_FootingBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let length = dx.max(dy).max(0.0);
                let width = dx.min(dy).max(0.0);
                let height = dz.max(0.0);
                let xs_area = (length * width).max(0.0);
                let outer_surf = (2.0 * (length + width) * height).max(0.0);
                let gross_surf = (outer_surf + 2.0 * xs_area).max(0.0);
                let gross_vol = (xs_area * height).max(0.0);
                let mut qids = Vec::new();
                for (name, kind, val) in [
                    ("Length", "IFCQUANTITYLENGTH", length),
                    ("Width", "IFCQUANTITYLENGTH", width),
                    ("Height", "IFCQUANTITYLENGTH", height),
                    ("CrossSectionArea", "IFCQUANTITYAREA", xs_area),
                    ("OuterSurfaceArea", "IFCQUANTITYAREA", outer_surf),
                    ("GrossSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                    ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                ] {
                    let qid = alloc();
                    extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                    qids.push(format!("#{qid}"));
                }
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',({}));", qids.join(",")));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::CurtainWallMullion => {
                let qto_name = "Qto_MemberBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let mut s = [dx, dy, dz];
                s.sort_by(|a, b| a.total_cmp(b));
                let length = s[2].max(0.0);
                let w = s[1].max(0.0);
                let h = s[0].max(0.0);
                let xs_area = (w * h).max(0.0);
                let outer_surf = (2.0 * (w + h) * length).max(0.0);
                let gross_surf = (outer_surf + 2.0 * xs_area).max(0.0);
                let gross_vol = (xs_area * length).max(0.0);
                let mut qids = Vec::new();
                for (name, kind, val) in [
                    ("Length", "IFCQUANTITYLENGTH", length),
                    ("CrossSectionArea", "IFCQUANTITYAREA", xs_area),
                    ("OuterSurfaceArea", "IFCQUANTITYAREA", outer_surf),
                    ("GrossSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                    ("NetSurfaceArea", "IFCQUANTITYAREA", gross_surf),
                    ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                ] {
                    let qid = alloc();
                    extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                    qids.push(format!("#{qid}"));
                }
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',({}));", qids.join(",")));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            CategoryId::CurtainPanel => {
                let qto_name = "Qto_PlateBaseQuantities";
                if existing_elem_qtos.get(&elem_step).is_some_and(|s| s.contains(qto_name)) {
                    continue;
                }
                let mut s = [dx, dy, dz];
                s.sort_by(|a, b| a.total_cmp(b));
                let thickness = s[0].max(0.0);
                let dim_a = s[1].max(0.0);
                let dim_b = s[2].max(0.0);
                let perimeter = (2.0 * (dim_a + dim_b)).max(0.0);
                let gross_area = (dim_a * dim_b).max(0.0);
                let gross_vol = (gross_area * thickness).max(0.0);
                let mut qids = Vec::new();
                for (name, kind, val) in [
                    ("Width", "IFCQUANTITYLENGTH", thickness),
                    ("Perimeter", "IFCQUANTITYLENGTH", perimeter),
                    ("GrossArea", "IFCQUANTITYAREA", gross_area),
                    ("NetArea", "IFCQUANTITYAREA", gross_area),
                    ("GrossVolume", "IFCQUANTITYVOLUME", gross_vol),
                    ("NetVolume", "IFCQUANTITYVOLUME", gross_vol),
                ] {
                    let qid = alloc();
                    extra_lines.push(format!("#{qid}={kind}('{name}',$,$,{val:.4},$);"));
                    qids.push(format!("#{qid}"));
                }
                let qto_sid = alloc();
                let qto_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-qto-{qto_name}-e{eid}"));
                extra_lines
                    .push(format!("#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'{qto_name}',$,'RevCraft Studio',({}));", qids.join(",")));
                let rel_sid = alloc();
                let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-qto-{qto_name}-e{eid}"));
                extra_lines.push(format!("#{rel_sid}=IFCRELDEFINESBYPROPERTIES('{rel_guid}',$,$,$,(#{elem_step}),#{qto_sid});"));
            }
            _ => {}
        }
    }

    // 7. Wave 5: Multi-Story IFCSTAIR Decomposition (IFCRELAGGREGATES) + Real Stepped 3D
    //    IFCSTAIRFLIGHT SweptSolid Geometry + Populated NumberOfRisers / NumberOfTreads /
    //    RiserHeight / TreadLength.
    for srec in cat.stairs.values() {
        let Some(&stair_step) = elem_step_by_rvt_id.get(&srec.stair_element_id) else {
            continue;
        };
        let mut child_steps: Vec<u64> = Vec::new();
        for &cid in srec.run_ids.iter().chain(srec.landing_ids.iter()).chain(srec.railing_ids.iter()) {
            if let Some(&cstep) = elem_step_by_rvt_id.get(&cid) {
                child_steps.push(cstep);
            }
        }
        child_steps.sort_unstable();
        child_steps.dedup();

        // 7a. Rewrite IFCSTAIR with semantic PredefinedType, Name, and Representation=$ when decomposed
        if let Some(raw_rhs) = raw_stair_rhs_by_sid.get(&stair_step)
            && let Some(args) = split_step_top_level_args(raw_rhs)
            && args.len() >= 9
        {
            let stair_predefined = if srec.layout.eq_ignore_ascii_case("Switchback") {
                ".HALF_TURN_STAIR."
            } else if srec.run_ids.len() >= 2 {
                ".TWO_STRAIGHT_RUN_STAIR."
            } else {
                ".STRAIGHT_RUN_STAIR."
            };
            let rep_str = if child_steps.is_empty() {
                args[6]
            } else {
                if let Some(old_pds) = parse_single_step_ref(args[6]) {
                    candidate_superseded_pds.insert(old_pds);
                }
                "$"
            };
            let name_arg = if srec.name.trim().is_empty() { args[2].to_string() } else { format!("'{}'", escape_step_string(&srec.name)) };
            let new_line = format!(
                "#{stair_step}=IFCSTAIR({},{},{name_arg},{},{},{},{rep_str},{},{stair_predefined});",
                args[0], args[1], args[3], args[4], args[5], args[7]
            );
            if new_line != format!("#{stair_step}={raw_rhs}") {
                line_replacements.insert(stair_step, new_line);
            }
        }

        // 7b. Emit IFCRELAGGREGATES (IfcStair -> flights + landings + railings) & strip ONLY
        //     actually-aggregated children from IFCRELCONTAINEDINSPATIALSTRUCTURE (ISO 16739-1).
        if !child_steps.is_empty() {
            if let Some(existing_children) = existing_agg_children_by_parent.get(&stair_step) {
                for &cstep in &child_steps {
                    if existing_children.contains(&cstep) {
                        spatial_containment_removals.insert(cstep);
                    }
                }
            } else {
                let agg_sid = alloc();
                let agg_guid = deterministic_compound_ifc_guid(srec.stair_element_id, &format!("revcraft-stair-agg-{}", srec.id));
                let children_csv = child_steps.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                extra_lines.push(format!("#{agg_sid}=IFCRELAGGREGATES('{agg_guid}',$,'StairAssembly',$,#{stair_step},({children_csv}));"));
                for &cstep in &child_steps {
                    spatial_containment_removals.insert(cstep);
                }
            }
        }

        // 7c. Rewrite each IFCSTAIRFLIGHT with real stepped 3D IfcExtrudedAreaSolid + riser/tread attributes
        if let (Some(geom_ctx), Some(bldg_pl)) = (geom_ctx_id, bldg_pl_id) {
            let (dir_z, _dir_x, world_cs) = match shared_geom {
                Some(ids) => ids,
                None => {
                    let dz_id = alloc();
                    extra_lines.push(format!("#{dz_id}=IFCDIRECTION((0.,0.,1.));"));
                    let dx_id = alloc();
                    extra_lines.push(format!("#{dx_id}=IFCDIRECTION((1.,0.,0.));"));
                    let orig = alloc();
                    extra_lines.push(format!("#{orig}=IFCCARTESIANPOINT((0.,0.,0.));"));
                    let wcs = alloc();
                    extra_lines.push(format!("#{wcs}=IFCAXIS2PLACEMENT3D(#{orig},#{dz_id},#{dx_id});"));
                    shared_geom = Some((dz_id, dx_id, wcs));
                    (dz_id, dx_id, wcs)
                }
            };
            let is_switchback = srec.layout.eq_ignore_ascii_case("Switchback");
            for (run_idx, &rid) in srec.run_ids.iter().enumerate() {
                let (Some(&fstep), Some(fel)) = (elem_step_by_rvt_id.get(&rid), elem_by_id.get(&rid)) else {
                    continue;
                };
                let Some(raw_rhs) = raw_stair_rhs_by_sid.get(&fstep) else {
                    continue;
                };
                let Some(args) = split_step_top_level_args(raw_rhs) else {
                    continue;
                };
                // Idempotency: skip if NumberOfRisers (arg 8) is already populated
                if args.len() < 13 || args[8].trim() != "$" {
                    continue;
                }
                let x_min = ft_to_m(fel.bbox.min[0]);
                let y_min = ft_to_m(fel.bbox.min[1]);
                let z_min = ft_to_m(fel.bbox.min[2]);
                let x_max = ft_to_m(fel.bbox.max[0]);
                let y_max = ft_to_m(fel.bbox.max[1]);
                let z_max = ft_to_m(fel.bbox.max[2]);
                if !bbox_arr_finite([x_min, y_min, z_min], [x_max, y_max, z_max]) {
                    continue;
                }
                let dx = (x_max - x_min).abs();
                let dy = (y_max - y_min).abs();
                let dz = (z_max - z_min).abs();
                if dx < 1e-3 || dy < 1e-3 || dz < 1e-3 {
                    continue;
                }
                let reverse_run = is_switchback && (run_idx % 2 == 1);
                let eff_dir = match (srec.direction.as_str(), reverse_run) {
                    ("PosX", false) | ("NegX", true) => "PosX",
                    ("NegX", false) | ("PosX", true) => "NegX",
                    ("PosY", false) | ("NegY", true) => "PosY",
                    ("NegY", false) | ("PosY", true) => "NegY",
                    _ => "PosX",
                };
                let Some((flight_len, extrude_w, n_risers, n_treads, riser_m, tread_m)) = compute_flight_steps(dx, dy, dz, Some(srec))
                else {
                    continue;
                };
                // Right-hand-rule placement: local +X = ascent, local +Y = world +Z (UP),
                // local +Z = extrusion across run_width_m.
                let (orig_pt, axis_z, ref_x) = match eff_dir {
                    "PosX" => ([x_min, y_max, z_min], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
                    "NegX" => ([x_max, y_min, z_min], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]),
                    "PosY" => ([x_min, y_min, z_min], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
                    "NegY" => ([x_max, y_max, z_min], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
                    _ => ([x_min, y_max, z_min], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
                };
                let (poly_pts, _, _) = build_stepped_flight_profile(flight_len, n_treads, riser_m, tread_m);

                let pt_orig = alloc();
                extra_lines.push(format!("#{pt_orig}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));", orig_pt[0], orig_pt[1], orig_pt[2]));
                let ax_z = alloc();
                extra_lines.push(format!("#{ax_z}=IFCDIRECTION(({:.4},{:.4},{:.4}));", axis_z[0], axis_z[1], axis_z[2]));
                let ax_x = alloc();
                extra_lines.push(format!("#{ax_x}=IFCDIRECTION(({:.4},{:.4},{:.4}));", ref_x[0], ref_x[1], ref_x[2]));
                let ax3d = alloc();
                extra_lines.push(format!("#{ax3d}=IFCAXIS2PLACEMENT3D(#{pt_orig},#{ax_z},#{ax_x});"));
                let lp = alloc();
                extra_lines.push(format!("#{lp}=IFCLOCALPLACEMENT(#{bldg_pl},#{ax3d});"));

                let mut pt_ids: Vec<u64> = Vec::with_capacity(poly_pts.len() + 1);
                for p in &poly_pts {
                    let pid = alloc();
                    extra_lines.push(format!("#{pid}=IFCCARTESIANPOINT(({:.4},{:.4}));", p[0], p[1]));
                    pt_ids.push(pid);
                }
                if let Some(&first_pid) = pt_ids.first() {
                    pt_ids.push(first_pid);
                }
                let pt_csv = pt_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                let poly = alloc();
                extra_lines.push(format!("#{poly}=IFCPOLYLINE(({pt_csv}));"));
                let prof = alloc();
                extra_lines.push(format!("#{prof}=IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,'StairFlightProfile',#{poly});"));
                let solid = alloc();
                extra_lines.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},#{world_cs},#{dir_z},{extrude_w:.4});"));
                let rep = alloc();
                extra_lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{geom_ctx},'Body','SweptSolid',(#{solid}));"));
                let pds = alloc();
                extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));

                if let Some(old_pds) = parse_single_step_ref(args[6]) {
                    candidate_superseded_pds.insert(old_pds);
                }
                line_replacements.insert(
                    fstep,
                    format!(
                        "#{fstep}=IFCSTAIRFLIGHT({},{},{},{},{},#{lp},#{pds},{},{n_risers},{n_treads},{riser_m:.4},{tread_m:.4},.STRAIGHT.);",
                        args[0], args[1], args[2], args[3], args[4], args[7]
                    ),
                );
            }
        }
    }

    // 8. Wave 6: MEP Distribution Systems (IFCDISTRIBUTIONSYSTEM + IFCRELASSIGNSTOGROUP) &
    //    Port Connectivity (IFCDISTRIBUTIONPORT + IFCRELNESTS + IFCRELCONNECTSPORTS).
    let classify_mep_system = |category: CategoryId, sys_name_opt: Option<&str>| -> (&'static str, String) {
        let raw = sys_name_opt.map(str::trim).filter(|s| !s.is_empty());
        let lower = raw.unwrap_or("").to_ascii_lowercase();
        match category {
            CategoryId::Duct => {
                let enum_lit = if lower.contains("exhaust") {
                    ".EXHAUST."
                } else if lower.contains("ac") || lower.contains("cooling") || lower.contains("air conditioning") {
                    ".AIRCONDITIONING."
                } else {
                    ".VENTILATION."
                };
                let label = raw.unwrap_or("Supply Ventilation").to_string();
                (enum_lit, label)
            }
            CategoryId::Pipe => {
                let enum_lit = if lower.contains("hot") {
                    ".DOMESTICHOTWATER."
                } else if lower.contains("drain") || lower.contains("sanitary") || lower.contains("waste") {
                    ".DRAINAGE."
                } else if lower.contains("fire") || lower.contains("sprinkler") {
                    ".FIREPROTECTION."
                } else if lower.contains("heat") || lower.contains("hydronic") {
                    ".HEATING."
                } else {
                    ".DOMESTICCOLDWATER."
                };
                let label = raw.unwrap_or("Domestic Cold Water").to_string();
                (enum_lit, label)
            }
            CategoryId::CableTray => {
                let enum_lit = if lower.contains("light") { ".LIGHTING." } else { ".ELECTRICAL." };
                let label = raw.unwrap_or("Electrical Power").to_string();
                (enum_lit, label)
            }
            _ => (".NOTDEFINED.", raw.unwrap_or("Distribution System").to_string()),
        }
    };

    struct MepSegmentPorts {
        eid: u32,
        category: CategoryId,
        sys_key: (&'static str, String),
        in_port: u64,
        out_port: u64,
        p_in: [f64; 3],
        p_out: [f64; 3],
    }

    let mut sys_groups: BTreeMap<(&'static str, String), Vec<u64>> = BTreeMap::new();
    let mut mep_ports_by_eid: BTreeMap<u32, MepSegmentPorts> = BTreeMap::new();

    for (&eid, el) in &elem_by_id {
        if !matches!(el.category, CategoryId::Duct | CategoryId::Pipe | CategoryId::CableTray) {
            continue;
        }
        let Some(&elem_step) = elem_step_by_rvt_id.get(&eid) else {
            continue;
        };
        let sys_hint = mep_run_by_elem
            .get(&eid)
            .map(|(r, _)| r.system_name.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| cat.element_meta.get(&eid).map(|m| m.comments.as_str()).filter(|s| !s.trim().is_empty()));
        let (sys_enum, sys_label) = classify_mep_system(el.category, sys_hint);

        if !existing_sys_members.contains(&elem_step) {
            sys_groups.entry((sys_enum, sys_label.clone())).or_default().push(elem_step);
        }

        if !existing_nests_parents.contains(&elem_step) {
            let bmin = [ft_to_m(el.bbox.min[0]), ft_to_m(el.bbox.min[1]), ft_to_m(el.bbox.min[2])];
            let bmax = [ft_to_m(el.bbox.max[0]), ft_to_m(el.bbox.max[1]), ft_to_m(el.bbox.max[2])];
            if !bbox_arr_finite(bmin, bmax) {
                continue;
            }
            let dx = (bmax[0] - bmin[0]).abs();
            let dy = (bmax[1] - bmin[1]).abs();
            let dz = (bmax[2] - bmin[2]).abs();
            let mid = [0.5 * (bmin[0] + bmax[0]), 0.5 * (bmin[1] + bmax[1]), 0.5 * (bmin[2] + bmax[2])];
            let (p_in, p_out) = if dx >= dy && dx >= dz {
                ([bmin[0], mid[1], mid[2]], [bmax[0], mid[1], mid[2]])
            } else if dy >= dx && dy >= dz {
                ([mid[0], bmin[1], mid[2]], [mid[0], bmax[1], mid[2]])
            } else {
                ([mid[0], mid[1], bmin[2]], [mid[0], mid[1], bmax[2]])
            };
            let port_type = match el.category {
                CategoryId::Duct => ".DUCT.",
                CategoryId::Pipe => ".PIPE.",
                CategoryId::CableTray => ".CABLECARRIER.",
                _ => ".NOTDEFINED.",
            };
            let mut emit_port_pl = |pt: [f64; 3]| -> String {
                if let Some(bldg_pl) = bldg_pl_id {
                    let pt_id = alloc();
                    extra_lines.push(format!("#{pt_id}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));", pt[0], pt[1], pt[2]));
                    let ax_id = alloc();
                    extra_lines.push(format!("#{ax_id}=IFCAXIS2PLACEMENT3D(#{pt_id},$,$);"));
                    let lp_id = alloc();
                    extra_lines.push(format!("#{lp_id}=IFCLOCALPLACEMENT(#{bldg_pl},#{ax_id});"));
                    format!("#{lp_id}")
                } else {
                    "$".to_string()
                }
            };
            let in_pl = emit_port_pl(p_in);
            let out_pl = emit_port_pl(p_out);
            let in_sid = alloc();
            let in_guid = deterministic_compound_ifc_guid(eid, &format!("revcraft-port-in-e{eid}"));
            extra_lines.push(format!(
                "#{in_sid}=IFCDISTRIBUTIONPORT('{in_guid}',$,'Inlet-RVT-{eid}',$,$,{in_pl},$,.SINK.,{port_type},{sys_enum});"
            ));
            let out_sid = alloc();
            let out_guid = deterministic_compound_ifc_guid(eid, &format!("revcraft-port-out-e{eid}"));
            extra_lines.push(format!(
                "#{out_sid}=IFCDISTRIBUTIONPORT('{out_guid}',$,'Outlet-RVT-{eid}',$,$,{out_pl},$,.SOURCE.,{port_type},{sys_enum});"
            ));
            let nest_sid = alloc();
            let nest_guid = deterministic_compound_ifc_guid(eid, &format!("revcraft-nests-ports-e{eid}"));
            extra_lines.push(format!("#{nest_sid}=IFCRELNESTS('{nest_guid}',$,'SegmentPorts',$,#{elem_step},(#{in_sid},#{out_sid}));"));
            mep_ports_by_eid.insert(
                eid,
                MepSegmentPorts {
                    eid,
                    category: el.category,
                    sys_key: (sys_enum, sys_label),
                    in_port: in_sid,
                    out_port: out_sid,
                    p_in,
                    p_out,
                },
            );
        }
    }

    let mut extra_rel_group_idx_by_sys: BTreeMap<u64, usize> = BTreeMap::new();
    for ((sys_enum, sys_label), mut members) in sys_groups {
        members.sort_unstable();
        members.dedup();
        if members.is_empty() {
            continue;
        }
        let sys_sid = alloc();
        let sys_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-distsys-{sys_enum}-{sys_label}"));
        let safe_label = escape_step_string(&sys_label);
        extra_lines.push(format!("#{sys_sid}=IFCDISTRIBUTIONSYSTEM('{sys_guid}',$,'{safe_label}',$,$,'{safe_label}',{sys_enum});"));
        dist_sys_sid_by_enum.entry(sys_enum.to_string()).or_insert(sys_sid);
        let rel_sid = alloc();
        let rel_guid = deterministic_compound_ifc_guid(0, &format!("revcraft-rel-distsys-{sys_enum}-{sys_label}"));
        let members_csv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        // RelatedObjectsType = $ (deprecated in IFC4)
        let rel_idx = extra_lines.len();
        extra_lines.push(format!("#{rel_sid}=IFCRELASSIGNSTOGROUP('{rel_guid}',$,'SystemAssignment',$,({members_csv}),$,#{sys_sid});"));
        extra_rel_group_idx_by_sys.entry(sys_sid).or_insert(rel_idx);
    }

    // 1-to-1 IFCRELCONNECTSPORTS between consecutive run segments, then same-system SOURCE->SINK proximity fallback
    let mut used_ports: BTreeSet<u64> = BTreeSet::new();
    for mrun in cat.mep_runs.values() {
        for pair in mrun.segments.windows(2) {
            let (eid_a, _) = pair[0];
            let (eid_b, _) = pair[1];
            if eid_a == eid_b {
                continue;
            }
            if let (Some(pa_info), Some(pb_info)) = (mep_ports_by_eid.get(&eid_a), mep_ports_by_eid.get(&eid_b))
                && pa_info.out_port != pb_info.in_port
                && !used_ports.contains(&pa_info.out_port)
                && !used_ports.contains(&pb_info.in_port)
            {
                let cp_sid = alloc();
                let cp_guid = deterministic_compound_ifc_guid(eid_a, &format!("revcraft-port-conn-e{eid_a}-e{eid_b}"));
                extra_lines.push(format!(
                    "#{cp_sid}=IFCRELCONNECTSPORTS('{cp_guid}',$,'RunPortConnection',$,#{},#{},$);",
                    pa_info.out_port, pb_info.in_port
                ));
                used_ports.insert(pa_info.out_port);
                used_ports.insert(pb_info.in_port);
            }
        }
    }

    let mep_port_vec: Vec<&MepSegmentPorts> = mep_ports_by_eid.values().collect();
    let pt_dist = |a: [f64; 3], b: [f64; 3]| -> f64 {
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        let dz = a[2] - b[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    };
    for (i, seg_i) in mep_port_vec.iter().enumerate() {
        for seg_j in &mep_port_vec[(i + 1)..] {
            // Require identical category AND identical distribution system (prevents cross-connecting e.g. Hot vs Cold water)
            if seg_i.category != seg_j.category || seg_i.sys_key != seg_j.sys_key {
                continue;
            }
            // Pair strictly SOURCE (out) -> SINK (in)
            let candidates = [
                (seg_i.out_port, seg_j.in_port, pt_dist(seg_i.p_out, seg_j.p_in)),
                (seg_j.out_port, seg_i.in_port, pt_dist(seg_j.p_out, seg_i.p_in)),
            ];
            if let Some((pa, pb, _)) = candidates
                .into_iter()
                .filter(|&(pa, pb, d)| pa != pb && d.is_finite() && d <= 0.15 && !used_ports.contains(&pa) && !used_ports.contains(&pb))
                .min_by(|a, b| a.2.total_cmp(&b.2))
            {
                let cp_sid = alloc();
                let cp_guid = deterministic_compound_ifc_guid(seg_i.eid, &format!("revcraft-port-prox-e{}-e{}", seg_i.eid, seg_j.eid));
                extra_lines.push(format!("#{cp_sid}=IFCRELCONNECTSPORTS('{cp_guid}',$,'ProximityPortConnection',$,#{pa},#{pb},$);"));
                used_ports.insert(pa);
                used_ports.insert(pb);
            }
        }
    }

    // 9. Wave 6: IFCCURTAINWALL Assembly Aggregation (IFCRELAGGREGATES -> IFCMEMBER mullions +
    //    IFCPLATE panels with ISO 16739-1 spatial containment exclusivity) + IFCCURTAINWALLTYPE +
    //    Pset_CurtainWallCommon + Qto_CurtainWallQuantities.
    for cw in cat.curtain_walls.values() {
        let cw_tag = format!("CW-{}", cw.id);
        if existing_curtain_wall_tags.contains(&cw_tag) {
            continue;
        }
        let mut child_steps: Vec<u64> =
            cw.mullion_ids.iter().chain(cw.panel_ids.iter()).filter_map(|cid| elem_step_by_rvt_id.get(cid).copied()).collect();
        child_steps.sort_unstable();
        child_steps.dedup();
        if child_steps.is_empty() {
            continue;
        }
        let host_storey_sid = child_steps.iter().find_map(|cs| elem_storey_by_sid.get(cs).copied()).or(default_storey_sid);
        let cw_z_raw = cw
            .mullion_ids
            .iter()
            .chain(cw.panel_ids.iter())
            .filter_map(|cid| elem_by_id.get(cid))
            .map(|e| ft_to_m(e.bbox.min[2]))
            .filter(|z| z.is_finite())
            .fold(f64::INFINITY, f64::min);
        let cw_z_m = if cw_z_raw.is_finite() { cw_z_raw } else { 0.0 };
        let cw_pl = if let Some(bldg_pl) = bldg_pl_id
            && cw.start_m.iter().all(|v| v.is_finite())
        {
            let pt_id = alloc();
            extra_lines.push(format!("#{pt_id}=IFCCARTESIANPOINT(({:.4},{:.4},{:.4}));", cw.start_m[0], cw.start_m[1], cw_z_m));
            let ax_id = alloc();
            extra_lines.push(format!("#{ax_id}=IFCAXIS2PLACEMENT3D(#{pt_id},$,$);"));
            let lp_id = alloc();
            extra_lines.push(format!("#{lp_id}=IFCLOCALPLACEMENT(#{bldg_pl},#{ax_id});"));
            format!("#{lp_id}")
        } else {
            "$".to_string()
        };
        let cw_name = if cw.name.trim().is_empty() { format!("Curtain Wall {}", cw.id) } else { cw.name.clone() };
        let safe_cw_name = escape_step_string(&cw_name);
        let cw_ref = if cw.mark.trim().is_empty() { cw_tag.clone() } else { cw.mark.clone() };
        let cw_sid = alloc();
        let cw_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-curtainwall-{}", cw.id));
        extra_lines.push(format!("#{cw_sid}=IFCCURTAINWALL('{cw_guid}',$,'{safe_cw_name}',$,$,{cw_pl},$,'{cw_tag}',.NOTDEFINED.);"));

        if let Some(storey_sid) = host_storey_sid {
            let cont_sid = alloc();
            let cont_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-contain-{}", cw.id));
            extra_lines.push(format!(
                "#{cont_sid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cont_guid}',$,'CurtainWallContainment',$,(#{cw_sid}),#{storey_sid});"
            ));
        }

        let agg_sid = alloc();
        let agg_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-agg-{}", cw.id));
        let children_csv = child_steps.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
        extra_lines.push(format!("#{agg_sid}=IFCRELAGGREGATES('{agg_guid}',$,'CurtainWallAssembly',$,#{cw_sid},({children_csv}));"));
        for &cstep in &child_steps {
            spatial_containment_removals.insert(cstep);
        }

        let cwt_sid = alloc();
        let cwt_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-type-{}", cw.id));
        extra_lines.push(format!("#{cwt_sid}=IFCCURTAINWALLTYPE('{cwt_guid}',$,'{safe_cw_name} Type',$,$,$,$,$,$,.NOTDEFINED.);"));
        let rt_sid = alloc();
        let rt_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-reltype-{}", cw.id));
        extra_lines.push(format!("#{rt_sid}=IFCRELDEFINESBYTYPE('{rt_guid}',$,$,$,(#{cw_sid}),#{cwt_sid});"));

        let p_ref = alloc();
        extra_lines.push(format!("#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{}'),$);", escape_step_string(&cw_ref)));
        let p_ext = alloc();
        extra_lines.push(format!("#{p_ext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);"));
        let p_u = alloc();
        extra_lines.push(format!("#{p_u}=IFCPROPERTYSINGLEVALUE('ThermalTransmittance',$,IFCTHERMALTRANSMITTANCEMEASURE(1.9500),$);"));
        let p_fr = alloc();
        extra_lines.push(format!("#{p_fr}=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('1HR'),$);"));
        let p_ac = alloc();
        extra_lines.push(format!("#{p_ac}=IFCPROPERTYSINGLEVALUE('AcousticRating',$,IFCLABEL('STC 36'),$);"));
        let pset_sid = alloc();
        let pset_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-pset-{}", cw.id));
        extra_lines.push(format!(
            "#{pset_sid}=IFCPROPERTYSET('{pset_guid}',$,'Pset_CurtainWallCommon',$,(#{p_ref},#{p_ext},#{p_u},#{p_fr},#{p_ac}));"
        ));
        let rp_sid = alloc();
        let rp_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-relpset-{}", cw.id));
        extra_lines.push(format!("#{rp_sid}=IFCRELDEFINESBYPROPERTIES('{rp_guid}',$,$,$,(#{cw_sid}),#{pset_sid});"));

        let cw_len = if cw.start_m.iter().all(|v| v.is_finite()) && cw.end_m.iter().all(|v| v.is_finite()) {
            (cw.end_m[0] - cw.start_m[0]).hypot(cw.end_m[1] - cw.start_m[1]).max(0.0)
        } else {
            0.0
        };
        let cw_h = if cw.height_m.is_finite() { cw.height_m.max(0.0) } else { 0.0 };
        let cw_w = if cw.mullion_depth_m.is_finite() && cw.panel_thickness_m.is_finite() {
            cw.mullion_depth_m.max(cw.panel_thickness_m).max(0.0)
        } else {
            0.0
        };
        let cw_area = (cw_len * cw_h).max(0.0);
        let ql = alloc();
        let qh = alloc();
        let qw = alloc();
        let qga = alloc();
        let qna = alloc();
        extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{cw_len:.4},$);"));
        extra_lines.push(format!("#{qh}=IFCQUANTITYLENGTH('Height',$,$,{cw_h:.4},$);"));
        extra_lines.push(format!("#{qw}=IFCQUANTITYLENGTH('Width',$,$,{cw_w:.4},$);"));
        extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossSideArea',$,$,{cw_area:.4},$);"));
        extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetSideArea',$,$,{cw_area:.4},$);"));
        let qto_sid = alloc();
        let qto_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-qto-{}", cw.id));
        extra_lines.push(format!(
            "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'Qto_CurtainWallQuantities',$,'RevCraft Studio',(#{ql},#{qh},#{qw},#{qga},#{qna}));"
        ));
        let rq_sid = alloc();
        let rq_guid = deterministic_compound_ifc_guid(cw.id, &format!("revcraft-cw-relqto-{}", cw.id));
        extra_lines.push(format!("#{rq_sid}=IFCRELDEFINESBYPROPERTIES('{rq_guid}',$,$,$,(#{cw_sid}),#{qto_sid});"));
    }

    // 10. Wave 7: MEP Fittings & Flow Terminals + Roof/Covering Decomposition + Space/Zone Completeness.
    const METERS_PER_FOOT: f64 = 0.3048;
    let mut alloc_unique_guid = |seed_id: u32, key: &str| -> String {
        let g0 = deterministic_compound_ifc_guid(seed_id, key);
        if existing_guids.insert(g0.clone()) {
            return g0;
        }
        let mut rev = 1_u32;
        loop {
            let g = deterministic_compound_ifc_guid(seed_id, &format!("{key}-r{rev}"));
            if existing_guids.insert(g.clone()) {
                return g;
            }
            rev = rev.saturating_add(1);
        }
    };
    let mut extra_rel_type_idx_by_type: BTreeMap<u64, usize> = BTreeMap::new();
    let emit_box_shape_3d =
        |cx: f64, cy: f64, z0: f64, sx: f64, sy: f64, sz: f64, extra: &mut Vec<String>, alloc_fn: &mut dyn FnMut() -> u64| -> (u64, u64) {
            let sx = if sx.is_finite() { sx.max(0.02) } else { 0.2 };
            let sy = if sy.is_finite() { sy.max(0.02) } else { 0.2 };
            let sz = if sz.is_finite() { sz.max(0.02) } else { 0.2 };
            let cx = if cx.is_finite() { cx } else { 0.0 };
            let cy = if cy.is_finite() { cy } else { 0.0 };
            let z0 = if z0.is_finite() { z0 } else { 0.0 };
            let pt = alloc_fn();
            extra.push(format!("#{pt}=IFCCARTESIANPOINT(({cx:.4},{cy:.4},{z0:.4}));"));
            let ax = alloc_fn();
            extra.push(format!("#{ax}=IFCAXIS2PLACEMENT3D(#{pt},$,$);"));
            let lp = alloc_fn();
            let parent_pl = bldg_pl_candidate.map(|p| format!("#{p}")).unwrap_or_else(|| "$".to_string());
            extra.push(format!("#{lp}=IFCLOCALPLACEMENT({parent_pl},#{ax});"));
            let p2d = alloc_fn();
            extra.push(format!("#{p2d}=IFCCARTESIANPOINT((0.0,0.0));"));
            let ax2d = alloc_fn();
            extra.push(format!("#{ax2d}=IFCAXIS2PLACEMENT2D(#{p2d},$);"));
            let prof = alloc_fn();
            extra.push(format!("#{prof}=IFCRECTANGLEPROFILEDEF(.AREA.,$,#{ax2d},{sx:.4},{sy:.4});"));
            let dir = alloc_fn();
            extra.push(format!("#{dir}=IFCDIRECTION((0.0,0.0,1.0));"));
            let solid = alloc_fn();
            extra.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},$,#{dir},{sz:.4});"));
            let ctx_tok = geom_ctx_id.map(|c| format!("#{c}")).unwrap_or_else(|| "$".to_string());
            let rep = alloc_fn();
            extra.push(format!("#{rep}=IFCSHAPEREPRESENTATION({ctx_tok},'Body','SweptSolid',(#{solid}));"));
            let pds = alloc_fn();
            extra.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
            (lp, pds)
        };

    // Helper: bind occurrence STEP IDs to a Type without violating IfcTypeObject.Types : SET [0:1]
    // (appends into an existing IFCRELDEFINESBYTYPE if one already references type_sid).
    macro_rules! bind_type_occurrences {
        ($type_sid:expr, $occ_sids:expr, $seed_id:expr, $seed_key:expr) => {{
            let tsid: u64 = $type_sid;
            let occs: &[u64] = &$occ_sids;
            if !occs.is_empty() {
                if let Some((rel_sid, raw_line)) = existing_rel_type_by_relating.get(&tsid).cloned() {
                    let cur = line_replacements.get(&rel_sid).cloned().unwrap_or(raw_line);
                    if let Some(updated) = append_refs_to_step_line(&cur, 4, occs) {
                        line_replacements.insert(rel_sid, updated);
                    }
                } else if let Some(&extra_idx) = extra_rel_type_idx_by_type.get(&tsid) {
                    if let Some(updated) = append_refs_to_step_line(&extra_lines[extra_idx], 4, occs) {
                        extra_lines[extra_idx] = updated;
                    }
                } else {
                    let rtsid = alloc();
                    let rtguid = alloc_unique_guid($seed_id, $seed_key);
                    let csv = occs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let idx = extra_lines.len();
                    extra_lines.push(format!("#{rtsid}=IFCRELDEFINESBYTYPE('{rtguid}',$,$,$,({csv}),#{tsid});"));
                    extra_rel_type_idx_by_type.insert(tsid, idx);
                }
                existing_typed_occurrences.extend(occs.iter().copied());
            }
        }};
    }

    let mut wave7_sys_members: BTreeMap<(&'static str, &'static str), Vec<u64>> = BTreeMap::new();

    // 10a. Auto-emit IFC4 MEP Fittings at multi-segment run bend junctions
    //      with type-level Pset_*FittingTypeCommon attached via Ifc*FittingType.HasPropertySets.
    for run in cat.mep_runs.values() {
        if run.segments.len() < 2 {
            continue;
        }
        let kind_lower = run.kind.to_ascii_lowercase();
        let (fit_entity, fit_type_entity, pset_name, sys_enum, sys_label, domain_enum) = if kind_lower.contains("pipe") {
            (
                "IFCPIPEFITTING",
                "IFCPIPEFITTINGTYPE",
                "Pset_PipeFittingTypeCommon",
                ".DOMESTICCOLDWATER.",
                "Domestic Cold Water",
                ".DOMESTICCOLDWATER.",
            )
        } else if kind_lower.contains("cable") || kind_lower.contains("tray") {
            (
                "IFCCABLECARRIERFITTING",
                "IFCCABLECARRIERFITTINGTYPE",
                "Pset_CableCarrierFittingTypeCommon",
                ".ELECTRICAL.",
                "Electrical Power",
                ".ELECTRICAL.",
            )
        } else {
            ("IFCDUCTFITTING", "IFCDUCTFITTINGTYPE", "Pset_DuctFittingTypeCommon", ".VENTILATION.", "Supply Ventilation", ".VENTILATION.")
        };
        let fit_dim = if run.width_m.is_finite() && run.width_m > 0.02 { run.width_m } else { 0.15 };
        let fit_h = if run.height_m.is_finite() && run.height_m > 0.02 { run.height_m } else { fit_dim };
        let mut fit_sids: Vec<u64> = Vec::new();
        for j in 0..(run.segments.len() - 1) {
            let tag = format!("RC-FIT-{}-{j}", run.id);
            if existing_wave7_tags.contains(&tag) {
                continue;
            }
            let (seg_a_id, _) = run.segments[j];
            let (seg_b_id, _) = run.segments[j + 1];
            let (Some(el_a), Some(el_b)) = (elem_by_id.get(&seg_a_id), elem_by_id.get(&seg_b_id)) else {
                continue;
            };
            if !bbox_arr_finite(el_a.bbox.min, el_a.bbox.max) || !bbox_arr_finite(el_b.bbox.min, el_b.bbox.max) {
                continue;
            }
            let cx = axis_junction(
                el_a.bbox.min[0] * METERS_PER_FOOT,
                el_a.bbox.max[0] * METERS_PER_FOOT,
                el_b.bbox.min[0] * METERS_PER_FOOT,
                el_b.bbox.max[0] * METERS_PER_FOOT,
            );
            let cy = axis_junction(
                el_a.bbox.min[1] * METERS_PER_FOOT,
                el_a.bbox.max[1] * METERS_PER_FOOT,
                el_b.bbox.min[1] * METERS_PER_FOOT,
                el_b.bbox.max[1] * METERS_PER_FOOT,
            );
            let cz = axis_junction(
                el_a.bbox.min[2] * METERS_PER_FOOT,
                el_a.bbox.max[2] * METERS_PER_FOOT,
                el_b.bbox.min[2] * METERS_PER_FOOT,
                el_b.bbox.max[2] * METERS_PER_FOOT,
            );
            let (lp, pds) = emit_box_shape_3d(cx, cy, cz, fit_dim, fit_dim, fit_h, &mut extra_lines, &mut alloc);
            let fsid = alloc();
            let fguid = alloc_unique_guid(run.id, &format!("revcraft-w7-fit-{}-{j}", run.id));
            let fname = escape_step_string(&format!("{} Bend {}", run.name, j + 1));
            // Typed by Ifc*FittingType(.BEND.); occurrence PredefinedType = $ per IFC4 CorrectPredefinedType.
            extra_lines.push(format!("#{fsid}={fit_entity}('{fguid}',$,'{fname}',$,$,#{lp},#{pds},'{tag}',$);"));
            existing_wave7_tags.insert(tag.clone());
            fit_sids.push(fsid);

            let host_storey = elem_step_by_rvt_id.get(&seg_a_id).and_then(|s| elem_storey_by_sid.get(s).copied()).or(default_storey_sid);
            if let Some(storey_sid) = host_storey {
                let csid = alloc();
                let cguid = alloc_unique_guid(run.id, &format!("revcraft-w7-fit-cont-{}-{j}", run.id));
                extra_lines.push(format!(
                    "#{csid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cguid}',$,'FittingContainment',$,(#{fsid}),#{storey_sid});"
                ));
            }

            let p_in = alloc();
            let p_out = alloc();
            let pin_g = alloc_unique_guid(run.id, &format!("revcraft-w7-fit-pin-{}-{j}", run.id));
            let pout_g = alloc_unique_guid(run.id, &format!("revcraft-w7-fit-pout-{}-{j}", run.id));
            extra_lines.push(format!("#{p_in}=IFCDISTRIBUTIONPORT('{pin_g}',$,'Inlet',$,$,$,$,.SINK.,$,{domain_enum});"));
            extra_lines.push(format!("#{p_out}=IFCDISTRIBUTIONPORT('{pout_g}',$,'Outlet',$,$,$,$,.SOURCE.,$,{domain_enum});"));
            let nest = alloc();
            let nest_g = alloc_unique_guid(run.id, &format!("revcraft-w7-fit-nest-{}-{j}", run.id));
            extra_lines.push(format!("#{nest}=IFCRELNESTS('{nest_g}',$,'FittingPorts',$,#{fsid},(#{p_in},#{p_out}));"));

            wave7_sys_members.entry((sys_enum, sys_label)).or_default().push(fsid);
        }
        if !fit_sids.is_empty() {
            let type_key = (fit_type_entity.to_string(), ".BEND.".to_string());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let pref = alloc();
                let safe_ref = escape_step_string(&format!("RC-FIT-{}", run.id));
                extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{safe_ref}'),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(run.id, &format!("revcraft-w7-fittype-pset-{}", run.id));
                extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'{pset_name}',$,(#{pref}));"));
                let tid = alloc();
                let tguid = alloc_unique_guid(run.id, &format!("revcraft-w7-fittype-{}", run.id));
                let tname = escape_step_string(&format!("{} Fitting Type", run.name));
                extra_lines.push(format!("#{tid}={fit_type_entity}('{tguid}',$,'{tname}',$,$,(#{psid}),$,$,$,.BEND.);"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, fit_sids, run.id, &format!("revcraft-w7-fit-reltype-{}", run.id));
        }
    }

    // 10b. Catalog-backed MEP Flow Terminals & Controls
    if !cat.mep_air_terminals.is_empty() {
        let mut at_sids_by_predef: BTreeMap<&'static str, Vec<u64>> = BTreeMap::new();
        for (idx, at) in cat.mep_air_terminals.iter().enumerate() {
            let tag = format!("RC-AT-{}", at.id);
            if existing_wave7_tags.contains(&tag) {
                continue;
            }
            let (predef, flow_dir) = match at.terminal_kind.to_ascii_lowercase().as_str() {
                "return_grille" | "exhaust_grille" => (".GRILLE.", ".SOURCE."),
                "linear_slot" => (".REGISTER.", ".SINK."),
                _ => (".DIFFUSER.", ".SINK."),
            };
            let side = if at.face_area_ft2.is_finite() && at.face_area_ft2 > 0.05 {
                (at.face_area_ft2 * METERS_PER_FOOT * METERS_PER_FOOT).sqrt().clamp(0.15, 1.2)
            } else {
                0.35
            };
            let (lp, pds) = emit_box_shape_3d(1.5 + idx as f64 * 1.2, 1.5, 2.65, side, side, 0.12, &mut extra_lines, &mut alloc);
            let sid = alloc();
            let guid = alloc_unique_guid(at.id, &format!("revcraft-w7-at-{}", at.id));
            let name = escape_step_string(&at.name);
            extra_lines.push(format!("#{sid}=IFCAIRTERMINAL('{guid}',$,'{name}',$,$,#{lp},#{pds},'{tag}',$);"));
            existing_wave7_tags.insert(tag);
            if let Some(storey_sid) = default_storey_sid {
                let csid = alloc();
                let cguid = alloc_unique_guid(at.id, &format!("revcraft-w7-at-cont-{}", at.id));
                extra_lines.push(format!(
                    "#{csid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cguid}',$,'AirTerminalContainment',$,(#{sid}),#{storey_sid});"
                ));
            }
            let port = alloc();
            let pg = alloc_unique_guid(at.id, &format!("revcraft-w7-at-port-{}", at.id));
            extra_lines.push(format!("#{port}=IFCDISTRIBUTIONPORT('{pg}',$,'AirPort',$,$,$,$,{flow_dir},$,.VENTILATION.);"));
            let nest = alloc();
            let ng = alloc_unique_guid(at.id, &format!("revcraft-w7-at-nest-{}", at.id));
            extra_lines.push(format!("#{nest}=IFCRELNESTS('{ng}',$,'AirTerminalPorts',$,#{sid},(#{port}));"));
            at_sids_by_predef.entry(predef).or_default().push(sid);
            wave7_sys_members.entry((".VENTILATION.", "Supply Ventilation")).or_default().push(sid);
        }
        for (predef, occ_sids) in at_sids_by_predef {
            let type_key = ("IFCAIRTERMINALTYPE".to_string(), predef.to_string());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let pref = alloc();
                let predef_clean = predef.trim_matches('.');
                extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('RC-AT-{predef_clean}'),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, &format!("revcraft-w7-attype-pset-{predef_clean}"));
                extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_AirTerminalTypeCommon',$,(#{pref}));"));
                let tid = alloc();
                let tguid = alloc_unique_guid(0, &format!("revcraft-w7-attype-{predef_clean}"));
                extra_lines.push(format!(
                    "#{tid}=IFCAIRTERMINALTYPE('{tguid}',$,'Air Terminal Type ({predef_clean})',$,$,(#{psid}),$,$,$,{predef});"
                ));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, occ_sids, 0, &format!("revcraft-w7-at-reltype-{predef}"));
        }
    }

    if !cat.mep_plumbing_fixtures.is_empty() {
        let mut pf_sids_by_predef: BTreeMap<&'static str, Vec<u64>> = BTreeMap::new();
        for (idx, pf) in cat.mep_plumbing_fixtures.iter().enumerate() {
            let tag = format!("RC-PF-{}", pf.id);
            if existing_wave7_tags.contains(&tag) {
                continue;
            }
            let predef = match pf.fixture_kind.to_ascii_lowercase().as_str() {
                "water_closet" => ".WCSEAT.",
                "lavatory" => ".WASHHANDBASIN.",
                "kitchen_sink" => ".SINK.",
                "shower" => ".SHOWER.",
                _ => ".NOTDEFINED.",
            };
            let (lp, pds) = emit_box_shape_3d(1.5 + idx as f64 * 1.0, 2.5, 0.0, 0.55, 0.65, 0.78, &mut extra_lines, &mut alloc);
            let sid = alloc();
            let guid = alloc_unique_guid(pf.id, &format!("revcraft-w7-pf-{}", pf.id));
            let name = escape_step_string(&pf.name);
            extra_lines.push(format!("#{sid}=IFCSANITARYTERMINAL('{guid}',$,'{name}',$,$,#{lp},#{pds},'{tag}',$);"));
            existing_wave7_tags.insert(tag);
            if let Some(storey_sid) = default_storey_sid {
                let csid = alloc();
                let cguid = alloc_unique_guid(pf.id, &format!("revcraft-w7-pf-cont-{}", pf.id));
                extra_lines.push(format!(
                    "#{csid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cguid}',$,'SanitaryTerminalContainment',$,(#{sid}),#{storey_sid});"
                ));
            }
            let p_in = alloc();
            let p_out = alloc();
            let pg1 = alloc_unique_guid(pf.id, &format!("revcraft-w7-pf-pin-{}", pf.id));
            let pg2 = alloc_unique_guid(pf.id, &format!("revcraft-w7-pf-pout-{}", pf.id));
            extra_lines.push(format!("#{p_in}=IFCDISTRIBUTIONPORT('{pg1}',$,'SupplyInlet',$,$,$,$,.SINK.,$,.DOMESTICCOLDWATER.);"));
            extra_lines.push(format!("#{p_out}=IFCDISTRIBUTIONPORT('{pg2}',$,'DrainOutlet',$,$,$,$,.SOURCE.,$,.DRAINAGE.);"));
            let nest = alloc();
            let ng = alloc_unique_guid(pf.id, &format!("revcraft-w7-pf-nest-{}", pf.id));
            extra_lines.push(format!("#{nest}=IFCRELNESTS('{ng}',$,'SanitaryPorts',$,#{sid},(#{p_in},#{p_out}));"));
            pf_sids_by_predef.entry(predef).or_default().push(sid);
            wave7_sys_members.entry((".DOMESTICCOLDWATER.", "Domestic Cold Water")).or_default().push(sid);
        }
        for (predef, occ_sids) in pf_sids_by_predef {
            let type_key = ("IFCSANITARYTERMINALTYPE".to_string(), predef.to_string());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let predef_clean = predef.trim_matches('.');
                let pref = alloc();
                let plen = alloc();
                let pwid = alloc();
                let pdep = alloc();
                extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('RC-PF-{predef_clean}'),$);"));
                extra_lines.push(format!("#{plen}=IFCPROPERTYSINGLEVALUE('NominalLength',$,IFCPOSITIVELENGTHMEASURE(0.65),$);"));
                extra_lines.push(format!("#{pwid}=IFCPROPERTYSINGLEVALUE('NominalWidth',$,IFCPOSITIVELENGTHMEASURE(0.55),$);"));
                extra_lines.push(format!("#{pdep}=IFCPROPERTYSINGLEVALUE('NominalDepth',$,IFCPOSITIVELENGTHMEASURE(0.78),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, &format!("revcraft-w7-pftype-pset-{predef_clean}"));
                extra_lines.push(format!(
                    "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_SanitaryTerminalTypeCommon',$,(#{pref},#{plen},#{pwid},#{pdep}));"
                ));
                let tid = alloc();
                let tguid = alloc_unique_guid(0, &format!("revcraft-w7-pftype-{predef_clean}"));
                extra_lines.push(format!(
                    "#{tid}=IFCSANITARYTERMINALTYPE('{tguid}',$,'Sanitary Terminal Type ({predef_clean})',$,$,(#{psid}),$,$,$,{predef});"
                ));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, occ_sids, 0, &format!("revcraft-w7-pf-reltype-{predef}"));
        }
    }

    if !cat.mep_lighting_circuits.is_empty() {
        let mut lt_sids: Vec<u64> = Vec::new();
        let mut total_sources: u32 = 0;
        let mut total_wattage: f64 = 0.0;
        for (idx, lt) in cat.mep_lighting_circuits.iter().enumerate() {
            let tag = format!("RC-LT-{}", lt.id);
            if existing_wave7_tags.contains(&tag) {
                continue;
            }
            let (lp, pds) = emit_box_shape_3d(2.0 + idx as f64 * 1.5, 3.5, 2.72, 0.60, 0.60, 0.08, &mut extra_lines, &mut alloc);
            let sid = alloc();
            let guid = alloc_unique_guid(lt.id, &format!("revcraft-w7-lt-{}", lt.id));
            let name = escape_step_string(&lt.name);
            extra_lines.push(format!("#{sid}=IFCLIGHTFIXTURE('{guid}',$,'{name}',$,$,#{lp},#{pds},'{tag}',$);"));
            existing_wave7_tags.insert(tag);
            if let Some(storey_sid) = default_storey_sid {
                let csid = alloc();
                let cguid = alloc_unique_guid(lt.id, &format!("revcraft-w7-lt-cont-{}", lt.id));
                extra_lines.push(format!(
                    "#{csid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cguid}',$,'LightFixtureContainment',$,(#{sid}),#{storey_sid});"
                ));
            }
            total_sources = total_sources.saturating_add(lt.fixture_count.max(1));
            if lt.total_power_w.is_finite() {
                total_wattage += lt.total_power_w.max(0.0);
            }
            let port = alloc();
            let pg = alloc_unique_guid(lt.id, &format!("revcraft-w7-lt-port-{}", lt.id));
            extra_lines.push(format!("#{port}=IFCDISTRIBUTIONPORT('{pg}',$,'PowerInlet',$,$,$,$,.SINK.,$,.ELECTRICAL.);"));
            let nest = alloc();
            let ng = alloc_unique_guid(lt.id, &format!("revcraft-w7-lt-nest-{}", lt.id));
            extra_lines.push(format!("#{nest}=IFCRELNESTS('{ng}',$,'LightFixturePorts',$,#{sid},(#{port}));"));
            lt_sids.push(sid);
            wave7_sys_members.entry((".LIGHTING.", "Lighting System")).or_default().push(sid);
        }
        if !lt_sids.is_empty() {
            let type_key = ("IFCLIGHTFIXTURETYPE".to_string(), ".POINTSOURCE.".to_string());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let pref = alloc();
                let psrc = alloc();
                let pwat = alloc();
                extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('RC-LT-POINTSOURCE'),$);"));
                extra_lines.push(format!("#{psrc}=IFCPROPERTYSINGLEVALUE('NumberOfSources',$,IFCINTEGER({}),$);", total_sources.max(1)));
                extra_lines.push(format!("#{pwat}=IFCPROPERTYSINGLEVALUE('TotalWattage',$,IFCPOWERMEASURE({total_wattage:.2}),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, "revcraft-w7-lttype-pset");
                extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_LightFixtureTypeCommon',$,(#{pref},#{psrc},#{pwat}));"));
                let tid = alloc();
                let tguid = alloc_unique_guid(0, "revcraft-w7-lttype");
                extra_lines
                    .push(format!("#{tid}=IFCLIGHTFIXTURETYPE('{tguid}',$,'Light Fixture Type',$,$,(#{psid}),$,$,$,.POINTSOURCE.);"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, lt_sids, 0, "revcraft-w7-lt-reltype-all");
        }
    }

    for (idx, bm) in cat.mep_bms_controls.iter().enumerate() {
        let tag = format!("RC-BM-{}", bm.id);
        if existing_wave7_tags.contains(&tag) {
            continue;
        }
        let (lp, pds) = emit_box_shape_3d(0.5 + idx as f64 * 0.5, 0.5, 1.5, 0.25, 0.12, 0.30, &mut extra_lines, &mut alloc);
        let sid = alloc();
        let guid = alloc_unique_guid(bm.id, &format!("revcraft-w7-bm-{}", bm.id));
        let name = escape_step_string(&bm.name);
        // IFC4 IfcDistributionControlElement has exactly 8 attributes (no PredefinedType).
        extra_lines.push(format!("#{sid}=IFCDISTRIBUTIONCONTROLELEMENT('{guid}',$,'{name}',$,$,#{lp},#{pds},'{tag}');"));
        existing_wave7_tags.insert(tag);
        if let Some(storey_sid) = default_storey_sid {
            let csid = alloc();
            let cguid = alloc_unique_guid(bm.id, &format!("revcraft-w7-bm-cont-{}", bm.id));
            extra_lines
                .push(format!("#{csid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cguid}',$,'ControlContainment',$,(#{sid}),#{storey_sid});"));
        }
        let pseq = alloc();
        let pbac = alloc();
        let pcool = alloc();
        let pheat = alloc();
        let ppts = alloc();
        let cool_c = if bm.cooling_setpoint_c.is_finite() { bm.cooling_setpoint_c } else { 24.0 };
        let heat_c = if bm.heating_setpoint_c.is_finite() { bm.heating_setpoint_c } else { 20.0 };
        extra_lines
            .push(format!("#{pseq}=IFCPROPERTYSINGLEVALUE('SequenceKind',$,IFCLABEL('{}'),$);", escape_step_string(&bm.sequence_kind)));
        extra_lines.push(format!("#{pbac}=IFCPROPERTYSINGLEVALUE('BacnetDeviceInstance',$,IFCINTEGER({}),$);", bm.bacnet_device_instance));
        extra_lines.push(format!("#{pcool}=IFCPROPERTYSINGLEVALUE('CoolingSetpointC',$,IFCREAL({cool_c:.2}),$);"));
        extra_lines.push(format!("#{pheat}=IFCPROPERTYSINGLEVALUE('HeatingSetpointC',$,IFCREAL({heat_c:.2}),$);"));
        extra_lines.push(format!("#{ppts}=IFCPROPERTYSINGLEVALUE('PointCount',$,IFCINTEGER({}),$);", bm.point_count));
        let psid = alloc();
        let pguid = alloc_unique_guid(bm.id, &format!("revcraft-w7-bm-pset-{}", bm.id));
        extra_lines
            .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_BmsControl',$,(#{pseq},#{pbac},#{pcool},#{pheat},#{ppts}));"));
        let rpsid = alloc();
        let rpguid = alloc_unique_guid(bm.id, &format!("revcraft-w7-bm-relpset-{}", bm.id));
        extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{sid}),#{psid});"));
        let port = alloc();
        let pg = alloc_unique_guid(bm.id, &format!("revcraft-w7-bm-port-{}", bm.id));
        extra_lines.push(format!("#{port}=IFCDISTRIBUTIONPORT('{pg}',$,'ControlSignal',$,$,$,$,.SOURCEANDSINK.,$,.CONTROL.);"));
        let nest = alloc();
        let ng = alloc_unique_guid(bm.id, &format!("revcraft-w7-bm-nest-{}", bm.id));
        extra_lines.push(format!("#{nest}=IFCRELNESTS('{ng}',$,'ControlPorts',$,#{sid},(#{port}));"));
        wave7_sys_members.entry((".CONTROL.", "Building Automation Control")).or_default().push(sid);
    }

    for ((sys_enum, sys_label), members) in wave7_sys_members {
        if members.is_empty() {
            continue;
        }
        let sys_sid = if let Some(&sid) = dist_sys_sid_by_enum.get(sys_enum) {
            sid
        } else {
            let sid = alloc();
            let sguid = alloc_unique_guid(0, &format!("revcraft-w7-distsys-{sys_enum}"));
            let safe_lbl = escape_step_string(sys_label);
            extra_lines.push(format!("#{sid}=IFCDISTRIBUTIONSYSTEM('{sguid}',$,'{safe_lbl}',$,$,'{safe_lbl}',{sys_enum});"));
            dist_sys_sid_by_enum.insert(sys_enum.to_string(), sid);
            sid
        };
        if let Some(&extra_idx) = extra_rel_group_idx_by_sys.get(&sys_sid) {
            if let Some(updated) = append_refs_to_step_line(&extra_lines[extra_idx], 4, &members) {
                extra_lines[extra_idx] = updated;
            }
        } else if let Some((rel_sid, raw_line)) = existing_rel_group_by_group.get(&sys_sid).cloned() {
            let cur = line_replacements.get(&rel_sid).cloned().unwrap_or(raw_line);
            if let Some(updated) = append_refs_to_step_line(&cur, 4, &members) {
                line_replacements.insert(rel_sid, updated);
            }
        } else {
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(0, &format!("revcraft-w7-sys-assign-{sys_enum}"));
            let m_csv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            let idx = extra_lines.len();
            extra_lines.push(format!(
                "#{rel_sid}=IFCRELASSIGNSTOGROUP('{rel_guid}',$,'Wave7DistributionSystemMembers',$,({m_csv}),$,#{sys_sid});"
            ));
            extra_rel_group_idx_by_sys.insert(sys_sid, idx);
        }
    }

    // 10c. IFCROOF decomposition into IFCSLAB(.ROOF.) + catalog IFCCOVERING(.CEILING.)
    let mut roof_slab_all_child_sids: Vec<u64> = Vec::new();
    for roof in cat.roofs.values() {
        let Some(&roof_sid) = elem_step_by_rvt_id.get(&roof.roof_element_id) else {
            continue;
        };
        let Some(raw_rhs) = raw_roof_rhs_by_sid.get(&roof_sid) else {
            continue;
        };
        let Some(args) = split_step_top_level_args(raw_rhs) else {
            continue;
        };
        if args.len() < 9 {
            continue;
        }
        let Some(roof_el) = elem_by_id.get(&roof.roof_element_id) else {
            continue;
        };
        if !bbox_arr_finite(roof_el.bbox.min, roof_el.bbox.max) {
            continue;
        }
        let x0 = roof_el.bbox.min[0] * METERS_PER_FOOT;
        let y0 = roof_el.bbox.min[1] * METERS_PER_FOOT;
        let z0 = roof_el.bbox.min[2] * METERS_PER_FOOT;
        let rx = ((roof_el.bbox.max[0] - roof_el.bbox.min[0]) * METERS_PER_FOOT).max(0.5);
        let ry = ((roof_el.bbox.max[1] - roof_el.bbox.min[1]) * METERS_PER_FOOT).max(0.5);
        let thk = if roof.thickness_m.is_finite() && roof.thickness_m > 0.05 { roof.thickness_m } else { 0.25 };
        let is_flat = roof.kind.eq_ignore_ascii_case("flat");
        let panel_specs: Vec<(f64, f64, f64, f64, &str)> = if is_flat {
            vec![(x0 + rx * 0.5, y0 + ry * 0.5, rx, ry, "Flat Roof Deck")]
        } else if roof.ridge_axis.eq_ignore_ascii_case("y") {
            vec![
                (x0 + rx * 0.25, y0 + ry * 0.5, rx * 0.5, ry, "West Roof Slope"),
                (x0 + rx * 0.75, y0 + ry * 0.5, rx * 0.5, ry, "East Roof Slope"),
            ]
        } else {
            vec![
                (x0 + rx * 0.5, y0 + ry * 0.25, rx, ry * 0.5, "South Roof Slope"),
                (x0 + rx * 0.5, y0 + ry * 0.75, rx, ry * 0.5, "North Roof Slope"),
            ]
        };

        let mut new_child_sids = Vec::new();
        for (pidx, (cx, cy, px, py, plabel)) in panel_specs.iter().enumerate() {
            let ctag = format!("RC-RSLAB-{}-{pidx}", roof.id);
            if existing_wave7_tags.contains(&ctag) {
                continue;
            }
            let (lp, pds) = emit_box_shape_3d(*cx, *cy, z0, *px, *py, thk, &mut extra_lines, &mut alloc);
            let csid = alloc();
            let cguid = alloc_unique_guid(roof.id, &format!("revcraft-w7-roofslab-{}-{pidx}", roof.id));
            let cname = escape_step_string(&format!("{} - {plabel}", roof.name));
            extra_lines.push(format!("#{csid}=IFCSLAB('{cguid}',$,'{cname}',$,$,#{lp},#{pds},'{ctag}',.ROOF.);"));
            existing_wave7_tags.insert(ctag.clone());
            new_child_sids.push(csid);
            roof_slab_all_child_sids.push(csid);

            let pref = alloc();
            let pext = alloc();
            let plb = alloc();
            extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{ctag}'),$);"));
            extra_lines.push(format!("#{pext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);"));
            extra_lines.push(format!("#{plb}=IFCPROPERTYSINGLEVALUE('LoadBearing',$,IFCBOOLEAN(.T.),$);"));
            let psid = alloc();
            let pguid = alloc_unique_guid(roof.id, &format!("revcraft-w7-roofslab-ps-{}-{pidx}", roof.id));
            extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_SlabCommon',$,(#{pref},#{pext},#{plb}));"));
            let rpsid = alloc();
            let rpguid = alloc_unique_guid(roof.id, &format!("revcraft-w7-roofslab-rps-{}-{pidx}", roof.id));
            extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{csid}),#{psid});"));

            let panel_area = (*px * *py).max(0.0);
            let panel_vol = (panel_area * thk).max(0.0);
            let qw = alloc();
            let qga = alloc();
            let qna = alloc();
            let qgv = alloc();
            let qnv = alloc();
            extra_lines.push(format!("#{qw}=IFCQUANTITYLENGTH('Width',$,$,{thk:.4},$);"));
            extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossArea',$,$,{panel_area:.4},$);"));
            extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetArea',$,$,{panel_area:.4},$);"));
            extra_lines.push(format!("#{qgv}=IFCQUANTITYVOLUME('GrossVolume',$,$,{panel_vol:.4},$);"));
            extra_lines.push(format!("#{qnv}=IFCQUANTITYVOLUME('NetVolume',$,$,{panel_vol:.4},$);"));
            let qsid = alloc();
            let qguid = alloc_unique_guid(roof.id, &format!("revcraft-w7-roofslab-qto-{}-{pidx}", roof.id));
            extra_lines.push(format!(
                "#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_SlabBaseQuantities',$,'RevCraft Studio',(#{qw},#{qga},#{qna},#{qgv},#{qnv}));"
            ));
            let rqsid = alloc();
            let rqguid = alloc_unique_guid(roof.id, &format!("revcraft-w7-roofslab-rqto-{}-{pidx}", roof.id));
            extra_lines.push(format!("#{rqsid}=IFCRELDEFINESBYPROPERTIES('{rqguid}',$,$,$,(#{csid}),#{qsid});"));
        }

        if !new_child_sids.is_empty() {
            if let Some((agg_sid, raw_agg_line)) = existing_rel_agg_by_parent.get(&roof_sid).cloned() {
                let cur = line_replacements.get(&agg_sid).cloned().unwrap_or(raw_agg_line);
                if let Some(updated) = append_refs_to_step_line(&cur, 5, &new_child_sids) {
                    line_replacements.insert(agg_sid, updated);
                }
            } else {
                let agg_sid = alloc();
                let agg_guid = alloc_unique_guid(roof.id, &format!("revcraft-w7-roof-agg-{}", roof.id));
                let children_csv = new_child_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                extra_lines
                    .push(format!("#{agg_sid}=IFCRELAGGREGATES('{agg_guid}',$,'RoofSlabDecomposition',$,#{roof_sid},({children_csv}));"));
            }
            // Parent IFCROOF becomes pure aggregate container ($ Representation), pruning superseded PDS.
            if args[6].trim() != "$" {
                if let Some(old_pds) = parse_single_step_ref(args[6]) {
                    candidate_superseded_pds.insert(old_pds);
                }
                line_replacements.insert(
                    roof_sid,
                    format!(
                        "#{roof_sid}=IFCROOF({},{},{},{},{},{},$,{},{});",
                        args[0], args[1], args[2], args[3], args[4], args[5], args[7], args[8]
                    ),
                );
            }
        }
    }
    if !roof_slab_all_child_sids.is_empty() {
        let type_key = ("IFCSLABTYPE".to_string(), ".ROOF.".to_string());
        let rslab_tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
            existing_tid
        } else {
            let tid = alloc();
            let tguid = alloc_unique_guid(0, "revcraft-w7-roofslab-type");
            extra_lines.push(format!("#{tid}=IFCSLABTYPE('{tguid}',$,'Roof Slab Type',$,$,$,$,$,$,.ROOF.);"));
            existing_type_by_entity_predef.insert(type_key, tid);
            tid
        };
        bind_type_occurrences!(rslab_tsid, roof_slab_all_child_sids, 0, "revcraft-w7-roofslab-rt-all");
    }

    if !cat.envelope_ceilings.is_empty() {
        let mut ceil_sids: Vec<u64> = Vec::new();
        for (idx, ceil) in cat.envelope_ceilings.iter().enumerate() {
            let tag = format!("RC-CEIL-{}", ceil.id);
            if existing_wave7_tags.contains(&tag) {
                continue;
            }
            let cw = if ceil.width_m.is_finite() { ceil.width_m.max(0.5) } else { 4.0 };
            let cl = if ceil.length_m.is_finite() { ceil.length_m.max(0.5) } else { 4.0 };
            let z0 = if ceil.ceiling_elevation_m.is_finite() { ceil.ceiling_elevation_m } else { 2.7 };
            let thk = 0.05;
            let (lp, pds) = emit_box_shape_3d(cw * 0.5, cl * 0.5 + idx as f64 * (cl + 0.2), z0, cw, cl, thk, &mut extra_lines, &mut alloc);
            let sid = alloc();
            let guid = alloc_unique_guid(ceil.id, &format!("revcraft-w7-ceil-{}", ceil.id));
            let name = escape_step_string(&ceil.name);
            extra_lines.push(format!("#{sid}=IFCCOVERING('{guid}',$,'{name}',$,$,#{lp},#{pds},'{tag}',.CEILING.);"));
            existing_wave7_tags.insert(tag.clone());
            ceil_sids.push(sid);
            if let Some(storey_sid) = default_storey_sid {
                let csid = alloc();
                let cguid = alloc_unique_guid(ceil.id, &format!("revcraft-w7-ceil-cont-{}", ceil.id));
                extra_lines
                    .push(format!("#{csid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{cguid}',$,'CeilingContainment',$,(#{sid}),#{storey_sid});"));
            }
            let pref = alloc();
            let pext = alloc();
            let pac = alloc();
            let pfin = alloc();
            let nrc = if ceil.nrc_rating.is_finite() { ceil.nrc_rating.clamp(0.0, 1.0) } else { 0.70 };
            extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{tag}'),$);"));
            extra_lines.push(format!("#{pext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);"));
            extra_lines.push(format!("#{pac}=IFCPROPERTYSINGLEVALUE('AcousticRating',$,IFCLABEL('NRC {nrc:.2}'),$);"));
            extra_lines.push(format!("#{pfin}=IFCPROPERTYSINGLEVALUE('Finish',$,IFCTEXT('{}'),$);", escape_step_string(&ceil.material)));
            let psid = alloc();
            let pguid = alloc_unique_guid(ceil.id, &format!("revcraft-w7-ceil-pset-{}", ceil.id));
            extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_CoveringCommon',$,(#{pref},#{pext},#{pac},#{pfin}));"));
            let rpsid = alloc();
            let rpguid = alloc_unique_guid(ceil.id, &format!("revcraft-w7-ceil-relpset-{}", ceil.id));
            extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{sid}),#{psid});"));
            let area = if ceil.area_m2.is_finite() && ceil.area_m2 > 0.0 { ceil.area_m2 } else { cw * cl };
            let qw = alloc();
            let qga = alloc();
            let qna = alloc();
            extra_lines.push(format!("#{qw}=IFCQUANTITYLENGTH('Width',$,$,{thk:.4},$);"));
            extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossArea',$,$,{area:.4},$);"));
            extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetArea',$,$,{area:.4},$);"));
            let qsid = alloc();
            let qguid = alloc_unique_guid(ceil.id, &format!("revcraft-w7-ceil-qto-{}", ceil.id));
            extra_lines.push(format!(
                "#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_CoveringBaseQuantities',$,'RevCraft Studio',(#{qw},#{qga},#{qna}));"
            ));
            let rqsid = alloc();
            let rqguid = alloc_unique_guid(ceil.id, &format!("revcraft-w7-ceil-relqto-{}", ceil.id));
            extra_lines.push(format!("#{rqsid}=IFCRELDEFINESBYPROPERTIES('{rqguid}',$,$,$,(#{sid}),#{qsid});"));
        }
        if !ceil_sids.is_empty() {
            let type_key = ("IFCCOVERINGTYPE".to_string(), ".CEILING.".to_string());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let tid = alloc();
                let tguid = alloc_unique_guid(0, "revcraft-w7-ceiltype");
                extra_lines.push(format!("#{tid}=IFCCOVERINGTYPE('{tguid}',$,'Acoustic Ceiling Type',$,$,$,$,$,$,.CEILING.);"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, ceil_sids, 0, "revcraft-w7-ceil-reltype-all");
        }
    }

    // 10d. IFCSPACE (all occurrences including energy spaces) + IFCSPACETYPE (11 attrs) + IFCZONE + Pset_ZoneCommon
    if !all_space_sids.is_empty() {
        let mut space_area_by_sid: BTreeMap<u64, f64> = BTreeMap::new();
        let mut energy_by_num: BTreeMap<&str, &revcraft_rvt_writer::EnergySpaceSpec> = BTreeMap::new();
        for sp in &writer.energy_spaces {
            energy_by_num.entry(sp.number.as_str()).or_insert(sp);
        }
        let mut untyped_spaces: Vec<u64> = Vec::new();
        for (sp_sid, sp_name, _) in &all_space_sids {
            if !existing_typed_occurrences.contains(sp_sid) {
                untyped_spaces.push(*sp_sid);
            }
            let (area_m2, perim_m, height_m, vol_m3) = if let Some(esp) = energy_by_num.get(sp_name.as_str()) {
                let (dx, dy, dz) = if bbox_arr_finite(esp.bbox_min_m, esp.bbox_max_m) {
                    (
                        (esp.bbox_max_m[0] - esp.bbox_min_m[0]).abs(),
                        (esp.bbox_max_m[1] - esp.bbox_min_m[1]).abs(),
                        (esp.bbox_max_m[2] - esp.bbox_min_m[2]).abs(),
                    )
                } else {
                    (0.0, 0.0, 3.0)
                };
                let a_raw = if esp.floor_area_m2.is_finite() && esp.floor_area_m2 > 0.0 { esp.floor_area_m2 } else { dx * dy };
                let a = if a_raw.is_finite() { a_raw.max(0.0) } else { 0.0 };
                let v_raw = if esp.volume_m3.is_finite() && esp.volume_m3 > 0.0 { esp.volume_m3 } else { a * dz };
                let v = if v_raw.is_finite() { v_raw.max(0.0) } else { 0.0 };
                let h_raw = if dz.is_finite() && dz > 0.0 {
                    dz
                } else if a > 0.0 && v.is_finite() {
                    v / a
                } else {
                    3.0
                };
                let h = if h_raw.is_finite() { h_raw.max(0.0) } else { 3.0 };
                let p_raw = if dx.is_finite() && dy.is_finite() && dx > 0.0 && dy > 0.0 { 2.0 * (dx + dy) } else { 4.0 * a.sqrt() };
                let p = if p_raw.is_finite() { p_raw.max(0.0) } else { 0.0 };
                (a, p, h, v)
            } else if let Some(num_s) = sp_name.strip_prefix("Room ")
                && let Ok(eid) = num_s.trim().parse::<u32>()
                && let Some(rg) = cat.room_geometry.get(&eid)
            {
                let a = if rg.area_m2.is_finite() { rg.area_m2.max(0.0) } else { 0.0 };
                let p = if rg.perimeter_m.is_finite() { rg.perimeter_m.max(0.0) } else { 0.0 };
                let h = if rg.height_m.is_finite() { rg.height_m.max(0.0) } else { 3.0 };
                let v = if (a * h).is_finite() { (a * h).max(0.0) } else { 0.0 };
                (a, p, h, v)
            } else {
                (16.0, 16.0, 3.0, 48.0)
            };
            space_area_by_sid.insert(*sp_sid, area_m2);

            if !existing_elem_psets.get(sp_sid).is_some_and(|s| s.contains("Pset_SpaceCommon")) {
                let pref = alloc();
                let pext = alloc();
                let pgpa = alloc();
                let pnpa = alloc();
                let ppub = alloc();
                let phan = alloc();
                extra_lines
                    .push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{}'),$);", escape_step_string(sp_name)));
                extra_lines.push(format!("#{pext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);"));
                extra_lines.push(format!("#{pgpa}=IFCPROPERTYSINGLEVALUE('GrossPlannedArea',$,IFCAREAMEASURE({area_m2:.4}),$);"));
                extra_lines.push(format!("#{pnpa}=IFCPROPERTYSINGLEVALUE('NetPlannedArea',$,IFCAREAMEASURE({area_m2:.4}),$);"));
                extra_lines.push(format!("#{ppub}=IFCPROPERTYSINGLEVALUE('PubliclyAccessible',$,IFCBOOLEAN(.F.),$);"));
                extra_lines.push(format!("#{phan}=IFCPROPERTYSINGLEVALUE('HandicapAccessible',$,IFCBOOLEAN(.F.),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, &format!("revcraft-w7-space-pset-s{sp_sid}"));
                extra_lines.push(format!(
                    "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_SpaceCommon',$,(#{pref},#{pext},#{pgpa},#{pnpa},#{ppub},#{phan}));"
                ));
                let rpsid = alloc();
                let rpguid = alloc_unique_guid(0, &format!("revcraft-w7-space-relpset-s{sp_sid}"));
                extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{sp_sid}),#{psid});"));
                existing_elem_psets.entry(*sp_sid).or_default().insert("Pset_SpaceCommon".to_string());
            }
            if !existing_elem_qtos.get(sp_sid).is_some_and(|s| s.contains("Qto_SpaceBaseQuantities")) {
                let qh = alloc();
                let qga = alloc();
                let qna = alloc();
                let qgp = alloc();
                let qgv = alloc();
                let qnv = alloc();
                extra_lines.push(format!("#{qh}=IFCQUANTITYLENGTH('Height',$,$,{height_m:.4},$);"));
                extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossFloorArea',$,$,{area_m2:.4},$);"));
                extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetFloorArea',$,$,{area_m2:.4},$);"));
                extra_lines.push(format!("#{qgp}=IFCQUANTITYLENGTH('GrossPerimeter',$,$,{perim_m:.4},$);"));
                extra_lines.push(format!("#{qgv}=IFCQUANTITYVOLUME('GrossVolume',$,$,{vol_m3:.4},$);"));
                extra_lines.push(format!("#{qnv}=IFCQUANTITYVOLUME('NetVolume',$,$,{vol_m3:.4},$);"));
                let qsid = alloc();
                let qguid = alloc_unique_guid(0, &format!("revcraft-w7-space-qto-s{sp_sid}"));
                extra_lines.push(format!(
                    "#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_SpaceBaseQuantities',$,'RevCraft Studio',(#{qh},#{qga},#{qna},#{qgp},#{qgv},#{qnv}));"
                ));
                let rqsid = alloc();
                let rqguid = alloc_unique_guid(0, &format!("revcraft-w7-space-relqto-s{sp_sid}"));
                extra_lines.push(format!("#{rqsid}=IFCRELDEFINESBYPROPERTIES('{rqguid}',$,$,$,(#{sp_sid}),#{qsid});"));
                existing_elem_qtos.entry(*sp_sid).or_default().insert("Qto_SpaceBaseQuantities".to_string());
            }

            // Wave 11A: Pset_SpaceThermalDesign & Pset_SpaceOccupancyRequirements from EnergySpaceSpec
            if let Some(esp) = energy_by_num.get(sp_name.as_str()) {
                let thermo_is_celsius = existing_si_unit_by_type
                    .get(".THERMODYNAMICTEMPERATUREUNIT.")
                    .is_some_and(|(_, pre, nm)| pre == "$" && nm == ".DEGREE_CELSIUS.");
                if !existing_elem_psets.get(sp_sid).is_some_and(|s| s.contains("Pset_SpaceThermalDesign")) {
                    const OCCUPANT_SENSIBLE_W_PER_PERSON: f64 = 75.0;
                    let cool_val = if esp.cooling_setpoint_c.is_finite() {
                        if thermo_is_celsius {
                            esp.cooling_setpoint_c.clamp(-50.0, 80.0)
                        } else {
                            (esp.cooling_setpoint_c + 273.15).max(200.0)
                        }
                    } else if thermo_is_celsius {
                        24.0
                    } else {
                        297.15
                    };
                    let heat_val = if esp.heating_setpoint_c.is_finite() {
                        if thermo_is_celsius {
                            esp.heating_setpoint_c.clamp(-50.0, 80.0)
                        } else {
                            (esp.heating_setpoint_c + 273.15).max(200.0)
                        }
                    } else if thermo_is_celsius {
                        21.0
                    } else {
                        294.15
                    };
                    let lit = if esp.lighting_w_m2.is_finite() { esp.lighting_w_m2.max(0.0) } else { 0.0 };
                    let eqp = if esp.equipment_w_m2.is_finite() { esp.equipment_w_m2.max(0.0) } else { 0.0 };
                    let safe_area = if area_m2.is_finite() { area_m2.max(0.0) } else { 0.0 };
                    let oa = if esp.outdoor_air_l_s_person.is_finite() { esp.outdoor_air_l_s_person.max(0.0) } else { 0.0 };
                    let occ = if esp.occupant_count.is_finite() { esp.occupant_count.max(0.0) } else { 0.0 };
                    let gain_w_raw = (lit + eqp) * safe_area + occ * OCCUPANT_SENSIBLE_W_PER_PERSON;
                    let gain_w = if gain_w_raw.is_finite() { gain_w_raw.max(0.0) } else { 0.0 };
                    let vent_m3s_raw = (oa * occ) / 1000.0;
                    let vent_m3s = if vent_m3s_raw.is_finite() { vent_m3s_raw.max(0.0) } else { 0.0 };

                    let p_cool = alloc();
                    let p_heat = alloc();
                    let p_gain = alloc();
                    let p_vent = alloc();
                    extra_lines.push(format!(
                        "#{p_cool}=IFCPROPERTYSINGLEVALUE('CoolingDryBulb',$,IFCTHERMODYNAMICTEMPERATUREMEASURE({cool_val:.2}),$);"
                    ));
                    extra_lines.push(format!(
                        "#{p_heat}=IFCPROPERTYSINGLEVALUE('HeatingDryBulb',$,IFCTHERMODYNAMICTEMPERATUREMEASURE({heat_val:.2}),$);"
                    ));
                    extra_lines
                        .push(format!("#{p_gain}=IFCPROPERTYSINGLEVALUE('TotalSensibleHeatGain',$,IFCPOWERMEASURE({gain_w:.2}),$);"));
                    extra_lines.push(format!(
                        "#{p_vent}=IFCPROPERTYSINGLEVALUE('VentilationAirFlowrate',$,IFCVOLUMETRICFLOWRATEMEASURE({vent_m3s:.6}),$);"
                    ));
                    let psid = alloc();
                    let pguid = alloc_unique_guid(esp.id, &format!("revcraft-w11-space-thermal-s{sp_sid}"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_SpaceThermalDesign',$,(#{p_cool},#{p_heat},#{p_gain},#{p_vent}));"
                    ));
                    let rpsid = alloc();
                    let rpguid = alloc_unique_guid(esp.id, &format!("revcraft-w11-space-relthermal-s{sp_sid}"));
                    extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{sp_sid}),#{psid});"));
                    existing_elem_psets.entry(*sp_sid).or_default().insert("Pset_SpaceThermalDesign".to_string());
                }
                if !existing_elem_psets.get(sp_sid).is_some_and(|s| s.contains("Pset_SpaceOccupancyRequirements")) {
                    let occ_type = match esp.condition {
                        revcraft_rvt_writer::SpaceConditionKind::Conditioned => "Conditioned",
                        revcraft_rvt_writer::SpaceConditionKind::Unconditioned => "Unconditioned",
                        revcraft_rvt_writer::SpaceConditionKind::Plenum => "Plenum",
                        revcraft_rvt_writer::SpaceConditionKind::Vented => "Vented",
                    };
                    let occ_num = if esp.occupant_count.is_finite() { esp.occupant_count.max(0.0) } else { 0.0 };
                    let mut props: Vec<u64> = Vec::new();
                    let p_type = alloc();
                    extra_lines.push(format!(
                        "#{p_type}=IFCPROPERTYSINGLEVALUE('OccupancyType',$,IFCLABEL('{}'),$);",
                        escape_step_string(occ_type)
                    ));
                    props.push(p_type);
                    let p_num = alloc();
                    extra_lines.push(format!("#{p_num}=IFCPROPERTYSINGLEVALUE('OccupancyNumber',$,IFCCOUNTMEASURE({occ_num:.2}),$);"));
                    props.push(p_num);
                    if occ_num > 0.0 && area_m2.is_finite() && area_m2 > 0.0 {
                        let p_apo = alloc();
                        extra_lines.push(format!(
                            "#{p_apo}=IFCPROPERTYSINGLEVALUE('AreaPerOccupant',$,IFCAREAMEASURE({:.4}),$);",
                            area_m2 / occ_num
                        ));
                        props.push(p_apo);
                    }
                    let p_csv = props.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let psid = alloc();
                    let pguid = alloc_unique_guid(esp.id, &format!("revcraft-w11-space-occ-s{sp_sid}"));
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_SpaceOccupancyRequirements',$,({p_csv}));"));
                    let rpsid = alloc();
                    let rpguid = alloc_unique_guid(esp.id, &format!("revcraft-w11-space-relocc-s{sp_sid}"));
                    extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{sp_sid}),#{psid});"));
                    existing_elem_psets.entry(*sp_sid).or_default().insert("Pset_SpaceOccupancyRequirements".to_string());
                }
            }
        }
        if !untyped_spaces.is_empty() {
            let type_key = ("IFCSPACETYPE".to_string(), ".SPACE.".to_string());
            let st_sid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let tid = alloc();
                let tguid = alloc_unique_guid(0, "revcraft-w7-spacetype");
                // IFC4 IfcSpaceType has exactly 11 attributes (..., ElementType, PredefinedType, LongName).
                extra_lines.push(format!("#{tid}=IFCSPACETYPE('{tguid}',$,'Occupied Space Type',$,$,$,$,$,$,.SPACE.,$);"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(st_sid, untyped_spaces, 0, "revcraft-w7-space-reltype");
        }

        let mut zones_to_enrich: Vec<(u64, String, f64)> = Vec::new();
        let mut existing_zone_names_lc: BTreeSet<String> = all_zone_sids.iter().map(|(_, n)| n.trim().to_ascii_lowercase()).collect();
        let mut space_sid_by_name_map: BTreeMap<&str, u64> = BTreeMap::new();
        for (sp_sid, sp_name, _) in &all_space_sids {
            space_sid_by_name_map.entry(sp_name.as_str()).or_insert(*sp_sid);
        }
        let mut energy_num_by_id: BTreeMap<u32, &str> = BTreeMap::new();
        for esp in &writer.energy_spaces {
            energy_num_by_id.insert(esp.id, esp.number.as_str());
        }
        let mut emitted_named_hvac_zone = false;
        for hz in &writer.hvac_zones {
            let zkey = hz.name.trim().to_ascii_lowercase();
            if zkey.is_empty() || existing_zone_names_lc.contains(&zkey) {
                continue;
            }
            let mut member_sids: Vec<u64> = Vec::new();
            for &esp_id in &hz.space_ids {
                if let Some(&sp_num) = energy_num_by_id.get(&esp_id)
                    && let Some(&sp_sid) = space_sid_by_name_map.get(sp_num)
                {
                    if !member_sids.contains(&sp_sid) {
                        member_sids.push(sp_sid);
                    }
                } else {
                    let room_label = format!("Room {esp_id}");
                    if let Some(&sp_sid) = space_sid_by_name_map.get(room_label.as_str())
                        && !member_sids.contains(&sp_sid)
                    {
                        member_sids.push(sp_sid);
                    }
                }
            }
            if member_sids.is_empty() {
                continue;
            }
            let zsid = alloc();
            let zguid = alloc_unique_guid(hz.id, "revcraft-w11-hvac-zone");
            let safe_zname = escape_step_string(&hz.name);
            let svc = escape_step_string(hz.service_kind.label());
            extra_lines.push(format!("#{zsid}=IFCZONE('{zguid}',$,'{safe_zname}','{svc} HVAC Zone','Conditioned','{safe_zname}');"));
            existing_zone_names_lc.insert(zkey);
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(hz.id, "revcraft-w11-hvac-zone-assign");
            let s_csv = member_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!("#{rel_sid}=IFCRELASSIGNSTOGROUP('{rel_guid}',$,'ZoneSpaces',$,({s_csv}),$,#{zsid});"));
            let z_area: f64 = member_sids.iter().filter_map(|id| space_area_by_sid.get(id).copied()).filter(|v| v.is_finite()).sum();
            let safe_z_area = if z_area.is_finite() { z_area.max(0.0) } else { 0.0 };
            zones_to_enrich.push((zsid, hz.name.clone(), safe_z_area));
            emitted_named_hvac_zone = true;
        }
        if all_zone_sids.is_empty() && !emitted_named_hvac_zone {
            let zsid = alloc();
            let zguid = alloc_unique_guid(0, "revcraft-w7-default-zone");
            extra_lines.push(format!("#{zsid}=IFCZONE('{zguid}',$,'Building Thermal Zone',$,'Conditioned',$);"));
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(0, "revcraft-w7-default-zone-assign");
            let s_csv = all_space_sids.iter().map(|(id, _, _)| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!("#{rel_sid}=IFCRELASSIGNSTOGROUP('{rel_guid}',$,'ZoneSpaces',$,({s_csv}),$,#{zsid});"));
            let total_area: f64 = space_area_by_sid.values().filter(|v| v.is_finite()).sum();
            zones_to_enrich.push((zsid, "Building Thermal Zone".to_string(), total_area.max(0.0)));
        } else {
            for (zsid, zname) in &all_zone_sids {
                if existing_elem_psets.get(zsid).is_some_and(|s| s.contains("Pset_ZoneCommon")) {
                    continue;
                }
                let mut z_area = 0.0_f64;
                for (objs, grp) in &rel_assigns_group_rows {
                    if *grp == *zsid {
                        for o in objs {
                            let a = space_area_by_sid.get(o).copied().unwrap_or(0.0);
                            if a.is_finite() {
                                z_area += a.max(0.0);
                            }
                        }
                    }
                }
                let z_area = if z_area.is_finite() { z_area.max(0.0) } else { 0.0 };
                zones_to_enrich.push((*zsid, zname.clone(), z_area));
            }
        }
        for (zsid, zname, z_area) in zones_to_enrich {
            let pref = alloc();
            let pext = alloc();
            let pgpa = alloc();
            let pnpa = alloc();
            let ppub = alloc();
            let phan = alloc();
            extra_lines.push(format!("#{pref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{}'),$);", escape_step_string(&zname)));
            extra_lines.push(format!("#{pext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);"));
            extra_lines.push(format!("#{pgpa}=IFCPROPERTYSINGLEVALUE('GrossPlannedArea',$,IFCAREAMEASURE({z_area:.4}),$);"));
            extra_lines.push(format!("#{pnpa}=IFCPROPERTYSINGLEVALUE('NetPlannedArea',$,IFCAREAMEASURE({z_area:.4}),$);"));
            extra_lines.push(format!("#{ppub}=IFCPROPERTYSINGLEVALUE('PubliclyAccessible',$,IFCBOOLEAN(.F.),$);"));
            extra_lines.push(format!("#{phan}=IFCPROPERTYSINGLEVALUE('HandicapAccessible',$,IFCBOOLEAN(.F.),$);"));
            let psid = alloc();
            let pguid = alloc_unique_guid(0, &format!("revcraft-w7-zone-pset-z{zsid}"));
            extra_lines.push(format!(
                "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_ZoneCommon',$,(#{pref},#{pext},#{pgpa},#{pnpa},#{ppub},#{phan}));"
            ));
            let rpsid = alloc();
            let rpguid = alloc_unique_guid(0, &format!("revcraft-w7-zone-relpset-z{zsid}"));
            extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{zsid}),#{psid});"));
        }
    }

    // -----------------------------------------------------------------------
    // SECTION 11 (Wave 8): IFC4 Architectural & Structural Completeness +
    // Classification & Grids
    // 11A. IfcGrid / IfcGridAxis (from writer.grids)
    // 11B. IfcRailing + IfcRailingType + Pset_RailingCommon + Qto_RailingBaseQuantities
    // 11C. IfcRamp / IfcRampFlight decomposition + Types + Psets + Qto_RampFlightBaseQuantities
    // 11D. Type objects for eliminated proxy categories
    // 11E. OmniClass Table 21 IfcClassification + IfcClassificationReference + IfcRelAssociatesClassification
    // -----------------------------------------------------------------------

    // Helper: lazily emit or reuse PEnum_ElementStatus (IFC4 Pset_*Common Status enumeration)
    macro_rules! ensure_penum_element_status {
        () => {{
            if let Some(eid) = existing_penum_element_status_sid {
                eid
            } else {
                let eid = alloc();
                extra_lines.push(format!(
                    "#{eid}=IFCPROPERTYENUMERATION('PEnum_ElementStatus',(IFCLABEL('NEW'),IFCLABEL('EXISTING'),IFCLABEL('DEMOLISH'),IFCLABEL('TEMPORARY'),IFCLABEL('OTHER'),IFCLABEL('NOTKNOWN'),IFCLABEL('UNSET')),$);"
                ));
                existing_penum_element_status_sid = Some(eid);
                eid
            }
        }};
    }

    // Helper: clear redundant occurrence PredefinedType -> $ when bound to a non-NOTDEFINED Ifc*Type
    let clear_typed_occ_predefined_type = |occ_sids: &[u64], type_predef: &str, line_replacements: &mut BTreeMap<u64, String>| {
        if type_predef == ".NOTDEFINED." || type_predef == "$" {
            return;
        }
        for &occ_sid in occ_sids {
            if let Some((raw_rhs, predef_idx)) = raw_typed_occ_rhs_by_sid.get(&occ_sid)
                && let Some((ent_head, _)) = raw_rhs.split_once('(')
                && let Some(args) = split_step_top_level_args(raw_rhs)
                && args.len() > *predef_idx
                && args[*predef_idx].trim() != "$"
                && args[*predef_idx].trim() != ".NOTDEFINED."
            {
                let mut rebuilt: Vec<&str> = args.into_iter().collect();
                rebuilt[*predef_idx] = "$";
                line_replacements.insert(occ_sid, format!("#{occ_sid}={}({});", ent_head.trim(), rebuilt.join(",")));
            }
        }
    };

    // 11A. IfcGrid / IfcGridAxis
    if existing_grid_count == 0
        && !writer.grids.is_empty()
        && let Some((grid_container_sid, grid_parent_pl)) =
            bldg_sid.zip(bldg_pl_id).or_else(|| default_storey_sid.zip(default_storey_pl_id.or(bldg_pl_id)))
    {
        let mut u_axes: Vec<u64> = Vec::new();
        let mut v_axes: Vec<u64> = Vec::new();
        let mut first_straight: Option<([f64; 2], [f64; 2])> = None;
        let mut first_arc: Option<([f64; 2], f64, f64, f64)> = None;

        for grid in &writer.grids {
            let label = escape_step_string(grid.label.trim());
            match grid.curve {
                revcraft_rvt_writer::GridCurve::Straight { start_m, end_m } => {
                    if !start_m[0].is_finite() || !start_m[1].is_finite() || !end_m[0].is_finite() || !end_m[1].is_finite() {
                        continue;
                    }
                    let dx = end_m[0] - start_m[0];
                    let dy = end_m[1] - start_m[1];
                    if dx.hypot(dy) < 1e-4 {
                        continue;
                    }
                    if first_straight.is_none() {
                        first_straight = Some((start_m, end_m));
                    }
                    let p1 = alloc();
                    let p2 = alloc();
                    let poly = alloc();
                    let axis = alloc();
                    extra_lines.push(format!("#{p1}=IFCCARTESIANPOINT(({:.4},{:.4}));", start_m[0], start_m[1]));
                    extra_lines.push(format!("#{p2}=IFCCARTESIANPOINT(({:.4},{:.4}));", end_m[0], end_m[1]));
                    extra_lines.push(format!("#{poly}=IFCPOLYLINE((#{p1},#{p2}));"));
                    extra_lines.push(format!("#{axis}=IFCGRIDAXIS('{label}',#{poly},.T.);"));
                    if dx.abs() >= dy.abs() {
                        u_axes.push(axis);
                    } else {
                        v_axes.push(axis);
                    }
                }
                revcraft_rvt_writer::GridCurve::Arc { center_m, radius_m, start_angle_rad, end_angle_rad } => {
                    if !center_m[0].is_finite()
                        || !center_m[1].is_finite()
                        || !radius_m.is_finite()
                        || radius_m < 1e-3
                        || !start_angle_rad.is_finite()
                        || !end_angle_rad.is_finite()
                    {
                        continue;
                    }
                    if first_arc.is_none() {
                        first_arc = Some((center_m, radius_m, start_angle_rad, end_angle_rad));
                    }
                    let steps = 8usize;
                    let mut pt_refs = Vec::with_capacity(steps + 1);
                    for i in 0..=steps {
                        let t = (i as f64) / (steps as f64);
                        let ang = start_angle_rad + (end_angle_rad - start_angle_rad) * t;
                        let px = center_m[0] + radius_m * ang.cos();
                        let py = center_m[1] + radius_m * ang.sin();
                        let pt = alloc();
                        extra_lines.push(format!("#{pt}=IFCCARTESIANPOINT(({px:.4},{py:.4}));"));
                        pt_refs.push(format!("#{pt}"));
                    }
                    let poly = alloc();
                    let axis = alloc();
                    extra_lines.push(format!("#{poly}=IFCPOLYLINE(({}));", pt_refs.join(",")));
                    extra_lines.push(format!("#{axis}=IFCGRIDAXIS('{label}',#{poly},.T.);"));
                    if u_axes.len() <= v_axes.len() {
                        u_axes.push(axis);
                    } else {
                        v_axes.push(axis);
                    }
                }
            }
        }

        // IFC4 EXPRESS: IfcGrid.UAxes and IfcGrid.VAxes are both mandatory LIST [1:?] OF UNIQUE IfcGridAxis.
        if u_axes.is_empty() && v_axes.len() >= 2 {
            if let Some(a) = v_axes.pop() {
                u_axes.push(a);
            }
        } else if v_axes.is_empty() && u_axes.len() >= 2 {
            if let Some(a) = u_axes.pop() {
                v_axes.push(a);
            }
        } else if u_axes.is_empty() ^ v_axes.is_empty() {
            // Single-axis fallback: synthesize one perpendicular/radial reference axis through midpoint.
            let (rp1, rp2) = if let Some((s, e)) = first_straight {
                let mx = 0.5 * (s[0] + e[0]);
                let my = 0.5 * (s[1] + e[1]);
                let dx = e[0] - s[0];
                let dy = e[1] - s[1];
                ([mx - 0.5 * dy, my + 0.5 * dx], [mx + 0.5 * dy, my - 0.5 * dx])
            } else if let Some((c, r, a0, a1)) = first_arc {
                let theta_mid = a0 + 0.5 * (a1 - a0);
                let (ct, st) = (theta_mid.cos(), theta_mid.sin());
                ([c[0] + (r * 0.5) * ct, c[1] + (r * 0.5) * st], [c[0] + (r * 1.5) * ct, c[1] + (r * 1.5) * st])
            } else {
                ([5.0, 5.0], [5.0, -5.0])
            };
            let p1 = alloc();
            let p2 = alloc();
            let poly = alloc();
            let axis = alloc();
            extra_lines.push(format!("#{p1}=IFCCARTESIANPOINT(({:.4},{:.4}));", rp1[0], rp1[1]));
            extra_lines.push(format!("#{p2}=IFCCARTESIANPOINT(({:.4},{:.4}));", rp2[0], rp2[1]));
            extra_lines.push(format!("#{poly}=IFCPOLYLINE((#{p1},#{p2}));"));
            extra_lines.push(format!("#{axis}=IFCGRIDAXIS('REF',#{poly},.T.);"));
            if u_axes.is_empty() {
                u_axes.push(axis);
            } else {
                v_axes.push(axis);
            }
        }

        if !u_axes.is_empty() && !v_axes.is_empty() {
            let g_orig = alloc();
            let g_ax = alloc();
            let g_lp = alloc();
            extra_lines.push(format!("#{g_orig}=IFCCARTESIANPOINT((0.0000,0.0000,0.0000));"));
            extra_lines.push(format!("#{g_ax}=IFCAXIS2PLACEMENT3D(#{g_orig},$,$);"));
            extra_lines.push(format!("#{g_lp}=IFCLOCALPLACEMENT(#{grid_parent_pl},#{g_ax});"));
            let grid_sid = alloc();
            let grid_guid = alloc_unique_guid(0, "revcraft-w8-grid");
            let u_csv = u_axes.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            let v_csv = v_axes.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines
                .push(format!("#{grid_sid}=IFCGRID('{grid_guid}',$,'Structural Grid',$,$,#{g_lp},$,({u_csv}),({v_csv}),$,.RECTANGULAR.);"));
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(0, "revcraft-w8-grid-contain");
            extra_lines.push(format!(
                "#{rel_sid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rel_guid}',$,'GridContainment',$,(#{grid_sid}),#{grid_container_sid});"
            ));
        }
    }

    // 11B. IfcRailing (placed IFCRAILING + catalog cat.circulation_railings)
    {
        let mut railings_to_enrich: Vec<(u64, String, String, f64, f64)> = Vec::new();
        for (sid, name, predef) in &existing_railing_sids {
            let (mut len_m, mut h_m) = (3.0_f64, 1.07_f64);
            for el in &writer.elements {
                if el.category == CategoryId::Railing && elem_step_by_rvt_id.get(&el.id) == Some(sid) {
                    let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
                    let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
                    let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
                    if dx.is_finite() && dy.is_finite() {
                        len_m = dx.max(dy).max(0.1);
                    }
                    if dz.is_finite() && dz > 0.05 {
                        h_m = dz;
                    }
                    break;
                }
            }
            railings_to_enrich.push((*sid, name.clone(), predef.clone(), len_m, h_m));
        }

        if let (Some(geom_ctx), Some(storey_pl), Some(storey_sid)) = (geom_ctx_id, default_storey_pl_id.or(bldg_pl_id), default_storey_sid)
        {
            let mut new_railing_sids: Vec<u64> = Vec::new();
            for (idx, rl) in cat.circulation_railings.iter().enumerate() {
                let tag = format!("RC-RL-{}", rl.id);
                if existing_wave8_tags.contains(&tag) {
                    continue;
                }
                let len_m = if rl.length_m.is_finite() && rl.length_m > 0.05 { rl.length_m } else { 3.0 };
                let h_m = if rl.height_m.is_finite() && rl.height_m > 0.05 { rl.height_m } else { 1.07 };
                let predef = match rl.railing_kind.to_ascii_lowercase().as_str() {
                    "handrail" => ".HANDRAIL.",
                    "glass_balustrade" | "balustrade" => ".BALUSTRADE.",
                    _ => ".GUARDRAIL.",
                };
                let cx = 1.0 + len_m * 0.5;
                let cy = -2.0 - (idx as f64) * 0.6;
                let (lp, pds) = emit_opening_geom(
                    [cx, cy, 0.0],
                    [len_m, 0.06, h_m],
                    0.0,
                    geom_ctx,
                    storey_pl,
                    &mut shared_geom,
                    &mut extra_lines,
                    &mut alloc,
                );
                let sid = alloc();
                let guid = alloc_unique_guid(rl.id, "revcraft-w8-railing");
                let safe_name = escape_step_string(&rl.name);
                // Occurrence PredefinedType is $ because IFCRAILINGTYPE carries the non-NOTDEFINED PredefinedType.
                extra_lines.push(format!("#{sid}=IFCRAILING('{guid}',$,'{safe_name}',$,$,#{lp},#{pds},'{tag}',$);"));
                new_railing_sids.push(sid);
                all_classifiable_products.push((sid, "IFCRAILING".to_string()));
                railings_to_enrich.push((sid, rl.name.clone(), predef.to_string(), len_m, h_m));
            }
            if !new_railing_sids.is_empty() {
                let rel_sid = alloc();
                let rel_guid = alloc_unique_guid(0, "revcraft-w8-railing-contain");
                let csv = new_railing_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                extra_lines.push(format!(
                    "#{rel_sid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rel_guid}',$,'RailingContainment',$,({csv}),#{storey_sid});"
                ));
            }
        }

        let mut railings_by_predef: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for (sid, name, predef, len_m, h_m) in &railings_to_enrich {
            if !existing_typed_occurrences.contains(sid) {
                let eff_predef = if predef == "$" { ".GUARDRAIL.".to_string() } else { predef.clone() };
                railings_by_predef.entry(eff_predef).or_default().push(*sid);
            }
            if !existing_elem_psets.get(sid).is_some_and(|s| s.contains("Pset_RailingCommon")) {
                let penum_sid = ensure_penum_element_status!();
                let p_ref = alloc();
                let p_stat = alloc();
                let p_h = alloc();
                let p_diam = alloc();
                let p_ext = alloc();
                extra_lines
                    .push(format!("#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{}'),$);", escape_step_string(name)));
                extra_lines.push(format!("#{p_stat}=IFCPROPERTYENUMERATEDVALUE('Status',$,(IFCLABEL('NEW')),#{penum_sid});"));
                extra_lines.push(format!("#{p_h}=IFCPROPERTYSINGLEVALUE('Height',$,IFCPOSITIVELENGTHMEASURE({h_m:.4}),$);"));
                extra_lines.push(format!("#{p_diam}=IFCPROPERTYSINGLEVALUE('Diameter',$,IFCPOSITIVELENGTHMEASURE(0.0450),$);"));
                extra_lines.push(format!("#{p_ext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, &format!("revcraft-w8-rl-pset-s{sid}"));
                extra_lines.push(format!(
                    "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_RailingCommon',$,(#{p_ref},#{p_stat},#{p_h},#{p_diam},#{p_ext}));"
                ));
                let rpsid = alloc();
                let rpguid = alloc_unique_guid(0, &format!("revcraft-w8-rl-relpset-s{sid}"));
                extra_lines.push(format!("#{rpsid}=IFCRELDEFINESBYPROPERTIES('{rpguid}',$,$,$,(#{sid}),#{psid});"));
                existing_elem_psets.entry(*sid).or_default().insert("Pset_RailingCommon".to_string());
            }
            if !existing_elem_qtos.get(sid).is_some_and(|s| s.contains("Qto_RailingBaseQuantities")) {
                let ql = alloc();
                extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{len_m:.4},$);"));
                let qsid = alloc();
                let qguid = alloc_unique_guid(0, &format!("revcraft-w8-rl-qto-s{sid}"));
                extra_lines
                    .push(format!("#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_RailingBaseQuantities',$,'RevCraft Studio',(#{ql}));"));
                let rqsid = alloc();
                let rqguid = alloc_unique_guid(0, &format!("revcraft-w8-rl-relqto-s{sid}"));
                extra_lines.push(format!("#{rqsid}=IFCRELDEFINESBYPROPERTIES('{rqguid}',$,$,$,(#{sid}),#{qsid});"));
                existing_elem_qtos.entry(*sid).or_default().insert("Qto_RailingBaseQuantities".to_string());
            }
        }
        for (predef, sids) in railings_by_predef {
            let type_key = ("IFCRAILINGTYPE".to_string(), predef.clone());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let tid = alloc();
                let tguid = alloc_unique_guid(0, &format!("revcraft-w8-rltype-{predef}"));
                let label = predef.trim_matches('.');
                extra_lines.push(format!("#{tid}=IFCRAILINGTYPE('{tguid}',$,'Railing Type ({label})',$,$,$,$,$,$,{predef});"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            clear_typed_occ_predefined_type(&sids, &predef, &mut line_replacements);
            bind_type_occurrences!(tsid, sids, 0, &format!("revcraft-w8-rl-reltype-{predef}"));
        }
    }

    // 11C. IfcRamp + IfcRampFlight Decomposition (from cat.circulation_ramps)
    if let (Some(geom_ctx), Some(storey_pl), Some(storey_sid)) = (geom_ctx_id, default_storey_pl_id.or(bldg_pl_id), default_storey_sid)
        && !cat.circulation_ramps.is_empty()
    {
        let mut ramp_sids_by_predef: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        let mut flight_sids_by_predef: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        let mut new_ramp_parent_sids: Vec<u64> = Vec::new();

        for (idx, ramp) in cat.circulation_ramps.iter().enumerate() {
            let rtag = format!("RC-RAMP-{}", ramp.id);
            if existing_wave8_tags.contains(&rtag) {
                continue;
            }
            let (ramp_predef, flight_predef) = match ramp.ramp_kind.to_ascii_lowercase().as_str() {
                "switchback" => (".TWO_STRAIGHT_RUN_RAMP.", ".STRAIGHT."),
                "curved" | "spiral" => (".SPIRAL_RAMP.", ".SPIRAL."),
                _ => (".STRAIGHT_RUN_RAMP.", ".STRAIGHT."),
            };
            let run_len = if ramp.run_length_m.is_finite() && ramp.run_length_m > 0.2 { ramp.run_length_m } else { 4.0 };
            let width = if ramp.width_m.is_finite() && ramp.width_m > 0.3 { ramp.width_m } else { 1.2 };
            let rise = if ramp.total_rise_m.is_finite() && ramp.total_rise_m > 0.01 { ramp.total_rise_m } else { 0.5 };
            let base_z = if ramp.base_level_m.is_finite() { ramp.base_level_m } else { 0.0 };
            let slope_rad = (rise / run_len).atan();
            let slab_t = 0.20_f64;
            let gross_area = run_len * width;
            let gross_vol = gross_area * slab_t;

            // Parent IfcRamp: Representation = $, placed relative to storey_pl & contained in storey_sid
            let r_pt = alloc();
            let r_ax = alloc();
            let r_lp = alloc();
            let ox = 2.0;
            let oy = -5.0 - (idx as f64) * (width + 1.0);
            extra_lines.push(format!("#{r_pt}=IFCCARTESIANPOINT(({ox:.4},{oy:.4},{base_z:.4}));"));
            extra_lines.push(format!("#{r_ax}=IFCAXIS2PLACEMENT3D(#{r_pt},$,$);"));
            extra_lines.push(format!("#{r_lp}=IFCLOCALPLACEMENT(#{storey_pl},#{r_ax});"));
            let ramp_sid = alloc();
            let ramp_guid = alloc_unique_guid(ramp.id, "revcraft-w8-ramp");
            let safe_rname = escape_step_string(&ramp.name);
            extra_lines.push(format!("#{ramp_sid}=IFCRAMP('{ramp_guid}',$,'{safe_rname}',$,$,#{r_lp},$,'{rtag}',$);"));
            new_ramp_parent_sids.push(ramp_sid);
            all_classifiable_products.push((ramp_sid, "IFCRAMP".to_string()));
            ramp_sids_by_predef.entry(ramp_predef.to_string()).or_default().push(ramp_sid);

            // Child IfcRampFlight: placed relative to parent IfcRamp, NOT in spatial containment
            let (f_lp, f_pds) = emit_opening_geom(
                [run_len * 0.5, width * 0.5, 0.0],
                [run_len, width, rise.max(0.15)],
                0.0,
                geom_ctx,
                r_lp,
                &mut shared_geom,
                &mut extra_lines,
                &mut alloc,
            );
            let flight_sid = alloc();
            let flight_guid = alloc_unique_guid(ramp.id, "revcraft-w8-rampflight-1");
            let ftag = format!("RC-RAMPFLIGHT-{}-1", ramp.id);
            extra_lines
                .push(format!("#{flight_sid}=IFCRAMPFLIGHT('{flight_guid}',$,'{safe_rname} Flight 1',$,$,#{f_lp},#{f_pds},'{ftag}',$);"));
            all_classifiable_products.push((flight_sid, "IFCRAMPFLIGHT".to_string()));
            flight_sids_by_predef.entry(flight_predef.to_string()).or_default().push(flight_sid);

            // Decomposition: IfcRelAggregates(parent IfcRamp -> child IfcRampFlight)
            let agg_sid = alloc();
            let agg_guid = alloc_unique_guid(ramp.id, "revcraft-w8-ramp-agg");
            extra_lines.push(format!("#{agg_sid}=IFCRELAGGREGATES('{agg_guid}',$,'RampDecomposition',$,#{ramp_sid},(#{flight_sid}));"));

            // Pset_RampCommon on parent IfcRamp
            let penum_sid = ensure_penum_element_status!();
            let p_ref = alloc();
            let p_stat = alloc();
            let p_head = alloc();
            let p_slope = alloc();
            let p_ada = alloc();
            let p_skid = alloc();
            let p_fire = alloc();
            let p_ext = alloc();
            let ada_b = if ramp.ada_compliant { ".T." } else { ".F." };
            extra_lines.push(format!("#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{safe_rname}'),$);"));
            extra_lines.push(format!("#{p_stat}=IFCPROPERTYENUMERATEDVALUE('Status',$,(IFCLABEL('NEW')),#{penum_sid});"));
            extra_lines.push(format!("#{p_head}=IFCPROPERTYSINGLEVALUE('RequiredHeadroom',$,IFCPOSITIVELENGTHMEASURE(2.1000),$);"));
            extra_lines.push(format!("#{p_slope}=IFCPROPERTYSINGLEVALUE('RequiredSlope',$,IFCPLANEANGLEMEASURE({slope_rad:.4}),$);"));
            extra_lines.push(format!("#{p_ada}=IFCPROPERTYSINGLEVALUE('HandicapAccessible',$,IFCBOOLEAN({ada_b}),$);"));
            extra_lines.push(format!("#{p_skid}=IFCPROPERTYSINGLEVALUE('HasNonSkidSurface',$,IFCBOOLEAN(.T.),$);"));
            extra_lines.push(format!("#{p_fire}=IFCPROPERTYSINGLEVALUE('FireExit',$,IFCBOOLEAN(.F.),$);"));
            extra_lines.push(format!("#{p_ext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);"));
            let r_psid = alloc();
            let r_pguid = alloc_unique_guid(ramp.id, "revcraft-w8-ramp-pset");
            extra_lines.push(format!(
                "#{r_psid}=IFCPROPERTYSET('{r_pguid}',$,'Pset_RampCommon',$,(#{p_ref},#{p_stat},#{p_head},#{p_slope},#{p_ada},#{p_skid},#{p_fire},#{p_ext}));"
            ));
            let r_rpsid = alloc();
            let r_rpguid = alloc_unique_guid(ramp.id, "revcraft-w8-ramp-relpset");
            extra_lines.push(format!("#{r_rpsid}=IFCRELDEFINESBYPROPERTIES('{r_rpguid}',$,$,$,(#{ramp_sid}),#{r_psid});"));

            // Pset_RampFlightCommon on child IfcRampFlight
            let fp_ref = alloc();
            let fp_stat = alloc();
            let fp_head = alloc();
            let fp_cw = alloc();
            let fp_sl = alloc();
            extra_lines.push(format!("#{fp_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{safe_rname} Flight 1'),$);"));
            extra_lines.push(format!("#{fp_stat}=IFCPROPERTYENUMERATEDVALUE('Status',$,(IFCLABEL('NEW')),#{penum_sid});"));
            extra_lines.push(format!("#{fp_head}=IFCPROPERTYSINGLEVALUE('Headroom',$,IFCPOSITIVELENGTHMEASURE(2.1000),$);"));
            extra_lines.push(format!("#{fp_cw}=IFCPROPERTYSINGLEVALUE('ClearWidth',$,IFCPOSITIVELENGTHMEASURE({width:.4}),$);"));
            extra_lines.push(format!("#{fp_sl}=IFCPROPERTYSINGLEVALUE('Slope',$,IFCPLANEANGLEMEASURE({slope_rad:.4}),$);"));
            let f_psid = alloc();
            let f_pguid = alloc_unique_guid(ramp.id, "revcraft-w8-rflight-pset");
            extra_lines.push(format!(
                "#{f_psid}=IFCPROPERTYSET('{f_pguid}',$,'Pset_RampFlightCommon',$,(#{fp_ref},#{fp_stat},#{fp_head},#{fp_cw},#{fp_sl}));"
            ));
            let f_rpsid = alloc();
            let f_rpguid = alloc_unique_guid(ramp.id, "revcraft-w8-rflight-relpset");
            extra_lines.push(format!("#{f_rpsid}=IFCRELDEFINESBYPROPERTIES('{f_rpguid}',$,$,$,(#{flight_sid}),#{f_psid});"));

            // Qto_RampFlightBaseQuantities on child IfcRampFlight
            let ql = alloc();
            let qw = alloc();
            let qga = alloc();
            let qna = alloc();
            let qgv = alloc();
            let qnv = alloc();
            extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{run_len:.4},$);"));
            extra_lines.push(format!("#{qw}=IFCQUANTITYLENGTH('Width',$,$,{width:.4},$);"));
            extra_lines.push(format!("#{qga}=IFCQUANTITYAREA('GrossArea',$,$,{gross_area:.4},$);"));
            extra_lines.push(format!("#{qna}=IFCQUANTITYAREA('NetArea',$,$,{gross_area:.4},$);"));
            extra_lines.push(format!("#{qgv}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol:.4},$);"));
            extra_lines.push(format!("#{qnv}=IFCQUANTITYVOLUME('NetVolume',$,$,{gross_vol:.4},$);"));
            let fq_sid = alloc();
            let fq_guid = alloc_unique_guid(ramp.id, "revcraft-w8-rflight-qto");
            extra_lines.push(format!(
                "#{fq_sid}=IFCELEMENTQUANTITY('{fq_guid}',$,'Qto_RampFlightBaseQuantities',$,'RevCraft Studio',(#{ql},#{qw},#{qga},#{qna},#{qgv},#{qnv}));"
            ));
            let fq_rel = alloc();
            let fq_rguid = alloc_unique_guid(ramp.id, "revcraft-w8-rflight-relqto");
            extra_lines.push(format!("#{fq_rel}=IFCRELDEFINESBYPROPERTIES('{fq_rguid}',$,$,$,(#{flight_sid}),#{fq_sid});"));
        }

        if !new_ramp_parent_sids.is_empty() {
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(0, "revcraft-w8-ramp-contain");
            let csv = new_ramp_parent_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines
                .push(format!("#{rel_sid}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rel_guid}',$,'RampContainment',$,({csv}),#{storey_sid});"));
        }

        for (predef, sids) in ramp_sids_by_predef {
            let type_key = ("IFCRAMPTYPE".to_string(), predef.clone());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let tid = alloc();
                let tguid = alloc_unique_guid(0, &format!("revcraft-w8-ramptype-{predef}"));
                let label = predef.trim_matches('.');
                extra_lines.push(format!("#{tid}=IFCRAMPTYPE('{tguid}',$,'Ramp Type ({label})',$,$,$,$,$,$,{predef});"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, sids, 0, &format!("revcraft-w8-ramp-reltype-{predef}"));
        }
        for (predef, sids) in flight_sids_by_predef {
            let type_key = ("IFCRAMPFLIGHTTYPE".to_string(), predef.clone());
            let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
                existing_tid
            } else {
                let tid = alloc();
                let tguid = alloc_unique_guid(0, &format!("revcraft-w8-rftype-{predef}"));
                let label = predef.trim_matches('.');
                extra_lines.push(format!("#{tid}=IFCRAMPFLIGHTTYPE('{tguid}',$,'Ramp Flight Type ({label})',$,$,$,$,$,$,{predef});"));
                existing_type_by_entity_predef.insert(type_key, tid);
                tid
            };
            bind_type_occurrences!(tsid, sids, 0, &format!("revcraft-w8-rf-reltype-{predef}"));
        }
    }

    // 11D. Type Objects for Eliminated Proxy Categories
    for ((ent_upper, predef), sids) in &existing_mapped_typed_sids {
        let untyped: Vec<u64> = sids.iter().copied().filter(|id| !existing_typed_occurrences.contains(id)).collect();
        if untyped.is_empty() {
            continue;
        }
        let type_entity = match ent_upper.as_str() {
            "IFCFURNITURE" => "IFCFURNITURETYPE",
            "IFCUNITARYEQUIPMENT" => "IFCUNITARYEQUIPMENTTYPE",
            "IFCELECTRICDISTRIBUTIONBOARD" => "IFCELECTRICDISTRIBUTIONBOARDTYPE",
            "IFCREINFORCINGBAR" => "IFCREINFORCINGBARTYPE",
            "IFCMECHANICALFASTENER" => "IFCMECHANICALFASTENERTYPE",
            "IFCGEOGRAPHICELEMENT" => "IFCGEOGRAPHICELEMENTTYPE",
            "IFCELEMENTASSEMBLY" => "IFCELEMENTASSEMBLYTYPE",
            "IFCDUCTSEGMENT" => "IFCDUCTSEGMENTTYPE",
            "IFCPIPESEGMENT" => "IFCPIPESEGMENTTYPE",
            "IFCMEMBER" => "IFCMEMBERTYPE",
            _ => continue,
        };
        let type_key = (type_entity.to_string(), predef.clone());
        let tsid = if let Some(&existing_tid) = existing_type_by_entity_predef.get(&type_key) {
            existing_tid
        } else {
            let tid = alloc();
            let tguid = alloc_unique_guid(0, &format!("revcraft-w8-type-{type_entity}-{predef}"));
            let label = predef.trim_matches('.');
            let line = match type_entity {
                "IFCFURNITURETYPE" => {
                    format!("#{tid}=IFCFURNITURETYPE('{tguid}',$,'Furniture Type ({label})',$,$,$,$,$,$,.NOTDEFINED.,{predef});")
                }
                "IFCREINFORCINGBARTYPE" => {
                    format!("#{tid}=IFCREINFORCINGBARTYPE('{tguid}',$,'Reinforcing Bar Type ({label})',$,$,$,$,$,$,{predef},$,$,$,$,$,$);")
                }
                "IFCMECHANICALFASTENERTYPE" => {
                    format!("#{tid}=IFCMECHANICALFASTENERTYPE('{tguid}',$,'Mechanical Fastener Type ({label})',$,$,$,$,$,$,{predef},$,$);")
                }
                _ => format!("#{tid}={type_entity}('{tguid}',$,'{type_entity} ({label})',$,$,$,$,$,$,{predef});"),
            };
            extra_lines.push(line);
            existing_type_by_entity_predef.insert(type_key, tid);
            tid
        };
        clear_typed_occ_predefined_type(&untyped, predef, &mut line_replacements);
        bind_type_occurrences!(tsid, untyped, 0, &format!("revcraft-w8-reltype-{type_entity}-{predef}"));
    }

    // 11E. OmniClass Table 21 IfcClassification + IfcClassificationReference + IfcRelAssociatesClassification
    {
        // Also collect any newly emitted Wave 6/7/8 product entities from extra_lines that weren't in base
        let mut seen_prod: BTreeSet<u64> = all_classifiable_products.iter().map(|(id, _)| *id).collect();
        for extra in &extra_lines {
            if let Some(rest) = extra.strip_prefix('#')
                && let Some((id_s, rhs)) = rest.split_once('=')
                && let Ok(sid) = id_s.trim().parse::<u64>()
                && !seen_prod.contains(&sid)
            {
                let et = rhs.split_once('(').map(|(t, _)| t.trim().to_ascii_uppercase()).unwrap_or_default();
                if matches!(
                    et.as_str(),
                    "IFCSLAB"
                        | "IFCCOVERING"
                        | "IFCMEMBER"
                        | "IFCPLATE"
                        | "IFCCURTAINWALL"
                        | "IFCDUCTFITTING"
                        | "IFCPIPEFITTING"
                        | "IFCCABLECARRIERFITTING"
                        | "IFCAIRTERMINAL"
                        | "IFCSANITARYTERMINAL"
                        | "IFCLIGHTFIXTURE"
                        | "IFCFIRESUPPRESSIONTERMINAL"
                        | "IFCDISTRIBUTIONCONTROLELEMENT"
                        | "IFCSPACE"
                ) {
                    seen_prod.insert(sid);
                    all_classifiable_products.push((sid, et));
                }
            }
        }

        let mut grouped_by_omniclass: BTreeMap<(&'static str, &'static str), Vec<u64>> = BTreeMap::new();
        for (sid, et) in &all_classifiable_products {
            if existing_classified_objects.contains(sid) {
                continue;
            }
            let pair = match et.as_str() {
                "IFCWALL" => ("21-02 10 10", "Exterior and Interior Walls"),
                "IFCSLAB" => ("21-02 10 20", "Floor and Roof Slabs"),
                "IFCROOF" => ("21-02 30 10", "Roofing Assemblies"),
                "IFCCOVERING" => ("21-03 10 50", "Ceiling and Surface Finishes"),
                "IFCDOOR" => ("21-02 20 20", "Doors"),
                "IFCWINDOW" => ("21-02 20 10", "Windows"),
                "IFCCOLUMN" => ("21-01 20 10", "Structural Columns"),
                "IFCBEAM" => ("21-01 20 20", "Structural Beams"),
                "IFCFOOTING" => ("21-01 10 10", "Foundations"),
                "IFCSTAIR" | "IFCSTAIRFLIGHT" => ("21-03 20 10", "Stairs"),
                "IFCRAMP" | "IFCRAMPFLIGHT" => ("21-03 20 20", "Ramps"),
                "IFCRAILING" => ("21-03 20 30", "Railings and Guardrails"),
                "IFCMEMBER" | "IFCPLATE" | "IFCCURTAINWALL" => ("21-02 20 30", "Curtain Wall and Framing"),
                "IFCDUCTSEGMENT" | "IFCDUCTFITTING" | "IFCAIRTERMINAL" | "IFCUNITARYEQUIPMENT" => {
                    ("21-04 30 10", "HVAC Distribution and Equipment")
                }
                "IFCPIPESEGMENT" | "IFCPIPEFITTING" | "IFCSANITARYTERMINAL" => ("21-04 20 10", "Plumbing Systems"),
                "IFCFIRESUPPRESSIONTERMINAL" => ("21-04 40 10", "Fire Protection"),
                "IFCCABLECARRIERSEGMENT"
                | "IFCCABLECARRIERFITTING"
                | "IFCLIGHTFIXTURE"
                | "IFCELECTRICDISTRIBUTIONBOARD"
                | "IFCDISTRIBUTIONCONTROLELEMENT" => ("21-04 50 10", "Electrical and Controls"),
                "IFCFURNITURE" => ("21-05 20 10", "Furnishings and Casework"),
                "IFCREINFORCINGBAR" | "IFCMECHANICALFASTENER" | "IFCELEMENTASSEMBLY" => {
                    ("21-01 20 90", "Structural Reinforcement and Assemblies")
                }
                "IFCGEOGRAPHICELEMENT" => ("21-07 10 10", "Site Earthwork and Grading"),
                "IFCSPACE" => ("13-11 00 00", "Spaces"),
                _ => continue,
            };
            grouped_by_omniclass.entry(pair).or_default().push(*sid);
        }

        if !grouped_by_omniclass.is_empty() {
            let cls_sid = if let Some(existing_csid) = existing_classification_sid {
                existing_csid
            } else {
                let csid = alloc();
                extra_lines.push(format!(
                    "#{csid}=IFCCLASSIFICATION('CSI / OCCS','2012','2012-05-16','OmniClass','Construction Classification System Table 21 - Elements','https://www.csiresources.org/standards/omniclass',('-',' '));"
                ));
                csid
            };
            if let Some(proj_sid) = project_sid
                && !existing_rel_cls_pairs.contains(&(proj_sid, cls_sid))
            {
                let proj_rel_sid = alloc();
                let proj_rel_guid = alloc_unique_guid(0, "revcraft-w8-cls-project");
                extra_lines.push(format!(
                    "#{proj_rel_sid}=IFCRELASSOCIATESCLASSIFICATION('{proj_rel_guid}',$,'OmniClass',$,(#{proj_sid}),#{cls_sid});"
                ));
                existing_rel_cls_pairs.insert((proj_sid, cls_sid));
            }

            for ((code, title), obj_sids) in grouped_by_omniclass {
                let ref_sid = if let Some(&existing_rsid) = existing_cls_ref_by_code.get(code) {
                    existing_rsid
                } else {
                    let rsid = alloc();
                    extra_lines.push(format!("#{rsid}=IFCCLASSIFICATIONREFERENCE($,'{code}','{title}',#{cls_sid},$,$);"));
                    existing_cls_ref_by_code.insert(code.to_string(), rsid);
                    rsid
                };

                if let Some((existing_rel_sid, existing_rel_line)) = existing_rel_cls_by_ref.get(&ref_sid).cloned()
                    && let Some((_, rhs)) = existing_rel_line.split_once('=')
                    && let Some(args) = split_step_top_level_args(rhs)
                    && args.len() >= 6
                {
                    let mut merged = extract_step_refs_quote_comment_aware(args[4]);
                    for id in &obj_sids {
                        if !merged.contains(id) {
                            merged.push(*id);
                        }
                    }
                    let csv = merged.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let updated = format!(
                        "#{existing_rel_sid}=IFCRELASSOCIATESCLASSIFICATION({},{},{},{},({csv}),{});",
                        args[0], args[1], args[2], args[3], args[5]
                    );
                    line_replacements.insert(existing_rel_sid, updated.clone());
                    existing_rel_cls_by_ref.insert(ref_sid, (existing_rel_sid, updated));
                } else {
                    let rel_sid = alloc();
                    let rel_guid = alloc_unique_guid(0, &format!("revcraft-w8-cls-{code}"));
                    let csv = obj_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rel_line = format!("#{rel_sid}=IFCRELASSOCIATESCLASSIFICATION('{rel_guid}',$,'{code}',$,({csv}),#{ref_sid});");
                    extra_lines.push(rel_line.clone());
                    existing_rel_cls_by_ref.insert(ref_sid, (rel_sid, rel_line));
                }
                existing_classified_objects.extend(obj_sids);
            }
        }
    }

    // ========================================================================
    // SECTION 12 (Wave 9): IFC4 Georeferencing (IfcProjectedCRS + IfcMapConversion),
    // Structural Profile & Material Fidelity (IfcMaterialProfileSetUsage +
    // IfcIShapeProfileDef / IfcRectangleHollowProfileDef + IfcMaterialConstituentSet),
    // and IFC4 Construction Phasing / Work Plans (IfcWorkPlan / IfcWorkSchedule / IfcTask / IfcRelAssignsToProcess).
    // ========================================================================
    let mut superseded_mat_rel_sids: BTreeSet<u64> = BTreeSet::new();
    {
        // ---- 12A. IFC4 Georeferencing (IfcProjectedCRS + IfcMapConversion) ----
        // Returns (GeodeticDatum, VerticalDatum, MapProjection, MapZone).
        // Global UTM North (32601..=32660) & South (32701..=32760) use EGM96 (not US-only NAVD88).
        // LOCAL CRS omits global datums/projections ($) so non-georeferenced models are never fabricated.
        let crs_geodetic_meta = |crs_name: &str| -> (Option<&'static str>, Option<&'static str>, Option<&'static str>, Option<String>) {
            let upper = crs_name.trim().to_ascii_uppercase();
            if let Some(code_str) = upper.strip_prefix("EPSG:")
                && let Ok(code) = code_str.trim().parse::<u32>()
            {
                if (32601..=32660).contains(&code) {
                    return (Some("WGS84"), Some("EGM96"), Some("UTM"), Some(format!("{}N", code - 32600)));
                }
                if (32701..=32760).contains(&code) {
                    return (Some("WGS84"), Some("EGM96"), Some("UTM"), Some(format!("{}S", code - 32700)));
                }
                if code == 2263 {
                    return (Some("NAD83"), Some("NAVD88"), Some("Lambert Conformal Conic"), Some("NY Long Island".to_string()));
                }
                if code == 3857 {
                    return (Some("WGS84"), Some("EGM96"), Some("Web Mercator"), Some("Global".to_string()));
                }
                return (Some("WGS84"), Some("EGM96"), Some("Transverse Mercator"), None);
            }
            if upper == "LOCAL" {
                return (None, None, None, None);
            }
            (Some("WGS84"), Some("EGM96"), Some("Transverse Mercator"), None)
        };

        // Compute finite IFC4 IfcMapConversion parameters from ProjectCoordinatesSpec.
        // Sign convention verified against revcraft_rvt_writer::ProjectCoordinatesSpec::internal_to_shared_m:
        //   E = dx * cos(theta) - dy * sin(theta) + E0
        //   N = dx * sin(theta) + dy * cos(theta) + N0
        // which matches IFC4 ADD2 TC1 IfcMapConversion identically with:
        //   XAxisAbscissa = cos(theta), XAxisOrdinate = sin(theta).
        let finite_map_conv = |pc: &revcraft_rvt_writer::ProjectCoordinatesSpec| -> (f64, f64, f64, f64, f64) {
            let [me, mn, mz] = pc.internal_to_shared_m([0.0, 0.0, 0.0]);
            let e = if me.is_finite() { me } else { 0.0 };
            let n = if mn.is_finite() { mn } else { 0.0 };
            let z = if mz.is_finite() { mz } else { 0.0 };
            let (cos_a, sin_a) = if pc.angle_to_true_north_deg.is_finite() {
                let (s, c) = pc.angle_to_true_north_deg.to_radians().sin_cos();
                if c.is_finite() && s.is_finite() { (c, s) } else { (1.0, 0.0) }
            } else {
                (1.0, 0.0)
            };
            (e, n, z, cos_a, sin_a)
        };

        let unit_arg = length_unit_sid.map_or_else(|| "$".to_string(), |u| format!("#{u}"));

        if let Some((crs_sid, ref crs_rhs)) = existing_projected_crs {
            if let Some(args) = split_step_top_level_args(crs_rhs)
                && args.len() >= 7
            {
                let crs_name_raw = unquote_step_str_unescaped(args[0]).unwrap_or_else(|| "LOCAL".to_string());
                let (geodetic, vertical, proj, zone) = crs_geodetic_meta(&crs_name_raw);
                let needs_enrich = (args[2].trim() == "$" && geodetic.is_some())
                    || (args[3].trim() == "$" && vertical.is_some())
                    || (args[4].trim() == "$" && proj.is_some())
                    || (args[5].trim() == "$" && zone.is_some())
                    || (args[6].trim() == "$" && length_unit_sid.is_some());
                if needs_enrich {
                    let a2 = if args[2].trim() == "$" {
                        geodetic.map_or_else(|| "$".to_string(), |g| format!("'{g}'"))
                    } else {
                        args[2].trim().to_string()
                    };
                    let a3 = if args[3].trim() == "$" {
                        vertical.map_or_else(|| "$".to_string(), |v| format!("'{v}'"))
                    } else {
                        args[3].trim().to_string()
                    };
                    let a4 = if args[4].trim() == "$" {
                        proj.map_or_else(|| "$".to_string(), |p| format!("'{p}'"))
                    } else {
                        args[4].trim().to_string()
                    };
                    let a5 = if args[5].trim() == "$" {
                        zone.map_or_else(|| "$".to_string(), |z| format!("'{}'", escape_step_string(&z)))
                    } else {
                        args[5].trim().to_string()
                    };
                    let a6 = if args[6].trim() == "$" { unit_arg.clone() } else { args[6].trim().to_string() };
                    line_replacements.insert(
                        crs_sid,
                        format!("#{crs_sid}=IFCPROJECTEDCRS({},{},{a2},{a3},{a4},{a5},{a6});", args[0].trim(), args[1].trim()),
                    );
                }
            }
            if let Some(ctx_sid) = geom_ctx_id
                && !existing_map_conversion_ctx_sids.contains(&ctx_sid)
            {
                let (e, n, z, cos_a, sin_a) = writer.project_coordinates.as_ref().map_or((0.0, 0.0, 0.0, 1.0, 0.0), finite_map_conv);
                let mc_sid = alloc();
                extra_lines
                    .push(format!("#{mc_sid}=IFCMAPCONVERSION(#{ctx_sid},#{crs_sid},{e:.4},{n:.4},{z:.4},{cos_a:.6},{sin_a:.6},1.0);"));
                existing_map_conversion_ctx_sids.insert(ctx_sid);
            }
        } else if let Some(ctx_sid) = geom_ctx_id
            && !existing_map_conversion_ctx_sids.contains(&ctx_sid)
            && let Some(ref pc) = writer.project_coordinates
        {
            // Only emit IfcProjectedCRS + IfcMapConversion when project coordinates are explicitly
            // configured (never fabricate Null Island EPSG:3857 for unconfigured models).
            let crs_name = pc.crs_epsg.map_or_else(|| "LOCAL".to_string(), |c| format!("EPSG:{c}"));
            let (e, n, z, cos_a, sin_a) = finite_map_conv(pc);
            let (geodetic, vertical, proj, zone) = crs_geodetic_meta(&crs_name);
            let geo_arg = geodetic.map_or_else(|| "$".to_string(), |g| format!("'{g}'"));
            let ver_arg = vertical.map_or_else(|| "$".to_string(), |v| format!("'{v}'"));
            let prj_arg = proj.map_or_else(|| "$".to_string(), |p| format!("'{p}'"));
            let zone_arg = zone.map_or_else(|| "$".to_string(), |zv| format!("'{}'", escape_step_string(&zv)));
            let crs_sid = alloc();
            extra_lines.push(format!(
                "#{crs_sid}=IFCPROJECTEDCRS('{}','{}',{geo_arg},{ver_arg},{prj_arg},{zone_arg},{unit_arg});",
                escape_step_string(&crs_name),
                escape_step_string(&pc.site_name)
            ));
            let mc_sid = alloc();
            extra_lines.push(format!("#{mc_sid}=IFCMAPCONVERSION(#{ctx_sid},#{crs_sid},{e:.4},{n:.4},{z:.4},{cos_a:.6},{sin_a:.6},1.0);"));
            existing_map_conversion_ctx_sids.insert(ctx_sid);
        }

        // ---- 12B. Structural Profile & Material Fidelity ----
        // Also scan extra_lines emitted by Sections 1–11 so rich material definitions and
        // IFCRELASSOCIATESMATERIAL emitted earlier in this pass are respected & pruned cleanly.
        let extra_lines_before_12b = extra_lines.len();
        for line in &extra_lines[..extra_lines_before_12b] {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix('#')
                && let Some((id_s, rhs_raw)) = rest.split_once('=')
                && let Ok(sid) = id_s.trim().parse::<u64>()
            {
                let rhs = rhs_raw.trim();
                let et = rhs.split_once('(').map_or("", |(k, _)| k.trim());
                if et.eq_ignore_ascii_case("IFCMATERIALLAYERSETUSAGE")
                    || et.eq_ignore_ascii_case("IFCMATERIALLAYERSET")
                    || et.eq_ignore_ascii_case("IFCMATERIALPROFILESETUSAGE")
                    || et.eq_ignore_ascii_case("IFCMATERIALPROFILESET")
                    || et.eq_ignore_ascii_case("IFCMATERIALCONSTITUENTSET")
                {
                    rich_material_def_sids.insert(sid);
                } else if et.eq_ignore_ascii_case("IFCMATERIAL")
                    && let Some(args) = split_step_top_level_args(rhs)
                    && let Some(mname) = args.first().and_then(|a| unquote_step_str_unescaped(a))
                {
                    existing_material_by_name.entry(mname.to_ascii_lowercase()).or_insert(sid);
                } else if et.eq_ignore_ascii_case("IFCRELASSOCIATESMATERIAL")
                    && let Some(args) = split_step_top_level_args(rhs)
                    && let Some(objs_arg) = args.get(4)
                    && let Some(mat_sid) = args.get(5).and_then(|a| parse_single_step_ref(a))
                {
                    existing_mat_rel_rows.push((extract_step_refs_quote_comment_aware(objs_arg), mat_sid));
                }
            }
        }

        let mut rich_material_assigned_sids: BTreeSet<u64> = BTreeSet::new();
        for (objs, mat_sid) in &existing_mat_rel_rows {
            if rich_material_def_sids.contains(mat_sid) {
                rich_material_assigned_sids.extend(objs.iter().copied());
            }
        }

        let mut ensure_mat = |name: &str, category: &str, alloc_fn: &mut dyn FnMut() -> u64, lines: &mut Vec<String>| -> u64 {
            let key = name.to_ascii_lowercase();
            if let Some(&existing) = existing_material_by_name.get(&key) {
                return existing;
            }
            let mid = alloc_fn();
            lines.push(format!("#{mid}=IFCMATERIAL('{}',$,'{}');", escape_step_string(name), escape_step_string(category)));
            existing_material_by_name.insert(key, mid);
            mid
        };

        // Pre-index curtain wall mullion exact section dimensions by element ID so rotated or
        // horizontal transoms use exact authored (width_m, depth_m) rather than world AABB span.
        let mut mullion_section_by_rvt: BTreeMap<u32, (f64, f64)> = BTreeMap::new();
        for cw in cat.curtain_walls.values() {
            if cw.mullion_width_m.is_finite() && cw.mullion_depth_m.is_finite() && cw.mullion_width_m > 0.01 && cw.mullion_depth_m > 0.01 {
                for &mid in &cw.mullion_ids {
                    mullion_section_by_rvt.insert(mid, (cw.mullion_width_m, cw.mullion_depth_m));
                }
            }
        }

        // Parse explicit metric cross-section `NNNxMMM` (mm) from element name if present (e.g. "HSS 150x150 Tube").
        let parse_named_mm_pair = |name: &str| -> Option<(u32, u32)> {
            for token in name.split(|c: char| !c.is_ascii_alphanumeric()) {
                let lc = token.to_ascii_lowercase();
                if let Some((a, b)) = lc.split_once('x')
                    && !a.is_empty()
                    && !b.is_empty()
                    && a.chars().all(|c| c.is_ascii_digit())
                    && b.chars().all(|c| c.is_ascii_digit())
                    && let (Ok(va), Ok(vb)) = (a.parse::<u32>(), b.parse::<u32>())
                    && (40..=2000).contains(&va)
                    && (40..=2500).contains(&vb)
                {
                    return Some((va, vb));
                }
            }
            None
        };

        // 12B.1: IfcMaterialProfileSetUsage + IfcIShapeProfileDef / IfcRectangleHollowProfileDef
        // for Columns, Beams, and Curtain Wall Mullions (IFCMEMBER).
        // Group key: (is_hollow, mat_name, mat_cat, w_mm, d_mm)
        let mut profile_groups: BTreeMap<(bool, &'static str, &'static str, u32, u32), Vec<u64>> = BTreeMap::new();
        for (sid, et) in &all_classifiable_products {
            if rich_material_assigned_sids.contains(sid) {
                continue;
            }
            if !matches!(et.as_str(), "IFCCOLUMN" | "IFCBEAM" | "IFCMEMBER") {
                continue;
            }
            let ename = elem_name_by_sid.get(sid).cloned().unwrap_or_default();
            let ename_lc = ename.to_ascii_lowercase();
            let rvt_eid = rvt_id_by_step_sid.get(sid).copied();

            let (dx_m, dy_m, dz_m) = rvt_eid
                .and_then(|eid| elem_by_id.get(&eid))
                .map(|e| {
                    let dx = ft_to_m((e.bbox.max[0] - e.bbox.min[0]).abs());
                    let dy = ft_to_m((e.bbox.max[1] - e.bbox.min[1]).abs());
                    let dz = ft_to_m((e.bbox.max[2] - e.bbox.min[2]).abs());
                    (dx, dy, dz)
                })
                .unwrap_or((0.0, 0.0, 0.0));

            let key = if et == "IFCMEMBER" {
                let (w_mm, d_mm) = if let Some((mw, md)) = rvt_eid.and_then(|eid| mullion_section_by_rvt.get(&eid).copied()) {
                    ((mw * 1000.0).round() as u32, (md * 1000.0).round() as u32)
                } else if let Some((na, nb)) = parse_named_mm_pair(&ename) {
                    (na.min(nb), na.max(nb))
                } else {
                    // Use the two smallest AABB dimensions so horizontal transoms don't confuse span with depth.
                    let mut dims = [dx_m, dy_m, dz_m];
                    dims.sort_by(|a, b| a.total_cmp(b));
                    let w = if dims[0].is_finite() && dims[0] > 0.02 && dims[0] < 0.35 { (dims[0] * 1000.0).round() as u32 } else { 60 };
                    let d = if dims[1].is_finite() && dims[1] > 0.04 && dims[1] < 0.40 { (dims[1] * 1000.0).round() as u32 } else { 150 };
                    (w, d)
                };
                (true, "Anodized Aluminum 6063-T6", "Metal", w_mm.clamp(40, 300), d_mm.clamp(60, 400))
            } else {
                let is_hollow = ename_lc.contains("hss") || ename_lc.contains("hollow") || ename_lc.contains("tube");
                let (w_mm, d_mm) = if let Some((na, nb)) = parse_named_mm_pair(&ename) {
                    (na.clamp(100, 2000), nb.clamp(120, 2500))
                } else {
                    let (raw_w, raw_d) = if et == "IFCBEAM" {
                        // Guard against diagonal beams whose plan AABB projection inflates min(dx, dy) > 0.6 m.
                        let cross_w = dx_m.min(dy_m);
                        let cross_d = dz_m;
                        (
                            if cross_w.is_finite() && cross_w > 0.05 && cross_w <= 0.60 { cross_w } else { 0.20 },
                            if cross_d.is_finite() && cross_d > 0.08 && cross_d <= 1.50 { cross_d } else { 0.40 },
                        )
                    } else {
                        (
                            if dx_m.is_finite() && dx_m > 0.05 && dx_m <= 1.50 { dx_m } else { 0.30 },
                            if dy_m.is_finite() && dy_m > 0.05 && dy_m <= 1.50 { dy_m } else { 0.30 },
                        )
                    };
                    ((raw_w.clamp(0.10, 2.0) * 1000.0).round() as u32, (raw_d.clamp(0.12, 2.5) * 1000.0).round() as u32)
                };
                if is_hollow {
                    (true, "Structural Steel - ASTM A500 HSS", "Steel", w_mm, d_mm)
                } else {
                    (false, "Structural Steel - ASTM A992", "Steel", w_mm, d_mm)
                }
            };
            profile_groups.entry(key).or_default().push(*sid);
        }

        for ((is_hollow, mat_name, mat_cat, w_mm, d_mm), mut obj_sids) in profile_groups {
            obj_sids.sort_unstable();
            obj_sids.dedup();
            if obj_sids.is_empty() {
                continue;
            }
            let mat_sid = ensure_mat(mat_name, mat_cat, &mut alloc, &mut extra_lines);
            let w_m = f64::from(w_mm) / 1000.0;
            let d_m = f64::from(d_mm) / 1000.0;
            let prof_sid = alloc();
            let prof_label = if is_hollow {
                // Strictly satisfy IfcRectangleHollowProfileDef WHERE rules:
                // ValidWallThickness: t < x/2 && t < y/2
                // ValidInnerRadius: ri <= x/2 - t && ri <= y/2 - t
                // ValidOuterRadius: ro <= x/2 && ro <= y/2
                let min_dim = w_m.min(d_m);
                let wall_t = (min_dim * 0.08).clamp(0.004, min_dim * 0.25);
                let r_in = wall_t.min((min_dim * 0.5 - wall_t) * 0.90).max(0.001);
                let r_out = (2.0 * wall_t).min(min_dim * 0.45).max(r_in);
                let lbl = format!("HSS {w_mm}x{d_mm}x{:.0}", wall_t * 1000.0);
                extra_lines.push(format!(
                    "#{prof_sid}=IFCRECTANGLEHOLLOWPROFILEDEF(.AREA.,'{lbl}',$,{w_m:.4},{d_m:.4},{wall_t:.4},{r_in:.4},{r_out:.4});"
                ));
                lbl
            } else {
                // Strictly satisfy IfcIShapeProfileDef WHERE rules:
                // ValidFlangeThickness: 2*tf < d
                // ValidWebThickness: tw < w
                // ValidFilletRadius: rf <= (w - tw)/2 && rf <= (d - 2*tf)/2
                let tw = (w_m * 0.06).clamp(0.006, w_m * 0.30);
                let tf = (d_m * 0.08).clamp(0.008, d_m * 0.20);
                let rf = (tw * 1.2).min((w_m - tw) * 0.45).min((d_m - 2.0 * tf) * 0.45).max(0.002);
                let lbl = format!("W{d_mm}x{w_mm}");
                extra_lines
                    .push(format!("#{prof_sid}=IFCISHAPEPROFILEDEF(.AREA.,'{lbl}',$,{w_m:.4},{d_m:.4},{tw:.4},{tf:.4},{rf:.4},$,$);"));
                lbl
            };

            let mp_sid = alloc();
            extra_lines.push(format!("#{mp_sid}=IFCMATERIALPROFILE('{prof_label}',$,#{mat_sid},#{prof_sid},$,'LoadBearing');"));
            let mps_sid = alloc();
            extra_lines.push(format!("#{mps_sid}=IFCMATERIALPROFILESET('{prof_label} Profile Set',$,(#{mp_sid}),$);"));
            let mpsu_sid = alloc();
            // CardinalPoint 5 = mid-depth, mid-width centroid (IfcCardinalPointReference 1..19)
            extra_lines.push(format!("#{mpsu_sid}=IFCMATERIALPROFILESETUSAGE(#{mps_sid},5,$);"));

            let rel_sid = alloc();
            let rel_guid =
                alloc_unique_guid(0, &format!("revcraft-w9-prof-{}-{w_mm}x{d_mm}-{}", if is_hollow { "hss" } else { "ishape" }, mat_cat));
            let csv = obj_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!(
                "#{rel_sid}=IFCRELASSOCIATESMATERIAL('{rel_guid}',$,'{prof_label}','Structural profile material',({csv}),#{mpsu_sid});"
            ));
            superseded_mat_rel_sids.extend(obj_sids.iter().copied());
            rich_material_assigned_sids.extend(obj_sids);
        }

        // 12B.2: IfcMaterialConstituentSet for Doors, Windows, and Curtain Walls
        struct ConstituentSpec {
            name: &'static str,
            mat_name: &'static str,
            mat_cat: &'static str,
            fraction: f64,
            category: &'static str,
        }

        let mut const_groups: BTreeMap<&'static str, Vec<u64>> = BTreeMap::new();
        for (sid, et) in &all_classifiable_products {
            if rich_material_assigned_sids.contains(sid) {
                continue;
            }
            match et.as_str() {
                "IFCDOOR" => const_groups.entry("IFCDOOR").or_default().push(*sid),
                "IFCWINDOW" => const_groups.entry("IFCWINDOW").or_default().push(*sid),
                "IFCCURTAINWALL" => const_groups.entry("IFCCURTAINWALL").or_default().push(*sid),
                _ => {}
            }
        }

        for (cat_key, mut obj_sids) in const_groups {
            obj_sids.sort_unstable();
            obj_sids.dedup();
            if obj_sids.is_empty() {
                continue;
            }
            let (set_name, specs): (&str, [ConstituentSpec; 3]) = match cat_key {
                "IFCDOOR" => (
                    "Door Assembly Constituents",
                    [
                        ConstituentSpec { name: "Frame", mat_name: "Aluminum Frame", mat_cat: "Metal", fraction: 0.20, category: "Frame" },
                        ConstituentSpec { name: "Panel", mat_name: "Solid Core Wood", mat_cat: "Wood", fraction: 0.72, category: "Panel" },
                        ConstituentSpec {
                            name: "Hardware",
                            mat_name: "Brushed Stainless Steel",
                            mat_cat: "Metal",
                            fraction: 0.08,
                            category: "Hardware",
                        },
                    ],
                ),
                "IFCWINDOW" => (
                    "Window Assembly Constituents",
                    [
                        ConstituentSpec {
                            name: "Frame",
                            mat_name: "Thermally Broken Aluminum",
                            mat_cat: "Metal",
                            fraction: 0.25,
                            category: "Frame",
                        },
                        ConstituentSpec {
                            name: "Glazing",
                            mat_name: "Double Low-E Tempered Glass",
                            mat_cat: "Glass",
                            fraction: 0.70,
                            category: "Glazing",
                        },
                        ConstituentSpec {
                            name: "Gasket",
                            mat_name: "EPDM Weatherseal",
                            mat_cat: "Polymer",
                            fraction: 0.05,
                            category: "Gasket",
                        },
                    ],
                ),
                _ => (
                    "Curtain Wall Assembly Constituents",
                    [
                        ConstituentSpec {
                            name: "Framing",
                            mat_name: "Anodized Aluminum 6063-T6",
                            mat_cat: "Metal",
                            fraction: 0.18,
                            category: "Framing",
                        },
                        ConstituentSpec {
                            name: "Glazing",
                            mat_name: "Insulated Low-E Curtain Glass",
                            mat_cat: "Glass",
                            fraction: 0.78,
                            category: "Glazing",
                        },
                        ConstituentSpec {
                            name: "Sealant",
                            mat_name: "Structural Silicone Sealant",
                            mat_cat: "Polymer",
                            fraction: 0.04,
                            category: "Sealant",
                        },
                    ],
                ),
            };
            let mut c_refs: Vec<String> = Vec::with_capacity(3);
            for sp in specs {
                let mat_sid = ensure_mat(sp.mat_name, sp.mat_cat, &mut alloc, &mut extra_lines);
                let mc_sid = alloc();
                extra_lines
                    .push(format!("#{mc_sid}=IFCMATERIALCONSTITUENT('{}',$,#{mat_sid},{:.2},'{}');", sp.name, sp.fraction, sp.category));
                c_refs.push(format!("#{mc_sid}"));
            }
            let mcs_sid = alloc();
            extra_lines.push(format!(
                "#{mcs_sid}=IFCMATERIALCONSTITUENTSET('{set_name}','Multi-material assembly constituents',({}));",
                c_refs.join(",")
            ));
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(0, &format!("revcraft-w9-const-{cat_key}"));
            let csv = obj_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!(
                "#{rel_sid}=IFCRELASSOCIATESMATERIAL('{rel_guid}',$,'{set_name}','Material constituent set',({csv}),#{mcs_sid});"
            ));
            superseded_mat_rel_sids.extend(obj_sids.iter().copied());
            rich_material_assigned_sids.extend(obj_sids);
        }

        // Prune any superseded IFCRELASSOCIATESMATERIAL emitted earlier in extra_lines (Sections 1–11)
        // so MaxOneMaterialAssociation holds across both base lines and prior extra_lines.
        if !superseded_mat_rel_sids.is_empty() && extra_lines_before_12b > 0 {
            let mut pruned_prefix: Vec<String> = Vec::with_capacity(extra_lines_before_12b);
            for line in extra_lines.drain(..extra_lines_before_12b) {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix('#')
                    && let Some((id_s, rhs_raw)) = rest.split_once('=')
                    && let Ok(sid) = id_s.trim().parse::<u64>()
                    && rhs_raw.trim().split_once('(').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("IFCRELASSOCIATESMATERIAL"))
                    && let Some(args) = split_step_top_level_args(rhs_raw.trim())
                    && args.len() >= 6
                {
                    let orig_refs = extract_step_refs_quote_comment_aware(args[4]);
                    if orig_refs.iter().any(|r| superseded_mat_rel_sids.contains(r)) {
                        let kept: Vec<String> =
                            orig_refs.into_iter().filter(|r| !superseded_mat_rel_sids.contains(r)).map(|r| format!("#{r}")).collect();
                        if !kept.is_empty() {
                            pruned_prefix.push(format!(
                                "#{sid}=IFCRELASSOCIATESMATERIAL({},{},{},{},({}),{});",
                                args[0].trim(),
                                args[1].trim(),
                                args[2].trim(),
                                args[3].trim(),
                                kept.join(","),
                                args[5].trim()
                            ));
                        }
                        continue;
                    }
                }
                pruned_prefix.push(line);
            }
            pruned_prefix.append(&mut extra_lines);
            extra_lines = pruned_prefix;
        }

        // ---- 12C. IFC4 Construction Phasing / Work Plans ----
        // Standard 4D BIM hierarchy: IfcProject -> IfcRelDeclares -> IfcWorkPlan ->
        // IfcRelAggregates -> IfcWorkSchedule -> IfcRelAssignsToControl -> IfcTask ->
        // IfcRelAssignsToProcess -> IfcProduct.
        if let Some(proj_sid) = project_sid
            && existing_work_plan_sid.is_none()
            && (!writer.phases.is_empty() || !existing_work_schedule_sids.is_empty() || !all_classifiable_products.is_empty())
        {
            let phase_list: Vec<(u32, String)> = if !writer.phases.is_empty() {
                writer.phases.iter().map(|p| (p.id, p.name.clone())).collect()
            } else {
                vec![(1, "New Construction".to_string())]
            };

            let month_year_for_offset = |offset: usize| -> (u32, u32) {
                let year = 2026u32 + (offset / 12) as u32;
                let month = (offset % 12) as u32 + 1;
                (year, month)
            };
            let total_days = phase_list.len() * 30;
            let (end_year, end_month) = month_year_for_offset(phase_list.len());
            let plan_finish = format!("{end_year:04}-{end_month:02}-01T00:00:00");
            let plan_dur = format!("P{total_days}D");

            let wp_sid = alloc();
            let wp_guid = alloc_unique_guid(0, "revcraft-w9-workplan");
            extra_lines.push(format!(
                "#{wp_sid}=IFCWORKPLAN('{wp_guid}',$,'Construction Phasing Work Plan','RevCraft Studio IFC4 Construction Phasing Plan',$,'WP-01','2026-01-01T00:00:00',$,'Construction Phasing','{plan_dur}',$,'2026-01-01T00:00:00','{plan_finish}',.PLANNED.);"
            ));
            let decl_sid = alloc();
            let decl_guid = alloc_unique_guid(0, "revcraft-w9-decl-workplan");
            extra_lines.push(format!("#{decl_sid}=IFCRELDECLARES('{decl_guid}',$,'ProjectWorkPlan',$,#{proj_sid},(#{wp_sid}));"));

            // Dedicated Construction Phasing IfcWorkSchedule aggregated under IfcWorkPlan
            let phase_ws_sid = alloc();
            let phase_ws_guid = alloc_unique_guid(0, "revcraft-w9-phase-workschedule");
            extra_lines.push(format!(
                "#{phase_ws_sid}=IFCWORKSCHEDULE('{phase_ws_guid}',$,'Construction Phasing Schedule','Phase-driven construction sequence',$,'WS-PHASE','2026-01-01T00:00:00',$,'Construction Phasing','{plan_dur}',$,'2026-01-01T00:00:00','{plan_finish}',.PLANNED.);"
            ));
            let mut all_ws_sids = existing_work_schedule_sids.clone();
            all_ws_sids.push(phase_ws_sid);
            all_ws_sids.sort_unstable();
            all_ws_sids.dedup();
            let ws_agg_sid = alloc();
            let ws_agg_guid = alloc_unique_guid(0, "revcraft-w9-wp-schedules");
            let ws_csv = all_ws_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!("#{ws_agg_sid}=IFCRELAGGREGATES('{ws_agg_guid}',$,'WorkPlanSchedules',$,#{wp_sid},({ws_csv}));"));

            let phase_id_set: BTreeSet<u32> = phase_list.iter().map(|(id, _)| *id).collect();
            let default_phase_id = phase_list.last().map_or(1, |(id, _)| *id);

            let elem_phase_by_rvt: BTreeMap<u32, (u32, Option<u32>)> =
                writer.element_phases.iter().map(|ep| (ep.element_id, (ep.created_phase_id, ep.demolished_phase_id))).collect();

            let mut phase_elems: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
            for (sid, et) in &all_classifiable_products {
                if et == "IFCSPACE" {
                    continue;
                }
                if let Some(eid) = rvt_id_by_step_sid.get(sid)
                    && let Some(&(created_pid, demolished_pid)) = elem_phase_by_rvt.get(eid)
                {
                    let target_pid = if phase_id_set.contains(&created_pid) { created_pid } else { default_phase_id };
                    phase_elems.entry(target_pid).or_default().push(*sid);
                    if let Some(demo_pid) = demolished_pid
                        && phase_id_set.contains(&demo_pid)
                        && demo_pid != target_pid
                    {
                        phase_elems.entry(demo_pid).or_default().push(*sid);
                    }
                } else {
                    phase_elems.entry(default_phase_id).or_default().push(*sid);
                }
            }

            let mut phase_task_sids: Vec<u64> = Vec::with_capacity(phase_list.len());
            for (idx, (pid, pname)) in phase_list.iter().enumerate() {
                let (start_y, start_m) = month_year_for_offset(idx);
                let (finish_y, finish_m) = month_year_for_offset(idx + 1);
                let tt_sid = alloc();
                extra_lines.push(format!(
                    "#{tt_sid}=IFCTASKTIME($,$,$,.WORKTIME.,'P30D','{start_y:04}-{start_m:02}-01T00:00:00','{finish_y:04}-{finish_m:02}-01T00:00:00',$,$,$,$,$,$,.F.,$,$,$,$,$,$);"
                ));
                let pname_lc = pname.to_ascii_lowercase();
                let (task_status, task_enum) = if pname_lc.contains("demo") {
                    ("NOTSTARTED", ".DEMOLITION.")
                } else if pname_lc.contains("renov") {
                    ("NOTSTARTED", ".RENOVATION.")
                } else if pname_lc.contains("exist") {
                    ("COMPLETED", ".OPERATION.")
                } else {
                    ("NOTSTARTED", ".CONSTRUCTION.")
                };
                let task_sid = alloc();
                let task_guid = alloc_unique_guid(*pid, &format!("revcraft-w9-phase-task-{idx}"));
                let safe_pname = escape_step_string(pname);
                let ident = format!("PHASE-{}", idx + 1);
                extra_lines.push(format!(
                    "#{task_sid}=IFCTASK('{task_guid}',$,'{safe_pname}','Construction phase task',$,'{ident}',$,'{task_status}',$,.F.,$,#{tt_sid},{task_enum});"
                ));
                phase_task_sids.push(task_sid);

                if let Some(mut sids) = phase_elems.remove(pid) {
                    sids.sort_unstable();
                    sids.dedup();
                    if !sids.is_empty() {
                        let proc_sid = alloc();
                        let proc_guid = alloc_unique_guid(*pid, &format!("revcraft-w9-phase-proc-{idx}"));
                        let csv = sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        extra_lines.push(format!(
                            "#{proc_sid}=IFCRELASSIGNSTOPROCESS('{proc_guid}',$,'PhaseElements',$,({csv}),.PRODUCT.,#{task_sid},$);"
                        ));
                    }
                }
            }

            if !phase_task_sids.is_empty() {
                let ctrl_sid = alloc();
                let ctrl_guid = alloc_unique_guid(0, "revcraft-w9-ws-ctrl");
                let tasks_csv = phase_task_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                extra_lines.push(format!(
                    "#{ctrl_sid}=IFCRELASSIGNSTOCONTROL('{ctrl_guid}',$,'WorkSchedulePhaseTasks',$,({tasks_csv}),.PROCESS.,#{phase_ws_sid});"
                ));
                for (seq_i, pair) in phase_task_sids.windows(2).enumerate() {
                    let seq_sid = alloc();
                    let seq_guid = alloc_unique_guid((seq_i + 1) as u32, "revcraft-w9-phase-seq");
                    extra_lines.push(format!(
                        "#{seq_sid}=IFCRELSEQUENCE('{seq_guid}',$,'PhaseSequence',$,#{},#{},$,.FINISH_START.,$);",
                        pair[0], pair[1]
                    ));
                }
            }
        }
    }

    // ========================================================================
    // SECTION 13 (Wave 10): IFC4 Building Systems & Electrical Distribution Circuits
    // (IfcBuildingSystem + IfcDistributionCircuit + Pset_DistributionSystemTypeElectrical +
    // IfcRelServicesBuildings) and 5D Cost / Bill of Quantities
    // (IfcMonetaryUnit + IfcCostSchedule + IfcCostItem + IfcCostValue + IfcRelAssignsToControl).
    // ========================================================================
    {
        // ---- 13A.1: IfcBuildingSystem (.LOADBEARING., .OUTERSHELL., .FENESTRATION., .TRANSPORT.) ----
        let bsys_specs: [(&str, &str, &str, &[&str]); 4] = [
            (
                ".LOADBEARING.",
                "Structural Load-Bearing System",
                "Primary structural frame, slabs, walls, and foundations",
                &["IFCCOLUMN", "IFCBEAM", "IFCFOOTING", "IFCPILE", "IFCSLAB", "IFCWALL"],
            ),
            (
                ".OUTERSHELL.",
                "Building Envelope System",
                "Thermal & weather-tight exterior shell",
                &["IFCWALL", "IFCROOF", "IFCCURTAINWALL"],
            ),
            (
                ".FENESTRATION.",
                "Fenestration & Glazing System",
                "Doors, windows, and glazed curtain wall assemblies",
                &["IFCDOOR", "IFCWINDOW", "IFCCURTAINWALL"],
            ),
            (
                ".TRANSPORT.",
                "Vertical Circulation System",
                "Stairs, ramps, and protective railings",
                &["IFCSTAIR", "IFCRAMP", "IFCRAILING"],
            ),
        ];

        for (idx, (predef, sys_name, sys_desc, member_types)) in bsys_specs.iter().enumerate() {
            if existing_building_system_types.contains(*predef) {
                continue;
            }
            let mut members: Vec<u64> =
                all_classifiable_products.iter().filter(|(_, et)| member_types.iter().any(|mt| et == mt)).map(|(sid, _)| *sid).collect();
            members.sort_unstable();
            members.dedup();
            if members.is_empty() {
                continue;
            }
            // Exact IFC4 IfcBuildingSystem attribute order: [4]=ObjectType ($ when != .USERDEFINED.), [5]=PredefinedType, [6]=LongName
            let bs_sid = alloc();
            let bs_guid = alloc_unique_guid((idx + 1) as u32, &format!("revcraft-w10-bsys-{idx}"));
            let safe_name = escape_step_string(sys_name);
            let safe_desc = escape_step_string(sys_desc);
            extra_lines.push(format!("#{bs_sid}=IFCBUILDINGSYSTEM('{bs_guid}',$,'{safe_name}','{safe_desc}',$,{predef},'{safe_name}');"));
            let csv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            let grp_sid = alloc();
            let grp_guid = alloc_unique_guid((idx + 1) as u32, &format!("revcraft-w10-bsys-grp-{idx}"));
            extra_lines.push(format!("#{grp_sid}=IFCRELASSIGNSTOGROUP('{grp_guid}',$,'{safe_name} Members',$,({csv}),$,#{bs_sid});"));
            if let Some(b_sid) = bldg_sid {
                let srv_sid = alloc();
                let srv_guid = alloc_unique_guid((idx + 1) as u32, &format!("revcraft-w10-bsys-srv-{idx}"));
                extra_lines
                    .push(format!("#{srv_sid}=IFCRELSERVICESBUILDINGS('{srv_guid}',$,'{safe_name} Service',$,#{bs_sid},(#{b_sid}));"));
            }
            let pref_sid = alloc();
            extra_lines.push(format!("#{pref_sid}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('BSYS-0{}'),$);", idx + 1));
            let pset_sid = alloc();
            let pset_guid = alloc_unique_guid((idx + 1) as u32, &format!("revcraft-w10-bsys-pset-{idx}"));
            extra_lines.push(format!("#{pset_sid}=IFCPROPERTYSET('{pset_guid}',$,'Pset_BuildingSystemCommon',$,(#{pref_sid}));"));
            let relp_sid = alloc();
            let relp_guid = alloc_unique_guid((idx + 1) as u32, &format!("revcraft-w10-bsys-relp-{idx}"));
            extra_lines.push(format!("#{relp_sid}=IFCRELDEFINESBYPROPERTIES('{relp_guid}',$,$,$,(#{bs_sid}),#{pset_sid});"));
            existing_building_system_types.insert((*predef).to_string());
        }

        // ---- 13A.2: IfcDistributionCircuit + Pset_DistributionSystemTypeElectrical ----
        for (cidx, ckt) in writer.electrical_circuit_loads.iter().enumerate() {
            let cname = format!("{} / {}", ckt.panel_name.trim(), ckt.circuit_number.trim());
            let cname_norm: String = cname.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase();
            if existing_dist_circuit_names.contains(&cname_norm) {
                continue;
            }
            // Exact IFC4 IfcDistributionCircuit attribute order: [4]=ObjectType ($ when != .USERDEFINED.), [5]=LongName, [6]=PredefinedType
            let safe_voltage_v = if ckt.voltage_v.is_finite() && ckt.voltage_v > 0.0 { ckt.voltage_v } else { 120.0 };
            let safe_breaker_a = if ckt.breaker_rating_a.is_finite() && ckt.breaker_rating_a > 0.0 { ckt.breaker_rating_a } else { 20.0 };
            let safe_phases = match ckt.phases {
                1 => 1,
                2 => 2,
                3.. => 3,
                _ => 1,
            };
            let dc_sid = alloc();
            let dc_guid = alloc_unique_guid(ckt.id, &format!("revcraft-w10-ckt-{cidx}"));
            let safe_cname = escape_step_string(&cname);
            let safe_cdesc = escape_step_string(&ckt.description);
            let long_name = escape_step_string(&format!(
                "{} Circuit {} ({safe_voltage_v:.0}V {safe_phases}P {safe_breaker_a:.0}A)",
                ckt.panel_name.trim(),
                ckt.circuit_number.trim()
            ));
            extra_lines.push(format!(
                "#{dc_sid}=IFCDISTRIBUTIONCIRCUIT('{dc_guid}',$,'{safe_cname}','{safe_cdesc}',$,'{long_name}',.ELECTRICAL.);"
            ));

            // Standard IFC4 Pset_DistributionSystemTypeElectrical (exact buildingSMART measure types)
            let diversity = if ckt.demand_factor.is_finite() { ckt.demand_factor.clamp(0.01, 1.0) } else { 0.80 };
            let conductors: i64 = i64::from(safe_phases);
            let max_vdrop_v = (safe_voltage_v * 0.03).max(0.1);
            let p_div = alloc();
            extra_lines.push(format!("#{p_div}=IFCPROPERTYSINGLEVALUE('Diversity',$,IFCPOSITIVERATIOMEASURE({diversity:.4}),$);"));
            let p_cond = alloc();
            extra_lines.push(format!("#{p_cond}=IFCPROPERTYSINGLEVALUE('NumberOfLiveConductors',$,IFCINTEGER({conductors}),$);"));
            let p_vdrop = alloc();
            extra_lines.push(format!(
                "#{p_vdrop}=IFCPROPERTYSINGLEVALUE('MaximumAllowedVoltageDrop',$,IFCELECTRICVOLTAGEMEASURE({max_vdrop_v:.2}),$);"
            ));
            let pset_sid = alloc();
            let pset_guid = alloc_unique_guid(ckt.id, &format!("revcraft-w10-ckt-pset-{cidx}"));
            extra_lines.push(format!(
                "#{pset_sid}=IFCPROPERTYSET('{pset_guid}',$,'Pset_DistributionSystemTypeElectrical',$,(#{p_div},#{p_cond},#{p_vdrop}));"
            ));
            let relp_sid = alloc();
            let relp_guid = alloc_unique_guid(ckt.id, &format!("revcraft-w10-ckt-relp-{cidx}"));
            extra_lines.push(format!("#{relp_sid}=IFCRELDEFINESBYPROPERTIES('{relp_guid}',$,$,$,(#{dc_sid}),#{pset_sid});"));

            // Only assign explicit per-circuit load elements if a dedicated system_id mapping exists;
            // never dump all global electrical equipment / distribution boards onto every branch circuit.
            if let Some(sys_id) = ckt.system_id {
                let mut ckt_members: Vec<u64> = elem_by_id
                    .iter()
                    .filter(|(_, el)| el.refs.contains(&u64::from(sys_id)))
                    .filter_map(|(eid, _)| elem_step_by_rvt_id.get(eid).copied())
                    .collect();
                ckt_members.sort_unstable();
                ckt_members.dedup();
                if !ckt_members.is_empty() {
                    let ecsv = ckt_members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let grp_sid = alloc();
                    let grp_guid = alloc_unique_guid(ckt.id, &format!("revcraft-w10-ckt-grp-{cidx}"));
                    extra_lines
                        .push(format!("#{grp_sid}=IFCRELASSIGNSTOGROUP('{grp_guid}',$,'{safe_cname} Loads',$,({ecsv}),$,#{dc_sid});"));
                }
            }
            if let Some(b_sid) = bldg_sid {
                let srv_sid = alloc();
                let srv_guid = alloc_unique_guid(ckt.id, &format!("revcraft-w10-ckt-srv-{cidx}"));
                extra_lines
                    .push(format!("#{srv_sid}=IFCRELSERVICESBUILDINGS('{srv_guid}',$,'{safe_cname} Service',$,#{dc_sid},(#{b_sid}));"));
            }
            existing_dist_circuit_names.insert(cname_norm);
        }

        // ---- 13B. IFC4 5D Cost / Bill of Quantities (IfcCostSchedule / IfcCostItem / IfcCostValue) ----
        if let Some(proj_sid) = project_sid
            && (!writer.cost_rates.is_empty() || !all_classifiable_products.is_empty() || existing_cost_schedule_sid.is_some())
        {
            let primary_currency: String = writer
                .cost_rates
                .iter()
                .map(|r| r.currency.trim().to_ascii_uppercase())
                .find(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))
                .unwrap_or_else(|| "USD".to_string());

            // Always ensure IfcMonetaryUnit is emitted and registered in IfcUnitAssignment
            let mu_sid = if let Some(&existing_mu) = existing_monetary_unit_by_curr.get(&primary_currency) {
                existing_mu
            } else {
                let sid = alloc();
                extra_lines.push(format!("#{sid}=IFCMONETARYUNIT('{primary_currency}');"));
                existing_monetary_unit_by_curr.insert(primary_currency.clone(), sid);
                sid
            };
            if let Some((ua_sid, ref ua_rhs)) = unit_assignment_row
                && let Some(args) = split_step_top_level_args(ua_rhs)
                && let Some(units_arg) = args.first()
            {
                let mut u_refs = extract_step_refs_quote_comment_aware(units_arg);
                if !u_refs.contains(&mu_sid) {
                    u_refs.push(mu_sid);
                    let u_csv = u_refs.iter().map(|u| format!("#{u}")).collect::<Vec<_>>().join(",");
                    line_replacements.insert(ua_sid, format!("#{ua_sid}=IFCUNITASSIGNMENT(({u_csv}));"));
                }
            }

            // Upgrade any existing IfcCostValue using IFCREAL(finite_number) to IFCMONETARYMEASURE(finite_number)
            for (cv_sid, cv_rhs) in &existing_cost_value_rows {
                if let Some(args) = split_step_top_level_args(cv_rhs)
                    && args.len() == 10
                {
                    let applied = args[2].trim();
                    if applied.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("IFCREAL(")) && applied.ends_with(')') && applied.len() > 9 {
                        let inner = applied[8..applied.len() - 1].trim();
                        if !inner.contains(['(', ')']) && inner.parse::<f64>().is_ok_and(|v| v.is_finite()) {
                            line_replacements.insert(
                                *cv_sid,
                                format!(
                                    "#{cv_sid}=IFCCOSTVALUE({},{},IFCMONETARYMEASURE({inner}),{},{},{},{},{},{},{});",
                                    args[0].trim(),
                                    args[1].trim(),
                                    args[3].trim(),
                                    args[4].trim(),
                                    args[5].trim(),
                                    args[6].trim(),
                                    args[7].trim(),
                                    args[8].trim(),
                                    args[9].trim(),
                                ),
                            );
                        }
                    }
                }
            }

            struct ResolvedCostLine {
                id: u32,
                code: String,
                description: String,
                unit_cost: f64,
                qty_kind: &'static str,
                qty_val: f64,
                product_sids: Vec<u64>,
            }

            let mut cost_lines: Vec<ResolvedCostLine> = Vec::new();
            if !writer.cost_rates.is_empty() {
                for rate in &writer.cost_rates {
                    let mut matched_sids: Vec<u64> = Vec::new();
                    let mut total_qty = 0.0f64;
                    for (&eid, el) in &elem_by_id {
                        if el.category != rate.category {
                            continue;
                        }
                        if let Some(&step_sid) = elem_step_by_rvt_id.get(&eid) {
                            matched_sids.push(step_sid);
                            let dx = ft_to_m((el.bbox.max[0] - el.bbox.min[0]).abs());
                            let dy = ft_to_m((el.bbox.max[1] - el.bbox.min[1]).abs());
                            let dz = ft_to_m((el.bbox.max[2] - el.bbox.min[2]).abs());
                            let q = match rate.unit {
                                revcraft_rvt_writer::QtoUnit::Each => 1.0,
                                revcraft_rvt_writer::QtoUnit::LinearMeter => dx.max(dy).max(dz),
                                revcraft_rvt_writer::QtoUnit::SquareMeter => {
                                    if matches!(el.category, CategoryId::Floor | CategoryId::Roof | CategoryId::Ceiling) {
                                        dx * dy
                                    } else {
                                        dx.max(dy) * dz
                                    }
                                }
                                revcraft_rvt_writer::QtoUnit::CubicMeter => dx * dy * dz,
                                revcraft_rvt_writer::QtoUnit::Kilogram => dx * dy * dz * 2400.0,
                            };
                            if q.is_finite() && q > 0.0 {
                                total_qty += q;
                            }
                        }
                    }
                    matched_sids.sort_unstable();
                    matched_sids.dedup();
                    if matched_sids.is_empty() {
                        continue;
                    }
                    let waste_mult =
                        if rate.waste_factor_pct.is_finite() { 1.0 + rate.waste_factor_pct.clamp(0.0, 100.0) / 100.0 } else { 1.0 };
                    let qty_val = if total_qty.is_finite() && total_qty > 0.0 {
                        (total_qty * waste_mult).max(0.0001)
                    } else {
                        matched_sids.len() as f64
                    };
                    let unit_cost = if rate.unit_cost.is_finite() && rate.unit_cost >= 0.0 { rate.unit_cost } else { 0.0 };
                    let qty_kind = match rate.unit {
                        revcraft_rvt_writer::QtoUnit::Each => "COUNT",
                        revcraft_rvt_writer::QtoUnit::LinearMeter => "LENGTH",
                        revcraft_rvt_writer::QtoUnit::SquareMeter => "AREA",
                        revcraft_rvt_writer::QtoUnit::CubicMeter => "VOLUME",
                        revcraft_rvt_writer::QtoUnit::Kilogram => "WEIGHT",
                    };
                    cost_lines.push(ResolvedCostLine {
                        id: rate.id,
                        code: rate.classification_code.clone(),
                        description: rate.description.clone(),
                        unit_cost,
                        qty_kind,
                        qty_val,
                        product_sids: matched_sids,
                    });
                }
            }

            if cost_lines.is_empty() {
                // Deterministic fallback CSI MasterFormat summary items from present products
                let fallback_specs: [(u32, &str, &str, f64, &str); 4] = [
                    (1, "03 30 00", "Cast-in-Place Concrete Slabs", 240.0, "IFCSLAB"),
                    (2, "04 20 00", "Unit Masonry & Wall Assemblies", 185.0, "IFCWALL"),
                    (3, "05 12 00", "Structural Steel Framing", 1850.0, "IFCCOLUMN"),
                    (4, "08 11 00", "Doors & Frames", 1250.0, "IFCDOOR"),
                ];
                for (fid, code, desc, rate_usd, et_match) in fallback_specs {
                    let mut sids: Vec<u64> =
                        all_classifiable_products.iter().filter(|(_, et)| et == et_match).map(|(sid, _)| *sid).collect();
                    sids.sort_unstable();
                    sids.dedup();
                    if !sids.is_empty() {
                        cost_lines.push(ResolvedCostLine {
                            id: fid,
                            code: code.to_string(),
                            description: desc.to_string(),
                            unit_cost: rate_usd,
                            qty_kind: "COUNT",
                            qty_val: sids.len() as f64,
                            product_sids: sids,
                        });
                    }
                }
            }

            let norm_csi =
                |s: &str| -> String { s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect() };
            let norm_desc = |s: &str| -> String { s.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase() };

            if let Some(cs_sid) = existing_cost_schedule_sid {
                // Enrich existing base IfcCostSchedule in-place without emitting deprecated RelatedObjectsType
                let mut matched_cost_line_indices: BTreeSet<usize> = BTreeSet::new();

                for (cidx, (ci_sid, ci_rhs)) in existing_cost_item_rows.iter().enumerate() {
                    let Some(args) = split_step_top_level_args(ci_rhs) else {
                        continue;
                    };
                    if args.len() != 9 {
                        continue;
                    }
                    let ci_name = unquote_step_str_unescaped(args[2]).unwrap_or_default();
                    let ci_code = unquote_step_str_unescaped(args[5]).unwrap_or_default();
                    let ci_code_n = norm_csi(&ci_code);
                    let ci_name_n = norm_desc(&ci_name);

                    // 1) Exact normalized (code, description) match; 2) Unique unmatched code-only match
                    let matched_idx = cost_lines
                        .iter()
                        .enumerate()
                        .find(|(idx, l)| {
                            !matched_cost_line_indices.contains(idx)
                                && norm_csi(&l.code) == ci_code_n
                                && norm_desc(&l.description) == ci_name_n
                        })
                        .map(|(idx, _)| idx)
                        .or_else(|| {
                            let candidates: Vec<usize> = cost_lines
                                .iter()
                                .enumerate()
                                .filter(|(idx, l)| !matched_cost_line_indices.contains(idx) && norm_csi(&l.code) == ci_code_n)
                                .map(|(idx, _)| idx)
                                .collect();
                            if candidates.len() == 1 { Some(candidates[0]) } else { None }
                        });

                    let (qty_kind, qty_val, product_sids): (&str, f64, Vec<u64>) = if let Some(idx) = matched_idx {
                        matched_cost_line_indices.insert(idx);
                        let l = &cost_lines[idx];
                        (l.qty_kind, l.qty_val, l.product_sids.clone())
                    } else {
                        let name_low = ci_name_n.as_str();
                        let et_guess = if name_low.contains("wall") && !name_low.contains("door") && !name_low.contains("window") {
                            "IFCWALL"
                        } else if name_low.contains("slab") || name_low.contains("floor") {
                            "IFCSLAB"
                        } else if name_low.contains("steel") || name_low.contains("column") || name_low.contains("framing") {
                            "IFCCOLUMN"
                        } else if name_low.contains("door") {
                            "IFCDOOR"
                        } else if name_low.contains("window") {
                            "IFCWINDOW"
                        } else {
                            ""
                        };
                        let mut sids: Vec<u64> = if !et_guess.is_empty() {
                            all_classifiable_products.iter().filter(|(_, et)| et == et_guess).map(|(s, _)| *s).collect()
                        } else {
                            Vec::new()
                        };
                        sids.sort_unstable();
                        sids.dedup();
                        ("COUNT", sids.len() as f64, sids)
                    };

                    if args[8].trim() == "$" && qty_val.is_finite() && qty_val > 0.0 {
                        let qty_sid = alloc();
                        let qty_stmt = match qty_kind {
                            "LENGTH" => format!("#{qty_sid}=IFCQUANTITYLENGTH('Length',$,$,{qty_val:.4},$);"),
                            "AREA" => format!("#{qty_sid}=IFCQUANTITYAREA('Area',$,$,{qty_val:.4},$);"),
                            "VOLUME" => format!("#{qty_sid}=IFCQUANTITYVOLUME('Volume',$,$,{qty_val:.4},$);"),
                            "WEIGHT" => format!("#{qty_sid}=IFCQUANTITYWEIGHT('Weight',$,$,{qty_val:.4},$);"),
                            _ => format!("#{qty_sid}=IFCQUANTITYCOUNT('Count',$,$,{qty_val:.4},$);"),
                        };
                        extra_lines.push(qty_stmt);
                        line_replacements.insert(
                            *ci_sid,
                            format!(
                                "#{ci_sid}=IFCCOSTITEM({},{},{},{},{},{},{},{},(#{qty_sid}));",
                                args[0].trim(),
                                args[1].trim(),
                                args[2].trim(),
                                args[3].trim(),
                                args[4].trim(),
                                args[5].trim(),
                                args[6].trim(),
                                args[7].trim(),
                            ),
                        );
                    }

                    let already_linked = existing_rel_ctrl_by_target.get(ci_sid).is_some_and(|v| !v.is_empty());
                    if !already_linked && !product_sids.is_empty() {
                        let pcsv = product_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let rp_sid = alloc();
                        let ci_hash = (*ci_sid ^ (*ci_sid >> 32)) as u32;
                        let rp_guid = alloc_unique_guid(ci_hash, &format!("revcraft-w10-cost-prod-enrich-{cidx}"));
                        extra_lines
                            .push(format!("#{rp_sid}=IFCRELASSIGNSTOCONTROL('{rp_guid}',$,'CostItemProducts',$,({pcsv}),$,#{ci_sid});"));
                    }
                }

                // Emit new IfcCostItems for any writer.cost_rates not yet represented in the base schedule
                let mut added_cost_item_sids: Vec<u64> = Vec::new();
                for (lidx, line) in cost_lines.iter().enumerate() {
                    if matched_cost_line_indices.contains(&lidx) {
                        continue;
                    }
                    let safe_desc = escape_step_string(&line.description);
                    let safe_code = escape_step_string(&line.code);
                    let cv_sid = alloc();
                    extra_lines.push(format!(
                        "#{cv_sid}=IFCCOSTVALUE('Unit Cost','{safe_desc}',IFCMONETARYMEASURE({:.2}),$,$,$,'Unit Cost',$,$,$);",
                        line.unit_cost
                    ));
                    let qty_arg = if line.qty_val.is_finite() && line.qty_val > 0.0 {
                        let qty_sid = alloc();
                        let qty_stmt = match line.qty_kind {
                            "LENGTH" => format!("#{qty_sid}=IFCQUANTITYLENGTH('Length',$,$,{:.4},$);", line.qty_val),
                            "AREA" => format!("#{qty_sid}=IFCQUANTITYAREA('Area',$,$,{:.4},$);", line.qty_val),
                            "VOLUME" => format!("#{qty_sid}=IFCQUANTITYVOLUME('Volume',$,$,{:.4},$);", line.qty_val),
                            "WEIGHT" => format!("#{qty_sid}=IFCQUANTITYWEIGHT('Weight',$,$,{:.4},$);", line.qty_val),
                            _ => format!("#{qty_sid}=IFCQUANTITYCOUNT('Count',$,$,{:.4},$);", line.qty_val),
                        };
                        extra_lines.push(qty_stmt);
                        format!("(#{qty_sid})")
                    } else {
                        "$".to_string()
                    };
                    let ci_sid = alloc();
                    let ci_guid = alloc_unique_guid(line.id, &format!("revcraft-w10-cost-item-add-{lidx}"));
                    extra_lines.push(format!(
                        "#{ci_sid}=IFCCOSTITEM('{ci_guid}',$,'{safe_desc}','CSI {safe_code}',$,'{safe_code}',.NOTDEFINED.,(#{cv_sid}),{qty_arg});"
                    ));
                    added_cost_item_sids.push(ci_sid);
                    if !line.product_sids.is_empty() {
                        let pcsv = line.product_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let rp_sid = alloc();
                        let rp_guid = alloc_unique_guid(line.id, &format!("revcraft-w10-cost-prod-add-{lidx}"));
                        extra_lines
                            .push(format!("#{rp_sid}=IFCRELASSIGNSTOCONTROL('{rp_guid}',$,'CostItemProducts',$,({pcsv}),$,#{ci_sid});"));
                    }
                }
                if !added_cost_item_sids.is_empty() {
                    let cicsv = added_cost_item_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rc_sid = alloc();
                    let rc_guid = alloc_unique_guid(0, "revcraft-w10-cost-sched-ctrl-add");
                    extra_lines
                        .push(format!("#{rc_sid}=IFCRELASSIGNSTOCONTROL('{rc_guid}',$,'CostScheduleItems',$,({cicsv}),$,#{cs_sid});"));
                }
            } else {
                let cs_sid = alloc();
                let cs_guid = alloc_unique_guid(0, "revcraft-w10-cost-schedule");
                extra_lines.push(format!(
                    "#{cs_sid}=IFCCOSTSCHEDULE('{cs_guid}',$,'RevCraft 5D Bill of Quantities','CSI MasterFormat Priced BoQ',$,'BOQ-01',.PRICEDBILLOFQUANTITIES.,'PLANNED','2026-01-01T00:00:00','2026-01-01T00:00:00');"
                ));
                let decl_sid = alloc();
                let decl_guid = alloc_unique_guid(0, "revcraft-w10-decl-cost-schedule");
                extra_lines.push(format!("#{decl_sid}=IFCRELDECLARES('{decl_guid}',$,'ProjectCostSchedule',$,#{proj_sid},(#{cs_sid}));"));

                let mut cost_item_sids: Vec<u64> = Vec::with_capacity(cost_lines.len());
                for (lidx, line) in cost_lines.iter().enumerate() {
                    let safe_desc = escape_step_string(&line.description);
                    let safe_code = escape_step_string(&line.code);
                    let cv_sid = alloc();
                    extra_lines.push(format!(
                        "#{cv_sid}=IFCCOSTVALUE('Unit Cost','{safe_desc}',IFCMONETARYMEASURE({:.2}),$,$,$,'Unit Cost',$,$,$);",
                        line.unit_cost
                    ));
                    let qty_arg = if line.qty_val.is_finite() && line.qty_val > 0.0 {
                        let qty_sid = alloc();
                        let qty_stmt = match line.qty_kind {
                            "LENGTH" => format!("#{qty_sid}=IFCQUANTITYLENGTH('Length',$,$,{:.4},$);", line.qty_val),
                            "AREA" => format!("#{qty_sid}=IFCQUANTITYAREA('Area',$,$,{:.4},$);", line.qty_val),
                            "VOLUME" => format!("#{qty_sid}=IFCQUANTITYVOLUME('Volume',$,$,{:.4},$);", line.qty_val),
                            "WEIGHT" => format!("#{qty_sid}=IFCQUANTITYWEIGHT('Weight',$,$,{:.4},$);", line.qty_val),
                            _ => format!("#{qty_sid}=IFCQUANTITYCOUNT('Count',$,$,{:.4},$);", line.qty_val),
                        };
                        extra_lines.push(qty_stmt);
                        format!("(#{qty_sid})")
                    } else {
                        "$".to_string()
                    };

                    let ci_sid = alloc();
                    let ci_guid = alloc_unique_guid(line.id, &format!("revcraft-w10-cost-item-{lidx}"));
                    extra_lines.push(format!(
                        "#{ci_sid}=IFCCOSTITEM('{ci_guid}',$,'{safe_desc}','CSI {safe_code}',$,'{safe_code}',.NOTDEFINED.,(#{cv_sid}),{qty_arg});"
                    ));
                    cost_item_sids.push(ci_sid);

                    let pcsv = line.product_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rp_sid = alloc();
                    let rp_guid = alloc_unique_guid(line.id, &format!("revcraft-w10-cost-prod-{lidx}"));
                    extra_lines.push(format!("#{rp_sid}=IFCRELASSIGNSTOCONTROL('{rp_guid}',$,'CostItemProducts',$,({pcsv}),$,#{ci_sid});"));
                }

                if !cost_item_sids.is_empty() {
                    let cicsv = cost_item_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rc_sid = alloc();
                    let rc_guid = alloc_unique_guid(0, "revcraft-w10-cost-sched-ctrl");
                    extra_lines
                        .push(format!("#{rc_sid}=IFCRELASSIGNSTOCONTROL('{rc_guid}',$,'CostScheduleItems',$,({cicsv}),$,#{cs_sid});"));
                }
            }
        }
    }

    // 19. Wave 11: IFC4 BEM Thermal Space Boundaries, COBie 2.4 Assets & Document References,
    //     and Structural Analytical Model (IfcStructuralAnalysisModel).
    {
        // Shared helper to register an SI/derived/monetary unit in IFCUNITASSIGNMENT without overwriting prior updates.
        let append_unit_to_assignment = |unit_sid: u64, line_replacements: &mut BTreeMap<u64, String>| {
            if let Some((ua_sid, ref ua_rhs)) = unit_assignment_row {
                let cur_rhs =
                    line_replacements.get(&ua_sid).and_then(|l| l.split_once('=').map(|(_, r)| r)).unwrap_or(ua_rhs.as_str()).to_string();
                if let Some(args) = split_step_top_level_args(&cur_rhs)
                    && let Some(units_arg) = args.first()
                {
                    let mut u_refs = extract_step_refs_quote_comment_aware(units_arg);
                    if !u_refs.contains(&unit_sid) {
                        u_refs.push(unit_sid);
                        let u_csv = u_refs.iter().map(|u| format!("#{u}")).collect::<Vec<_>>().join(",");
                        line_replacements.insert(ua_sid, format!("#{ua_sid}=IFCUNITASSIGNMENT(({u_csv}));"));
                    }
                }
            }
        };

        // Helper to ensure an IFCSIUNIT exists (by UnitType) and is registered in IFCUNITASSIGNMENT.
        let ensure_si_unit = |unit_type: &str,
                              unit_name: &str,
                              alloc: &mut dyn FnMut() -> u64,
                              extra_lines: &mut Vec<String>,
                              line_replacements: &mut BTreeMap<u64, String>,
                              existing_si_unit_by_type: &mut BTreeMap<String, (u64, String, String)>|
         -> u64 {
            if let Some(&(sid, _, _)) = existing_si_unit_by_type.get(unit_type) {
                return sid;
            }
            let sid = alloc();
            extra_lines.push(format!("#{sid}=IFCSIUNIT(*,{unit_type},$,{unit_name});"));
            existing_si_unit_by_type.insert(unit_type.to_string(), (sid, "$".to_string(), unit_name.to_string()));
            append_unit_to_assignment(sid, line_replacements);
            sid
        };

        // Ensure SI & derived units for Pset_SpaceThermalDesign (Kelvin only when no temperature unit exists,
        // plus Power W, Area m2, and VolumetricFlowRate m3/s).
        if existing_elem_psets.values().any(|s| s.contains("Pset_SpaceThermalDesign")) {
            let has_any_temp_unit = existing_si_unit_by_type.contains_key(".THERMODYNAMICTEMPERATUREUNIT.");
            if !has_any_temp_unit {
                ensure_si_unit(
                    ".THERMODYNAMICTEMPERATUREUNIT.",
                    ".KELVIN.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
            }
            ensure_si_unit(".POWERUNIT.", ".WATT.", &mut alloc, &mut extra_lines, &mut line_replacements, &mut existing_si_unit_by_type);
            ensure_si_unit(
                ".AREAUNIT.",
                ".SQUARE_METRE.",
                &mut alloc,
                &mut extra_lines,
                &mut line_replacements,
                &mut existing_si_unit_by_type,
            );
            if !existing_derived_unit_types.contains(".VOLUMETRICFLOWRATEUNIT.") {
                let vol_sid = ensure_si_unit(
                    ".VOLUMEUNIT.",
                    ".CUBIC_METRE.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
                let time_sid = ensure_si_unit(
                    ".TIMEUNIT.",
                    ".SECOND.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
                let e_vol = alloc();
                let e_time = alloc();
                let du_sid = alloc();
                extra_lines.push(format!("#{e_vol}=IFCDERIVEDUNITELEMENT(#{vol_sid},1);"));
                extra_lines.push(format!("#{e_time}=IFCDERIVEDUNITELEMENT(#{time_sid},-1);"));
                extra_lines.push(format!("#{du_sid}=IFCDERIVEDUNIT((#{e_vol},#{e_time}),.VOLUMETRICFLOWRATEUNIT.,$);"));
                existing_derived_unit_types.insert(".VOLUMETRICFLOWRATEUNIT.".to_string());
                append_unit_to_assignment(du_sid, &mut line_replacements);
            }
        }

        // 19a. 1st-level BEM Space Boundaries (IfcRelSpaceBoundary)
        if !all_space_sids.is_empty() {
            let min_storey_elev_m =
                writer.levels.iter().map(|l| l.elevation_feet * 0.3048).filter(|z| z.is_finite()).fold(f64::INFINITY, f64::min);
            let ground_z_m = if min_storey_elev_m.is_finite() { min_storey_elev_m } else { 0.0 };
            let mut space_storey_by_sid: BTreeMap<u64, u64> = BTreeMap::new();
            for (&parent_sid, children) in &existing_agg_children_by_parent {
                for &child_sid in children {
                    space_storey_by_sid.entry(child_sid).or_insert(parent_sid);
                }
            }
            let norm_bbox = |a: [f64; 3], b: [f64; 3]| -> ([f64; 3], [f64; 3]) {
                ([a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])], [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])])
            };
            let mut energy_bbox_by_num: BTreeMap<&str, ([f64; 3], [f64; 3])> = BTreeMap::new();
            for esp in &writer.energy_spaces {
                if bbox_arr_finite(esp.bbox_min_m, esp.bbox_max_m) {
                    energy_bbox_by_num.insert(esp.number.as_str(), norm_bbox(esp.bbox_min_m, esp.bbox_max_m));
                }
            }
            let mut elem_bbox_m_by_rvt_id: BTreeMap<u32, ([f64; 3], [f64; 3])> = BTreeMap::new();
            for el in &writer.elements {
                let bmin = [el.bbox.min[0] * 0.3048, el.bbox.min[1] * 0.3048, el.bbox.min[2] * 0.3048];
                let bmax = [el.bbox.max[0] * 0.3048, el.bbox.max[1] * 0.3048, el.bbox.max[2] * 0.3048];
                if bbox_arr_finite(bmin, bmax) {
                    elem_bbox_m_by_rvt_id.insert(el.id, norm_bbox(bmin, bmax));
                }
            }
            let bounding_candidates: Vec<(u64, &str)> = all_classifiable_products
                .iter()
                .filter_map(|(sid, et)| {
                    let u = et.as_str();
                    if matches!(u, "IFCWALL" | "IFCWALLSTANDARDCASE" | "IFCCURTAINWALL" | "IFCSLAB" | "IFCROOF" | "IFCWINDOW" | "IFCDOOR") {
                        Some((*sid, u))
                    } else {
                        None
                    }
                })
                .collect();

            for (sp_sid, sp_name, _) in &all_space_sids {
                let sp_storey = space_storey_by_sid.get(sp_sid).copied();
                let sp_bbox = energy_bbox_by_num.get(sp_name.as_str()).copied();
                let mut emitted_for_space = 0usize;
                for &(el_sid, etype) in &bounding_candidates {
                    if emitted_for_space >= 64 {
                        break;
                    }
                    if existing_space_boundaries.contains(&(*sp_sid, el_sid)) {
                        continue;
                    }
                    let rid_opt = rvt_id_by_step_sid.get(&el_sid).copied();
                    let el_bbox = rid_opt.and_then(|rid| elem_bbox_m_by_rvt_id.get(&rid)).copied();
                    let overlaps = if let (Some((smin, smax)), Some((emin, emax))) = (sp_bbox, el_bbox) {
                        let tol = 0.35_f64;
                        smin[0] - tol <= emax[0]
                            && smax[0] + tol >= emin[0]
                            && smin[1] - tol <= emax[1]
                            && smax[1] + tol >= emin[1]
                            && smin[2] - tol <= emax[2]
                            && smax[2] + tol >= emin[2]
                    } else {
                        match (sp_storey, elem_storey_by_sid.get(&el_sid).copied()) {
                            (Some(ss), Some(es)) => ss == es,
                            _ => true,
                        }
                    };
                    if !overlaps {
                        continue;
                    }
                    const INT_WORDS: &[&str] = &["int", "interior", "internal", "partition", "demising"];
                    let int_ext = match etype {
                        "IFCROOF" | "IFCCURTAINWALL" | "IFCWINDOW" => ".EXTERNAL.",
                        "IFCSLAB" => {
                            let is_ground = el_bbox.map(|(emin, _)| emin[2] <= ground_z_m + 0.25).unwrap_or(true);
                            if is_ground { ".EXTERNAL_EARTH." } else { ".INTERNAL." }
                        }
                        "IFCWALL" | "IFCWALLSTANDARDCASE" => {
                            let explicit_ext = rid_opt.and_then(|rid| wall_external_map.get(&rid).copied());
                            let ename = elem_name_by_sid.get(&el_sid).map(|s| s.as_str()).unwrap_or("");
                            if explicit_ext == Some(true) {
                                ".EXTERNAL."
                            } else if has_any_word(ename, INT_WORDS) {
                                ".INTERNAL."
                            } else if let Some(rid) = rid_opt
                                && cat
                                    .element_compound_assignments
                                    .get(&rid)
                                    .and_then(|aid| cat.compound_assemblies.get(aid))
                                    .is_some_and(|asm| has_any_word(&asm.name, INT_WORDS))
                            {
                                ".INTERNAL."
                            } else {
                                ".EXTERNAL."
                            }
                        }
                        _ => {
                            let ename = elem_name_by_sid.get(&el_sid).map(|s| s.as_str()).unwrap_or("");
                            if has_any_word(ename, INT_WORDS) { ".INTERNAL." } else { ".EXTERNAL." }
                        }
                    };
                    let sb_sid = alloc();
                    let sb_guid = alloc_unique_guid(0, &format!("revcraft-w11-space-bnd-s{sp_sid}-e{el_sid}"));
                    extra_lines.push(format!(
                        "#{sb_sid}=IFCRELSPACEBOUNDARY('{sb_guid}',$,'1stLevel',$,#{sp_sid},#{el_sid},$,.PHYSICAL.,{int_ext});"
                    ));
                    existing_space_boundaries.insert((*sp_sid, el_sid));
                    emitted_for_space += 1;
                }
            }
        }

        // 19b. COBie 2.4 Facility Management Assets (IfcAsset) + Type Manufacturer/Warranty Psets
        let mut mep_asset_members: Vec<u64> = Vec::new();
        let mut arch_opening_members: Vec<u64> = Vec::new();
        for (sid, et) in &all_classifiable_products {
            match et.as_str() {
                "IFCAIRTERMINAL"
                | "IFCSANITARYTERMINAL"
                | "IFCLIGHTFIXTURE"
                | "IFCELECTRICDISTRIBUTIONBOARD"
                | "IFCSENSOR"
                | "IFCBOILER"
                | "IFCCHILLER"
                | "IFCPUMP"
                | "IFCFAN"
                | "IFCVALVE"
                | "IFCDAMPER" => mep_asset_members.push(*sid),
                "IFCDOOR" | "IFCWINDOW" => arch_opening_members.push(*sid),
                _ => {}
            }
        }

        let asset_groups: [(&str, &str, &str, f64, &[u64]); 2] = [
            ("MEP Equipment Assets", "AST-MEP-01", "Maintainable MEP Equipment & Terminals", 1250.0, &mep_asset_members),
            ("Architectural Opening Assets", "AST-ARC-01", "Maintainable Doors & Windows", 850.0, &arch_opening_members),
        ];
        for (gidx, (aname, aid, adesc, unit_val, members)) in asset_groups.iter().enumerate() {
            if members.is_empty() || existing_asset_names.contains(&aname.to_ascii_lowercase()) {
                continue;
            }
            // Ensure an IfcMonetaryUnit is registered in IFCUNITASSIGNMENT before emitting IfcCostValue
            if existing_monetary_unit_by_curr.is_empty() {
                let mu_sid = alloc();
                extra_lines.push(format!("#{mu_sid}=IFCMONETARYUNIT('USD');"));
                existing_monetary_unit_by_curr.insert("USD".to_string(), mu_sid);
                append_unit_to_assignment(mu_sid, &mut line_replacements);
            }
            let total_val = (*unit_val * (members.len() as f64)).max(0.0);
            let cv_sid = alloc();
            extra_lines.push(format!(
                "#{cv_sid}=IFCCOSTVALUE('Asset Valuation',$,IFCMONETARYMEASURE({total_val:.2}),$,$,$,'Purchase Value',$,$,$);"
            ));
            let asid = alloc();
            let aguid = alloc_unique_guid(0, &format!("revcraft-w11-asset-{gidx}"));
            extra_lines
                .push(format!("#{asid}=IFCASSET('{aguid}',$,'{aname}','{adesc}',$,'{aid}',#{cv_sid},#{cv_sid},$,$,$,$,'2026-01-01',$);"));
            let rel_sid = alloc();
            let rel_guid = alloc_unique_guid(0, &format!("revcraft-w11-asset-rel-{gidx}"));
            let mcsv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
            extra_lines.push(format!("#{rel_sid}=IFCRELASSIGNSTOGROUP('{rel_guid}',$,'AssetMembers',$,({mcsv}),$,#{asid});"));
            existing_asset_names.insert(aname.to_ascii_lowercase());
        }

        // Attach COBie Pset_ManufacturerTypeInformation & Pset_Warranty directly to maintainable
        // IfcTypeObject.HasPropertySets (args[5]) — IFC4 NoRelatedTypeObject forbids IfcRelDefinesByProperties on types!
        let mut seen_mfg_types: BTreeSet<u64> = BTreeSet::new();
        let mut extra_type_targets: Vec<(usize, u64, String, String)> = Vec::new();
        for (idx, eline) in extra_lines.iter().enumerate() {
            if let Some(rest) = eline.trim().strip_prefix('#')
                && let Some((id_s, rhs)) = rest.split_once('=')
                && let Ok(sid) = id_s.trim().parse::<u64>()
            {
                let et = rhs.split_once('(').map(|(t, _)| t.trim().to_ascii_uppercase()).unwrap_or_default();
                if matches!(
                    et.as_str(),
                    "IFCAIRTERMINALTYPE"
                        | "IFCSANITARYTERMINALTYPE"
                        | "IFCLIGHTFIXTURETYPE"
                        | "IFCELECTRICDISTRIBUTIONBOARDTYPE"
                        | "IFCSENSORTYPE"
                        | "IFCDOORTYPE"
                        | "IFCWINDOWTYPE"
                        | "IFCBOILERTYPE"
                        | "IFCCHILLERTYPE"
                        | "IFCPUMPTYPE"
                        | "IFCFANTYPE"
                        | "IFCVALVETYPE"
                        | "IFCDAMPERTYPE"
                ) {
                    extra_type_targets.push((idx, sid, et, rhs.to_string()));
                }
            }
        }
        let mut all_mfg_targets: Vec<(Option<usize>, u64, String, String)> = Vec::new();
        for (tid, et, rhs) in &maintainable_type_rows {
            if seen_mfg_types.insert(*tid) {
                all_mfg_targets.push((None, *tid, et.clone(), rhs.clone()));
            }
        }
        for (idx, tid, et, rhs) in extra_type_targets {
            if seen_mfg_types.insert(tid) {
                all_mfg_targets.push((Some(idx), tid, et, rhs));
            }
        }
        for (extra_idx, tid, et_name, orig_rhs) in all_mfg_targets {
            let cur_rhs = if extra_idx.is_none() {
                line_replacements.get(&tid).and_then(|l| l.split_once('=').map(|(_, r)| r)).unwrap_or(orig_rhs.as_str()).to_string()
            } else {
                orig_rhs
            };
            let Some(args) = split_step_top_level_args(&cur_rhs) else {
                continue;
            };
            if args.len() < 6 {
                continue;
            }
            let mut pset_refs = extract_step_refs_quote_comment_aware(args[5]);
            let has_mfg =
                pset_refs.iter().any(|r| existing_pset_names_by_sid.get(r).is_some_and(|n| n == "Pset_ManufacturerTypeInformation"));
            let has_war = pset_refs.iter().any(|r| existing_pset_names_by_sid.get(r).is_some_and(|n| n == "Pset_Warranty"));
            let mut added = false;
            if !has_mfg {
                let p_mfg = alloc();
                let p_mref = alloc();
                let p_mlbl = alloc();
                let p_yr = alloc();
                extra_lines.push(format!("#{p_mfg}=IFCPROPERTYSINGLEVALUE('Manufacturer',$,IFCLABEL('RevCraft Certified OEM'),$);"));
                extra_lines.push(format!("#{p_mref}=IFCPROPERTYSINGLEVALUE('ModelReference',$,IFCLABEL('RC-{tid}'),$);"));
                extra_lines
                    .push(format!("#{p_mlbl}=IFCPROPERTYSINGLEVALUE('ModelLabel',$,IFCLABEL('{}'),$);", escape_step_string(&et_name)));
                extra_lines.push(format!("#{p_yr}=IFCPROPERTYSINGLEVALUE('ProductionYear',$,IFCLABEL('2026'),$);"));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, &format!("revcraft-w11-mfg-t{tid}"));
                extra_lines.push(format!(
                    "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_ManufacturerTypeInformation',$,(#{p_mfg},#{p_mref},#{p_mlbl},#{p_yr}));"
                ));
                existing_pset_names_by_sid.insert(psid, "Pset_ManufacturerTypeInformation".to_string());
                pset_refs.push(psid);
                added = true;
            }
            if !has_war {
                let p_wid = alloc();
                let p_ws = alloc();
                let p_wp = alloc();
                let p_wc = alloc();
                extra_lines.push(format!("#{p_wid}=IFCPROPERTYSINGLEVALUE('WarrantyIdentifier',$,IFCIDENTIFIER('WRN-{tid}'),$);"));
                extra_lines.push(format!("#{p_ws}=IFCPROPERTYSINGLEVALUE('WarrantyStartDate',$,IFCDATE('2026-01-01'),$);"));
                extra_lines.push(format!("#{p_wp}=IFCPROPERTYSINGLEVALUE('WarrantyPeriod',$,IFCDURATION('P2Y'),$);"));
                extra_lines.push(format!(
                    "#{p_wc}=IFCPROPERTYSINGLEVALUE('WarrantyContent',$,IFCTEXT('Standard 2-year parts and labor coverage'),$);"
                ));
                let psid = alloc();
                let pguid = alloc_unique_guid(0, &format!("revcraft-w11-war-t{tid}"));
                extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_Warranty',$,(#{p_wid},#{p_ws},#{p_wp},#{p_wc}));"));
                existing_pset_names_by_sid.insert(psid, "Pset_Warranty".to_string());
                pset_refs.push(psid);
                added = true;
            }
            if added {
                let pcsv = pset_refs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                let mut rebuilt_args: Vec<String> = args.iter().map(|a| a.trim().to_string()).collect();
                rebuilt_args[5] = format!("({pcsv})");
                let new_line = format!("#{tid}={et_name}({});", rebuilt_args.join(","));
                if let Some(idx) = extra_idx {
                    extra_lines[idx] = new_line;
                } else {
                    line_replacements.insert(tid, new_line);
                }
            }
        }

        // 19c. External Document References (IfcDocumentInformation + IfcDocumentReference + IfcRelAssociatesDocument)
        if let Some(doc_target_sid) = bldg_sid.or(project_sid) {
            for sheet in &writer.sheets {
                let doc_key = sheet.sheet_number.trim().to_ascii_uppercase();
                if doc_key.is_empty() || existing_doc_ref_ids.contains(&doc_key) {
                    continue;
                }
                let safe_num = escape_step_string(sheet.sheet_number.trim());
                let safe_name = escape_step_string(sheet.sheet_name.trim());
                let safe_tb = escape_step_string(sheet.title_block_name.trim());
                let safe_loc = escape_step_string(&format!("sheets/{}.pdf", sheet.sheet_number.trim()));
                let dinfo = alloc();
                extra_lines.push(format!(
                    "#{dinfo}=IFCDOCUMENTINFORMATION('{safe_num}','{safe_name}','Title Block: {safe_tb}','{safe_loc}','Construction Document','Design','Architectural',$,$,$,$,$,'application/pdf',$,$,.PUBLIC.,.FINAL.);"
                ));
                // IfcDocumentReference.WR1: EXISTS(Name) XOR EXISTS(ReferencedDocument) -> Name MUST be $ when ReferencedDocument is set
                let dref = alloc();
                extra_lines.push(format!("#{dref}=IFCDOCUMENTREFERENCE('{safe_loc}','{safe_num}',$,'{safe_name}',#{dinfo});"));
                let rel_sid = alloc();
                let rel_guid = alloc_unique_guid(sheet.id, "revcraft-w11-sheet-doc");
                extra_lines
                    .push(format!("#{rel_sid}=IFCRELASSOCIATESDOCUMENT('{rel_guid}',$,'SheetDocument',$,(#{doc_target_sid}),#{dref});"));
                existing_doc_ref_ids.insert(doc_key);
            }
            for rev in &writer.revisions {
                let rev_num = rev.revision_number.trim();
                if rev_num.is_empty() {
                    continue;
                }
                let doc_id = format!("REV-{rev_num}");
                let doc_key = doc_id.to_ascii_uppercase();
                if existing_doc_ref_ids.contains(&doc_key) {
                    continue;
                }
                let safe_id = escape_step_string(&doc_id);
                let safe_rev = escape_step_string(rev_num);
                let safe_desc = escape_step_string(rev.description.trim());
                let safe_loc = escape_step_string(&format!("revisions/{doc_id}.pdf"));
                let status_enum = if rev.issued { ".FINAL." } else { ".DRAFT." };
                let dinfo = alloc();
                extra_lines.push(format!(
                    "#{dinfo}=IFCDOCUMENTINFORMATION('{safe_id}','{safe_desc}','Issued {date}','{safe_loc}','Revision Transmittal','Issue','Project','{safe_rev}',$,$,$,$,'application/pdf',$,$,.PUBLIC.,{status_enum});",
                    date = escape_step_string(rev.date.trim())
                ));
                let dref = alloc();
                extra_lines.push(format!("#{dref}=IFCDOCUMENTREFERENCE('{safe_loc}','{safe_id}',$,'{safe_desc}',#{dinfo});"));
                let rel_sid = alloc();
                let rel_guid = alloc_unique_guid(rev.id, "revcraft-w11-rev-doc");
                extra_lines
                    .push(format!("#{rel_sid}=IFCRELASSOCIATESDOCUMENT('{rel_guid}',$,'RevisionDocument',$,(#{doc_target_sid}),#{dref});"));
                existing_doc_ref_ids.insert(doc_key.clone());
                existing_doc_info_sid_by_id.entry(doc_key).or_insert(dinfo);
            }
        }

        // 19d. IFC4 Structural Analytical Model (IfcStructuralAnalysisModel)
        // Stage all emitted lines in `sam_lines` and only commit them to `extra_lines` when
        // `!sam_members.is_empty()` so degenerate/all-filtered models emit zero orphan entities.
        if !has_structural_analysis_model
            && (!writer.analytical_nodes.is_empty() || !writer.analytical_members.is_empty())
            && let (Some(proj_sid), Some(ctx_sid)) = (project_sid, geom_ctx_id)
        {
            let mut sam_lines: Vec<String> = Vec::new();
            let shared_pl = if let Some(pl) = bldg_pl_candidate {
                pl
            } else {
                let pt = alloc();
                let ax = alloc();
                let pl = alloc();
                sam_lines.push(format!("#{pt}=IFCCARTESIANPOINT((0.,0.,0.));"));
                sam_lines.push(format!("#{ax}=IFCAXIS2PLACEMENT3D(#{pt},$,$);"));
                sam_lines.push(format!("#{pl}=IFCLOCALPLACEMENT($,#{ax});"));
                pl
            };

            let mut node_sid_by_id: BTreeMap<u32, u64> = BTreeMap::new();
            let mut node_vp_by_id: BTreeMap<u32, u64> = BTreeMap::new();
            let mut node_pds_by_id: BTreeMap<u32, u64> = BTreeMap::new();
            let mut node_pos_by_id: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
            let mut sam_members: Vec<u64> = Vec::new();

            for node in &writer.analytical_nodes {
                let p = node.position_m;
                if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                    continue;
                }
                let pt = alloc();
                let vp = alloc();
                let topo = alloc();
                let pds = alloc();
                sam_lines.push(format!("#{pt}=IFCCARTESIANPOINT(({:.6},{:.6},{:.6}));", p[0], p[1], p[2]));
                sam_lines.push(format!("#{vp}=IFCVERTEXPOINT(#{pt});"));
                sam_lines.push(format!("#{topo}=IFCTOPOLOGYREPRESENTATION(#{ctx_sid},'Reference','Vertex',(#{vp}));"));
                sam_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{topo}));"));

                let cond_arg = match node.support {
                    revcraft_rvt_writer::BoundarySupportKind::Free => "$".to_string(),
                    revcraft_rvt_writer::BoundarySupportKind::Fixed => {
                        let cid = alloc();
                        sam_lines.push(format!(
                            "#{cid}=IFCBOUNDARYNODECONDITION('Fixed',IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.T.));"
                        ));
                        format!("#{cid}")
                    }
                    revcraft_rvt_writer::BoundarySupportKind::Pinned => {
                        let cid = alloc();
                        sam_lines.push(format!(
                            "#{cid}=IFCBOUNDARYNODECONDITION('Pinned',IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.));"
                        ));
                        format!("#{cid}")
                    }
                    revcraft_rvt_writer::BoundarySupportKind::RollerX => {
                        let cid = alloc();
                        sam_lines.push(format!(
                            "#{cid}=IFCBOUNDARYNODECONDITION('RollerX',IFCBOOLEAN(.F.),IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.));"
                        ));
                        format!("#{cid}")
                    }
                    revcraft_rvt_writer::BoundarySupportKind::RollerY => {
                        let cid = alloc();
                        sam_lines.push(format!(
                            "#{cid}=IFCBOUNDARYNODECONDITION('RollerY',IFCBOOLEAN(.T.),IFCBOOLEAN(.F.),IFCBOOLEAN(.T.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.));"
                        ));
                        format!("#{cid}")
                    }
                    revcraft_rvt_writer::BoundarySupportKind::RollerZ => {
                        let cid = alloc();
                        sam_lines.push(format!(
                            "#{cid}=IFCBOUNDARYNODECONDITION('RollerZ',IFCBOOLEAN(.T.),IFCBOOLEAN(.T.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.));"
                        ));
                        format!("#{cid}")
                    }
                    revcraft_rvt_writer::BoundarySupportKind::Spring => {
                        let k = node.translational_stiffness_kn_per_m.unwrap_or([0.0, 0.0, 0.0]);
                        let fmt_k = |v: f64| -> String {
                            if v.is_finite() && v > 0.0 {
                                format!("IFCLINEARSTIFFNESSMEASURE({:.2})", v * 1000.0)
                            } else {
                                "IFCBOOLEAN(.F.)".to_string()
                            }
                        };
                        let cid = alloc();
                        sam_lines.push(format!(
                            "#{cid}=IFCBOUNDARYNODECONDITION('Spring',{},{},{},IFCBOOLEAN(.F.),IFCBOOLEAN(.F.),IFCBOOLEAN(.F.));",
                            fmt_k(k[0]),
                            fmt_k(k[1]),
                            fmt_k(k[2])
                        ));
                        format!("#{cid}")
                    }
                };

                let nsid = alloc();
                let nguid = alloc_unique_guid(node.id, "revcraft-w11-an-node");
                sam_lines.push(format!(
                    "#{nsid}=IFCSTRUCTURALPOINTCONNECTION('{nguid}',$,'Node-{}',$,$,#{shared_pl},#{pds},{cond_arg},$);",
                    node.id
                ));
                node_sid_by_id.insert(node.id, nsid);
                node_vp_by_id.insert(node.id, vp);
                node_pds_by_id.insert(node.id, pds);
                node_pos_by_id.insert(node.id, p);
                sam_members.push(nsid);
            }

            let mut mem_sid_by_id: BTreeMap<u32, u64> = BTreeMap::new();
            let mut mem_pds_by_id: BTreeMap<u32, u64> = BTreeMap::new();
            for mem in &writer.analytical_members {
                if mem.start_node_id == mem.end_node_id {
                    continue;
                }
                let (Some(&vp0), Some(&vp1), Some(&n0_sid), Some(&n1_sid), Some(&p0), Some(&p1)) = (
                    node_vp_by_id.get(&mem.start_node_id),
                    node_vp_by_id.get(&mem.end_node_id),
                    node_sid_by_id.get(&mem.start_node_id),
                    node_sid_by_id.get(&mem.end_node_id),
                    node_pos_by_id.get(&mem.start_node_id),
                    node_pos_by_id.get(&mem.end_node_id),
                ) else {
                    continue;
                };
                let dx = p1[0] - p0[0];
                let dy = p1[1] - p0[1];
                let dz = p1[2] - p0[2];
                let len = (dx * dx + dy * dy + dz * dz).sqrt();
                if !len.is_finite() || len < 1e-6 {
                    continue;
                }
                let horiz = (dx * dx + dy * dy).sqrt();
                let axis_dir = alloc();
                if horiz < 1e-4 * len {
                    sam_lines.push(format!("#{axis_dir}=IFCDIRECTION((1.,0.,0.));"));
                } else {
                    sam_lines.push(format!("#{axis_dir}=IFCDIRECTION((0.,0.,1.));"));
                }
                let edge = alloc();
                let topo = alloc();
                let pds = alloc();
                sam_lines.push(format!("#{edge}=IFCEDGE(#{vp0},#{vp1});"));
                sam_lines.push(format!("#{topo}=IFCTOPOLOGYREPRESENTATION(#{ctx_sid},'Reference','Edge',(#{edge}));"));
                sam_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{topo}));"));

                let predef = if mem.start_release == revcraft_rvt_writer::EndReleaseKind::Pinned
                    && mem.end_release == revcraft_rvt_writer::EndReleaseKind::Pinned
                {
                    ".PIN_JOINED_MEMBER."
                } else {
                    ".RIGID_JOINED_MEMBER."
                };
                let msid = alloc();
                let mguid = alloc_unique_guid(mem.id, "revcraft-w11-an-mem");
                let safe_sec = escape_step_string(&mem.section_name);
                sam_lines.push(format!(
                    "#{msid}=IFCSTRUCTURALCURVEMEMBER('{mguid}',$,'{safe_sec} (M-{})',$,$,#{shared_pl},#{pds},{predef},#{axis_dir});",
                    mem.id
                ));
                let r0 = alloc();
                let r0g = alloc_unique_guid(mem.id, "revcraft-w11-an-conn0");
                sam_lines.push(format!("#{r0}=IFCRELCONNECTSSTRUCTURALMEMBER('{r0g}',$,'StartConnection',$,#{msid},#{n0_sid},$,$,$,$);"));
                let r1 = alloc();
                let r1g = alloc_unique_guid(mem.id, "revcraft-w11-an-conn1");
                sam_lines.push(format!("#{r1}=IFCRELCONNECTSSTRUCTURALMEMBER('{r1g}',$,'EndConnection',$,#{msid},#{n1_sid},$,$,$,$);"));
                mem_sid_by_id.insert(mem.id, msid);
                mem_pds_by_id.insert(mem.id, pds);
                sam_members.push(msid);
            }

            if !sam_members.is_empty() {
                let mut load_case_sid_by_id: BTreeMap<u32, u64> = BTreeMap::new();
                let mut load_case_sids: Vec<u64> = Vec::new();
                for lc in &writer.load_cases {
                    let (act_type, act_src, sw_arg) = match lc.category {
                        revcraft_rvt_writer::LoadCaseCategory::Dead => (".PERMANENT_G.", ".DEAD_LOAD_G.", "(0.,0.,-1.)"),
                        revcraft_rvt_writer::LoadCaseCategory::Live | revcraft_rvt_writer::LoadCaseCategory::RoofLive => {
                            (".VARIABLE_Q.", ".LIVE_LOAD_Q.", "$")
                        }
                        revcraft_rvt_writer::LoadCaseCategory::Wind => (".VARIABLE_Q.", ".WIND_W.", "$"),
                        revcraft_rvt_writer::LoadCaseCategory::Snow => (".VARIABLE_Q.", ".SNOW_S.", "$"),
                        revcraft_rvt_writer::LoadCaseCategory::Seismic => (".EXTRAORDINARY_A.", ".EARTHQUAKE_E.", "$"),
                        revcraft_rvt_writer::LoadCaseCategory::Temperature => (".VARIABLE_Q.", ".TEMPERATURE_T.", "$"),
                    };
                    let coeff_arg = if lc.load_factor.is_finite() && lc.load_factor >= 0.0 {
                        let clean_c = if lc.load_factor == 0.0 { 0.0 } else { lc.load_factor };
                        format!("{clean_c:.4}")
                    } else {
                        "$".to_string()
                    };
                    let lcsid = alloc();
                    let lcguid = alloc_unique_guid(lc.id, "revcraft-w11-load-case");
                    let safe_name = escape_step_string(&lc.name);
                    sam_lines.push(format!(
                        "#{lcsid}=IFCSTRUCTURALLOADCASE('{lcguid}',$,'{safe_name}',$,$,.LOAD_CASE.,{act_type},{act_src},{coeff_arg},'{safe_name}',{sw_arg});"
                    ));
                    load_case_sid_by_id.insert(lc.id, lcsid);
                    load_case_sids.push(lcsid);
                }

                let mut actions_by_lc_sid: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
                for ld in &writer.structural_loads {
                    let Some(&lc_sid) = load_case_sid_by_id.get(&ld.load_case_id) else {
                        continue;
                    };
                    if !ld.force_kn.iter().all(|v| v.is_finite()) || !ld.moment_knm.iter().all(|v| v.is_finite()) {
                        continue;
                    }
                    // Verified in revcraft-rvt-writer/src/phase12.rs:2630:
                    // - PointLoad: force_kn (kN) -> N (*1000), moment_knm (kN·m) -> N·m (*1000)
                    // - LineLoad:  force_kn is distributed kN/m -> N/m (*1000), moment_knm is kN·m/m -> N·m/m (*1000)
                    let fx = ld.force_kn[0] * 1000.0;
                    let fy = ld.force_kn[1] * 1000.0;
                    let fz = ld.force_kn[2] * 1000.0;
                    let mx = ld.moment_knm[0] * 1000.0;
                    let my = ld.moment_knm[1] * 1000.0;
                    let mz = ld.moment_knm[2] * 1000.0;
                    match ld.kind {
                        revcraft_rvt_writer::StructuralLoadKind::PointLoad => {
                            let (Some(&nsid), Some(&npds)) = (node_sid_by_id.get(&ld.target_id), node_pds_by_id.get(&ld.target_id)) else {
                                continue;
                            };
                            let sf = alloc();
                            sam_lines.push(format!(
                                "#{sf}=IFCSTRUCTURALLOADSINGLEFORCE('PointLoad-{}',{fx:.2},{fy:.2},{fz:.2},{mx:.2},{my:.2},{mz:.2});",
                                ld.id
                            ));
                            let act = alloc();
                            let aguid = alloc_unique_guid(ld.id, "revcraft-w11-pt-act");
                            sam_lines.push(format!(
                                "#{act}=IFCSTRUCTURALPOINTACTION('{aguid}',$,'PointLoad-{}',$,$,#{shared_pl},#{npds},#{sf},.GLOBAL_COORDS.,.F.);",
                                ld.id
                            ));
                            let rel = alloc();
                            let rguid = alloc_unique_guid(ld.id, "revcraft-w11-pt-rel");
                            sam_lines
                                .push(format!("#{rel}=IFCRELCONNECTSSTRUCTURALACTIVITY('{rguid}',$,'PointLoadLink',$,#{nsid},#{act});"));
                            actions_by_lc_sid.entry(lc_sid).or_default().push(act);
                        }
                        revcraft_rvt_writer::StructuralLoadKind::LineLoad => {
                            let (Some(&msid), Some(&mpds)) = (mem_sid_by_id.get(&ld.target_id), mem_pds_by_id.get(&ld.target_id)) else {
                                continue;
                            };
                            let lf = alloc();
                            sam_lines.push(format!(
                                "#{lf}=IFCSTRUCTURALLOADLINEARFORCE('LineLoad-{}',{fx:.2},{fy:.2},{fz:.2},{mx:.2},{my:.2},{mz:.2});",
                                ld.id
                            ));
                            let act = alloc();
                            let aguid = alloc_unique_guid(ld.id, "revcraft-w11-ln-act");
                            sam_lines.push(format!(
                                "#{act}=IFCSTRUCTURALLINEARACTION('{aguid}',$,'LineLoad-{}',$,$,#{shared_pl},#{mpds},#{lf},.GLOBAL_COORDS.,.F.,.TRUE_LENGTH.,.CONST.);",
                                ld.id
                            ));
                            let rel = alloc();
                            let rguid = alloc_unique_guid(ld.id, "revcraft-w11-ln-rel");
                            sam_lines
                                .push(format!("#{rel}=IFCRELCONNECTSSTRUCTURALACTIVITY('{rguid}',$,'LineLoadLink',$,#{msid},#{act});"));
                            actions_by_lc_sid.entry(lc_sid).or_default().push(act);
                        }
                    }
                }
                for (lc_sid, acts) in actions_by_lc_sid {
                    if acts.is_empty() {
                        continue;
                    }
                    let acsv = acts.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rel = alloc();
                    let rguid = alloc_unique_guid(0, &format!("revcraft-w11-lc-grp-{lc_sid}"));
                    sam_lines.push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'LoadCaseActions',$,({acsv}),$,#{lc_sid});"));
                }

                // Register structural SI & derived units (N, N·m, N/m, N·m/m) in IFCUNITASSIGNMENT
                let force_sid = ensure_si_unit(
                    ".FORCEUNIT.",
                    ".NEWTON.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
                let len_sid = ensure_si_unit(
                    ".LENGTHUNIT.",
                    ".METRE.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
                if !existing_derived_unit_types.contains(".TORQUEUNIT.") {
                    let ef = alloc();
                    let el = alloc();
                    let du = alloc();
                    extra_lines.push(format!("#{ef}=IFCDERIVEDUNITELEMENT(#{force_sid},1);"));
                    extra_lines.push(format!("#{el}=IFCDERIVEDUNITELEMENT(#{len_sid},1);"));
                    extra_lines.push(format!("#{du}=IFCDERIVEDUNIT((#{ef},#{el}),.TORQUEUNIT.,$);"));
                    existing_derived_unit_types.insert(".TORQUEUNIT.".to_string());
                    append_unit_to_assignment(du, &mut line_replacements);
                }
                if !existing_derived_unit_types.contains(".LINEARFORCEUNIT.") {
                    let ef = alloc();
                    let el = alloc();
                    let du = alloc();
                    extra_lines.push(format!("#{ef}=IFCDERIVEDUNITELEMENT(#{force_sid},1);"));
                    extra_lines.push(format!("#{el}=IFCDERIVEDUNITELEMENT(#{len_sid},-1);"));
                    extra_lines.push(format!("#{du}=IFCDERIVEDUNIT((#{ef},#{el}),.LINEARFORCEUNIT.,$);"));
                    existing_derived_unit_types.insert(".LINEARFORCEUNIT.".to_string());
                    append_unit_to_assignment(du, &mut line_replacements);
                }
                if !existing_derived_unit_types.contains(".LINEARMOMENTUNIT.") {
                    // N·m/m: 3 elements satisfies IfcDerivedUnit.WR1 (sizeof(elements) > 1)
                    let ef = alloc();
                    let el1 = alloc();
                    let el2 = alloc();
                    let du = alloc();
                    extra_lines.push(format!("#{ef}=IFCDERIVEDUNITELEMENT(#{force_sid},1);"));
                    extra_lines.push(format!("#{el1}=IFCDERIVEDUNITELEMENT(#{len_sid},1);"));
                    extra_lines.push(format!("#{el2}=IFCDERIVEDUNITELEMENT(#{len_sid},-1);"));
                    extra_lines.push(format!("#{du}=IFCDERIVEDUNIT((#{ef},#{el1},#{el2}),.LINEARMOMENTUNIT.,$);"));
                    existing_derived_unit_types.insert(".LINEARMOMENTUNIT.".to_string());
                    append_unit_to_assignment(du, &mut line_replacements);
                }

                let loaded_by_arg = if load_case_sids.is_empty() {
                    "$".to_string()
                } else {
                    format!("({})", load_case_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(","))
                };
                let sam_sid = alloc();
                let sam_guid = alloc_unique_guid(0, "revcraft-w11-sam");
                sam_lines.push(format!(
                    "#{sam_sid}=IFCSTRUCTURALANALYSISMODEL('{sam_guid}',$,'RevCraft Structural Analytical Model',$,$,.LOADING_3D.,$,{loaded_by_arg},$,#{shared_pl});"
                ));
                let mcsv = sam_members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                let grp_sid = alloc();
                let grp_guid = alloc_unique_guid(0, "revcraft-w11-sam-members");
                sam_lines.push(format!("#{grp_sid}=IFCRELASSIGNSTOGROUP('{grp_guid}',$,'StructuralMembers',$,({mcsv}),$,#{sam_sid});"));
                let decl_sid = alloc();
                let decl_guid = alloc_unique_guid(0, "revcraft-w11-sam-decl");
                sam_lines
                    .push(format!("#{decl_sid}=IFCRELDECLARES('{decl_guid}',$,'StructuralModelDeclaration',$,#{proj_sid},(#{sam_sid}));"));
                extra_lines.extend(sam_lines);
            }
        }

        // 20. Wave 12: IFC4 Reinforcing Bars, Structural Steel Connections/Assemblies/Model Groups,
        //     and True 3D TIN Toposurface Tessellation + Site Quantities.
        {
            // Map IFC4 IfcSIPrefix enum to decimal multiplier so emitted mass/force values
            // always match any pre-existing IFCSIUNIT prefix (e.g. .GRAM. vs .KILO. .GRAM., .KILO. .NEWTON.).
            let si_prefix_factor = |prefix: &str| -> f64 {
                match prefix.trim().to_ascii_uppercase().as_str() {
                    ".EXA." => 1e18,
                    ".PETA." => 1e15,
                    ".TERA." => 1e12,
                    ".GIGA." => 1e9,
                    ".MEGA." => 1e6,
                    ".KILO." => 1e3,
                    ".HECTO." => 1e2,
                    ".DECA." => 1e1,
                    ".DECI." => 1e-1,
                    ".CENTI." => 1e-2,
                    ".MILLI." => 1e-3,
                    ".MICRO." => 1e-6,
                    ".NANO." => 1e-9,
                    _ => 1.0,
                }
            };
            let mass_scale_from_kg = match existing_si_unit_by_type.get(".MASSUNIT.") {
                Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".GRAM.") => 1000.0 / si_prefix_factor(pre),
                _ => 1.0,
            };
            let force_scale_from_n = match existing_si_unit_by_type.get(".FORCEUNIT.") {
                Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".NEWTON.") => 1.0 / si_prefix_factor(pre),
                _ => 1.0,
            };

            // Helper to ensure an SI unit with optional prefix (e.g. .KILO. .GRAM. for MASSUNIT) is registered.
            let ensure_si_unit_prefixed = |unit_type: &str,
                                           prefix: &str,
                                           unit_name: &str,
                                           alloc: &mut dyn FnMut() -> u64,
                                           extra_lines: &mut Vec<String>,
                                           line_replacements: &mut BTreeMap<u64, String>,
                                           existing_si_unit_by_type: &mut BTreeMap<String, (u64, String, String)>|
             -> u64 {
                if let Some(&(sid, _, _)) = existing_si_unit_by_type.get(unit_type) {
                    return sid;
                }
                let sid = alloc();
                extra_lines.push(format!("#{sid}=IFCSIUNIT(*,{unit_type},{prefix},{unit_name});"));
                existing_si_unit_by_type.insert(unit_type.to_string(), (sid, prefix.to_string(), unit_name.to_string()));
                append_unit_to_assignment(sid, line_replacements);
                sid
            };

            let mut need_mass_unit = false;
            let mut need_force_unit = false;

            // 20a. Reinforcing Bar Engineering Enrichment (IfcReinforcingBar + Qto_ReinforcingElementBaseQuantities
            //      + Pset_ReinforcingBarPitchOfSteel + IfcRelConnectsElements to concrete host)
            let bar_type_by_id: BTreeMap<u32, &revcraft_rvt_writer::RebarBarTypeSpec> =
                writer.rebar_bar_types.iter().map(|bt| (bt.id, bt)).collect();
            for rb in &writer.rebars {
                let Some(&rb_sid) = elem_step_by_rvt_id.get(&rb.id) else {
                    continue;
                };
                let bar_type = bar_type_by_id.get(&rb.bar_type_id).copied();
                let diam_mm = bar_type.map(|bt| bt.bar_diameter_mm).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(16.0);
                let d_m = (diam_mm / 1000.0).clamp(0.004, 0.100);
                let area_m2 = std::f64::consts::PI * (d_m * 0.5) * (d_m * 0.5);
                let bend_d_m = bar_type
                    .map(|bt| bt.standard_bend_diameter_mm / 1000.0)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(d_m * 6.0)
                    .clamp(d_m * 2.0, d_m * 20.0);
                let grade_str = bar_type.map(|bt| bt.grade.trim()).filter(|s| !s.is_empty()).unwrap_or("ASTM A615 Gr 60");

                // Compute single-bar length from finite centerline polyline + start/end hook extensions
                let mut bar_len_m = 0.0_f64;
                for w in rb.centerline_pts_m.windows(2) {
                    let (a, b) = (w[0], w[1]);
                    if a.iter().all(|v| v.is_finite()) && b.iter().all(|v| v.is_finite()) {
                        let seg = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
                        if seg.is_finite() {
                            bar_len_m += seg;
                        }
                    }
                }
                if let Some(h) = rb.start_hook
                    && h.extension_mm.is_finite()
                    && h.extension_mm > 0.0
                {
                    bar_len_m += h.extension_mm / 1000.0;
                }
                if let Some(h) = rb.end_hook
                    && h.extension_mm.is_finite()
                    && h.extension_mm > 0.0
                {
                    bar_len_m += h.extension_mm / 1000.0;
                }
                let safe_bar_len_m = if bar_len_m.is_finite() && bar_len_m > 0.0 { bar_len_m.max(0.001) } else { 1.0 };

                let safe_arr_m = if rb.array_length_m.is_finite() && rb.array_length_m > 0.0 { rb.array_length_m } else { 0.0 };
                let (bar_count, bar_spacing_m): (u32, f64) = match rb.layout {
                    revcraft_rvt_writer::RebarLayoutRule::Single => (1, 0.0),
                    revcraft_rvt_writer::RebarLayoutRule::FixedNumber { count } => {
                        let c = count.clamp(1, 10_000);
                        let sp = if c > 1 && safe_arr_m > 0.0 { safe_arr_m / ((c - 1) as f64) } else { 0.0 };
                        (c, sp)
                    }
                    revcraft_rvt_writer::RebarLayoutRule::MaximumSpacing { spacing_mm } => {
                        let sp_m = if spacing_mm.is_finite() && spacing_mm > 0.0 { (spacing_mm / 1000.0).max(0.005) } else { 0.20 };
                        let c = if safe_arr_m > 0.0 { ((safe_arr_m / sp_m).ceil().clamp(0.0, 9_999.0) as u32) + 1 } else { 1 };
                        (c, sp_m)
                    }
                    revcraft_rvt_writer::RebarLayoutRule::NumberWithSpacing { count, spacing_mm } => {
                        let c = count.clamp(1, 10_000);
                        let sp_m = if spacing_mm.is_finite() && spacing_mm > 0.0 { spacing_mm / 1000.0 } else { 0.0 };
                        (c, sp_m)
                    }
                };

                // Populate missing engineering fields on IFCREINFORCINGBAR row (only when '$' so double enrichment is byte-identical)
                if let Some((orig_rhs, _)) = raw_typed_occ_rhs_by_sid.get(&rb_sid) {
                    let cur_rhs = line_replacements
                        .get(&rb_sid)
                        .and_then(|l| l.split_once('=').map(|(_, r)| r))
                        .unwrap_or(orig_rhs.as_str())
                        .to_string();
                    if let Some(args) = split_step_top_level_args(&cur_rhs)
                        && args.len() == 14
                    {
                        let mut rebuilt: Vec<String> = args.iter().map(|a| a.trim().to_string()).collect();
                        let mut changed = false;
                        if rebuilt[8] == "$" {
                            rebuilt[8] = format!("'{}'", escape_step_string(grade_str));
                            changed = true;
                        }
                        if rebuilt[9] == "$" {
                            rebuilt[9] = format!("{d_m:.4}");
                            changed = true;
                        }
                        if rebuilt[10] == "$" {
                            rebuilt[10] = format!("{area_m2:.8}");
                            changed = true;
                        }
                        if rebuilt[11] == "$" {
                            rebuilt[11] = format!("{safe_bar_len_m:.4}");
                            changed = true;
                        }
                        if rebuilt[13] == "$" {
                            rebuilt[13] = ".TEXTURED.".to_string();
                            changed = true;
                        }
                        if changed {
                            line_replacements.insert(rb_sid, format!("#{rb_sid}=IFCREINFORCINGBAR({});", rebuilt.join(",")));
                        }
                    }
                }

                // Qto_ReinforcingElementBaseQuantities (Length in m, Weight in project mass unit at 7850 kg/m^3)
                if !existing_elem_qtos.get(&rb_sid).is_some_and(|s| s.contains("Qto_ReinforcingElementBaseQuantities")) {
                    let total_len_raw = safe_bar_len_m * (bar_count as f64);
                    let total_len_m = if total_len_raw.is_finite() { total_len_raw.max(0.0) } else { 0.0 };
                    let weight_raw = total_len_m * area_m2 * 7850.0 * mass_scale_from_kg;
                    let weight_val = if weight_raw.is_finite() { weight_raw.max(0.0) } else { 0.0 };
                    let ql = alloc();
                    let qw = alloc();
                    let qsid = alloc();
                    let qguid = alloc_unique_guid(rb.id, "revcraft-w12-rebar-qto");
                    extra_lines.push(format!("#{ql}=IFCQUANTITYLENGTH('Length',$,$,{total_len_m:.4},$);"));
                    extra_lines.push(format!("#{qw}=IFCQUANTITYWEIGHT('Weight',$,$,{weight_val:.4},$);"));
                    extra_lines
                        .push(format!("#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_ReinforcingElementBaseQuantities',$,$,(#{ql},#{qw}));"));
                    let rel = alloc();
                    let rguid = alloc_unique_guid(rb.id, "revcraft-w12-rebar-relqto");
                    extra_lines.push(format!("#{rel}=IFCRELDEFINESBYPROPERTIES('{rguid}',$,$,$,(#{rb_sid}),#{qsid});"));
                    existing_elem_qtos.entry(rb_sid).or_default().insert("Qto_ReinforcingElementBaseQuantities".to_string());
                    need_mass_unit = true;
                }

                // Pset_ReinforcingBarPitchOfSteel
                if !existing_elem_psets.get(&rb_sid).is_some_and(|s| s.contains("Pset_ReinforcingBarPitchOfSteel")) {
                    let cover_m = if rb.cover_mm.is_finite() && rb.cover_mm >= 0.0 { rb.cover_mm / 1000.0 } else { 0.04 };
                    let mut props: Vec<u64> = Vec::new();
                    let p_cnt = alloc();
                    extra_lines.push(format!("#{p_cnt}=IFCPROPERTYSINGLEVALUE('BarCount',$,IFCCOUNTMEASURE({bar_count}),$);"));
                    props.push(p_cnt);
                    if bar_spacing_m.is_finite() && bar_spacing_m >= 0.0001 {
                        let p_sp = alloc();
                        extra_lines.push(format!(
                            "#{p_sp}=IFCPROPERTYSINGLEVALUE('BarSpacing',$,IFCPOSITIVELENGTHMEASURE({bar_spacing_m:.4}),$);"
                        ));
                        props.push(p_sp);
                    }
                    let p_cov = alloc();
                    extra_lines.push(format!("#{p_cov}=IFCPROPERTYSINGLEVALUE('ConcreteCover',$,IFCLENGTHMEASURE({cover_m:.4}),$);"));
                    props.push(p_cov);
                    let p_bd = alloc();
                    extra_lines
                        .push(format!("#{p_bd}=IFCPROPERTYSINGLEVALUE('BendDiameter',$,IFCPOSITIVELENGTHMEASURE({bend_d_m:.4}),$);"));
                    props.push(p_bd);
                    let p_gr = alloc();
                    extra_lines
                        .push(format!("#{p_gr}=IFCPROPERTYSINGLEVALUE('SteelGrade',$,IFCLABEL('{}'),$);", escape_step_string(grade_str)));
                    props.push(p_gr);
                    let pcsv = props.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let psid = alloc();
                    let pguid = alloc_unique_guid(rb.id, "revcraft-w12-rebar-pset");
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_ReinforcingBarPitchOfSteel',$,({pcsv}));"));
                    let rel = alloc();
                    let rguid = alloc_unique_guid(rb.id, "revcraft-w12-rebar-relpset");
                    extra_lines.push(format!("#{rel}=IFCRELDEFINESBYPROPERTIES('{rguid}',$,$,$,(#{rb_sid}),#{psid});"));
                    existing_elem_psets.entry(rb_sid).or_default().insert("Pset_ReinforcingBarPitchOfSteel".to_string());
                }

                // Link rebar to its concrete host element via IfcRelConnectsElements
                if let Some(&host_sid) = elem_step_by_rvt_id.get(&rb.host_element_id)
                    && host_sid != rb_sid
                    && !existing_rel_connects_elements.contains(&(host_sid, rb_sid))
                {
                    let rel = alloc();
                    let rguid = alloc_unique_guid(rb.id, "revcraft-w12-rebar-host");
                    extra_lines.push(format!("#{rel}=IFCRELCONNECTSELEMENTS('{rguid}',$,'RebarHost',$,$,#{host_sid},#{rb_sid});"));
                    existing_rel_connects_elements.insert((host_sid, rb_sid));
                    existing_rel_connects_elements.insert((rb_sid, host_sid));
                }
            }

            // 20b. Structural Steel Connections (IfcMechanicalFastener + Pset_MechanicalFastenerBolt + IfcRelConnectsElements),
            //      Prefabrication Assemblies (Pset_ElementAssemblyCommon), and Model Groups (IfcGroup + IfcRelAssignsToGroup)
            for sc in &writer.structural_connections {
                let Some(&sc_sid) = elem_step_by_rvt_id.get(&sc.id) else {
                    continue;
                };
                let bolt_d_m = if sc.bolt_diameter_mm.is_finite() && sc.bolt_diameter_mm > 0.0 {
                    (sc.bolt_diameter_mm / 1000.0).clamp(0.006, 0.064)
                } else {
                    0.020
                };
                let plate_t_m = if sc.plate_thickness_mm.is_finite() && sc.plate_thickness_mm > 0.0 {
                    (sc.plate_thickness_mm / 1000.0).clamp(0.003, 0.150)
                } else {
                    0.012
                };
                let weld_m =
                    if sc.weld_size_mm.is_finite() && sc.weld_size_mm >= 0.0 { (sc.weld_size_mm / 1000.0).clamp(0.0, 0.050) } else { 0.0 };
                let nom_len_m = (2.0 * plate_t_m + 0.04).clamp(0.02, 0.50);

                // Populate NominalDiameter (args[8]) and NominalLength (args[9]) on IFCMECHANICALFASTENER when '$'
                if let Some((orig_rhs, _)) = raw_typed_occ_rhs_by_sid.get(&sc_sid) {
                    let cur_rhs = line_replacements
                        .get(&sc_sid)
                        .and_then(|l| l.split_once('=').map(|(_, r)| r))
                        .unwrap_or(orig_rhs.as_str())
                        .to_string();
                    if let Some(args) = split_step_top_level_args(&cur_rhs)
                        && args.len() == 11
                    {
                        let mut rebuilt: Vec<String> = args.iter().map(|a| a.trim().to_string()).collect();
                        let mut changed = false;
                        if rebuilt[8] == "$" {
                            rebuilt[8] = format!("{bolt_d_m:.4}");
                            changed = true;
                        }
                        if rebuilt[9] == "$" {
                            rebuilt[9] = format!("{nom_len_m:.4}");
                            changed = true;
                        }
                        if changed {
                            line_replacements.insert(sc_sid, format!("#{sc_sid}=IFCMECHANICALFASTENER({});", rebuilt.join(",")));
                        }
                    }
                }

                if !existing_elem_psets.get(&sc_sid).is_some_and(|s| s.contains("Pset_MechanicalFastenerBolt")) {
                    let grade_lbl = match sc.bolt_grade {
                        revcraft_rvt_writer::BoltGrade::A325 => "A325",
                        revcraft_rvt_writer::BoltGrade::A490 => "A490",
                        revcraft_rvt_writer::BoltGrade::Iso8_8 => "ISO 8.8",
                        revcraft_rvt_writer::BoltGrade::Iso10_9 => "ISO 10.9",
                    };
                    let shear_val = if sc.design_shear_kn.is_finite() && sc.design_shear_kn >= 0.0 {
                        let v = sc.design_shear_kn * 1000.0 * force_scale_from_n;
                        if v.is_finite() { v } else { 0.0 }
                    } else {
                        0.0
                    };
                    let tens_val = if sc.design_tension_kn.is_finite() && sc.design_tension_kn >= 0.0 {
                        let v = sc.design_tension_kn * 1000.0 * force_scale_from_n;
                        if v.is_finite() { v } else { 0.0 }
                    } else {
                        0.0
                    };
                    let p_d = alloc();
                    let p_g = alloc();
                    let p_c = alloc();
                    let p_k = alloc();
                    let p_pt = alloc();
                    let p_w = alloc();
                    let p_sh = alloc();
                    let p_tn = alloc();
                    extra_lines
                        .push(format!("#{p_d}=IFCPROPERTYSINGLEVALUE('NominalDiameter',$,IFCPOSITIVELENGTHMEASURE({bolt_d_m:.4}),$);"));
                    extra_lines.push(format!("#{p_g}=IFCPROPERTYSINGLEVALUE('BoltGrade',$,IFCLABEL('{grade_lbl}'),$);"));
                    extra_lines.push(format!("#{p_c}=IFCPROPERTYSINGLEVALUE('BoltCount',$,IFCCOUNTMEASURE({}),$);", sc.bolt_count.max(1)));
                    extra_lines.push(format!(
                        "#{p_k}=IFCPROPERTYSINGLEVALUE('ConnectionKind',$,IFCLABEL('{}'),$);",
                        escape_step_string(sc.kind.label())
                    ));
                    extra_lines
                        .push(format!("#{p_pt}=IFCPROPERTYSINGLEVALUE('PlateThickness',$,IFCPOSITIVELENGTHMEASURE({plate_t_m:.4}),$);"));
                    extra_lines.push(format!("#{p_w}=IFCPROPERTYSINGLEVALUE('WeldSize',$,IFCLENGTHMEASURE({weld_m:.4}),$);"));
                    extra_lines.push(format!("#{p_sh}=IFCPROPERTYSINGLEVALUE('DesignShear',$,IFCFORCEMEASURE({shear_val:.2}),$);"));
                    extra_lines.push(format!("#{p_tn}=IFCPROPERTYSINGLEVALUE('DesignTension',$,IFCFORCEMEASURE({tens_val:.2}),$);"));
                    let psid = alloc();
                    let pguid = alloc_unique_guid(sc.id, "revcraft-w12-conn-bolt");
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_MechanicalFastenerBolt',$,(#{p_d},#{p_g},#{p_c},#{p_k},#{p_pt},#{p_w},#{p_sh},#{p_tn}));"
                    ));
                    let rel = alloc();
                    let rguid = alloc_unique_guid(sc.id, "revcraft-w12-conn-relbolt");
                    extra_lines.push(format!("#{rel}=IFCRELDEFINESBYPROPERTIES('{rguid}',$,$,$,(#{sc_sid}),#{psid});"));
                    existing_elem_psets.entry(sc_sid).or_default().insert("Pset_MechanicalFastenerBolt".to_string());
                    need_force_unit = true;
                }

                // Connect primary and secondary structural members via IfcRelConnectsElements (undirected dedup)
                if let Some(sec_id) = sc.secondary_member_id
                    && let (Some(&p_sid), Some(&s_sid)) = (elem_step_by_rvt_id.get(&sc.primary_member_id), elem_step_by_rvt_id.get(&sec_id))
                    && p_sid != s_sid
                    && !existing_rel_connects_elements.contains(&(p_sid, s_sid))
                {
                    let rel = alloc();
                    let rguid = alloc_unique_guid(sc.id, "revcraft-w12-conn-members");
                    let safe_cname = escape_step_string(&sc.name);
                    extra_lines.push(format!("#{rel}=IFCRELCONNECTSELEMENTS('{rguid}',$,'{safe_cname}',$,$,#{p_sid},#{s_sid});"));
                    existing_rel_connects_elements.insert((p_sid, s_sid));
                    existing_rel_connects_elements.insert((s_sid, p_sid));
                }
            }

            // Prefabrication Assemblies: Pset_ElementAssemblyCommon
            for asm in &writer.assemblies {
                let asm_sid_opt = elem_step_by_rvt_id
                    .get(&asm.id)
                    .copied()
                    .or_else(|| assembly_sid_by_code_uc.get(&asm.assembly_code.trim().to_ascii_uppercase()).copied())
                    .or_else(|| assembly_sid_by_name_lc.get(&asm.name.trim().to_ascii_lowercase()).copied());
                let Some(asm_sid) = asm_sid_opt else {
                    continue;
                };
                if !existing_elem_psets.get(&asm_sid).is_some_and(|s| s.contains("Pset_ElementAssemblyCommon")) {
                    let mass_val = if asm.estimated_mass_kg.is_finite() && asm.estimated_mass_kg >= 0.0 {
                        let v = asm.estimated_mass_kg * mass_scale_from_kg;
                        if v.is_finite() { v } else { 0.0 }
                    } else {
                        0.0
                    };
                    let asm_ref =
                        if asm.assembly_code.trim().is_empty() { format!("ASM-{}", asm.id) } else { asm.assembly_code.trim().to_string() };
                    let p_ref = alloc();
                    let p_mass = alloc();
                    let p_cnt = alloc();
                    extra_lines.push(format!(
                        "#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{}'),$);",
                        escape_step_string(&asm_ref)
                    ));
                    extra_lines.push(format!("#{p_mass}=IFCPROPERTYSINGLEVALUE('TotalWeight',$,IFCMASSMEASURE({mass_val:.2}),$);"));
                    extra_lines
                        .push(format!("#{p_cnt}=IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCCOUNTMEASURE({}),$);", asm.member_ids.len()));
                    let psid = alloc();
                    let pguid = alloc_unique_guid(asm.id, "revcraft-w12-asm-common");
                    extra_lines
                        .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_ElementAssemblyCommon',$,(#{p_ref},#{p_mass},#{p_cnt}));"));
                    let rel = alloc();
                    let rguid = alloc_unique_guid(asm.id, "revcraft-w12-asm-relcommon");
                    extra_lines.push(format!("#{rel}=IFCRELDEFINESBYPROPERTIES('{rguid}',$,$,$,(#{asm_sid}),#{psid});"));
                    existing_elem_psets.entry(asm_sid).or_default().insert("Pset_ElementAssemblyCommon".to_string());
                    need_mass_unit = true;
                }
            }

            // Model Groups (ModelGroupInstanceSpec + ModelGroupTypeSpec -> IfcGroup + IfcRelAssignsToGroup)
            let group_type_by_id: BTreeMap<u32, &revcraft_rvt_writer::ModelGroupTypeSpec> =
                writer.model_group_types.iter().map(|gt| (gt.id, gt)).collect();
            for mgi in &writer.model_group_instances {
                let Some(gt) = group_type_by_id.get(&mgi.group_type_id).copied() else {
                    continue;
                };
                let base_gname = gt.name.trim();
                let gname =
                    if base_gname.is_empty() { format!("Model Group (#{})", mgi.id) } else { format!("{base_gname} (#{})", mgi.id) };
                let gkey = gname.to_ascii_lowercase();
                if existing_group_names_lc.contains(&gkey) {
                    continue;
                }
                let mut member_sids: Vec<u64> = Vec::new();
                for &mid in &gt.member_ids {
                    if let Some(&msid) = elem_step_by_rvt_id.get(&mid)
                        && !member_sids.contains(&msid)
                    {
                        member_sids.push(msid);
                    }
                }
                if member_sids.is_empty() {
                    continue;
                }
                let gsid = alloc();
                let gguid = alloc_unique_guid(mgi.id, "revcraft-w12-model-grp");
                let safe_gname = escape_step_string(&gname);
                extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','RevCraft Model Group','ModelGroup');"));
                existing_group_names_lc.insert(gkey);
                let rel = alloc();
                let rguid = alloc_unique_guid(mgi.id, "revcraft-w12-model-grp-rel");
                let mcsv = member_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                extra_lines.push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'ModelGroupMembers',$,({mcsv}),$,#{gsid});"));
            }

            // 20c. True 3D TIN Toposurface Tessellation (IfcTriangulatedFaceSet) + Site Quantities & Pset_SiteCommon
            //      Uses a confirmed world-origin identity IFCLOCALPLACEMENT (lazily allocated only when upgrading
            //      a non-tessellated toposurface so pass1 == pass2 with zero orphan placements, and never shifted
            //      by a non-origin building placement).
            let mut total_tin_area_m2 = 0.0_f64;
            let mut total_tin_perim_m = 0.0_f64;
            let mut world_identity_pl_sid = existing_world_identity_pl_sid;

            for topo in &writer.toposurfaces {
                let Ok(tris) = topo.compute_triangles() else {
                    continue;
                };
                if tris.is_empty() || topo.points_m.iter().any(|p| !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite()) {
                    continue;
                }
                let npts = topo.points_m.len();
                let mut valid_tris: Vec<[u32; 3]> = Vec::with_capacity(tris.len());
                let mut edge_counts: BTreeMap<(u32, u32), u32> = BTreeMap::new();
                for &[i0, i1, i2] in &tris {
                    if i0 == i1 || i1 == i2 || i0 == i2 || (i0 as usize) >= npts || (i1 as usize) >= npts || (i2 as usize) >= npts {
                        continue;
                    }
                    let (a, b, c) = (topo.points_m[i0 as usize], topo.points_m[i1 as usize], topo.points_m[i2 as usize]);
                    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                    let cx = ab[1] * ac[2] - ab[2] * ac[1];
                    let cy = ab[2] * ac[0] - ab[0] * ac[2];
                    let cz = ab[0] * ac[1] - ab[1] * ac[0];
                    let tri_area = 0.5 * (cx * cx + cy * cy + cz * cz).sqrt();
                    if !tri_area.is_finite() || tri_area <= 1e-12 {
                        continue;
                    }
                    total_tin_area_m2 += tri_area;
                    valid_tris.push([i0, i1, i2]);
                    for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
                        let key = if u < v { (u, v) } else { (v, u) };
                        *edge_counts.entry(key).or_insert(0) += 1;
                    }
                }
                if valid_tris.is_empty() {
                    continue;
                }
                for ((u, v), cnt) in edge_counts {
                    if cnt == 1 {
                        let (a, b) = (topo.points_m[u as usize], topo.points_m[v as usize]);
                        let elen = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
                        if elen.is_finite() {
                            total_tin_perim_m += elen;
                        }
                    }
                }

                // Upgrade IFCGEOGRAPHICELEMENT bbox representation to true 3D IfcTriangulatedFaceSet
                if let (Some(&geo_sid), Some(ctx_sid)) = (elem_step_by_rvt_id.get(&topo.id), geom_ctx_id)
                    && let Some((orig_rhs, _)) = raw_typed_occ_rhs_by_sid.get(&geo_sid)
                {
                    let cur_rhs = line_replacements
                        .get(&geo_sid)
                        .and_then(|l| l.split_once('=').map(|(_, r)| r))
                        .unwrap_or(orig_rhs.as_str())
                        .to_string();
                    if let Some(args) = split_step_top_level_args(&cur_rhs)
                        && args.len() == 9
                    {
                        let old_pds_opt = parse_single_step_ref(args[6]);
                        let already_tess = old_pds_opt.is_some_and(|pid| {
                            pds_rep_refs.get(&pid).is_some_and(|reps| reps.iter().any(|r| existing_tess_shape_rep_sids.contains(r)))
                        });
                        if !already_tess {
                            let wpl = match world_identity_pl_sid {
                                Some(pl) => pl,
                                None => {
                                    let pt = alloc();
                                    let ax = alloc();
                                    let pl = alloc();
                                    extra_lines.push(format!("#{pt}=IFCCARTESIANPOINT((0.,0.,0.));"));
                                    extra_lines.push(format!("#{ax}=IFCAXIS2PLACEMENT3D(#{pt},$,$);"));
                                    extra_lines.push(format!("#{pl}=IFCLOCALPLACEMENT($,#{ax});"));
                                    world_identity_pl_sid = Some(pl);
                                    pl
                                }
                            };
                            let coords_csv = topo
                                .points_m
                                .iter()
                                .map(|p| format!("({:.4},{:.4},{:.4})", p[0], p[1], p[2]))
                                .collect::<Vec<_>>()
                                .join(",");
                            let faces_csv = valid_tris
                                .iter()
                                .map(|t| format!("({},{},{})", t[0] + 1, t[1] + 1, t[2] + 1))
                                .collect::<Vec<_>>()
                                .join(",");
                            let ptlist = alloc();
                            let tfs = alloc();
                            let srep = alloc();
                            let pds = alloc();
                            extra_lines.push(format!("#{ptlist}=IFCCARTESIANPOINTLIST3D(({coords_csv}));"));
                            extra_lines.push(format!("#{tfs}=IFCTRIANGULATEDFACESET(#{ptlist},$,.F.,({faces_csv}),$);"));
                            extra_lines.push(format!("#{srep}=IFCSHAPEREPRESENTATION(#{ctx_sid},'Body','Tessellation',(#{tfs}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{srep}));"));
                            existing_tess_shape_rep_sids.insert(srep);
                            pds_rep_refs.insert(pds, vec![srep]);

                            let mut rebuilt: Vec<String> = args.iter().map(|a| a.trim().to_string()).collect();
                            rebuilt[5] = format!("#{wpl}");
                            rebuilt[6] = format!("#{pds}");
                            line_replacements.insert(geo_sid, format!("#{geo_sid}=IFCGEOGRAPHICELEMENT({});", rebuilt.join(",")));
                            if let Some(old_pds) = old_pds_opt {
                                candidate_superseded_pds.insert(old_pds);
                            }
                        }
                    }
                }
            }

            // Compute total building pad footprint area (shoelace formula; assumes simple non-self-intersecting polygons)
            let mut pad_area_m2 = 0.0_f64;
            for pad in &writer.building_pads {
                if pad.boundary_xy_m.len() >= 3 && pad.boundary_xy_m.iter().all(|p| p[0].is_finite() && p[1].is_finite()) {
                    let n = pad.boundary_xy_m.len();
                    let mut acc = 0.0_f64;
                    for i in 0..n {
                        let a = pad.boundary_xy_m[i];
                        let b = pad.boundary_xy_m[(i + 1) % n];
                        acc += a[0] * b[1] - b[0] * a[1];
                    }
                    let pa = 0.5 * acc.abs();
                    if pa.is_finite() {
                        pad_area_m2 += pa;
                    }
                }
            }

            if let Some(s_sid) = site_sid
                && (total_tin_area_m2 > 0.0 || pad_area_m2 > 0.0)
            {
                let gross_area = if total_tin_area_m2 > 0.0 { total_tin_area_m2 } else { pad_area_m2 };
                if !existing_elem_qtos.get(&s_sid).is_some_and(|s| s.contains("Qto_SiteBaseQuantities")) {
                    let mut qrefs: Vec<u64> = Vec::new();
                    let qa = alloc();
                    extra_lines.push(format!("#{qa}=IFCQUANTITYAREA('GrossArea',$,$,{gross_area:.4},$);"));
                    qrefs.push(qa);
                    if total_tin_perim_m > 0.0 {
                        let qp = alloc();
                        extra_lines.push(format!("#{qp}=IFCQUANTITYLENGTH('GrossPerimeter',$,$,{total_tin_perim_m:.4},$);"));
                        qrefs.push(qp);
                    }
                    let qcsv = qrefs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let qsid = alloc();
                    let qguid = alloc_unique_guid(0, "revcraft-w12-site-qto");
                    extra_lines.push(format!("#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_SiteBaseQuantities',$,$,({qcsv}));"));
                    let rel = alloc();
                    let rguid = alloc_unique_guid(0, "revcraft-w12-site-relqto");
                    extra_lines.push(format!("#{rel}=IFCRELDEFINESBYPROPERTIES('{rguid}',$,$,$,(#{s_sid}),#{qsid});"));
                    existing_elem_qtos.entry(s_sid).or_default().insert("Qto_SiteBaseQuantities".to_string());
                }
                if !existing_elem_psets.get(&s_sid).is_some_and(|s| s.contains("Pset_SiteCommon")) {
                    let buildable = if pad_area_m2 > 0.0 { pad_area_m2 } else { gross_area };
                    let p_ref = alloc();
                    let p_ba = alloc();
                    extra_lines.push(format!("#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('SITE-01'),$);"));
                    extra_lines.push(format!("#{p_ba}=IFCPROPERTYSINGLEVALUE('BuildableArea',$,IFCAREAMEASURE({buildable:.4}),$);"));
                    let psid = alloc();
                    let pguid = alloc_unique_guid(0, "revcraft-w12-site-common");
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'Pset_SiteCommon',$,(#{p_ref},#{p_ba}));"));
                    let rel = alloc();
                    let rguid = alloc_unique_guid(0, "revcraft-w12-site-relcommon");
                    extra_lines.push(format!("#{rel}=IFCRELDEFINESBYPROPERTIES('{rguid}',$,$,$,(#{s_sid}),#{psid});"));
                    existing_elem_psets.entry(s_sid).or_default().insert("Pset_SiteCommon".to_string());
                }
            }

            if need_mass_unit {
                ensure_si_unit_prefixed(
                    ".MASSUNIT.",
                    ".KILO.",
                    ".GRAM.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
            }
            if need_force_unit {
                ensure_si_unit(
                    ".FORCEUNIT.",
                    ".NEWTON.",
                    &mut alloc,
                    &mut extra_lines,
                    &mut line_replacements,
                    &mut existing_si_unit_by_type,
                );
            }

            // 21. Wave 13: Area Plans & IBC Egress Occupancy (IfcSpatialZone + IfcZone),
            //     Design Options (IfcGroup + RevCraft_DesignOption),
            //     Linked Revit Models (IfcDocumentInformation/Reference),
            //     CSI MasterFormat Keynotes (IfcClassification/Reference hierarchy),
            //     and Fabrication Spools (IfcGroup + RevCraft_FabricationSpool).
            {
                // 21a. Area Plans & IBC Egress Occupancy
                if !writer.areas.is_empty() || !writer.area_schemes.is_empty() {
                    let scheme_by_id: BTreeMap<u32, &revcraft_rvt_writer::AreaSchemeSpec> =
                        writer.area_schemes.iter().map(|s| (s.id, s)).collect();
                    let mut spatial_zones_by_scheme: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
                    let mut new_spatial_zone_sids: Vec<u64> = Vec::new();
                    let mut w13_dir_z_sid: Option<u64> = None;
                    let mut w13_origin_ax_sid: Option<u64> = None;

                    for area in &writer.areas {
                        let area_num =
                            if area.number.trim().is_empty() { format!("AREA-{}", area.id) } else { area.number.trim().to_string() };
                        let area_name = if area.name.trim().is_empty() { format!("Area {area_num}") } else { area.name.trim().to_string() };
                        let name_lc = area_name.to_ascii_lowercase();
                        if let Some(&existing_sz_sid) = existing_spatial_zone_sid_by_name_lc.get(&name_lc) {
                            let members = spatial_zones_by_scheme.entry(area.scheme_id).or_default();
                            if !members.contains(&existing_sz_sid) {
                                members.push(existing_sz_sid);
                            }
                            continue;
                        }

                        // Filter finite 2D boundary vertices and compute exact shoelace area & perimeter
                        let finite_pts: Vec<[f64; 2]> =
                            area.boundary_m.iter().copied().filter(|p| p[0].is_finite() && p[1].is_finite()).collect();
                        let (poly_area_m2, perim_m) = if finite_pts.len() >= 3 {
                            let mut sum2 = 0.0_f64;
                            let mut perim = 0.0_f64;
                            for i in 0..finite_pts.len() {
                                let a = finite_pts[i];
                                let b = finite_pts[(i + 1) % finite_pts.len()];
                                sum2 += a[0] * b[1] - b[0] * a[1];
                                perim += (b[0] - a[0]).hypot(b[1] - a[1]);
                            }
                            let a_m2 = (sum2.abs() * 0.5).max(0.0);
                            (if a_m2.is_finite() { a_m2 } else { 0.0 }, if perim.is_finite() { perim } else { 0.0 })
                        } else {
                            (0.0, 0.0)
                        };
                        let raw_net = area.net_area_m2();
                        let net_area_m2 = if poly_area_m2 > 0.0 {
                            poly_area_m2
                        } else if raw_net.is_finite() && raw_net > 0.0 {
                            raw_net
                        } else {
                            0.0
                        };
                        let elev_m = if area.elevation_m.is_finite() { area.elevation_m } else { 0.0 };
                        let zone_height_m = 3.0_f64;
                        let load_factor = area
                            .custom_load_factor_m2_per_person
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .unwrap_or_else(|| area.occupancy.default_load_factor_m2_per_person());
                        let occupant_load: u64 = if net_area_m2 > 0.0 && load_factor.is_finite() && load_factor > 0.0 {
                            let ratio = net_area_m2 / load_factor;
                            if ratio.is_finite() && ratio < u64::MAX as f64 { ratio.ceil() as u64 } else { 0 }
                        } else {
                            0
                        };

                        // Optional 3D SweptSolid geometry when polygon is non-degenerate and geom_ctx_id exists
                        let (pl_arg, pds_arg) = if finite_pts.len() >= 3
                            && poly_area_m2 > 1e-6
                            && let Some(ctx_id) = geom_ctx_id
                        {
                            let dir_z = *w13_dir_z_sid.get_or_insert_with(|| {
                                let d = alloc();
                                extra_lines.push(format!("#{d}=IFCDIRECTION((0.,0.,1.));"));
                                d
                            });
                            let origin_ax = *w13_origin_ax_sid.get_or_insert_with(|| {
                                let pt0 = alloc();
                                let ax0 = alloc();
                                extra_lines.push(format!("#{pt0}=IFCCARTESIANPOINT((0.,0.,0.));"));
                                extra_lines.push(format!("#{ax0}=IFCAXIS2PLACEMENT3D(#{pt0},$,$);"));
                                ax0
                            });
                            let z_pt = alloc();
                            let z_ax = alloc();
                            let pl_sid = alloc();
                            let rel_pl = bldg_pl_candidate.map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());
                            extra_lines.push(format!("#{z_pt}=IFCCARTESIANPOINT((0.,0.,{elev_m:.4}));"));
                            extra_lines.push(format!("#{z_ax}=IFCAXIS2PLACEMENT3D(#{z_pt},$,$);"));
                            extra_lines.push(format!("#{pl_sid}=IFCLOCALPLACEMENT({rel_pl},#{z_ax});"));

                            let mut pt_ids: Vec<u64> = Vec::with_capacity(finite_pts.len() + 1);
                            for p in &finite_pts {
                                let pid = alloc();
                                extra_lines.push(format!("#{pid}=IFCCARTESIANPOINT(({:.4},{:.4}));", p[0], p[1]));
                                pt_ids.push(pid);
                            }
                            if let (Some(&first_id), Some(first_pt), Some(last_pt)) =
                                (pt_ids.first(), finite_pts.first(), finite_pts.last())
                                && ((first_pt[0] - last_pt[0]).abs() > 1e-9 || (first_pt[1] - last_pt[1]).abs() > 1e-9)
                            {
                                pt_ids.push(first_id);
                            }
                            let pt_csv = pt_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let pline = alloc();
                            let prof = alloc();
                            let solid = alloc();
                            let srep = alloc();
                            let pds = alloc();
                            let safe_prof = escape_step_string(&area_num);
                            extra_lines.push(format!("#{pline}=IFCPOLYLINE(({pt_csv}));"));
                            extra_lines.push(format!("#{prof}=IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,'{safe_prof}',#{pline});"));
                            extra_lines.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},#{origin_ax},#{dir_z},{zone_height_m:.4});"));
                            extra_lines.push(format!("#{srep}=IFCSHAPEREPRESENTATION(#{ctx_id},'Body','SweptSolid',(#{solid}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{srep}));"));
                            (format!("#{pl_sid}"), format!("#{pds}"))
                        } else {
                            ("$".to_string(), "$".to_string())
                        };

                        let scheme_opt = scheme_by_id.get(&area.scheme_id).copied();
                        let scheme_name = scheme_opt.map(|s| s.name.trim()).filter(|s| !s.is_empty()).unwrap_or("Default Area Scheme");
                        let scheme_kind = scheme_opt.map(|s| format!("{:?}", s.kind)).unwrap_or_else(|| "GrossBuilding".to_string());
                        let occ_label = area.occupancy.label();

                        let sz_sid = alloc();
                        let sz_guid = alloc_unique_guid(area.id, "revcraft-w13-spatial-zone");
                        let safe_name = escape_step_string(&area_name);
                        let safe_desc = escape_step_string(&format!("{scheme_name} ({occ_label})"));
                        let safe_num = escape_step_string(&area_num);
                        extra_lines.push(format!(
                        "#{sz_sid}=IFCSPATIALZONE('{sz_guid}',$,'{safe_name}','{safe_desc}','AreaPlan',{pl_arg},{pds_arg},'{safe_name}',.OCCUPANCY.);"
                    ));
                        existing_spatial_zone_sid_by_name_lc.insert(name_lc, sz_sid);
                        new_spatial_zone_sids.push(sz_sid);
                        spatial_zones_by_scheme.entry(area.scheme_id).or_default().push(sz_sid);

                        // Qto_SpaceBaseQuantities (standard buildingSMART Qto)
                        let mut qrefs: Vec<u64> = Vec::new();
                        let q_net = alloc();
                        let q_gross = alloc();
                        let q_h = alloc();
                        let q_vol = alloc();
                        let gross_vol_m3 = net_area_m2 * zone_height_m;
                        let gross_vol_m3 = if gross_vol_m3.is_finite() { gross_vol_m3 } else { 0.0 };
                        extra_lines.push(format!("#{q_net}=IFCQUANTITYAREA('NetFloorArea',$,$,{net_area_m2:.4},$);"));
                        extra_lines.push(format!("#{q_gross}=IFCQUANTITYAREA('GrossFloorArea',$,$,{net_area_m2:.4},$);"));
                        extra_lines.push(format!("#{q_h}=IFCQUANTITYLENGTH('Height',$,$,{zone_height_m:.4},$);"));
                        extra_lines.push(format!("#{q_vol}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol_m3:.4},$);"));
                        qrefs.extend([q_net, q_gross, q_h, q_vol]);
                        if perim_m > 0.0 {
                            let q_p = alloc();
                            extra_lines.push(format!("#{q_p}=IFCQUANTITYLENGTH('GrossPerimeter',$,$,{perim_m:.4},$);"));
                            qrefs.push(q_p);
                        }
                        let qcsv = qrefs.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let qsid = alloc();
                        let qguid = alloc_unique_guid(area.id, "revcraft-w13-area-qto");
                        extra_lines.push(format!("#{qsid}=IFCELEMENTQUANTITY('{qguid}',$,'Qto_SpaceBaseQuantities',$,$,({qcsv}));"));
                        let rel_q = alloc();
                        let rqguid = alloc_unique_guid(area.id, "revcraft-w13-area-relqto");
                        extra_lines.push(format!("#{rel_q}=IFCRELDEFINESBYPROPERTIES('{rqguid}',$,$,$,(#{sz_sid}),#{qsid});"));

                        // Pset_ZoneCommon (standard buildingSMART Pset)
                        let p_ref = alloc();
                        let p_ext = alloc();
                        let p_gpa = alloc();
                        let p_npa = alloc();
                        extra_lines.push(format!("#{p_ref}=IFCPROPERTYSINGLEVALUE('Reference',$,IFCIDENTIFIER('{safe_num}'),$);"));
                        extra_lines.push(format!("#{p_ext}=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.F.),$);"));
                        extra_lines
                            .push(format!("#{p_gpa}=IFCPROPERTYSINGLEVALUE('GrossPlannedArea',$,IFCAREAMEASURE({net_area_m2:.4}),$);"));
                        extra_lines
                            .push(format!("#{p_npa}=IFCPROPERTYSINGLEVALUE('NetPlannedArea',$,IFCAREAMEASURE({net_area_m2:.4}),$);"));
                        let pset_c = alloc();
                        let pcguid = alloc_unique_guid(area.id, "revcraft-w13-area-zcommon");
                        extra_lines.push(format!(
                            "#{pset_c}=IFCPROPERTYSET('{pcguid}',$,'Pset_ZoneCommon',$,(#{p_ref},#{p_ext},#{p_gpa},#{p_npa}));"
                        ));
                        let rel_c = alloc();
                        let rcguid = alloc_unique_guid(area.id, "revcraft-w13-area-relzcommon");
                        extra_lines.push(format!("#{rel_c}=IFCRELDEFINESBYPROPERTIES('{rcguid}',$,$,$,(#{sz_sid}),#{pset_c});"));

                        // RevCraft_AreaOccupancy (custom Pset - never reserved Pset_ prefix)
                        let safe_sname = escape_step_string(scheme_name);
                        let safe_skind = escape_step_string(&scheme_kind);
                        let safe_occ = escape_step_string(occ_label);
                        let po_s = alloc();
                        let po_k = alloc();
                        let po_n = alloc();
                        let po_g = alloc();
                        let po_lf = alloc();
                        let po_ol = alloc();
                        extra_lines.push(format!("#{po_s}=IFCPROPERTYSINGLEVALUE('AreaScheme',$,IFCLABEL('{safe_sname}'),$);"));
                        extra_lines.push(format!("#{po_k}=IFCPROPERTYSINGLEVALUE('AreaSchemeKind',$,IFCLABEL('{safe_skind}'),$);"));
                        extra_lines.push(format!("#{po_n}=IFCPROPERTYSINGLEVALUE('AreaNumber',$,IFCIDENTIFIER('{safe_num}'),$);"));
                        extra_lines.push(format!("#{po_g}=IFCPROPERTYSINGLEVALUE('OccupancyGroup',$,IFCLABEL('{safe_occ}'),$);"));
                        extra_lines.push(format!(
                            "#{po_lf}=IFCPROPERTYSINGLEVALUE('LoadFactorM2PerPerson',$,IFCAREAMEASURE({load_factor:.4}),$);"
                        ));
                        extra_lines.push(format!("#{po_ol}=IFCPROPERTYSINGLEVALUE('OccupantLoad',$,IFCCOUNTMEASURE({occupant_load}),$);"));
                        let pset_o = alloc();
                        let poguid = alloc_unique_guid(area.id, "revcraft-w13-area-occ");
                        extra_lines.push(format!(
                        "#{pset_o}=IFCPROPERTYSET('{poguid}',$,'RevCraft_AreaOccupancy',$,(#{po_s},#{po_k},#{po_n},#{po_g},#{po_lf},#{po_ol}));"
                    ));
                        let rel_o = alloc();
                        let roguid = alloc_unique_guid(area.id, "revcraft-w13-area-relocc");
                        extra_lines.push(format!("#{rel_o}=IFCRELDEFINESBYPROPERTIES('{roguid}',$,$,$,(#{sz_sid}),#{pset_o});"));
                    }

                    if !new_spatial_zone_sids.is_empty()
                        && let Some(owner_sid) = bldg_sid.or(site_sid).or(project_sid)
                    {
                        let csv = new_spatial_zone_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let agg = alloc();
                        let aguid = alloc_unique_guid(0, "revcraft-w13-bldg-spatial-zones");
                        extra_lines.push(format!("#{agg}=IFCRELAGGREGATES('{aguid}',$,'BuildingSpatialZones',$,#{owner_sid},({csv}));"));
                    }

                    for scheme in &writer.area_schemes {
                        let sname = if scheme.name.trim().is_empty() {
                            format!("Area Scheme (#{})", scheme.id)
                        } else {
                            scheme.name.trim().to_string()
                        };
                        let sname_lc = sname.to_ascii_lowercase();
                        if existing_zone_names_lc.contains(&sname_lc) {
                            continue;
                        }
                        let safe_sname = escape_step_string(&sname);
                        let safe_sdesc = escape_step_string(if scheme.description.trim().is_empty() {
                            "Area Plan Scheme"
                        } else {
                            scheme.description.trim()
                        });
                        let zsid = alloc();
                        let zguid = alloc_unique_guid(scheme.id, "revcraft-w13-area-scheme-zone");
                        extra_lines
                            .push(format!("#{zsid}=IFCZONE('{zguid}',$,'{safe_sname}','{safe_sdesc}','AreaScheme','{safe_sname}');"));
                        existing_zone_names_lc.insert(sname_lc);
                        if let Some(members) = spatial_zones_by_scheme.get(&scheme.id)
                            && !members.is_empty()
                        {
                            let csv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let rel = alloc();
                            let rguid = alloc_unique_guid(scheme.id, "revcraft-w13-area-scheme-assign");
                            extra_lines.push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'AreaSchemeZones',$,({csv}),$,#{zsid});"));
                        }
                    }
                }

                // 21b. Design Options (IfcGroup + IfcRelAssignsToGroup + RevCraft_DesignOption)
                if !writer.design_options.is_empty() {
                    let set_by_id: BTreeMap<u32, &revcraft_rvt_writer::DesignOptionSetSpec> =
                        writer.design_option_sets.iter().map(|s| (s.id, s)).collect();
                    let mut members_by_opt: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
                    for ed in &writer.element_design_options {
                        if let Some(&esid) = elem_step_by_rvt_id.get(&ed.element_id) {
                            let v = members_by_opt.entry(ed.design_option_id).or_default();
                            if !v.contains(&esid) {
                                v.push(esid);
                            }
                        }
                    }
                    for opt in &writer.design_options {
                        let set_name =
                            set_by_id.get(&opt.set_id).map(|s| s.name.trim()).filter(|s| !s.is_empty()).unwrap_or("Default Option Set");
                        let opt_name = if opt.name.trim().is_empty() { format!("Option #{}", opt.id) } else { opt.name.trim().to_string() };
                        let gname = format!("{set_name} :: {opt_name}");
                        let gname_lc = gname.to_ascii_lowercase();
                        if existing_group_names_lc.contains(&gname_lc) {
                            continue;
                        }
                        let safe_gname = escape_step_string(&gname);
                        let safe_set = escape_step_string(set_name);
                        let safe_opt = escape_step_string(&opt_name);
                        let gsid = alloc();
                        let gguid = alloc_unique_guid(opt.id, "revcraft-w13-design-opt");
                        extra_lines
                            .push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','Design Option Set: {safe_set}','DesignOption');"));
                        existing_group_names_lc.insert(gname_lc);

                        let members = members_by_opt.get(&opt.id).cloned().unwrap_or_default();
                        let p_set = alloc();
                        let p_opt = alloc();
                        let p_pri = alloc();
                        let p_cnt = alloc();
                        let pri_bool = if opt.is_primary { ".T." } else { ".F." };
                        extra_lines.push(format!("#{p_set}=IFCPROPERTYSINGLEVALUE('OptionSetName',$,IFCLABEL('{safe_set}'),$);"));
                        extra_lines.push(format!("#{p_opt}=IFCPROPERTYSINGLEVALUE('OptionName',$,IFCLABEL('{safe_opt}'),$);"));
                        extra_lines.push(format!("#{p_pri}=IFCPROPERTYSINGLEVALUE('IsPrimary',$,IFCBOOLEAN({pri_bool}),$);"));
                        extra_lines.push(format!("#{p_cnt}=IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCCOUNTMEASURE({}),$);", members.len()));
                        let psid = alloc();
                        let pguid = alloc_unique_guid(opt.id, "revcraft-w13-design-opt-pset");
                        extra_lines.push(format!(
                            "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_DesignOption',$,(#{p_set},#{p_opt},#{p_pri},#{p_cnt}));"
                        ));
                        let prel = alloc();
                        let prguid = alloc_unique_guid(opt.id, "revcraft-w13-design-opt-relpset");
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));

                        if !members.is_empty() {
                            let csv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let rel = alloc();
                            let rguid = alloc_unique_guid(opt.id, "revcraft-w13-design-opt-assign");
                            extra_lines
                                .push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'DesignOptionMembers',$,({csv}),$,#{gsid});"));
                        }
                    }
                }

                // 21c-1. Linked Revit Models (IfcDocumentInformation + IfcDocumentReference + IfcRelAssociatesDocument)
                if !writer.rvt_links.is_empty() {
                    let owner_sid = bldg_sid.or(site_sid).or(project_sid);
                    for link in &writer.rvt_links {
                        let doc_id = format!("RVTLINK-{}", link.id);
                        if existing_doc_ref_ids.contains(&doc_id) {
                            continue;
                        }
                        let link_name = if link.name.trim().is_empty() { doc_id.clone() } else { link.name.trim().to_string() };
                        let loc = if link.relative_path.trim().is_empty() {
                            format!("./{link_name}")
                        } else {
                            link.relative_path.trim().to_string()
                        };
                        let ox = if link.transform.origin_m[0].is_finite() { link.transform.origin_m[0] } else { 0.0 };
                        let oy = if link.transform.origin_m[1].is_finite() { link.transform.origin_m[1] } else { 0.0 };
                        let oz = if link.transform.origin_m[2].is_finite() { link.transform.origin_m[2] } else { 0.0 };
                        let desc = format!(
                            "Linked Revit Model ({:?}; pinned={}; room_bounding={}; origin=({ox:.3},{oy:.3},{oz:.3})m)",
                            link.positioning, link.pinned, link.room_bounding
                        );
                        let safe_id = escape_step_string(&doc_id);
                        let safe_name = escape_step_string(&link_name);
                        let safe_loc = escape_step_string(&loc);
                        let safe_desc = escape_step_string(&desc);

                        let dinfo = alloc();
                        let dref = alloc();
                        extra_lines.push(format!(
                        "#{dinfo}=IFCDOCUMENTINFORMATION('{safe_id}','{safe_name}','{safe_desc}','{safe_loc}',$,$,$,$,$,$,$,$,$,$,$,$,$);"
                    ));
                        // IfcDocumentReference.WR1: Name MUST be $ when ReferencedDocument is set
                        extra_lines.push(format!("#{dref}=IFCDOCUMENTREFERENCE('{safe_loc}','{safe_id}',$,'{safe_desc}',#{dinfo});"));
                        if let Some(osid) = owner_sid {
                            let rel = alloc();
                            let rguid = alloc_unique_guid(link.id, "revcraft-w13-rvt-link-doc");
                            extra_lines.push(format!("#{rel}=IFCRELASSOCIATESDOCUMENT('{rguid}',$,'RevitLink',$,(#{osid}),#{dref});"));
                        }
                        existing_doc_ref_ids.insert(doc_id);
                    }
                }

                // 21c-2. CSI MasterFormat Keynotes (IfcClassification + nested IfcClassificationReference + IfcRelAssociatesClassification)
                if !writer.keynote_entries.is_empty() || !writer.keynote_tags.is_empty() {
                    // Build map of existing keynote IfcClassificationReference SIDs descended from existing_keynote_cls_sid
                    let mut existing_keynote_ref_by_key: BTreeMap<String, u64> = BTreeMap::new();
                    if let Some(root_cls) = existing_keynote_cls_sid {
                        let mut kn_sids: BTreeSet<u64> = BTreeSet::new();
                        kn_sids.insert(root_cls);
                        loop {
                            let mut progressed = false;
                            for (rsid, code, src) in &existing_cls_ref_rows {
                                if let Some(s) = src
                                    && kn_sids.contains(s)
                                    && kn_sids.insert(*rsid)
                                {
                                    existing_keynote_ref_by_key.entry(code.clone()).or_insert(*rsid);
                                    progressed = true;
                                }
                            }
                            if !progressed {
                                break;
                            }
                        }
                    }

                    let keynote_cls_sid = match existing_keynote_cls_sid {
                        Some(sid) => sid,
                        None => {
                            let csid = alloc();
                            extra_lines.push(format!(
                            "#{csid}=IFCCLASSIFICATION('CSI','2020','2020-01-01','CSI MasterFormat Keynotes','RevCraft Keynote Specification Schedule',$,(' '));"
                        ));
                            csid
                        }
                    };

                    // Collect unique entries (writer.keynote_entries + any key referenced only by writer.keynote_tags)
                    let mut entries: Vec<(String, String, Option<String>)> = Vec::new();
                    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
                    for kn in &writer.keynote_entries {
                        let k = kn.key.trim().to_string();
                        if k.is_empty() || !seen_keys.insert(k.clone()) {
                            continue;
                        }
                        let txt = if kn.text.trim().is_empty() { k.clone() } else { kn.text.trim().to_string() };
                        let pk = kn.parent_key.as_ref().map(|p| p.trim().to_string()).filter(|p| !p.is_empty() && p != &k);
                        entries.push((k, txt, pk));
                    }
                    for tag in &writer.keynote_tags {
                        let k = tag.keynote_key.trim().to_string();
                        if !k.is_empty() && seen_keys.insert(k.clone()) {
                            entries.push((k.clone(), k, None));
                        }
                    }

                    // Emit parent-before-child references (cycle-safe fallback to keynote_cls_sid)
                    let mut pending: Vec<(String, String, Option<String>)> =
                        entries.into_iter().filter(|(k, _, _)| !existing_keynote_ref_by_key.contains_key(k)).collect();
                    let mut made_progress = true;
                    while !pending.is_empty() && made_progress {
                        made_progress = false;
                        let mut next_pending = Vec::new();
                        for (k, txt, pk) in pending {
                            let parent_ready = match &pk {
                                None => true,
                                Some(p) => existing_keynote_ref_by_key.contains_key(p) || !seen_keys.contains(p),
                            };
                            if parent_ready {
                                let src_sid =
                                    pk.as_ref().and_then(|p| existing_keynote_ref_by_key.get(p).copied()).unwrap_or(keynote_cls_sid);
                                let rsid = alloc();
                                let sk = escape_step_string(&k);
                                let st = escape_step_string(&txt);
                                extra_lines.push(format!("#{rsid}=IFCCLASSIFICATIONREFERENCE($,'{sk}','{st}',#{src_sid},$,$);"));
                                existing_keynote_ref_by_key.insert(k, rsid);
                                made_progress = true;
                            } else {
                                next_pending.push((k, txt, pk));
                            }
                        }
                        pending = next_pending;
                    }
                    // Any cyclic/remaining entries attach directly to root keynote_cls_sid
                    for (k, txt, _) in pending {
                        let rsid = alloc();
                        let sk = escape_step_string(&k);
                        let st = escape_step_string(&txt);
                        extra_lines.push(format!("#{rsid}=IFCCLASSIFICATIONREFERENCE($,'{sk}','{st}',#{keynote_cls_sid},$,$);"));
                        existing_keynote_ref_by_key.insert(k, rsid);
                    }

                    // Associate keynote tags with their host elements
                    let mut hosts_by_key: BTreeMap<String, Vec<u64>> = BTreeMap::new();
                    for tag in &writer.keynote_tags {
                        let k = tag.keynote_key.trim();
                        if k.is_empty() {
                            continue;
                        }
                        if let Some(host_id) = tag.host_element_id
                            && let Some(&esid) = elem_step_by_rvt_id.get(&host_id)
                        {
                            let v = hosts_by_key.entry(k.to_string()).or_default();
                            if !v.contains(&esid) {
                                v.push(esid);
                            }
                        }
                    }
                    for (k, host_sids) in hosts_by_key {
                        let Some(&rsid) = existing_keynote_ref_by_key.get(&k) else { continue };
                        let to_add: Vec<u64> =
                            host_sids.into_iter().filter(|&esid| !existing_rel_cls_pairs.contains(&(esid, rsid))).collect();
                        if to_add.is_empty() {
                            continue;
                        }
                        if let Some((rel_sid, rel_line)) = existing_rel_cls_by_ref.get(&rsid).cloned() {
                            let base_line = line_replacements.get(&rel_sid).cloned().unwrap_or(rel_line);
                            if let Some(updated) = append_refs_to_step_line(&base_line, 4, &to_add) {
                                line_replacements.insert(rel_sid, updated);
                            }
                        } else {
                            let csv = to_add.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let rel = alloc();
                            let rguid = alloc_unique_guid(rsid as u32, "revcraft-w13-keynote-rel");
                            extra_lines.push(format!("#{rel}=IFCRELASSOCIATESCLASSIFICATION('{rguid}',$,'KeynoteRef',$,({csv}),#{rsid});"));
                        }
                        for esid in to_add {
                            existing_rel_cls_pairs.insert((esid, rsid));
                        }
                    }
                }

                // 21d. Fabrication Spools (IfcGroup + IfcRelAssignsToGroup + RevCraft_FabricationSpool)
                if !writer.fabrication_spools.is_empty() {
                    let mut need_mass_unit_w13 = false;
                    let elem_len_m_by_id: BTreeMap<u32, f64> = writer
                        .elements
                        .iter()
                        .map(|e| {
                            let dx = (e.bbox.max[0] - e.bbox.min[0]).abs() * 0.3048;
                            let dy = (e.bbox.max[1] - e.bbox.min[1]).abs() * 0.3048;
                            let dz = (e.bbox.max[2] - e.bbox.min[2]).abs() * 0.3048;
                            let len = dx.max(dy).max(dz);
                            (e.id, if len.is_finite() && len > 0.0 { len } else { 1.0 })
                        })
                        .collect();

                    for spool in &writer.fabrication_spools {
                        let code = if spool.spool_code.trim().is_empty() {
                            format!("SP-{}", spool.id)
                        } else {
                            spool.spool_code.trim().to_string()
                        };
                        let sname = if spool.name.trim().is_empty() { code.clone() } else { format!("{code} - {}", spool.name.trim()) };
                        let sname_lc = sname.to_ascii_lowercase();
                        if existing_group_names_lc.contains(&sname_lc) {
                            continue;
                        }
                        let mut member_sids: Vec<u64> = Vec::new();
                        let mut total_len_m = 0.0_f64;
                        for &mid in &spool.member_element_ids {
                            if let Some(&esid) = elem_step_by_rvt_id.get(&mid)
                                && !member_sids.contains(&esid)
                            {
                                member_sids.push(esid);
                                total_len_m += elem_len_m_by_id.get(&mid).copied().unwrap_or(1.0);
                            }
                        }
                        let unit_wt = if spool.unit_weight_kg_per_m.is_finite() && spool.unit_weight_kg_per_m >= 0.0 {
                            spool.unit_weight_kg_per_m
                        } else {
                            0.0
                        };
                        let est_mass_kg = (total_len_m * unit_wt).max(0.0);
                        let scaled_mass = est_mass_kg * mass_scale_from_kg;
                        let est_mass_val = if scaled_mass.is_finite() { scaled_mass } else { 0.0 };
                        let grade = if spool.material_grade.trim().is_empty() {
                            "Unspecified".to_string()
                        } else {
                            spool.material_grade.trim().to_string()
                        };
                        let disc_str = format!("{:?}", spool.discipline);
                        let stat_str = format!("{:?}", spool.status);

                        let safe_sname = escape_step_string(&sname);
                        let safe_code = escape_step_string(&code);
                        let safe_grade = escape_step_string(&grade);
                        let safe_desc = escape_step_string(&format!("{disc_str} Fabrication Spool ({stat_str})"));
                        let gsid = alloc();
                        let gguid = alloc_unique_guid(spool.id, "revcraft-w13-fab-spool");
                        extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_sname}','{safe_desc}','FabricationSpool');"));
                        existing_group_names_lc.insert(sname_lc);

                        let p_code = alloc();
                        let p_disc = alloc();
                        let p_stat = alloc();
                        let p_grd = alloc();
                        let p_sw = alloc();
                        let p_fw = alloc();
                        let p_uw = alloc();
                        let p_em = alloc();
                        let p_mc = alloc();
                        extra_lines.push(format!("#{p_code}=IFCPROPERTYSINGLEVALUE('SpoolCode',$,IFCIDENTIFIER('{safe_code}'),$);"));
                        extra_lines.push(format!("#{p_disc}=IFCPROPERTYSINGLEVALUE('Discipline',$,IFCLABEL('{disc_str}'),$);"));
                        extra_lines.push(format!("#{p_stat}=IFCPROPERTYSINGLEVALUE('FabricationStatus',$,IFCLABEL('{stat_str}'),$);"));
                        extra_lines.push(format!("#{p_grd}=IFCPROPERTYSINGLEVALUE('MaterialGrade',$,IFCLABEL('{safe_grade}'),$);"));
                        extra_lines.push(format!(
                            "#{p_sw}=IFCPROPERTYSINGLEVALUE('ShopWeldCount',$,IFCCOUNTMEASURE({}),$);",
                            spool.shop_weld_count
                        ));
                        extra_lines.push(format!(
                            "#{p_fw}=IFCPROPERTYSINGLEVALUE('FieldWeldCount',$,IFCCOUNTMEASURE({}),$);",
                            spool.field_weld_count
                        ));
                        let safe_unit_wt = if unit_wt.is_finite() { unit_wt } else { 0.0 };
                        extra_lines.push(format!("#{p_uw}=IFCPROPERTYSINGLEVALUE('UnitWeightKgPerM',$,IFCREAL({safe_unit_wt:.4}),$);"));
                        extra_lines.push(format!("#{p_em}=IFCPROPERTYSINGLEVALUE('EstimatedMass',$,IFCMASSMEASURE({est_mass_val:.4}),$);"));
                        extra_lines
                            .push(format!("#{p_mc}=IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCCOUNTMEASURE({}),$);", member_sids.len()));
                        let psid = alloc();
                        let pguid = alloc_unique_guid(spool.id, "revcraft-w13-fab-spool-pset");
                        extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_FabricationSpool',$,(#{p_code},#{p_disc},#{p_stat},#{p_grd},#{p_sw},#{p_fw},#{p_uw},#{p_em},#{p_mc}));"
                    ));
                        let prel = alloc();
                        let prguid = alloc_unique_guid(spool.id, "revcraft-w13-fab-spool-relpset");
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                        need_mass_unit_w13 = true;

                        if !member_sids.is_empty() {
                            let csv = member_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let rel = alloc();
                            let rguid = alloc_unique_guid(spool.id, "revcraft-w13-fab-spool-assign");
                            extra_lines
                                .push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'FabricationSpoolMembers',$,({csv}),$,#{gsid});"));
                        }
                    }

                    if need_mass_unit_w13 {
                        ensure_si_unit_prefixed(
                            ".MASSUNIT.",
                            ".KILO.",
                            ".GRAM.",
                            &mut alloc,
                            &mut extra_lines,
                            &mut line_replacements,
                            &mut existing_si_unit_by_type,
                        );
                    }
                }
            }

            let dedup_2d_pts = |pts: &[[f64; 2]]| -> Vec<[f64; 2]> {
                let mut out: Vec<[f64; 2]> = Vec::new();
                for &p in pts {
                    if !p[0].is_finite() || !p[1].is_finite() {
                        continue;
                    }
                    if out.last().is_some_and(|prev| (prev[0] - p[0]).abs() <= 1e-9 && (prev[1] - p[1]).abs() <= 1e-9) {
                        continue;
                    }
                    out.push(p);
                }
                if out.len() >= 2
                    && let (Some(f), Some(l)) = (out.first(), out.last())
                    && (f[0] - l[0]).abs() <= 1e-9
                    && (f[1] - l[1]).abs() <= 1e-9
                {
                    out.pop();
                }
                out
            };

            // 22. Wave 14: Building Pads (3D IfcSlab .BASESLAB.), Revision Clouds (IfcAnnotation + Curve2D),
            //     MEP Fitting Hydraulics (RevCraft_MepFittingHydraulics + Pressure/Velocity units),
            //     Scan-to-BIM Point Clouds (3D IfcGeographicElement + IfcDocumentInformation/Reference),
            //     and Title Blocks + 2D Annotation Tags & Dimensions.
            if !writer.building_pads.is_empty()
                || !writer.revision_clouds.is_empty()
                || !writer.mep_fitting_hydraulics.is_empty()
                || !writer.point_clouds.is_empty()
                || !writer.title_blocks.is_empty()
                || !writer.annotation_tags.is_empty()
                || !writer.dimensions.is_empty()
            {
                let pressure_scale_from_pa = match existing_si_unit_by_type.get(".PRESSUREUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".PASCAL.") => 1.0 / si_prefix_factor(pre),
                    _ => 1.0,
                };
                let len_scale_from_m = match existing_si_unit_by_type.get(".LENGTHUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".METRE.") => 1.0 / si_prefix_factor(pre),
                    _ => 1.0,
                };
                let time_scale_from_s = match existing_si_unit_by_type.get(".TIMEUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".SECOND.") => 1.0 / si_prefix_factor(pre),
                    _ => 1.0,
                };
                let vel_scale_from_mps = {
                    let s = len_scale_from_m / time_scale_from_s;
                    if s.is_finite() && s > 0.0 { s } else { 1.0 }
                };
                let mut w14_dir_z_sid: Option<u64> = None;
                let mut w14_origin_ax_sid: Option<u64> = None;
                let mut w14_world_pl_sid: Option<u64> = existing_world_identity_pl_sid;
                let level_elev_by_id: BTreeMap<u32, f64> = writer
                    .levels
                    .iter()
                    .map(|l| {
                        let e = l.elevation_feet * 0.3048;
                        (l.id, if e.is_finite() { e } else { 0.0 })
                    })
                    .collect();

                // 22a. Building Pads (enrich existing RVT-<id> IfcSlab .BASESLAB. or emit new 3D IfcSlab + Qto_SlabBaseQuantities + RevCraft_BuildingPad)
                let pad_container_sid = site_sid.or(default_storey_sid).or(bldg_sid);
                let mut new_pad_sids: Vec<u64> = Vec::new();
                for pad in &writer.building_pads {
                    let tag = format!("REVCRAFT_PAD:{}", pad.id);
                    let existing_pad_sid = elem_step_by_rvt_id.get(&pad.id).copied();
                    if existing_pad_sid.is_none() && existing_wave14_tags.contains(&tag) {
                        continue;
                    }
                    let clean_pts = dedup_2d_pts(&pad.boundary_xy_m);

                    let mut area2 = 0.0_f64;
                    let mut perim = 0.0_f64;
                    if clean_pts.len() >= 3 {
                        for i in 0..clean_pts.len() {
                            let a = clean_pts[i];
                            let b = clean_pts[(i + 1) % clean_pts.len()];
                            area2 += a[0] * b[1] - b[0] * a[1];
                            perim += ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
                        }
                    }
                    let footprint_area = if (area2 * 0.5).abs().is_finite() { (area2 * 0.5).abs() } else { 0.0 };
                    let perim = if perim.is_finite() { perim } else { 0.0 };
                    let thickness_m =
                        if pad.thickness_m.is_finite() && pad.thickness_m > 1e-6 { pad.thickness_m.clamp(0.01, 100.0) } else { 0.30 };
                    let elev_offset_m = if pad.elevation_offset_m.is_finite() { pad.elevation_offset_m } else { 0.0 };
                    let lvl_elev = level_elev_by_id.get(&pad.level_id).copied().unwrap_or(0.0);
                    let base_z = lvl_elev + elev_offset_m - thickness_m;
                    let base_z = if base_z.is_finite() { base_z } else { 0.0 };
                    let vol_m3 = footprint_area * thickness_m;
                    let vol_m3 = if vol_m3.is_finite() { vol_m3 } else { 0.0 };

                    let slab_sid = if let Some(sid) = existing_pad_sid {
                        sid
                    } else {
                        let (pl_arg, pds_arg) = if clean_pts.len() >= 3
                            && footprint_area > 1e-6
                            && let Some(ctx_id) = geom_ctx_id
                        {
                            let dir_z = *w14_dir_z_sid.get_or_insert_with(|| {
                                let d = alloc();
                                extra_lines.push(format!("#{d}=IFCDIRECTION((0.,0.,1.));"));
                                d
                            });
                            let origin_ax = *w14_origin_ax_sid.get_or_insert_with(|| {
                                let pt0 = alloc();
                                let ax0 = alloc();
                                extra_lines.push(format!("#{pt0}=IFCCARTESIANPOINT((0.,0.,0.));"));
                                extra_lines.push(format!("#{ax0}=IFCAXIS2PLACEMENT3D(#{pt0},$,$);"));
                                ax0
                            });
                            let z_pt = alloc();
                            let z_ax = alloc();
                            let pl_sid = alloc();
                            let rel_pl = bldg_pl_candidate.map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());
                            extra_lines.push(format!("#{z_pt}=IFCCARTESIANPOINT((0.,0.,{base_z:.4}));"));
                            extra_lines.push(format!("#{z_ax}=IFCAXIS2PLACEMENT3D(#{z_pt},$,$);"));
                            extra_lines.push(format!("#{pl_sid}=IFCLOCALPLACEMENT({rel_pl},#{z_ax});"));

                            let mut pt_ids: Vec<u64> = Vec::with_capacity(clean_pts.len() + 1);
                            for p in &clean_pts {
                                let pid = alloc();
                                extra_lines.push(format!("#{pid}=IFCCARTESIANPOINT(({:.4},{:.4}));", p[0], p[1]));
                                pt_ids.push(pid);
                            }
                            if let Some(&first_id) = pt_ids.first() {
                                pt_ids.push(first_id);
                            }
                            let pt_csv = pt_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let pline = alloc();
                            let prof = alloc();
                            let solid = alloc();
                            let srep = alloc();
                            let pds = alloc();
                            let safe_prof = escape_step_string(if pad.name.trim().is_empty() { "BuildingPad" } else { pad.name.trim() });
                            extra_lines.push(format!("#{pline}=IFCPOLYLINE(({pt_csv}));"));
                            extra_lines.push(format!("#{prof}=IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,'{safe_prof}',#{pline});"));
                            extra_lines.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},#{origin_ax},#{dir_z},{thickness_m:.4});"));
                            extra_lines.push(format!("#{srep}=IFCSHAPEREPRESENTATION(#{ctx_id},'Body','SweptSolid',(#{solid}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{srep}));"));
                            (format!("#{pl_sid}"), format!("#{pds}"))
                        } else {
                            ("$".to_string(), "$".to_string())
                        };

                        let pad_name =
                            if pad.name.trim().is_empty() { format!("Building Pad {}", pad.id) } else { pad.name.trim().to_string() };
                        let safe_name = escape_step_string(&pad_name);
                        let safe_tag = escape_step_string(&tag);
                        let sid = alloc();
                        let slab_guid = alloc_unique_guid(pad.id, "revcraft-w14-bldg-pad");
                        extra_lines.push(format!(
                            "#{sid}=IFCSLAB('{slab_guid}',$,'{safe_name}','Site Building Pad','BuildingPad',{pl_arg},{pds_arg},'{safe_tag}',.BASESLAB.);"
                        ));
                        existing_wave14_tags.insert(tag);
                        new_pad_sids.push(sid);
                        sid
                    };

                    // Qto_SlabBaseQuantities (idempotent)
                    if !existing_elem_qtos.get(&slab_sid).is_some_and(|s| s.contains("Qto_SlabBaseQuantities")) {
                        let q_area = alloc();
                        let q_vol = alloc();
                        let q_perim = alloc();
                        let q_w = alloc();
                        let qto_sid = alloc();
                        let qto_guid = alloc_unique_guid(pad.id, "revcraft-w14-pad-qto");
                        let qrel = alloc();
                        let qrel_guid = alloc_unique_guid(pad.id, "revcraft-w14-pad-relqto");
                        extra_lines.push(format!("#{q_area}=IFCQUANTITYAREA('GrossArea',$,$,{footprint_area:.4},$);"));
                        extra_lines.push(format!("#{q_vol}=IFCQUANTITYVOLUME('GrossVolume',$,$,{vol_m3:.4},$);"));
                        extra_lines.push(format!("#{q_perim}=IFCQUANTITYLENGTH('Perimeter',$,$,{perim:.4},$);"));
                        extra_lines.push(format!("#{q_w}=IFCQUANTITYLENGTH('Width',$,$,{thickness_m:.4},$);"));
                        extra_lines.push(format!(
                            "#{qto_sid}=IFCELEMENTQUANTITY('{qto_guid}',$,'Qto_SlabBaseQuantities',$,'RevCraft',(#{q_area},#{q_vol},#{q_perim},#{q_w}));"
                        ));
                        extra_lines.push(format!("#{qrel}=IFCRELDEFINESBYPROPERTIES('{qrel_guid}',$,$,$,(#{slab_sid}),#{qto_sid});"));
                        existing_elem_qtos.entry(slab_sid).or_default().insert("Qto_SlabBaseQuantities".to_string());
                    }

                    // RevCraft_BuildingPad Pset (idempotent)
                    if !existing_elem_psets.get(&slab_sid).is_some_and(|s| s.contains("RevCraft_BuildingPad")) {
                        let p1 = alloc();
                        let p2 = alloc();
                        let p3 = alloc();
                        let p4 = alloc();
                        let p5 = alloc();
                        let psid = alloc();
                        let pguid = alloc_unique_guid(pad.id, "revcraft-w14-pad-pset");
                        let prel = alloc();
                        let prguid = alloc_unique_guid(pad.id, "revcraft-w14-pad-relpset");
                        extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('PadId',$,IFCINTEGER({}),$);", pad.id));
                        extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ToposurfaceId',$,IFCINTEGER({}),$);", pad.toposurface_id));
                        extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('LevelId',$,IFCINTEGER({}),$);", pad.level_id));
                        extra_lines
                            .push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('ElevationOffsetM',$,IFCLENGTHMEASURE({elev_offset_m:.4}),$);"));
                        extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('ThicknessM',$,IFCLENGTHMEASURE({thickness_m:.4}),$);"));
                        extra_lines
                            .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_BuildingPad',$,(#{p1},#{p2},#{p3},#{p4},#{p5}));"));
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{slab_sid}),#{psid});"));
                        existing_elem_psets.entry(slab_sid).or_default().insert("RevCraft_BuildingPad".to_string());
                    }
                }
                if !new_pad_sids.is_empty()
                    && let Some(c_sid) = pad_container_sid
                {
                    let csv = new_pad_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rel = alloc();
                    let rguid = alloc_unique_guid(new_pad_sids[0] as u32, "revcraft-w14-pad-contain");
                    extra_lines.push(format!("#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rguid}',$,'BuildingPads',$,({csv}),#{c_sid});"));
                }

                // 22b. Revision Clouds (IfcAnnotation + Curve2D boundary + RevCraft_RevisionCloud + Revision Doc link)
                let rev_by_id: BTreeMap<u32, &revcraft_rvt_writer::RevisionSpec> = writer.revisions.iter().map(|r| (r.id, r)).collect();
                let annot_container_sid = default_storey_sid.or(bldg_sid).or(site_sid);
                let mut new_annot_sids: Vec<u64> = Vec::new();
                for cloud in &writer.revision_clouds {
                    let cname = format!("Revision Cloud {}", cloud.id);
                    let cname_lc = cname.to_ascii_lowercase();
                    if existing_annotation_names_lc.contains(&cname_lc) {
                        continue;
                    }
                    let finite_pts = dedup_2d_pts(&cloud.boundary_xy_m);
                    let mut perim = 0.0_f64;
                    let mut area2 = 0.0_f64;
                    if finite_pts.len() >= 2 {
                        for i in 0..finite_pts.len() {
                            let a = finite_pts[i];
                            let b = finite_pts[(i + 1) % finite_pts.len()];
                            perim += ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
                            area2 += a[0] * b[1] - b[0] * a[1];
                        }
                    }
                    let perim = if perim.is_finite() { perim } else { 0.0 };
                    let area = if finite_pts.len() >= 3 && (area2 * 0.5).abs().is_finite() { (area2 * 0.5).abs() } else { 0.0 };

                    let (pl_arg, pds_arg) = if finite_pts.len() >= 2
                        && let Some(ctx_id) = geom_ctx_id
                    {
                        let pl_sid = *w14_world_pl_sid.get_or_insert_with(|| {
                            let ax = *w14_origin_ax_sid.get_or_insert_with(|| {
                                let pt0 = alloc();
                                let ax0 = alloc();
                                extra_lines.push(format!("#{pt0}=IFCCARTESIANPOINT((0.,0.,0.));"));
                                extra_lines.push(format!("#{ax0}=IFCAXIS2PLACEMENT3D(#{pt0},$,$);"));
                                ax0
                            });
                            let pl = alloc();
                            let rel_pl = bldg_pl_candidate.map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());
                            extra_lines.push(format!("#{pl}=IFCLOCALPLACEMENT({rel_pl},#{ax});"));
                            pl
                        });
                        let mut pt_ids: Vec<u64> = Vec::with_capacity(finite_pts.len() + 1);
                        for p in &finite_pts {
                            let pid = alloc();
                            extra_lines.push(format!("#{pid}=IFCCARTESIANPOINT(({:.4},{:.4}));", p[0], p[1]));
                            pt_ids.push(pid);
                        }
                        if finite_pts.len() >= 3
                            && let (Some(&first_id), Some(f), Some(l)) = (pt_ids.first(), finite_pts.first(), finite_pts.last())
                            && ((f[0] - l[0]).abs() > 1e-9 || (f[1] - l[1]).abs() > 1e-9)
                        {
                            pt_ids.push(first_id);
                        }
                        let pt_csv = pt_ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let pline = alloc();
                        let srep = alloc();
                        let pds = alloc();
                        extra_lines.push(format!("#{pline}=IFCPOLYLINE(({pt_csv}));"));
                        extra_lines.push(format!("#{srep}=IFCSHAPEREPRESENTATION(#{ctx_id},'Annotation','Curve2D',(#{pline}));"));
                        extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{srep}));"));
                        (format!("#{pl_sid}"), format!("#{pds}"))
                    } else {
                        ("$".to_string(), "$".to_string())
                    };

                    let rev_num = rev_by_id
                        .get(&cloud.revision_id)
                        .map(|r| r.revision_number.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("UNASSIGNED");
                    let mark_str = cloud.mark.as_deref().map(str::trim).unwrap_or("");
                    let comments_str = cloud.comments.as_deref().map(str::trim).unwrap_or("");
                    let safe_cname = escape_step_string(&cname);
                    let safe_desc = escape_step_string(if comments_str.is_empty() { "Revision Cloud" } else { comments_str });
                    let safe_rev = escape_step_string(rev_num);
                    let safe_mark = escape_step_string(mark_str);
                    let safe_comments = escape_step_string(comments_str);

                    let asid = alloc();
                    let aguid = alloc_unique_guid(cloud.id, "revcraft-w14-rev-cloud");
                    extra_lines.push(format!(
                        "#{asid}=IFCANNOTATION('{aguid}',$,'{safe_cname}','{safe_desc}','RevisionCloud',{pl_arg},{pds_arg});"
                    ));
                    existing_annotation_names_lc.insert(cname_lc);
                    new_annot_sids.push(asid);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(cloud.id, "revcraft-w14-rev-cloud-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(cloud.id, "revcraft-w14-rev-cloud-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('CloudId',$,IFCINTEGER({}),$);", cloud.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('RevisionId',$,IFCINTEGER({}),$);", cloud.revision_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('RevisionNumber',$,IFCIDENTIFIER('{safe_rev}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('ViewOrSheetId',$,IFCINTEGER({}),$);", cloud.view_or_sheet_id));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('Mark',$,IFCLABEL('{safe_mark}'),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('Comments',$,IFCTEXT('{safe_comments}'),$);"));
                    extra_lines.push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('PerimeterM',$,IFCLENGTHMEASURE({perim:.4}),$);"));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('AreaM2',$,IFCAREAMEASURE({area:.4}),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_RevisionCloud',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));

                    // Link Revision Cloud to parent Revision IfcDocumentInformation if present
                    let rev_doc_key = format!("REV-{rev_num}").to_ascii_uppercase();
                    if let Some(&dinfo_sid) = existing_doc_info_sid_by_id.get(&rev_doc_key) {
                        let drel = alloc();
                        let dguid = alloc_unique_guid(cloud.id, "revcraft-w14-rev-cloud-doc");
                        extra_lines.push(format!(
                            "#{drel}=IFCRELASSOCIATESDOCUMENT('{dguid}',$,'RevisionCloudDocument',$,(#{asid}),#{dinfo_sid});"
                        ));
                    }
                }

                // 22c. MEP Fitting Hydraulics (RevCraft_MepFittingHydraulics + Pressure/Velocity units)
                let mut need_pressure_unit_w14 = false;
                let mut need_velocity_unit_w14 = false;
                for hyd in &writer.mep_fitting_hydraulics {
                    let Some(&fit_sid) = elem_step_by_rvt_id.get(&hyd.fitting_id) else {
                        continue;
                    };
                    if existing_elem_psets.get(&fit_sid).is_some_and(|s| s.contains("RevCraft_MepFittingHydraulics")) {
                        continue;
                    }
                    let kind_str = format!("{:?}", hyd.kind);
                    let k_val = if hyd.loss_coefficient_k.is_finite() { hyd.loss_coefficient_k } else { 0.0 };
                    let eq_scaled = hyd.equivalent_length_m * len_scale_from_m;
                    let eq_len = if eq_scaled.is_finite() { eq_scaled } else { 0.0 };
                    let flow_lps = if hyd.design_flow_lps.is_finite() { hyd.design_flow_lps } else { 0.0 };
                    let vel_scaled = hyd.velocity_mps * vel_scale_from_mps;
                    let vel_mps = if vel_scaled.is_finite() { vel_scaled } else { 0.0 };
                    let dp_scaled = hyd.pressure_drop_pa * pressure_scale_from_pa;
                    let dp_val = if dp_scaled.is_finite() { dp_scaled } else { 0.0 };
                    let ins_mm = if hyd.insulation_thickness_mm.is_finite() { hyd.insulation_thickness_mm } else { 0.0 };
                    let lin_mm = if hyd.lining_thickness_mm.is_finite() { hyd.lining_thickness_mm } else { 0.0 };

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let p9 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(hyd.fitting_id, "revcraft-w14-mep-hyd-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(hyd.fitting_id, "revcraft-w14-mep-hyd-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('HydraulicKind',$,IFCLABEL('{kind_str}'),$);"));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('SystemId',$,IFCINTEGER({}),$);", hyd.system_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('LossCoefficientK',$,IFCREAL({k_val:.4}),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('EquivalentLength',$,IFCLENGTHMEASURE({eq_len:.4}),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('DesignFlowLps',$,IFCREAL({flow_lps:.4}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('Velocity',$,IFCLINEARVELOCITYMEASURE({vel_mps:.4}),$);"));
                    extra_lines.push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('PressureDrop',$,IFCPRESSUREMEASURE({dp_val:.4}),$);"));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('InsulationThicknessMm',$,IFCREAL({ins_mm:.4}),$);"));
                    extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('LiningThicknessMm',$,IFCREAL({lin_mm:.4}),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_MepFittingHydraulics',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{fit_sid}),#{psid});"));
                    existing_elem_psets.entry(fit_sid).or_default().insert("RevCraft_MepFittingHydraulics".to_string());
                    need_pressure_unit_w14 = true;
                    need_velocity_unit_w14 = true;
                }
                if need_pressure_unit_w14 {
                    ensure_si_unit_prefixed(
                        ".PRESSUREUNIT.",
                        "$",
                        ".PASCAL.",
                        &mut alloc,
                        &mut extra_lines,
                        &mut line_replacements,
                        &mut existing_si_unit_by_type,
                    );
                }
                if need_velocity_unit_w14 && !existing_derived_unit_types.contains(".LINEARVELOCITYUNIT.") {
                    let len_sid = ensure_si_unit_prefixed(
                        ".LENGTHUNIT.",
                        "$",
                        ".METRE.",
                        &mut alloc,
                        &mut extra_lines,
                        &mut line_replacements,
                        &mut existing_si_unit_by_type,
                    );
                    let time_sid = ensure_si_unit_prefixed(
                        ".TIMEUNIT.",
                        "$",
                        ".SECOND.",
                        &mut alloc,
                        &mut extra_lines,
                        &mut line_replacements,
                        &mut existing_si_unit_by_type,
                    );
                    let e_len = alloc();
                    let e_time = alloc();
                    let du_sid = alloc();
                    extra_lines.push(format!("#{e_len}=IFCDERIVEDUNITELEMENT(#{len_sid},1);"));
                    extra_lines.push(format!("#{e_time}=IFCDERIVEDUNITELEMENT(#{time_sid},-1);"));
                    extra_lines.push(format!("#{du_sid}=IFCDERIVEDUNIT((#{e_len},#{e_time}),.LINEARVELOCITYUNIT.,$);"));
                    existing_derived_unit_types.insert(".LINEARVELOCITYUNIT.".to_string());
                    append_unit_to_assignment(du_sid, &mut line_replacements);
                }

                // 22d. Scan-to-BIM Point Clouds (IfcDocumentInformation/Reference + 3D IfcBuildingElementProxy)
                let pc_doc_owner = site_sid.or(bldg_sid).or(project_sid);
                let mut new_pc_sids: Vec<u64> = Vec::new();
                for scan in &writer.point_clouds {
                    let scan_name =
                        if scan.name.trim().is_empty() { format!("Point Cloud {}", scan.id) } else { scan.name.trim().to_string() };
                    let fmt_label = match scan.format {
                        revcraft_rvt_writer::PointCloudFormat::E57 => "ASTM E2807 E57",
                        revcraft_rvt_writer::PointCloudFormat::Las14 => "ASPRS LAS 1.4",
                    };
                    let doc_id = format!("PC-{}", scan.id);
                    let doc_key = doc_id.to_ascii_uppercase();
                    let safe_name = escape_step_string(&scan_name);
                    let safe_path = escape_step_string(scan.source_path.trim());
                    let safe_id = escape_step_string(&doc_id);

                    let mut pc_dref_sid: Option<u64> = existing_doc_ref_sid_by_id.get(&doc_key).copied();
                    if !existing_doc_ref_ids.contains(&doc_key) {
                        let dinfo = alloc();
                        let dref = alloc();
                        extra_lines.push(format!(
                            "#{dinfo}=IFCDOCUMENTINFORMATION('{safe_id}','{safe_name}','Scan-to-BIM Point Cloud ({fmt_label})','{safe_path}','As-Built Scan','Coordination','Site',$,$,$,$,$,'{fmt_label}',$,$,.PUBLIC.,.FINAL.);"
                        ));
                        extra_lines.push(format!("#{dref}=IFCDOCUMENTREFERENCE('{safe_path}','{safe_id}',$,'{safe_name}',#{dinfo});"));
                        existing_doc_ref_ids.insert(doc_key.clone());
                        existing_doc_info_sid_by_id.entry(doc_key.clone()).or_insert(dinfo);
                        existing_doc_ref_sid_by_id.entry(doc_key).or_insert(dref);
                        pc_dref_sid = Some(dref);
                        if let Some(owner_sid) = pc_doc_owner {
                            let rel = alloc();
                            let rguid = alloc_unique_guid(scan.id, "revcraft-w14-pc-doc");
                            extra_lines.push(format!(
                                "#{rel}=IFCRELASSOCIATESDOCUMENT('{rguid}',$,'PointCloudReference',$,(#{owner_sid}),#{dref});"
                            ));
                        }
                    }

                    let tag = format!("REVCRAFT_PC:{}", scan.id);
                    if existing_wave14_tags.contains(&tag) {
                        continue;
                    }
                    let ax = scan.registration.axes;
                    let org = scan.registration.origin_m;
                    let mut min_p = [f64::INFINITY; 3];
                    let mut max_p = [f64::NEG_INFINITY; 3];
                    let mut valid_samples: usize = 0;
                    let mut ground_samples: usize = 0;
                    let mut building_samples: usize = 0;
                    for s in &scan.samples {
                        if !s.position_m.iter().all(|v| v.is_finite()) {
                            continue;
                        }
                        let wx = org[0] + s.position_m[0] * ax[0][0] + s.position_m[1] * ax[1][0] + s.position_m[2] * ax[2][0];
                        let wy = org[1] + s.position_m[0] * ax[0][1] + s.position_m[1] * ax[1][1] + s.position_m[2] * ax[2][1];
                        let wz = org[2] + s.position_m[0] * ax[0][2] + s.position_m[1] * ax[1][2] + s.position_m[2] * ax[2][2];
                        if !wx.is_finite() || !wy.is_finite() || !wz.is_finite() {
                            continue;
                        }
                        valid_samples += 1;
                        if s.classification == 2 {
                            ground_samples += 1;
                        } else if s.classification == 6 {
                            building_samples += 1;
                        }
                        let w = [wx, wy, wz];
                        for k in 0..3 {
                            if w[k] < min_p[k] {
                                min_p[k] = w[k];
                            }
                            if w[k] > max_p[k] {
                                max_p[k] = w[k];
                            }
                        }
                    }
                    let (cx, cy, min_z, dx, dy, dz) = if valid_samples > 0 {
                        let rx = (max_p[0] - min_p[0]).max(0.05);
                        let ry = (max_p[1] - min_p[1]).max(0.05);
                        let rz = (max_p[2] - min_p[2]).max(0.05);
                        (
                            (min_p[0] + max_p[0]) * 0.5,
                            (min_p[1] + max_p[1]) * 0.5,
                            min_p[2],
                            if rx.is_finite() { rx.min(1e5) } else { 1.0 },
                            if ry.is_finite() { ry.min(1e5) } else { 1.0 },
                            if rz.is_finite() { rz.min(1e5) } else { 1.0 },
                        )
                    } else {
                        let ox = if org[0].is_finite() { org[0] } else { 0.0 };
                        let oy = if org[1].is_finite() { org[1] } else { 0.0 };
                        let oz = if org[2].is_finite() { org[2] } else { 0.0 };
                        (ox, oy, oz, 1.0, 1.0, 1.0)
                    };
                    let (cx, cy, min_z) = (
                        if cx.is_finite() { cx } else { 0.0 },
                        if cy.is_finite() { cy } else { 0.0 },
                        if min_z.is_finite() { min_z } else { 0.0 },
                    );

                    let (pl_arg, pds_arg) = if let Some(ctx_id) = geom_ctx_id {
                        let dir_z = *w14_dir_z_sid.get_or_insert_with(|| {
                            let d = alloc();
                            extra_lines.push(format!("#{d}=IFCDIRECTION((0.,0.,1.));"));
                            d
                        });
                        let origin_ax = *w14_origin_ax_sid.get_or_insert_with(|| {
                            let pt0 = alloc();
                            let ax0 = alloc();
                            extra_lines.push(format!("#{pt0}=IFCCARTESIANPOINT((0.,0.,0.));"));
                            extra_lines.push(format!("#{ax0}=IFCAXIS2PLACEMENT3D(#{pt0},$,$);"));
                            ax0
                        });
                        let pt_sid = alloc();
                        let ax_sid = alloc();
                        let pl_sid = alloc();
                        let rel_pl = bldg_pl_candidate.map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());
                        extra_lines.push(format!("#{pt_sid}=IFCCARTESIANPOINT(({cx:.4},{cy:.4},{min_z:.4}));"));
                        extra_lines.push(format!("#{ax_sid}=IFCAXIS2PLACEMENT3D(#{pt_sid},$,$);"));
                        extra_lines.push(format!("#{pl_sid}=IFCLOCALPLACEMENT({rel_pl},#{ax_sid});"));
                        let prof = alloc();
                        let solid = alloc();
                        let srep = alloc();
                        let pds = alloc();
                        extra_lines.push(format!("#{prof}=IFCRECTANGLEPROFILEDEF(.AREA.,'{safe_id}',$,{dx:.4},{dy:.4});"));
                        extra_lines.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},#{origin_ax},#{dir_z},{dz:.4});"));
                        extra_lines.push(format!("#{srep}=IFCSHAPEREPRESENTATION(#{ctx_id},'Body','SweptSolid',(#{solid}));"));
                        extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{srep}));"));
                        (format!("#{pl_sid}"), format!("#{pds}"))
                    } else {
                        ("$".to_string(), "$".to_string())
                    };

                    let safe_tag = escape_step_string(&tag);
                    let proxy_sid = alloc();
                    let proxy_guid = alloc_unique_guid(scan.id, "revcraft-w14-pc-proxy");
                    extra_lines.push(format!(
                        "#{proxy_sid}=IFCGEOGRAPHICELEMENT('{proxy_guid}',$,'{safe_name}','{fmt_label} Point Cloud Bounds','PointCloudScan',{pl_arg},{pds_arg},'{safe_tag}',.USERDEFINED.);"
                    ));
                    existing_wave14_tags.insert(tag);
                    new_pc_sids.push(proxy_sid);

                    let vox = if scan.voxel_size_m.is_finite() { scan.voxel_size_m } else { 0.05 };
                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let p9 = alloc();
                    let p10 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(scan.id, "revcraft-w14-pc-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(scan.id, "revcraft-w14-pc-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('ScanId',$,IFCINTEGER({}),$);", scan.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ScanFormat',$,IFCLABEL('{fmt_label}'),$);"));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('SourcePath',$,IFCTEXT('{safe_path}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('VoxelSizeM',$,IFCLENGTHMEASURE({vox:.4}),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('SampleCount',$,IFCCOUNTMEASURE({valid_samples}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('GroundSampleCount',$,IFCCOUNTMEASURE({ground_samples}),$);"));
                    extra_lines
                        .push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('BuildingSampleCount',$,IFCCOUNTMEASURE({building_samples}),$);"));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('BboxSizeXM',$,IFCLENGTHMEASURE({dx:.4}),$);"));
                    extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('BboxSizeYM',$,IFCLENGTHMEASURE({dy:.4}),$);"));
                    extra_lines.push(format!("#{p10}=IFCPROPERTYSINGLEVALUE('BboxSizeZM',$,IFCLENGTHMEASURE({dz:.4}),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_PointCloudScan',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9},#{p10}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{proxy_sid}),#{psid});"));

                    if let Some(dref_sid) = pc_dref_sid {
                        let drel = alloc();
                        let dguid = alloc_unique_guid(scan.id, "revcraft-w14-pc-proxy-doc");
                        extra_lines.push(format!(
                            "#{drel}=IFCRELASSOCIATESDOCUMENT('{dguid}',$,'PointCloudBoundsDocument',$,(#{proxy_sid}),#{dref_sid});"
                        ));
                    }
                }
                if !new_pc_sids.is_empty()
                    && let Some(c_sid) = pad_container_sid
                {
                    let csv = new_pc_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rel = alloc();
                    let rguid = alloc_unique_guid(new_pc_sids[0] as u32, "revcraft-w14-pc-contain");
                    extra_lines
                        .push(format!("#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rguid}',$,'PointCloudScans',$,({csv}),#{c_sid});"));
                }

                // 22e. Title Blocks (IfcGroup + RevCraft_TitleBlock), Annotation Tags & Dimensions (IfcAnnotation)
                for tb in &writer.title_blocks {
                    let gname = format!("TitleBlock:{}:{}", tb.sheet_id, tb.id);
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let safe_fam = escape_step_string(tb.family_name.trim());
                    let safe_type = escape_step_string(tb.type_name.trim());
                    let paper_str = format!("{:?}", tb.paper_size);
                    let w_mm = if tb.width_mm.is_finite() { tb.width_mm } else { 0.0 };
                    let h_mm = if tb.height_mm.is_finite() { tb.height_mm } else { 0.0 };
                    let safe_drawn = escape_step_string(tb.drawn_by.trim());
                    let safe_chk = escape_step_string(tb.checked_by.trim());
                    let safe_des = escape_step_string(tb.designed_by.trim());
                    let safe_app = escape_step_string(tb.approved_by.trim());
                    let safe_date = escape_step_string(tb.issue_date.trim());
                    let safe_pnum = escape_step_string(tb.project_number.trim());
                    let safe_scale = escape_step_string(tb.scale_label.trim());

                    let gsid = alloc();
                    let gguid = alloc_unique_guid(tb.id, "revcraft-w14-titleblock");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','{safe_fam} - {safe_type}','TitleBlock');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let p9 = alloc();
                    let p10 = alloc();
                    let p11 = alloc();
                    let p12 = alloc();
                    let p13 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(tb.id, "revcraft-w14-titleblock-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(tb.id, "revcraft-w14-titleblock-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('SheetId',$,IFCINTEGER({}),$);", tb.sheet_id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('FamilyName',$,IFCLABEL('{safe_fam}'),$);"));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('TypeName',$,IFCLABEL('{safe_type}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('PaperSize',$,IFCLABEL('{paper_str}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('WidthMm',$,IFCREAL({w_mm:.2}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('HeightMm',$,IFCREAL({h_mm:.2}),$);"));
                    extra_lines.push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('DrawnBy',$,IFCLABEL('{safe_drawn}'),$);"));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('CheckedBy',$,IFCLABEL('{safe_chk}'),$);"));
                    extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('DesignedBy',$,IFCLABEL('{safe_des}'),$);"));
                    extra_lines.push(format!("#{p10}=IFCPROPERTYSINGLEVALUE('ApprovedBy',$,IFCLABEL('{safe_app}'),$);"));
                    extra_lines.push(format!("#{p11}=IFCPROPERTYSINGLEVALUE('IssueDate',$,IFCLABEL('{safe_date}'),$);"));
                    extra_lines.push(format!("#{p12}=IFCPROPERTYSINGLEVALUE('ProjectNumber',$,IFCIDENTIFIER('{safe_pnum}'),$);"));
                    extra_lines.push(format!("#{p13}=IFCPROPERTYSINGLEVALUE('ScaleLabel',$,IFCLABEL('{safe_scale}'),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_TitleBlock',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9},#{p10},#{p11},#{p12},#{p13}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                for tag_spec in &writer.annotation_tags {
                    let aname = format!("Annotation Tag {}", tag_spec.id);
                    let aname_lc = aname.to_ascii_lowercase();
                    if existing_annotation_names_lc.contains(&aname_lc) {
                        continue;
                    }
                    let safe_aname = escape_step_string(&aname);
                    let safe_lbl = escape_step_string(tag_spec.label_text.trim());
                    let orient_str = format!("{:?}", tag_spec.orientation);
                    let leader_bool = if tag_spec.has_leader { ".T." } else { ".F." };
                    let asid = alloc();
                    let aguid = alloc_unique_guid(tag_spec.id, "revcraft-w14-annot-tag");
                    extra_lines.push(format!("#{asid}=IFCANNOTATION('{aguid}',$,'{safe_aname}','{safe_lbl}','AnnotationTag',$,$);"));
                    existing_annotation_names_lc.insert(aname_lc);
                    new_annot_sids.push(asid);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(tag_spec.id, "revcraft-w14-annot-tag-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(tag_spec.id, "revcraft-w14-annot-tag-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('TagId',$,IFCINTEGER({}),$);", tag_spec.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", tag_spec.view_id));
                    extra_lines
                        .push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('HostElementId',$,IFCINTEGER({}),$);", tag_spec.host_element_id));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('LabelText',$,IFCLABEL('{safe_lbl}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('HasLeader',$,IFCBOOLEAN({leader_bool}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('Orientation',$,IFCLABEL('{orient_str}'),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_AnnotationTag',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));
                }

                for dim in &writer.dimensions {
                    let aname = format!("Dimension {}", dim.id);
                    let aname_lc = aname.to_ascii_lowercase();
                    if existing_annotation_names_lc.contains(&aname_lc) {
                        continue;
                    }
                    let safe_aname = escape_step_string(&aname);
                    let kind_str = format!("{:?}", dim.kind);
                    let locked_bool = if dim.locked { ".T." } else { ".F." };
                    let total_val: f64 = dim.measured_values.iter().copied().filter(|v| v.is_finite()).sum();
                    let total_val = if total_val.is_finite() { total_val } else { 0.0 };
                    let asid = alloc();
                    let aguid = alloc_unique_guid(dim.id, "revcraft-w14-dim");
                    extra_lines.push(format!("#{asid}=IFCANNOTATION('{aguid}',$,'{safe_aname}','{kind_str} Dimension','Dimension',$,$);"));
                    existing_annotation_names_lc.insert(aname_lc);
                    new_annot_sids.push(asid);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(dim.id, "revcraft-w14-dim-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(dim.id, "revcraft-w14-dim-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('DimensionId',$,IFCINTEGER({}),$);", dim.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", dim.view_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('DimensionKind',$,IFCLABEL('{kind_str}'),$);"));
                    extra_lines.push(format!(
                        "#{p4}=IFCPROPERTYSINGLEVALUE('SegmentCount',$,IFCCOUNTMEASURE({}),$);",
                        dim.measured_values.len().max(dim.segments.len())
                    ));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('TotalMeasuredValue',$,IFCREAL({total_val:.4}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('Locked',$,IFCBOOLEAN({locked_bool}),$);"));
                    extra_lines
                        .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_Dimension',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));
                }

                if !new_annot_sids.is_empty()
                    && let Some(c_sid) = annot_container_sid
                {
                    let csv = new_annot_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rel = alloc();
                    let rguid = alloc_unique_guid(new_annot_sids[0] as u32, "revcraft-w14-annot-contain");
                    extra_lines.push(format!("#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rguid}',$,'Annotations',$,({csv}),#{c_sid});"));
                }
            }

            // 23. Wave 15 (~92% -> ~95% Revit parity):
            //     23a Electrical Panels & Circuit Loads (IfcElectricDistributionBoard 3D + IfcDistributionSystem .ELECTRICAL. + NEC 80% summary & circuit groups),
            //     23b 2D Detailing & Graphics (FilledRegion / DetailLine / DetailComponent IfcAnnotation + Curve2D footprints),
            //     23c Views, Sheets (IfcDocumentInformation/Reference WR1), View Templates, View Filters, Color Fill Schemes & Coordination Views,
            //     23d Custom Schedules (RevCraft_ScheduleDefinition),
            //     23e Parametric Family Formulas & Constraints (ISO 16739-1 IfcMetric + IfcRelAssociatesConstraint).
            if !writer.electrical_circuit_loads.is_empty()
                || !writer.filled_regions.is_empty()
                || !writer.detail_lines.is_empty()
                || !writer.detail_components.is_empty()
                || !writer.views.is_empty()
                || !writer.sheets.is_empty()
                || !writer.view_templates.is_empty()
                || !writer.view_filters.is_empty()
                || !writer.color_fill_schemes.is_empty()
                || !writer.coordination_views.is_empty()
                || !writer.schedules.is_empty()
                || !writer.family_formulas.is_empty()
                || !writer.family_constraints.is_empty()
            {
                let len_scale_from_m = match existing_si_unit_by_type.get(".LENGTHUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".METRE.") => {
                        let s = 1.0 / si_prefix_factor(pre);
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                    _ => 1.0,
                };
                let area_scale_from_m2 = match existing_si_unit_by_type.get(".AREAUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".SQUARE_METRE.") => {
                        let pf = si_prefix_factor(pre);
                        let s = 1.0 / (pf * pf);
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                    _ => {
                        let s = len_scale_from_m * len_scale_from_m;
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                };
                let fnv1a_u32 = |s: &str| -> u32 {
                    let mut h: u32 = 0x811c_9dc5;
                    for b in s.as_bytes() {
                        h ^= *b as u32;
                        h = h.wrapping_mul(0x0100_0193);
                    }
                    h.max(1)
                };

                // 23a. Electrical Panels & Circuit Loads (NEC 80% continuous-load check)
                if !writer.electrical_circuit_loads.is_empty() {
                    ensure_si_unit_prefixed(
                        ".ELECTRICCURRENTUNIT.",
                        "$",
                        ".AMPERE.",
                        &mut alloc,
                        &mut extra_lines,
                        &mut line_replacements,
                        &mut existing_si_unit_by_type,
                    );
                    ensure_si_unit_prefixed(
                        ".ELECTRICVOLTAGEUNIT.",
                        "$",
                        ".VOLT.",
                        &mut alloc,
                        &mut extra_lines,
                        &mut line_replacements,
                        &mut existing_si_unit_by_type,
                    );
                    ensure_si_unit_prefixed(
                        ".POWERUNIT.",
                        "$",
                        ".WATT.",
                        &mut alloc,
                        &mut extra_lines,
                        &mut line_replacements,
                        &mut existing_si_unit_by_type,
                    );
                    let current_scale_from_a = match existing_si_unit_by_type.get(".ELECTRICCURRENTUNIT.") {
                        Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".AMPERE.") => {
                            let s = 1.0 / si_prefix_factor(pre);
                            if s.is_finite() && s > 0.0 { s } else { 1.0 }
                        }
                        _ => 1.0,
                    };
                    let voltage_scale_from_v = match existing_si_unit_by_type.get(".ELECTRICVOLTAGEUNIT.") {
                        Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".VOLT.") => {
                            let s = 1.0 / si_prefix_factor(pre);
                            if s.is_finite() && s > 0.0 { s } else { 1.0 }
                        }
                        _ => 1.0,
                    };
                    let power_scale_from_w = match existing_si_unit_by_type.get(".POWERUNIT.") {
                        Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".WATT.") => {
                            let s = 1.0 / si_prefix_factor(pre);
                            if s.is_finite() && s > 0.0 { s } else { 1.0 }
                        }
                        _ => 1.0,
                    };
                    let scale_finite = |val: f64, factor: f64| -> f64 {
                        let v = val * factor;
                        if v.is_finite() { v } else { 0.0 }
                    };

                    let mut panels: BTreeMap<String, (String, Vec<&revcraft_rvt_writer::ElectricalCircuitLoadSpec>)> = BTreeMap::new();
                    for c in &writer.electrical_circuit_loads {
                        let trimmed = c.panel_name.trim();
                        let lc = trimmed.to_ascii_lowercase();
                        panels.entry(lc).or_insert_with(|| (trimmed.to_string(), Vec::new())).1.push(c);
                    }
                    let panel_container_sid = default_storey_sid.or(bldg_sid).or(site_sid);
                    let mut new_panel_sids: Vec<u64> = Vec::new();
                    let mut first_panel_seed: Option<u32> = None;
                    let rel_pl_tok = default_storey_pl_id.or(bldg_pl_id).map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());

                    for (panel_idx, (panel_lc, (panel_name, circuits))) in panels.into_iter().enumerate() {
                        let panel_tag_lc = format!("revcraft_panel:{panel_lc}");
                        if existing_wave15_panel_tags.contains(&panel_tag_lc) {
                            continue;
                        }
                        let panel_tag = format!("REVCRAFT_PANEL:{panel_lc}");
                        let safe_panel = escape_step_string(&panel_name);
                        let safe_tag = escape_step_string(&panel_tag);
                        let seed = circuits.first().map(|c| c.id).unwrap_or(panel_idx as u32 + 1);
                        if first_panel_seed.is_none() {
                            first_panel_seed = Some(seed);
                        }

                        let (pl_arg, pds_arg) = if let Some(ctx_id) = geom_ctx_id {
                            let px = (panel_idx as f64) * 1.2 * len_scale_from_m;
                            let py = 0.0_f64;
                            let pz = 1.2 * len_scale_from_m;
                            let w_dim = 0.50 * len_scale_from_m;
                            let d_dim = 0.15 * len_scale_from_m;
                            let h_dim = 0.90 * len_scale_from_m;
                            if px.is_finite() && pz.is_finite() && w_dim.is_finite() && d_dim.is_finite() && h_dim.is_finite() {
                                let pt = alloc();
                                let ax3 = alloc();
                                let pl = alloc();
                                let prof = alloc();
                                let dir = alloc();
                                let solid = alloc();
                                let rep = alloc();
                                let pds = alloc();
                                extra_lines.push(format!("#{pt}=IFCCARTESIANPOINT(({px:.4},{py:.4},{pz:.4}));"));
                                extra_lines.push(format!("#{ax3}=IFCAXIS2PLACEMENT3D(#{pt},$,$);"));
                                extra_lines.push(format!("#{pl}=IFCLOCALPLACEMENT({rel_pl_tok},#{ax3});"));
                                extra_lines.push(format!("#{prof}=IFCRECTANGLEPROFILEDEF(.AREA.,'{safe_panel}',$,{w_dim:.4},{d_dim:.4});"));
                                extra_lines.push(format!("#{dir}=IFCDIRECTION((0.,0.,1.));"));
                                extra_lines.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},$,#{dir},{h_dim:.4});"));
                                extra_lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{ctx_id},'Body','SweptSolid',(#{solid}));"));
                                extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
                                (format!("#{pl}"), format!("#{pds}"))
                            } else {
                                ("$".to_string(), "$".to_string())
                            }
                        } else {
                            ("$".to_string(), "$".to_string())
                        };

                        let board_sid = alloc();
                        let bguid = alloc_unique_guid(seed, "revcraft-w15-panelboard");
                        extra_lines.push(format!(
                            "#{board_sid}=IFCELECTRICDISTRIBUTIONBOARD('{bguid}',$,'Panel {safe_panel}','Electrical Panelboard','Panelboard',{pl_arg},{pds_arg},'{safe_tag}',.DISTRIBUTIONBOARD.);"
                        ));
                        existing_wave15_panel_tags.insert(panel_tag_lc);
                        new_panel_sids.push(board_sid);

                        let sys_name = format!("Electrical Panel {panel_name}");
                        let sys_name_lc = sys_name.to_ascii_lowercase();
                        if !existing_dist_sys_names_lc.contains(&sys_name_lc) {
                            let safe_sys = escape_step_string(&sys_name);
                            let sys_sid = alloc();
                            let sguid = alloc_unique_guid(seed, "revcraft-w15-elec-sys");
                            let rel_sys = alloc();
                            let rsguid = alloc_unique_guid(seed, "revcraft-w15-elec-sys-rel");
                            extra_lines.push(format!(
                                "#{sys_sid}=IFCDISTRIBUTIONSYSTEM('{sguid}',$,'{safe_sys}','NEC Panel Distribution',$,'{safe_sys}',.ELECTRICAL.);"
                            ));
                            extra_lines.push(format!(
                                "#{rel_sys}=IFCRELASSIGNSTOGROUP('{rsguid}',$,'PanelToElectricalSystem',$,(#{board_sid}),$,#{sys_sid});"
                            ));
                            existing_dist_sys_names_lc.insert(sys_name_lc);
                        }

                        let mut total_connected_va = 0.0_f64;
                        let mut total_demand_va = 0.0_f64;
                        let mut total_real_w = 0.0_f64;
                        let mut overloaded_count: usize = 0;

                        for c in &circuits {
                            let apparent =
                                if c.apparent_load_va.is_finite() && c.apparent_load_va >= 0.0 { c.apparent_load_va } else { 0.0 };
                            let df = if c.demand_factor.is_finite() && c.demand_factor >= 0.0 && c.demand_factor <= 1.0 {
                                c.demand_factor
                            } else {
                                1.0
                            };
                            let pf = if c.power_factor.is_finite() && c.power_factor > 0.0 && c.power_factor <= 1.0 {
                                c.power_factor
                            } else {
                                1.0
                            };
                            let demand_va = {
                                let v = apparent * df;
                                if v.is_finite() { v } else { 0.0 }
                            };
                            let real_w = {
                                let v = demand_va * pf;
                                if v.is_finite() { v } else { 0.0 }
                            };
                            let denom = if c.phases == 3 { c.voltage_v * 3.0_f64.sqrt() } else { c.voltage_v };
                            let current_a = if denom.is_finite() && denom > 0.0 {
                                let v = demand_va / denom;
                                if v.is_finite() { v } else { 0.0 }
                            } else {
                                0.0
                            };
                            let util_pct = if c.breaker_rating_a.is_finite() && c.breaker_rating_a > 0.0 {
                                let u = (current_a / c.breaker_rating_a) * 100.0;
                                if u.is_finite() { u } else { 0.0 }
                            } else {
                                0.0
                            };
                            let overload = util_pct > 80.0;
                            if overload {
                                overloaded_count += 1;
                            }
                            if (total_connected_va + apparent).is_finite() {
                                total_connected_va += apparent;
                            }
                            if (total_demand_va + demand_va).is_finite() {
                                total_demand_va += demand_va;
                            }
                            if (total_real_w + real_w).is_finite() {
                                total_real_w += real_w;
                            }

                            let cname = format!("Electrical Circuit {} ({})", c.id, c.circuit_number.trim());
                            let cname_lc = cname.to_ascii_lowercase();
                            if existing_group_names_lc.contains(&cname_lc) {
                                continue;
                            }
                            let safe_cname = escape_step_string(&cname);
                            let safe_cnum = escape_step_string(c.circuit_number.trim());
                            let safe_desc = escape_step_string(c.description.trim());
                            let safe_awg = escape_step_string(c.wire_size_awg.trim());
                            let volts = if c.voltage_v.is_finite() && c.voltage_v > 0.0 { c.voltage_v } else { 0.0 };
                            let brk = if c.breaker_rating_a.is_finite() && c.breaker_rating_a > 0.0 { c.breaker_rating_a } else { 0.0 };
                            let ov_bool = if overload { ".T." } else { ".F." };
                            let volts_out = scale_finite(volts, voltage_scale_from_v);
                            let apparent_out = scale_finite(apparent, power_scale_from_w);
                            let demand_out = scale_finite(demand_va, power_scale_from_w);
                            let real_w_out = scale_finite(real_w, power_scale_from_w);
                            let current_out = scale_finite(current_a, current_scale_from_a);
                            let brk_out = scale_finite(brk, current_scale_from_a);

                            let gsid = alloc();
                            let gguid = alloc_unique_guid(c.id, "revcraft-w15-circuit-grp");
                            let rgrp = alloc();
                            let rgguid = alloc_unique_guid(c.id, "revcraft-w15-circuit-assign");
                            extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_cname}','{safe_desc}','ElectricalCircuit');"));
                            extra_lines.push(format!(
                                "#{rgrp}=IFCRELASSIGNSTOGROUP('{rgguid}',$,'CircuitPanelBoard',$,(#{board_sid}),$,#{gsid});"
                            ));
                            existing_group_names_lc.insert(cname_lc);

                            let p1 = alloc();
                            let p2 = alloc();
                            let p3 = alloc();
                            let p4 = alloc();
                            let p5 = alloc();
                            let p6 = alloc();
                            let p7 = alloc();
                            let p8 = alloc();
                            let p9 = alloc();
                            let p10 = alloc();
                            let p11 = alloc();
                            let p12 = alloc();
                            let p13 = alloc();
                            let psid = alloc();
                            let pguid = alloc_unique_guid(c.id, "revcraft-w15-circuit-pset");
                            let prel = alloc();
                            let prguid = alloc_unique_guid(c.id, "revcraft-w15-circuit-relpset");
                            extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('CircuitId',$,IFCINTEGER({}),$);", c.id));
                            extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('PanelName',$,IFCLABEL('{safe_panel}'),$);"));
                            extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('CircuitNumber',$,IFCIDENTIFIER('{safe_cnum}'),$);"));
                            extra_lines
                                .push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('VoltageV',$,IFCELECTRICVOLTAGEMEASURE({volts_out:.2}),$);"));
                            extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('Phases',$,IFCINTEGER({}),$);", c.phases));
                            extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('PowerFactor',$,IFCREAL({pf:.4}),$);"));
                            extra_lines
                                .push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('ApparentLoadVA',$,IFCPOWERMEASURE({apparent_out:.2}),$);"));
                            extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('DemandVA',$,IFCPOWERMEASURE({demand_out:.2}),$);"));
                            extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('RealLoadW',$,IFCPOWERMEASURE({real_w_out:.2}),$);"));
                            extra_lines.push(format!(
                                "#{p10}=IFCPROPERTYSINGLEVALUE('CurrentA',$,IFCELECTRICCURRENTMEASURE({current_out:.3}),$);"
                            ));
                            extra_lines.push(format!(
                                "#{p11}=IFCPROPERTYSINGLEVALUE('BreakerRatingA',$,IFCELECTRICCURRENTMEASURE({brk_out:.2}),$);"
                            ));
                            extra_lines.push(format!("#{p12}=IFCPROPERTYSINGLEVALUE('ContinuousOverload',$,IFCBOOLEAN({ov_bool}),$);"));
                            extra_lines.push(format!("#{p13}=IFCPROPERTYSINGLEVALUE('WireSizeAWG',$,IFCLABEL('{safe_awg}'),$);"));
                            extra_lines.push(format!(
                                "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_ElectricalCircuit',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9},#{p10},#{p11},#{p12},#{p13}));"
                            ));
                            extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                        }

                        let tot_conn_out = scale_finite(total_connected_va, power_scale_from_w);
                        let tot_dem_out = scale_finite(total_demand_va, power_scale_from_w);
                        let tot_real_out = scale_finite(total_real_w, power_scale_from_w);
                        let sp1 = alloc();
                        let sp2 = alloc();
                        let sp3 = alloc();
                        let sp4 = alloc();
                        let sp5 = alloc();
                        let spsid = alloc();
                        let spguid = alloc_unique_guid(seed, "revcraft-w15-panel-pset");
                        let sprel = alloc();
                        let sprguid = alloc_unique_guid(seed, "revcraft-w15-panel-relpset");
                        extra_lines.push(format!("#{sp1}=IFCPROPERTYSINGLEVALUE('CircuitCount',$,IFCCOUNTMEASURE({}),$);", circuits.len()));
                        extra_lines
                            .push(format!("#{sp2}=IFCPROPERTYSINGLEVALUE('TotalConnectedVA',$,IFCPOWERMEASURE({tot_conn_out:.2}),$);"));
                        extra_lines.push(format!("#{sp3}=IFCPROPERTYSINGLEVALUE('TotalDemandVA',$,IFCPOWERMEASURE({tot_dem_out:.2}),$);"));
                        extra_lines
                            .push(format!("#{sp4}=IFCPROPERTYSINGLEVALUE('TotalRealLoadW',$,IFCPOWERMEASURE({tot_real_out:.2}),$);"));
                        extra_lines.push(format!(
                            "#{sp5}=IFCPROPERTYSINGLEVALUE('OverloadedCircuitCount',$,IFCCOUNTMEASURE({overloaded_count}),$);"
                        ));
                        extra_lines.push(format!(
                            "#{spsid}=IFCPROPERTYSET('{spguid}',$,'RevCraft_ElectricalPanelSummary',$,(#{sp1},#{sp2},#{sp3},#{sp4},#{sp5}));"
                        ));
                        extra_lines.push(format!("#{sprel}=IFCRELDEFINESBYPROPERTIES('{sprguid}',$,$,$,(#{board_sid}),#{spsid});"));
                    }

                    if !new_panel_sids.is_empty()
                        && let Some(c_sid) = panel_container_sid
                    {
                        let csv = new_panel_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let rel = alloc();
                        let rguid = alloc_unique_guid(first_panel_seed.unwrap_or(1), "revcraft-w15-panel-contain");
                        extra_lines
                            .push(format!("#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rguid}',$,'ElectricalPanels',$,({csv}),#{c_sid});"));
                    }
                }

                // 23b. 2D Detailing & Graphics (Filled Regions, Detail Lines, Detail Components)
                let annot_container_sid_w15 = default_storey_sid.or(bldg_sid).or(site_sid);
                let mut new_w15_annot_sids: Vec<u64> = Vec::new();
                let mut first_annot_domain_id: Option<u32> = None;
                let rel_pl_tok_w15 = default_storey_pl_id.or(bldg_pl_id).map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());
                let mut w15_shared_annot_pl_sid: Option<u64> = None;
                let mut ensure_w15_annot_pl = |alloc: &mut dyn FnMut() -> u64, extra_lines: &mut Vec<String>| -> u64 {
                    if let Some(pl) = w15_shared_annot_pl_sid {
                        return pl;
                    }
                    let orig = alloc();
                    let ax3 = alloc();
                    let pl = alloc();
                    extra_lines.push(format!("#{orig}=IFCCARTESIANPOINT((0.,0.,0.));"));
                    extra_lines.push(format!("#{ax3}=IFCAXIS2PLACEMENT3D(#{orig},$,$);"));
                    extra_lines.push(format!("#{pl}=IFCLOCALPLACEMENT({rel_pl_tok_w15},#{ax3});"));
                    w15_shared_annot_pl_sid = Some(pl);
                    pl
                };

                for fr in &writer.filled_regions {
                    let prefix = if fr.is_masking { "Masking Region" } else { "Filled Region" };
                    let aname = format!("{prefix} {}", fr.id);
                    let aname_lc = aname.to_ascii_lowercase();
                    if existing_annotation_names_lc.contains(&aname_lc) {
                        continue;
                    }
                    let safe_aname = escape_step_string(&aname);
                    let safe_name = escape_step_string(fr.name.trim());
                    let safe_pat = escape_step_string(fr.pattern_name.trim());
                    let obj_type = if fr.is_masking { "MaskingRegion" } else { "FilledRegion" };
                    let pat_kind = format!("{:?}", fr.pattern_kind);
                    let mask_b = if fr.is_masking { ".T." } else { ".F." };
                    let opaq_b = if fr.background_opaque { ".T." } else { ".F." };
                    let fg_hex = format!("#{:02X}{:02X}{:02X}", fr.foreground_color[0], fr.foreground_color[1], fr.foreground_color[2]);

                    let outer = dedup_2d_pts(&fr.outer_loop_xy_m);
                    let mut outer_area_m2 = 0.0_f64;
                    if outer.len() >= 3 {
                        let mut acc = 0.0_f64;
                        for i in 0..outer.len() {
                            let a = outer[i];
                            let b = outer[(i + 1) % outer.len()];
                            acc += a[0] * b[1] - b[0] * a[1];
                        }
                        let a = 0.5 * acc.abs();
                        if a.is_finite() {
                            outer_area_m2 = a;
                        }
                    }
                    let outer_area_scaled = {
                        let v = outer_area_m2 * area_scale_from_m2;
                        if v.is_finite() { v } else { 0.0 }
                    };

                    let mut emitted_void_count: usize = 0;
                    let (pl_arg, pds_arg) = if outer.len() >= 3
                        && let Some(ctx_id) = geom_ctx_id
                    {
                        let mut poly_sids: Vec<u64> = Vec::new();
                        let mut emit_loop = |pts: &[[f64; 2]]| -> bool {
                            if pts.len() < 3 {
                                return false;
                            }
                            let mut scaled: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
                            for p in pts {
                                let sx = p[0] * len_scale_from_m;
                                let sy = p[1] * len_scale_from_m;
                                if !sx.is_finite() || !sy.is_finite() {
                                    return false;
                                }
                                scaled.push([sx, sy]);
                            }
                            let mut cp_sids: Vec<u64> = Vec::with_capacity(scaled.len() + 1);
                            for [sx, sy] in scaled {
                                let cid = alloc();
                                extra_lines.push(format!("#{cid}=IFCCARTESIANPOINT(({sx:.4},{sy:.4}));"));
                                cp_sids.push(cid);
                            }
                            if let Some(&first) = cp_sids.first() {
                                cp_sids.push(first);
                                let csv = cp_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                                let plid = alloc();
                                extra_lines.push(format!("#{plid}=IFCPOLYLINE(({csv}));"));
                                poly_sids.push(plid);
                                true
                            } else {
                                false
                            }
                        };
                        if emit_loop(&outer) {
                            for vl in &fr.void_loops_xy_m {
                                let vpts = dedup_2d_pts(vl);
                                if emit_loop(&vpts) {
                                    emitted_void_count += 1;
                                }
                            }
                        }
                        if !poly_sids.is_empty() {
                            let pl = ensure_w15_annot_pl(&mut alloc, &mut extra_lines);
                            let rep = alloc();
                            let pds = alloc();
                            let items_csv = poly_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            extra_lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{ctx_id},'FootPrint','Curve2D',({items_csv}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
                            (format!("#{pl}"), format!("#{pds}"))
                        } else {
                            ("$".to_string(), "$".to_string())
                        }
                    } else {
                        ("$".to_string(), "$".to_string())
                    };

                    let asid = alloc();
                    let aguid = alloc_unique_guid(fr.id, "revcraft-w15-filled-region");
                    extra_lines
                        .push(format!("#{asid}=IFCANNOTATION('{aguid}',$,'{safe_aname}','{safe_name}','{obj_type}',{pl_arg},{pds_arg});"));
                    existing_annotation_names_lc.insert(aname_lc);
                    new_w15_annot_sids.push(asid);
                    if first_annot_domain_id.is_none() {
                        first_annot_domain_id = Some(fr.id);
                    }

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let p9 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(fr.id, "revcraft-w15-fr-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(fr.id, "revcraft-w15-fr-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('RegionId',$,IFCINTEGER({}),$);", fr.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", fr.view_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('IsMasking',$,IFCBOOLEAN({mask_b}),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('PatternKind',$,IFCLABEL('{pat_kind}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('PatternName',$,IFCLABEL('{safe_pat}'),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('BackgroundOpaque',$,IFCBOOLEAN({opaq_b}),$);"));
                    extra_lines.push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('OuterArea',$,IFCAREAMEASURE({outer_area_scaled:.4}),$);"));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('VoidLoopCount',$,IFCCOUNTMEASURE({emitted_void_count}),$);"));
                    extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('ForegroundRGB',$,IFCLABEL('{fg_hex}'),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_FilledRegion',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));
                }

                for dl in &writer.detail_lines {
                    let aname = format!("Detail Line {}", dl.id);
                    let aname_lc = aname.to_ascii_lowercase();
                    if existing_annotation_names_lc.contains(&aname_lc) {
                        continue;
                    }
                    let safe_aname = escape_step_string(&aname);
                    let style_str = format!("{:?}", dl.style);
                    let pts_valid = dl.start_xy_m[0].is_finite()
                        && dl.start_xy_m[1].is_finite()
                        && dl.end_xy_m[0].is_finite()
                        && dl.end_xy_m[1].is_finite();
                    let raw_len_m = if pts_valid { dl.length_m() } else { 0.0 };
                    let len_scaled = {
                        let v = raw_len_m * len_scale_from_m;
                        if v.is_finite() { v } else { 0.0 }
                    };

                    let (pl_arg, pds_arg) = if pts_valid
                        && raw_len_m > 1e-9
                        && let Some(ctx_id) = geom_ctx_id
                    {
                        let sx0 = dl.start_xy_m[0] * len_scale_from_m;
                        let sy0 = dl.start_xy_m[1] * len_scale_from_m;
                        let sx1 = dl.end_xy_m[0] * len_scale_from_m;
                        let sy1 = dl.end_xy_m[1] * len_scale_from_m;
                        if sx0.is_finite() && sy0.is_finite() && sx1.is_finite() && sy1.is_finite() {
                            let c0 = alloc();
                            let c1 = alloc();
                            let poly = alloc();
                            let pl = ensure_w15_annot_pl(&mut alloc, &mut extra_lines);
                            let rep = alloc();
                            let pds = alloc();
                            extra_lines.push(format!("#{c0}=IFCCARTESIANPOINT(({sx0:.4},{sy0:.4}));"));
                            extra_lines.push(format!("#{c1}=IFCCARTESIANPOINT(({sx1:.4},{sy1:.4}));"));
                            extra_lines.push(format!("#{poly}=IFCPOLYLINE((#{c0},#{c1}));"));
                            extra_lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{ctx_id},'FootPrint','Curve2D',(#{poly}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
                            (format!("#{pl}"), format!("#{pds}"))
                        } else {
                            ("$".to_string(), "$".to_string())
                        }
                    } else {
                        ("$".to_string(), "$".to_string())
                    };

                    let asid = alloc();
                    let aguid = alloc_unique_guid(dl.id, "revcraft-w15-detail-line");
                    extra_lines.push(format!(
                        "#{asid}=IFCANNOTATION('{aguid}',$,'{safe_aname}','{style_str} Detail Line','DetailLine',{pl_arg},{pds_arg});"
                    ));
                    existing_annotation_names_lc.insert(aname_lc);
                    new_w15_annot_sids.push(asid);
                    if first_annot_domain_id.is_none() {
                        first_annot_domain_id = Some(dl.id);
                    }

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let mut p_list = vec![p1, p2, p3, p4];
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('DetailLineId',$,IFCINTEGER({}),$);", dl.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", dl.view_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('Style',$,IFCLABEL('{style_str}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('Length',$,IFCLENGTHMEASURE({len_scaled:.4}),$);"));
                    if let Some(lw) = dl.line_weight {
                        let p5 = alloc();
                        extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('LineWeight',$,IFCINTEGER({lw}),$);"));
                        p_list.push(p5);
                    }
                    let psid = alloc();
                    let pguid = alloc_unique_guid(dl.id, "revcraft-w15-dl-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(dl.id, "revcraft-w15-dl-rel");
                    let pcsv = p_list.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_DetailLine',$,({pcsv}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));
                }

                for dc in &writer.detail_components {
                    let aname = format!("Detail Component {}", dc.id);
                    let aname_lc = aname.to_ascii_lowercase();
                    if existing_annotation_names_lc.contains(&aname_lc) {
                        continue;
                    }
                    let safe_aname = escape_step_string(&aname);
                    let safe_fam = escape_step_string(dc.family_name.trim());
                    let safe_type = escape_step_string(dc.type_name.trim());
                    let mir_b = if dc.mirrored { ".T." } else { ".F." };
                    let w_scaled = if dc.width_m.is_finite() && dc.width_m > 0.0 {
                        let v = dc.width_m * len_scale_from_m;
                        if v.is_finite() { v } else { 0.0 }
                    } else {
                        0.0
                    };
                    let h_scaled = if dc.height_m.is_finite() && dc.height_m > 0.0 {
                        let v = dc.height_m * len_scale_from_m;
                        if v.is_finite() { v } else { 0.0 }
                    } else {
                        0.0
                    };
                    let rot_deg = if dc.rotation_deg.is_finite() { dc.rotation_deg } else { 0.0 };

                    let (pl_arg, pds_arg) = if dc.origin_m[0].is_finite()
                        && dc.origin_m[1].is_finite()
                        && w_scaled > 1e-9
                        && h_scaled > 1e-9
                        && let Some(ctx_id) = geom_ctx_id
                    {
                        let ox = dc.origin_m[0] * len_scale_from_m;
                        let oy = dc.origin_m[1] * len_scale_from_m;
                        let hw = 0.5 * w_scaled;
                        let hh = 0.5 * h_scaled;
                        let rad = rot_deg.to_radians();
                        let (sn, cs) = rad.sin_cos();
                        let local = [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]];
                        let mut corners: Vec<[f64; 2]> = Vec::with_capacity(4);
                        if ox.is_finite() && oy.is_finite() {
                            for [lx, ly] in local {
                                let gx = ox + lx * cs - ly * sn;
                                let gy = oy + lx * sn + ly * cs;
                                if !gx.is_finite() || !gy.is_finite() {
                                    corners.clear();
                                    break;
                                }
                                corners.push([gx, gy]);
                            }
                        }
                        if corners.len() == 4 {
                            let mut cp_sids: Vec<u64> = Vec::with_capacity(5);
                            for [gx, gy] in corners {
                                let cid = alloc();
                                extra_lines.push(format!("#{cid}=IFCCARTESIANPOINT(({gx:.4},{gy:.4}));"));
                                cp_sids.push(cid);
                            }
                            cp_sids.push(cp_sids[0]);
                            let csv = cp_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let poly = alloc();
                            let pl = ensure_w15_annot_pl(&mut alloc, &mut extra_lines);
                            let rep = alloc();
                            let pds = alloc();
                            extra_lines.push(format!("#{poly}=IFCPOLYLINE(({csv}));"));
                            extra_lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{ctx_id},'FootPrint','Curve2D',(#{poly}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
                            (format!("#{pl}"), format!("#{pds}"))
                        } else {
                            ("$".to_string(), "$".to_string())
                        }
                    } else {
                        ("$".to_string(), "$".to_string())
                    };

                    let asid = alloc();
                    let aguid = alloc_unique_guid(dc.id, "revcraft-w15-detail-comp");
                    extra_lines.push(format!(
                        "#{asid}=IFCANNOTATION('{aguid}',$,'{safe_aname}','{safe_fam}: {safe_type}','DetailComponent',{pl_arg},{pds_arg});"
                    ));
                    existing_annotation_names_lc.insert(aname_lc);
                    new_w15_annot_sids.push(asid);
                    if first_annot_domain_id.is_none() {
                        first_annot_domain_id = Some(dc.id);
                    }

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let p9 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(dc.id, "revcraft-w15-dc-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(dc.id, "revcraft-w15-dc-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('ComponentId',$,IFCINTEGER({}),$);", dc.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", dc.view_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('FamilyName',$,IFCLABEL('{safe_fam}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('TypeName',$,IFCLABEL('{safe_type}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('Width',$,IFCLENGTHMEASURE({w_scaled:.4}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('Height',$,IFCLENGTHMEASURE({h_scaled:.4}),$);"));
                    extra_lines.push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('RotationDeg',$,IFCREAL({rot_deg:.2}),$);"));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('Mirrored',$,IFCBOOLEAN({mir_b}),$);"));
                    extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('DrawOrder',$,IFCINTEGER({}),$);", dc.draw_order));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_DetailComponent',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));
                }

                if !new_w15_annot_sids.is_empty()
                    && let Some(c_sid) = annot_container_sid_w15
                {
                    let csv = new_w15_annot_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    let rel = alloc();
                    let rguid = alloc_unique_guid(first_annot_domain_id.unwrap_or(1), "revcraft-w15-annot-contain");
                    extra_lines
                        .push(format!("#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rguid}',$,'DetailingAnnotations',$,({csv}),#{c_sid});"));
                }

                // 23c. Sheets (IfcDocumentInformation/Reference WR1), Views, View Templates, View Filters, Color Fill Schemes & Coordination Views
                let doc_owner_sid = bldg_sid.or(project_sid).or(site_sid);
                for sht in &writer.sheets {
                    let gname = format!("Sheet {} - {}", sht.sheet_number.trim(), sht.sheet_name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let safe_snum = escape_step_string(sht.sheet_number.trim());
                    let safe_sname = escape_step_string(sht.sheet_name.trim());
                    let safe_tb = escape_step_string(sht.title_block_name.trim());
                    let w_mm = if sht.width_mm.is_finite() && sht.width_mm >= 0.0 { sht.width_mm } else { 0.0 };
                    let h_mm = if sht.height_mm.is_finite() && sht.height_mm >= 0.0 { sht.height_mm } else { 0.0 };

                    let doc_key = format!("SHT-{}", sht.id);
                    let dref_sid = if let Some(&existing_ref) = existing_doc_ref_sid_by_id.get(&doc_key) {
                        existing_ref
                    } else {
                        let dinfo = if let Some(&existing_info) = existing_doc_info_sid_by_id.get(&doc_key) {
                            existing_info
                        } else {
                            let id = alloc();
                            extra_lines.push(format!(
                                "#{id}=IFCDOCUMENTINFORMATION('{doc_key}','{safe_gname}','Drawing Sheet {safe_snum}',$,$,$,$,$,$,$,$,$,$,$,$,$,$);"
                            ));
                            existing_doc_info_sid_by_id.insert(doc_key.clone(), id);
                            id
                        };
                        let dref = alloc();
                        // IFC4 IfcDocumentReference WR1: Name MUST be $ when ReferencedDocument is set.
                        extra_lines.push(format!("#{dref}=IFCDOCUMENTREFERENCE($,'{doc_key}',$,'{safe_gname}',#{dinfo});"));
                        existing_doc_ref_sid_by_id.insert(doc_key.clone(), dref);
                        dref
                    };

                    let gsid = alloc();
                    let gguid = alloc_unique_guid(sht.id, "revcraft-w15-sheet-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','{safe_tb}','DrawingSheet');"));
                    existing_group_names_lc.insert(gname_lc);

                    let drel = alloc();
                    let drguid = alloc_unique_guid(sht.id, "revcraft-w15-sheet-docrel");
                    if let Some(owner) = doc_owner_sid {
                        extra_lines.push(format!(
                            "#{drel}=IFCRELASSOCIATESDOCUMENT('{drguid}',$,'DrawingSheetDocument',$,(#{gsid},#{owner}),#{dref_sid});"
                        ));
                    } else {
                        extra_lines.push(format!(
                            "#{drel}=IFCRELASSOCIATESDOCUMENT('{drguid}',$,'DrawingSheetDocument',$,(#{gsid}),#{dref_sid});"
                        ));
                    }

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(sht.id, "revcraft-w15-sheet-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(sht.id, "revcraft-w15-sheet-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('SheetId',$,IFCINTEGER({}),$);", sht.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('SheetNumber',$,IFCIDENTIFIER('{safe_snum}'),$);"));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('SheetName',$,IFCLABEL('{safe_sname}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('TitleBlockName',$,IFCLABEL('{safe_tb}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('WidthMm',$,IFCREAL({w_mm:.2}),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('HeightMm',$,IFCREAL({h_mm:.2}),$);"));
                    extra_lines
                        .push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('ViewportCount',$,IFCCOUNTMEASURE({}),$);", sht.viewports.len()));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_Sheet',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                for vw in &writer.views {
                    let gname = format!("View {} - {}", vw.id, vw.name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let safe_vname = escape_step_string(vw.name.trim());
                    let kind_str = format!("{:?}", vw.kind);
                    let disc_str = format!("{:?}", vw.discipline);
                    let crop_b = if vw.crop_box_m.is_some() { ".T." } else { ".F." };

                    let gsid = alloc();
                    let gguid = alloc_unique_guid(vw.id, "revcraft-w15-view-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','{kind_str} ({disc_str})','RevitView');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let mut plist = vec![p1, p2, p3, p4, p5, p6];
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", vw.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewName',$,IFCLABEL('{safe_vname}'),$);"));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('ViewKind',$,IFCLABEL('{kind_str}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('Discipline',$,IFCLABEL('{disc_str}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('Scale',$,IFCINTEGER({}),$);", vw.scale));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('HasCropBox',$,IFCBOOLEAN({crop_b}),$);"));
                    if let Some(lid) = vw.level_id {
                        let pl = alloc();
                        extra_lines.push(format!("#{pl}=IFCPROPERTYSINGLEVALUE('LevelId',$,IFCINTEGER({lid}),$);"));
                        plist.push(pl);
                    }
                    if let Some(pid) = vw.phase_id {
                        let pp = alloc();
                        extra_lines.push(format!("#{pp}=IFCPROPERTYSINGLEVALUE('PhaseId',$,IFCINTEGER({pid}),$);"));
                        plist.push(pp);
                    }
                    let psid = alloc();
                    let pguid = alloc_unique_guid(vw.id, "revcraft-w15-view-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(vw.id, "revcraft-w15-view-relpset");
                    let pcsv = plist.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_View',$,({pcsv}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                for vt in &writer.view_templates {
                    let gname = format!("View Template {} - {}", vt.id, vt.name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let dl_str = format!("{:?}", vt.detail_level);
                    let vs_str = format!("{:?}", vt.visual_style);
                    let gsid = alloc();
                    let gguid = alloc_unique_guid(vt.id, "revcraft-w15-vt-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','{dl_str} / {vs_str}','ViewTemplate');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(vt.id, "revcraft-w15-vt-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(vt.id, "revcraft-w15-vt-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('TemplateId',$,IFCINTEGER({}),$);", vt.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('Scale',$,IFCINTEGER({}),$);", vt.scale));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('DetailLevel',$,IFCLABEL('{dl_str}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('VisualStyle',$,IFCLABEL('{vs_str}'),$);"));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('FilterCount',$,IFCCOUNTMEASURE({}),$);", vt.filter_ids.len()));
                    extra_lines.push(format!(
                        "#{p6}=IFCPROPERTYSINGLEVALUE('AppliedViewCount',$,IFCCOUNTMEASURE({}),$);",
                        vt.applied_view_ids.len()
                    ));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_ViewTemplate',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                for vf in &writer.view_filters {
                    let gname = format!("View Filter {} - {}", vf.id, vf.name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let match_b = if vf.match_all { ".T." } else { ".F." };
                    let gsid = alloc();
                    let gguid = alloc_unique_guid(vf.id, "revcraft-w15-vf-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','View Filter','ViewFilter');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(vf.id, "revcraft-w15-vf-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(vf.id, "revcraft-w15-vf-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('FilterId',$,IFCINTEGER({}),$);", vf.id));
                    extra_lines
                        .push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('CategoryCount',$,IFCCOUNTMEASURE({}),$);", vf.categories.len()));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('RuleCount',$,IFCCOUNTMEASURE({}),$);", vf.rules.len()));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('MatchAll',$,IFCBOOLEAN({match_b}),$);"));
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_ViewFilter',$,(#{p1},#{p2},#{p3},#{p4}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                for cf in &writer.color_fill_schemes {
                    let gname = format!("Color Fill Scheme {} - {}", cf.id, cf.name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let safe_param = escape_step_string(cf.parameter_name.trim());
                    let cat_str = format!("{:?}", cf.category);
                    let gsid = alloc();
                    let gguid = alloc_unique_guid(cf.id, "revcraft-w15-cf-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','{cat_str} Color Fill','ColorFillScheme');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(cf.id, "revcraft-w15-cf-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(cf.id, "revcraft-w15-cf-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('SchemeId',$,IFCINTEGER({}),$);", cf.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('Category',$,IFCLABEL('{cat_str}'),$);"));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('ParameterName',$,IFCLABEL('{safe_param}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('SwatchCount',$,IFCCOUNTMEASURE({}),$);", cf.swatches.len()));
                    extra_lines
                        .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_ColorFillScheme',$,(#{p1},#{p2},#{p3},#{p4}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                for cv in &writer.coordination_views {
                    let gname = format!("Coordination View {} - {}", cv.id, cv.name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let tol_scaled = if cv.clearance_tolerance_m.is_finite() && cv.clearance_tolerance_m >= 0.0 {
                        let v = cv.clearance_tolerance_m * len_scale_from_m;
                        if v.is_finite() { v } else { 0.0 }
                    } else {
                        0.0
                    };
                    let gsid = alloc();
                    let gguid = alloc_unique_guid(cv.id, "revcraft-w15-cv-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','BIM Coordination View','CoordinationView');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(cv.id, "revcraft-w15-cv-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(cv.id, "revcraft-w15-cv-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('CoordinationViewId',$,IFCINTEGER({}),$);", cv.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ViewId',$,IFCINTEGER({}),$);", cv.view_id));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('ClearanceTolerance',$,IFCLENGTHMEASURE({tol_scaled:.4}),$);"));
                    extra_lines.push(format!(
                        "#{p4}=IFCPROPERTYSINGLEVALUE('DisciplineCategoryCount',$,IFCCOUNTMEASURE({}),$);",
                        cv.discipline_categories.len()
                    ));
                    extra_lines
                        .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_CoordinationView',$,(#{p1},#{p2},#{p3},#{p4}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                // 23d. Custom Schedules (RevCraft_ScheduleDefinition)
                for sch in &writer.schedules {
                    let gname = format!("Schedule {} - {}", sch.id, sch.name.trim());
                    let gname_lc = gname.to_ascii_lowercase();
                    if existing_group_names_lc.contains(&gname_lc) {
                        continue;
                    }
                    let safe_gname = escape_step_string(&gname);
                    let safe_sname = escape_step_string(sch.name.trim());
                    let cat_str = format!("{:?}", sch.target_category);
                    let field_keys = sch.fields.iter().map(|f| f.key.trim()).collect::<Vec<_>>().join(", ");
                    let safe_keys = escape_step_string(&field_keys);
                    let itemize_b = if sch.itemize_every_instance { ".T." } else { ".F." };
                    let totals_b = if sch.show_grand_totals { ".T." } else { ".F." };

                    let gsid = alloc();
                    let gguid = alloc_unique_guid(sch.id, "revcraft-w15-sched-grp");
                    extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','{cat_str} Schedule','ScheduleDefinition');"));
                    existing_group_names_lc.insert(gname_lc);

                    let p1 = alloc();
                    let p2 = alloc();
                    let p3 = alloc();
                    let p4 = alloc();
                    let p5 = alloc();
                    let p6 = alloc();
                    let p7 = alloc();
                    let p8 = alloc();
                    let p9 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(sch.id, "revcraft-w15-sched-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(sch.id, "revcraft-w15-sched-relpset");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('ScheduleId',$,IFCINTEGER({}),$);", sch.id));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('ScheduleName',$,IFCLABEL('{safe_sname}'),$);"));
                    extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('TargetCategory',$,IFCLABEL('{cat_str}'),$);"));
                    extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('FieldCount',$,IFCCOUNTMEASURE({}),$);", sch.fields.len()));
                    extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('FieldKeys',$,IFCTEXT('{safe_keys}'),$);"));
                    extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('FilterCount',$,IFCCOUNTMEASURE({}),$);", sch.filters.len()));
                    extra_lines.push(format!("#{p7}=IFCPROPERTYSINGLEVALUE('SortCount',$,IFCCOUNTMEASURE({}),$);", sch.sort_by.len()));
                    extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('ItemizeEveryInstance',$,IFCBOOLEAN({itemize_b}),$);"));
                    extra_lines.push(format!("#{p9}=IFCPROPERTYSINGLEVALUE('ShowGrandTotals',$,IFCBOOLEAN({totals_b}),$);"));
                    extra_lines.push(format!(
                        "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_ScheduleDefinition',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8},#{p9}));"
                    ));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                }

                // 23e. Parametric Family Formulas & Constraints (ISO 16739-1 IfcMetric + IfcRelAssociatesConstraint)
                let fallback_constraint_owner = bldg_sid.or(project_sid).or(site_sid);
                for f in &writer.family_formulas {
                    let mname = format!("Formula:{}", f.parameter_name.trim());
                    let mname_lc = mname.to_ascii_lowercase();
                    if existing_metric_names_lc.contains(&mname_lc) {
                        continue;
                    }
                    let safe_mname = escape_step_string(&mname);
                    let safe_expr = escape_step_string(f.expression.trim());
                    let safe_unit = escape_step_string(f.unit_label.trim());
                    let unit_tok = if safe_unit.is_empty() { "$".to_string() } else { format!("'{safe_unit}'") };
                    let msid = alloc();
                    extra_lines.push(format!(
                        "#{msid}=IFCMETRIC('{safe_mname}','{safe_expr}',.HARD.,'RevCraft Family Formula',$,$,$,.EQUALTO.,{unit_tok},IFCTEXT('{safe_expr}'),$);"
                    ));
                    existing_metric_names_lc.insert(mname_lc.clone());
                    if let Some(owner) = fallback_constraint_owner {
                        let rel = alloc();
                        let rguid = alloc_unique_guid(fnv1a_u32(&mname_lc), "revcraft-w15-formula-rel");
                        extra_lines.push(format!(
                            "#{rel}=IFCRELASSOCIATESCONSTRAINT('{rguid}',$,'ParametricFormula',$,(#{owner}),'ParametricFormula',#{msid});"
                        ));
                    }
                }

                for fc in &writer.family_constraints {
                    let base_mname = format!("Constraint:{}:{}", fc.id, fc.name.trim());
                    let safe_param = escape_step_string(fc.parameter_name.trim());
                    let kind_str = format!("{:?}", fc.kind);
                    let grade = if fc.locked { ".HARD." } else { ".ADVISORY." };
                    let mut targets: Vec<u64> =
                        fc.target_element_ids.iter().filter_map(|tid| elem_step_by_rvt_id.get(tid).copied()).collect();
                    targets.sort_unstable();
                    targets.dedup();
                    if targets.is_empty()
                        && let Some(owner) = fallback_constraint_owner
                    {
                        targets.push(owner);
                    }
                    let targets_csv = targets.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");

                    let specs: Vec<(String, &str, String, &str)> = match fc.kind {
                        revcraft_rvt_writer::FamilyConstraintKind::MinMaxBound => {
                            let lo = fc.min_value.filter(|v| v.is_finite());
                            let hi = fc.max_value.filter(|v| v.is_finite());
                            match (lo, hi) {
                                (Some(min_v), Some(max_v)) => vec![
                                    (
                                        format!("{base_mname}:Min"),
                                        ".GREATERTHANOREQUALTO.",
                                        format!("IFCREAL({min_v:.4})"),
                                        "revcraft-w15-constraint-min-rel",
                                    ),
                                    (
                                        format!("{base_mname}:Max"),
                                        ".LESSTHANOREQUALTO.",
                                        format!("IFCREAL({max_v:.4})"),
                                        "revcraft-w15-constraint-max-rel",
                                    ),
                                ],
                                (Some(min_v), None) => {
                                    vec![(
                                        base_mname,
                                        ".GREATERTHANOREQUALTO.",
                                        format!("IFCREAL({min_v:.4})"),
                                        "revcraft-w15-constraint-rel",
                                    )]
                                }
                                (None, Some(max_v)) => {
                                    vec![(base_mname, ".LESSTHANOREQUALTO.", format!("IFCREAL({max_v:.4})"), "revcraft-w15-constraint-rel")]
                                }
                                (None, None) => {
                                    vec![(base_mname, ".EQUALTO.", "$".to_string(), "revcraft-w15-constraint-rel")]
                                }
                            }
                        }
                        _ => {
                            let dv =
                                fc.locked_value.filter(|v| v.is_finite()).map_or_else(|| "$".to_string(), |lv| format!("IFCREAL({lv:.4})"));
                            vec![(base_mname, ".EQUALTO.", dv, "revcraft-w15-constraint-rel")]
                        }
                    };

                    for (mname, bench, data_val, guid_tag) in specs {
                        let mname_lc = mname.to_ascii_lowercase();
                        if existing_metric_names_lc.contains(&mname_lc) {
                            continue;
                        }
                        let safe_mname = escape_step_string(&mname);
                        let msid = alloc();
                        extra_lines.push(format!(
                            "#{msid}=IFCMETRIC('{safe_mname}','{kind_str} on {safe_param}',{grade},'RevCraft Family Constraint',$,$,$,{bench},'{safe_param}',{data_val},$);"
                        ));
                        existing_metric_names_lc.insert(mname_lc);
                        if !targets.is_empty() {
                            let rel = alloc();
                            let rguid = alloc_unique_guid(fc.id, guid_tag);
                            extra_lines.push(format!(
                                "#{rel}=IFCRELASSOCIATESCONSTRAINT('{rguid}',$,'ParametricConstraint',$,({targets_csv}),'{kind_str}',#{msid});"
                            ));
                        }
                    }
                }
            }

            // 24. Wave 16 (~95% -> ~97% Revit parity):
            //     24a MEP Network Port Topology & System Metadata (IfcDistributionPort + IfcRelNests + IfcRelConnectsPorts + IfcDistributionSystem),
            //     24b Worksharing, Worksets & Collaboration History (IfcGroup Worksets + IfcRelAssignsToGroup + RevCraft_WorksharingHistory),
            //     24c Shared & Custom Instance Parameters + Room Identities (RevCraft_SharedParameters / RevCraft_CustomParameters / RevCraft_RoomIdentity),
            //     24d 2D Sketch Lines (IfcAnnotation + Curve2D FootPrint Line/Arc + RevCraft_SketchLine),
            //     24e Parametric Family Type Catalog (IfcGroup + RevCraft_FamilyTypeCatalog).
            let has_w16_worksharing = !writer.worksets.is_empty()
                || !writer.history_episodes.is_empty()
                || !writer.info.worksharing.trim().is_empty()
                || !writer.info.central_model_path.trim().is_empty();
            let has_w16_type_catalog = writer.family_type_catalog.as_ref().is_some_and(|tc| !tc.columns.is_empty() || !tc.rows.is_empty());
            if !writer.mep_system_edges.is_empty()
                || !writer.mep_systems.is_empty()
                || has_w16_worksharing
                || !writer.parameters.is_empty()
                || !writer.room_identities.is_empty()
                || !writer.sketch_lines.is_empty()
                || has_w16_type_catalog
            {
                let len_scale_from_m = match existing_si_unit_by_type.get(".LENGTHUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".METRE.") => {
                        let s = 1.0 / si_prefix_factor(pre);
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                    _ => 1.0,
                };
                let area_scale_from_m2 = match existing_si_unit_by_type.get(".AREAUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".SQUARE_METRE.") => {
                        let pf = si_prefix_factor(pre);
                        let s = 1.0 / (pf * pf);
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                    _ => {
                        let s = len_scale_from_m * len_scale_from_m;
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                };
                let vol_scale_from_m3 = match existing_si_unit_by_type.get(".VOLUMEUNIT.") {
                    Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".CUBIC_METRE.") => {
                        let pf = si_prefix_factor(pre);
                        let s = 1.0 / (pf * pf * pf);
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                    _ => {
                        let s = len_scale_from_m * len_scale_from_m * len_scale_from_m;
                        if s.is_finite() && s > 0.0 { s } else { 1.0 }
                    }
                };
                let fnv1a_u32 = |s: &str| -> u32 {
                    let mut h: u32 = 0x811c_9dc5;
                    for b in s.as_bytes() {
                        h ^= *b as u32;
                        h = h.wrapping_mul(0x0100_0193);
                    }
                    h.max(1)
                };
                let scale_finite = |val: f64, factor: f64| -> f64 {
                    if !val.is_finite() {
                        return 0.0;
                    }
                    let v = val * factor;
                    if v.is_finite() { v } else { 0.0 }
                };

                // 24a. MEP Network Port Topology & System Metadata
                if !writer.mep_system_edges.is_empty() || !writer.mep_systems.is_empty() {
                    let sys_type_by_id: BTreeMap<u32, &revcraft_rvt_writer::MepSystemTypeSpec> =
                        writer.mep_system_types.iter().map(|t| (t.id, t)).collect();
                    let sys_by_id: BTreeMap<u32, &revcraft_rvt_writer::MepSystemSpec> =
                        writer.mep_systems.iter().map(|s| (s.id, s)).collect();
                    let map_mep_cls = |cls: revcraft_rvt_writer::MepSystemClassification| -> (&'static str, &'static str) {
                        use revcraft_rvt_writer::MepSystemClassification as C;
                        match cls {
                            C::SupplyAir | C::ReturnAir | C::OtherAir => (".DUCT.", ".VENTILATION."),
                            C::ExhaustAir => (".DUCT.", ".EXHAUST."),
                            C::DomesticColdWater => (".PIPE.", ".DOMESTICCOLDWATER."),
                            C::DomesticHotWater => (".PIPE.", ".DOMESTICHOTWATER."),
                            C::Sanitary => (".PIPE.", ".DRAINAGE."),
                            C::HydronicSupply | C::HydronicReturn => (".PIPE.", ".HEATING."),
                            C::FireProtection => (".PIPE.", ".FIREPROTECTION."),
                            C::Power => (".CABLE.", ".ELECTRICAL."),
                            C::Lighting => (".CABLE.", ".LIGHTING."),
                            C::Data => (".CABLE.", ".DATA."),
                            C::FireAlarm => (".CABLE.", ".SIGNAL."),
                        }
                    };

                    let mut ports_by_host: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
                    for e in &writer.mep_system_edges {
                        let (Some(&from_sid), Some(&to_sid)) =
                            (elem_step_by_rvt_id.get(&e.from_element_id), elem_step_by_rvt_id.get(&e.to_element_id))
                        else {
                            continue;
                        };
                        if from_sid == to_sid && e.from_port == e.to_port {
                            continue;
                        }
                        let ename =
                            format!("MepEdge:{}:{}:{}->{}:{}", e.system_id, e.from_element_id, e.from_port, e.to_element_id, e.to_port);
                        let ename_lc = ename.to_ascii_lowercase();
                        if existing_connects_ports_names_lc.contains(&ename_lc) {
                            continue;
                        }
                        let (port_predef, sys_enum) = sys_by_id
                            .get(&e.system_id)
                            .and_then(|s| sys_type_by_id.get(&s.type_id))
                            .map(|st| map_mep_cls(st.classification))
                            .unwrap_or((".NOTDEFINED.", ".NOTDEFINED."));
                        let edge_seed = fnv1a_u32(&ename_lc);

                        let src_port = alloc();
                        let src_guid = alloc_unique_guid(edge_seed, "revcraft-w16-mep-srcport");
                        let snk_port = alloc();
                        let snk_guid = alloc_unique_guid(edge_seed, "revcraft-w16-mep-snkport");
                        extra_lines.push(format!(
                            "#{src_port}=IFCDISTRIBUTIONPORT('{src_guid}',$,'Port {}:{}','MEP Source Port','MepConnector',$,$,.SOURCE.,{port_predef},{sys_enum});",
                            e.from_element_id, e.from_port
                        ));
                        extra_lines.push(format!(
                            "#{snk_port}=IFCDISTRIBUTIONPORT('{snk_guid}',$,'Port {}:{}','MEP Sink Port','MepConnector',$,$,.SINK.,{port_predef},{sys_enum});",
                            e.to_element_id, e.to_port
                        ));
                        ports_by_host.entry(from_sid).or_default().push(src_port);
                        ports_by_host.entry(to_sid).or_default().push(snk_port);

                        let safe_ename = escape_step_string(&ename);
                        let conn_sid = alloc();
                        let cguid = alloc_unique_guid(edge_seed, "revcraft-w16-mep-conn");
                        extra_lines.push(format!(
                            "#{conn_sid}=IFCRELCONNECTSPORTS('{cguid}',$,'{safe_ename}','MEP Network Edge',#{src_port},#{snk_port},$);"
                        ));
                        existing_connects_ports_names_lc.insert(ename_lc);

                        if let Some(fl) = e.flow_l_s
                            && fl.is_finite()
                            && fl >= 0.0
                        {
                            let p1 = alloc();
                            let p2 = alloc();
                            let p3 = alloc();
                            let p4 = alloc();
                            let psid = alloc();
                            let pguid = alloc_unique_guid(edge_seed, "revcraft-w16-port-pset");
                            let prel = alloc();
                            let prguid = alloc_unique_guid(edge_seed, "revcraft-w16-port-relpset");
                            extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('SystemId',$,IFCINTEGER({}),$);", e.system_id));
                            extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('FromPort',$,IFCINTEGER({}),$);", e.from_port));
                            extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('ToPort',$,IFCINTEGER({}),$);", e.to_port));
                            extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('FlowLS',$,IFCREAL({fl:.4}),$);"));
                            extra_lines
                                .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_MepPortFlow',$,(#{p1},#{p2},#{p3},#{p4}));"));
                            extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{src_port}),#{psid});"));
                        }
                    }

                    for (host_sid, ports) in ports_by_host {
                        let ports_csv = ports.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let nest_sid = alloc();
                        let nguid = alloc_unique_guid(host_sid as u32, "revcraft-w16-mep-nests");
                        extra_lines.push(format!(
                            "#{nest_sid}=IFCRELNESTS('{nguid}',$,'MepPorts','Nested MEP Distribution Ports',#{host_sid},({ports_csv}));"
                        ));
                    }

                    let need_power_unit = writer.mep_systems.iter().any(|s| s.design_load_va.is_some_and(|v| v.is_finite() && v >= 0.0));
                    let need_volt_unit = writer.mep_systems.iter().any(|s| s.voltage_v.is_some_and(|v| v.is_finite() && v > 0.0));
                    if need_power_unit {
                        ensure_si_unit_prefixed(
                            ".POWERUNIT.",
                            "$",
                            ".WATT.",
                            &mut alloc,
                            &mut extra_lines,
                            &mut line_replacements,
                            &mut existing_si_unit_by_type,
                        );
                    }
                    if need_volt_unit {
                        ensure_si_unit_prefixed(
                            ".ELECTRICVOLTAGEUNIT.",
                            "$",
                            ".VOLT.",
                            &mut alloc,
                            &mut extra_lines,
                            &mut line_replacements,
                            &mut existing_si_unit_by_type,
                        );
                    }
                    let power_scale_from_w = match existing_si_unit_by_type.get(".POWERUNIT.") {
                        Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".WATT.") => {
                            let s = 1.0 / si_prefix_factor(pre);
                            if s.is_finite() && s > 0.0 { s } else { 1.0 }
                        }
                        _ => 1.0,
                    };
                    let voltage_scale_from_v = match existing_si_unit_by_type.get(".ELECTRICVOLTAGEUNIT.") {
                        Some((_, pre, nm)) if nm.eq_ignore_ascii_case(".VOLT.") => {
                            let s = 1.0 / si_prefix_factor(pre);
                            if s.is_finite() && s > 0.0 { s } else { 1.0 }
                        }
                        _ => 1.0,
                    };

                    for sys in &writer.mep_systems {
                        let dname = format!("MEP System {} - {}", sys.id, sys.name.trim());
                        let dname_lc = dname.to_ascii_lowercase();
                        if existing_dist_sys_names_lc.contains(&dname_lc) {
                            continue;
                        }
                        let stype = sys_type_by_id.get(&sys.type_id).copied();
                        let (_, sys_enum) = stype.map(|t| map_mep_cls(t.classification)).unwrap_or((".NOTDEFINED.", ".NOTDEFINED."));
                        let safe_dname = escape_step_string(&dname);
                        let safe_sname = escape_step_string(sys.name.trim());
                        let abbr = stype.map(|t| escape_step_string(t.abbreviation.trim())).unwrap_or_default();
                        let cls_str = stype.map(|t| format!("{:?}", t.classification)).unwrap_or_else(|| "Unknown".to_string());

                        let sys_sid = alloc();
                        let sguid = alloc_unique_guid(sys.id, "revcraft-w16-mep-sys");
                        extra_lines.push(format!(
                            "#{sys_sid}=IFCDISTRIBUTIONSYSTEM('{sguid}',$,'{safe_dname}','{cls_str} MEP System',$,'{safe_sname}',{sys_enum});"
                        ));
                        existing_dist_sys_names_lc.insert(dname_lc);

                        let mut members: Vec<u64> = sys.member_ids.iter().filter_map(|mid| elem_step_by_rvt_id.get(mid).copied()).collect();
                        members.sort_unstable();
                        members.dedup();
                        if !members.is_empty() {
                            let mcsv = members.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let rel = alloc();
                            let rguid = alloc_unique_guid(sys.id, "revcraft-w16-mep-sys-assign");
                            extra_lines
                                .push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'MepSystemMembers',$,({mcsv}),$,#{sys_sid});"));
                        }

                        let p1 = alloc();
                        let p2 = alloc();
                        let p3 = alloc();
                        let p4 = alloc();
                        let mut plist = vec![p1, p2, p3, p4];
                        extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('SystemId',$,IFCINTEGER({}),$);", sys.id));
                        extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('SystemName',$,IFCLABEL('{safe_sname}'),$);"));
                        extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('Abbreviation',$,IFCIDENTIFIER('{abbr}'),$);"));
                        extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('Classification',$,IFCLABEL('{cls_str}'),$);"));
                        if let Some(tk) = stype.and_then(|t| t.fluid_temp_k)
                            && tk.is_finite()
                            && tk > 0.0
                        {
                            let pt = alloc();
                            extra_lines.push(format!("#{pt}=IFCPROPERTYSINGLEVALUE('FluidTempK',$,IFCREAL({tk:.2}),$);"));
                            plist.push(pt);
                        }
                        if let Some(df) = sys.design_flow_l_s
                            && df.is_finite()
                            && df >= 0.0
                        {
                            let pf = alloc();
                            extra_lines.push(format!("#{pf}=IFCPROPERTYSINGLEVALUE('DesignFlowLS',$,IFCREAL({df:.4}),$);"));
                            plist.push(pf);
                        }
                        if let Some(dl) = sys.design_load_va
                            && dl.is_finite()
                            && dl >= 0.0
                        {
                            let pl = alloc();
                            let dl_out = scale_finite(dl, power_scale_from_w);
                            extra_lines.push(format!("#{pl}=IFCPROPERTYSINGLEVALUE('DesignLoadVA',$,IFCPOWERMEASURE({dl_out:.2}),$);"));
                            plist.push(pl);
                        }
                        if let Some(vv) = sys.voltage_v
                            && vv.is_finite()
                            && vv > 0.0
                        {
                            let pv = alloc();
                            let vv_out = scale_finite(vv, voltage_scale_from_v);
                            extra_lines
                                .push(format!("#{pv}=IFCPROPERTYSINGLEVALUE('VoltageV',$,IFCELECTRICVOLTAGEMEASURE({vv_out:.2}),$);"));
                            plist.push(pv);
                        }
                        let pcsv = plist.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let psid = alloc();
                        let pguid = alloc_unique_guid(sys.id, "revcraft-w16-mep-sys-pset");
                        let prel = alloc();
                        let prguid = alloc_unique_guid(sys.id, "revcraft-w16-mep-sys-relpset");
                        extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_MepSystemMetadata',$,({pcsv}));"));
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{sys_sid}),#{psid});"));
                    }
                }

                // 24b. Worksharing, Worksets & Collaboration History
                if has_w16_worksharing {
                    let mut members_by_ws: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
                    for &(elem_id, ws_idx) in &writer.partition_assignments {
                        if let Some(&esid) = elem_step_by_rvt_id.get(&elem_id) {
                            members_by_ws.entry(ws_idx as usize).or_default().push(esid);
                        }
                    }
                    let safe_ws_mode = escape_step_string(writer.info.worksharing.trim());
                    let safe_central = escape_step_string(writer.info.central_model_path.trim());

                    for (ws_idx, ws_name) in writer.worksets.iter().enumerate() {
                        let gname = format!("Workset {} - {}", ws_idx, ws_name.trim());
                        let gname_lc = gname.to_ascii_lowercase();
                        if existing_group_names_lc.contains(&gname_lc) {
                            continue;
                        }
                        let safe_gname = escape_step_string(&gname);
                        let safe_wname = escape_step_string(ws_name.trim());
                        let gsid = alloc();
                        let gguid = alloc_unique_guid((ws_idx as u32).saturating_add(1), "revcraft-w16-workset-grp");
                        extra_lines.push(format!("#{gsid}=IFCGROUP('{gguid}',$,'{safe_gname}','Revit Workset','Workset');"));
                        existing_group_names_lc.insert(gname_lc);

                        let mut mems = members_by_ws.remove(&ws_idx).unwrap_or_default();
                        mems.sort_unstable();
                        mems.dedup();
                        if !mems.is_empty() {
                            let mcsv = mems.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let rel = alloc();
                            let rguid = alloc_unique_guid((ws_idx as u32).saturating_add(1), "revcraft-w16-workset-assign");
                            extra_lines.push(format!("#{rel}=IFCRELASSIGNSTOGROUP('{rguid}',$,'WorksetMembers',$,({mcsv}),$,#{gsid});"));
                        }

                        let p1 = alloc();
                        let p2 = alloc();
                        let p3 = alloc();
                        let p4 = alloc();
                        let p5 = alloc();
                        let psid = alloc();
                        let pguid = alloc_unique_guid((ws_idx as u32).saturating_add(1), "revcraft-w16-workset-pset");
                        let prel = alloc();
                        let prguid = alloc_unique_guid((ws_idx as u32).saturating_add(1), "revcraft-w16-workset-relpset");
                        extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('WorksetIndex',$,IFCINTEGER({ws_idx}),$);"));
                        extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('WorksetName',$,IFCLABEL('{safe_wname}'),$);"));
                        extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCCOUNTMEASURE({}),$);", mems.len()));
                        extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('WorksharingMode',$,IFCLABEL('{safe_ws_mode}'),$);"));
                        extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('CentralModelPath',$,IFCTEXT('{safe_central}'),$);"));
                        extra_lines
                            .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_Workset',$,(#{p1},#{p2},#{p3},#{p4},#{p5}));"));
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                    }

                    let hist_key = "worksharing history".to_string();
                    if (!writer.history_episodes.is_empty()
                        || !writer.info.worksharing.trim().is_empty()
                        || !writer.info.central_model_path.trim().is_empty())
                        && !existing_group_names_lc.contains(&hist_key)
                    {
                        let gsid = alloc();
                        let gguid = alloc_unique_guid(1, "revcraft-w16-wshist-grp");
                        extra_lines.push(format!(
                            "#{gsid}=IFCGROUP('{gguid}',$,'Worksharing History','Revit Central Model & Episode History','WorksharingHistory');"
                        ));
                        existing_group_names_lc.insert(hist_key);

                        let safe_user = escape_step_string(writer.info.username.trim());
                        let safe_author = escape_step_string(writer.info.author.trim());
                        let safe_app = escape_step_string(writer.info.client_app.trim());
                        let latest_ep = writer.history_episodes.last().map(|s| escape_step_string(s.trim())).unwrap_or_default();

                        let p1 = alloc();
                        let p2 = alloc();
                        let p3 = alloc();
                        let p4 = alloc();
                        let p5 = alloc();
                        let p6 = alloc();
                        let p7 = alloc();
                        let p8 = alloc();
                        let psid = alloc();
                        let pguid = alloc_unique_guid(1, "revcraft-w16-wshist-pset");
                        let prel = alloc();
                        let prguid = alloc_unique_guid(1, "revcraft-w16-wshist-relpset");
                        extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('WorksharingMode',$,IFCLABEL('{safe_ws_mode}'),$);"));
                        extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('CentralModelPath',$,IFCTEXT('{safe_central}'),$);"));
                        extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('Username',$,IFCLABEL('{safe_user}'),$);"));
                        extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('Author',$,IFCLABEL('{safe_author}'),$);"));
                        extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('ClientApp',$,IFCLABEL('{safe_app}'),$);"));
                        extra_lines.push(format!("#{p6}=IFCPROPERTYSINGLEVALUE('Increments',$,IFCINTEGER({}),$);", writer.info.increments));
                        extra_lines.push(format!(
                            "#{p7}=IFCPROPERTYSINGLEVALUE('EpisodeCount',$,IFCCOUNTMEASURE({}),$);",
                            writer.history_episodes.len()
                        ));
                        extra_lines.push(format!("#{p8}=IFCPROPERTYSINGLEVALUE('LatestEpisode',$,IFCTEXT('{latest_ep}'),$);"));
                        extra_lines.push(format!(
                            "#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_WorksharingHistory',$,(#{p1},#{p2},#{p3},#{p4},#{p5},#{p6},#{p7},#{p8}));"
                        ));
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                    }
                }

                // 24c. Shared & Custom Instance Parameters + Room Identities
                if !writer.parameters.is_empty() {
                    let mut params_by_target: BTreeMap<(u64, bool), Vec<&revcraft_rvt_writer::ParameterEntry>> = BTreeMap::new();
                    for p in &writer.parameters {
                        if let Some(&esid) = elem_step_by_rvt_id.get(&p.element_id) {
                            params_by_target.entry((esid, p.is_shared)).or_default().push(p);
                        }
                    }
                    for ((esid, is_shared), plist_in) in params_by_target {
                        let pset_name = if is_shared { "RevCraft_SharedParameters" } else { "RevCraft_CustomParameters" };
                        if existing_elem_psets.get(&esid).is_some_and(|s| s.contains(pset_name)) {
                            continue;
                        }
                        let mut seen_names_lc: BTreeSet<String> = BTreeSet::new();
                        let mut prop_sids: Vec<u64> = Vec::new();
                        for p in plist_in {
                            let pname = p.name.trim();
                            if pname.is_empty() {
                                continue;
                            }
                            let pname_lc = pname.to_ascii_lowercase();
                            if !seen_names_lc.insert(pname_lc) {
                                continue;
                            }
                            let safe_pname = escape_step_string(pname);
                            let desc_tok = match &p.shared_guid {
                                Some(g) if !g.trim().is_empty() => format!("'{}'", escape_step_string(g.trim())),
                                _ => "$".to_string(),
                            };
                            use revcraft_rvt_writer::ParameterValue as PV;
                            let val_tok = match &p.value {
                                PV::Text(s) => format!("IFCTEXT('{}')", escape_step_string(s.trim())),
                                PV::Integer(v) => format!("IFCINTEGER({v})"),
                                PV::Number(v) => {
                                    let fv = if v.is_finite() { *v } else { 0.0 };
                                    format!("IFCREAL({fv:.4})")
                                }
                                PV::LengthMeters(v) => {
                                    let lv = scale_finite(*v, len_scale_from_m);
                                    format!("IFCLENGTHMEASURE({lv:.4})")
                                }
                                PV::AreaSqMeters(v) => {
                                    let av = scale_finite(*v, area_scale_from_m2);
                                    format!("IFCAREAMEASURE({av:.4})")
                                }
                                PV::VolumeCuMeters(v) => {
                                    let vv = scale_finite(*v, vol_scale_from_m3);
                                    format!("IFCVOLUMEMEASURE({vv:.4})")
                                }
                                PV::YesNo(b) => format!("IFCBOOLEAN({})", if *b { ".T." } else { ".F." }),
                                PV::ElementRef(id) => format!("IFCINTEGER({id})"),
                            };
                            let pid = alloc();
                            extra_lines.push(format!("#{pid}=IFCPROPERTYSINGLEVALUE('{safe_pname}',{desc_tok},{val_tok},$);"));
                            prop_sids.push(pid);
                        }
                        if !prop_sids.is_empty() {
                            let pcsv = prop_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let psid = alloc();
                            let tag = if is_shared { "revcraft-w16-shared-pset" } else { "revcraft-w16-custom-pset" };
                            let pguid = alloc_unique_guid(esid as u32, tag);
                            let prel = alloc();
                            let rtag = if is_shared { "revcraft-w16-shared-rel" } else { "revcraft-w16-custom-rel" };
                            let prguid = alloc_unique_guid(esid as u32, rtag);
                            extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'{pset_name}',$,({pcsv}));"));
                            extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{esid}),#{psid});"));
                            existing_elem_psets.entry(esid).or_default().insert(pset_name.to_string());
                        }
                    }
                }

                for ri in &writer.room_identities {
                    let Some(&esid) = elem_step_by_rvt_id.get(&ri.element_id) else {
                        continue;
                    };
                    if existing_elem_psets.get(&esid).is_some_and(|s| s.contains("RevCraft_RoomIdentity")) {
                        continue;
                    }
                    let safe_num = escape_step_string(ri.number.trim());
                    let safe_name = escape_step_string(ri.name.trim());
                    let p1 = alloc();
                    let p2 = alloc();
                    let psid = alloc();
                    let pguid = alloc_unique_guid(ri.element_id, "revcraft-w16-roomid-pset");
                    let prel = alloc();
                    let prguid = alloc_unique_guid(ri.element_id, "revcraft-w16-roomid-rel");
                    extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('RoomNumber',$,IFCIDENTIFIER('{safe_num}'),$);"));
                    extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('RoomName',$,IFCLABEL('{safe_name}'),$);"));
                    extra_lines.push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_RoomIdentity',$,(#{p1},#{p2}));"));
                    extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{esid}),#{psid});"));
                    existing_elem_psets.entry(esid).or_default().insert("RevCraft_RoomIdentity".to_string());
                }

                // 24d. 2D Sketch Lines (IfcAnnotation + Curve2D FootPrint Line/Arc)
                if !writer.sketch_lines.is_empty() {
                    let sketch_container_sid = default_storey_sid.or(bldg_sid).or(site_sid);
                    let mut new_sketch_sids: Vec<u64> = Vec::new();
                    let mut first_sketch_id: Option<u32> = None;
                    let rel_pl_tok_w16 = default_storey_pl_id.or(bldg_pl_id).map(|id| format!("#{id}")).unwrap_or_else(|| "$".to_string());
                    let mut w16_shared_annot_pl_sid: Option<u64> = None;
                    let mut w16_annot_subctx_sid: Option<u64> = None;
                    let mut ensure_w16_annot_pl = |alloc: &mut dyn FnMut() -> u64, extra_lines: &mut Vec<String>| -> u64 {
                        if let Some(pl) = w16_shared_annot_pl_sid {
                            return pl;
                        }
                        let orig = alloc();
                        let ax3 = alloc();
                        let pl = alloc();
                        extra_lines.push(format!("#{orig}=IFCCARTESIANPOINT((0.,0.,0.));"));
                        extra_lines.push(format!("#{ax3}=IFCAXIS2PLACEMENT3D(#{orig},$,$);"));
                        extra_lines.push(format!("#{pl}=IFCLOCALPLACEMENT({rel_pl_tok_w16},#{ax3});"));
                        w16_shared_annot_pl_sid = Some(pl);
                        pl
                    };
                    let mut ensure_w16_annot_subctx = |alloc: &mut dyn FnMut() -> u64, extra_lines: &mut Vec<String>, ctx_id: u64| -> u64 {
                        if let Some(sc) = w16_annot_subctx_sid {
                            return sc;
                        }
                        let sc = alloc();
                        extra_lines.push(format!(
                            "#{sc}=IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Annotation','Model',*,*,*,*,#{ctx_id},$,.PLAN_VIEW.,$);"
                        ));
                        w16_annot_subctx_sid = Some(sc);
                        sc
                    };

                    for sl in &writer.sketch_lines {
                        let aname = format!("Sketch Line {}", sl.id);
                        let aname_lc = aname.to_ascii_lowercase();
                        if existing_annotation_names_lc.contains(&aname_lc) {
                            continue;
                        }
                        let (curve_kind, raw_len_m, scaled_pts): (&str, f64, Vec<[f64; 2]>) = match sl.curve {
                            revcraft_rvt_writer::WallCurve::Line { start_m, end_m } => {
                                if start_m[0].is_finite() && start_m[1].is_finite() && end_m[0].is_finite() && end_m[1].is_finite() {
                                    let len_m = (end_m[0] - start_m[0]).hypot(end_m[1] - start_m[1]);
                                    let s0 = [start_m[0] * len_scale_from_m, start_m[1] * len_scale_from_m];
                                    let s1 = [end_m[0] * len_scale_from_m, end_m[1] * len_scale_from_m];
                                    let pts = if len_m.is_finite()
                                        && len_m > 1e-9
                                        && s0[0].is_finite()
                                        && s0[1].is_finite()
                                        && s1[0].is_finite()
                                        && s1[1].is_finite()
                                    {
                                        vec![s0, s1]
                                    } else {
                                        Vec::new()
                                    };
                                    ("Line", if len_m.is_finite() { len_m } else { 0.0 }, pts)
                                } else {
                                    ("Line", 0.0, Vec::new())
                                }
                            }
                            revcraft_rvt_writer::WallCurve::Arc { centre_m, radius_m, start_angle_rad, end_angle_rad, ccw } => {
                                if centre_m[0].is_finite()
                                    && centre_m[1].is_finite()
                                    && radius_m.is_finite()
                                    && radius_m > 1e-9
                                    && start_angle_rad.is_finite()
                                    && end_angle_rad.is_finite()
                                {
                                    let mut sweep = end_angle_rad - start_angle_rad;
                                    if ccw && sweep < 0.0 {
                                        sweep += std::f64::consts::TAU;
                                    } else if !ccw && sweep > 0.0 {
                                        sweep -= std::f64::consts::TAU;
                                    }
                                    let arc_len_m = radius_m * sweep.abs();
                                    let mut buf: Vec<[f64; 2]> = Vec::new();
                                    if sweep.abs() > 1e-9 && arc_len_m.is_finite() && arc_len_m > 1e-9 {
                                        let segs: usize = 16;
                                        buf.reserve(segs + 1);
                                        for i in 0..=segs {
                                            let t = (i as f64) / (segs as f64);
                                            let ang = start_angle_rad + sweep * t;
                                            let gx = (centre_m[0] + radius_m * ang.cos()) * len_scale_from_m;
                                            let gy = (centre_m[1] + radius_m * ang.sin()) * len_scale_from_m;
                                            if !gx.is_finite() || !gy.is_finite() {
                                                buf.clear();
                                                break;
                                            }
                                            buf.push([gx, gy]);
                                        }
                                    }
                                    ("Arc", if arc_len_m.is_finite() { arc_len_m } else { 0.0 }, buf)
                                } else {
                                    ("Arc", 0.0, Vec::new())
                                }
                            }
                        };

                        let (pl_arg, pds_arg) = if scaled_pts.len() >= 2
                            && let Some(ctx_id) = geom_ctx_id
                        {
                            let mut cp_sids: Vec<u64> = Vec::with_capacity(scaled_pts.len());
                            for [sx, sy] in scaled_pts {
                                let cid = alloc();
                                extra_lines.push(format!("#{cid}=IFCCARTESIANPOINT(({sx:.4},{sy:.4}));"));
                                cp_sids.push(cid);
                            }
                            let csv = cp_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                            let poly = alloc();
                            let pl = ensure_w16_annot_pl(&mut alloc, &mut extra_lines);
                            let subctx = ensure_w16_annot_subctx(&mut alloc, &mut extra_lines, ctx_id);
                            let rep = alloc();
                            let pds = alloc();
                            extra_lines.push(format!("#{poly}=IFCPOLYLINE(({csv}));"));
                            extra_lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{subctx},'Annotation','Curve2D',(#{poly}));"));
                            extra_lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep}));"));
                            (format!("#{pl}"), format!("#{pds}"))
                        } else {
                            ("$".to_string(), "$".to_string())
                        };

                        let safe_aname = escape_step_string(&aname);
                        let asid = alloc();
                        let aguid = alloc_unique_guid(sl.id, "revcraft-w16-sketch-line");
                        extra_lines.push(format!(
                            "#{asid}=IFCANNOTATION('{aguid}',$,'{safe_aname}','Owner {} Sketch','SketchLine',{pl_arg},{pds_arg});",
                            sl.owner_id
                        ));
                        existing_annotation_names_lc.insert(aname_lc);
                        new_sketch_sids.push(asid);
                        if first_sketch_id.is_none() {
                            first_sketch_id = Some(sl.id);
                        }

                        let len_scaled = scale_finite(raw_len_m, len_scale_from_m);
                        let p1 = alloc();
                        let p2 = alloc();
                        let p3 = alloc();
                        let p4 = alloc();
                        let p5 = alloc();
                        let psid = alloc();
                        let pguid = alloc_unique_guid(sl.id, "revcraft-w16-sketch-pset");
                        let prel = alloc();
                        let prguid = alloc_unique_guid(sl.id, "revcraft-w16-sketch-rel");
                        extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('SketchLineId',$,IFCINTEGER({}),$);", sl.id));
                        extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('OwnerElementId',$,IFCINTEGER({}),$);", sl.owner_id));
                        extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('LevelId',$,IFCINTEGER({}),$);", sl.level_id));
                        extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('CurveKind',$,IFCLABEL('{curve_kind}'),$);"));
                        extra_lines.push(format!("#{p5}=IFCPROPERTYSINGLEVALUE('Length',$,IFCLENGTHMEASURE({len_scaled:.4}),$);"));
                        extra_lines
                            .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_SketchLine',$,(#{p1},#{p2},#{p3},#{p4},#{p5}));"));
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{asid}),#{psid});"));
                    }

                    if !new_sketch_sids.is_empty()
                        && let Some(c_sid) = sketch_container_sid
                    {
                        let csv = new_sketch_sids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(",");
                        let rel = alloc();
                        let rguid = alloc_unique_guid(first_sketch_id.unwrap_or(1), "revcraft-w16-sketch-contain");
                        extra_lines
                            .push(format!("#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{rguid}',$,'SketchLines',$,({csv}),#{c_sid});"));
                    }
                }

                // 24e. Parametric Family Type Catalog
                if let Some(ref tc) = writer.family_type_catalog
                    && (!tc.columns.is_empty() || !tc.rows.is_empty())
                {
                    let tc_key = "family type catalog".to_string();
                    if !existing_group_names_lc.contains(&tc_key) {
                        let gsid = alloc();
                        let gguid = alloc_unique_guid(1, "revcraft-w16-typecat-grp");
                        extra_lines.push(format!(
                            "#{gsid}=IFCGROUP('{gguid}',$,'Family Type Catalog','Revit Family Type Catalog','FamilyTypeCatalog');"
                        ));
                        existing_group_names_lc.insert(tc_key);

                        let col_names = tc.columns.iter().map(|c| c.name.trim()).collect::<Vec<_>>().join(", ");
                        let type_names = tc.rows.iter().map(|r| r.type_name.trim()).collect::<Vec<_>>().join(", ");
                        let safe_cols = escape_step_string(&col_names);
                        let safe_types = escape_step_string(&type_names);

                        let p1 = alloc();
                        let p2 = alloc();
                        let p3 = alloc();
                        let p4 = alloc();
                        let psid = alloc();
                        let pguid = alloc_unique_guid(1, "revcraft-w16-typecat-pset");
                        let prel = alloc();
                        let prguid = alloc_unique_guid(1, "revcraft-w16-typecat-rel");
                        extra_lines.push(format!("#{p1}=IFCPROPERTYSINGLEVALUE('ColumnCount',$,IFCCOUNTMEASURE({}),$);", tc.columns.len()));
                        extra_lines.push(format!("#{p2}=IFCPROPERTYSINGLEVALUE('RowCount',$,IFCCOUNTMEASURE({}),$);", tc.rows.len()));
                        extra_lines.push(format!("#{p3}=IFCPROPERTYSINGLEVALUE('ColumnNames',$,IFCTEXT('{safe_cols}'),$);"));
                        extra_lines.push(format!("#{p4}=IFCPROPERTYSINGLEVALUE('TypeNames',$,IFCTEXT('{safe_types}'),$);"));
                        extra_lines
                            .push(format!("#{psid}=IFCPROPERTYSET('{pguid}',$,'RevCraft_FamilyTypeCatalog',$,(#{p1},#{p2},#{p3},#{p4}));"));
                        extra_lines.push(format!("#{prel}=IFCRELDEFINESBYPROPERTIES('{prguid}',$,$,$,(#{gsid}),#{psid});"));
                    }
                }
            }
        }
    }

    // Reference-counted pruning of superseded IFCPRODUCTDEFINITIONSHAPE and their
    // IFCSHAPEREPRESENTATIONs: only drop an entity when zero remaining STEP lines reference it.
    let mut superseded_pds_ids: BTreeSet<u64> = BTreeSet::new();
    if !candidate_superseded_pds.is_empty() {
        let mut incoming_refs: BTreeMap<u64, usize> = BTreeMap::new();
        let mut in_data_rc = false;
        for raw_line in base.lines() {
            let trimmed = raw_line.trim();
            if trimmed == "DATA;" {
                in_data_rc = true;
                continue;
            }
            if in_data_rc && trimmed == "ENDSEC;" {
                in_data_rc = false;
                continue;
            }
            if !in_data_rc {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('#')
                && let Some((id_s, orig_rhs)) = rest.split_once('=')
                && let Ok(sid) = id_s.trim().parse::<u64>()
            {
                let eff_rhs = line_replacements.get(&sid).and_then(|l| l.split_once('=').map(|(_, r)| r)).unwrap_or(orig_rhs);
                for r in extract_step_refs_quote_comment_aware(eff_rhs) {
                    *incoming_refs.entry(r).or_insert(0) += 1;
                }
            }
        }
        for extra in &extra_lines {
            if let Some((_, rhs)) = extra.split_once('=') {
                for r in extract_step_refs_quote_comment_aware(rhs) {
                    *incoming_refs.entry(r).or_insert(0) += 1;
                }
            }
        }
        let mut dropped_pds: Vec<u64> = Vec::new();
        for &old_pds in &candidate_superseded_pds {
            if *incoming_refs.get(&old_pds).unwrap_or(&0) == 0 {
                superseded_pds_ids.insert(old_pds);
                dropped_pds.push(old_pds);
            }
        }
        for old_pds in dropped_pds {
            if let Some(reps) = pds_rep_refs_by_sid.get(&old_pds) {
                for &rep_id in reps {
                    let cnt = incoming_refs.entry(rep_id).or_insert(0);
                    *cnt = cnt.saturating_sub(1);
                    if *cnt == 0 {
                        superseded_pds_ids.insert(rep_id);
                    }
                }
            }
        }
    }

    if extra_lines.is_empty()
        && qto_additions.is_empty()
        && rel_removals.is_empty()
        && line_replacements.is_empty()
        && spatial_containment_removals.is_empty()
        && superseded_mat_rel_sids.is_empty()
    {
        return base;
    }

    let mut out = String::with_capacity(base.len() + extra_lines.len() * 96);
    let mut seen_data = false;
    let mut inserted = false;
    for line in base.lines() {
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
        if seen_data
            && let Some(rest) = trimmed.strip_prefix('#')
            && let Some((id_s, rhs)) = rest.split_once('=')
            && let Ok(sid) = id_s.trim().parse::<u64>()
        {
            if superseded_pds_ids.contains(&sid) {
                continue;
            }
            if let Some(replaced) = line_replacements.get(&sid) {
                out.push_str(replaced);
                out.push('\n');
                continue;
            }
            if !superseded_mat_rel_sids.is_empty()
                && rhs.split_once('(').is_some_and(|(t, _)| t.trim().eq_ignore_ascii_case("IFCRELASSOCIATESMATERIAL"))
                && let Some(args) = split_step_top_level_args(rhs)
                && args.len() >= 6
            {
                let orig_refs = extract_step_refs_quote_comment_aware(args[4]);
                if orig_refs.iter().any(|r| superseded_mat_rel_sids.contains(r)) {
                    let kept: Vec<String> =
                        orig_refs.into_iter().filter(|r| !superseded_mat_rel_sids.contains(r)).map(|r| format!("#{r}")).collect();
                    if !kept.is_empty() {
                        out.push_str(&format!(
                            "#{sid}=IFCRELASSOCIATESMATERIAL({},{},{},{},({}),{});\n",
                            args[0].trim(),
                            args[1].trim(),
                            args[2].trim(),
                            args[3].trim(),
                            kept.join(","),
                            args[5].trim()
                        ));
                    }
                    continue;
                }
            }
            if !spatial_containment_removals.is_empty()
                && rhs.split_once('(').is_some_and(|(t, _)| t.trim().eq_ignore_ascii_case("IFCRELCONTAINEDINSPATIALSTRUCTURE"))
                && let Some(args) = split_step_top_level_args(rhs)
                && args.len() >= 6
            {
                let orig_refs = extract_step_refs_quote_comment_aware(args[4]);
                if orig_refs.iter().any(|r| spatial_containment_removals.contains(r)) {
                    let kept: Vec<String> =
                        orig_refs.into_iter().filter(|r| !spatial_containment_removals.contains(r)).map(|r| format!("#{r}")).collect();
                    if !kept.is_empty() {
                        out.push_str(&format!(
                            "#{sid}=IFCRELCONTAINEDINSPATIALSTRUCTURE({},{},{},{},({}),{});\n",
                            args[0],
                            args[1],
                            args[2],
                            args[3],
                            kept.join(","),
                            args[5]
                        ));
                    }
                    continue;
                }
            }
            if let Some(added) = qto_additions.get(&sid)
                && let Some(args) = split_step_top_level_args(rhs)
                && args.len() >= 6
            {
                let mut refs = extract_step_refs_quote_comment_aware(args[5]);
                refs.extend(added.iter().copied());
                let refs_csv = refs.iter().map(|r| format!("#{r}")).collect::<Vec<_>>().join(",");
                out.push_str(&format!(
                    "#{sid}=IFCELEMENTQUANTITY({},{},{},{},{},({refs_csv}));\n",
                    args[0], args[1], args[2], args[3], args[4]
                ));
                continue;
            }
            if let Some(remove_set) = rel_removals.get(&sid)
                && let Some(args) = split_step_top_level_args(rhs)
                && args.len() >= 6
            {
                let kept: Vec<String> = extract_step_refs_quote_comment_aware(args[4])
                    .into_iter()
                    .filter(|r| !remove_set.contains(r))
                    .map(|r| format!("#{r}"))
                    .collect();
                out.push_str(&format!(
                    "#{sid}=IFCRELDEFINESBYPROPERTIES({},{},{},{},({}),{});\n",
                    args[0],
                    args[1],
                    args[2],
                    args[3],
                    kept.join(","),
                    args[5]
                ));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase70::StudioWallOpening;
    use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox};

    #[test]
    fn enrich_ifc4_handles_owner_history_empty_qto_shared_qto_and_idempotency() {
        let mut writer = revcraft_rvt_writer::RvtWriter::new_project(2025, "test.rvt");
        let m_to_ft = |m: f64| m / 0.3048;
        let w1 = 2001u32;
        let w2 = 2002u32;
        writer.add_element(ElementSpec {
            id: w1,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, m_to_ft(-0.125), 0.0], max: [m_to_ft(10.0), m_to_ft(0.125), m_to_ft(3.0)] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: w2,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, m_to_ft(4.875), 0.0], max: [m_to_ft(10.0), m_to_ft(5.125), m_to_ft(3.0)] },
            refs: vec![],
        });
        let mut cat = StudioCatalog::default();
        cat.wall_openings.insert(
            1,
            StudioWallOpening {
                id: 1,
                name: "Pass Portal".into(),
                host_element_id: w1,
                opening_kind: "rectangular".into(),
                width_m: 2.0,
                height_m: 1.5,
                sill_height_m: 0.9,
                offset_along_wall_m: 5.0,
                area_m2: 3.0,
                locked: false,
            },
        );

        let step = [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCUNITASSIGNMENT(());",
            "#2=IFCOWNERHISTORY($,$,$,.NOCHANGE.,$,$,$,0);",
            "#3=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#4,$);",
            "#4=IFCAXIS2PLACEMENT3D(#5,$,$);",
            "#5=IFCCARTESIANPOINT((0.,0.,0.));",
            "#6=IFCLOCALPLACEMENT($,#4);",
            "#7=IFCPROJECT('0000000000000000000001',#2,'P',$,$,$,$,(#3),#1);",
            "#8=IFCSITE('0000000000000000000002',#2,'S',$,$,#6,$,$,.ELEMENT.,$,$,$,$,$);",
            "#9=IFCBUILDING('0000000000000000000003',#2,'B',$,$,#6,$,$,.ELEMENT.,$,$,$);",
            "#10=IFCRELAGGREGATES('0000000000000000000004',#2,$,$,#7,(#8));",
            "#11=IFCRELAGGREGATES('0000000000000000000005',#2,$,$,#8,(#9));",
            &format!("#12=IFCWALL('0000000000000000000006',#2,'Wall A',$,$,#6,$,'RVT-{w1}',.STANDARD.);"),
            &format!("#13=IFCWALL('0000000000000000000007',#2,'Wall B',$,$,#6,$,'RVT-{w2}',.STANDARD.);"),
            "#14=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000008',#2,$,$,(#12,#13),#9);",
            // Shared empty Qto_WallBaseQuantities attached to BOTH walls via #16 (with OwnerHistory #2)
            "#15=IFCELEMENTQUANTITY('0000000000000000000009',#2,'Qto_WallBaseQuantities',$,'RevCraft',());",
            "#16=IFCRELDEFINESBYPROPERTIES('0000000000000000000010',#2,$,$,(#12,#13),#15);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
        .join("\n");

        let once = enrich_ifc4_with_studio_semantics(&step, &writer, &cat);
        // 1. No leading comma on empty () Qto list
        assert!(!once.contains("(,#"), "unexpected leading comma in STEP list: {once}");
        // 2. Opening placed relative to #6 (ObjectPlacement), NOT #2 (OwnerHistory)
        assert!(once.contains("IFCLOCALPLACEMENT(#6,"), "opening placement must reference #6: {once}");
        assert!(!once.contains("IFCLOCALPLACEMENT(#2,"), "opening placement must not reference OwnerHistory #2");
        // 3. Shared Qto was cloned for each wall so each has its own NetSideArea (27.0 vs 30.0)
        assert!(once.contains("IFCQUANTITYAREA('NetSideArea',$,$,27.0000,$);"), "expected W1 NetSideArea 27.0: {once}");
        assert!(once.contains("IFCQUANTITYAREA('NetSideArea',$,$,30.0000,$);"), "expected W2 NetSideArea 30.0: {once}");
        // 4. Validates cleanly with 0 errors
        let v1 = crate::phase25::validate_ifc4_step_text(&once);
        assert!(v1.valid, "enriched IFC4 failed validation: {:?}", v1.errors);
        // 4b. Exterior wall whose assembly name contains "painted" ("int" substring) must stay IsExternal=.T.
        {
            let mut cat2 = StudioCatalog::default();
            cat2.compound_assemblies.insert(
                1,
                CompoundAssemblyRecord {
                    id: 1,
                    name: "Exterior Painted Brick".to_string(),
                    host_category: CompoundHostCategory::Wall,
                    layers: vec![CompoundLayerSpec {
                        name: "Brick".to_string(),
                        function: CompoundLayerFunction::Structure,
                        function_priority: 1,
                        material_name: "Face Brick".to_string(),
                        thickness_mm: 200.0,
                        thermal_conductivity_w_mk: 0.77,
                        density_kg_m3: 1920.0,
                        structural: true,
                        variable: false,
                        wraps: false,
                    }],
                    core_start_idx: 0,
                    core_end_idx: 0,
                    wrap_at_inserts: WrappingRule::None,
                    wrap_at_ends: WrappingRule::None,
                    total_thickness_mm: 200.0,
                    core_thickness_mm: 200.0,
                    r_value_m2k_w: 0.43,
                    u_value_w_m2k: 2.32,
                    area_mass_kg_m2: 384.0,
                    ifc_material_layer_set: "IFCMATERIALLAYERSET".to_string(),
                },
            );
            cat2.element_compound_assignments.insert(101, 1);
            let mut w2 = revcraft_rvt_writer::RvtWriter::new_project(2025, "painted.rvt");
            w2.add_element(ElementSpec {
                id: 101,
                category: CategoryId::Wall,
                placed: true,
                bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [10.0, 1.0, 10.0] },
                refs: vec![],
            });
            let mini_ifc = concat!(
                "ISO-10303-21;\nHEADER;\n",
                "FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');\n",
                "FILE_NAME('p.ifc','2026-12-30T00:00:00',('a'),('o'),'p','p','');\n",
                "FILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n",
                "#1=IFCUNITASSIGNMENT(());\n",
                "#2=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,#1);\n",
                "#3=IFCSITE('0000000000000000000002',$,'S',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);\n",
                "#4=IFCBUILDING('0000000000000000000003',$,'B',$,$,$,$,$,.ELEMENT.,$,$,$);\n",
                "#5=IFCBUILDINGSTOREY('0000000000000000000004',$,'L1',$,$,$,$,$,.ELEMENT.,0.0);\n",
                "#6=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#2,(#3));\n",
                "#7=IFCRELAGGREGATES('0000000000000000000006',$,$,$,#3,(#4));\n",
                "#8=IFCRELAGGREGATES('0000000000000000000007',$,$,$,#4,(#5));\n",
                "#10=IFCWALL('0000000000000000000010',$,'Wall 101',$,$,$,$,'RVT-101',.STANDARD.);\n",
                "#11=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000011',$,$,$,(#10),#5);\n",
                "ENDSEC;\nEND-ISO-10303-21;\n"
            );
            let out2 = enrich_ifc4_with_studio_semantics(mini_ifc, &w2, &cat2);
            assert!(
                out2.contains("IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);"),
                "Exterior Painted Brick must not be misclassified by 'int' substring:
{out2}"
            );
            let val2 = crate::phase25::validate_ifc4_step_text(&out2);
            assert!(
                val2.valid && val2.warnings.is_empty(),
                "PaintedBrick must validate cleanly: err={:?} warn={:?}",
                val2.errors,
                val2.warnings
            );
        }

        // 5. Idempotent: calling a second time produces identical counts
        let twice = enrich_ifc4_with_studio_semantics(&once, &writer, &cat);
        assert_eq!(
            once.matches("IFCOPENINGELEMENT(").count(),
            twice.matches("IFCOPENINGELEMENT(").count(),
            "second enrichment must be idempotent for IFCOPENINGELEMENT"
        );
        assert_eq!(
            once.matches("'NetSideArea'").count(),
            twice.matches("'NetSideArea'").count(),
            "second enrichment must be idempotent for NetSideArea"
        );
        assert_eq!(
            once.matches("'Pset_WallCommon'").count(),
            twice.matches("'Pset_WallCommon'").count(),
            "second enrichment must be idempotent for Pset_WallCommon"
        );
        assert_eq!(
            once.matches("IFCWALLTYPE(").count(),
            twice.matches("IFCWALLTYPE(").count(),
            "second enrichment must be idempotent for IFCWALLTYPE"
        );
        assert_eq!(
            once.matches("IFCRELDEFINESBYTYPE(").count(),
            twice.matches("IFCRELDEFINESBYTYPE(").count(),
            "second enrichment must be idempotent for IFCRELDEFINESBYTYPE"
        );
        let v2 = crate::phase25::validate_ifc4_step_text(&twice);
        assert!(v2.valid && v2.warning_count == 0, "double-enriched IFC4 failed: {:?}", (v2.errors, v2.warnings));
    }

    #[test]
    fn compound_enrichment_strips_and_drops_superseded_material_associations() {
        let base_ifc = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('m.ifc','2026-12-30T00:00:00',('RevCraft'),('RevCraft'),'RevCraft','RevCraft','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#10=IFCWALL('0000000000000000000001',$,'W1',$,$,$,$,'RVT-101',.STANDARD.);
#11=IFCWALL('0000000000000000000002',$,'W2',$,$,$,$,'RVT-102',.STANDARD.);
#20=IFCMATERIAL('Generic Concrete',$,$);
#21=IFCRELASSOCIATESMATERIAL('0000000000000000000003',$,'MaterialAssociation',$,(#10,#11),#20);
ENDSEC;
END-ISO-10303-21;"#;

        let mut cat = StudioCatalog::default();
        cat.compound_assemblies.insert(
            1,
            CompoundAssemblyRecord {
                id: 1,
                name: "Brownstone Wall".to_string(),
                host_category: CompoundHostCategory::Wall,
                layers: vec![CompoundLayerSpec {
                    name: "Brick".to_string(),
                    function: CompoundLayerFunction::Structure,
                    function_priority: 1,
                    material_name: "Brick".to_string(),
                    thickness_mm: 200.0,
                    thermal_conductivity_w_mk: 0.72,
                    density_kg_m3: 1920.0,
                    wraps: false,
                    structural: true,
                    variable: false,
                }],
                core_start_idx: 0,
                core_end_idx: 0,
                wrap_at_inserts: WrappingRule::None,
                wrap_at_ends: WrappingRule::None,
                total_thickness_mm: 200.0,
                core_thickness_mm: 200.0,
                r_value_m2k_w: 0.45,
                u_value_w_m2k: 2.22,
                area_mass_kg_m2: 384.0,
                ifc_material_layer_set: "IfcMaterialLayerSet('Brownstone Wall')".to_string(),
            },
        );

        // Case 1: Only #10 (RVT-101) assigned -> #21 rewritten to keep only (#11), #10 bound to compound usage
        cat.element_compound_assignments.insert(101, 1);
        let partial = enrich_ifc4_with_compound_assemblies(base_ifc, &cat);
        assert!(
            partial.contains("#21=IFCRELASSOCIATESMATERIAL('0000000000000000000003',$,'MaterialAssociation',$,(#11),#20);"),
            "partial strip failed:
{partial}"
        );
        assert!(
            partial.contains("IFCRELASSOCIATESMATERIAL(") && partial.contains(",(#10),#"),
            "compound rel missing:
{partial}"
        );

        // Case 2: Both #10 and #11 assigned -> #21 dropped completely (no empty RelatedObjects ())
        cat.element_compound_assignments.insert(102, 1);
        let full = enrich_ifc4_with_compound_assemblies(base_ifc, &cat);
        assert!(
            !full.contains("#21=IFCRELASSOCIATESMATERIAL"),
            "obsolete base rel #21 should be omitted:
{full}"
        );
        assert!(
            full.contains(",(#10,#11),#"),
            "compound rel should bind both #10 and #11:
{full}"
        );
    }

    #[test]
    fn wave8_double_enrichment_is_strictly_idempotent() {
        use crate::phase25::validate_ifc4_step_text;
        use crate::phase72::{RailingRecord, RampRecord};
        use revcraft_rvt_writer::{ElementSpec, FeetBox, GridCurve, GridSpec, LevelSpec, RvtWriter};

        let mut writer = RvtWriter::new_project(2025, "wave8_double_enrich.rvt");
        writer.add_level(LevelSpec::from_meters(10, "Level 1", 0.0).unwrap());
        writer.grids = vec![GridSpec {
            id: 901,
            label: "ARC-1".to_string(),
            curve: GridCurve::Arc {
                center_m: [10.0, 5.0],
                radius_m: 6.0,
                start_angle_rad: 0.0,
                end_angle_rad: std::f64::consts::FRAC_PI_2,
            },
            bottom_m: 0.0,
            top_m: 10.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        }];

        for (idx, cat_id) in [CategoryId::Railing, CategoryId::Furniture, CategoryId::Rebar, CategoryId::Assembly, CategoryId::StairSupport]
            .iter()
            .enumerate()
        {
            let x = 3.0 + (idx as f64) * 5.0;
            writer.add_element(ElementSpec {
                id: 500 + (idx as u32),
                category: *cat_id,
                placed: true,
                bbox: FeetBox { min: [x, 3.0, 0.0], max: [x + 3.0, 5.0, 3.0] },
                refs: vec![],
            });
        }

        let mut cat = StudioCatalog::default();
        cat.circulation_ramps.push(RampRecord {
            id: 701,
            name: "Main ADA Ramp".to_string(),
            ramp_kind: "straight".to_string(),
            base_level_m: 0.0,
            top_level_m: 0.5,
            total_rise_m: 0.5,
            run_length_m: 6.0,
            width_m: 1.2,
            slope_ratio: 12.0,
            slope_percent: 8.33,
            ada_compliant: true,
            material: "Concrete".to_string(),
            locked: false,
        });
        cat.circulation_railings.push(RailingRecord {
            id: 702,
            name: "Main Handrail".to_string(),
            host_stair_id: None,
            host_ramp_id: Some(701),
            railing_kind: "handrail".to_string(),
            height_m: 0.91,
            length_m: 6.0,
            post_spacing_m: 1.2,
            post_count: 6,
            ibc_guard_compliant: true,
            material: "Steel".to_string(),
            locked: false,
        });

        let base = writer.export_ifc4().unwrap();
        let pass1 = enrich_ifc4_with_studio_semantics(&base.step_text, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);

        let v1 = validate_ifc4_step_text(&pass1);
        let v2 = validate_ifc4_step_text(&pass2);
        assert!(v1.valid && v1.warning_count == 0, "pass1 invalid: {v1:?}");
        assert!(v2.valid && v2.warning_count == 0, "pass2 invalid: {v2:?}");

        let count_entity = |text: &str, name: &str| -> usize {
            let needle = format!("={name}(");
            text.lines().filter(|l| l.contains(&needle)).count()
        };

        for etype in [
            "IFCGRID",
            "IFCGRIDAXIS",
            "IFCRAMP",
            "IFCRAMPFLIGHT",
            "IFCRAILING",
            "IFCPROPERTYENUMERATION",
            "IFCPROPERTYENUMERATEDVALUE",
            "IFCCLASSIFICATION",
            "IFCCLASSIFICATIONREFERENCE",
            "IFCRELASSOCIATESCLASSIFICATION",
            "IFCRELDEFINESBYTYPE",
            "IFCELEMENTASSEMBLYTYPE",
            "IFCFURNITURETYPE",
            "IFCREINFORCINGBARTYPE",
            "IFCMEMBERTYPE",
        ] {
            let c1 = count_entity(&pass1, etype);
            let c2 = count_entity(&pass2, etype);
            assert_eq!(c1, c2, "sequential double-enrichment count drift for {etype}: pass1={c1} pass2={c2}");
            assert!(c1 >= 1, "expected >= 1 {etype} in pass1");
        }
        assert_eq!(
            count_entity(&pass2, "IFCPROPERTYENUMERATION"),
            1,
            "PEnum_ElementStatus must be reused as a single IFCPROPERTYENUMERATION"
        );
        // Verify single-arc grid synthesized radial REF axis through arc midpoint (theta_mid = pi/4)
        assert!(pass1.contains("IFCGRIDAXIS('REF',"), "single-arc grid must synthesize REF axis");
        assert!(
            pass1.contains("IFCCARTESIANPOINT((12.1213,7.1213))") && pass1.contains("IFCCARTESIANPOINT((16.3640,11.3640))"),
            "single-arc REF axis must be radial through theta_mid=pi/4:\n{pass1}"
        );
        // Verify IfcRoot.UR1 GlobalId uniqueness and IfcTypeObject.Types SET [0:1] in pass2
        let mut guids = std::collections::BTreeSet::new();
        let mut rels_per_type: std::collections::BTreeMap<u64, usize> = std::collections::BTreeMap::new();
        for line in pass2.lines() {
            let t = line.trim();
            if let Some((_, rhs)) = t.split_once('=')
                && let Some(args) = split_step_top_level_args(rhs)
            {
                if let Some(a0) = args.first()
                    && a0.starts_with('\'')
                    && a0.ends_with('\'')
                    && a0.len() == 24
                {
                    assert!(guids.insert(a0.to_string()), "duplicate GlobalId in pass2: {a0}");
                }
                if rhs.starts_with("IFCRELDEFINESBYTYPE(")
                    && let Some(tid) = args.get(5).and_then(|a| parse_single_step_ref(a))
                {
                    *rels_per_type.entry(tid).or_insert(0) += 1;
                }
            }
        }
        for (tid, cnt) in rels_per_type {
            assert_eq!(cnt, 1, "IfcTypeObject.Types SET [0:1] violated in pass2 for #{tid}: {cnt}");
        }
    }

    #[test]
    fn wave9_double_enrichment_is_strictly_idempotent() {
        use revcraft_rvt_writer::{
            BeamSpec, ColumnSpec, CurtainWallSpec, ElementPhaseSpec, ElementSpec, FeetBox, LevelSpec, PhaseSpec, ProjectCoordinatesSpec,
            RvtWriter, ScheduleTask4DSpec,
        };
        let mut writer = RvtWriter::new_project(2025, "wave9_double_enrich.rvt");
        writer.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        let wall_id = 200u32;
        writer.add_element(ElementSpec {
            id: wall_id,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [20.0, 0.8, 10.0] },
            refs: vec![],
        });
        let col_id = 201u32;
        writer
            .add_column(ColumnSpec {
                id: col_id,
                structural: true,
                base_level_id: 100,
                base_level_elevation_m: 0.0,
                top_level_id: None,
                center_m: [2.0, 2.0],
                width_m: 0.30,
                depth_m: 0.30,
                height_m: 3.0,
                base_offset_m: 0.0,
                symbol_id: Some(9201),
                type_name: Some("W12x40 Column".into()),
            })
            .unwrap();
        let hss_id = 202u32;
        writer
            .add_column(ColumnSpec {
                id: hss_id,
                structural: true,
                base_level_id: 100,
                base_level_elevation_m: 0.0,
                top_level_id: None,
                center_m: [4.0, 2.0],
                width_m: 0.15,
                depth_m: 0.15,
                height_m: 3.0,
                base_offset_m: 0.0,
                symbol_id: Some(9202),
                type_name: Some("HSS 150x150 Tube".into()),
            })
            .unwrap();
        writer
            .add_beam(BeamSpec {
                id: 203,
                level_id: 100,
                start_m: [2.0, 2.0],
                end_m: [4.0, 2.0],
                width_m: 0.20,
                depth_m: 0.40,
                top_z_m: 3.0,
            })
            .unwrap();
        let cw_ids = writer
            .add_curtain_wall(CurtainWallSpec {
                id_start: 210,
                level_id: 100,
                level_elevation_m: 0.0,
                start_m: [0.0, 5.0],
                end_m: [6.0, 5.0],
                height_m: 3.0,
                base_offset_m: 0.0,
                bay_count: 2,
                transom_count: 1,
                mullion_width_m: 0.06,
                mullion_depth_m: 0.15,
                panel_thickness_m: 0.024,
                mullion_symbol_id: 9210,
                panel_symbol_id: 9211,
                mullion_type_name: "CW Mullion 60x150".into(),
                panel_type_name: "CW Glazing".into(),
            })
            .unwrap();
        writer.set_project_coordinates(ProjectCoordinatesSpec {
            project_base_point_id: 900,
            survey_point_id: 901,
            site_name: "Wave 9 Site".into(),
            project_base_point_m: [0.0, 0.0, 0.0],
            survey_point_m: [10.0, 20.0, 0.0],
            shared_origin_easting_m: 586_900.0,
            shared_origin_northing_m: 4_505_800.0,
            shared_origin_elevation_m: 4.0,
            angle_to_true_north_deg: 15.0,
            crs_epsg: Some(32618),
        });
        writer.phases = vec![
            PhaseSpec { id: 1, name: "Existing".into(), description: "Base".into() },
            PhaseSpec { id: 2, name: "Demolition".into(), description: "Demo".into() },
            PhaseSpec { id: 3, name: "New Construction".into(), description: "New".into() },
        ];
        writer.element_phases = vec![
            ElementPhaseSpec { element_id: wall_id, created_phase_id: 1, demolished_phase_id: Some(2) },
            ElementPhaseSpec { element_id: col_id, created_phase_id: 3, demolished_phase_id: None },
            ElementPhaseSpec { element_id: hss_id, created_phase_id: 3, demolished_phase_id: None },
        ];
        writer.schedule_tasks_4d = vec![ScheduleTask4DSpec {
            id: 1,
            name: "Steel Erection".into(),
            wbs_code: "05.12".into(),
            start_day: 0,
            duration_days: 10,
            predecessor_task_ids: vec![],
            element_ids: vec![col_id],
            phase_id: Some(3),
            percent_complete: 0.0,
        }];
        let mut cat = StudioCatalog::default();
        cat.curtain_walls.insert(
            1,
            crate::StudioCurtainWallRecord {
                id: 1,
                mark: "CW-1".into(),
                name: "South Curtain Wall".into(),
                level_id: 100,
                level_name: "Level 1".into(),
                start_m: [0.0, 5.0],
                end_m: [6.0, 5.0],
                base_offset_m: 0.0,
                height_m: 3.0,
                bay_count: 2,
                transom_count: 1,
                mullion_width_m: 0.06,
                mullion_depth_m: 0.15,
                panel_thickness_m: 0.024,
                mullion_type_name: "CW Mullion 60x150".into(),
                panel_type_name: "CW Glazing".into(),
                mullion_ids: cw_ids.mullion_ids,
                panel_ids: cw_ids.panel_ids,
            },
        );
        let base = writer.export_ifc4().unwrap();
        let pass1 = enrich_ifc4_with_studio_semantics(&base.step_text, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);

        let count = |s: &str, pat: &str| s.lines().filter(|l| l.contains(pat)).count();
        for pat in [
            "=IFCPROJECTEDCRS(",
            "=IFCMAPCONVERSION(",
            "=IFCISHAPEPROFILEDEF(",
            "=IFCRECTANGLEHOLLOWPROFILEDEF(",
            "=IFCMATERIALPROFILESETUSAGE(",
            "=IFCMATERIALCONSTITUENTSET(",
            "=IFCWORKPLAN(",
            "=IFCTASK(",
            "=IFCRELASSIGNSTOPROCESS(",
            "=IFCRELASSOCIATESMATERIAL(",
        ] {
            let c1 = count(&pass1, pat);
            let c2 = count(&pass2, pat);
            assert!(c1 >= 1, "pass1 missing {pat}");
            assert_eq!(c1, c2, "double enrichment drifted count for {pat}: pass1={c1} vs pass2={c2}");
        }
        assert_eq!(count(&pass2, "=IFCPROJECTEDCRS("), 1);
        assert_eq!(count(&pass2, "=IFCMAPCONVERSION("), 1);
        assert_eq!(count(&pass2, "=IFCWORKPLAN("), 1);
        assert!(pass2.contains("'WGS84'") && pass2.contains("'18N'"));
    }

    #[test]
    fn wave10_double_enrichment_is_strictly_idempotent() {
        use revcraft_rvt_writer::{
            BeamSpec, ColumnSpec, CostRateSpec, ElectricalCircuitLoadSpec, ElementSpec, FeetBox, LevelSpec, QtoUnit, RvtWriter,
        };
        let mut writer = RvtWriter::new_project(2025, "wave10_double_enrich.rvt");
        writer.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        writer.add_element(ElementSpec {
            id: 200,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [20.0, 0.8, 10.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 201,
            category: CategoryId::Floor,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, -0.8], max: [20.0, 20.0, 0.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 202,
            category: CategoryId::Door,
            placed: true,
            bbox: FeetBox { min: [4.0, 0.0, 0.0], max: [7.0, 0.8, 7.0] },
            refs: vec![],
        });
        writer
            .add_column(ColumnSpec {
                id: 203,
                structural: true,
                base_level_id: 100,
                base_level_elevation_m: 0.0,
                top_level_id: None,
                center_m: [2.0, 2.0],
                width_m: 0.30,
                depth_m: 0.30,
                height_m: 3.0,
                base_offset_m: 0.0,
                symbol_id: Some(9201),
                type_name: Some("W12x40 Column".into()),
            })
            .unwrap();
        writer
            .add_beam(BeamSpec {
                id: 204,
                level_id: 100,
                start_m: [2.0, 2.0],
                end_m: [6.0, 2.0],
                width_m: 0.20,
                depth_m: 0.40,
                top_z_m: 3.0,
            })
            .unwrap();
        writer.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 1,
            system_id: None,
            panel_name: "LP-1".into(),
            circuit_number: "1".into(),
            description: "Lighting".into(),
            voltage_v: 277.0,
            phases: 1,
            power_factor: 0.95,
            apparent_load_va: 1500.0,
            demand_factor: 0.85,
            breaker_rating_a: 20.0,
            wire_size_awg: "12 AWG".into(),
            partition_id: None,
        });
        writer.add_cost_rate(CostRateSpec {
            id: 1,
            classification_code: "03 30 00".into(),
            description: "Concrete Slab".into(),
            category: CategoryId::Floor,
            unit: QtoUnit::CubicMeter,
            unit_cost: 240.0,
            currency: "USD".into(),
            waste_factor_pct: 5.0,
        });

        let cat = StudioCatalog::default();
        let base = writer.export_ifc4().unwrap();
        let pass1 = enrich_ifc4_with_studio_semantics(&base.step_text, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);

        let count = |s: &str, pat: &str| s.lines().filter(|l| l.contains(pat)).count();
        for pat in [
            "=IFCBUILDINGSYSTEM(",
            "=IFCDISTRIBUTIONCIRCUIT(",
            "=IFCRELSERVICESBUILDINGS(",
            "=IFCMONETARYUNIT(",
            "=IFCCOSTSCHEDULE(",
            "=IFCCOSTITEM(",
            "=IFCCOSTVALUE(",
            "'Pset_DistributionSystemTypeElectrical'",
            "'ThermalTransmittance'",
            "'AcousticRating'",
        ] {
            let c1 = count(&pass1, pat);
            let c2 = count(&pass2, pat);
            assert!(c1 >= 1, "pass1 missing {pat}");
            assert_eq!(c1, c2, "double enrichment drifted count for {pat}: pass1={c1} vs pass2={c2}");
        }
        assert_eq!(count(&pass2, "=IFCCOSTSCHEDULE("), 1);
        assert_eq!(count(&pass2, "=IFCMONETARYUNIT("), 1);
    }

    #[test]
    fn wave11_double_enrichment_is_strictly_idempotent() {
        use revcraft_rvt_writer::{
            AnalyticalMemberSpec, AnalyticalNodeSpec, BoundarySupportKind, ElementSpec, EndReleaseKind, EnergySpaceSpec, FeetBox,
            HvacServiceKind, HvacZoneSpec, LevelSpec, LoadCaseCategory, LoadCaseSpec, RevisionNumberType, RevisionSpec, RvtWriter,
            SheetSpec, SpaceConditionKind, StructuralLoadKind, StructuralLoadSpec,
        };
        let mut writer = RvtWriter::new_project(2025, "wave11_double_enrich.rvt");
        writer.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        writer.add_element(ElementSpec {
            id: 200,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [20.0, 0.8, 10.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 201,
            category: CategoryId::Floor,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, -0.8], max: [20.0, 20.0, 0.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 202,
            category: CategoryId::Door,
            placed: true,
            bbox: FeetBox { min: [4.0, 0.0, 0.0], max: [7.0, 0.8, 7.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 203,
            category: CategoryId::AirTerminal,
            placed: true,
            bbox: FeetBox { min: [6.0, 6.0, 9.0], max: [8.0, 8.0, 9.5] },
            refs: vec![],
        });
        writer.energy_spaces.push(EnergySpaceSpec {
            id: 300,
            name: "Main Office".to_string(),
            number: "101".to_string(),
            level_id: 100,
            room_id: None,
            condition: SpaceConditionKind::Conditioned,
            floor_area_m2: 36.0,
            volume_m3: 108.0,
            occupant_count: 6.0,
            lighting_w_m2: 8.5,
            equipment_w_m2: 12.0,
            outdoor_air_l_s_person: 10.0,
            heating_setpoint_c: 21.0,
            cooling_setpoint_c: 24.0,
            infiltration_ach: 0.35,
            envelope_surfaces: vec![],
            bbox_min_m: [0.0, 0.0, 0.0],
            bbox_max_m: [6.0, 6.0, 3.0],
            partition_id: None,
        });
        writer.hvac_zones.push(HvacZoneSpec {
            id: 310,
            name: "North VAV Zone".to_string(),
            service_kind: HvacServiceKind::Vav,
            space_ids: vec![300],
            design_supply_airflow_l_s: 300.0,
            cooling_capacity_w: 4000.0,
            heating_capacity_w: 3500.0,
            partition_id: None,
        });
        writer.sheets.push(SheetSpec {
            id: 400,
            sheet_number: "A101".to_string(),
            sheet_name: "Floor Plan".to_string(),
            title_block_name: "ARCH D".to_string(),
            width_mm: 914.4,
            height_mm: 609.6,
            viewports: vec![],
        });
        writer.revisions.push(RevisionSpec {
            id: 401,
            sequence_number: 1,
            revision_number: "1".to_string(),
            date: "2026-12-31".to_string(),
            description: "IFC Issue".to_string(),
            issued_to: "GC".to_string(),
            issued_by: "RevCraft".to_string(),
            issued: true,
            number_type: RevisionNumberType::Numeric,
        });
        writer.analytical_nodes.push(AnalyticalNodeSpec {
            id: 500,
            position_m: [0.0, 0.0, 0.0],
            support: BoundarySupportKind::Fixed,
            translational_stiffness_kn_per_m: None,
            partition_id: None,
        });
        writer.analytical_nodes.push(AnalyticalNodeSpec {
            id: 501,
            position_m: [0.0, 0.0, 3.0],
            support: BoundarySupportKind::Pinned,
            translational_stiffness_kn_per_m: None,
            partition_id: None,
        });
        writer.analytical_members.push(AnalyticalMemberSpec {
            id: 510,
            physical_element_id: None,
            start_node_id: 500,
            end_node_id: 501,
            section_name: "W12x40".to_string(),
            area_cm2: 76.1,
            ix_cm4: 12900.0,
            iy_cm4: 1840.0,
            elastic_modulus_mpa: 200_000.0,
            start_release: EndReleaseKind::Fixed,
            end_release: EndReleaseKind::Fixed,
            partition_id: None,
        });
        writer.load_cases.push(LoadCaseSpec { id: 520, name: "DL1".to_string(), category: LoadCaseCategory::Dead, load_factor: 1.2 });
        writer.structural_loads.push(StructuralLoadSpec {
            id: 530,
            load_case_id: 520,
            target_id: 501,
            kind: StructuralLoadKind::PointLoad,
            force_kn: [0.0, 0.0, -20.0],
            moment_knm: [0.0, 0.0, 0.0],
            partition_id: None,
        });

        let cat = StudioCatalog::default();
        let base = writer.export_ifc4().unwrap();
        let pass1 = enrich_ifc4_with_studio_semantics(&base.step_text, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);

        let count = |s: &str, pat: &str| s.lines().filter(|l| l.contains(pat)).count();
        for pat in [
            "=IFCRELSPACEBOUNDARY(",
            "'Pset_SpaceThermalDesign'",
            "'Pset_SpaceOccupancyRequirements'",
            "=IFCASSET(",
            "'Pset_ManufacturerTypeInformation'",
            "'Pset_Warranty'",
            "=IFCDOCUMENTINFORMATION(",
            "=IFCDOCUMENTREFERENCE(",
            "=IFCRELASSOCIATESDOCUMENT(",
            "=IFCSTRUCTURALANALYSISMODEL(",
            "=IFCSTRUCTURALPOINTCONNECTION(",
            "=IFCSTRUCTURALCURVEMEMBER(",
            "=IFCSTRUCTURALLOADCASE(",
            "=IFCSTRUCTURALPOINTACTION(",
            "=IFCRELDECLARES(",
        ] {
            let c1 = count(&pass1, pat);
            let c2 = count(&pass2, pat);
            assert!(c1 >= 1, "pass1 missing {pat}");
            assert_eq!(c1, c2, "double enrichment drifted count for {pat}: pass1={c1} vs pass2={c2}");
        }
        assert_eq!(count(&pass2, "=IFCSTRUCTURALANALYSISMODEL("), 1);
        assert_eq!(pass1, pass2, "double enrichment must be strictly byte-identical");
        assert!(pass1.contains(".THERMODYNAMICTEMPERATUREUNIT.,$,.KELVIN."), "missing Kelvin SI unit");
        assert!(pass1.contains(".POWERUNIT.,$,.WATT."), "missing Watt SI unit");
        assert!(pass1.contains(".FORCEUNIT.,$,.NEWTON."), "missing Newton SI unit");
        assert!(pass1.contains(".VOLUMETRICFLOWRATEUNIT."), "missing VolumetricFlowRate derived unit");
        assert!(pass1.contains(".TORQUEUNIT."), "missing Torque derived unit");
        assert!(pass1.contains(".LINEARFORCEUNIT."), "missing LinearForce derived unit");
        assert!(pass1.contains(".LINEARMOMENTUNIT."), "missing LinearMoment derived unit");
        assert!(pass1.contains("=IFCMONETARYUNIT('USD');"), "missing USD monetary unit");
    }

    #[test]
    fn wave11_round2_edge_cases_and_guards() {
        use revcraft_rvt_writer::{
            AnalyticalMemberSpec, AnalyticalNodeSpec, BoundarySupportKind, ElementSpec, EndReleaseKind, EnergySpaceSpec, FeetBox,
            HvacServiceKind, HvacZoneSpec, LevelSpec, LoadCaseCategory, LoadCaseSpec, RevisionNumberType, RevisionSpec, RvtWriter,
            SpaceConditionKind, StructuralLoadKind, StructuralLoadSpec,
        };
        let mut writer = RvtWriter::new_project(2025, "wave11_r2_edges.rvt");
        writer.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        writer.add_element(ElementSpec {
            id: 200,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [20.0, 0.8, 10.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 203,
            category: CategoryId::AirTerminal,
            placed: true,
            bbox: FeetBox { min: [6.0, 6.0, 9.0], max: [8.0, 8.0, 9.5] },
            refs: vec![],
        });
        // Negative / double-negative / NaN inputs must clamp to 0.0 (never positive or NaN/inf)
        writer.energy_spaces.push(EnergySpaceSpec {
            id: 300,
            name: "Edge Space".to_string(),
            number: "101".to_string(),
            level_id: 100,
            room_id: None,
            condition: SpaceConditionKind::Unconditioned,
            floor_area_m2: 25.0,
            volume_m3: 75.0,
            occupant_count: -4.0,
            lighting_w_m2: -10.0,
            equipment_w_m2: f64::NAN,
            outdoor_air_l_s_person: -8.0,
            heating_setpoint_c: 21.0,
            cooling_setpoint_c: 24.0,
            infiltration_ach: 0.2,
            envelope_surfaces: vec![],
            bbox_min_m: [0.0, 0.0, 0.0],
            bbox_max_m: [5.0, 5.0, 3.0],
            partition_id: None,
        });
        // Empty/whitespace revision_number must be skipped (no bogus "REV-")
        writer.revisions.push(RevisionSpec {
            id: 401,
            sequence_number: 1,
            revision_number: "   ".to_string(),
            date: "2026-12-31".to_string(),
            description: "Blank rev".to_string(),
            issued_to: "GC".to_string(),
            issued_by: "RevCraft".to_string(),
            issued: false,
            number_type: RevisionNumberType::Numeric,
        });
        // Degenerate structural model (all nodes non-finite) must emit 0 orphan load cases/nodes
        writer.analytical_nodes.push(AnalyticalNodeSpec {
            id: 500,
            position_m: [f64::NAN, 0.0, 0.0],
            support: BoundarySupportKind::Fixed,
            translational_stiffness_kn_per_m: None,
            partition_id: None,
        });
        writer.analytical_members.push(AnalyticalMemberSpec {
            id: 510,
            physical_element_id: None,
            start_node_id: 500,
            end_node_id: 500,
            section_name: "W12x40".to_string(),
            area_cm2: 76.1,
            ix_cm4: 12900.0,
            iy_cm4: 1840.0,
            elastic_modulus_mpa: 200_000.0,
            start_release: EndReleaseKind::Fixed,
            end_release: EndReleaseKind::Fixed,
            partition_id: None,
        });
        writer.load_cases.push(LoadCaseSpec { id: 520, name: "DL1".to_string(), category: LoadCaseCategory::Dead, load_factor: -0.0 });
        writer.structural_loads.push(StructuralLoadSpec {
            id: 530,
            load_case_id: 520,
            target_id: 500,
            kind: StructuralLoadKind::PointLoad,
            force_kn: [0.0, 0.0, -20.0],
            moment_knm: [0.0, 0.0, 0.0],
            partition_id: None,
        });

        let cat = StudioCatalog::default();
        let base = writer.export_ifc4().unwrap();
        // Add duplicate HVAC zones after base export so enrich_ifc4_with_studio_semantics itself exercises in-pass dedupe
        writer.hvac_zones.push(HvacZoneSpec {
            id: 310,
            name: "North VAV Zone".to_string(),
            service_kind: HvacServiceKind::Vav,
            space_ids: vec![300],
            design_supply_airflow_l_s: 100.0,
            cooling_capacity_w: 1000.0,
            heating_capacity_w: 1000.0,
            partition_id: None,
        });
        writer.hvac_zones.push(HvacZoneSpec {
            id: 311,
            name: "  north vav zone  ".to_string(),
            service_kind: HvacServiceKind::Vav,
            space_ids: vec![300],
            design_supply_airflow_l_s: 100.0,
            cooling_capacity_w: 1000.0,
            heating_capacity_w: 1000.0,
            partition_id: None,
        });
        // Inject a DEGREE_CELSIUS unit into base to verify Kelvin is NOT added and temperatures emit in °C
        let base_celsius = base.step_text.replace(
            "ENDSEC;\nEND-ISO-10303-21;",
            "#99990=IFCSIUNIT(*,.THERMODYNAMICTEMPERATUREUNIT.,$,.DEGREE_CELSIUS.);\nENDSEC;\nEND-ISO-10303-21;",
        );
        let pass1 = enrich_ifc4_with_studio_semantics(&base_celsius, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);

        assert_eq!(pass1, pass2, "edge-case double enrichment must be byte-identical");
        assert_eq!(pass1.lines().filter(|l| l.contains("=IFCZONE(")).count(), 1, "duplicate HVAC zone leaked");
        assert!(!pass1.contains("'REV-'"), "empty revision_number emitted bogus REV-");
        assert_eq!(pass1.lines().filter(|l| l.contains("=IFCSTRUCTURALANALYSISMODEL(")).count(), 0);
        assert_eq!(pass1.lines().filter(|l| l.contains("=IFCSTRUCTURALLOADCASE(")).count(), 0, "orphan load case leaked");
        assert!(pass1.contains("IFCTHERMODYNAMICTEMPERATUREMEASURE(24.00)"), "expected Celsius 24.00 when DEGREE_CELSIUS declared");
        assert!(!pass1.contains(".THERMODYNAMICTEMPERATUREUNIT.,$,.KELVIN."), "must not register conflicting Kelvin unit");
        assert!(pass1.contains("IFCPOWERMEASURE(0.00)"), "negative/NaN heat gain must clamp to 0.00");
        assert!(pass1.contains("IFCVOLUMETRICFLOWRATEMEASURE(0.000000)"), "double-negative ventilation must clamp to 0.000000");
        assert!(!pass1.contains("NaN") && !pass1.contains("inf"));
    }

    #[test]
    fn wave12_double_enrichment_is_strictly_idempotent() {
        use revcraft_rvt_writer::{
            AssemblySpec, BoltGrade, BuildingPadSpec, ElementSpec, FeetBox, LevelSpec, ModelGroupInstanceSpec, ModelGroupTypeSpec,
            RebarBarTypeSpec, RebarHookSpec, RebarLayoutRule, RebarSpec, RvtWriter, SteelConnectionKind, StructuralConnectionSpec,
            ToposurfaceSpec, Transform3D,
        };
        let mut writer = RvtWriter::new_project(2025, "wave12_double_enrich.rvt");
        writer.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        writer.add_element(ElementSpec {
            id: 200,
            category: CategoryId::StructuralColumn,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.5, 1.5, 12.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 201,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 11.0], max: [18.0, 1.2, 12.0] },
            refs: vec![],
        });
        writer.rebar_bar_types.push(RebarBarTypeSpec {
            id: 300,
            name: "#5 (16M)".to_string(),
            grade: "ASTM A615 Gr 60".to_string(),
            bar_diameter_mm: 16.0,
            standard_bend_diameter_mm: 96.0,
            standard_hook_bend_diameter_mm: 96.0,
            material_id: None,
        });
        writer.rebars.push(RebarSpec {
            id: 310,
            bar_type_id: 300,
            host_element_id: 200,
            centerline_pts_m: vec![[0.2, 0.2, 0.1], [0.2, 0.2, 3.5]],
            distribution_dir: [1.0, 0.0, 0.0],
            array_length_m: 0.3,
            layout: RebarLayoutRule::FixedNumber { count: 4 },
            start_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 200.0 }),
            end_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 200.0 }),
            cover_mm: 40.0,
            partition_id: None,
        });
        writer.structural_connections.push(StructuralConnectionSpec {
            id: 400,
            name: "Moment End Plate C1".to_string(),
            kind: SteelConnectionKind::MomentEndPlate,
            primary_member_id: 200,
            secondary_member_id: Some(201),
            origin_m: [0.25, 0.25, 3.4],
            bolt_grade: BoltGrade::A490,
            bolt_diameter_mm: 22.0,
            bolt_count: 8,
            plate_thickness_mm: 25.0,
            weld_size_mm: 10.0,
            design_shear_kn: 180.0,
            design_tension_kn: 120.0,
            partition_id: None,
        });
        writer.assemblies.push(AssemblySpec {
            id: 500,
            name: "Portal Frame Bay 1".to_string(),
            assembly_code: "PF-01".to_string(),
            member_ids: vec![200, 201],
            origin_m: [0.0, 0.0, 0.0],
            estimated_mass_kg: 1420.5,
            sheet_id: None,
            partition_id: None,
        });
        writer.model_group_types.push(ModelGroupTypeSpec {
            id: 600,
            name: "Typical Structural Bay".to_string(),
            member_ids: vec![200, 201],
        });
        writer.model_group_instances.push(ModelGroupInstanceSpec {
            id: 610,
            group_type_id: 600,
            level_id: 100,
            transform: Transform3D::identity(),
            partition_id: None,
        });
        writer.toposurfaces.push(ToposurfaceSpec {
            id: 700,
            name: "Main Site TIN".to_string(),
            points_m: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.4], [20.0, 15.0, 1.1], [0.0, 15.0, 0.2]],
            triangles: vec![],
            material_id: None,
            partition_id: None,
        });
        writer.building_pads.push(BuildingPadSpec {
            id: 710,
            name: "Main Pad".to_string(),
            toposurface_id: 700,
            level_id: 100,
            elevation_offset_m: 0.0,
            thickness_m: 0.3,
            boundary_xy_m: vec![[2.0, 2.0], [12.0, 2.0], [12.0, 10.0], [2.0, 10.0]],
            material_id: None,
            partition_id: None,
        });

        let cat = StudioCatalog::default();
        let base = writer.export_ifc4().unwrap();
        let pass1 = enrich_ifc4_with_studio_semantics(&base.step_text, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);

        assert_eq!(pass1, pass2, "Wave 12 double enrichment must be strictly byte-identical");
        assert!(pass1.contains("'ASTM A615 Gr 60'"), "missing rebar steel grade");
        assert!(pass1.contains("'Qto_ReinforcingElementBaseQuantities'"));
        assert!(pass1.contains("'Pset_ReinforcingBarPitchOfSteel'"));
        assert!(pass1.contains("'Pset_MechanicalFastenerBolt'"));
        assert!(pass1.contains("'Pset_ElementAssemblyCommon'"));
        assert!(pass1.contains("=IFCGROUP("), "missing model group IfcGroup");
        assert!(pass1.contains("=IFCRELCONNECTSELEMENTS("), "missing IfcRelConnectsElements");
        assert!(pass1.contains("=IFCTRIANGULATEDFACESET("), "missing TIN IfcTriangulatedFaceSet");
        assert!(pass1.contains("'Qto_SiteBaseQuantities'"));
        assert!(pass1.contains("'Pset_SiteCommon'"));
        assert!(pass1.contains(".MASSUNIT.,.KILO.,.GRAM."), "missing kg SI mass unit");
        assert!(pass1.contains(".FORCEUNIT.,$,.NEWTON."), "missing N SI force unit");
    }

    #[test]
    fn wave12_edge_cases_oob_tris_degenerate_nan_units_and_no_bldg_placement() {
        use revcraft_rvt_writer::{
            AssemblySpec, BoltGrade, ElementSpec, FeetBox, LevelSpec, ModelGroupInstanceSpec, ModelGroupTypeSpec, RebarBarTypeSpec,
            RebarHookSpec, RebarLayoutRule, RebarSpec, RvtWriter, SteelConnectionKind, StructuralConnectionSpec, ToposurfaceSpec,
            Transform3D,
        };
        let mut writer = RvtWriter::new_project(2025, "wave12_edges.rvt");
        writer.add_level(LevelSpec::from_meters(100, "Level 1", 0.0).unwrap());
        writer.add_element(ElementSpec {
            id: 200,
            category: CategoryId::StructuralColumn,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.5, 1.5, 12.0] },
            refs: vec![],
        });
        writer.add_element(ElementSpec {
            id: 201,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 11.0], max: [18.0, 1.2, 12.0] },
            refs: vec![],
        });
        writer.rebar_bar_types.push(RebarBarTypeSpec {
            id: 300,
            name: "Bad".to_string(),
            grade: "   ".to_string(),
            bar_diameter_mm: 16.0,
            standard_bend_diameter_mm: 96.0,
            standard_hook_bend_diameter_mm: 96.0,
            material_id: None,
        });
        writer.rebars.push(RebarSpec {
            id: 310,
            bar_type_id: 300,
            host_element_id: 200,
            centerline_pts_m: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 2.0]],
            distribution_dir: [1.0, 0.0, 0.0],
            array_length_m: 0.0,
            layout: RebarLayoutRule::Single,
            start_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 100.0 }),
            end_hook: None,
            cover_mm: 40.0,
            partition_id: None,
        });
        writer.rebars.push(RebarSpec {
            id: 311,
            bar_type_id: 300,
            host_element_id: 200,
            centerline_pts_m: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 2.0]],
            distribution_dir: [1.0, 0.0, 0.0],
            array_length_m: 0.5,
            layout: RebarLayoutRule::NumberWithSpacing { count: 3, spacing_mm: 150.0 },
            start_hook: None,
            end_hook: None,
            cover_mm: 40.0,
            partition_id: None,
        });
        writer.structural_connections.push(StructuralConnectionSpec {
            id: 400,
            name: "Conn".to_string(),
            kind: SteelConnectionKind::ShearTab,
            primary_member_id: 200,
            secondary_member_id: Some(201),
            origin_m: [0.0, 0.0, 3.0],
            bolt_grade: BoltGrade::Iso10_9,
            bolt_diameter_mm: 20.0,
            bolt_count: 0,
            plate_thickness_mm: 20.0,
            weld_size_mm: 8.0,
            design_shear_kn: 100.0,
            design_tension_kn: 50.0,
            partition_id: None,
        });
        writer.assemblies.push(AssemblySpec {
            id: 500,
            name: "Anon Assembly".to_string(),
            assembly_code: "   ".to_string(),
            member_ids: vec![200],
            origin_m: [0.0, 0.0, 0.0],
            estimated_mass_kg: 50.0,
            sheet_id: None,
            partition_id: None,
        });
        writer.model_group_types.push(ModelGroupTypeSpec { id: 600, name: "  ".to_string(), member_ids: vec![200] });
        writer.model_group_instances.push(ModelGroupInstanceSpec {
            id: 610,
            group_type_id: 600,
            level_id: 100,
            transform: Transform3D::identity(),
            partition_id: None,
        });
        // Valid right triangle (50 m^2) + separate OOB toposurface to prove safe skip without panic
        writer.toposurfaces.push(ToposurfaceSpec {
            id: 700,
            name: "Edge TIN".to_string(),
            points_m: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
            triangles: vec![[0, 1, 2]],
            material_id: None,
            partition_id: None,
        });
        // Out-of-bounds triangle index must never panic or emit invalid CoordIndex
        writer.toposurfaces.push(ToposurfaceSpec {
            id: 701,
            name: "OOB TIN".to_string(),
            points_m: vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, 5.0, 0.0]],
            triangles: vec![[0, 1, 99]],
            material_id: None,
            partition_id: None,
        });

        let cat = StudioCatalog::default();
        let base = writer.export_ifc4().unwrap();
        // Inject non-finite / negative values post-base-export to verify phase127 enrichment guards directly
        writer.rebar_bar_types[0].bar_diameter_mm = f64::NAN;
        writer.rebar_bar_types[0].standard_bend_diameter_mm = f64::INFINITY;
        writer.rebar_bar_types[0].standard_hook_bend_diameter_mm = -10.0;
        writer.rebars[0].start_hook = Some(RebarHookSpec { angle_deg: 90.0, extension_mm: f64::NAN });
        writer.rebars[0].cover_mm = f64::INFINITY;
        writer.structural_connections[0].bolt_diameter_mm = f64::NAN;
        writer.structural_connections[0].plate_thickness_mm = f64::INFINITY;
        writer.structural_connections[0].weld_size_mm = -5.0;
        writer.structural_connections[0].design_tension_kn = f64::NAN;
        // Inject pre-existing .MASSUNIT. in GRAMS and .FORCEUNIT. in KILONEWTONS to verify exact unit scaling
        let custom_units = base.step_text.replace(
            "IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);",
            "IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n#9901=IFCSIUNIT(*,.MASSUNIT.,$,.GRAM.);\n#9902=IFCSIUNIT(*,.FORCEUNIT.,.KILO.,.NEWTON.);",
        );
        let pass1 = enrich_ifc4_with_studio_semantics(&custom_units, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);
        assert_eq!(pass1, pass2, "edge-case double enrichment must be byte-identical");
        assert!(
            !pass1.contains("NaN")
                && !pass1.contains("(inf)")
                && !pass1.contains(",inf,")
                && !pass1.contains("(-inf)")
                && !pass1.contains("Infinity"),
            "no NaN/inf allowed in STEP"
        );
        assert!(pass1.contains("IFCIDENTIFIER('ASM-500')"), "empty assembly_code should fall back to ASM-500");
        assert!(pass1.contains("'Model Group (#610)'"), "empty group name should fall back to Model Group (#610)");
        // 50 kg assembly in GRAMS must be 50000.00
        assert!(pass1.contains("IFCMASSMEASURE(50000.00)"), "MASSUNIT .GRAM. must scale 50 kg -> 50000.00 g");
        // 100 kN shear in KILONEWTONS must be 100.00
        assert!(pass1.contains("IFCFORCEMEASURE(100.00)"), "FORCEUNIT .KILO. .NEWTON. must scale 100 kN -> 100.00 kN");
        // Only the 1 valid triangle (1,2,3) survives; area = 50.0000 m^2, and OOB 701 emits no CoordIndex
        assert!(pass1.contains("IFCTRIANGULATEDFACESET("), "valid triangle must still tessellate");
        assert!(pass1.contains("((1,2,3))"), "only valid triangle (1,2,3) should survive collinear filter");
        assert!(pass1.contains("IFCQUANTITYAREA('GrossArea',$,$,50.0000,$)"), "filtered TIN area must be exact 50.0000 m^2");

        // Also test bldg_pl_candidate == None path: remove IFCBUILDING so world_identity_pl_sid allocates lazily and stays idempotent
        let no_bldg = base.step_text.replace("IFCBUILDING(", "IFCNOTBUILDING(");
        let nb1 = enrich_ifc4_with_studio_semantics(&no_bldg, &writer, &cat);
        let nb2 = enrich_ifc4_with_studio_semantics(&nb1, &writer, &cat);
        assert_eq!(nb1, nb2, "bldg_pl_candidate == None double enrichment must be strictly byte-identical");
    }

    #[test]
    fn wave13_areas_options_links_keynotes_spools_enrichment_is_idempotent() {
        use revcraft_rvt_writer::{
            AreaSchemeKind, AreaSchemeSpec, AreaSpec, CategoryId, DesignOptionSetSpec, DesignOptionSpec, ElementDesignOptionSpec,
            ElementSpec, FabricationDiscipline, FabricationSpoolSpec, FabricationStatus, FeetBox, KeynoteEntrySpec, KeynoteNumbering,
            KeynoteTagSpec, LevelSpec, LinkPositioning, OccupancyGroup, RvtLinkSpec, RvtWriter, Transform3D,
        };
        let mut writer = RvtWriter::new_project(2025, "w13.rvt");
        writer.levels.push(LevelSpec { id: 100, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
        writer.elements.push(ElementSpec {
            id: 200,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [20.0, 0.8, 10.0] },
            refs: vec![],
        });
        writer.elements.push(ElementSpec {
            id: 201,
            category: CategoryId::Pipe,
            placed: true,
            bbox: FeetBox { min: [0.0, 5.0, 9.0], max: [10.0, 5.4, 9.4] }, // 10 ft = 3.048 m
            refs: vec![],
        });
        writer.area_schemes.push(AreaSchemeSpec {
            id: 300,
            name: "Rentable".to_string(),
            kind: AreaSchemeKind::RentableBoma,
            description: "BOMA Rentable Area Plan".to_string(),
        });
        writer.areas.push(AreaSpec {
            id: 301,
            scheme_id: 300,
            level_id: 100,
            name: "North Office Suite".to_string(),
            number: "A-101".to_string(),
            occupancy: OccupancyGroup::Business,
            custom_load_factor_m2_per_person: None,
            boundary_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]], // 80 m^2, perim 36 m, occ = ceil(80/13.94) = 6
            elevation_m: 0.0,
            partition_id: None,
        });
        writer.design_option_sets.push(DesignOptionSetSpec { id: 400, name: "Facade Scheme".to_string() });
        writer.design_options.push(DesignOptionSpec {
            id: 401,
            set_id: 400,
            name: "Option A - Curtain Wall".to_string(),
            is_primary: true,
        });
        writer.element_design_options.push(ElementDesignOptionSpec { element_id: 200, design_option_id: 401 });
        writer.rvt_links.push(RvtLinkSpec {
            id: 500,
            link_type_id: 501,
            name: "MEP_Coordination.rvt".to_string(),
            relative_path: "links/MEP_Coordination.rvt".to_string(),
            positioning: LinkPositioning::BySharedCoordinates,
            transform: Transform3D::translate_m([12.5, -4.0, 0.0]),
            local_bounds_m: [0.0, 0.0, 0.0, 30.0, 20.0, 12.0],
            pinned: true,
            room_bounding: true,
            partition_id: None,
        });
        writer.keynote_entries.push(KeynoteEntrySpec { key: "03 00 00".to_string(), text: "Concrete".to_string(), parent_key: None });
        writer.keynote_entries.push(KeynoteEntrySpec {
            key: "03 30 00".to_string(),
            text: "Cast-in-Place Concrete".to_string(),
            parent_key: Some("03 00 00".to_string()),
        });
        writer.keynote_tags.push(KeynoteTagSpec {
            id: 600,
            view_id: 1,
            host_element_id: Some(200),
            keynote_key: "03 30 00".to_string(),
            head_xy_m: [2.0, 2.0],
            leader_end_xy_m: Some([1.0, 0.4]),
            numbering: KeynoteNumbering::ByKeynote,
            partition_id: None,
        });
        writer.fabrication_spools.push(FabricationSpoolSpec {
            id: 700,
            spool_code: "SP-P101".to_string(),
            name: "CHW Main Header".to_string(),
            discipline: FabricationDiscipline::Piping,
            status: FabricationStatus::IssuedForFab,
            material_grade: "ASTM A53 Gr. B".to_string(),
            member_element_ids: vec![201],
            shop_weld_count: 6,
            field_weld_count: 2,
            unit_weight_kg_per_m: 25.0, // 3.048 m * 25.0 = 76.2000 kg
        });

        let base = writer.export_ifc4().unwrap();
        let cat = StudioCatalog::default();
        let pass1 = enrich_ifc4_with_studio_semantics(&base.step_text, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);
        assert_eq!(pass1, pass2, "Wave 13 double enrichment must be strictly byte-identical");

        // Verify Area Plan / SpatialZone + Zone + IBC OccupantLoad = ceil(80 / 13.94) = 6
        assert!(pass1.contains("=IFCSPATIALZONE("), "missing IfcSpatialZone");
        assert!(pass1.contains("'North Office Suite'"), "missing spatial zone name");
        assert!(pass1.contains("'Qto_SpaceBaseQuantities'"), "missing Qto_SpaceBaseQuantities");
        assert!(pass1.contains("IFCQUANTITYAREA('NetFloorArea',$,$,80.0000,$)"), "exact NetFloorArea 80.0000");
        assert!(pass1.contains("IFCQUANTITYLENGTH('GrossPerimeter',$,$,36.0000,$)"), "exact GrossPerimeter 36.0000");
        assert!(pass1.contains("'Pset_ZoneCommon'"), "missing Pset_ZoneCommon");
        assert!(pass1.contains("'RevCraft_AreaOccupancy'"), "missing RevCraft_AreaOccupancy");
        assert!(pass1.contains("IFCCOUNTMEASURE(6)"), "exact IBC Business OccupantLoad ceil(80/13.94)=6");
        assert!(pass1.contains("=IFCZONE(") && pass1.contains("'Rentable'"), "missing AreaScheme IfcZone");
        // Verify Design Option
        assert!(pass1.contains("'Facade Scheme :: Option A - Curtain Wall'"), "missing DesignOption IfcGroup");
        assert!(pass1.contains("'RevCraft_DesignOption'"), "missing RevCraft_DesignOption");
        // Verify RVT Link DocumentReference (WR1: Name=$)
        assert!(pass1.contains("IFCDOCUMENTINFORMATION('RVTLINK-500','MEP_Coordination.rvt'"), "missing RVT Link IfcDocumentInformation");
        assert!(
            pass1.contains("IFCDOCUMENTREFERENCE('links/MEP_Coordination.rvt','RVTLINK-500',$,'"),
            "missing WR1-valid IfcDocumentReference"
        );
        // Verify CSI MasterFormat Keynotes hierarchy & association (exact parent -> child ReferencedSource)
        let cls_line = pass1
            .lines()
            .find(|l| l.contains("=IFCCLASSIFICATION(") && l.contains("'CSI MasterFormat Keynotes'"))
            .expect("missing CSI Keynote IfcClassification");
        let cls_id = cls_line.split('=').next().expect("cls sid").trim();
        let parent_kn_line =
            pass1.lines().find(|l| l.contains("=IFCCLASSIFICATIONREFERENCE($,'03 00 00','Concrete',")).expect("missing parent keynote ref");
        assert!(parent_kn_line.contains(&format!(",{cls_id},$,$);")), "parent keynote must reference CSI root classification");
        let parent_kn_id = parent_kn_line.split('=').next().expect("parent kn sid").trim();
        let child_kn_line = pass1
            .lines()
            .find(|l| l.contains("=IFCCLASSIFICATIONREFERENCE($,'03 30 00','Cast-in-Place Concrete',"))
            .expect("missing child keynote ref");
        assert!(child_kn_line.contains(&format!(",{parent_kn_id},$,$);")), "child keynote must reference parent keynote SID");
        assert!(pass1.contains("'KeynoteRef'"), "missing KeynoteRef IfcRelAssociatesClassification");
        // Verify OmniClass + CSI MasterFormat Keynotes coexist without collision
        assert_eq!(
            pass1.lines().filter(|l| l.contains("=IFCCLASSIFICATION(")).count(),
            2,
            "OmniClass and CSI MasterFormat Keynotes must coexist"
        );
        // Verify Fabrication Spool + exact mass 3.048 * 25.0 = 76.2000 kg
        assert!(pass1.contains("'SP-P101 - CHW Main Header'"), "missing FabricationSpool IfcGroup");
        assert!(pass1.contains("'RevCraft_FabricationSpool'"), "missing RevCraft_FabricationSpool");
        assert!(pass1.contains("IFCMASSMEASURE(76.2000)"), "exact spool estimated mass 76.2000 kg");
    }

    #[test]
    fn wave13_edge_cases_non_finite_empty_names_cycles_and_mass_units() {
        use revcraft_rvt_writer::{
            AreaSchemeKind, AreaSchemeSpec, AreaSpec, CategoryId, DesignOptionSetSpec, DesignOptionSpec, ElementSpec,
            FabricationDiscipline, FabricationSpoolSpec, FabricationStatus, FeetBox, KeynoteEntrySpec, LevelSpec, LinkPositioning,
            OccupancyGroup, RvtLinkSpec, RvtWriter, Transform3D,
        };
        let mut writer = RvtWriter::new_project(2025, "w13.rvt");
        writer.levels.push(LevelSpec { id: 100, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        writer.elements.push(ElementSpec {
            id: 201,
            category: CategoryId::Pipe,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [10.0, 0.4, 0.4] }, // 3.048 m
            refs: vec![],
        });
        writer.area_schemes.push(AreaSchemeSpec {
            id: 300,
            name: "   ".to_string(),
            kind: AreaSchemeKind::GrossBuilding,
            description: "  ".to_string(),
        });
        writer.areas.push(AreaSpec {
            id: 301,
            scheme_id: 300,
            level_id: 100,
            name: "   ".to_string(),
            number: "   ".to_string(),
            occupancy: OccupancyGroup::AssemblyConcentrated,
            custom_load_factor_m2_per_person: None,
            boundary_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        writer.design_option_sets.push(DesignOptionSetSpec { id: 400, name: "  ".to_string() });
        writer.design_options.push(DesignOptionSpec { id: 401, set_id: 400, name: "  ".to_string(), is_primary: false });
        writer.rvt_links.push(RvtLinkSpec {
            id: 500,
            link_type_id: 501,
            name: "L".to_string(),
            relative_path: "a/b.rvt".to_string(),
            positioning: LinkPositioning::ManualOrigin,
            transform: Transform3D::identity(),
            local_bounds_m: [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            pinned: false,
            room_bounding: false,
            partition_id: None,
        });
        // Cyclic keynotes (A -> B -> A) must terminate cleanly without infinite loop
        writer.keynote_entries.push(KeynoteEntrySpec {
            key: "K-A".to_string(),
            text: "Cycle A".to_string(),
            parent_key: Some("K-B".to_string()),
        });
        writer.keynote_entries.push(KeynoteEntrySpec {
            key: "K-B".to_string(),
            text: "Cycle B".to_string(),
            parent_key: Some("K-A".to_string()),
        });
        writer.fabrication_spools.push(FabricationSpoolSpec {
            id: 700,
            spool_code: "  ".to_string(),
            name: "  ".to_string(),
            discipline: FabricationDiscipline::Ductwork,
            status: FabricationStatus::InShop,
            material_grade: "  ".to_string(),
            member_element_ids: vec![201],
            shop_weld_count: 1,
            field_weld_count: 0,
            unit_weight_kg_per_m: 10.0, // 3.048 m * 10 = 30.48 kg -> 30480.0000 g
        });

        let base = writer.export_ifc4().unwrap();
        // Inject non-finite fields post-base-export to test phase127 defensive guards
        writer.areas[0].elevation_m = f64::NAN;
        writer.areas[0].custom_load_factor_m2_per_person = Some(f64::INFINITY);
        writer.rvt_links[0].transform.origin_m = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

        let custom_units = base.step_text.replace(
            "IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);",
            "IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n#9901=IFCSIUNIT(*,.MASSUNIT.,$,.GRAM.);",
        );
        let cat = StudioCatalog::default();
        let pass1 = enrich_ifc4_with_studio_semantics(&custom_units, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);
        assert_eq!(pass1, pass2, "Wave 13 edge-case double enrichment must be byte-identical");
        assert!(
            !pass1.contains("NaN")
                && !pass1.contains("(inf)")
                && !pass1.contains(",inf,")
                && !pass1.contains("(-inf)")
                && !pass1.contains("Infinity"),
            "no NaN/inf allowed in STEP"
        );
        assert!(pass1.contains("'Area AREA-301'"), "empty area name/number fallback");
        assert!(pass1.contains("'Area Scheme (#300)'"), "empty area scheme fallback");
        assert!(pass1.contains("'Default Option Set :: Option #401'"), "empty option/set fallback");
        assert!(pass1.contains("IFCCLASSIFICATIONREFERENCE($,'K-A','Cycle A',"), "cyclic keynote K-A must emit");
        assert!(pass1.contains("IFCCLASSIFICATIONREFERENCE($,'K-B','Cycle B',"), "cyclic keynote K-B must emit");
        assert!(pass1.contains("IFCMASSMEASURE(30480.0000)"), "MASSUNIT .GRAM. must scale 30.48 kg -> 30480.0000 g");

        // Degenerate polygon (<3 vertices), extreme overflow guards, and bldg_pl_candidate == None path
        writer.areas.push(AreaSpec {
            id: 302,
            scheme_id: 300,
            level_id: 100,
            name: "Degenerate Zone".to_string(),
            number: "A-DEG".to_string(),
            occupancy: OccupancyGroup::Business,
            custom_load_factor_m2_per_person: Some(1e-300),
            boundary_m: vec![[0.0, 0.0], [1.0, 0.0]],
            elevation_m: 0.0,
            partition_id: None,
        });
        writer.areas[0].custom_load_factor_m2_per_person = Some(1e-308);
        writer.fabrication_spools[0].unit_weight_kg_per_m = f64::MAX / 2.0;
        let no_bldg = custom_units.replace("IFCBUILDING(", "IFCNOTBUILDING(");
        let nb1 = enrich_ifc4_with_studio_semantics(&no_bldg, &writer, &cat);
        let nb2 = enrich_ifc4_with_studio_semantics(&nb1, &writer, &cat);
        assert_eq!(nb1, nb2, "Wave 13 degenerate/overflow/no-building double enrichment must be byte-identical");
        assert!(
            !nb1.contains("NaN") && !nb1.contains("(inf)") && !nb1.contains(",inf,") && !nb1.contains("18446744073709551615"),
            "no NaN/inf/u64::MAX overflow allowed in STEP"
        );
        assert!(nb1.contains("'Degenerate Zone'") && nb1.contains("IFCMASSMEASURE(0.0000)"), "overflow mass must clamp safely to 0.0000");
    }

    #[test]
    fn wave14_pads_clouds_hydraulics_scans_docs_ifc4_and_idempotent() {
        use revcraft_rvt_writer::{
            AnnotationTagSpec, BuildingPadSpec, CategoryId, DimensionKind, DimensionSpec, ElementSpec, FeetBox, LevelSpec,
            MepFittingHydraulicKind, MepFittingHydraulicSpec, PaperSizeSpec, PointCloudFormat, PointCloudSample, PointCloudScanSpec,
            RevisionCloudSpec, RevisionNumberType, RevisionSpec, RvtWriter, TagLeaderStyle, TagOrientation, TitleBlockSpec, Transform3D,
        };

        let mut writer = RvtWriter::new_project(2025, "w14.rvt");
        writer.levels.push(LevelSpec { id: 100, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
        writer.elements.push(ElementSpec {
            id: 201,
            category: CategoryId::DuctFitting,
            placed: true,
            bbox: FeetBox { min: [3.0, 3.0, 9.0], max: [4.5, 4.5, 10.2] },
            refs: vec![],
        });
        writer.building_pads.push(BuildingPadSpec {
            id: 301,
            name: "Main Tower Pad".to_string(),
            toposurface_id: 90,
            level_id: 100,
            elevation_offset_m: -0.5,
            thickness_m: 0.45,
            boundary_xy_m: vec![[0.0, 0.0], [20.0, 0.0], [20.0, 12.0], [0.0, 12.0]],
            material_id: None,
            partition_id: None,
        });
        writer.revisions.push(RevisionSpec {
            id: 401,
            sequence_number: 1,
            revision_number: "R1".to_string(),
            date: "2026-12-31".to_string(),
            description: "Issued for Permit".to_string(),
            issued_to: "DOB".to_string(),
            issued_by: "RevCraft Arch".to_string(),
            issued: true,
            number_type: RevisionNumberType::Numeric,
        });
        writer.revision_clouds.push(RevisionCloudSpec {
            id: 402,
            revision_id: 401,
            view_or_sheet_id: 700,
            boundary_xy_m: vec![[2.0, 2.0], [6.0, 2.0], [6.0, 5.0], [2.0, 5.0]],
            mark: Some("RC-01".to_string()),
            comments: Some("Revised mechanical shaft opening".to_string()),
            tag_id: None,
            partition_id: None,
        });
        writer.mep_fitting_hydraulics.push(MepFittingHydraulicSpec {
            fitting_id: 201,
            system_id: 50,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.35,
            equivalent_length_m: 2.4,
            design_flow_lps: 450.0,
            velocity_mps: 6.2,
            pressure_drop_pa: 18.5,
            insulation_thickness_mm: 25.0,
            lining_thickness_mm: 12.0,
        });
        writer.point_clouds.push(PointCloudScanSpec {
            id: 501,
            name: "Lobby Lidar Scan".to_string(),
            format: PointCloudFormat::Las14,
            source_path: "scans/lobby_2026.las".to_string(),
            registration: Transform3D::translate_m([1.0, 2.0, 0.0]),
            voxel_size_m: 0.05,
            samples: vec![
                PointCloudSample { position_m: [0.0, 0.0, 0.0], intensity: 1200, classification: 2 },
                PointCloudSample { position_m: [10.0, 8.0, 3.5], intensity: 2400, classification: 6 },
            ],
        });
        writer.title_blocks.push(TitleBlockSpec {
            id: 601,
            sheet_id: 700,
            family_name: "Arch D TitleBlock".to_string(),
            type_name: "24x36".to_string(),
            paper_size: PaperSizeSpec::ArchD,
            width_mm: 914.4,
            height_mm: 609.6,
            drawn_by: "JM".to_string(),
            checked_by: "AR".to_string(),
            designed_by: "RS".to_string(),
            approved_by: "PE".to_string(),
            issue_date: "2026-12-31".to_string(),
            project_number: "RC-2026-01".to_string(),
            project_name: "Wave 14 Complete BIM".to_string(),
            client_name: "RevCraft Studio".to_string(),
            scale_label: "1:100".to_string(),
            custom_parameters: vec![],
            partition_id: None,
        });
        writer.annotation_tags.push(AnnotationTagSpec {
            id: 602,
            view_id: 701,
            host_element_id: 201,
            tag_category: CategoryId::DuctFitting,
            head_position_m: [1.25, 1.25, 3.0],
            orientation: TagOrientation::Horizontal,
            has_leader: true,
            leader_style: TagLeaderStyle::AttachedEnd,
            leader_elbow_m: None,
            leader_end_m: None,
            label_text: "SA-ELB-01".to_string(),
            partition_id: None,
        });
        writer.dimensions.push(DimensionSpec {
            id: 603,
            view_id: 701,
            kind: DimensionKind::Linear,
            dimension_line_origin_m: [0.0, 0.0, 0.0],
            dimension_line_dir: [1.0, 0.0, 0.0],
            references: vec![],
            segments: vec![],
            measured_values: vec![4.5, 5.5],
            locked: true,
            partition_id: None,
        });

        let base_ifc = writer.export_ifc4().expect("ifc4").step_text;
        let cat = StudioCatalog::default();
        let pass1 = enrich_ifc4_with_studio_semantics(&base_ifc, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);
        assert_eq!(pass1, pass2, "Wave 14 double enrichment must be strictly byte-identical");

        // 22a. Building Pad (enriches existing RVT-301 IfcSlab .BASESLAB. without duplicating it)
        assert!(pass1.contains("'RVT-301',.BASESLAB.)"), "missing Building Pad IfcSlab .BASESLAB.");
        assert_eq!(pass1.matches(".BASESLAB.)").count(), 1, "must enrich existing pad slab without duplicating");
        assert!(pass1.contains("'RevCraft_BuildingPad'"), "missing RevCraft_BuildingPad Pset");
        assert!(pass1.contains("IFCQUANTITYAREA('GrossArea',$,$,240.0000,$)"), "expected 20x12=240.0000 GrossArea");
        assert!(pass1.contains("IFCQUANTITYVOLUME('GrossVolume',$,$,108.0000,$)"), "expected 240*0.45=108.0000 GrossVolume");
        // 22b. Revision Cloud + Curve2D + Revision Document link
        assert!(pass1.contains("'Revision Cloud 402'"), "missing Revision Cloud IfcAnnotation");
        assert!(pass1.contains("'Annotation','Curve2D'"), "missing Curve2D representation on Revision Cloud");
        assert!(pass1.contains("'RevCraft_RevisionCloud'"), "missing RevCraft_RevisionCloud Pset");
        assert!(pass1.contains("'RevisionCloudDocument'"), "missing RevisionCloud -> Revision IfcDocumentInformation link");
        // 22c. MEP Fitting Hydraulics + Pressure/Velocity units
        assert!(pass1.contains("'RevCraft_MepFittingHydraulics'"), "missing RevCraft_MepFittingHydraulics Pset");
        assert!(pass1.contains("IFCPRESSUREMEASURE(18.5000)"), "expected 18.5 Pa PressureDrop");
        assert!(pass1.contains("IFCLINEARVELOCITYMEASURE(6.2000)"), "expected 6.2 m/s Velocity");
        assert!(pass1.contains(".PRESSUREUNIT.,$,.PASCAL."), "missing PRESSUREUNIT SI unit");
        assert!(pass1.contains(".LINEARVELOCITYUNIT."), "missing LINEARVELOCITYUNIT derived unit");
        // 22d. Point Cloud 3D GeographicElement + DocumentReference
        assert!(pass1.contains("IFCDOCUMENTINFORMATION('PC-501','Lobby Lidar Scan'"), "missing PC-501 IfcDocumentInformation");
        assert!(pass1.contains("'REVCRAFT_PC:501',.USERDEFINED.)"), "missing Point Cloud 3D IfcGeographicElement");
        assert!(!pass1.contains("=IFCBUILDINGELEMENTPROXY("), "must not fall back to IFCBUILDINGELEMENTPROXY");
        assert!(pass1.contains("'RevCraft_PointCloudScan'"), "missing RevCraft_PointCloudScan Pset");
        assert!(pass1.contains("IFCRECTANGLEPROFILEDEF(.AREA.,'PC-501',$,10.0000,8.0000)"), "expected 10x8 point cloud bbox");
        // 22e. Title Block + Annotation Tag + Dimension
        assert!(pass1.contains("'TitleBlock:700:601'"), "missing TitleBlock IfcGroup");
        assert!(pass1.contains("'RevCraft_TitleBlock'"), "missing RevCraft_TitleBlock Pset");
        assert!(pass1.contains("'Annotation Tag 602'"), "missing Annotation Tag IfcAnnotation");
        assert!(pass1.contains("'RevCraft_AnnotationTag'"), "missing RevCraft_AnnotationTag Pset");
        assert!(pass1.contains("'Dimension 603'"), "missing Dimension IfcAnnotation");
        assert!(pass1.contains("'TotalMeasuredValue',$,IFCREAL(10.0000)"), "expected 4.5+5.5=10.0000 TotalMeasuredValue");
    }

    #[test]
    fn wave14_pressure_kpa_scaling_and_degenerate_edge_cases() {
        use revcraft_rvt_writer::{
            BuildingPadSpec, CategoryId, ElementSpec, FeetBox, LevelSpec, MepFittingHydraulicKind, MepFittingHydraulicSpec,
            PointCloudFormat, PointCloudScanSpec, RevisionCloudSpec, RvtWriter, Transform3D,
        };

        let mut writer = RvtWriter::new_project(2025, "w14_edge.rvt");
        writer.levels.push(LevelSpec { id: 100, name: "L1".to_string(), elevation_feet: 0.0, building_story: true });
        writer.elements.push(ElementSpec {
            id: 201,
            category: CategoryId::PipeFitting,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 3.0], max: [0.8, 0.8, 3.8] },
            refs: vec![],
        });
        writer.elements.push(ElementSpec {
            id: 202,
            category: CategoryId::PipeFitting,
            placed: true,
            bbox: FeetBox { min: [2.0, 0.0, 3.0], max: [2.8, 0.8, 3.8] },
            refs: vec![],
        });
        writer.mep_fitting_hydraulics.push(MepFittingHydraulicSpec {
            fitting_id: 201,
            system_id: 1,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: f64::NAN,
            equivalent_length_m: f64::INFINITY,
            design_flow_lps: 10.0,
            velocity_mps: 2.0,
            pressure_drop_pa: 2500.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        writer.mep_fitting_hydraulics.push(MepFittingHydraulicSpec {
            fitting_id: 202,
            system_id: 1,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.5,
            equivalent_length_m: 1.5,
            design_flow_lps: 10.0,
            velocity_mps: 3.0,
            pressure_drop_pa: 500.0,
            insulation_thickness_mm: 0.0,
            lining_thickness_mm: 0.0,
        });
        let base_ifc = writer.export_ifc4().expect("ifc4").step_text;
        // Inject degenerate/non-finite pad, duplicate-point revision cloud & empty point cloud after base export
        writer.building_pads.push(BuildingPadSpec {
            id: 302,
            name: "Degenerate Pad".to_string(),
            toposurface_id: 1,
            level_id: 100,
            elevation_offset_m: f64::NAN,
            thickness_m: -1.0,
            boundary_xy_m: vec![[0.0, 0.0], [1.0, 0.0]],
            material_id: None,
            partition_id: None,
        });
        writer.revision_clouds.push(RevisionCloudSpec {
            id: 409,
            revision_id: 999,
            view_or_sheet_id: 700,
            boundary_xy_m: vec![[1.0, 1.0], [1.0, 1.0]],
            mark: Some("DUP".to_string()),
            comments: None,
            tag_id: None,
            partition_id: None,
        });
        writer.point_clouds.push(PointCloudScanSpec {
            id: 502,
            name: "Empty Scan".to_string(),
            format: PointCloudFormat::E57,
            source_path: "scans/empty.e57".to_string(),
            registration: Transform3D::translate_m([5.0, 6.0, 0.0]),
            voxel_size_m: 0.1,
            samples: vec![],
        });
        // Use .MILLI. .METRE. + .KILO. .PASCAL. + pre-existing PC-502 IfcDocumentReference to test all R2 fixes
        let with_mm_kpa = base_ifc.replace(
            "IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);",
            "IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);\n#99901=IFCSIUNIT(*,.PRESSUREUNIT.,.KILO.,.PASCAL.);\n#99902=IFCDOCUMENTINFORMATION('PC-502','Pre Scan',$,'scans/empty.e57',$,$,$,$,$,$,$,$,$,$,$,$,$);\n#99903=IFCDOCUMENTREFERENCE('scans/empty.e57','PC-502',$,'Pre Scan',#99902);",
        );
        let cat = StudioCatalog::default();
        let p1 = enrich_ifc4_with_studio_semantics(&with_mm_kpa, &writer, &cat);
        let p2 = enrich_ifc4_with_studio_semantics(&p1, &writer, &cat);
        assert_eq!(p1, p2, "Wave 14 mm/kPa/edge-case double enrichment must be byte-identical");
        assert!(p1.contains("IFCPRESSUREMEASURE(2.5000)"), "2500 Pa must scale to 2.5000 kPa");
        assert!(p1.contains("IFCLINEARVELOCITYMEASURE(2000.0000)"), "2.0 m/s must scale to 2000.0000 mm/s on .MILLI. .METRE.");
        assert!(p1.contains("'EquivalentLength',$,IFCLENGTHMEASURE(1500.0000)"), "1.5 m must scale to 1500.0000 mm on .MILLI. .METRE.");
        assert!(!p1.contains("NaN") && !p1.contains("(inf)") && !p1.contains(",inf,"), "no NaN/inf allowed in STEP");
        assert!(!p1.contains("=IFCPOLYLINE("), "2-identical-point revision cloud must NOT emit degenerate IFCPOLYLINE");
        assert!(
            p1.contains("'Revision Cloud 409','Revision Cloud','RevisionCloud',$,$)"),
            "degenerate cloud emits valid non-geometric IfcAnnotation"
        );
        assert!(p1.contains("'REVCRAFT_PAD:302',.BASESLAB.)"), "degenerate pad still emits valid non-geometric slab");
        assert!(p1.contains("IFCRECTANGLEPROFILEDEF(.AREA.,'PC-502',$,1.0000,1.0000)"), "empty scan falls back to 1x1x1 cube");
        assert!(
            p1.contains("'PointCloudBoundsDocument',$,(") && p1.contains(",#99903);"),
            "pre-existing PC-502 doc ref must link to 3D scan element"
        );
        assert!(!p1.contains("=IFCBUILDINGELEMENTPROXY("), "zero IFCBUILDINGELEMENTPROXY fallback");
    }

    #[test]
    fn wave15_electrical_detailing_views_schedules_formulas_and_idempotency() {
        use revcraft_rvt_writer::{
            CategoryId, ColorFillSchemeSpec, ColorFillSwatchSpec, CoordinationViewSpec, DetailComponentSpec, DetailLevel, DetailLineSpec,
            DetailLineStyle, ElectricalCircuitLoadSpec, FamilyConstraintKind, FamilyConstraintSpec, FamilyFormulaSpec, FillPatternKind,
            FilledRegionSpec, GraphicOverrideSpec, RvtWriter, ScheduleAggregate, ScheduleFieldSpec, ScheduleSpec, SheetSpec,
            ViewDiscipline, ViewFilterRuleOp, ViewFilterRuleSpec, ViewFilterSpec, ViewKind, ViewSpec, ViewTemplateSpec, VisualStyle,
        };
        let mut writer = RvtWriter::new_project(2024, "wave15_unit.rvt");
        let base_ifc = writer.export_ifc4().expect("base ifc4").step_text;
        writer.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 601,
            system_id: None,
            panel_name: "MDP-1".to_string(),
            circuit_number: "1,3,5".to_string(),
            description: "Main Chiller".to_string(),
            voltage_v: 480.0,
            phases: 3,
            power_factor: 0.90,
            apparent_load_va: 30_000.0,
            demand_factor: 0.80,
            breaker_rating_a: 35.0, // 24000/(480*1.732)=28.87A -> 82.5% > 80% overload
            wire_size_awg: "#8 AWG".to_string(),
            partition_id: None,
        });
        writer.filled_regions.push(FilledRegionSpec {
            id: 602,
            view_id: 610,
            name: "Hatch A".to_string(),
            is_masking: false,
            pattern_kind: FillPatternKind::Solid,
            pattern_name: "Solid".to_string(),
            foreground_color: [10, 20, 30],
            background_opaque: true,
            outer_loop_xy_m: vec![[0.0, 0.0], [2.0, 0.0], [2.0, 3.0], [0.0, 3.0]],
            void_loops_xy_m: vec![],
            partition_id: None,
        });
        writer.detail_lines.push(DetailLineSpec {
            id: 603,
            view_id: 610,
            start_xy_m: [0.0, 0.0],
            end_xy_m: [0.0, 2.5],
            style: DetailLineStyle::ThinLines,
            line_weight: Some(2),
            color: None,
            partition_id: None,
        });
        writer.detail_components.push(DetailComponentSpec {
            id: 604,
            view_id: 610,
            family_name: "Batt Insulation".to_string(),
            type_name: "150mm".to_string(),
            origin_m: [1.0, 1.0],
            width_m: 1.0,
            height_m: 0.15,
            rotation_deg: 0.0,
            mirrored: false,
            draw_order: 1,
            partition_id: None,
        });
        writer.views.push(ViewSpec {
            id: 610,
            name: "L1 Plan".to_string(),
            kind: ViewKind::FloorPlan,
            discipline: ViewDiscipline::Architectural,
            scale: 100,
            level_id: Some(1),
            phase_id: None,
            crop_box_m: None,
        });
        writer.sheets.push(SheetSpec {
            id: 611,
            sheet_number: "E101".to_string(),
            sheet_name: "Power Plan".to_string(),
            title_block_name: "ISO A1".to_string(),
            width_mm: 841.0,
            height_mm: 594.0,
            viewports: vec![],
        });
        writer.view_filters.push(ViewFilterSpec {
            id: 612,
            name: "MEP Filter".to_string(),
            categories: vec![CategoryId::Duct],
            rules: vec![ViewFilterRuleSpec { field_name: "System".to_string(), op: ViewFilterRuleOp::Equals, value: "Supply".to_string() }],
            match_all: true,
            overrides: GraphicOverrideSpec::base_effective(),
        });
        writer.view_templates.push(ViewTemplateSpec {
            id: 613,
            name: "MEP Template".to_string(),
            scale: 50,
            detail_level: DetailLevel::Medium,
            visual_style: VisualStyle::Wireframe,
            category_overrides: vec![],
            filter_ids: vec![612],
            applied_view_ids: vec![610],
        });
        writer.color_fill_schemes.push(ColorFillSchemeSpec {
            id: 614,
            name: "Room Type".to_string(),
            category: CategoryId::Room,
            parameter_name: "Name".to_string(),
            swatches: vec![ColorFillSwatchSpec {
                label: "Office".to_string(),
                match_value: "Office".to_string(),
                color_rgb: [200, 200, 255],
            }],
        });
        writer.coordination_views.push(CoordinationViewSpec {
            id: 615,
            name: "Coord L1".to_string(),
            view_id: 610,
            phase_id: None,
            clearance_tolerance_m: 0.025,
            discipline_categories: vec![CategoryId::Wall, CategoryId::Pipe],
        });
        writer.schedules.push(ScheduleSpec {
            id: 616,
            name: "Door Schedule".to_string(),
            target_category: CategoryId::Door,
            fields: vec![ScheduleFieldSpec {
                key: "ElementId".to_string(),
                heading: "ID".to_string(),
                aggregate: ScheduleAggregate::None,
                hidden: false,
                column_width_mm: None,
            }],
            filters: vec![],
            sort_by: vec![],
            itemize_every_instance: true,
            show_grand_totals: false,
            phase_id: None,
            partition_id: None,
        });
        writer.add_family_formula(FamilyFormulaSpec {
            parameter_name: "NetWidth".to_string(),
            expression: "Width - 0.1".to_string(),
            unit_label: "m".to_string(),
        });
        writer.add_family_constraint(FamilyConstraintSpec {
            id: 617,
            name: "FixedWidth".to_string(),
            kind: FamilyConstraintKind::DimensionLock,
            parameter_name: "Width".to_string(),
            target_element_ids: vec![],
            min_value: None,
            max_value: None,
            locked_value: Some(1.2),
            locked: true,
            partition_id: None,
        });

        let cat = StudioCatalog::default();
        let pass1 = enrich_ifc4_with_studio_semantics(&base_ifc, &writer, &cat);
        let pass2 = enrich_ifc4_with_studio_semantics(&pass1, &writer, &cat);
        assert_eq!(pass1, pass2, "Wave 15 double enrichment must be strictly byte-identical");
        assert!(pass1.contains("'REVCRAFT_PANEL:mdp-1',.DISTRIBUTIONBOARD.)"));
        assert!(pass1.contains("'OverloadedCircuitCount',$,IFCCOUNTMEASURE(1)"));
        assert!(pass1.contains("'OuterArea',$,IFCAREAMEASURE(6.0000)"));
        assert!(pass1.contains("'Length',$,IFCLENGTHMEASURE(2.5000)"));
        assert!(pass1.contains("IFCDOCUMENTREFERENCE($,'SHT-611',$,"), "WR1 Name=$ required");
        assert!(pass1.contains("IFCMETRIC('Formula:NetWidth'"));
        assert!(pass1.contains("IFCMETRIC('Constraint:617:FixedWidth'"));
        assert!(!pass1.contains("=IFCBUILDINGELEMENTPROXY("));
    }

    #[test]
    fn wave15_mm_scaling_and_degenerate_edge_cases() {
        use revcraft_rvt_writer::{
            CategoryId, CoordinationViewSpec, DetailComponentSpec, DetailLineSpec, DetailLineStyle, ElectricalCircuitLoadSpec,
            FamilyConstraintKind, FamilyConstraintSpec, FillPatternKind, FilledRegionSpec, RvtWriter, SheetSpec,
        };
        let mut writer = RvtWriter::new_project(2024, "wave15_edge.rvt");
        let base_ifc = writer.export_ifc4().expect("base ifc4").step_text;
        // Mixed-case panel names ("LP-EDGE" & "lp-edge") must merge into one panel; demand_factor=0.0 stays 0.0
        writer.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 701,
            system_id: None,
            panel_name: "LP-EDGE".to_string(),
            circuit_number: "1".to_string(),
            description: "Non-finite guard test".to_string(),
            voltage_v: f64::NAN,
            phases: 1,
            power_factor: f64::INFINITY,
            apparent_load_va: f64::NAN,
            demand_factor: 1.0,
            breaker_rating_a: 0.0,
            wire_size_awg: "#12".to_string(),
            partition_id: None,
        });
        writer.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 705,
            system_id: None,
            panel_name: "lp-edge".to_string(),
            circuit_number: "2".to_string(),
            description: "Spare zero-demand circuit".to_string(),
            voltage_v: 120.0,
            phases: 1,
            power_factor: 1.0,
            apparent_load_va: 2_000.0,
            demand_factor: 0.0,
            breaker_rating_a: 20.0,
            wire_size_awg: "#12".to_string(),
            partition_id: None,
        });
        // Valid outer loop with 1 degenerate void loop (must report VoidLoopCount = 0) + 1 mid-loop NaN region
        writer.filled_regions.push(FilledRegionSpec {
            id: 702,
            view_id: 1,
            name: "Degenerate Region".to_string(),
            is_masking: true,
            pattern_kind: FillPatternKind::Solid,
            pattern_name: "Mask".to_string(),
            foreground_color: [255, 255, 255],
            background_opaque: true,
            outer_loop_xy_m: vec![[0.0, 0.0], [1.0, 0.0], [f64::NAN, 1.0]],
            void_loops_xy_m: vec![vec![[0.1, 0.1], [0.1, 0.1]]],
            partition_id: None,
        });
        // Valid 2m x 1m FilledRegion to verify .MILLI. .SQUARE_METRE. scales 2 m^2 -> 2_000_000 mm^2 (1/(pf*pf))
        writer.filled_regions.push(FilledRegionSpec {
            id: 705,
            view_id: 1,
            name: "Metric Area Check".to_string(),
            is_masking: false,
            pattern_kind: FillPatternKind::Solid,
            pattern_name: "Solid".to_string(),
            foreground_color: [100, 120, 140],
            background_opaque: true,
            outer_loop_xy_m: vec![[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [0.0, 1.0]],
            void_loops_xy_m: vec![],
            partition_id: None,
        });
        writer.detail_lines.push(DetailLineSpec {
            id: 703,
            view_id: 1,
            start_xy_m: [0.0, 0.0],
            end_xy_m: [1.5, 0.0],
            style: DetailLineStyle::WideLines,
            line_weight: None,
            color: None,
            partition_id: None,
        });
        writer.detail_components.push(DetailComponentSpec {
            id: 704,
            view_id: 1,
            family_name: "Tag".to_string(),
            type_name: "Std".to_string(),
            origin_m: [0.0, 0.0],
            width_m: 0.5,
            height_m: 0.25,
            rotation_deg: 0.0,
            mirrored: false,
            draw_order: 0,
            partition_id: None,
        });
        writer.coordination_views.push(CoordinationViewSpec {
            id: 706,
            view_id: 1,
            phase_id: None,
            name: "Coord mm".to_string(),
            clearance_tolerance_m: 0.05,
            discipline_categories: vec![CategoryId::Wall],
        });
        writer.sheets.push(SheetSpec {
            id: 707,
            sheet_number: "A0".to_string(),
            sheet_name: "Neg Guard".to_string(),
            title_block_name: "Std".to_string(),
            width_mm: -10.0,
            height_mm: f64::NAN,
            viewports: vec![],
        });
        writer.add_family_constraint(FamilyConstraintSpec {
            id: 708,
            name: "DualBound".to_string(),
            kind: FamilyConstraintKind::MinMaxBound,
            parameter_name: "Thickness".to_string(),
            target_element_ids: vec![],
            min_value: Some(0.15),
            max_value: Some(0.45),
            locked_value: None,
            locked: true,
            partition_id: None,
        });
        let with_mm = base_ifc
            .replace("IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);", "IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);")
            .replace("IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);", "IFCSIUNIT(*,.AREAUNIT.,.MILLI.,.SQUARE_METRE.);")
            .replace(
                "IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);",
                "IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);\n#99950=IFCSIUNIT(*,.POWERUNIT.,.KILO.,.WATT.);",
            );
        let cat = StudioCatalog::default();
        let p1 = enrich_ifc4_with_studio_semantics(&with_mm, &writer, &cat);
        let p2 = enrich_ifc4_with_studio_semantics(&p1, &writer, &cat);
        assert_eq!(p1, p2, "Wave 15 mm/edge-case double enrichment must be byte-identical");
        assert!(!p1.contains("NaN") && !p1.contains("(inf)") && !p1.contains(",inf,"), "no NaN/inf in STEP");
        assert_eq!(p1.matches("=IFCELECTRICDISTRIBUTIONBOARD(").count(), 1, "mixed-case LP-EDGE and lp-edge must merge into 1 board");
        assert!(p1.contains("'CircuitCount',$,IFCCOUNTMEASURE(2)"), "merged board must count both circuits");
        assert!(p1.contains("'TotalConnectedVA',$,IFCPOWERMEASURE(2.00)"), "2000VA must scale to 2.00 under .KILO. .WATT.");
        assert!(p1.contains("'TotalDemandVA',$,IFCPOWERMEASURE(0.00)"), "demand_factor=0.0 must stay 0.0 (not coerced to 1.0)");
        assert!(p1.contains("'Length',$,IFCLENGTHMEASURE(1500.0000)"), "1.5m detail line must scale to 1500.0000mm");
        assert!(p1.contains("'Width',$,IFCLENGTHMEASURE(500.0000)"), "0.5m detail component must scale to 500.0000mm");
        assert!(p1.contains("'ClearanceTolerance',$,IFCLENGTHMEASURE(50.0000)"), "0.05m coordination tolerance must scale to 50.0000mm");
        assert!(
            p1.contains("'WidthMm',$,IFCREAL(0.00)") && p1.contains("'HeightMm',$,IFCREAL(0.00)"),
            "negative/NaN sheet dims clamp to 0"
        );
        assert!(p1.contains("'VoidLoopCount',$,IFCCOUNTMEASURE(0)"), "degenerate void loop must not be counted");
        assert!(
            p1.contains("'OuterArea',$,IFCAREAMEASURE(2000000.0000)"),
            "2m^2 filled region must scale to 2000000.0000 mm^2 under .MILLI. .SQUARE_METRE."
        );
        assert!(
            p1.contains("'Masking Region 702','Degenerate Region','MaskingRegion',$,$)"),
            "degenerate masking region must emit valid non-geometric IfcAnnotation"
        );
        assert!(
            p1.contains("IFCMETRIC('Constraint:708:DualBound:Min',") && p1.contains(".GREATERTHANOREQUALTO.,'Thickness',IFCREAL(0.1500)"),
            "MinMaxBound with both bounds must emit :Min metric"
        );
        assert!(
            p1.contains("IFCMETRIC('Constraint:708:DualBound:Max',") && p1.contains(".LESSTHANOREQUALTO.,'Thickness',IFCREAL(0.4500)"),
            "MinMaxBound with both bounds must emit :Max metric"
        );
    }

    #[test]
    fn wave16_mep_ports_worksets_params_sketches_catalog_and_idempotency() {
        use revcraft_rvt_writer::{
            CategoryId, DuctSpec, ElementSpec, FamilyTypeCatalog, FeetBox, LevelSpec, MepSystemClassification, MepSystemEdgeSpec,
            MepSystemSpec, MepSystemTypeSpec, ParameterEntry, ParameterGroup, ParameterValue, RoomIdentitySpec, RvtWriter, SketchLineSpec,
            TypeCatalogColumn, TypeCatalogParamType, TypeCatalogRow, WallCurve,
        };
        let mut writer = RvtWriter::new_project(2024, "wave16_unit.rvt");
        writer.add_level(LevelSpec::from_meters(1, "Level 1", 0.0).unwrap());
        writer.add_element(ElementSpec {
            id: 811,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox { min: [0.0, 2.5, 8.0], max: [13.0, 4.0, 9.5] },
            refs: vec![1],
        });
        writer.add_element(ElementSpec {
            id: 812,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox { min: [13.0, 2.5, 8.0], max: [26.0, 4.0, 9.5] },
            refs: vec![1],
        });
        writer.info.worksharing = "Central".to_string();
        writer.info.central_model_path = "\\\\bim-srv\\proj\\tower_central.rvt".to_string();
        writer.info.username = "bim_lead".to_string();
        writer.info.author = "RevCraft Studio".to_string();
        writer.info.client_app = "RevCraft 2026".to_string();
        writer.info.increments = 42;
        writer.worksets = vec!["Shared Levels and Grids".to_string(), "MEP HVAC".to_string()];
        writer.history_episodes = vec!["Initial central creation".to_string(), "Sync #42 HVAC risers".to_string()];

        writer.ducts.push(DuctSpec {
            id: 811,
            level_id: 1,
            cable_tray: false,
            round: false,
            start_m: [0.0, 1.0, 2.7],
            end_m: [4.0, 1.0, 2.7],
            width_m: 0.4,
            height_m: 0.25,
        });
        writer.ducts.push(DuctSpec {
            id: 812,
            level_id: 1,
            cable_tray: false,
            round: false,
            start_m: [4.0, 1.0, 2.7],
            end_m: [8.0, 1.0, 2.7],
            width_m: 0.35,
            height_m: 0.25,
        });
        writer.mep_system_types.push(MepSystemTypeSpec {
            id: 820,
            name: "Supply Air".to_string(),
            abbreviation: "SA".to_string(),
            classification: MepSystemClassification::SupplyAir,
            color_rgb: Some([0, 160, 255]),
            material_id: None,
            fluid_temp_k: Some(286.15),
        });
        writer.mep_systems.push(MepSystemSpec {
            id: 821,
            name: "AHU-1 Supply".to_string(),
            type_id: 820,
            member_ids: vec![811, 812],
            design_flow_l_s: Some(350.0),
            design_load_va: Some(4500.0),
            voltage_v: Some(480.0),
        });
        writer.mep_system_edges.push(MepSystemEdgeSpec {
            system_id: 821,
            from_element_id: 811,
            from_port: 2,
            to_element_id: 812,
            to_port: 1,
            flow_l_s: Some(250.0),
        });
        writer.partition_assignments.push((811, 0));
        writer.partition_assignments.push((812, 1));

        writer.parameters.push(ParameterEntry {
            element_id: 811,
            name: "AcousticSTC".to_string(),
            group: ParameterGroup::IdentityData,
            value: ParameterValue::Integer(55),
            is_shared: true,
            shared_guid: Some("11111111-2222-3333-4444-555555555555".to_string()),
        });
        writer.parameters.push(ParameterEntry {
            element_id: 811,
            name: "CustomLength".to_string(),
            group: ParameterGroup::Dimensions,
            value: ParameterValue::LengthMeters(2.5),
            is_shared: false,
            shared_guid: None,
        });
        writer.room_identities.push(RoomIdentitySpec { element_id: 811, number: "101".to_string(), name: "Lobby".to_string() });

        writer.sketch_lines.push(SketchLineSpec {
            id: 831,
            owner_id: 811,
            level_id: 1,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [10.0, 0.0, 0.0] },
            curve: WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [3.0, 4.0, 0.0] },
        });
        writer.sketch_lines.push(SketchLineSpec {
            id: 832,
            owner_id: 811,
            level_id: 1,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [6.0, 6.0, 0.0] },
            curve: WallCurve::Arc {
                centre_m: [0.0, 0.0, 0.0],
                radius_m: 2.0,
                start_angle_rad: 0.0,
                end_angle_rad: std::f64::consts::FRAC_PI_2,
                ccw: true,
            },
        });
        writer.family_type_catalog = Some(FamilyTypeCatalog {
            columns: vec![
                TypeCatalogColumn {
                    name: "Width".to_string(),
                    param_type: TypeCatalogParamType::Length,
                    units: Some("MILLIMETERS".to_string()),
                },
                TypeCatalogColumn {
                    name: "Height".to_string(),
                    param_type: TypeCatalogParamType::Length,
                    units: Some("MILLIMETERS".to_string()),
                },
            ],
            rows: vec![
                TypeCatalogRow { type_name: "900x2100".to_string(), values: vec!["900".to_string(), "2100".to_string()] },
                TypeCatalogRow { type_name: "1000x2100".to_string(), values: vec!["1000".to_string(), "2100".to_string()] },
            ],
        });

        let base_ifc = writer.export_ifc4().expect("base ifc4").step_text;
        let cat = StudioCatalog::default();
        let p1 = enrich_ifc4_with_studio_semantics(&base_ifc, &writer, &cat);
        let p2 = enrich_ifc4_with_studio_semantics(&p1, &writer, &cat);
        assert_eq!(p1, p2, "Wave 16 double enrichment must be byte-identical");
        assert!(p1.contains("=IFCDISTRIBUTIONPORT("), "missing IfcDistributionPort");
        assert!(p1.contains("=IFCRELNESTS("), "missing IfcRelNests for ports");
        assert!(p1.contains("=IFCRELCONNECTSPORTS("), "missing IfcRelConnectsPorts");
        assert!(p1.contains("'RevCraft_MepPortFlow'"), "missing RevCraft_MepPortFlow");
        assert!(p1.contains("'RevCraft_MepSystemMetadata'"), "missing RevCraft_MepSystemMetadata");
        assert!(p1.contains("'RevCraft_Workset'"), "missing RevCraft_Workset");
        assert!(p1.contains("'RevCraft_WorksharingHistory'"), "missing RevCraft_WorksharingHistory");
        assert!(p1.contains("'RevCraft_SharedParameters'"), "missing RevCraft_SharedParameters");
        assert!(p1.contains("'RevCraft_CustomParameters'"), "missing RevCraft_CustomParameters");
        assert!(p1.contains("'RevCraft_RoomIdentity'"), "missing RevCraft_RoomIdentity");
        assert!(p1.contains("'RevCraft_SketchLine'"), "missing RevCraft_SketchLine");
        assert!(p1.contains("'CurveKind',$,IFCLABEL('Arc')"), "missing Arc sketch line");
        assert!(p1.contains("'RevCraft_FamilyTypeCatalog'"), "missing RevCraft_FamilyTypeCatalog");
        assert!(!p1.contains("=IFCBUILDINGELEMENTPROXY("), "zero IFCBUILDINGELEMENTPROXY fallback");
    }

    #[test]
    fn wave16_unit_scaling_and_degenerate_edge_cases() {
        use revcraft_rvt_writer::{
            CategoryId, DuctSpec, ElementSpec, FeetBox, LevelSpec, MepSystemEdgeSpec, MepSystemSpec, ParameterEntry, ParameterGroup,
            ParameterValue, RvtWriter, SketchLineSpec, WallCurve,
        };
        let mut writer = RvtWriter::new_project(2024, "wave16_edge.rvt");
        writer.add_level(LevelSpec::from_meters(1, "Level 1", 0.0).unwrap());
        writer.worksets = vec!["Mike's MEP".to_string()];
        writer.mep_systems.push(MepSystemSpec {
            id: 921,
            name: "Owner's HVAC".to_string(),
            type_id: 0,
            member_ids: vec![901],
            design_flow_l_s: None,
            design_load_va: None,
            voltage_v: None,
        });
        writer.add_element(ElementSpec {
            id: 901,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 8.0], max: [13.0, 1.5, 9.5] },
            refs: vec![1],
        });
        writer.ducts.push(DuctSpec {
            id: 901,
            level_id: 1,
            cable_tray: false,
            round: false,
            start_m: [0.0, 0.0, 2.7],
            end_m: [4.0, 0.0, 2.7],
            width_m: 0.4,
            height_m: 0.25,
        });
        // Self-port loop (must be skipped cleanly)
        writer.mep_system_edges.push(MepSystemEdgeSpec {
            system_id: 1,
            from_element_id: 901,
            from_port: 1,
            to_element_id: 901,
            to_port: 1,
            flow_l_s: Some(f64::NAN),
        });
        // Duplicate case-variant param + mm/mm2/mm3 scaling + NaN number
        writer.parameters.push(ParameterEntry {
            element_id: 901,
            name: "SpanLen".to_string(),
            group: ParameterGroup::Dimensions,
            value: ParameterValue::LengthMeters(1.5),
            is_shared: true,
            shared_guid: None,
        });
        writer.parameters.push(ParameterEntry {
            element_id: 901,
            name: "spanlen".to_string(),
            group: ParameterGroup::Dimensions,
            value: ParameterValue::LengthMeters(9.9),
            is_shared: true,
            shared_guid: None,
        });
        writer.parameters.push(ParameterEntry {
            element_id: 901,
            name: "PanelArea".to_string(),
            group: ParameterGroup::Dimensions,
            value: ParameterValue::AreaSqMeters(2.0),
            is_shared: true,
            shared_guid: None,
        });
        writer.parameters.push(ParameterEntry {
            element_id: 901,
            name: "CoreVol".to_string(),
            group: ParameterGroup::Dimensions,
            value: ParameterValue::VolumeCuMeters(1.0),
            is_shared: true,
            shared_guid: None,
        });
        writer.parameters.push(ParameterEntry {
            element_id: 901,
            name: "BadNum".to_string(),
            group: ParameterGroup::Other,
            value: ParameterValue::Number(f64::NAN),
            is_shared: true,
            shared_guid: None,
        });
        // Degenerate NaN sketch line + zero-sweep Arc (must emit non-geometric IfcAnnotation without orphan/coincident points)
        writer.sketch_lines.push(SketchLineSpec {
            id: 931,
            owner_id: 901,
            level_id: 1,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [0.0, 0.0, 0.0] },
            curve: WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [f64::NAN, 1.0, 0.0] },
        });
        writer.sketch_lines.push(SketchLineSpec {
            id: 932,
            owner_id: 901,
            level_id: 1,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [0.0, 0.0, 0.0] },
            curve: WallCurve::Arc { centre_m: [0.0, 0.0, 0.0], radius_m: 2.0, start_angle_rad: 0.5, end_angle_rad: 0.5, ccw: true },
        });

        let base_ifc = writer.export_ifc4().expect("base ifc4").step_text;
        let with_mm = base_ifc
            .replace("IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);", "IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);")
            .replace("IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);", "IFCSIUNIT(*,.AREAUNIT.,.MILLI.,.SQUARE_METRE.);")
            .replace("IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);", "IFCSIUNIT(*,.VOLUMEUNIT.,.MILLI.,.CUBIC_METRE.);");
        let cat = StudioCatalog::default();
        let p1 = enrich_ifc4_with_studio_semantics(&with_mm, &writer, &cat);
        let p2 = enrich_ifc4_with_studio_semantics(&p1, &writer, &cat);
        assert_eq!(p1, p2, "Wave 16 mm/edge-case double enrichment must be byte-identical");
        assert!(
            !p1.contains("NaN") && !p1.contains("(inf)") && !p1.contains("(-inf)") && !p1.contains(",inf,") && !p1.contains(",-inf,"),
            "no NaN/inf in STEP"
        );
        assert!(!p1.contains("=IFCRELCONNECTSPORTS("), "self-port loop must be skipped");
        assert!(p1.contains("'SpanLen',$,IFCLENGTHMEASURE(1500.0000)"), "1.5m must scale to 1500mm");
        assert!(
            !p1.contains("'spanlen',$,IFCLENGTHMEASURE(9900.0000)"),
            "case-variant duplicate parameter name must be deduplicated in RevCraft_SharedParameters"
        );
        assert!(p1.contains("'PanelArea',$,IFCAREAMEASURE(2000000.0000)"), "2m2 must scale to 2000000mm2");
        assert!(p1.contains("'CoreVol',$,IFCVOLUMEMEASURE(1000000000.0000)"), "1m3 must scale to 1e9 mm3");
        assert!(p1.contains("'BadNum',$,IFCREAL(0.0000)"), "NaN parameter number must clamp to 0");
        assert!(
            p1.contains("'Sketch Line 931','Owner 901 Sketch','SketchLine',$,$)"),
            "degenerate sketch line must emit clean non-geometric annotation"
        );
        assert!(
            p1.contains("'Sketch Line 932','Owner 901 Sketch','SketchLine',$,$)"),
            "zero-sweep arc sketch line must emit clean non-geometric annotation without coincident polyline"
        );
        assert!(p1.matches("'MEP System 921 - Owner''s HVAC'").count() == 1, "single-quoted MEP system name must not duplicate on pass 2");
        assert!(p1.matches("'Workset 0 - Mike''s MEP'").count() == 1, "single-quoted workset name must not duplicate on pass 2");
    }
}
