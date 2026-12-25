---
name: parametric-constraint-solver
description: Native 2D/3D Revit-style parametric geometric constraint solver invariants (Pin, Align, Offset, LockedDimension, EqualityChain EQ, DimensionSize), damped Gauss-Seidel projection convergence, conflict detection, and atomic Studio UI Undo/Redo integration.
---

# Parametric Geometric Constraint Solver (`proprietary/revcraft-engineering/src/constraints.rs`)

Use this skill when implementing, modifying, or reviewing Revit-style parametric geometric constraints in `revcraft-engineering` or their HTTP/MCP integration in `revcraft-studio-ui`.

## 1. Supported Constraint Primitives
- **`Pin`**: Marks an element immutable (neither position nor size may change during solve). Applied before any projection or resize step.
- **`Align`**: Aligns `target_id`'s `Min`/`Center`/`Max` face to `reference_id`'s face along `X`, `Y`, or `Z`. Moves `target` by default; falls back to moving `reference` only when `target` is pinned and `reference` is free.
- **`Offset`**: Enforces `face(target) - face(reference) == offset_m` along `X`, `Y`, or `Z` with pin-aware fallback.
- **`LockedDimension`**: Enforces center-to-center distance `|center(b) - center(a)| == distance_m` (`distance_m > 0`). Preserves relative ordering (`+1` if `cb >= ca`, else `-1`). Splits correction 50/50 when both elements are free, or shifts the single unpinned element when one is pinned.
- **`EqualityChain` (`EQ`)**: Requires `>= 3` unique elements. Holds the outer span `[center(e_0), center(e_{n-1})]` and spaces interior unpinned elements `e_1..e_{n-2}` equally along `axis`.
- **`DimensionSize`**: Locks `max[axis] - min[axis] == size_m` (`0.01..=500.0 m`) on unpinned elements; leaves pinned elements untouched so any mismatch surfaces as an explicit conflict.

## 2. Numerical & Security Invariants
- **Strict Input Validation (`ConstraintError::InvalidInput`)**: Reject non-finite values, coordinates outside `±10_000 m`, element dimensions outside `0.01..=500.0 m`, duplicate element or constraint IDs, self-referential binary constraints, `EqualityChain` with `< 3` elements or duplicates, unknown element IDs, and solver options outside `max_iterations in 1..=500`, `tolerance_m in 1e-6..=0.05`, `damping in 0.1..=1.0`.
- **Fail-Closed Conflict Reporting**: After convergence or `max_iterations`, evaluate every constraint's residual. Any constraint with `residual > tolerance_m` MUST appear in `report.conflicts` with `constraint_id`, `residual_m`, and `reason`, setting `report.converged = false`.
- **Post-Solve Bounds Guard**: Verify all final coordinates stay finite and within `±10_000 m` before returning.

## 3. Studio UI Integration Invariants (`POST /api/studio/constraints/solve` & `revcraft_solve_parametric_constraints`)
- **RBAC**: `apply: false` (dry-run) requires `Viewer+`; `apply: true` requires `Editor+`.
- **Lock-Free Solve**: Snapshot elements under a brief `state.writer.read()` lock, drop the guard immediately, and run `solve_parametric_constraints` inside `tokio::task::spawn_blocking`.
- **Fail-Closed Apply**: Never mutate the model if `!report.converged || !report.conflicts.is_empty()` — return `422 Unprocessable Entity` with the full conflict report (matching Revit's "Constraints are not satisfied" guardrail).
- **Atomic Mutation & Undo/Redo**: When `apply: true` and `converged`, check discipline workset leases for every moved element BEFORE acquiring locks (`409 Conflict` if another user holds a lease), then acquire `state.writer -> state.history -> state.catalog` in canonical order, re-verify element existence and unchanged starting bounds (fail `409 Conflict` on concurrent stale state), apply all updates, push a single `StudioCommand::BatchUpdated` for 1-step Undo/Redo, and broadcast a WS update event.
