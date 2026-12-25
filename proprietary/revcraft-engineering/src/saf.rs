//! Pure-Rust Nemetschek Structural Analytical Format (SAF v2.1.0) Exporter.
//!
//! Extracts a deterministic structural analytical model from `BimModel`:
//! - `StructuralPointConnection` (auto-snapped 3D nodes with spatial-hash tolerance)
//! - `StructuralMaterial` (`C30/35` concrete, `S355` steel)
//! - `StructuralCrossSection` (parametric rectangular/circular column & beam sections)
//! - `StructuralCurveMember` (columns -> vertical `Column`, beams -> horizontal `Beam`)
//! - `StructuralSurfaceMember` (floors -> `Plate`, structural walls -> `Wall`)
//! - `StructuralPointSupport` (foundations -> `Fixed` or `Hinged` `In node` supports)
//! - `StructuralLoadCase` (default `LC1` Self weight + `LC2` Variable live load)
//!
//! Exports deterministic SAF JSON, multi-table CSV bundle (exact SAF Excel column headers),
//! and Markdown summary.

use crate::bim::BimModel;
use crate::geom::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafPointConnection {
    pub id: String,
    pub name: String,
    pub x_m: f64,
    pub y_m: f64,
    pub z_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafMaterial {
    pub id: String,
    pub name: String,
    pub mat_type: String,
    pub subtype: Option<String>,
    pub quality: String,
    pub unit_mass_kg_m3: f64,
    pub e_modulus_mpa: f64,
    pub g_modulus_mpa: f64,
    pub poisson: f64,
    pub thermal_expansion_per_k: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafCrossSection {
    pub id: String,
    pub name: String,
    pub material: String,
    pub section_type: String,
    pub shape: String,
    pub parameters_mm: String,
    pub area_m2: f64,
    pub iy_m4: f64,
    pub iz_m4: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafCurveMember {
    pub id: String,
    pub name: String,
    pub member_type: String,
    pub cross_section: String,
    pub nodes: Vec<String>,
    pub segments: Vec<String>,
    pub begin_node: String,
    pub end_node: String,
    pub length_m: f64,
    pub geometrical_shape: String,
    pub lcs: String,
    pub lcs_rotation_deg: f64,
    pub lcs_vec_x: f64,
    pub lcs_vec_y: f64,
    pub lcs_vec_z: f64,
    pub system_line: String,
    pub layer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafSurfaceMember {
    pub id: String,
    pub name: String,
    pub member_type: String,
    pub material: String,
    pub thickness_type: String,
    pub thickness_mm: String,
    pub system_plane_at: String,
    pub nodes: Vec<String>,
    pub edges: Vec<String>,
    pub area_m2: f64,
    pub layer: Option<String>,
    pub lcs_type: String,
    pub lcs_vec_x: f64,
    pub lcs_vec_y: f64,
    pub lcs_vec_z: f64,
    pub lcs_rotation_deg: f64,
    pub analysis_z_ecc_mm: f64,
    pub shape: String,
    pub behavior_in_analysis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafPointSupport {
    pub id: String,
    pub name: String,
    pub support_type: String,
    pub boundary_condition: String,
    pub node: String,
    pub ux: String,
    pub uy: String,
    pub uz: String,
    pub fix: String,
    pub fiy: String,
    pub fiz: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafLoadCase {
    pub id: String,
    pub name: String,
    pub description: String,
    pub action_type: String,
    pub load_group: String,
    pub load_type: String,
    pub duration: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafModel {
    pub schema_version: String,
    pub units: String,
    pub snap_tolerance_m: f64,
    pub snapped_merges: usize,
    pub materials: Vec<SafMaterial>,
    pub cross_sections: Vec<SafCrossSection>,
    pub point_connections: Vec<SafPointConnection>,
    pub curve_members: Vec<SafCurveMember>,
    pub surface_members: Vec<SafSurfaceMember>,
    pub point_supports: Vec<SafPointSupport>,
    pub load_cases: Vec<SafLoadCase>,
}

/// Deterministic spatial-hash node snapper merging 3D points within `tol_m`.
pub struct NodeSnapper {
    tol_m: f64,
    buckets: BTreeMap<(i64, i64, i64), Vec<usize>>,
    nodes: Vec<SafPointConnection>,
    merges: usize,
}

impl NodeSnapper {
    pub fn new(tol_m: f64) -> Self {
        let clamped = if tol_m.is_finite() { tol_m.clamp(1e-5, 1.0) } else { 0.025 };
        Self { tol_m: clamped, buckets: BTreeMap::new(), nodes: Vec::new(), merges: 0 }
    }

    fn key(&self, p: Vec3) -> (i64, i64, i64) {
        ((p.x / self.tol_m).round() as i64, (p.y / self.tol_m).round() as i64, (p.z / self.tol_m).round() as i64)
    }

    /// Snaps `p` to an existing node within `tol_m` or inserts a new deterministic `N{k}` node.
    pub fn get_or_insert(&mut self, p: Vec3) -> String {
        let (gx, gy, gz) = self.key(p);
        let mut best: Option<(usize, f64)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(list) = self.buckets.get(&(gx + dx, gy + dy, gz + dz)) {
                        for &idx in list {
                            let n = &self.nodes[idx];
                            let d = Vec3::new(n.x_m, n.y_m, n.z_m).distance(p);
                            if d <= self.tol_m && best.is_none_or(|(_, bd)| d < bd) {
                                best = Some((idx, d));
                            }
                        }
                    }
                }
            }
        }
        if let Some((idx, _)) = best {
            self.merges += 1;
            return self.nodes[idx].name.clone();
        }
        let idx = self.nodes.len();
        let name = format!("N{}", idx + 1);
        let id = deterministic_uuid(&format!("NODE:{name}:{:.4}:{:.4}:{:.4}", p.x, p.y, p.z));
        self.nodes.push(SafPointConnection { id, name: name.clone(), x_m: clean_zero(p.x), y_m: clean_zero(p.y), z_m: clean_zero(p.z) });
        self.buckets.entry((gx, gy, gz)).or_default().push(idx);
        name
    }

    pub fn nodes(&self) -> &[SafPointConnection] {
        &self.nodes
    }

    pub fn tol_m(&self) -> f64 {
        self.tol_m
    }

    pub fn into_nodes(self) -> (Vec<SafPointConnection>, usize) {
        (self.nodes, self.merges)
    }
}

fn clean_zero(v: f64) -> f64 {
    if v.abs() < 1e-12 { 0.0 } else { v }
}

/// Deterministic FNV-1a 128-bit UUIDv5-shaped identifier (zero external deps).
fn deterministic_uuid(seed: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0xaf63_dc4c_8601_ec8c;
    for &b in seed.as_bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_mul(31);
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
    }
    let bytes: [u8; 16] = {
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&h1.to_be_bytes());
        out[8..].copy_from_slice(&h2.to_be_bytes());
        out[6] = (out[6] & 0x0f) | 0x50;
        out[8] = (out[8] & 0x3f) | 0x80;
        out
    };
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

/// Extracts a deterministic Nemetschek SAF v2.1.0 analytical model from `model`.
pub fn extract_saf_model(model: &BimModel, snap_tol_m: f64, support_type: &str) -> SafModel {
    let mut snapper = NodeSnapper::new(snap_tol_m);
    let mut sections_map: BTreeMap<String, SafCrossSection> = BTreeMap::new();
    let mut curve_members = Vec::new();
    let mut surface_members = Vec::new();
    let mut point_supports = Vec::new();

    let materials = vec![
        SafMaterial {
            id: deterministic_uuid("MAT:CONC_C30_35"),
            name: "CONC_C30_35".into(),
            mat_type: "Concrete".into(),
            subtype: Some("Normal".into()),
            quality: "C30/35".into(),
            unit_mass_kg_m3: 2500.0,
            e_modulus_mpa: 33_000.0,
            g_modulus_mpa: 13_750.0,
            poisson: 0.2,
            thermal_expansion_per_k: 1.0e-5,
        },
        SafMaterial {
            id: deterministic_uuid("MAT:STEEL_S355"),
            name: "STEEL_S355".into(),
            mat_type: "Steel".into(),
            subtype: None,
            quality: "S355".into(),
            unit_mass_kg_m3: 7850.0,
            e_modulus_mpa: 210_000.0,
            g_modulus_mpa: 81_000.0,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        },
    ];

    let mut register_rect_section = |w_m: f64, d_m: f64, mat: &str| -> String {
        let w_mm = (w_m * 1000.0).round() as u32;
        let d_mm = (d_m * 1000.0).round() as u32;
        let name = format!("CS_RECT_{w_mm}x{d_mm}");
        sections_map.entry(name.clone()).or_insert_with(|| {
            let area = w_m * d_m;
            let iy = w_m * d_m.powi(3) / 12.0;
            let iz = d_m * w_m.powi(3) / 12.0;
            SafCrossSection {
                id: deterministic_uuid(&format!("CS:{name}")),
                name: name.clone(),
                material: mat.into(),
                section_type: "Parametric".into(),
                shape: "Rectangle".into(),
                parameters_mm: format!("{d_mm}; {w_mm}"),
                area_m2: area,
                iy_m4: iy,
                iz_m4: iz,
            }
        });
        name
    };

    // 1. Columns -> vertical StructuralCurveMember
    for col in model.columns.values() {
        let z0 = model.level_elevation(&col.base_level).unwrap_or(0.0);
        let z1 = col.top_level.as_deref().and_then(|tl| model.level_elevation(tl)).unwrap_or(z0 + col.height_m);
        let p0 = Vec3::new(col.position.x, col.position.y, z0);
        let p1 = Vec3::new(col.position.x, col.position.y, z1);
        let n0 = snapper.get_or_insert(p0);
        let n1 = snapper.get_or_insert(p1);
        let cs = register_rect_section(col.width_m, col.depth_m, "CONC_C30_35");
        curve_members.push(SafCurveMember {
            id: deterministic_uuid(&format!("COL:{}", col.name)),
            name: col.name.clone(),
            member_type: "Column".into(),
            cross_section: cs,
            nodes: vec![n0.clone(), n1.clone()],
            segments: vec!["Line".into()],
            begin_node: n0,
            end_node: n1,
            length_m: p0.distance(p1),
            geometrical_shape: "Line".into(),
            lcs: "y by vector".into(),
            lcs_rotation_deg: 0.0,
            lcs_vec_x: 0.0,
            lcs_vec_y: 1.0,
            lcs_vec_z: 0.0,
            system_line: "Centre".into(),
            layer: Some(col.base_level.clone()),
        });
    }

    // 2. Beams -> horizontal StructuralCurveMember
    for bm in model.beams.values() {
        let z_base = model.level_elevation(&bm.level).unwrap_or(0.0);
        let p0 = Vec3::new(bm.start.x, bm.start.y, z_base + bm.start.z);
        let p1 = Vec3::new(bm.end.x, bm.end.y, z_base + bm.end.z);
        let n0 = snapper.get_or_insert(p0);
        let n1 = snapper.get_or_insert(p1);
        let cs = register_rect_section(bm.width_m, bm.depth_m, "CONC_C30_35");
        curve_members.push(SafCurveMember {
            id: deterministic_uuid(&format!("BEAM:{}", bm.name)),
            name: bm.name.clone(),
            member_type: "Beam".into(),
            cross_section: cs,
            nodes: vec![n0.clone(), n1.clone()],
            segments: vec!["Line".into()],
            begin_node: n0,
            end_node: n1,
            length_m: p0.distance(p1),
            geometrical_shape: "Line".into(),
            lcs: "z by vector".into(),
            lcs_rotation_deg: 0.0,
            lcs_vec_x: 0.0,
            lcs_vec_y: 0.0,
            lcs_vec_z: 1.0,
            system_line: "Centre".into(),
            layer: Some(bm.level.clone()),
        });
    }

    // 3. Floors / Slabs -> StructuralSurfaceMember (Plate)
    for fl in model.floors.values() {
        if fl.boundary.len() < 3 {
            continue;
        }
        let z = model.level_elevation(&fl.level).unwrap_or(0.0);
        let nodes: Vec<String> = fl.boundary.iter().map(|p| snapper.get_or_insert(Vec3::new(p.x, p.y, z))).collect();
        let edges = vec!["Line".to_string(); nodes.len()];
        surface_members.push(SafSurfaceMember {
            id: deterministic_uuid(&format!("SLAB:{}", fl.name)),
            name: fl.name.clone(),
            member_type: "Plate".into(),
            material: "CONC_C30_35".into(),
            thickness_type: "Constant".into(),
            thickness_mm: format!("{:.0}", fl.thickness_m * 1000.0),
            system_plane_at: "Top".into(),
            nodes,
            edges,
            area_m2: crate::geom::polygon_area_2d(&fl.boundary),
            layer: Some(fl.level.clone()),
            lcs_type: "x by vector".into(),
            lcs_vec_x: 1.0,
            lcs_vec_y: 0.0,
            lcs_vec_z: 0.0,
            lcs_rotation_deg: 0.0,
            analysis_z_ecc_mm: 0.0,
            shape: "Flat".into(),
            behavior_in_analysis: "Isotropic".into(),
        });
    }

    // 4. Structural Walls -> StructuralSurfaceMember (Wall)
    for w in model.walls.values().filter(|w| w.structural) {
        let z0 = model.level_elevation(&w.level).unwrap_or(0.0);
        let z1 = w.top_level.as_deref().and_then(|tl| model.level_elevation(tl)).unwrap_or(z0 + w.height_m);
        let n0 = snapper.get_or_insert(Vec3::new(w.start.x, w.start.y, z0));
        let n1 = snapper.get_or_insert(Vec3::new(w.end.x, w.end.y, z0));
        let n2 = snapper.get_or_insert(Vec3::new(w.end.x, w.end.y, z1));
        let n3 = snapper.get_or_insert(Vec3::new(w.start.x, w.start.y, z1));
        surface_members.push(SafSurfaceMember {
            id: deterministic_uuid(&format!("WALL:{}", w.name)),
            name: w.name.clone(),
            member_type: "Wall".into(),
            material: "CONC_C30_35".into(),
            thickness_type: "Constant".into(),
            thickness_mm: format!("{:.0}", w.thickness_m * 1000.0),
            system_plane_at: "Centre".into(),
            nodes: vec![n0, n1, n2, n3],
            edges: vec!["Line".into(); 4],
            area_m2: w.gross_area_m2(),
            layer: Some(w.level.clone()),
            lcs_type: "x by vector".into(),
            lcs_vec_x: 1.0,
            lcs_vec_y: 0.0,
            lcs_vec_z: 0.0,
            lcs_rotation_deg: 0.0,
            analysis_z_ecc_mm: 0.0,
            shape: if w.curve.is_curved() { "Curved" } else { "Flat" }.into(),
            behavior_in_analysis: "Isotropic".into(),
        });
    }

    // 5. Foundations -> StructuralPointSupport (In node)
    let is_hinged = support_type.eq_ignore_ascii_case("hinged") || support_type.eq_ignore_ascii_case("pinned");
    let sup_label = if is_hinged { "Hinged" } else { "Fixed" };
    let rot_dof = if is_hinged { "Free" } else { "Rigid" };
    for (idx, fd) in model.foundations.values().enumerate() {
        let z = model.level_elevation(&fd.level).unwrap_or(0.0);
        let node = snapper.get_or_insert(Vec3::new(fd.position.x, fd.position.y, z));
        point_supports.push(SafPointSupport {
            id: deterministic_uuid(&format!("SUP:{}", fd.name)),
            name: format!("SUP{}", idx + 1),
            support_type: sup_label.into(),
            boundary_condition: "In node".into(),
            node,
            ux: "Rigid".into(),
            uy: "Rigid".into(),
            uz: "Rigid".into(),
            fix: rot_dof.into(),
            fiy: rot_dof.into(),
            fiz: rot_dof.into(),
        });
    }

    // 5b. Automatic intermediate node splitting for continuous multi-story columns,
    // multi-bay beams, and collinear surface boundary edges so SAF frames & slabs
    // share exact nodal DOFs at every T-junction and crossing.
    split_curve_members_and_surfaces(&mut curve_members, &mut surface_members, &mut snapper);

    // 6. Default Load Cases (Permanent Self weight + Variable Live)
    let load_cases = vec![
        SafLoadCase {
            id: deterministic_uuid("LC:LC1"),
            name: "LC1".into(),
            description: "Self weight (Dead Load)".into(),
            action_type: "Permanent".into(),
            load_group: "LG1".into(),
            load_type: "Self weight".into(),
            duration: None,
        },
        SafLoadCase {
            id: deterministic_uuid("LC:LC2"),
            name: "LC2".into(),
            description: "Imposed Floor Live Load".into(),
            action_type: "Variable".into(),
            load_group: "LG2".into(),
            load_type: "Standard".into(),
            duration: Some("Medium".into()),
        },
    ];

    let (point_connections, snapped_merges) = snapper.into_nodes();

    SafModel {
        schema_version: "2.1.0".into(),
        units: "SI (m, mm, kg, MPa)".into(),
        snap_tolerance_m: snap_tol_m,
        snapped_merges,
        materials,
        cross_sections: sections_map.into_values().collect(),
        point_connections,
        curve_members,
        surface_members,
        point_supports,
        load_cases,
    }
}

fn v3_sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn v3_add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

/// Closest-point parameters `(t, s)` and 3D distance between segments `A->B` and `C->D`.
fn segment_segment_closest(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> (f64, f64, Vec3, Vec3, f64) {
    let u = v3_sub(b, a);
    let v = v3_sub(d, c);
    let w = v3_sub(a, c);
    let a_dot = u.dot(u);
    let b_dot = u.dot(v);
    let c_dot = v.dot(v);
    let d_dot = u.dot(w);
    let e_dot = v.dot(w);
    let denom = a_dot * c_dot - b_dot * b_dot;

    let (s_n, s_d, t_n, t_d) = if denom < 1e-12 {
        (0.0, 1.0, e_dot, c_dot)
    } else {
        let mut sn = b_dot * e_dot - c_dot * d_dot;
        let mut tn = a_dot * e_dot - b_dot * d_dot;
        let mut sd = denom;
        let mut td = denom;
        if sn < 0.0 {
            sn = 0.0;
            tn = e_dot;
            td = c_dot;
        } else if sn > sd {
            sn = sd;
            tn = e_dot + b_dot;
            td = c_dot;
        }
        if tn < 0.0 {
            tn = 0.0;
            if -d_dot < 0.0 {
                sn = 0.0;
            } else if -d_dot > a_dot {
                sn = sd;
            } else {
                sn = -d_dot;
                sd = a_dot;
            }
        } else if tn > td {
            tn = td;
            if (-d_dot + b_dot) < 0.0 {
                sn = 0.0;
            } else if (-d_dot + b_dot) > a_dot {
                sn = sd;
            } else {
                sn = -d_dot + b_dot;
                sd = a_dot;
            }
        }
        (sn, sd, tn, td)
    };

    let t = if s_n.abs() < 1e-12 || s_d.abs() < 1e-12 { 0.0 } else { (s_n / s_d).clamp(0.0, 1.0) };
    let s = if t_n.abs() < 1e-12 || t_d.abs() < 1e-12 { 0.0 } else { (t_n / t_d).clamp(0.0, 1.0) };
    let p_ab = v3_add(a, u.scale(t));
    let p_cd = v3_add(c, v.scale(s));
    (t, s, p_ab, p_cd, p_ab.distance(p_cd))
}

/// Splits continuous 1D curve members at any interior member-member crossing or snapped node
/// within `snapper.tol_m()`, and inserts collinear boundary nodes along `SafSurfaceMember` edges.
fn split_curve_members_and_surfaces(
    curve_members: &mut Vec<SafCurveMember>,
    surface_members: &mut [SafSurfaceMember],
    snapper: &mut NodeSnapper,
) {
    let tol = snapper.tol_m();

    // Pass 1: Detect interior member-member crossings (e.g., mid-story column crossing mid-bay beam)
    // and insert their intersection point into `snapper` so both members share an exact node ID.
    let node_pos_map: BTreeMap<String, Vec3> = snapper.nodes().iter().map(|n| (n.name.clone(), Vec3::new(n.x_m, n.y_m, n.z_m))).collect();
    let seg_coords: Vec<Option<(Vec3, Vec3, f64)>> = curve_members
        .iter()
        .map(|m| {
            let a = *node_pos_map.get(&m.begin_node)?;
            let b = *node_pos_map.get(&m.end_node)?;
            let len = a.distance(b);
            (len > tol).then_some((a, b, len))
        })
        .collect();

    let mut new_crossings: Vec<Vec3> = Vec::new();
    for i in 0..seg_coords.len() {
        let Some((a, b, len_a)) = seg_coords[i] else {
            continue;
        };
        let eps_a = (tol / len_a).max(1e-6);
        for seg_j in seg_coords.iter().skip(i + 1) {
            let Some((c, d, len_b)) = *seg_j else {
                continue;
            };
            let eps_b = (tol / len_b).max(1e-6);
            let (t, s, p_ab, p_cd, dist) = segment_segment_closest(a, b, c, d);
            if dist <= tol && ((t > eps_a && t < 1.0 - eps_a) || (s > eps_b && s < 1.0 - eps_b)) {
                new_crossings.push(v3_add(p_ab, p_cd).scale(0.5));
            }
        }
    }
    for pt in new_crossings {
        let _ = snapper.get_or_insert(pt);
    }

    // Pass 2: Split every 1D curve member at all snapped nodes lying strictly inside the segment.
    let all_nodes: Vec<(String, Vec3)> = snapper.nodes().iter().map(|n| (n.name.clone(), Vec3::new(n.x_m, n.y_m, n.z_m))).collect();
    let pos_lookup: BTreeMap<&str, Vec3> = all_nodes.iter().map(|(name, p)| (name.as_str(), *p)).collect();

    let mut split_members = Vec::with_capacity(curve_members.len());
    for m in curve_members.drain(..) {
        let (Some(&a), Some(&b)) = (pos_lookup.get(m.begin_node.as_str()), pos_lookup.get(m.end_node.as_str())) else {
            split_members.push(m);
            continue;
        };
        let ab = v3_sub(b, a);
        let len_sq = ab.dot(ab);
        let len = len_sq.sqrt();
        if len <= tol {
            split_members.push(m);
            continue;
        }
        let eps = (tol / len).max(1e-6);

        let mut splits: Vec<(f64, String, Vec3)> = Vec::new();
        for (n_name, p) in &all_nodes {
            if n_name == &m.begin_node || n_name == &m.end_node {
                continue;
            }
            let t = v3_sub(*p, a).dot(ab) / len_sq;
            if t > eps && t < 1.0 - eps {
                let proj = v3_add(a, ab.scale(t));
                if p.distance(proj) <= tol {
                    splits.push((t, n_name.clone(), *p));
                }
            }
        }

        if splits.is_empty() {
            split_members.push(m);
            continue;
        }

        splits.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.cmp(&y.1)));

        // Deduplicate split nodes within `tol` along the member axis.
        let mut chain: Vec<(String, Vec3)> = Vec::with_capacity(splits.len() + 2);
        chain.push((m.begin_node.clone(), a));
        let mut prev_t = 0.0_f64;
        for (t, n_name, p) in splits {
            if (t - prev_t) * len > tol && (1.0 - t) * len > tol {
                chain.push((n_name, p));
                prev_t = t;
            }
        }
        chain.push((m.end_node.clone(), b));

        if chain.len() <= 2 {
            split_members.push(m);
            continue;
        }

        for (seg_idx, win) in chain.windows(2).enumerate() {
            let (ref n0, p0) = win[0];
            let (ref n1, p1) = win[1];
            let sub_name = format!("{}#{}", m.name, seg_idx + 1);
            let sub_id = deterministic_uuid(&format!("SPLIT:{}:{}:{}:{}", m.id, seg_idx + 1, n0, n1));
            split_members.push(SafCurveMember {
                id: sub_id,
                name: sub_name,
                member_type: m.member_type.clone(),
                cross_section: m.cross_section.clone(),
                nodes: vec![n0.clone(), n1.clone()],
                segments: vec!["Line".into()],
                begin_node: n0.clone(),
                end_node: n1.clone(),
                length_m: p0.distance(p1),
                geometrical_shape: m.geometrical_shape.clone(),
                lcs: m.lcs.clone(),
                lcs_rotation_deg: m.lcs_rotation_deg,
                lcs_vec_x: m.lcs_vec_x,
                lcs_vec_y: m.lcs_vec_y,
                lcs_vec_z: m.lcs_vec_z,
                system_line: m.system_line.clone(),
                layer: m.layer.clone(),
            });
        }
    }
    *curve_members = split_members;

    // Pass 3: Insert collinear interior nodes along each surface member's boundary edges
    // so floor slabs and shear walls share exact DOFs with intermediate columns and beams.
    for surf in surface_members.iter_mut() {
        if surf.nodes.len() < 3 {
            continue;
        }
        let mut expanded: Vec<String> = Vec::with_capacity(surf.nodes.len());
        let n_verts = surf.nodes.len();
        for idx in 0..n_verts {
            let n_a = &surf.nodes[idx];
            let n_b = &surf.nodes[(idx + 1) % n_verts];
            expanded.push(n_a.clone());
            let (Some(&a), Some(&b)) = (pos_lookup.get(n_a.as_str()), pos_lookup.get(n_b.as_str())) else {
                continue;
            };
            let ab = v3_sub(b, a);
            let len_sq = ab.dot(ab);
            let len = len_sq.sqrt();
            if len <= tol {
                continue;
            }
            let eps = (tol / len).max(1e-6);
            let mut edge_splits: Vec<(f64, String)> = Vec::new();
            for (n_name, p) in &all_nodes {
                if n_name == n_a || n_name == n_b || surf.nodes.contains(n_name) {
                    continue;
                }
                let t = v3_sub(*p, a).dot(ab) / len_sq;
                if t > eps && t < 1.0 - eps && p.distance(v3_add(a, ab.scale(t))) <= tol {
                    edge_splits.push((t, n_name.clone()));
                }
            }
            edge_splits.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.cmp(&y.1)));
            let mut prev_t = 0.0_f64;
            for (t, n_name) in edge_splits {
                if (t - prev_t) * len > tol && (1.0 - t) * len > tol && !expanded.contains(&n_name) {
                    expanded.push(n_name);
                    prev_t = t;
                }
            }
        }
        if expanded.len() > surf.nodes.len() {
            surf.edges = vec!["Line".into(); expanded.len()];
            surf.nodes = expanded;
        }
    }
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

/// Exports the SAF model as a deterministic multi-table CSV bundle (one CSV per SAF Excel sheet).
pub fn saf_to_csv_bundle(saf: &SafModel) -> BTreeMap<String, String> {
    let mut bundle = BTreeMap::new();

    let mut nodes_csv = String::from("Name,Coordinate X [m],Coordinate Y [m],Coordinate Z [m],Id\n");
    for n in &saf.point_connections {
        let _ = writeln!(nodes_csv, "{},{:.4},{:.4},{:.4},{}", csv_cell(&n.name), n.x_m, n.y_m, n.z_m, csv_cell(&n.id));
    }
    bundle.insert("StructuralPointConnection.csv".into(), nodes_csv);

    let mut mat_csv = String::from(
        "Name,Type,Subtype,Quality,Unit mass [kg/m3],E modulus [MPa],G modulus [MPa],Poisson Coefficient,Thermal expansion [1/K],Id\n",
    );
    for m in &saf.materials {
        let _ = writeln!(
            mat_csv,
            "{},{},{},{},{:.1},{:.1},{:.1},{:.2},{:.2e},{}",
            csv_cell(&m.name),
            csv_cell(&m.mat_type),
            csv_cell(m.subtype.as_deref().unwrap_or("")),
            csv_cell(&m.quality),
            m.unit_mass_kg_m3,
            m.e_modulus_mpa,
            m.g_modulus_mpa,
            m.poisson,
            m.thermal_expansion_per_k,
            csv_cell(&m.id)
        );
    }
    bundle.insert("StructuralMaterial.csv".into(), mat_csv);

    let mut cs_csv = String::from("Name,Material,Cross-section type,Shape,Parameters [mm],A [m2],Iy [m4],Iz [m4],Id\n");
    for cs in &saf.cross_sections {
        let _ = writeln!(
            cs_csv,
            "{},{},{},{},{},{:.6},{:.8},{:.8},{}",
            csv_cell(&cs.name),
            csv_cell(&cs.material),
            csv_cell(&cs.section_type),
            csv_cell(&cs.shape),
            csv_cell(&cs.parameters_mm),
            cs.area_m2,
            cs.iy_m4,
            cs.iz_m4,
            csv_cell(&cs.id)
        );
    }
    bundle.insert("StructuralCrossSection.csv".into(), cs_csv);

    let mut cm_csv = String::from(
        "Name,Type,Cross section,Nodes,Segments,Begin node,End node,Length [m],Geometrical shape,LCS,LCS Rotation [deg],Coordinate X [m],Coordinate Y [m],Coordinate Z [m],System line,Layer,Id\n",
    );
    for c in &saf.curve_members {
        let _ = writeln!(
            cm_csv,
            "{},{},{},{},{},{},{},{:.4},{},{},{:.1},{:.3},{:.3},{:.3},{},{},{}",
            csv_cell(&c.name),
            csv_cell(&c.member_type),
            csv_cell(&c.cross_section),
            csv_cell(&c.nodes.join("; ")),
            csv_cell(&c.segments.join("; ")),
            csv_cell(&c.begin_node),
            csv_cell(&c.end_node),
            c.length_m,
            csv_cell(&c.geometrical_shape),
            csv_cell(&c.lcs),
            c.lcs_rotation_deg,
            c.lcs_vec_x,
            c.lcs_vec_y,
            c.lcs_vec_z,
            csv_cell(&c.system_line),
            csv_cell(c.layer.as_deref().unwrap_or("")),
            csv_cell(&c.id)
        );
    }
    bundle.insert("StructuralCurveMember.csv".into(), cm_csv);

    let mut sm_csv = String::from(
        "Name,Type,Material,Thickness type,Thickness [mm],System plane at,Nodes,Edges,Area [m2],Layer,LCS Type,Coordinate X [m],Coordinate Y [m],Coordinate Z [m],LCS Rotation [deg],Analysis Z Eccentricity [mm],Shape,Behavior in analysis,Id\n",
    );
    for s in &saf.surface_members {
        let _ = writeln!(
            sm_csv,
            "{},{},{},{},{},{},{},{},{:.4},{},{},{:.3},{:.3},{:.3},{:.1},{:.1},{},{},{}",
            csv_cell(&s.name),
            csv_cell(&s.member_type),
            csv_cell(&s.material),
            csv_cell(&s.thickness_type),
            csv_cell(&s.thickness_mm),
            csv_cell(&s.system_plane_at),
            csv_cell(&s.nodes.join("; ")),
            csv_cell(&s.edges.join("; ")),
            s.area_m2,
            csv_cell(s.layer.as_deref().unwrap_or("")),
            csv_cell(&s.lcs_type),
            s.lcs_vec_x,
            s.lcs_vec_y,
            s.lcs_vec_z,
            s.lcs_rotation_deg,
            s.analysis_z_ecc_mm,
            csv_cell(&s.shape),
            csv_cell(&s.behavior_in_analysis),
            csv_cell(&s.id)
        );
    }
    bundle.insert("StructuralSurfaceMember.csv".into(), sm_csv);

    let mut sup_csv = String::from("Name,Type,Boundary condition,Node,ux,uy,uz,fix,fiy,fiz,Id\n");
    for sup in &saf.point_supports {
        let _ = writeln!(
            sup_csv,
            "{},{},{},{},{},{},{},{},{},{},{}",
            csv_cell(&sup.name),
            csv_cell(&sup.support_type),
            csv_cell(&sup.boundary_condition),
            csv_cell(&sup.node),
            csv_cell(&sup.ux),
            csv_cell(&sup.uy),
            csv_cell(&sup.uz),
            csv_cell(&sup.fix),
            csv_cell(&sup.fiy),
            csv_cell(&sup.fiz),
            csv_cell(&sup.id)
        );
    }
    bundle.insert("StructuralPointSupport.csv".into(), sup_csv);

    let mut lc_csv = String::from("Name,Description,Action type,Load group,Load type,Duration,Id\n");
    for lc in &saf.load_cases {
        let _ = writeln!(
            lc_csv,
            "{},{},{},{},{},{},{}",
            csv_cell(&lc.name),
            csv_cell(&lc.description),
            csv_cell(&lc.action_type),
            csv_cell(&lc.load_group),
            csv_cell(&lc.load_type),
            csv_cell(lc.duration.as_deref().unwrap_or("")),
            csv_cell(&lc.id)
        );
    }
    bundle.insert("StructuralLoadCase.csv".into(), lc_csv);

    bundle
}

/// Formats a concise Markdown summary of the SAF analytical export.
pub fn saf_to_markdown(saf: &SafModel) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Structural Analytical Format (SAF v{})\n", saf.schema_version);
    let _ = writeln!(
        out,
        "- **Units**: {}\n- **Node Snap Tolerance**: {:.1} mm ({} snapped node merges)\n",
        saf.units,
        saf.snap_tolerance_m * 1000.0,
        saf.snapped_merges
    );
    let _ = writeln!(out, "| SAF Sheet | Count |");
    let _ = writeln!(out, "|---|---:|");
    let _ = writeln!(out, "| StructuralPointConnection | {} |", saf.point_connections.len());
    let _ = writeln!(out, "| StructuralMaterial | {} |", saf.materials.len());
    let _ = writeln!(out, "| StructuralCrossSection | {} |", saf.cross_sections.len());
    let _ = writeln!(out, "| StructuralCurveMember | {} |", saf.curve_members.len());
    let _ = writeln!(out, "| StructuralSurfaceMember | {} |", saf.surface_members.len());
    let _ = writeln!(out, "| StructuralPointSupport | {} |", saf.point_supports.len());
    let _ = writeln!(out, "| StructuralLoadCase | {} |", saf.load_cases.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bim::{Floor, Foundation, Level, StructuralBeam, StructuralColumn, Wall};
    use crate::geom::{Vec2, WallCurve};

    #[test]
    fn saf_node_snapper_merges_within_tolerance_and_preserves_distinct_nodes() {
        let mut snapper = NodeSnapper::new(0.010);
        let a = snapper.get_or_insert(Vec3::new(0.0, 0.0, 0.0));
        let b = snapper.get_or_insert(Vec3::new(0.008, 0.0, 0.0));
        let c = snapper.get_or_insert(Vec3::new(0.015, 0.0, 0.0));
        assert_eq!(a, b);
        assert_ne!(a, c);
        let (nodes, merges) = snapper.into_nodes();
        assert_eq!(nodes.len(), 2);
        assert_eq!(merges, 1);
    }

    #[test]
    fn saf_extracts_deterministic_1_bay_structural_frame() {
        let mut m = BimModel::default();
        m.levels.insert("L1".into(), Level { id: 1, name: "L1".into(), elevation_m: 0.0 });
        m.levels.insert("L2".into(), Level { id: 2, name: "L2".into(), elevation_m: 3.5 });
        for (i, &(x, y)) in [(0.0, 0.0), (6.0, 0.0), (6.0, 6.0), (0.0, 6.0)].iter().enumerate() {
            let cname = format!("C{}", i + 1);
            m.columns.insert(
                cname.clone(),
                StructuralColumn {
                    id: 10 + i as u64,
                    name: cname.clone(),
                    mark: cname,
                    base_level: "L1".into(),
                    top_level: Some("L2".into()),
                    position: Vec2::new(x, y),
                    width_m: 0.4,
                    depth_m: 0.4,
                    height_m: 3.5,
                    circular: false,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
            let fname = format!("F{}", i + 1);
            m.foundations.insert(
                fname.clone(),
                Foundation {
                    id: 20 + i as u64,
                    name: fname,
                    level: "L1".into(),
                    position: Vec2::new(x, y),
                    width_m: 1.5,
                    length_m: 1.5,
                    depth_m: 0.5,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
        }
        m.beams.insert(
            "B1".into(),
            StructuralBeam {
                id: 30,
                name: "B1".into(),
                mark: "B1".into(),
                level: "L2".into(),
                start: Vec3::new(0.0, 0.0, 0.0),
                end: Vec3::new(6.0, 0.0, 0.0),
                width_m: 0.3,
                depth_m: 0.5,
                profile: "300x500".into(),
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );
        m.floors.insert(
            "S1".into(),
            Floor {
                id: 40,
                name: "S1".into(),
                level: "L2".into(),
                boundary: vec![Vec2::new(0.0, 0.0), Vec2::new(6.0, 0.0), Vec2::new(6.0, 6.0), Vec2::new(0.0, 6.0)],
                thickness_m: 0.2,
                assembly_type: "ConcreteSlab".into(),
                structural: true,
                phase: "New Construction".into(),
            },
        );
        m.walls.insert(
            "SW1".into(),
            Wall {
                id: 50,
                name: "SW1".into(),
                mark: "SW1".into(),
                level: "L1".into(),
                top_level: Some("L2".into()),
                start: Vec2::new(0.0, 0.0),
                end: Vec2::new(6.0, 0.0),
                curve: WallCurve::Line,
                height_m: 3.5,
                thickness_m: 0.25,
                assembly_type: "ShearWall".into(),
                is_curtain: false,
                structural: true,
                phase: "New Construction".into(),
                workset: "Structure".into(),
                params: BTreeMap::new(),
            },
        );

        let saf1 = extract_saf_model(&m, 0.010, "fixed");
        let saf2 = extract_saf_model(&m, 0.010, "fixed");
        assert_eq!(saf1, saf2);
        assert_eq!(saf1.point_connections.len(), 8);
        assert_eq!(saf1.curve_members.len(), 5);
        assert_eq!(saf1.surface_members.len(), 2);
        assert_eq!(saf1.point_supports.len(), 4);
        assert_eq!(saf1.load_cases.len(), 2);

        let csvs = saf_to_csv_bundle(&saf1);
        assert_eq!(csvs.len(), 7);
        assert!(csvs["StructuralCurveMember.csv"].contains("Column"));
        assert!(csvs["StructuralSurfaceMember.csv"].contains("Plate"));
    }

    #[test]
    fn saf_splits_continuous_multi_story_columns_and_multi_bay_beams() {
        let mut m = BimModel::new("Multi-Story Split Frame");
        m.levels.insert("L1".into(), Level { id: 1, name: "L1".into(), elevation_m: 0.0 });
        m.levels.insert("L2".into(), Level { id: 2, name: "L2".into(), elevation_m: 3.2 });
        m.levels.insert("Roof".into(), Level { id: 3, name: "Roof".into(), elevation_m: 6.4 });
        for (i, x) in [0.0, 6.0, 12.0].iter().enumerate() {
            let cname = format!("Col_{i}");
            m.columns.insert(
                cname.clone(),
                StructuralColumn {
                    id: 10 + i as u64,
                    name: cname.clone(),
                    mark: cname,
                    base_level: "L1".into(),
                    top_level: Some("Roof".into()),
                    position: Vec2::new(*x, 0.0),
                    width_m: 0.4,
                    depth_m: 0.4,
                    height_m: 6.4,
                    circular: false,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
            let fname = format!("Ftg_{i}");
            m.foundations.insert(
                fname.clone(),
                Foundation {
                    id: 20 + i as u64,
                    name: fname,
                    level: "L1".into(),
                    position: Vec2::new(*x, 0.0),
                    width_m: 1.5,
                    length_m: 1.5,
                    depth_m: 0.5,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
        }
        // Single continuous 12m beam at L2 passing through Col_0, Col_1 (mid-span!), and Col_2
        m.beams.insert(
            "Beam_S".into(),
            StructuralBeam {
                id: 30,
                name: "Beam_S".into(),
                mark: "Beam_S".into(),
                level: "L1".into(),
                start: Vec3::new(0.0, 0.0, 3.2),
                end: Vec3::new(12.0, 0.0, 3.2),
                width_m: 0.3,
                depth_m: 0.5,
                profile: "300x500".into(),
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );

        let saf = extract_saf_model(&m, 0.025, "fixed");
        // 3 continuous 2-story columns -> 6 sub-columns; 1 continuous 2-bay beam -> 2 sub-beams
        assert_eq!(saf.curve_members.len(), 8);
        assert!(saf.curve_members.iter().any(|c| c.name == "Col_1#1"));
        assert!(saf.curve_members.iter().any(|c| c.name == "Col_1#2"));
        assert!(saf.curve_members.iter().any(|c| c.name == "Beam_S#1"));
        assert!(saf.curve_members.iter().any(|c| c.name == "Beam_S#2"));
        // Mid-column Col_1#1 end_node must equal Beam_S#1 end_node and Beam_S#2 begin_node
        let c1_bot = saf.curve_members.iter().find(|c| c.name == "Col_1#1").unwrap();
        let b1 = saf.curve_members.iter().find(|c| c.name == "Beam_S#1").unwrap();
        let b2 = saf.curve_members.iter().find(|c| c.name == "Beam_S#2").unwrap();
        assert_eq!(c1_bot.end_node, b1.end_node);
        assert_eq!(c1_bot.end_node, b2.begin_node);
    }
}
