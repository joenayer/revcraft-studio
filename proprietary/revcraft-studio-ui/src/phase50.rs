//! Phase 50 (#157–#160): Curated BIM/MEP/Constraint/Cloud/OpenBIM Skills
//!
//! 1. `#157` `POST /api/studio/mep/gga-duct-audit` (`revcraft_audit_mep_gga_duct`)
//!    — EPANET 2.2 Todini-Pilati GGA pressurized pipe network + ASHRAE Ch. 21 equal-friction HVAC duct sizing.
//! 2. `#158` `POST /api/studio/constraints/parametric-audit` (`revcraft_audit_parametric_constraints`)
//!    — 2D/3D Revit-style parametric geometric constraint solver (Pin, Align, Offset, LockedDimension, EqualityChain, DimensionSize).
//! 3. `#159` `POST /api/studio/cloud/workshare-security-audit` (`revcraft_audit_cloud_workshare_security`)
//!    — Cloud Worksharing JWT/OIDC, SSRF webhook/OIDC, ISO 19650 CDE submittal, and BCF 2.1/3.0 `.bcfzip` safety auditor.
//! 4. `#160` `POST /api/studio/interchange/openbim-fabrication-audit` (`revcraft_audit_openbim_fabrication`)
//!    — COBie 2.4 10-sheet + CSV formula-injection, AutoCAD DXF R12 (`AC1009`), fabrication spool cut-list, and Revit 4-state phased renovation delta auditor.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::IpAddr;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_NAME_CHARS: usize = 128;
const MAX_ID_CHARS: usize = 64;
const MAX_PIPE_NODES: usize = 128;
const MAX_PIPE_LINKS: usize = 256;
const MAX_DUCT_SEGS: usize = 128;
const MAX_CONSTRAINT_ELEMS: usize = 128;
const MAX_CONSTRAINTS: usize = 256;
const MAX_SSRF_URLS: usize = 64;
const MAX_BCF_ENTRIES_INPUT: usize = 512;
const MAX_COBIE_CELLS: usize = 256;
const MAX_SPOOLS: usize = 64;
const MAX_SPOOL_MEMBERS: usize = 128;
const MAX_PHASES: usize = 32;
const MAX_PHASE_ELEMS: usize = 512;

fn json_no_store(status: StatusCode, body: serde_json::Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    resp
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

fn check_non_empty_str(field: &str, s: &str, max_chars: usize) -> Result<String, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{field} exceeds maximum length of {max_chars} chars"));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, lo: f64, hi: f64) -> Result<f64, String> {
    if !v.is_finite() || v < lo || v > hi {
        return Err(format!("{field} must be finite and within [{lo}, {hi}]"));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, lo_excl: f64, hi_incl: f64) -> Result<f64, String> {
    if !v.is_finite() || v <= lo_excl || v > hi_incl {
        return Err(format!("{field} must be finite and within ({lo_excl}, {hi_incl}]"));
    }
    Ok(v)
}

fn is_formula_injection_cell(cell: &str) -> bool {
    let trimmed = cell.trim_start();
    let is_numeric_literal = !trimmed.is_empty() && trimmed.parse::<f64>().is_ok_and(f64::is_finite);
    cell.starts_with(['\t', '\r']) || (!is_numeric_literal && trimmed.starts_with(['=', '+', '-', '@']))
}

fn csv_escape_formula_safe(cell: &str) -> String {
    let clean = cell.replace(['\r', '\n'], " ");
    let guarded = if is_formula_injection_cell(&clean) { format!("'{clean}") } else { clean };
    if guarded.contains([',', '"']) { format!("\"{}\"", guarded.replace('"', "\"\"")) } else { guarded }
}

// ============================================================================
// #157 MEP Network Hydraulics (EPANET 2.2 Todini-Pilati GGA) & ASHRAE Ch. 21 Duct Sizing
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeNodeInput {
    pub id: String,
    pub kind: String, // "reservoir" | "junction"
    #[serde(default)]
    pub fixed_head_m: Option<f64>,
    #[serde(default)]
    pub demand_m3_s: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeLinkInput {
    pub id: String,
    pub kind: String, // "pipe" | "pump"
    pub from_node: String,
    pub to_node: String,
    #[serde(default)]
    pub length_m: Option<f64>,
    #[serde(default)]
    pub diameter_mm: Option<f64>,
    #[serde(default = "default_pipe_roughness_mm")]
    pub roughness_mm: f64,
    #[serde(default)]
    pub minor_loss_k: f64,
    #[serde(default)]
    pub pump_a_m: Option<f64>,
    #[serde(default)]
    pub pump_b_coeff: Option<f64>,
    #[serde(default)]
    pub pump_c_exp: Option<f64>,
}

fn default_pipe_roughness_mm() -> f64 {
    0.26
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeNetworkInput {
    pub nodes: Vec<PipeNodeInput>,
    pub links: Vec<PipeLinkInput>,
    #[serde(default = "default_gga_max_iter")]
    pub max_iterations: usize,
}

fn default_gga_max_iter() -> usize {
    50
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctSegmentInput {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub kind: String,  // "main" | "branch"
    pub shape: String, // "round" | "rectangular"
    pub flow_m3_s: f64,
    pub length_m: f64,
    #[serde(default)]
    pub fitting_c0: f64,
    #[serde(default)]
    pub terminal_dp_pa: f64,
    #[serde(default = "default_aspect_ratio")]
    pub target_aspect_ratio: f64,
}

fn default_aspect_ratio() -> f64 {
    2.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctTreeInput {
    pub segments: Vec<DuctSegmentInput>,
    #[serde(default = "default_dp_per_m")]
    pub target_dp_per_m_pa: f64,
    #[serde(default = "default_max_main_vel")]
    pub max_main_vel_m_s: f64,
    #[serde(default = "default_max_branch_vel")]
    pub max_branch_vel_m_s: f64,
    #[serde(default = "default_duct_increment_mm")]
    pub increment_mm: f64,
}

fn default_dp_per_m() -> f64 {
    0.8
}
fn default_max_main_vel() -> f64 {
    7.5
}
fn default_max_branch_vel() -> f64 {
    4.5
}
fn default_duct_increment_mm() -> f64 {
    25.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MepGgaDuctAuditRequest {
    pub system_name: String,
    #[serde(default)]
    pub pipe_network: Option<PipeNetworkInput>,
    #[serde(default)]
    pub duct_tree: Option<DuctTreeInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PipeNetworkOutput {
    pub converged: bool,
    pub iterations: usize,
    pub max_mass_residual_m3_s: f64,
    pub junction_heads_m: BTreeMap<String, f64>,
    pub link_flows_m3_s: BTreeMap<String, f64>,
    pub link_velocities_m_s: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SizedDuctSegmentOutput {
    pub id: String,
    pub shape: String,
    pub equiv_diameter_mm: f64,
    pub width_mm: Option<f64>,
    pub height_mm: Option<f64>,
    pub velocity_m_s: f64,
    pub friction_factor: f64,
    pub straight_dp_pa: f64,
    pub fitting_dp_pa: f64,
    pub total_segment_dp_pa: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuctTreeOutput {
    pub sized_segments: Vec<SizedDuctSegmentOutput>,
    pub critical_index_run: Vec<String>,
    pub fan_total_pressure_pa: f64,
    pub fan_static_pressure_pa: f64,
    pub leaf_path_losses_pa: BTreeMap<String, f64>,
    pub balancing_damper_dp_pa: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MepGgaDuctAuditResponse {
    pub system_name: String,
    pub pipe_result: Option<PipeNetworkOutput>,
    pub duct_result: Option<DuctTreeOutput>,
    pub markdown_summary: String,
}

fn swamee_jain(re: f64, rel_rough: f64) -> f64 {
    let term = (rel_rough / 3.7) + (5.74 / re.powf(0.9));
    let lg = term.max(1e-15).log10();
    0.25 / (lg * lg)
}

fn darcy_friction_3_regime(re: f64, rel_rough: f64) -> f64 {
    if re < 2300.0 {
        64.0 / re.max(1.0)
    } else if re > 4000.0 {
        swamee_jain(re, rel_rough)
    } else {
        // C1 cubic Hermite interpolation bridging Re=2300 and Re=4000
        let f0 = 64.0 / 2300.0;
        let df0 = -64.0 / (2300.0 * 2300.0);
        let f1 = swamee_jain(4000.0, rel_rough);
        let f1p = swamee_jain(4001.0, rel_rough);
        let df1 = f1p - f1;
        let t = (re - 2300.0) / 1700.0;
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        (h00 * f0 + h10 * 1700.0 * df0 + h01 * f1 + h11 * 1700.0 * df1).max(0.005)
    }
}

fn cholesky_solve(a: &[Vec<f64>], b: &[f64]) -> Result<Vec<f64>, String> {
    let n = b.len();
    let mut l = vec![vec![0.0_f64; n]; n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = a[i][j];
            sum -= l[i].iter().zip(l[j].iter()).take(j).map(|(x, y)| x * y).sum::<f64>();
            if i == j {
                if sum <= 1e-15 || !sum.is_finite() {
                    return Err("GGA system matrix is not strictly positive definite".to_string());
                }
                l[i][j] = sum.sqrt();
            } else {
                l[i][j] = sum / l[j][j];
            }
        }
    }
    let mut y = vec![0.0_f64; n];
    for i in 0..n {
        let mut sum = b[i];
        for k in 0..i {
            sum -= l[i][k] * y[k];
        }
        y[i] = sum / l[i][i];
    }
    let mut x = vec![0.0_f64; n];
    for i in (0..n).rev() {
        let mut sum = y[i];
        for k in (i + 1)..n {
            sum -= l[k][i] * x[k];
        }
        x[i] = sum / l[i][i];
    }
    Ok(x)
}

fn solve_pipe_network_gga(net: &PipeNetworkInput) -> Result<PipeNetworkOutput, String> {
    if net.nodes.is_empty() || net.nodes.len() > MAX_PIPE_NODES {
        return Err(format!("pipe_network.nodes must have 1..={MAX_PIPE_NODES} items"));
    }
    if net.links.is_empty() || net.links.len() > MAX_PIPE_LINKS {
        return Err(format!("pipe_network.links must have 1..={MAX_PIPE_LINKS} items"));
    }
    if net.max_iterations == 0 || net.max_iterations > 200 {
        return Err("pipe_network.max_iterations must be in 1..=200".to_string());
    }

    let mut node_idx = BTreeMap::new();
    let mut is_res = Vec::with_capacity(net.nodes.len());
    let mut fixed_head = Vec::with_capacity(net.nodes.len());
    let mut demands = Vec::with_capacity(net.nodes.len());
    let mut junc_map = vec![None; net.nodes.len()];
    let mut junc_ids = Vec::new();

    for (idx, n) in net.nodes.iter().enumerate() {
        let id = check_non_empty_str(&format!("pipe_network.nodes[{idx}].id"), &n.id, MAX_ID_CHARS)?;
        if node_idx.insert(id.clone(), idx).is_some() {
            return Err(format!("duplicate pipe node id '{id}'"));
        }
        match n.kind.trim().to_lowercase().as_str() {
            "reservoir" => {
                let h = n.fixed_head_m.ok_or_else(|| format!("reservoir '{id}' requires fixed_head_m"))?;
                check_finite_range(&format!("nodes[{idx}].fixed_head_m"), h, -500.0, 5000.0)?;
                is_res.push(true);
                fixed_head.push(h);
                demands.push(0.0);
            }
            "junction" => {
                let q = check_finite_range(&format!("nodes[{idx}].demand_m3_s"), n.demand_m3_s, -10.0, 10.0)?;
                is_res.push(false);
                fixed_head.push(0.0);
                demands.push(q);
                junc_map[idx] = Some(junc_ids.len());
                junc_ids.push((idx, id));
            }
            _ => return Err(format!("pipe_network.nodes[{idx}].kind must be 'reservoir' or 'junction'")),
        }
    }

    if !is_res.iter().any(|&r| r) {
        return Err("NoFixedHeadNode: pipe network requires at least one reservoir".to_string());
    }
    if junc_ids.is_empty() {
        return Err("pipe network requires at least one junction".to_string());
    }

    enum LinkSpec {
        Pipe { len: f64, dia: f64, rough: f64, minor_k: f64 },
        Pump { a: f64, b: f64, c: f64 },
    }
    struct ParsedLink {
        id: String,
        u: usize,
        v: usize,
        spec: LinkSpec,
    }

    let mut link_ids = BTreeSet::new();
    let mut links = Vec::with_capacity(net.links.len());
    let mut adj = vec![Vec::new(); net.nodes.len()];
    for (idx, l) in net.links.iter().enumerate() {
        let id = check_non_empty_str(&format!("pipe_network.links[{idx}].id"), &l.id, MAX_ID_CHARS)?;
        if !link_ids.insert(id.clone()) {
            return Err(format!("duplicate pipe link id '{id}'"));
        }
        let u =
            *node_idx.get(l.from_node.trim()).ok_or_else(|| format!("pipe_network.links[{idx}].from_node '{}' not found", l.from_node))?;
        let v = *node_idx.get(l.to_node.trim()).ok_or_else(|| format!("pipe_network.links[{idx}].to_node '{}' not found", l.to_node))?;
        if u == v {
            return Err(format!("pipe_network.links[{idx}] self-loop is not permitted"));
        }
        adj[u].push(v);
        adj[v].push(u);
        let spec = match l.kind.trim().to_lowercase().as_str() {
            "pipe" => {
                let len = check_finite_gt(
                    &format!("links[{idx}].length_m"),
                    l.length_m.ok_or_else(|| format!("pipe '{id}' requires length_m"))?,
                    0.0,
                    100_000.0,
                )?;
                let dia_mm = check_finite_gt(
                    &format!("links[{idx}].diameter_mm"),
                    l.diameter_mm.ok_or_else(|| format!("pipe '{id}' requires diameter_mm"))?,
                    1.0,
                    10_000.0,
                )?;
                let rough_mm = check_finite_range(&format!("links[{idx}].roughness_mm"), l.roughness_mm, 0.0, 50.0)?;
                let minor_k = check_finite_range(&format!("links[{idx}].minor_loss_k"), l.minor_loss_k, 0.0, 1000.0)?;
                LinkSpec::Pipe { len, dia: dia_mm * 1e-3, rough: rough_mm * 1e-3, minor_k }
            }
            "pump" => {
                let a = check_finite_gt(
                    &format!("links[{idx}].pump_a_m"),
                    l.pump_a_m.ok_or_else(|| format!("pump '{id}' requires pump_a_m"))?,
                    0.0,
                    1000.0,
                )?;
                let b = check_finite_gt(
                    &format!("links[{idx}].pump_b_coeff"),
                    l.pump_b_coeff.ok_or_else(|| format!("pump '{id}' requires pump_b_coeff"))?,
                    0.0,
                    1e9,
                )?;
                let c = check_finite_gt(
                    &format!("links[{idx}].pump_c_exp"),
                    l.pump_c_exp.ok_or_else(|| format!("pump '{id}' requires pump_c_exp"))?,
                    0.0,
                    10.0,
                )?;
                LinkSpec::Pump { a, b, c }
            }
            _ => return Err(format!("pipe_network.links[{idx}].kind must be 'pipe' or 'pump'")),
        };
        links.push(ParsedLink { id, u, v, spec });
    }

    // Verify every connected component contains >= 1 reservoir
    let mut visited = vec![false; net.nodes.len()];
    for start in 0..net.nodes.len() {
        if visited[start] {
            continue;
        }
        let mut q_bfs = VecDeque::new();
        q_bfs.push_back(start);
        visited[start] = true;
        let mut has_res = false;
        while let Some(cur) = q_bfs.pop_front() {
            if is_res[cur] {
                has_res = true;
            }
            for &nxt in &adj[cur] {
                if !visited[nxt] {
                    visited[nxt] = true;
                    q_bfs.push_back(nxt);
                }
            }
        }
        if !has_res {
            return Err("DisconnectedComponent: every connected component requires at least one fixed-head reservoir".to_string());
        }
    }

    let nj = junc_ids.len();
    let nl = links.len();
    let nu_water = 1.004e-6_f64;
    let g_acc = 9.80665_f64;
    let pi = std::f64::consts::PI;

    let mut q_flow = vec![0.02_f64; nl];
    let mut heads_j = vec![0.0_f64; nj];
    let mut converged = false;
    let mut iters_done = 0usize;
    let mut max_mass_res = f64::INFINITY;

    for iter in 1..=net.max_iterations {
        iters_done = iter;
        let mut hl = vec![0.0_f64; nl];
        let mut g_diag = vec![0.0_f64; nl];

        for (k, link) in links.iter().enumerate() {
            let qk = q_flow[k];
            match link.spec {
                LinkSpec::Pipe { len, dia, rough, minor_k } => {
                    let area = 0.25 * pi * dia * dia;
                    let vel = qk.abs() / area;
                    let re = (vel * dia) / nu_water;
                    if re < 1.0 {
                        let r_lin = (128.0 * nu_water * len) / (pi * g_acc * dia.powi(4));
                        hl[k] = r_lin * qk;
                        g_diag[k] = r_lin.max(1e-6);
                    } else {
                        let f = darcy_friction_3_regime(re, rough / dia);
                        let r_quad = (8.0 * f * len) / (pi * pi * g_acc * dia.powi(5)) + (8.0 * minor_k) / (pi * pi * g_acc * dia.powi(4));
                        hl[k] = r_quad * qk * qk.abs();
                        g_diag[k] = (2.0 * r_quad * qk.abs()).max(1e-6);
                    }
                }
                LinkSpec::Pump { a, b, c } => {
                    let q_pos = qk.max(1e-6);
                    let hp = a - b * q_pos.powf(c);
                    hl[k] = -hp;
                    let raw_g = b * c * q_pos.powf(c - 1.0);
                    g_diag[k] = if raw_g.is_finite() { raw_g.clamp(1e-6, 1e12) } else { 1e12 };
                }
            }
        }

        // Assemble SPD A_sys = A21 * D^-1 * A12 and RHS
        // Convention: for link k from u -> v, A12(k, u) = -1, A12(k, v) = +1 so h_L = H_u - H_v => h_L + A12*H + A10*H0 = 0
        // Continuity at junction i: sum_{v==i} Q_k - sum_{u==i} Q_k = q_i  => A21 = A12^T, A21 * Q = q
        let mut a_sys = vec![vec![0.0_f64; nj]; nj];
        let mut rhs = vec![0.0_f64; nj];
        for (ji, &(node_i, _)) in junc_ids.iter().enumerate() {
            rhs[ji] = -demands[node_i];
        }

        for (k, link) in links.iter().enumerate() {
            let inv_g = 1.0 / g_diag[k];
            let mut a10_h0 = 0.0;
            if is_res[link.u] {
                a10_h0 -= fixed_head[link.u];
            }
            if is_res[link.v] {
                a10_h0 += fixed_head[link.v];
            }
            let term = a10_h0 + hl[k] - g_diag[k] * q_flow[k];
            let ju = junc_map[link.u];
            let jv = junc_map[link.v];
            if let Some(iu) = ju {
                a_sys[iu][iu] += inv_g;
                rhs[iu] -= -inv_g * term;
            }
            if let Some(iv) = jv {
                a_sys[iv][iv] += inv_g;
                rhs[iv] -= inv_g * term;
            }
            if let (Some(iu), Some(iv)) = (ju, jv) {
                a_sys[iu][iv] -= inv_g;
                a_sys[iv][iu] -= inv_g;
            }
        }

        heads_j = cholesky_solve(&a_sys, &rhs)?;

        let mut max_dq = 0.0_f64;
        let mut sum_q = 0.0_f64;
        for (k, link) in links.iter().enumerate() {
            let hu = if is_res[link.u] { fixed_head[link.u] } else { heads_j[junc_map[link.u].unwrap_or(0)] };
            let hv = if is_res[link.v] { fixed_head[link.v] } else { heads_j[junc_map[link.v].unwrap_or(0)] };
            let energy_res = hl[k] + (hv - hu);
            let mut q_new = q_flow[k] - energy_res / g_diag[k];
            if matches!(link.spec, LinkSpec::Pump { .. }) && q_new < 1e-6 {
                q_new = 1e-6;
            }
            max_dq = max_dq.max((q_new - q_flow[k]).abs());
            q_flow[k] = q_new;
            sum_q += q_new.abs();
        }

        let mut mass_res = vec![0.0_f64; nj];
        for (k, link) in links.iter().enumerate() {
            if let Some(iu) = junc_map[link.u] {
                mass_res[iu] -= q_flow[k];
            }
            if let Some(iv) = junc_map[link.v] {
                mass_res[iv] += q_flow[k];
            }
        }
        max_mass_res = 0.0;
        for (ji, &(node_i, _)) in junc_ids.iter().enumerate() {
            let r = (mass_res[ji] - demands[node_i]).abs();
            if r > max_mass_res {
                max_mass_res = r;
            }
        }
        let rel_dq = max_dq / sum_q.max(1e-9);
        if max_mass_res <= 1e-7 && rel_dq <= 1e-6 {
            converged = true;
            break;
        }
    }

    let mut junction_heads_m = BTreeMap::new();
    for (ji, (_, id)) in junc_ids.iter().enumerate() {
        junction_heads_m.insert(id.clone(), round3(heads_j[ji]));
    }
    let mut link_flows_m3_s = BTreeMap::new();
    let mut link_velocities_m_s = BTreeMap::new();
    for (k, link) in links.iter().enumerate() {
        link_flows_m3_s.insert(link.id.clone(), round6(q_flow[k]));
        let vel = match link.spec {
            LinkSpec::Pipe { dia, .. } => q_flow[k].abs() / (0.25 * pi * dia * dia),
            LinkSpec::Pump { .. } => 0.0,
        };
        link_velocities_m_s.insert(link.id.clone(), round3(vel));
    }

    Ok(PipeNetworkOutput {
        converged,
        iterations: iters_done,
        max_mass_residual_m3_s: max_mass_res,
        junction_heads_m,
        link_flows_m3_s,
        link_velocities_m_s,
    })
}

fn altshul_tsal_f(re: f64, eps_m: f64, dh_m: f64) -> f64 {
    let f_prime = 0.11 * ((eps_m / dh_m) + (68.0 / re.max(100.0))).powf(0.25);
    if f_prime >= 0.018 { f_prime } else { 0.85 * f_prime + 0.0028 }
}

fn solve_duct_tree_ashrae(tree: &DuctTreeInput) -> Result<DuctTreeOutput, String> {
    if tree.segments.is_empty() || tree.segments.len() > MAX_DUCT_SEGS {
        return Err(format!("duct_tree.segments must have 1..={MAX_DUCT_SEGS} items"));
    }
    let target_dp_m = check_finite_gt("duct_tree.target_dp_per_m_pa", tree.target_dp_per_m_pa, 0.05, 20.0)?;
    let max_main_v = check_finite_gt("duct_tree.max_main_vel_m_s", tree.max_main_vel_m_s, 0.5, 30.0)?;
    let max_branch_v = check_finite_gt("duct_tree.max_branch_vel_m_s", tree.max_branch_vel_m_s, 0.5, 30.0)?;
    let inc_mm = check_finite_gt("duct_tree.increment_mm", tree.increment_mm, 1.0, 200.0)?;

    let rho = 1.204_f64;
    let nu = 1.516e-5_f64;
    let eps = 0.00009_f64;
    let pi = std::f64::consts::PI;

    let mut id_to_idx = BTreeMap::new();
    for (idx, seg) in tree.segments.iter().enumerate() {
        let id = check_non_empty_str(&format!("duct_tree.segments[{idx}].id"), &seg.id, MAX_ID_CHARS)?;
        if id_to_idx.insert(id.clone(), idx).is_some() {
            return Err(format!("duplicate duct segment id '{id}'"));
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); tree.segments.len()];
    let mut roots = Vec::new();
    for (idx, seg) in tree.segments.iter().enumerate() {
        if let Some(pid) = &seg.parent_id {
            let pid_clean = check_non_empty_str(&format!("duct_tree.segments[{idx}].parent_id"), pid, MAX_ID_CHARS)?;
            let &p_idx = id_to_idx.get(&pid_clean).ok_or_else(|| format!("duct_tree.segments[{idx}].parent_id '{pid_clean}' not found"))?;
            if p_idx == idx {
                return Err(format!("duct segment '{}' cannot be its own parent", seg.id));
            }
            children[p_idx].push(idx);
        } else {
            roots.push(idx);
        }
    }
    if roots.is_empty() {
        return Err("duct_tree must contain at least one root segment (parent_id: null)".to_string());
    }

    // Verify acyclicity via BFS from roots
    let mut visited_count = 0usize;
    let mut bfs = VecDeque::new();
    let mut seen = vec![false; tree.segments.len()];
    for &r in &roots {
        seen[r] = true;
        bfs.push_back(r);
    }
    while let Some(u) = bfs.pop_front() {
        visited_count += 1;
        for &c in &children[u] {
            if seen[c] {
                return Err("duct_tree contains a cycle".to_string());
            }
            seen[c] = true;
            bfs.push_back(c);
        }
    }
    if visited_count != tree.segments.len() {
        return Err("duct_tree contains a disconnected cycle".to_string());
    }

    let mut sized = Vec::with_capacity(tree.segments.len());
    let mut seg_dp = vec![0.0_f64; tree.segments.len()];
    let mut seg_vel_p = vec![0.0_f64; tree.segments.len()];

    for (idx, seg) in tree.segments.iter().enumerate() {
        let id = seg.id.trim().to_string();
        let q = check_finite_gt(&format!("duct_tree.segments[{idx}].flow_m3_s"), seg.flow_m3_s, 0.0, 500.0)?;
        let len = check_finite_gt(&format!("duct_tree.segments[{idx}].length_m"), seg.length_m, 0.0, 5000.0)?;
        let c0 = check_finite_range(&format!("duct_tree.segments[{idx}].fitting_c0"), seg.fitting_c0, 0.0, 50.0)?;
        let term_dp = check_finite_range(&format!("duct_tree.segments[{idx}].terminal_dp_pa"), seg.terminal_dp_pa, 0.0, 5000.0)?;
        let v_cap = match seg.kind.trim().to_lowercase().as_str() {
            "main" => max_main_v,
            "branch" => max_branch_v,
            _ => return Err(format!("duct_tree.segments[{idx}].kind must be 'main' or 'branch'")),
        };
        let shape_norm = seg.shape.trim().to_lowercase();
        if !matches!(shape_norm.as_str(), "round" | "rectangular") {
            return Err(format!("duct_tree.segments[{idx}].shape must be 'round' or 'rectangular'"));
        }
        let ar_target = check_finite_range(&format!("duct_tree.segments[{idx}].target_aspect_ratio"), seg.target_aspect_ratio, 1.0, 4.0)?;

        // Solve minimum diameter for velocity cap and equal-friction target
        let d_min_vel = (4.0 * q / (pi * v_cap)).sqrt();
        let mut d_m = d_min_vel.max(0.10);
        for _ in 0..20 {
            let v = q / (0.25 * pi * d_m * d_m);
            let re = v * d_m / nu;
            let f = altshul_tsal_f(re, eps, d_m);
            let d_req = (8.0 * f * rho * q * q / (pi * pi * target_dp_m)).powf(0.2);
            d_m = d_req.max(d_min_vel);
        }
        let d_snapped_mm = ((d_m * 1000.0) / inc_mm).ceil() * inc_mm;
        let (final_de_mm, width_mm, height_mm, area_m2) = if shape_norm == "round" {
            let d_final = d_snapped_mm * 1e-3;
            (d_snapped_mm, None, None, 0.25 * pi * d_final * d_final)
        } else {
            // Huebscher: De = 1.30 * (a*b)^0.625 / (a+b)^0.25; with a = ar * b => b = De / (1.30 * ar^0.625 / (ar+1)^0.25)
            let factor = 1.30 * ar_target.powf(0.625) / (ar_target + 1.0).powf(0.25);
            let b_raw = d_snapped_mm / factor;
            let mut b_mm = (b_raw / inc_mm).ceil() * inc_mm;
            let mut a_mm = ((b_mm * ar_target) / inc_mm).ceil() * inc_mm;
            if a_mm / b_mm > 4.0 {
                a_mm = (4.0 * b_mm / inc_mm).floor() * inc_mm;
            }
            // Ensure velocity cap honored after snapping (bounded iterations & max duct dimension)
            const MAX_RECT_STEPS: usize = 5000;
            const MAX_DUCT_MM: f64 = 10_000.0;
            let mut steps = 0usize;
            while q / ((a_mm * 1e-3) * (b_mm * 1e-3)) > v_cap {
                steps += 1;
                b_mm += inc_mm;
                a_mm = ((b_mm * ar_target) / inc_mm).ceil() * inc_mm;
                if a_mm / b_mm > 4.0 {
                    a_mm = (4.0 * b_mm / inc_mm).floor() * inc_mm;
                }
                if steps >= MAX_RECT_STEPS || a_mm > MAX_DUCT_MM || b_mm > MAX_DUCT_MM {
                    return Err(format!(
                        "duct_tree.segments[{idx}] ('{id}') exceeds maximum rectangular duct dimension ({MAX_DUCT_MM:.0} mm) for velocity cap"
                    ));
                }
            }
            let de_actual = 1.30 * (a_mm * b_mm).powf(0.625) / (a_mm + b_mm).powf(0.25);
            (de_actual, Some(a_mm), Some(b_mm), (a_mm * 1e-3) * (b_mm * 1e-3))
        };

        let de_m = final_de_mm * 1e-3;
        let vel = q / area_m2;
        // ASHRAE Ch. 21 Huebscher equivalent-diameter equal-friction velocity for straight duct friction loss
        let v_eq = 4.0 * q / (pi * de_m * de_m);
        let re_eq = v_eq * de_m / nu;
        let f = altshul_tsal_f(re_eq, eps, de_m);
        let vp_eq = 0.5 * rho * v_eq * v_eq;
        let vp = 0.5 * rho * vel * vel;
        let straight_dp = f * (len / de_m) * vp_eq;
        let fitting_dp = c0 * vp;
        let total_dp = straight_dp + fitting_dp + term_dp;
        seg_dp[idx] = total_dp;
        seg_vel_p[idx] = vp;

        sized.push(SizedDuctSegmentOutput {
            id,
            shape: shape_norm,
            equiv_diameter_mm: round3(final_de_mm),
            width_mm,
            height_mm,
            velocity_m_s: round3(vel),
            friction_factor: round4(f),
            straight_dp_pa: round3(straight_dp),
            fitting_dp_pa: round3(fitting_dp),
            total_segment_dp_pa: round3(total_dp),
        });
    }

    // Compute all root-to-leaf paths
    let mut leaf_paths: Vec<(Vec<String>, f64, f64)> = Vec::new();
    let mut stack: Vec<(usize, Vec<String>, f64, f64)> = Vec::new();
    for &r in &roots {
        stack.push((r, vec![sized[r].id.clone()], seg_dp[r], seg_vel_p[r]));
    }
    while let Some((u, path, acc_dp, root_vp)) = stack.pop() {
        if children[u].is_empty() {
            leaf_paths.push((path, acc_dp, root_vp));
        } else {
            for &c in &children[u] {
                let mut next_path = path.clone();
                next_path.push(sized[c].id.clone());
                stack.push((c, next_path, acc_dp + seg_dp[c], root_vp));
            }
        }
    }

    let mut critical_run = Vec::new();
    let mut max_pt = 0.0_f64;
    let mut crit_root_vp = 0.0_f64;
    let mut leaf_path_losses_pa = BTreeMap::new();
    for (path, pt, r_vp) in &leaf_paths {
        if let Some(leaf_id) = path.last() {
            leaf_path_losses_pa.insert(leaf_id.clone(), round3(*pt));
        }
        if *pt > max_pt {
            max_pt = *pt;
            critical_run = path.clone();
            crit_root_vp = *r_vp;
        }
    }

    let mut balancing_damper_dp_pa = BTreeMap::new();
    for (leaf_id, &pt) in &leaf_path_losses_pa {
        balancing_damper_dp_pa.insert(leaf_id.clone(), round3((max_pt - pt).max(0.0)));
    }
    let fan_static = (max_pt - crit_root_vp).max(0.0);

    Ok(DuctTreeOutput {
        sized_segments: sized,
        critical_index_run: critical_run,
        fan_total_pressure_pa: round3(max_pt),
        fan_static_pressure_pa: round3(fan_static),
        leaf_path_losses_pa,
        balancing_damper_dp_pa,
    })
}

pub fn compute_mep_gga_duct_audit(req: &MepGgaDuctAuditRequest) -> Result<MepGgaDuctAuditResponse, String> {
    let system_name = check_non_empty_str("system_name", &req.system_name, MAX_NAME_CHARS)?;
    if req.pipe_network.is_none() && req.duct_tree.is_none() {
        return Err("at least one of pipe_network or duct_tree must be provided".to_string());
    }
    let pipe_result = match &req.pipe_network {
        Some(net) => Some(solve_pipe_network_gga(net)?),
        None => None,
    };
    let duct_result = match &req.duct_tree {
        Some(tree) => Some(solve_duct_tree_ashrae(tree)?),
        None => None,
    };
    let md = format!(
        "### MEP Hydraulics (GGA) & ASHRAE Ch. 21 Duct Audit — {system_name}\n- Pipe GGA solved: `{}` | Duct tree sized: `{}`",
        pipe_result.as_ref().is_some_and(|p| p.converged),
        duct_result.is_some()
    );
    Ok(MepGgaDuctAuditResponse { system_name, pipe_result, duct_result, markdown_summary: md })
}

pub async fn api_mep_gga_duct_audit(State(state): State<StudioState>, headers: HeaderMap, Json(raw): Json<serde_json::Value>) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: MepGgaDuctAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_mep_gga_duct_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "MEP audit task panicked" })),
    }
}

// ============================================================================
// #158 Parametric Geometric Constraint Solver Audit
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricElementInput {
    pub id: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricConstraintInput {
    pub id: String,
    pub kind: String, // "pin" | "align" | "offset" | "locked_dimension" | "equality_chain" | "dimension_size"
    #[serde(default)]
    pub axis: Option<String>, // "x" | "y" | "z"
    #[serde(default)]
    pub face: Option<String>, // "min" | "center" | "max"
    #[serde(default)]
    pub reference_id: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub element_ids: Vec<String>,
    #[serde(default)]
    pub value_m: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParametricConstraintsAuditRequest {
    pub model_name: String,
    pub elements: Vec<ParametricElementInput>,
    pub constraints: Vec<ParametricConstraintInput>,
    #[serde(default = "default_constraint_max_iter")]
    pub max_iterations: usize,
    #[serde(default = "default_constraint_tol")]
    pub tolerance_m: f64,
    #[serde(default = "default_constraint_damping")]
    pub damping: f64,
}

fn default_constraint_max_iter() -> usize {
    100
}
fn default_constraint_tol() -> f64 {
    1e-4
}
fn default_constraint_damping() -> f64 {
    0.8
}

#[derive(Debug, Clone, Serialize)]
pub struct SolvedElementOutput {
    pub id: String,
    pub min_m: [f64; 3],
    pub max_m: [f64; 3],
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConstraintConflictOutput {
    pub constraint_id: String,
    pub residual_m: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParametricConstraintsAuditResponse {
    pub model_name: String,
    pub converged: bool,
    pub iterations: usize,
    pub max_residual_m: f64,
    pub elements: Vec<SolvedElementOutput>,
    pub conflicts: Vec<ConstraintConflictOutput>,
    pub markdown_summary: String,
}

fn parse_axis(field: &str, raw: Option<&str>) -> Result<usize, String> {
    match raw.map(|s| s.trim().to_lowercase()).as_deref() {
        Some("x") => Ok(0),
        Some("y") => Ok(1),
        Some("z") => Ok(2),
        _ => Err(format!("{field} must be 'x', 'y', or 'z'")),
    }
}

fn parse_face(field: &str, raw: Option<&str>) -> Result<usize, String> {
    match raw.map(|s| s.trim().to_lowercase()).as_deref() {
        Some("min") => Ok(0),
        Some("center") | None => Ok(1),
        Some("max") => Ok(2),
        _ => Err(format!("{field} must be 'min', 'center', or 'max'")),
    }
}

fn face_coord(min_v: f64, max_v: f64, face: usize) -> f64 {
    match face {
        0 => min_v,
        2 => max_v,
        _ => 0.5 * (min_v + max_v),
    }
}

pub fn compute_parametric_constraints_audit(req: &ParametricConstraintsAuditRequest) -> Result<ParametricConstraintsAuditResponse, String> {
    let model_name = check_non_empty_str("model_name", &req.model_name, MAX_NAME_CHARS)?;
    if req.elements.is_empty() || req.elements.len() > MAX_CONSTRAINT_ELEMS {
        return Err(format!("elements must contain 1..={MAX_CONSTRAINT_ELEMS} items"));
    }
    if req.constraints.is_empty() || req.constraints.len() > MAX_CONSTRAINTS {
        return Err(format!("constraints must contain 1..={MAX_CONSTRAINTS} items"));
    }
    if req.max_iterations == 0 || req.max_iterations > 500 {
        return Err("max_iterations must be in 1..=500".to_string());
    }
    let tol = check_finite_range("tolerance_m", req.tolerance_m, 1e-6, 0.05)?;
    let damping = check_finite_range("damping", req.damping, 0.1, 1.0)?;

    let mut id_to_idx = BTreeMap::new();
    let mut mins = Vec::with_capacity(req.elements.len());
    let mut maxs = Vec::with_capacity(req.elements.len());
    let mut elem_ids = Vec::with_capacity(req.elements.len());

    for (idx, e) in req.elements.iter().enumerate() {
        let id = check_non_empty_str(&format!("elements[{idx}].id"), &e.id, MAX_ID_CHARS)?;
        if id_to_idx.insert(id.clone(), idx).is_some() {
            return Err(format!("duplicate element id '{id}'"));
        }
        for ax in 0..3 {
            check_finite_range(&format!("elements[{idx}].min_m[{ax}]"), e.min_m[ax], -10_000.0, 10_000.0)?;
            check_finite_range(&format!("elements[{idx}].max_m[{ax}]"), e.max_m[ax], -10_000.0, 10_000.0)?;
            let sz = e.max_m[ax] - e.min_m[ax];
            if sz < 0.01 || sz > 500.0 {
                return Err(format!("elements[{idx}] size along axis {ax} must be in [0.01, 500.0] m"));
            }
        }
        mins.push(e.min_m);
        maxs.push(e.max_m);
        elem_ids.push(id);
    }

    enum ParsedConstraint {
        Pin { id: String },
        Align { id: String, axis: usize, face: usize, r: usize, t: usize },
        Offset { id: String, axis: usize, face: usize, r: usize, t: usize, offset: f64 },
        LockedDim { id: String, axis: usize, a: usize, b: usize, dist: f64 },
        EqChain { id: String, axis: usize, elems: Vec<usize> },
        DimSize { id: String, axis: usize, target: usize, size: f64 },
    }

    let mut seen_cids = BTreeSet::new();
    let mut parsed = Vec::with_capacity(req.constraints.len());
    let mut pinned = vec![false; req.elements.len()];

    for (idx, c) in req.constraints.iter().enumerate() {
        let cid = check_non_empty_str(&format!("constraints[{idx}].id"), &c.id, MAX_ID_CHARS)?;
        if !seen_cids.insert(cid.clone()) {
            return Err(format!("duplicate constraint id '{cid}'"));
        }
        let kind = c.kind.trim().to_lowercase();
        let get_elem = |field: &str, opt: Option<&str>| -> Result<usize, String> {
            let raw = opt.ok_or_else(|| format!("constraints[{idx}].{field} is required"))?;
            id_to_idx.get(raw.trim()).copied().ok_or_else(|| format!("constraints[{idx}].{field} '{}' not found", raw))
        };
        match kind.as_str() {
            "pin" => {
                let t = get_elem("target_id", c.target_id.as_deref())?;
                pinned[t] = true;
                parsed.push(ParsedConstraint::Pin { id: cid });
            }
            "align" => {
                let axis = parse_axis(&format!("constraints[{idx}].axis"), c.axis.as_deref())?;
                let face = parse_face(&format!("constraints[{idx}].face"), c.face.as_deref())?;
                let r = get_elem("reference_id", c.reference_id.as_deref())?;
                let t = get_elem("target_id", c.target_id.as_deref())?;
                if r == t {
                    return Err(format!("constraints[{idx}] align cannot be self-referential"));
                }
                parsed.push(ParsedConstraint::Align { id: cid, axis, face, r, t });
            }
            "offset" => {
                let axis = parse_axis(&format!("constraints[{idx}].axis"), c.axis.as_deref())?;
                let face = parse_face(&format!("constraints[{idx}].face"), c.face.as_deref())?;
                let r = get_elem("reference_id", c.reference_id.as_deref())?;
                let t = get_elem("target_id", c.target_id.as_deref())?;
                if r == t {
                    return Err(format!("constraints[{idx}] offset cannot be self-referential"));
                }
                let val = check_finite_range(
                    &format!("constraints[{idx}].value_m"),
                    c.value_m.ok_or_else(|| format!("constraints[{idx}].value_m is required for offset"))?,
                    -10_000.0,
                    10_000.0,
                )?;
                parsed.push(ParsedConstraint::Offset { id: cid, axis, face, r, t, offset: val });
            }
            "locked_dimension" => {
                let axis = parse_axis(&format!("constraints[{idx}].axis"), c.axis.as_deref())?;
                let a = get_elem("reference_id", c.reference_id.as_deref())?;
                let b = get_elem("target_id", c.target_id.as_deref())?;
                if a == b {
                    return Err(format!("constraints[{idx}] locked_dimension cannot be self-referential"));
                }
                let dist = check_finite_gt(
                    &format!("constraints[{idx}].value_m"),
                    c.value_m.ok_or_else(|| format!("constraints[{idx}].value_m is required for locked_dimension"))?,
                    0.0,
                    10_000.0,
                )?;
                parsed.push(ParsedConstraint::LockedDim { id: cid, axis, a, b, dist });
            }
            "equality_chain" => {
                let axis = parse_axis(&format!("constraints[{idx}].axis"), c.axis.as_deref())?;
                if c.element_ids.len() < 3 {
                    return Err(format!("constraints[{idx}] equality_chain requires >= 3 elements"));
                }
                let mut seen_e = BTreeSet::new();
                let mut elems = Vec::with_capacity(c.element_ids.len());
                for (ei, eid) in c.element_ids.iter().enumerate() {
                    let e_idx = id_to_idx
                        .get(eid.trim())
                        .copied()
                        .ok_or_else(|| format!("constraints[{idx}].element_ids[{ei}] '{eid}' not found"))?;
                    if !seen_e.insert(e_idx) {
                        return Err(format!("constraints[{idx}] equality_chain contains duplicate element '{eid}'"));
                    }
                    elems.push(e_idx);
                }
                parsed.push(ParsedConstraint::EqChain { id: cid, axis, elems });
            }
            "dimension_size" => {
                let axis = parse_axis(&format!("constraints[{idx}].axis"), c.axis.as_deref())?;
                let target = get_elem("target_id", c.target_id.as_deref())?;
                let size = check_finite_range(
                    &format!("constraints[{idx}].value_m"),
                    c.value_m.ok_or_else(|| format!("constraints[{idx}].value_m is required for dimension_size"))?,
                    0.01,
                    500.0,
                )?;
                parsed.push(ParsedConstraint::DimSize { id: cid, axis, target, size });
            }
            _ => {
                return Err(format!(
                    "constraints[{idx}].kind must be one of: pin, align, offset, locked_dimension, equality_chain, dimension_size"
                ));
            }
        }
    }

    let shift = |mins: &mut Vec<[f64; 3]>, maxs: &mut Vec<[f64; 3]>, idx: usize, ax: usize, delta: f64| {
        mins[idx][ax] += delta;
        maxs[idx][ax] += delta;
    };

    let mut iters_done = 0usize;
    for iter in 1..=req.max_iterations {
        iters_done = iter;
        let mut max_step = 0.0_f64;
        for c in &parsed {
            match c {
                ParsedConstraint::Pin { .. } => {}
                ParsedConstraint::DimSize { axis, target, size, .. } => {
                    if !pinned[*target] {
                        let cur = maxs[*target][*axis] - mins[*target][*axis];
                        let diff = *size - cur;
                        let step = damping * diff;
                        let center = 0.5 * (mins[*target][*axis] + maxs[*target][*axis]);
                        let new_sz = cur + step;
                        mins[*target][*axis] = center - 0.5 * new_sz;
                        maxs[*target][*axis] = center + 0.5 * new_sz;
                        max_step = max_step.max(diff.abs());
                    }
                }
                ParsedConstraint::Align { axis, face, r, t, .. } => {
                    let fr = face_coord(mins[*r][*axis], maxs[*r][*axis], *face);
                    let ft = face_coord(mins[*t][*axis], maxs[*t][*axis], *face);
                    let err = fr - ft;
                    if !pinned[*t] {
                        shift(&mut mins, &mut maxs, *t, *axis, damping * err);
                    } else if !pinned[*r] {
                        shift(&mut mins, &mut maxs, *r, *axis, -damping * err);
                    }
                    max_step = max_step.max(err.abs());
                }
                ParsedConstraint::Offset { axis, face, r, t, offset, .. } => {
                    let fr = face_coord(mins[*r][*axis], maxs[*r][*axis], *face);
                    let ft = face_coord(mins[*t][*axis], maxs[*t][*axis], *face);
                    let err = (fr + *offset) - ft;
                    if !pinned[*t] {
                        shift(&mut mins, &mut maxs, *t, *axis, damping * err);
                    } else if !pinned[*r] {
                        shift(&mut mins, &mut maxs, *r, *axis, -damping * err);
                    }
                    max_step = max_step.max(err.abs());
                }
                ParsedConstraint::LockedDim { axis, a, b, dist, .. } => {
                    let ca = face_coord(mins[*a][*axis], maxs[*a][*axis], 1);
                    let cb = face_coord(mins[*b][*axis], maxs[*b][*axis], 1);
                    let sign = if cb >= ca { 1.0 } else { -1.0 };
                    let target_cb = ca + sign * *dist;
                    let err = target_cb - cb;
                    match (pinned[*a], pinned[*b]) {
                        (false, false) => {
                            shift(&mut mins, &mut maxs, *a, *axis, -0.5 * damping * err);
                            shift(&mut mins, &mut maxs, *b, *axis, 0.5 * damping * err);
                        }
                        (true, false) => shift(&mut mins, &mut maxs, *b, *axis, damping * err),
                        (false, true) => shift(&mut mins, &mut maxs, *a, *axis, -damping * err),
                        (true, true) => {}
                    }
                    max_step = max_step.max(err.abs());
                }
                ParsedConstraint::EqChain { axis, elems, .. } => {
                    let n = elems.len();
                    let c0 = face_coord(mins[elems[0]][*axis], maxs[elems[0]][*axis], 1);
                    let cn = face_coord(mins[elems[n - 1]][*axis], maxs[elems[n - 1]][*axis], 1);
                    let step_span = (cn - c0) / ((n - 1) as f64);
                    for (k, &ei) in elems.iter().enumerate().skip(1).take(n - 2) {
                        let target_c = c0 + (k as f64) * step_span;
                        let cur_c = face_coord(mins[ei][*axis], maxs[ei][*axis], 1);
                        let err = target_c - cur_c;
                        if !pinned[ei] {
                            shift(&mut mins, &mut maxs, ei, *axis, damping * err);
                        }
                        max_step = max_step.max(err.abs());
                    }
                }
            }
        }
        // Evaluate true post-sweep constraint residuals before early exit
        let mut sweep_max_res = 0.0_f64;
        for c in &parsed {
            let r = match c {
                ParsedConstraint::Pin { .. } => 0.0,
                ParsedConstraint::DimSize { axis, target, size, .. } => ((maxs[*target][*axis] - mins[*target][*axis]) - *size).abs(),
                ParsedConstraint::Align { axis, face, r, t, .. } => {
                    (face_coord(mins[*t][*axis], maxs[*t][*axis], *face) - face_coord(mins[*r][*axis], maxs[*r][*axis], *face)).abs()
                }
                ParsedConstraint::Offset { axis, face, r, t, offset, .. } => {
                    ((face_coord(mins[*t][*axis], maxs[*t][*axis], *face) - face_coord(mins[*r][*axis], maxs[*r][*axis], *face)) - *offset)
                        .abs()
                }
                ParsedConstraint::LockedDim { axis, a, b, dist, .. } => {
                    let ca = face_coord(mins[*a][*axis], maxs[*a][*axis], 1);
                    let cb = face_coord(mins[*b][*axis], maxs[*b][*axis], 1);
                    ((cb - ca).abs() - *dist).abs()
                }
                ParsedConstraint::EqChain { axis, elems, .. } => {
                    let n = elems.len();
                    let c0 = face_coord(mins[elems[0]][*axis], maxs[elems[0]][*axis], 1);
                    let cn = face_coord(mins[elems[n - 1]][*axis], maxs[elems[n - 1]][*axis], 1);
                    let step_span = (cn - c0) / ((n - 1) as f64);
                    let mut worst = 0.0_f64;
                    for (k, &ei) in elems.iter().enumerate().skip(1).take(n - 2) {
                        let target_c = c0 + (k as f64) * step_span;
                        let cur_c = face_coord(mins[ei][*axis], maxs[ei][*axis], 1);
                        worst = worst.max((target_c - cur_c).abs());
                    }
                    worst
                }
            };
            if r > sweep_max_res {
                sweep_max_res = r;
            }
        }
        if max_step <= tol && sweep_max_res <= tol {
            break;
        }
    }

    // Post-solve bounds guard
    for i in 0..mins.len() {
        for ax in 0..3 {
            if !mins[i][ax].is_finite() || !maxs[i][ax].is_finite() || mins[i][ax] < -10_000.0 || maxs[i][ax] > 10_000.0 {
                return Err(format!("post-solve coordinates for element '{}' exceeded +-10,000 m bounds", elem_ids[i]));
            }
        }
    }

    // Evaluate final residuals & conflicts
    let mut conflicts = Vec::new();
    let mut max_residual = 0.0_f64;
    for c in &parsed {
        let (cid, res, reason) = match c {
            ParsedConstraint::Pin { id, .. } => (id, 0.0, String::new()),
            ParsedConstraint::DimSize { id, axis, target, size } => {
                let r = ((maxs[*target][*axis] - mins[*target][*axis]) - *size).abs();
                (id, r, format!("DimensionSize residual {r:.5} m (element pinned or over-constrained)"))
            }
            ParsedConstraint::Align { id, axis, face, r, t } => {
                let res = (face_coord(mins[*t][*axis], maxs[*t][*axis], *face) - face_coord(mins[*r][*axis], maxs[*r][*axis], *face)).abs();
                (id, res, format!("Align residual {res:.5} m exceeds tolerance {tol:.6} m"))
            }
            ParsedConstraint::Offset { id, axis, face, r, t, offset } => {
                let res = ((face_coord(mins[*t][*axis], maxs[*t][*axis], *face) - face_coord(mins[*r][*axis], maxs[*r][*axis], *face))
                    - *offset)
                    .abs();
                (id, res, format!("Offset residual {res:.5} m exceeds tolerance {tol:.6} m"))
            }
            ParsedConstraint::LockedDim { id, axis, a, b, dist } => {
                let ca = face_coord(mins[*a][*axis], maxs[*a][*axis], 1);
                let cb = face_coord(mins[*b][*axis], maxs[*b][*axis], 1);
                let res = ((cb - ca).abs() - *dist).abs();
                (id, res, format!("LockedDimension residual {res:.5} m exceeds tolerance {tol:.6} m"))
            }
            ParsedConstraint::EqChain { id, axis, elems } => {
                let n = elems.len();
                let c0 = face_coord(mins[elems[0]][*axis], maxs[elems[0]][*axis], 1);
                let cn = face_coord(mins[elems[n - 1]][*axis], maxs[elems[n - 1]][*axis], 1);
                let step_span = (cn - c0) / ((n - 1) as f64);
                let mut worst = 0.0_f64;
                for (k, &ei) in elems.iter().enumerate().skip(1).take(n - 2) {
                    let target_c = c0 + (k as f64) * step_span;
                    let cur_c = face_coord(mins[ei][*axis], maxs[ei][*axis], 1);
                    worst = worst.max((target_c - cur_c).abs());
                }
                (id, worst, format!("EqualityChain residual {worst:.5} m exceeds tolerance {tol:.6} m"))
            }
        };
        if res > max_residual {
            max_residual = res;
        }
        if res > tol {
            conflicts.push(ConstraintConflictOutput { constraint_id: cid.clone(), residual_m: round6(res), reason });
        }
    }

    let converged = conflicts.is_empty();
    let elements: Vec<SolvedElementOutput> = elem_ids
        .into_iter()
        .enumerate()
        .map(|(i, id)| SolvedElementOutput {
            id,
            min_m: [round4(mins[i][0]), round4(mins[i][1]), round4(mins[i][2])],
            max_m: [round4(maxs[i][0]), round4(maxs[i][1]), round4(maxs[i][2])],
            pinned: pinned[i],
        })
        .collect();

    let md = format!(
        "### Parametric Constraint Solver Audit — {model_name}\n- Converged: `{converged}` in `{iters_done}` iterations | Conflicts: `{}`",
        conflicts.len()
    );

    Ok(ParametricConstraintsAuditResponse {
        model_name,
        converged,
        iterations: iters_done,
        max_residual_m: round6(max_residual),
        elements,
        conflicts,
        markdown_summary: md,
    })
}

pub async fn api_parametric_constraints_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: ParametricConstraintsAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_parametric_constraints_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "constraint audit task panicked" })),
    }
}

// ============================================================================
// #159 Cloud Worksharing Security & ISO 19650 / BCF .bcfzip Auditor
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JwtSecurityInput {
    pub alg: String,
    pub typ: String,
    #[serde(default)]
    pub secret_bytes_len: Option<usize>,
    #[serde(default)]
    pub rsa_modulus_bits: Option<usize>,
    pub expected_iss: String,
    pub token_iss: String,
    #[serde(default)]
    pub expected_aud: Option<String>,
    #[serde(default)]
    pub token_aud: Option<String>,
    pub now_unix: i64,
    pub exp_unix: i64,
    pub iat_unix: i64,
    #[serde(default)]
    pub nbf_unix: Option<i64>,
    #[serde(default)]
    pub jwk_public_key_used: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Iso19650SubmittalInput {
    pub current_state: String,
    pub target_state: String,
    pub actor_role: String,
    pub required_approvers: Vec<String>,
    pub approvals: BTreeMap<String, String>, // approver -> "approved" | "approved_with_comments" | "rejected"
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BcfZipEntryInput {
    pub name: String,
    pub compressed_bytes: u64,
    pub decompressed_bytes: u64,
    #[serde(default)]
    pub xml_snippet: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BcfZipAuditInput {
    pub bcf_version: String,
    pub total_compressed_bytes: u64,
    pub entries: Vec<BcfZipEntryInput>,
    #[serde(default)]
    pub clipping_plane_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudWorkshareSecurityAuditRequest {
    pub deployment_name: String,
    #[serde(default)]
    pub jwt_audit: Option<JwtSecurityInput>,
    #[serde(default)]
    pub ssrf_urls: Vec<String>,
    #[serde(default)]
    pub submittal_audit: Option<Iso19650SubmittalInput>,
    #[serde(default)]
    pub bcfzip_audit: Option<BcfZipAuditInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SsrfUrlVerdict {
    pub url: String,
    pub safe: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CloudWorkshareSecurityAuditResponse {
    pub deployment_name: String,
    pub overall_secure: bool,
    pub jwt_violations: Vec<String>,
    pub ssrf_verdicts: Vec<SsrfUrlVerdict>,
    pub submittal_allowed: Option<bool>,
    pub submittal_viewer_can_read_target: Option<bool>,
    pub submittal_violations: Vec<String>,
    pub bcfzip_violations: Vec<String>,
    pub markdown_summary: String,
}

fn is_blocked_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (o[0] == 100 && (64..=127).contains(&o[1])) // CGNAT
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // benchmark
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ssrf_ip(IpAddr::V4(v4));
            }
            let segs = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segs[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (segs[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || (segs[0] == 0 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 && segs[4] == 0xffff && segs[5] == 0) // IPv4-translated ::ffff:0:0:0/96
                || (segs[0] == 0 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0) // IPv4-compatible ::/96
                || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0) // NAT64 64:ff9b::/96
                || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001) // NAT64 local 64:ff9b:1::/48
                || segs[0] == 0x2002 // 6to4 2002::/16
                || (segs[0] == 0x2001 && segs[1] == 0x0000) // Teredo 2001:0000::/32
        }
    }
}

fn audit_ssrf_url(raw: &str) -> SsrfUrlVerdict {
    let url = raw.trim().to_string();
    let fail = |r: &str| SsrfUrlVerdict { url: url.clone(), safe: false, reason: Some(r.to_string()) };
    if url.is_empty() || url.chars().any(|c| c.is_control()) {
        return fail("empty URL or contains control characters");
    }
    if url.contains('\\') {
        return fail("URL contains backslash");
    }
    if url.contains('#') {
        return fail("URL contains fragment '#'");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return fail("webhook/OIDC target must use HTTPS");
    };
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty() {
        return fail("missing URL authority");
    }
    if authority.contains('@') {
        return fail("embedded credentials in URL authority are forbidden");
    }
    let (host, port_opt) = if authority.starts_with('[') {
        let Some((h, tail)) = authority.strip_prefix('[').and_then(|s| s.split_once(']')) else {
            return fail("malformed IPv6 host brackets");
        };
        let p = tail.strip_prefix(':');
        (h, p)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };
    if let Some(p_str) = port_opt {
        match p_str.parse::<u16>() {
            Ok(p) if p > 0 => {}
            _ => return fail("invalid TCP port"),
        }
    }
    if host.is_empty() || host.ends_with('.') {
        return fail("empty host or trailing dot forbidden");
    }
    if host.contains('%') {
        return fail("IPv6 zone IDs / percent-encoded hostnames are blocked");
    }
    let host_lc = host.to_lowercase();
    if host_lc == "localhost" || host_lc.ends_with(".localhost") || host_lc.ends_with(".local") || host_lc.ends_with(".internal") {
        return fail("internal/localhost hostname blocked");
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ssrf_ip(ip) {
            return fail("blocked private/loopback/link-local/metadata/transition IP address");
        }
    } else if host_lc.split('.').all(|seg| {
        !seg.is_empty()
            && (seg.chars().all(|c| c.is_ascii_digit())
                || seg.strip_prefix("0x").is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit())))
    }) {
        return fail("non-canonical decimal/octal/hex IPv4 literal blocked");
    }
    SsrfUrlVerdict { url, safe: true, reason: None }
}

pub fn compute_cloud_workshare_security_audit(
    req: &CloudWorkshareSecurityAuditRequest,
) -> Result<CloudWorkshareSecurityAuditResponse, String> {
    let deployment_name = check_non_empty_str("deployment_name", &req.deployment_name, MAX_NAME_CHARS)?;
    if req.jwt_audit.is_none() && req.ssrf_urls.is_empty() && req.submittal_audit.is_none() && req.bcfzip_audit.is_none() {
        return Err("at least one of jwt_audit, ssrf_urls, submittal_audit, or bcfzip_audit must be provided".to_string());
    }
    if req.ssrf_urls.len() > MAX_SSRF_URLS {
        return Err(format!("ssrf_urls exceeds maximum of {MAX_SSRF_URLS}"));
    }

    let mut overall_secure = true;
    let mut jwt_violations = Vec::new();
    if let Some(j) = &req.jwt_audit {
        let alg = check_non_empty_str("jwt_audit.alg", &j.alg, 32)?;
        let typ = check_non_empty_str("jwt_audit.typ", &j.typ, 32)?;
        let exp_iss = check_non_empty_str("jwt_audit.expected_iss", &j.expected_iss, 256)?;
        let tok_iss = check_non_empty_str("jwt_audit.token_iss", &j.token_iss, 256)?;
        if let Some(s) = j.secret_bytes_len
            && s > 4096
        {
            return Err("jwt_audit.secret_bytes_len exceeds 4096".to_string());
        }
        if let Some(bits) = j.rsa_modulus_bits
            && bits > 16384
        {
            return Err("jwt_audit.rsa_modulus_bits exceeds 16384".to_string());
        }
        if typ != "JWT" {
            jwt_violations.push(format!("JWT header typ must be 'JWT', got '{typ}'"));
        }
        match alg.as_str() {
            "HS256" => {
                if j.jwk_public_key_used {
                    jwt_violations.push("Algorithm confusion: HS256 cannot be verified against a JWK public key".to_string());
                }
                if j.secret_bytes_len.unwrap_or(0) < 32 {
                    jwt_violations.push("HS256 secret must be >= 32 bytes".to_string());
                }
            }
            "RS256" => {
                if j.rsa_modulus_bits.unwrap_or(0) < 2048 {
                    jwt_violations.push("RS256 RSA modulus must be >= 2048 bits".to_string());
                }
            }
            "ES256" => {}
            other => jwt_violations.push(format!("Disallowed JWT alg '{other}' (only HS256, RS256, ES256 allowed)")),
        }
        if tok_iss != exp_iss {
            jwt_violations.push("JWT issuer mismatch".to_string());
        }
        if let Some(exp_aud_raw) = &j.expected_aud {
            let exp_aud = check_non_empty_str("jwt_audit.expected_aud", exp_aud_raw, 256)?;
            match &j.token_aud {
                Some(tok_aud_raw) => {
                    let tok_aud = check_non_empty_str("jwt_audit.token_aud", tok_aud_raw, 256)?;
                    if tok_aud != exp_aud {
                        jwt_violations.push("JWT audience mismatch".to_string());
                    }
                }
                None => jwt_violations.push("JWT missing required aud claim".to_string()),
            }
        } else if let Some(tok_aud_raw) = &j.token_aud {
            let _ = check_non_empty_str("jwt_audit.token_aud", tok_aud_raw, 256)?;
        }
        if j.exp_unix <= j.iat_unix {
            jwt_violations.push("JWT exp must be strictly greater than iat (exp <= iat)".to_string());
        }
        if j.exp_unix <= j.now_unix {
            jwt_violations.push("JWT token is expired (exp <= now)".to_string());
        }
        if j.iat_unix > j.now_unix + 60 {
            jwt_violations.push("JWT iat exceeds 60s future clock skew".to_string());
        }
        if let Some(nbf) = j.nbf_unix {
            if nbf > j.exp_unix {
                jwt_violations.push("JWT nbf exceeds exp (nbf > exp)".to_string());
            }
            if nbf > j.now_unix {
                jwt_violations.push("JWT not valid yet (nbf > now)".to_string());
            }
        }
        if !jwt_violations.is_empty() {
            overall_secure = false;
        }
    }

    let mut ssrf_verdicts = Vec::with_capacity(req.ssrf_urls.len());
    for u in &req.ssrf_urls {
        if u.chars().count() > 512 {
            return Err("ssrf_urls entry exceeds 512 chars".to_string());
        }
        let v = audit_ssrf_url(u);
        if !v.safe {
            overall_secure = false;
        }
        ssrf_verdicts.push(v);
    }

    let mut submittal_violations = Vec::new();
    let (submittal_allowed, submittal_viewer_can_read_target) = if let Some(sub) = &req.submittal_audit {
        if sub.required_approvers.len() > 64 {
            return Err("submittal_audit.required_approvers exceeds 64 entries".to_string());
        }
        if sub.approvals.len() > 64 {
            return Err("submittal_audit.approvals exceeds 64 entries".to_string());
        }
        let mut seen_approvers = BTreeSet::new();
        for (idx, a) in sub.required_approvers.iter().enumerate() {
            let clean = check_non_empty_str(&format!("submittal_audit.required_approvers[{idx}]"), a, MAX_ID_CHARS)?;
            if !seen_approvers.insert(clean.clone()) {
                return Err(format!("duplicate required_approver '{clean}'"));
            }
        }
        for (k, v) in &sub.approvals {
            let _ = check_non_empty_str("submittal_audit.approvals key", k, MAX_ID_CHARS)?;
            if v.chars().count() > MAX_ID_CHARS {
                return Err("submittal_audit.approvals value exceeds 64 chars".to_string());
            }
        }
        let cur = sub.current_state.trim().to_lowercase();
        let tgt = sub.target_state.trim().to_lowercase();
        let role = sub.actor_role.trim().to_lowercase();
        if !matches!(cur.as_str(), "wip" | "shared" | "published" | "archived" | "rejected") {
            return Err("submittal_audit.current_state invalid".to_string());
        }
        if !matches!(tgt.as_str(), "wip" | "shared" | "published" | "archived" | "rejected") {
            return Err("submittal_audit.target_state invalid".to_string());
        }
        if !matches!(role.as_str(), "viewer" | "editor" | "admin") {
            return Err("submittal_audit.actor_role must be viewer, editor, or admin".to_string());
        }
        let valid_transition = matches!(
            (cur.as_str(), tgt.as_str()),
            ("wip", "shared") | ("shared", "published") | ("shared", "rejected") | ("rejected", "wip") | ("published", "archived")
        );
        if !valid_transition {
            submittal_violations.push(format!("Invalid ISO 19650 transition '{cur}' -> '{tgt}'"));
        }
        if role == "viewer" {
            submittal_violations.push("Viewer role cannot mutate or approve ISO 19650 submittals".to_string());
        }
        if tgt == "published" {
            if role != "admin" {
                submittal_violations.push("Only Admin may publish an ISO 19650 submittal".to_string());
            }
            if sub.required_approvers.is_empty() {
                submittal_violations.push("Publishing requires at least one required_approver".to_string());
            }
            for approver in &sub.required_approvers {
                let status = sub.approvals.get(approver).map(|s| s.trim().to_lowercase());
                if !matches!(status.as_deref(), Some("approved" | "approved_with_comments")) {
                    submittal_violations.push(format!("Required approver '{approver}' has not approved"));
                }
            }
        }
        let allowed = submittal_violations.is_empty();
        if !allowed {
            overall_secure = false;
        }
        let viewer_read = matches!(tgt.as_str(), "published" | "archived");
        (Some(allowed), Some(viewer_read))
    } else {
        (None, None)
    };

    let mut bcfzip_violations = Vec::new();
    if let Some(bcf) = &req.bcfzip_audit {
        let bcf_ver = check_non_empty_str("bcfzip_audit.bcf_version", &bcf.bcf_version, 16)?;
        if bcf.clipping_plane_count > 1000 {
            return Err("bcfzip_audit.clipping_plane_count exceeds 1000 input cap".to_string());
        }
        if bcf.entries.len() > MAX_BCF_ENTRIES_INPUT {
            return Err(format!("bcfzip_audit.entries exceeds {MAX_BCF_ENTRIES_INPUT} input cap"));
        }
        if !matches!(bcf_ver.as_str(), "2.1" | "3.0") {
            bcfzip_violations.push(format!("Unsupported BCF VersionId '{bcf_ver}' (expected '2.1' or '3.0')"));
        }
        if bcf.total_compressed_bytes > 16 * 1024 * 1024 {
            bcfzip_violations.push("BCF archive exceeds 16 MiB compressed cap".to_string());
        }
        if bcf.clipping_plane_count > 64 {
            bcfzip_violations.push("BCF viewpoint exceeds 64 ClippingPlanes cap".to_string());
        }
        let mut seen_names = BTreeSet::new();
        let mut total_decomp: u128 = 0;
        for (idx, entry) in bcf.entries.iter().enumerate() {
            let name = &entry.name;
            if name.chars().count() > 256 {
                return Err(format!("bcfzip_audit.entries[{idx}].name exceeds 256 chars"));
            }
            if let Some(xml) = &entry.xml_snippet
                && xml.chars().count() > 4096
            {
                return Err(format!("bcfzip_audit.entries[{idx}].xml_snippet exceeds 4096 chars"));
            }
            if name.is_empty()
                || name.starts_with('/')
                || name.contains('\\')
                || name.contains(':')
                || name.contains('\0')
                || name.split('/').any(|seg| seg == "..")
            {
                bcfzip_violations.push(format!("BCF entry path traversal/unsafe name: '{name}'"));
            }
            if !seen_names.insert(name.to_ascii_lowercase()) {
                bcfzip_violations.push(format!("Duplicate BCF archive entry (case-insensitive): '{name}'"));
            }
            if entry.compressed_bytes == 0 && entry.decompressed_bytes > 0 {
                bcfzip_violations.push(format!("BCF entry '{name}' has zero compressed bytes with nonzero output"));
            } else if (entry.decompressed_bytes as u128) > (entry.compressed_bytes as u128).saturating_mul(100) {
                bcfzip_violations.push(format!("BCF entry '{name}' exceeds 100:1 compression ratio"));
            }
            total_decomp = total_decomp.saturating_add(entry.decompressed_bytes as u128);
            if let Some(xml) = &entry.xml_snippet {
                let up = xml.to_ascii_uppercase();
                if up.contains("<!DOCTYPE") || up.contains("<!ENTITY") || up.contains("<?XML-STYLESHEET") {
                    bcfzip_violations.push(format!("BCF XML XXE/entity marker detected in '{name}'"));
                }
            }
        }
        if total_decomp > 32 * 1024 * 1024 {
            bcfzip_violations.push("BCF archive total decompressed size exceeds 32 MiB cap".to_string());
        }
        if !bcfzip_violations.is_empty() {
            overall_secure = false;
        }
    }

    let md = format!("### Cloud Worksharing Security & ISO 19650 Audit — {deployment_name}\n- Overall secure: `{overall_secure}`");

    Ok(CloudWorkshareSecurityAuditResponse {
        deployment_name,
        overall_secure,
        jwt_violations,
        ssrf_verdicts,
        submittal_allowed,
        submittal_viewer_can_read_target,
        submittal_violations,
        bcfzip_violations,
        markdown_summary: md,
    })
}

pub async fn api_cloud_workshare_security_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: CloudWorkshareSecurityAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_cloud_workshare_security_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "cloud security audit task panicked" })),
    }
}

// ============================================================================
// #160 OpenBIM Interchange (COBie 2.4, DXF R12), Fabrication Spools & Phased Renovation Delta
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CobieAuditInput {
    pub sheets: Vec<String>,
    #[serde(default)]
    pub sample_cells: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DxfR12AuditInput {
    pub dxf_version: String,
    pub measurement_flag: i32,
    #[serde(default)]
    pub has_insunits: bool,
    #[serde(default)]
    pub has_ltype_continuous: bool,
    #[serde(default)]
    pub text_entities: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabricationMemberInput {
    pub element_id: String,
    pub length_m: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabricationSpoolInput {
    pub spool_code: String,
    pub unit_weight_kg_per_m: f64,
    #[serde(default)]
    pub weld_count: u32,
    pub members: Vec<FabricationMemberInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhasedElementInput {
    pub id: String,
    pub category: String,
    pub created_phase: String,
    #[serde(default)]
    pub demolished_phase: Option<String>,
    pub volume_m3: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenovationDeltaInput {
    pub ordered_phases: Vec<String>,
    pub target_phase: String,
    pub elements: Vec<PhasedElementInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenBimFabricationAuditRequest {
    pub package_name: String,
    #[serde(default)]
    pub cobie_audit: Option<CobieAuditInput>,
    #[serde(default)]
    pub dxf_r12_audit: Option<DxfR12AuditInput>,
    #[serde(default)]
    pub fabrication_spools: Vec<FabricationSpoolInput>,
    #[serde(default)]
    pub renovation_delta: Option<RenovationDeltaInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CobieAuditOutput {
    pub valid: bool,
    pub missing_sheets: Vec<String>,
    pub formula_injection_flags: usize,
    pub neutralized_csv_row: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DxfR12AuditOutput {
    pub valid: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpoolSummaryOutput {
    pub spool_code: String,
    pub member_count: usize,
    pub total_length_m: f64,
    pub total_mass_kg: f64,
    pub weld_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct FabricationRollupOutput {
    pub spools: Vec<SpoolSummaryOutput>,
    pub grand_total_length_m: f64,
    pub grand_total_mass_kg: f64,
    pub grand_total_welds: u64,
    pub csv_cut_list: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenovationDeltaOutput {
    pub target_phase: String,
    pub existing_count: usize,
    pub new_construction_count: usize,
    pub demolished_count: usize,
    pub temporary_count: usize,
    pub new_volume_m3: f64,
    pub demolished_volume_m3: f64,
    pub net_volume_delta_m3: f64,
    pub counts_by_category: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenBimFabricationAuditResponse {
    pub package_name: String,
    pub overall_valid: bool,
    pub cobie_result: Option<CobieAuditOutput>,
    pub dxf_r12_result: Option<DxfR12AuditOutput>,
    pub fabrication_result: Option<FabricationRollupOutput>,
    pub renovation_result: Option<RenovationDeltaOutput>,
    pub markdown_summary: String,
}

const REQUIRED_COBIE_SHEETS: [&str; 10] =
    ["Facility", "Floor", "Space", "Zone", "Type", "Component", "System", "Assembly", "Attribute", "Coordinate"];

pub fn compute_openbim_fabrication_audit(req: &OpenBimFabricationAuditRequest) -> Result<OpenBimFabricationAuditResponse, String> {
    let package_name = check_non_empty_str("package_name", &req.package_name, MAX_NAME_CHARS)?;
    if req.cobie_audit.is_none() && req.dxf_r12_audit.is_none() && req.fabrication_spools.is_empty() && req.renovation_delta.is_none() {
        return Err("at least one of cobie_audit, dxf_r12_audit, fabrication_spools, or renovation_delta must be provided".to_string());
    }

    let mut overall_valid = true;

    let cobie_result = if let Some(c) = &req.cobie_audit {
        if c.sheets.len() > 64 {
            return Err("cobie_audit.sheets exceeds 64 entries".to_string());
        }
        if c.sample_cells.len() > MAX_COBIE_CELLS {
            return Err(format!("cobie_audit.sample_cells exceeds {MAX_COBIE_CELLS}"));
        }
        let mut sheet_set = BTreeSet::new();
        for (idx, s) in c.sheets.iter().enumerate() {
            sheet_set.insert(check_non_empty_str(&format!("cobie_audit.sheets[{idx}]"), s, MAX_ID_CHARS)?);
        }
        let missing: Vec<String> =
            REQUIRED_COBIE_SHEETS.iter().filter(|req_s| !sheet_set.contains(**req_s)).map(|x| (*x).to_string()).collect();
        let mut flags = 0usize;
        let mut csv_cells = Vec::with_capacity(c.sample_cells.len());
        for (idx, cell) in c.sample_cells.iter().enumerate() {
            if cell.chars().count() > 512 {
                return Err(format!("cobie_audit.sample_cells[{idx}] exceeds 512 chars"));
            }
            if is_formula_injection_cell(cell) {
                flags += 1;
            }
            csv_cells.push(csv_escape_formula_safe(cell));
        }
        let valid = missing.is_empty() && flags == 0;
        if !valid {
            overall_valid = false;
        }
        Some(CobieAuditOutput { valid, missing_sheets: missing, formula_injection_flags: flags, neutralized_csv_row: csv_cells.join(",") })
    } else {
        None
    };

    let dxf_r12_result = if let Some(d) = &req.dxf_r12_audit {
        let dxf_ver = check_non_empty_str("dxf_r12_audit.dxf_version", &d.dxf_version, 32)?;
        if d.text_entities.len() > 256 {
            return Err("dxf_r12_audit.text_entities exceeds 256 entries".to_string());
        }
        let mut violations = Vec::new();
        if dxf_ver != "AC1009" {
            violations.push(format!("DXF R12 requires version 'AC1009', got '{dxf_ver}'"));
        }
        if d.measurement_flag != 1 {
            violations.push(format!("DXF R12 metric export requires $MEASUREMENT = 1, got {}", d.measurement_flag));
        }
        if d.has_insunits {
            violations.push("$INSUNITS is forbidden in DXF R12 (AC1009); introduced in R2000 (AC1015)".to_string());
        }
        if !d.has_ltype_continuous {
            violations.push("DXF R12 TABLES section must define LTYPE CONTINUOUS".to_string());
        }
        for (idx, txt) in d.text_entities.iter().enumerate() {
            if txt.chars().count() > 512 {
                return Err(format!("dxf_r12_audit.text_entities[{idx}] exceeds 512 chars"));
            }
            if txt.chars().any(|ch| ch.is_ascii_control()) {
                violations.push(format!("DXF TEXT entity [{idx}] contains disallowed ASCII control characters"));
            }
        }
        let valid = violations.is_empty();
        if !valid {
            overall_valid = false;
        }
        Some(DxfR12AuditOutput { valid, violations })
    } else {
        None
    };

    let fabrication_result = if !req.fabrication_spools.is_empty() {
        if req.fabrication_spools.len() > MAX_SPOOLS {
            return Err(format!("fabrication_spools exceeds {MAX_SPOOLS}"));
        }
        let mut seen_spools = BTreeSet::new();
        let mut spools_out = Vec::with_capacity(req.fabrication_spools.len());
        let mut grand_len = 0.0_f64;
        let mut grand_mass = 0.0_f64;
        let mut grand_welds = 0u64;
        let mut csv_lines = vec!["spool_code,element_id,length_m,mass_kg".to_string()];

        for (si, sp) in req.fabrication_spools.iter().enumerate() {
            let code = check_non_empty_str(&format!("fabrication_spools[{si}].spool_code"), &sp.spool_code, MAX_ID_CHARS)?;
            if !seen_spools.insert(code.clone()) {
                return Err(format!("duplicate spool_code '{code}'"));
            }
            let unit_wt =
                check_finite_gt(&format!("fabrication_spools[{si}].unit_weight_kg_per_m"), sp.unit_weight_kg_per_m, 0.0, 10_000.0)?;
            if sp.members.is_empty() || sp.members.len() > MAX_SPOOL_MEMBERS {
                return Err(format!("fabrication_spools[{si}].members must have 1..={MAX_SPOOL_MEMBERS} items"));
            }
            let mut seen_m = BTreeSet::new();
            let mut sp_len = 0.0_f64;
            for (mi, m) in sp.members.iter().enumerate() {
                let eid = check_non_empty_str(&format!("fabrication_spools[{si}].members[{mi}].element_id"), &m.element_id, MAX_ID_CHARS)?;
                if !seen_m.insert(eid.clone()) {
                    return Err(format!("duplicate member element_id '{eid}' in spool '{code}'"));
                }
                let l = check_finite_gt(&format!("fabrication_spools[{si}].members[{mi}].length_m"), m.length_m, 0.0, 1000.0)?;
                sp_len += l;
                csv_lines.push(format!("{},{},{:.3},{:.3}", csv_escape_formula_safe(&code), csv_escape_formula_safe(&eid), l, l * unit_wt));
            }
            let sp_mass = sp_len * unit_wt;
            grand_len += sp_len;
            grand_mass += sp_mass;
            grand_welds = grand_welds.saturating_add(sp.weld_count as u64);
            spools_out.push(SpoolSummaryOutput {
                spool_code: code,
                member_count: sp.members.len(),
                total_length_m: round3(sp_len),
                total_mass_kg: round3(sp_mass),
                weld_count: sp.weld_count,
            });
        }
        Some(FabricationRollupOutput {
            spools: spools_out,
            grand_total_length_m: round3(grand_len),
            grand_total_mass_kg: round3(grand_mass),
            grand_total_welds: grand_welds,
            csv_cut_list: csv_lines.join("\n"),
        })
    } else {
        None
    };

    let renovation_result = if let Some(ren) = &req.renovation_delta {
        if ren.ordered_phases.is_empty() || ren.ordered_phases.len() > MAX_PHASES {
            return Err(format!("renovation_delta.ordered_phases must have 1..={MAX_PHASES} items"));
        }
        if ren.elements.is_empty() || ren.elements.len() > MAX_PHASE_ELEMS {
            return Err(format!("renovation_delta.elements must have 1..={MAX_PHASE_ELEMS} items"));
        }
        let mut phase_idx = BTreeMap::new();
        for (i, p) in ren.ordered_phases.iter().enumerate() {
            let p_clean = check_non_empty_str(&format!("renovation_delta.ordered_phases[{i}]"), p, MAX_ID_CHARS)?;
            if phase_idx.insert(p_clean.clone(), i).is_some() {
                return Err(format!("duplicate phase name '{p_clean}'"));
            }
        }
        let target_clean = check_non_empty_str("renovation_delta.target_phase", &ren.target_phase, MAX_ID_CHARS)?;
        let &target_i = phase_idx.get(&target_clean).ok_or_else(|| format!("target_phase '{target_clean}' not in ordered_phases"))?;

        let mut existing = 0usize;
        let mut new_c = 0usize;
        let mut demo = 0usize;
        let mut temp = 0usize;
        let mut new_vol = 0.0_f64;
        let mut demo_vol = 0.0_f64;
        let mut counts_by_cat: BTreeMap<String, usize> = BTreeMap::new();

        let mut seen_elem_ids = BTreeSet::new();
        for (ei, el) in ren.elements.iter().enumerate() {
            let id = check_non_empty_str(&format!("renovation_delta.elements[{ei}].id"), &el.id, MAX_ID_CHARS)?;
            if !seen_elem_ids.insert(id.clone()) {
                return Err(format!("duplicate renovation_delta element id '{id}'"));
            }
            let cat = check_non_empty_str(&format!("renovation_delta.elements[{ei}].category"), &el.category, MAX_ID_CHARS)?;
            let vol = check_finite_range(&format!("renovation_delta.elements[{ei}].volume_m3"), el.volume_m3, 0.0, 1e8)?;
            let &c_i = phase_idx
                .get(el.created_phase.trim())
                .ok_or_else(|| format!("elements[{ei}].created_phase '{}' unknown", el.created_phase))?;
            let d_i = match &el.demolished_phase {
                Some(dp) => {
                    let &di = phase_idx.get(dp.trim()).ok_or_else(|| format!("elements[{ei}].demolished_phase '{dp}' unknown"))?;
                    if di < c_i {
                        return Err(format!("elements[{ei}] demolished_phase precedes created_phase"));
                    }
                    Some(di)
                }
                None => None,
            };

            // Revit 4-state Phase Status rules
            if c_i > target_i || d_i.is_some_and(|di| di < target_i) {
                continue;
            }
            *counts_by_cat.entry(cat).or_insert(0) += 1;
            if c_i < target_i && d_i != Some(target_i) {
                existing += 1;
            } else if c_i == target_i && d_i != Some(target_i) {
                new_c += 1;
                new_vol += vol;
            } else if c_i < target_i && d_i == Some(target_i) {
                demo += 1;
                demo_vol += vol;
            } else {
                temp += 1;
            }
        }

        Some(RenovationDeltaOutput {
            target_phase: target_clean,
            existing_count: existing,
            new_construction_count: new_c,
            demolished_count: demo,
            temporary_count: temp,
            new_volume_m3: round3(new_vol),
            demolished_volume_m3: round3(demo_vol),
            net_volume_delta_m3: round3(new_vol - demo_vol),
            counts_by_category: counts_by_cat,
        })
    } else {
        None
    };

    let md = format!("### OpenBIM Interchange, Fabrication & Renovation Audit — {package_name}\n- Overall valid: `{overall_valid}`");

    Ok(OpenBimFabricationAuditResponse {
        package_name,
        overall_valid,
        cobie_result,
        dxf_r12_result,
        fabrication_result,
        renovation_result,
        markdown_summary: md,
    })
}

pub async fn api_openbim_fabrication_audit(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    if let Err((status, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return json_no_store(status, serde_json::json!({ "error": msg }));
    }
    let req: OpenBimFabricationAuditRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": format!("invalid request: {e}") })),
    };
    match tokio::task::spawn_blocking(move || compute_openbim_fabrication_audit(&req)).await {
        Ok(Ok(resp)) => json_no_store(StatusCode::OK, serde_json::to_value(&resp).unwrap_or_default()),
        Ok(Err(msg)) => json_no_store(StatusCode::BAD_REQUEST, serde_json::json!({ "error": msg })),
        Err(_) => json_no_store(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "error": "OpenBIM audit task panicked" })),
    }
}
