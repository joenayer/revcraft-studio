//! Phase 12: Parametric Family Formulas & Constraints, Multi-Discipline MEP
//! Hydraulics & Electrical Panel Schedules, Structural Analytical Model & Loads
//! (`OST_AnalyticalNodes`, `OST_AnalyticalMember`, `OST_LoadCases`, `OST_Loads`;
//! `OST_BoundaryConditions` `-2_009_602` reserved in `CategoryId` and deferred —
//! supports live on `AnalyticalNodeSpec::support`), Native Sheet Titleblocks
//! (`OST_TitleBlocks`) & Drawing List, and lossless `/Global/EngineeringFamilyCatalog` (`RCEF` v1).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;

use flate2::read::GzDecoder;

use crate::{CategoryId, FeetBox, METERS_PER_FOOT, MepFittingKind, MepSystemDomain, RvtWriter, WriteError, gzip};

const RCEF_MAGIC: &[u8; 4] = b"RCEF";
const RCEF_VERSION: u32 = 1;

/// Maximum decompressed byte size for `/Global/EngineeringFamilyCatalog` (16 MiB).
pub const MAX_ENGINEERING_FAMILY_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum allowed width/height discrepancy (mm) between a `TitleBlockSpec` and its host `SheetSpec`.
pub const TITLEBLOCK_DIM_TOL_MM: f64 = 1.0;

const MAX_FORMULAS: usize = 2_048;
const MAX_CONSTRAINTS: usize = 4_096;
const MAX_CONSTRAINT_TARGETS: usize = 256;
const MAX_MEP_HYDRAULICS: usize = 32_768;
const MAX_ELECTRICAL_CIRCUITS: usize = 8_192;
const MAX_ANALYTICAL_NODES: usize = 65_536;
const MAX_ANALYTICAL_MEMBERS: usize = 65_536;
const MAX_LOAD_CASES: usize = 512;
const MAX_STRUCTURAL_LOADS: usize = 65_536;
const MAX_TITLE_BLOCKS: usize = 4_096;
const MAX_CUSTOM_PARAMS: usize = 64;
const MAX_STR_LEN: usize = 4_096;
const MAX_FORMULA_LEN: usize = 1_024;
const MAX_FORMULA_TOKENS: usize = 256;
const MAX_FORMULA_DEPTH: usize = 32;
const MAX_FORMULA_NODES: usize = 256;

fn check_clean_nonempty(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.trim().is_empty() {
        return Err(WriteError::EmptyField(field));
    }
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds cap {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(WriteError::InvalidField(field, "must not contain ASCII control characters".to_string()));
    }
    Ok(())
}

fn check_clean_optional(field: &'static str, s: &str) -> Result<(), WriteError> {
    if s.len() > MAX_STR_LEN {
        return Err(WriteError::InvalidField(field, format!("length {} exceeds cap {MAX_STR_LEN}", s.len())));
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(WriteError::InvalidField(field, "must not contain ASCII control characters".to_string()));
    }
    Ok(())
}

fn check_identifier(field: &'static str, s: &str) -> Result<(), WriteError> {
    check_clean_nonempty(field, s)?;
    let mut chars = s.chars();
    let first = chars.next().ok_or(WriteError::EmptyField(field))?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(WriteError::InvalidField(field, format!("identifier '{s}' must start with ASCII letter or '_'")));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(WriteError::InvalidField(field, format!("identifier '{s}' must contain only ASCII alphanumeric or '_'")));
    }
    Ok(())
}

fn check_elem_id(field: &'static str, id: u32) -> Result<(), WriteError> {
    if id == 0 || id == u32::MAX {
        return Err(WriteError::InvalidField(field, format!("invalid element id {id}")));
    }
    Ok(())
}

fn check_finite3(field: &'static str, v: [f64; 3]) -> Result<(), WriteError> {
    if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
        return Err(WriteError::InvalidField(field, "3D coordinates/vectors must be finite".to_string()));
    }
    Ok(())
}

fn check_partition_id(field: &'static str, pid: Option<u32>) -> Result<(), WriteError> {
    if let Some(p) = pid
        && p < 21
    {
        return Err(WriteError::InvalidField(field, format!("partition id {p} must be >= 21")));
    }
    Ok(())
}

fn escape_md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_csv_cell(s: &str) -> String {
    // Neutralize spreadsheet formula injection (=, +, -, @, tab, CR) even after leading spaces.
    let trimmed = s.trim_start();
    let safe = match trimmed.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{s}"),
        _ => s.to_string(),
    };
    if safe.contains(',') || safe.contains('"') || safe.contains('\n') || safe.contains('\r') {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

// ============================================================================
// 1. Parametric Family Formulas & Constraints
// ============================================================================

/// Parametric Revit family formula defining `parameter_name = expression`.
/// `unit_label` is informational display metadata (expressions evaluate in consistent caller units).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilyFormulaSpec {
    pub parameter_name: String,
    pub expression: String,
    pub unit_label: String,
}

impl FamilyFormulaSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_identifier("family_formula.parameter_name", &self.parameter_name)?;
        check_clean_nonempty("family_formula.expression", &self.expression)?;
        if self.expression.len() > MAX_FORMULA_LEN {
            return Err(WriteError::InvalidField(
                "family_formula.expression",
                format!("expression length {} exceeds cap {MAX_FORMULA_LEN}", self.expression.len()),
            ));
        }
        check_clean_optional("family_formula.unit_label", &self.unit_label)?;
        // Verify formula syntax upfront so invalid formulas fail closed at validation time.
        let _ = parse_formula(&self.expression)?;
        Ok(())
    }
}

/// Parametric family constraint classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FamilyConstraintKind {
    DimensionLock = 0,
    AlignmentLock = 1,
    EqualityChain = 2,
    MinMaxBound = 3,
}

impl FamilyConstraintKind {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::DimensionLock),
            1 => Ok(Self::AlignmentLock),
            2 => Ok(Self::EqualityChain),
            3 => Ok(Self::MinMaxBound),
            other => Err(WriteError::InvalidField("family_constraint.kind", format!("unknown constraint kind tag {other}"))),
        }
    }
}

/// Parametric family constraint bound or lock on a parameter / geometry chain.
/// `target_element_ids` stores opaque/advisory target IDs (non-zero, non-`u32::MAX`, unique)
/// so standalone `.rfa` families can reference internal sketch or solid element IDs.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyConstraintSpec {
    pub id: u32,
    pub name: String,
    pub kind: FamilyConstraintKind,
    pub parameter_name: String,
    pub target_element_ids: Vec<u32>,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub locked_value: Option<f64>,
    pub locked: bool,
    pub partition_id: Option<u32>,
}

impl FamilyConstraintSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("family_constraint.id", self.id)?;
        check_clean_nonempty("family_constraint.name", &self.name)?;
        check_identifier("family_constraint.parameter_name", &self.parameter_name)?;
        if self.target_element_ids.len() > MAX_CONSTRAINT_TARGETS {
            return Err(WriteError::InvalidField(
                "family_constraint.target_element_ids",
                format!("{} targets exceed cap {MAX_CONSTRAINT_TARGETS}", self.target_element_ids.len()),
            ));
        }
        let mut seen = BTreeSet::new();
        for &tid in &self.target_element_ids {
            check_elem_id("family_constraint.target_element_ids", tid)?;
            if !seen.insert(tid) {
                return Err(WriteError::InvalidField("family_constraint.target_element_ids", format!("duplicate target element id {tid}")));
            }
        }
        if let Some(v) = self.min_value
            && !v.is_finite()
        {
            return Err(WriteError::InvalidField("family_constraint.min_value", "must be finite".to_string()));
        }
        if let Some(v) = self.max_value
            && !v.is_finite()
        {
            return Err(WriteError::InvalidField("family_constraint.max_value", "must be finite".to_string()));
        }
        if let (Some(lo), Some(hi)) = (self.min_value, self.max_value)
            && lo > hi
        {
            return Err(WriteError::InvalidField("family_constraint.min_value", format!("min_value {lo} exceeds max_value {hi}")));
        }
        if let Some(v) = self.locked_value
            && !v.is_finite()
        {
            return Err(WriteError::InvalidField("family_constraint.locked_value", "must be finite".to_string()));
        }
        match self.kind {
            FamilyConstraintKind::MinMaxBound => {
                if self.min_value.is_none() && self.max_value.is_none() {
                    return Err(WriteError::InvalidField(
                        "family_constraint.min_value",
                        "MinMaxBound requires min_value and/or max_value".to_string(),
                    ));
                }
            }
            FamilyConstraintKind::DimensionLock => {
                if self.locked && self.locked_value.is_none() {
                    return Err(WriteError::InvalidField(
                        "family_constraint.locked_value",
                        "locked DimensionLock requires locked_value".to_string(),
                    ));
                }
            }
            FamilyConstraintKind::AlignmentLock | FamilyConstraintKind::EqualityChain => {}
        }
        check_partition_id("family_constraint.partition_id", self.partition_id)?;
        Ok(())
    }
}

/// Evaluation outcome for a single `FamilyConstraintSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConstraintCheckResult {
    pub constraint_id: u32,
    pub name: String,
    pub parameter_name: String,
    pub evaluated_value: f64,
    pub satisfied: bool,
    pub detail: String,
}

/// Result of evaluating all parametric family formulas and checking all constraints.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyFormulaEvaluation {
    pub values: BTreeMap<String, f64>,
    pub evaluation_order: Vec<String>,
    pub constraint_results: Vec<ConstraintCheckResult>,
    pub all_constraints_satisfied: bool,
}

// --- Clean-room bounded recursive-descent Revit formula parser & evaluator ---

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn tokenize_formula(input: &str) -> Result<Vec<Token>, WriteError> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if tokens.len() >= MAX_FORMULA_TOKENS {
            return Err(WriteError::InvalidField("family_formula.expression", format!("token count exceeds cap {MAX_FORMULA_TOKENS}")));
        }
        match b {
            b'+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            b'^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            b'=' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    i += 2;
                } else {
                    i += 1;
                }
                tokens.push(Token::Eq);
            }
            b'!' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token::Ne);
                    i += 2;
                } else {
                    return Err(WriteError::InvalidField("family_formula.expression", "unexpected '!' (use not(...))".to_string()));
                }
            }
            b'<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token::Le);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    tokens.push(Token::Ne);
                    i += 2;
                } else {
                    tokens.push(Token::Lt);
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token::Ge);
                    i += 2;
                } else {
                    tokens.push(Token::Gt);
                    i += 1;
                }
            }
            c if c.is_ascii_digit() || c == b'.' => {
                let start = i;
                let mut seen_dot = c == b'.';
                i += 1;
                while i < bytes.len() {
                    let ch = bytes[i];
                    if ch.is_ascii_digit() {
                        i += 1;
                    } else if ch == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else if (ch == b'e' || ch == b'E') && i > start {
                        i += 1;
                        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                            i += 1;
                        }
                        let exp_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        if i == exp_start {
                            return Err(WriteError::InvalidField(
                                "family_formula.expression",
                                "malformed exponent in numeric literal".to_string(),
                            ));
                        }
                        break;
                    } else {
                        break;
                    }
                }
                let slice = &input[start..i];
                let val: f64 = slice
                    .parse()
                    .map_err(|_| WriteError::InvalidField("family_formula.expression", format!("invalid numeric literal '{slice}'")))?;
                if !val.is_finite() {
                    return Err(WriteError::InvalidField("family_formula.expression", format!("non-finite literal '{slice}'")));
                }
                tokens.push(Token::Number(val));
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(Token::Ident(input[start..i].to_string()));
            }
            other => {
                return Err(WriteError::InvalidField(
                    "family_formula.expression",
                    format!("unexpected character '{}' in formula", other as char),
                ));
            }
        }
    }
    Ok(tokens)
}

#[derive(Debug, Clone)]
enum Expr {
    Num(f64),
    Var(String),
    UnaryNeg(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, Copy)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

struct FormulaParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    nodes: usize,
}

impl<'a> FormulaParser<'a> {
    fn bump_node(&mut self) -> Result<(), WriteError> {
        self.nodes += 1;
        if self.nodes > MAX_FORMULA_NODES {
            return Err(WriteError::InvalidField("family_formula.expression", format!("AST exceeds cap {MAX_FORMULA_NODES}")));
        }
        Ok(())
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_cmp(&mut self, depth: usize) -> Result<Expr, WriteError> {
        if depth > MAX_FORMULA_DEPTH {
            return Err(WriteError::InvalidField("family_formula.expression", "expression nesting exceeds depth limit".to_string()));
        }
        let mut lhs = self.parse_add(depth + 1)?;
        while let Some(op) = match self.peek() {
            Some(Token::Eq) => Some(BinOp::Eq),
            Some(Token::Ne) => Some(BinOp::Ne),
            Some(Token::Lt) => Some(BinOp::Lt),
            Some(Token::Le) => Some(BinOp::Le),
            Some(Token::Gt) => Some(BinOp::Gt),
            Some(Token::Ge) => Some(BinOp::Ge),
            _ => None,
        } {
            self.next();
            self.bump_node()?;
            let rhs = self.parse_add(depth + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_add(&mut self, depth: usize) -> Result<Expr, WriteError> {
        let mut lhs = self.parse_mul(depth + 1)?;
        while let Some(op) = match self.peek() {
            Some(Token::Plus) => Some(BinOp::Add),
            Some(Token::Minus) => Some(BinOp::Sub),
            _ => None,
        } {
            self.next();
            self.bump_node()?;
            let rhs = self.parse_mul(depth + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self, depth: usize) -> Result<Expr, WriteError> {
        let mut lhs = self.parse_pow(depth + 1)?;
        while let Some(op) = match self.peek() {
            Some(Token::Star) => Some(BinOp::Mul),
            Some(Token::Slash) => Some(BinOp::Div),
            _ => None,
        } {
            self.next();
            self.bump_node()?;
            let rhs = self.parse_pow(depth + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_pow(&mut self, depth: usize) -> Result<Expr, WriteError> {
        let lhs = self.parse_unary(depth + 1)?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.next();
            self.bump_node()?;
            let rhs = self.parse_pow(depth + 1)?; // right-associative
            Ok(Expr::Binary(BinOp::Pow, Box::new(lhs), Box::new(rhs)))
        } else {
            Ok(lhs)
        }
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, WriteError> {
        if depth > MAX_FORMULA_DEPTH {
            return Err(WriteError::InvalidField("family_formula.expression", "expression nesting exceeds depth limit".to_string()));
        }
        match self.peek() {
            Some(Token::Minus) => {
                self.next();
                self.bump_node()?;
                let inner = self.parse_unary(depth + 1)?;
                Ok(Expr::UnaryNeg(Box::new(inner)))
            }
            Some(Token::Plus) => {
                self.next();
                self.parse_unary(depth + 1)
            }
            _ => self.parse_primary(depth + 1),
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, WriteError> {
        if depth > MAX_FORMULA_DEPTH {
            return Err(WriteError::InvalidField("family_formula.expression", "expression nesting exceeds depth limit".to_string()));
        }
        match self.next().cloned() {
            Some(Token::Number(n)) => {
                self.bump_node()?;
                Ok(Expr::Num(n))
            }
            Some(Token::Ident(name)) => {
                self.bump_node()?;
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            args.push(self.parse_cmp(depth + 1)?);
                            if matches!(self.peek(), Some(Token::Comma)) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return Err(WriteError::InvalidField(
                            "family_formula.expression",
                            "expected ')' after function arguments".to_string(),
                        ));
                    }
                    let lname = name.to_ascii_lowercase();
                    validate_func_arity(&lname, args.len())?;
                    Ok(Expr::Call(lname, args))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Some(Token::LParen) => {
                let inner = self.parse_cmp(depth + 1)?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(WriteError::InvalidField("family_formula.expression", "expected closing ')'".to_string()));
                }
                Ok(inner)
            }
            _ => Err(WriteError::InvalidField("family_formula.expression", "unexpected token in expression".to_string())),
        }
    }
}

fn validate_func_arity(name: &str, argc: usize) -> Result<(), WriteError> {
    let ok = match name {
        "pi" => argc == 0,
        "abs" | "sqrt" | "round" | "roundup" | "rounddown" | "sin" | "cos" | "tan" | "not" => argc == 1,
        "min" | "max" | "and" | "or" => argc >= 2,
        "if" => argc == 3,
        _ => {
            return Err(WriteError::InvalidField("family_formula.expression", format!("unknown formula function '{name}'")));
        }
    };
    if !ok {
        return Err(WriteError::InvalidField("family_formula.expression", format!("invalid argument count {argc} for function '{name}'")));
    }
    Ok(())
}

fn parse_formula(input: &str) -> Result<Expr, WriteError> {
    let tokens = tokenize_formula(input)?;
    if tokens.is_empty() {
        return Err(WriteError::EmptyField("family_formula.expression"));
    }
    let mut parser = FormulaParser { tokens: &tokens, pos: 0, nodes: 0 };
    let expr = parser.parse_cmp(0)?;
    if parser.pos != tokens.len() {
        return Err(WriteError::InvalidField("family_formula.expression", "unexpected trailing tokens in formula".to_string()));
    }
    Ok(expr)
}

fn collect_vars(expr: &Expr, out: &mut BTreeSet<String>) {
    match expr {
        Expr::Num(_) => {}
        Expr::Var(v) => {
            out.insert(v.clone());
        }
        Expr::UnaryNeg(inner) => collect_vars(inner, out),
        Expr::Binary(_, l, r) => {
            collect_vars(l, out);
            collect_vars(r, out);
        }
        Expr::Call(_, args) => {
            for a in args {
                collect_vars(a, out);
            }
        }
    }
}

fn eval_expr(expr: &Expr, env: &BTreeMap<String, f64>) -> Result<f64, WriteError> {
    let v = match expr {
        Expr::Num(n) => *n,
        Expr::Var(name) => {
            *env.get(name).ok_or_else(|| WriteError::InvalidField("family_formula.expression", format!("undefined parameter '{name}'")))?
        }
        Expr::UnaryNeg(inner) => -eval_expr(inner, env)?,
        Expr::Binary(op, l, r) => {
            let a = eval_expr(l, env)?;
            let b = eval_expr(r, env)?;
            match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => {
                    if b == 0.0 {
                        return Err(WriteError::InvalidField("family_formula.expression", "division by zero".to_string()));
                    }
                    a / b
                }
                BinOp::Pow => a.powf(b),
                BinOp::Eq => {
                    if (a - b).abs() <= 1e-12 {
                        1.0
                    } else {
                        0.0
                    }
                }
                BinOp::Ne => {
                    if (a - b).abs() > 1e-12 {
                        1.0
                    } else {
                        0.0
                    }
                }
                BinOp::Lt => {
                    if a < b {
                        1.0
                    } else {
                        0.0
                    }
                }
                BinOp::Le => {
                    if a <= b {
                        1.0
                    } else {
                        0.0
                    }
                }
                BinOp::Gt => {
                    if a > b {
                        1.0
                    } else {
                        0.0
                    }
                }
                BinOp::Ge => {
                    if a >= b {
                        1.0
                    } else {
                        0.0
                    }
                }
            }
        }
        Expr::Call(name, args) => match name.as_str() {
            "pi" => std::f64::consts::PI,
            "if" => {
                let cond = eval_expr(&args[0], env)?;
                if cond != 0.0 { eval_expr(&args[1], env)? } else { eval_expr(&args[2], env)? }
            }
            "and" => {
                let mut res = true;
                for a in args {
                    if eval_expr(a, env)? == 0.0 {
                        res = false;
                        break;
                    }
                }
                if res { 1.0 } else { 0.0 }
            }
            "or" => {
                let mut res = false;
                for a in args {
                    if eval_expr(a, env)? != 0.0 {
                        res = true;
                        break;
                    }
                }
                if res { 1.0 } else { 0.0 }
            }
            "not" => {
                if eval_expr(&args[0], env)? == 0.0 {
                    1.0
                } else {
                    0.0
                }
            }
            "abs" => eval_expr(&args[0], env)?.abs(),
            "sqrt" => {
                let x = eval_expr(&args[0], env)?;
                if x < 0.0 {
                    return Err(WriteError::InvalidField("family_formula.expression", format!("sqrt of negative value {x}")));
                }
                x.sqrt()
            }
            "round" => eval_expr(&args[0], env)?.round(),
            "roundup" => eval_expr(&args[0], env)?.ceil(),
            "rounddown" => eval_expr(&args[0], env)?.floor(),
            "sin" => eval_expr(&args[0], env)?.to_radians().sin(),
            "cos" => eval_expr(&args[0], env)?.to_radians().cos(),
            "tan" => {
                let deg = eval_expr(&args[0], env)?;
                let rad = deg.to_radians();
                if rad.cos().abs() < 1e-12 {
                    return Err(WriteError::InvalidField("family_formula.expression", format!("tan undefined at {deg} deg")));
                }
                rad.tan()
            }
            "min" => {
                let mut m = eval_expr(&args[0], env)?;
                for a in &args[1..] {
                    m = m.min(eval_expr(a, env)?);
                }
                m
            }
            "max" => {
                let mut m = eval_expr(&args[0], env)?;
                for a in &args[1..] {
                    m = m.max(eval_expr(a, env)?);
                }
                m
            }
            other => {
                return Err(WriteError::InvalidField("family_formula.expression", format!("unknown function '{other}'")));
            }
        },
    };
    if !v.is_finite() {
        return Err(WriteError::InvalidField("family_formula.expression", "formula evaluated to non-finite value".to_string()));
    }
    Ok(v)
}

fn topological_sort_formulas(formulas: &[FamilyFormulaSpec]) -> Result<(Vec<String>, BTreeMap<String, Expr>), WriteError> {
    let mut asts: BTreeMap<String, Expr> = BTreeMap::new();
    let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for f in formulas {
        f.validate()?;
        if asts.contains_key(&f.parameter_name) {
            return Err(WriteError::InvalidField(
                "family_formula.parameter_name",
                format!("duplicate formula for parameter '{}'", f.parameter_name),
            ));
        }
        let expr = parse_formula(&f.expression)?;
        let mut vars = BTreeSet::new();
        collect_vars(&expr, &mut vars);
        asts.insert(f.parameter_name.clone(), expr);
        deps.insert(f.parameter_name.clone(), vars);
    }

    let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
    let mut rdeps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, vars) in &deps {
        let mut deg = 0usize;
        for v in vars {
            if asts.contains_key(v) {
                if v == name {
                    return Err(WriteError::InvalidField(
                        "family_formula.expression",
                        format!("self-referential formula cycle on '{name}'"),
                    ));
                }
                deg += 1;
                rdeps.entry(v.clone()).or_default().push(name.clone());
            }
        }
        indegree.insert(name.clone(), deg);
    }

    let mut q: VecDeque<String> = indegree.iter().filter(|&(_, &d)| d == 0).map(|(k, _)| k.clone()).collect();
    let mut order = Vec::with_capacity(asts.len());
    while let Some(u) = q.pop_front() {
        order.push(u.clone());
        if let Some(children) = rdeps.get(&u) {
            for c in children {
                if let Some(d) = indegree.get_mut(c) {
                    *d -= 1;
                    if *d == 0 {
                        q.push_back(c.clone());
                    }
                }
            }
        }
    }
    if order.len() != asts.len() {
        return Err(WriteError::InvalidField("family_formula.expression", "cyclic dependency detected in family formulas".to_string()));
    }
    Ok((order, asts))
}

// ============================================================================
// 2. Multi-Discipline MEP Hydraulics & Electrical Panel Schedules
// ============================================================================

/// ASHRAE / Darcy-Weisbach MEP fitting hydraulic kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MepFittingHydraulicKind {
    Elbow90 = 0,
    Elbow45 = 1,
    TeeBranch = 2,
    TeeRun = 3,
    Transition = 4,
    Wye = 5,
    Damper = 6,
    Valve = 7,
    Cross = 8,
    Cap = 9,
}

impl MepFittingHydraulicKind {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Elbow90),
            1 => Ok(Self::Elbow45),
            2 => Ok(Self::TeeBranch),
            3 => Ok(Self::TeeRun),
            4 => Ok(Self::Transition),
            5 => Ok(Self::Wye),
            6 => Ok(Self::Damper),
            7 => Ok(Self::Valve),
            8 => Ok(Self::Cross),
            9 => Ok(Self::Cap),
            other => Err(WriteError::InvalidField("mep_fitting_hydraulic.kind", format!("unknown hydraulic kind tag {other}"))),
        }
    }
}

/// Engineering hydraulic / airflow sizing data attached to an MEP fitting & system.
#[derive(Debug, Clone, PartialEq)]
pub struct MepFittingHydraulicSpec {
    pub fitting_id: u32,
    pub system_id: u32,
    pub kind: MepFittingHydraulicKind,
    pub loss_coefficient_k: f64,
    pub equivalent_length_m: f64,
    pub design_flow_lps: f64,
    pub velocity_mps: f64,
    pub pressure_drop_pa: f64,
    pub insulation_thickness_mm: f64,
    pub lining_thickness_mm: f64,
}

impl MepFittingHydraulicSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("mep_fitting_hydraulic.fitting_id", self.fitting_id)?;
        check_elem_id("mep_fitting_hydraulic.system_id", self.system_id)?;
        for (name, v) in [
            ("mep_fitting_hydraulic.loss_coefficient_k", self.loss_coefficient_k),
            ("mep_fitting_hydraulic.equivalent_length_m", self.equivalent_length_m),
            ("mep_fitting_hydraulic.design_flow_lps", self.design_flow_lps),
            ("mep_fitting_hydraulic.velocity_mps", self.velocity_mps),
            ("mep_fitting_hydraulic.pressure_drop_pa", self.pressure_drop_pa),
            ("mep_fitting_hydraulic.insulation_thickness_mm", self.insulation_thickness_mm),
            ("mep_fitting_hydraulic.lining_thickness_mm", self.lining_thickness_mm),
        ] {
            if !v.is_finite() || v < 0.0 {
                return Err(WriteError::InvalidField(name, format!("value {v} must be finite and >= 0")));
            }
        }
        if self.insulation_thickness_mm > 500.0 {
            return Err(WriteError::InvalidField(
                "mep_fitting_hydraulic.insulation_thickness_mm",
                "insulation thickness exceeds 500 mm".to_string(),
            ));
        }
        if self.lining_thickness_mm > 200.0 {
            return Err(WriteError::InvalidField(
                "mep_fitting_hydraulic.lining_thickness_mm",
                "lining thickness exceeds 200 mm".to_string(),
            ));
        }
        Ok(())
    }
}

/// Aggregated hydraulic / airflow summary for a single MEP system.
#[derive(Debug, Clone, PartialEq)]
pub struct MepHydraulicSummary {
    pub system_id: u32,
    pub system_name: String,
    pub fitting_count: usize,
    pub total_pressure_drop_pa: f64,
    pub total_equivalent_length_m: f64,
    pub peak_flow_lps: f64,
    pub max_velocity_mps: f64,
    pub velocity_limit_mps: f64,
    pub velocity_exceeded: bool,
}

/// Electrical circuit load & breaker sizing specification for a panel schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct ElectricalCircuitLoadSpec {
    pub id: u32,
    pub system_id: Option<u32>,
    pub panel_name: String,
    pub circuit_number: String,
    pub description: String,
    pub voltage_v: f64,
    pub phases: u8,
    pub power_factor: f64,
    pub apparent_load_va: f64,
    pub demand_factor: f64,
    pub breaker_rating_a: f64,
    pub wire_size_awg: String,
    pub partition_id: Option<u32>,
}

impl ElectricalCircuitLoadSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("electrical_circuit_load.id", self.id)?;
        if let Some(sid) = self.system_id {
            check_elem_id("electrical_circuit_load.system_id", sid)?;
        }
        check_clean_nonempty("electrical_circuit_load.panel_name", &self.panel_name)?;
        check_clean_nonempty("electrical_circuit_load.circuit_number", &self.circuit_number)?;
        check_clean_nonempty("electrical_circuit_load.description", &self.description)?;
        check_clean_nonempty("electrical_circuit_load.wire_size_awg", &self.wire_size_awg)?;
        if !self.voltage_v.is_finite() || self.voltage_v <= 0.0 {
            return Err(WriteError::InvalidField("electrical_circuit_load.voltage_v", "must be finite and > 0".to_string()));
        }
        if self.phases != 1 && self.phases != 3 {
            return Err(WriteError::InvalidField("electrical_circuit_load.phases", format!("phases {} must be 1 or 3", self.phases)));
        }
        if !self.power_factor.is_finite() || self.power_factor <= 0.0 || self.power_factor > 1.0 {
            return Err(WriteError::InvalidField("electrical_circuit_load.power_factor", "power_factor must be in (0, 1]".to_string()));
        }
        if !self.apparent_load_va.is_finite() || self.apparent_load_va < 0.0 {
            return Err(WriteError::InvalidField(
                "electrical_circuit_load.apparent_load_va",
                "apparent_load_va must be finite and >= 0".to_string(),
            ));
        }
        if !self.demand_factor.is_finite() || self.demand_factor <= 0.0 || self.demand_factor > 1.0 {
            return Err(WriteError::InvalidField("electrical_circuit_load.demand_factor", "demand_factor must be in (0, 1]".to_string()));
        }
        if !self.breaker_rating_a.is_finite() || self.breaker_rating_a <= 0.0 {
            return Err(WriteError::InvalidField(
                "electrical_circuit_load.breaker_rating_a",
                "breaker_rating_a must be finite and > 0".to_string(),
            ));
        }
        check_partition_id("electrical_circuit_load.partition_id", self.partition_id)?;
        Ok(())
    }
}

/// Single evaluated circuit row in an `ElectricalPanelSchedule`.
#[derive(Debug, Clone, PartialEq)]
pub struct ElectricalCircuitRow {
    pub circuit_id: u32,
    pub circuit_number: String,
    pub description: String,
    pub voltage_v: f64,
    pub phases: u8,
    pub connected_va: f64,
    pub demand_va: f64,
    pub real_load_w: f64,
    pub current_a: f64,
    pub breaker_rating_a: f64,
    pub breaker_utilization_pct: f64,
    pub continuous_overload: bool,
    pub wire_size_awg: String,
}

/// Live evaluated Revit Electrical Panel Schedule with NEC 80% continuous-load check.
#[derive(Debug, Clone, PartialEq)]
pub struct ElectricalPanelSchedule {
    pub panel_name: String,
    pub rows: Vec<ElectricalCircuitRow>,
    pub total_connected_va: f64,
    pub total_demand_va: f64,
    pub total_real_load_w: f64,
    pub overloaded_circuit_count: usize,
}

impl ElectricalPanelSchedule {
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Panel Schedule: {}\n\n| Circuit | Description | Voltage | Ph | Connected VA | Demand VA | Current (A) | Breaker (A) | Util % | Status | Wire |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|\n",
            escape_md_cell(&self.panel_name)
        );
        for r in &self.rows {
            let status = if r.continuous_overload { "OVERLOAD (>80%)" } else { "OK" };
            out.push_str(&format!(
                "| {} | {} | {:.0}V | {} | {:.1} | {:.1} | {:.2} | {:.0} | {:.1}% | {} | {} |\n",
                escape_md_cell(&r.circuit_number),
                escape_md_cell(&r.description),
                r.voltage_v,
                r.phases,
                r.connected_va,
                r.demand_va,
                r.current_a,
                r.breaker_rating_a,
                r.breaker_utilization_pct,
                status,
                escape_md_cell(&r.wire_size_awg),
            ));
        }
        out
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "Panel,Circuit,Description,Voltage_V,Phases,Connected_VA,Demand_VA,Real_W,Current_A,Breaker_A,Utilization_Pct,Continuous_Overload,Wire_AWG\n",
        );
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{},{:.1},{},{:.1},{:.1},{:.1},{:.2},{:.1},{:.1},{},{}\n",
                escape_csv_cell(&self.panel_name),
                escape_csv_cell(&r.circuit_number),
                escape_csv_cell(&r.description),
                r.voltage_v,
                r.phases,
                r.connected_va,
                r.demand_va,
                r.real_load_w,
                r.current_a,
                r.breaker_rating_a,
                r.breaker_utilization_pct,
                r.continuous_overload,
                escape_csv_cell(&r.wire_size_awg),
            ));
        }
        out
    }
}

// ============================================================================
// 3. Structural Analytical Model & Loads
// ============================================================================

/// Boundary condition support type at an analytical node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundarySupportKind {
    Free = 0,
    Pinned = 1,
    Fixed = 2,
    RollerX = 3,
    RollerY = 4,
    RollerZ = 5,
    Spring = 6,
}

impl BoundarySupportKind {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Free),
            1 => Ok(Self::Pinned),
            2 => Ok(Self::Fixed),
            3 => Ok(Self::RollerX),
            4 => Ok(Self::RollerY),
            5 => Ok(Self::RollerZ),
            6 => Ok(Self::Spring),
            other => Err(WriteError::InvalidField("analytical_node.support", format!("unknown support kind tag {other}"))),
        }
    }
}

/// Structural analytical node (`OST_AnalyticalNodes`) with boundary support.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyticalNodeSpec {
    pub id: u32,
    pub position_m: [f64; 3],
    pub support: BoundarySupportKind,
    pub translational_stiffness_kn_per_m: Option<[f64; 3]>,
    pub partition_id: Option<u32>,
}

impl AnalyticalNodeSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("analytical_node.id", self.id)?;
        check_finite3("analytical_node.position_m", self.position_m)?;
        match (self.support, self.translational_stiffness_kn_per_m) {
            (BoundarySupportKind::Spring, None) => {
                return Err(WriteError::InvalidField(
                    "analytical_node.translational_stiffness_kn_per_m",
                    "Spring support requires translational_stiffness_kn_per_m".to_string(),
                ));
            }
            (BoundarySupportKind::Spring, Some(k)) => {
                check_finite3("analytical_node.translational_stiffness_kn_per_m", k)?;
                if k[0] < 0.0 || k[1] < 0.0 || k[2] < 0.0 || (k[0] == 0.0 && k[1] == 0.0 && k[2] == 0.0) {
                    return Err(WriteError::InvalidField(
                        "analytical_node.translational_stiffness_kn_per_m",
                        "spring stiffness components must be >= 0 with at least one > 0".to_string(),
                    ));
                }
            }
            (_, Some(_)) => {
                return Err(WriteError::InvalidField(
                    "analytical_node.translational_stiffness_kn_per_m",
                    "translational_stiffness_kn_per_m is only valid for Spring support".to_string(),
                ));
            }
            (_, None) => {}
        }
        check_partition_id("analytical_node.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let p = self.position_m;
        let pad = 0.05;
        FeetBox::from_feet(
            [(p[0] - pad) / METERS_PER_FOOT, (p[1] - pad) / METERS_PER_FOOT, (p[2] - pad) / METERS_PER_FOOT],
            [(p[0] + pad) / METERS_PER_FOOT, (p[1] + pad) / METERS_PER_FOOT, (p[2] + pad) / METERS_PER_FOOT],
        )
    }
}

/// Analytical member end-release condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReleaseKind {
    Fixed = 0,
    Pinned = 1,
    MomentY = 2,
    MomentZ = 3,
}

impl EndReleaseKind {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Fixed),
            1 => Ok(Self::Pinned),
            2 => Ok(Self::MomentY),
            3 => Ok(Self::MomentZ),
            other => Err(WriteError::InvalidField("analytical_member.end_release", format!("unknown end release tag {other}"))),
        }
    }
}

/// Structural 1D analytical member (`OST_AnalyticalMember`) spanning two nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyticalMemberSpec {
    pub id: u32,
    pub physical_element_id: Option<u32>,
    pub start_node_id: u32,
    pub end_node_id: u32,
    pub section_name: String,
    pub area_cm2: f64,
    pub ix_cm4: f64,
    pub iy_cm4: f64,
    pub elastic_modulus_mpa: f64,
    pub start_release: EndReleaseKind,
    pub end_release: EndReleaseKind,
    pub partition_id: Option<u32>,
}

impl AnalyticalMemberSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("analytical_member.id", self.id)?;
        if let Some(pid) = self.physical_element_id {
            check_elem_id("analytical_member.physical_element_id", pid)?;
        }
        check_elem_id("analytical_member.start_node_id", self.start_node_id)?;
        check_elem_id("analytical_member.end_node_id", self.end_node_id)?;
        if self.start_node_id == self.end_node_id {
            return Err(WriteError::InvalidField(
                "analytical_member.end_node_id",
                "start_node_id and end_node_id must be distinct".to_string(),
            ));
        }
        check_clean_nonempty("analytical_member.section_name", &self.section_name)?;
        for (name, v) in [
            ("analytical_member.area_cm2", self.area_cm2),
            ("analytical_member.ix_cm4", self.ix_cm4),
            ("analytical_member.iy_cm4", self.iy_cm4),
            ("analytical_member.elastic_modulus_mpa", self.elastic_modulus_mpa),
        ] {
            if !v.is_finite() || v <= 0.0 {
                return Err(WriteError::InvalidField(name, format!("value {v} must be finite and > 0")));
            }
        }
        check_partition_id("analytical_member.partition_id", self.partition_id)?;
        Ok(())
    }
}

/// ASCE 7 / Eurocode structural load case category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadCaseCategory {
    Dead = 0,
    Live = 1,
    Wind = 2,
    Snow = 3,
    Seismic = 4,
    Temperature = 5,
    RoofLive = 6,
}

impl LoadCaseCategory {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::Dead),
            1 => Ok(Self::Live),
            2 => Ok(Self::Wind),
            3 => Ok(Self::Snow),
            4 => Ok(Self::Seismic),
            5 => Ok(Self::Temperature),
            6 => Ok(Self::RoofLive),
            other => Err(WriteError::InvalidField("load_case.category", format!("unknown load case category tag {other}"))),
        }
    }
}

/// Structural load case (`OST_LoadCases`).
#[derive(Debug, Clone, PartialEq)]
pub struct LoadCaseSpec {
    pub id: u32,
    pub name: String,
    pub category: LoadCaseCategory,
    pub load_factor: f64,
}

impl LoadCaseSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("load_case.id", self.id)?;
        check_clean_nonempty("load_case.name", &self.name)?;
        if !self.load_factor.is_finite() || self.load_factor < 0.0 {
            return Err(WriteError::InvalidField("load_case.load_factor", "must be finite and >= 0".to_string()));
        }
        Ok(())
    }
}

/// Structural load application kind (`PointLoad` on a node, `LineLoad` along a member).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuralLoadKind {
    PointLoad = 0,
    LineLoad = 1,
}

impl StructuralLoadKind {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::PointLoad),
            1 => Ok(Self::LineLoad),
            other => Err(WriteError::InvalidField("structural_load.kind", format!("unknown structural load kind tag {other}"))),
        }
    }
}

/// Applied structural load (`OST_Loads`).
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralLoadSpec {
    pub id: u32,
    pub load_case_id: u32,
    pub target_id: u32,
    pub kind: StructuralLoadKind,
    pub force_kn: [f64; 3],
    pub moment_knm: [f64; 3],
    pub partition_id: Option<u32>,
}

impl StructuralLoadSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("structural_load.id", self.id)?;
        check_elem_id("structural_load.load_case_id", self.load_case_id)?;
        check_elem_id("structural_load.target_id", self.target_id)?;
        check_finite3("structural_load.force_kn", self.force_kn)?;
        check_finite3("structural_load.moment_knm", self.moment_knm)?;
        check_partition_id("structural_load.partition_id", self.partition_id)?;
        Ok(())
    }
}

/// Per-case resultant forces and applied moments from structural load integration.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadCaseResultant {
    pub load_case_id: u32,
    pub name: String,
    pub category: LoadCaseCategory,
    pub load_factor: f64,
    pub load_count: usize,
    pub unfactored_force_kn: [f64; 3],
    pub factored_force_kn: [f64; 3],
    pub unfactored_moment_knm: [f64; 3],
    pub factored_moment_knm: [f64; 3],
}

/// Global structural analytical summary & equilibrium load resultant.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralLoadSummary {
    pub node_count: usize,
    pub supported_node_count: usize,
    pub member_count: usize,
    pub total_member_length_m: f64,
    pub has_boundary_support: bool,
    pub per_case: Vec<LoadCaseResultant>,
    pub unfactored_total_force_kn: [f64; 3],
    pub factored_total_force_kn: [f64; 3],
    pub unfactored_total_moment_knm: [f64; 3],
    pub factored_total_moment_knm: [f64; 3],
}

fn node_dist_m(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

// ============================================================================
// 4. Native Sheet Titleblocks & Drawing List
// ============================================================================

/// Standard architectural/engineering paper sheet size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperSizeSpec {
    AnsiA = 0,
    AnsiB = 1,
    AnsiC = 2,
    AnsiD = 3,
    AnsiE = 4,
    ArchC = 5,
    ArchD = 6,
    ArchE = 7,
    IsoA4 = 8,
    IsoA3 = 9,
    IsoA2 = 10,
    IsoA1 = 11,
    IsoA0 = 12,
    Custom = 13,
}

impl PaperSizeSpec {
    const fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Result<Self, WriteError> {
        match v {
            0 => Ok(Self::AnsiA),
            1 => Ok(Self::AnsiB),
            2 => Ok(Self::AnsiC),
            3 => Ok(Self::AnsiD),
            4 => Ok(Self::AnsiE),
            5 => Ok(Self::ArchC),
            6 => Ok(Self::ArchD),
            7 => Ok(Self::ArchE),
            8 => Ok(Self::IsoA4),
            9 => Ok(Self::IsoA3),
            10 => Ok(Self::IsoA2),
            11 => Ok(Self::IsoA1),
            12 => Ok(Self::IsoA0),
            13 => Ok(Self::Custom),
            other => Err(WriteError::InvalidField("title_block.paper_size", format!("unknown paper size tag {other}"))),
        }
    }
}

/// Native Sheet Titleblock (`OST_TitleBlocks` `-2_000_280`) bound 1-to-1 to a `SheetSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct TitleBlockSpec {
    pub id: u32,
    pub sheet_id: u32,
    pub family_name: String,
    pub type_name: String,
    pub paper_size: PaperSizeSpec,
    pub width_mm: f64,
    pub height_mm: f64,
    pub drawn_by: String,
    pub checked_by: String,
    pub designed_by: String,
    pub approved_by: String,
    pub issue_date: String,
    pub project_number: String,
    pub project_name: String,
    pub client_name: String,
    pub scale_label: String,
    pub custom_parameters: Vec<(String, String)>,
    pub partition_id: Option<u32>,
}

impl TitleBlockSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        check_elem_id("title_block.id", self.id)?;
        check_elem_id("title_block.sheet_id", self.sheet_id)?;
        check_clean_nonempty("title_block.family_name", &self.family_name)?;
        check_clean_nonempty("title_block.type_name", &self.type_name)?;
        check_clean_nonempty("title_block.scale_label", &self.scale_label)?;
        for (field, val) in [
            ("title_block.drawn_by", &self.drawn_by),
            ("title_block.checked_by", &self.checked_by),
            ("title_block.designed_by", &self.designed_by),
            ("title_block.approved_by", &self.approved_by),
            ("title_block.issue_date", &self.issue_date),
            ("title_block.project_number", &self.project_number),
            ("title_block.project_name", &self.project_name),
            ("title_block.client_name", &self.client_name),
        ] {
            check_clean_optional(field, val)?;
        }
        if !self.width_mm.is_finite() || self.width_mm <= 0.0 || self.width_mm > 10_000.0 {
            return Err(WriteError::InvalidField("title_block.width_mm", "must be in (0, 10000]".to_string()));
        }
        if !self.height_mm.is_finite() || self.height_mm <= 0.0 || self.height_mm > 10_000.0 {
            return Err(WriteError::InvalidField("title_block.height_mm", "must be in (0, 10000]".to_string()));
        }
        if self.custom_parameters.len() > MAX_CUSTOM_PARAMS {
            return Err(WriteError::InvalidField(
                "title_block.custom_parameters",
                format!("{} custom params exceed cap {MAX_CUSTOM_PARAMS}", self.custom_parameters.len()),
            ));
        }
        let mut keys = BTreeSet::new();
        for (k, v) in &self.custom_parameters {
            check_clean_nonempty("title_block.custom_parameters.key", k)?;
            check_clean_optional("title_block.custom_parameters.value", v)?;
            if !keys.insert(k.as_str()) {
                return Err(WriteError::InvalidField("title_block.custom_parameters", format!("duplicate custom parameter key '{k}'")));
            }
        }
        check_partition_id("title_block.partition_id", self.partition_id)?;
        Ok(())
    }

    pub fn bounds_ft(&self) -> Result<FeetBox, WriteError> {
        let w_ft = (self.width_mm / 1000.0) / METERS_PER_FOOT;
        let h_ft = (self.height_mm / 1000.0) / METERS_PER_FOOT;
        FeetBox::from_feet([0.0, 0.0, 0.0], [w_ft, h_ft, 0.01])
    }
}

/// Single row in a generated Revit Drawing List / Sheet Index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawingListRow {
    pub sheet_id: u32,
    pub sheet_number: String,
    pub sheet_name: String,
    pub title_block_name: String,
    pub scale_label: String,
    pub drawn_by: String,
    pub checked_by: String,
    pub issue_date: String,
    pub latest_revision_number: String,
    pub latest_revision_date: String,
    pub viewport_count: usize,
}

/// Live Drawing List joining sheets, titleblock parameters, and latest revisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawingList {
    pub rows: Vec<DrawingListRow>,
}

impl DrawingList {
    pub fn to_markdown(&self) -> String {
        let mut out = String::from(
            "| Sheet # | Sheet Name | Titleblock | Scale | Drawn By | Checked By | Issue Date | Rev # | Rev Date | Viewports |\n|---|---|---|---|---|---|---|---|---|---:|\n",
        );
        for r in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                escape_md_cell(&r.sheet_number),
                escape_md_cell(&r.sheet_name),
                escape_md_cell(&r.title_block_name),
                escape_md_cell(&r.scale_label),
                escape_md_cell(&r.drawn_by),
                escape_md_cell(&r.checked_by),
                escape_md_cell(&r.issue_date),
                escape_md_cell(&r.latest_revision_number),
                escape_md_cell(&r.latest_revision_date),
                r.viewport_count,
            ));
        }
        out
    }

    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "SheetNumber,SheetName,TitleBlock,Scale,DrawnBy,CheckedBy,IssueDate,LatestRevision,LatestRevisionDate,Viewports\n",
        );
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{}\n",
                escape_csv_cell(&r.sheet_number),
                escape_csv_cell(&r.sheet_name),
                escape_csv_cell(&r.title_block_name),
                escape_csv_cell(&r.scale_label),
                escape_csv_cell(&r.drawn_by),
                escape_csv_cell(&r.checked_by),
                escape_csv_cell(&r.issue_date),
                escape_csv_cell(&r.latest_revision_number),
                escape_csv_cell(&r.latest_revision_date),
                r.viewport_count,
            ));
        }
        out
    }
}

// ============================================================================
// 5. Lossless Catalog & Binary Codec (`/Global/EngineeringFamilyCatalog`, RCEF v1)
// ============================================================================

/// Complete Phase 12 catalog persisted in `/Global/EngineeringFamilyCatalog` (`RCEF` v1).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineeringFamilyCatalog {
    pub family_formulas: Vec<FamilyFormulaSpec>,
    pub family_constraints: Vec<FamilyConstraintSpec>,
    pub mep_fitting_hydraulics: Vec<MepFittingHydraulicSpec>,
    pub electrical_circuit_loads: Vec<ElectricalCircuitLoadSpec>,
    pub analytical_nodes: Vec<AnalyticalNodeSpec>,
    pub analytical_members: Vec<AnalyticalMemberSpec>,
    pub load_cases: Vec<LoadCaseSpec>,
    pub structural_loads: Vec<StructuralLoadSpec>,
    pub title_blocks: Vec<TitleBlockSpec>,
}

impl EngineeringFamilyCatalog {
    pub fn is_empty(&self) -> bool {
        self.family_formulas.is_empty()
            && self.family_constraints.is_empty()
            && self.mep_fitting_hydraulics.is_empty()
            && self.electrical_circuit_loads.is_empty()
            && self.analytical_nodes.is_empty()
            && self.analytical_members.is_empty()
            && self.load_cases.is_empty()
            && self.structural_loads.is_empty()
            && self.title_blocks.is_empty()
    }
}

/// Validates all internal semantic invariants of an `EngineeringFamilyCatalog`.
pub fn validate_engineering_family_catalog(cat: &EngineeringFamilyCatalog) -> Result<(), WriteError> {
    if cat.family_formulas.len() > MAX_FORMULAS {
        return Err(WriteError::InvalidField("family_formulas", format!("exceeds cap {MAX_FORMULAS}")));
    }
    if cat.family_constraints.len() > MAX_CONSTRAINTS {
        return Err(WriteError::InvalidField("family_constraints", format!("exceeds cap {MAX_CONSTRAINTS}")));
    }
    if cat.mep_fitting_hydraulics.len() > MAX_MEP_HYDRAULICS {
        return Err(WriteError::InvalidField("mep_fitting_hydraulics", format!("exceeds cap {MAX_MEP_HYDRAULICS}")));
    }
    if cat.electrical_circuit_loads.len() > MAX_ELECTRICAL_CIRCUITS {
        return Err(WriteError::InvalidField("electrical_circuit_loads", format!("exceeds cap {MAX_ELECTRICAL_CIRCUITS}")));
    }
    if cat.analytical_nodes.len() > MAX_ANALYTICAL_NODES {
        return Err(WriteError::InvalidField("analytical_nodes", format!("exceeds cap {MAX_ANALYTICAL_NODES}")));
    }
    if cat.analytical_members.len() > MAX_ANALYTICAL_MEMBERS {
        return Err(WriteError::InvalidField("analytical_members", format!("exceeds cap {MAX_ANALYTICAL_MEMBERS}")));
    }
    if cat.load_cases.len() > MAX_LOAD_CASES {
        return Err(WriteError::InvalidField("load_cases", format!("exceeds cap {MAX_LOAD_CASES}")));
    }
    if cat.structural_loads.len() > MAX_STRUCTURAL_LOADS {
        return Err(WriteError::InvalidField("structural_loads", format!("exceeds cap {MAX_STRUCTURAL_LOADS}")));
    }
    if cat.title_blocks.len() > MAX_TITLE_BLOCKS {
        return Err(WriteError::InvalidField("title_blocks", format!("exceeds cap {MAX_TITLE_BLOCKS}")));
    }

    // Formulas: unique parameter names, valid syntax, acyclic DAG
    let _ = topological_sort_formulas(&cat.family_formulas)?;

    let mut local_ids: BTreeSet<u32> = BTreeSet::new();
    for c in &cat.family_constraints {
        c.validate()?;
        if !local_ids.insert(c.id) {
            return Err(WriteError::DuplicateElementId(c.id));
        }
    }

    let mut seen_hyd_fittings: BTreeSet<u32> = BTreeSet::new();
    for h in &cat.mep_fitting_hydraulics {
        h.validate()?;
        if !seen_hyd_fittings.insert(h.fitting_id) {
            return Err(WriteError::InvalidField(
                "mep_fitting_hydraulic.fitting_id",
                format!("duplicate hydraulic record for fitting_id {}", h.fitting_id),
            ));
        }
    }

    let mut seen_panel_circuits: BTreeSet<(String, String)> = BTreeSet::new();
    for ec in &cat.electrical_circuit_loads {
        ec.validate()?;
        if !local_ids.insert(ec.id) {
            return Err(WriteError::DuplicateElementId(ec.id));
        }
        if !seen_panel_circuits.insert((ec.panel_name.clone(), ec.circuit_number.clone())) {
            return Err(WriteError::InvalidField(
                "electrical_circuit_load.circuit_number",
                format!("duplicate circuit '{}' on panel '{}'", ec.circuit_number, ec.panel_name),
            ));
        }
    }

    let mut node_map: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
    for n in &cat.analytical_nodes {
        n.validate()?;
        if !local_ids.insert(n.id) {
            return Err(WriteError::DuplicateElementId(n.id));
        }
        node_map.insert(n.id, n.position_m);
    }

    let mut member_ids: BTreeSet<u32> = BTreeSet::new();
    for m in &cat.analytical_members {
        m.validate()?;
        if !local_ids.insert(m.id) {
            return Err(WriteError::DuplicateElementId(m.id));
        }
        let Some(&p0) = node_map.get(&m.start_node_id) else {
            return Err(WriteError::InvalidField(
                "analytical_member.start_node_id",
                format!("references unknown analytical node {}", m.start_node_id),
            ));
        };
        let Some(&p1) = node_map.get(&m.end_node_id) else {
            return Err(WriteError::InvalidField(
                "analytical_member.end_node_id",
                format!("references unknown analytical node {}", m.end_node_id),
            ));
        };
        if node_dist_m(p0, p1) < 1e-4 {
            return Err(WriteError::InvalidField(
                "analytical_member",
                format!("member {} has degenerate zero length between nodes {} and {}", m.id, m.start_node_id, m.end_node_id),
            ));
        }
        member_ids.insert(m.id);
    }

    let mut load_case_ids: BTreeSet<u32> = BTreeSet::new();
    let mut load_case_names: BTreeSet<String> = BTreeSet::new();
    for lc in &cat.load_cases {
        lc.validate()?;
        if !local_ids.insert(lc.id) {
            return Err(WriteError::DuplicateElementId(lc.id));
        }
        if !load_case_names.insert(lc.name.clone()) {
            return Err(WriteError::InvalidField("load_case.name", format!("duplicate load case name '{}'", lc.name)));
        }
        load_case_ids.insert(lc.id);
    }

    for sl in &cat.structural_loads {
        sl.validate()?;
        if !local_ids.insert(sl.id) {
            return Err(WriteError::DuplicateElementId(sl.id));
        }
        if !load_case_ids.contains(&sl.load_case_id) {
            return Err(WriteError::InvalidField(
                "structural_load.load_case_id",
                format!("references unknown load_case_id {}", sl.load_case_id),
            ));
        }
        match sl.kind {
            StructuralLoadKind::PointLoad => {
                if !node_map.contains_key(&sl.target_id) {
                    return Err(WriteError::InvalidField(
                        "structural_load.target_id",
                        format!("PointLoad {} references unknown analytical node {}", sl.id, sl.target_id),
                    ));
                }
            }
            StructuralLoadKind::LineLoad => {
                if !member_ids.contains(&sl.target_id) {
                    return Err(WriteError::InvalidField(
                        "structural_load.target_id",
                        format!("LineLoad {} references unknown analytical member {}", sl.id, sl.target_id),
                    ));
                }
            }
        }
    }

    let mut seen_tb_sheets: BTreeSet<u32> = BTreeSet::new();
    for tb in &cat.title_blocks {
        tb.validate()?;
        if !local_ids.insert(tb.id) {
            return Err(WriteError::DuplicateElementId(tb.id));
        }
        if !seen_tb_sheets.insert(tb.sheet_id) {
            return Err(WriteError::InvalidField(
                "title_block.sheet_id",
                format!("duplicate titleblock assigned to sheet_id {}", tb.sheet_id),
            ));
        }
    }

    Ok(())
}

// --- Binary helpers (incrementally capped at 16 MiB to prevent unbounded allocation) ---

fn check_encode_cap(out: &[u8], extra: usize) -> Result<(), WriteError> {
    let next = out
        .len()
        .checked_add(extra)
        .ok_or_else(|| WriteError::InvalidField("engineering_family_catalog", "encoded size overflow".to_string()))?;
    if next > MAX_ENGINEERING_FAMILY_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField("engineering_family_catalog", format!("uncompressed size {next} exceeds 16 MiB cap")));
    }
    Ok(())
}

fn put_u8(out: &mut Vec<u8>, v: u8) -> Result<(), WriteError> {
    check_encode_cap(out, 1)?;
    out.push(v);
    Ok(())
}

fn put_u32(out: &mut Vec<u8>, v: u32) -> Result<(), WriteError> {
    check_encode_cap(out, 4)?;
    out.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put_f64(out: &mut Vec<u8>, v: f64) -> Result<(), WriteError> {
    check_encode_cap(out, 8)?;
    out.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), WriteError> {
    check_encode_cap(out, 4 + s.len())?;
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn put_opt_u32(out: &mut Vec<u8>, v: Option<u32>) -> Result<(), WriteError> {
    match v {
        None => put_u8(out, 0),
        Some(x) => {
            put_u8(out, 1)?;
            put_u32(out, x)
        }
    }
}

fn put_opt_f64(out: &mut Vec<u8>, v: Option<f64>) -> Result<(), WriteError> {
    match v {
        None => put_u8(out, 0),
        Some(x) => {
            put_u8(out, 1)?;
            put_f64(out, x)
        }
    }
}

fn put_opt_f64_3(out: &mut Vec<u8>, v: Option<[f64; 3]>) -> Result<(), WriteError> {
    match v {
        None => put_u8(out, 0),
        Some(a) => {
            put_u8(out, 1)?;
            for x in a {
                put_f64(out, x)?;
            }
            Ok(())
        }
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize, field: &'static str) -> Result<&'a [u8], WriteError> {
        let end = self.pos.checked_add(n).ok_or_else(|| WriteError::InvalidField(field, "offset overflow".to_string()))?;
        if end > self.buf.len() {
            return Err(WriteError::InvalidField(field, "unexpected EOF".to_string()));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self, field: &'static str) -> Result<u8, WriteError> {
        Ok(self.take(1, field)?[0])
    }

    fn bool_strict(&mut self, field: &'static str) -> Result<bool, WriteError> {
        match self.u8(field)? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(WriteError::InvalidField(field, format!("invalid bool tag {other}"))),
        }
    }

    fn u32(&mut self, field: &'static str) -> Result<u32, WriteError> {
        let b = self.take(4, field)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f64_finite(&mut self, field: &'static str) -> Result<f64, WriteError> {
        let b = self.take(8, field)?;
        let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        if !v.is_finite() {
            return Err(WriteError::InvalidField(field, "non-finite f64 in RCEF stream".to_string()));
        }
        Ok(v)
    }

    fn f64_3(&mut self, field: &'static str) -> Result<[f64; 3], WriteError> {
        Ok([self.f64_finite(field)?, self.f64_finite(field)?, self.f64_finite(field)?])
    }

    fn str_bounded(&mut self, field: &'static str, max_len: usize) -> Result<String, WriteError> {
        let len = self.u32(field)? as usize;
        if len > max_len {
            return Err(WriteError::InvalidField(field, format!("string length {len} exceeds cap {max_len}")));
        }
        let bytes = self.take(len, field)?;
        std::str::from_utf8(bytes).map(ToString::to_string).map_err(|_| WriteError::InvalidField(field, "invalid UTF-8".to_string()))
    }

    fn count(&mut self, field: &'static str, max: usize) -> Result<usize, WriteError> {
        let n = self.u32(field)? as usize;
        if n > max {
            return Err(WriteError::InvalidField(field, format!("count {n} exceeds cap {max}")));
        }
        Ok(n)
    }

    fn opt_u32(&mut self, field: &'static str) -> Result<Option<u32>, WriteError> {
        match self.u8(field)? {
            0 => Ok(None),
            1 => Ok(Some(self.u32(field)?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn opt_f64(&mut self, field: &'static str) -> Result<Option<f64>, WriteError> {
        match self.u8(field)? {
            0 => Ok(None),
            1 => Ok(Some(self.f64_finite(field)?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }

    fn opt_f64_3(&mut self, field: &'static str) -> Result<Option<[f64; 3]>, WriteError> {
        match self.u8(field)? {
            0 => Ok(None),
            1 => Ok(Some(self.f64_3(field)?)),
            other => Err(WriteError::InvalidField(field, format!("invalid Option tag {other}"))),
        }
    }
}

/// Encodes an `EngineeringFamilyCatalog` into a gzip-compressed `RCEF` v1 binary payload.
pub fn encode_engineering_family_catalog(cat: &EngineeringFamilyCatalog) -> Result<Vec<u8>, WriteError> {
    validate_engineering_family_catalog(cat)?;
    let mut raw = Vec::with_capacity(512);
    raw.extend_from_slice(RCEF_MAGIC);
    put_u32(&mut raw, RCEF_VERSION)?;

    put_u32(&mut raw, cat.family_formulas.len() as u32)?;
    for f in &cat.family_formulas {
        put_str(&mut raw, &f.parameter_name)?;
        put_str(&mut raw, &f.expression)?;
        put_str(&mut raw, &f.unit_label)?;
    }

    put_u32(&mut raw, cat.family_constraints.len() as u32)?;
    for c in &cat.family_constraints {
        put_u32(&mut raw, c.id)?;
        put_str(&mut raw, &c.name)?;
        put_u8(&mut raw, c.kind.to_u8())?;
        put_str(&mut raw, &c.parameter_name)?;
        put_u32(&mut raw, c.target_element_ids.len() as u32)?;
        for &tid in &c.target_element_ids {
            put_u32(&mut raw, tid)?;
        }
        put_opt_f64(&mut raw, c.min_value)?;
        put_opt_f64(&mut raw, c.max_value)?;
        put_opt_f64(&mut raw, c.locked_value)?;
        put_u8(&mut raw, u8::from(c.locked))?;
        put_opt_u32(&mut raw, c.partition_id)?;
    }

    put_u32(&mut raw, cat.mep_fitting_hydraulics.len() as u32)?;
    for h in &cat.mep_fitting_hydraulics {
        put_u32(&mut raw, h.fitting_id)?;
        put_u32(&mut raw, h.system_id)?;
        put_u8(&mut raw, h.kind.to_u8())?;
        put_f64(&mut raw, h.loss_coefficient_k)?;
        put_f64(&mut raw, h.equivalent_length_m)?;
        put_f64(&mut raw, h.design_flow_lps)?;
        put_f64(&mut raw, h.velocity_mps)?;
        put_f64(&mut raw, h.pressure_drop_pa)?;
        put_f64(&mut raw, h.insulation_thickness_mm)?;
        put_f64(&mut raw, h.lining_thickness_mm)?;
    }

    put_u32(&mut raw, cat.electrical_circuit_loads.len() as u32)?;
    for ec in &cat.electrical_circuit_loads {
        put_u32(&mut raw, ec.id)?;
        put_opt_u32(&mut raw, ec.system_id)?;
        put_str(&mut raw, &ec.panel_name)?;
        put_str(&mut raw, &ec.circuit_number)?;
        put_str(&mut raw, &ec.description)?;
        put_f64(&mut raw, ec.voltage_v)?;
        put_u8(&mut raw, ec.phases)?;
        put_f64(&mut raw, ec.power_factor)?;
        put_f64(&mut raw, ec.apparent_load_va)?;
        put_f64(&mut raw, ec.demand_factor)?;
        put_f64(&mut raw, ec.breaker_rating_a)?;
        put_str(&mut raw, &ec.wire_size_awg)?;
        put_opt_u32(&mut raw, ec.partition_id)?;
    }

    put_u32(&mut raw, cat.analytical_nodes.len() as u32)?;
    for n in &cat.analytical_nodes {
        put_u32(&mut raw, n.id)?;
        for v in n.position_m {
            put_f64(&mut raw, v)?;
        }
        put_u8(&mut raw, n.support.to_u8())?;
        put_opt_f64_3(&mut raw, n.translational_stiffness_kn_per_m)?;
        put_opt_u32(&mut raw, n.partition_id)?;
    }

    put_u32(&mut raw, cat.analytical_members.len() as u32)?;
    for m in &cat.analytical_members {
        put_u32(&mut raw, m.id)?;
        put_opt_u32(&mut raw, m.physical_element_id)?;
        put_u32(&mut raw, m.start_node_id)?;
        put_u32(&mut raw, m.end_node_id)?;
        put_str(&mut raw, &m.section_name)?;
        put_f64(&mut raw, m.area_cm2)?;
        put_f64(&mut raw, m.ix_cm4)?;
        put_f64(&mut raw, m.iy_cm4)?;
        put_f64(&mut raw, m.elastic_modulus_mpa)?;
        put_u8(&mut raw, m.start_release.to_u8())?;
        put_u8(&mut raw, m.end_release.to_u8())?;
        put_opt_u32(&mut raw, m.partition_id)?;
    }

    put_u32(&mut raw, cat.load_cases.len() as u32)?;
    for lc in &cat.load_cases {
        put_u32(&mut raw, lc.id)?;
        put_str(&mut raw, &lc.name)?;
        put_u8(&mut raw, lc.category.to_u8())?;
        put_f64(&mut raw, lc.load_factor)?;
    }

    put_u32(&mut raw, cat.structural_loads.len() as u32)?;
    for sl in &cat.structural_loads {
        put_u32(&mut raw, sl.id)?;
        put_u32(&mut raw, sl.load_case_id)?;
        put_u32(&mut raw, sl.target_id)?;
        put_u8(&mut raw, sl.kind.to_u8())?;
        for v in sl.force_kn {
            put_f64(&mut raw, v)?;
        }
        for v in sl.moment_knm {
            put_f64(&mut raw, v)?;
        }
        put_opt_u32(&mut raw, sl.partition_id)?;
    }

    put_u32(&mut raw, cat.title_blocks.len() as u32)?;
    for tb in &cat.title_blocks {
        put_u32(&mut raw, tb.id)?;
        put_u32(&mut raw, tb.sheet_id)?;
        put_str(&mut raw, &tb.family_name)?;
        put_str(&mut raw, &tb.type_name)?;
        put_u8(&mut raw, tb.paper_size.to_u8())?;
        put_f64(&mut raw, tb.width_mm)?;
        put_f64(&mut raw, tb.height_mm)?;
        put_str(&mut raw, &tb.drawn_by)?;
        put_str(&mut raw, &tb.checked_by)?;
        put_str(&mut raw, &tb.designed_by)?;
        put_str(&mut raw, &tb.approved_by)?;
        put_str(&mut raw, &tb.issue_date)?;
        put_str(&mut raw, &tb.project_number)?;
        put_str(&mut raw, &tb.project_name)?;
        put_str(&mut raw, &tb.client_name)?;
        put_str(&mut raw, &tb.scale_label)?;
        put_u32(&mut raw, tb.custom_parameters.len() as u32)?;
        for (k, v) in &tb.custom_parameters {
            put_str(&mut raw, k)?;
            put_str(&mut raw, v)?;
        }
        put_opt_u32(&mut raw, tb.partition_id)?;
    }

    gzip(&raw)
}

/// Decodes a gzip-compressed `RCEF` v1 binary payload with bounded decompression and full validation.
pub fn decode_engineering_family_catalog(gz_bytes: &[u8]) -> Result<EngineeringFamilyCatalog, WriteError> {
    let mut decoder = GzDecoder::new(gz_bytes);
    let mut limited = decoder.by_ref().take((MAX_ENGINEERING_FAMILY_CATALOG_DECOMPRESSED_BYTES as u64) + 1);
    let mut raw = Vec::new();
    limited.read_to_end(&mut raw)?;
    if raw.len() > MAX_ENGINEERING_FAMILY_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField(
            "engineering_family_catalog",
            "decompressed RCEF stream exceeds 16 MiB safety cap".to_string(),
        ));
    }

    let mut r = Reader::new(&raw);
    if r.take(4, "rcef.magic")? != RCEF_MAGIC {
        return Err(WriteError::InvalidField("rcef.magic", "invalid RCEF magic".to_string()));
    }
    let ver = r.u32("rcef.version")?;
    if ver != RCEF_VERSION {
        return Err(WriteError::InvalidField("rcef.version", format!("unsupported RCEF version {ver}")));
    }

    let f_count = r.count("rcef.family_formulas", MAX_FORMULAS)?;
    let mut family_formulas = Vec::with_capacity(f_count.min(64));
    for _ in 0..f_count {
        family_formulas.push(FamilyFormulaSpec {
            parameter_name: r.str_bounded("family_formula.parameter_name", MAX_STR_LEN)?,
            expression: r.str_bounded("family_formula.expression", MAX_FORMULA_LEN)?,
            unit_label: r.str_bounded("family_formula.unit_label", MAX_STR_LEN)?,
        });
    }

    let c_count = r.count("rcef.family_constraints", MAX_CONSTRAINTS)?;
    let mut family_constraints = Vec::with_capacity(c_count.min(64));
    for _ in 0..c_count {
        let id = r.u32("family_constraint.id")?;
        let name = r.str_bounded("family_constraint.name", MAX_STR_LEN)?;
        let kind = FamilyConstraintKind::from_u8(r.u8("family_constraint.kind")?)?;
        let parameter_name = r.str_bounded("family_constraint.parameter_name", MAX_STR_LEN)?;
        let t_count = r.count("family_constraint.target_element_ids", MAX_CONSTRAINT_TARGETS)?;
        let mut target_element_ids = Vec::with_capacity(t_count.min(32));
        for _ in 0..t_count {
            target_element_ids.push(r.u32("family_constraint.target_element_ids")?);
        }
        family_constraints.push(FamilyConstraintSpec {
            id,
            name,
            kind,
            parameter_name,
            target_element_ids,
            min_value: r.opt_f64("family_constraint.min_value")?,
            max_value: r.opt_f64("family_constraint.max_value")?,
            locked_value: r.opt_f64("family_constraint.locked_value")?,
            locked: r.bool_strict("family_constraint.locked")?,
            partition_id: r.opt_u32("family_constraint.partition_id")?,
        });
    }

    let h_count = r.count("rcef.mep_fitting_hydraulics", MAX_MEP_HYDRAULICS)?;
    let mut mep_fitting_hydraulics = Vec::with_capacity(h_count.min(64));
    for _ in 0..h_count {
        mep_fitting_hydraulics.push(MepFittingHydraulicSpec {
            fitting_id: r.u32("mep_fitting_hydraulic.fitting_id")?,
            system_id: r.u32("mep_fitting_hydraulic.system_id")?,
            kind: MepFittingHydraulicKind::from_u8(r.u8("mep_fitting_hydraulic.kind")?)?,
            loss_coefficient_k: r.f64_finite("mep_fitting_hydraulic.loss_coefficient_k")?,
            equivalent_length_m: r.f64_finite("mep_fitting_hydraulic.equivalent_length_m")?,
            design_flow_lps: r.f64_finite("mep_fitting_hydraulic.design_flow_lps")?,
            velocity_mps: r.f64_finite("mep_fitting_hydraulic.velocity_mps")?,
            pressure_drop_pa: r.f64_finite("mep_fitting_hydraulic.pressure_drop_pa")?,
            insulation_thickness_mm: r.f64_finite("mep_fitting_hydraulic.insulation_thickness_mm")?,
            lining_thickness_mm: r.f64_finite("mep_fitting_hydraulic.lining_thickness_mm")?,
        });
    }

    let ec_count = r.count("rcef.electrical_circuit_loads", MAX_ELECTRICAL_CIRCUITS)?;
    let mut electrical_circuit_loads = Vec::with_capacity(ec_count.min(64));
    for _ in 0..ec_count {
        electrical_circuit_loads.push(ElectricalCircuitLoadSpec {
            id: r.u32("electrical_circuit_load.id")?,
            system_id: r.opt_u32("electrical_circuit_load.system_id")?,
            panel_name: r.str_bounded("electrical_circuit_load.panel_name", MAX_STR_LEN)?,
            circuit_number: r.str_bounded("electrical_circuit_load.circuit_number", MAX_STR_LEN)?,
            description: r.str_bounded("electrical_circuit_load.description", MAX_STR_LEN)?,
            voltage_v: r.f64_finite("electrical_circuit_load.voltage_v")?,
            phases: r.u8("electrical_circuit_load.phases")?,
            power_factor: r.f64_finite("electrical_circuit_load.power_factor")?,
            apparent_load_va: r.f64_finite("electrical_circuit_load.apparent_load_va")?,
            demand_factor: r.f64_finite("electrical_circuit_load.demand_factor")?,
            breaker_rating_a: r.f64_finite("electrical_circuit_load.breaker_rating_a")?,
            wire_size_awg: r.str_bounded("electrical_circuit_load.wire_size_awg", MAX_STR_LEN)?,
            partition_id: r.opt_u32("electrical_circuit_load.partition_id")?,
        });
    }

    let n_count = r.count("rcef.analytical_nodes", MAX_ANALYTICAL_NODES)?;
    let mut analytical_nodes = Vec::with_capacity(n_count.min(64));
    for _ in 0..n_count {
        analytical_nodes.push(AnalyticalNodeSpec {
            id: r.u32("analytical_node.id")?,
            position_m: r.f64_3("analytical_node.position_m")?,
            support: BoundarySupportKind::from_u8(r.u8("analytical_node.support")?)?,
            translational_stiffness_kn_per_m: r.opt_f64_3("analytical_node.translational_stiffness_kn_per_m")?,
            partition_id: r.opt_u32("analytical_node.partition_id")?,
        });
    }

    let m_count = r.count("rcef.analytical_members", MAX_ANALYTICAL_MEMBERS)?;
    let mut analytical_members = Vec::with_capacity(m_count.min(64));
    for _ in 0..m_count {
        analytical_members.push(AnalyticalMemberSpec {
            id: r.u32("analytical_member.id")?,
            physical_element_id: r.opt_u32("analytical_member.physical_element_id")?,
            start_node_id: r.u32("analytical_member.start_node_id")?,
            end_node_id: r.u32("analytical_member.end_node_id")?,
            section_name: r.str_bounded("analytical_member.section_name", MAX_STR_LEN)?,
            area_cm2: r.f64_finite("analytical_member.area_cm2")?,
            ix_cm4: r.f64_finite("analytical_member.ix_cm4")?,
            iy_cm4: r.f64_finite("analytical_member.iy_cm4")?,
            elastic_modulus_mpa: r.f64_finite("analytical_member.elastic_modulus_mpa")?,
            start_release: EndReleaseKind::from_u8(r.u8("analytical_member.start_release")?)?,
            end_release: EndReleaseKind::from_u8(r.u8("analytical_member.end_release")?)?,
            partition_id: r.opt_u32("analytical_member.partition_id")?,
        });
    }

    let lc_count = r.count("rcef.load_cases", MAX_LOAD_CASES)?;
    let mut load_cases = Vec::with_capacity(lc_count.min(32));
    for _ in 0..lc_count {
        load_cases.push(LoadCaseSpec {
            id: r.u32("load_case.id")?,
            name: r.str_bounded("load_case.name", MAX_STR_LEN)?,
            category: LoadCaseCategory::from_u8(r.u8("load_case.category")?)?,
            load_factor: r.f64_finite("load_case.load_factor")?,
        });
    }

    let sl_count = r.count("rcef.structural_loads", MAX_STRUCTURAL_LOADS)?;
    let mut structural_loads = Vec::with_capacity(sl_count.min(64));
    for _ in 0..sl_count {
        structural_loads.push(StructuralLoadSpec {
            id: r.u32("structural_load.id")?,
            load_case_id: r.u32("structural_load.load_case_id")?,
            target_id: r.u32("structural_load.target_id")?,
            kind: StructuralLoadKind::from_u8(r.u8("structural_load.kind")?)?,
            force_kn: r.f64_3("structural_load.force_kn")?,
            moment_knm: r.f64_3("structural_load.moment_knm")?,
            partition_id: r.opt_u32("structural_load.partition_id")?,
        });
    }

    let tb_count = r.count("rcef.title_blocks", MAX_TITLE_BLOCKS)?;
    let mut title_blocks = Vec::with_capacity(tb_count.min(32));
    for _ in 0..tb_count {
        let id = r.u32("title_block.id")?;
        let sheet_id = r.u32("title_block.sheet_id")?;
        let family_name = r.str_bounded("title_block.family_name", MAX_STR_LEN)?;
        let type_name = r.str_bounded("title_block.type_name", MAX_STR_LEN)?;
        let paper_size = PaperSizeSpec::from_u8(r.u8("title_block.paper_size")?)?;
        let width_mm = r.f64_finite("title_block.width_mm")?;
        let height_mm = r.f64_finite("title_block.height_mm")?;
        let drawn_by = r.str_bounded("title_block.drawn_by", MAX_STR_LEN)?;
        let checked_by = r.str_bounded("title_block.checked_by", MAX_STR_LEN)?;
        let designed_by = r.str_bounded("title_block.designed_by", MAX_STR_LEN)?;
        let approved_by = r.str_bounded("title_block.approved_by", MAX_STR_LEN)?;
        let issue_date = r.str_bounded("title_block.issue_date", MAX_STR_LEN)?;
        let project_number = r.str_bounded("title_block.project_number", MAX_STR_LEN)?;
        let project_name = r.str_bounded("title_block.project_name", MAX_STR_LEN)?;
        let client_name = r.str_bounded("title_block.client_name", MAX_STR_LEN)?;
        let scale_label = r.str_bounded("title_block.scale_label", MAX_STR_LEN)?;
        let cp_count = r.count("title_block.custom_parameters", MAX_CUSTOM_PARAMS)?;
        let mut custom_parameters = Vec::with_capacity(cp_count.min(16));
        for _ in 0..cp_count {
            let k = r.str_bounded("title_block.custom_parameters.key", MAX_STR_LEN)?;
            let v = r.str_bounded("title_block.custom_parameters.value", MAX_STR_LEN)?;
            custom_parameters.push((k, v));
        }
        let partition_id = r.opt_u32("title_block.partition_id")?;
        title_blocks.push(TitleBlockSpec {
            id,
            sheet_id,
            family_name,
            type_name,
            paper_size,
            width_mm,
            height_mm,
            drawn_by,
            checked_by,
            designed_by,
            approved_by,
            issue_date,
            project_number,
            project_name,
            client_name,
            scale_label,
            custom_parameters,
            partition_id,
        });
    }

    if r.pos != raw.len() {
        return Err(WriteError::InvalidField(
            "rcef.trailing_bytes",
            format!("{} unexpected trailing bytes in RCEF stream", raw.len() - r.pos),
        ));
    }

    let cat = EngineeringFamilyCatalog {
        family_formulas,
        family_constraints,
        mep_fitting_hydraulics,
        electrical_circuit_loads,
        analytical_nodes,
        analytical_members,
        load_cases,
        structural_loads,
        title_blocks,
    };
    validate_engineering_family_catalog(&cat)?;
    Ok(cat)
}

// ============================================================================
// 6. RvtWriter Builders, Live Engineering Analyzers & Validation
// ============================================================================

impl RvtWriter {
    pub fn add_family_formula(&mut self, spec: FamilyFormulaSpec) -> &mut Self {
        self.family_formulas.push(spec);
        self
    }

    pub fn add_family_constraint(&mut self, spec: FamilyConstraintSpec) -> &mut Self {
        self.family_constraints.push(spec);
        self
    }

    pub fn add_mep_fitting_hydraulic(&mut self, spec: MepFittingHydraulicSpec) -> &mut Self {
        self.mep_fitting_hydraulics.push(spec);
        self
    }

    pub fn add_electrical_circuit_load(&mut self, spec: ElectricalCircuitLoadSpec) -> &mut Self {
        self.electrical_circuit_loads.push(spec);
        self
    }

    pub fn add_analytical_node(&mut self, spec: AnalyticalNodeSpec) -> &mut Self {
        self.analytical_nodes.push(spec);
        self
    }

    pub fn add_analytical_member(&mut self, spec: AnalyticalMemberSpec) -> &mut Self {
        self.analytical_members.push(spec);
        self
    }

    pub fn add_load_case(&mut self, spec: LoadCaseSpec) -> &mut Self {
        self.load_cases.push(spec);
        self
    }

    pub fn add_structural_load(&mut self, spec: StructuralLoadSpec) -> &mut Self {
        self.structural_loads.push(spec);
        self
    }

    pub fn add_title_block(&mut self, spec: TitleBlockSpec) -> &mut Self {
        self.title_blocks.push(spec);
        self
    }

    pub fn engineering_family_catalog(&self) -> Option<EngineeringFamilyCatalog> {
        let cat = EngineeringFamilyCatalog {
            family_formulas: self.family_formulas.clone(),
            family_constraints: self.family_constraints.clone(),
            mep_fitting_hydraulics: self.mep_fitting_hydraulics.clone(),
            electrical_circuit_loads: self.electrical_circuit_loads.clone(),
            analytical_nodes: self.analytical_nodes.clone(),
            analytical_members: self.analytical_members.clone(),
            load_cases: self.load_cases.clone(),
            structural_loads: self.structural_loads.clone(),
            title_blocks: self.title_blocks.clone(),
        };
        if cat.is_empty() { None } else { Some(cat) }
    }

    /// Evaluates all registered `family_formulas` in topological order starting from `base_values`,
    /// then checks all `family_constraints`.
    pub fn evaluate_family_formulas(&self, base_values: &BTreeMap<String, f64>) -> Result<FamilyFormulaEvaluation, WriteError> {
        for (k, &v) in base_values {
            check_identifier("base_values.key", k)?;
            if !v.is_finite() {
                return Err(WriteError::InvalidField("base_values", format!("parameter '{k}' must be finite")));
            }
        }
        let (order, asts) = topological_sort_formulas(&self.family_formulas)?;
        let mut env = base_values.clone();
        for name in &order {
            let expr = &asts[name];
            let val = eval_expr(expr, &env)?;
            env.insert(name.clone(), val);
        }

        let mut constraint_results = Vec::with_capacity(self.family_constraints.len());
        let mut all_ok = true;
        for c in &self.family_constraints {
            c.validate()?;
            let &val = env.get(&c.parameter_name).ok_or_else(|| {
                WriteError::InvalidField(
                    "family_constraint.parameter_name",
                    format!("constraint '{}' references unevaluated parameter '{}'", c.name, c.parameter_name),
                )
            })?;
            let mut satisfied = true;
            let mut reasons = Vec::new();
            if let Some(lo) = c.min_value
                && val < lo - 1e-9
            {
                satisfied = false;
                reasons.push(format!("{val:.4} < min {lo:.4}"));
            }
            if let Some(hi) = c.max_value
                && val > hi + 1e-9
            {
                satisfied = false;
                reasons.push(format!("{val:.4} > max {hi:.4}"));
            }
            if c.locked
                && let Some(lv) = c.locked_value
                && (val - lv).abs() > 1e-6
            {
                satisfied = false;
                reasons.push(format!("{val:.4} != locked {lv:.4}"));
            }
            if !satisfied {
                all_ok = false;
            }
            constraint_results.push(ConstraintCheckResult {
                constraint_id: c.id,
                name: c.name.clone(),
                parameter_name: c.parameter_name.clone(),
                evaluated_value: val,
                satisfied,
                detail: if satisfied { "OK".to_string() } else { reasons.join("; ") },
            });
        }

        Ok(FamilyFormulaEvaluation { values: env, evaluation_order: order, constraint_results, all_constraints_satisfied: all_ok })
    }

    /// Aggregates ASHRAE/Darcy-Weisbach hydraulic pressure drop & velocity limits for `system_id`.
    pub fn analyze_mep_hydraulics(&self, system_id: u32) -> Result<MepHydraulicSummary, WriteError> {
        let sys = self
            .mep_systems
            .iter()
            .find(|s| s.id == system_id)
            .ok_or_else(|| WriteError::InvalidField("system_id", format!("unknown MEP system_id {system_id}")))?;
        let st = self
            .mep_system_types
            .iter()
            .find(|t| t.id == sys.type_id)
            .ok_or_else(|| WriteError::InvalidField("system_type_id", format!("unknown MEP system type {}", sys.type_id)))?;
        let domain = st.classification.domain();
        let velocity_limit_mps = match domain {
            MepSystemDomain::Hvac => 10.0,
            MepSystemDomain::Piping => 2.4,
            MepSystemDomain::Electrical => {
                return Err(WriteError::InvalidField(
                    "system_id",
                    format!("MEP system {system_id} is Electrical; use analyze_electrical_panel"),
                ));
            }
        };

        let mut fitting_count = 0usize;
        let mut total_pressure_drop_pa = 0.0;
        let mut total_equivalent_length_m = 0.0;
        let mut peak_flow_lps = 0.0f64;
        let mut max_velocity_mps = 0.0f64;

        for h in self.mep_fitting_hydraulics.iter().filter(|h| h.system_id == system_id) {
            h.validate()?;
            fitting_count += 1;
            total_pressure_drop_pa += h.pressure_drop_pa;
            total_equivalent_length_m += h.equivalent_length_m;
            if !total_pressure_drop_pa.is_finite() || !total_equivalent_length_m.is_finite() {
                return Err(WriteError::InvalidField("mep_fitting_hydraulic", "hydraulic total overflowed finite f64 range".to_string()));
            }
            peak_flow_lps = peak_flow_lps.max(h.design_flow_lps);
            max_velocity_mps = max_velocity_mps.max(h.velocity_mps);
        }

        Ok(MepHydraulicSummary {
            system_id,
            system_name: sys.name.clone(),
            fitting_count,
            total_pressure_drop_pa,
            total_equivalent_length_m,
            peak_flow_lps,
            max_velocity_mps,
            velocity_limit_mps,
            velocity_exceeded: max_velocity_mps > velocity_limit_mps,
        })
    }

    /// Generates a live Electrical Panel Schedule with NEC 80% continuous-load breaker checks.
    pub fn analyze_electrical_panel(&self, panel_name: &str) -> Result<ElectricalPanelSchedule, WriteError> {
        check_clean_nonempty("panel_name", panel_name)?;
        let matching: Vec<&ElectricalCircuitLoadSpec> =
            self.electrical_circuit_loads.iter().filter(|c| c.panel_name == panel_name).collect();
        if matching.is_empty() {
            return Err(WriteError::InvalidField("panel_name", format!("no circuits found for panel '{panel_name}'")));
        }

        let mut rows = Vec::with_capacity(matching.len());
        let mut total_connected_va = 0.0;
        let mut total_demand_va = 0.0;
        let mut total_real_load_w = 0.0;
        let mut overloaded_circuit_count = 0usize;

        for c in matching {
            c.validate()?;
            let connected_va = c.apparent_load_va;
            let demand_va = connected_va * c.demand_factor;
            let real_load_w = demand_va * c.power_factor;
            let current_a = if c.phases == 1 { demand_va / c.voltage_v } else { demand_va / (3.0f64.sqrt() * c.voltage_v) };
            let breaker_utilization_pct = (current_a / c.breaker_rating_a) * 100.0;
            let continuous_overload = current_a > 0.8 * c.breaker_rating_a;
            if continuous_overload {
                overloaded_circuit_count += 1;
            }
            total_connected_va += connected_va;
            total_demand_va += demand_va;
            total_real_load_w += real_load_w;
            if !demand_va.is_finite()
                || !real_load_w.is_finite()
                || !current_a.is_finite()
                || !breaker_utilization_pct.is_finite()
                || !total_connected_va.is_finite()
                || !total_demand_va.is_finite()
                || !total_real_load_w.is_finite()
            {
                return Err(WriteError::InvalidField(
                    "electrical_circuit_load",
                    format!("circuit {} load calculation overflowed finite f64 range", c.id),
                ));
            }
            rows.push(ElectricalCircuitRow {
                circuit_id: c.id,
                circuit_number: c.circuit_number.clone(),
                description: c.description.clone(),
                voltage_v: c.voltage_v,
                phases: c.phases,
                connected_va,
                demand_va,
                real_load_w,
                current_a,
                breaker_rating_a: c.breaker_rating_a,
                breaker_utilization_pct,
                continuous_overload,
                wire_size_awg: c.wire_size_awg.clone(),
            });
        }
        rows.sort_by(|a, b| a.circuit_number.cmp(&b.circuit_number).then_with(|| a.circuit_id.cmp(&b.circuit_id)));

        Ok(ElectricalPanelSchedule {
            panel_name: panel_name.to_string(),
            rows,
            total_connected_va,
            total_demand_va,
            total_real_load_w,
            overloaded_circuit_count,
        })
    }

    /// Integrates all structural point & line loads over the analytical model into per-case and
    /// global unfactored/factored force resultants.
    pub fn analyze_structural_loads(&self) -> Result<StructuralLoadSummary, WriteError> {
        let mut node_pos: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
        let mut supported_node_count = 0usize;
        for n in &self.analytical_nodes {
            n.validate()?;
            if n.support != BoundarySupportKind::Free {
                supported_node_count += 1;
            }
            node_pos.insert(n.id, n.position_m);
        }

        let mut member_len: BTreeMap<u32, f64> = BTreeMap::new();
        let mut total_member_length_m = 0.0;
        for m in &self.analytical_members {
            m.validate()?;
            let &p0 = node_pos
                .get(&m.start_node_id)
                .ok_or_else(|| WriteError::InvalidField("analytical_member.start_node_id", format!("unknown node {}", m.start_node_id)))?;
            let &p1 = node_pos
                .get(&m.end_node_id)
                .ok_or_else(|| WriteError::InvalidField("analytical_member.end_node_id", format!("unknown node {}", m.end_node_id)))?;
            let len = node_dist_m(p0, p1);
            if !len.is_finite() || len < 1e-4 {
                return Err(WriteError::InvalidField("analytical_member", format!("degenerate or non-finite member length {}", m.id)));
            }
            total_member_length_m += len;
            if !total_member_length_m.is_finite() {
                return Err(WriteError::InvalidField("analytical_member", "total member length overflowed finite f64 range".to_string()));
            }
            member_len.insert(m.id, len);
        }

        let mut per_case_map: BTreeMap<u32, LoadCaseResultant> = BTreeMap::new();
        for lc in &self.load_cases {
            lc.validate()?;
            per_case_map.insert(
                lc.id,
                LoadCaseResultant {
                    load_case_id: lc.id,
                    name: lc.name.clone(),
                    category: lc.category,
                    load_factor: lc.load_factor,
                    load_count: 0,
                    unfactored_force_kn: [0.0; 3],
                    factored_force_kn: [0.0; 3],
                    unfactored_moment_knm: [0.0; 3],
                    factored_moment_knm: [0.0; 3],
                },
            );
        }

        for sl in &self.structural_loads {
            sl.validate()?;
            let scale = match sl.kind {
                StructuralLoadKind::PointLoad => {
                    if !node_pos.contains_key(&sl.target_id) {
                        return Err(WriteError::InvalidField(
                            "structural_load.target_id",
                            format!("unknown analytical node {}", sl.target_id),
                        ));
                    }
                    1.0
                }
                StructuralLoadKind::LineLoad => *member_len.get(&sl.target_id).ok_or_else(|| {
                    WriteError::InvalidField("structural_load.target_id", format!("unknown analytical member {}", sl.target_id))
                })?,
            };
            let entry = per_case_map.get_mut(&sl.load_case_id).ok_or_else(|| {
                WriteError::InvalidField("structural_load.load_case_id", format!("unknown load_case_id {}", sl.load_case_id))
            })?;
            entry.load_count += 1;
            for i in 0..3 {
                let df = sl.force_kn[i] * scale;
                let dm = sl.moment_knm[i] * scale;
                entry.unfactored_force_kn[i] += df;
                entry.factored_force_kn[i] += df * entry.load_factor;
                entry.unfactored_moment_knm[i] += dm;
                entry.factored_moment_knm[i] += dm * entry.load_factor;
                if !entry.unfactored_force_kn[i].is_finite()
                    || !entry.factored_force_kn[i].is_finite()
                    || !entry.unfactored_moment_knm[i].is_finite()
                    || !entry.factored_moment_knm[i].is_finite()
                {
                    return Err(WriteError::InvalidField(
                        "structural_load",
                        format!("load {} resultant overflowed finite f64 range", sl.id),
                    ));
                }
            }
        }

        let mut unfactored_total_force_kn = [0.0; 3];
        let mut factored_total_force_kn = [0.0; 3];
        let mut unfactored_total_moment_knm = [0.0; 3];
        let mut factored_total_moment_knm = [0.0; 3];
        let mut per_case = Vec::with_capacity(per_case_map.len());
        for (_, r) in per_case_map {
            for i in 0..3 {
                unfactored_total_force_kn[i] += r.unfactored_force_kn[i];
                factored_total_force_kn[i] += r.factored_force_kn[i];
                unfactored_total_moment_knm[i] += r.unfactored_moment_knm[i];
                factored_total_moment_knm[i] += r.factored_moment_knm[i];
                if !unfactored_total_force_kn[i].is_finite()
                    || !factored_total_force_kn[i].is_finite()
                    || !unfactored_total_moment_knm[i].is_finite()
                    || !factored_total_moment_knm[i].is_finite()
                {
                    return Err(WriteError::InvalidField(
                        "structural_load",
                        "global structural load resultant overflowed finite f64 range".to_string(),
                    ));
                }
            }
            per_case.push(r);
        }

        Ok(StructuralLoadSummary {
            node_count: self.analytical_nodes.len(),
            supported_node_count,
            member_count: self.analytical_members.len(),
            total_member_length_m,
            has_boundary_support: supported_node_count > 0,
            per_case,
            unfactored_total_force_kn,
            factored_total_force_kn,
            unfactored_total_moment_knm,
            factored_total_moment_knm,
        })
    }

    /// Generates the live Drawing List joining all sheets, titleblocks, and latest revisions.
    pub fn drawing_list(&self) -> Result<DrawingList, WriteError> {
        let tb_by_sheet: BTreeMap<u32, &TitleBlockSpec> = self.title_blocks.iter().map(|tb| (tb.sheet_id, tb)).collect();
        let mut rows = Vec::with_capacity(self.sheets.len());
        for s in &self.sheets {
            let rev_sched = self.sheet_revision_schedule(s.id)?;
            let (latest_rev_num, latest_rev_date) =
                rev_sched.rows.last().map(|r| (r.revision_number.clone(), r.date.clone())).unwrap_or_default();
            let tb = tb_by_sheet.get(&s.id);
            rows.push(DrawingListRow {
                sheet_id: s.id,
                sheet_number: s.sheet_number.clone(),
                sheet_name: s.sheet_name.clone(),
                title_block_name: tb.map(|t| format!("{}: {}", t.family_name, t.type_name)).unwrap_or_else(|| s.title_block_name.clone()),
                scale_label: tb.map(|t| t.scale_label.clone()).unwrap_or_default(),
                drawn_by: tb.map(|t| t.drawn_by.clone()).unwrap_or_default(),
                checked_by: tb.map(|t| t.checked_by.clone()).unwrap_or_default(),
                issue_date: tb.map(|t| t.issue_date.clone()).unwrap_or_default(),
                latest_revision_number: latest_rev_num,
                latest_revision_date: latest_rev_date,
                viewport_count: s.viewports.len(),
            });
        }
        rows.sort_by(|a, b| a.sheet_number.cmp(&b.sheet_number).then_with(|| a.sheet_id.cmp(&b.sheet_id)));
        Ok(DrawingList { rows })
    }

    pub(crate) fn validate_phase12(&self, ids: &mut BTreeSet<u32>) -> Result<(), WriteError> {
        if let Some(cat) = self.engineering_family_catalog() {
            validate_engineering_family_catalog(&cat)?;
        } else {
            return Ok(());
        }

        let fitting_kind: BTreeMap<u32, MepFittingKind> = self.mep_fittings.iter().map(|f| (f.id, f.kind)).collect();
        let sys_info: BTreeMap<u32, (MepSystemDomain, &[u32])> = self
            .mep_systems
            .iter()
            .filter_map(|s| {
                self.mep_system_types
                    .iter()
                    .find(|t| t.id == s.type_id)
                    .map(|t| (s.id, (t.classification.domain(), s.member_ids.as_slice())))
            })
            .collect();
        let sheet_map: BTreeMap<u32, (f64, f64)> = self.sheets.iter().map(|s| (s.id, (s.width_mm, s.height_mm))).collect();

        for c in &self.family_constraints {
            if !ids.insert(c.id) {
                return Err(WriteError::DuplicateElementId(c.id));
            }
        }
        for h in &self.mep_fitting_hydraulics {
            let Some(&fk) = fitting_kind.get(&h.fitting_id) else {
                return Err(WriteError::InvalidField(
                    "mep_fitting_hydraulic.fitting_id",
                    format!("references unknown mep_fitting {}", h.fitting_id),
                ));
            };
            let Some(&(domain, members)) = sys_info.get(&h.system_id) else {
                return Err(WriteError::InvalidField(
                    "mep_fitting_hydraulic.system_id",
                    format!("references unknown MEP system {}", h.system_id),
                ));
            };
            match domain {
                MepSystemDomain::Hvac => {
                    if !matches!(fk, MepFittingKind::DuctFitting | MepFittingKind::AirTerminal | MepFittingKind::MechanicalEquipment) {
                        return Err(WriteError::InvalidField(
                            "mep_fitting_hydraulic.fitting_id",
                            format!("fitting {} ({fk:?}) is incompatible with HVAC system {}", h.fitting_id, h.system_id),
                        ));
                    }
                }
                MepSystemDomain::Piping => {
                    if !matches!(
                        fk,
                        MepFittingKind::PipeFitting
                            | MepFittingKind::Sprinkler
                            | MepFittingKind::PlumbingFixture
                            | MepFittingKind::MechanicalEquipment
                    ) {
                        return Err(WriteError::InvalidField(
                            "mep_fitting_hydraulic.fitting_id",
                            format!("fitting {} ({fk:?}) is incompatible with Piping system {}", h.fitting_id, h.system_id),
                        ));
                    }
                }
                MepSystemDomain::Electrical => {
                    return Err(WriteError::InvalidField(
                        "mep_fitting_hydraulic.system_id",
                        format!("hydraulic fitting cannot bind to Electrical system {}", h.system_id),
                    ));
                }
            }
            if !members.contains(&h.fitting_id) {
                return Err(WriteError::InvalidField(
                    "mep_fitting_hydraulic.fitting_id",
                    format!("fitting {} is not a member of MEP system {}", h.fitting_id, h.system_id),
                ));
            }
        }
        for ec in &self.electrical_circuit_loads {
            if !ids.insert(ec.id) {
                return Err(WriteError::DuplicateElementId(ec.id));
            }
            if let Some(sid) = ec.system_id {
                match sys_info.get(&sid).map(|(d, _)| *d) {
                    Some(MepSystemDomain::Electrical) => {}
                    Some(_) => {
                        return Err(WriteError::InvalidField(
                            "electrical_circuit_load.system_id",
                            format!("circuit {} must reference an Electrical MEP system", ec.id),
                        ));
                    }
                    None => {
                        return Err(WriteError::InvalidField(
                            "electrical_circuit_load.system_id",
                            format!("references unknown MEP system {sid}"),
                        ));
                    }
                }
            }
        }
        for n in &self.analytical_nodes {
            if !ids.insert(n.id) {
                return Err(WriteError::DuplicateElementId(n.id));
            }
        }
        for m in &self.analytical_members {
            if !ids.insert(m.id) {
                return Err(WriteError::DuplicateElementId(m.id));
            }
            if let Some(pid) = m.physical_element_id {
                let valid = self.elements.iter().any(|e| {
                    e.id == pid
                        && matches!(
                            e.category,
                            CategoryId::Beam
                                | CategoryId::Column
                                | CategoryId::StructuralColumn
                                | CategoryId::StructuralFoundation
                                | CategoryId::Wall
                                | CategoryId::Floor
                        )
                });
                if !valid {
                    return Err(WriteError::InvalidField(
                        "analytical_member.physical_element_id",
                        format!("member {} references unknown or non-structural element {pid}", m.id),
                    ));
                }
            }
        }
        for lc in &self.load_cases {
            if !ids.insert(lc.id) {
                return Err(WriteError::DuplicateElementId(lc.id));
            }
        }
        for sl in &self.structural_loads {
            if !ids.insert(sl.id) {
                return Err(WriteError::DuplicateElementId(sl.id));
            }
        }
        for tb in &self.title_blocks {
            if !ids.insert(tb.id) {
                return Err(WriteError::DuplicateElementId(tb.id));
            }
            let Some(&(sw, sh)) = sheet_map.get(&tb.sheet_id) else {
                return Err(WriteError::InvalidField(
                    "title_block.sheet_id",
                    format!("titleblock {} references unknown sheet_id {}", tb.id, tb.sheet_id),
                ));
            };
            if (tb.width_mm - sw).abs() > TITLEBLOCK_DIM_TOL_MM || (tb.height_mm - sh).abs() > TITLEBLOCK_DIM_TOL_MM {
                return Err(WriteError::InvalidField(
                    "title_block",
                    format!(
                        "titleblock {} dimensions ({}x{} mm) do not match sheet {} ({}x{} mm)",
                        tb.id, tb.width_mm, tb.height_mm, tb.sheet_id, sw, sh
                    ),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn analytical_member_bounds_ft(&self, member: &AnalyticalMemberSpec) -> Result<FeetBox, WriteError> {
        let p0 = self
            .analytical_nodes
            .iter()
            .find(|n| n.id == member.start_node_id)
            .map(|n| n.position_m)
            .ok_or_else(|| WriteError::InvalidField("analytical_member.start_node_id", "unknown node".to_string()))?;
        let p1 = self
            .analytical_nodes
            .iter()
            .find(|n| n.id == member.end_node_id)
            .map(|n| n.position_m)
            .ok_or_else(|| WriteError::InvalidField("analytical_member.end_node_id", "unknown node".to_string()))?;
        let pad = 0.05;
        FeetBox::from_feet(
            [
                (p0[0].min(p1[0]) - pad) / METERS_PER_FOOT,
                (p0[1].min(p1[1]) - pad) / METERS_PER_FOOT,
                (p0[2].min(p1[2]) - pad) / METERS_PER_FOOT,
            ],
            [
                (p0[0].max(p1[0]) + pad) / METERS_PER_FOOT,
                (p0[1].max(p1[1]) + pad) / METERS_PER_FOOT,
                (p0[2].max(p1[2]) + pad) / METERS_PER_FOOT,
            ],
        )
    }

    pub(crate) fn structural_load_bounds_ft(&self, load: &StructuralLoadSpec) -> Result<FeetBox, WriteError> {
        match load.kind {
            StructuralLoadKind::PointLoad => {
                let n = self
                    .analytical_nodes
                    .iter()
                    .find(|n| n.id == load.target_id)
                    .ok_or_else(|| WriteError::InvalidField("structural_load.target_id", "unknown node".to_string()))?;
                n.bounds_ft()
            }
            StructuralLoadKind::LineLoad => {
                let m = self
                    .analytical_members
                    .iter()
                    .find(|m| m.id == load.target_id)
                    .ok_or_else(|| WriteError::InvalidField("structural_load.target_id", "unknown member".to_string()))?;
                self.analytical_member_bounds_ft(m)
            }
        }
    }
}
