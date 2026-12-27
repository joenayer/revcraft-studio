//! Phase 48 — Curated BIM/IFC Skills Suite (`#149`–`#152`, 152 MCP tools):
//! 1. `#149` Wasmi Plugin Fuel Budget & Pagination Planner (`POST /api/studio/plugins/wasmi-fuel-budget`)
//! 2. `#150` Distributed CRDT HLC + Git Ref CAS + Causal Stability Barrier Auditor (`POST /api/studio/sync/crdt-hlc-audit`)
//! 3. `#151` IBC 2024 Stair/Railing + Sloped Glazing / Curtain Wall Detailing Auditor (`POST /api/studio/arch/stair-curtainwall-detail`)
//! 4. `#152` BEM ISO 13790/52016 + Zone 4A + BRE Split-Flux Daylight Evaluator (`POST /api/studio/bem/daylight-thermal`)

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::{StudioState, require_studio_role};

const MAX_NAME_CHARS: usize = 256;
const MAX_ID_CHARS: usize = 128;

// #149 caps & constants (from wasmi-plugin-fuel-budget SKILL.md)
const DEFAULT_WASMI_FUEL_CAP: u64 = 20_000_000;
const MIN_WASMI_FUEL_CAP: u64 = 100_000;
const MAX_WASMI_FUEL_CAP: u64 = 100_000_000;
const MAX_WASM_BYTES: u64 = 1_310_720; // 1.25 MiB
const MAX_WASM_INPUT_BYTES: u64 = 100_000_000;
const MAX_WASMI_CATEGORIES: usize = 64;

// #150 caps & constants (from distributed-crdt-git-sync SKILL.md)
const MAX_ACTIVE_PEERS: usize = 64;
const MAX_SCALAR_OPS: usize = 2_000;
const MAX_TOMBSTONES: usize = 1_000;
const MAX_REF_UPDATES: usize = 64;
const MAX_GEOM_EDITS: usize = 500;
const WORKSET_REF_PREFIX: &str = "refs/revcraft/worksets/";
const ZERO_OID_HEX: &str = "0000000000000000000000000000000000000000";

// #151 caps & constants (from arch-hlr-curtain-wall-detailing SKILL.md)
const MAX_STAIR_STEPS: usize = 200;
const MAX_CW_DIM_M: f64 = 200.0;
const MIN_CW_DIM_M: f64 = 0.2;
const MAX_CW_STATIONS: usize = 400;
const SLIVER_TOLERANCE_M: f64 = 1e-4;

// #152 caps & constants (from bem-daylight-thermal SKILL.md)
const MAX_ENVELOPE_SURFACES: usize = 128;
const MAX_THERMAL_BRIDGES: usize = 128;
const MAX_DAYLIGHT_WINDOWS: usize = 64;
const KWH_M2_TO_KBTU_FT2: f64 = 0.316_998_33;

fn check_str_cap(field: &str, s: &str, max_chars: usize) -> Result<(), String> {
    if s.chars().count() > max_chars {
        return Err(format!("{field} exceeds maximum length of {max_chars} chars"));
    }
    Ok(())
}

fn check_non_empty_str(field: &str, s: &str, max_chars: usize) -> Result<String, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    check_str_cap(field, trimmed, max_chars)?;
    Ok(trimmed.to_string())
}

fn check_finite_range(field: &str, v: f64, min: f64, max: f64) -> Result<(), String> {
    if !v.is_finite() || v < min || v > max {
        return Err(format!("{field} must be finite and within [{min}, {max}]"));
    }
    Ok(())
}

fn check_finite_gt_le(field: &str, v: f64, min_exclusive: f64, max: f64) -> Result<(), String> {
    if !v.is_finite() || v <= min_exclusive || v > max {
        return Err(format!("{field} must be finite and within ({min_exclusive}, {max}]"));
    }
    Ok(())
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace('<', "&lt;").replace('>', "&gt;").replace('\r', "").replace('\n', " ")
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn json_no_store<T: Serialize>(value: &T) -> Response {
    let mut res = (StatusCode::OK, axum::Json(value)).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

// ============================================================================
// #149 POST /api/studio/plugins/wasmi-fuel-budget
// ============================================================================

fn default_fetches_in_run() -> u32 {
    1
}

fn default_params_per_element() -> u32 {
    8
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmiCategoryQueryInput {
    pub category: String,
    pub total_elements: u32,
    pub page_limit: u32,
    pub pages_fetched: u32,
    #[serde(default = "default_fetches_in_run")]
    pub fetches_in_run: u32,
    #[serde(default = "default_params_per_element")]
    pub params_per_element: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmiFuelBudgetRequest {
    pub plugin_name: String,
    pub wasm_bytes: u64,
    pub opt_level: String,
    #[serde(default)]
    pub wasi_import_count: u32,
    #[serde(default)]
    pub uses_brief_mode: bool,
    #[serde(default)]
    pub inspect_or_assets_calls: u32,
    #[serde(default)]
    pub max_fuel_cap: Option<u64>,
    pub categories: Vec<WasmiCategoryQueryInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WasmiCategoryDisclosure {
    pub category: String,
    pub total: u32,
    pub sampled: u32,
    pub truncated: bool,
    pub fetches_in_run: u32,
    pub estimated_category_fuel: u64,
    pub disclosure_line: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WasmiFuelBudgetResponse {
    pub plugin_name: String,
    pub wasm_bytes: u64,
    pub max_wasm_bytes: u64,
    pub opt_level: String,
    pub opt_level_multiplier: f64,
    pub max_fuel_cap: u64,
    pub estimated_fuel: u64,
    pub fuel_utilization_pct: f64,
    pub size_compliant: bool,
    pub wasi_compliant: bool,
    pub opt_level_safe: bool,
    pub fuel_compliant: bool,
    pub compliant: bool,
    pub any_truncated: bool,
    pub duplicate_fetch_categories: Vec<String>,
    pub warnings: Vec<String>,
    pub recommendations: Vec<String>,
    pub truncation_disclosures: Vec<WasmiCategoryDisclosure>,
    pub markdown_summary: String,
}

pub fn compute_wasmi_fuel_budget(req: &WasmiFuelBudgetRequest) -> Result<WasmiFuelBudgetResponse, String> {
    let plugin_name = check_non_empty_str("plugin_name", &req.plugin_name, MAX_NAME_CHARS)?;
    if req.wasm_bytes == 0 || req.wasm_bytes > MAX_WASM_INPUT_BYTES {
        return Err(format!("wasm_bytes must be within [1, {MAX_WASM_INPUT_BYTES}]"));
    }
    if req.wasi_import_count > 10_000 {
        return Err("wasi_import_count must be <= 10000".to_string());
    }
    if req.inspect_or_assets_calls > 10_000 {
        return Err("inspect_or_assets_calls must be <= 10000".to_string());
    }
    let max_fuel_cap = req.max_fuel_cap.unwrap_or(DEFAULT_WASMI_FUEL_CAP);
    if !(MIN_WASMI_FUEL_CAP..=MAX_WASMI_FUEL_CAP).contains(&max_fuel_cap) {
        return Err(format!("max_fuel_cap must be within [{MIN_WASMI_FUEL_CAP}, {MAX_WASMI_FUEL_CAP}]"));
    }
    let norm_opt = req.opt_level.trim().to_ascii_lowercase();
    let (opt_level_multiplier, opt_level_safe) = match norm_opt.as_str() {
        "s" | "wasm-opt-os" => (1.0, true),
        "2" | "3" => (0.95, true),
        "1" => (1.30, true),
        "0" => (2.20, true),
        "z" | "wasm-opt-oz" => (1.65, false),
        _ => {
            return Err("opt_level must be one of '0', '1', '2', '3', 's', 'z', 'wasm-opt-os', or 'wasm-opt-oz'".to_string());
        }
    };
    if req.categories.is_empty() || req.categories.len() > MAX_WASMI_CATEGORIES {
        return Err(format!("categories must contain between 1 and {MAX_WASMI_CATEGORIES} entries"));
    }

    let mut warnings = Vec::new();
    let mut recommendations = Vec::new();
    if norm_opt == "0" {
        warnings.push(
            "opt_level='0' (unoptimized) incurs a 2.20x fuel multiplier; prefer opt-level='s' for production wasmi plugins.".to_string(),
        );
    }
    let mut duplicate_fetch_set: BTreeSet<String> = BTreeSet::new();
    let mut seen_cats: BTreeSet<String> = BTreeSet::new();
    let mut disclosures = Vec::with_capacity(req.categories.len());
    let mut any_truncated = false;
    let mut total_cat_fuel: u128 = 0;

    for (idx, cat) in req.categories.iter().enumerate() {
        let cat_name = check_non_empty_str(&format!("categories[{idx}].category"), &cat.category, MAX_ID_CHARS)?;
        if cat.total_elements > 1_000_000 {
            return Err(format!("categories[{idx}].total_elements must be <= 1000000"));
        }
        if cat.page_limit == 0 || cat.page_limit > 1_000 {
            return Err(format!("categories[{idx}].page_limit must be within [1, 1000]"));
        }
        if cat.pages_fetched == 0 || cat.pages_fetched > 100 {
            return Err(format!("categories[{idx}].pages_fetched must be within [1, 100]"));
        }
        if cat.fetches_in_run == 0 || cat.fetches_in_run > 100 {
            return Err(format!("categories[{idx}].fetches_in_run must be within [1, 100]"));
        }
        if cat.params_per_element > 200 {
            return Err(format!("categories[{idx}].params_per_element must be <= 200"));
        }

        let norm_key = cat_name.to_lowercase();
        if !seen_cats.insert(norm_key.clone()) || cat.fetches_in_run > 1 {
            duplicate_fetch_set.insert(norm_key);
        }
        if cat.page_limit > 250 {
            warnings.push(format!(
                "Category '{}' uses page_limit={} (> 250 recommended cap for bounded wasmi JSON deserialization).",
                cat_name, cat.page_limit
            ));
        }

        let capacity = u64::from(cat.page_limit).saturating_mul(u64::from(cat.pages_fetched));
        let sampled = capacity.min(u64::from(cat.total_elements)) as u32;
        let truncated = cat.total_elements > sampled;
        if truncated {
            any_truncated = true;
        }

        let per_elem_cost = 1_800_u128 + u128::from(cat.params_per_element) * 140_u128;
        let single_pass = u128::from(cat.pages_fetched) * 35_000_u128 + u128::from(sampled) * per_elem_cost;
        let cat_fuel = single_pass.saturating_mul(u128::from(cat.fetches_in_run));
        total_cat_fuel = total_cat_fuel.saturating_add(cat_fuel);

        let disclosure_line = if truncated {
            format!(
                "{}: sampled {} of {} elements (truncated; {} remaining)",
                cat_name,
                sampled,
                cat.total_elements,
                cat.total_elements.saturating_sub(sampled)
            )
        } else {
            format!("{}: complete ({}/{} elements)", cat_name, sampled, cat.total_elements)
        };

        disclosures.push(WasmiCategoryDisclosure {
            category: cat_name,
            total: cat.total_elements,
            sampled,
            truncated,
            fetches_in_run: cat.fetches_in_run,
            estimated_category_fuel: cat_fuel.min(u128::from(u64::MAX)) as u64,
            disclosure_line,
        });
    }

    let size_compliant = req.wasm_bytes <= MAX_WASM_BYTES;
    if !size_compliant {
        warnings.push(format!("SIZE_EXCEEDED: wasm_bytes={} exceeds MAX_WASM_BYTES={} (1.25 MiB).", req.wasm_bytes, MAX_WASM_BYTES));
        recommendations.push(
            "Enable strip=true, lto=true, codegen-units=1, and opt-level='s' to bring the .wasm artifact under 1.25 MiB.".to_string(),
        );
    }

    let wasi_compliant = req.wasi_import_count == 0;
    if !wasi_compliant {
        warnings.push(format!(
            "WASI_IMPORT_FORBIDDEN: found {} WASI imports; RevCraft plugins must target wasm32-unknown-unknown with zero WASI imports.",
            req.wasi_import_count
        ));
        recommendations.push("Compile with --target wasm32-unknown-unknown and use only the revcraft_host ABI imports.".to_string());
    }

    if !opt_level_safe {
        warnings.push(format!(
            "OPT_LEVEL_Z_TRAP: opt_level='{}' outlines hot loops into tiny helper calls, risking OutOfFuel under wasmi's 20M instruction cap.",
            norm_opt
        ));
        recommendations.push(
            "Switch Cargo [profile.release] to opt-level = 's' (and avoid wasm-opt -Oz) to balance size and instruction count.".to_string(),
        );
    }

    let inspect_cost_per_call: u128 = if req.uses_brief_mode { 120_000 } else { 650_000 };
    if req.inspect_or_assets_calls > 0 && !req.uses_brief_mode {
        warnings
            .push("MISSING_BRIEF_FLAG: inspect/assets calls without brief:true inflate JSON deserialization fuel by ~5.4x.".to_string());
        recommendations
            .push("Pass brief: true on all inspect/assets host calls unless full parameter payloads are explicitly required.".to_string());
    }

    let duplicate_fetch_categories: Vec<String> = duplicate_fetch_set.into_iter().collect();
    if !duplicate_fetch_categories.is_empty() {
        warnings.push(format!(
            "DUPLICATE_CATEGORY_FETCH: categories {:?} are fetched multiple times per run; cache category pages in guest memory.",
            duplicate_fetch_categories
        ));
        recommendations.push("Fetch each BIM category once per plugin invocation and reuse parsed structs across checks.".to_string());
    }

    let base_fuel: u128 = 250_000_u128
        .saturating_add(u128::from(req.wasm_bytes).saturating_mul(2))
        .saturating_add(total_cat_fuel)
        .saturating_add(u128::from(req.inspect_or_assets_calls).saturating_mul(inspect_cost_per_call));
    let scaled_fuel = ((base_fuel as f64) * opt_level_multiplier).round();
    let estimated_fuel = if scaled_fuel.is_finite() && scaled_fuel >= 0.0 { scaled_fuel.min(u64::MAX as f64) as u64 } else { u64::MAX };

    let fuel_compliant = estimated_fuel <= max_fuel_cap;
    if !fuel_compliant {
        warnings.push(format!("OUT_OF_FUEL_RISK: estimated_fuel={} exceeds max_fuel_cap={} instructions.", estimated_fuel, max_fuel_cap));
        recommendations
            .push("Reduce page_limit/pages_fetched per category, cache repeated category queries, and enable brief: true.".to_string());
    }

    let fuel_utilization_pct = round3((estimated_fuel as f64 / max_fuel_cap as f64) * 100.0);
    let compliant = size_compliant && wasi_compliant && opt_level_safe && fuel_compliant;

    let mut md = String::new();
    let _ = writeln!(md, "### Wasmi Plugin Fuel Budget — {}", escape_md_cell(&plugin_name));
    let _ = writeln!(md, "- **Estimated Fuel**: {} / {} ({:.3}%)", estimated_fuel, max_fuel_cap, fuel_utilization_pct);
    let _ = writeln!(
        md,
        "- **Binary Size**: {} B (limit {} B) | **opt-level**: `{}` ({:.2}x) | **WASI Imports**: {}",
        req.wasm_bytes, MAX_WASM_BYTES, norm_opt, opt_level_multiplier, req.wasi_import_count
    );
    if any_truncated {
        let _ = writeln!(md, "- **Truncation Notice**: One or more categories were truncated to stay inside the wasmi instruction budget:");
        for d in &disclosures {
            if d.truncated {
                let _ = writeln!(md, "  - {}", escape_md_cell(&d.disclosure_line));
            }
        }
    }

    Ok(WasmiFuelBudgetResponse {
        plugin_name,
        wasm_bytes: req.wasm_bytes,
        max_wasm_bytes: MAX_WASM_BYTES,
        opt_level: norm_opt,
        opt_level_multiplier,
        max_fuel_cap,
        estimated_fuel,
        fuel_utilization_pct,
        size_compliant,
        wasi_compliant,
        opt_level_safe,
        fuel_compliant,
        compliant,
        any_truncated,
        duplicate_fetch_categories,
        warnings,
        recommendations,
        truncation_disclosures: disclosures,
        markdown_summary: md,
    })
}

pub async fn api_wasmi_fuel_budget(State(state): State<StudioState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(err_res) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_res.into_response();
    }
    let req: WasmiFuelBudgetRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid JSON payload for wasmi fuel budget planner").into_response(),
    };
    let result = tokio::task::spawn_blocking(move || compute_wasmi_fuel_budget(&req)).await;
    match result {
        Ok(Ok(resp)) => json_no_store(&resp),
        Ok(Err(_)) => (StatusCode::BAD_REQUEST, "invalid parameters for wasmi fuel budget planner").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "wasmi fuel budget planner task failed").into_response(),
    }
}

// ============================================================================
// #150 POST /api/studio/sync/crdt-hlc-audit
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HlcScalarOpInput {
    pub element_id: String,
    pub parameter: String,
    pub value: String,
    pub physical_ms: u64,
    pub logical_counter: u32,
    pub peer_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrdtTombstoneInput {
    pub element_id: String,
    pub origin_peer: String,
    pub origin_clock: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitRefCasInput {
    pub peer_id: String,
    pub ref_name: String,
    pub old_oid: String,
    pub new_oid: String,
    #[serde(default)]
    pub current_remote_oid: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeometryEditInput {
    pub element_id: String,
    pub discipline: String,
    pub peer_id: String,
    pub physical_ms: u64,
    pub logical_counter: u32,
    pub bbox_delta_mm: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrdtHlcAuditRequest {
    pub branch_name: String,
    pub active_peers: Vec<String>,
    #[serde(default)]
    pub scalar_ops: Vec<HlcScalarOpInput>,
    #[serde(default)]
    pub tombstones: Vec<CrdtTombstoneInput>,
    #[serde(default)]
    pub peer_vector_clocks: BTreeMap<String, BTreeMap<String, u64>>,
    #[serde(default)]
    pub ref_updates: Vec<GitRefCasInput>,
    #[serde(default)]
    pub geometry_edits: Vec<GeometryEditInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedRegisterResult {
    pub element_id: String,
    pub parameter: String,
    pub winning_value: String,
    pub winning_physical_ms: u64,
    pub winning_logical_counter: u32,
    pub winning_peer: String,
    pub competing_ops: usize,
    pub tie_broken: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TombstoneGcDecision {
    pub element_id: String,
    pub origin_peer: String,
    pub origin_clock: u64,
    pub min_observed_clock: u64,
    pub gc_eligible: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GitRefCasDecision {
    pub peer_id: String,
    pub ref_name: String,
    pub operation: String,
    pub succeeded: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeometricConflictEscalation {
    pub element_id: String,
    pub peers: Vec<String>,
    pub disciplines: Vec<String>,
    pub max_bbox_delta_mm: f64,
    pub latest_hlc_physical_ms: u64,
    pub latest_hlc_logical_counter: u32,
    pub escalation_reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CrdtHlcAuditResponse {
    pub branch_name: String,
    pub active_peer_count: usize,
    pub total_scalar_ops: usize,
    pub resolved_registers: Vec<ResolvedRegisterResult>,
    pub hlc_tie_breaks: usize,
    pub tombstone_decisions: Vec<TombstoneGcDecision>,
    pub tombstone_gc_eligible_count: usize,
    pub tombstone_retained_count: usize,
    pub cas_decisions: Vec<GitRefCasDecision>,
    pub cas_succeeded: usize,
    pub cas_conflicts: usize,
    pub geometric_conflicts: Vec<GeometricConflictEscalation>,
    pub sync_clean: bool,
}

fn is_valid_oid40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn compute_crdt_hlc_audit(req: &CrdtHlcAuditRequest) -> Result<CrdtHlcAuditResponse, String> {
    let branch_name = check_non_empty_str("branch_name", &req.branch_name, MAX_ID_CHARS)?;
    if req.active_peers.is_empty() || req.active_peers.len() > MAX_ACTIVE_PEERS {
        return Err(format!("active_peers must contain between 1 and {MAX_ACTIVE_PEERS} peers"));
    }
    let mut active_set = BTreeSet::new();
    for (idx, p) in req.active_peers.iter().enumerate() {
        let peer = check_non_empty_str(&format!("active_peers[{idx}]"), p, MAX_ID_CHARS)?;
        if !active_set.insert(peer.clone()) {
            return Err(format!("duplicate peer '{peer}' in active_peers"));
        }
    }
    if req.scalar_ops.len() > MAX_SCALAR_OPS {
        return Err(format!("scalar_ops exceeds maximum of {MAX_SCALAR_OPS}"));
    }
    if req.tombstones.len() > MAX_TOMBSTONES {
        return Err(format!("tombstones exceeds maximum of {MAX_TOMBSTONES}"));
    }
    if req.ref_updates.len() > MAX_REF_UPDATES {
        return Err(format!("ref_updates exceeds maximum of {MAX_REF_UPDATES}"));
    }
    if req.geometry_edits.len() > MAX_GEOM_EDITS {
        return Err(format!("geometry_edits exceeds maximum of {MAX_GEOM_EDITS}"));
    }
    if req.peer_vector_clocks.len() > MAX_ACTIVE_PEERS {
        return Err(format!("peer_vector_clocks exceeds maximum of {MAX_ACTIVE_PEERS} peer entries"));
    }
    for (outer_peer, inner_map) in &req.peer_vector_clocks {
        check_non_empty_str("peer_vector_clocks key", outer_peer, MAX_ID_CHARS)?;
        if inner_map.len() > MAX_ACTIVE_PEERS {
            return Err(format!("peer_vector_clocks['{outer_peer}'] exceeds maximum of {MAX_ACTIVE_PEERS} entries"));
        }
        for inner_peer in inner_map.keys() {
            check_non_empty_str("peer_vector_clocks inner key", inner_peer, MAX_ID_CHARS)?;
        }
    }

    // 1. Strict total-order HLC LWW-Register merge on (element_id, parameter)
    type ScalarOpEntry = (u64, u32, String, String);
    let mut reg_groups: BTreeMap<(String, String), Vec<ScalarOpEntry>> = BTreeMap::new();
    for (idx, op) in req.scalar_ops.iter().enumerate() {
        let eid = check_non_empty_str(&format!("scalar_ops[{idx}].element_id"), &op.element_id, MAX_ID_CHARS)?;
        let param = check_non_empty_str(&format!("scalar_ops[{idx}].parameter"), &op.parameter, MAX_ID_CHARS)?;
        check_str_cap(&format!("scalar_ops[{idx}].value"), &op.value, MAX_NAME_CHARS)?;
        let peer = check_non_empty_str(&format!("scalar_ops[{idx}].peer_id"), &op.peer_id, MAX_ID_CHARS)?;
        reg_groups.entry((eid, param)).or_default().push((op.physical_ms, op.logical_counter, peer, op.value.clone()));
    }

    let mut resolved_registers = Vec::with_capacity(reg_groups.len());
    let mut hlc_tie_breaks = 0usize;
    for ((element_id, parameter), mut ops) in reg_groups {
        ops.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
        let competing_ops = ops.len();
        let Some(winner) = ops.last().cloned() else {
            continue;
        };
        let tie_broken = ops.len() >= 2 && ops[ops.len() - 2].0 == winner.0 && ops[ops.len() - 2].1 == winner.1;
        if tie_broken {
            hlc_tie_breaks += 1;
        }
        resolved_registers.push(ResolvedRegisterResult {
            element_id,
            parameter,
            winning_value: winner.3,
            winning_physical_ms: winner.0,
            winning_logical_counter: winner.1,
            winning_peer: winner.2,
            competing_ops,
            tie_broken,
        });
    }

    // 2. Causal Stability Barrier for Tombstone GC
    let mut tombstone_decisions = Vec::with_capacity(req.tombstones.len());
    let mut tombstone_gc_eligible_count = 0usize;
    let mut tombstone_retained_count = 0usize;
    for (idx, t) in req.tombstones.iter().enumerate() {
        let eid = check_non_empty_str(&format!("tombstones[{idx}].element_id"), &t.element_id, MAX_ID_CHARS)?;
        let origin_peer = check_non_empty_str(&format!("tombstones[{idx}].origin_peer"), &t.origin_peer, MAX_ID_CHARS)?;
        if t.origin_clock == 0 {
            return Err(format!("tombstones[{idx}].origin_clock must be >= 1"));
        }
        let mut min_observed = u64::MAX;
        for peer in &active_set {
            let observed = req.peer_vector_clocks.get(peer).and_then(|vc| vc.get(&origin_peer)).copied().unwrap_or(0);
            if observed < min_observed {
                min_observed = observed;
            }
        }
        if min_observed == u64::MAX {
            min_observed = 0;
        }
        let gc_eligible = min_observed >= t.origin_clock;
        if gc_eligible {
            tombstone_gc_eligible_count += 1;
        } else {
            tombstone_retained_count += 1;
        }
        tombstone_decisions.push(TombstoneGcDecision {
            element_id: eid,
            origin_peer,
            origin_clock: t.origin_clock,
            min_observed_clock: min_observed,
            gc_eligible,
        });
    }

    // 3. Git Ref Compare-and-Swap (CAS) on refs/revcraft/worksets/<peer>
    let mut cas_decisions = Vec::with_capacity(req.ref_updates.len());
    let mut cas_succeeded = 0usize;
    let mut cas_conflicts = 0usize;
    for (idx, ru) in req.ref_updates.iter().enumerate() {
        let peer_id = check_non_empty_str(&format!("ref_updates[{idx}].peer_id"), &ru.peer_id, MAX_ID_CHARS)?;
        let ref_name = check_non_empty_str(&format!("ref_updates[{idx}].ref_name"), &ru.ref_name, MAX_NAME_CHARS)?;
        let Some(ref_suffix) = ref_name.strip_prefix(WORKSET_REF_PREFIX) else {
            return Err(format!("ref_updates[{idx}].ref_name must start with '{WORKSET_REF_PREFIX}'"));
        };
        if ref_suffix.is_empty()
            || ref_suffix.contains("..")
            || ref_suffix.contains("//")
            || ref_suffix.ends_with('/')
            || ref_suffix.ends_with(".lock")
            || ref_suffix.chars().any(|c| c.is_whitespace() || c.is_control())
            || ref_suffix != peer_id
        {
            return Err(format!("ref_updates[{idx}].ref_name must be a valid Git ref '{WORKSET_REF_PREFIX}<peer_id>' matching peer_id"));
        }
        let old_oid = ru.old_oid.trim().to_ascii_lowercase();
        let new_oid = ru.new_oid.trim().to_ascii_lowercase();
        if !is_valid_oid40(&old_oid) {
            return Err(format!("ref_updates[{idx}].old_oid must be a 40-char hex SHA-1 OID"));
        }
        if !is_valid_oid40(&new_oid) || new_oid == ZERO_OID_HEX {
            return Err(format!("ref_updates[{idx}].new_oid must be a non-zero 40-char hex SHA-1 OID"));
        }
        let current_remote = match &ru.current_remote_oid {
            Some(c) => {
                let norm = c.trim().to_ascii_lowercase();
                if !is_valid_oid40(&norm) {
                    return Err(format!("ref_updates[{idx}].current_remote_oid must be a 40-char hex SHA-1 OID"));
                }
                Some(norm)
            }
            None => None,
        };

        let is_create = old_oid == ZERO_OID_HEX;
        let operation = if is_create { "create" } else { "update" }.to_string();
        let (succeeded, reason) = if is_create {
            if current_remote.is_none() {
                (true, "CAS create succeeded: ref did not exist on remote.".to_string())
            } else {
                (false, "CAS conflict: expected absent ref (all-zero old_oid), but remote ref already exists.".to_string())
            }
        } else if current_remote.as_deref() == Some(old_oid.as_str()) {
            (true, "CAS update succeeded: remote OID matches expected old_oid.".to_string())
        } else {
            (false, "CAS conflict: remote OID diverged from expected old_oid; fetch & re-merge required.".to_string())
        };

        if succeeded {
            cas_succeeded += 1;
        } else {
            cas_conflicts += 1;
        }
        cas_decisions.push(GitRefCasDecision { peer_id, ref_name, operation, succeeded, reason });
    }

    // 4. Cross-discipline 3D geometry conflict escalation (never silent LWW)
    struct GeomConflictAcc {
        peers: BTreeSet<String>,
        disciplines: BTreeSet<String>,
        max_delta: f64,
        latest_hlc: (u64, u32),
    }
    let mut geom_groups: BTreeMap<String, GeomConflictAcc> = BTreeMap::new();
    for (idx, g) in req.geometry_edits.iter().enumerate() {
        let eid = check_non_empty_str(&format!("geometry_edits[{idx}].element_id"), &g.element_id, MAX_ID_CHARS)?;
        let disc = check_non_empty_str(&format!("geometry_edits[{idx}].discipline"), &g.discipline, MAX_ID_CHARS)?;
        let peer = check_non_empty_str(&format!("geometry_edits[{idx}].peer_id"), &g.peer_id, MAX_ID_CHARS)?;
        check_finite_range(&format!("geometry_edits[{idx}].bbox_delta_mm"), g.bbox_delta_mm, 0.0, 1e7)?;
        let entry = geom_groups.entry(eid).or_insert_with(|| GeomConflictAcc {
            peers: BTreeSet::new(),
            disciplines: BTreeSet::new(),
            max_delta: 0.0,
            latest_hlc: (0, 0),
        });
        entry.peers.insert(peer);
        entry.disciplines.insert(disc);
        if g.bbox_delta_mm > entry.max_delta {
            entry.max_delta = g.bbox_delta_mm;
        }
        let hlc = (g.physical_ms, g.logical_counter);
        if hlc > entry.latest_hlc {
            entry.latest_hlc = hlc;
        }
    }

    let mut geometric_conflicts = Vec::new();
    for (element_id, acc) in geom_groups {
        if acc.peers.len() >= 2 {
            let cross_disc = acc.disciplines.len() >= 2;
            let reason = if cross_disc {
                "Concurrent cross-discipline 3D geometry edits detected; escalated to geometric_conflicts instead of silent LWW discard."
            } else {
                "Concurrent multi-peer 3D geometry edits detected; escalated for visual conflict resolution."
            };
            geometric_conflicts.push(GeometricConflictEscalation {
                element_id,
                peers: acc.peers.into_iter().collect(),
                disciplines: acc.disciplines.into_iter().collect(),
                max_bbox_delta_mm: round3(acc.max_delta),
                latest_hlc_physical_ms: acc.latest_hlc.0,
                latest_hlc_logical_counter: acc.latest_hlc.1,
                escalation_reason: reason.to_string(),
            });
        }
    }

    let sync_clean = cas_conflicts == 0 && geometric_conflicts.is_empty();

    Ok(CrdtHlcAuditResponse {
        branch_name,
        active_peer_count: active_set.len(),
        total_scalar_ops: req.scalar_ops.len(),
        resolved_registers,
        hlc_tie_breaks,
        tombstone_decisions,
        tombstone_gc_eligible_count,
        tombstone_retained_count,
        cas_decisions,
        cas_succeeded,
        cas_conflicts,
        geometric_conflicts,
        sync_clean,
    })
}

pub async fn api_crdt_hlc_audit(State(state): State<StudioState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(err_res) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_res.into_response();
    }
    let req: CrdtHlcAuditRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid JSON payload for CRDT HLC sync audit").into_response(),
    };
    let result = tokio::task::spawn_blocking(move || compute_crdt_hlc_audit(&req)).await;
    match result {
        Ok(Ok(resp)) => json_no_store(&resp),
        Ok(Err(_)) => (StatusCode::BAD_REQUEST, "invalid parameters for CRDT HLC sync audit").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "CRDT HLC sync audit task failed").into_response(),
    }
}

// ============================================================================
// #151 POST /api/studio/arch/stair-curtainwall-detail
// ============================================================================

fn default_occ_load() -> u32 {
    60
}
fn default_mullion_w() -> f64 {
    50.0
}
fn default_mullion_d() -> f64 {
    150.0
}
fn default_transom_h() -> f64 {
    50.0
}
fn default_glass_t() -> f64 {
    24.0
}
fn default_bite() -> f64 {
    12.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StairSpecInput {
    pub occupancy_type: String,
    #[serde(default = "default_occ_load")]
    pub occupant_load: u32,
    pub riser_heights_mm: Vec<f64>,
    pub tread_depths_mm: Vec<f64>,
    pub clear_width_mm: f64,
    pub headroom_mm: f64,
    pub flight_vertical_rise_mm: f64,
    pub landing_depth_mm: f64,
    #[serde(default)]
    pub is_straight_run: bool,
    pub handrail_height_mm: f64,
    pub handrail_top_ext_mm: f64,
    pub handrail_bottom_ext_mm: f64,
    pub drop_height_mm: f64,
    #[serde(default)]
    pub guard_height_mm: Option<f64>,
    #[serde(default)]
    pub baluster_clear_spacing_mm: Option<f64>,
    #[serde(default)]
    pub open_sided: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurtainWallSpecInput {
    pub width_m: f64,
    pub slope_length_m: f64,
    pub tilt_deg: f64,
    #[serde(default)]
    pub azimuth_deg: f64,
    pub u_layout_rule: String,
    pub u_spacing_or_count: f64,
    pub v_layout_rule: String,
    pub v_spacing_or_count: f64,
    #[serde(default = "default_mullion_w")]
    pub mullion_width_mm: f64,
    #[serde(default = "default_mullion_d")]
    pub mullion_depth_mm: f64,
    #[serde(default = "default_transom_h")]
    pub transom_height_mm: f64,
    #[serde(default = "default_glass_t")]
    pub glass_thickness_mm: f64,
    #[serde(default = "default_bite")]
    pub glazing_bite_mm: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StairCurtainwallDetailRequest {
    pub project_name: String,
    #[serde(default)]
    pub stair: Option<StairSpecInput>,
    #[serde(default)]
    pub curtain_wall: Option<CurtainWallSpecInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StairAuditResult {
    pub occupancy_type: String,
    pub mean_riser_mm: f64,
    pub mean_tread_mm: f64,
    pub riser_variance_mm: f64,
    pub tread_variance_mm: f64,
    pub blondel_2r_plus_t_mm: f64,
    pub required_clear_width_mm: f64,
    pub required_landing_depth_mm: f64,
    pub guard_required: bool,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurtainWallAuditResult {
    pub tilt_deg: f64,
    pub u_dir: [f64; 3],
    pub v_dir: [f64; 3],
    pub normal: [f64; 3],
    pub frame_orthonormal: bool,
    pub u_stations_m: Vec<f64>,
    pub v_stations_m: Vec<f64>,
    pub mullion_count: usize,
    pub transom_segments: usize,
    pub glazing_panel_count: usize,
    pub total_glass_area_m2: f64,
    pub frame_fraction_pct: f64,
    pub ifc_host_entity: String,
    pub ifc_member_types: Vec<String>,
    pub ifc_plate_type: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StairCurtainwallDetailResponse {
    pub project_name: String,
    pub stair_audit: Option<StairAuditResult>,
    pub curtain_wall_audit: Option<CurtainWallAuditResult>,
    pub overall_compliant: bool,
}

fn generate_grid_stations(total_len: f64, rule: &str, val: f64, axis_label: &str) -> Result<Vec<f64>, String> {
    if !val.is_finite() || val <= 0.0 || val > (MAX_CW_STATIONS - 1) as f64 {
        return Err(format!("{axis_label}_spacing_or_count must be finite and within (0, {}]", MAX_CW_STATIONS - 1));
    }
    let norm = rule.trim().to_ascii_lowercase();
    let mut stations = Vec::new();
    match norm.as_str() {
        "fixed_number" => {
            let n = val.round() as usize;
            if n == 0 || n > MAX_CW_STATIONS - 1 || (val - n as f64).abs() > 1e-6 {
                return Err(format!("{axis_label} fixed_number must be an integer in [1, {}]", MAX_CW_STATIONS - 1));
            }
            for i in 0..=n {
                stations.push(round4(total_len * (i as f64) / (n as f64)));
            }
        }
        "maximum_spacing" => {
            let n = (total_len / val).ceil() as usize;
            let n = n.max(1);
            if n > MAX_CW_STATIONS - 1 {
                return Err(format!("{axis_label} maximum_spacing produces too many divisions (> {})", MAX_CW_STATIONS - 1));
            }
            for i in 0..=n {
                stations.push(round4(total_len * (i as f64) / (n as f64)));
            }
        }
        "fixed_distance" => {
            if val > total_len {
                stations.push(0.0);
                stations.push(round4(total_len));
            } else {
                let mut pos = 0.0;
                stations.push(0.0);
                while pos + val < total_len - SLIVER_TOLERANCE_M {
                    pos += val;
                    if stations.len() >= MAX_CW_STATIONS {
                        return Err(format!("{axis_label} fixed_distance produces too many divisions (> {MAX_CW_STATIONS})"));
                    }
                    stations.push(round4(pos));
                }
                stations.push(round4(total_len));
            }
        }
        _ => {
            return Err(format!("{axis_label}_layout_rule must be 'fixed_distance', 'fixed_number', or 'maximum_spacing'"));
        }
    }
    Ok(stations)
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

pub fn compute_stair_curtainwall_detail(req: &StairCurtainwallDetailRequest) -> Result<StairCurtainwallDetailResponse, String> {
    let project_name = check_non_empty_str("project_name", &req.project_name, MAX_NAME_CHARS)?;
    if req.stair.is_none() && req.curtain_wall.is_none() {
        return Err("at least one of 'stair' or 'curtain_wall' must be provided".to_string());
    }

    let mut overall_compliant = true;

    let stair_audit = if let Some(st) = &req.stair {
        let occ = st.occupancy_type.trim().to_ascii_lowercase();
        let is_commercial = match occ.as_str() {
            "commercial" => true,
            "residential" => false,
            _ => return Err("stair.occupancy_type must be 'commercial' or 'residential'".to_string()),
        };
        if st.riser_heights_mm.is_empty() || st.riser_heights_mm.len() > MAX_STAIR_STEPS {
            return Err(format!("stair.riser_heights_mm must have 1..={MAX_STAIR_STEPS} entries"));
        }
        if st.tread_depths_mm.is_empty() || st.tread_depths_mm.len() > MAX_STAIR_STEPS {
            return Err(format!("stair.tread_depths_mm must have 1..={MAX_STAIR_STEPS} entries"));
        }
        for (i, &r) in st.riser_heights_mm.iter().enumerate() {
            check_finite_gt_le(&format!("stair.riser_heights_mm[{i}]"), r, 0.0, 1000.0)?;
        }
        for (i, &t) in st.tread_depths_mm.iter().enumerate() {
            check_finite_gt_le(&format!("stair.tread_depths_mm[{i}]"), t, 0.0, 2000.0)?;
        }
        check_finite_gt_le("stair.clear_width_mm", st.clear_width_mm, 0.0, 20_000.0)?;
        check_finite_gt_le("stair.headroom_mm", st.headroom_mm, 0.0, 20_000.0)?;
        check_finite_gt_le("stair.flight_vertical_rise_mm", st.flight_vertical_rise_mm, 0.0, 50_000.0)?;
        check_finite_gt_le("stair.landing_depth_mm", st.landing_depth_mm, 0.0, 20_000.0)?;
        check_finite_gt_le("stair.handrail_height_mm", st.handrail_height_mm, 0.0, 5000.0)?;
        check_finite_range("stair.handrail_top_ext_mm", st.handrail_top_ext_mm, 0.0, 5000.0)?;
        check_finite_range("stair.handrail_bottom_ext_mm", st.handrail_bottom_ext_mm, 0.0, 5000.0)?;
        check_finite_range("stair.drop_height_mm", st.drop_height_mm, 0.0, 100_000.0)?;
        if let Some(gh) = st.guard_height_mm {
            check_finite_gt_le("stair.guard_height_mm", gh, 0.0, 5000.0)?;
        }
        if let Some(bs) = st.baluster_clear_spacing_mm {
            check_finite_range("stair.baluster_clear_spacing_mm", bs, 0.0, 2000.0)?;
        }

        let min_r = st.riser_heights_mm.iter().copied().fold(f64::INFINITY, f64::min);
        let max_r = st.riser_heights_mm.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mean_r = st.riser_heights_mm.iter().sum::<f64>() / st.riser_heights_mm.len() as f64;
        let riser_var = max_r - min_r;

        let min_t = st.tread_depths_mm.iter().copied().fold(f64::INFINITY, f64::min);
        let max_t = st.tread_depths_mm.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mean_t = st.tread_depths_mm.iter().sum::<f64>() / st.tread_depths_mm.len() as f64;
        let tread_var = max_t - min_t;
        let blondel = 2.0 * mean_r + mean_t;

        let mut violations = Vec::new();
        if min_r < 102.0 || max_r > 178.0 {
            violations.push(format!("IBC §1011.5.2 riser height out of [102, 178] mm (observed {min_r:.1}..{max_r:.1} mm)."));
        }
        if min_t < 279.0 {
            violations.push(format!("IBC §1011.5.2 minimum tread depth is 279 mm (observed min {min_t:.1} mm)."));
        }
        if riser_var > 9.5 {
            violations.push(format!("IBC §1011.5.4 riser uniformity variance {riser_var:.2} mm exceeds 9.5 mm limit."));
        }
        if tread_var > 9.5 {
            violations.push(format!("IBC §1011.5.4 tread uniformity variance {tread_var:.2} mm exceeds 9.5 mm limit."));
        }
        if !(600.0..=650.0).contains(&blondel) {
            violations.push(format!("Blondel comfort check 2R+T = {blondel:.1} mm outside [600, 650] mm ergonomic band."));
        }
        let req_width = if is_commercial && st.occupant_load >= 50 { 1118.0 } else { 914.0 };
        if st.clear_width_mm < req_width {
            violations.push(format!("IBC §1011.2 clear width {:.1} mm < required {:.1} mm.", st.clear_width_mm, req_width));
        }
        if st.headroom_mm < 2032.0 {
            violations.push(format!("IBC §1011.3 headroom {:.1} mm < required 2032 mm.", st.headroom_mm));
        }
        if st.flight_vertical_rise_mm > 3658.0 {
            violations
                .push(format!("IBC §1011.8 vertical rise {:.1} mm exceeds 3658 mm maximum between landings.", st.flight_vertical_rise_mm));
        }
        let req_landing = if st.is_straight_run { st.clear_width_mm.min(1219.0) } else { st.clear_width_mm };
        if st.landing_depth_mm < req_landing {
            violations.push(format!("IBC §1011.6 landing depth {:.1} mm < required {:.1} mm.", st.landing_depth_mm, req_landing));
        }
        if !(864.0..=965.0).contains(&st.handrail_height_mm) {
            violations.push(format!("IBC §1014.2 handrail height {:.1} mm outside [864, 965] mm.", st.handrail_height_mm));
        }
        if st.handrail_top_ext_mm < 305.0 {
            violations.push(format!("IBC §1014.6 top handrail extension {:.1} mm < 305 mm.", st.handrail_top_ext_mm));
        }
        if st.handrail_bottom_ext_mm < mean_t {
            violations.push(format!(
                "IBC §1014.6 bottom handrail extension {:.1} mm < 1 tread depth ({mean_t:.1} mm).",
                st.handrail_bottom_ext_mm
            ));
        }
        let guard_required = st.drop_height_mm > 762.0;
        if guard_required {
            match st.guard_height_mm {
                Some(gh) if gh >= 1067.0 => {}
                Some(gh) => violations.push(format!("IBC §1015.3 guard height {gh:.1} mm < required 1067 mm for drop > 762 mm.")),
                None => violations.push("IBC §1015.2 guard_height_mm required when drop_height_mm > 762 mm.".to_string()),
            }
            if let Some(bs) = st.baluster_clear_spacing_mm {
                if bs >= 102.0 {
                    violations.push(format!("IBC §1015.4 baluster clear spacing {bs:.1} mm must be < 102 mm (4-inch sphere rule)."));
                }
            } else {
                violations.push("IBC §1015.4 baluster_clear_spacing_mm must be verified (< 102 mm) when guard is required.".to_string());
            }
        }
        if st.open_sided
            && is_commercial
            && let Some(gh) = st.guard_height_mm
            && gh <= st.handrail_height_mm
        {
            violations.push(
                "IBC §1014.2 / §1015.3 open-sided commercial stair requires a separate guard (>= 1067 mm) higher than the graspable handrail (864..965 mm)."
                    .to_string(),
            );
        }

        let compliant = violations.is_empty();
        if !compliant {
            overall_compliant = false;
        }
        Some(StairAuditResult {
            occupancy_type: occ,
            mean_riser_mm: round3(mean_r),
            mean_tread_mm: round3(mean_t),
            riser_variance_mm: round3(riser_var),
            tread_variance_mm: round3(tread_var),
            blondel_2r_plus_t_mm: round3(blondel),
            required_clear_width_mm: req_width,
            required_landing_depth_mm: round3(req_landing),
            guard_required,
            compliant,
            violations,
        })
    } else {
        None
    };

    let curtain_wall_audit = if let Some(cw) = &req.curtain_wall {
        check_finite_range("curtain_wall.width_m", cw.width_m, MIN_CW_DIM_M, MAX_CW_DIM_M)?;
        check_finite_range("curtain_wall.slope_length_m", cw.slope_length_m, MIN_CW_DIM_M, MAX_CW_DIM_M)?;
        check_finite_range("curtain_wall.tilt_deg", cw.tilt_deg, 0.0, 85.0)?;
        check_finite_range("curtain_wall.azimuth_deg", cw.azimuth_deg, 0.0, 360.0)?;
        check_finite_range("curtain_wall.mullion_width_mm", cw.mullion_width_mm, 10.0, 300.0)?;
        check_finite_range("curtain_wall.mullion_depth_mm", cw.mullion_depth_mm, 20.0, 500.0)?;
        check_finite_range("curtain_wall.transom_height_mm", cw.transom_height_mm, 10.0, 300.0)?;
        check_finite_range("curtain_wall.glass_thickness_mm", cw.glass_thickness_mm, 4.0, 60.0)?;
        check_finite_range("curtain_wall.glazing_bite_mm", cw.glazing_bite_mm, 0.0, 50.0)?;
        if 2.0 * cw.glazing_bite_mm >= cw.mullion_width_mm || 2.0 * cw.glazing_bite_mm >= cw.transom_height_mm {
            return Err(
                "curtain_wall 2 * glazing_bite_mm must be strictly less than both mullion_width_mm and transom_height_mm to prevent overlapping glass panels"
                    .to_string(),
            );
        }

        let az = cw.azimuth_deg.to_radians();
        let tilt = cw.tilt_deg.to_radians();
        let u_dir = [az.cos(), az.sin(), 0.0];
        let k = [0.0, 0.0, 1.0];
        // n0 = u x k = [u_y, -u_x, 0]
        let n0 = [u_dir[1], -u_dir[0], 0.0];
        let v_dir =
            [tilt.cos() * k[0] - tilt.sin() * n0[0], tilt.cos() * k[1] - tilt.sin() * n0[1], tilt.cos() * k[2] - tilt.sin() * n0[2]];
        let normal =
            [tilt.sin() * k[0] + tilt.cos() * n0[0], tilt.sin() * k[1] + tilt.cos() * n0[1], tilt.sin() * k[2] + tilt.cos() * n0[2]];
        let frame_orthonormal = dot3(u_dir, v_dir).abs() < 1e-9
            && dot3(u_dir, normal).abs() < 1e-9
            && dot3(v_dir, normal).abs() < 1e-9
            && (norm3(u_dir) - 1.0).abs() < 1e-9
            && (norm3(v_dir) - 1.0).abs() < 1e-9
            && (norm3(normal) - 1.0).abs() < 1e-9;

        let u_stations = generate_grid_stations(cw.width_m, &cw.u_layout_rule, cw.u_spacing_or_count, "curtain_wall.u")?;
        let v_stations = generate_grid_stations(cw.slope_length_m, &cw.v_layout_rule, cw.v_spacing_or_count, "curtain_wall.v")?;
        let u_bays = u_stations.len().saturating_sub(1);
        let v_bays = v_stations.len().saturating_sub(1);

        let mullion_count = u_stations.len();
        let transom_segments = u_bays * v_stations.len();
        let glazing_panel_count = u_bays * v_bays;

        let mw_m = cw.mullion_width_mm / 1000.0;
        let th_m = cw.transom_height_mm / 1000.0;
        let bite_m = cw.glazing_bite_mm / 1000.0;
        let mut total_glass_area = 0.0;
        for iu in 0..u_bays {
            let bay_w = (u_stations[iu + 1] - u_stations[iu] - mw_m + 2.0 * bite_m).max(0.0);
            for iv in 0..v_bays {
                let bay_h = (v_stations[iv + 1] - v_stations[iv] - th_m + 2.0 * bite_m).max(0.0);
                total_glass_area += bay_w * bay_h;
            }
        }
        let gross_area = cw.width_m * cw.slope_length_m;
        let frame_fraction_pct = round3(((gross_area - total_glass_area).max(0.0) / gross_area) * 100.0);
        let ifc_host_entity =
            if cw.tilt_deg > 0.0 { "IfcRoof(USERDEFINED:SLOPEDGLAZING)".to_string() } else { "IfcCurtainWall".to_string() };

        Some(CurtainWallAuditResult {
            tilt_deg: cw.tilt_deg,
            u_dir: [round4(u_dir[0]), round4(u_dir[1]), round4(u_dir[2])],
            v_dir: [round4(v_dir[0]), round4(v_dir[1]), round4(v_dir[2])],
            normal: [round4(normal[0]), round4(normal[1]), round4(normal[2])],
            frame_orthonormal,
            u_stations_m: u_stations,
            v_stations_m: v_stations,
            mullion_count,
            transom_segments,
            glazing_panel_count,
            total_glass_area_m2: round3(total_glass_area),
            frame_fraction_pct,
            ifc_host_entity,
            ifc_member_types: vec!["IfcMember(MULLION)".to_string(), "IfcMember(USERDEFINED:TRANSOM)".to_string()],
            ifc_plate_type: "IfcPlate(CURTAIN_PANEL)".to_string(),
        })
    } else {
        None
    };

    Ok(StairCurtainwallDetailResponse { project_name, stair_audit, curtain_wall_audit, overall_compliant })
}

pub async fn api_stair_curtainwall_detail(State(state): State<StudioState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(err_res) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_res.into_response();
    }
    let req: StairCurtainwallDetailRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid JSON payload for stair/curtain wall audit").into_response(),
    };
    let result = tokio::task::spawn_blocking(move || compute_stair_curtainwall_detail(&req)).await;
    match result {
        Ok(Ok(resp)) => json_no_store(&resp),
        Ok(Err(_)) => (StatusCode::BAD_REQUEST, "invalid parameters for stair/curtain wall audit").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "stair/curtain wall audit task failed").into_response(),
    }
}

// ============================================================================
// #152 POST /api/studio/bem/daylight-thermal
// ============================================================================

fn default_heating_cop() -> f64 {
    0.90
}
fn default_cooling_cop() -> f64 {
    3.20
}
fn default_plug_lighting_eui() -> f64 {
    35.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BemEnvelopeSurfaceInput {
    pub name: String,
    pub category: String,
    pub area_m2: f64,
    pub u_value_w_m2k: f64,
    #[serde(default)]
    pub shgc: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThermalBridgeInput {
    pub name: String,
    pub length_m: f64,
    pub psi_w_mk: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaylightWindowInput {
    pub name: String,
    pub area_m2: f64,
    pub visible_transmittance: f64,
    pub sky_angle_deg: f64,
    pub maintenance_factor: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BemDaylightInput {
    pub total_interior_surface_area_m2: f64,
    pub area_weighted_reflectance: f64,
    pub windows: Vec<DaylightWindowInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BemDaylightThermalRequest {
    pub project_name: String,
    pub code_standard: String,
    pub floor_area_m2: f64,
    pub volume_m3: f64,
    pub thermal_capacitance_j_per_k: f64,
    pub ach_mech: f64,
    pub heat_recovery_eff: f64,
    pub ach_inf: f64,
    pub envelope_surfaces: Vec<BemEnvelopeSurfaceInput>,
    #[serde(default)]
    pub thermal_bridges: Vec<ThermalBridgeInput>,
    pub annual_heating_degree_hours: f64,
    pub annual_cooling_degree_hours: f64,
    pub annual_heating_gains_kwh: f64,
    pub annual_cooling_gains_kwh: f64,
    #[serde(default = "default_heating_cop")]
    pub heating_cop: f64,
    #[serde(default = "default_cooling_cop")]
    pub cooling_cop: f64,
    #[serde(default = "default_plug_lighting_eui")]
    pub plug_lighting_eui_kwh_m2_yr: f64,
    #[serde(default)]
    pub daylight: Option<BemDaylightInput>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BemThermalBalanceResult {
    pub h_tr_w_per_k: f64,
    pub h_ve_w_per_k: f64,
    pub h_tot_w_per_k: f64,
    pub time_constant_tau_hours: f64,
    pub utilization_param_a: f64,
    pub eta_heating_gain: f64,
    pub eta_cooling_loss: f64,
    pub q_heating_need_kwh: f64,
    pub q_cooling_need_kwh: f64,
    pub eui_kwh_m2_yr: f64,
    pub eui_kbtu_ft2_yr: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BemEnvelopeComplianceResult {
    pub standard: String,
    pub climate_zone: String,
    pub wwr_pct: f64,
    pub max_wwr_pct: f64,
    pub compliant: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BemDaylightResult {
    pub df_avg_pct: f64,
    pub classification: String,
    pub window_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BemDaylightThermalResponse {
    pub project_name: String,
    pub code_standard: String,
    pub thermal_balance: BemThermalBalanceResult,
    pub envelope_compliance: BemEnvelopeComplianceResult,
    pub daylight_result: Option<BemDaylightResult>,
}

fn iso13790_utilization_factor(ratio: f64, a: f64) -> f64 {
    if !ratio.is_finite() || ratio <= 0.0 {
        return 1.0;
    }
    if (ratio - 1.0).abs() < 1e-6 {
        return a / (a + 1.0);
    }
    let num = 1.0 - ratio.powf(a);
    let den = 1.0 - ratio.powf(a + 1.0);
    if !num.is_finite() || !den.is_finite() || den.abs() < 1e-12 {
        return (1.0 / ratio).min(1.0);
    }
    (num / den).clamp(0.0, 1.0)
}

pub fn compute_bem_daylight_thermal(req: &BemDaylightThermalRequest) -> Result<BemDaylightThermalResponse, String> {
    let project_name = check_non_empty_str("project_name", &req.project_name, MAX_NAME_CHARS)?;
    let std_norm = req.code_standard.trim().to_ascii_lowercase();
    let (roof_u_lim, wall_u_lim, fen_u_lim, shgc_lim) = match std_norm.as_str() {
        "nycecc2020" => (0.1817, 0.3123, 2.0442, 0.36),
        "ashrae901_2022" => (0.1817, 0.3634, 2.1577, 0.36),
        _ => return Err("code_standard must be 'nycecc2020' or 'ashrae901_2022'".to_string()),
    };

    check_finite_range("floor_area_m2", req.floor_area_m2, 1.0, 1_000_000.0)?;
    check_finite_range("volume_m3", req.volume_m3, 2.0, 10_000_000.0)?;
    check_finite_gt_le("thermal_capacitance_j_per_k", req.thermal_capacitance_j_per_k, 0.0, 1e14)?;
    check_finite_range("ach_mech", req.ach_mech, 0.0, 30.0)?;
    check_finite_range("heat_recovery_eff", req.heat_recovery_eff, 0.0, 0.95)?;
    check_finite_range("ach_inf", req.ach_inf, 0.0, 20.0)?;
    check_finite_range("annual_heating_degree_hours", req.annual_heating_degree_hours, 0.0, 500_000.0)?;
    check_finite_range("annual_cooling_degree_hours", req.annual_cooling_degree_hours, 0.0, 500_000.0)?;
    check_finite_range("annual_heating_gains_kwh", req.annual_heating_gains_kwh, 0.0, 1e10)?;
    check_finite_range("annual_cooling_gains_kwh", req.annual_cooling_gains_kwh, 0.0, 1e10)?;
    check_finite_range("heating_cop", req.heating_cop, 0.1, 10.0)?;
    check_finite_range("cooling_cop", req.cooling_cop, 0.5, 12.0)?;
    check_finite_range("plug_lighting_eui_kwh_m2_yr", req.plug_lighting_eui_kwh_m2_yr, 0.0, 500.0)?;

    if req.envelope_surfaces.is_empty() || req.envelope_surfaces.len() > MAX_ENVELOPE_SURFACES {
        return Err(format!("envelope_surfaces must contain 1..={MAX_ENVELOPE_SURFACES} items"));
    }
    if req.thermal_bridges.len() > MAX_THERMAL_BRIDGES {
        return Err(format!("thermal_bridges exceeds maximum of {MAX_THERMAL_BRIDGES}"));
    }

    let mut h_tr = 0.0;
    let mut wall_area = 0.0;
    let mut fen_area = 0.0;
    let mut violations = Vec::new();

    for (idx, s) in req.envelope_surfaces.iter().enumerate() {
        let sname = check_non_empty_str(&format!("envelope_surfaces[{idx}].name"), &s.name, MAX_ID_CHARS)?;
        let cat = s.category.trim().to_ascii_lowercase();
        check_finite_gt_le(&format!("envelope_surfaces[{idx}].area_m2"), s.area_m2, 0.0, 1_000_000.0)?;
        check_finite_gt_le(&format!("envelope_surfaces[{idx}].u_value_w_m2k"), s.u_value_w_m2k, 0.0, 15.0)?;
        if let Some(shgc) = s.shgc {
            check_finite_range(&format!("envelope_surfaces[{idx}].shgc"), shgc, 0.0, 1.0)?;
        }

        h_tr += s.area_m2 * s.u_value_w_m2k;
        match cat.as_str() {
            "roof" => {
                if s.u_value_w_m2k > roof_u_lim {
                    violations.push(format!("Roof '{}' U={:.4} exceeds Zone 4A limit {:.4} W/(m²·K).", sname, s.u_value_w_m2k, roof_u_lim));
                }
            }
            "wall" => {
                wall_area += s.area_m2;
                if s.u_value_w_m2k > wall_u_lim {
                    violations.push(format!("Wall '{}' U={:.4} exceeds Zone 4A limit {:.4} W/(m²·K).", sname, s.u_value_w_m2k, wall_u_lim));
                }
            }
            "fenestration" => {
                fen_area += s.area_m2;
                if s.u_value_w_m2k > fen_u_lim {
                    violations.push(format!(
                        "Fenestration '{}' U={:.4} exceeds Zone 4A limit {:.4} W/(m²·K).",
                        sname, s.u_value_w_m2k, fen_u_lim
                    ));
                }
                if let Some(shgc) = s.shgc
                    && shgc > shgc_lim
                {
                    violations.push(format!("Fenestration '{}' SHGC={:.3} exceeds Zone 4A limit {:.2}.", sname, shgc, shgc_lim));
                }
            }
            "floor" => {}
            _ => {
                return Err(format!("envelope_surfaces[{idx}].category must be 'roof', 'wall', 'fenestration', or 'floor'"));
            }
        }
    }

    for (idx, tb) in req.thermal_bridges.iter().enumerate() {
        let _ = check_non_empty_str(&format!("thermal_bridges[{idx}].name"), &tb.name, MAX_ID_CHARS)?;
        check_finite_gt_le(&format!("thermal_bridges[{idx}].length_m"), tb.length_m, 0.0, 100_000.0)?;
        check_finite_range(&format!("thermal_bridges[{idx}].psi_w_mk"), tb.psi_w_mk, -1.0, 5.0)?;
        h_tr += tb.length_m * tb.psi_w_mk;
    }

    if h_tr < 0.0 {
        return Err(
            "transmission heat transfer coefficient H_tr must be >= 0 (negative thermal bridges cannot exceed envelope transmission)"
                .to_string(),
        );
    }
    let h_ve = 1200.0 * req.volume_m3 * (req.ach_mech * (1.0 - req.heat_recovery_eff) + req.ach_inf) / 3600.0;
    let h_tot = h_tr + h_ve;
    if h_tot <= 0.0 {
        return Err("total heat transfer coefficient H_tr + H_ve must be > 0".to_string());
    }

    let tau_hours = req.thermal_capacitance_j_per_k / (3600.0 * h_tot);
    let a = 1.0 + tau_hours / 15.0;

    let q_h_ht = h_tot * req.annual_heating_degree_hours / 1000.0;
    let gamma_h = if q_h_ht > 0.0 { req.annual_heating_gains_kwh / q_h_ht } else { 0.0 };
    let eta_h_gn = iso13790_utilization_factor(gamma_h, a);
    let q_h_nd = (q_h_ht - eta_h_gn * req.annual_heating_gains_kwh).max(0.0);

    let q_c_ht = h_tot * req.annual_cooling_degree_hours / 1000.0;
    let lambda_c = if req.annual_cooling_gains_kwh > 0.0 { q_c_ht / req.annual_cooling_gains_kwh } else { 0.0 };
    let eta_c_ls = iso13790_utilization_factor(lambda_c, a);
    let q_c_nd = (req.annual_cooling_gains_kwh - eta_c_ls * q_c_ht).max(0.0);

    let hvac_eui = (q_h_nd / req.heating_cop + q_c_nd / req.cooling_cop) / req.floor_area_m2;
    let eui_kwh_m2_yr = hvac_eui + req.plug_lighting_eui_kwh_m2_yr;
    let eui_kbtu_ft2_yr = eui_kwh_m2_yr * KWH_M2_TO_KBTU_FT2;

    let gross_wall_area = wall_area + fen_area;
    let wwr_pct = if gross_wall_area > 0.0 { (fen_area / gross_wall_area) * 100.0 } else { 0.0 };
    if wwr_pct > 40.0 {
        violations.push(format!("WWR {:.2}% exceeds 40.0% prescriptive maximum.", wwr_pct));
    }

    let daylight_result = if let Some(dl) = &req.daylight {
        check_finite_gt_le("daylight.total_interior_surface_area_m2", dl.total_interior_surface_area_m2, 0.0, 10_000_000.0)?;
        check_finite_range("daylight.area_weighted_reflectance", dl.area_weighted_reflectance, 0.0, 0.95)?;
        if dl.windows.is_empty() || dl.windows.len() > MAX_DAYLIGHT_WINDOWS {
            return Err(format!("daylight.windows must contain 1..={MAX_DAYLIGHT_WINDOWS} windows"));
        }
        let mut numer = 0.0;
        for (idx, w) in dl.windows.iter().enumerate() {
            let _ = check_non_empty_str(&format!("daylight.windows[{idx}].name"), &w.name, MAX_ID_CHARS)?;
            check_finite_gt_le(&format!("daylight.windows[{idx}].area_m2"), w.area_m2, 0.0, 100_000.0)?;
            check_finite_range(&format!("daylight.windows[{idx}].visible_transmittance"), w.visible_transmittance, 0.01, 1.0)?;
            check_finite_range(&format!("daylight.windows[{idx}].sky_angle_deg"), w.sky_angle_deg, 1.0, 90.0)?;
            check_finite_range(&format!("daylight.windows[{idx}].maintenance_factor"), w.maintenance_factor, 0.1, 1.0)?;
            numer += w.visible_transmittance * w.area_m2 * w.sky_angle_deg * w.maintenance_factor;
        }
        let denom = dl.total_interior_surface_area_m2 * (1.0 - dl.area_weighted_reflectance * dl.area_weighted_reflectance);
        // BRE / CIBSE BS 8206-2 Split-Flux formula (theta in degrees yields DF_avg directly in %):
        // DF_avg (%) = sum(T * Aw * theta_deg * M) / (Atot * (1 - R^2))
        let df_avg_pct = numer / denom;
        let classification = if df_avg_pct < 2.0 {
            "electric_dominated"
        } else if df_avg_pct <= 5.0 {
            "daylit"
        } else {
            "glare_overheat_risk"
        }
        .to_string();
        Some(BemDaylightResult { df_avg_pct: round3(df_avg_pct), classification, window_count: dl.windows.len() })
    } else {
        None
    };

    Ok(BemDaylightThermalResponse {
        project_name,
        code_standard: std_norm.clone(),
        thermal_balance: BemThermalBalanceResult {
            h_tr_w_per_k: round3(h_tr),
            h_ve_w_per_k: round3(h_ve),
            h_tot_w_per_k: round3(h_tot),
            time_constant_tau_hours: round3(tau_hours),
            utilization_param_a: round4(a),
            eta_heating_gain: round4(eta_h_gn),
            eta_cooling_loss: round4(eta_c_ls),
            q_heating_need_kwh: round3(q_h_nd),
            q_cooling_need_kwh: round3(q_c_nd),
            eui_kwh_m2_yr: round3(eui_kwh_m2_yr),
            eui_kbtu_ft2_yr: round3(eui_kbtu_ft2_yr),
        },
        envelope_compliance: BemEnvelopeComplianceResult {
            standard: std_norm,
            climate_zone: "4A".to_string(),
            wwr_pct: round3(wwr_pct),
            max_wwr_pct: 40.0,
            compliant: violations.is_empty(),
            violations,
        },
        daylight_result,
    })
}

pub async fn api_bem_daylight_thermal(State(state): State<StudioState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(err_res) = require_studio_role(&state, &headers, Role::Viewer) {
        return err_res.into_response();
    }
    let req: BemDaylightThermalRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid JSON payload for BEM daylight/thermal evaluator").into_response(),
    };
    let result = tokio::task::spawn_blocking(move || compute_bem_daylight_thermal(&req)).await;
    match result {
        Ok(Ok(resp)) => json_no_store(&resp),
        Ok(Err(_)) => (StatusCode::BAD_REQUEST, "invalid parameters for BEM daylight/thermal evaluator").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "BEM daylight/thermal evaluator task failed").into_response(),
    }
}
