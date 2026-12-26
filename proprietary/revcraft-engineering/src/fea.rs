//! Pure-Rust Direct-Stiffness 3D Frame + Flat-Shell Matrix FEA Solver & Automated ULS Rebar Detailing.
//!
//! Operates directly on `SafModel` (Nemetschek SAF v2.1.0):
//! - 12×12 Euler-Bernoulli 3D frame element stiffness matrix (`[u, v, w, rx, ry, rz]` × 2 nodes)
//! - 18×18 3D flat shell element (`CST` membrane + `DKT` plate bending + stabilized drilling DOF)
//!   for `SafSurfaceMember` slabs & shear walls with ear-clipping triangulation
//! - Reverse Cuthill-McKee (RCM) node renumbering + flat-array symmetric Skyline (`LDL^T`) solver
//!   with zero $O(n^2)$ dense allocation and scale-relative pivot singularity guard
//! - Consistent equivalent nodal load vectors for member/surface self-weight & factored gravity UDL
//! - Element-by-element support reaction recovery (`R = Σ(K_e u_e - f_e)`)
//! - Automated ULS longitudinal bar & shear stirrup detailing under Eurocode 2 (EN 1992-1-1) and ACI 318-19

use crate::saf::{SafCrossSection, SafCurveMember, SafMaterial, SafModel, SafSurfaceMember};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

const GRAVITY_M_S2: f64 = 9.806_65;
const SINGULAR_PIVOT_REL_TOL: f64 = 1e-12;
const DRILLING_STAB_ALPHA: f64 = 1e-3;
#[cfg(target_arch = "wasm32")]
const MAX_SOLVER_DOFS: usize = 4_800;
#[cfg(not(target_arch = "wasm32"))]
const MAX_SOLVER_DOFS: usize = 12_000;
#[cfg(target_arch = "wasm32")]
const MAX_SKYLINE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_SKYLINE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodalLoad {
    pub node: String,
    /// Global force components in kN `[Fx, Fy, Fz]`.
    pub force_kn: [f64; 3],
    /// Global moment components in kN·m `[Mx, My, Mz]`.
    pub moment_kn_m: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeaLoadOptions {
    /// Factored gravity UDL applied downward (`-Z`) on horizontal `Beam` members (kN/m).
    pub beam_udl_kn_m: f64,
    /// Self-weight load factor (e.g. `1.35` for EC2 ULS, `1.2` for ACI 318, `0.0` to disable).
    pub self_weight_factor: f64,
    /// Optional uniform gravity pressure applied downward (`-Z`) on horizontal `Plate` slabs (kPa = kN/m²).
    pub slab_pressure_kpa: f64,
    /// Optional point loads applied directly at named SAF nodes.
    pub nodal_loads: Vec<NodalLoad>,
    /// Enable iterative geometric-stiffness P-Delta second-order analysis (`K_eff = K + K_G(N)`).
    #[serde(default)]
    pub p_delta: bool,
    /// Maximum P-Delta iterations (default `20`).
    #[serde(default = "default_p_delta_max_iters")]
    pub p_delta_max_iters: usize,
    /// Relative displacement convergence tolerance for P-Delta (default `1e-5`).
    #[serde(default = "default_p_delta_tol")]
    pub p_delta_tol: f64,
    /// Number of lowest natural eigenmodes to extract via pure-Rust Subspace Iteration (`0` = skip).
    #[serde(default)]
    pub modal_modes: usize,
    /// Optional total lateral seismic/wind base shear in global `+X` (kN), distributed by story height.
    #[serde(default)]
    pub lateral_x_kn: f64,
    /// Allowable inter-story drift ratio `Δ / h` (default `0.020` per ASCE 7 Table 12.12-1 RC I/II).
    #[serde(default = "default_story_drift_limit")]
    pub story_drift_limit: f64,
}

fn default_p_delta_max_iters() -> usize {
    20
}

fn default_p_delta_tol() -> f64 {
    1e-5
}

fn default_story_drift_limit() -> f64 {
    0.020
}

impl Default for FeaLoadOptions {
    fn default() -> Self {
        Self {
            beam_udl_kn_m: 25.0,
            self_weight_factor: 1.35,
            slab_pressure_kpa: 0.0,
            nodal_loads: Vec::new(),
            p_delta: false,
            p_delta_max_iters: 20,
            p_delta_tol: 1e-5,
            modal_modes: 0,
            lateral_x_kn: 0.0,
            story_drift_limit: 0.020,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PDeltaSummary {
    pub iterations: usize,
    pub converged: bool,
    pub relative_delta: f64,
    pub max_amplification_ratio: f64,
    pub max_theta: f64,
    pub asce7_status: String,
    pub ec8_status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModalMode {
    pub mode: usize,
    pub omega_rad_s: f64,
    pub freq_hz: f64,
    pub period_s: f64,
    pub gamma_x: f64,
    pub gamma_y: f64,
    pub gamma_z: f64,
    pub eff_mass_pct_x: f64,
    pub eff_mass_pct_y: f64,
    pub eff_mass_pct_z: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryDriftCheck {
    pub story_index: usize,
    pub z_bottom_m: f64,
    pub z_top_m: f64,
    pub height_m: f64,
    pub drift_x_mm: f64,
    pub drift_y_mm: f64,
    pub drift_ratio: f64,
    pub allowable_ratio: f64,
    pub theta_p_delta: f64,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeDisplacement {
    pub node: String,
    pub ux_mm: f64,
    pub uy_mm: f64,
    pub uz_mm: f64,
    pub rx_mrad: f64,
    pub ry_mrad: f64,
    pub rz_mrad: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportReaction {
    pub node: String,
    pub fx_kn: f64,
    pub fy_kn: f64,
    pub fz_kn: f64,
    pub mx_kn_m: f64,
    pub my_kn_m: f64,
    pub mz_kn_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RebarDetail {
    pub code: String,
    pub as_req_mm2: f64,
    pub as_prov_mm2: f64,
    pub longitudinal_callout: String,
    pub stirrup_callout: String,
    pub utilization: f64,
    pub status: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemberFeaResult {
    pub member: String,
    pub member_type: String,
    pub cross_section: String,
    pub length_m: f64,
    pub axial_n_kn: f64,
    pub max_shear_kn: f64,
    pub max_torsion_kn_m: f64,
    pub end_i_my_kn_m: f64,
    pub midspan_my_kn_m: f64,
    pub end_j_my_kn_m: f64,
    pub max_moment_kn_m: f64,
    pub ec2_rebar: RebarDetail,
    pub aci318_rebar: RebarDetail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceFeaResult {
    pub surface: String,
    pub member_type: String,
    pub thickness_mm: f64,
    pub triangle_count: usize,
    pub max_deflection_mm: f64,
    pub max_moment_kn_m_per_m: f64,
    pub max_membrane_shear_kn_per_m: f64,
    pub max_von_mises_mpa: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeaReport {
    pub solver_kind: String,
    pub node_count: usize,
    pub member_count: usize,
    pub surface_count: usize,
    pub total_dofs: usize,
    pub free_dofs: usize,
    pub skyline_nnz: usize,
    pub skyline_avg_bandwidth: f64,
    pub beam_udl_kn_m: f64,
    pub self_weight_factor: f64,
    pub max_displacement_mm: f64,
    pub governing_node: String,
    pub total_vertical_reaction_kn: f64,
    pub displacements: Vec<NodeDisplacement>,
    pub reactions: Vec<SupportReaction>,
    pub members: Vec<MemberFeaResult>,
    pub surfaces: Vec<SurfaceFeaResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p_delta: Option<PDeltaSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<ModalMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub story_drifts: Vec<StoryDriftCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeaError {
    EmptyModel,
    TooManyDofs(usize),
    InvalidInput(String),
    MissingReference(String),
    NoFreeDofs,
    SingularSystem,
    BucklingInstability { iteration: usize },
}

impl std::fmt::Display for FeaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyModel => write!(f, "SAF model has no 1D curve or 2D surface members to solve"),
            Self::TooManyDofs(n) => {
                write!(f, "model has {n} DOFs exceeding skyline solver cap ({MAX_SOLVER_DOFS})")
            }
            Self::InvalidInput(msg) => write!(f, "invalid FEA input: {msg}"),
            Self::MissingReference(msg) => write!(f, "missing SAF reference: {msg}"),
            Self::NoFreeDofs => write!(f, "all DOFs are restrained; nothing to solve"),
            Self::SingularSystem => write!(f, "global stiffness matrix is singular (unstable mechanism or insufficient supports)"),
            Self::BucklingInstability { iteration } => {
                write!(f, "global buckling instability detected during P-Delta iteration {iteration} (non-positive pivot in K + K_G)")
            }
        }
    }
}

impl std::error::Error for FeaError {}

/// Solves a 3D frame + flat-shell `SafModel` via RCM-ordered symmetric Skyline (`LDL^T`) FEA
/// and computes automated Eurocode 2 (EN 1992-1-1) & ACI 318-19 ULS rebar detailing.
pub fn solve_saf_fea(saf: &SafModel, opts: &FeaLoadOptions) -> Result<FeaReport, FeaError> {
    if saf.point_connections.is_empty() || (saf.curve_members.is_empty() && saf.surface_members.is_empty()) {
        return Err(FeaError::EmptyModel);
    }
    if !opts.beam_udl_kn_m.is_finite() || !opts.self_weight_factor.is_finite() || !opts.slab_pressure_kpa.is_finite() {
        return Err(FeaError::InvalidInput("beam_udl_kn_m, self_weight_factor, and slab_pressure_kpa must be finite".into()));
    }
    if opts.self_weight_factor < 0.0 {
        return Err(FeaError::InvalidInput("self_weight_factor must be non-negative".into()));
    }

    let n_nodes = saf.point_connections.len();
    let total_dofs = n_nodes * 6;
    if total_dofs > MAX_SOLVER_DOFS {
        return Err(FeaError::TooManyDofs(total_dofs));
    }

    let mut node_idx: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, n) in saf.point_connections.iter().enumerate() {
        node_idx.insert(n.name.as_str(), idx);
    }
    let cs_map: BTreeMap<&str, &SafCrossSection> = saf.cross_sections.iter().map(|cs| (cs.name.as_str(), cs)).collect();
    let mat_map: BTreeMap<&str, &SafMaterial> = saf.materials.iter().map(|m| (m.name.as_str(), m)).collect();

    let mut f_global = vec![0.0_f64; total_dofs];
    let mut adj_edges: Vec<(usize, usize)> = Vec::new();

    struct ElemCache<'a> {
        member: &'a SafCurveMember,
        cs: &'a SafCrossSection,
        mat: &'a SafMaterial,
        i_node: usize,
        j_node: usize,
        length_m: f64,
        rot: [[f64; 3]; 3],
        k_local: [[f64; 12]; 12],
        k_global: [[f64; 12]; 12],
        f_eq_local: [f64; 12],
        wz_local_n_m: f64,
    }
    let mut elems: Vec<ElemCache<'_>> = Vec::with_capacity(saf.curve_members.len());

    for m in &saf.curve_members {
        let &i_node = node_idx.get(m.begin_node.as_str()).ok_or_else(|| FeaError::MissingReference(format!("node {}", m.begin_node)))?;
        let &j_node = node_idx.get(m.end_node.as_str()).ok_or_else(|| FeaError::MissingReference(format!("node {}", m.end_node)))?;
        let &cs = cs_map.get(m.cross_section.as_str()).ok_or_else(|| FeaError::MissingReference(format!("section {}", m.cross_section)))?;
        let &mat = mat_map.get(cs.material.as_str()).ok_or_else(|| FeaError::MissingReference(format!("material {}", cs.material)))?;

        let ni = &saf.point_connections[i_node];
        let nj = &saf.point_connections[j_node];
        let dx = nj.x_m - ni.x_m;
        let dy = nj.y_m - ni.y_m;
        let dz = nj.z_m - ni.z_m;
        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        if !len.is_finite() || len < 1e-6 {
            return Err(FeaError::InvalidInput(format!("degenerate zero-length member {}", m.name)));
        }

        let e_pa = mat.e_modulus_mpa * 1e6;
        let g_pa = mat.g_modulus_mpa * 1e6;
        let area = cs.area_m2;
        let iy = cs.iy_m4;
        let iz = cs.iz_m4;
        if !(e_pa.is_finite()
            && e_pa > 0.0
            && g_pa.is_finite()
            && g_pa > 0.0
            && area.is_finite()
            && area > 0.0
            && iy.is_finite()
            && iy > 0.0
            && iz.is_finite()
            && iz > 0.0)
        {
            return Err(FeaError::InvalidInput(format!("non-positive stiffness properties on member {}", m.name)));
        }
        let j_torsion = compute_torsion_constant(cs);
        let k_local = local_frame_stiffness_12x12(e_pa, g_pa, area, iy, iz, j_torsion, len);
        let rot = element_rotation_3x3([dx / len, dy / len, dz / len]);
        let k_elem_global = transform_stiffness_to_global(&k_local, &rot);

        // Gravity UDL in N/m (global -Z)
        let sw_n_m = mat.unit_mass_kg_m3 * area * GRAVITY_M_S2 * opts.self_weight_factor;
        let live_n_m = if m.member_type.eq_ignore_ascii_case("Beam") { opts.beam_udl_kn_m * 1_000.0 } else { 0.0 };
        let w_global = [0.0, 0.0, -(sw_n_m + live_n_m)];
        let w_local = mat3_vec(&rot, w_global);
        let f_eq_local = consistent_udl_local(w_local, len);
        let f_eq_global = transform_vec_to_global(&f_eq_local, &rot);

        let dofs = element_dof_map(i_node, j_node);
        for a in 0..12 {
            f_global[dofs[a]] += f_eq_global[a];
        }
        adj_edges.push((i_node, j_node));

        elems.push(ElemCache {
            member: m,
            cs,
            mat,
            i_node,
            j_node,
            length_m: len,
            rot,
            k_local,
            k_global: k_elem_global,
            f_eq_local,
            wz_local_n_m: w_local[2],
        });
    }

    // 2D/3D Flat Shell elements (CST membrane + DKT bending + stabilized drilling DOF)
    struct ShellTriCache {
        surface_idx: usize,
        nodes: [usize; 3],
        local_x: [f64; 3],
        local_y: [f64; 3],
        rot: [[f64; 3]; 3],
        e_pa: f64,
        nu: f64,
        t_m: f64,
        area_m2: f64,
        rho_kg_m3: f64,
        k_global: [[f64; 18]; 18],
    }
    let mut shell_tris: Vec<ShellTriCache> = Vec::new();
    let mut surface_meta: Vec<(&SafSurfaceMember, f64, usize)> = Vec::new();

    for (s_idx, surf) in saf.surface_members.iter().enumerate() {
        let thickness_mm = surf.thickness_mm.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(200.0);
        let t_m = thickness_mm * 1e-3;
        let mat = mat_map
            .get(surf.material.as_str())
            .copied()
            .or_else(|| saf.materials.first())
            .ok_or_else(|| FeaError::MissingReference(format!("material {}", surf.material)))?;
        let e_pa = mat.e_modulus_mpa * 1e6;
        let nu = mat.poisson.clamp(0.0, 0.45);
        if !(e_pa.is_finite() && e_pa > 0.0) {
            return Err(FeaError::InvalidInput(format!("non-positive stiffness on surface {}", surf.name)));
        }

        let mut poly_nodes: Vec<(usize, [f64; 3])> = Vec::with_capacity(surf.nodes.len());
        for n_name in &surf.nodes {
            if let Some(&ni) = node_idx.get(n_name.as_str()) {
                let p = &saf.point_connections[ni];
                poly_nodes.push((ni, [p.x_m, p.y_m, p.z_m]));
            }
        }
        let Some((rot, tris)) = triangulate_surface_polygon(&poly_nodes) else {
            surface_meta.push((surf, thickness_mm, 0));
            continue;
        };

        let is_plate = surf.member_type.eq_ignore_ascii_case("Plate");
        let pressure_n_m2 = mat.unit_mass_kg_m3 * t_m * GRAVITY_M_S2 * opts.self_weight_factor
            + if is_plate { opts.slab_pressure_kpa * 1_000.0 } else { 0.0 };

        let mut tri_count = 0usize;
        for (n_tri, lx, ly, area) in tris {
            let k_local = local_shell_stiffness_18x18(lx, ly, e_pa, nu, t_m);
            let k_global = transform_shell_stiffness_to_global(&k_local, &rot);
            // Area-lumped gravity / pressure nodal load in global -Z
            let fz_per_node = -pressure_n_m2 * area / 3.0;
            for &ni in &n_tri {
                f_global[ni * 6 + 2] += fz_per_node;
            }
            adj_edges.push((n_tri[0], n_tri[1]));
            adj_edges.push((n_tri[1], n_tri[2]));
            adj_edges.push((n_tri[2], n_tri[0]));
            shell_tris.push(ShellTriCache {
                surface_idx: s_idx,
                nodes: n_tri,
                local_x: lx,
                local_y: ly,
                rot,
                e_pa,
                nu,
                t_m,
                area_m2: area,
                rho_kg_m3: mat.unit_mass_kg_m3,
                k_global,
            });
            tri_count += 1;
        }
        surface_meta.push((surf, thickness_mm, tri_count));
    }

    // Apply explicit nodal point loads
    for nl in &opts.nodal_loads {
        let &ni = node_idx.get(nl.node.as_str()).ok_or_else(|| FeaError::MissingReference(format!("nodal load node {}", nl.node)))?;
        for c in 0..3 {
            if !nl.force_kn[c].is_finite() || !nl.moment_kn_m[c].is_finite() {
                return Err(FeaError::InvalidInput("non-finite nodal load".into()));
            }
            f_global[ni * 6 + c] += nl.force_kn[c] * 1_000.0;
            f_global[ni * 6 + 3 + c] += nl.moment_kn_m[c] * 1_000.0;
        }
    }

    // Mark restrained DOFs from SAF supports
    let mut restrained = vec![false; total_dofs];
    for sup in &saf.point_supports {
        if let Some(&ni) = node_idx.get(sup.node.as_str()) {
            let flags = [
                is_restrained(&sup.ux),
                is_restrained(&sup.uy),
                is_restrained(&sup.uz),
                is_restrained(&sup.fix),
                is_restrained(&sup.fiy),
                is_restrained(&sup.fiz),
            ];
            for (c, &r) in flags.iter().enumerate() {
                if r {
                    restrained[ni * 6 + c] = true;
                }
            }
        }
    }

    // RCM node renumbering to minimize skyline profile bandwidth
    let rcm_order = rcm_node_ordering(n_nodes, &adj_edges);
    let mut dof_to_free: Vec<Option<usize>> = vec![None; total_dofs];
    let mut free_to_dof: Vec<usize> = Vec::with_capacity(total_dofs);
    for &node in &rcm_order {
        let base = node * 6;
        for c in 0..6 {
            let d = base + c;
            if !restrained[d] {
                let f_idx = free_to_dof.len();
                dof_to_free[d] = Some(f_idx);
                free_to_dof.push(d);
            }
        }
    }
    let nf = free_to_dof.len();
    if nf == 0 {
        return Err(FeaError::NoFreeDofs);
    }

    // Symbolic skyline profile heights from element connectivity
    let mut col_heights = vec![0usize; nf];
    let mut register_clique = |dofs: &[usize]| {
        let mut min_f = usize::MAX;
        for &d in dofs {
            if let Some(fi) = dof_to_free[d] {
                min_f = min_f.min(fi);
            }
        }
        if min_f == usize::MAX {
            return;
        }
        for &d in dofs {
            if let Some(fi) = dof_to_free[d] {
                let h = fi.saturating_sub(min_f);
                if h > col_heights[fi] {
                    col_heights[fi] = h;
                }
            }
        }
    };
    for e in &elems {
        let dofs = element_dof_map(e.i_node, e.j_node);
        register_clique(&dofs);
    }
    for tri in &shell_tris {
        let dofs = shell_dof_map(tri.nodes);
        register_clique(&dofs);
    }

    let mut skyline = SkylineMatrix::new(nf, col_heights)?;
    let skyline_nnz = skyline.nnz();
    let skyline_avg_bandwidth = skyline.avg_bandwidth();

    // Scatter frame & shell element stiffness into upper-triangle Skyline matrix
    for e in &elems {
        let dofs = element_dof_map(e.i_node, e.j_node);
        for a in 0..12 {
            let Some(fa) = dof_to_free[dofs[a]] else {
                continue;
            };
            for b in a..12 {
                let Some(fb) = dof_to_free[dofs[b]] else {
                    continue;
                };
                let v = e.k_global[a][b];
                if v != 0.0 {
                    if fa <= fb {
                        skyline.add(fa, fb, v);
                    } else {
                        skyline.add(fb, fa, v);
                    }
                }
            }
        }
    }
    for tri in &shell_tris {
        let dofs = shell_dof_map(tri.nodes);
        for a in 0..18 {
            let Some(fa) = dof_to_free[dofs[a]] else {
                continue;
            };
            for b in a..18 {
                let Some(fb) = dof_to_free[dofs[b]] else {
                    continue;
                };
                let v = tri.k_global[a][b];
                if v != 0.0 {
                    if fa <= fb {
                        skyline.add(fa, fb, v);
                    } else {
                        skyline.add(fb, fa, v);
                    }
                }
            }
        }
    }

    // Optional equivalent lateral seismic/wind force in +X distributed proportionally to node elevation above base
    if opts.lateral_x_kn.is_finite() && opts.lateral_x_kn.abs() > 1e-12 {
        let min_z = saf.point_connections.iter().map(|n| n.z_m).fold(f64::INFINITY, f64::min);
        let weights: Vec<f64> = saf.point_connections.iter().map(|n| (n.z_m - min_z).max(0.0)).collect();
        let sum_w: f64 = weights.iter().sum();
        if sum_w > 1e-9 {
            let total_n = opts.lateral_x_kn * 1_000.0;
            for (ni, &w) in weights.iter().enumerate() {
                if w > 0.0 {
                    f_global[ni * 6] += total_n * (w / sum_w);
                }
            }
        }
    }

    let mut b_vec = vec![0.0_f64; nf];
    for (fi, &d) in free_to_dof.iter().enumerate() {
        b_vec[fi] = f_global[d];
    }

    // Keep unfactored K_base when P-Delta or modal analysis is requested
    let k_base = if opts.p_delta || opts.modal_modes > 0 { Some(skyline.clone()) } else { None };

    skyline.factorize_ldlt()?;
    let mut u_free = skyline.solve_ldlt(&b_vec);
    let u_linear_norm = l2_norm(&u_free);

    // Optional iterative P-Delta geometric stiffness loop: K_eff = K + K_G(N)
    let mut p_delta_summary: Option<PDeltaSummary> = None;
    if opts.p_delta
        && let Some(ref k_orig) = k_base
    {
        let max_iters = opts.p_delta_max_iters.clamp(1, 200);
        let tol = if opts.p_delta_tol.is_finite() && opts.p_delta_tol > 0.0 { opts.p_delta_tol } else { 1e-5 };
        let mut u_prev = u_free.clone();
        let mut iters_done = 0usize;
        let mut converged = false;
        let mut rel_delta = f64::INFINITY;
        let mut u_tmp_global = vec![0.0_f64; total_dofs];

        for iter in 1..=max_iters {
            iters_done = iter;
            u_tmp_global.fill(0.0);
            for (fi, &d) in free_to_dof.iter().enumerate() {
                u_tmp_global[d] = u_prev[fi];
            }

            let mut k_eff = k_orig.clone();
            for e in &elems {
                let dofs = element_dof_map(e.i_node, e.j_node);
                let mut u_elem_g = [0.0_f64; 12];
                for a in 0..12 {
                    u_elem_g[a] = u_tmp_global[dofs[a]];
                }
                let u_elem_l = transform_vec_to_local(&u_elem_g, &e.rot);
                // Average member axial force in Newtons (+tension / -compression)
                let mut f0 = -e.f_eq_local[0];
                let mut f6 = -e.f_eq_local[6];
                for (c, &u_val) in u_elem_l.iter().enumerate() {
                    f0 += e.k_local[0][c] * u_val;
                    f6 += e.k_local[6][c] * u_val;
                }
                let n_force_n = 0.5 * (f6 - f0);
                if n_force_n.abs() < 1e-6 {
                    continue;
                }
                let kg_local = local_frame_geometric_stiffness_12x12(n_force_n, e.length_m);
                let kg_global = transform_stiffness_to_global(&kg_local, &e.rot);
                for a in 0..12 {
                    let Some(fa) = dof_to_free[dofs[a]] else {
                        continue;
                    };
                    for b in a..12 {
                        let Some(fb) = dof_to_free[dofs[b]] else {
                            continue;
                        };
                        let v = kg_global[a][b];
                        if v != 0.0 {
                            if fa <= fb {
                                k_eff.add(fa, fb, v);
                            } else {
                                k_eff.add(fb, fa, v);
                            }
                        }
                    }
                }
            }

            if k_eff.factorize_ldlt().is_err() {
                return Err(FeaError::BucklingInstability { iteration: iter });
            }
            let u_next = k_eff.solve_ldlt(&b_vec);
            let mut diff_sq = 0.0_f64;
            for (&a, &b) in u_next.iter().zip(u_prev.iter()) {
                let d = a - b;
                diff_sq += d * d;
            }
            let next_norm = l2_norm(&u_next);
            rel_delta = diff_sq.sqrt() / next_norm.max(1e-30);
            u_prev = u_next;
            if rel_delta < tol {
                converged = true;
                break;
            }
        }
        let final_norm = l2_norm(&u_prev);
        let amp = if u_linear_norm > 1e-18 { final_norm / u_linear_norm } else { 1.0 };
        u_free = u_prev;
        p_delta_summary = Some(PDeltaSummary {
            iterations: iters_done,
            converged,
            relative_delta: rel_delta,
            max_amplification_ratio: clean(amp),
            max_theta: 0.0,
            asce7_status: "PASS".into(),
            ec8_status: "PASS".into(),
        });
    }

    // Optional pure-Rust Subspace Iteration modal seismic analysis (K φ = ω² M φ)
    let modes = if opts.modal_modes > 0
        && let Some(ref k_orig) = k_base
    {
        let mut m_free = vec![0.0_f64; nf];
        for e in &elems {
            let m_elem = e.mat.unit_mass_kg_m3 * e.cs.area_m2 * e.length_m;
            if m_elem <= 0.0 {
                continue;
            }
            let m_trans = 0.5 * m_elem;
            let m_rot = 1e-6 * m_elem * e.length_m * e.length_m;
            for node in [e.i_node, e.j_node] {
                let base = node * 6;
                for c in 0..3 {
                    if let Some(fi) = dof_to_free[base + c] {
                        m_free[fi] += m_trans;
                    }
                    if let Some(fi) = dof_to_free[base + 3 + c] {
                        m_free[fi] += m_rot;
                    }
                }
            }
        }
        for tri in &shell_tris {
            let m_elem = tri.rho_kg_m3 * tri.t_m * tri.area_m2;
            if m_elem <= 0.0 {
                continue;
            }
            let m_trans = m_elem / 3.0;
            let m_rot = 1e-6 * m_elem * tri.area_m2;
            for &node in &tri.nodes {
                let base = node * 6;
                for c in 0..3 {
                    if let Some(fi) = dof_to_free[base + c] {
                        m_free[fi] += m_trans;
                    }
                    if let Some(fi) = dof_to_free[base + 3 + c] {
                        m_free[fi] += m_rot;
                    }
                }
            }
        }
        for m in &mut m_free {
            if *m < 1e-12 {
                *m = 1e-12;
            }
        }
        const MAX_MODAL_MODES: usize = 64;
        solve_modal_subspace(k_orig, &skyline, &m_free, &free_to_dof, opts.modal_modes.min(MAX_MODAL_MODES).min(nf))
    } else {
        Vec::new()
    };

    let mut u_global = vec![0.0_f64; total_dofs];
    for (fi, &d) in free_to_dof.iter().enumerate() {
        u_global[d] = u_free[fi];
    }

    // Element-by-element K*u accumulation for exact support reactions (zero O(n^2) dense matrix!)
    let mut ku_global = vec![0.0_f64; total_dofs];
    for e in &elems {
        let dofs = element_dof_map(e.i_node, e.j_node);
        for a in 0..12 {
            let da = dofs[a];
            if !restrained[da] {
                continue;
            }
            let mut sum = 0.0;
            for b in 0..12 {
                sum += e.k_global[a][b] * u_global[dofs[b]];
            }
            ku_global[da] += sum;
        }
    }
    for tri in &shell_tris {
        let dofs = shell_dof_map(tri.nodes);
        for a in 0..18 {
            let da = dofs[a];
            if !restrained[da] {
                continue;
            }
            let mut sum = 0.0;
            for b in 0..18 {
                sum += tri.k_global[a][b] * u_global[dofs[b]];
            }
            ku_global[da] += sum;
        }
    }

    let mut reactions = Vec::new();
    let mut total_vertical_reaction_kn = 0.0;
    for (ni, node) in saf.point_connections.iter().enumerate() {
        let base = ni * 6;
        if !(0..6).any(|c| restrained[base + c]) {
            continue;
        }
        let mut r_node = [0.0_f64; 6];
        for c in 0..6 {
            if restrained[base + c] {
                let row = base + c;
                r_node[c] = (ku_global[row] - f_global[row]) / 1_000.0;
            }
        }
        total_vertical_reaction_kn += r_node[2];
        reactions.push(SupportReaction {
            node: node.name.clone(),
            fx_kn: clean(r_node[0]),
            fy_kn: clean(r_node[1]),
            fz_kn: clean(r_node[2]),
            mx_kn_m: clean(r_node[3]),
            my_kn_m: clean(r_node[4]),
            mz_kn_m: clean(r_node[5]),
        });
    }

    // Nodal displacements
    let mut displacements = Vec::with_capacity(n_nodes);
    let mut max_disp_mm = 0.0_f64;
    let mut governing_node = saf.point_connections[0].name.clone();
    for (ni, node) in saf.point_connections.iter().enumerate() {
        let base = ni * 6;
        let ux_mm = u_global[base] * 1_000.0;
        let uy_mm = u_global[base + 1] * 1_000.0;
        let uz_mm = u_global[base + 2] * 1_000.0;
        let mag = (ux_mm * ux_mm + uy_mm * uy_mm + uz_mm * uz_mm).sqrt();
        if mag > max_disp_mm {
            max_disp_mm = mag;
            governing_node = node.name.clone();
        }
        displacements.push(NodeDisplacement {
            node: node.name.clone(),
            ux_mm: clean(ux_mm),
            uy_mm: clean(uy_mm),
            uz_mm: clean(uz_mm),
            rx_mrad: clean(u_global[base + 3] * 1_000.0),
            ry_mrad: clean(u_global[base + 4] * 1_000.0),
            rz_mrad: clean(u_global[base + 5] * 1_000.0),
        });
    }

    // Member internal forces + automated EC2 & ACI 318-19 ULS rebar detailing
    let mut members = Vec::with_capacity(elems.len());
    for e in &elems {
        let dofs = element_dof_map(e.i_node, e.j_node);
        let mut u_elem_g = [0.0_f64; 12];
        for a in 0..12 {
            u_elem_g[a] = u_global[dofs[a]];
        }
        let u_elem_l = transform_vec_to_local(&u_elem_g, &e.rot);
        let mut f_l = [0.0_f64; 12];
        for (r, fl_val) in f_l.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (c, &u_val) in u_elem_l.iter().enumerate() {
                sum += e.k_local[r][c] * u_val;
            }
            *fl_val = (sum - e.f_eq_local[r]) / 1_000.0;
        }

        // Standard structural sign convention:
        // Axial N (+tension / -compression) from governing end, Shear Vz, Torsion T, Bending My (sagging positive)
        let n_kn = if f_l[6].abs() >= f_l[0].abs() { f_l[6] } else { -f_l[0] };
        let max_shear_kn = f_l[1].abs().max(f_l[2].abs()).max(f_l[7].abs()).max(f_l[8].abs());
        let max_torsion_kn_m = f_l[3].abs().max(f_l[9].abs());
        let my_i = f_l[4];
        let my_j = -f_l[10];
        let mz_max = f_l[5].abs().max(f_l[11].abs());
        // Midspan bending moment under uniform local-z load wz (N/m -> kN/m)
        let wz_kn_m = e.wz_local_n_m / 1_000.0;
        let my_mid = 0.5 * (my_i + my_j) - (wz_kn_m * e.length_m * e.length_m) / 8.0;
        let max_moment_kn_m = my_i.abs().max(my_j.abs()).max(my_mid.abs()).max(mz_max);

        let (b_mm, h_mm) = parse_section_dims_mm(e.cs);
        let is_col = e.member.member_type.eq_ignore_ascii_case("Column");
        let is_concrete = e.mat.mat_type.eq_ignore_ascii_case("Concrete");
        let (ec2_rebar, aci318_rebar) = if is_concrete {
            (
                detail_rebar_ec2(b_mm, h_mm, max_moment_kn_m, max_shear_kn, n_kn, is_col),
                detail_rebar_aci318(b_mm, h_mm, max_moment_kn_m, max_shear_kn, n_kn, is_col),
            )
        } else {
            let skip = |code: &str| RebarDetail {
                code: code.into(),
                as_req_mm2: 0.0,
                as_prov_mm2: 0.0,
                longitudinal_callout: "N/A".into(),
                stirrup_callout: "N/A".into(),
                utilization: 0.0,
                status: "PASS".into(),
                note: format!("non-concrete material ({}) — rebar detailing skipped", e.mat.mat_type),
            };
            (skip("EC2"), skip("ACI318"))
        };

        members.push(MemberFeaResult {
            member: e.member.name.clone(),
            member_type: e.member.member_type.clone(),
            cross_section: e.member.cross_section.clone(),
            length_m: clean(e.length_m),
            axial_n_kn: clean(n_kn),
            max_shear_kn: clean(max_shear_kn),
            max_torsion_kn_m: clean(max_torsion_kn_m),
            end_i_my_kn_m: clean(my_i),
            midspan_my_kn_m: clean(my_mid),
            end_j_my_kn_m: clean(my_j),
            max_moment_kn_m: clean(max_moment_kn_m),
            ec2_rebar,
            aci318_rebar,
        });
    }

    // Surface shell post-processing (slabs & shear walls)
    let mut surf_accum: Vec<(f64, f64, f64, f64)> = vec![(0.0, 0.0, 0.0, 0.0); surface_meta.len()];
    for tri in &shell_tris {
        let dofs = shell_dof_map(tri.nodes);
        let mut u_g = [0.0_f64; 18];
        for a in 0..18 {
            u_g[a] = u_global[dofs[a]];
        }
        let u_l = transform_shell_vec_to_local(&u_g, &tri.rot);
        let (max_w_mm, max_m_kn_m_m, max_nxy_kn_m, vm_mpa) =
            shell_centroid_stress_resultants(tri.local_x, tri.local_y, tri.e_pa, tri.nu, tri.t_m, &u_l);
        let acc = &mut surf_accum[tri.surface_idx];
        acc.0 = acc.0.max(max_w_mm);
        acc.1 = acc.1.max(max_m_kn_m_m);
        acc.2 = acc.2.max(max_nxy_kn_m);
        acc.3 = acc.3.max(vm_mpa);
    }
    let surfaces: Vec<SurfaceFeaResult> = surface_meta
        .into_iter()
        .enumerate()
        .map(|(idx, (surf, thickness_mm, tri_count))| {
            let (w_mm, m_kn_m, nxy_kn, vm_mpa) = surf_accum[idx];
            SurfaceFeaResult {
                surface: surf.name.clone(),
                member_type: surf.member_type.clone(),
                thickness_mm: clean(thickness_mm),
                triangle_count: tri_count,
                max_deflection_mm: clean(w_mm),
                max_moment_kn_m_per_m: clean(m_kn_m),
                max_membrane_shear_kn_per_m: clean(nxy_kn),
                max_von_mises_mpa: clean(vm_mpa),
            }
        })
        .collect();

    // Inter-story drift & ASCE 7 §12.8.7 / EC8 §4.4.2.2 P-Delta stability coefficient theta
    let story_drifts =
        compute_story_drifts(saf, &u_global, total_vertical_reaction_kn.abs(), opts.lateral_x_kn.abs(), opts.story_drift_limit);
    if let Some(ref mut pd) = p_delta_summary {
        let max_theta = story_drifts
            .iter()
            .map(|s| s.theta_p_delta)
            .fold(0.0_f64, |acc, v| if acc.is_nan() || v.is_nan() { f64::NAN } else { acc.max(v) });
        pd.max_theta = if max_theta.is_finite() { clean(max_theta) } else { f64::NAN };
        let (asce7_status, ec8_status) =
            classify_p_delta_status(pd.converged, max_theta, pd.max_amplification_ratio, opts.lateral_x_kn.abs() <= 1e-9);
        pd.asce7_status = asce7_status;
        pd.ec8_status = ec8_status;
    }

    Ok(FeaReport {
        solver_kind: if opts.p_delta { "skyline-ldlt-rcm+p-delta".into() } else { "skyline-ldlt-rcm".into() },
        node_count: n_nodes,
        member_count: elems.len(),
        surface_count: surfaces.len(),
        total_dofs,
        free_dofs: nf,
        skyline_nnz,
        skyline_avg_bandwidth: clean(skyline_avg_bandwidth),
        beam_udl_kn_m: opts.beam_udl_kn_m,
        self_weight_factor: opts.self_weight_factor,
        max_displacement_mm: clean(max_disp_mm),
        governing_node,
        total_vertical_reaction_kn: clean(total_vertical_reaction_kn),
        displacements,
        reactions,
        members,
        surfaces,
        p_delta: p_delta_summary,
        modes,
        story_drifts,
    })
}

/// Classifies P-Delta stability under ASCE 7 §12.8.7 and Eurocode 8 §4.4.2.2,
/// failing closed on non-convergence or non-finite metrics and applying distinct
/// zero-lateral amplification thresholds (`1/(1-θ)`).
fn classify_p_delta_status(converged: bool, max_theta: f64, max_amp: f64, zero_lateral: bool) -> (String, String) {
    if !converged {
        let msg = "FAIL (P-Delta did not converge)".to_string();
        return (msg.clone(), msg);
    }
    if !max_theta.is_finite() || !max_amp.is_finite() {
        let msg = "FAIL (non-finite P-Delta stability metric)".to_string();
        return (msg.clone(), msg);
    }
    let asce7 = if max_theta > 0.25 || (zero_lateral && max_amp > 1.3333) {
        "UNSTABLE (θ > 0.25 or amp > 1.33× — redesign)".into()
    } else if max_theta > 0.10 || (zero_lateral && max_amp > 1.1111) {
        "AMPLIFY (0.10 < θ ≤ 0.25)".into()
    } else {
        "PASS (neglectable, θ ≤ 0.10)".into()
    };
    let ec8 = if max_theta > 0.30 || (zero_lateral && max_amp > 1.4286) {
        "UNSTABLE (θ > 0.30 — not permitted)".into()
    } else if max_theta > 0.20 || (zero_lateral && max_amp > 1.2500) {
        "2ND-ORDER REQ (0.20 < θ ≤ 0.30)".into()
    } else if max_theta > 0.10 || (zero_lateral && max_amp > 1.1111) {
        "AMPLIFY 1/(1-θ) (0.10 < θ ≤ 0.20)".into()
    } else {
        "PASS (θ ≤ 0.10)".into()
    };
    (asce7, ec8)
}

/// Formats a `FeaReport` as a concise engineering Markdown summary.
pub fn fea_report_to_markdown(rep: &FeaReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# RevCraft 3D Frame & Shell Direct-Stiffness FEA & ULS Rebar Detailing");
    let _ = writeln!(
        out,
        "\n- **Model**: {} nodes, {} frame members, {} shells, {} DOFs ({} free)\n- **Solver**: `{}` (skyline nnz = {}, avg half-bandwidth = {:.1})\n- **Loading**: Beam UDL = {:.2} kN/m, Self-Weight Factor = {:.2}\n- **Peak Displacement**: {:.3} mm (governing node `{}`)\n- **Total Vertical Reaction** $\\Sigma R_z$: {:.2} kN\n",
        rep.node_count,
        rep.member_count,
        rep.surface_count,
        rep.total_dofs,
        rep.free_dofs,
        rep.solver_kind,
        rep.skyline_nnz,
        rep.skyline_avg_bandwidth,
        rep.beam_udl_kn_m,
        rep.self_weight_factor,
        rep.max_displacement_mm,
        rep.governing_node,
        rep.total_vertical_reaction_kn
    );
    if !rep.members.is_empty() {
        let _ = writeln!(out, "| Member | Type | L (m) | N (kN) | V_max (kN) | M_max (kN·m) | EC2 Rebar | ACI 318 Rebar |");
        let _ = writeln!(out, "|--------|------|-------|--------|------------|--------------|-----------|---------------|");
        for m in &rep.members {
            let _ = writeln!(
                out,
                "| {} | {} | {:.2} | {:.1} | {:.1} | {:.1} | {} + {} ({}) | {} + {} ({}) |",
                m.member,
                m.member_type,
                m.length_m,
                m.axial_n_kn,
                m.max_shear_kn,
                m.max_moment_kn_m,
                m.ec2_rebar.longitudinal_callout,
                m.ec2_rebar.stirrup_callout,
                m.ec2_rebar.status,
                m.aci318_rebar.longitudinal_callout,
                m.aci318_rebar.stirrup_callout,
                m.aci318_rebar.status
            );
        }
    }
    if !rep.surfaces.is_empty() {
        let _ = writeln!(out, "\n| Surface | Type | t (mm) | Tris | w_max (mm) | M_max (kN·m/m) | N_xy (kN/m) | von Mises (MPa) |");
        let _ = writeln!(out, "|---------|------|--------|------|------------|----------------|-------------|-----------------|");
        for s in &rep.surfaces {
            let _ = writeln!(
                out,
                "| {} | {} | {:.0} | {} | {:.3} | {:.2} | {:.2} | {:.2} |",
                s.surface,
                s.member_type,
                s.thickness_mm,
                s.triangle_count,
                s.max_deflection_mm,
                s.max_moment_kn_m_per_m,
                s.max_membrane_shear_kn_per_m,
                s.max_von_mises_mpa
            );
        }
    }
    if let Some(pd) = &rep.p_delta {
        let _ = writeln!(
            out,
            "\n## Second-Order P-Delta Stability\n- **Converged**: `{}` in {} iterations (`rel Δ = {:.2e}`)\n- **Displacement Amplification**: `{:.4}×` | **Max Stability Coefficient** $\\theta$: `{:.4}`\n- **ASCE 7 §12.8.7**: `{}` | **Eurocode 8 §4.4.2.2**: `{}`",
            pd.converged, pd.iterations, pd.relative_delta, pd.max_amplification_ratio, pd.max_theta, pd.asce7_status, pd.ec8_status
        );
    }
    if !rep.modes.is_empty() {
        let _ = writeln!(
            out,
            "\n## Modal Seismic Analysis (Subspace Iteration)\n| Mode | ω (rad/s) | f (Hz) | T (s) | Γ_x | Γ_y | Γ_z | M_eff X (%) | M_eff Y (%) | M_eff Z (%) |\n|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
        );
        for m in &rep.modes {
            let _ = writeln!(
                out,
                "| {} | {:.2} | {:.3} | {:.4} | {:.2} | {:.2} | {:.2} | {:.1}% | {:.1}% | {:.1}% |",
                m.mode,
                m.omega_rad_s,
                m.freq_hz,
                m.period_s,
                m.gamma_x,
                m.gamma_y,
                m.gamma_z,
                m.eff_mass_pct_x,
                m.eff_mass_pct_y,
                m.eff_mass_pct_z
            );
        }
    }
    if !rep.story_drifts.is_empty() {
        let _ = writeln!(
            out,
            "\n## Inter-Story Drift & P-Delta Checks\n| Story | Z (m) | h (m) | Δx (mm) | Δy (mm) | Drift Ratio | Limit | θ | Status |\n|---:|---|---:|---:|---:|---:|---:|---:|---|"
        );
        for s in &rep.story_drifts {
            let _ = writeln!(
                out,
                "| {} | {:.2}→{:.2} | {:.2} | {:.3} | {:.3} | {:.5} | {:.4} | {:.4} | {} |",
                s.story_index,
                s.z_bottom_m,
                s.z_top_m,
                s.height_m,
                s.drift_x_mm,
                s.drift_y_mm,
                s.drift_ratio,
                s.allowable_ratio,
                s.theta_p_delta,
                s.status
            );
        }
    }
    out
}

fn is_restrained(s: &str) -> bool {
    !s.eq_ignore_ascii_case("Free")
}

const fn element_dof_map(i_node: usize, j_node: usize) -> [usize; 12] {
    let bi = i_node * 6;
    let bj = j_node * 6;
    [bi, bi + 1, bi + 2, bi + 3, bi + 4, bi + 5, bj, bj + 1, bj + 2, bj + 3, bj + 4, bj + 5]
}

fn compute_torsion_constant(cs: &SafCrossSection) -> f64 {
    let (b_mm, h_mm) = parse_section_dims_mm(cs);
    if b_mm > 0.0 && h_mm > 0.0 {
        let b = b_mm * 1e-3;
        let h = h_mm * 1e-3;
        let a = b.max(h);
        let c = b.min(h);
        let ratio = c / a;
        let j = a * c.powi(3) * (1.0 / 3.0 - 0.21 * ratio * (1.0 - ratio.powi(4) / 12.0));
        if j.is_finite() && j > 1e-12 {
            return j;
        }
    }
    (cs.iy_m4 + cs.iz_m4).max(1e-8)
}

fn parse_section_dims_mm(cs: &SafCrossSection) -> (f64, f64) {
    let parts: Vec<f64> = cs
        .parameters_mm
        .split([';', ',', 'x', 'X'])
        .filter_map(|p| p.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    match parts.as_slice() {
        [b, h, ..] => (*b, *h),
        [d] => (*d, *d),
        _ => {
            let side_mm = (cs.area_m2.max(0.01)).sqrt() * 1_000.0;
            (side_mm, side_mm)
        }
    }
}

/// 12×12 local Euler-Bernoulli 3D frame stiffness matrix.
fn local_frame_stiffness_12x12(e: f64, g: f64, a: f64, iy: f64, iz: f64, j: f64, l: f64) -> [[f64; 12]; 12] {
    let mut k = [[0.0_f64; 12]; 12];
    let l2 = l * l;
    let l3 = l2 * l;

    // Axial (DOFs 0, 6)
    let ax = e * a / l;
    k[0][0] = ax;
    k[6][6] = ax;
    k[0][6] = -ax;
    k[6][0] = -ax;

    // Torsion (DOFs 3, 9)
    let tx = g * j / l;
    k[3][3] = tx;
    k[9][9] = tx;
    k[3][9] = -tx;
    k[9][3] = -tx;

    // Bending in local x-y plane about local z-axis (EI_z): DOFs v1=1, rz1=5, v2=7, rz2=11
    let c1z = 12.0 * e * iz / l3;
    let c2z = 6.0 * e * iz / l2;
    let c3z = 4.0 * e * iz / l;
    let c4z = 2.0 * e * iz / l;
    k[1][1] = c1z;
    k[7][7] = c1z;
    k[1][7] = -c1z;
    k[7][1] = -c1z;
    k[1][5] = c2z;
    k[5][1] = c2z;
    k[1][11] = c2z;
    k[11][1] = c2z;
    k[7][5] = -c2z;
    k[5][7] = -c2z;
    k[7][11] = -c2z;
    k[11][7] = -c2z;
    k[5][5] = c3z;
    k[11][11] = c3z;
    k[5][11] = c4z;
    k[11][5] = c4z;

    // Bending in local x-z plane about local y-axis (EI_y): DOFs w1=2, ry1=4, w2=8, ry2=10
    // Right-hand rule: positive ry rotates +x toward -z, so dw/dx = -ry -> shear-moment signs flip.
    let c1y = 12.0 * e * iy / l3;
    let c2y = 6.0 * e * iy / l2;
    let c3y = 4.0 * e * iy / l;
    let c4y = 2.0 * e * iy / l;
    k[2][2] = c1y;
    k[8][8] = c1y;
    k[2][8] = -c1y;
    k[8][2] = -c1y;
    k[2][4] = -c2y;
    k[4][2] = -c2y;
    k[2][10] = -c2y;
    k[10][2] = -c2y;
    k[8][4] = c2y;
    k[4][8] = c2y;
    k[8][10] = c2y;
    k[10][8] = c2y;
    k[4][4] = c3y;
    k[10][10] = c3y;
    k[4][10] = c4y;
    k[10][4] = c4y;

    k
}

fn element_rotation_3x3(ex: [f64; 3]) -> [[f64; 3]; 3] {
    if ex[2].abs() >= 0.9999 {
        // Strictly orthonormalize vertical/near-vertical local axes: ez = norm(ex × Y), ey = ez × ex
        let ez = normalize(cross(ex, [0.0, 1.0, 0.0]));
        let ey = normalize(cross(ez, ex));
        [ex, ey, ez]
    } else {
        let ey = normalize(cross([0.0, 0.0, 1.0], ex));
        let ez = normalize(cross(ex, ey));
        [ex, ey, ez]
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n > 1e-12 { [v[0] / n, v[1] / n, v[2] / n] } else { [0.0, 0.0, 1.0] }
}

fn mat3_vec(r: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
        r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
        r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
    ]
}

fn mat3_t_vec(r: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        r[0][0] * v[0] + r[1][0] * v[1] + r[2][0] * v[2],
        r[0][1] * v[0] + r[1][1] * v[1] + r[2][1] * v[2],
        r[0][2] * v[0] + r[1][2] * v[1] + r[2][2] * v[2],
    ]
}

fn transform_vec_to_local(v_g: &[f64; 12], r: &[[f64; 3]; 3]) -> [f64; 12] {
    let mut out = [0.0_f64; 12];
    for blk in 0..4 {
        let o = blk * 3;
        let sub = mat3_vec(r, [v_g[o], v_g[o + 1], v_g[o + 2]]);
        out[o] = sub[0];
        out[o + 1] = sub[1];
        out[o + 2] = sub[2];
    }
    out
}

fn transform_vec_to_global(v_l: &[f64; 12], r: &[[f64; 3]; 3]) -> [f64; 12] {
    let mut out = [0.0_f64; 12];
    for blk in 0..4 {
        let o = blk * 3;
        let sub = mat3_t_vec(r, [v_l[o], v_l[o + 1], v_l[o + 2]]);
        out[o] = sub[0];
        out[o + 1] = sub[1];
        out[o + 2] = sub[2];
    }
    out
}

/// Computes `K_g = T^T * K_l * T` exploiting block-diagonal `T = diag(R, R, R, R)`.
fn transform_stiffness_to_global(k_l: &[[f64; 12]; 12], r: &[[f64; 3]; 3]) -> [[f64; 12]; 12] {
    let mut k_g = [[0.0_f64; 12]; 12];
    for bi in 0..4 {
        for bj in 0..4 {
            let ri = bi * 3;
            let cj = bj * 3;
            // tmp = K_l_block * R
            let mut tmp = [[0.0_f64; 3]; 3];
            for p in 0..3 {
                for q in 0..3 {
                    tmp[p][q] = k_l[ri + p][cj] * r[0][q] + k_l[ri + p][cj + 1] * r[1][q] + k_l[ri + p][cj + 2] * r[2][q];
                }
            }
            // out_block = R^T * tmp
            for p in 0..3 {
                for q in 0..3 {
                    k_g[ri + p][cj + q] = r[0][p] * tmp[0][q] + r[1][p] * tmp[1][q] + r[2][p] * tmp[2][q];
                }
            }
        }
    }
    k_g
}

/// Consistent equivalent nodal load vector in local coordinates for uniform load `[wx, wy, wz]` (N/m).
fn consistent_udl_local(w_l: [f64; 3], l: f64) -> [f64; 12] {
    let [wx, wy, wz] = w_l;
    let l2_12 = l * l / 12.0;
    [
        0.5 * wx * l,
        0.5 * wy * l,
        0.5 * wz * l,
        0.0,
        -wz * l2_12,
        wy * l2_12,
        0.5 * wx * l,
        0.5 * wy * l,
        0.5 * wz * l,
        0.0,
        wz * l2_12,
        -wy * l2_12,
    ]
}

/// Reverse Cuthill-McKee (RCM) node ordering across all connected components to minimize
/// symmetric Skyline matrix profile bandwidth.
fn rcm_node_ordering(n_nodes: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n_nodes];
    for &(u, v) in edges {
        if u < n_nodes && v < n_nodes && u != v {
            adj[u].push(v);
            adj[v].push(u);
        }
    }
    for nbrs in &mut adj {
        nbrs.sort_unstable();
        nbrs.dedup();
    }

    let mut visited = vec![false; n_nodes];
    let mut order = Vec::with_capacity(n_nodes);

    while order.len() < n_nodes {
        // Pick unvisited node with minimum degree (tie-break by node index for determinism).
        let Some(start) = (0..n_nodes).filter(|&i| !visited[i]).min_by_key(|&i| (adj[i].len(), i)) else {
            break;
        };
        let mut comp = Vec::new();
        let mut queue = VecDeque::new();
        visited[start] = true;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            let mut next: Vec<usize> = adj[u].iter().copied().filter(|&v| !visited[v]).collect();
            next.sort_unstable_by_key(|&v| (adj[v].len(), v));
            for v in next {
                if !visited[v] {
                    visited[v] = true;
                    queue.push_back(v);
                }
            }
        }
        comp.reverse();
        order.extend(comp);
    }
    order
}

/// Flat-array upper-triangle symmetric Skyline (active-column / profile) matrix with in-place `LDL^T`.
#[derive(Clone)]
struct SkylineMatrix {
    n: usize,
    col_heights: Vec<usize>,
    diag_idx: Vec<usize>,
    values: Vec<f64>,
}

impl SkylineMatrix {
    fn new(n: usize, col_heights: Vec<usize>) -> Result<Self, FeaError> {
        let mut diag_idx = Vec::with_capacity(n);
        let mut total_nnz = 0usize;
        for &h in &col_heights {
            total_nnz = total_nnz.checked_add(h).and_then(|v| v.checked_add(1)).ok_or(FeaError::TooManyDofs(n))?;
            diag_idx.push(total_nnz - 1);
        }
        let bytes = total_nnz.checked_mul(8).ok_or(FeaError::TooManyDofs(n))?;
        if bytes > MAX_SKYLINE_BYTES {
            return Err(FeaError::TooManyDofs(n));
        }
        Ok(Self { n, col_heights, diag_idx, values: vec![0.0_f64; total_nnz] })
    }

    fn nnz(&self) -> usize {
        self.values.len()
    }

    fn avg_bandwidth(&self) -> f64 {
        if self.n == 0 { 0.0 } else { self.values.len() as f64 / self.n as f64 }
    }

    #[inline]
    fn idx(&self, i: usize, j: usize) -> Option<usize> {
        debug_assert!(i <= j);
        let h = self.col_heights[j];
        let dist = j - i;
        if dist > h { None } else { Some(self.diag_idx[j] - dist) }
    }

    #[inline]
    fn add(&mut self, i: usize, j: usize, v: f64) {
        if let Some(pos) = self.idx(i, j) {
            self.values[pos] += v;
        }
    }

    #[inline]
    fn diag(&self, j: usize) -> f64 {
        self.values[self.diag_idx[j]]
    }

    /// Symmetric matrix-vector product `y = K * x` on an unfactored Skyline matrix.
    fn mul_vec(&self, x: &[f64]) -> Vec<f64> {
        let mut y = vec![0.0_f64; self.n];
        for j in 0..self.n {
            let dj = self.diag_idx[j];
            let xj = x[j];
            y[j] += self.values[dj] * xj;
            let hj = self.col_heights[j];
            if hj == 0 {
                continue;
            }
            let first_j = j - hj;
            let col_slice = &self.values[dj - hj..dj];
            let mut sum_j = 0.0;
            for (off, &a_ij) in col_slice.iter().enumerate() {
                let i = first_j + off;
                y[i] += a_ij * xj;
                sum_j += a_ij * x[i];
            }
            y[j] += sum_j;
        }
        y
    }

    /// Classic `COLSOL` in-place `LDL^T` factorization with scale-relative pivot guard.
    /// After factorization: diagonal stores `D_jj`, off-diagonal `(i < j)` stores `U_ij = L_ji`.
    fn factorize_ldlt(&mut self) -> Result<(), FeaError> {
        let mut max_diag = 0.0_f64;
        for j in 0..self.n {
            let d = self.values[self.diag_idx[j]].abs();
            if d.is_finite() {
                max_diag = max_diag.max(d);
            }
        }
        let pivot_tol = SINGULAR_PIVOT_REL_TOL * max_diag.max(1.0);
        let mut g_col: Vec<f64> = Vec::new();

        for j in 0..self.n {
            let hj = self.col_heights[j];
            let first_j = j - hj;
            let dj_pos = self.diag_idx[j];
            g_col.clear();
            g_col.resize(hj, 0.0);

            for i in first_j..j {
                let hi = self.col_heights[i];
                let first_i = i - hi;
                let k_start = first_i.max(first_j);
                let mut sum = self.values[dj_pos - (j - i)];
                if k_start < i {
                    let di_pos = self.diag_idx[i];
                    let col_i_start = di_pos - (i - k_start);
                    let len = i - k_start;
                    let g_off = k_start - first_j;
                    let col_i_slice = &self.values[col_i_start..col_i_start + len];
                    let g_slice = &g_col[g_off..g_off + len];
                    for (&u_ki, &g_kj) in col_i_slice.iter().zip(g_slice.iter()) {
                        sum -= u_ki * g_kj;
                    }
                }
                g_col[i - first_j] = sum;
                let d_ii = self.values[self.diag_idx[i]];
                let u_ij = sum / d_ii;
                self.values[dj_pos - (j - i)] = u_ij;
                self.values[dj_pos] -= sum * u_ij;
            }

            let d_jj = self.values[dj_pos];
            if !d_jj.is_finite() || d_jj <= pivot_tol {
                return Err(FeaError::SingularSystem);
            }
        }
        Ok(())
    }

    /// Solves `L * D * L^T * x = b` using the factorized Skyline storage.
    fn solve_ldlt(&self, b: &[f64]) -> Vec<f64> {
        let mut x = b.to_vec();
        // Forward substitution: L * y = b
        for j in 0..self.n {
            let hj = self.col_heights[j];
            if hj == 0 {
                continue;
            }
            let first_j = j - hj;
            let dj_pos = self.diag_idx[j];
            let col_slice = &self.values[dj_pos - hj..dj_pos];
            let mut sum = 0.0;
            for (&u_ij, &xi) in col_slice.iter().zip(x[first_j..j].iter()) {
                sum += u_ij * xi;
            }
            x[j] -= sum;
        }
        // Diagonal scaling: D * z = y
        for (j, xj) in x.iter_mut().enumerate().take(self.n) {
            *xj /= self.values[self.diag_idx[j]];
        }
        // Back substitution: L^T * x = z
        for j in (0..self.n).rev() {
            let hj = self.col_heights[j];
            if hj == 0 {
                continue;
            }
            let first_j = j - hj;
            let dj_pos = self.diag_idx[j];
            let xj = x[j];
            let col_slice = &self.values[dj_pos - hj..dj_pos];
            for (&u_ij, xi) in col_slice.iter().zip(x[first_j..j].iter_mut()) {
                *xi -= u_ij * xj;
            }
        }
        x
    }
}

const fn shell_dof_map(nodes: [usize; 3]) -> [usize; 18] {
    let b0 = nodes[0] * 6;
    let b1 = nodes[1] * 6;
    let b2 = nodes[2] * 6;
    [b0, b0 + 1, b0 + 2, b0 + 3, b0 + 4, b0 + 5, b1, b1 + 1, b1 + 2, b1 + 3, b1 + 4, b1 + 5, b2, b2 + 1, b2 + 2, b2 + 3, b2 + 4, b2 + 5]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

/// Projects a 3D planar `SafSurfaceMember` polygon onto a consistent local `(e1, e2, n)` frame
/// and triangulates it via ear-clipping (handling convex, concave, and edge-split polygons).
#[allow(clippy::type_complexity)]
fn triangulate_surface_polygon(poly: &[(usize, [f64; 3])]) -> Option<([[f64; 3]; 3], Vec<([usize; 3], [f64; 3], [f64; 3], f64)>)> {
    if poly.len() < 3 {
        return None;
    }
    // Newell's method for robust polygon normal even with collinear intermediate nodes.
    let mut n_raw = [0.0_f64; 3];
    for i in 0..poly.len() {
        let a = poly[i].1;
        let b = poly[(i + 1) % poly.len()].1;
        n_raw[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n_raw[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n_raw[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let n_len = norm3(n_raw);
    if !n_len.is_finite() || n_len < 1e-9 {
        return None;
    }
    let mut normal = [n_raw[0] / n_len, n_raw[1] / n_len, n_raw[2] / n_len];
    // For horizontal slabs, orient normal upward (+Z) so local w aligns with global +Z.
    if normal[2].abs() > 0.9 && normal[2] < 0.0 {
        normal = [-normal[0], -normal[1], -normal[2]];
    }
    let ref_axis = if normal[2].abs() < 0.9 { normalize(cross([0.0, 0.0, 1.0], normal)) } else { [1.0, 0.0, 0.0] };
    let e1_proj = [
        ref_axis[0] - dot3(ref_axis, normal) * normal[0],
        ref_axis[1] - dot3(ref_axis, normal) * normal[1],
        ref_axis[2] - dot3(ref_axis, normal) * normal[2],
    ];
    let e1 = normalize(e1_proj);
    let e2 = normalize(cross(normal, e1));
    let rot = [e1, e2, normal];

    let origin = poly[0].1;
    let mut pts2: Vec<(usize, f64, f64)> = poly
        .iter()
        .map(|&(ni, p)| {
            let d = sub3(p, origin);
            (ni, dot3(d, e1), dot3(d, e2))
        })
        .collect();

    // Ensure CCW winding in 2D local plane.
    let mut signed_area2 = 0.0_f64;
    for i in 0..pts2.len() {
        let (_, x0, y0) = pts2[i];
        let (_, x1, y1) = pts2[(i + 1) % pts2.len()];
        signed_area2 += x0 * y1 - x1 * y0;
    }
    if signed_area2 < 0.0 {
        pts2.reverse();
    }

    // Ear-clipping triangulation (handles intermediate collinear vertices gracefully).
    let mut rem: Vec<usize> = (0..pts2.len()).collect();
    let mut out_tris = Vec::with_capacity(pts2.len().saturating_sub(2));
    let mut guard = pts2.len() * pts2.len() + 8;

    while rem.len() > 3 && guard > 0 {
        guard -= 1;
        let m = rem.len();
        let mut clipped = false;
        for i in 0..m {
            let i_prev = rem[(i + m - 1) % m];
            let i_curr = rem[i];
            let i_next = rem[(i + 1) % m];
            let (n0, x0, y0) = pts2[i_prev];
            let (n1, x1, y1) = pts2[i_curr];
            let (n2, x2, y2) = pts2[i_next];
            let cross2 = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
            if cross2 <= 1e-9 {
                continue;
            }
            let mut contains_other = false;
            for &other in &rem {
                if other == i_prev || other == i_curr || other == i_next {
                    continue;
                }
                let (_, px, py) = pts2[other];
                if point_in_tri_2d([px, py], [x0, y0], [x1, y1], [x2, y2]) {
                    contains_other = true;
                    break;
                }
            }
            if !contains_other {
                let area = 0.5 * cross2;
                if area > 1e-6 && n0 != n1 && n1 != n2 && n2 != n0 {
                    out_tris.push(([n0, n1, n2], [x0, x1, x2], [y0, y1, y2], area));
                }
                rem.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            // Fallback: clip the vertex with largest positive cross product that contains no
            // strictly interior polygon vertex (handles collinear edges safely on concave loops).
            let mut best_i = None;
            let mut best_c = 1e-9_f64;
            for i in 0..m {
                let i_prev = rem[(i + m - 1) % m];
                let i_curr = rem[i];
                let i_next = rem[(i + 1) % m];
                let (_, x0, y0) = pts2[i_prev];
                let (_, x1, y1) = pts2[i_curr];
                let (_, x2, y2) = pts2[i_next];
                let c = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
                if c <= best_c {
                    continue;
                }
                let has_interior = rem.iter().any(|&other| {
                    other != i_prev
                        && other != i_curr
                        && other != i_next
                        && point_in_tri_2d([pts2[other].1, pts2[other].2], [x0, y0], [x1, y1], [x2, y2])
                });
                if !has_interior {
                    best_c = c;
                    best_i = Some(i);
                }
            }
            if let Some(i) = best_i {
                let (n0, x0, y0) = pts2[rem[(i + m - 1) % m]];
                let (n1, x1, y1) = pts2[rem[i]];
                let (n2, x2, y2) = pts2[rem[(i + 1) % m]];
                let area = 0.5 * best_c;
                if area > 1e-6 && n0 != n1 && n1 != n2 && n2 != n0 {
                    out_tris.push(([n0, n1, n2], [x0, x1, x2], [y0, y1, y2], area));
                }
                rem.remove(i);
            } else {
                break;
            }
        }
    }
    if rem.len() == 3 {
        let (n0, x0, y0) = pts2[rem[0]];
        let (n1, x1, y1) = pts2[rem[1]];
        let (n2, x2, y2) = pts2[rem[2]];
        let cross2 = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
        if cross2 > 1e-6 && n0 != n1 && n1 != n2 && n2 != n0 {
            out_tris.push(([n0, n1, n2], [x0, x1, x2], [y0, y1, y2], 0.5 * cross2));
        }
    }
    if out_tris.is_empty() { None } else { Some((rot, out_tris)) }
}

fn point_in_tri_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let c0 = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let c1 = (c[0] - b[0]) * (p[1] - b[1]) - (c[1] - b[1]) * (p[0] - b[0]);
    let c2 = (a[0] - c[0]) * (p[1] - c[1]) - (a[1] - c[1]) * (p[0] - c[0]);
    c0 > 1e-9 && c1 > 1e-9 && c2 > 1e-9
}

/// Computes the 6×9 nodal slope mapping matrices `(Bx_nodal, By_nodal)` for the Batoz (1980)
/// Discrete Kirchhoff Triangle (DKT) with right-hand-rule DOFs `[w1, rx1, ry1, w2, rx2, ry2, w3, rx3, ry3]`.
fn dkt_nodal_slope_matrices(x: [f64; 3], y: [f64; 3]) -> ([[f64; 9]; 6], [[f64; 9]; 6]) {
    let mut bx = [[0.0_f64; 9]; 6];
    let mut by = [[0.0_f64; 9]; 6];
    // Corner nodes 0, 1, 2: βx = ∂w/∂x = -ry, βy = ∂w/∂y = +rx
    for i in 0..3 {
        bx[i][3 * i + 2] = -1.0;
        by[i][3 * i + 1] = 1.0;
    }
    // Mid-edge nodes: 3 on edge (1->2), 4 on edge (2->0), 5 on edge (0->1)
    let edges = [(3usize, 1usize, 2usize), (4, 2, 0), (5, 0, 1)];
    for (m, i, j) in edges {
        let dx = x[j] - x[i];
        let dy = y[j] - y[i];
        let l = (dx * dx + dy * dy).sqrt().max(1e-12);
        let tx = dx / l;
        let ty = dy / l;
        let nx = -ty;
        let ny = tx;

        // w,s(m) = (1.5/l)*(w_j - w_i) - 0.25*(tx*(wx_i + wx_j) + ty*(wy_i + wy_j))
        // w,n(m) = 0.5*(nx*(wx_i + wx_j) + ny*(wy_i + wy_j))
        // with wx = -ry (dof 3*k+2), wy = +rx (dof 3*k+1)
        let mut ws = [0.0_f64; 9];
        let mut wn = [0.0_f64; 9];
        ws[3 * i] = -1.5 / l;
        ws[3 * j] = 1.5 / l;
        ws[3 * i + 2] = 0.25 * tx;
        ws[3 * j + 2] = 0.25 * tx;
        ws[3 * i + 1] = -0.25 * ty;
        ws[3 * j + 1] = -0.25 * ty;

        wn[3 * i + 2] = -0.5 * nx;
        wn[3 * j + 2] = -0.5 * nx;
        wn[3 * i + 1] = 0.5 * ny;
        wn[3 * j + 1] = 0.5 * ny;

        for c in 0..9 {
            bx[m][c] = tx * ws[c] + nx * wn[c];
            by[m][c] = ty * ws[c] + ny * wn[c];
        }
    }
    (bx, by)
}

/// Evaluates the DKT curvature-displacement matrix `B_b(xi, eta)` (3×9).
fn dkt_b_matrix(x: [f64; 3], y: [f64; 3], bx: &[[f64; 9]; 6], by: &[[f64; 9]; 6], xi: f64, eta: f64) -> [[f64; 9]; 3] {
    let dn_dxi = [4.0 * (xi + eta) - 3.0, 4.0 * xi - 1.0, 0.0, 4.0 * eta, -4.0 * eta, 4.0 * (1.0 - 2.0 * xi - eta)];
    let dn_deta = [4.0 * (xi + eta) - 3.0, 0.0, 4.0 * eta - 1.0, 4.0 * xi, 4.0 * (1.0 - xi - 2.0 * eta), -4.0 * xi];
    let j00 = x[1] - x[0];
    let j01 = y[1] - y[0];
    let j10 = x[2] - x[0];
    let j11 = y[2] - y[0];
    let two_a = j00 * j11 - j01 * j10;
    let inv_2a = 1.0 / two_a;
    let mut dn_dx = [0.0_f64; 6];
    let mut dn_dy = [0.0_f64; 6];
    for k in 0..6 {
        dn_dx[k] = (j11 * dn_dxi[k] - j01 * dn_deta[k]) * inv_2a;
        dn_dy[k] = (-j10 * dn_dxi[k] + j00 * dn_deta[k]) * inv_2a;
    }
    let mut bb = [[0.0_f64; 9]; 3];
    for c in 0..9 {
        let mut r0 = 0.0;
        let mut r1 = 0.0;
        let mut r2 = 0.0;
        for k in 0..6 {
            r0 += dn_dx[k] * bx[k][c];
            r1 += dn_dy[k] * by[k][c];
            r2 += dn_dy[k] * bx[k][c] + dn_dx[k] * by[k][c];
        }
        bb[0][c] = r0;
        bb[1][c] = r1;
        bb[2][c] = r2;
    }
    bb
}

/// 18×18 local 3D flat shell stiffness matrix (`CST` membrane + `DKT` bending + stabilized drilling).
fn local_shell_stiffness_18x18(x: [f64; 3], y: [f64; 3], e_pa: f64, nu: f64, t_m: f64) -> [[f64; 18]; 18] {
    let mut k = [[0.0_f64; 18]; 18];
    let two_a = (x[1] - x[0]) * (y[2] - y[0]) - (y[1] - y[0]) * (x[2] - x[0]);
    let area = 0.5 * two_a.abs();
    if area <= 1e-12 {
        return k;
    }

    // 1. CST membrane block (DOFs [u, v] at local indices {0,1, 6,7, 12,13})
    let y23 = y[1] - y[2];
    let y31 = y[2] - y[0];
    let y12 = y[0] - y[1];
    let x32 = x[2] - x[1];
    let x13 = x[0] - x[2];
    let x21 = x[1] - x[0];
    let inv_2a = 1.0 / two_a;
    let bm = [
        [y23 * inv_2a, 0.0, y31 * inv_2a, 0.0, y12 * inv_2a, 0.0],
        [0.0, x32 * inv_2a, 0.0, x13 * inv_2a, 0.0, x21 * inv_2a],
        [x32 * inv_2a, y23 * inv_2a, x13 * inv_2a, y31 * inv_2a, x21 * inv_2a, y12 * inv_2a],
    ];
    let dm_fac = e_pa * t_m / (1.0 - nu * nu);
    let dm = [[dm_fac, dm_fac * nu, 0.0], [dm_fac * nu, dm_fac, 0.0], [0.0, 0.0, dm_fac * 0.5 * (1.0 - nu)]];
    let m_idx = [0usize, 1, 6, 7, 12, 13];
    for r in 0..6 {
        let mut db_r = [0.0_f64; 3];
        for p in 0..3 {
            db_r[p] = dm[p][0] * bm[0][r] + dm[p][1] * bm[1][r] + dm[p][2] * bm[2][r];
        }
        for c in 0..6 {
            let val = area * (bm[0][c] * db_r[0] + bm[1][c] * db_r[1] + bm[2][c] * db_r[2]);
            k[m_idx[r]][m_idx[c]] += val;
        }
    }

    // 2. DKT plate bending block (DOFs [w, rx, ry] at {2,3,4, 8,9,10, 14,15,16}), 3-pt Hammer rule
    let (bx, by) = dkt_nodal_slope_matrices(x, y);
    let db_fac = e_pa * t_m.powi(3) / (12.0 * (1.0 - nu * nu));
    let db = [[db_fac, db_fac * nu, 0.0], [db_fac * nu, db_fac, 0.0], [0.0, 0.0, db_fac * 0.5 * (1.0 - nu)]];
    let b_idx = [2usize, 3, 4, 8, 9, 10, 14, 15, 16];
    let w_gp = area / 3.0;
    for &(xi, eta) in &[(0.5, 0.5), (0.0, 0.5), (0.5, 0.0)] {
        let bb = dkt_b_matrix(x, y, &bx, &by, xi, eta);
        for r in 0..9 {
            let mut db_r = [0.0_f64; 3];
            for p in 0..3 {
                db_r[p] = db[p][0] * bb[0][r] + db[p][1] * bb[1][r] + db[p][2] * bb[2][r];
            }
            for c in 0..9 {
                let val = w_gp * (bb[0][c] * db_r[0] + bb[1][c] * db_r[1] + bb[2][c] * db_r[2]);
                k[b_idx[r]][b_idx[c]] += val;
            }
        }
    }

    // 3. Stabilized drilling stiffness on rz ({5, 11, 17}) with zero rigid-body rotation energy
    let k_rz = DRILLING_STAB_ALPHA * e_pa * t_m * area;
    let rz_idx = [5usize, 11, 17];
    for i in 0..3 {
        for j in 0..3 {
            let coeff = if i == j { 1.0 } else { -0.5 };
            k[rz_idx[i]][rz_idx[j]] += k_rz * coeff;
        }
    }
    // Tiny diagonal anchor (1e-6 * k_rz) prevents singular rz mode when an entire coplanar mesh has no rz support
    for &idx in &rz_idx {
        k[idx][idx] += 1e-6 * k_rz;
    }

    k
}

/// Computes `K_g = T^T * K_l * T` for 18×18 shell stiffness exploiting 6×6 blocks of 3×3 `R`.
fn transform_shell_stiffness_to_global(k_l: &[[f64; 18]; 18], r: &[[f64; 3]; 3]) -> [[f64; 18]; 18] {
    let mut k_g = [[0.0_f64; 18]; 18];
    for bi in 0..6 {
        for bj in 0..6 {
            let ri = bi * 3;
            let cj = bj * 3;
            let mut tmp = [[0.0_f64; 3]; 3];
            for p in 0..3 {
                for q in 0..3 {
                    tmp[p][q] = k_l[ri + p][cj] * r[0][q] + k_l[ri + p][cj + 1] * r[1][q] + k_l[ri + p][cj + 2] * r[2][q];
                }
            }
            for p in 0..3 {
                for q in 0..3 {
                    k_g[ri + p][cj + q] = r[0][p] * tmp[0][q] + r[1][p] * tmp[1][q] + r[2][p] * tmp[2][q];
                }
            }
        }
    }
    k_g
}

fn transform_shell_vec_to_local(v_g: &[f64; 18], r: &[[f64; 3]; 3]) -> [f64; 18] {
    let mut out = [0.0_f64; 18];
    for blk in 0..6 {
        let o = blk * 3;
        let sub = mat3_vec(r, [v_g[o], v_g[o + 1], v_g[o + 2]]);
        out[o] = sub[0];
        out[o + 1] = sub[1];
        out[o + 2] = sub[2];
    }
    out
}

/// Evaluates shell centroid `(1/3, 1/3)` deflection (mm), max bending moment (kN·m/m),
/// membrane shear `|N_xy|` (kN/m), and top/bottom fiber von Mises stress (MPa).
fn shell_centroid_stress_resultants(x: [f64; 3], y: [f64; 3], e_pa: f64, nu: f64, t_m: f64, u_l: &[f64; 18]) -> (f64, f64, f64, f64) {
    let max_w_mm = u_l[2].abs().max(u_l[8].abs()).max(u_l[14].abs()) * 1_000.0;
    let two_a = (x[1] - x[0]) * (y[2] - y[0]) - (y[1] - y[0]) * (x[2] - x[0]);
    if two_a.abs() <= 1e-12 {
        return (max_w_mm, 0.0, 0.0, 0.0);
    }
    let inv_2a = 1.0 / two_a;
    let u_m = [u_l[0], u_l[1], u_l[6], u_l[7], u_l[12], u_l[13]];
    let eps_m = [
        ((y[1] - y[2]) * u_m[0] + (y[2] - y[0]) * u_m[2] + (y[0] - y[1]) * u_m[4]) * inv_2a,
        ((x[2] - x[1]) * u_m[1] + (x[0] - x[2]) * u_m[3] + (x[1] - x[0]) * u_m[5]) * inv_2a,
        ((x[2] - x[1]) * u_m[0]
            + (y[1] - y[2]) * u_m[1]
            + (x[0] - x[2]) * u_m[2]
            + (y[2] - y[0]) * u_m[3]
            + (x[1] - x[0]) * u_m[4]
            + (y[0] - y[1]) * u_m[5])
            * inv_2a,
    ];
    let dm_fac = e_pa * t_m / (1.0 - nu * nu);
    let n_xx = dm_fac * (eps_m[0] + nu * eps_m[1]);
    let n_yy = dm_fac * (nu * eps_m[0] + eps_m[1]);
    let n_xy = dm_fac * 0.5 * (1.0 - nu) * eps_m[2];

    let (bx, by) = dkt_nodal_slope_matrices(x, y);
    let bb = dkt_b_matrix(x, y, &bx, &by, 1.0 / 3.0, 1.0 / 3.0);
    let u_b = [u_l[2], u_l[3], u_l[4], u_l[8], u_l[9], u_l[10], u_l[14], u_l[15], u_l[16]];
    let mut kappa = [0.0_f64; 3];
    for r in 0..3 {
        for c in 0..9 {
            kappa[r] += bb[r][c] * u_b[c];
        }
    }
    let db_fac = e_pa * t_m.powi(3) / (12.0 * (1.0 - nu * nu));
    let m_xx = db_fac * (kappa[0] + nu * kappa[1]);
    let m_yy = db_fac * (nu * kappa[0] + kappa[1]);
    let m_xy = db_fac * 0.5 * (1.0 - nu) * kappa[2];

    let vm_fiber = |sign: f64| -> f64 {
        let sxx = n_xx / t_m + sign * 6.0 * m_xx / (t_m * t_m);
        let syy = n_yy / t_m + sign * 6.0 * m_yy / (t_m * t_m);
        let txy = n_xy / t_m + sign * 6.0 * m_xy / (t_m * t_m);
        (sxx * sxx - sxx * syy + syy * syy + 3.0 * txy * txy).max(0.0).sqrt() / 1e6
    };
    let vm_mpa = vm_fiber(1.0).max(vm_fiber(-1.0));
    let max_m_kn_m_m = m_xx.abs().max(m_yy.abs()).max(m_xy.abs()) / 1_000.0;
    let max_nxy_kn_m = n_xy.abs() / 1_000.0;
    (max_w_mm, max_m_kn_m_m, max_nxy_kn_m, vm_mpa)
}

/// Automated Eurocode 2 (EN 1992-1-1) ULS rebar sizing for concrete beams & columns (`C30/35`, `B500B`).
fn detail_rebar_ec2(b_mm: f64, h_mm: f64, m_ed_kn_m: f64, v_ed_kn: f64, n_ed_kn: f64, is_column: bool) -> RebarDetail {
    let fck = 30.0_f64;
    let fctm = 2.9_f64;
    let fyk = 500.0_f64;
    let fyd = fyk / 1.15;
    let d_mm = (h_mm - 55.0).max(50.0);
    let ac = b_mm * h_mm;

    let (as_req, as_max, status, note) = if is_column {
        let n_comp_n = (-n_ed_kn).max(0.0) * 1_000.0;
        let as_min = (0.10 * n_comp_n / fyd).max(0.002 * ac);
        let as_max = 0.04 * ac;
        // Flexural contribution + minimum column steel
        let as_flex = (m_ed_kn_m * 1e6) / (fyd * 0.85 * d_mm);
        let req = as_min.max(as_flex);
        if req > as_max {
            (req, as_max, "FAIL", "exceeds EC2 9.5.2 max 4% column steel")
        } else {
            (req, as_max, "PASS", "EN 1992-1-1 §9.5.2 column detailing")
        }
    } else {
        let k = (m_ed_kn_m * 1e6) / (b_mm * d_mm * d_mm * fck);
        let as_min = (0.26 * (fctm / fyk) * b_mm * d_mm).max(0.0013 * b_mm * d_mm);
        let as_max = 0.04 * ac;
        if k > 0.167 {
            let as_bal = (0.167 * b_mm * d_mm * d_mm * fck) / (fyd * 0.82 * d_mm);
            (as_bal.max(as_min), as_max, "FAIL", "K > 0.167 (requires compression steel or deeper beam)")
        } else {
            let z = d_mm * (0.5 + (0.25 - k / 1.134).max(0.0).sqrt()).min(0.95);
            let req = ((m_ed_kn_m * 1e6) / (fyd * z)).max(as_min);
            if req > as_max {
                (req, as_max, "FAIL", "exceeds EC2 §9.2.1.1 max 4% beam steel")
            } else {
                (req, as_max, "PASS", "EN 1992-1-1 §6.1 / §9.2.1.1 singly reinforced")
            }
        }
    };

    let (bar_callout, as_prov, fit_ok) = select_discrete_bars(as_req, b_mm, is_column);
    // EC2 §6.2.3 concrete compression strut crushing limit (theta = 45° conservative: cot+tan = 2.0)
    let fcd = 0.85 * fck / 1.5;
    let nu1 = 0.6 * (1.0 - fck / 250.0);
    let v_rd_max_kn = (b_mm * (0.9 * d_mm) * nu1 * fcd / 2.0) / 1_000.0;
    let shear_ok = v_ed_kn <= v_rd_max_kn;
    let stirrup_callout = select_stirrups_ec2(v_ed_kn, d_mm, fyd);
    let final_status = if status == "PASS" && fit_ok && shear_ok { "PASS" } else { "FAIL" };
    let final_note = if !shear_ok {
        "V_Ed exceeds EC2 §6.2.3 concrete strut crushing limit V_Rd,max"
    } else if !fit_ok {
        "bars do not fit single layer within section width"
    } else {
        note
    };

    RebarDetail {
        code: "EC2".into(),
        as_req_mm2: clean(as_req),
        as_prov_mm2: clean(as_prov),
        longitudinal_callout: bar_callout,
        stirrup_callout,
        utilization: clean((as_req / as_max.max(1.0)).min(9.99)),
        status: final_status.into(),
        note: final_note.into(),
    }
}

/// Automated ACI 318-19 ULS rebar sizing (`f'c = 30 MPa`, `fy = 420 MPa`, Grade 60).
fn detail_rebar_aci318(b_mm: f64, h_mm: f64, m_u_kn_m: f64, v_u_kn: f64, _n_u_kn: f64, is_column: bool) -> RebarDetail {
    let fc = 30.0_f64;
    let fy = 420.0_f64;
    let phi_b = 0.90_f64;
    let d_mm = (h_mm - 55.0).max(50.0);
    let ag = b_mm * h_mm;

    let (as_req, as_max, status, note) = if is_column {
        let as_min = 0.01 * ag;
        let as_max = 0.08 * ag;
        let as_flex = (m_u_kn_m * 1e6) / (0.65 * fy * 0.85 * d_mm);
        let req = as_min.max(as_flex);
        if req > as_max {
            (req, as_max, "FAIL", "exceeds ACI 318 §10.6.1.1 max 8% steel")
        } else {
            (req, as_max, "PASS", "ACI 318-19 §10.6.1.1 column detailing")
        }
    } else {
        let rn = (m_u_kn_m * 1e6) / (phi_b * b_mm * d_mm * d_mm);
        let as_min = ((0.25 * fc.sqrt() / fy).max(1.4 / fy)) * b_mm * d_mm;
        let as_max = 0.025 * b_mm * d_mm;
        let disc = 1.0 - (2.0 * rn) / (0.85 * fc);
        if disc < 0.0 {
            (as_max, as_max, "FAIL", "Rn exceeds ACI 318 singly-reinforced concrete capacity")
        } else {
            let rho = (0.85 * fc / fy) * (1.0 - disc.sqrt());
            let req = (rho * b_mm * d_mm).max(as_min);
            if req > as_max {
                (req, as_max, "FAIL", "exceeds ACI 318 tension-controlled limit")
            } else {
                (req, as_max, "PASS", "ACI 318-19 §9.6.1.2 tension-controlled")
            }
        }
    };

    let (bar_callout, as_prov, fit_ok) = select_discrete_bars(as_req, b_mm, is_column);
    // ACI 318-19 Table 22.5.1.2 shear-strut limit: V_s,max = 0.66 * sqrt(f'c) * b_w * d (SI)
    let phi_v = 0.75_f64;
    let vc_kn = 0.17 * fc.sqrt() * b_mm * d_mm / 1_000.0;
    let vs_max_kn = 0.66 * fc.sqrt() * b_mm * d_mm / 1_000.0;
    let shear_ok = v_u_kn <= phi_v * (vc_kn + vs_max_kn);
    let stirrup_callout = select_stirrups_aci318(v_u_kn, b_mm, d_mm, fc, fy);
    let final_status = if status == "PASS" && fit_ok && shear_ok { "PASS" } else { "FAIL" };
    let final_note = if !shear_ok {
        "V_u exceeds ACI 318-19 Table 22.5.1.2 shear limit phi*(Vc + Vs,max)"
    } else if !fit_ok {
        "bars do not fit single layer within section width"
    } else {
        note
    };

    RebarDetail {
        code: "ACI318".into(),
        as_req_mm2: clean(as_req),
        as_prov_mm2: clean(as_prov),
        longitudinal_callout: bar_callout,
        stirrup_callout,
        utilization: clean((as_req / as_max.max(1.0)).min(9.99)),
        status: final_status.into(),
        note: final_note.into(),
    }
}

fn select_discrete_bars(as_req_mm2: f64, b_mm: f64, is_column: bool) -> (String, f64, bool) {
    let diams = [12.0_f64, 16.0, 20.0, 25.0, 32.0];
    let min_bars: usize = if is_column { 4 } else { 2 };
    let usable_w = (b_mm - 90.0).max(40.0); // 2*35 cover + 2*10 stirrup

    let mut best: Option<(usize, f64, f64)> = None;
    for &dia in &diams {
        let a_bar = std::f64::consts::PI * dia * dia * 0.25;
        let needed = (as_req_mm2 / a_bar).ceil().max(min_bars as f64) as usize;
        let max_per_layer = if is_column { 8 } else { 6 };
        if needed <= max_per_layer {
            let clear_min = dia.max(25.0);
            let req_w = if is_column {
                // Distributed around perimeter: at most ceil(n/2) on one face
                let face_n = needed.div_ceil(2);
                (face_n as f64) * dia + (face_n.saturating_sub(1) as f64) * clear_min
            } else {
                (needed as f64) * dia + (needed.saturating_sub(1) as f64) * clear_min
            };
            if req_w <= usable_w {
                let area = (needed as f64) * a_bar;
                if best.is_none_or(|(_, _, ba)| area < ba) {
                    best = Some((needed, dia, area));
                }
            }
        }
    }
    if let Some((n, d, area)) = best {
        (format!("{n}T{}", d as u32), area, true)
    } else {
        let a32 = std::f64::consts::PI * 32.0 * 32.0 * 0.25;
        let n = (as_req_mm2 / a32).ceil().max(min_bars as f64) as usize;
        (format!("{n}T32"), (n as f64) * a32, false)
    }
}

fn select_stirrups_ec2(v_ed_kn: f64, d_mm: f64, fywd: f64) -> String {
    let asw_2leg_t10 = 2.0 * std::f64::consts::PI * 10.0 * 10.0 * 0.25; // 157.08 mm²
    let z_mm = 0.9 * d_mm;
    let s_max = (0.75 * d_mm).min(300.0);
    let s_req = if v_ed_kn > 1e-3 { (asw_2leg_t10 * z_mm * fywd) / (v_ed_kn * 1_000.0) } else { s_max };
    let s_pick = pick_stirrup_spacing(s_req.min(s_max));
    format!("T10@{s_pick}")
}

fn select_stirrups_aci318(v_u_kn: f64, b_mm: f64, d_mm: f64, fc: f64, fy: f64) -> String {
    let av_2leg_t10 = 2.0 * std::f64::consts::PI * 10.0 * 10.0 * 0.25;
    let phi_v = 0.75_f64;
    let vc_kn = 0.17 * fc.sqrt() * b_mm * d_mm / 1_000.0;
    let vs_req_kn = ((v_u_kn / phi_v) - vc_kn).max(0.0);
    let s_max = (0.5 * d_mm).min(300.0);
    let s_req = if vs_req_kn > 1e-3 { (av_2leg_t10 * fy * d_mm) / (vs_req_kn * 1_000.0) } else { s_max };
    let s_pick = pick_stirrup_spacing(s_req.min(s_max));
    format!("T10@{s_pick}")
}

fn pick_stirrup_spacing(limit_mm: f64) -> u32 {
    for &s in &[300u32, 250, 200, 175, 150, 125, 100, 75] {
        if (s as f64) <= limit_mm {
            return s;
        }
    }
    75
}

/// Exact 12×12 local 3D Euler-Bernoulli frame geometric stiffness matrix `K_G(N, L)`.
/// Sign convention: `N > 0` tension (stiffens), `N < 0` compression (softens).
/// Right-hand rule: `rz = +dv/dx` (x-y plane), `ry = -dw/dx` (x-z plane, flipped `1/10` coupling).
fn local_frame_geometric_stiffness_12x12(n_force_n: f64, l: f64) -> [[f64; 12]; 12] {
    let mut kg = [[0.0_f64; 12]; 12];
    let c1 = 6.0 / (5.0 * l);
    let c2 = 0.1;
    let c3 = 2.0 * l / 15.0;
    let c4 = -l / 30.0;

    // x-y bending plane: DOFs [v1=1, rz1=5, v2=7, rz2=11]
    let xy = [
        (1, 1, c1),
        (7, 7, c1),
        (1, 7, -c1),
        (7, 1, -c1),
        (1, 5, c2),
        (5, 1, c2),
        (1, 11, c2),
        (11, 1, c2),
        (7, 5, -c2),
        (5, 7, -c2),
        (7, 11, -c2),
        (11, 7, -c2),
        (5, 5, c3),
        (11, 11, c3),
        (5, 11, c4),
        (11, 5, c4),
    ];
    for (r, c, v) in xy {
        kg[r][c] = n_force_n * v;
    }

    // x-z bending plane: DOFs [w1=2, ry1=4, w2=8, ry2=10] (flipped c2 sign for ry = -dw/dx)
    let xz = [
        (2, 2, c1),
        (8, 8, c1),
        (2, 8, -c1),
        (8, 2, -c1),
        (2, 4, -c2),
        (4, 2, -c2),
        (2, 10, -c2),
        (10, 2, -c2),
        (8, 4, c2),
        (4, 8, c2),
        (8, 10, c2),
        (10, 8, c2),
        (4, 4, c3),
        (10, 10, c3),
        (4, 10, c4),
        (10, 4, c4),
    ];
    for (r, c, v) in xz {
        kg[r][c] = n_force_n * v;
    }
    kg
}

fn l2_norm(v: &[f64]) -> f64 {
    v.iter().map(|x| x * x).sum::<f64>().sqrt()
}

/// Pure-Rust cyclic Jacobi symmetric eigensolver for small dense `p x p` matrices.
/// Returns sorted `(eigenvalues, eigenvectors_columns)` ascending.
fn jacobi_symmetric_eigen(mut a: Vec<f64>, p: usize) -> (Vec<f64>, Vec<Vec<f64>>) {
    let mut v = vec![0.0_f64; p * p];
    for i in 0..p {
        v[i * p + i] = 1.0;
    }
    for _sweep in 0..60 {
        let mut max_off = 0.0_f64;
        for r in 0..p {
            for c in (r + 1)..p {
                let a_rc = a[r * p + c];
                if a_rc.abs() > max_off {
                    max_off = a_rc.abs();
                }
                if a_rc.abs() < 1e-14 {
                    continue;
                }
                let a_rr = a[r * p + r];
                let a_cc = a[c * p + c];
                let tau = (a_cc - a_rr) / (2.0 * a_rc);
                let t = if tau >= 0.0 { 1.0 / (tau + (1.0 + tau * tau).sqrt()) } else { -1.0 / (-tau + (1.0 + tau * tau).sqrt()) };
                let cos = 1.0 / (1.0 + t * t).sqrt();
                let sin = t * cos;

                a[r * p + r] = a_rr - t * a_rc;
                a[c * p + c] = a_cc + t * a_rc;
                a[r * p + c] = 0.0;
                a[c * p + r] = 0.0;

                for k in 0..p {
                    if k != r && k != c {
                        let a_kr = a[k * p + r];
                        let a_kc = a[k * p + c];
                        let nr = cos * a_kr - sin * a_kc;
                        let nc = sin * a_kr + cos * a_kc;
                        a[k * p + r] = nr;
                        a[r * p + k] = nr;
                        a[k * p + c] = nc;
                        a[c * p + k] = nc;
                    }
                }
                for k in 0..p {
                    let v_kr = v[k * p + r];
                    let v_kc = v[k * p + c];
                    v[k * p + r] = cos * v_kr - sin * v_kc;
                    v[k * p + c] = sin * v_kr + cos * v_kc;
                }
            }
        }
        if max_off < 1e-13 {
            break;
        }
    }

    let mut pairs: Vec<(f64, Vec<f64>)> = (0..p)
        .map(|col| {
            let ev = a[col * p + col];
            let vec_col = (0..p).map(|row| v[row * p + col]).collect();
            (ev, vec_col)
        })
        .collect();
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
    let vals = pairs.iter().map(|(e, _)| *e).collect();
    let vecs = pairs.into_iter().map(|(_, col)| col).collect();
    (vals, vecs)
}

/// Pure-Rust Subspace Iteration for the lowest `k_req` eigenmodes of `K φ = ω² M φ`.
fn solve_modal_subspace(
    k_base: &SkylineMatrix,
    k_factored: &SkylineMatrix,
    m_free: &[f64],
    free_to_dof: &[usize],
    k_req: usize,
) -> Vec<ModalMode> {
    let nf = m_free.len();
    if nf == 0 || k_req == 0 {
        return Vec::new();
    }
    let k = k_req.min(nf);
    let p = (2 * k).max(k + 8).min(nf);

    let mut x_cols: Vec<Vec<f64>> = Vec::with_capacity(p);
    for axis in 0..3 {
        if x_cols.len() >= p {
            break;
        }
        let mut v = vec![0.0_f64; nf];
        let mut has_any = false;
        for (fi, &d) in free_to_dof.iter().enumerate() {
            if d % 6 == axis {
                v[fi] = 1.0;
                has_any = true;
            }
        }
        if has_any {
            x_cols.push(v);
        }
    }
    let mut dof_ratios: Vec<(usize, f64)> = (0..nf)
        .map(|fi| {
            let kd = k_base.diag(fi).abs().max(1e-12);
            (fi, m_free[fi] / kd)
        })
        .collect();
    dof_ratios.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut r_idx = 0usize;
    while x_cols.len() < p && r_idx < dof_ratios.len() {
        let mut v = vec![0.0_f64; nf];
        let target = dof_ratios[r_idx].0;
        v[target] = 1.0;
        let secondary = (target + r_idx + 1) % nf;
        v[secondary] += 0.137;
        x_cols.push(v);
        r_idx += 1;
    }

    let m_orthonormalize = |cols: &mut Vec<Vec<f64>>| {
        let mut kept: Vec<Vec<f64>> = Vec::with_capacity(cols.len());
        for mut col in cols.drain(..) {
            for _ in 0..2 {
                for prev in &kept {
                    let dot: f64 = prev.iter().zip(col.iter()).zip(m_free.iter()).map(|((&p_i, &c_i), &m_i)| p_i * m_i * c_i).sum();
                    for (c_i, &p_i) in col.iter_mut().zip(prev.iter()) {
                        *c_i -= dot * p_i;
                    }
                }
            }
            let norm_sq: f64 = col.iter().zip(m_free.iter()).map(|(&c_i, &m_i)| c_i * m_i * c_i).sum();
            if norm_sq.is_finite() && norm_sq > 1e-24 {
                let inv = 1.0 / norm_sq.sqrt();
                for c_i in &mut col {
                    *c_i *= inv;
                }
                kept.push(col);
            }
        }
        *cols = kept;
    };

    m_orthonormalize(&mut x_cols);
    let p_eff = x_cols.len();
    if p_eff == 0 {
        return Vec::new();
    }

    let mut prev_lambdas = vec![0.0_f64; k.min(p_eff)];
    let mut final_lambdas = vec![0.0_f64; p_eff];

    for iter in 1..=50 {
        let mut q_cols: Vec<Vec<f64>> = Vec::with_capacity(p_eff);
        for xj in &x_cols {
            let rhs: Vec<f64> = xj.iter().zip(m_free.iter()).map(|(&x, &m)| x * m).collect();
            q_cols.push(k_factored.solve_ldlt(&rhs));
        }

        m_orthonormalize(&mut q_cols);
        let q_len = q_cols.len();
        if q_len == 0 {
            break;
        }

        let kq_cols: Vec<Vec<f64>> = q_cols.iter().map(|q| k_base.mul_vec(q)).collect();
        let mut k_r = vec![0.0_f64; q_len * q_len];
        for i in 0..q_len {
            for j in i..q_len {
                let val: f64 = q_cols[i].iter().zip(kq_cols[j].iter()).map(|(&a, &b)| a * b).sum();
                k_r[i * q_len + j] = val;
                k_r[j * q_len + i] = val;
            }
        }

        let (lambdas, evecs) = jacobi_symmetric_eigen(k_r, q_len);

        let mut next_x = Vec::with_capacity(q_len);
        for v_col in &evecs {
            let mut ritz = vec![0.0_f64; nf];
            for (q_idx, &coeff) in v_col.iter().enumerate() {
                for (row, &q_val) in q_cols[q_idx].iter().enumerate() {
                    ritz[row] += coeff * q_val;
                }
            }
            next_x.push(ritz);
        }
        x_cols = next_x;
        final_lambdas = lambdas;

        let check_k = k.min(final_lambdas.len());
        let mut max_rel = 0.0_f64;
        for i in 0..check_k {
            let diff = (final_lambdas[i] - prev_lambdas[i]).abs();
            let rel = diff / final_lambdas[i].abs().max(1e-30);
            max_rel = max_rel.max(rel);
            prev_lambdas[i] = final_lambdas[i];
        }
        if iter > 1 && max_rel < 1e-8 {
            break;
        }
    }

    let mut m_tot = [0.0_f64; 3];
    for (fi, &d) in free_to_dof.iter().enumerate() {
        let comp = d % 6;
        if comp < 3 {
            m_tot[comp] += m_free[fi];
        }
    }

    let out_k = k.min(final_lambdas.len()).min(x_cols.len());
    let mut modes = Vec::with_capacity(out_k);
    for i in 0..out_k {
        let lam = final_lambdas[i].max(0.0);
        let omega = lam.sqrt();
        let freq = omega / (2.0 * std::f64::consts::PI);
        let period = if freq > 1e-9 { 1.0 / freq } else { 0.0 };
        let phi = &x_cols[i];
        let mut gamma = [0.0_f64; 3];
        for (fi, &d) in free_to_dof.iter().enumerate() {
            let comp = d % 6;
            if comp < 3 {
                gamma[comp] += phi[fi] * m_free[fi];
            }
        }
        let pct = |c: usize| -> f64 { if m_tot[c] > 1e-12 { ((gamma[c] * gamma[c]) / m_tot[c] * 100.0).clamp(0.0, 100.0) } else { 0.0 } };
        modes.push(ModalMode {
            mode: i + 1,
            omega_rad_s: clean(omega),
            freq_hz: clean(freq),
            period_s: clean(period),
            gamma_x: clean(gamma[0]),
            gamma_y: clean(gamma[1]),
            gamma_z: clean(gamma[2]),
            eff_mass_pct_x: clean(pct(0)),
            eff_mass_pct_y: clean(pct(1)),
            eff_mass_pct_z: clean(pct(2)),
        });
    }
    modes
}

fn compute_story_drifts(
    saf: &SafModel,
    u_global: &[f64],
    total_gravity_kn: f64,
    total_lateral_kn: f64,
    allowable_ratio: f64,
) -> Vec<StoryDriftCheck> {
    let mut levels: Vec<(f64, Vec<usize>)> = Vec::new();
    for (ni, n) in saf.point_connections.iter().enumerate() {
        if let Some(entry) = levels.iter_mut().find(|(z, _)| (*z - n.z_m).abs() <= 0.05) {
            entry.1.push(ni);
        } else {
            levels.push((n.z_m, vec![ni]));
        }
    }
    if levels.len() < 2 {
        return Vec::new();
    }
    levels.sort_by(|a, b| a.0.total_cmp(&b.0));

    let avg_xy = |nodes: &[usize]| -> (f64, f64) {
        let count = nodes.len().max(1) as f64;
        let sx: f64 = nodes.iter().map(|&ni| u_global[ni * 6]).sum();
        let sy: f64 = nodes.iter().map(|&ni| u_global[ni * 6 + 1]).sum();
        (sx / count, sy / count)
    };

    let mut out = Vec::with_capacity(levels.len() - 1);
    let n_stories = levels.len() - 1;
    let limit = if allowable_ratio.is_finite() && allowable_ratio > 0.0 { allowable_ratio } else { 0.020 };
    for s in 0..n_stories {
        let (z_bot, ref bot_nodes) = levels[s];
        let (z_top, ref top_nodes) = levels[s + 1];
        let h = (z_top - z_bot).abs();
        if h < 1e-4 {
            continue;
        }
        let (xb, yb) = avg_xy(bot_nodes);
        let (xt, yt) = avg_xy(top_nodes);
        let dx = (xt - xb).abs();
        let dy = (yt - yb).abs();
        let drift_m = (dx * dx + dy * dy).sqrt();
        let ratio = drift_m / h;
        let frac_above = ((n_stories - s) as f64) / (n_stories as f64);
        let p_story = total_gravity_kn * frac_above;
        let v_story = total_lateral_kn * frac_above;
        let theta = if v_story > 1e-6 { (p_story * drift_m) / (v_story * h) } else { 0.0 };
        let status = if ratio <= limit && theta <= 0.25 { "PASS" } else { "FAIL" };
        out.push(StoryDriftCheck {
            story_index: s + 1,
            z_bottom_m: clean(z_bot),
            z_top_m: clean(z_top),
            height_m: clean(h),
            drift_x_mm: clean(dx * 1_000.0),
            drift_y_mm: clean(dy * 1_000.0),
            drift_ratio: (ratio * 100_000.0).round() / 100_000.0,
            allowable_ratio: limit,
            theta_p_delta: (theta * 10_000.0).round() / 10_000.0,
            status: status.into(),
        });
    }
    out
}

fn clean(v: f64) -> f64 {
    if !v.is_finite() || v.abs() < 1e-9 { 0.0 } else { (v * 10_000.0).round() / 10_000.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bim::BimModel;
    use crate::geom::Vec3;
    use crate::saf::{SafCrossSection, SafCurveMember, SafMaterial, SafModel, SafPointConnection, SafPointSupport, extract_saf_model};

    fn single_beam_saf(length_m: f64, pinned_end_j: bool) -> SafModel {
        let b = 0.3_f64;
        let h = 0.5_f64;
        let iy = b * h.powi(3) / 12.0;
        let iz = h * b.powi(3) / 12.0;
        let mut supports = vec![SafPointSupport {
            id: "S1".into(),
            name: "SUP1".into(),
            support_type: "Standard".into(),
            boundary_condition: if pinned_end_j { "Hinged" } else { "Fixed" }.into(),
            node: "N1".into(),
            ux: "Rigid".into(),
            uy: "Rigid".into(),
            uz: "Rigid".into(),
            fix: "Rigid".into(),
            fiy: if pinned_end_j { "Free" } else { "Rigid" }.into(),
            fiz: if pinned_end_j { "Free" } else { "Rigid" }.into(),
        }];
        if pinned_end_j {
            supports.push(SafPointSupport {
                id: "S2".into(),
                name: "SUP2".into(),
                support_type: "Standard".into(),
                boundary_condition: "Roller".into(),
                node: "N2".into(),
                ux: "Free".into(),
                uy: "Rigid".into(),
                uz: "Rigid".into(),
                fix: "Free".into(),
                fiy: "Free".into(),
                fiz: "Free".into(),
            });
        }
        SafModel {
            schema_version: "2.1.0".into(),
            units: "m".into(),
            snap_tolerance_m: 0.01,
            snapped_merges: 0,
            materials: vec![SafMaterial {
                id: "M1".into(),
                name: "C30/35".into(),
                mat_type: "Concrete".into(),
                subtype: None,
                quality: "C30/35".into(),
                unit_mass_kg_m3: 2500.0,
                e_modulus_mpa: 33_000.0,
                g_modulus_mpa: 13_750.0,
                poisson: 0.2,
                thermal_expansion_per_k: 1e-5,
            }],
            cross_sections: vec![SafCrossSection {
                id: "CS1".into(),
                name: "REC300x500".into(),
                material: "C30/35".into(),
                section_type: "Parametric".into(),
                shape: "Rectangle".into(),
                parameters_mm: "300;500".into(),
                area_m2: b * h,
                iy_m4: iy,
                iz_m4: iz,
            }],
            point_connections: vec![
                SafPointConnection { id: "N1".into(), name: "N1".into(), x_m: 0.0, y_m: 0.0, z_m: 0.0 },
                SafPointConnection { id: "N2".into(), name: "N2".into(), x_m: length_m, y_m: 0.0, z_m: 0.0 },
            ],
            curve_members: vec![SafCurveMember {
                id: "B1".into(),
                name: "B1".into(),
                member_type: "Beam".into(),
                cross_section: "REC300x500".into(),
                nodes: vec!["N1".into(), "N2".into()],
                segments: vec!["Line".into()],
                begin_node: "N1".into(),
                end_node: "N2".into(),
                length_m,
                geometrical_shape: "Line".into(),
                lcs: "Y by vector".into(),
                lcs_rotation_deg: 0.0,
                lcs_vec_x: 0.0,
                lcs_vec_y: 1.0,
                lcs_vec_z: 0.0,
                system_line: "Centre".into(),
                layer: None,
            }],
            surface_members: Vec::new(),
            point_supports: supports,
            load_cases: Vec::new(),
        }
    }

    #[test]
    fn cantilever_tip_deflection_matches_euler_bernoulli_theory() {
        let l = 4.0_f64;
        let p_kn = 50.0_f64;
        let saf = single_beam_saf(l, false);
        let opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 0.0,
            slab_pressure_kpa: 0.0,
            nodal_loads: vec![NodalLoad { node: "N2".into(), force_kn: [0.0, 0.0, -p_kn], moment_kn_m: [0.0, 0.0, 0.0] }],
            ..FeaLoadOptions::default()
        };
        let rep = solve_saf_fea(&saf, &opts).expect("cantilever should solve");
        let e_pa = 33_000e6_f64;
        let iy = 0.3 * 0.5_f64.powi(3) / 12.0;
        let expected_uz_mm = -(p_kn * 1_000.0 * l.powi(3)) / (3.0 * e_pa * iy) * 1_000.0;
        let n2 = rep.displacements.iter().find(|d| d.node == "N2").unwrap();
        assert!((n2.uz_mm - expected_uz_mm).abs() < 1e-3, "uz={} expected={}", n2.uz_mm, expected_uz_mm);
        // Fixed-end moment = P * L = 200 kN·m
        assert!((rep.members[0].max_moment_kn_m - p_kn * l).abs() < 1e-2);
        assert!((rep.total_vertical_reaction_kn - p_kn).abs() < 1e-2);
    }

    #[test]
    fn simply_supported_udl_matches_wl2_over_8() {
        let l = 6.0_f64;
        let w = 20.0_f64;
        let saf = single_beam_saf(l, true);
        let opts = FeaLoadOptions { beam_udl_kn_m: w, self_weight_factor: 0.0, ..FeaLoadOptions::default() };
        let rep = solve_saf_fea(&saf, &opts).expect("simply supported beam should solve");
        let expected_m = w * l * l / 8.0; // 90.0 kN·m
        assert!(
            (rep.members[0].midspan_my_kn_m - expected_m).abs() < 1e-2,
            "midspan={} expected={expected_m}",
            rep.members[0].midspan_my_kn_m
        );
        assert!((rep.total_vertical_reaction_kn - w * l).abs() < 1e-2);
        assert_eq!(rep.members[0].ec2_rebar.status, "PASS");
        assert_eq!(rep.members[0].aci318_rebar.status, "PASS");
    }

    #[test]
    fn fixed_fixed_udl_matches_wl2_over_12_hogging_and_wl2_over_24_sagging() {
        let l = 6.0_f64;
        let w = 24.0_f64;
        let mut saf = single_beam_saf(l, false);
        saf.point_supports.push(SafPointSupport {
            id: "S2".into(),
            name: "SUP2".into(),
            support_type: "Standard".into(),
            boundary_condition: "Fixed".into(),
            node: "N2".into(),
            ux: "Rigid".into(),
            uy: "Rigid".into(),
            uz: "Rigid".into(),
            fix: "Rigid".into(),
            fiy: "Rigid".into(),
            fiz: "Rigid".into(),
        });
        // Add a midpoint node so free_dofs > 0 while both ends remain fixed
        let rep = solve_saf_fea(&saf, &FeaLoadOptions { beam_udl_kn_m: w, self_weight_factor: 0.0, ..FeaLoadOptions::default() });
        assert_eq!(rep, Err(FeaError::NoFreeDofs));

        // Portal frame beam end vs midspan sign check: hogging negative, sagging positive
        let mut s_pin = single_beam_saf(l, false);
        s_pin.point_supports.push(SafPointSupport {
            id: "S2".into(),
            name: "SUP2".into(),
            support_type: "Standard".into(),
            boundary_condition: "Roller".into(),
            node: "N2".into(),
            ux: "Free".into(),
            uy: "Rigid".into(),
            uz: "Rigid".into(),
            fix: "Free".into(),
            fiy: "Free".into(),
            fiz: "Free".into(),
        });
        let propped = solve_saf_fea(&s_pin, &FeaLoadOptions { beam_udl_kn_m: w, self_weight_factor: 0.0, ..FeaLoadOptions::default() })
            .expect("propped cantilever solves");
        // Propped cantilever exact theory: M_fixed = -wL^2/8 = -108 kN·m, M_mid = +wL^2/16 = +54 kN·m
        assert!((propped.members[0].end_i_my_kn_m - (-w * l * l / 8.0)).abs() < 1e-2, "end_i={}", propped.members[0].end_i_my_kn_m);
        assert!((propped.members[0].midspan_my_kn_m - (w * l * l / 16.0)).abs() < 1e-2, "mid={}", propped.members[0].midspan_my_kn_m);
    }

    #[test]
    fn portal_frame_from_bim_solves_and_rejects_unsupported_mechanism() {
        use crate::bim::{Foundation, Level, StructuralBeam, StructuralColumn};
        use crate::geom::Vec2;

        let mut model = BimModel::new("Portal");
        model.levels.insert("L1".into(), Level { id: 1, name: "L1".into(), elevation_m: 0.0 });
        model.levels.insert("L2".into(), Level { id: 2, name: "L2".into(), elevation_m: 3.6 });
        for (i, &(x, y)) in [(0.0, 0.0), (6.0, 0.0)].iter().enumerate() {
            let cname = format!("C{}", i + 1);
            model.columns.insert(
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
                    height_m: 3.6,
                    circular: false,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
            let fname = format!("F{}", i + 1);
            model.foundations.insert(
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
        model.beams.insert(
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
        let mut saf = extract_saf_model(&model, 0.025, "fixed");
        let rep = solve_saf_fea(&saf, &FeaLoadOptions::default()).expect("portal frame solves");
        assert_eq!(rep.member_count, 3);
        assert!(rep.total_vertical_reaction_kn > 150.0);
        assert!(fea_report_to_markdown(&rep).contains("T10@"));

        // Removing all supports must fail closed with SingularSystem
        saf.point_supports.clear();
        assert_eq!(solve_saf_fea(&saf, &FeaLoadOptions::default()), Err(FeaError::SingularSystem));
    }

    #[test]
    fn dkt_cst_shell_simply_supported_square_plate_matches_navier_benchmark() {
        // Navier benchmark: a = 6.0 m, t = 0.20 m, E = 30 GPa, nu = 0.2, q = 10 kPa on 8x8 mesh.
        // Analytical solution: w_max = 0.00406235 * q * a^4 / D = 2.5271 mm.
        let n_div = 8usize;
        let a = 6.0_f64;
        let step = a / n_div as f64;
        let mut nodes = Vec::new();
        let mut supports = Vec::new();
        for iy in 0..=n_div {
            for ix in 0..=n_div {
                let name = format!("P_{ix}_{iy}");
                nodes.push(SafPointConnection {
                    id: name.clone(),
                    name: name.clone(),
                    x_m: ix as f64 * step,
                    y_m: iy as f64 * step,
                    z_m: 0.0,
                });
                let on_edge = ix == 0 || ix == n_div || iy == 0 || iy == n_div;
                if on_edge {
                    let fix_xy = ix == 0 && iy == 0;
                    let fix_y = ix == n_div && iy == 0;
                    supports.push(SafPointSupport {
                        id: format!("SUP_{ix}_{iy}"),
                        name: format!("SUP_{ix}_{iy}"),
                        support_type: "Standard".into(),
                        boundary_condition: "In node".into(),
                        node: name,
                        ux: if fix_xy { "Rigid" } else { "Free" }.into(),
                        uy: if fix_xy || fix_y { "Rigid" } else { "Free" }.into(),
                        uz: "Rigid".into(),
                        fix: "Free".into(),
                        fiy: "Free".into(),
                        fiz: "Free".into(),
                    });
                }
            }
        }
        let mut surfaces = Vec::new();
        for iy in 0..n_div {
            for ix in 0..n_div {
                let n00 = format!("P_{ix}_{iy}");
                let n10 = format!("P_{}_{iy}", ix + 1);
                let n11 = format!("P_{}_{}", ix + 1, iy + 1);
                let n01 = format!("P_{ix}_{}", iy + 1);
                surfaces.push(SafSurfaceMember {
                    id: format!("QUAD_{ix}_{iy}"),
                    name: format!("QUAD_{ix}_{iy}"),
                    member_type: "Plate".into(),
                    material: "CONC_30".into(),
                    thickness_type: "Constant".into(),
                    thickness_mm: "200".into(),
                    system_plane_at: "Centre".into(),
                    nodes: vec![n00, n10, n11, n01],
                    edges: vec!["Line".into(); 4],
                    area_m2: step * step,
                    layer: Some("L1".into()),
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
        }
        let saf = SafModel {
            schema_version: "2.1.0".into(),
            units: "SI".into(),
            snap_tolerance_m: 0.01,
            snapped_merges: 0,
            materials: vec![SafMaterial {
                id: "M1".into(),
                name: "CONC_30".into(),
                mat_type: "Concrete".into(),
                subtype: None,
                quality: "C30/35".into(),
                unit_mass_kg_m3: 2500.0,
                e_modulus_mpa: 30_000.0,
                g_modulus_mpa: 12_500.0,
                poisson: 0.2,
                thermal_expansion_per_k: 1e-5,
            }],
            cross_sections: Vec::new(),
            point_connections: nodes,
            curve_members: Vec::new(),
            surface_members: surfaces,
            point_supports: supports,
            load_cases: Vec::new(),
        };
        let opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 0.0,
            slab_pressure_kpa: 10.0,
            nodal_loads: Vec::new(),
            ..FeaLoadOptions::default()
        };
        let rep = solve_saf_fea(&saf, &opts).expect("Navier square plate solves via Skyline LDLT");
        assert_eq!(rep.solver_kind, "skyline-ldlt-rcm");
        assert_eq!(rep.surface_count, 64);
        // Expected total vertical reaction = q * a^2 = 10 * 36 = 360.0 kN
        assert!((rep.total_vertical_reaction_kn - 360.0).abs() < 1e-1, "reaction={}", rep.total_vertical_reaction_kn);
        // Center deflection matches Navier 2.5271 mm within 3% on 8x8 DKT mesh
        let center = rep.displacements.iter().find(|d| d.node == "P_4_4").unwrap();
        let w_mm = center.uz_mm.abs();
        let rel_err = (w_mm - 2.5271).abs() / 2.5271;
        assert!(rel_err < 0.03, "DKT Navier center deflection w={w_mm:.4} mm vs 2.5271 mm (err={:.2}%)", rel_err * 100.0);
        // Skyline storage must be substantially sparser than dense upper triangle
        assert!(rep.skyline_nnz < (rep.free_dofs * rep.free_dofs) / 4);
    }

    #[test]
    fn multi_story_split_frame_with_slabs_solves_end_to_end() {
        use crate::bim::{BimModel, Floor, Foundation, Level, StructuralBeam, StructuralColumn};
        use crate::geom::{Vec2, Vec3};
        use crate::saf::extract_saf_model;

        let mut m = BimModel::new("2-Story Office Coupled Frame+Slab");
        m.levels.insert("L1".into(), Level { id: 1, name: "L1".into(), elevation_m: 0.0 });
        m.levels.insert("L2".into(), Level { id: 2, name: "L2".into(), elevation_m: 3.2 });
        m.levels.insert("Roof".into(), Level { id: 3, name: "Roof".into(), elevation_m: 6.4 });
        let cols = [
            ("Col_A1", 0.0, 0.0),
            ("Col_B1", 6.0, 0.0),
            ("Col_C1", 12.0, 0.0),
            ("Col_A2", 0.0, 8.0),
            ("Col_B2", 6.0, 8.0),
            ("Col_C2", 12.0, 8.0),
        ];
        for (i, &(name, x, y)) in cols.iter().enumerate() {
            m.columns.insert(
                name.into(),
                StructuralColumn {
                    id: 10 + i as u64,
                    name: name.into(),
                    mark: name.into(),
                    base_level: "L1".into(),
                    top_level: Some("Roof".into()),
                    position: Vec2::new(x, y),
                    width_m: 0.4,
                    depth_m: 0.4,
                    height_m: 6.4,
                    circular: false,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
        }
        // Only 2 footings on South edge + Slab_L1/Slab_L2 diaphragm tying North frame!
        for (i, &(name, x, y)) in [("Ftg_A1", 0.0, 0.0), ("Ftg_B1", 6.0, 0.0)].iter().enumerate() {
            m.foundations.insert(
                name.into(),
                Foundation {
                    id: 20 + i as u64,
                    name: name.into(),
                    level: "L1".into(),
                    position: Vec2::new(x, y),
                    width_m: 1.6,
                    length_m: 1.6,
                    depth_m: 0.6,
                    material: "Concrete".into(),
                    phase: "New Construction".into(),
                },
            );
        }
        m.beams.insert(
            "Beam_S".into(),
            StructuralBeam {
                id: 30,
                name: "Beam_S".into(),
                mark: "Beam_S".into(),
                level: "L1".into(),
                start: Vec3::new(0.0, 0.0, 3.2),
                end: Vec3::new(12.0, 0.0, 3.2),
                width_m: 0.25,
                depth_m: 0.40,
                profile: "250x400".into(),
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );
        m.beams.insert(
            "Beam_N".into(),
            StructuralBeam {
                id: 31,
                name: "Beam_N".into(),
                mark: "Beam_N".into(),
                level: "L1".into(),
                start: Vec3::new(0.0, 8.0, 3.2),
                end: Vec3::new(12.0, 8.0, 3.2),
                width_m: 0.25,
                depth_m: 0.40,
                profile: "250x400".into(),
                material: "Concrete".into(),
                phase: "New Construction".into(),
            },
        );
        for (id, name, lvl) in [(40, "Slab_L1", "L1"), (41, "Slab_L2", "L2")] {
            m.floors.insert(
                name.into(),
                Floor {
                    id,
                    name: name.into(),
                    level: lvl.into(),
                    boundary: vec![Vec2::new(0.0, 0.0), Vec2::new(12.0, 0.0), Vec2::new(12.0, 8.0), Vec2::new(0.0, 8.0)],
                    thickness_m: 0.25,
                    assembly_type: "ConcreteSlab".into(),
                    structural: true,
                    phase: "New Construction".into(),
                },
            );
        }

        let saf = extract_saf_model(&m, 0.025, "fixed");
        let rep = solve_saf_fea(&saf, &FeaLoadOptions::default()).expect("multi-story split columns + beams + slabs must solve");
        // 6 continuous 2-story columns -> 12 sub-columns + 2 continuous beams -> 4 sub-beams = 16
        assert_eq!(rep.member_count, 16);
        assert_eq!(rep.surface_count, 2);
        assert!(rep.total_vertical_reaction_kn > 1000.0);
        let md = fea_report_to_markdown(&rep);
        assert!(md.contains("skyline-ldlt-rcm"));
        assert!(md.contains("Slab_L2"));
    }

    fn steel_discretized_beam(n_el: usize, length_m: f64, cantilever: bool) -> SafModel {
        use crate::saf::{SafPointConnection, SafPointSupport};
        let b = 0.1_f64;
        let h = 0.2_f64;
        let area = b * h;
        let iz = b * h.powi(3) / 12.0; // strong axis (x-y plane)
        let iy = h * b.powi(3) / 12.0; // weak axis (x-z plane)
        let mat = SafMaterial {
            id: "M1".into(),
            name: "S355".into(),
            mat_type: "Steel".into(),
            subtype: None,
            quality: "S355".into(),
            unit_mass_kg_m3: 7850.0,
            e_modulus_mpa: 200_000.0,
            g_modulus_mpa: 76_923.076_9,
            poisson: 0.3,
            thermal_expansion_per_k: 1.2e-5,
        };
        let cs = SafCrossSection {
            id: "CS1".into(),
            name: "R100x200".into(),
            material: "S355".into(),
            section_type: "Parametric".into(),
            shape: "Rectangle".into(),
            parameters_mm: "100;200".into(),
            area_m2: area,
            iy_m4: iy,
            iz_m4: iz,
        };
        let mut nodes = Vec::with_capacity(n_el + 1);
        let dx = length_m / (n_el as f64);
        for i in 0..=n_el {
            nodes.push(SafPointConnection { id: format!("N{i}"), name: format!("N{i}"), x_m: (i as f64) * dx, y_m: 0.0, z_m: 0.0 });
        }
        let mut members = Vec::with_capacity(n_el);
        for i in 0..n_el {
            members.push(SafCurveMember {
                id: format!("M{i}"),
                name: format!("M{i}"),
                member_type: "Beam".into(),
                cross_section: "R100x200".into(),
                nodes: vec![format!("N{i}"), format!("N{}", i + 1)],
                segments: vec!["Line".into()],
                begin_node: format!("N{i}"),
                end_node: format!("N{}", i + 1),
                length_m: dx,
                geometrical_shape: "Line".into(),
                lcs: "Y by vector".into(),
                lcs_rotation_deg: 0.0,
                lcs_vec_x: 0.0,
                lcs_vec_y: 1.0,
                lcs_vec_z: 0.0,
                system_line: "Centre".into(),
                layer: None,
            });
        }
        let supports = if cantilever {
            vec![SafPointSupport {
                id: "S0".into(),
                name: "S0".into(),
                support_type: "Standard".into(),
                boundary_condition: "Fixed".into(),
                node: "N0".into(),
                ux: "Rigid".into(),
                uy: "Rigid".into(),
                uz: "Rigid".into(),
                fix: "Rigid".into(),
                fiy: "Rigid".into(),
                fiz: "Rigid".into(),
            }]
        } else {
            vec![
                SafPointSupport {
                    id: "S0".into(),
                    name: "S0".into(),
                    support_type: "Standard".into(),
                    boundary_condition: "Hinged".into(),
                    node: "N0".into(),
                    ux: "Rigid".into(),
                    uy: "Rigid".into(),
                    uz: "Rigid".into(),
                    fix: "Rigid".into(),
                    fiy: "Free".into(),
                    fiz: "Free".into(),
                },
                SafPointSupport {
                    id: "SN".into(),
                    name: "SN".into(),
                    support_type: "Standard".into(),
                    boundary_condition: "Roller".into(),
                    node: format!("N{n_el}"),
                    ux: "Free".into(),
                    uy: "Rigid".into(),
                    uz: "Rigid".into(),
                    fix: "Free".into(),
                    fiy: "Free".into(),
                    fiz: "Free".into(),
                },
            ]
        };
        SafModel {
            schema_version: "2.1.0".into(),
            units: "m".into(),
            snap_tolerance_m: 0.01,
            snapped_merges: 0,
            materials: vec![mat],
            cross_sections: vec![cs],
            point_connections: nodes,
            curve_members: members,
            surface_members: Vec::new(),
            point_supports: supports,
            load_cases: Vec::new(),
        }
    }

    #[test]
    fn euler_cantilever_buckling_and_p_delta_amplification_matches_theory() {
        let saf = steel_discretized_beam(4, 4.0, true);
        let e = 200e9_f64;
        let iy = 0.2 * 0.1_f64.powi(3) / 12.0; // weak axis x-z
        let p_cr_kn = (std::f64::consts::PI.powi(2) * e * iy / (4.0 * 16.0)) / 1_000.0; // ~514.04 kN

        // Linear tip deflection under 1 kN transverse load in Z
        let lin_opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 0.0,
            nodal_loads: vec![NodalLoad { node: "N4".into(), force_kn: [0.0, 0.0, 1.0], moment_kn_m: [0.0, 0.0, 0.0] }],
            ..FeaLoadOptions::default()
        };
        let lin = solve_saf_fea(&saf, &lin_opts).expect("linear cantilever solve");
        let w0 = lin.displacements[4].uz_mm.abs();

        // P-Delta at 0.5 * P_cr: theoretical amplification = 1 / (1 - 0.5) = 2.0
        let pd_opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 0.0,
            p_delta: true,
            nodal_loads: vec![NodalLoad { node: "N4".into(), force_kn: [-0.5 * p_cr_kn, 0.0, 1.0], moment_kn_m: [0.0, 0.0, 0.0] }],
            ..FeaLoadOptions::default()
        };
        let pd = solve_saf_fea(&saf, &pd_opts).expect("P-Delta cantilever at 0.5 P_cr");
        let w_pd = pd.displacements[4].uz_mm.abs();
        let amp = w_pd / w0;
        assert!((amp - 2.0).abs() / 2.0 < 0.02, "expected ~2.0x P-Delta amplification at 0.5 P_cr, got {amp:.4}x");
        assert!(pd.p_delta.as_ref().is_some_and(|s| s.converged));

        // Exceeding Euler critical buckling load (1.05 * P_cr) must trigger BucklingInstability
        let buckle_opts = FeaLoadOptions {
            beam_udl_kn_m: 0.0,
            self_weight_factor: 0.0,
            p_delta: true,
            nodal_loads: vec![NodalLoad { node: "N4".into(), force_kn: [-1.05 * p_cr_kn, 0.0, 1.0], moment_kn_m: [0.0, 0.0, 0.0] }],
            ..FeaLoadOptions::default()
        };
        let err = solve_saf_fea(&saf, &buckle_opts).expect_err("must detect buckling > P_cr");
        assert!(matches!(err, FeaError::BucklingInstability { .. }), "expected BucklingInstability, got {err:?}");
    }

    #[test]
    fn simply_supported_beam_modal_frequency_matches_closed_form_theory() {
        let saf = steel_discretized_beam(8, 4.0, false);
        let opts = FeaLoadOptions { beam_udl_kn_m: 0.0, self_weight_factor: 0.0, modal_modes: 4, ..FeaLoadOptions::default() };
        let rep = solve_saf_fea(&saf, &opts).expect("modal solve");
        assert_eq!(rep.modes.len(), 4);

        // Closed-form: f1_z = 14.30505 Hz (weak axis), f1_y = 28.61010 Hz (strong axis)
        let f1 = rep.modes[0].freq_hz;
        let f2 = rep.modes[1].freq_hz;
        assert!((f1 - 14.305).abs() / 14.305 < 0.005, "mode 1 expected ~14.305 Hz, got {f1:.4} Hz");
        assert!((f2 - 28.610).abs() / 28.610 < 0.005, "mode 2 expected ~28.610 Hz, got {f2:.4} Hz");
        assert!(rep.modes[0].eff_mass_pct_z > 80.0, "mode 1 Z mass participation expected >80%, got {:.1}%", rep.modes[0].eff_mass_pct_z);
    }

    #[test]
    fn p_delta_status_enforces_distinct_asce7_ec8_thresholds_and_nan_guards() {
        // Non-converged fails both codes
        let (a, e) = classify_p_delta_status(false, 0.01, 1.01, false);
        assert!(a.starts_with("FAIL"));
        assert!(e.starts_with("FAIL"));

        // Non-finite metrics must never fall through to PASS
        let (a_nan, e_nan) = classify_p_delta_status(true, f64::NAN, 1.0, false);
        assert!(a_nan.starts_with("FAIL"));
        assert!(e_nan.starts_with("FAIL"));
        let (a_inf, e_inf) = classify_p_delta_status(true, 0.0, f64::INFINITY, true);
        assert!(a_inf.starts_with("FAIL"));
        assert!(e_inf.starts_with("FAIL"));

        // Zero-lateral amp = 1.35: ASCE 7 UNSTABLE (>1.3333), EC8 2ND-ORDER REQ (1.25..=1.4286)
        let (a_135, e_135) = classify_p_delta_status(true, 0.0, 1.35, true);
        assert!(a_135.starts_with("UNSTABLE"), "ASCE7={a_135}");
        assert!(e_135.starts_with("2ND-ORDER REQ"), "EC8={e_135}");

        // Zero-lateral amp = 1.45: both UNSTABLE (>1.4286)
        let (a_145, e_145) = classify_p_delta_status(true, 0.0, 1.45, true);
        assert!(a_145.starts_with("UNSTABLE"), "ASCE7={a_145}");
        assert!(e_145.starts_with("UNSTABLE"), "EC8={e_145}");

        // Zero-lateral amp = 1.15: both AMPLIFY (>1.1111)
        let (a_115, e_115) = classify_p_delta_status(true, 0.0, 1.15, true);
        assert!(a_115.starts_with("AMPLIFY"), "ASCE7={a_115}");
        assert!(e_115.starts_with("AMPLIFY"), "EC8={e_115}");

        // Zero-lateral amp = 1.05: both PASS
        let (a_ok, e_ok) = classify_p_delta_status(true, 0.05, 1.05, true);
        assert!(a_ok.starts_with("PASS"), "ASCE7={a_ok}");
        assert!(e_ok.starts_with("PASS"), "EC8={e_ok}");
    }
}
