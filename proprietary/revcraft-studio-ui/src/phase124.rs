//! Phase 124 (372 -> 375): Bi-Directional Schedules, Calculated Formula Columns,
//! Multi-Key Grouping/Subtotals/Grand Totals, Atomic Grouped/Itemized Cell Editing with Undo/Redo,
//! and Multi-Layer Material Takeoffs (Physical Densities, ICE v3.0 Embodied Carbon, Net Wall Area,
//! RFC-4180 Formula-Safe CSV Export, and Optional CD Sheet Placement).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use revcraft_cloud_workshare::Role;
use revcraft_rvt_writer::CategoryId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::phase5::{StudioElementMetadata, StudioScheduleExtraMeta, StudioSheetAnnotationRecord};
use crate::{
    StudioCommand, StudioState, ensure_workset_not_locked_by_other, require_studio_role, require_studio_role_with_member_role,
    workset_for_category,
};

const FT_TO_M: f64 = 0.3048;

const MAX_CALC_COLUMNS: usize = 16;
const MAX_FILTERS: usize = 16;
const MAX_FILTER_VALUES: usize = 64;
const MAX_RATE_OVERRIDES: usize = 64;
const MAX_GROUP_KEYS: usize = 4;
const MAX_SORT_KEYS: usize = 4;
const MAX_EXPR_LEN: usize = 256;
const MAX_EXPR_DEPTH: usize = 32;
const MAX_CELL_EDITS: usize = 256;
const MAX_ELEMENT_IDS_PER_EDIT: usize = 512;
const MAX_TEXT_LEN: usize = 128;
const MAX_UNIT_COST_USD: f64 = 1.0e9;
const MAX_ANNOTATIONS_PER_SHEET: usize = 64;

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn category_label(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall => "Wall",
        CategoryId::Floor => "Floor",
        CategoryId::Roof => "Roof",
        CategoryId::Door => "Door",
        CategoryId::Window => "Window",
        CategoryId::StructuralColumn => "StructuralColumn",
        CategoryId::Beam => "Beam",
        CategoryId::StructuralFoundation => "StructuralFoundation",
        CategoryId::Stair => "Stair",
        CategoryId::Railing => "Railing",
        CategoryId::CurtainWallMullion => "CurtainWallMullion",
        CategoryId::CurtainPanel => "CurtainPanel",
        CategoryId::Duct => "Duct",
        CategoryId::Pipe => "Pipe",
        CategoryId::Room => "Room",
        CategoryId::RoomTag => "RoomTag",
        CategoryId::Level => "Level",
        CategoryId::Grid => "Grid",
        CategoryId::Sheet => "Sheet",
        CategoryId::Viewport => "Viewport",
        CategoryId::Dimension => "Dimension",
        CategoryId::Furniture => "Furniture",
        CategoryId::Rebar => "Rebar",
        CategoryId::Topography => "Topography",
        _ => "GenericModel",
    }
}

fn is_non_physical_category(cat: CategoryId) -> bool {
    cat == CategoryId::Room || !crate::is_3d_model_category(cat)
}

fn default_material_for_category(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall => "Concrete & Gypsum Assembly",
        CategoryId::Floor | CategoryId::StructuralFoundation => "Cast-in-Place Concrete",
        CategoryId::Roof => "Insulated Roof Deck",
        CategoryId::Door => "Solid Core Timber",
        CategoryId::Window | CategoryId::CurtainPanel => "Architectural Glass",
        CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::Rebar => "Structural Steel",
        CategoryId::CurtainWallMullion => "Anodized Aluminum",
        CategoryId::Duct => "Galvanized Steel",
        CategoryId::Pipe => "Copper Pipe",
        CategoryId::Stair | CategoryId::Railing => "Architectural Steel",
        _ => "General Assembly",
    }
}

fn default_unit_cost_usd_for_category(cat: CategoryId) -> f64 {
    match cat {
        CategoryId::Wall => 285.0,
        CategoryId::Floor => 210.0,
        CategoryId::Roof => 240.0,
        CategoryId::Door => 650.0,
        CategoryId::Window => 520.0,
        CategoryId::StructuralColumn => 980.0,
        CategoryId::Beam => 920.0,
        CategoryId::StructuralFoundation => 195.0,
        CategoryId::CurtainPanel => 740.0,
        CategoryId::CurtainWallMullion => 480.0,
        CategoryId::Duct => 310.0,
        CategoryId::Pipe => 290.0,
        CategoryId::Stair => 1250.0,
        CategoryId::Railing => 360.0,
        _ => 180.0,
    }
}

fn clean_text(field: &str, raw: &str, max_len: usize, allow_empty: bool) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must not be empty")));
    }
    if trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err((StatusCode::BAD_REQUEST, format!("{field} must be <= {max_len} printable bytes")));
    }
    Ok(trimmed.to_string())
}

fn csv_escape_safe(raw: &str) -> String {
    let trimmed = raw.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    let needs_prefix = raw.starts_with(['\t', '\r', '\n']) || trimmed.starts_with(['=', '+', '-', '@']);
    let neutralized = if needs_prefix { format!("'{raw}") } else { raw.to_string() };
    if neutralized.contains([',', '"', '\n', '\r']) { format!("\"{}\"", neutralized.replace('"', "\"\"")) } else { neutralized }
}

// ---------------------------------------------------------------------------
// Safe Recursive-Descent Formula Evaluator (zero eval, bounded depth, cycle-checked)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    Comma,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

fn tokenize_expr(expr: &str) -> Result<Vec<Tok>, (StatusCode, String)> {
    if expr.len() > MAX_EXPR_LEN {
        return Err((StatusCode::BAD_REQUEST, format!("formula expression exceeds {MAX_EXPR_LEN} bytes")));
    }
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                out.push(Tok::Minus);
                i += 1;
            }
            b'*' => {
                out.push(Tok::Star);
                i += 1;
            }
            b'/' => {
                out.push(Tok::Slash);
                i += 1;
            }
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            b'<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Le);
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    i += 1;
                }
            }
            b'=' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Eq);
                    i += 2;
                } else {
                    return Err((StatusCode::BAD_REQUEST, "use '==' for equality in formula expressions".to_string()));
                }
            }
            b'!' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Ne);
                    i += 2;
                } else {
                    return Err((StatusCode::BAD_REQUEST, "unexpected '!' in formula expression".to_string()));
                }
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                let mut dot_seen = b == b'.';
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_digit() {
                        i += 1;
                    } else if c == b'.' && !dot_seen {
                        dot_seen = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let s = &expr[start..i];
                let n: f64 = s.parse().map_err(|_| (StatusCode::BAD_REQUEST, format!("invalid numeric literal '{s}'")))?;
                if !n.is_finite() {
                    return Err((StatusCode::BAD_REQUEST, format!("non-finite numeric literal '{s}'")));
                }
                out.push(Tok::Num(n));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(expr[start..i].to_string()));
            }
            _ => {
                return Err((StatusCode::BAD_REQUEST, format!("unsupported character '{}' in formula expression", b as char)));
            }
        }
    }
    if out.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "formula expression must not be empty".to_string()));
    }
    Ok(out)
}

fn collect_expr_idents(tokens: &[Tok]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (idx, t) in tokens.iter().enumerate() {
        if let Tok::Ident(name) = t {
            let is_fn = matches!(tokens.get(idx + 1), Some(Tok::LParen));
            if !is_fn {
                out.insert(name.clone());
            }
        }
    }
    out
}

struct ExprParser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    vars: &'a HashMap<String, f64>,
    depth: usize,
    dry_run: bool,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<Tok> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn enter(&mut self) -> Result<(), (StatusCode, String)> {
        self.depth += 1;
        if self.depth > MAX_EXPR_DEPTH {
            return Err((StatusCode::BAD_REQUEST, format!("formula nesting exceeds max depth {MAX_EXPR_DEPTH}")));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_cmp(&mut self) -> Result<f64, (StatusCode, String)> {
        self.enter()?;
        let mut lhs = self.parse_add()?;
        while let Some(op) = self.peek().cloned() {
            let is_cmp = matches!(op, Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge | Tok::Eq | Tok::Ne);
            if !is_cmp {
                break;
            }
            self.bump();
            let rhs = self.parse_add()?;
            let b = match op {
                Tok::Lt => lhs < rhs,
                Tok::Le => lhs <= rhs,
                Tok::Gt => lhs > rhs,
                Tok::Ge => lhs >= rhs,
                Tok::Eq => (lhs - rhs).abs() < 1e-9,
                Tok::Ne => (lhs - rhs).abs() >= 1e-9,
                _ => false,
            };
            lhs = if b { 1.0 } else { 0.0 };
        }
        self.leave();
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<f64, (StatusCode, String)> {
        self.enter()?;
        let mut lhs = self.parse_mul()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Tok::Plus => {
                    self.bump();
                    let rhs = self.parse_mul()?;
                    lhs += rhs;
                }
                Tok::Minus => {
                    self.bump();
                    let rhs = self.parse_mul()?;
                    lhs -= rhs;
                }
                _ => break,
            }
            if !self.dry_run && !lhs.is_finite() {
                self.leave();
                return Err((StatusCode::UNPROCESSABLE_ENTITY, "formula produced non-finite value".to_string()));
            }
        }
        self.leave();
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<f64, (StatusCode, String)> {
        self.enter()?;
        let mut lhs = self.parse_unary()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Tok::Star => {
                    self.bump();
                    let rhs = self.parse_unary()?;
                    if !self.dry_run {
                        lhs *= rhs;
                    }
                }
                Tok::Slash => {
                    self.bump();
                    let rhs = self.parse_unary()?;
                    if !self.dry_run {
                        if rhs.abs() < 1e-12 {
                            self.leave();
                            return Err((StatusCode::UNPROCESSABLE_ENTITY, "formula division by zero".to_string()));
                        }
                        lhs /= rhs;
                    }
                }
                _ => break,
            }
            if !self.dry_run && !lhs.is_finite() {
                self.leave();
                return Err((StatusCode::UNPROCESSABLE_ENTITY, "formula produced non-finite value".to_string()));
            }
        }
        self.leave();
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<f64, (StatusCode, String)> {
        self.enter()?;
        let res = match self.peek() {
            Some(Tok::Minus) => {
                self.bump();
                Ok(-self.parse_unary()?)
            }
            Some(Tok::Plus) => {
                self.bump();
                self.parse_unary()
            }
            _ => self.parse_primary(),
        };
        self.leave();
        res
    }

    fn parse_primary(&mut self) -> Result<f64, (StatusCode, String)> {
        self.enter()?;
        let out = match self.bump() {
            Some(Tok::Num(n)) => Ok(n),
            Some(Tok::LParen) => {
                let v = self.parse_cmp()?;
                if !matches!(self.bump(), Some(Tok::RParen)) {
                    Err((StatusCode::BAD_REQUEST, "missing closing ')' in formula".to_string()))
                } else {
                    Ok(v)
                }
            }
            Some(Tok::Ident(name)) => {
                if matches!(self.peek(), Some(Tok::LParen)) {
                    self.bump();
                    let lower = name.to_ascii_lowercase();
                    if lower == "if" {
                        let cond = self.parse_cmp()?;
                        if !matches!(self.bump(), Some(Tok::Comma)) {
                            self.leave();
                            return Err((StatusCode::BAD_REQUEST, "if() requires 3 arguments".to_string()));
                        }
                        let prev_dry = self.dry_run;
                        self.dry_run = prev_dry || cond == 0.0;
                        let then_v = self.parse_cmp();
                        self.dry_run = prev_dry;
                        let then_v = then_v?;
                        if !matches!(self.bump(), Some(Tok::Comma)) {
                            self.leave();
                            return Err((StatusCode::BAD_REQUEST, "if() requires 3 arguments".to_string()));
                        }
                        self.dry_run = prev_dry || cond != 0.0;
                        let else_v = self.parse_cmp();
                        self.dry_run = prev_dry;
                        let else_v = else_v?;
                        if !matches!(self.bump(), Some(Tok::RParen)) {
                            Err((StatusCode::BAD_REQUEST, "missing closing ')' for function if".to_string()))
                        } else {
                            Ok(if cond != 0.0 { then_v } else { else_v })
                        }
                    } else {
                        let mut args = Vec::new();
                        if !matches!(self.peek(), Some(Tok::RParen)) {
                            loop {
                                args.push(self.parse_cmp()?);
                                if matches!(self.peek(), Some(Tok::Comma)) {
                                    self.bump();
                                } else {
                                    break;
                                }
                            }
                        }
                        if !matches!(self.bump(), Some(Tok::RParen)) {
                            Err((StatusCode::BAD_REQUEST, format!("missing closing ')' for function {name}")))
                        } else {
                            match lower.as_str() {
                                "min" if args.len() == 2 => Ok(args[0].min(args[1])),
                                "max" if args.len() == 2 => Ok(args[0].max(args[1])),
                                "abs" if args.len() == 1 => Ok(args[0].abs()),
                                "round" if args.len() == 1 => Ok(args[0].round()),
                                _ => Err((StatusCode::BAD_REQUEST, format!("unknown function or bad arity: {name}({})", args.len()))),
                            }
                        }
                    }
                } else if let Some(&v) = self.vars.get(&name) {
                    Ok(v)
                } else {
                    Err((StatusCode::BAD_REQUEST, format!("unknown formula identifier '{name}'")))
                }
            }
            _ => Err((StatusCode::BAD_REQUEST, "unexpected token in formula expression".to_string())),
        };
        self.leave();
        out
    }
}

fn eval_tokens(tokens: &[Tok], vars: &HashMap<String, f64>) -> Result<f64, (StatusCode, String)> {
    let mut p = ExprParser { tokens, pos: 0, vars, depth: 0, dry_run: false };
    let v = p.parse_cmp()?;
    if p.pos != tokens.len() {
        return Err((StatusCode::BAD_REQUEST, "trailing tokens in formula expression".to_string()));
    }
    if !v.is_finite() {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "formula produced non-finite value".to_string()));
    }
    Ok(v)
}

// ---------------------------------------------------------------------------
// Request & Response Schemas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalculatedColumnSpec {
    pub name: String,
    pub expression: String,
    #[serde(default)]
    pub unit_label: Option<String>,
    #[serde(default)]
    pub aggregate: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleFilterRule {
    pub field: String,
    pub op: String,
    pub value: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSortRule {
    pub field: String,
    #[serde(default)]
    pub descending: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluateScheduleRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub levels: Vec<String>,
    #[serde(default)]
    pub filters: Vec<ScheduleFilterRule>,
    #[serde(default)]
    pub group_by: Vec<String>,
    #[serde(default)]
    pub sort_by: Vec<ScheduleSortRule>,
    #[serde(default = "default_true")]
    pub itemize_every_instance: bool,
    #[serde(default)]
    pub calculated_columns: Vec<CalculatedColumnSpec>,
    #[serde(default)]
    pub include_csv: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct NumericAggSummary {
    pub count: usize,
    pub sum: f64,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleRowOutput {
    pub element_id: Option<u32>,
    pub element_ids: Vec<u32>,
    pub instance_count: usize,
    pub category: String,
    pub name: String,
    pub mark: String,
    pub level: String,
    pub material: String,
    pub fire_rating: String,
    pub comments: String,
    pub width_m: f64,
    pub depth_m: f64,
    pub height_m: f64,
    pub length_m: f64,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub unit_cost_usd: f64,
    pub calculated: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleGroupSubtotal {
    pub group_key: String,
    pub row_count: usize,
    pub instance_count: usize,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub calculated: BTreeMap<String, NumericAggSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleGrandTotals {
    pub row_count: usize,
    pub instance_count: usize,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub calculated: BTreeMap<String, NumericAggSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleQualityAudit {
    pub blank_cells: usize,
    pub duplicate_marks: usize,
    pub zero_or_negative_quantities: usize,
    pub excluded_non_physical_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvaluateScheduleResponse {
    pub title: String,
    pub itemize_every_instance: bool,
    pub rows: Vec<ScheduleRowOutput>,
    pub groups: Vec<ScheduleGroupSubtotal>,
    pub grand_totals: ScheduleGrandTotals,
    pub quality_audit: ScheduleQualityAudit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCellEditItem {
    pub element_ids: Vec<u32>,
    pub field: String,
    pub value: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditScheduleCellsRequest {
    pub edits: Vec<ScheduleCellEditItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EditScheduleCellsResponse {
    pub updated_element_ids: Vec<u32>,
    pub edits_applied: usize,
    pub did_change: bool,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialTakeoffRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub levels: Vec<String>,
    #[serde(default)]
    pub group_by: Option<String>,
    #[serde(default)]
    pub material_rate_overrides_usd_per_m3: BTreeMap<String, f64>,
    #[serde(default)]
    pub include_csv: bool,
    #[serde(default)]
    pub place_on_sheet_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialTakeoffRow {
    pub group_key: String,
    pub material: String,
    pub element_count: usize,
    pub density_kg_m3: f64,
    pub embodied_carbon_factor_kgco2e_per_kg: f64,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub mass_kg: f64,
    pub embodied_carbon_kgco2e: f64,
    pub unit_rate_usd_per_m3: f64,
    pub extended_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialTakeoffGrandTotals {
    pub element_count: Option<usize>,
    pub area_m2: f64,
    pub volume_m3: f64,
    pub mass_kg: f64,
    pub embodied_carbon_kgco2e: f64,
    pub extended_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialTakeoffResponse {
    pub title: String,
    pub group_by: String,
    pub excluded_non_physical_count: usize,
    pub total_opening_deduction_area_m2: f64,
    pub rows: Vec<MaterialTakeoffRow>,
    pub grand_totals: MaterialTakeoffGrandTotals,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placed_on_sheet_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placed_annotation_id: Option<u32>,
}

// ---------------------------------------------------------------------------
// Snapshot & Geometry Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ElementSnapshot {
    id: u32,
    category: CategoryId,
    name: String,
    bbox_min_m: [f64; 3],
    bbox_max_m: [f64; 3],
    meta: StudioElementMetadata,
    extra: StudioScheduleExtraMeta,
    compound_assembly: Option<crate::phase127::CompoundAssemblyRecord>,
    wall_opening_deduction_m2: f64,
}

fn bbox_is_finite(min: [f64; 3], max: [f64; 3]) -> bool {
    min.iter().all(|v| v.is_finite()) && max.iter().all(|v| v.is_finite())
}

fn snapshot_elements_from_refs(
    w: &revcraft_rvt_writer::RvtWriter,
    cat: &crate::phase5::StudioCatalog,
    include_compound: bool,
) -> Vec<ElementSnapshot> {
    let mut wall_openings_by_host: HashMap<u32, f64> = HashMap::new();
    for wo in cat.wall_openings.values() {
        let area = if wo.area_m2.is_finite() && wo.area_m2 > 0.0 {
            wo.area_m2
        } else {
            let calc = wo.width_m.max(0.0) * wo.height_m.max(0.0);
            if calc.is_finite() { calc } else { 0.0 }
        };
        if area > 0.0 {
            *wall_openings_by_host.entry(wo.host_element_id).or_insert(0.0) += area;
        }
    }
    let mut out = Vec::with_capacity(w.elements.len());
    for e in &w.elements {
        if !e.placed {
            continue;
        }
        let meta = cat.element_meta.get(&e.id).cloned().unwrap_or_default();
        let extra = cat.schedule_extra_meta.get(&e.id).cloned().unwrap_or_default();
        let name = extra
            .name_override
            .clone()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| meta.type_id.and_then(|tid| cat.families.get(&tid)).map(|f| f.name.clone()))
            .unwrap_or_else(|| format!("{} #{}", category_label(e.category), e.id));
        let bbox_min_m = [e.bbox.min[0] * FT_TO_M, e.bbox.min[1] * FT_TO_M, e.bbox.min[2] * FT_TO_M];
        let bbox_max_m = [e.bbox.max[0] * FT_TO_M, e.bbox.max[1] * FT_TO_M, e.bbox.max[2] * FT_TO_M];
        let compound_assembly = if include_compound {
            cat.element_compound_assignments.get(&e.id).and_then(|aid| cat.compound_assemblies.get(aid)).cloned()
        } else {
            None
        };
        let wall_opening_deduction_m2 = wall_openings_by_host.get(&e.id).copied().unwrap_or(0.0);
        out.push(ElementSnapshot {
            id: e.id,
            category: e.category,
            name,
            bbox_min_m,
            bbox_max_m,
            meta,
            extra,
            compound_assembly,
            wall_opening_deduction_m2,
        });
    }
    out
}

fn snapshot_elements(state: &StudioState, include_compound: bool) -> Result<Vec<ElementSnapshot>, (StatusCode, String)> {
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let cat = state.catalog.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;
    Ok(snapshot_elements_from_refs(&w, &cat, include_compound))
}

fn opening_area_on_wall(opening: &ElementSnapshot, wall: &ElementSnapshot) -> f64 {
    if !bbox_is_finite(opening.bbox_min_m, opening.bbox_max_m) || !bbox_is_finite(wall.bbox_min_m, wall.bbox_max_m) {
        return 0.0;
    }
    let w_dx = (wall.bbox_max_m[0] - wall.bbox_min_m[0]).abs();
    let w_dy = (wall.bbox_max_m[1] - wall.bbox_min_m[1]).abs();
    let span_along_wall = if w_dx >= w_dy {
        (opening.bbox_max_m[0].min(wall.bbox_max_m[0]) - opening.bbox_min_m[0].max(wall.bbox_min_m[0])).max(0.0)
    } else {
        (opening.bbox_max_m[1].min(wall.bbox_max_m[1]) - opening.bbox_min_m[1].max(wall.bbox_min_m[1])).max(0.0)
    };
    let z_overlap = (opening.bbox_max_m[2].min(wall.bbox_max_m[2]) - opening.bbox_min_m[2].max(wall.bbox_min_m[2])).max(0.0);
    let area = span_along_wall * z_overlap;
    if area.is_finite() && area > 0.0 { area } else { 0.0 }
}

fn resolve_wall_openings_from_snaps(snaps: &[ElementSnapshot]) -> (BTreeMap<u32, f64>, Vec<(u32, u32)>) {
    let mut wall_by_id: HashMap<u32, &ElementSnapshot> = HashMap::new();
    let mut walls: Vec<&ElementSnapshot> = Vec::new();
    let mut map: BTreeMap<u32, f64> = BTreeMap::new();
    let mut filled_pairs: Vec<(u32, u32)> = Vec::new();
    let mut seen_fillers: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();

    for s in snaps {
        if s.category == CategoryId::Wall && bbox_is_finite(s.bbox_min_m, s.bbox_max_m) {
            wall_by_id.insert(s.id, s);
            walls.push(s);
            if s.wall_opening_deduction_m2 > 0.0 {
                *map.entry(s.id).or_insert(0.0) += s.wall_opening_deduction_m2;
            }
        }
    }
    walls.sort_by(|a, b| a.bbox_min_m[0].total_cmp(&b.bbox_min_m[0]).then_with(|| a.id.cmp(&b.id)));

    const SPATIAL_TOL_M: f64 = 0.05;
    const MIN_OVERLAP_M: f64 = 0.05;
    const MIN_THICK_OVERLAP_M: f64 = 1e-3;

    for s in snaps {
        if !matches!(s.category, CategoryId::Door | CategoryId::Window) {
            continue;
        }
        if !bbox_is_finite(s.bbox_min_m, s.bbox_max_m) {
            continue;
        }
        if let Some(host_id) = s.meta.host_wall_id {
            if let Some(&wall) = wall_by_id.get(&host_id) {
                let opening_area = opening_area_on_wall(s, wall);
                if opening_area > 0.0 {
                    *map.entry(host_id).or_insert(0.0) += opening_area;
                    if seen_fillers.insert(s.id) {
                        filled_pairs.push((host_id, s.id));
                    }
                }
            }
            continue;
        }
        // Unlinked Door/Window: sweep-and-prune match to single best spatially intersecting wall.
        let mut best: Option<(u32, f64, &ElementSnapshot)> = None;
        for &w in &walls {
            if w.bbox_min_m[0] - SPATIAL_TOL_M > s.bbox_max_m[0] {
                break;
            }
            if w.bbox_max_m[0] + SPATIAL_TOL_M < s.bbox_min_m[0] {
                continue;
            }
            let ox = (s.bbox_max_m[0].min(w.bbox_max_m[0] + SPATIAL_TOL_M) - s.bbox_min_m[0].max(w.bbox_min_m[0] - SPATIAL_TOL_M)).max(0.0);
            let oy = (s.bbox_max_m[1].min(w.bbox_max_m[1] + SPATIAL_TOL_M) - s.bbox_min_m[1].max(w.bbox_min_m[1] - SPATIAL_TOL_M)).max(0.0);
            let oz = (s.bbox_max_m[2].min(w.bbox_max_m[2]) - s.bbox_min_m[2].max(w.bbox_min_m[2])).max(0.0);
            let w_dx = (w.bbox_max_m[0] - w.bbox_min_m[0]).abs();
            let w_dy = (w.bbox_max_m[1] - w.bbox_min_m[1]).abs();
            let (long_ov, thick_ov) = if w_dx >= w_dy { (ox, oy) } else { (oy, ox) };
            if long_ov > MIN_OVERLAP_M && thick_ov > MIN_THICK_OVERLAP_M && oz > MIN_OVERLAP_M {
                let vol = ox * oy * oz;
                let better = match best {
                    None => true,
                    Some((best_id, best_vol, _)) => vol > best_vol + 1e-9 || ((vol - best_vol).abs() <= 1e-9 && w.id < best_id),
                };
                if better {
                    best = Some((w.id, vol, w));
                }
            }
        }
        if let Some((host_id, _, wall)) = best {
            let opening_area = opening_area_on_wall(s, wall);
            if opening_area > 0.0 {
                *map.entry(host_id).or_insert(0.0) += opening_area;
                if seen_fillers.insert(s.id) {
                    filled_pairs.push((host_id, s.id));
                }
            }
        }
    }

    // Enforce IFC4 WR22 non-negative net quantities: clamp each wall's deduction to [0.0, gross_face_area].
    for (&wall_id, ded) in &mut map {
        if let Some(&w) = wall_by_id.get(&wall_id) {
            let w_dx = (w.bbox_max_m[0] - w.bbox_min_m[0]).abs();
            let w_dy = (w.bbox_max_m[1] - w.bbox_min_m[1]).abs();
            let w_dz = (w.bbox_max_m[2] - w.bbox_min_m[2]).abs();
            let gross_face = w_dx.max(w_dy) * w_dz;
            if gross_face.is_finite() && gross_face > 0.0 {
                *ded = if ded.is_finite() { ded.clamp(0.0, gross_face) } else { gross_face };
            } else {
                *ded = 0.0;
            }
        } else {
            *ded = 0.0;
        }
    }
    filled_pairs.sort_unstable();
    filled_pairs.dedup();
    (map, filled_pairs)
}

fn compute_hosted_opening_area_by_wall(snaps: &[ElementSnapshot]) -> BTreeMap<u32, f64> {
    resolve_wall_openings_from_snaps(snaps).0
}

/// Shared opening-deduction + host-to-filling resolver for IFC4 export enrichment (Wave 3),
/// guaranteeing IFC4 `Qto_WallBaseQuantities` (`NetSideArea`, `NetVolume`) and `IfcOpeningElement`
/// relationships match `revcraft_material_takeoff` exactly.
pub(crate) fn resolve_wall_openings_for_ifc(
    w: &revcraft_rvt_writer::RvtWriter,
    cat: &crate::phase5::StudioCatalog,
) -> (BTreeMap<u32, f64>, Vec<(u32, u32)>) {
    let snaps = snapshot_elements_from_refs(w, cat, false);
    resolve_wall_openings_from_snaps(&snaps)
}

fn element_dimensions(s: &ElementSnapshot, hosted_opening_area: f64) -> (f64, f64, f64, f64, f64, f64) {
    let dx = (s.bbox_max_m[0] - s.bbox_min_m[0]).abs();
    let dy = (s.bbox_max_m[1] - s.bbox_min_m[1]).abs();
    let dz = (s.bbox_max_m[2] - s.bbox_min_m[2]).abs();
    let length = dx.max(dy);
    let thickness = dx.min(dy);
    let gross_vol = dx * dy * dz;
    let area = match s.category {
        CategoryId::Wall => (length * dz - hosted_opening_area).max(0.0),
        CategoryId::Door | CategoryId::Window | CategoryId::CurtainPanel => length * dz,
        _ => dx * dy,
    };
    let net_vol = if matches!(s.category, CategoryId::Wall) && hosted_opening_area > 0.0 {
        (gross_vol - hosted_opening_area * thickness).max(0.0)
    } else {
        gross_vol
    };
    (round4(dx), round4(dy), round4(dz), round4(length), round4(area), round4(net_vol))
}

fn row_field_string(row: &ScheduleRowOutput, field: &str) -> String {
    match field.to_ascii_lowercase().as_str() {
        "category" => row.category.clone(),
        "name" => row.name.clone(),
        "mark" => row.mark.clone(),
        "level" | "level_name" => row.level.clone(),
        "material" => row.material.clone(),
        "fire_rating" => row.fire_rating.clone(),
        "comments" => row.comments.clone(),
        _ => String::new(),
    }
}

fn row_field_number(row: &ScheduleRowOutput, field: &str) -> Option<f64> {
    if let Some(&v) = row.calculated.get(field) {
        return Some(v);
    }
    let lower = field.to_ascii_lowercase();
    if let Some((_, &v)) = row.calculated.iter().find(|(k, _)| k.to_ascii_lowercase() == lower) {
        return Some(v);
    }
    match lower.as_str() {
        "width" | "width_m" => Some(row.width_m),
        "depth" | "depth_m" => Some(row.depth_m),
        "height" | "height_m" => Some(row.height_m),
        "length" | "length_m" => Some(row.length_m),
        "area" | "area_m2" => Some(row.area_m2),
        "volume" | "volume_m3" => Some(row.volume_m3),
        "unitcost" | "unit_cost" | "unit_cost_usd" => Some(row.unit_cost_usd),
        "count" | "instance_count" => Some(row.instance_count as f64),
        _ => None,
    }
}

fn matches_filter(row: &ScheduleRowOutput, rule: &ScheduleFilterRule) -> Result<bool, (StatusCode, String)> {
    let op = rule.op.trim().to_ascii_lowercase();
    if let Some(num) = row_field_number(row, &rule.field) {
        let target =
            rule.value.as_f64().ok_or_else(|| (StatusCode::BAD_REQUEST, format!("numeric filter '{}' requires a number", rule.field)))?;
        if !target.is_finite() {
            return Err((StatusCode::BAD_REQUEST, "filter value must be finite".to_string()));
        }
        return match op.as_str() {
            "eq" | "==" => Ok((num - target).abs() < 1e-6),
            "ne" | "!=" => Ok((num - target).abs() >= 1e-6),
            "gt" | ">" => Ok(num > target),
            "gte" | ">=" => Ok(num >= target),
            "lt" | "<" => Ok(num < target),
            "lte" | "<=" => Ok(num <= target),
            _ => Err((StatusCode::BAD_REQUEST, format!("unsupported numeric filter op '{op}'"))),
        };
    }
    let lhs = row_field_string(row, &rule.field).to_ascii_lowercase();
    let rhs = rule
        .value
        .as_str()
        .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("string filter '{}' requires a string", rule.field)))?
        .to_ascii_lowercase();
    match op.as_str() {
        "eq" | "==" => Ok(lhs == rhs),
        "ne" | "!=" => Ok(lhs != rhs),
        "contains" => Ok(lhs.contains(&rhs)),
        "starts_with" => Ok(lhs.starts_with(&rhs)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unsupported string filter op '{op}'"))),
    }
}

fn compute_agg(values: &[f64]) -> NumericAggSummary {
    if values.is_empty() {
        return NumericAggSummary { count: 0, sum: 0.0, avg: 0.0, min: 0.0, max: 0.0 };
    }
    let mut sum = 0.0;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in values {
        sum += v;
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
    }
    NumericAggSummary {
        count: values.len(),
        sum: round4(sum),
        avg: round4(sum / values.len() as f64),
        min: round4(min_v),
        max: round4(max_v),
    }
}

const KNOWN_BASE_VARS: &[&str] = &["width", "depth", "height", "length", "area", "volume", "quantity", "unitcost", "count"];
const ALLOWED_GROUP_BY_FIELDS: &[&str] = &["category", "name", "mark", "level", "level_name", "material", "fire_rating", "comments"];

struct CalcColumnPlan {
    name: String,
    tokens: Vec<Tok>,
    aggregate: String,
    unit_label: Option<String>,
}

fn validate_filter_strings(field_name: &str, items: &[String]) -> Result<HashSet<String>, (StatusCode, String)> {
    if items.len() > MAX_FILTER_VALUES {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_FILTER_VALUES} {field_name} filter values allowed")));
    }
    let mut set = HashSet::with_capacity(items.len());
    for item in items {
        let cleaned = clean_text(field_name, item, 128, false)?;
        set.insert(cleaned.to_ascii_lowercase());
    }
    Ok(set)
}

fn topological_sort_calculated(cols: &[CalculatedColumnSpec]) -> Result<Vec<CalcColumnPlan>, (StatusCode, String)> {
    if cols.len() > MAX_CALC_COLUMNS {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_CALC_COLUMNS} calculated columns allowed")));
    }
    let mut seen_names = HashSet::new();
    let mut parsed: Vec<(CalcColumnPlan, BTreeSet<String>)> = Vec::with_capacity(cols.len());
    for c in cols {
        let name = clean_text("calculated column name", &c.name, 64, false)?;
        if !name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') || name.chars().next().is_none_or(|ch| ch.is_ascii_digit()) {
            return Err((StatusCode::BAD_REQUEST, format!("calculated column name '{name}' must be a valid identifier")));
        }
        if !seen_names.insert(name.clone()) {
            return Err((StatusCode::BAD_REQUEST, format!("duplicate calculated column '{name}'")));
        }
        let aggregate = match &c.aggregate {
            Some(agg) => {
                let a = agg.trim().to_ascii_lowercase();
                if !matches!(a.as_str(), "sum" | "avg" | "min" | "max" | "count" | "none") {
                    return Err((StatusCode::BAD_REQUEST, format!("unsupported aggregate '{agg}'")));
                }
                a
            }
            None => "sum".to_string(),
        };
        let unit_label = match &c.unit_label {
            Some(u) => {
                let cleaned = clean_text("calculated column unit_label", u, 32, true)?;
                if cleaned.is_empty() { None } else { Some(cleaned) }
            }
            None => None,
        };
        let tokens = tokenize_expr(&c.expression)?;
        let idents = collect_expr_idents(&tokens);
        parsed.push((CalcColumnPlan { name, tokens, aggregate, unit_label }, idents));
    }

    let calc_set: HashSet<&str> = parsed.iter().map(|(p, _)| p.name.as_str()).collect();
    let calc_set_lower: HashSet<String> = calc_set.iter().map(|n| n.to_ascii_lowercase()).collect();
    let mut in_deg: HashMap<String, usize> = HashMap::new();
    let mut edges: HashMap<String, Vec<String>> = HashMap::new();
    for (plan, idents) in &parsed {
        in_deg.entry(plan.name.clone()).or_insert(0);
        for dep in idents {
            let dep_low = dep.to_ascii_lowercase();
            if !KNOWN_BASE_VARS.contains(&dep_low.as_str()) && !calc_set_lower.contains(&dep_low) {
                return Err((StatusCode::BAD_REQUEST, format!("unknown identifier '{dep}' in calculated column '{}'", plan.name)));
            }
            if calc_set.contains(dep.as_str()) {
                *in_deg.entry(plan.name.clone()).or_insert(0) += 1;
                edges.entry(dep.clone()).or_default().push(plan.name.clone());
            }
        }
    }

    let mut queue: Vec<String> =
        parsed.iter().filter(|(p, _)| in_deg.get(&p.name).copied().unwrap_or(0) == 0).map(|(p, _)| p.name.clone()).collect();
    let mut ordered_names = Vec::with_capacity(parsed.len());
    while let Some(curr) = queue.first().cloned() {
        queue.remove(0);
        ordered_names.push(curr.clone());
        if let Some(nexts) = edges.get(&curr) {
            for nxt in nexts {
                if let Some(d) = in_deg.get_mut(nxt) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        queue.push(nxt.clone());
                    }
                }
            }
        }
    }

    if ordered_names.len() != parsed.len() {
        return Err((StatusCode::BAD_REQUEST, "cyclic dependency detected in calculated_columns".to_string()));
    }

    let mut by_name: HashMap<String, CalcColumnPlan> = parsed.into_iter().map(|(plan, _)| (plan.name.clone(), plan)).collect();
    Ok(ordered_names.into_iter().filter_map(|n| by_name.remove(&n)).collect())
}

fn evaluate_schedule_sync(
    snaps: Vec<ElementSnapshot>,
    req: EvaluateScheduleRequest,
) -> Result<EvaluateScheduleResponse, (StatusCode, String)> {
    let title = match &req.title {
        Some(t) => clean_text("title", t, MAX_TEXT_LEN, false)?,
        None => "Bi-Directional BIM Schedule".to_string(),
    };
    if req.filters.len() > MAX_FILTERS {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_FILTERS} filters allowed")));
    }
    if req.group_by.len() > MAX_GROUP_KEYS {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_GROUP_KEYS} group_by keys allowed")));
    }
    if req.sort_by.len() > MAX_SORT_KEYS {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_SORT_KEYS} sort_by keys allowed")));
    }

    for g in &req.group_by {
        let low = g.trim().to_ascii_lowercase();
        if !ALLOWED_GROUP_BY_FIELDS.contains(&low.as_str()) {
            return Err((StatusCode::BAD_REQUEST, format!("unsupported group_by field '{g}'")));
        }
    }

    let calc_plan = topological_sort_calculated(&req.calculated_columns)?;
    let cat_filter = validate_filter_strings("categories", &req.categories)?;
    let lvl_filter = validate_filter_strings("levels", &req.levels)?;
    let hosted_openings = compute_hosted_opening_area_by_wall(&snaps);

    let mut excluded_non_physical_count = 0usize;
    let mut base_rows: Vec<ScheduleRowOutput> = Vec::new();
    let mut mark_counts: HashMap<String, usize> = HashMap::new();
    let mut blank_cells = 0usize;
    let mut zero_or_negative_quantities = 0usize;

    for s in &snaps {
        if is_non_physical_category(s.category) {
            excluded_non_physical_count += 1;
            continue;
        }
        let cat_name = category_label(s.category).to_string();
        if !cat_filter.is_empty() && !cat_filter.contains(&cat_name.to_ascii_lowercase()) {
            continue;
        }
        let level_name = if s.meta.level_name.trim().is_empty() { "Level 1".to_string() } else { s.meta.level_name.trim().to_string() };
        if !lvl_filter.is_empty() && !lvl_filter.contains(&level_name.to_ascii_lowercase()) {
            continue;
        }

        let opening_area = hosted_openings.get(&s.id).copied().unwrap_or(0.0);
        let (width_m, depth_m, height_m, length_m, area_m2, volume_m3) = element_dimensions(s, opening_area);
        let unit_cost_usd = s.meta.unit_cost_override_usd.unwrap_or_else(|| default_unit_cost_usd_for_category(s.category));
        let material = s
            .extra
            .material_override
            .clone()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| default_material_for_category(s.category).to_string());
        let mark = s.meta.mark.trim().to_string();
        let fire_rating = s.extra.fire_rating.trim().to_string();
        let comments = s.meta.comments.trim().to_string();

        let mut vars: HashMap<String, f64> = HashMap::new();
        vars.insert("Width".to_string(), width_m);
        vars.insert("Depth".to_string(), depth_m);
        vars.insert("Height".to_string(), height_m);
        vars.insert("Length".to_string(), length_m);
        vars.insert("Area".to_string(), area_m2);
        vars.insert("Volume".to_string(), volume_m3);
        vars.insert("Quantity".to_string(), volume_m3.max(area_m2));
        vars.insert("UnitCost".to_string(), unit_cost_usd);
        vars.insert("Count".to_string(), 1.0);

        let mut calculated = BTreeMap::new();
        for col in &calc_plan {
            let val = round4(eval_tokens(&col.tokens, &vars)?);
            vars.insert(col.name.clone(), val);
            calculated.insert(col.name.clone(), val);
        }

        let row = ScheduleRowOutput {
            element_id: Some(s.id),
            element_ids: vec![s.id],
            instance_count: 1,
            category: cat_name,
            name: s.name.clone(),
            mark,
            level: level_name,
            material,
            fire_rating,
            comments,
            width_m,
            depth_m,
            height_m,
            length_m,
            area_m2,
            volume_m3,
            unit_cost_usd: round2(unit_cost_usd),
            calculated,
        };

        let mut keep = true;
        for f in &req.filters {
            if !matches_filter(&row, f)? {
                keep = false;
                break;
            }
        }
        if !keep {
            continue;
        }

        if row.mark.is_empty() {
            blank_cells += 1;
        } else {
            *mark_counts.entry(row.mark.clone()).or_insert(0) += 1;
        }
        if row.fire_rating.is_empty() {
            blank_cells += 1;
        }
        if row.comments.is_empty() {
            blank_cells += 1;
        }
        if row.area_m2 <= 0.0 || row.volume_m3 <= 0.0 {
            zero_or_negative_quantities += 1;
        }
        base_rows.push(row);
    }

    let duplicate_marks = mark_counts.values().filter(|&&c| c > 1).count();

    // Compute grand totals from pre-collapse instance rows so count/avg/min/max are instance-accurate
    let mut gt_area = 0.0;
    let mut gt_vol = 0.0;
    let gt_inst = base_rows.len();
    let mut gt_calc_vals: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for r in &base_rows {
        gt_area += r.area_m2;
        gt_vol += r.volume_m3;
        for (ck, &cv) in &r.calculated {
            gt_calc_vals.entry(ck.clone()).or_default().push(cv);
        }
    }
    let gt_calc: BTreeMap<String, NumericAggSummary> = gt_calc_vals.into_iter().map(|(k, v)| (k, compute_agg(&v))).collect();

    // Group rows by group_by keys
    let mut grouped_map: BTreeMap<String, Vec<ScheduleRowOutput>> = BTreeMap::new();
    for r in base_rows {
        let gkey = if req.group_by.is_empty() {
            "All Elements".to_string()
        } else {
            req.group_by.iter().map(|k| row_field_string(&r, k)).collect::<Vec<_>>().join(" / ")
        };
        grouped_map.entry(gkey).or_default().push(r);
    }

    let mut groups: Vec<ScheduleGroupSubtotal> = Vec::new();
    let mut final_rows: Vec<ScheduleRowOutput> = Vec::new();

    for (gkey, mut members) in grouped_map {
        // Compute group subtotals over the underlying instances
        let mut g_area = 0.0;
        let mut g_vol = 0.0;
        let mut g_calc_vals: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for m in &members {
            g_area += m.area_m2;
            g_vol += m.volume_m3;
            for (ck, &cv) in &m.calculated {
                g_calc_vals.entry(ck.clone()).or_default().push(cv);
            }
        }
        let g_calc_summary: BTreeMap<String, NumericAggSummary> = g_calc_vals.into_iter().map(|(k, v)| (k, compute_agg(&v))).collect();
        groups.push(ScheduleGroupSubtotal {
            group_key: gkey.clone(),
            row_count: if req.itemize_every_instance { members.len() } else { 1 },
            instance_count: members.len(),
            area_m2: round4(g_area),
            volume_m3: round4(g_vol),
            calculated: g_calc_summary.clone(),
        });

        if req.itemize_every_instance {
            final_rows.append(&mut members);
        } else if let Some(first) = members.first() {
            let merge_str = |f: fn(&ScheduleRowOutput) -> &str| -> String {
                let v0 = f(first);
                if members.iter().all(|m| f(m) == v0) { v0.to_string() } else { "<varies>".to_string() }
            };
            let element_ids: Vec<u32> = members.iter().filter_map(|m| m.element_id).collect();
            let n = members.len() as f64;
            let avg_uc = members.iter().map(|m| m.unit_cost_usd).sum::<f64>() / n;
            let mut collapsed_calc = BTreeMap::new();
            for col in &calc_plan {
                let agg_val = g_calc_summary.get(&col.name).map_or(0.0, |agg| match col.aggregate.as_str() {
                    "avg" => agg.avg,
                    "min" => agg.min,
                    "max" => agg.max,
                    "count" => agg.count as f64,
                    "none" => 0.0,
                    _ => agg.sum,
                });
                collapsed_calc.insert(col.name.clone(), round4(agg_val));
            }
            final_rows.push(ScheduleRowOutput {
                element_id: None,
                element_ids,
                instance_count: members.len(),
                category: merge_str(|m| &m.category),
                name: merge_str(|m| &m.name),
                mark: merge_str(|m| &m.mark),
                level: merge_str(|m| &m.level),
                material: merge_str(|m| &m.material),
                fire_rating: merge_str(|m| &m.fire_rating),
                comments: merge_str(|m| &m.comments),
                width_m: round4(members.iter().map(|m| m.width_m).sum::<f64>() / n),
                depth_m: round4(members.iter().map(|m| m.depth_m).sum::<f64>() / n),
                height_m: round4(members.iter().map(|m| m.height_m).sum::<f64>() / n),
                length_m: round4(members.iter().map(|m| m.length_m).sum::<f64>()),
                area_m2: round4(g_area),
                volume_m3: round4(g_vol),
                unit_cost_usd: round2(avg_uc),
                calculated: collapsed_calc,
            });
        }
    }

    // Apply sort_by rules
    if !req.sort_by.is_empty() {
        final_rows.sort_by(|a, b| {
            for rule in &req.sort_by {
                let ord = if let (Some(na), Some(nb)) = (row_field_number(a, &rule.field), row_field_number(b, &rule.field)) {
                    na.total_cmp(&nb)
                } else {
                    row_field_string(a, &rule.field).cmp(&row_field_string(b, &rule.field))
                };
                if ord != std::cmp::Ordering::Equal {
                    return if rule.descending { ord.reverse() } else { ord };
                }
            }
            a.element_id.cmp(&b.element_id)
        });
    }

    let csv = if req.include_csv {
        let mut lines = Vec::with_capacity(final_rows.len() + 1);
        let mut header = vec![
            "ElementIds".to_string(),
            "Count".to_string(),
            "Category".to_string(),
            "Name".to_string(),
            "Mark".to_string(),
            "Level".to_string(),
            "Material".to_string(),
            "FireRating".to_string(),
            "Comments".to_string(),
            "Area_m2".to_string(),
            "Volume_m3".to_string(),
            "UnitCost_USD".to_string(),
        ];
        for col in &calc_plan {
            if let Some(u) = &col.unit_label {
                header.push(format!("{} ({u})", col.name));
            } else {
                header.push(col.name.clone());
            }
        }
        lines.push(header.iter().map(|h| csv_escape_safe(h)).collect::<Vec<_>>().join(","));
        for r in &final_rows {
            let ids_s = r.element_ids.iter().map(u32::to_string).collect::<Vec<_>>().join(";");
            let mut cols = vec![
                csv_escape_safe(&ids_s),
                r.instance_count.to_string(),
                csv_escape_safe(&r.category),
                csv_escape_safe(&r.name),
                csv_escape_safe(&r.mark),
                csv_escape_safe(&r.level),
                csv_escape_safe(&r.material),
                csv_escape_safe(&r.fire_rating),
                csv_escape_safe(&r.comments),
                format!("{:.4}", r.area_m2),
                format!("{:.4}", r.volume_m3),
                format!("{:.2}", r.unit_cost_usd),
            ];
            for col in &calc_plan {
                let v = r.calculated.get(&col.name).copied().unwrap_or(0.0);
                cols.push(format!("{v:.4}"));
            }
            lines.push(cols.join(","));
        }
        Some(lines.join("\n"))
    } else {
        None
    };

    Ok(EvaluateScheduleResponse {
        title,
        itemize_every_instance: req.itemize_every_instance,
        rows: final_rows.clone(),
        groups,
        grand_totals: ScheduleGrandTotals {
            row_count: final_rows.len(),
            instance_count: gt_inst,
            area_m2: round4(gt_area),
            volume_m3: round4(gt_vol),
            calculated: gt_calc,
        },
        quality_audit: ScheduleQualityAudit { blank_cells, duplicate_marks, zero_or_negative_quantities, excluded_non_physical_count },
        csv,
    })
}

// ---------------------------------------------------------------------------
// Material Takeoff Engine (Physical Densities + ICE v3.0 Embodied Carbon)
// ---------------------------------------------------------------------------

struct MaterialLayerSpec {
    material: String,
    volume_fraction: f64,
    thickness_m: Option<f64>,
    density_kg_m3: f64,
    carbon_kgco2e_per_kg: f64,
    default_rate_usd_per_m3: f64,
}

fn has_token(low: &str, token: &str) -> bool {
    low.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| t == token)
}

fn material_carbon_and_rate(material_name: &str) -> (f64, f64) {
    let low = material_name.to_ascii_lowercase();
    // Explicit air-space phrases first (never match "Air-Entrained Concrete" or "Airtight Membrane").
    if low.contains("air gap") || low.contains("air cavity") || low.contains("air space") || has_token(&low, "airspace") {
        (0.0, 0.0)
    } else if low.contains("mineral wool")
        || low.contains("stone wool")
        || has_token(&low, "rockwool")
        || has_token(&low, "fiberglass")
        || has_token(&low, "batt")
    {
        (1.28, 180.0)
    } else if low.contains("insul")
        || has_token(&low, "xps")
        || has_token(&low, "eps")
        || has_token(&low, "polyiso")
        || has_token(&low, "foam")
    {
        (1.86, 220.0)
    } else if has_token(&low, "membrane")
        || has_token(&low, "vapor")
        || has_token(&low, "barrier")
        || has_token(&low, "waterproof")
        || has_token(&low, "epdm")
        || has_token(&low, "tpo")
        || has_token(&low, "bitumen")
    {
        (2.50, 450.0)
    } else if has_token(&low, "oak")
        || has_token(&low, "hardwood")
        || has_token(&low, "flooring")
        || has_token(&low, "cedar")
        || has_token(&low, "pine")
        || has_token(&low, "timber")
        || has_token(&low, "wood")
        || has_token(&low, "plywood")
        || has_token(&low, "osb")
        || has_token(&low, "clt")
    {
        (0.45, 780.0)
    } else if has_token(&low, "galvanized") {
        (2.03, 1420.0)
    } else if has_token(&low, "copper") {
        (2.71, 3200.0)
    } else if has_token(&low, "steel") || has_token(&low, "rebar") {
        (1.55, 1650.0)
    } else if has_token(&low, "aluminum") || has_token(&low, "aluminium") {
        (6.67, 2900.0)
    } else if has_token(&low, "glass") || has_token(&low, "glazing") {
        (1.44, 1280.0)
    } else if has_token(&low, "cmu") || low.contains("concrete masonry") || low.contains("cinder block") || low.contains("concrete block") {
        (0.15, 260.0)
    } else if has_token(&low, "brick") || has_token(&low, "masonry") {
        (0.24, 420.0)
    } else if has_token(&low, "sandstone") || has_token(&low, "limestone") || has_token(&low, "granite") || has_token(&low, "stone") {
        (0.08, 680.0)
    } else if has_token(&low, "gypsum") || has_token(&low, "drywall") || has_token(&low, "plaster") || has_token(&low, "stucco") {
        (0.39, 340.0)
    } else if has_token(&low, "tile") || has_token(&low, "ceramic") || has_token(&low, "porcelain") {
        (0.74, 520.0)
    } else if has_token(&low, "concrete") || has_token(&low, "mortar") || has_token(&low, "screed") {
        (0.13, 185.0)
    } else if has_token(&low, "air") || has_token(&low, "cavity") || has_token(&low, "gap") || has_token(&low, "void") {
        (0.0, 0.0)
    } else {
        (0.20, 250.0)
    }
}

fn material_layers_for_element(s: &ElementSnapshot) -> Vec<MaterialLayerSpec> {
    if let Some(override_mat) = s.extra.material_override.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        let low = override_mat.to_ascii_lowercase();
        let (mat, dens, carb, rate) = if low.contains("galvanized") {
            ("Galvanized Steel", 7850.0, 2.03, 1420.0)
        } else if low.contains("copper") {
            ("Copper", 8960.0, 2.71, 3200.0)
        } else if low.contains("steel") {
            ("Structural Steel", 7850.0, 1.55, 1650.0)
        } else if low.contains("glass") {
            ("Architectural Glass", 2500.0, 1.44, 1280.0)
        } else if low.contains("aluminum") || low.contains("aluminium") {
            ("Anodized Aluminum", 2700.0, 6.67, 2900.0)
        } else if low.contains("timber") || low.contains("wood") {
            ("Engineered Timber", 550.0, 0.45, 780.0)
        } else if low.contains("gypsum") {
            ("Gypsum Wallboard", 800.0, 0.39, 340.0)
        } else if low.contains("insul") {
            ("Rigid Insulation", 35.0, 1.86, 220.0)
        } else {
            ("Concrete", 2400.0, 0.13, 185.0)
        };
        return vec![MaterialLayerSpec {
            material: mat.to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: dens,
            carbon_kgco2e_per_kg: carb,
            default_rate_usd_per_m3: rate,
        }];
    }

    if let Some(asm) = &s.compound_assembly {
        let mut specs = Vec::with_capacity(asm.layers.len());
        for layer in &asm.layers {
            if !layer.thickness_mm.is_finite() || layer.thickness_mm <= 0.0 {
                continue;
            }
            let mat_name = if layer.material_name.trim().is_empty() { layer.name.trim() } else { layer.material_name.trim() };
            if mat_name.is_empty() {
                continue;
            }
            let dens = if layer.density_kg_m3.is_finite() && layer.density_kg_m3 >= 0.0 { layer.density_kg_m3 } else { 0.0 };
            let (carb, rate) = material_carbon_and_rate(mat_name);
            specs.push(MaterialLayerSpec {
                material: mat_name.to_string(),
                volume_fraction: 0.0,
                thickness_m: Some(layer.thickness_mm / 1000.0),
                density_kg_m3: dens,
                carbon_kgco2e_per_kg: carb,
                default_rate_usd_per_m3: rate,
            });
        }
        if !specs.is_empty() {
            return specs;
        }
    }

    match s.category {
        CategoryId::Wall => vec![
            MaterialLayerSpec {
                material: "Concrete".to_string(),
                volume_fraction: 0.65,
                thickness_m: None,
                density_kg_m3: 2400.0,
                carbon_kgco2e_per_kg: 0.13,
                default_rate_usd_per_m3: 185.0,
            },
            MaterialLayerSpec {
                material: "Gypsum Wallboard".to_string(),
                volume_fraction: 0.20,
                thickness_m: None,
                density_kg_m3: 800.0,
                carbon_kgco2e_per_kg: 0.39,
                default_rate_usd_per_m3: 340.0,
            },
            MaterialLayerSpec {
                material: "Rigid Insulation".to_string(),
                volume_fraction: 0.15,
                thickness_m: None,
                density_kg_m3: 35.0,
                carbon_kgco2e_per_kg: 1.86,
                default_rate_usd_per_m3: 220.0,
            },
        ],
        CategoryId::Floor | CategoryId::StructuralFoundation => vec![MaterialLayerSpec {
            material: "Concrete".to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: 2400.0,
            carbon_kgco2e_per_kg: 0.13,
            default_rate_usd_per_m3: 185.0,
        }],
        CategoryId::Roof => vec![
            MaterialLayerSpec {
                material: "Concrete".to_string(),
                volume_fraction: 0.55,
                thickness_m: None,
                density_kg_m3: 2400.0,
                carbon_kgco2e_per_kg: 0.13,
                default_rate_usd_per_m3: 185.0,
            },
            MaterialLayerSpec {
                material: "Rigid Insulation".to_string(),
                volume_fraction: 0.45,
                thickness_m: None,
                density_kg_m3: 35.0,
                carbon_kgco2e_per_kg: 1.86,
                default_rate_usd_per_m3: 220.0,
            },
        ],
        CategoryId::Window | CategoryId::CurtainPanel => vec![
            MaterialLayerSpec {
                material: "Architectural Glass".to_string(),
                volume_fraction: 0.75,
                thickness_m: None,
                density_kg_m3: 2500.0,
                carbon_kgco2e_per_kg: 1.44,
                default_rate_usd_per_m3: 1280.0,
            },
            MaterialLayerSpec {
                material: "Anodized Aluminum".to_string(),
                volume_fraction: 0.25,
                thickness_m: None,
                density_kg_m3: 2700.0,
                carbon_kgco2e_per_kg: 6.67,
                default_rate_usd_per_m3: 2900.0,
            },
        ],
        CategoryId::Door => vec![MaterialLayerSpec {
            material: "Engineered Timber".to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: 550.0,
            carbon_kgco2e_per_kg: 0.45,
            default_rate_usd_per_m3: 780.0,
        }],
        CategoryId::StructuralColumn | CategoryId::Beam | CategoryId::Stair | CategoryId::Railing | CategoryId::Rebar => {
            vec![MaterialLayerSpec {
                material: "Structural Steel".to_string(),
                volume_fraction: 1.0,
                thickness_m: None,
                density_kg_m3: 7850.0,
                carbon_kgco2e_per_kg: 1.55,
                default_rate_usd_per_m3: 1650.0,
            }]
        }
        CategoryId::CurtainWallMullion => vec![MaterialLayerSpec {
            material: "Anodized Aluminum".to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: 2700.0,
            carbon_kgco2e_per_kg: 6.67,
            default_rate_usd_per_m3: 2900.0,
        }],
        CategoryId::Duct => vec![MaterialLayerSpec {
            material: "Galvanized Steel".to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: 7850.0,
            carbon_kgco2e_per_kg: 2.03,
            default_rate_usd_per_m3: 1420.0,
        }],
        CategoryId::Pipe => vec![MaterialLayerSpec {
            material: "Copper".to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: 8960.0,
            carbon_kgco2e_per_kg: 2.71,
            default_rate_usd_per_m3: 3200.0,
        }],
        _ => vec![MaterialLayerSpec {
            material: "Concrete".to_string(),
            volume_fraction: 1.0,
            thickness_m: None,
            density_kg_m3: 2400.0,
            carbon_kgco2e_per_kg: 0.13,
            default_rate_usd_per_m3: 185.0,
        }],
    }
}

fn evaluate_material_takeoff_sync(
    snaps: Vec<ElementSnapshot>,
    req: &MaterialTakeoffRequest,
) -> Result<MaterialTakeoffResponse, (StatusCode, String)> {
    let title = match &req.title {
        Some(t) => clean_text("title", t, MAX_TEXT_LEN, false)?,
        None => "Project Material Takeoff".to_string(),
    };
    let group_by = req.group_by.as_deref().unwrap_or("material").trim().to_ascii_lowercase();
    if !matches!(group_by.as_str(), "material" | "category" | "level") {
        return Err((StatusCode::BAD_REQUEST, "group_by must be one of: material, category, level".to_string()));
    }
    if req.material_rate_overrides_usd_per_m3.len() > MAX_RATE_OVERRIDES {
        return Err((StatusCode::BAD_REQUEST, format!("at most {MAX_RATE_OVERRIDES} material_rate_overrides_usd_per_m3 allowed")));
    }
    let mut rate_overrides_lower: HashMap<String, f64> = HashMap::with_capacity(req.material_rate_overrides_usd_per_m3.len());
    for (mat_name, &rate) in &req.material_rate_overrides_usd_per_m3 {
        let cleaned = clean_text("material_rate_overrides key", mat_name, 64, false)?;
        if !rate.is_finite() || rate < 0.0 || rate > MAX_UNIT_COST_USD {
            return Err((StatusCode::BAD_REQUEST, format!("invalid material rate override for '{mat_name}'")));
        }
        rate_overrides_lower.insert(cleaned.to_ascii_lowercase(), rate);
    }

    let cat_filter = validate_filter_strings("categories", &req.categories)?;
    let lvl_filter = validate_filter_strings("levels", &req.levels)?;
    let hosted_openings = compute_hosted_opening_area_by_wall(&snaps);

    #[derive(Default)]
    struct Acc {
        display_group_key: String,
        material: String,
        element_ids: BTreeSet<u32>,
        density_kg_m3: f64,
        carbon_factor: f64,
        rate_usd_m3: f64,
        area_m2: f64,
        volume_m3: f64,
        mass_kg: f64,
        carbon_kgco2e: f64,
        cost_usd: f64,
    }

    let mut buckets: BTreeMap<String, Acc> = BTreeMap::new();
    let mut all_counted_ids: BTreeSet<u32> = BTreeSet::new();
    let mut unique_area_m2 = 0.0;
    let mut total_opening_deduction_area_m2 = 0.0;
    let mut excluded_non_physical_count = 0usize;

    for s in &snaps {
        if is_non_physical_category(s.category) {
            excluded_non_physical_count += 1;
            continue;
        }
        let cat_name = category_label(s.category);
        if !cat_filter.is_empty() && !cat_filter.contains(&cat_name.to_ascii_lowercase()) {
            continue;
        }
        let level_name = if s.meta.level_name.trim().is_empty() { "Level 1" } else { s.meta.level_name.trim() };
        if !lvl_filter.is_empty() && !lvl_filter.contains(&level_name.to_ascii_lowercase()) {
            continue;
        }
        all_counted_ids.insert(s.id);
        let opening_area = hosted_openings.get(&s.id).copied().unwrap_or(0.0);
        if s.category == CategoryId::Wall {
            total_opening_deduction_area_m2 += opening_area;
        }
        let (_, _, _, _, area_m2, net_vol_m3) = element_dimensions(s, opening_area);
        unique_area_m2 += area_m2;
        let is_layered_planar = matches!(
            s.category,
            CategoryId::Wall | CategoryId::Floor | CategoryId::Roof | CategoryId::Ceiling | CategoryId::StructuralFoundation
        );
        let layers = material_layers_for_element(s);
        let mut seen_area_keys: BTreeSet<String> = BTreeSet::new();
        for layer in layers {
            let l_vol = match layer.thickness_m {
                Some(t_m) if is_layered_planar => area_m2 * t_m,
                _ => net_vol_m3 * layer.volume_fraction,
            };
            let l_area = area_m2;
            let l_mass = l_vol * layer.density_kg_m3;
            let l_carbon = l_mass * layer.carbon_kgco2e_per_kg;
            let mat_lower = layer.material.to_ascii_lowercase();
            let rate = rate_overrides_lower.get(&mat_lower).copied().unwrap_or(layer.default_rate_usd_per_m3);
            let l_cost = l_vol * rate;

            let (key, display_group_key) = match group_by.as_str() {
                "category" => (format!("{} :: {mat_lower}", cat_name.to_ascii_lowercase()), format!("{cat_name} :: {}", layer.material)),
                "level" => (format!("{} :: {mat_lower}", level_name.to_ascii_lowercase()), format!("{level_name} :: {}", layer.material)),
                _ => (mat_lower, layer.material.clone()),
            };
            let first_area_for_elem = seen_area_keys.insert(key.clone());
            let entry = buckets.entry(key).or_insert_with(|| Acc {
                display_group_key,
                material: layer.material.clone(),
                density_kg_m3: layer.density_kg_m3,
                carbon_factor: layer.carbon_kgco2e_per_kg,
                rate_usd_m3: rate,
                ..Default::default()
            });
            entry.element_ids.insert(s.id);
            if first_area_for_elem {
                entry.area_m2 += l_area;
            }
            entry.volume_m3 += l_vol;
            entry.mass_kg += l_mass;
            entry.carbon_kgco2e += l_carbon;
            entry.cost_usd += l_cost;
        }
    }

    let mut rows = Vec::with_capacity(buckets.len());
    let mut gt_vol = 0.0;
    let mut gt_mass = 0.0;
    let mut gt_carbon = 0.0;
    let mut gt_cost = 0.0;

    for (_gkey, acc) in buckets {
        let vol = round4(acc.volume_m3);
        let mass = round2(acc.mass_kg);
        let carbon = round2(acc.carbon_kgco2e);
        let cost = round2(acc.cost_usd);
        let eff_density = if acc.volume_m3 > 1e-9 { round2(acc.mass_kg / acc.volume_m3) } else { acc.density_kg_m3 };
        let eff_carbon = if acc.mass_kg > 1e-9 { (acc.carbon_kgco2e / acc.mass_kg * 1000.0).round() / 1000.0 } else { acc.carbon_factor };
        let eff_rate = if acc.volume_m3 > 1e-9 { round2(acc.cost_usd / acc.volume_m3) } else { round2(acc.rate_usd_m3) };
        let area = round4(acc.area_m2);
        gt_vol += vol;
        gt_mass += mass;
        gt_carbon += carbon;
        gt_cost += cost;
        rows.push(MaterialTakeoffRow {
            group_key: acc.display_group_key,
            material: acc.material,
            element_count: acc.element_ids.len(),
            density_kg_m3: eff_density,
            embodied_carbon_factor_kgco2e_per_kg: eff_carbon,
            area_m2: area,
            volume_m3: vol,
            mass_kg: mass,
            embodied_carbon_kgco2e: carbon,
            unit_rate_usd_per_m3: eff_rate,
            extended_cost_usd: cost,
        });
    }

    let csv = if req.include_csv {
        let mut lines = Vec::with_capacity(rows.len() + 1);
        lines.push(
            "GroupKey,Material,ElementCount,Density_kg_m3,Area_m2,Volume_m3,Mass_kg,EmbodiedCarbon_kgCO2e,UnitRate_USD_m3,ExtendedCost_USD"
                .to_string(),
        );
        for r in &rows {
            lines.push(format!(
                "{},{},{},{:.1},{:.4},{:.4},{:.2},{:.2},{:.2},{:.2}",
                csv_escape_safe(&r.group_key),
                csv_escape_safe(&r.material),
                r.element_count,
                r.density_kg_m3,
                r.area_m2,
                r.volume_m3,
                r.mass_kg,
                r.embodied_carbon_kgco2e,
                r.unit_rate_usd_per_m3,
                r.extended_cost_usd,
            ));
        }
        Some(lines.join("\n"))
    } else {
        None
    };

    Ok(MaterialTakeoffResponse {
        title,
        group_by: group_by.clone(),
        excluded_non_physical_count,
        total_opening_deduction_area_m2: round4(total_opening_deduction_area_m2),
        rows,
        grand_totals: MaterialTakeoffGrandTotals {
            // Per revit-quantity-takeoff rule #4: do NOT sum element counts or areas across shared multi-layer materials!
            element_count: if group_by == "material" { None } else { Some(all_counted_ids.len()) },
            area_m2: round4(unique_area_m2),
            volume_m3: round4(gt_vol),
            mass_kg: round2(gt_mass),
            embodied_carbon_kgco2e: round2(gt_carbon),
            extended_cost_usd: round2(gt_cost),
        },
        csv,
        placed_on_sheet_id: None,
        placed_annotation_id: None,
    })
}

// ---------------------------------------------------------------------------
// Core Inner Handlers (Shared by HTTP + MCP Tools 373-375)
// ---------------------------------------------------------------------------

pub(crate) async fn evaluate_bidirectional_schedule_inner(
    state: &StudioState,
    req: EvaluateScheduleRequest,
) -> Result<EvaluateScheduleResponse, (StatusCode, String)> {
    let snaps = snapshot_elements(state, false)?;
    tokio::task::spawn_blocking(move || evaluate_schedule_sync(snaps, req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "schedule evaluation worker failed".to_string()))?
}

pub(crate) fn edit_bidirectional_schedule_inner(
    state: &StudioState,
    actor: &str,
    req: EditScheduleCellsRequest,
) -> Result<EditScheduleCellsResponse, (StatusCode, String)> {
    if req.edits.is_empty() || req.edits.len() > MAX_CELL_EDITS {
        return Err((StatusCode::BAD_REQUEST, format!("edits must contain 1..={MAX_CELL_EDITS} items")));
    }

    // Pre-validate all edits before touching any lock
    #[derive(Clone)]
    enum ParsedFieldEdit {
        Mark(String),
        Level(String),
        Comments(String),
        FireRating(String),
        Material(Option<String>),
        UnitCost(Option<f64>),
        Name(String),
    }

    let mut validated: Vec<(Vec<u32>, ParsedFieldEdit)> = Vec::with_capacity(req.edits.len());
    for item in &req.edits {
        if item.element_ids.is_empty() || item.element_ids.len() > MAX_ELEMENT_IDS_PER_EDIT {
            return Err((StatusCode::BAD_REQUEST, format!("each edit must target 1..={MAX_ELEMENT_IDS_PER_EDIT} element_ids")));
        }
        let field = item.field.trim().to_ascii_lowercase();
        let parsed = match field.as_str() {
            "mark" => {
                let s = item.value.as_str().ok_or_else(|| (StatusCode::BAD_REQUEST, "mark value must be a string".to_string()))?;
                ParsedFieldEdit::Mark(clean_text("mark", s, MAX_TEXT_LEN, true)?)
            }
            "level" | "level_name" => {
                let s = item.value.as_str().ok_or_else(|| (StatusCode::BAD_REQUEST, "level value must be a string".to_string()))?;
                ParsedFieldEdit::Level(clean_text("level", s, MAX_TEXT_LEN, false)?)
            }
            "comments" => {
                let s = item.value.as_str().ok_or_else(|| (StatusCode::BAD_REQUEST, "comments value must be a string".to_string()))?;
                ParsedFieldEdit::Comments(clean_text("comments", s, MAX_TEXT_LEN, true)?)
            }
            "fire_rating" => {
                let s = item.value.as_str().ok_or_else(|| (StatusCode::BAD_REQUEST, "fire_rating value must be a string".to_string()))?;
                ParsedFieldEdit::FireRating(clean_text("fire_rating", s, MAX_TEXT_LEN, true)?)
            }
            "material" => {
                if item.value.is_null() {
                    ParsedFieldEdit::Material(None)
                } else {
                    let s = item
                        .value
                        .as_str()
                        .ok_or_else(|| (StatusCode::BAD_REQUEST, "material value must be a string or null".to_string()))?;
                    let c = clean_text("material", s, MAX_TEXT_LEN, true)?;
                    ParsedFieldEdit::Material(if c.is_empty() { None } else { Some(c) })
                }
            }
            "unit_cost" | "unit_cost_usd" => {
                if item.value.is_null() {
                    ParsedFieldEdit::UnitCost(None)
                } else {
                    let v = item
                        .value
                        .as_f64()
                        .ok_or_else(|| (StatusCode::BAD_REQUEST, "unit_cost value must be a finite number or null".to_string()))?;
                    if !v.is_finite() || v < 0.0 || v > MAX_UNIT_COST_USD {
                        return Err((StatusCode::BAD_REQUEST, format!("unit_cost must be in 0..={MAX_UNIT_COST_USD}")));
                    }
                    ParsedFieldEdit::UnitCost(Some(round2(v)))
                }
            }
            "name" => {
                let s = item.value.as_str().ok_or_else(|| (StatusCode::BAD_REQUEST, "name value must be a string".to_string()))?;
                ParsedFieldEdit::Name(clean_text("name", s, MAX_TEXT_LEN, false)?)
            }
            _ => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "unsupported editable schedule field '{}' (allowed: mark, level, comments, fire_rating, material, unit_cost, name)",
                        item.field
                    ),
                ));
            }
        };
        validated.push((item.element_ids.clone(), parsed));
    }

    // Acquire canonical lock order: writer -> history -> catalog
    let w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
    let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

    // Verify all target elements exist and collect discipline worksets inside held write locks (zero-TOCTOU)
    let elem_index: HashMap<u32, (usize, CategoryId)> = w.elements.iter().enumerate().map(|(i, e)| (e.id, (i, e.category))).collect();
    let mut touched_ids: BTreeSet<u32> = BTreeSet::new();
    let mut touched_worksets: BTreeSet<&'static str> = BTreeSet::new();
    for (ids, _) in &validated {
        for &eid in ids {
            let Some(&(_, cat_id)) = elem_index.get(&eid) else {
                return Err((StatusCode::NOT_FOUND, format!("element {eid} not found")));
            };
            touched_ids.insert(eid);
            touched_worksets.insert(workset_for_category(cat_id));
        }
    }
    for ws in &touched_worksets {
        ensure_workset_not_locked_by_other(state, actor, ws)?;
    }

    // Snapshot before-state for atomic Undo/Redo
    let mut before_meta: HashMap<u32, Option<StudioElementMetadata>> = HashMap::new();
    let mut before_extra: HashMap<u32, Option<StudioScheduleExtraMeta>> = HashMap::new();
    for &eid in &touched_ids {
        before_meta.insert(eid, cat.element_meta.get(&eid).cloned());
        before_extra.insert(eid, cat.schedule_extra_meta.get(&eid).cloned());
    }

    // Apply all edits atomically
    let mut edits_applied = 0usize;
    for (ids, edit) in validated {
        for eid in ids {
            match &edit {
                ParsedFieldEdit::Name(new_name) => {
                    let entry = cat.schedule_extra_meta.entry(eid).or_default();
                    entry.name_override = Some(new_name.clone());
                    edits_applied += 1;
                }
                ParsedFieldEdit::FireRating(v) => {
                    let entry = cat.schedule_extra_meta.entry(eid).or_default();
                    entry.fire_rating = v.clone();
                    edits_applied += 1;
                }
                ParsedFieldEdit::Material(v) => {
                    if v.is_some() {
                        let entry = cat.schedule_extra_meta.entry(eid).or_default();
                        entry.material_override = v.clone();
                    } else if let Some(entry) = cat.schedule_extra_meta.get_mut(&eid) {
                        entry.material_override = None;
                    }
                    edits_applied += 1;
                }
                ParsedFieldEdit::UnitCost(v) => {
                    if v.is_some() {
                        let entry = cat.element_meta.entry(eid).or_default();
                        entry.unit_cost_override_usd = *v;
                    } else if let Some(entry) = cat.element_meta.get_mut(&eid) {
                        entry.unit_cost_override_usd = None;
                    }
                    edits_applied += 1;
                }
                _ => {
                    let entry = cat.element_meta.entry(eid).or_default();
                    match &edit {
                        ParsedFieldEdit::Mark(v) => entry.mark = v.clone(),
                        ParsedFieldEdit::Level(v) => entry.level_name = v.clone(),
                        ParsedFieldEdit::Comments(v) => entry.comments = v.clone(),
                        ParsedFieldEdit::UnitCost(_)
                        | ParsedFieldEdit::FireRating(_)
                        | ParsedFieldEdit::Material(_)
                        | ParsedFieldEdit::Name(_) => {}
                    }
                    edits_applied += 1;
                }
            }
        }
    }

    let mut meta_changes = Vec::new();
    let mut extra_changes = Vec::new();
    for &eid in &touched_ids {
        let cat_id = elem_index.get(&eid).map(|&(_, c)| c).unwrap_or(CategoryId::Wall);
        let prev_m = before_meta.remove(&eid).flatten();
        let next_m = cat.element_meta.get(&eid).cloned();
        let meta_changed = serde_json::to_string(&prev_m).ok() != serde_json::to_string(&next_m).ok();
        if meta_changed {
            meta_changes.push((eid, cat_id, prev_m, next_m));
        }
        let prev_x = before_extra.remove(&eid).flatten();
        let next_x = cat.schedule_extra_meta.get(&eid).cloned();
        if prev_x != next_x {
            extra_changes.push((eid, cat_id, prev_x, next_x));
        }
    }

    let did_change = !meta_changes.is_empty() || !extra_changes.is_empty();
    if did_change {
        hist.push_undo(StudioCommand::ScheduleMetadataBatchUpdated { changes: meta_changes, extra_changes });
    }
    let (undo_depth, redo_depth) = (hist.undo_stack.len(), hist.redo_stack.len());
    drop(cat);
    drop(hist);
    drop(w);

    if did_change {
        state.emit_studio_event(
            "schedule_cells_edited",
            actor,
            touched_ids.iter().next().copied(),
            Some(format!("Edited {} elements via bi-directional schedule", touched_ids.len())),
        );
    }

    Ok(EditScheduleCellsResponse {
        updated_element_ids: touched_ids.into_iter().collect(),
        edits_applied,
        did_change,
        undo_depth,
        redo_depth,
    })
}

pub(crate) async fn material_takeoff_inner(
    state: &StudioState,
    actor: &str,
    role: Role,
    req: MaterialTakeoffRequest,
) -> Result<MaterialTakeoffResponse, (StatusCode, String)> {
    if req.place_on_sheet_id.is_some() && !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required to place material takeoff on a sheet".to_string()));
    }
    let snaps = snapshot_elements(state, true)?;
    let req_clone = req.clone();
    let mut res = tokio::task::spawn_blocking(move || evaluate_material_takeoff_sync(snaps, &req_clone))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "material takeoff worker failed".to_string()))??;

    if let Some(sheet_id) = req.place_on_sheet_id {
        let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let mut hist = state.history.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "history lock poisoned".to_string()))?;
        let mut cat = state.catalog.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "catalog lock poisoned".to_string()))?;

        let sheet_rec = cat.sheets.get(&sheet_id).cloned().ok_or_else(|| (StatusCode::NOT_FOUND, format!("sheet {sheet_id} not found")))?;
        ensure_workset_not_locked_by_other(state, actor, &sheet_rec.workset)?;
        if sheet_rec.annotations.len() >= MAX_ANNOTATIONS_PER_SHEET {
            return Err((StatusCode::BAD_REQUEST, format!("sheet already has the maximum of {MAX_ANNOTATIONS_PER_SHEET} annotations")));
        }

        let next_ann_id = sheet_rec.annotations.iter().map(|a| a.id).max().unwrap_or(0) + 1;
        let summary_label = format!(
            "{} | Vol {:.2}m3 | Mass {:.0}kg | CO2e {:.0}kg | ${:.0}",
            res.title,
            res.grand_totals.volume_m3,
            res.grand_totals.mass_kg,
            res.grand_totals.embodied_carbon_kgco2e,
            res.grand_totals.extended_cost_usd
        );
        let box_w = 180.0_f64.min((sheet_rec.width_mm - 40.0).max(40.0));
        let box_h = 36.0_f64.min((sheet_rec.height_mm - 40.0).max(20.0));
        let anchor_x = 20.0_f64.min((sheet_rec.width_mm - box_w).max(5.0));
        let anchor_y = 20.0_f64.min((sheet_rec.height_mm - box_h).max(5.0));

        let ann_rec = StudioSheetAnnotationRecord {
            id: next_ann_id,
            viewport_id: None,
            kind: "schedule_table".to_string(),
            label: summary_label,
            reference_detail: Some("MT-1".to_string()),
            reference_sheet: Some(sheet_rec.sheet_number.clone()),
            revision_seq: None,
            target_element_id: None,
            target_sheet_id: Some(sheet_id),
            target_viewport_id: None,
            anchor_mm: [round2(anchor_x), round2(anchor_y)],
            end_mm: None,
            box_mm: Some([round2(anchor_x), round2(anchor_y), round2(box_w), round2(box_h)]),
        };

        if let Some(rec_mut) = cat.sheets.get_mut(&sheet_id) {
            rec_mut.annotations.push(ann_rec.clone());
        }
        hist.push_undo(StudioCommand::SheetAnnotationCreated {
            sheet_id,
            sheet_element_id: sheet_rec.sheet_element_id,
            workset: sheet_rec.workset.clone(),
            record: ann_rec,
        });
        let _ = &mut *w;
        drop(cat);
        drop(hist);
        drop(w);

        state.emit_studio_event(
            "sheet_updated",
            actor,
            Some(sheet_id),
            Some(format!("Placed material takeoff '{}' on sheet {}", res.title, sheet_id)),
        );
        res.placed_on_sheet_id = Some(sheet_id);
        res.placed_annotation_id = Some(next_ann_id);
    }

    Ok(res)
}

// ---------------------------------------------------------------------------
// HTTP Route Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn api_evaluate_bidirectional_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Result<Json<EvaluateScheduleResponse>, (StatusCode, String)> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let req: EvaluateScheduleRequest =
        serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid schedule evaluate request: {e}")))?;
    let res = evaluate_bidirectional_schedule_inner(&state, req).await?;
    Ok(Json(res))
}

pub(crate) async fn api_edit_bidirectional_schedule(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Result<Json<EditScheduleCellsResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let req: EditScheduleCellsRequest =
        serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid schedule edit request: {e}")))?;
    let res = edit_bidirectional_schedule_inner(&state, &principal.user, req)?;
    Ok(Json(res))
}

pub(crate) async fn api_material_takeoff(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Result<Json<MaterialTakeoffResponse>, (StatusCode, String)> {
    let (principal, role) = require_studio_role_with_member_role(&state, &headers, Role::Viewer)?;
    let req: MaterialTakeoffRequest =
        serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid material takeoff request: {e}")))?;
    let res = material_takeoff_inner(&state, &principal.user, role, req).await?;
    Ok(Json(res))
}

// ---------------------------------------------------------------------------
// MCP Tool Dispatchers (Tools 373-375)
// ---------------------------------------------------------------------------

pub(crate) async fn mcp_schedule_evaluate(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: EvaluateScheduleRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_schedule_evaluate args: {e}")))?;
    let res = evaluate_bidirectional_schedule_inner(state, req).await?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) fn mcp_schedule_cell_edit(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    if !role.can_edit() {
        return Err((StatusCode::FORBIDDEN, "Editor or Admin role required for revcraft_schedule_cell_edit".to_string()));
    }
    let req: EditScheduleCellsRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_schedule_cell_edit args: {e}")))?;
    let res = edit_bidirectional_schedule_inner(state, actor, req)?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub(crate) async fn mcp_material_takeoff(state: &StudioState, actor: &str, role: Role, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: MaterialTakeoffRequest =
        serde_json::from_value(args).map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid revcraft_material_takeoff args: {e}")))?;
    let res = material_takeoff_inner(state, actor, role, req).await?;
    serde_json::to_value(res).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}
