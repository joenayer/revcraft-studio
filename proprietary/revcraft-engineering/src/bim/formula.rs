//! Revit-style parametric formula evaluator with recursive-descent parsing
//! and topological dependency evaluation (with cycle detection).

use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FormulaError {
    #[error("formula parse error: {0}")]
    Parse(String),
    #[error("unknown parameter reference: {0}")]
    UnknownParam(String),
    #[error("cyclic formula dependency involving: {0}")]
    Cycle(String),
    #[error("math domain error: {0}")]
    Math(String),
}

/// Evaluates a single Revit-style arithmetic/function formula against `vars`.
/// Supports `+`, `-`, `*`, `/`, `^`, comparisons (`<`, `<=`, `>`, `>=`, `=`),
/// parentheses, `if(cond, a, b)`, `min(a, b)`, `max(a, b)`, `abs(x)`, `round(x)`,
/// `floor(x)`, `ceil(x)`, `sqrt(x)`, `sin(x)`, `cos(x)`, `tan(x)`, `pi`.
pub fn eval_formula(expr: &str, vars: &BTreeMap<String, f64>) -> Result<f64, FormulaError> {
    let tokens = tokenize(expr)?;
    let mut parser = Parser { tokens: &tokens, pos: 0, vars };
    let val = parser.parse_expr()?;
    if parser.pos < parser.tokens.len() {
        return Err(FormulaError::Parse(format!("unexpected trailing token: {:?}", parser.tokens[parser.pos])));
    }
    if !val.is_finite() {
        return Err(FormulaError::Math("non-finite result".to_string()));
    }
    Ok(val)
}

/// Evaluates an interdependent map of formulas in dependency order, updating `values`.
pub fn solve_formulas(formulas: &BTreeMap<String, String>, values: &mut BTreeMap<String, f64>) -> Result<(), FormulaError> {
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let keys: Vec<String> = formulas.keys().cloned().collect();
    for key in keys {
        resolve_one(&key, formulas, values, &mut visiting, &mut visited)?;
    }
    Ok(())
}

fn resolve_one(
    name: &str,
    formulas: &BTreeMap<String, String>,
    values: &mut BTreeMap<String, f64>,
    visiting: &mut BTreeSet<String>,
    visited: &mut BTreeSet<String>,
) -> Result<(), FormulaError> {
    if visited.contains(name) {
        return Ok(());
    }
    if !visiting.insert(name.to_string()) {
        return Err(FormulaError::Cycle(name.to_string()));
    }
    if let Some(expr) = formulas.get(name) {
        for dep in extract_identifiers(expr) {
            if formulas.contains_key(&dep) {
                resolve_one(&dep, formulas, values, visiting, visited)?;
            }
        }
        let v = eval_formula(expr, values)?;
        values.insert(name.to_string(), v);
    }
    visiting.remove(name);
    visited.insert(name.to_string());
    Ok(())
}

fn extract_identifiers(expr: &str) -> Vec<String> {
    let Ok(tokens) = tokenize(expr) else {
        return Vec::new();
    };
    let builtins = ["if", "min", "max", "abs", "round", "floor", "ceil", "sqrt", "sin", "cos", "tan", "pi"];
    tokens
        .into_iter()
        .filter_map(|t| match t {
            Tok::Ident(s) if !builtins.contains(&s.to_ascii_lowercase().as_str()) => Some(s),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, FormulaError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && i + 1 < bytes.len() && (bytes[i + 1] as char).is_ascii_digit()) {
            let start = i;
            while i < bytes.len() && ((bytes[i] as char).is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let num: f64 = input[start..i].parse().map_err(|e| FormulaError::Parse(format!("bad number: {e}")))?;
            out.push(Tok::Num(num));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < bytes.len() && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(input[start..i].to_string()));
            continue;
        }
        match c {
            '+' => out.push(Tok::Plus),
            '-' => out.push(Tok::Minus),
            '*' => out.push(Tok::Star),
            '/' => out.push(Tok::Slash),
            '^' => out.push(Tok::Caret),
            '(' => out.push(Tok::LParen),
            ')' => out.push(Tok::RParen),
            ',' => out.push(Tok::Comma),
            '=' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    i += 1;
                }
                out.push(Tok::Eq);
            }
            '<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    i += 1;
                    out.push(Tok::Le);
                } else {
                    out.push(Tok::Lt);
                }
            }
            '>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    i += 1;
                    out.push(Tok::Ge);
                } else {
                    out.push(Tok::Gt);
                }
            }
            _ => return Err(FormulaError::Parse(format!("unexpected char '{c}'"))),
        }
        i += 1;
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    vars: &'a BTreeMap<String, f64>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Tok> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_expr(&mut self) -> Result<f64, FormulaError> {
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Result<f64, FormulaError> {
        let mut lhs = self.parse_add()?;
        while let Some(tok) = self.peek().cloned() {
            match tok {
                Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge | Tok::Eq => {
                    self.next();
                    let rhs = self.parse_add()?;
                    let ok = match tok {
                        Tok::Lt => lhs < rhs,
                        Tok::Le => lhs <= rhs,
                        Tok::Gt => lhs > rhs,
                        Tok::Ge => lhs >= rhs,
                        Tok::Eq => (lhs - rhs).abs() < 1e-9,
                        _ => false,
                    };
                    lhs = if ok { 1.0 } else { 0.0 };
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<f64, FormulaError> {
        let mut lhs = self.parse_mul()?;
        while let Some(tok) = self.peek().cloned() {
            match tok {
                Tok::Plus => {
                    self.next();
                    lhs += self.parse_mul()?;
                }
                Tok::Minus => {
                    self.next();
                    lhs -= self.parse_mul()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<f64, FormulaError> {
        let mut lhs = self.parse_pow()?;
        while let Some(tok) = self.peek().cloned() {
            match tok {
                Tok::Star => {
                    self.next();
                    lhs *= self.parse_pow()?;
                }
                Tok::Slash => {
                    self.next();
                    let rhs = self.parse_pow()?;
                    if rhs.abs() < 1e-15 {
                        return Err(FormulaError::Math("division by zero".to_string()));
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_pow(&mut self) -> Result<f64, FormulaError> {
        let base = self.parse_unary()?;
        if matches!(self.peek(), Some(Tok::Caret)) {
            self.next();
            let exp = self.parse_pow()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn parse_unary(&mut self) -> Result<f64, FormulaError> {
        match self.peek() {
            Some(Tok::Minus) => {
                self.next();
                Ok(-self.parse_unary()?)
            }
            Some(Tok::Plus) => {
                self.next();
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, FormulaError> {
        match self.next().cloned() {
            Some(Tok::Num(n)) => Ok(n),
            Some(Tok::LParen) => {
                let v = self.parse_expr()?;
                if !matches!(self.next(), Some(Tok::RParen)) {
                    return Err(FormulaError::Parse("expected ')'".to_string()));
                }
                Ok(v)
            }
            Some(Tok::Ident(name)) => {
                if matches!(self.peek(), Some(Tok::LParen)) {
                    self.next();
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Tok::RParen)) {
                        loop {
                            args.push(self.parse_expr()?);
                            if matches!(self.peek(), Some(Tok::Comma)) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.next(), Some(Tok::RParen)) {
                        return Err(FormulaError::Parse("expected ')' after args".to_string()));
                    }
                    return eval_fn(&name, &args);
                }
                if name.eq_ignore_ascii_case("pi") {
                    return Ok(std::f64::consts::PI);
                }
                self.vars.get(&name).copied().ok_or(FormulaError::UnknownParam(name))
            }
            other => Err(FormulaError::Parse(format!("unexpected token: {other:?}"))),
        }
    }
}

fn eval_fn(name: &str, args: &[f64]) -> Result<f64, FormulaError> {
    match (name.to_ascii_lowercase().as_str(), args) {
        ("if", [c, a, b]) => Ok(if c.abs() > 1e-12 { *a } else { *b }),
        ("min", [a, b]) => Ok(a.min(*b)),
        ("max", [a, b]) => Ok(a.max(*b)),
        ("abs", [x]) => Ok(x.abs()),
        ("round", [x]) => Ok(x.round()),
        ("floor", [x]) => Ok(x.floor()),
        ("ceil", [x]) => Ok(x.ceil()),
        ("sqrt", [x]) => {
            if *x < 0.0 {
                Err(FormulaError::Math("sqrt of negative".to_string()))
            } else {
                Ok(x.sqrt())
            }
        }
        ("sin", [x]) => Ok(x.to_radians().sin()),
        ("cos", [x]) => Ok(x.to_radians().cos()),
        ("tan", [x]) => Ok(x.to_radians().tan()),
        _ => Err(FormulaError::Parse(format!("unknown function or bad arity: {name}({})", args.len()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_dependent_revit_family_formulas() {
        let mut vars = BTreeMap::from([("Width".to_string(), 1.2)]);
        let formulas = BTreeMap::from([
            ("Height".to_string(), "Width * 1.5".to_string()),
            ("Area".to_string(), "Width * Height".to_string()),
            ("FrameCount".to_string(), "if(Width > 1.0, 2, 1)".to_string()),
        ]);
        solve_formulas(&formulas, &mut vars).unwrap();
        assert!((vars["Height"] - 1.8).abs() < 1e-9);
        assert!((vars["Area"] - 2.16).abs() < 1e-9);
        assert!((vars["FrameCount"] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn detects_formula_cycle() {
        let mut vars = BTreeMap::new();
        let formulas = BTreeMap::from([("A".to_string(), "B + 1".to_string()), ("B".to_string(), "A + 1".to_string())]);
        assert!(matches!(solve_formulas(&formulas, &mut vars), Err(FormulaError::Cycle(_))));
    }
}
