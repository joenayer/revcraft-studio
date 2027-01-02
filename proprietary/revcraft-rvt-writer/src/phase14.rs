//! Phase 14: OpenBIM Interchange (Clean-Room IFC4 STEP `ISO-10303-21` Export & COBie 2.4
//! Facility Handover Bundle), 2D Vector Sheet & Plan Plotting (SVG 1.1 + AutoCAD DXF R12),
//! 4D Critical Path Method (CPM) Construction Sequencing, 5D Quantity Takeoff (QTO) Cost
//! Roll-Up, and lossless `/Global/InterchangeQtoCatalog` (`RCIQ` v1).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, GridCurve, METERS_PER_FOOT, ParameterValue, RvtWriter, WriteError, gzip};

const RCIQ_MAGIC: &[u8; 4] = b"RCIQ";
const RCIQ_VERSION: u32 = 1;

/// Maximum decompressed byte size for `/Global/InterchangeQtoCatalog` (16 MiB).
pub const MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

const MAX_COST_RATES: usize = 8_192;
const MAX_SCHEDULE_TASKS_4D: usize = 16_384;
const MAX_PREDECESSORS_PER_TASK: usize = 256;
const MAX_ELEMENTS_PER_TASK: usize = 32_768;
const MAX_STR_LEN: usize = 4_096;

fn check_clean_nonempty(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.trim().is_empty() {
        return Err(WriteError::InvalidField(field, "must not be empty".to_string()));
    }
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds max {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
        return Err(WriteError::InvalidField(field, "must not contain CR, LF, or NUL".to_string()));
    }
    Ok(())
}

fn check_elem_id(field: &'static str, id: u32) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidField(field, format!("invalid element id {id}")));
    }
    Ok(())
}

fn check_finite_nonneg(field: &'static str, v: f64) -> Result<(), WriteError> {
    if !v.is_finite() || v < 0.0 {
        return Err(WriteError::InvalidField(field, format!("value {v} must be finite and >= 0")));
    }
    Ok(())
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_csv_cell(s: &str) -> String {
    let trimmed = s.trim_start();
    let needs_prefix = matches!(s.as_bytes().first(), Some(b'\t' | b'\r'))
        || matches!(trimmed.as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'));
    let safe = if needs_prefix { format!("'{s}") } else { s.to_string() };
    if safe.contains([',', '"', '\n', '\r']) { format!("\"{}\"", safe.replace('"', "\"\"")) } else { safe }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control chars (keep \t, \n, \r).
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            '\u{7F}' => {}
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_dxf_text(s: &str) -> String {
    s.chars().filter(|&c| !c.is_ascii_control()).collect()
}

/// Escape a string for STEP Part 21 (`ISO-10303-21`): `'` -> `''`, `\` -> `\\`, non-ASCII -> `\X2\XXXX\X0\`.
fn escape_step_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            '\r' | '\n' | '\0' => out.push(' '),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let code = c as u32;
                if code <= 0xFFFF {
                    out.push_str(&format!("\\X2\\{code:04X}\\X0\\"));
                } else {
                    out.push_str(&format!("\\X4\\{code:08X}\\X0\\"));
                }
            }
        }
    }
    out
}

/// Deterministic 22-character buildingSMART IFC GlobalId encoded in the IFC base64 alphabet
/// (`0-9A-Za-z_$`) from a 128-bit FNV-1a-derived seed.
pub fn deterministic_ifc_guid(doc_guid: &str, tag: &str, id: u32) -> String {
    const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for b in doc_guid.bytes().chain(std::iter::once(b':')).chain(tag.bytes()).chain(id.to_le_bytes()) {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    let val: u128 = (u128::from(h1) << 64) | u128::from(h2);
    // IFC compressed GUID: first char encodes top 2 bits (0..=3), remaining 21 chars encode 6 bits each (2 + 21*6 = 128 bits).
    let mut chars = [b'0'; 22];
    chars[0] = ALPHABET[((val >> 126) & 0x03) as usize];
    for (i, slot) in chars.iter_mut().enumerate().skip(1) {
        let shift = 126 - (i * 6);
        *slot = ALPHABET[((val >> shift) & 0x3F) as usize];
    }
    String::from_utf8(chars.to_vec()).unwrap_or_else(|_| "0000000000000000000000".to_string())
}

// ============================================================================
// 1. 4D Construction Sequencing & 5D QTO Cost Takeoff Specs (`RCIQ` v1)
// ============================================================================

/// Quantity takeoff unit of measure for 5D cost estimating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QtoUnit {
    Each,
    LinearMeter,
    SquareMeter,
    CubicMeter,
    Kilogram,
}

impl QtoUnit {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Each => 0,
            Self::LinearMeter => 1,
            Self::SquareMeter => 2,
            Self::CubicMeter => 3,
            Self::Kilogram => 4,
        }
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Each),
            1 => Ok(Self::LinearMeter),
            2 => Ok(Self::SquareMeter),
            3 => Ok(Self::CubicMeter),
            4 => Ok(Self::Kilogram),
            _ => Err(WriteError::InvalidField("cost_rate.unit", format!("unknown QtoUnit tag {v}"))),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Each => "EA",
            Self::LinearMeter => "m",
            Self::SquareMeter => "m2",
            Self::CubicMeter => "m3",
            Self::Kilogram => "kg",
        }
    }
}

/// 5D cost rate mapping a BIM category + classification code (CSI MasterFormat / Uniformat II)
/// to a unit cost, ISO-4217 currency, and waste allowance.
#[derive(Debug, Clone, PartialEq)]
pub struct CostRateSpec {
    pub id: u32,
    pub classification_code: String,
    pub description: String,
    pub category: CategoryId,
    pub unit: QtoUnit,
    pub unit_cost: f64,
    /// 3-letter uppercase ISO-4217 currency code (e.g., `"USD"`, `"EUR"`, `"GBP"`).
    pub currency: String,
    /// Waste allowance percentage in `[0.0, 100.0]`.
    pub waste_factor_pct: f64,
}

impl CostRateSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("cost_rate.id", self.id)?;
        check_clean_nonempty("cost_rate.classification_code", &self.classification_code)?;
        check_clean_nonempty("cost_rate.description", &self.description)?;
        check_finite_nonneg("cost_rate.unit_cost", self.unit_cost)?;
        if self.currency.len() != 3 || !self.currency.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(WriteError::InvalidField(
                "cost_rate.currency",
                format!("currency '{}' must be 3 uppercase ASCII letters (ISO-4217)", self.currency),
            ));
        }
        if !self.waste_factor_pct.is_finite() || !(0.0..=100.0).contains(&self.waste_factor_pct) {
            return Err(WriteError::InvalidField(
                "cost_rate.waste_factor_pct",
                format!("waste_factor_pct {} must be in [0, 100]", self.waste_factor_pct),
            ));
        }
        Ok(())
    }
}

/// 4D construction schedule activity linked to model elements & optional construction phase.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleTask4DSpec {
    pub id: u32,
    pub wbs_code: String,
    pub name: String,
    pub phase_id: Option<u32>,
    /// Planned baseline start day offset (0-indexed working days from project start).
    pub start_day: u32,
    /// Activity duration in working days (`>= 1`).
    pub duration_days: u32,
    /// Finish-to-Start (FS) predecessor task IDs (must form an acyclic DAG).
    pub predecessor_task_ids: Vec<u32>,
    /// Model element IDs built/installed during this activity.
    pub element_ids: Vec<u32>,
    /// Progress percentage in `[0.0, 100.0]`.
    pub percent_complete: f64,
}

impl ScheduleTask4DSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("schedule_task_4d.id", self.id)?;
        check_clean_nonempty("schedule_task_4d.wbs_code", &self.wbs_code)?;
        check_clean_nonempty("schedule_task_4d.name", &self.name)?;
        if let Some(pid) = self.phase_id {
            check_elem_id("schedule_task_4d.phase_id", pid)?;
        }
        if self.duration_days == 0 || self.duration_days > 36_500 {
            return Err(WriteError::InvalidField(
                "schedule_task_4d.duration_days",
                format!("duration_days {} must be in 1..=36500", self.duration_days),
            ));
        }
        if self.predecessor_task_ids.len() > MAX_PREDECESSORS_PER_TASK {
            return Err(WriteError::InvalidField(
                "schedule_task_4d.predecessor_task_ids",
                format!("predecessor count exceeds cap {MAX_PREDECESSORS_PER_TASK}"),
            ));
        }
        let mut seen_pred = BTreeSet::new();
        for &pred in &self.predecessor_task_ids {
            check_elem_id("schedule_task_4d.predecessor_task_ids", pred)?;
            if pred == self.id {
                return Err(WriteError::InvalidField(
                    "schedule_task_4d.predecessor_task_ids",
                    format!("task {} cannot depend on itself", self.id),
                ));
            }
            if !seen_pred.insert(pred) {
                return Err(WriteError::InvalidField("schedule_task_4d.predecessor_task_ids", format!("duplicate predecessor {pred}")));
            }
        }
        if self.element_ids.len() > MAX_ELEMENTS_PER_TASK {
            return Err(WriteError::InvalidField(
                "schedule_task_4d.element_ids",
                format!("element_ids count exceeds cap {MAX_ELEMENTS_PER_TASK}"),
            ));
        }
        let mut seen_el = BTreeSet::new();
        for &eid in &self.element_ids {
            check_elem_id("schedule_task_4d.element_ids", eid)?;
            if !seen_el.insert(eid) {
                return Err(WriteError::InvalidField("schedule_task_4d.element_ids", format!("duplicate element_id {eid}")));
            }
        }
        if !self.percent_complete.is_finite() || !(0.0..=100.0).contains(&self.percent_complete) {
            return Err(WriteError::InvalidField(
                "schedule_task_4d.percent_complete",
                format!("percent_complete {} must be in [0, 100]", self.percent_complete),
            ));
        }
        Ok(())
    }
}

/// Lossless Phase 14 catalog stored in `/Global/InterchangeQtoCatalog` (`RCIQ` v1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InterchangeQtoCatalog {
    pub cost_rates: Vec<CostRateSpec>,
    pub schedule_tasks_4d: Vec<ScheduleTask4DSpec>,
}

impl InterchangeQtoCatalog {
    pub fn is_empty(&self) -> bool {
        self.cost_rates.is_empty() && self.schedule_tasks_4d.is_empty()
    }
}

/// Validate semantic invariants & acyclic 4D predecessor DAG of an [`InterchangeQtoCatalog`].
pub fn validate_interchange_qto_catalog(cat: &InterchangeQtoCatalog) -> Result<(), WriteError> {
    if cat.cost_rates.len() > MAX_COST_RATES {
        return Err(WriteError::InvalidField("interchange_qto.cost_rates", "exceeds cap".to_string()));
    }
    if cat.schedule_tasks_4d.len() > MAX_SCHEDULE_TASKS_4D {
        return Err(WriteError::InvalidField("interchange_qto.schedule_tasks_4d", "exceeds cap".to_string()));
    }

    let mut all_ids = BTreeSet::new();
    let mut seen_wbs = BTreeSet::new();
    let mut seen_cost_codes = BTreeSet::new();

    for cr in &cat.cost_rates {
        cr.validate()?;
        if !all_ids.insert(cr.id) {
            return Err(WriteError::DuplicateElementId(cr.id));
        }
        if !seen_cost_codes.insert(cr.classification_code.as_str()) {
            return Err(WriteError::InvalidField(
                "cost_rate.classification_code",
                format!("duplicate classification_code '{}'", cr.classification_code),
            ));
        }
    }

    let mut task_ids = BTreeSet::new();
    for t in &cat.schedule_tasks_4d {
        t.validate()?;
        if !all_ids.insert(t.id) {
            return Err(WriteError::DuplicateElementId(t.id));
        }
        if !seen_wbs.insert(t.wbs_code.as_str()) {
            return Err(WriteError::InvalidField("schedule_task_4d.wbs_code", format!("duplicate wbs_code '{}'", t.wbs_code)));
        }
        task_ids.insert(t.id);
    }

    // Verify predecessor existence and Kahn topological acyclicity.
    let mut indegree: BTreeMap<u32, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for t in &cat.schedule_tasks_4d {
        indegree.insert(t.id, t.predecessor_task_ids.len());
        for &pred in &t.predecessor_task_ids {
            if !task_ids.contains(&pred) {
                return Err(WriteError::InvalidField(
                    "schedule_task_4d.predecessor_task_ids",
                    format!("task {} references unknown predecessor {}", t.id, pred),
                ));
            }
            dependents.entry(pred).or_default().push(t.id);
        }
    }
    let mut queue: VecDeque<u32> = indegree.iter().filter(|&(_, &deg)| deg == 0).map(|(&id, _)| id).collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        if let Some(nexts) = dependents.get(&u) {
            for &v in nexts {
                if let Some(d) = indegree.get_mut(&v) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push_back(v);
                    }
                }
            }
        }
    }
    if visited != cat.schedule_tasks_4d.len() {
        return Err(WriteError::InvalidField(
            "schedule_task_4d.predecessor_task_ids",
            "cyclic predecessor dependency detected in 4D schedule".to_string(),
        ));
    }
    Ok(())
}

// ============================================================================
// 2. Output Reports & Interchange Bundles
// ============================================================================

/// Result of clean-room IFC4 STEP (`ISO-10303-21`) export from [`RvtWriter`].
#[derive(Debug, Clone, PartialEq)]
pub struct Ifc4ExportResult {
    pub step_text: String,
    pub entity_count: usize,
    pub storey_count: usize,
    pub element_count: usize,
    pub property_set_count: usize,
}

/// Complete 10-sheet COBie 2.4 facility handover bundle (formula-safe RFC-4180 CSVs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cobie24Bundle {
    pub facility_csv: String,
    pub floor_csv: String,
    pub space_csv: String,
    pub zone_csv: String,
    pub type_csv: String,
    pub component_csv: String,
    pub system_csv: String,
    pub assembly_csv: String,
    pub attribute_csv: String,
    pub coordinate_csv: String,
}

/// Computed CPM timing row for a [`ScheduleTask4DSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct CpmTaskRow {
    pub task_id: u32,
    pub wbs_code: String,
    pub name: String,
    pub duration_days: u32,
    pub early_start: u32,
    pub early_finish: u32,
    pub late_start: u32,
    pub late_finish: u32,
    pub total_float: u32,
    pub is_critical: bool,
    pub element_count: usize,
    pub percent_complete: f64,
}

/// Computed 5D QTO cost line item for a [`CostRateSpec`].
#[derive(Debug, Clone, PartialEq)]
pub struct QtoCostLineItem {
    pub cost_rate_id: u32,
    pub classification_code: String,
    pub description: String,
    pub category: CategoryId,
    pub unit: QtoUnit,
    pub matched_element_count: usize,
    pub net_quantity: f64,
    pub gross_quantity_with_waste: f64,
    pub unit_cost: f64,
    pub currency: String,
    pub total_cost: f64,
}

/// Live 4D CPM + 5D QTO cost report.
#[derive(Debug, Clone, PartialEq)]
pub struct Project4D5DReport {
    pub cpm_tasks: Vec<CpmTaskRow>,
    pub project_duration_days: u32,
    pub critical_task_ids: Vec<u32>,
    pub qto_lines: Vec<QtoCostLineItem>,
    /// Totals grouped strictly by ISO-4217 currency code (never summing across currencies).
    pub totals_by_currency: BTreeMap<String, f64>,
}

impl Project4D5DReport {
    pub fn to_markdown(&self) -> String {
        let mut out = String::from(
            "### 4D CPM Schedule\n| WBS | Task | Dur (d) | ES | EF | LS | LF | Float | Critical |\n|---|---|---:|---:|---:|---:|---:|---:|---|\n",
        );
        for t in &self.cpm_tasks {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                escape_md_cell(&t.wbs_code),
                escape_md_cell(&t.name),
                t.duration_days,
                t.early_start,
                t.early_finish,
                t.late_start,
                t.late_finish,
                t.total_float,
                if t.is_critical { "YES" } else { "no" },
            ));
        }
        out.push_str(
            "\n### 5D Cost QTO\n| Code | Description | Qty | Unit | Gross Qty | Unit Cost | Total | Currency |\n|---|---|---:|---|---:|---:|---:|---|\n",
        );
        for q in &self.qto_lines {
            out.push_str(&format!(
                "| {} | {} | {:.3} | {} | {:.3} | {:.2} | {:.2} | {} |\n",
                escape_md_cell(&q.classification_code),
                escape_md_cell(&q.description),
                q.net_quantity,
                q.unit.label(),
                q.gross_quantity_with_waste,
                q.unit_cost,
                q.total_cost,
                escape_md_cell(&q.currency),
            ));
        }
        out
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from("ClassificationCode,Description,Unit,MatchedCount,NetQty,GrossQty,UnitCost,Currency,TotalCost\n");
        for q in &self.qto_lines {
            out.push_str(&format!(
                "{},{},{},{},{:.4},{:.4},{:.2},{},{:.2}\n",
                escape_csv_cell(&q.classification_code),
                escape_csv_cell(&q.description),
                q.unit.label(),
                q.matched_element_count,
                q.net_quantity,
                q.gross_quantity_with_waste,
                q.unit_cost,
                escape_csv_cell(&q.currency),
                q.total_cost,
            ));
        }
        out
    }
}

// ============================================================================
// 3. RvtWriter Builders, Validation & Live Interchange/Plot/4D-5D Engines
// ============================================================================

impl RvtWriter {
    pub fn add_cost_rate(&mut self, spec: CostRateSpec) -> &mut Self {
        self.cost_rates.push(spec);
        self
    }

    pub fn add_schedule_task_4d(&mut self, spec: ScheduleTask4DSpec) -> &mut Self {
        self.schedule_tasks_4d.push(spec);
        self
    }

    pub fn interchange_qto_catalog(&self) -> Option<InterchangeQtoCatalog> {
        let cat = InterchangeQtoCatalog { cost_rates: self.cost_rates.clone(), schedule_tasks_4d: self.schedule_tasks_4d.clone() };
        if cat.is_empty() { None } else { Some(cat) }
    }

    pub(crate) fn validate_phase14(&self, ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        let Some(cat) = self.interchange_qto_catalog() else {
            return Ok(());
        };
        validate_interchange_qto_catalog(&cat)?;

        let phase_ids: BTreeSet<u32> = self.phases.iter().map(|p| p.id).collect();
        let mut known_model_ids: BTreeSet<u32> = self.elements.iter().map(|e| e.id).collect();
        known_model_ids.extend(self.rebars.iter().map(|r| r.id));
        known_model_ids.extend(self.assemblies.iter().map(|a| a.id));
        known_model_ids.extend(self.structural_connections.iter().map(|sc| sc.id));
        known_model_ids.extend(self.model_group_instances.iter().map(|g| g.id));
        known_model_ids.extend(self.toposurfaces.iter().map(|t| t.id));
        known_model_ids.extend(self.building_pads.iter().map(|p| p.id));

        for cr in &cat.cost_rates {
            if !ids.insert(cr.id) {
                return Err(WriteError::DuplicateElementId(cr.id));
            }
        }
        for t in &cat.schedule_tasks_4d {
            if !ids.insert(t.id) {
                return Err(WriteError::DuplicateElementId(t.id));
            }
            if let Some(pid) = t.phase_id
                && !phase_ids.contains(&pid)
            {
                return Err(WriteError::InvalidField(
                    "schedule_task_4d.phase_id",
                    format!("task {} references unknown phase_id {pid}", t.id),
                ));
            }
            for &eid in &t.element_ids {
                if !known_model_ids.contains(&eid) {
                    return Err(WriteError::InvalidField(
                        "schedule_task_4d.element_ids",
                        format!("task {} references unknown element_id {eid}", t.id),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Clean-room IFC4 STEP (`ISO-10303-21`) export of the full model hierarchy, multi-discipline
    /// elements, bounding-box extruded solids, spatial containment, and typed property sets.
    pub fn export_ifc4(&self) -> Result<Ifc4ExportResult, WriteError> {
        let mut next_id: usize = 1;
        let mut alloc = || {
            let cur = next_id;
            next_id += 1;
            cur
        };

        let proj_name = self.project_atom.as_ref().map(|p| p.title.as_str()).unwrap_or("RevCraftProject");
        let doc_guid = &self.info.guid;

        let mut lines: Vec<String> = Vec::new();
        lines.push("ISO-10303-21;".to_string());
        lines.push("HEADER;".to_string());
        lines.push("FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');".to_string());
        lines.push(format!(
            "FILE_NAME('{}.ifc','2026-01-01T00:00:00',('RevCraft'),('RevCraft Studio'),'revcraft-rvt-writer','revcraft-rvt-writer','');",
            escape_step_str(proj_name)
        ));
        lines.push("FILE_SCHEMA(('IFC4'));".to_string());
        lines.push("ENDSEC;".to_string());
        lines.push("DATA;".to_string());

        // Core units & geometric representation context (SI Meters, SqMeters, CuMeters, Radians)
        let u_len = alloc();
        lines.push(format!("#{u_len}=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);"));
        let u_area = alloc();
        lines.push(format!("#{u_area}=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);"));
        let u_vol = alloc();
        lines.push(format!("#{u_vol}=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);"));
        let u_ang = alloc();
        lines.push(format!("#{u_ang}=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);"));
        let unit_assign = alloc();
        lines.push(format!("#{unit_assign}=IFCUNITASSIGNMENT((#{u_len},#{u_area},#{u_vol},#{u_ang}));"));

        let origin = alloc();
        lines.push(format!("#{origin}=IFCCARTESIANPOINT((0.,0.,0.));"));
        let dir_z = alloc();
        lines.push(format!("#{dir_z}=IFCDIRECTION((0.,0.,1.));"));
        let dir_x = alloc();
        lines.push(format!("#{dir_x}=IFCDIRECTION((1.,0.,0.));"));
        let world_cs = alloc();
        lines.push(format!("#{world_cs}=IFCAXIS2PLACEMENT3D(#{origin},#{dir_z},#{dir_x});"));

        let tn_rad = self.project_coordinates.as_ref().map(|c| c.angle_to_true_north_deg.to_radians()).unwrap_or(0.0);
        let dir_tn = alloc();
        // True North (+Map Y) in Project XY coordinates: (+sin(a), +cos(a)), matching
        // ProjectCoordinatesSpec::shared_to_internal_m([0, 1, 0]) and IFCMAPCONVERSION(cos(a), sin(a)).
        lines.push(format!("#{dir_tn}=IFCDIRECTION(({:.6},{:.6}));", tn_rad.sin(), tn_rad.cos()));
        let geom_ctx = alloc();
        lines.push(format!("#{geom_ctx}=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#{world_cs},#{dir_tn});"));

        if let Some(ref pc) = self.project_coordinates {
            let crs_name = pc.crs_epsg.map_or_else(|| "LOCAL".to_string(), |code| format!("EPSG:{code}"));
            let crs_id = alloc();
            lines.push(format!(
                "#{crs_id}=IFCPROJECTEDCRS('{}','{}',$,$,$,$,#{u_len});",
                escape_step_str(&crs_name),
                escape_step_str(&pc.site_name)
            ));
            let mc_id = alloc();
            let a_rad = pc.angle_to_true_north_deg.to_radians();
            let [map_e, map_n, map_z] = pc.internal_to_shared_m([0.0, 0.0, 0.0]);
            lines.push(format!(
                "#{mc_id}=IFCMAPCONVERSION(#{geom_ctx},#{crs_id},{:.4},{:.4},{:.4},{:.6},{:.6},1.0);",
                map_e,
                map_n,
                map_z,
                a_rad.cos(),
                a_rad.sin()
            ));
        }

        let proj_id = alloc();
        lines.push(format!(
            "#{proj_id}=IFCPROJECT('{}',$,'{}',$,$,$,$,(#{geom_ctx}),#{unit_assign});",
            deterministic_ifc_guid(doc_guid, "IFCPROJECT", 1),
            escape_step_str(proj_name)
        ));

        let site_name = self.project_coordinates.as_ref().map(|c| c.site_name.as_str()).unwrap_or("Default Site");
        let site_elev = self.project_coordinates.as_ref().map(|c| c.shared_origin_elevation_m).unwrap_or(0.0);
        let site_pl = alloc();
        lines.push(format!("#{site_pl}=IFCLOCALPLACEMENT($,#{world_cs});"));
        let site_id = alloc();
        lines.push(format!(
            "#{site_id}=IFCSITE('{}',$,'{}',$,$,#{site_pl},$,$,.ELEMENT.,$,$,{:.4},$,$);",
            deterministic_ifc_guid(doc_guid, "IFCSITE", 1),
            escape_step_str(site_name),
            site_elev
        ));
        let rel_proj_site = alloc();
        lines.push(format!(
            "#{rel_proj_site}=IFCRELAGGREGATES('{}',$,'ProjectToSite',$,#{proj_id},(#{site_id}));",
            deterministic_ifc_guid(doc_guid, "REL_PS", 1)
        ));

        let bldg_pl = alloc();
        lines.push(format!("#{bldg_pl}=IFCLOCALPLACEMENT(#{site_pl},#{world_cs});"));
        let bldg_id = alloc();
        lines.push(format!(
            "#{bldg_id}=IFCBUILDING('{}',$,'{}',$,$,#{bldg_pl},$,$,.ELEMENT.,$,$,$);",
            deterministic_ifc_guid(doc_guid, "IFCBUILDING", 1),
            escape_step_str(proj_name)
        ));
        let rel_site_bldg = alloc();
        lines.push(format!(
            "#{rel_site_bldg}=IFCRELAGGREGATES('{}',$,'SiteToBuilding',$,#{site_id},(#{bldg_id}));",
            deterministic_ifc_guid(doc_guid, "REL_SB", 1)
        ));

        // Sort levels by elevation and emit IFCBUILDINGSTOREY
        let mut sorted_levels = self.levels.clone();
        sorted_levels.sort_by(|a, b| a.elevation_feet.total_cmp(&b.elevation_feet).then_with(|| a.id.cmp(&b.id)));
        let mut level_to_storey: BTreeMap<u32, usize> = BTreeMap::new();
        let mut storey_step_ids: Vec<usize> = Vec::new();
        for lv in &sorted_levels {
            let elev_m = lv.elevation_feet * METERS_PER_FOOT;
            let pt = alloc();
            lines.push(format!("#{pt}=IFCCARTESIANPOINT((0.,0.,{elev_m:.4}));"));
            let ax = alloc();
            lines.push(format!("#{ax}=IFCAXIS2PLACEMENT3D(#{pt},#{dir_z},#{dir_x});"));
            let pl = alloc();
            lines.push(format!("#{pl}=IFCLOCALPLACEMENT(#{bldg_pl},#{ax});"));
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCBUILDINGSTOREY('{}',$,'{}',$,$,#{pl},$,$,.ELEMENT.,{elev_m:.4});",
                deterministic_ifc_guid(doc_guid, "STOREY", lv.id),
                escape_step_str(&lv.name)
            ));
            level_to_storey.insert(lv.id, sid);
            storey_step_ids.push(sid);
        }
        if !storey_step_ids.is_empty() {
            let rel_bs = alloc();
            let list = storey_step_ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(",");
            lines.push(format!(
                "#{rel_bs}=IFCRELAGGREGATES('{}',$,'BuildingToStoreys',$,#{bldg_id},({list}));",
                deterministic_ifc_guid(doc_guid, "REL_BS", 1)
            ));
        }

        let default_container = storey_step_ids.first().copied().unwrap_or(bldg_id);
        let mut container_members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut storey_spaces: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut elem_id_to_step: BTreeMap<u32, usize> = BTreeMap::new();
        let mut element_count = 0usize;
        let (effective_transforms, _) = self.build_effective_transforms_and_geometry();
        let trf_by_id: BTreeMap<u32, &crate::ElementTransformRecord> = effective_transforms.iter().map(|r| (r.element_id, r)).collect();

        // Helper closure to emit extruded bounding-box shape representation in meters,
        // plus an IFC4 IFCTRIANGULATEDFACESET ('Tessellation') representation for curved,
        // sloped, or cantilevered elements so both SweptSolid and mesh viewers get exact geometry.
        let emit_shape_with_trf = |min_m: [f64; 3],
                                   max_m: [f64; 3],
                                   trf: Option<&crate::ElementTransformRecord>,
                                   lines: &mut Vec<String>,
                                   alloc: &mut dyn FnMut() -> usize|
         -> (usize, usize) {
            let dx = (max_m[0] - min_m[0]).max(0.01);
            let dy = (max_m[1] - min_m[1]).max(0.01);
            let dz = (max_m[2] - min_m[2]).max(0.01);
            let cx = 0.5 * (min_m[0] + max_m[0]);
            let cy = 0.5 * (min_m[1] + max_m[1]);
            let z0 = min_m[2];
            let pt = alloc();
            lines.push(format!("#{pt}=IFCCARTESIANPOINT(({cx:.4},{cy:.4},{z0:.4}));"));
            let mut reps = Vec::new();
            let mut emitted_tess_body = false;
            if let Some(rec) = trf {
                let tris = if rec.arc_sagitta_m.abs() > 1e-4 {
                    crate::tessellate_curved_wall_m(min_m, max_m, rec.yaw_rad, rec.arc_sagitta_m)
                } else if rec.cantilever_m > 1e-4 {
                    crate::tessellate_cantilevered_slab_m(min_m, max_m, rec.yaw_rad, rec.cantilever_m)
                } else if rec.slope_deg.abs() > 1e-4 {
                    crate::tessellate_sloped_element_m(min_m, max_m, rec.yaw_rad, rec.slope_deg, rec.category == CategoryId::Roof)
                } else {
                    Vec::new()
                };
                if !tris.is_empty() {
                    let mut verts: Vec<[f64; 3]> = Vec::new();
                    let mut vmap: BTreeMap<[i64; 3], usize> = BTreeMap::new();
                    let mut faces: Vec<[usize; 3]> = Vec::with_capacity(tris.len());
                    for tri in tris {
                        let mut idxs = [0usize; 3];
                        for (k, p) in tri.iter().enumerate() {
                            let local = [p[0] - cx, p[1] - cy, p[2] - z0];
                            let key = [
                                (local[0] * 10_000.0).round() as i64,
                                (local[1] * 10_000.0).round() as i64,
                                (local[2] * 10_000.0).round() as i64,
                            ];
                            let idx = *vmap.entry(key).or_insert_with(|| {
                                verts.push(local);
                                verts.len() // 1-based STEP index
                            });
                            idxs[k] = idx;
                        }
                        if idxs[0] != idxs[1] && idxs[1] != idxs[2] && idxs[0] != idxs[2] {
                            faces.push(idxs);
                        }
                    }
                    if !faces.is_empty() {
                        let pts_str = verts.iter().map(|v| format!("({:.4},{:.4},{:.4})", v[0], v[1], v[2])).collect::<Vec<_>>().join(",");
                        let faces_str = faces.iter().map(|f| format!("({},{},{})", f[0], f[1], f[2])).collect::<Vec<_>>().join(",");
                        let ptlist = alloc();
                        lines.push(format!("#{ptlist}=IFCCARTESIANPOINTLIST3D(({pts_str}));"));
                        let tfs = alloc();
                        lines.push(format!("#{tfs}=IFCTRIANGULATEDFACESET(#{ptlist},$,.T.,({faces_str}),$);"));
                        let tess_rep = alloc();
                        lines.push(format!("#{tess_rep}=IFCSHAPEREPRESENTATION(#{geom_ctx},'Body','Tessellation',(#{tfs}));"));
                        reps.push(format!("#{tess_rep}"));
                        emitted_tess_body = true;
                    }
                }
            }
            // For purely yaw-rotated rectilinear SweptSolid elements, emit a rotated local X-axis
            // IFCDIRECTION so external IFC4 viewers orient the extruded box accurately.
            // Tessellated meshes already bake yaw_rad into their vertices and stay aligned to dir_x.
            let ref_dir_id = if !emitted_tess_body
                && let Some(rec) = trf
                && rec.yaw_rad.is_finite()
                && rec.yaw_rad.abs() > 1e-6
            {
                let d_id = alloc();
                lines.push(format!("#{d_id}=IFCDIRECTION(({:.4},{:.4},0.0000));", rec.yaw_rad.cos(), rec.yaw_rad.sin()));
                d_id
            } else {
                dir_x
            };
            let ax = alloc();
            lines.push(format!("#{ax}=IFCAXIS2PLACEMENT3D(#{pt},#{dir_z},#{ref_dir_id});"));
            let lp = alloc();
            lines.push(format!("#{lp}=IFCLOCALPLACEMENT(#{bldg_pl},#{ax});"));
            if !emitted_tess_body {
                let prof = alloc();
                lines.push(format!("#{prof}=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,{dx:.4},{dy:.4});"));
                let solid = alloc();
                lines.push(format!("#{solid}=IFCEXTRUDEDAREASOLID(#{prof},#{world_cs},#{dir_z},{dz:.4});"));
                let rep = alloc();
                lines.push(format!("#{rep}=IFCSHAPEREPRESENTATION(#{geom_ctx},'Body','SweptSolid',(#{solid}));"));
                reps.push(format!("#{rep}"));
            }
            let pds = alloc();
            lines.push(format!("#{pds}=IFCPRODUCTDEFINITIONSHAPE($,$,({}));", reps.join(",")));
            (lp, pds)
        };
        let emit_bbox_shape =
            |min_m: [f64; 3], max_m: [f64; 3], lines: &mut Vec<String>, alloc: &mut dyn FnMut() -> usize| -> (usize, usize) {
                emit_shape_with_trf(min_m, max_m, None, lines, alloc)
            };

        // Emit standard placed physical/spatial elements (skipping datum, documentation & non-physical categories)
        for el in &self.elements {
            if !el.placed
                || matches!(
                    el.category,
                    CategoryId::Level
                        | CategoryId::Grid
                        | CategoryId::Phase
                        | CategoryId::View
                        | CategoryId::Sheet
                        | CategoryId::Viewport
                        | CategoryId::Material
                        | CategoryId::Schedule
                        | CategoryId::SketchLines
                )
            {
                continue;
            }
            let min_m = [el.bbox.min[0] * METERS_PER_FOOT, el.bbox.min[1] * METERS_PER_FOOT, el.bbox.min[2] * METERS_PER_FOOT];
            let max_m = [el.bbox.max[0] * METERS_PER_FOOT, el.bbox.max[1] * METERS_PER_FOOT, el.bbox.max[2] * METERS_PER_FOOT];
            let (lp, pds) = emit_shape_with_trf(min_m, max_m, trf_by_id.get(&el.id).copied(), &mut lines, &mut alloc);
            let guid = deterministic_ifc_guid(doc_guid, "ELEM", el.id);
            let tag = format!("RVT-{}", el.id);
            let step_id = alloc();
            let line = match el.category {
                CategoryId::Wall => format!("#{step_id}=IFCWALL('{guid}',$,'Wall {}',$,$,#{lp},#{pds},'{tag}',.STANDARD.);", el.id),
                CategoryId::Floor => format!("#{step_id}=IFCSLAB('{guid}',$,'Floor {}',$,$,#{lp},#{pds},'{tag}',.FLOOR.);", el.id),
                CategoryId::Ceiling => {
                    format!("#{step_id}=IFCCOVERING('{guid}',$,'Ceiling {}',$,$,#{lp},#{pds},'{tag}',.CEILING.);", el.id)
                }
                CategoryId::Roof => {
                    let ptype = match self.roof_predefined_types.get(&el.id).map(String::as_str) {
                        Some("FLAT_ROOF") => ".FLAT_ROOF.",
                        Some("GABLE_ROOF") => ".GABLE_ROOF.",
                        Some("HIP_ROOF") => ".HIP_ROOF.",
                        _ => ".NOTDEFINED.",
                    };
                    format!("#{step_id}=IFCROOF('{guid}',$,'Roof {}',$,$,#{lp},#{pds},'{tag}',{ptype});", el.id)
                }
                CategoryId::Door => format!(
                    "#{step_id}=IFCDOOR('{guid}',$,'Door {}',$,$,#{lp},#{pds},'{tag}',{:.4},{:.4},.DOOR.,$,$);",
                    el.id,
                    (max_m[2] - min_m[2]).max(0.01),
                    (max_m[0] - min_m[0]).max(max_m[1] - min_m[1]).max(0.01)
                ),
                CategoryId::Window => format!(
                    "#{step_id}=IFCWINDOW('{guid}',$,'Window {}',$,$,#{lp},#{pds},'{tag}',{:.4},{:.4},.WINDOW.,$,$);",
                    el.id,
                    (max_m[2] - min_m[2]).max(0.01),
                    (max_m[0] - min_m[0]).max(max_m[1] - min_m[1]).max(0.01)
                ),
                CategoryId::Column | CategoryId::StructuralColumn => {
                    format!("#{step_id}=IFCCOLUMN('{guid}',$,'Column {}',$,$,#{lp},#{pds},'{tag}',.COLUMN.);", el.id)
                }
                CategoryId::Beam => format!("#{step_id}=IFCBEAM('{guid}',$,'Beam {}',$,$,#{lp},#{pds},'{tag}',.BEAM.);", el.id),
                CategoryId::StructuralFoundation => {
                    format!("#{step_id}=IFCFOOTING('{guid}',$,'Footing {}',$,$,#{lp},#{pds},'{tag}',.PAD_FOOTING.);", el.id)
                }
                CategoryId::Stair => format!("#{step_id}=IFCSTAIR('{guid}',$,'Stair {}',$,$,#{lp},#{pds},'{tag}',.NOTDEFINED.);", el.id),
                CategoryId::StairRun => {
                    format!("#{step_id}=IFCSTAIRFLIGHT('{guid}',$,'StairRun {}',$,$,#{lp},#{pds},'{tag}',$,$,$,$,.STRAIGHT.);", el.id)
                }
                CategoryId::StairLanding => {
                    format!("#{step_id}=IFCSLAB('{guid}',$,'StairLanding {}',$,$,#{lp},#{pds},'{tag}',.LANDING.);", el.id)
                }
                CategoryId::Railing => {
                    format!("#{step_id}=IFCRAILING('{guid}',$,'Railing {}',$,$,#{lp},#{pds},'{tag}',.GUARDRAIL.);", el.id)
                }
                CategoryId::Room => format!("#{step_id}=IFCSPACE('{guid}',$,'Room {}',$,$,#{lp},#{pds},$,.ELEMENT.,.INTERNAL.,$);", el.id),
                CategoryId::Duct => {
                    format!("#{step_id}=IFCDUCTSEGMENT('{guid}',$,'Duct {}',$,$,#{lp},#{pds},'{tag}',.RIGIDSEGMENT.);", el.id)
                }
                CategoryId::Pipe => {
                    format!("#{step_id}=IFCPIPESEGMENT('{guid}',$,'Pipe {}',$,$,#{lp},#{pds},'{tag}',.RIGIDSEGMENT.);", el.id)
                }
                CategoryId::CableTray => format!(
                    "#{step_id}=IFCCABLECARRIERSEGMENT('{guid}',$,'CableTray {}',$,$,#{lp},#{pds},'{tag}',.CABLETRAYSEGMENT.);",
                    el.id
                ),
                CategoryId::CurtainWallMullion => {
                    format!("#{step_id}=IFCMEMBER('{guid}',$,'CurtainWallMullion {}',$,$,#{lp},#{pds},'{tag}',.MULLION.);", el.id)
                }
                CategoryId::CurtainPanel => {
                    format!("#{step_id}=IFCPLATE('{guid}',$,'CurtainPanel {}',$,$,#{lp},#{pds},'{tag}',.CURTAIN_PANEL.);", el.id)
                }
                CategoryId::DuctFitting => {
                    format!("#{step_id}=IFCDUCTFITTING('{guid}',$,'DuctFitting {}',$,$,#{lp},#{pds},'{tag}',.BEND.);", el.id)
                }
                CategoryId::PipeFitting => {
                    format!("#{step_id}=IFCPIPEFITTING('{guid}',$,'PipeFitting {}',$,$,#{lp},#{pds},'{tag}',.BEND.);", el.id)
                }
                CategoryId::CableTrayFitting => {
                    format!("#{step_id}=IFCCABLECARRIERFITTING('{guid}',$,'CableTrayFitting {}',$,$,#{lp},#{pds},'{tag}',.BEND.);", el.id)
                }
                CategoryId::AirTerminal => {
                    format!("#{step_id}=IFCAIRTERMINAL('{guid}',$,'AirTerminal {}',$,$,#{lp},#{pds},'{tag}',.DIFFUSER.);", el.id)
                }
                CategoryId::PlumbingFixture => {
                    format!("#{step_id}=IFCSANITARYTERMINAL('{guid}',$,'PlumbingFixture {}',$,$,#{lp},#{pds},'{tag}',.SINK.);", el.id)
                }
                CategoryId::LightingFixture => {
                    format!("#{step_id}=IFCLIGHTFIXTURE('{guid}',$,'LightingFixture {}',$,$,#{lp},#{pds},'{tag}',.POINTSOURCE.);", el.id)
                }
                CategoryId::Sprinkler => {
                    format!("#{step_id}=IFCFIRESUPPRESSIONTERMINAL('{guid}',$,'Sprinkler {}',$,$,#{lp},#{pds},'{tag}',.SPRINKLER.);", el.id)
                }
                CategoryId::Furniture => {
                    format!("#{step_id}=IFCFURNITURE('{guid}',$,'Furniture {}',$,$,#{lp},#{pds},'{tag}',.TABLE.);", el.id)
                }
                CategoryId::Casework => {
                    format!("#{step_id}=IFCFURNITURE('{guid}',$,'Casework {}',$,$,#{lp},#{pds},'{tag}',.SHELF.);", el.id)
                }
                CategoryId::MechanicalEquipment => {
                    format!(
                        "#{step_id}=IFCUNITARYEQUIPMENT('{guid}',$,'MechanicalEquipment {}',$,$,#{lp},#{pds},'{tag}',.AIRHANDLER.);",
                        el.id
                    )
                }
                CategoryId::ElectricalEquipment => format!(
                    "#{step_id}=IFCELECTRICDISTRIBUTIONBOARD('{guid}',$,'ElectricalEquipment {}',$,$,#{lp},#{pds},'{tag}',.DISTRIBUTIONBOARD.);",
                    el.id
                ),
                CategoryId::Rebar => {
                    format!("#{step_id}=IFCREINFORCINGBAR('{guid}',$,'Rebar {}',$,$,#{lp},#{pds},'{tag}',$,$,$,$,.MAIN.,$);", el.id)
                }
                CategoryId::StructuralConnection => format!(
                    "#{step_id}=IFCMECHANICALFASTENER('{guid}',$,'StructuralConnection {}',$,$,#{lp},#{pds},'{tag}',$,$,.BOLT.);",
                    el.id
                ),
                CategoryId::Topography | CategoryId::BuildingPad => {
                    format!("#{step_id}=IFCGEOGRAPHICELEMENT('{guid}',$,'SiteElement {}',$,$,#{lp},#{pds},'{tag}',.TERRAIN.);", el.id)
                }
                CategoryId::Assembly => format!(
                    "#{step_id}=IFCELEMENTASSEMBLY('{guid}',$,'Assembly {}',$,$,#{lp},#{pds},'{tag}',.FACTORY.,.NOTDEFINED.);",
                    el.id
                ),
                CategoryId::FabricationDuctwork => format!(
                    "#{step_id}=IFCDUCTSEGMENT('{guid}',$,'FabricationDuctwork {}',$,$,#{lp},#{pds},'{tag}',.RIGIDSEGMENT.);",
                    el.id
                ),
                CategoryId::FabricationPipework => format!(
                    "#{step_id}=IFCPIPESEGMENT('{guid}',$,'FabricationPipework {}',$,$,#{lp},#{pds},'{tag}',.RIGIDSEGMENT.);",
                    el.id
                ),
                CategoryId::StairSupport => {
                    format!("#{step_id}=IFCMEMBER('{guid}',$,'StairSupport {}',$,$,#{lp},#{pds},'{tag}',.STRINGER.);", el.id)
                }
                _ => format!("#{step_id}=IFCBUILDINGELEMENTPROXY('{guid}',$,'Element {}',$,$,#{lp},#{pds},'{tag}',.NOTDEFINED.);", el.id),
            };
            lines.push(line);
            let container = el
                .refs
                .iter()
                .find_map(|r| u32::try_from(*r).ok().and_then(|id| level_to_storey.get(&id).copied()))
                .unwrap_or(default_container);
            // IFC4 WR31: IfcSpace is an IfcSpatialStructureElement and must be aggregated via
            // IFCRELAGGREGATES rather than placed in IFCRELCONTAINEDINSPATIALSTRUCTURE.
            if el.category == CategoryId::Room {
                storey_spaces.entry(container).or_default().push(step_id);
            } else {
                container_members.entry(container).or_default().push(step_id);
            }
            elem_id_to_step.insert(el.id, step_id);
            element_count += 1;
        }

        // Emit EnergySpaces as IFCSPACE + HVAC Zones as IFCZONE
        let mut space_step_map: BTreeMap<u32, usize> = BTreeMap::new();
        for sp in &self.energy_spaces {
            let (lp, pds) = emit_bbox_shape(sp.bbox_min_m, sp.bbox_max_m, &mut lines, &mut alloc);
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCSPACE('{}',$,'{}','{}',$,#{lp},#{pds},$,.ELEMENT.,.INTERNAL.,$);",
                deterministic_ifc_guid(doc_guid, "SPACE", sp.id),
                escape_step_str(&sp.number),
                escape_step_str(&sp.name)
            ));
            let container = level_to_storey.get(&sp.level_id).copied().unwrap_or(default_container);
            storey_spaces.entry(container).or_default().push(sid);
            space_step_map.insert(sp.id, sid);
            elem_id_to_step.insert(sp.id, sid);
            element_count += 1;
        }
        for z in &self.hvac_zones {
            let zid = alloc();
            lines.push(format!(
                "#{zid}=IFCZONE('{}',$,'{}',$,'{}',$);",
                deterministic_ifc_guid(doc_guid, "ZONE", z.id),
                escape_step_str(&z.name),
                escape_step_str(z.service_kind.label())
            ));
            let sp_refs: Vec<String> = z.space_ids.iter().filter_map(|id| space_step_map.get(id).map(|s| format!("#{s}"))).collect();
            if !sp_refs.is_empty() {
                let rel = alloc();
                lines.push(format!(
                    "#{rel}=IFCRELASSIGNSTOGROUP('{}',$,'ZoneSpaces',$,({}),$,#{zid});",
                    deterministic_ifc_guid(doc_guid, "REL_Z", z.id),
                    sp_refs.join(",")
                ));
            }
        }

        // Emit Rebar, Assemblies & Structural Connections
        let bar_type_diam: BTreeMap<u32, f64> = self.rebar_bar_types.iter().map(|b| (b.id, b.bar_diameter_mm)).collect();
        for rb in &self.rebars {
            let diam = bar_type_diam.get(&rb.bar_type_id).copied().unwrap_or(16.0);
            let bb = rb.bounds_ft(diam)?;
            let (lp, pds) = emit_bbox_shape(
                [bb.min[0] * METERS_PER_FOOT, bb.min[1] * METERS_PER_FOOT, bb.min[2] * METERS_PER_FOOT],
                [bb.max[0] * METERS_PER_FOOT, bb.max[1] * METERS_PER_FOOT, bb.max[2] * METERS_PER_FOOT],
                &mut lines,
                &mut alloc,
            );
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCREINFORCINGBAR('{}',$,'Rebar {}',$,$,#{lp},#{pds},'RVT-{}',$,{:.4},$,$,.MAIN.,$);",
                deterministic_ifc_guid(doc_guid, "REBAR", rb.id),
                rb.id,
                rb.id,
                diam / 1000.0
            ));
            container_members.entry(default_container).or_default().push(sid);
            elem_id_to_step.insert(rb.id, sid);
            element_count += 1;
        }
        for asm in &self.assemblies {
            let bb = asm.bounds_ft()?;
            let (lp, pds) = emit_bbox_shape(
                [bb.min[0] * METERS_PER_FOOT, bb.min[1] * METERS_PER_FOOT, bb.min[2] * METERS_PER_FOOT],
                [bb.max[0] * METERS_PER_FOOT, bb.max[1] * METERS_PER_FOOT, bb.max[2] * METERS_PER_FOOT],
                &mut lines,
                &mut alloc,
            );
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCELEMENTASSEMBLY('{}',$,'{}',$,$,#{lp},#{pds},'{}',.FACTORY.,.NOTDEFINED.);",
                deterministic_ifc_guid(doc_guid, "ASM", asm.id),
                escape_step_str(&asm.name),
                escape_step_str(&asm.assembly_code)
            ));
            container_members.entry(default_container).or_default().push(sid);
            elem_id_to_step.insert(asm.id, sid);
            element_count += 1;
        }
        for sc in &self.structural_connections {
            let bb = sc.bounds_ft()?;
            let (lp, pds) = emit_bbox_shape(
                [bb.min[0] * METERS_PER_FOOT, bb.min[1] * METERS_PER_FOOT, bb.min[2] * METERS_PER_FOOT],
                [bb.max[0] * METERS_PER_FOOT, bb.max[1] * METERS_PER_FOOT, bb.max[2] * METERS_PER_FOOT],
                &mut lines,
                &mut alloc,
            );
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCMECHANICALFASTENER('{}',$,'{}',$,$,#{lp},#{pds},'RVT-{}',{:.4},$,.BOLT.);",
                deterministic_ifc_guid(doc_guid, "CONN", sc.id),
                escape_step_str(&sc.name),
                sc.id,
                sc.bolt_diameter_mm / 1000.0
            ));
            container_members.entry(default_container).or_default().push(sid);
            elem_id_to_step.insert(sc.id, sid);
            element_count += 1;
        }
        let level_elev_map: BTreeMap<u32, f64> = self.levels.iter().map(|l| (l.id, l.elevation_feet * METERS_PER_FOOT)).collect();
        for topo in &self.toposurfaces {
            let bb = topo.bounds_ft()?;
            let (lp, pds) = emit_bbox_shape(
                [bb.min[0] * METERS_PER_FOOT, bb.min[1] * METERS_PER_FOOT, bb.min[2] * METERS_PER_FOOT],
                [bb.max[0] * METERS_PER_FOOT, bb.max[1] * METERS_PER_FOOT, bb.max[2] * METERS_PER_FOOT],
                &mut lines,
                &mut alloc,
            );
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCGEOGRAPHICELEMENT('{}',$,'{}',$,$,#{lp},#{pds},'RVT-{}',.TERRAIN.);",
                deterministic_ifc_guid(doc_guid, "TOPO", topo.id),
                escape_step_str(&topo.name),
                topo.id
            ));
            container_members.entry(site_id).or_default().push(sid);
            elem_id_to_step.insert(topo.id, sid);
            element_count += 1;
        }
        for pad in &self.building_pads {
            let lv_elev_m = level_elev_map.get(&pad.level_id).copied().unwrap_or(0.0);
            let bb = pad.bounds_ft(lv_elev_m)?;
            let (lp, pds) = emit_bbox_shape(
                [bb.min[0] * METERS_PER_FOOT, bb.min[1] * METERS_PER_FOOT, bb.min[2] * METERS_PER_FOOT],
                [bb.max[0] * METERS_PER_FOOT, bb.max[1] * METERS_PER_FOOT, bb.max[2] * METERS_PER_FOOT],
                &mut lines,
                &mut alloc,
            );
            let sid = alloc();
            lines.push(format!(
                "#{sid}=IFCSLAB('{}',$,'{}',$,$,#{lp},#{pds},'RVT-{}',.BASESLAB.);",
                deterministic_ifc_guid(doc_guid, "PAD", pad.id),
                escape_step_str(&pad.name),
                pad.id
            ));
            let pad_container = level_to_storey.get(&pad.level_id).copied().unwrap_or(site_id);
            container_members.entry(pad_container).or_default().push(sid);
            elem_id_to_step.insert(pad.id, sid);
            element_count += 1;
        }

        // Emit IFCRELAGGREGATES for IFCSPACE children per storey/building (IFC4 WR31)
        for (idx, (&container, spaces)) in storey_spaces.iter().enumerate() {
            if spaces.is_empty() {
                continue;
            }
            let rel = alloc();
            let list = spaces.iter().map(|m| format!("#{m}")).collect::<Vec<_>>().join(",");
            lines.push(format!(
                "#{rel}=IFCRELAGGREGATES('{}',$,'StoreyToSpaces',$,#{container},({list}));",
                deterministic_ifc_guid(doc_guid, "REL_SP", u32::try_from(idx + 1).unwrap_or(u32::MAX))
            ));
        }

        // Emit IFCRELCONTAINEDINSPATIALSTRUCTURE per storey/building (physical elements only)
        for (idx, (&container, members)) in container_members.iter().enumerate() {
            if members.is_empty() {
                continue;
            }
            let rel = alloc();
            let list = members.iter().map(|m| format!("#{m}")).collect::<Vec<_>>().join(",");
            lines.push(format!(
                "#{rel}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{}',$,'Containment',$,({list}),#{container});",
                deterministic_ifc_guid(doc_guid, "REL_CONT", u32::try_from(idx + 1).unwrap_or(u32::MAX))
            ));
        }

        // Emit deduplicated IFC4 IFCMATERIAL + IFCRELASSOCIATESMATERIAL for elements with assigned materials
        let mut mat_to_steps: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for rec in &effective_transforms {
            if !rec.material_name.is_empty()
                && let Some(&target_step) = elem_id_to_step.get(&rec.element_id)
            {
                mat_to_steps.entry(rec.material_name.as_str()).or_default().push(target_step);
            }
        }
        for (mat_name, step_ids) in mat_to_steps {
            let mid = alloc();
            lines.push(format!("#{mid}=IFCMATERIAL('{}',$,$);", escape_step_str(mat_name)));
            let refs = step_ids.iter().map(|s| format!("#{s}")).collect::<Vec<_>>().join(",");
            let mut mat_hash: u32 = 2_166_136_261;
            for b in mat_name.as_bytes() {
                mat_hash ^= u32::from(*b);
                mat_hash = mat_hash.wrapping_mul(16_777_619);
            }
            let rel_m = alloc();
            lines.push(format!(
                "#{rel_m}=IFCRELASSOCIATESMATERIAL('{}',$,'MaterialAssociation',$,({refs}),#{mid});",
                deterministic_ifc_guid(doc_guid, "REL_MAT", mat_hash)
            ));
        }

        // Emit IFCPROPERTYSET per element from ParameterEntry
        let mut params_by_elem: BTreeMap<u32, Vec<&crate::ParameterEntry>> = BTreeMap::new();
        for p in &self.parameters {
            params_by_elem.entry(p.element_id).or_default().push(p);
        }
        let mut property_set_count = 0usize;
        // Emit Pset_RevCraftGeometry for elements with non-default transform/shape/material
        // OR categories requiring exact Studio category/bbox round-trip fidelity across IFC4 import
        // (Stair/StairRun/StairLanding/Railing/Room/Column/StructuralColumn).
        for rec in &effective_transforms {
            let Some(&target_step) = elem_id_to_step.get(&rec.element_id) else {
                continue;
            };
            let needs_roundtrip_meta = matches!(
                rec.category,
                CategoryId::Stair
                    | CategoryId::StairRun
                    | CategoryId::StairLanding
                    | CategoryId::StairSupport
                    | CategoryId::Railing
                    | CategoryId::Room
                    | CategoryId::Column
                    | CategoryId::StructuralColumn
                    | CategoryId::StructuralFoundation
                    | CategoryId::CurtainPanel
                    | CategoryId::CurtainWallMullion
                    | CategoryId::Duct
                    | CategoryId::Pipe
                    | CategoryId::CableTray
                    | CategoryId::DuctFitting
                    | CategoryId::PipeFitting
                    | CategoryId::CableTrayFitting
                    | CategoryId::AirTerminal
                    | CategoryId::PlumbingFixture
                    | CategoryId::LightingFixture
                    | CategoryId::Sprinkler
                    | CategoryId::MechanicalEquipment
                    | CategoryId::ElectricalEquipment
                    | CategoryId::Furniture
                    | CategoryId::Casework
                    | CategoryId::Rebar
                    | CategoryId::StructuralConnection
                    | CategoryId::Assembly
                    | CategoryId::Topography
                    | CategoryId::BuildingPad
                    | CategoryId::FabricationDuctwork
                    | CategoryId::FabricationPipework
            );
            if !needs_roundtrip_meta
                && rec.yaw_rad.abs() <= 1e-6
                && rec.slope_deg.abs() <= 1e-6
                && rec.arc_sagitta_m.abs() <= 1e-6
                && rec.cantilever_m.abs() <= 1e-6
                && rec.material_name.is_empty()
            {
                continue;
            }
            let mut g_props = Vec::new();
            let p_id = alloc();
            lines.push(format!("#{p_id}=IFCPROPERTYSINGLEVALUE('RevCraftElementId',$,IFCINTEGER({}),$);", rec.element_id));
            g_props.push(format!("#{p_id}"));
            let p_cat = alloc();
            lines.push(format!(
                "#{p_cat}=IFCPROPERTYSINGLEVALUE('RevCraftCategory',$,IFCTEXT('{}'),$);",
                escape_step_str(&format!("{:?}", rec.category))
            ));
            g_props.push(format!("#{p_cat}"));
            let p_yaw = alloc();
            lines.push(format!("#{p_yaw}=IFCPROPERTYSINGLEVALUE('YawRad',$,IFCREAL({:.6}),$);", rec.yaw_rad));
            g_props.push(format!("#{p_yaw}"));
            let p_slope = alloc();
            lines.push(format!("#{p_slope}=IFCPROPERTYSINGLEVALUE('SlopeDeg',$,IFCREAL({:.6}),$);", rec.slope_deg));
            g_props.push(format!("#{p_slope}"));
            let p_arc = alloc();
            lines.push(format!("#{p_arc}=IFCPROPERTYSINGLEVALUE('ArcSagittaM',$,IFCREAL({:.6}),$);", rec.arc_sagitta_m));
            g_props.push(format!("#{p_arc}"));
            let p_cant = alloc();
            lines.push(format!("#{p_cant}=IFCPROPERTYSINGLEVALUE('CantileverM',$,IFCREAL({:.6}),$);", rec.cantilever_m));
            g_props.push(format!("#{p_cant}"));
            if !rec.material_name.is_empty() {
                let p_mat = alloc();
                lines.push(format!(
                    "#{p_mat}=IFCPROPERTYSINGLEVALUE('MaterialName',$,IFCTEXT('{}'),$);",
                    escape_step_str(&rec.material_name)
                ));
                g_props.push(format!("#{p_mat}"));
            }
            let p_bmin = alloc();
            lines.push(format!(
                "#{p_bmin}=IFCPROPERTYSINGLEVALUE('BboxMinM',$,IFCTEXT('{:.4},{:.4},{:.4}'),$);",
                rec.bbox_min_m[0], rec.bbox_min_m[1], rec.bbox_min_m[2]
            ));
            g_props.push(format!("#{p_bmin}"));
            let p_bmax = alloc();
            lines.push(format!(
                "#{p_bmax}=IFCPROPERTYSINGLEVALUE('BboxMaxM',$,IFCTEXT('{:.4},{:.4},{:.4}'),$);",
                rec.bbox_max_m[0], rec.bbox_max_m[1], rec.bbox_max_m[2]
            ));
            g_props.push(format!("#{p_bmax}"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftGeometry',$,({}));",
                deterministic_ifc_guid(doc_guid, "PSET_GEOM", rec.element_id),
                g_props.join(",")
            ));
            let rel = alloc();
            lines.push(format!(
                "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{target_step}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_GEOM", rec.element_id)
            ));
            property_set_count += 1;
        }
        for (eid, plist) in params_by_elem {
            let Some(&target_step) = elem_id_to_step.get(&eid) else {
                continue;
            };
            let mut prop_ids = Vec::with_capacity(plist.len());
            for p in plist {
                let pid = alloc();
                let nominal = match &p.value {
                    ParameterValue::Text(s) => format!("IFCTEXT('{}')", escape_step_str(s)),
                    ParameterValue::Integer(i) => format!("IFCINTEGER({i})"),
                    ParameterValue::Number(n) => format!("IFCREAL({:.6})", if n.is_finite() { *n } else { 0.0 }),
                    ParameterValue::LengthMeters(v) => format!("IFCLENGTHMEASURE({:.6})", if v.is_finite() { *v } else { 0.0 }),
                    ParameterValue::AreaSqMeters(v) => format!("IFCAREAMEASURE({:.6})", if v.is_finite() { *v } else { 0.0 }),
                    ParameterValue::VolumeCuMeters(v) => format!("IFCVOLUMEMEASURE({:.6})", if v.is_finite() { *v } else { 0.0 }),
                    ParameterValue::YesNo(b) => format!("IFCBOOLEAN({})", if *b { ".T." } else { ".F." }),
                    ParameterValue::ElementRef(r) => format!("IFCINTEGER({r})"),
                };
                lines.push(format!("#{pid}=IFCPROPERTYSINGLEVALUE('{}',$,{nominal},$);", escape_step_str(&p.name)));
                prop_ids.push(format!("#{pid}"));
            }
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftParameters',$,({}));",
                deterministic_ifc_guid(doc_guid, "PSET", eid),
                prop_ids.join(",")
            ));
            let rel = alloc();
            lines.push(format!(
                "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{target_step}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET", eid)
            ));
            property_set_count += 1;
        }

        // Emit standardized IFC4 ADD2 TC1 Pset_SpaceThermalRequirements for each EnergySpaceSpec occurrence
        // (SpaceTemperatureMin, SpaceTemperatureMax in Kelvin, and AirConditioning boolean).
        for sp in &self.energy_spaces {
            let Some(&sid) = space_step_map.get(&sp.id) else {
                continue;
            };
            let p_tmin = alloc();
            lines.push(format!(
                "#{p_tmin}=IFCPROPERTYSINGLEVALUE('SpaceTemperatureMin',$,IFCTHERMODYNAMICTEMPERATUREMEASURE({:.2}),$);",
                (sp.heating_setpoint_c + 273.15).max(0.0)
            ));
            let p_tmax = alloc();
            lines.push(format!(
                "#{p_tmax}=IFCPROPERTYSINGLEVALUE('SpaceTemperatureMax',$,IFCTHERMODYNAMICTEMPERATUREMEASURE({:.2}),$);",
                (sp.cooling_setpoint_c + 273.15).max(0.0)
            ));
            let p_ac = alloc();
            let ac_flag = if sp.condition == crate::SpaceConditionKind::Conditioned { ".T." } else { ".F." };
            lines.push(format!("#{p_ac}=IFCPROPERTYSINGLEVALUE('AirConditioning',$,IFCBOOLEAN({ac_flag}),$);"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_SpaceThermalRequirements',$,(#{p_tmin},#{p_tmax},#{p_ac}));",
                deterministic_ifc_guid(doc_guid, "PSET_THERM", sp.id)
            ));
            let rel = alloc();
            lines.push(format!(
                "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{sid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_THERM", sp.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 15 / Studio Phase 23 Fabrication Spools as IFCGROUP + IFCRELASSIGNSTOGROUP
        // (avoids violating IFC4 WR31 single spatial containment on already-contained physical elements)
        // plus Pset_RevCraftFabricationSpool via IFCRELDEFINESBYPROPERTIES.
        for sp in &self.fabrication_spools {
            let gid = alloc();
            lines.push(format!(
                "#{gid}=IFCGROUP('{}',$,'{}','{}','FabricationSpool');",
                deterministic_ifc_guid(doc_guid, "SPOOL", sp.id),
                escape_step_str(&sp.spool_code),
                escape_step_str(&sp.name)
            ));
            let mut seen_mem_ids = std::collections::BTreeSet::new();
            let mem_refs: Vec<String> = sp
                .member_element_ids
                .iter()
                .filter(|id| seen_mem_ids.insert(**id))
                .filter_map(|id| elem_id_to_step.get(id).map(|s| format!("#{s}")))
                .collect();
            if !mem_refs.is_empty() {
                let rel_g = alloc();
                lines.push(format!(
                    "#{rel_g}=IFCRELASSIGNSTOGROUP('{}',$,'FabricationSpoolMembers',$,({}),$,#{gid});",
                    deterministic_ifc_guid(doc_guid, "REL_SP", sp.id),
                    mem_refs.join(",")
                ));
            }
            let p_code = alloc();
            lines.push(format!("#{p_code}=IFCPROPERTYSINGLEVALUE('SpoolCode',$,IFCLABEL('{}'),$);", escape_step_str(&sp.spool_code)));
            let p_disc = alloc();
            lines.push(format!("#{p_disc}=IFCPROPERTYSINGLEVALUE('Discipline',$,IFCLABEL('{:?}'),$);", sp.discipline));
            let p_stat = alloc();
            lines.push(format!("#{p_stat}=IFCPROPERTYSINGLEVALUE('Status',$,IFCLABEL('{:?}'),$);", sp.status));
            let p_grade = alloc();
            lines.push(format!(
                "#{p_grade}=IFCPROPERTYSINGLEVALUE('MaterialGrade',$,IFCLABEL('{}'),$);",
                escape_step_str(&sp.material_grade)
            ));
            let p_sw = alloc();
            lines.push(format!("#{p_sw}=IFCPROPERTYSINGLEVALUE('ShopWeldCount',$,IFCINTEGER({}),$);", sp.shop_weld_count));
            let p_fw = alloc();
            lines.push(format!("#{p_fw}=IFCPROPERTYSINGLEVALUE('FieldWeldCount',$,IFCINTEGER({}),$);", sp.field_weld_count));
            let p_wt = alloc();
            let safe_wt = if sp.unit_weight_kg_per_m.is_finite() { sp.unit_weight_kg_per_m } else { 0.0 };
            lines.push(format!("#{p_wt}=IFCPROPERTYSINGLEVALUE('UnitWeightKgPerM',$,IFCREAL({safe_wt:.4}),$);"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftFabricationSpool',$,(#{p_code},#{p_disc},#{p_stat},#{p_grade},#{p_sw},#{p_fw},#{p_wt}));",
                deterministic_ifc_guid(doc_guid, "PSET_SP", sp.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{gid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_SP", sp.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 15 / Studio Phase 23 Scan-to-BIM Point Clouds as IFCGROUP + Pset_RevCraftPointCloud
        for pc in &self.point_clouds {
            let gid = alloc();
            lines.push(format!(
                "#{gid}=IFCGROUP('{}',$,'{}','{}','PointCloudScan');",
                deterministic_ifc_guid(doc_guid, "PCSCAN", pc.id),
                escape_step_str(&pc.name),
                escape_step_str(&pc.source_path)
            ));
            let p_fmt = alloc();
            lines.push(format!("#{p_fmt}=IFCPROPERTYSINGLEVALUE('Format',$,IFCLABEL('{:?}'),$);", pc.format));
            let p_src = alloc();
            lines.push(format!("#{p_src}=IFCPROPERTYSINGLEVALUE('SourcePath',$,IFCLABEL('{}'),$);", escape_step_str(&pc.source_path)));
            let p_vox = alloc();
            let safe_vox = if pc.voxel_size_m.is_finite() { pc.voxel_size_m } else { 0.0 };
            lines.push(format!("#{p_vox}=IFCPROPERTYSINGLEVALUE('VoxelSizeM',$,IFCREAL({safe_vox:.4}),$);"));
            let p_cnt = alloc();
            lines.push(format!("#{p_cnt}=IFCPROPERTYSINGLEVALUE('SampleCount',$,IFCINTEGER({}),$);", pc.samples.len()));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftPointCloud',$,(#{p_fmt},#{p_src},#{p_vox},#{p_cnt}));",
                deterministic_ifc_guid(doc_guid, "PSET_PC", pc.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{gid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_PC", pc.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 10 / Studio Phase 24 Design Options as IFCGROUP + deduplicated IFCRELASSIGNSTOGROUP
        // (preserving IFC4 WR31 single spatial containment) + Pset_RevCraftDesignOption
        for opt in &self.design_options {
            let set_name = self.design_option_sets.iter().find(|s| s.id == opt.set_id).map_or("DesignOptionSet", |s| s.name.as_str());
            let gid = alloc();
            lines.push(format!(
                "#{gid}=IFCGROUP('{}',$,'{}','{}','DesignOption');",
                deterministic_ifc_guid(doc_guid, "DOPT", opt.id),
                escape_step_str(&opt.name),
                escape_step_str(set_name)
            ));
            let mut seen_opt_ids = std::collections::BTreeSet::new();
            let mem_refs: Vec<String> = self
                .element_design_options
                .iter()
                .filter(|a| a.design_option_id == opt.id && seen_opt_ids.insert(a.element_id))
                .filter_map(|a| elem_id_to_step.get(&a.element_id).map(|s| format!("#{s}")))
                .collect();
            if !mem_refs.is_empty() {
                let rel_g = alloc();
                lines.push(format!(
                    "#{rel_g}=IFCRELASSIGNSTOGROUP('{}',$,'DesignOptionMembers',$,({}),$,#{gid});",
                    deterministic_ifc_guid(doc_guid, "REL_DOPT", opt.id),
                    mem_refs.join(",")
                ));
            }
            let p_set = alloc();
            lines.push(format!("#{p_set}=IFCPROPERTYSINGLEVALUE('SetName',$,IFCLABEL('{}'),$);", escape_step_str(set_name)));
            let p_name = alloc();
            lines.push(format!("#{p_name}=IFCPROPERTYSINGLEVALUE('OptionName',$,IFCLABEL('{}'),$);", escape_step_str(&opt.name)));
            let p_prim = alloc();
            lines.push(format!(
                "#{p_prim}=IFCPROPERTYSINGLEVALUE('IsPrimary',$,IFCBOOLEAN({}),$);",
                if opt.is_primary { ".T." } else { ".F." }
            ));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftDesignOption',$,(#{p_set},#{p_name},#{p_prim}));",
                deterministic_ifc_guid(doc_guid, "PSET_DOPT", opt.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{gid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_DOPT", opt.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 11 / Studio Phase 24 Project Revisions as IFCGROUP + Pset_RevCraftRevision
        for rev in &self.revisions {
            let gid = alloc();
            lines.push(format!(
                "#{gid}=IFCGROUP('{}',$,'{}','{}','ProjectRevision');",
                deterministic_ifc_guid(doc_guid, "REV", rev.id),
                escape_step_str(&rev.revision_number),
                escape_step_str(&rev.description)
            ));
            let p_seq = alloc();
            lines.push(format!("#{p_seq}=IFCPROPERTYSINGLEVALUE('SequenceNumber',$,IFCINTEGER({}),$);", rev.sequence_number));
            let p_num = alloc();
            lines.push(format!(
                "#{p_num}=IFCPROPERTYSINGLEVALUE('RevisionNumber',$,IFCLABEL('{}'),$);",
                escape_step_str(&rev.revision_number)
            ));
            let p_date = alloc();
            lines.push(format!("#{p_date}=IFCPROPERTYSINGLEVALUE('RevisionDate',$,IFCLABEL('{}'),$);", escape_step_str(&rev.date)));
            let p_desc = alloc();
            lines.push(format!("#{p_desc}=IFCPROPERTYSINGLEVALUE('Description',$,IFCLABEL('{}'),$);", escape_step_str(&rev.description)));
            let p_iss = alloc();
            lines.push(format!("#{p_iss}=IFCPROPERTYSINGLEVALUE('Issued',$,IFCBOOLEAN({}),$);", if rev.issued { ".T." } else { ".F." }));
            let p_nt = alloc();
            lines.push(format!(
                "#{p_nt}=IFCPROPERTYSINGLEVALUE('NumberType',$,IFCLABEL('{}'),$);",
                escape_step_str(&format!("{:?}", rev.number_type))
            ));
            let p_to = alloc();
            lines.push(format!("#{p_to}=IFCPROPERTYSINGLEVALUE('IssuedTo',$,IFCLABEL('{}'),$);", escape_step_str(&rev.issued_to)));
            let p_by = alloc();
            lines.push(format!("#{p_by}=IFCPROPERTYSINGLEVALUE('IssuedBy',$,IFCLABEL('{}'),$);", escape_step_str(&rev.issued_by)));
            let cloud_cnt = self.revision_clouds.iter().filter(|c| c.revision_id == rev.id).count();
            let p_cc = alloc();
            lines.push(format!("#{p_cc}=IFCPROPERTYSINGLEVALUE('CloudCount',$,IFCINTEGER({cloud_cnt}),$);"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftRevision',$,(#{p_seq},#{p_num},#{p_date},#{p_desc},#{p_iss},#{p_nt},#{p_to},#{p_by},#{p_cc}));",
                deterministic_ifc_guid(doc_guid, "PSET_REV", rev.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{gid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_REV", rev.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 13 / Studio Phase 25 Area Plans as IFCGROUP + Pset_RevCraftArea (WR31-safe)
        for area in &self.areas {
            let scheme_name = self.area_schemes.iter().find(|s| s.id == area.scheme_id).map_or("AreaScheme", |s| s.name.as_str());
            let gid = alloc();
            lines.push(format!(
                "#{gid}=IFCGROUP('{}',$,'{}','{}','AreaPlan');",
                deterministic_ifc_guid(doc_guid, "AREA", area.id),
                escape_step_str(&area.name),
                escape_step_str(scheme_name)
            ));
            let net_area = area.net_area_m2();
            let safe_area = if net_area.is_finite() { net_area } else { 0.0 };
            let lf = area.custom_load_factor_m2_per_person.unwrap_or_else(|| area.occupancy.default_load_factor_m2_per_person());
            let occ_load = if lf > 0.0 && safe_area.is_finite() { (safe_area / lf).ceil().max(1.0) as u32 } else { 1 };
            let min_exits: u32 = match occ_load {
                0..=49 => 1,
                50..=500 => 2,
                501..=1000 => 3,
                _ => 4,
            };
            let p_sch = alloc();
            lines.push(format!("#{p_sch}=IFCPROPERTYSINGLEVALUE('SchemeName',$,IFCLABEL('{}'),$);", escape_step_str(scheme_name)));
            let p_num = alloc();
            lines.push(format!("#{p_num}=IFCPROPERTYSINGLEVALUE('AreaNumber',$,IFCLABEL('{}'),$);", escape_step_str(&area.number)));
            let p_occ = alloc();
            lines.push(format!(
                "#{p_occ}=IFCPROPERTYSINGLEVALUE('OccupancyGroup',$,IFCLABEL('{}'),$);",
                escape_step_str(area.occupancy.label())
            ));
            let p_area = alloc();
            lines.push(format!("#{p_area}=IFCPROPERTYSINGLEVALUE('NetAreaM2',$,IFCREAL({safe_area:.3}),$);"));
            let p_ol = alloc();
            lines.push(format!("#{p_ol}=IFCPROPERTYSINGLEVALUE('OccupantLoad',$,IFCINTEGER({occ_load}),$);"));
            let p_ex = alloc();
            lines.push(format!("#{p_ex}=IFCPROPERTYSINGLEVALUE('MinExitsRequired',$,IFCINTEGER({min_exits}),$);"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftArea',$,(#{p_sch},#{p_num},#{p_occ},#{p_area},#{p_ol},#{p_ex}));",
                deterministic_ifc_guid(doc_guid, "PSET_AREA", area.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{gid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_AREA", area.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 13 / Studio Phase 25 Pset_RevCraftAssembly attached to IFCELEMENTASSEMBLY
        for asm in &self.assemblies {
            let Some(&sid) = elem_id_to_step.get(&asm.id) else {
                continue;
            };
            let p_code = alloc();
            lines
                .push(format!("#{p_code}=IFCPROPERTYSINGLEVALUE('AssemblyCode',$,IFCLABEL('{}'),$);", escape_step_str(&asm.assembly_code)));
            let p_cnt = alloc();
            lines.push(format!("#{p_cnt}=IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCINTEGER({}),$);", asm.member_ids.len()));
            let p_mass = alloc();
            let safe_mass = if asm.estimated_mass_kg.is_finite() { asm.estimated_mass_kg } else { 0.0 };
            lines.push(format!("#{p_mass}=IFCPROPERTYSINGLEVALUE('EstimatedMassKg',$,IFCREAL({safe_mass:.3}),$);"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftAssembly',$,(#{p_code},#{p_cnt},#{p_mass}));",
                deterministic_ifc_guid(doc_guid, "PSET_ASM", asm.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{sid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_ASM", asm.id)
            ));
            property_set_count += 1;
        }

        // Emit Phase 13 / Studio Phase 28 Reusable Model Groups as IFCGROUP + IFCRELASSIGNSTOGROUP + Pset_RevCraftModelGroup
        for gt in &self.model_group_types {
            let gid = alloc();
            let inst_count = self.model_group_instances.iter().filter(|gi| gi.group_type_id == gt.id).count();
            lines.push(format!(
                "#{gid}=IFCGROUP('{}',$,'{}','Reusable Model Group','ModelGroup');",
                deterministic_ifc_guid(doc_guid, "MODEL_GROUP", gt.id),
                escape_step_str(&gt.name)
            ));
            let mut seen_handles = BTreeSet::new();
            let mut member_handles = Vec::new();
            for mid in &gt.member_ids {
                if let Some(&h) = elem_id_to_step.get(mid)
                    && seen_handles.insert(h)
                {
                    member_handles.push(format!("#{h}"));
                }
            }
            if !member_handles.is_empty() {
                let rel_g = alloc();
                lines.push(format!(
                    "#{rel_g}=IFCRELASSIGNSTOGROUP('{}',$,'ModelGroupMembers',$,({}),$,#{gid});",
                    deterministic_ifc_guid(doc_guid, "REL_MODEL_GROUP", gt.id),
                    member_handles.join(",")
                ));
            }
            let p_name = alloc();
            lines.push(format!("#{p_name}=IFCPROPERTYSINGLEVALUE('GroupName',$,IFCLABEL('{}'),$);", escape_step_str(&gt.name)));
            let p_mc = alloc();
            lines.push(format!("#{p_mc}=IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCINTEGER({}),$);", gt.member_ids.len()));
            let p_ic = alloc();
            lines.push(format!("#{p_ic}=IFCPROPERTYSINGLEVALUE('InstanceCount',$,IFCINTEGER({inst_count}),$);"));
            let pset = alloc();
            lines.push(format!(
                "#{pset}=IFCPROPERTYSET('{}',$,'Pset_RevCraftModelGroup',$,(#{p_name},#{p_mc},#{p_ic}));",
                deterministic_ifc_guid(doc_guid, "PSET_MGRP", gt.id)
            ));
            let rel_p = alloc();
            lines.push(format!(
                "#{rel_p}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{gid}),#{pset});",
                deterministic_ifc_guid(doc_guid, "REL_PSET_MGRP", gt.id)
            ));
            property_set_count += 1;
        }

        // Emit native IFC4 ADD2 TC1 Qto_*BaseQuantities (IFCELEMENTQUANTITY + IFCQUANTITY*)
        // per ifc-syntax-quantities (unit `$` inheriting IFCUNITASSIGNMENT, WR22 >= 0.0,
        // unique quantity names, attached strictly to element occurrences via IFCRELDEFINESBYPROPERTIES).
        for el in &self.elements {
            if !el.placed {
                continue;
            }
            let Some(&step_id) = elem_id_to_step.get(&el.id) else {
                continue;
            };
            let dx = ((el.bbox.max[0] - el.bbox.min[0]).abs() * METERS_PER_FOOT).max(0.0);
            let dy = ((el.bbox.max[1] - el.bbox.min[1]).abs() * METERS_PER_FOOT).max(0.0);
            let dz = ((el.bbox.max[2] - el.bbox.min[2]).abs() * METERS_PER_FOOT).max(0.0);
            match el.category {
                CategoryId::Wall => {
                    let length = dx.max(dy);
                    let width = dx.min(dy);
                    let height = dz;
                    let gross_side_area = length * height;
                    let gross_vol = length * width * height;
                    let q_len = alloc();
                    lines.push(format!("#{q_len}=IFCQUANTITYLENGTH('Length',$,$,{length:.4},$);"));
                    let q_h = alloc();
                    lines.push(format!("#{q_h}=IFCQUANTITYLENGTH('Height',$,$,{height:.4},$);"));
                    let q_w = alloc();
                    lines.push(format!("#{q_w}=IFCQUANTITYLENGTH('Width',$,$,{width:.4},$);"));
                    let q_area = alloc();
                    lines.push(format!("#{q_area}=IFCQUANTITYAREA('GrossSideArea',$,$,{gross_side_area:.4},$);"));
                    let q_vol = alloc();
                    lines.push(format!("#{q_vol}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol:.4},$);"));
                    let qto = alloc();
                    lines.push(format!(
                        "#{qto}=IFCELEMENTQUANTITY('{}',$,'Qto_WallBaseQuantities',$,'RevCraft Studio',(#{q_len},#{q_h},#{q_w},#{q_area},#{q_vol}));",
                        deterministic_ifc_guid(doc_guid, "QTO_WALL", el.id)
                    ));
                    let rel = alloc();
                    lines.push(format!(
                        "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{step_id}),#{qto});",
                        deterministic_ifc_guid(doc_guid, "REL_QTO", el.id)
                    ));
                }
                CategoryId::Floor => {
                    let gross_area = dx * dy;
                    let gross_vol = gross_area * dz;
                    let q_d = alloc();
                    lines.push(format!("#{q_d}=IFCQUANTITYLENGTH('Depth',$,$,{dz:.4},$);"));
                    let q_area = alloc();
                    lines.push(format!("#{q_area}=IFCQUANTITYAREA('GrossArea',$,$,{gross_area:.4},$);"));
                    let q_vol = alloc();
                    lines.push(format!("#{q_vol}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol:.4},$);"));
                    let qto = alloc();
                    lines.push(format!(
                        "#{qto}=IFCELEMENTQUANTITY('{}',$,'Qto_SlabBaseQuantities',$,'RevCraft Studio',(#{q_d},#{q_area},#{q_vol}));",
                        deterministic_ifc_guid(doc_guid, "QTO_SLAB", el.id)
                    ));
                    let rel = alloc();
                    lines.push(format!(
                        "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{step_id}),#{qto});",
                        deterministic_ifc_guid(doc_guid, "REL_QTO", el.id)
                    ));
                }
                CategoryId::Column | CategoryId::StructuralColumn => {
                    let xs_area = dx * dy;
                    let gross_vol = xs_area * dz;
                    let q_len = alloc();
                    lines.push(format!("#{q_len}=IFCQUANTITYLENGTH('Length',$,$,{dz:.4},$);"));
                    let q_area = alloc();
                    lines.push(format!("#{q_area}=IFCQUANTITYAREA('CrossSectionArea',$,$,{xs_area:.4},$);"));
                    let q_vol = alloc();
                    lines.push(format!("#{q_vol}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol:.4},$);"));
                    let qto = alloc();
                    lines.push(format!(
                        "#{qto}=IFCELEMENTQUANTITY('{}',$,'Qto_ColumnBaseQuantities',$,'RevCraft Studio',(#{q_len},#{q_area},#{q_vol}));",
                        deterministic_ifc_guid(doc_guid, "QTO_COL", el.id)
                    ));
                    let rel = alloc();
                    lines.push(format!(
                        "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{step_id}),#{qto});",
                        deterministic_ifc_guid(doc_guid, "REL_QTO", el.id)
                    ));
                }
                CategoryId::Beam => {
                    let length = dx.max(dy);
                    let width = dx.min(dy);
                    let xs_area = width * dz;
                    let gross_vol = xs_area * length;
                    let q_len = alloc();
                    lines.push(format!("#{q_len}=IFCQUANTITYLENGTH('Length',$,$,{length:.4},$);"));
                    let q_area = alloc();
                    lines.push(format!("#{q_area}=IFCQUANTITYAREA('CrossSectionArea',$,$,{xs_area:.4},$);"));
                    let q_vol = alloc();
                    lines.push(format!("#{q_vol}=IFCQUANTITYVOLUME('GrossVolume',$,$,{gross_vol:.4},$);"));
                    let qto = alloc();
                    lines.push(format!(
                        "#{qto}=IFCELEMENTQUANTITY('{}',$,'Qto_BeamBaseQuantities',$,'RevCraft Studio',(#{q_len},#{q_area},#{q_vol}));",
                        deterministic_ifc_guid(doc_guid, "QTO_BEAM", el.id)
                    ));
                    let rel = alloc();
                    lines.push(format!(
                        "#{rel}=IFCRELDEFINESBYPROPERTIES('{}',$,$,$,(#{step_id}),#{qto});",
                        deterministic_ifc_guid(doc_guid, "REL_QTO", el.id)
                    ));
                }
                _ => {}
            }
        }

        // Emit native IFC4 4D Construction Schedule (IFCWORKSCHEDULE, IFCTASK, IFCRELSEQUENCE, IFCRELASSIGNSTOPROCESS)
        if !self.schedule_tasks_4d.is_empty() {
            let ws_step = alloc();
            lines.push(format!(
                "#{ws_step}=IFCWORKSCHEDULE('{}',$,'4D Construction Schedule',$,'4D CPM',$,'2026-01-01T00:00:00',$,$,$,$,'2026-01-01T00:00:00',$,.PLANNED.);",
                deterministic_ifc_guid(doc_guid, "WORKSCHED", 1)
            ));
            let decl_ws = alloc();
            lines.push(format!(
                "#{decl_ws}=IFCRELDECLARES('{}',$,'ProjectToWorkSchedule',$,#{proj_id},(#{ws_step}));",
                deterministic_ifc_guid(doc_guid, "DECL_WS", 1)
            ));
            let mut task_step_ids: BTreeMap<u32, usize> = BTreeMap::new();
            let mut all_task_steps: Vec<String> = Vec::with_capacity(self.schedule_tasks_4d.len());
            for t in &self.schedule_tasks_4d {
                let tt_step = alloc();
                lines.push(format!("#{tt_step}=IFCTASKTIME($,$,$,.WORKTIME.,'P{}D',$,$,$,$,$,$,$,$,$,$,$,$,$,$,$);", t.duration_days));
                let task_step = alloc();
                lines.push(format!(
                    "#{task_step}=IFCTASK('{}',$,'{}',$,$,'{}',$,$,$,.F.,$,#{tt_step},.CONSTRUCTION.);",
                    deterministic_ifc_guid(doc_guid, "TASK4D", t.id),
                    escape_step_str(&t.name),
                    escape_step_str(&t.wbs_code)
                ));
                task_step_ids.insert(t.id, task_step);
                all_task_steps.push(format!("#{task_step}"));
            }
            let ctrl_ws = alloc();
            lines.push(format!(
                "#{ctrl_ws}=IFCRELASSIGNSTOCONTROL('{}',$,'WorkScheduleTasks',$,({}),$,#{ws_step});",
                deterministic_ifc_guid(doc_guid, "CTRL_WS", 1),
                all_task_steps.join(",")
            ));
            let mut seq_idx: u32 = 1;
            for t in &self.schedule_tasks_4d {
                let Some(&succ_step) = task_step_ids.get(&t.id) else {
                    continue;
                };
                for &pred_id in &t.predecessor_task_ids {
                    if let Some(&pred_step) = task_step_ids.get(&pred_id) {
                        let seq_step = alloc();
                        lines.push(format!(
                            "#{seq_step}=IFCRELSEQUENCE('{}',$,'FS',$,#{pred_step},#{succ_step},$,.FINISH_START.,$);",
                            deterministic_ifc_guid(doc_guid, "SEQ4D", seq_idx)
                        ));
                        if let Some(next_seq) = seq_idx.checked_add(1) {
                            seq_idx = next_seq;
                        }
                    }
                }
                let linked_steps: Vec<String> =
                    t.element_ids.iter().filter_map(|eid| elem_id_to_step.get(eid).map(|s| format!("#{s}"))).collect();
                if !linked_steps.is_empty() {
                    let proc_step = alloc();
                    lines.push(format!(
                        "#{proc_step}=IFCRELASSIGNSTOPROCESS('{}',$,'4DElementLink',$,({}),$,#{succ_step},$);",
                        deterministic_ifc_guid(doc_guid, "PROC4D", t.id),
                        linked_steps.join(",")
                    ));
                }
            }
        }

        // Emit native IFC4 5D Cost Schedule (IFCCOSTSCHEDULE, IFCCOSTVALUE, IFCCOSTITEM)
        if !self.cost_rates.is_empty() {
            let cs_step = alloc();
            lines.push(format!(
                "#{cs_step}=IFCCOSTSCHEDULE('{}',$,'5D Cost Schedule',$,'CSI MasterFormat',$,.BUDGET.,$,$,$);",
                deterministic_ifc_guid(doc_guid, "COSTSCHED", 1)
            ));
            let decl_cs = alloc();
            lines.push(format!(
                "#{decl_cs}=IFCRELDECLARES('{}',$,'ProjectToCostSchedule',$,#{proj_id},(#{cs_step}));",
                deterministic_ifc_guid(doc_guid, "DECL_CS", 1)
            ));
            let mut all_cost_steps: Vec<String> = Vec::with_capacity(self.cost_rates.len());
            for cr in &self.cost_rates {
                let cv_step = alloc();
                lines.push(format!(
                    "#{cv_step}=IFCCOSTVALUE('{}','{}',IFCREAL({:.4}),$,$,$,$,$,$,$);",
                    escape_step_str(&cr.classification_code),
                    escape_step_str(&cr.currency),
                    cr.unit_cost
                ));
                let ci_step = alloc();
                lines.push(format!(
                    "#{ci_step}=IFCCOSTITEM('{}',$,'{}',$,$,'{}',$,(#{cv_step}),$);",
                    deterministic_ifc_guid(doc_guid, "COST5D", cr.id),
                    escape_step_str(&cr.description),
                    escape_step_str(&cr.classification_code)
                ));
                all_cost_steps.push(format!("#{ci_step}"));
            }
            let ctrl_cs = alloc();
            lines.push(format!(
                "#{ctrl_cs}=IFCRELASSIGNSTOCONTROL('{}',$,'CostScheduleItems',$,({}),$,#{cs_step});",
                deterministic_ifc_guid(doc_guid, "CTRL_CS", 1),
                all_cost_steps.join(",")
            ));
        }

        lines.push("ENDSEC;".to_string());
        lines.push("END-ISO-10303-21;".to_string());

        Ok(Ifc4ExportResult {
            step_text: lines.join("\n") + "\n",
            entity_count: next_id - 1,
            storey_count: storey_step_ids.len(),
            element_count,
            property_set_count,
        })
    }

    /// Generate a complete 10-sheet COBie 2.4 facility management handover bundle
    /// with formula-injection-safe RFC-4180 CSVs.
    pub fn export_cobie_2_4(&self) -> Cobie24Bundle {
        let proj_name = self.project_atom.as_ref().map(|p| p.title.as_str()).unwrap_or("RevCraftProject");
        let site_name = self.project_coordinates.as_ref().map(|c| c.site_name.as_str()).unwrap_or("Default Site");

        let facility_csv = format!(
            "Name,Category,ProjectName,SiteName,LinearUnits,AreaUnits,VolumeUnits,ExternalSystem,ExternalIdentifier\n{},{},{},{},meters,square meters,cubic meters,RevCraft,{}\n",
            escape_csv_cell(proj_name),
            "Building",
            escape_csv_cell(proj_name),
            escape_csv_cell(site_name),
            escape_csv_cell(&self.info.guid),
        );

        let mut floor_csv = String::from("Name,Category,Elevation_m,ExternalIdentifier\n");
        let mut level_names: BTreeMap<u32, String> = BTreeMap::new();
        for lv in &self.levels {
            level_names.insert(lv.id, lv.name.clone());
            floor_csv.push_str(&format!("{},Floor,{:.4},{}\n", escape_csv_cell(&lv.name), lv.elevation_feet * METERS_PER_FOOT, lv.id));
        }

        let mut space_csv = String::from("Name,Category,FloorName,Description,UsableHeight_m,GrossArea_m2,Volume_m3,ExternalIdentifier\n");
        for rm in &self.room_identities {
            space_csv.push_str(&format!(
                "{},Room,n/a,{},0.000,0.000,0.000,{}\n",
                escape_csv_cell(&rm.number),
                escape_csv_cell(&rm.name),
                rm.element_id
            ));
        }
        for sp in &self.energy_spaces {
            let floor = level_names.get(&sp.level_id).map(String::as_str).unwrap_or("n/a");
            let h = (sp.bbox_max_m[2] - sp.bbox_min_m[2]).max(0.0);
            space_csv.push_str(&format!(
                "{},MEP Space,{},{},{:.3},{:.3},{:.3},{}\n",
                escape_csv_cell(&sp.number),
                escape_csv_cell(floor),
                escape_csv_cell(&sp.name),
                h,
                sp.floor_area_m2,
                sp.volume_m3,
                sp.id
            ));
        }

        let mut zone_csv = String::from("Name,Category,SpaceNames,Description,ExternalIdentifier\n");
        let sp_num: BTreeMap<u32, &str> = self.energy_spaces.iter().map(|s| (s.id, s.number.as_str())).collect();
        for z in &self.hvac_zones {
            let members = z.space_ids.iter().filter_map(|id| sp_num.get(id).copied()).collect::<Vec<_>>().join(";");
            zone_csv.push_str(&format!(
                "{},HVAC Zone,{},{},{}\n",
                escape_csv_cell(&z.name),
                escape_csv_cell(&members),
                escape_csv_cell(z.service_kind.label()),
                z.id
            ));
        }
        for sch in &self.area_schemes {
            zone_csv.push_str(&format!(
                "{},Area Scheme,n/a,{},{}\n",
                escape_csv_cell(&sch.name),
                escape_csv_cell(&sch.description),
                sch.id
            ));
        }

        let mut type_csv = String::from("Name,Category,AssetType,ExternalIdentifier\n");
        for t in &self.types {
            type_csv.push_str(&format!("{},{:?},Fixed,{}\n", escape_csv_cell(&format!("{:?}-{}", t.category, t.id)), t.category, t.id));
        }
        for ct in &self.compound_types {
            type_csv.push_str(&format!("{},CompoundType,Fixed,{}\n", escape_csv_cell(&ct.name), ct.type_id));
        }
        for gt in &self.model_group_types {
            type_csv.push_str(&format!("{},ModelGroup,Fixed,{}\n", escape_csv_cell(&gt.name), gt.id));
        }

        let mut component_csv = String::from("Name,TypeCategory,LevelName,TagNumber,ExternalIdentifier\n");
        let mut coordinate_csv = String::from("Name,Category,CoordinateX_m,CoordinateY_m,CoordinateZ_m,ExternalIdentifier\n");
        if let Some(ref c) = self.project_coordinates {
            coordinate_csv.push_str(&format!(
                "ProjectBasePoint,Coordinate,{:.4},{:.4},{:.4},{}\n",
                c.project_base_point_m[0], c.project_base_point_m[1], c.project_base_point_m[2], c.project_base_point_id
            ));
            coordinate_csv.push_str(&format!(
                "SurveyPoint,Coordinate,{:.4},{:.4},{:.4},{}\n",
                c.survey_point_m[0], c.survey_point_m[1], c.survey_point_m[2], c.survey_point_id
            ));
        }
        for el in &self.elements {
            if !el.placed
                || matches!(
                    el.category,
                    CategoryId::Level
                        | CategoryId::Grid
                        | CategoryId::Phase
                        | CategoryId::View
                        | CategoryId::Sheet
                        | CategoryId::Viewport
                        | CategoryId::Material
                        | CategoryId::Schedule
                        | CategoryId::SketchLines
                )
            {
                continue;
            }
            let floor = el
                .refs
                .iter()
                .find_map(|r| u32::try_from(*r).ok().and_then(|id| level_names.get(&id).map(String::as_str)))
                .unwrap_or("n/a");
            component_csv.push_str(&format!("Elem-{},{:?},{},RVT-{},{}\n", el.id, el.category, escape_csv_cell(floor), el.id, el.id));
            let cx = 0.5 * (el.bbox.min[0] + el.bbox.max[0]) * METERS_PER_FOOT;
            let cy = 0.5 * (el.bbox.min[1] + el.bbox.max[1]) * METERS_PER_FOOT;
            let cz = 0.5 * (el.bbox.min[2] + el.bbox.max[2]) * METERS_PER_FOOT;
            coordinate_csv.push_str(&format!("Elem-{},{:?},{:.4},{:.4},{:.4},{}\n", el.id, el.category, cx, cy, cz, el.id));
        }
        for sc in &self.structural_connections {
            component_csv.push_str(&format!("{},StructuralConnection,n/a,RVT-{},{}\n", escape_csv_cell(&sc.name), sc.id, sc.id));
            coordinate_csv.push_str(&format!(
                "{},StructuralConnection,{:.4},{:.4},{:.4},{}\n",
                escape_csv_cell(&sc.name),
                sc.origin_m[0],
                sc.origin_m[1],
                sc.origin_m[2],
                sc.id
            ));
        }

        let mut system_csv = String::from("Name,Category,ComponentIds,ExternalIdentifier\n");
        for sys in &self.mep_systems {
            let comps = sys.member_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(";");
            let sys_cat = self
                .mep_system_types
                .iter()
                .find(|st| st.id == sys.type_id)
                .map(|st| format!("{:?}", st.classification))
                .unwrap_or_else(|| "MEP".to_string());
            system_csv.push_str(&format!(
                "{},{},{},{}\n",
                escape_csv_cell(&sys.name),
                escape_csv_cell(&sys_cat),
                escape_csv_cell(&comps),
                sys.id
            ));
        }

        let mut assembly_csv = String::from("Name,AssemblyCode,ChildIds,EstimatedMass_kg,ExternalIdentifier\n");
        for asm in &self.assemblies {
            let kids = asm.member_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(";");
            assembly_csv.push_str(&format!(
                "{},{},{},{:.2},{}\n",
                escape_csv_cell(&asm.name),
                escape_csv_cell(&asm.assembly_code),
                escape_csv_cell(&kids),
                asm.estimated_mass_kg,
                asm.id
            ));
        }

        let mut attribute_csv = String::from("Name,ElementId,Value,Unit\n");
        for p in &self.parameters {
            let (val, unit) = match &p.value {
                ParameterValue::Text(s) => (s.clone(), "text"),
                ParameterValue::Integer(i) => (i.to_string(), "int"),
                ParameterValue::Number(n) => (format!("{n:.4}"), "number"),
                ParameterValue::LengthMeters(v) => (format!("{v:.4}"), "m"),
                ParameterValue::AreaSqMeters(v) => (format!("{v:.4}"), "m2"),
                ParameterValue::VolumeCuMeters(v) => (format!("{v:.4}"), "m3"),
                ParameterValue::YesNo(b) => (if *b { "true" } else { "false" }.to_string(), "bool"),
                ParameterValue::ElementRef(r) => (r.to_string(), "id"),
            };
            attribute_csv.push_str(&format!("{},{},{},{}\n", escape_csv_cell(&p.name), p.element_id, escape_csv_cell(&val), unit));
        }

        Cobie24Bundle {
            facility_csv,
            floor_csv,
            space_csv,
            zone_csv,
            type_csv,
            component_csv,
            system_csv,
            assembly_csv,
            attribute_csv,
            coordinate_csv,
        }
    }

    /// Render a 2D vector SVG 1.1 sheet plot for `sheet_id` with exact mm paper dimensions,
    /// titleblock metadata, placed viewports, projected 2D plan geometry, and revision block.
    pub fn export_sheet_svg(&self, sheet_id: u32) -> Result<String, WriteError> {
        let sheet = self
            .sheets
            .iter()
            .find(|s| s.id == sheet_id)
            .ok_or_else(|| WriteError::InvalidField("sheet_id", format!("unknown sheet_id {sheet_id}")))?;
        let w_mm = sheet.width_mm;
        let h_mm = sheet.height_mm;
        let tb = self.title_blocks.iter().find(|t| t.sheet_id == sheet_id);

        let mut out = String::new();
        out.push_str(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg version=\"1.1\" xmlns=\"http://www.w3.org/2000/svg\" width=\"{w_mm:.2}mm\" height=\"{h_mm:.2}mm\" viewBox=\"0 0 {w_mm:.2} {h_mm:.2}\">\n"
        ));
        out.push_str(&format!("  <title>{} — {}</title>\n", escape_xml(&sheet.sheet_number), escape_xml(&sheet.sheet_name)));
        // Background & outer/inner sheet border
        out.push_str(&format!(
            "  <rect x=\"0\" y=\"0\" width=\"{w_mm:.2}\" height=\"{h_mm:.2}\" fill=\"#ffffff\" stroke=\"#111827\" stroke-width=\"1.0\"/>\n"
        ));
        let margin = 12.0_f64.min(w_mm * 0.05).min(h_mm * 0.05);
        out.push_str(&format!(
            "  <rect x=\"{margin:.2}\" y=\"{margin:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"none\" stroke=\"#111827\" stroke-width=\"0.7\"/>\n",
            (w_mm - 2.0 * margin).max(1.0),
            (h_mm - 2.0 * margin).max(1.0)
        ));

        // Titleblock panel on right strip
        let tb_w = (w_mm * 0.14).clamp(40.0, 120.0);
        let tb_x = (w_mm - margin - tb_w).max(margin);
        out.push_str(&format!(
            "  <g id=\"titleblock\">\n    <rect x=\"{tb_x:.2}\" y=\"{margin:.2}\" width=\"{tb_w:.2}\" height=\"{:.2}\" fill=\"#f9fafb\" stroke=\"#111827\" stroke-width=\"0.6\"/>\n",
            (h_mm - 2.0 * margin).max(1.0)
        ));
        let proj_title = tb
            .map(|t| t.project_name.as_str())
            .or_else(|| self.project_atom.as_ref().map(|p| p.title.as_str()))
            .unwrap_or("RevCraft Project");
        out.push_str(&format!(
            "    <text x=\"{:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"6\" font-weight=\"bold\">{}</text>\n",
            tb_x + 4.0,
            margin + 12.0,
            escape_xml(proj_title)
        ));
        out.push_str(&format!(
            "    <text x=\"{:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"9\" font-weight=\"bold\">{}</text>\n",
            tb_x + 4.0,
            (h_mm - margin - 14.0).max(margin + 24.0),
            escape_xml(&sheet.sheet_number)
        ));
        out.push_str(&format!(
            "    <text x=\"{:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"5\">{}</text>\n",
            tb_x + 4.0,
            (h_mm - margin - 6.0).max(margin + 32.0),
            escape_xml(&sheet.sheet_name)
        ));
        if let Some(t) = tb {
            out.push_str(&format!(
                "    <text x=\"{:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"4\">Drawn: {} | Checked: {} | Issue: {}</text>\n",
                tb_x + 4.0,
                margin + 22.0,
                escape_xml(&t.drawn_by),
                escape_xml(&t.checked_by),
                escape_xml(&t.issue_date)
            ));
        }
        out.push_str("  </g>\n");

        // Render each placed viewport with projected 2D elements
        for vp in &sheet.viewports {
            let Some(view) = self.views.iter().find(|v| v.id == vp.view_id) else {
                continue;
            };
            let scale_denom = f64::from(view.scale.max(1));
            // 1 meter on paper at 1:scale = 1000 / scale mm.
            let mm_per_m = 1000.0 / scale_denom;
            let cx = vp.center_mm[0];
            // SVG Y goes downward; sheet center_mm[1] is from bottom.
            let cy = h_mm - vp.center_mm[1];
            out.push_str(&format!("  <g id=\"viewport-{}\" data-view-id=\"{}\" data-scale=\"1:{}\">\n", vp.id, view.id, view.scale));
            // Grids
            for g in &self.grids {
                if let GridCurve::Straight { start_m, end_m } = g.curve {
                    let x1 = cx + start_m[0] * mm_per_m;
                    let y1 = cy - start_m[1] * mm_per_m;
                    let x2 = cx + end_m[0] * mm_per_m;
                    let y2 = cy - end_m[1] * mm_per_m;
                    out.push_str(&format!(
                        "    <line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" stroke=\"#dc2626\" stroke-width=\"0.25\" stroke-dasharray=\"3,1.5\"/>\n"
                    ));
                    out.push_str(&format!(
                        "    <text x=\"{x2:.2}\" y=\"{y2:.2}\" font-family=\"sans-serif\" font-size=\"3.5\" fill=\"#dc2626\">{}</text>\n",
                        escape_xml(&g.label)
                    ));
                }
            }
            // Placed model elements (filtered by view.level_id when set)
            for el in &self.elements {
                if !el.placed {
                    continue;
                }
                if let Some(lid) = view.level_id
                    && !el.refs.contains(&u64::from(lid))
                {
                    continue;
                }
                let x0 = cx + el.bbox.min[0] * METERS_PER_FOOT * mm_per_m;
                let y0 = cy - el.bbox.max[1] * METERS_PER_FOOT * mm_per_m;
                let rw = ((el.bbox.max[0] - el.bbox.min[0]) * METERS_PER_FOOT * mm_per_m).max(0.4);
                let rh = ((el.bbox.max[1] - el.bbox.min[1]) * METERS_PER_FOOT * mm_per_m).max(0.4);
                let stroke = match el.category {
                    CategoryId::Wall => "#111827",
                    CategoryId::Door | CategoryId::Window => "#2563eb",
                    CategoryId::StructuralColumn | CategoryId::Beam => "#7c3aed",
                    _ => "#4b5563",
                };
                out.push_str(&format!(
                    "    <rect x=\"{x0:.2}\" y=\"{y0:.2}\" width=\"{rw:.2}\" height=\"{rh:.2}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"0.35\"/>\n"
                ));
            }
            // Filled regions & detail lines on this view
            for fr in self.filled_regions.iter().filter(|f| f.view_id == view.id) {
                let pts = fr
                    .outer_loop_xy_m
                    .iter()
                    .map(|p| format!("{:.2},{:.2}", cx + p[0] * mm_per_m, cy - p[1] * mm_per_m))
                    .collect::<Vec<_>>()
                    .join(" ");
                let [r, g, b] = fr.foreground_color;
                out.push_str(&format!(
                    "    <polygon points=\"{pts}\" fill=\"rgb({r},{g},{b})\" fill-opacity=\"0.25\" stroke=\"rgb({r},{g},{b})\" stroke-width=\"0.25\"/>\n"
                ));
            }
            for dl in self.detail_lines.iter().filter(|d| d.view_id == view.id) {
                let x1 = cx + dl.start_xy_m[0] * mm_per_m;
                let y1 = cy - dl.start_xy_m[1] * mm_per_m;
                let x2 = cx + dl.end_xy_m[0] * mm_per_m;
                let y2 = cy - dl.end_xy_m[1] * mm_per_m;
                out.push_str(&format!(
                    "    <line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" stroke=\"#111827\" stroke-width=\"0.3\"/>\n"
                ));
            }
            for dc in self.detail_components.iter().filter(|d| d.view_id == view.id) {
                let x0 = cx + (dc.origin_m[0] - 0.5 * dc.width_m) * mm_per_m;
                let y0 = cy - (dc.origin_m[1] + 0.5 * dc.height_m) * mm_per_m;
                let rw = (dc.width_m * mm_per_m).max(0.4);
                let rh = (dc.height_m * mm_per_m).max(0.4);
                out.push_str(&format!(
                    "    <rect x=\"{x0:.2}\" y=\"{y0:.2}\" width=\"{rw:.2}\" height=\"{rh:.2}\" fill=\"none\" stroke=\"#047857\" stroke-width=\"0.3\"/>\n"
                ));
            }
            // Viewport title callout
            out.push_str(&format!(
                "    <text x=\"{cx:.2}\" y=\"{:.2}\" font-family=\"sans-serif\" font-size=\"4.5\" font-weight=\"bold\">[{}] {} (1:{})</text>\n",
                cy + 10.0,
                escape_xml(&vp.detail_number),
                escape_xml(&vp.title_on_sheet),
                view.scale
            ));
            out.push_str("  </g>\n");
        }

        // Revision clouds placed directly on this sheet
        for rc in self.revision_clouds.iter().filter(|c| c.view_or_sheet_id == sheet_id) {
            let pts = rc
                .boundary_xy_m
                .iter()
                .map(|p| format!("{:.2},{:.2}", margin + p[0] * 10.0, h_mm - margin - p[1] * 10.0))
                .collect::<Vec<_>>()
                .join(" ");
            out.push_str(&format!(
                "  <polygon points=\"{pts}\" fill=\"none\" stroke=\"#dc2626\" stroke-width=\"0.5\" stroke-dasharray=\"2,1\"/>\n"
            ));
        }

        out.push_str("</svg>\n");
        Ok(out)
    }

    /// Render a clean-room AutoCAD DXF R12 (`AC1009`) 2D vector plan export for `view_id` in metric units
    /// (`$MEASUREMENT = 1`) with a standard `LTYPE CONTINUOUS` table and AIA CAD layers
    /// (`S-GRID`, `A-WALL`, `A-DOOR`, `S-COLS`, `A-DETL`, `A-REVN`).
    pub fn export_plan_dxf(&self, view_id: u32) -> Result<String, WriteError> {
        let view = self
            .views
            .iter()
            .find(|v| v.id == view_id)
            .ok_or_else(|| WriteError::InvalidField("view_id", format!("unknown view_id {view_id}")))?;

        let mut dxf = String::new();
        // HEADER section (strict DXF R12 AC1009, metric $MEASUREMENT = 1)
        dxf.push_str("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n9\n$MEASUREMENT\n70\n1\n0\nENDSEC\n");
        // TABLES section (LTYPE CONTINUOUS + AIA standard layers)
        dxf.push_str(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLTYPE\n70\n1\n0\nLTYPE\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n0\nENDTAB\n0\nTABLE\n2\nLAYER\n70\n6\n",
        );
        for (layer, color) in [("S-GRID", 1), ("A-WALL", 7), ("A-DOOR", 5), ("S-COLS", 6), ("A-DETL", 3), ("A-REVN", 1)] {
            dxf.push_str(&format!("0\nLAYER\n2\n{layer}\n70\n0\n62\n{color}\n6\nCONTINUOUS\n"));
        }
        dxf.push_str("0\nENDTAB\n0\nENDSEC\n");

        // ENTITIES section
        dxf.push_str("0\nSECTION\n2\nENTITIES\n");

        // Structural grids
        for g in &self.grids {
            match g.curve {
                GridCurve::Straight { start_m, end_m } => {
                    dxf.push_str(&format!(
                        "0\nLINE\n8\nS-GRID\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n11\n{:.4}\n21\n{:.4}\n31\n0.0\n",
                        start_m[0], start_m[1], end_m[0], end_m[1]
                    ));
                    dxf.push_str(&format!(
                        "0\nTEXT\n8\nS-GRID\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n40\n0.35\n1\n{}\n",
                        end_m[0],
                        end_m[1],
                        sanitize_dxf_text(&g.label)
                    ));
                }
                GridCurve::Arc { center_m, radius_m, .. } => {
                    dxf.push_str(&format!(
                        "0\nCIRCLE\n8\nS-GRID\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n40\n{:.4}\n",
                        center_m[0], center_m[1], radius_m
                    ));
                }
            }
        }

        // Helper for closed 2D R12 POLYLINE
        let emit_closed_poly = |dxf: &mut String, layer: &str, pts: &[[f64; 2]]| {
            if pts.len() < 3 {
                return;
            }
            dxf.push_str(&format!("0\nPOLYLINE\n8\n{layer}\n66\n1\n70\n1\n"));
            for p in pts {
                dxf.push_str(&format!("0\nVERTEX\n8\n{layer}\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n", p[0], p[1]));
            }
            dxf.push_str(&format!("0\nSEQEND\n8\n{layer}\n"));
        };

        // Model elements on view's level
        for el in &self.elements {
            if !el.placed {
                continue;
            }
            if let Some(lid) = view.level_id
                && !el.refs.contains(&u64::from(lid))
            {
                continue;
            }
            let x0 = el.bbox.min[0] * METERS_PER_FOOT;
            let y0 = el.bbox.min[1] * METERS_PER_FOOT;
            let x1 = el.bbox.max[0] * METERS_PER_FOOT;
            let y1 = el.bbox.max[1] * METERS_PER_FOOT;
            let layer = match el.category {
                CategoryId::Wall => "A-WALL",
                CategoryId::Door | CategoryId::Window => "A-DOOR",
                CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam => "S-COLS",
                _ => "A-DETL",
            };
            emit_closed_poly(&mut dxf, layer, &[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]);
        }

        // Detail lines, filled regions, detail components & revision clouds on this view
        for dl in self.detail_lines.iter().filter(|d| d.view_id == view.id) {
            dxf.push_str(&format!(
                "0\nLINE\n8\nA-DETL\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n11\n{:.4}\n21\n{:.4}\n31\n0.0\n",
                dl.start_xy_m[0], dl.start_xy_m[1], dl.end_xy_m[0], dl.end_xy_m[1]
            ));
        }
        for fr in self.filled_regions.iter().filter(|f| f.view_id == view.id) {
            emit_closed_poly(&mut dxf, "A-DETL", &fr.outer_loop_xy_m);
        }
        for dc in self.detail_components.iter().filter(|d| d.view_id == view.id) {
            let hx = 0.5 * dc.width_m;
            let hy = 0.5 * dc.height_m;
            let ox = dc.origin_m[0];
            let oy = dc.origin_m[1];
            emit_closed_poly(&mut dxf, "A-DETL", &[[ox - hx, oy - hy], [ox + hx, oy - hy], [ox + hx, oy + hy], [ox - hx, oy + hy]]);
        }
        for rc in self.revision_clouds.iter().filter(|c| c.view_or_sheet_id == view.id) {
            emit_closed_poly(&mut dxf, "A-REVN", &rc.boundary_xy_m);
        }

        dxf.push_str("0\nENDSEC\n0\nEOF\n");
        Ok(dxf)
    }

    /// Clean-room AutoCAD DXF R12 (`AC1009`) full-model or per-level 2D vector CAD export in metric units.
    ///
    /// Delegates to [`Self::export_dxf_filtered_with_options`] with `paper_space = false`.
    pub fn export_dxf_filtered(&self, level_id: Option<u32>, room_labels: &BTreeMap<u32, String>) -> Result<String, WriteError> {
        self.export_dxf_filtered_with_options(level_id, room_labels, false)
    }

    /// Clean-room AutoCAD DXF R12 (`AC1009`) full-model or per-level 2D vector CAD export in metric units
    /// with full Paper-Space CAD handoff parity:
    ///
    /// - Emits `BLOCKS` section with reusable architectural `BLOCK`/`ENDBLK` definitions
    ///   (`RC_DOOR_SWING`, `RC_WINDOW_SYM`, `RC_GRID_BUBBLE`, `RC_NORTH_ARROW`, `RC_TITLE_BLOCK`).
    /// - Emits true DXF `ARC` entities for door swings and curved walls (`arc_sagitta_m`),
    ///   `HATCH` solid poché fill for cut walls and columns, `DIMENSION` entities for grid-to-grid
    ///   and overall chains, and `INSERT` references for doors, windows, grid bubbles, and north arrow.
    /// - When `paper_space` is `true`, additionally emits `PAPER_SPACE` (`67 = 1`) sheet layouts
    ///   (`T-001.00`, `A-101.00+`, `A-201.00`, `A-301.00`, `A-601.00`) with `RC_TITLE_BLOCK` inserts,
    ///   sheet metadata text, and `VIEWPORT` entities centered on the active model extents.
    pub fn export_dxf_filtered_with_options(
        &self,
        level_id: Option<u32>,
        room_labels: &BTreeMap<u32, String>,
        paper_space: bool,
    ) -> Result<String, WriteError> {
        if let Some(lid) = level_id
            && !self.levels.iter().any(|l| l.id == lid)
        {
            return Err(WriteError::InvalidField("level_id", format!("unknown level_id {lid}")));
        }

        let norm_zero = |v: f64| -> f64 { if !v.is_finite() || v == 0.0 { 0.0 } else { v } };

        // Order levels by elevation so L01, L02, ... prefixes are deterministic.
        let mut sorted_levels: Vec<&crate::LevelSpec> = self.levels.iter().collect();
        sorted_levels.sort_by(|a, b| {
            a.elevation_feet.partial_cmp(&b.elevation_feet).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.id.cmp(&b.id))
        });
        let level_prefix_by_id: BTreeMap<u32, String> =
            sorted_levels.iter().enumerate().map(|(i, l)| (l.id, format!("L{:02}", i + 1))).collect();

        let trf_by_id: BTreeMap<u32, &crate::ElementTransformRecord> = self.element_transforms.iter().map(|r| (r.element_id, r)).collect();

        let resolve_el_level = |el: &crate::ElementSpec| -> Option<u32> {
            if let Some(lid) = el.refs.iter().find_map(|&r| u32::try_from(r).ok().filter(|id| level_prefix_by_id.contains_key(id))) {
                return Some(lid);
            }
            sorted_levels
                .iter()
                .min_by(|a, b| {
                    let da = (el.bbox.min[2] - a.elevation_feet).abs();
                    let db = (el.bbox.min[2] - b.elevation_feet).abs();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|l| l.id)
        };

        let aia_suffix_and_color = |cat: CategoryId| -> (&'static str, u16) {
            match cat {
                CategoryId::Wall => ("A-WALL", 7),
                CategoryId::Door => ("A-DOOR", 5),
                CategoryId::Window | CategoryId::CurtainPanel | CategoryId::CurtainWallMullion => ("A-GLAZ", 4),
                CategoryId::Column | CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::StructuralFoundation => ("S-COLS", 6),
                CategoryId::Floor => ("A-FLOR", 8),
                CategoryId::Roof => ("A-ROOF", 9),
                CategoryId::Stair | CategoryId::StairRun | CategoryId::StairLanding | CategoryId::Railing => ("A-FLOR-STRS", 2),
                CategoryId::Duct => ("M-DUCT", 4),
                CategoryId::Pipe => ("P-PIPE", 3),
                CategoryId::CableTray => ("E-CTRY", 1),
                CategoryId::Room => ("A-AREA-IDEN", 3),
                _ => ("A-DETL", 3),
            }
        };

        // Pre-collect all layers (6 base AIA layers + CAD annotation/paper-space layers + level-prefixed layers).
        let mut layers: BTreeMap<String, u16> = BTreeMap::from([
            ("S-GRID".to_string(), 1),
            ("A-WALL".to_string(), 7),
            ("A-DOOR".to_string(), 5),
            ("S-COLS".to_string(), 6),
            ("A-DETL".to_string(), 3),
            ("A-REVN".to_string(), 1),
            ("A-DIMS".to_string(), 3),
            ("A-ANNO-SYMB".to_string(), 2),
            ("G-ANNO-TTLB".to_string(), 7),
        ]);

        let mut entities = String::with_capacity(8192);

        let mut ext_min_x = f64::INFINITY;
        let mut ext_min_y = f64::INFINITY;
        let mut ext_max_x = f64::NEG_INFINITY;
        let mut ext_max_y = f64::NEG_INFINITY;
        let mut track_pt = |x: f64, y: f64| {
            if x.is_finite() && y.is_finite() {
                ext_min_x = ext_min_x.min(x);
                ext_min_y = ext_min_y.min(y);
                ext_max_x = ext_max_x.max(x);
                ext_max_y = ext_max_y.max(y);
            }
        };

        let mut v_grid_xs: Vec<f64> = Vec::new();
        let mut h_grid_ys: Vec<f64> = Vec::new();

        // Structural grids + RC_GRID_BUBBLE block inserts
        for g in &self.grids {
            match g.curve {
                GridCurve::Straight { start_m, end_m } => {
                    let sx = norm_zero(start_m[0]);
                    let sy = norm_zero(start_m[1]);
                    let ex = norm_zero(end_m[0]);
                    let ey = norm_zero(end_m[1]);
                    track_pt(sx, sy);
                    track_pt(ex, ey);
                    if (sx - ex).abs() <= 1e-3 {
                        v_grid_xs.push(sx);
                    } else if (sy - ey).abs() <= 1e-3 {
                        h_grid_ys.push(sy);
                    }
                    entities
                        .push_str(&format!("0\nLINE\n8\nS-GRID\n10\n{sx:.4}\n20\n{sy:.4}\n30\n0.0\n11\n{ex:.4}\n21\n{ey:.4}\n31\n0.0\n"));
                    entities.push_str(&format!(
                        "0\nINSERT\n8\nS-GRID\n2\nRC_GRID_BUBBLE\n10\n{ex:.4}\n20\n{ey:.4}\n30\n0.0\n41\n1.0\n42\n1.0\n43\n1.0\n50\n0.0\n"
                    ));
                    entities.push_str(&format!(
                        "0\nTEXT\n8\nS-GRID\n10\n{ex:.4}\n20\n{ey:.4}\n30\n0.0\n40\n0.35\n1\n{}\n",
                        sanitize_dxf_text(&g.label)
                    ));
                }
                GridCurve::Arc { center_m, radius_m, .. } => {
                    let cx = norm_zero(center_m[0]);
                    let cy = norm_zero(center_m[1]);
                    let r = norm_zero(radius_m).abs();
                    track_pt(cx - r, cy - r);
                    track_pt(cx + r, cy + r);
                    entities.push_str(&format!("0\nCIRCLE\n8\nS-GRID\n10\n{cx:.4}\n20\n{cy:.4}\n30\n0.0\n40\n{r:.4}\n"));
                }
            }
        }

        let emit_closed_poly = |buf: &mut String, layer: &str, pts: &[[f64; 2]]| {
            if pts.len() < 3 {
                return;
            }
            buf.push_str(&format!("0\nPOLYLINE\n8\n{layer}\n66\n1\n70\n1\n"));
            for p in pts {
                buf.push_str(&format!("0\nVERTEX\n8\n{layer}\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n", norm_zero(p[0]), norm_zero(p[1])));
            }
            buf.push_str(&format!("0\nSEQEND\n8\n{layer}\n"));
        };

        let emit_solid_hatch = |buf: &mut String, layer: &str, pts: &[[f64; 2]]| {
            if pts.len() < 3 {
                return;
            }
            buf.push_str(&format!(
                "0\nHATCH\n8\n{layer}\n10\n0.0\n20\n0.0\n30\n0.0\n210\n0.0\n220\n0.0\n230\n1.0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n92\n2\n72\n0\n73\n1\n93\n{}\n",
                pts.len()
            ));
            for p in pts {
                buf.push_str(&format!("10\n{:.4}\n20\n{:.4}\n", norm_zero(p[0]), norm_zero(p[1])));
            }
            buf.push_str("97\n0\n75\n0\n76\n1\n98\n0\n");
        };

        let emit_three_point_arc = |buf: &mut String, layer: &str, p1: [f64; 2], p2: [f64; 2], p3: [f64; 2]| {
            let dx2 = p2[0] - p1[0];
            let dy2 = p2[1] - p1[1];
            let dx3 = p3[0] - p1[0];
            let dy3 = p3[1] - p1[1];
            let d = 2.0 * (dx2 * dy3 - dy2 * dx3);
            if !d.is_finite() || d.abs() < 1e-6 {
                return;
            }
            let s2 = dx2 * dx2 + dy2 * dy2;
            let s3 = dx3 * dx3 + dy3 * dy3;
            let ux_rel = (dy3 * s2 - dy2 * s3) / d;
            let uy_rel = (dx2 * s3 - dx3 * s2) / d;
            let ux = p1[0] + ux_rel;
            let uy = p1[1] + uy_rel;
            let r = ux_rel.hypot(uy_rel);
            if !ux.is_finite() || !uy.is_finite() || !r.is_finite() || r < 1e-4 {
                return;
            }
            let ang = |px: f64, py: f64| -> f64 { (py - uy).atan2(px - ux).to_degrees().rem_euclid(360.0) };
            let a_start = ang(p1[0], p1[1]);
            let a_mid = ang(p2[0], p2[1]);
            let a_end = ang(p3[0], p3[1]);
            let span_se = (a_end - a_start).rem_euclid(360.0);
            let span_sm = (a_mid - a_start).rem_euclid(360.0);
            let (start_deg, end_deg) = if span_sm <= span_se { (a_start, a_end) } else { (a_end, a_start) };
            buf.push_str(&format!(
                "0\nARC\n8\n{layer}\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n40\n{:.4}\n50\n{:.4}\n51\n{:.4}\n",
                norm_zero(ux),
                norm_zero(uy),
                norm_zero(r),
                norm_zero(start_deg),
                norm_zero(end_deg)
            ));
        };

        for el in &self.elements {
            if !el.placed {
                continue;
            }
            if matches!(el.category, CategoryId::View | CategoryId::Sheet | CategoryId::Viewport | CategoryId::Level | CategoryId::Grid) {
                continue;
            }
            let el_lid = resolve_el_level(el);
            if let Some(target_lid) = level_id
                && el_lid != Some(target_lid)
            {
                continue;
            }
            let (suffix, color) = aia_suffix_and_color(el.category);
            let layer = if let Some(prefix) = el_lid.and_then(|id| level_prefix_by_id.get(&id)) {
                format!("{prefix}-{suffix}")
            } else {
                suffix.to_string()
            };
            layers.entry(layer.clone()).or_insert(color);

            let x0 = el.bbox.min[0] * METERS_PER_FOOT;
            let y0 = el.bbox.min[1] * METERS_PER_FOOT;
            let x1 = el.bbox.max[0] * METERS_PER_FOOT;
            let y1 = el.bbox.max[1] * METERS_PER_FOOT;
            let cx = 0.5 * (x0 + x1);
            let cy = 0.5 * (y0 + y1);
            track_pt(x0, y0);
            track_pt(x1, y1);

            let trf = trf_by_id.get(&el.id).copied();
            let yaw = trf.map_or(0.0, |r| if r.yaw_rad.is_finite() { r.yaw_rad } else { 0.0 });
            let yaw_deg = norm_zero(yaw.to_degrees().rem_euclid(360.0));
            let sag = trf.map_or(0.0, |r| if r.arc_sagitta_m.is_finite() { r.arc_sagitta_m } else { 0.0 });
            let rot2 = |px: f64, py: f64| -> [f64; 2] {
                if yaw.abs() <= 1e-9 {
                    [px, py]
                } else {
                    let (s, c) = yaw.sin_cos();
                    let rx = px - cx;
                    let ry = py - cy;
                    [cx + rx * c - ry * s, cy + rx * s + ry * c]
                }
            };

            if el.category == CategoryId::Wall && sag.abs() > 1e-4 {
                let len = (x1 - x0).max(0.05);
                let half_t = (0.5 * (y1 - y0)).max(0.02);
                let segs: usize = 16;
                let mut outer = Vec::with_capacity(segs + 1);
                let mut inner = Vec::with_capacity(segs + 1);
                for i in 0..=segs {
                    let t = (i as f64) / (segs as f64);
                    let x = x0 + t * len;
                    let y_mid = cy + 4.0 * sag * t * (1.0 - t);
                    let dy_dx = (4.0 * sag * (1.0 - 2.0 * t)) / len;
                    let inv_n = 1.0 / (1.0 + dy_dx * dy_dx).sqrt();
                    let nx = -dy_dx * inv_n;
                    let ny = inv_n;
                    outer.push(rot2(x + nx * half_t, y_mid + ny * half_t));
                    inner.push(rot2(x - nx * half_t, y_mid - ny * half_t));
                }
                let mut loop_pts = Vec::with_capacity((segs + 1) * 2);
                loop_pts.extend(outer);
                loop_pts.extend(inner.into_iter().rev());
                for p in &loop_pts {
                    track_pt(p[0], p[1]);
                }
                emit_closed_poly(&mut entities, &layer, &loop_pts);
                emit_solid_hatch(&mut entities, &layer, &loop_pts);
                // True circular ARC along curved wall centerline
                emit_three_point_arc(&mut entities, &layer, rot2(x0, cy), rot2(cx, cy + sag), rot2(x1, cy));
            } else {
                let pts = [rot2(x0, y0), rot2(x1, y0), rot2(x1, y1), rot2(x0, y1)];
                for p in &pts {
                    track_pt(p[0], p[1]);
                }
                emit_closed_poly(&mut entities, &layer, &pts);
                if matches!(el.category, CategoryId::Wall | CategoryId::Column | CategoryId::StructuralColumn) {
                    emit_solid_hatch(&mut entities, &layer, &pts);
                }
            }

            if el.category == CategoryId::Door {
                let raw_dx = (x1 - x0).abs();
                let raw_dy = (y1 - y0).abs();
                let y_oriented = yaw.abs() <= 1e-9 && raw_dy > raw_dx;
                let eff_yaw_deg = if y_oriented { 90.0 } else { yaw_deg };
                let hinge = if y_oriented { [cx, y0] } else { rot2(x0, cy) };
                let raw_span = raw_dx.max(raw_dy);
                let swing_r = if raw_span.is_finite() { raw_span.clamp(0.45, 2.5) } else { 0.9 };
                let end_deg = norm_zero((eff_yaw_deg + 90.0).rem_euclid(360.0));
                entities.push_str(&format!(
                    "0\nARC\n8\n{layer}\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n40\n{:.4}\n50\n{eff_yaw_deg:.4}\n51\n{end_deg:.4}\n",
                    norm_zero(hinge[0]),
                    norm_zero(hinge[1]),
                    norm_zero(swing_r)
                ));
                entities.push_str(&format!(
                    "0\nINSERT\n8\n{layer}\n2\nRC_DOOR_SWING\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n41\n{:.4}\n42\n{:.4}\n43\n1.0\n50\n{eff_yaw_deg:.4}\n",
                    norm_zero(hinge[0]),
                    norm_zero(hinge[1]),
                    norm_zero(swing_r),
                    norm_zero(swing_r)
                ));
            } else if el.category == CategoryId::Window {
                let raw_dx = (x1 - x0).abs();
                let raw_dy = (y1 - y0).abs();
                let y_oriented = yaw.abs() <= 1e-9 && raw_dy > raw_dx;
                let eff_yaw_deg = if y_oriented { 90.0 } else { yaw_deg };
                let origin = if y_oriented { [cx, y0] } else { rot2(x0, cy) };
                let raw_w = if y_oriented { raw_dy } else { raw_dx };
                let raw_d = if y_oriented { raw_dx } else { raw_dy };
                let win_w = if raw_w.is_finite() { raw_w.max(0.2) } else { 1.0 };
                let win_d = if raw_d.is_finite() { raw_d.max(0.08) } else { 0.15 };
                entities.push_str(&format!(
                    "0\nINSERT\n8\n{layer}\n2\nRC_WINDOW_SYM\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n41\n{:.4}\n42\n{:.4}\n43\n1.0\n50\n{eff_yaw_deg:.4}\n",
                    norm_zero(origin[0]),
                    norm_zero(origin[1]),
                    norm_zero(win_w),
                    norm_zero(win_d)
                ));
            }

            if el.category == CategoryId::Room {
                let label = room_labels
                    .get(&el.id)
                    .cloned()
                    .or_else(|| {
                        self.annotation_tags
                            .iter()
                            .find(|t| t.host_element_id == el.id && !t.label_text.trim().is_empty())
                            .map(|t| t.label_text.trim().to_string())
                    })
                    .unwrap_or_else(|| format!("Room {}", el.id));
                entities.push_str(&format!(
                    "0\nTEXT\n8\n{layer}\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n40\n0.30\n1\n{}\n",
                    norm_zero(cx),
                    norm_zero(cy),
                    sanitize_dxf_text(&label)
                ));
            }
        }

        // Detail lines, filled regions, detail components & revision clouds (emitted before extents/dimensions)
        let matching_view_ids: Vec<u32> =
            self.views.iter().filter(|v| level_id.is_none() || v.level_id == level_id).map(|v| v.id).collect();
        for dl in self.detail_lines.iter().filter(|d| matching_view_ids.contains(&d.view_id)) {
            track_pt(dl.start_xy_m[0], dl.start_xy_m[1]);
            track_pt(dl.end_xy_m[0], dl.end_xy_m[1]);
            entities.push_str(&format!(
                "0\nLINE\n8\nA-DETL\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n11\n{:.4}\n21\n{:.4}\n31\n0.0\n",
                norm_zero(dl.start_xy_m[0]),
                norm_zero(dl.start_xy_m[1]),
                norm_zero(dl.end_xy_m[0]),
                norm_zero(dl.end_xy_m[1])
            ));
        }
        for fr in self.filled_regions.iter().filter(|f| matching_view_ids.contains(&f.view_id)) {
            for p in &fr.outer_loop_xy_m {
                track_pt(p[0], p[1]);
            }
            emit_closed_poly(&mut entities, "A-DETL", &fr.outer_loop_xy_m);
        }
        for dc in self.detail_components.iter().filter(|d| matching_view_ids.contains(&d.view_id)) {
            let hx = 0.5 * dc.width_m;
            let hy = 0.5 * dc.height_m;
            let ox = dc.origin_m[0];
            let oy = dc.origin_m[1];
            let pts = [[ox - hx, oy - hy], [ox + hx, oy - hy], [ox + hx, oy + hy], [ox - hx, oy + hy]];
            for p in &pts {
                track_pt(p[0], p[1]);
            }
            emit_closed_poly(&mut entities, "A-DETL", &pts);
        }
        for rc in self.revision_clouds.iter().filter(|c| matching_view_ids.contains(&c.view_or_sheet_id)) {
            for p in &rc.boundary_xy_m {
                track_pt(p[0], p[1]);
            }
            emit_closed_poly(&mut entities, "A-REVN", &rc.boundary_xy_m);
        }

        // Normalize extents fallback when model has no geometry
        if !ext_min_x.is_finite() || !ext_max_x.is_finite() {
            ext_min_x = 0.0;
            ext_max_x = 10.0;
            ext_min_y = 0.0;
            ext_max_y = 10.0;
        }

        // Grid-to-grid and overall DIMENSION chains on A-DIMS
        let emit_linear_dim = |buf: &mut String, p1: [f64; 2], p2: [f64; 2], dim_pt: [f64; 2], angle_deg: f64| {
            let dist = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
            if !dist.is_finite() || dist < 1e-3 {
                return;
            }
            let mid_x = if (angle_deg - 90.0).abs() < 1e-3 { dim_pt[0] } else { 0.5 * (p1[0] + p2[0]) };
            let mid_y = if (angle_deg - 90.0).abs() < 1e-3 { 0.5 * (p1[1] + p2[1]) } else { dim_pt[1] };
            let label = format!("{dist:.2} m");
            buf.push_str(&format!(
                "0\nDIMENSION\n8\nA-DIMS\n3\nSTANDARD\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n11\n{:.4}\n21\n{:.4}\n31\n0.0\n70\n0\n1\n{label}\n13\n{:.4}\n23\n{:.4}\n33\n0.0\n14\n{:.4}\n24\n{:.4}\n34\n0.0\n50\n{:.2}\n",
                norm_zero(dim_pt[0]),
                norm_zero(dim_pt[1]),
                norm_zero(mid_x),
                norm_zero(mid_y),
                norm_zero(p1[0]),
                norm_zero(p1[1]),
                norm_zero(p2[0]),
                norm_zero(p2[1]),
                norm_zero(angle_deg)
            ));
        };

        v_grid_xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        v_grid_xs.dedup_by(|a, b| (*a - *b).abs() <= 1e-3);
        h_grid_ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        h_grid_ys.dedup_by(|a, b| (*a - *b).abs() <= 1e-3);

        if v_grid_xs.len() >= 2 {
            let y_bay = ext_min_y - 1.2;
            for pair in v_grid_xs.windows(2) {
                emit_linear_dim(&mut entities, [pair[0], ext_min_y], [pair[1], ext_min_y], [pair[1], y_bay], 0.0);
            }
            if v_grid_xs.len() >= 3 {
                let first = v_grid_xs[0];
                let last = *v_grid_xs.last().unwrap_or(&first);
                emit_linear_dim(&mut entities, [first, ext_min_y], [last, ext_min_y], [last, ext_min_y - 2.4], 0.0);
            }
        } else if (ext_max_x - ext_min_x) > 1e-3 {
            emit_linear_dim(&mut entities, [ext_min_x, ext_min_y], [ext_max_x, ext_min_y], [ext_max_x, ext_min_y - 1.5], 0.0);
        }

        if h_grid_ys.len() >= 2 {
            let x_bay = ext_min_x - 1.2;
            for pair in h_grid_ys.windows(2) {
                emit_linear_dim(&mut entities, [ext_min_x, pair[0]], [ext_min_x, pair[1]], [x_bay, pair[1]], 90.0);
            }
            if h_grid_ys.len() >= 3 {
                let first = h_grid_ys[0];
                let last = *h_grid_ys.last().unwrap_or(&first);
                emit_linear_dim(&mut entities, [ext_min_x, first], [ext_min_x, last], [ext_min_x - 2.4, last], 90.0);
            }
        } else if (ext_max_y - ext_min_y) > 1e-3 {
            emit_linear_dim(&mut entities, [ext_min_x, ext_min_y], [ext_min_x, ext_max_y], [ext_min_x - 1.5, ext_max_y], 90.0);
        }

        // Architectural north arrow INSERT
        entities.push_str(&format!(
            "0\nINSERT\n8\nA-ANNO-SYMB\n2\nRC_NORTH_ARROW\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n41\n1.0\n42\n1.0\n43\n1.0\n50\n0.0\n",
            norm_zero(ext_max_x + 2.0),
            norm_zero(ext_max_y + 1.0)
        ));

        // Optional PAPER_SPACE (group code 67 = 1) ARCH D sheet layouts with title blocks & viewports
        if paper_space {
            let mut sheets: Vec<(String, String)> = vec![("T-001.00".to_string(), "COVER SHEET & DRAWING INDEX".to_string())];
            let plan_levels: Vec<&crate::LevelSpec> = if let Some(lid) = level_id {
                sorted_levels.iter().copied().filter(|l| l.id == lid).collect()
            } else {
                sorted_levels.clone()
            };
            if plan_levels.is_empty() {
                sheets.push(("A-101.00".to_string(), "LEVEL 1 FLOOR PLAN".to_string()));
            } else {
                for (i, lvl) in plan_levels.iter().enumerate() {
                    sheets.push((format!("A-{}.00", 101 + i), format!("{} FLOOR PLAN", lvl.name.to_uppercase())));
                }
            }
            sheets.push(("A-201.00".to_string(), "EXTERIOR ELEVATIONS".to_string()));
            sheets.push(("A-301.00".to_string(), "BUILDING SECTIONS".to_string()));
            sheets.push(("A-601.00".to_string(), "SCHEDULES & CODE SUMMARY".to_string()));

            let model_cx = norm_zero(0.5 * (ext_min_x + ext_max_x));
            let model_cy = norm_zero(0.5 * (ext_min_y + ext_max_y));
            let model_vh = norm_zero((ext_max_y - ext_min_y).max(ext_max_x - ext_min_x).max(10.0) * 1.25);

            // ARCH D (914.4 x 609.6 mm) tiled horizontally with 100 mm gap so multi-sheet layouts never overlap.
            let sheet_w = 914.4_f64;
            let sheet_gap = 100.0_f64;
            let total_strip_w = (sheets.len() as f64) * sheet_w + (sheets.len().saturating_sub(1) as f64) * sheet_gap;
            // Overall paper-space viewport (ID 1) required by DXF R12+ paper-space layout parsers.
            entities.push_str(&format!(
                "0\nVIEWPORT\n67\n1\n8\nG-ANNO-TTLB\n10\n{:.4}\n20\n304.8000\n30\n0.0\n40\n{:.4}\n41\n609.6000\n68\n1\n69\n1\n",
                norm_zero(0.5 * total_strip_w),
                norm_zero(total_strip_w.max(sheet_w))
            ));
            for (idx, (sheet_no, sheet_title)) in sheets.iter().enumerate() {
                let ox = norm_zero((idx as f64) * (sheet_w + sheet_gap));
                let vp_id = idx + 2;
                entities.push_str(&format!(
                    "0\nINSERT\n67\n1\n8\nG-ANNO-TTLB\n2\nRC_TITLE_BLOCK\n10\n{ox:.4}\n20\n0.0\n30\n0.0\n41\n1.0\n42\n1.0\n43\n1.0\n50\n0.0\n"
                ));
                entities.push_str(&format!(
                    "0\nTEXT\n67\n1\n8\nG-ANNO-TTLB\n10\n{:.4}\n20\n36.0000\n30\n0.0\n40\n12.0\n1\n{}\n",
                    ox + 818.0,
                    sanitize_dxf_text(sheet_no)
                ));
                entities.push_str(&format!(
                    "0\nTEXT\n67\n1\n8\nG-ANNO-TTLB\n10\n{:.4}\n20\n84.0000\n30\n0.0\n40\n6.0\n1\n{}\n",
                    ox + 814.0,
                    sanitize_dxf_text(sheet_title)
                ));
                entities.push_str(&format!(
                    "0\nVIEWPORT\n67\n1\n8\nG-ANNO-TTLB\n10\n{:.4}\n20\n304.8000\n30\n0.0\n40\n760.0000\n41\n540.0000\n68\n{vp_id}\n69\n{vp_id}\n12\n{model_cx:.4}\n22\n{model_cy:.4}\n45\n{model_vh:.4}\n",
                    ox + 402.2
                ));
            }
        }

        let mut dxf = String::with_capacity(entities.len() + 2048);
        let tilemode = if paper_space { 0 } else { 1 };
        dxf.push_str(&format!(
            "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n9\n$MEASUREMENT\n70\n1\n9\n$TILEMODE\n70\n{tilemode}\n0\nENDSEC\n"
        ));
        dxf.push_str(&format!(
            "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLTYPE\n70\n1\n0\nLTYPE\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n0\nENDTAB\n0\nTABLE\n2\nLAYER\n70\n{}\n",
            layers.len()
        ));
        for (layer, color) in &layers {
            dxf.push_str(&format!("0\nLAYER\n2\n{layer}\n70\n0\n62\n{color}\n6\nCONTINUOUS\n"));
        }
        dxf.push_str("0\nENDTAB\n0\nENDSEC\n");

        // Reusable architectural BLOCK definitions
        dxf.push_str(concat!(
            "0\nSECTION\n2\nBLOCKS\n",
            "0\nBLOCK\n8\n0\n2\nRC_DOOR_SWING\n70\n0\n10\n0.0\n20\n0.0\n30\n0.0\n",
            "0\nLINE\n8\nA-DOOR\n10\n0.0\n20\n0.0\n30\n0.0\n11\n0.0\n21\n1.0\n31\n0.0\n",
            "0\nENDBLK\n8\n0\n",
            "0\nBLOCK\n8\n0\n2\nRC_WINDOW_SYM\n70\n0\n10\n0.0\n20\n0.0\n30\n0.0\n",
            "0\nLINE\n8\nA-WALL\n10\n0.0\n20\n-0.5\n30\n0.0\n11\n1.0\n21\n-0.5\n31\n0.0\n",
            "0\nLINE\n8\nA-WALL\n10\n0.0\n20\n0.0\n30\n0.0\n11\n1.0\n21\n0.0\n31\n0.0\n",
            "0\nLINE\n8\nA-WALL\n10\n0.0\n20\n0.5\n30\n0.0\n11\n1.0\n21\n0.5\n31\n0.0\n",
            "0\nENDBLK\n8\n0\n",
            "0\nBLOCK\n8\n0\n2\nRC_GRID_BUBBLE\n70\n0\n10\n0.0\n20\n0.0\n30\n0.0\n",
            "0\nCIRCLE\n8\nS-GRID\n10\n0.0\n20\n0.0\n30\n0.0\n40\n0.45\n",
            "0\nENDBLK\n8\n0\n",
            "0\nBLOCK\n8\n0\n2\nRC_NORTH_ARROW\n70\n0\n10\n0.0\n20\n0.0\n30\n0.0\n",
            "0\nCIRCLE\n8\nA-ANNO-SYMB\n10\n0.0\n20\n0.0\n30\n0.0\n40\n0.5\n",
            "0\nLINE\n8\nA-ANNO-SYMB\n10\n0.0\n20\n-0.5\n30\n0.0\n11\n0.0\n21\n0.7\n31\n0.0\n",
            "0\nLINE\n8\nA-ANNO-SYMB\n10\n-0.25\n20\n0.35\n30\n0.0\n11\n0.0\n21\n0.7\n31\n0.0\n",
            "0\nLINE\n8\nA-ANNO-SYMB\n10\n0.25\n20\n0.35\n30\n0.0\n11\n0.0\n21\n0.7\n31\n0.0\n",
            "0\nTEXT\n8\nA-ANNO-SYMB\n10\n-0.12\n20\n0.80\n30\n0.0\n40\n0.30\n1\nN\n",
            "0\nENDBLK\n8\n0\n",
            "0\nBLOCK\n8\n0\n2\nRC_TITLE_BLOCK\n70\n0\n10\n0.0\n20\n0.0\n30\n0.0\n",
            "0\nLINE\n8\nG-ANNO-TTLB\n10\n0.0\n20\n0.0\n30\n0.0\n11\n914.4\n21\n0.0\n31\n0.0\n",
            "0\nLINE\n8\nG-ANNO-TTLB\n10\n914.4\n20\n0.0\n30\n0.0\n11\n914.4\n21\n609.6\n31\n0.0\n",
            "0\nLINE\n8\nG-ANNO-TTLB\n10\n914.4\n20\n609.6\n30\n0.0\n11\n0.0\n21\n609.6\n31\n0.0\n",
            "0\nLINE\n8\nG-ANNO-TTLB\n10\n0.0\n20\n609.6\n30\n0.0\n11\n0.0\n21\n0.0\n31\n0.0\n",
            "0\nLINE\n8\nG-ANNO-TTLB\n10\n804.4\n20\n0.0\n30\n0.0\n11\n804.4\n21\n609.6\n31\n0.0\n",
            "0\nENDBLK\n8\n0\n",
            "0\nENDSEC\n"
        ));

        dxf.push_str("0\nSECTION\n2\nENTITIES\n");
        dxf.push_str(&entities);
        dxf.push_str("0\nENDSEC\n0\nEOF\n");
        Ok(dxf)
    }

    /// Live 4D Critical Path Method (CPM) forward/backward scheduling + 5D QTO cost takeoff.
    pub fn evaluate_4d_5d_qto(&self) -> Result<Project4D5DReport, WriteError> {
        if let Some(cat) = self.interchange_qto_catalog() {
            validate_interchange_qto_catalog(&cat)?;
        }

        // --- 4D CPM forward & backward pass ---
        let task_map: BTreeMap<u32, &ScheduleTask4DSpec> = self.schedule_tasks_4d.iter().map(|t| (t.id, t)).collect();
        let mut indegree: BTreeMap<u32, usize> = BTreeMap::new();
        let mut successors: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for t in &self.schedule_tasks_4d {
            indegree.insert(t.id, t.predecessor_task_ids.len());
            for &pred in &t.predecessor_task_ids {
                successors.entry(pred).or_default().push(t.id);
            }
        }
        let mut queue: VecDeque<u32> = indegree.iter().filter(|&(_, &deg)| deg == 0).map(|(&id, _)| id).collect();
        let mut topo: Vec<u32> = Vec::with_capacity(self.schedule_tasks_4d.len());
        while let Some(u) = queue.pop_front() {
            topo.push(u);
            if let Some(succs) = successors.get(&u) {
                for &v in succs {
                    if let Some(d) = indegree.get_mut(&v) {
                        *d -= 1;
                        if *d == 0 {
                            queue.push_back(v);
                        }
                    }
                }
            }
        }

        let mut es: BTreeMap<u32, u32> = BTreeMap::new();
        let mut ef: BTreeMap<u32, u32> = BTreeMap::new();
        for &tid in &topo {
            let t = task_map[&tid];
            let pred_max_ef = t.predecessor_task_ids.iter().map(|p| ef[p]).max().unwrap_or(0);
            let early_start = t.start_day.max(pred_max_ef);
            let early_finish = early_start.checked_add(t.duration_days).ok_or_else(|| {
                WriteError::InvalidField(
                    "schedule_task_4d.duration_days",
                    format!("task {} early_finish overflows u32 ({early_start} + {})", t.id, t.duration_days),
                )
            })?;
            es.insert(tid, early_start);
            ef.insert(tid, early_finish);
        }
        let project_duration_days = ef.values().copied().max().unwrap_or(0);

        let mut ls: BTreeMap<u32, u32> = BTreeMap::new();
        let mut lf: BTreeMap<u32, u32> = BTreeMap::new();
        for &tid in topo.iter().rev() {
            let t = task_map[&tid];
            let late_finish = successors.get(&tid).and_then(|s| s.iter().map(|v| ls[v]).min()).unwrap_or(project_duration_days);
            let late_start = late_finish.saturating_sub(t.duration_days);
            lf.insert(tid, late_finish);
            ls.insert(tid, late_start);
        }

        let mut cpm_tasks = Vec::with_capacity(self.schedule_tasks_4d.len());
        let mut critical_task_ids = Vec::new();
        for t in &self.schedule_tasks_4d {
            let e_s = es[&t.id];
            let e_f = ef[&t.id];
            let l_s = ls[&t.id];
            let l_f = lf[&t.id];
            let float = l_s.saturating_sub(e_s);
            let crit = float == 0;
            if crit {
                critical_task_ids.push(t.id);
            }
            cpm_tasks.push(CpmTaskRow {
                task_id: t.id,
                wbs_code: t.wbs_code.clone(),
                name: t.name.clone(),
                duration_days: t.duration_days,
                early_start: e_s,
                early_finish: e_f,
                late_start: l_s,
                late_finish: l_f,
                total_float: float,
                is_critical: crit,
                element_count: t.element_ids.len(),
                percent_complete: t.percent_complete,
            });
        }

        // --- 5D QTO Cost Takeoff ---
        let bar_diam: BTreeMap<u32, f64> = self.rebar_bar_types.iter().map(|b| (b.id, b.bar_diameter_mm)).collect();
        let mut qto_lines = Vec::with_capacity(self.cost_rates.len());
        let mut totals_by_currency: BTreeMap<String, f64> = BTreeMap::new();

        for cr in &self.cost_rates {
            let mut matched_count = 0usize;
            let mut net_qty = 0.0_f64;

            match cr.category {
                CategoryId::Rebar => {
                    for rb in &self.rebars {
                        matched_count += 1;
                        let d_mm = bar_diam.get(&rb.bar_type_id).copied().unwrap_or(16.0);
                        net_qty += match cr.unit {
                            QtoUnit::Each => f64::from(rb.bar_count()),
                            QtoUnit::LinearMeter => rb.total_length_m(),
                            QtoUnit::Kilogram => rb.total_steel_mass_kg(d_mm),
                            QtoUnit::SquareMeter | QtoUnit::CubicMeter => 0.0,
                        };
                    }
                }
                CategoryId::Assembly => {
                    for asm in &self.assemblies {
                        matched_count += 1;
                        net_qty += match cr.unit {
                            QtoUnit::Each => 1.0,
                            QtoUnit::Kilogram => asm.estimated_mass_kg,
                            QtoUnit::LinearMeter | QtoUnit::SquareMeter | QtoUnit::CubicMeter => 0.0,
                        };
                    }
                }
                CategoryId::StructuralConnection => {
                    for _sc in &self.structural_connections {
                        matched_count += 1;
                        net_qty += match cr.unit {
                            QtoUnit::Each => 1.0,
                            _ => 0.0,
                        };
                    }
                }
                CategoryId::Area => {
                    for a in &self.areas {
                        matched_count += 1;
                        net_qty += match cr.unit {
                            QtoUnit::Each => 1.0,
                            QtoUnit::SquareMeter => a.net_area_m2(),
                            _ => 0.0,
                        };
                    }
                }
                _ => {
                    for el in &self.elements {
                        if !el.placed || el.category != cr.category {
                            continue;
                        }
                        matched_count += 1;
                        let dx = (el.bbox.max[0] - el.bbox.min[0]).abs() * METERS_PER_FOOT;
                        let dy = (el.bbox.max[1] - el.bbox.min[1]).abs() * METERS_PER_FOOT;
                        let dz = (el.bbox.max[2] - el.bbox.min[2]).abs() * METERS_PER_FOOT;
                        net_qty += match cr.unit {
                            QtoUnit::Each => 1.0,
                            QtoUnit::LinearMeter => dx.max(dy).max(dz),
                            QtoUnit::SquareMeter => match cr.category {
                                CategoryId::Wall | CategoryId::Door | CategoryId::Window => dx.max(dy) * dz,
                                _ => dx * dy,
                            },
                            QtoUnit::CubicMeter => dx * dy * dz,
                            QtoUnit::Kilogram => 0.0,
                        };
                    }
                }
            }

            let gross_qty = net_qty * (1.0 + cr.waste_factor_pct / 100.0);
            let total_cost = gross_qty * cr.unit_cost;
            if !gross_qty.is_finite() || !total_cost.is_finite() {
                return Err(WriteError::InvalidField(
                    "cost_rate.unit_cost",
                    format!("5D QTO cost calculation overflowed for cost rate {}", cr.id),
                ));
            }
            let curr_total = totals_by_currency.entry(cr.currency.clone()).or_insert(0.0);
            *curr_total += total_cost;
            if !curr_total.is_finite() {
                return Err(WriteError::InvalidField(
                    "cost_rate.currency",
                    format!("5D QTO currency total overflowed for {}", cr.currency),
                ));
            }

            qto_lines.push(QtoCostLineItem {
                cost_rate_id: cr.id,
                classification_code: cr.classification_code.clone(),
                description: cr.description.clone(),
                category: cr.category,
                unit: cr.unit,
                matched_element_count: matched_count,
                net_quantity: net_qty,
                gross_quantity_with_waste: gross_qty,
                unit_cost: cr.unit_cost,
                currency: cr.currency.clone(),
                total_cost,
            });
        }

        Ok(Project4D5DReport { cpm_tasks, project_duration_days, critical_task_ids, qto_lines, totals_by_currency })
    }
}

// ============================================================================
// 4. Binary Codec for `/Global/InterchangeQtoCatalog` (`RCIQ` v1)
// ============================================================================

fn put_u8(buf: &mut Vec<u8>, v: u8) {
    buf.push(v);
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_i64(buf: &mut Vec<u8>, v: i64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_f64(buf: &mut Vec<u8>, v: f64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_str(buf: &mut Vec<u8>, s: &str) {
    put_u32(buf, s.len() as u32);
    buf.extend_from_slice(s.as_bytes());
}

fn put_opt_u32(buf: &mut Vec<u8>, v: Option<u32>) {
    match v {
        Some(x) => {
            put_u8(buf, 1);
            put_u32(buf, x);
        }
        None => put_u8(buf, 0),
    }
}

fn put_vec_u32(buf: &mut Vec<u8>, items: &[u32]) {
    put_u32(buf, items.len() as u32);
    for &x in items {
        put_u32(buf, x);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WriteError> {
        if self.pos.checked_add(n).is_none_or(|end| end > self.data.len()) {
            return Err(WriteError::InvalidField("rciq", "unexpected EOF in InterchangeQtoCatalog".to_string()));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, WriteError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, WriteError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(WriteError::InvalidField("rciq", format!("invalid bool tag {v}"))),
        }
    }

    fn u32(&mut self) -> Result<u32, WriteError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, WriteError> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn f64(&mut self) -> Result<f64, WriteError> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn count(&mut self, field: &'static str, max: usize, min_bytes_per_item: usize) -> Result<usize, WriteError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(WriteError::InvalidField(field, format!("count {n} exceeds cap {max}")));
        }
        if min_bytes_per_item > 0 && n.saturating_mul(min_bytes_per_item) > self.remaining() {
            return Err(WriteError::InvalidField(field, "declared count exceeds remaining payload".to_string()));
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, WriteError> {
        let len = self.count("rciq.str", MAX_STR_LEN, 1)?;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).map(ToString::to_string).map_err(|_| WriteError::InvalidField("rciq.str", "invalid UTF-8".to_string()))
    }

    fn opt_u32(&mut self) -> Result<Option<u32>, WriteError> {
        if self.bool()? { Ok(Some(self.u32()?)) } else { Ok(None) }
    }

    fn vec_u32(&mut self, field: &'static str, max: usize) -> Result<Vec<u32>, WriteError> {
        let n = self.count(field, max, 4)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.u32()?);
        }
        Ok(out)
    }
}

/// Encode an [`InterchangeQtoCatalog`] into gzip-compressed `RCIQ` v1 bytes.
pub fn encode_interchange_qto_catalog(cat: &InterchangeQtoCatalog) -> Result<Vec<u8>, WriteError> {
    validate_interchange_qto_catalog(cat)?;
    let mut raw = Vec::new();
    raw.extend_from_slice(RCIQ_MAGIC);
    put_u32(&mut raw, RCIQ_VERSION);

    put_u32(&mut raw, cat.cost_rates.len() as u32);
    for cr in &cat.cost_rates {
        put_u32(&mut raw, cr.id);
        put_str(&mut raw, &cr.classification_code);
        put_str(&mut raw, &cr.description);
        put_i64(&mut raw, cr.category.as_i64());
        put_u8(&mut raw, cr.unit.to_u8());
        put_f64(&mut raw, cr.unit_cost);
        put_str(&mut raw, &cr.currency);
        put_f64(&mut raw, cr.waste_factor_pct);
    }

    put_u32(&mut raw, cat.schedule_tasks_4d.len() as u32);
    for t in &cat.schedule_tasks_4d {
        put_u32(&mut raw, t.id);
        put_str(&mut raw, &t.wbs_code);
        put_str(&mut raw, &t.name);
        put_opt_u32(&mut raw, t.phase_id);
        put_u32(&mut raw, t.start_day);
        put_u32(&mut raw, t.duration_days);
        put_vec_u32(&mut raw, &t.predecessor_task_ids);
        put_vec_u32(&mut raw, &t.element_ids);
        put_f64(&mut raw, t.percent_complete);
    }

    gzip(&raw)
}

/// Decode gzip-compressed `RCIQ` v1 bytes into a validated [`InterchangeQtoCatalog`].
pub fn decode_interchange_qto_catalog(gz_bytes: &[u8]) -> Result<InterchangeQtoCatalog, WriteError> {
    let mut decoder = GzDecoder::new(gz_bytes);
    let mut raw = Vec::new();
    let limit = (MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES as u64) + 1;
    (&mut decoder).take(limit).read_to_end(&mut raw).map_err(|e| WriteError::InvalidField("rciq", format!("gzip decode failed: {e}")))?;
    if raw.len() > MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "rciq",
            format!("decompressed size exceeds {MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES} bytes"),
        ));
    }

    let mut r = Reader::new(&raw);
    let magic = r.take(4)?;
    if magic != RCIQ_MAGIC {
        return Err(WriteError::InvalidField("rciq", "invalid RCIQ magic".to_string()));
    }
    let ver = r.u32()?;
    if ver != RCIQ_VERSION {
        return Err(WriteError::InvalidField("rciq", format!("unsupported RCIQ version {ver}")));
    }

    let cr_count = r.count("interchange_qto.cost_rates", MAX_COST_RATES, 37)?;
    let mut cost_rates = Vec::with_capacity(cr_count);
    for _ in 0..cr_count {
        let id = r.u32()?;
        let classification_code = r.string()?;
        let description = r.string()?;
        let category = CategoryId::from_i64(r.i64()?);
        let unit = QtoUnit::from_u8(r.u8()?)?;
        let unit_cost = r.f64()?;
        let currency = r.string()?;
        let waste_factor_pct = r.f64()?;
        cost_rates.push(CostRateSpec { id, classification_code, description, category, unit, unit_cost, currency, waste_factor_pct });
    }

    let task_count = r.count("interchange_qto.schedule_tasks_4d", MAX_SCHEDULE_TASKS_4D, 37)?;
    let mut schedule_tasks_4d = Vec::with_capacity(task_count);
    for _ in 0..task_count {
        let id = r.u32()?;
        let wbs_code = r.string()?;
        let name = r.string()?;
        let phase_id = r.opt_u32()?;
        let start_day = r.u32()?;
        let duration_days = r.u32()?;
        let predecessor_task_ids = r.vec_u32("schedule_task_4d.predecessor_task_ids", MAX_PREDECESSORS_PER_TASK)?;
        let element_ids = r.vec_u32("schedule_task_4d.element_ids", MAX_ELEMENTS_PER_TASK)?;
        let percent_complete = r.f64()?;
        schedule_tasks_4d.push(ScheduleTask4DSpec {
            id,
            wbs_code,
            name,
            phase_id,
            start_day,
            duration_days,
            predecessor_task_ids,
            element_ids,
            percent_complete,
        });
    }

    if r.pos != raw.len() {
        return Err(WriteError::InvalidField("rciq", format!("unexpected trailing {} bytes", raw.len() - r.pos)));
    }

    let cat = InterchangeQtoCatalog { cost_rates, schedule_tasks_4d };
    validate_interchange_qto_catalog(&cat)?;
    Ok(cat)
}
