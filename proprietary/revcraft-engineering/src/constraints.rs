//! Native 2D/3D Parametric Geometric Constraint Solver for RevCraft Studio.
//!
//! Implements Revit-style parametric constraints (`Pin`, `Align`, `Offset`,
//! `LockedDimension`, `EqualityChain` (`EQ`), and `DimensionSize`) using a
//! deterministic damped Gauss-Seidel projection solver with strict finiteness,
//! bounding, pin-immutability, and over-constrained conflict reporting.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub const MAX_CONSTRAINT_ELEMENTS: usize = 10_000;
pub const MAX_CONSTRAINTS: usize = 2_000;
pub const MAX_EQUALITY_CHAIN_ELEMENTS: usize = 256;
pub const MAX_COORD_M: f64 = 10_000.0;
pub const MIN_DIM_M: f64 = 0.01;
pub const MAX_DIM_M: f64 = 500.0;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ConstraintError {
    #[error("{0}")]
    InvalidInput(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConstraintAxis {
    X,
    Y,
    Z,
}

impl ConstraintAxis {
    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConstraintFace {
    Min,
    Center,
    Max,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintElement {
    pub id: String,
    pub min: [f64; 3],
    pub max: [f64; 3],
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParametricConstraint {
    /// Locks an element's position and size so the solver cannot move or resize it.
    Pin { id: String, element_id: String },
    /// Aligns `target_id`'s face/centerline to `reference_id`'s face/centerline along `axis`.
    Align {
        id: String,
        reference_id: String,
        target_id: String,
        axis: ConstraintAxis,
        reference_face: ConstraintFace,
        target_face: ConstraintFace,
    },
    /// Enforces `face(target) - face(reference) == offset_m` along `axis`.
    Offset {
        id: String,
        reference_id: String,
        target_id: String,
        axis: ConstraintAxis,
        reference_face: ConstraintFace,
        target_face: ConstraintFace,
        offset_m: f64,
    },
    /// Locks center-to-center distance `|center(b) - center(a)| == distance_m` along `axis`.
    LockedDimension { id: String, element_a: String, element_b: String, axis: ConstraintAxis, distance_m: f64 },
    /// Revit `EQ` chain: enforces equal center-to-center spacing across >= 3 ordered elements.
    EqualityChain { id: String, element_ids: Vec<String>, axis: ConstraintAxis },
    /// Locks an element's extent `max[axis] - min[axis] == size_m`.
    DimensionSize { id: String, element_id: String, axis: ConstraintAxis, size_m: f64 },
}

impl ParametricConstraint {
    pub fn id(&self) -> &str {
        match self {
            Self::Pin { id, .. }
            | Self::Align { id, .. }
            | Self::Offset { id, .. }
            | Self::LockedDimension { id, .. }
            | Self::EqualityChain { id, .. }
            | Self::DimensionSize { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintSolveOptions {
    #[serde(default = "default_max_iterations")]
    pub max_iterations: usize,
    #[serde(default = "default_tolerance_m")]
    pub tolerance_m: f64,
    #[serde(default = "default_damping")]
    pub damping: f64,
}

const fn default_max_iterations() -> usize {
    100
}
const fn default_tolerance_m() -> f64 {
    1e-4
}
const fn default_damping() -> f64 {
    0.85
}

impl Default for ConstraintSolveOptions {
    fn default() -> Self {
        Self { max_iterations: default_max_iterations(), tolerance_m: default_tolerance_m(), damping: default_damping() }
    }
}

impl ConstraintSolveOptions {
    pub fn validate(&self) -> Result<(), ConstraintError> {
        if !(1..=500).contains(&self.max_iterations) {
            return Err(ConstraintError::InvalidInput("max_iterations must be in 1..=500".to_string()));
        }
        if !self.tolerance_m.is_finite() || !(1e-6..=0.05).contains(&self.tolerance_m) {
            return Err(ConstraintError::InvalidInput("tolerance_m must be finite and in 1e-6..=0.05".to_string()));
        }
        if !self.damping.is_finite() || !(0.1..=1.0).contains(&self.damping) {
            return Err(ConstraintError::InvalidInput("damping must be finite and in 0.1..=1.0".to_string()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementConstraintDelta {
    pub element_id: String,
    pub old_min: [f64; 3],
    pub old_max: [f64; 3],
    pub new_min: [f64; 3],
    pub new_max: [f64; 3],
    pub delta_m: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConstraintConflict {
    pub constraint_id: String,
    pub residual_m: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConstraintSolveReport {
    pub converged: bool,
    pub iterations: usize,
    pub max_residual_m: f64,
    pub constraint_count: usize,
    pub moved_elements: Vec<ElementConstraintDelta>,
    pub conflicts: Vec<ConstraintConflict>,
}

#[derive(Debug, Clone)]
struct WorkingElem {
    old_min: [f64; 3],
    old_max: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
    pinned: bool,
}

impl WorkingElem {
    #[inline]
    fn face(&self, axis: ConstraintAxis, face: ConstraintFace) -> f64 {
        let i = axis.index();
        match face {
            ConstraintFace::Min => self.min[i],
            ConstraintFace::Center => 0.5 * (self.min[i] + self.max[i]),
            ConstraintFace::Max => self.max[i],
        }
    }

    #[inline]
    fn shift(&mut self, axis: ConstraintAxis, delta: f64) {
        let i = axis.index();
        self.min[i] += delta;
        self.max[i] += delta;
    }
}

fn validate_non_empty_id(id: &str, label: &str) -> Result<(), ConstraintError> {
    let t = id.trim();
    if t.is_empty() || t.chars().count() > 128 || t.chars().any(|c| c.is_control()) {
        return Err(ConstraintError::InvalidInput(format!("{label} must be 1..=128 non-control characters")));
    }
    Ok(())
}

fn check_elem_exists(map: &BTreeMap<String, WorkingElem>, id: &str, cid: &str) -> Result<(), ConstraintError> {
    if !map.contains_key(id) {
        return Err(ConstraintError::InvalidInput(format!("constraint '{cid}' references unknown element '{id}'")));
    }
    Ok(())
}

fn constraint_residual(c: &ParametricConstraint, elems: &BTreeMap<String, WorkingElem>) -> (f64, String) {
    match c {
        ParametricConstraint::Pin { .. } => (0.0, String::new()),
        ParametricConstraint::Align { reference_id, target_id, axis, reference_face, target_face, .. } => {
            let r = &elems[reference_id];
            let t = &elems[target_id];
            let err = (r.face(*axis, *reference_face) - t.face(*axis, *target_face)).abs();
            let reason = if r.pinned && t.pinned {
                "both reference and target elements are pinned".to_string()
            } else {
                "over-constrained or conflicting alignment constraint".to_string()
            };
            (err, reason)
        }
        ParametricConstraint::Offset { reference_id, target_id, axis, reference_face, target_face, offset_m, .. } => {
            let r = &elems[reference_id];
            let t = &elems[target_id];
            let actual = t.face(*axis, *target_face) - r.face(*axis, *reference_face);
            let err = (actual - *offset_m).abs();
            let reason = if r.pinned && t.pinned {
                "both reference and target elements are pinned".to_string()
            } else {
                "over-constrained or conflicting offset constraint".to_string()
            };
            (err, reason)
        }
        ParametricConstraint::LockedDimension { element_a, element_b, axis, distance_m, .. } => {
            let a = &elems[element_a];
            let b = &elems[element_b];
            let actual = (b.face(*axis, ConstraintFace::Center) - a.face(*axis, ConstraintFace::Center)).abs();
            let err = (actual - *distance_m).abs();
            let reason = if a.pinned && b.pinned {
                "both elements in locked dimension are pinned".to_string()
            } else {
                "over-constrained or conflicting locked dimension".to_string()
            };
            (err, reason)
        }
        ParametricConstraint::EqualityChain { element_ids, axis, .. } => {
            let n = element_ids.len();
            let c0 = elems[&element_ids[0]].face(*axis, ConstraintFace::Center);
            let clast = elems[&element_ids[n - 1]].face(*axis, ConstraintFace::Center);
            let step = (clast - c0) / ((n - 1) as f64);
            let mut max_err = 0.0_f64;
            let mut any_interior_pinned = false;
            for (k, eid) in element_ids.iter().enumerate().skip(1).take(n - 2) {
                let e = &elems[eid];
                let expected = c0 + (k as f64) * step;
                let err = (e.face(*axis, ConstraintFace::Center) - expected).abs();
                if err > max_err {
                    max_err = err;
                }
                if e.pinned {
                    any_interior_pinned = true;
                }
            }
            let reason = if any_interior_pinned {
                "interior element in equality chain is pinned".to_string()
            } else {
                "over-constrained or conflicting equality chain".to_string()
            };
            (max_err, reason)
        }
        ParametricConstraint::DimensionSize { element_id, axis, size_m, .. } => {
            let e = &elems[element_id];
            let i = axis.index();
            let actual = e.max[i] - e.min[i];
            let err = (actual - *size_m).abs();
            let reason = if e.pinned { "cannot resize pinned element".to_string() } else { "over-constrained dimension size".to_string() };
            (err, reason)
        }
    }
}

/// Solves a set of Revit-style parametric constraints over `elements`.
pub fn solve_parametric_constraints(
    elements: &[ConstraintElement],
    constraints: &[ParametricConstraint],
    options: &ConstraintSolveOptions,
) -> Result<ConstraintSolveReport, ConstraintError> {
    options.validate()?;
    if elements.len() > MAX_CONSTRAINT_ELEMENTS {
        return Err(ConstraintError::InvalidInput(format!("elements count {} exceeds limit {}", elements.len(), MAX_CONSTRAINT_ELEMENTS)));
    }
    if constraints.len() > MAX_CONSTRAINTS {
        return Err(ConstraintError::InvalidInput(format!("constraints count {} exceeds limit {}", constraints.len(), MAX_CONSTRAINTS)));
    }

    let mut elems = BTreeMap::new();
    for el in elements {
        validate_non_empty_id(&el.id, "element id")?;
        for i in 0..3 {
            if !el.min[i].is_finite() || !el.max[i].is_finite() || el.min[i].abs() > MAX_COORD_M || el.max[i].abs() > MAX_COORD_M {
                return Err(ConstraintError::InvalidInput(format!(
                    "element '{}' coordinates must be finite and within ±{} m",
                    el.id, MAX_COORD_M
                )));
            }
            let dim = el.max[i] - el.min[i];
            if !(MIN_DIM_M..=MAX_DIM_M).contains(&dim) {
                return Err(ConstraintError::InvalidInput(format!(
                    "element '{}' dimension on axis {i} ({dim:.4} m) must be in {MIN_DIM_M}..={MAX_DIM_M} m",
                    el.id
                )));
            }
        }
        if elems
            .insert(el.id.clone(), WorkingElem { old_min: el.min, old_max: el.max, min: el.min, max: el.max, pinned: el.pinned })
            .is_some()
        {
            return Err(ConstraintError::InvalidInput(format!("duplicate element id '{}'", el.id)));
        }
    }

    let mut seen_cids = BTreeSet::new();
    for c in constraints {
        let cid = c.id();
        validate_non_empty_id(cid, "constraint id")?;
        if !seen_cids.insert(cid.to_string()) {
            return Err(ConstraintError::InvalidInput(format!("duplicate constraint id '{cid}'")));
        }
        match c {
            ParametricConstraint::Pin { element_id, .. } => {
                check_elem_exists(&elems, element_id, cid)?;
            }
            ParametricConstraint::Align { reference_id, target_id, .. } => {
                check_elem_exists(&elems, reference_id, cid)?;
                check_elem_exists(&elems, target_id, cid)?;
                if reference_id == target_id {
                    return Err(ConstraintError::InvalidInput(format!(
                        "constraint '{cid}' cannot reference the same element '{reference_id}' twice"
                    )));
                }
            }
            ParametricConstraint::Offset { reference_id, target_id, offset_m, .. } => {
                check_elem_exists(&elems, reference_id, cid)?;
                check_elem_exists(&elems, target_id, cid)?;
                if reference_id == target_id {
                    return Err(ConstraintError::InvalidInput(format!(
                        "constraint '{cid}' cannot reference the same element '{reference_id}' twice"
                    )));
                }
                if !offset_m.is_finite() || offset_m.abs() > MAX_COORD_M {
                    return Err(ConstraintError::InvalidInput(format!(
                        "constraint '{cid}' offset_m must be finite and within ±{MAX_COORD_M} m"
                    )));
                }
            }
            ParametricConstraint::LockedDimension { element_a, element_b, distance_m, .. } => {
                check_elem_exists(&elems, element_a, cid)?;
                check_elem_exists(&elems, element_b, cid)?;
                if element_a == element_b {
                    return Err(ConstraintError::InvalidInput(format!(
                        "constraint '{cid}' cannot lock dimension on a single element '{element_a}'"
                    )));
                }
                if !distance_m.is_finite() || *distance_m <= 0.0 || *distance_m > MAX_COORD_M {
                    return Err(ConstraintError::InvalidInput(format!(
                        "constraint '{cid}' distance_m must be finite and in (0, {MAX_COORD_M}] m"
                    )));
                }
            }
            ParametricConstraint::EqualityChain { element_ids, .. } => {
                if element_ids.len() < 3 {
                    return Err(ConstraintError::InvalidInput(format!("equality chain '{cid}' requires at least 3 elements")));
                }
                if element_ids.len() > MAX_EQUALITY_CHAIN_ELEMENTS {
                    return Err(ConstraintError::InvalidInput(format!(
                        "equality chain '{cid}' exceeds max {} elements",
                        MAX_EQUALITY_CHAIN_ELEMENTS
                    )));
                }
                let mut chain_set = BTreeSet::new();
                for eid in element_ids {
                    check_elem_exists(&elems, eid, cid)?;
                    if !chain_set.insert(eid.as_str()) {
                        return Err(ConstraintError::InvalidInput(format!("equality chain '{cid}' contains duplicate element '{eid}'")));
                    }
                }
            }
            ParametricConstraint::DimensionSize { element_id, size_m, .. } => {
                check_elem_exists(&elems, element_id, cid)?;
                if !size_m.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(size_m) {
                    return Err(ConstraintError::InvalidInput(format!(
                        "constraint '{cid}' size_m must be finite and in {MIN_DIM_M}..={MAX_DIM_M} m"
                    )));
                }
            }
        }
    }

    // Apply Pin constraints first so subsequent projections honor immutability.
    for c in constraints {
        if let ParametricConstraint::Pin { element_id, .. } = c
            && let Some(e) = elems.get_mut(element_id)
        {
            e.pinned = true;
        }
    }

    // Apply DimensionSize constraints once for unpinned elements.
    for c in constraints {
        if let ParametricConstraint::DimensionSize { element_id, axis, size_m, .. } = c
            && let Some(e) = elems.get_mut(element_id)
            && !e.pinned
        {
            let i = axis.index();
            e.max[i] = e.min[i] + *size_m;
        }
    }

    let mut iterations = 0usize;
    let mut max_residual = 0.0_f64;

    if constraints.is_empty() {
        return Ok(ConstraintSolveReport {
            converged: true,
            iterations: 0,
            max_residual_m: 0.0,
            constraint_count: 0,
            moved_elements: Vec::new(),
            conflicts: Vec::new(),
        });
    }

    for iter in 1..=options.max_iterations {
        iterations = iter;
        for c in constraints {
            match c {
                ParametricConstraint::Pin { .. } | ParametricConstraint::DimensionSize { .. } => {}
                ParametricConstraint::Align { reference_id, target_id, axis, reference_face, target_face, .. } => {
                    let r_val = elems[reference_id].face(*axis, *reference_face);
                    let t_val = elems[target_id].face(*axis, *target_face);
                    let err = r_val - t_val;
                    let r_pinned = elems[reference_id].pinned;
                    let t_pinned = elems[target_id].pinned;
                    if !t_pinned {
                        if let Some(t) = elems.get_mut(target_id) {
                            t.shift(*axis, options.damping * err);
                        }
                    } else if !r_pinned && let Some(r) = elems.get_mut(reference_id) {
                        r.shift(*axis, -options.damping * err);
                    }
                }
                ParametricConstraint::Offset { reference_id, target_id, axis, reference_face, target_face, offset_m, .. } => {
                    let r_val = elems[reference_id].face(*axis, *reference_face);
                    let t_val = elems[target_id].face(*axis, *target_face);
                    let err = (r_val + *offset_m) - t_val;
                    let r_pinned = elems[reference_id].pinned;
                    let t_pinned = elems[target_id].pinned;
                    if !t_pinned {
                        if let Some(t) = elems.get_mut(target_id) {
                            t.shift(*axis, options.damping * err);
                        }
                    } else if !r_pinned && let Some(r) = elems.get_mut(reference_id) {
                        r.shift(*axis, -options.damping * err);
                    }
                }
                ParametricConstraint::LockedDimension { element_a, element_b, axis, distance_m, .. } => {
                    let ca = elems[element_a].face(*axis, ConstraintFace::Center);
                    let cb = elems[element_b].face(*axis, ConstraintFace::Center);
                    let sign = if cb >= ca { 1.0 } else { -1.0 };
                    let err = sign * *distance_m - (cb - ca);
                    let a_pinned = elems[element_a].pinned;
                    let b_pinned = elems[element_b].pinned;
                    match (a_pinned, b_pinned) {
                        (true, false) => {
                            if let Some(b) = elems.get_mut(element_b) {
                                b.shift(*axis, options.damping * err);
                            }
                        }
                        (false, true) => {
                            if let Some(a) = elems.get_mut(element_a) {
                                a.shift(*axis, -options.damping * err);
                            }
                        }
                        (false, false) => {
                            let half = 0.5 * options.damping * err;
                            if let Some(a) = elems.get_mut(element_a) {
                                a.shift(*axis, -half);
                            }
                            if let Some(b) = elems.get_mut(element_b) {
                                b.shift(*axis, half);
                            }
                        }
                        (true, true) => {}
                    }
                }
                ParametricConstraint::EqualityChain { element_ids, axis, .. } => {
                    let n = element_ids.len();
                    let c0 = elems[&element_ids[0]].face(*axis, ConstraintFace::Center);
                    let clast = elems[&element_ids[n - 1]].face(*axis, ConstraintFace::Center);
                    let step = (clast - c0) / ((n - 1) as f64);
                    for (k, eid) in element_ids.iter().enumerate().skip(1).take(n - 2) {
                        let expected = c0 + (k as f64) * step;
                        if let Some(e) = elems.get_mut(eid)
                            && !e.pinned
                        {
                            let cur = e.face(*axis, ConstraintFace::Center);
                            e.shift(*axis, options.damping * (expected - cur));
                        }
                    }
                }
            }
        }

        max_residual = 0.0;
        for c in constraints {
            let (r, _) = constraint_residual(c, &elems);
            if r > max_residual {
                max_residual = r;
            }
        }
        if max_residual <= options.tolerance_m {
            break;
        }
    }

    // Post-solve coordinate & dimension bounds safety check.
    for (id, e) in &elems {
        for i in 0..3 {
            if !e.min[i].is_finite() || !e.max[i].is_finite() || e.min[i].abs() > MAX_COORD_M || e.max[i].abs() > MAX_COORD_M {
                return Err(ConstraintError::InvalidInput(format!("solved coordinates for element '{id}' exceeded ±{MAX_COORD_M} m")));
            }
        }
    }

    let mut conflicts = Vec::new();
    for c in constraints {
        let (r, reason) = constraint_residual(c, &elems);
        if r > options.tolerance_m {
            conflicts.push(ConstraintConflict { constraint_id: c.id().to_string(), residual_m: r, reason });
        }
    }

    let mut moved_elements = Vec::new();
    for (id, e) in &elems {
        let dx = e.min[0] - e.old_min[0];
        let dy = e.min[1] - e.old_min[1];
        let dz = e.min[2] - e.old_min[2];
        let dmax = (e.max[0] - e.old_max[0]).abs().max((e.max[1] - e.old_max[1]).abs()).max((e.max[2] - e.old_max[2]).abs());
        if dx.abs().max(dy.abs()).max(dz.abs()).max(dmax) > 1e-9 {
            moved_elements.push(ElementConstraintDelta {
                element_id: id.clone(),
                old_min: e.old_min,
                old_max: e.old_max,
                new_min: e.min,
                new_max: e.max,
                delta_m: [dx, dy, dz],
            });
        }
    }

    Ok(ConstraintSolveReport {
        converged: conflicts.is_empty() && max_residual <= options.tolerance_m,
        iterations,
        max_residual_m: max_residual,
        constraint_count: constraints.len(),
        moved_elements,
        conflicts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elem(id: &str, min: [f64; 3], max: [f64; 3]) -> ConstraintElement {
        ConstraintElement { id: id.to_string(), min, max, pinned: false }
    }

    #[test]
    fn align_offset_and_locked_dimension_converge_with_pin() {
        let elements = vec![
            elem("w1", [0.0, 0.0, 0.0], [0.2, 4.0, 3.0]),
            elem("w2", [3.0, 0.5, 0.0], [3.2, 4.5, 3.0]),
            elem("c1", [1.0, 2.0, 0.0], [1.4, 2.4, 3.0]),
        ];
        let constraints = vec![
            ParametricConstraint::Pin { id: "pin-w1".into(), element_id: "w1".into() },
            ParametricConstraint::Align {
                id: "align-y".into(),
                reference_id: "w1".into(),
                target_id: "w2".into(),
                axis: ConstraintAxis::Y,
                reference_face: ConstraintFace::Min,
                target_face: ConstraintFace::Min,
            },
            ParametricConstraint::Offset {
                id: "clear-span-x".into(),
                reference_id: "w1".into(),
                target_id: "w2".into(),
                axis: ConstraintAxis::X,
                reference_face: ConstraintFace::Max,
                target_face: ConstraintFace::Min,
                offset_m: 4.0,
            },
            ParametricConstraint::LockedDimension {
                id: "col-dist".into(),
                element_a: "w1".into(),
                element_b: "c1".into(),
                axis: ConstraintAxis::X,
                distance_m: 2.0,
            },
        ];

        let report =
            solve_parametric_constraints(&elements, &constraints, &ConstraintSolveOptions::default()).expect("solve should succeed");
        assert!(report.converged, "expected convergence: {report:?}");
        assert!(report.conflicts.is_empty());
        assert!(report.max_residual_m <= 1e-4);

        let w2 = report.moved_elements.iter().find(|d| d.element_id == "w2").expect("w2 moved");
        assert!((w2.new_min[0] - 4.2).abs() < 1e-3);
        assert!((w2.new_min[1] - 0.0).abs() < 1e-3);

        let c1 = report.moved_elements.iter().find(|d| d.element_id == "c1").expect("c1 moved");
        let c1_center_x = 0.5 * (c1.new_min[0] + c1.new_max[0]);
        assert!((c1_center_x - 2.1).abs() < 1e-3);
    }

    #[test]
    fn equality_chain_spaces_interior_columns_equally() {
        let elements = vec![
            elem("c1", [0.0, 0.0, 0.0], [0.4, 0.4, 3.0]),
            elem("c2", [1.5, 0.0, 0.0], [1.9, 0.4, 3.0]),
            elem("c3", [9.5, 0.0, 0.0], [9.9, 0.4, 3.0]),
            elem("c4", [12.0, 0.0, 0.0], [12.4, 0.4, 3.0]),
        ];
        let constraints = vec![
            ParametricConstraint::Pin { id: "p1".into(), element_id: "c1".into() },
            ParametricConstraint::Pin { id: "p4".into(), element_id: "c4".into() },
            ParametricConstraint::EqualityChain {
                id: "eq-x".into(),
                element_ids: vec!["c1".into(), "c2".into(), "c3".into(), "c4".into()],
                axis: ConstraintAxis::X,
            },
        ];

        let report = solve_parametric_constraints(&elements, &constraints, &ConstraintSolveOptions::default()).expect("eq solve");
        assert!(report.converged);
        let c2 = report.moved_elements.iter().find(|d| d.element_id == "c2").unwrap();
        let c3 = report.moved_elements.iter().find(|d| d.element_id == "c3").unwrap();
        assert!((c2.new_min[0] - 4.0).abs() < 1e-3);
        assert!((c3.new_min[0] - 8.0).abs() < 1e-3);
    }

    #[test]
    fn conflicting_pins_report_explicit_conflict_without_mutating() {
        let elements = vec![elem("a", [0.0, 0.0, 0.0], [1.0, 1.0, 3.0]), elem("b", [5.0, 0.0, 0.0], [6.0, 1.0, 3.0])];
        let constraints = vec![
            ParametricConstraint::Pin { id: "pin-a".into(), element_id: "a".into() },
            ParametricConstraint::Pin { id: "pin-b".into(), element_id: "b".into() },
            ParametricConstraint::LockedDimension {
                id: "bad-dist".into(),
                element_a: "a".into(),
                element_b: "b".into(),
                axis: ConstraintAxis::X,
                distance_m: 3.0,
            },
        ];

        let report = solve_parametric_constraints(&elements, &constraints, &ConstraintSolveOptions::default())
            .expect("conflict solve returns structured report");
        assert!(!report.converged);
        assert!(report.moved_elements.is_empty());
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].constraint_id, "bad-dist");
        assert!((report.conflicts[0].residual_m - 2.0).abs() < 1e-6);
    }

    #[test]
    fn dimension_size_resizes_unpinned_and_flags_pinned_conflict() {
        let elements = vec![elem("w1", [0.0, 0.0, 0.0], [0.2, 4.0, 3.0]), elem("w2", [2.0, 0.0, 0.0], [2.2, 4.0, 3.0])];
        let constraints = vec![
            ParametricConstraint::Pin { id: "pin-w2".into(), element_id: "w2".into() },
            ParametricConstraint::DimensionSize { id: "thicken-w1".into(), element_id: "w1".into(), axis: ConstraintAxis::X, size_m: 0.35 },
            ParametricConstraint::DimensionSize {
                id: "thicken-w2-fail".into(),
                element_id: "w2".into(),
                axis: ConstraintAxis::X,
                size_m: 0.5,
            },
        ];

        let report = solve_parametric_constraints(&elements, &constraints, &ConstraintSolveOptions::default()).expect("size solve");
        assert!(!report.converged);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].constraint_id, "thicken-w2-fail");
        let w1 = report.moved_elements.iter().find(|d| d.element_id == "w1").unwrap();
        assert!((w1.new_max[0] - 0.35).abs() < 1e-9);
    }

    #[test]
    fn rejects_invalid_inputs_fail_closed() {
        let elements = vec![elem("a", [0.0, 0.0, 0.0], [1.0, 1.0, 3.0]), elem("b", [2.0, 0.0, 0.0], [3.0, 1.0, 3.0])];
        let bad_eq =
            vec![ParametricConstraint::EqualityChain { id: "eq-too-short".into(), element_ids: vec!["a".into()], axis: ConstraintAxis::X }];
        assert!(solve_parametric_constraints(&elements, &bad_eq, &ConstraintSolveOptions::default()).is_err());

        let unknown = vec![ParametricConstraint::Pin { id: "p-missing".into(), element_id: "nope".into() }];
        assert!(solve_parametric_constraints(&elements, &unknown, &ConstraintSolveOptions::default()).is_err());

        let nan_offset = vec![ParametricConstraint::Offset {
            id: "nan-off".into(),
            reference_id: "a".into(),
            target_id: "b".into(),
            axis: ConstraintAxis::X,
            reference_face: ConstraintFace::Max,
            target_face: ConstraintFace::Min,
            offset_m: f64::NAN,
        }];
        assert!(solve_parametric_constraints(&elements, &nan_offset, &ConstraintSolveOptions::default()).is_err());

        let dup_cid = vec![
            ParametricConstraint::Pin { id: "dup".into(), element_id: "a".into() },
            ParametricConstraint::Pin { id: "dup".into(), element_id: "b".into() },
        ];
        assert!(solve_parametric_constraints(&elements, &dup_cid, &ConstraintSolveOptions::default()).is_err());
    }
}
