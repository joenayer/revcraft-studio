//! Layer 1: 4D/5D Construction Scheduling (Precedence Diagram Method CPM),
//! Time-Phased S-Curve Cashflow, and PMI PMBOK / ANSI EIA-748 Earned Value Management (EVM).

use super::BimModel;
use super::analysis::compute_qto;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const EPS: f64 = 1e-9;

/// Maximum activities allowed in a single CPM network (DoS guard).
pub const MAX_SCHEDULE_ACTIVITIES: usize = 50_000;

/// PDM dependency relationship type (ISO 16739-1 `IfcSequenceEnum`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DepType {
    FinishStart,
    StartStart,
    FinishFinish,
    StartFinish,
}

impl DepType {
    /// IFC4X3 `IfcSequenceEnum` STEP token.
    pub const fn step_enum(self) -> &'static str {
        match self {
            Self::FinishStart => ".FINISH_START.",
            Self::StartStart => ".START_START.",
            Self::FinishFinish => ".FINISH_FINISH.",
            Self::StartFinish => ".START_FINISH.",
        }
    }

    /// Short human-readable label (`FS`, `SS`, `FF`, `SF`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::FinishStart => "FS",
            Self::StartStart => "SS",
            Self::FinishFinish => "FF",
            Self::StartFinish => "SF",
        }
    }
}

/// Input 4D/5D schedule activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleActivity {
    pub id: String,
    pub name: String,
    pub csi_code: String,
    pub duration_days: f64,
    pub budget_cost: f64,
    pub is_milestone: bool,
    pub assigned_element_ids: Vec<String>,
}

/// Directed PDM precedence relationship with signed lag in working days.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleDependency {
    pub predecessor: String,
    pub successor: String,
    pub dep_type: DepType,
    pub lag_days: f64,
}

/// Actual progress & cost input for Earned Value Management (EVM).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityProgress {
    pub id: String,
    /// Actual percent complete in `[0.0, 1.0]`.
    pub actual_pct: f64,
    /// Actual cost incurred to date (ACWP).
    pub actual_cost: f64,
}

/// Scheduled activity output after forward & backward CPM passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduledActivity {
    pub id: String,
    pub name: String,
    pub csi_code: String,
    pub duration_days: f64,
    pub budget_cost: f64,
    pub is_milestone: bool,
    pub early_start: f64,
    pub early_finish: f64,
    pub late_start: f64,
    pub late_finish: f64,
    pub total_float: f64,
    pub free_float: f64,
    pub is_critical: bool,
    pub assigned_element_ids: Vec<String>,
}

/// One time-phased bucket in a cumulative 5D S-curve cashflow table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SCurveBucket {
    pub day_end: usize,
    pub period_pv: f64,
    pub cumulative_pv: f64,
    pub cumulative_pct: f64,
}

/// PMI PMBOK / ANSI EIA-748 Earned Value Management snapshot at `data_date`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvmSnapshot {
    pub data_date: f64,
    pub bac: f64,
    pub pv: f64,
    pub ev: f64,
    pub ac: f64,
    pub sv: f64,
    pub cv: f64,
    pub spi: Option<f64>,
    pub cpi: Option<f64>,
    pub eac_cpi: Option<f64>,
    pub etc_cpi: Option<f64>,
    pub vac_cpi: Option<f64>,
    pub eac_composite: Option<f64>,
    pub etc_composite: Option<f64>,
    pub vac_composite: Option<f64>,
    pub tcpi_bac: Option<f64>,
    pub tcpi_eac_cpi: Option<f64>,
}

/// Full 4D/5D CPM schedule + S-curve cashflow report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule4dReport {
    pub project_name: String,
    pub project_duration_days: f64,
    pub total_budget_usd: f64,
    pub critical_path: Vec<String>,
    pub activities: Vec<ScheduledActivity>,
    pub dependencies: Vec<ScheduleDependency>,
    pub s_curve_daily: Vec<SCurveBucket>,
    pub evm: Option<EvmSnapshot>,
}

/// Deterministic error variants for 4D/5D scheduling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    EmptySchedule,
    TooManyActivities(usize),
    DuplicateActivity(String),
    UnknownActivity(String),
    InvalidNumber(String),
    CycleDetected(Vec<String>),
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptySchedule => write!(f, "schedule contains no activities"),
            Self::TooManyActivities(n) => {
                write!(f, "schedule exceeds MAX_SCHEDULE_ACTIVITIES ({n} > {MAX_SCHEDULE_ACTIVITIES})")
            }
            Self::DuplicateActivity(id) => write!(f, "duplicate activity id '{id}'"),
            Self::UnknownActivity(id) => write!(f, "dependency references unknown activity '{id}'"),
            Self::InvalidNumber(msg) => write!(f, "invalid numeric parameter: {msg}"),
            Self::CycleDetected(cycle) => {
                write!(f, "dependency cycle detected: {}", cycle.join(" -> "))
            }
        }
    }
}

impl std::error::Error for ScheduleError {}

fn round4(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let r = (v * 10_000.0).round() / 10_000.0;
    if r.abs() < 1e-12 { 0.0 } else { r }
}

/// Solves a Precedence Diagram Method (PDM) CPM schedule with deterministic Kahn's
/// topological sort, 3-color DFS cycle extraction, forward/backward passes for
/// `FS`/`SS`/`FF`/`SF` + signed lags, Total/Free Float, and daily S-curve cashflow.
pub fn solve_pdm_schedule(
    project_name: &str,
    activities: &[ScheduleActivity],
    dependencies: &[ScheduleDependency],
) -> Result<Schedule4dReport, ScheduleError> {
    if activities.is_empty() {
        return Err(ScheduleError::EmptySchedule);
    }
    if activities.len() > MAX_SCHEDULE_ACTIVITIES {
        return Err(ScheduleError::TooManyActivities(activities.len()));
    }

    let mut act_map: BTreeMap<&str, &ScheduleActivity> = BTreeMap::new();
    for a in activities {
        if a.id.trim().is_empty() {
            return Err(ScheduleError::InvalidNumber("empty activity id".into()));
        }
        if !a.duration_days.is_finite() || a.duration_days < 0.0 {
            return Err(ScheduleError::InvalidNumber(format!("activity '{}' has negative or non-finite duration", a.id)));
        }
        if !a.budget_cost.is_finite() || a.budget_cost < 0.0 {
            return Err(ScheduleError::InvalidNumber(format!("activity '{}' has negative or non-finite budget_cost", a.id)));
        }
        if act_map.insert(a.id.as_str(), a).is_some() {
            return Err(ScheduleError::DuplicateActivity(a.id.clone()));
        }
    }

    let mut in_deg: BTreeMap<&str, usize> = BTreeMap::new();
    let mut succ: BTreeMap<&str, Vec<&ScheduleDependency>> = BTreeMap::new();
    let mut pred: BTreeMap<&str, Vec<&ScheduleDependency>> = BTreeMap::new();
    for &id in act_map.keys() {
        in_deg.insert(id, 0);
        succ.insert(id, Vec::new());
        pred.insert(id, Vec::new());
    }

    for dep in dependencies {
        if !dep.lag_days.is_finite() {
            return Err(ScheduleError::InvalidNumber(format!("non-finite lag on {} -> {}", dep.predecessor, dep.successor)));
        }
        let u = act_map.get(dep.predecessor.as_str()).ok_or_else(|| ScheduleError::UnknownActivity(dep.predecessor.clone()))?.id.as_str();
        let v = act_map.get(dep.successor.as_str()).ok_or_else(|| ScheduleError::UnknownActivity(dep.successor.clone()))?.id.as_str();
        if let Some(list) = succ.get_mut(u) {
            list.push(dep);
        }
        if let Some(list) = pred.get_mut(v) {
            list.push(dep);
        }
        if let Some(d) = in_deg.get_mut(v) {
            *d += 1;
        }
    }
    for list in succ.values_mut() {
        list.sort_by(|a, b| a.successor.cmp(&b.successor));
    }

    // Kahn's topological sort with deterministic lexicographic tie-breaking
    let mut ready: BTreeSet<&str> = in_deg.iter().filter(|(_, d)| **d == 0).map(|(&id, _)| id).collect();
    let mut topo: Vec<&str> = Vec::with_capacity(activities.len());

    while let Some(u) = ready.pop_first() {
        topo.push(u);
        if let Some(edges) = succ.get(u) {
            for dep in edges {
                let v = dep.successor.as_str();
                if let Some(d) = in_deg.get_mut(v) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        ready.insert(v);
                    }
                }
            }
        }
    }

    if topo.len() < activities.len() {
        let cycle = extract_deterministic_cycle(&in_deg, &succ);
        return Err(ScheduleError::CycleDetected(cycle));
    }

    // Forward pass (contiguous activities: EF = ES + d, ES >= 0)
    let mut es: BTreeMap<&str, f64> = BTreeMap::new();
    let mut ef: BTreeMap<&str, f64> = BTreeMap::new();
    for &v in &topo {
        let dv = act_map[v].duration_days;
        let mut start = 0.0_f64;
        if let Some(in_edges) = pred.get(v) {
            for dep in in_edges {
                let u = dep.predecessor.as_str();
                let es_u = es[u];
                let ef_u = ef[u];
                let bound = match dep.dep_type {
                    DepType::FinishStart => ef_u + dep.lag_days,
                    DepType::StartStart => es_u + dep.lag_days,
                    DepType::FinishFinish => ef_u + dep.lag_days - dv,
                    DepType::StartFinish => es_u + dep.lag_days - dv,
                };
                if bound > start {
                    start = bound;
                }
            }
        }
        es.insert(v, start);
        ef.insert(v, start + dv);
    }

    let project_duration = ef.values().copied().fold(0.0_f64, f64::max);

    // Backward pass (contiguous activities: LS = LF - d)
    let mut lf: BTreeMap<&str, f64> = BTreeMap::new();
    let mut ls: BTreeMap<&str, f64> = BTreeMap::new();
    for &u in topo.iter().rev() {
        let du = act_map[u].duration_days;
        let mut finish = project_duration;
        if let Some(out_edges) = succ.get(u) {
            for dep in out_edges {
                let v = dep.successor.as_str();
                let ls_v = ls[v];
                let lf_v = lf[v];
                let bound = match dep.dep_type {
                    DepType::FinishStart => ls_v - dep.lag_days,
                    DepType::StartStart => ls_v - dep.lag_days + du,
                    DepType::FinishFinish => lf_v - dep.lag_days,
                    DepType::StartFinish => lf_v - dep.lag_days + du,
                };
                if bound < finish {
                    finish = bound;
                }
            }
        }
        lf.insert(u, finish);
        ls.insert(u, finish - du);
    }

    // Assemble scheduled activities in input order + critical path in topological order
    let mut scheduled = Vec::with_capacity(activities.len());
    let mut total_budget = 0.0_f64;
    for a in activities {
        let u = a.id.as_str();
        let es_u = es[u];
        let ef_u = ef[u];
        let ls_u = ls[u];
        let lf_u = lf[u];
        let tf_u = ls_u - es_u;
        let ff_u = match succ.get(u) {
            Some(edges) if !edges.is_empty() => {
                let mut min_ff = f64::INFINITY;
                for dep in edges {
                    let v = dep.successor.as_str();
                    let contrib = match dep.dep_type {
                        DepType::FinishStart => es[v] - ef_u - dep.lag_days,
                        DepType::StartStart => es[v] - es_u - dep.lag_days,
                        DepType::FinishFinish => ef[v] - ef_u - dep.lag_days,
                        DepType::StartFinish => ef[v] - es_u - dep.lag_days,
                    };
                    if contrib < min_ff {
                        min_ff = contrib;
                    }
                }
                min_ff.max(0.0)
            }
            _ => (project_duration - ef_u).max(0.0),
        };
        let is_critical = tf_u <= EPS;
        total_budget += a.budget_cost;
        scheduled.push(ScheduledActivity {
            id: a.id.clone(),
            name: a.name.clone(),
            csi_code: a.csi_code.clone(),
            duration_days: round4(a.duration_days),
            budget_cost: round4(a.budget_cost),
            is_milestone: a.is_milestone || a.duration_days <= EPS,
            early_start: round4(es_u),
            early_finish: round4(ef_u),
            late_start: round4(ls_u),
            late_finish: round4(lf_u),
            total_float: round4(tf_u),
            free_float: round4(ff_u),
            is_critical,
            assigned_element_ids: a.assigned_element_ids.clone(),
        });
    }

    let critical_path: Vec<String> = topo.iter().filter(|&&u| (ls[u] - es[u]) <= EPS).map(|&u| u.to_string()).collect();

    let s_curve_daily = build_daily_s_curve(&scheduled, project_duration, total_budget);

    Ok(Schedule4dReport {
        project_name: project_name.to_string(),
        project_duration_days: round4(project_duration),
        total_budget_usd: round4(total_budget),
        critical_path,
        activities: scheduled,
        dependencies: dependencies.to_vec(),
        s_curve_daily,
        evm: None,
    })
}

fn extract_deterministic_cycle(in_deg: &BTreeMap<&str, usize>, succ: &BTreeMap<&str, Vec<&ScheduleDependency>>) -> Vec<String> {
    let remaining: BTreeSet<&str> = in_deg.iter().filter(|(_, d)| **d > 0).map(|(&id, _)| id).collect();
    let mut color: BTreeMap<&str, u8> = remaining.iter().map(|&id| (id, 0u8)).collect();
    let mut stack: Vec<&str> = Vec::new();

    for &start in &remaining {
        if color.get(start).copied().unwrap_or(2) != 0 {
            continue;
        }
        if let Some(cycle) = dfs_find_cycle(start, &remaining, succ, &mut color, &mut stack) {
            return cycle;
        }
    }
    remaining.into_iter().map(str::to_string).collect()
}

fn dfs_find_cycle<'a>(
    u: &'a str,
    remaining: &BTreeSet<&'a str>,
    succ: &BTreeMap<&'a str, Vec<&'a ScheduleDependency>>,
    color: &mut BTreeMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
) -> Option<Vec<String>> {
    color.insert(u, 1);
    stack.push(u);
    if let Some(edges) = succ.get(u) {
        for dep in edges {
            let v = dep.successor.as_str();
            if !remaining.contains(v) {
                continue;
            }
            match color.get(v).copied().unwrap_or(0) {
                1 => {
                    if let Some(pos) = stack.iter().position(|&x| x == v) {
                        let mut cyc: Vec<String> = stack[pos..].iter().map(|s| (*s).to_string()).collect();
                        cyc.push(v.to_string());
                        return Some(cyc);
                    }
                }
                0 => {
                    if let Some(cyc) = dfs_find_cycle(v, remaining, succ, color, stack) {
                        return Some(cyc);
                    }
                }
                _ => {}
            }
        }
    }
    stack.pop();
    color.insert(u, 2);
    None
}

fn build_daily_s_curve(activities: &[ScheduledActivity], project_duration: f64, bac: f64) -> Vec<SCurveBucket> {
    let total_days = project_duration.ceil().max(0.0) as usize;
    if total_days == 0 {
        return Vec::new();
    }
    let mut buckets = Vec::with_capacity(total_days);
    let mut cum_pv = 0.0_f64;
    for day in 1..=total_days {
        let t_start = (day - 1) as f64;
        let t_end = day as f64;
        let mut day_pv = 0.0_f64;
        for a in activities {
            if a.duration_days <= EPS {
                let milestone_day = (a.early_start.ceil().max(1.0)) as usize;
                if day == milestone_day {
                    day_pv += a.budget_cost;
                }
            } else {
                let overlap = (t_end.min(a.early_finish) - t_start.max(a.early_start)).max(0.0);
                if overlap > 0.0 {
                    day_pv += a.budget_cost * (overlap / a.duration_days);
                }
            }
        }
        cum_pv += day_pv;
        let pct = if bac > EPS { (cum_pv / bac * 100.0).min(100.0) } else { 0.0 };
        buckets.push(SCurveBucket { day_end: day, period_pv: round4(day_pv), cumulative_pv: round4(cum_pv), cumulative_pct: round4(pct) });
    }
    buckets
}

/// Computes PMI PMBOK / ANSI EIA-748 Earned Value Management metrics at `data_date`.
pub fn compute_evm_snapshot(report: &Schedule4dReport, data_date: f64, progress: &[ActivityProgress]) -> EvmSnapshot {
    let prog_map: BTreeMap<&str, &ActivityProgress> = progress.iter().map(|p| (p.id.as_str(), p)).collect();
    let t = if data_date.is_finite() { data_date.max(0.0) } else { 0.0 };

    let mut bac = 0.0_f64;
    let mut pv = 0.0_f64;
    let mut ev = 0.0_f64;
    let mut ac = 0.0_f64;

    for a in &report.activities {
        bac += a.budget_cost;
        let planned_pct = if a.duration_days <= EPS {
            if t + EPS >= a.early_start { 1.0 } else { 0.0 }
        } else {
            ((t - a.early_start) / a.duration_days).clamp(0.0, 1.0)
        };
        pv += a.budget_cost * planned_pct;
        if let Some(p) = prog_map.get(a.id.as_str()) {
            let pct = if p.actual_pct.is_finite() { p.actual_pct.clamp(0.0, 1.0) } else { 0.0 };
            ev += a.budget_cost * pct;
            if p.actual_cost.is_finite() && p.actual_cost >= 0.0 {
                ac += p.actual_cost;
            }
        }
    }

    let sv = ev - pv;
    let cv = ev - ac;
    let spi = if pv.abs() > EPS { Some(ev / pv) } else { None };
    let cpi = if ac.abs() > EPS { Some(ev / ac) } else { None };

    let eac_cpi = cpi.filter(|&c| c > EPS).map(|c| bac / c);
    let etc_cpi = eac_cpi.map(|e| e - ac);
    let vac_cpi = eac_cpi.map(|e| bac - e);

    let eac_composite = match (cpi, spi) {
        (Some(c), Some(s)) if (c * s).abs() > EPS => Some(ac + (bac - ev) / (c * s)),
        _ => None,
    };
    let etc_composite = eac_composite.map(|e| e - ac);
    let vac_composite = eac_composite.map(|e| bac - e);

    let tcpi_bac = if (bac - ac).abs() > EPS { Some((bac - ev) / (bac - ac)) } else { None };
    let tcpi_eac_cpi = eac_cpi.and_then(|e| if (e - ac).abs() > EPS { Some((bac - ev) / (e - ac)) } else { None });

    EvmSnapshot {
        data_date: round4(t),
        bac: round4(bac),
        pv: round4(pv),
        ev: round4(ev),
        ac: round4(ac),
        sv: round4(sv),
        cv: round4(cv),
        spi,
        cpi,
        eac_cpi,
        etc_cpi,
        vac_cpi,
        eac_composite,
        etc_composite,
        vac_composite,
        tcpi_bac,
        tcpi_eac_cpi,
    }
}

/// Automatically synthesizes a 4D/5D PDM construction schedule directly from a `BimModel`
/// and its CSI MasterFormat QTO costs across standard AEC trade packages.
pub fn synthesize_schedule_from_model(model: &BimModel, cci: f64) -> Result<Schedule4dReport, ScheduleError> {
    let cci_safe = if cci.is_finite() && cci > 0.0 { cci } else { 1.0 };
    let qto = compute_qto(model, cci_safe);
    let mut div_cost: BTreeMap<&str, f64> = BTreeMap::new();
    for item in &qto.items {
        let prefix = item.csi_division.split_whitespace().next().unwrap_or("01");
        *div_cost.entry(prefix).or_insert(0.0) += item.extended_cost_usd;
    }

    let mut activities = Vec::new();
    let mut deps = Vec::new();

    // T1: Site mobilization
    activities.push(ScheduleActivity {
        id: "T1".into(),
        name: "Site Mobilization & Layout".into(),
        csi_code: "01 50 00".into(),
        duration_days: 3.0,
        budget_cost: (qto.direct_total_usd * 0.03).max(2_500.0),
        is_milestone: false,
        assigned_element_ids: Vec::new(),
    });
    let mut last_struct = "T1".to_string();

    // T2: Foundations (if present)
    if !model.foundations.is_empty() {
        let ids: Vec<String> = model.foundations.keys().cloned().collect();
        let dur = ((ids.len() as f64) * 1.0).clamp(3.0, 20.0);
        let cost = div_cost.get("03").copied().unwrap_or(0.0) * 0.25;
        activities.push(ScheduleActivity {
            id: "T2".into(),
            name: "Foundations & Footings".into(),
            csi_code: "03 30 00".into(),
            duration_days: dur,
            budget_cost: cost,
            is_milestone: false,
            assigned_element_ids: ids,
        });
        deps.push(ScheduleDependency { predecessor: last_struct, successor: "T2".into(), dep_type: DepType::FinishStart, lag_days: 0.0 });
        last_struct = "T2".into();
    }

    // T3: Structural Frame (Columns + Beams + Floors + Stairs)
    let mut frame_ids: Vec<String> = model.columns.keys().cloned().collect();
    frame_ids.extend(model.beams.keys().cloned());
    frame_ids.extend(model.floors.keys().cloned());
    frame_ids.extend(model.stairs.keys().cloned());
    if !frame_ids.is_empty() {
        let dur = ((frame_ids.len() as f64) * 0.6).clamp(5.0, 30.0);
        let cost = div_cost.get("03").copied().unwrap_or(0.0) * 0.75 + div_cost.get("05").copied().unwrap_or(0.0);
        activities.push(ScheduleActivity {
            id: "T3".into(),
            name: "Structural Frame, Slabs & Stairs".into(),
            csi_code: "03 30 00".into(),
            duration_days: dur,
            budget_cost: cost,
            is_milestone: false,
            assigned_element_ids: frame_ids,
        });
        deps.push(ScheduleDependency { predecessor: last_struct, successor: "T3".into(), dep_type: DepType::FinishStart, lag_days: 0.0 });
        last_struct = "T3".into();
    }

    // T4: Exterior Envelope (Walls + Roofs + Curtain Systems)
    let mut env_ids: Vec<String> = model.walls.keys().cloned().collect();
    env_ids.extend(model.roofs.keys().cloned());
    env_ids.extend(model.curtain_systems.keys().cloned());
    if !env_ids.is_empty() {
        let dur = ((env_ids.len() as f64) * 0.8).clamp(4.0, 25.0);
        let cost = div_cost.get("04").copied().unwrap_or(0.0) + div_cost.get("07").copied().unwrap_or(0.0);
        activities.push(ScheduleActivity {
            id: "T4".into(),
            name: "Envelope Walls, Curtain Glazing & Roof".into(),
            csi_code: "04 20 00".into(),
            duration_days: dur,
            budget_cost: cost,
            is_milestone: false,
            assigned_element_ids: env_ids,
        });
        deps.push(ScheduleDependency {
            predecessor: last_struct.clone(),
            successor: "T4".into(),
            dep_type: DepType::StartStart,
            lag_days: 2.0,
        });
    }

    // T5: Openings (Doors + Windows)
    let mut open_ids: Vec<String> = model.doors.keys().cloned().collect();
    open_ids.extend(model.windows.keys().cloned());
    if !open_ids.is_empty() {
        let dur = ((open_ids.len() as f64) * 0.5).clamp(2.0, 15.0);
        let cost = div_cost.get("08").copied().unwrap_or(0.0);
        activities.push(ScheduleActivity {
            id: "T5".into(),
            name: "Doors & Fenestration Installation".into(),
            csi_code: "08 10 00".into(),
            duration_days: dur,
            budget_cost: cost,
            is_milestone: false,
            assigned_element_ids: open_ids,
        });
        let pred_id = if activities.iter().any(|a| a.id == "T4") { "T4" } else { last_struct.as_str() };
        deps.push(ScheduleDependency {
            predecessor: pred_id.into(),
            successor: "T5".into(),
            dep_type: DepType::FinishStart,
            lag_days: 0.0,
        });
    }

    // T6: MEP Rough-In (Ducts + Pipes)
    let mut mep_ids: Vec<String> = model.ducts.keys().cloned().collect();
    mep_ids.extend(model.pipes.keys().cloned());
    if !mep_ids.is_empty() {
        let dur = ((mep_ids.len() as f64) * 1.5).clamp(3.0, 20.0);
        let cost = div_cost.get("22").copied().unwrap_or(0.0) + div_cost.get("23").copied().unwrap_or(0.0);
        activities.push(ScheduleActivity {
            id: "T6".into(),
            name: "MEP HVAC & Plumbing Rough-In".into(),
            csi_code: "23 30 00".into(),
            duration_days: dur,
            budget_cost: cost,
            is_milestone: false,
            assigned_element_ids: mep_ids,
        });
        deps.push(ScheduleDependency { predecessor: last_struct, successor: "T6".into(), dep_type: DepType::FinishStart, lag_days: 1.0 });
    }

    // T7: Interior Finishes & Commissioning Milestone
    let mut finish_preds: Vec<String> = Vec::new();
    for cand in ["T4", "T5", "T6"] {
        if activities.iter().any(|a| a.id == cand) {
            finish_preds.push(cand.into());
        }
    }
    if finish_preds.is_empty()
        && let Some(last) = activities.last()
    {
        finish_preds.push(last.id.clone());
    }
    let finish_cost = div_cost.get("09").copied().unwrap_or(0.0);
    activities.push(ScheduleActivity {
        id: "T7".into(),
        name: "Interior Finishes & Commissioning".into(),
        csi_code: "09 00 00".into(),
        duration_days: 4.0,
        budget_cost: finish_cost,
        is_milestone: false,
        assigned_element_ids: model.rooms.keys().cloned().collect(),
    });
    for p in finish_preds {
        deps.push(ScheduleDependency { predecessor: p, successor: "T7".into(), dep_type: DepType::FinishStart, lag_days: 0.0 });
    }

    solve_pdm_schedule(&model.project_name, &activities, &deps)
}

/// Formats a `Schedule4dReport` as Markdown.
pub fn schedule_report_to_markdown(rep: &Schedule4dReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# RevCraft 4D/5D Cost-Schedule CPM & S-Curve");
    let _ = writeln!(
        out,
        "\n- **Project**: `{}`\n- **Total Duration**: **{:.1} working days**\n- **Budget at Completion (BAC)**: **${:.2}**\n- **Critical Path**: `{}`\n",
        rep.project_name,
        rep.project_duration_days,
        rep.total_budget_usd,
        rep.critical_path.join(" -> ")
    );
    let _ = writeln!(out, "| ID | Activity | CSI | Dur (d) | ES | EF | LS | LF | TF | FF | Budget ($) | Crit |");
    let _ = writeln!(out, "|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|");
    for a in &rep.activities {
        let _ = writeln!(
            out,
            "| `{}` | {} | `{}` | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.2} | {} |",
            a.id,
            a.name,
            a.csi_code,
            a.duration_days,
            a.early_start,
            a.early_finish,
            a.late_start,
            a.late_finish,
            a.total_float,
            a.free_float,
            a.budget_cost,
            if a.is_critical { "CRIT" } else { "—" }
        );
    }
    if let Some(evm) = &rep.evm {
        let _ = writeln!(out, "\n## Earned Value Management (Day {:.1})", evm.data_date);
        let _ = writeln!(
            out,
            "- **PV**: ${:.2} | **EV**: ${:.2} | **AC**: ${:.2} | **SV**: ${:.2} | **CV**: ${:.2}",
            evm.pv, evm.ev, evm.ac, evm.sv, evm.cv
        );
        let _ = writeln!(
            out,
            "- **SPI**: {} | **CPI**: {} | **EAC (CPI)**: {} | **EAC (Composite)**: {}",
            evm.spi.map_or_else(|| "N/A".into(), |v| format!("{v:.4}")),
            evm.cpi.map_or_else(|| "N/A".into(), |v| format!("{v:.4}")),
            evm.eac_cpi.map_or_else(|| "N/A".into(), |v| format!("${v:.2}")),
            evm.eac_composite.map_or_else(|| "N/A".into(), |v| format!("${v:.2}"))
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdm_six_activity_cpm_and_evm_snapshot_matches_verified_benchmark() {
        let activities = vec![
            ScheduleActivity {
                id: "T1".into(),
                name: "Site Mobilization & Layout".into(),
                csi_code: "01 50 00".into(),
                duration_days: 4.0,
                budget_cost: 20_000.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
            ScheduleActivity {
                id: "T2".into(),
                name: "Excavation & Grading".into(),
                csi_code: "31 23 00".into(),
                duration_days: 6.0,
                budget_cost: 45_000.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
            ScheduleActivity {
                id: "T3".into(),
                name: "Foundation Rebar & Form".into(),
                csi_code: "03 20 00".into(),
                duration_days: 5.0,
                budget_cost: 55_000.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
            ScheduleActivity {
                id: "T4".into(),
                name: "Underground MEP Rough-In".into(),
                csi_code: "22 13 00".into(),
                duration_days: 4.0,
                budget_cost: 30_000.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
            ScheduleActivity {
                id: "T5".into(),
                name: "Concrete Pour & Cure".into(),
                csi_code: "03 30 00".into(),
                duration_days: 7.0,
                budget_cost: 70_000.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
            ScheduleActivity {
                id: "T6".into(),
                name: "Backfill & Slab Prep".into(),
                csi_code: "31 23 23".into(),
                duration_days: 3.0,
                budget_cost: 25_000.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
        ];
        let deps = vec![
            ScheduleDependency { predecessor: "T1".into(), successor: "T2".into(), dep_type: DepType::FinishStart, lag_days: 0.0 },
            ScheduleDependency { predecessor: "T2".into(), successor: "T3".into(), dep_type: DepType::StartStart, lag_days: 2.0 },
            ScheduleDependency { predecessor: "T2".into(), successor: "T4".into(), dep_type: DepType::FinishStart, lag_days: 1.0 },
            ScheduleDependency { predecessor: "T3".into(), successor: "T5".into(), dep_type: DepType::FinishStart, lag_days: 0.0 },
            ScheduleDependency { predecessor: "T4".into(), successor: "T5".into(), dep_type: DepType::FinishFinish, lag_days: 2.0 },
            ScheduleDependency { predecessor: "T5".into(), successor: "T6".into(), dep_type: DepType::FinishStart, lag_days: -1.0 },
        ];

        let rep = solve_pdm_schedule("Benchmark", &activities, &deps).unwrap_or_else(|e| unreachable!("benchmark must solve: {e}"));
        assert!((rep.project_duration_days - 20.0).abs() < 1e-6);
        assert!((rep.total_budget_usd - 245_000.0).abs() < 1e-2);
        assert_eq!(rep.critical_path, vec!["T1", "T2", "T3", "T5", "T6"]);

        let t4 = &rep.activities[3];
        assert_eq!(t4.id, "T4");
        assert!((t4.early_start - 11.0).abs() < 1e-6);
        assert!((t4.early_finish - 15.0).abs() < 1e-6);
        assert!((t4.late_start - 12.0).abs() < 1e-6);
        assert!((t4.late_finish - 16.0).abs() < 1e-6);
        assert!((t4.total_float - 1.0).abs() < 1e-6);
        assert!((t4.free_float - 1.0).abs() < 1e-6);
        assert!(!t4.is_critical);

        // S-curve checkpoints
        assert!((rep.s_curve_daily[3].cumulative_pv - 20_000.0).abs() < 1e-2);
        assert!((rep.s_curve_daily[9].cumulative_pv - 109_000.0).abs() < 1e-2);
        assert!((rep.s_curve_daily[11].cumulative_pv - 137_500.0).abs() < 1e-2);
        assert!((rep.s_curve_daily[19].cumulative_pv - 245_000.0).abs() < 1e-2);

        // Day-12 EVM snapshot
        let prog = vec![
            ActivityProgress { id: "T1".into(), actual_pct: 1.0, actual_cost: 21_000.0 },
            ActivityProgress { id: "T2".into(), actual_pct: 1.0, actual_cost: 48_000.0 },
            ActivityProgress { id: "T3".into(), actual_pct: 0.8, actual_cost: 46_000.0 },
            ActivityProgress { id: "T4".into(), actual_pct: 0.25, actual_cost: 10_000.0 },
        ];
        let evm = compute_evm_snapshot(&rep, 12.0, &prog);
        assert!((evm.pv - 137_500.0).abs() < 1e-2);
        assert!((evm.ev - 116_500.0).abs() < 1e-2);
        assert!((evm.ac - 125_000.0).abs() < 1e-2);
        assert!((evm.sv - (-21_000.0)).abs() < 1e-2);
        assert!((evm.cv - (-8_500.0)).abs() < 1e-2);
        assert!((evm.spi.unwrap_or(0.0) - 0.847_273).abs() < 1e-5);
        assert!((evm.cpi.unwrap_or(0.0) - 0.932_000).abs() < 1e-5);
        assert!((evm.eac_cpi.unwrap_or(0.0) - 262_875.54).abs() < 0.02);
        assert!((evm.eac_composite.unwrap_or(0.0) - 287_728.64).abs() < 0.02);
        assert!((evm.tcpi_bac.unwrap_or(0.0) - 1.070_833).abs() < 1e-5);
    }

    #[test]
    fn pdm_detects_dependency_cycle_deterministically() {
        let activities = vec![
            ScheduleActivity {
                id: "A".into(),
                name: "A".into(),
                csi_code: "01".into(),
                duration_days: 2.0,
                budget_cost: 100.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
            ScheduleActivity {
                id: "B".into(),
                name: "B".into(),
                csi_code: "01".into(),
                duration_days: 2.0,
                budget_cost: 100.0,
                is_milestone: false,
                assigned_element_ids: vec![],
            },
        ];
        let deps = vec![
            ScheduleDependency { predecessor: "A".into(), successor: "B".into(), dep_type: DepType::FinishStart, lag_days: 0.0 },
            ScheduleDependency { predecessor: "B".into(), successor: "A".into(), dep_type: DepType::FinishStart, lag_days: 0.0 },
        ];
        let err = solve_pdm_schedule("Cyclic", &activities, &deps);
        assert_eq!(err, Err(ScheduleError::CycleDetected(vec!["A".into(), "B".into(), "A".into()])));
    }
}
