//! Pure-Rust MEP Network Hydraulics (Todini–Pilati Global Gradient Algorithm)
//! and ASHRAE Handbook Ch. 21 Equal-Friction Duct Sizing & Tree Balancing.
//!
//! - **Pressurized Pipe Networks**: Darcy–Weisbach headloss with 3-regime friction
//!   (Hagen–Poiseuille laminar, C¹ cubic Hermite transition, Swamee–Jain turbulent),
//!   exact analytical `dh_L/dQ` derivative with `G_LOW` regularization, parabolic pump
//!   curves `H_p(Q) = ω²(H₀ - r(Q/ω)ⁿ)`, pre-solve BFS topology guards, and pure-Rust
//!   SPD Cholesky factorization (`L Lᵀ`).
//! - **ASHRAE Duct Networks**: Altshul–Tsal friction factor, equal-friction bisection
//!   sizing, Huebscher rectangular-to-round equivalent diameter `D_e`, main/branch
//!   velocity checks, balancing damper excess, critical index run, and fan static pressure.

use super::BimModel;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::PI;
use std::fmt::Write as _;

const WATER_G_M_S2: f64 = 9.806_65;
const WATER_NU_M2_S: f64 = 1.004e-6;
const G_LOW: f64 = 1e-7;

const AIR_RHO_KG_M3: f64 = 1.204;
const AIR_NU_M2_S: f64 = 1.516e-5;
const DEFAULT_DUCT_ROUGHNESS_M: f64 = 0.000_09;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum HydraulicNodeKind {
    Junction {
        /// Outflow demand in m³/s (positive = consumption).
        demand_m3_s: f64,
        /// Elevation in meters.
        elevation_m: f64,
    },
    Reservoir {
        /// Fixed total hydraulic head in meters.
        fixed_head_m: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HydraulicNode {
    pub id: String,
    pub kind: HydraulicNodeKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum HydraulicLinkKind {
    Pipe {
        length_m: f64,
        diameter_m: f64,
        roughness_m: f64,
        minor_loss_k: f64,
    },
    Pump {
        /// Shutoff head H₀ (m).
        shutoff_head_m: f64,
        /// Parabolic resistance coefficient r in H_p(Q) = ω²(H₀ - r(Q/ω)ⁿ).
        resistance_r: f64,
        /// Curve exponent n (default 2.0).
        exponent_n: f64,
        /// Relative speed ratio ω (default 1.0).
        speed_ratio: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HydraulicLink {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: HydraulicLinkKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipeNetwork {
    pub nodes: Vec<HydraulicNode>,
    pub links: Vec<HydraulicLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeSolveOptions {
    pub max_iterations: usize,
    pub head_tol_m: f64,
    pub flow_tol_m3_s: f64,
    pub mass_tol_m3_s: f64,
    pub relaxation_alpha: f64,
}

impl Default for PipeSolveOptions {
    fn default() -> Self {
        Self { max_iterations: 100, head_tol_m: 1e-5, flow_tol_m3_s: 1e-6, mass_tol_m3_s: 1e-9, relaxation_alpha: 1.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeHeadResult {
    pub id: String,
    pub is_reservoir: bool,
    pub head_m: f64,
    pub elevation_m: f64,
    pub pressure_head_m: f64,
    pub demand_lps: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkFlowResult {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: String,
    pub flow_m3_s: f64,
    pub flow_lps: f64,
    pub velocity_m_s: f64,
    pub reynolds: f64,
    pub friction_factor: f64,
    pub headloss_m: f64,
    pub velocity_status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeNetworkReport {
    pub converged: bool,
    pub iterations: usize,
    pub max_head_delta_m: f64,
    pub max_flow_delta_m3_s: f64,
    pub max_mass_residual_m3_s: f64,
    pub nodes: Vec<NodeHeadResult>,
    pub links: Vec<LinkFlowResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MepNetworkError {
    EmptyNetwork,
    NoFixedHeadNode,
    DisconnectedComponent(Vec<String>),
    InvalidInput(String),
    SingularMatrix,
    DidNotConverge { iterations: usize },
}

impl std::fmt::Display for MepNetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyNetwork => write!(f, "MEP network has no nodes or links"),
            Self::NoFixedHeadNode => {
                write!(f, "pipe network has no reservoir / fixed-head boundary node")
            }
            Self::DisconnectedComponent(nodes) => write!(f, "disconnected junction component with no reservoir path: {}", nodes.join(", ")),
            Self::InvalidInput(msg) => write!(f, "invalid MEP network input: {msg}"),
            Self::SingularMatrix => write!(f, "GGA hydraulic Jacobian matrix is singular"),
            Self::DidNotConverge { iterations } => {
                write!(f, "GGA solver did not converge within {iterations} iterations")
            }
        }
    }
}

impl std::error::Error for MepNetworkError {}

/// Darcy–Weisbach headloss `h_L(Q)` (m), exact derivative `dh_L/dQ` (m/(m³/s)),
/// Reynolds number `Re`, and friction factor `f` for a circular pipe.
pub fn pipe_headloss_and_derivative(q: f64, length_m: f64, diameter_m: f64, roughness_m: f64, minor_loss_k: f64) -> (f64, f64, f64, f64) {
    let d4 = diameter_m.powi(4);
    let c_v = 8.0 / (PI * PI * WATER_G_M_S2 * d4);
    let q_abs = q.abs();
    let re = 4.0 * q_abs / (PI * diameter_m * WATER_NU_M2_S);
    let rel_rough = (roughness_m / diameter_m).max(0.0);

    if re < 2300.0 {
        // Exact Hagen–Poiseuille linear limit (eliminates 0/0 at Q -> 0)
        let r_lam = 128.0 * length_m * WATER_NU_M2_S / (PI * WATER_G_M_S2 * d4);
        let h_l = r_lam * q + minor_loss_k * c_v * q * q_abs;
        let r_k = (r_lam + 2.0 * minor_loss_k * c_v * q_abs).max(G_LOW);
        let f = if re > 1e-12 { 64.0 / re } else { 0.0 };
        return (h_l, r_k, re, f);
    }

    let (f, df_dre) = if re >= 4000.0 {
        swamee_jain_f_and_df(re, rel_rough)
    } else {
        // C¹ cubic Hermite spline across Re in [2300, 4000]
        let r0 = 2300.0;
        let r1 = 4000.0;
        let dr = r1 - r0;
        let t = (re - r0) / dr;
        let f0 = 64.0 / r0;
        let df0 = -64.0 / (r0 * r0);
        let (f1, df1) = swamee_jain_f_and_df(r1, rel_rough);

        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        let f = h00 * f0 + h10 * dr * df0 + h01 * f1 + h11 * dr * df1;

        let dh00 = 6.0 * t2 - 6.0 * t;
        let dh10 = 3.0 * t2 - 4.0 * t + 1.0;
        let dh01 = -6.0 * t2 + 6.0 * t;
        let dh11 = 3.0 * t2 - 2.0 * t;
        let df_dre = (dh00 * f0 + dh10 * dr * df0 + dh01 * f1 + dh11 * dr * df1) / dr;
        (f, df_dre)
    };

    let df_dq_abs = df_dre * (4.0 / (PI * diameter_m * WATER_NU_M2_S));
    let l_over_d = length_m / diameter_m;
    let k_eff = f * l_over_d + minor_loss_k;
    let h_l = k_eff * c_v * q * q_abs;
    let r_k = ((2.0 * k_eff * q_abs + l_over_d * df_dq_abs * q_abs * q_abs) * c_v).max(G_LOW);
    (h_l, r_k, re, f)
}

fn swamee_jain_f_and_df(re: f64, rel_rough: f64) -> (f64, f64) {
    let y1 = rel_rough / 3.7 + 5.74 / re.powf(0.9);
    let log10_y1 = y1.log10();
    let f = 0.25 / (log10_y1 * log10_y1);
    let dy1_dre = -5.74 * 0.9 * re.powf(-1.9);
    let df_dre = -0.5 / log10_y1.powi(3) * (dy1_dre / (y1 * 10.0_f64.ln()));
    (f, df_dre)
}

/// Solves a pressurized pipe/pump network via the Todini–Pilati Global Gradient Algorithm (GGA).
pub fn solve_pipe_network(net: &PipeNetwork, opts: &PipeSolveOptions) -> Result<PipeNetworkReport, MepNetworkError> {
    if net.nodes.is_empty() || net.links.is_empty() {
        return Err(MepNetworkError::EmptyNetwork);
    }
    if !(opts.head_tol_m.is_finite()
        && opts.head_tol_m > 0.0
        && opts.flow_tol_m3_s.is_finite()
        && opts.flow_tol_m3_s > 0.0
        && opts.mass_tol_m3_s.is_finite()
        && opts.mass_tol_m3_s > 0.0
        && opts.relaxation_alpha.is_finite()
        && opts.relaxation_alpha > 0.0
        && opts.relaxation_alpha <= 1.0)
    {
        return Err(MepNetworkError::InvalidInput("solver tolerances and relaxation_alpha must be finite and valid".into()));
    }

    let mut node_map: BTreeMap<&str, usize> = BTreeMap::new();
    let mut junction_idx: Vec<Option<usize>> = Vec::with_capacity(net.nodes.len());
    let mut junction_to_node: Vec<usize> = Vec::new();
    let mut reservoir_nodes: Vec<usize> = Vec::new();

    for (i, n) in net.nodes.iter().enumerate() {
        if node_map.insert(n.id.as_str(), i).is_some() {
            return Err(MepNetworkError::InvalidInput(format!("duplicate node id '{}'", n.id)));
        }
        match n.kind {
            HydraulicNodeKind::Junction { demand_m3_s, elevation_m } => {
                if !demand_m3_s.is_finite() || !elevation_m.is_finite() {
                    return Err(MepNetworkError::InvalidInput(format!("non-finite demand/elevation on junction '{}'", n.id)));
                }
                junction_idx.push(Some(junction_to_node.len()));
                junction_to_node.push(i);
            }
            HydraulicNodeKind::Reservoir { fixed_head_m } => {
                if !fixed_head_m.is_finite() {
                    return Err(MepNetworkError::InvalidInput(format!("non-finite fixed head on reservoir '{}'", n.id)));
                }
                junction_idx.push(None);
                reservoir_nodes.push(i);
            }
        }
    }

    if reservoir_nodes.is_empty() {
        return Err(MepNetworkError::NoFixedHeadNode);
    }

    let mut link_endpoints: Vec<(usize, usize)> = Vec::with_capacity(net.links.len());
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); net.nodes.len()];
    for l in &net.links {
        let &u = node_map
            .get(l.from.as_str())
            .ok_or_else(|| MepNetworkError::InvalidInput(format!("link '{}' references unknown node '{}'", l.id, l.from)))?;
        let &v = node_map
            .get(l.to.as_str())
            .ok_or_else(|| MepNetworkError::InvalidInput(format!("link '{}' references unknown node '{}'", l.id, l.to)))?;
        if u == v {
            return Err(MepNetworkError::InvalidInput(format!("self-loop link '{}' on node '{}'", l.id, l.from)));
        }
        match l.kind {
            HydraulicLinkKind::Pipe { length_m, diameter_m, roughness_m, minor_loss_k } => {
                if !(length_m.is_finite()
                    && length_m > 0.0
                    && diameter_m.is_finite()
                    && diameter_m > 0.0
                    && roughness_m.is_finite()
                    && roughness_m >= 0.0
                    && minor_loss_k.is_finite()
                    && minor_loss_k >= 0.0)
                {
                    return Err(MepNetworkError::InvalidInput(format!("invalid geometry on pipe '{}'", l.id)));
                }
            }
            HydraulicLinkKind::Pump { shutoff_head_m, resistance_r, exponent_n, speed_ratio } => {
                if !(shutoff_head_m.is_finite()
                    && shutoff_head_m > 0.0
                    && resistance_r.is_finite()
                    && resistance_r > 0.0
                    && exponent_n.is_finite()
                    && exponent_n >= 1.0
                    && speed_ratio.is_finite()
                    && speed_ratio > 0.0)
                {
                    return Err(MepNetworkError::InvalidInput(format!("invalid curve parameters on pump '{}'", l.id)));
                }
            }
        }
        link_endpoints.push((u, v));
        adj[u].push(v);
        adj[v].push(u);
    }

    // Pre-solve BFS from all reservoirs to guarantee every junction is connected to a fixed head
    let mut visited = vec![false; net.nodes.len()];
    let mut queue = VecDeque::new();
    for &r in &reservoir_nodes {
        visited[r] = true;
        queue.push_back(r);
    }
    while let Some(curr) = queue.pop_front() {
        for &nb in &adj[curr] {
            if !visited[nb] {
                visited[nb] = true;
                queue.push_back(nb);
            }
        }
    }
    let disconnected: Vec<String> = net.nodes.iter().enumerate().filter(|(i, _)| !visited[*i]).map(|(_, n)| n.id.clone()).collect();
    if !disconnected.is_empty() {
        return Err(MepNetworkError::DisconnectedComponent(disconnected));
    }

    const MAX_GGA_JUNCTIONS: usize = 2048;
    let nj = junction_to_node.len();
    if nj > MAX_GGA_JUNCTIONS {
        return Err(MepNetworkError::InvalidInput(format!("network exceeds MAX_GGA_JUNCTIONS ({nj} > {MAX_GGA_JUNCTIONS})")));
    }
    let nl = net.links.len();

    // Initialize heads to average reservoir head and flows to modest non-zero initial guess
    let avg_res_head = reservoir_nodes
        .iter()
        .map(|&i| match net.nodes[i].kind {
            HydraulicNodeKind::Reservoir { fixed_head_m } => fixed_head_m,
            HydraulicNodeKind::Junction { .. } => 0.0,
        })
        .sum::<f64>()
        / (reservoir_nodes.len() as f64);

    let mut heads = vec![avg_res_head; nj];
    let mut flows: Vec<f64> = net
        .links
        .iter()
        .map(|l| match l.kind {
            HydraulicLinkKind::Pipe { diameter_m, .. } => {
                // Initial velocity ~ 0.5 m/s
                0.5 * 0.25 * PI * diameter_m * diameter_m
            }
            HydraulicLinkKind::Pump { .. } => 0.05,
        })
        .collect();

    let max_iter = opts.max_iterations.clamp(1, 500);
    let mut converged = false;
    let mut iters_done = 0usize;
    let mut max_dh = f64::INFINITY;
    let mut max_dq = f64::INFINITY;
    let mut max_mass_res = f64::INFINITY;

    let mut h_l = vec![0.0_f64; nl];
    let mut g_k = vec![0.0_f64; nl];

    for iter in 1..=max_iter {
        iters_done = iter;

        // Evaluate headloss and derivative per link
        for (k, link) in net.links.iter().enumerate() {
            let q = flows[k];
            match link.kind {
                HydraulicLinkKind::Pipe { length_m, diameter_m, roughness_m, minor_loss_k } => {
                    let (hl, rk, _, _) = pipe_headloss_and_derivative(q, length_m, diameter_m, roughness_m, minor_loss_k);
                    h_l[k] = hl;
                    g_k[k] = rk;
                }
                HydraulicLinkKind::Pump { shutoff_head_m, resistance_r, exponent_n, speed_ratio } => {
                    let q_pos = q.max(0.0);
                    let w2 = speed_ratio * speed_ratio;
                    let q_scaled = q_pos / speed_ratio;
                    let hp = w2 * (shutoff_head_m - resistance_r * q_scaled.powf(exponent_n));
                    let dhp_dq = exponent_n * speed_ratio * resistance_r * q_scaled.powf(exponent_n - 1.0);
                    // Negative headloss (head gain), derivative dh_L/dQ = -dH_p/dQ > 0
                    h_l[k] = -hp;
                    g_k[k] = dhp_dq.max(G_LOW);
                }
            }
        }

        // Assemble SPD GGA matrix A = A12^T D^-1 A12 and RHS F
        let mut a_mat = vec![0.0_f64; nj * nj];
        let mut rhs = vec![0.0_f64; nj];
        for (ji, &ni) in junction_to_node.iter().enumerate() {
            if let HydraulicNodeKind::Junction { demand_m3_s, .. } = net.nodes[ni].kind {
                rhs[ji] = -demand_m3_s;
            }
        }

        for (k, &(u, v)) in link_endpoints.iter().enumerate() {
            let inv_g = 1.0 / g_k[k];
            let ju = junction_idx[u];
            let jv = junction_idx[v];
            if let Some(iu) = ju {
                a_mat[iu * nj + iu] += inv_g;
                rhs[iu] += -flows[k] + h_l[k] * inv_g;
            }
            if let Some(iv) = jv {
                a_mat[iv * nj + iv] += inv_g;
                rhs[iv] += flows[k] - h_l[k] * inv_g;
            }
            match (ju, jv) {
                (Some(iu), Some(iv)) => {
                    a_mat[iu * nj + iv] -= inv_g;
                    a_mat[iv * nj + iu] -= inv_g;
                }
                (Some(iu), None) => {
                    if let HydraulicNodeKind::Reservoir { fixed_head_m } = net.nodes[v].kind {
                        rhs[iu] += fixed_head_m * inv_g;
                    }
                }
                (None, Some(iv)) => {
                    if let HydraulicNodeKind::Reservoir { fixed_head_m } = net.nodes[u].kind {
                        rhs[iv] += fixed_head_m * inv_g;
                    }
                }
                (None, None) => {}
            }
        }

        let new_heads = if nj > 0 { cholesky_solve_dense(&mut a_mat, &rhs, nj)? } else { Vec::new() };

        max_dh = 0.0;
        for ji in 0..nj {
            max_dh = max_dh.max((new_heads[ji] - heads[ji]).abs());
        }
        heads = new_heads;

        // Flow update
        max_dq = 0.0;
        for (k, &(u, v)) in link_endpoints.iter().enumerate() {
            let hu = match junction_idx[u] {
                Some(iu) => heads[iu],
                None => match net.nodes[u].kind {
                    HydraulicNodeKind::Reservoir { fixed_head_m } => fixed_head_m,
                    HydraulicNodeKind::Junction { .. } => 0.0,
                },
            };
            let hv = match junction_idx[v] {
                Some(iv) => heads[iv],
                None => match net.nodes[v].kind {
                    HydraulicNodeKind::Reservoir { fixed_head_m } => fixed_head_m,
                    HydraulicNodeKind::Junction { .. } => 0.0,
                },
            };
            let dq = (h_l[k] - (hu - hv)) / g_k[k];
            let step = opts.relaxation_alpha * dq;
            flows[k] -= step;
            if matches!(net.links[k].kind, HydraulicLinkKind::Pump { .. }) && flows[k] < 0.0 {
                flows[k] = 0.0;
            }
            max_dq = max_dq.max(step.abs());
        }

        // Nodal mass conservation residual
        let mut net_inflow = vec![0.0_f64; nj];
        for (k, &(u, v)) in link_endpoints.iter().enumerate() {
            if let Some(iu) = junction_idx[u] {
                net_inflow[iu] -= flows[k];
            }
            if let Some(iv) = junction_idx[v] {
                net_inflow[iv] += flows[k];
            }
        }
        max_mass_res = 0.0;
        for (ji, &ni) in junction_to_node.iter().enumerate() {
            if let HydraulicNodeKind::Junction { demand_m3_s, .. } = net.nodes[ni].kind {
                max_mass_res = max_mass_res.max((net_inflow[ji] - demand_m3_s).abs());
            }
        }

        if iter > 1 && max_dh < opts.head_tol_m && max_dq < opts.flow_tol_m3_s && max_mass_res < opts.mass_tol_m3_s {
            converged = true;
            break;
        }
    }

    if !converged {
        return Err(MepNetworkError::DidNotConverge { iterations: iters_done });
    }

    let mut node_results = Vec::with_capacity(net.nodes.len());
    for (i, n) in net.nodes.iter().enumerate() {
        match n.kind {
            HydraulicNodeKind::Junction { demand_m3_s, elevation_m } => {
                let h = junction_idx[i].map_or(0.0, |ji| heads[ji]);
                node_results.push(NodeHeadResult {
                    id: n.id.clone(),
                    is_reservoir: false,
                    head_m: round5(h),
                    elevation_m: round5(elevation_m),
                    pressure_head_m: round5(h - elevation_m),
                    demand_lps: round5(demand_m3_s * 1_000.0),
                });
            }
            HydraulicNodeKind::Reservoir { fixed_head_m } => {
                node_results.push(NodeHeadResult {
                    id: n.id.clone(),
                    is_reservoir: true,
                    head_m: round5(fixed_head_m),
                    elevation_m: round5(fixed_head_m),
                    pressure_head_m: 0.0,
                    demand_lps: 0.0,
                });
            }
        }
    }

    let mut link_results = Vec::with_capacity(nl);
    for (k, l) in net.links.iter().enumerate() {
        let q = flows[k];
        match l.kind {
            HydraulicLinkKind::Pipe { length_m, diameter_m, roughness_m, minor_loss_k } => {
                let (hl, _, re, f) = pipe_headloss_and_derivative(q, length_m, diameter_m, roughness_m, minor_loss_k);
                let area = 0.25 * PI * diameter_m * diameter_m;
                let vel = q.abs() / area;
                let status = if vel > 2.5 { "HIGH_VELOCITY" } else { "PASS" };
                link_results.push(LinkFlowResult {
                    id: l.id.clone(),
                    from: l.from.clone(),
                    to: l.to.clone(),
                    kind: "Pipe".into(),
                    flow_m3_s: round6(q),
                    flow_lps: round5(q * 1_000.0),
                    velocity_m_s: round5(vel),
                    reynolds: round2(re),
                    friction_factor: round5(f),
                    headloss_m: round5(hl),
                    velocity_status: status.into(),
                });
            }
            HydraulicLinkKind::Pump { shutoff_head_m, resistance_r, exponent_n, speed_ratio } => {
                let q_pos = q.max(0.0);
                let hp = speed_ratio * speed_ratio * (shutoff_head_m - resistance_r * (q_pos / speed_ratio).powf(exponent_n));
                link_results.push(LinkFlowResult {
                    id: l.id.clone(),
                    from: l.from.clone(),
                    to: l.to.clone(),
                    kind: "Pump".into(),
                    flow_m3_s: round6(q),
                    flow_lps: round5(q * 1_000.0),
                    velocity_m_s: 0.0,
                    reynolds: 0.0,
                    friction_factor: 0.0,
                    headloss_m: round5(-hp),
                    velocity_status: "PASS".into(),
                });
            }
        }
    }

    Ok(PipeNetworkReport {
        converged,
        iterations: iters_done,
        max_head_delta_m: max_dh,
        max_flow_delta_m3_s: max_dq,
        max_mass_residual_m3_s: max_mass_res,
        nodes: node_results,
        links: link_results,
    })
}

/// Pure-Rust SPD Cholesky factorization `A = L Lᵀ` and solve `A x = b`.
fn cholesky_solve_dense(a: &mut [f64], b: &[f64], n: usize) -> Result<Vec<f64>, MepNetworkError> {
    for i in 0..n {
        for j in 0..=i {
            let mut sum = a[i * n + j];
            for k in 0..j {
                sum -= a[i * n + k] * a[j * n + k];
            }
            if i == j {
                if !sum.is_finite() || sum <= 1e-18 {
                    return Err(MepNetworkError::SingularMatrix);
                }
                a[i * n + j] = sum.sqrt();
            } else {
                a[i * n + j] = sum / a[j * n + j];
            }
        }
    }
    // Forward solve L y = b
    let mut y = vec![0.0_f64; n];
    for i in 0..n {
        let mut sum = b[i];
        for k in 0..i {
            sum -= a[i * n + k] * y[k];
        }
        y[i] = sum / a[i * n + i];
    }
    // Back solve L^T x = y
    let mut x = vec![0.0_f64; n];
    for i in (0..n).rev() {
        let mut sum = y[i];
        for k in (i + 1)..n {
            sum -= a[k * n + i] * x[k];
        }
        x[i] = sum / a[i * n + i];
    }
    Ok(x)
}

/// Extracts a solvable pressurized pipe network directly from `model.pipes`.
pub fn extract_pipe_network_from_model(model: &BimModel, reservoir_head_m: f64) -> Option<PipeNetwork> {
    if model.pipes.is_empty() {
        return None;
    }
    let snap_tol = 0.05; // 50 mm endpoint clustering
    let mut coords: Vec<[f64; 3]> = Vec::new();
    let find_or_insert = |coords: &mut Vec<[f64; 3]>, p: [f64; 3]| -> usize {
        for (i, c) in coords.iter().enumerate() {
            let d = ((c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2)).sqrt();
            if d <= snap_tol {
                return i;
            }
        }
        let idx = coords.len();
        coords.push(p);
        idx
    };

    let mut raw_links = Vec::new();
    let mut out_flow = Vec::new();
    let mut in_flow = Vec::new();

    for pipe in model.pipes.values() {
        if !(pipe.start.x.is_finite()
            && pipe.start.y.is_finite()
            && pipe.start.z.is_finite()
            && pipe.end.x.is_finite()
            && pipe.end.y.is_finite()
            && pipe.end.z.is_finite())
        {
            continue;
        }
        let u = find_or_insert(&mut coords, [pipe.start.x, pipe.start.y, pipe.start.z]);
        let v = find_or_insert(&mut coords, [pipe.end.x, pipe.end.y, pipe.end.z]);
        if u == v {
            continue;
        }
        if out_flow.len() < coords.len() {
            out_flow.resize(coords.len(), 0.0_f64);
            in_flow.resize(coords.len(), 0.0_f64);
        }
        let len = ((pipe.end.x - pipe.start.x).powi(2) + (pipe.end.y - pipe.start.y).powi(2) + (pipe.end.z - pipe.start.z).powi(2))
            .sqrt()
            .max(0.1);
        let q_m3_s = (pipe.flow_lps.abs() * 1e-3).max(0.0005);
        out_flow[u] += q_m3_s;
        in_flow[v] += q_m3_s;
        raw_links.push((pipe, u, v, len));
    }
    if raw_links.is_empty() {
        return None;
    }

    // Pick first source node (in_flow == 0, else node 0) in each connected component as Reservoir
    let n_nodes = coords.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n_nodes];
    for &(_, u, v, _) in &raw_links {
        adj[u].push(v);
        adj[v].push(u);
    }
    let mut comp_id = vec![None; n_nodes];
    let mut reservoirs = vec![false; n_nodes];
    let mut next_comp = 0usize;
    for start in 0..n_nodes {
        if comp_id[start].is_some() {
            continue;
        }
        let mut comp_nodes = Vec::new();
        let mut q = VecDeque::new();
        comp_id[start] = Some(next_comp);
        q.push_back(start);
        while let Some(c) = q.pop_front() {
            comp_nodes.push(c);
            for &nb in &adj[c] {
                if comp_id[nb].is_none() {
                    comp_id[nb] = Some(next_comp);
                    q.push_back(nb);
                }
            }
        }
        let res_node = comp_nodes.iter().copied().find(|&i| in_flow[i] == 0.0).unwrap_or(comp_nodes[0]);
        reservoirs[res_node] = true;
        next_comp += 1;
    }

    let mut nodes = Vec::with_capacity(n_nodes);
    for (i, c) in coords.iter().enumerate() {
        let id = if reservoirs[i] { format!("R{}", i + 1) } else { format!("J{}", i + 1) };
        let kind = if reservoirs[i] {
            HydraulicNodeKind::Reservoir { fixed_head_m: reservoir_head_m }
        } else {
            let demand = (in_flow[i] - out_flow[i]).max(0.0);
            HydraulicNodeKind::Junction { demand_m3_s: demand, elevation_m: c[2] }
        };
        nodes.push(HydraulicNode { id, kind });
    }

    let links = raw_links
        .into_iter()
        .map(|(pipe, u, v, len)| HydraulicLink {
            id: pipe.name.clone(),
            from: nodes[u].id.clone(),
            to: nodes[v].id.clone(),
            kind: HydraulicLinkKind::Pipe {
                length_m: len,
                diameter_m: pipe.diameter_m.max(0.015),
                roughness_m: 0.000_15,
                minor_loss_k: 0.5,
            },
        })
        .collect();

    Some(PipeNetwork { nodes, links })
}

// ============================================================================
// ASHRAE Handbook Ch. 21 Equal-Friction Duct Sizing & Tree Balancing
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctSegmentInput {
    pub id: String,
    pub parent: Option<String>,
    pub is_main: bool,
    pub airflow_m3_s: f64,
    pub length_m: f64,
    /// Sum of ASHRAE fitting local loss coefficients `ΣC`.
    pub sum_c: f64,
    /// Target rectangular aspect ratio `b / a` (default 1.5, clamped to `[1.0, 4.0]`).
    pub aspect_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuctSizingOptions {
    /// Target equal-friction pressure drop per meter (Pa/m, default `0.8`).
    pub target_friction_pa_m: f64,
    /// Terminal diffuser / grille static pressure loss (Pa, default `25.0`).
    pub terminal_static_pa: f64,
    /// Main duct velocity ceiling (m/s, default `7.5`).
    pub max_main_velocity_m_s: f64,
    /// Branch duct velocity ceiling (m/s, default `4.5`).
    pub max_branch_velocity_m_s: f64,
    /// Duct surface roughness (m, default `0.00009` galvanized steel).
    pub roughness_m: f64,
    /// Standard sheet-metal manufacturing increment (mm, default `25.0`).
    pub increment_mm: f64,
}

impl Default for DuctSizingOptions {
    fn default() -> Self {
        Self {
            target_friction_pa_m: 0.8,
            terminal_static_pa: 25.0,
            max_main_velocity_m_s: 7.5,
            max_branch_velocity_m_s: 4.5,
            roughness_m: DEFAULT_DUCT_ROUGHNESS_M,
            increment_mm: 25.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuctSegmentResult {
    pub id: String,
    pub parent: Option<String>,
    pub role: String,
    pub airflow_m3_s: f64,
    pub length_m: f64,
    pub sum_c: f64,
    pub exact_round_d_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub equiv_d_mm: f64,
    pub velocity_m_s: f64,
    pub velocity_status: String,
    pub reynolds: f64,
    pub friction_factor: f64,
    pub velocity_pressure_pa: f64,
    pub friction_loss_pa: f64,
    pub fitting_loss_pa: f64,
    pub total_loss_pa: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuctPathSummary {
    pub terminal_id: String,
    pub path: Vec<String>,
    pub duct_loss_pa: f64,
    pub total_required_pa: f64,
    pub damper_excess_pa: f64,
    pub is_critical_index_run: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuctSizingReport {
    pub target_friction_pa_m: f64,
    pub terminal_static_pa: f64,
    pub critical_index_run: Vec<String>,
    pub fan_total_pressure_pa: f64,
    pub fan_discharge_velocity_pressure_pa: f64,
    pub fan_static_pressure_pa: f64,
    pub segments: Vec<DuctSegmentResult>,
    pub paths: Vec<DuctPathSummary>,
}

/// Altshul–Tsal friction factor per ASHRAE Handbook — Fundamentals Ch. 21.
pub fn altshul_tsal_friction(re: f64, rel_rough: f64) -> f64 {
    if re <= 1e-12 {
        return 0.0;
    }
    if re < 2300.0 {
        return 64.0 / re;
    }
    let f_prime = 0.11 * (rel_rough + 68.0 / re).powf(0.25);
    if f_prime < 0.018 { 0.85 * f_prime + 0.0028 } else { f_prime }
}

/// Huebscher rectangular-to-round equivalent diameter `D_e` (m).
pub fn huebscher_equiv_diameter(a_m: f64, b_m: f64) -> f64 {
    1.30 * (a_m * b_m).powf(0.625) / (a_m + b_m).powf(0.25)
}

/// Sizes a duct tree using the ASHRAE equal-friction method and identifies the critical index run.
pub fn size_ashrae_duct_tree(inputs: &[DuctSegmentInput], opts: &DuctSizingOptions) -> Result<DuctSizingReport, MepNetworkError> {
    if inputs.is_empty() {
        return Err(MepNetworkError::EmptyNetwork);
    }
    if !(opts.target_friction_pa_m.is_finite()
        && opts.target_friction_pa_m > 0.0
        && opts.terminal_static_pa.is_finite()
        && opts.terminal_static_pa >= 0.0
        && opts.increment_mm.is_finite()
        && opts.increment_mm > 0.0
        && opts.max_main_velocity_m_s.is_finite()
        && opts.max_main_velocity_m_s > 0.0
        && opts.max_branch_velocity_m_s.is_finite()
        && opts.max_branch_velocity_m_s > 0.0
        && opts.roughness_m.is_finite()
        && opts.roughness_m >= 0.0)
    {
        return Err(MepNetworkError::InvalidInput("invalid ASHRAE duct sizing options".into()));
    }

    let mut seg_map: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, seg) in inputs.iter().enumerate() {
        if seg_map.insert(seg.id.as_str(), idx).is_some() {
            return Err(MepNetworkError::InvalidInput(format!("duplicate duct segment id '{}'", seg.id)));
        }
        if !(seg.airflow_m3_s.is_finite()
            && seg.airflow_m3_s > 0.0
            && seg.length_m.is_finite()
            && seg.length_m > 0.0
            && seg.sum_c.is_finite()
            && seg.sum_c >= 0.0)
        {
            return Err(MepNetworkError::InvalidInput(format!("invalid airflow/length/sum_c on duct '{}'", seg.id)));
        }
    }

    let mut results = Vec::with_capacity(inputs.len());
    let mut has_children = vec![false; inputs.len()];

    for seg in inputs {
        if let Some(p) = &seg.parent {
            let &pidx = seg_map
                .get(p.as_str())
                .ok_or_else(|| MepNetworkError::InvalidInput(format!("duct '{}' references unknown parent '{p}'", seg.id)))?;
            has_children[pidx] = true;
        }

        // Bisection for equal-friction round diameter D in [0.05, 3.0] m
        let mut lo = 0.05_f64;
        let mut hi = 3.0_f64;
        for _ in 0..80 {
            let mid = 0.5 * (lo + hi);
            let area = 0.25 * PI * mid * mid;
            let vel = seg.airflow_m3_s / area;
            let re = vel * mid / AIR_NU_M2_S;
            let f = altshul_tsal_friction(re, opts.roughness_m / mid);
            let dp_per_m = (f / mid) * 0.5 * AIR_RHO_KG_M3 * vel * vel;
            if dp_per_m > opts.target_friction_pa_m {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let d_eq_m = 0.5 * (lo + hi);

        // Convert to rectangular a x b using Huebscher's equation and round up to standard increment
        let ratio = if seg.aspect_ratio.is_finite() { seg.aspect_ratio.clamp(1.0, 4.0) } else { 1.5 };
        let a_exact_m = d_eq_m * (1.0 + ratio).powf(0.25) / (1.30 * ratio.powf(0.625));
        let b_exact_m = ratio * a_exact_m;
        let inc = opts.increment_mm;
        let mut a_mm = ((a_exact_m * 1_000.0) / inc).ceil() * inc;
        let mut b_mm = ((b_exact_m * 1_000.0) / inc).ceil() * inc;

        // Enforce velocity ceiling by upsizing width in standard increments if needed
        let v_limit = if seg.is_main { opts.max_main_velocity_m_s } else { opts.max_branch_velocity_m_s };
        for _ in 0..40 {
            let v_cur = seg.airflow_m3_s / ((a_mm * 1e-3) * (b_mm * 1e-3));
            if v_cur <= v_limit {
                break;
            }
            if b_mm / a_mm < 2.5 {
                b_mm += inc;
            } else {
                a_mm += inc;
            }
        }

        let a_m = a_mm * 1e-3;
        let b_m = b_mm * 1e-3;
        let de_m = huebscher_equiv_diameter(a_m, b_m);
        let vel = seg.airflow_m3_s / (a_m * b_m);
        let re = vel * de_m / AIR_NU_M2_S;
        let f = altshul_tsal_friction(re, opts.roughness_m / de_m);
        let p_v = 0.5 * AIR_RHO_KG_M3 * vel * vel;
        let dp_f = (f * seg.length_m / de_m) * p_v;
        let dp_fit = seg.sum_c * p_v;
        let dp_tot = dp_f + dp_fit;
        let v_status = if vel <= v_limit + 1e-9 { "PASS" } else { "FAIL" };

        results.push(DuctSegmentResult {
            id: seg.id.clone(),
            parent: seg.parent.clone(),
            role: if seg.is_main { "main" } else { "branch" }.into(),
            airflow_m3_s: round5(seg.airflow_m3_s),
            length_m: round5(seg.length_m),
            sum_c: round5(seg.sum_c),
            exact_round_d_mm: round2(d_eq_m * 1_000.0),
            width_mm: round2(a_mm),
            height_mm: round2(b_mm),
            equiv_d_mm: round2(de_m * 1_000.0),
            velocity_m_s: round5(vel),
            velocity_status: v_status.into(),
            reynolds: round2(re),
            friction_factor: round5(f),
            velocity_pressure_pa: round5(p_v),
            friction_loss_pa: round5(dp_f),
            fitting_loss_pa: round5(dp_fit),
            total_loss_pa: round5(dp_tot),
        });
    }

    // Trace root-to-terminal paths and find critical index run
    let mut paths: Vec<DuctPathSummary> = Vec::new();
    for (idx, seg) in inputs.iter().enumerate() {
        if has_children[idx] {
            continue;
        }
        let mut chain = Vec::new();
        let mut duct_loss = 0.0_f64;
        let mut cur = Some(idx);
        let mut steps = 0usize;
        while let Some(ci) = cur {
            steps += 1;
            if steps > inputs.len() {
                return Err(MepNetworkError::InvalidInput("cycle detected in duct tree parent links".into()));
            }
            chain.push(results[ci].id.clone());
            duct_loss += results[ci].total_loss_pa;
            cur = inputs[ci].parent.as_deref().and_then(|p| seg_map.get(p).copied());
        }
        chain.reverse();
        paths.push(DuctPathSummary {
            terminal_id: seg.id.clone(),
            path: chain,
            duct_loss_pa: round5(duct_loss),
            total_required_pa: round5(duct_loss + opts.terminal_static_pa),
            damper_excess_pa: 0.0,
            is_critical_index_run: false,
        });
    }

    if paths.is_empty() {
        return Err(MepNetworkError::InvalidInput("duct tree has no terminal leaf segments (cycle detected)".into()));
    }

    let mut crit_idx = 0usize;
    let mut fan_total = f64::NEG_INFINITY;
    for (i, p) in paths.iter().enumerate() {
        if p.total_required_pa > fan_total {
            fan_total = p.total_required_pa;
            crit_idx = i;
        }
    }
    for (i, p) in paths.iter_mut().enumerate() {
        p.is_critical_index_run = i == crit_idx;
        p.damper_excess_pa = round5((fan_total - p.total_required_pa).max(0.0));
    }

    let crit_run = paths[crit_idx].path.clone();
    let root_pv =
        crit_run.first().and_then(|root_id| seg_map.get(root_id.as_str()).copied()).map_or(0.0, |i| results[i].velocity_pressure_pa);
    let fan_static = (fan_total - root_pv).max(0.0);

    Ok(DuctSizingReport {
        target_friction_pa_m: opts.target_friction_pa_m,
        terminal_static_pa: opts.terminal_static_pa,
        critical_index_run: crit_run,
        fan_total_pressure_pa: round5(fan_total),
        fan_discharge_velocity_pressure_pa: round5(root_pv),
        fan_static_pressure_pa: round5(fan_static),
        segments: results,
        paths,
    })
}

/// Extracts an ASHRAE duct tree directly from `model.ducts`.
pub fn extract_duct_tree_from_model(model: &BimModel) -> Vec<DuctSegmentInput> {
    let ducts: Vec<_> = model.ducts.values().collect();
    if ducts.is_empty() {
        return Vec::new();
    }
    let snap_tol = 0.15;
    let mut out = Vec::with_capacity(ducts.len());
    for (i, d) in ducts.iter().enumerate() {
        // Parent is any earlier duct (j < i, preventing cycles) whose end is within snap_tol of this duct's start
        let mut parent = None;
        for cand in ducts.iter().take(i) {
            let dist = ((cand.end.x - d.start.x).powi(2) + (cand.end.y - d.start.y).powi(2) + (cand.end.z - d.start.z).powi(2)).sqrt();
            if dist <= snap_tol {
                parent = Some(cand.name.clone());
                break;
            }
        }
        let len = ((d.end.x - d.start.x).powi(2) + (d.end.y - d.start.y).powi(2) + (d.end.z - d.start.z).powi(2)).sqrt().max(0.2);
        let q_m3_s = (d.airflow_lps.abs() * 1e-3).max(0.05);
        let is_main = parent.is_none() || q_m3_s >= 0.5;
        let aspect = if d.height_m > 1e-3 && d.width_m > 1e-3 {
            (d.width_m.max(d.height_m) / d.width_m.min(d.height_m)).clamp(1.0, 4.0)
        } else {
            1.5
        };
        out.push(DuctSegmentInput {
            id: d.name.clone(),
            parent,
            is_main,
            airflow_m3_s: q_m3_s,
            length_m: len,
            sum_c: if is_main { 0.45 } else { 1.85 },
            aspect_ratio: aspect,
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MepAnalysisBundle {
    pub pipe_network: Option<PipeNetworkReport>,
    pub duct_sizing: Option<DuctSizingReport>,
}

/// Runs both Todini–Pilati pipe hydraulics and ASHRAE equal-friction duct sizing on a `BimModel`.
pub fn analyze_model_mep(model: &BimModel, reservoir_head_m: f64, target_friction_pa_m: f64) -> Result<MepAnalysisBundle, MepNetworkError> {
    let pipe_network = match extract_pipe_network_from_model(model, reservoir_head_m) {
        Some(net) => Some(solve_pipe_network(&net, &PipeSolveOptions::default())?),
        None => None,
    };
    let duct_inputs = extract_duct_tree_from_model(model);
    let duct_sizing = if duct_inputs.is_empty() {
        None
    } else {
        let opts = DuctSizingOptions { target_friction_pa_m, ..DuctSizingOptions::default() };
        Some(size_ashrae_duct_tree(&duct_inputs, &opts)?)
    };
    if pipe_network.is_none() && duct_sizing.is_none() {
        return Err(MepNetworkError::EmptyNetwork);
    }
    Ok(MepAnalysisBundle { pipe_network, duct_sizing })
}

/// Formats a `MepAnalysisBundle` as a concise engineering Markdown report.
pub fn mep_report_to_markdown(bundle: &MepAnalysisBundle) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# RevCraft MEP Network Hydraulics & ASHRAE Duct Sizing");

    if let Some(pipes) = &bundle.pipe_network {
        let _ = writeln!(
            out,
            "\n## Pressurized Pipe Network (Todini–Pilati GGA)\n- **Converged**: `{}` in **{}** iterations (`max |ΔH| = {:.2e} m`, `max |ΔQ| = {:.2e} m³/s`, `max mass residual = {:.2e} m³/s`)\n",
            pipes.converged, pipes.iterations, pipes.max_head_delta_m, pipes.max_flow_delta_m3_s, pipes.max_mass_residual_m3_s
        );
        let _ = writeln!(out, "| Link | Route | Kind | Q (L/s) | V (m/s) | Re | f | h_L (m) | Status |");
        let _ = writeln!(out, "|---|---|---|---:|---:|---:|---:|---:|---|");
        for l in &pipes.links {
            let _ = writeln!(
                out,
                "| `{}` | `{} → {}` | {} | {:.2} | {:.2} | {:.0} | {:.4} | {:.3} | {} |",
                l.id, l.from, l.to, l.kind, l.flow_lps, l.velocity_m_s, l.reynolds, l.friction_factor, l.headloss_m, l.velocity_status
            );
        }
    }

    if let Some(ducts) = &bundle.duct_sizing {
        let _ = writeln!(
            out,
            "\n## ASHRAE Equal-Friction Duct Sizing ({:.2} Pa/m)\n- **Critical Index Run**: `{}`\n- **Fan Total Pressure**: {:.2} Pa (`P_v,discharge = {:.2} Pa`, **Fan Static Pressure**: {:.2} Pa)\n",
            ducts.target_friction_pa_m,
            ducts.critical_index_run.join(" → "),
            ducts.fan_total_pressure_pa,
            ducts.fan_discharge_velocity_pressure_pa,
            ducts.fan_static_pressure_pa
        );
        let _ = writeln!(out, "| Segment | Role | Q (m³/s) | Rect (mm) | D_e (mm) | V (m/s) | ΔP_tot (Pa) | Check |");
        let _ = writeln!(out, "|---|---|---:|---|---:|---:|---:|---|");
        for s in &ducts.segments {
            let _ = writeln!(
                out,
                "| `{}` | {} | {:.3} | {:.0}×{:.0} | {:.1} | {:.2} | {:.2} | {} |",
                s.id, s.role, s.airflow_m3_s, s.width_mm, s.height_mm, s.equiv_d_mm, s.velocity_m_s, s.total_loss_pa, s.velocity_status
            );
        }
    }

    out
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round5(v: f64) -> f64 {
    (v * 100_000.0).round() / 100_000.0
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gga_two_loop_eight_pipe_water_network_matches_verified_benchmark() {
        let net = PipeNetwork {
            nodes: vec![
                HydraulicNode { id: "R1".into(), kind: HydraulicNodeKind::Reservoir { fixed_head_m: 210.0 } },
                HydraulicNode { id: "J2".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 100.0 / 3600.0, elevation_m: 150.0 } },
                HydraulicNode { id: "J3".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 100.0 / 3600.0, elevation_m: 160.0 } },
                HydraulicNode { id: "J4".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 120.0 / 3600.0, elevation_m: 155.0 } },
                HydraulicNode { id: "J5".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 270.0 / 3600.0, elevation_m: 150.0 } },
                HydraulicNode { id: "J6".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 330.0 / 3600.0, elevation_m: 165.0 } },
                HydraulicNode { id: "J7".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 200.0 / 3600.0, elevation_m: 160.0 } },
            ],
            links: vec![
                ("P1", "R1", "J2", 0.450),
                ("P2", "J2", "J3", 0.250),
                ("P3", "J2", "J4", 0.400),
                ("P4", "J4", "J5", 0.200),
                ("P5", "J4", "J6", 0.350),
                ("P6", "J6", "J7", 0.250),
                ("P7", "J3", "J5", 0.250),
                ("P8", "J5", "J7", 0.200),
            ]
            .into_iter()
            .map(|(id, from, to, d)| HydraulicLink {
                id: id.into(),
                from: from.into(),
                to: to.into(),
                kind: HydraulicLinkKind::Pipe { length_m: 1000.0, diameter_m: d, roughness_m: 0.000_26, minor_loss_k: 0.0 },
            })
            .collect(),
        };

        let rep = solve_pipe_network(&net, &PipeSolveOptions::default())
            .ok()
            .unwrap_or_else(|| unreachable!("2-loop water benchmark must converge"));
        assert!(rep.converged);
        assert!(rep.iterations <= 15, "iterations={}", rep.iterations);
        assert!(rep.max_mass_residual_m3_s < 1e-9);

        let head = |id: &str| -> f64 { rep.nodes.iter().find(|n| n.id == id).map_or(0.0, |n| n.head_m) };
        let flow = |id: &str| -> f64 { rep.links.iter().find(|l| l.id == id).map_or(0.0, |l| l.flow_m3_s) };

        // Verified benchmark values (Alperovits & Shamir topology, Darcy–Weisbach)
        assert!((head("J2") - 202.25209).abs() < 0.05, "J2={}", head("J2"));
        assert!((head("J3") - 191.97297).abs() < 0.05, "J3={}", head("J3"));
        assert!((head("J4") - 195.88253).abs() < 0.05, "J4={}", head("J4"));
        assert!((head("J5") - 187.71569).abs() < 0.05, "J5={}", head("J5"));
        assert!((head("J6") - 190.34037).abs() < 0.05, "J6={}", head("J6"));
        assert!((head("J7") - 186.87678).abs() < 0.05, "J7={}", head("J7"));

        assert!((flow("P1") - 0.311111).abs() < 1e-4, "P1={}", flow("P1"));
        assert!((flow("P2") - 0.076602).abs() < 2e-4, "P2={}", flow("P2"));
        assert!((flow("P3") - 0.206731).abs() < 2e-4, "P3={}", flow("P3"));
        assert!((flow("P8") - 0.011639).abs() < 2e-4, "P8={}", flow("P8"));
    }

    #[test]
    fn gga_single_loop_parabolic_pump_network_matches_verified_benchmark() {
        let net = PipeNetwork {
            nodes: vec![
                HydraulicNode { id: "R0".into(), kind: HydraulicNodeKind::Reservoir { fixed_head_m: 100.0 } },
                HydraulicNode { id: "J1".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 0.02, elevation_m: 100.0 } },
                HydraulicNode { id: "J2".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 0.04, elevation_m: 100.0 } },
                HydraulicNode { id: "J3".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 0.02, elevation_m: 100.0 } },
            ],
            links: vec![
                HydraulicLink {
                    id: "PUMP1".into(),
                    from: "R0".into(),
                    to: "J1".into(),
                    kind: HydraulicLinkKind::Pump { shutoff_head_m: 60.0, resistance_r: 2000.0, exponent_n: 2.0, speed_ratio: 1.0 },
                },
                HydraulicLink {
                    id: "P1".into(),
                    from: "J1".into(),
                    to: "J2".into(),
                    kind: HydraulicLinkKind::Pipe { length_m: 500.0, diameter_m: 0.25, roughness_m: 0.000_15, minor_loss_k: 1.5 },
                },
                HydraulicLink {
                    id: "P2".into(),
                    from: "J1".into(),
                    to: "J3".into(),
                    kind: HydraulicLinkKind::Pipe { length_m: 600.0, diameter_m: 0.20, roughness_m: 0.000_15, minor_loss_k: 2.0 },
                },
                HydraulicLink {
                    id: "P3".into(),
                    from: "J2".into(),
                    to: "J3".into(),
                    kind: HydraulicLinkKind::Pipe { length_m: 400.0, diameter_m: 0.15, roughness_m: 0.000_15, minor_loss_k: 1.0 },
                },
            ],
        };

        let rep = solve_pipe_network(&net, &PipeSolveOptions::default())
            .ok()
            .unwrap_or_else(|| unreachable!("pump network benchmark must converge"));
        assert!(rep.converged);

        let j1 = rep.nodes.iter().find(|n| n.id == "J1").map_or(0.0, |n| n.head_m);
        let j2 = rep.nodes.iter().find(|n| n.id == "J2").map_or(0.0, |n| n.head_m);
        let q_pump = rep.links.iter().find(|l| l.id == "PUMP1").map_or(0.0, |l| l.flow_m3_s);
        let q_p3 = rep.links.iter().find(|l| l.id == "P3").map_or(0.0, |l| l.flow_m3_s);

        assert!((j1 - 147.20000).abs() < 0.02, "J1={j1}");
        assert!((j2 - 145.84348).abs() < 0.05, "J2={j2}");
        assert!((q_pump - 0.08).abs() < 1e-5, "PUMP1={q_pump}");
        assert!(q_p3 < 0.0, "expected reverse laminar flow in P3, got {q_p3}");
    }

    #[test]
    fn gga_rejects_zero_reservoir_and_disconnected_islands() {
        let no_res = PipeNetwork {
            nodes: vec![
                HydraulicNode { id: "J1".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 0.01, elevation_m: 0.0 } },
                HydraulicNode { id: "J2".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: -0.01, elevation_m: 0.0 } },
            ],
            links: vec![HydraulicLink {
                id: "P1".into(),
                from: "J1".into(),
                to: "J2".into(),
                kind: HydraulicLinkKind::Pipe { length_m: 100.0, diameter_m: 0.1, roughness_m: 0.0001, minor_loss_k: 0.0 },
            }],
        };
        assert_eq!(solve_pipe_network(&no_res, &PipeSolveOptions::default()), Err(MepNetworkError::NoFixedHeadNode));

        let disconnected = PipeNetwork {
            nodes: vec![
                HydraulicNode { id: "R1".into(), kind: HydraulicNodeKind::Reservoir { fixed_head_m: 40.0 } },
                HydraulicNode { id: "J1".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 0.01, elevation_m: 0.0 } },
                HydraulicNode { id: "J_ISO".into(), kind: HydraulicNodeKind::Junction { demand_m3_s: 0.005, elevation_m: 0.0 } },
            ],
            links: vec![HydraulicLink {
                id: "P1".into(),
                from: "R1".into(),
                to: "J1".into(),
                kind: HydraulicLinkKind::Pipe { length_m: 50.0, diameter_m: 0.1, roughness_m: 0.0001, minor_loss_k: 0.0 },
            }],
        };
        assert_eq!(
            solve_pipe_network(&disconnected, &PipeSolveOptions::default()),
            Err(MepNetworkError::DisconnectedComponent(vec!["J_ISO".into()]))
        );
    }

    #[test]
    fn ashrae_three_branch_duct_tree_matches_verified_benchmark() {
        let inputs = vec![
            DuctSegmentInput {
                id: "M1".into(),
                parent: None,
                is_main: true,
                airflow_m3_s: 1.25,
                length_m: 12.0,
                sum_c: 0.45,
                aspect_ratio: 1.4,
            },
            DuctSegmentInput {
                id: "M2".into(),
                parent: Some("M1".into()),
                is_main: true,
                airflow_m3_s: 0.85,
                length_m: 10.0,
                sum_c: 0.30,
                aspect_ratio: 1.4,
            },
            DuctSegmentInput {
                id: "B1".into(),
                parent: Some("M1".into()),
                is_main: false,
                airflow_m3_s: 0.40,
                length_m: 18.0,
                sum_c: 2.10,
                aspect_ratio: 1.5,
            },
            DuctSegmentInput {
                id: "B2".into(),
                parent: Some("M2".into()),
                is_main: false,
                airflow_m3_s: 0.35,
                length_m: 14.0,
                sum_c: 1.85,
                aspect_ratio: 1.3,
            },
            DuctSegmentInput {
                id: "B3".into(),
                parent: Some("M2".into()),
                is_main: false,
                airflow_m3_s: 0.50,
                length_m: 22.0,
                sum_c: 2.25,
                aspect_ratio: 1.35,
            },
        ];

        let rep = size_ashrae_duct_tree(&inputs, &DuctSizingOptions::default())
            .ok()
            .unwrap_or_else(|| unreachable!("ASHRAE duct tree benchmark must succeed"));
        assert_eq!(rep.critical_index_run, vec!["M1", "M2", "B3"]);
        assert!(rep.segments.iter().all(|s| s.velocity_status == "PASS"), "all duct velocities must pass ASHRAE limits");
        assert!((rep.fan_total_pressure_pa - 86.4).abs() < 6.0, "fan_total={}", rep.fan_total_pressure_pa);
        assert!(
            rep.fan_static_pressure_pa > 55.0 && rep.fan_static_pressure_pa < rep.fan_total_pressure_pa,
            "fan_static={}",
            rep.fan_static_pressure_pa
        );
    }
}
