//! Phase 32 — Dedicated Analytical Engineering Solver APIs:
//! 1. MEP Hydraulic (Todini–Pilati GGA) & ASHRAE Ch. 21 Duct Network Pressure-Drop Solver (`/api/studio/mep/network-solve`)
//! 2. 4D/5D Earned Value Management (EVM) & Cashflow S-Curve Solver (`/api/studio/schedule/evm`)
//! 3. 3D Structural FEA Portal Frame, P-Delta & Modal Eigenvalue Solver (`/api/studio/structural/fea`)
//! 4. Daylight (BRE Split-Flux) & ISO 13790 / NYCECC 2020 Thermal Balance BEM Solver (`/api/studio/energy/bem`)

use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_engineering::bim::bem::{
    BemReport, DaylightResult, DaylightRoomInput, EnvelopePreset, analyze_model_bem, bem_report_to_markdown, split_flux_daylight_factor,
};
use revcraft_engineering::bim::mep_network::{
    DuctSegmentInput, DuctSizingOptions, HydraulicLinkKind, HydraulicNodeKind, MepAnalysisBundle, PipeNetwork, PipeSolveOptions,
    analyze_model_mep, mep_report_to_markdown, size_ashrae_duct_tree, solve_pipe_network,
};
use revcraft_engineering::bim::schedule4d::{
    ActivityProgress, Schedule4dReport, ScheduleActivity, ScheduleDependency, compute_evm_snapshot, schedule_report_to_markdown,
    solve_pdm_schedule, synthesize_schedule_from_model,
};
use revcraft_engineering::bridge::rvt_writer_to_bim_model;
use revcraft_engineering::fea::{FeaLoadOptions, FeaReport, NodalLoad, fea_report_to_markdown, solve_saf_fea};
use revcraft_engineering::saf::extract_saf_model;
use serde::{Deserialize, Serialize};

use crate::{StudioState, require_studio_role};

const MAX_PIPE_NODES: usize = 512;
const MAX_PIPE_LINKS: usize = 1024;
const MAX_DUCT_SEGMENTS: usize = 512;
const MAX_EVM_ACTIVITIES: usize = 5_000;
const MAX_EVM_DEPENDENCIES: usize = 20_000;
const MAX_FEA_NODAL_LOADS: usize = 512;
const MAX_MODAL_MODES: usize = 16;
const MAX_DAYLIGHT_ROOMS: usize = 256;
const MAX_WINDOWS_PER_ROOM: usize = 64;

fn check_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || !(min..=max).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in [{min}, {max}]")));
    }
    Ok(v)
}

fn check_finite_gt(field: &str, v: f64, min_exclusive: f64, max: f64) -> Result<f64, (StatusCode, String)> {
    if !v.is_finite() || !(v > min_exclusive && v <= max) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be finite in ({min_exclusive}, {max}]")));
    }
    Ok(v)
}

// =========================================================================
// 1. MEP Hydraulic & ASHRAE Ch. 21 Duct Network Pressure-Drop Solver API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MepNetworkSolveRequest {
    /// `"model"` (default) bridges pipes/ducts from the live Studio model;
    /// `"custom"` solves caller-supplied `pipe_network` and/or `duct_segments`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Fixed reservoir supply head (m) for model-bridged hydraulic analysis (default `35.0`).
    #[serde(default)]
    pub reservoir_head_m: Option<f64>,
    /// Target ASHRAE Ch. 21 equal-friction pressure drop (Pa/m, default `0.8`).
    #[serde(default)]
    pub target_friction_pa_m: Option<f64>,
    /// Optional custom pressurized pipe network (used when `mode == "custom"` or supplied directly).
    #[serde(default)]
    pub pipe_network: Option<PipeNetwork>,
    /// Optional custom ASHRAE duct tree segments.
    #[serde(default)]
    pub duct_segments: Option<Vec<DuctSegmentInput>>,
    /// Optional custom ASHRAE duct sizing options.
    #[serde(default)]
    pub duct_options: Option<DuctSizingOptions>,
    /// Include formatted Markdown engineering report.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMepNetworkSolveResponse {
    pub mode: String,
    pub bundle: MepAnalysisBundle,
    pub markdown: Option<String>,
}

pub(crate) fn solve_studio_mep_network_inner(
    state: &StudioState,
    req: MepNetworkSolveRequest,
) -> Result<StudioMepNetworkSolveResponse, (StatusCode, String)> {
    let reservoir_head_m = check_finite_gt("reservoir_head_m", req.reservoir_head_m.unwrap_or(35.0), 0.0, 500.0)?;
    let target_friction_pa_m = check_finite_gt("target_friction_pa_m", req.target_friction_pa_m.unwrap_or(0.8), 0.05, 50.0)?;

    let has_custom = req.pipe_network.is_some() || req.duct_segments.is_some();
    let mode_norm = match req.mode.as_deref() {
        Some(m) => {
            let low = m.trim().to_ascii_lowercase();
            if !matches!(low.as_str(), "model" | "custom") {
                return Err((StatusCode::BAD_REQUEST, format!("unsupported mode '{m}' (expected 'model' or 'custom')")));
            }
            low
        }
        None => {
            if has_custom {
                "custom".to_string()
            } else {
                "model".to_string()
            }
        }
    };

    let bundle = if mode_norm == "custom" {
        if !has_custom {
            return Err((StatusCode::BAD_REQUEST, "mode='custom' requires at least one of pipe_network or duct_segments".to_string()));
        }
        let pipe_network = match req.pipe_network {
            Some(net) => {
                if net.nodes.len() > MAX_PIPE_NODES {
                    return Err((StatusCode::BAD_REQUEST, format!("pipe_network exceeds {MAX_PIPE_NODES} nodes")));
                }
                if net.links.len() > MAX_PIPE_LINKS {
                    return Err((StatusCode::BAD_REQUEST, format!("pipe_network exceeds {MAX_PIPE_LINKS} links")));
                }
                for node in &net.nodes {
                    if node.id.trim().is_empty() {
                        return Err((StatusCode::BAD_REQUEST, "pipe_network node id cannot be empty".to_string()));
                    }
                    match node.kind {
                        HydraulicNodeKind::Junction { demand_m3_s, elevation_m } => {
                            check_finite_range("pipe_network.node.demand_m3_s", demand_m3_s, -100.0, 100.0)?;
                            check_finite_range("pipe_network.node.elevation_m", elevation_m, -1000.0, 10_000.0)?;
                        }
                        HydraulicNodeKind::Reservoir { fixed_head_m } => {
                            check_finite_range("pipe_network.node.fixed_head_m", fixed_head_m, -1000.0, 10_000.0)?;
                        }
                    }
                }
                for link in &net.links {
                    if link.id.trim().is_empty() || link.from.trim().is_empty() || link.to.trim().is_empty() {
                        return Err((StatusCode::BAD_REQUEST, "pipe_network link id/from/to cannot be empty".to_string()));
                    }
                    match link.kind {
                        HydraulicLinkKind::Pipe { length_m, diameter_m, roughness_m, minor_loss_k } => {
                            check_finite_gt("pipe_network.link.length_m", length_m, 0.0, 100_000.0)?;
                            check_finite_gt("pipe_network.link.diameter_m", diameter_m, 0.0, 10.0)?;
                            check_finite_range("pipe_network.link.roughness_m", roughness_m, 0.0, 0.1)?;
                            check_finite_range("pipe_network.link.minor_loss_k", minor_loss_k, 0.0, 1000.0)?;
                        }
                        HydraulicLinkKind::Pump { shutoff_head_m, resistance_r, exponent_n, speed_ratio } => {
                            check_finite_gt("pipe_network.pump.shutoff_head_m", shutoff_head_m, 0.0, 1000.0)?;
                            check_finite_gt("pipe_network.pump.resistance_r", resistance_r, 0.0, 1e9)?;
                            check_finite_range("pipe_network.pump.exponent_n", exponent_n, 1.0, 4.0)?;
                            check_finite_gt("pipe_network.pump.speed_ratio", speed_ratio, 0.0, 3.0)?;
                        }
                    }
                }
                let rep = solve_pipe_network(&net, &PipeSolveOptions::default())
                    .map_err(|e| (StatusCode::BAD_REQUEST, format!("pipe network solver error: {e}")))?;
                Some(rep)
            }
            None => None,
        };
        let duct_sizing = match req.duct_segments {
            Some(segs) => {
                if segs.len() > MAX_DUCT_SEGMENTS {
                    return Err((StatusCode::BAD_REQUEST, format!("duct_segments exceeds {MAX_DUCT_SEGMENTS} segments")));
                }
                for seg in &segs {
                    if seg.id.trim().is_empty() {
                        return Err((StatusCode::BAD_REQUEST, "duct_segments.id cannot be empty".to_string()));
                    }
                    check_finite_gt("duct_segments.airflow_m3_s", seg.airflow_m3_s, 0.0, 1000.0)?;
                    check_finite_gt("duct_segments.length_m", seg.length_m, 0.0, 10_000.0)?;
                    check_finite_range("duct_segments.sum_c", seg.sum_c, 0.0, 1000.0)?;
                    check_finite_range("duct_segments.aspect_ratio", seg.aspect_ratio, 1.0, 4.0)?;
                }
                let mut opts = req.duct_options.unwrap_or_default();
                if req.target_friction_pa_m.is_some() {
                    opts.target_friction_pa_m = target_friction_pa_m;
                }
                check_finite_gt("duct_options.target_friction_pa_m", opts.target_friction_pa_m, 0.05, 50.0)?;
                check_finite_range("duct_options.terminal_static_pa", opts.terminal_static_pa, 0.0, 2000.0)?;
                check_finite_gt("duct_options.max_main_velocity_m_s", opts.max_main_velocity_m_s, 0.5, 40.0)?;
                check_finite_gt("duct_options.max_branch_velocity_m_s", opts.max_branch_velocity_m_s, 0.5, 40.0)?;
                check_finite_gt("duct_options.roughness_m", opts.roughness_m, 0.0, 0.05)?;
                check_finite_gt("duct_options.increment_mm", opts.increment_mm, 1.0, 200.0)?;
                let rep =
                    size_ashrae_duct_tree(&segs, &opts).map_err(|e| (StatusCode::BAD_REQUEST, format!("duct sizing solver error: {e}")))?;
                Some(rep)
            }
            None => None,
        };
        MepAnalysisBundle { pipe_network, duct_sizing }
    } else {
        if has_custom || req.duct_options.is_some() {
            return Err((
                StatusCode::BAD_REQUEST,
                "mode='model' cannot be combined with custom pipe_network, duct_segments, or duct_options".to_string(),
            ));
        }
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let bim = rvt_writer_to_bim_model(&w);
        drop(w);
        analyze_model_mep(&bim, reservoir_head_m, target_friction_pa_m)
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("model MEP analysis error: {e}")))?
    };

    let markdown = req.include_markdown.then(|| mep_report_to_markdown(&bundle));
    Ok(StudioMepNetworkSolveResponse { mode: mode_norm, bundle, markdown })
}

pub(crate) async fn post_studio_mep_network_solve(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<MepNetworkSolveRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || solve_studio_mep_network_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "MEP network solver task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 2. 4D/5D Earned Value Management (EVM) & Cashflow S-Curve API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleEvmRequest {
    /// Optional project title when solving a custom PDM schedule.
    #[serde(default)]
    pub project_name: Option<String>,
    /// Regional City Cost Index multiplier for model-bridged 5D QTO synthesis (default `1.0`, `[0.1, 10.0]`).
    #[serde(default)]
    pub cci: Option<f64>,
    /// Optional custom PDM schedule activities; when omitted, synthesizes 4D/5D schedule from the live model.
    #[serde(default)]
    pub activities: Option<Vec<ScheduleActivity>>,
    /// Optional PDM precedence dependencies (used when `activities` is supplied).
    #[serde(default)]
    pub dependencies: Option<Vec<ScheduleDependency>>,
    /// Optional status date (working days from project start) for Earned Value Management snapshot.
    #[serde(default)]
    pub data_date: Option<f64>,
    /// Optional actual progress & cost entries per activity for EVM computation.
    #[serde(default)]
    pub progress: Option<Vec<ActivityProgress>>,
    /// Include formatted Markdown 4D/5D schedule & EVM report.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioScheduleEvmResponse {
    pub source: String,
    pub report: Schedule4dReport,
    pub markdown: Option<String>,
}

pub(crate) fn run_studio_4d_evm_schedule_inner(
    state: &StudioState,
    req: ScheduleEvmRequest,
) -> Result<StudioScheduleEvmResponse, (StatusCode, String)> {
    let cci = check_finite_range("cci", req.cci.unwrap_or(1.0), 0.1, 10.0)?;
    if let Some(dd) = req.data_date {
        check_finite_range("data_date", dd, 0.0, 100_000.0)?;
    }
    if let Some(ref prog) = req.progress {
        if prog.len() > MAX_EVM_ACTIVITIES {
            return Err((StatusCode::BAD_REQUEST, format!("progress exceeds {MAX_EVM_ACTIVITIES} entries")));
        }
        let mut seen_prog_ids = HashSet::with_capacity(prog.len());
        for p in prog {
            let trimmed = p.id.trim();
            if trimmed.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "progress entry id cannot be empty".to_string()));
            }
            if !seen_prog_ids.insert(trimmed.to_string()) {
                return Err((StatusCode::BAD_REQUEST, format!("duplicate progress entry id '{trimmed}'")));
            }
            check_finite_range("progress.actual_pct", p.actual_pct, 0.0, 1.0)?;
            check_finite_range("progress.actual_cost", p.actual_cost, 0.0, 1e12)?;
        }
    }

    let (source, mut report) = if let Some(activities) = req.activities {
        if activities.len() > MAX_EVM_ACTIVITIES {
            return Err((StatusCode::BAD_REQUEST, format!("activities exceeds {MAX_EVM_ACTIVITIES}")));
        }
        let deps = req.dependencies.unwrap_or_default();
        if deps.len() > MAX_EVM_DEPENDENCIES {
            return Err((StatusCode::BAD_REQUEST, format!("dependencies exceeds {MAX_EVM_DEPENDENCIES}")));
        }
        let title = req.project_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("RevCraft Studio Schedule");
        let rep =
            solve_pdm_schedule(title, &activities, &deps).map_err(|e| (StatusCode::BAD_REQUEST, format!("PDM schedule error: {e}")))?;
        ("custom_pdm".to_string(), rep)
    } else {
        if req.dependencies.is_some() {
            return Err((StatusCode::BAD_REQUEST, "dependencies cannot be supplied without custom activities".to_string()));
        }
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let bim = rvt_writer_to_bim_model(&w);
        drop(w);
        let rep = synthesize_schedule_from_model(&bim, cci)
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("model schedule synthesis error: {e}")))?;
        ("model_synthesized".to_string(), rep)
    };

    if req.data_date.is_some() || req.progress.is_some() {
        let dd = req.data_date.unwrap_or(0.0);
        let prog = req.progress.unwrap_or_default();
        if !prog.is_empty() {
            let known_ids: HashSet<&str> = report.activities.iter().map(|a| a.id.as_str()).collect();
            for p in &prog {
                if !known_ids.contains(p.id.as_str()) {
                    return Err((StatusCode::BAD_REQUEST, format!("progress entry id '{}' does not match any activity in schedule", p.id)));
                }
            }
        }
        let snap = compute_evm_snapshot(&report, dd, &prog);
        report.evm = Some(snap);
    }

    let markdown = req.include_markdown.then(|| schedule_report_to_markdown(&report));
    Ok(StudioScheduleEvmResponse { source, report, markdown })
}

pub(crate) async fn post_studio_4d_evm_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ScheduleEvmRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || run_studio_4d_evm_schedule_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "4D/5D EVM solver task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 3. 3D Structural FEA Portal Frame / P-Delta / Modal Solver API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuralFeaRequest {
    /// SAF analytical node snap tolerance in meters (default `0.25`, `[0.01, 2.0]`).
    #[serde(default)]
    pub saf_snap_tol_m: Option<f64>,
    /// SAF base support condition: `"Rigid"` (default), `"Pinned"`, or `"Hinged"`.
    #[serde(default)]
    pub saf_support_type: Option<String>,
    /// Factored gravity UDL downward (`-Z`) on horizontal beams (kN/m, default `12.0`, `[0.0, 500.0]`).
    #[serde(default)]
    pub beam_udl_kn_m: Option<f64>,
    /// Self-weight load factor (default `1.35`, `[0.0, 5.0]`).
    #[serde(default)]
    pub self_weight_factor: Option<f64>,
    /// Uniform gravity pressure downward (`-Z`) on horizontal slabs (kPa, default `0.0`, `[0.0, 200.0]`).
    #[serde(default)]
    pub slab_pressure_kpa: Option<f64>,
    /// Optional point loads applied at named SAF nodes.
    #[serde(default)]
    pub nodal_loads: Option<Vec<NodalLoad>>,
    /// Enable iterative geometric-stiffness P-Delta second-order analysis.
    #[serde(default)]
    pub p_delta: bool,
    /// Maximum P-Delta iterations (default `20`, `[1, 50]`).
    #[serde(default)]
    pub p_delta_max_iters: Option<usize>,
    /// P-Delta relative displacement convergence tolerance (default `1e-5`, `[1e-9, 1e-1]`).
    #[serde(default)]
    pub p_delta_tol: Option<f64>,
    /// Number of lowest natural eigenmodes to extract via Subspace Iteration (`0..=16`).
    #[serde(default)]
    pub modal_modes: Option<usize>,
    /// Optional total lateral seismic/wind base shear in global `+X` (kN, `[-10000, 10000]`).
    #[serde(default)]
    pub lateral_x_kn: Option<f64>,
    /// Allowable inter-story drift ratio `Δ/h` (default `0.020`, `(0.001, 0.1]`).
    #[serde(default)]
    pub story_drift_limit: Option<f64>,
    /// Optional subset of Studio element IDs to include in the FEA model (e.g. an isolated framing bay).
    /// When omitted, all structural elements in the live Studio model are extracted.
    #[serde(default)]
    pub element_ids: Option<Vec<u32>>,
    /// Include floor/slab and structural-wall surface plate elements in the SAF extraction (default `true`).
    /// Set to `false` for frame-only (columns + beams + point supports) portal-frame analysis.
    #[serde(default = "default_true")]
    pub include_surface_members: bool,
    /// Include formatted Markdown FEA engineering report.
    #[serde(default)]
    pub include_markdown: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioStructuralFeaResponse {
    pub saf_nodes: usize,
    pub saf_curve_members: usize,
    pub saf_surface_members: usize,
    pub report: FeaReport,
    pub markdown: Option<String>,
}

pub(crate) fn run_studio_structural_fea_inner(
    state: &StudioState,
    req: StructuralFeaRequest,
) -> Result<StudioStructuralFeaResponse, (StatusCode, String)> {
    let snap_tol = check_finite_range("saf_snap_tol_m", req.saf_snap_tol_m.unwrap_or(0.25), 0.01, 2.0)?;
    let support_type = match req.saf_support_type.as_deref().unwrap_or("Rigid").trim() {
        "Rigid" | "rigid" => "Rigid",
        "Pinned" | "pinned" => "Pinned",
        "Hinged" | "hinged" => "Hinged",
        other => {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported saf_support_type '{other}' (expected Rigid, Pinned, or Hinged)")));
        }
    };

    let beam_udl_kn_m = check_finite_range("beam_udl_kn_m", req.beam_udl_kn_m.unwrap_or(12.0), 0.0, 500.0)?;
    let self_weight_factor = check_finite_range("self_weight_factor", req.self_weight_factor.unwrap_or(1.35), 0.0, 5.0)?;
    let slab_pressure_kpa = check_finite_range("slab_pressure_kpa", req.slab_pressure_kpa.unwrap_or(0.0), 0.0, 200.0)?;
    let p_delta_max_iters = req.p_delta_max_iters.unwrap_or(20);
    if !(1..=50).contains(&p_delta_max_iters) {
        return Err((StatusCode::BAD_REQUEST, "p_delta_max_iters must be in [1, 50]".to_string()));
    }
    let p_delta_tol = check_finite_range("p_delta_tol", req.p_delta_tol.unwrap_or(1e-5), 1e-9, 1e-1)?;
    let modal_modes = req.modal_modes.unwrap_or(0);
    if modal_modes > MAX_MODAL_MODES {
        return Err((StatusCode::BAD_REQUEST, format!("modal_modes must be <= {MAX_MODAL_MODES}")));
    }
    let lateral_x_kn = check_finite_range("lateral_x_kn", req.lateral_x_kn.unwrap_or(0.0), -10_000.0, 10_000.0)?;
    let story_drift_limit = check_finite_gt("story_drift_limit", req.story_drift_limit.unwrap_or(0.020), 0.001, 0.1)?;

    let nodal_loads = req.nodal_loads.unwrap_or_default();
    if nodal_loads.len() > MAX_FEA_NODAL_LOADS {
        return Err((StatusCode::BAD_REQUEST, format!("nodal_loads exceeds {MAX_FEA_NODAL_LOADS}")));
    }
    for nl in &nodal_loads {
        if nl.node.trim().is_empty() {
            return Err((StatusCode::BAD_REQUEST, "nodal_loads.node cannot be empty".to_string()));
        }
        for c in nl.force_kn.iter().chain(nl.moment_kn_m.iter()) {
            if !c.is_finite() || c.abs() > 1e6 {
                return Err((StatusCode::BAD_REQUEST, "nodal load component must be finite and |v| <= 1e6".to_string()));
            }
        }
    }

    let opts = FeaLoadOptions {
        beam_udl_kn_m,
        self_weight_factor,
        slab_pressure_kpa,
        nodal_loads,
        p_delta: req.p_delta,
        p_delta_max_iters,
        p_delta_tol,
        modal_modes,
        lateral_x_kn,
        story_drift_limit,
    };

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let id_filter: Option<std::collections::HashSet<u64>> = if let Some(ref ids) = req.element_ids {
        if ids.is_empty() || ids.len() > 2000 {
            return Err((StatusCode::BAD_REQUEST, "element_ids must contain between 1 and 2000 IDs".to_string()));
        }
        let existing: std::collections::HashSet<u32> = w.elements.iter().map(|e| e.id).collect();
        for &id in ids {
            if !existing.contains(&id) {
                return Err((StatusCode::NOT_FOUND, format!("element_id {id} not found")));
            }
        }
        Some(ids.iter().map(|&id| u64::from(id)).collect())
    } else {
        None
    };
    let mut bim = rvt_writer_to_bim_model(&w);
    drop(w);

    if let Some(ref keep) = id_filter {
        bim.columns.retain(|_, c| keep.contains(&c.id));
        bim.beams.retain(|_, b| keep.contains(&b.id));
        bim.foundations.retain(|_, f| keep.contains(&f.id));
        bim.floors.retain(|_, fl| keep.contains(&fl.id));
        bim.walls.retain(|_, wl| keep.contains(&wl.id));
    }

    if !req.include_surface_members {
        bim.floors.clear();
        for wall in bim.walls.values_mut() {
            wall.structural = false;
        }
    }

    let saf = extract_saf_model(&bim, snap_tol, support_type);
    let saf_nodes = saf.point_connections.len();
    let saf_curve_members = saf.curve_members.len();
    let saf_surface_members = saf.surface_members.len();

    let report = solve_saf_fea(&saf, &opts).map_err(|e| (StatusCode::BAD_REQUEST, format!("FEA solver error: {e}")))?;
    let markdown = req.include_markdown.then(|| fea_report_to_markdown(&report));
    Ok(StudioStructuralFeaResponse { saf_nodes, saf_curve_members, saf_surface_members, report, markdown })
}

pub(crate) async fn post_studio_structural_fea(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<StructuralFeaRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || run_studio_structural_fea_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Structural FEA solver task panicked".to_string()).into_response(),
    }
}

// =========================================================================
// 4. Daylight (BRE Split-Flux) & ISO 13790 / NYCECC 2020 Thermal BEM API
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BemDaylightRequest {
    /// Prescriptive envelope compliance preset: `"nycecc_2020_zone4a"` (default) or `"ashrae_90_1_zone4a"`.
    #[serde(default)]
    pub preset: Option<String>,
    /// Optional custom rooms to evaluate via BRE/CIBSE split-flux Daylight Factor in addition to model BEM.
    #[serde(default)]
    pub daylight_rooms: Option<Vec<DaylightRoomInput>>,
    /// Include formatted Markdown ISO 13790 BEM & Daylight report.
    #[serde(default)]
    pub include_markdown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioBemDaylightResponse {
    pub preset: String,
    pub report: BemReport,
    pub custom_daylight_rooms: Vec<DaylightResult>,
    pub markdown: Option<String>,
}

pub(crate) fn run_studio_bem_daylight_inner(
    state: &StudioState,
    req: BemDaylightRequest,
) -> Result<StudioBemDaylightResponse, (StatusCode, String)> {
    let preset = match req.preset.as_deref() {
        None => EnvelopePreset::Nycecc2020Zone4A,
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "nycecc_2020_zone4a" | "nycecc2020" | "nycecc" => EnvelopePreset::Nycecc2020Zone4A,
            "ashrae_90_1_zone4a" | "ashrae901" | "ashrae" => EnvelopePreset::Ashrae901Zone4A,
            other => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("unsupported preset '{other}' (expected nycecc_2020_zone4a or ashrae_90_1_zone4a)"),
                ));
            }
        },
    };

    let mut custom_daylight_rooms = Vec::new();
    if let Some(rooms) = req.daylight_rooms {
        if rooms.len() > MAX_DAYLIGHT_ROOMS {
            return Err((StatusCode::BAD_REQUEST, format!("daylight_rooms exceeds {MAX_DAYLIGHT_ROOMS}")));
        }
        for room in &rooms {
            if room.room_name.trim().is_empty() {
                return Err((StatusCode::BAD_REQUEST, "daylight room_name cannot be empty".to_string()));
            }
            check_finite_gt("width_m", room.width_m, 0.0, 500.0)?;
            check_finite_gt("depth_m", room.depth_m, 0.0, 500.0)?;
            check_finite_gt("height_m", room.height_m, 0.0, 100.0)?;
            check_finite_range("r_ceiling", room.r_ceiling, 0.0, 0.99)?;
            check_finite_range("r_wall", room.r_wall, 0.0, 0.99)?;
            check_finite_range("r_floor", room.r_floor, 0.0, 0.99)?;
            if room.windows.len() > MAX_WINDOWS_PER_ROOM {
                return Err((StatusCode::BAD_REQUEST, format!("room exceeds {MAX_WINDOWS_PER_ROOM} windows")));
            }
            let wall_area_m2 = 2.0 * (room.width_m + room.depth_m) * room.height_m;
            let mut total_window_area_m2 = 0.0;
            for win in &room.windows {
                check_finite_gt("window.net_area_m2", win.net_area_m2, 0.0, 1000.0)?;
                check_finite_gt("window.t_vis", win.t_vis, 0.0, 1.0)?;
                check_finite_gt("window.sky_angle_deg", win.sky_angle_deg, 0.0, 90.0)?;
                check_finite_gt("window.maintenance_factor", win.maintenance_factor, 0.0, 1.0)?;
                check_finite_range("window.reflectance", win.reflectance, 0.0, 0.99)?;
                total_window_area_m2 += win.net_area_m2;
            }
            if total_window_area_m2 >= wall_area_m2 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "room '{}' total window area ({total_window_area_m2:.2} m2) must be less than room wall area ({wall_area_m2:.2} m2)",
                        room.room_name
                    ),
                ));
            }
            custom_daylight_rooms.push(split_flux_daylight_factor(room));
        }
    }

    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bim = rvt_writer_to_bim_model(&w);
    drop(w);

    let report = analyze_model_bem(&bim, preset);
    let markdown = req.include_markdown.then(|| bem_report_to_markdown(&report));
    Ok(StudioBemDaylightResponse { preset: format!("{preset:?}"), report, custom_daylight_rooms, markdown })
}

pub(crate) async fn post_studio_bem_daylight(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<BemDaylightRequest>,
) -> Response {
    if let Err((st, msg)) = require_studio_role(&state, &headers, Role::Viewer) {
        return (st, msg).into_response();
    }
    match tokio::task::spawn_blocking(move || run_studio_bem_daylight_inner(&state, req)).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err((st, msg))) => (st, msg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "BEM & daylight solver task panicked".to_string()).into_response(),
    }
}
