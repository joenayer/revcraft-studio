---
name: parametric-family-brep
description: Parametric Family Editor, formula-driven solid/void B-rep tessellation, multi-type flexing with instance propagation, 3D family instance placement, and clean-room .rfa binary export invariants for RevCraft Studio (Phase 123, Tools 370-372).
---

# RevCraft Studio — Parametric Family Editor & Solid/Void B-rep Engine (`phase123.rs`)

## Core Architecture & Lock Ordering
1. **Atomic `writer -> history -> catalog` Lock Order & Zero-TOCTOU**: Every mutating family handler (`POST /api/studio/families/parametric`, `POST /api/studio/families/parametric/{id}/flex` when `dry_run: false`, `POST /api/studio/families/parametric/{id}/place`) MUST acquire `state.writer` -> `state.history` -> `state.catalog` in canonical order, re-verify `ensure_workset_not_locked_by_other` **inside** the held write locks (checking both old and new worksets on category change; `409 Conflict` if locked by another user), and offload CPU-heavy formula evaluation, B-rep tessellation, and `.rfa` serialization to `tokio::task::spawn_blocking`.
2. **Lock-Free Multi-Type Flexing**: `flex_family_types_inner` snapshots the `ParametricFamilyRecord` under a brief `state.catalog.read()` lock, drops the guard, and evaluates all requested type presets inside `tokio::task::spawn_blocking`. `dry_run: true` is allowed for `Viewer+`; `dry_run: false` requires `Editor+` and fails closed (`422 Unprocessable Entity`) if any preset fails formula, constraint, or B-rep validation.
3. **1-Step Undo/Redo**:
   - Placing an instance (`POST /api/studio/families/parametric/{id}/place`) pushes `StudioCommand::Created` (preserving `yaw_rad` via `ElementTransformRecord`) and records `(family_id, type_name)` in `catalog.parametric_family_instances`.
   - Flexing with `propagate_to_instances: true` updates every live matching instance around its existing center/yaw and pushes a single `StudioCommand::BatchUpdated` for 1-step Undo/Redo.

## Formula & Constraint Invariants
1. **Single Formula Engine**: Always delegate formula parsing, cycle detection, topological evaluation, and constraint checking to `revcraft_rvt_writer::RvtWriter::evaluate_family_formulas` (`FamilyFormulaSpec`, `FamilyConstraintSpec`) — never duplicate an ad-hoc formula evaluator.
2. **Fail-Closed Validation**: Reject cyclic formulas, unknown parameters, non-finite values, or violated constraints (`400 Bad Request` / `422 Unprocessable Entity`).

## IFC4 SweptSolid WHERE Rules & B-rep Caps
1. **`SweptAreaType`**: 2D `Extrusion` polygon profiles MUST have `3..=64` finite vertices and strictly positive Shoelace area (`> 1e-6 m²`).
2. **`ValidExtrusionDirection`**: `extrusion_dir` MUST be finite, non-zero, and have `|dir[2]| > 1e-6` (never perpendicular to local Z).
3. **`AxisStartInXY` & `AxisDirectionInXY`**: `Revolve` axis origin and direction MUST have `|z| <= 1e-6`, with `angle_deg` in `(0, 360]`.
4. **`DirectrixDim` & `DirectrixBounded` & `InnerRadiusSize`**: `Sweep` directrix MUST contain `2..=64` finite 3D points with positive total length; `inner_radius_m` (when set) MUST satisfy `0.0 <= inner_radius_m < radius_m`.
5. **IFC RepresentationType**: Classify families with only `Extrusion`/`Revolve` as `"SweptSolid"`, and any family containing `Sweep` or `Blend` (tapered) as `"AdvancedSweptSolid"`.
6. **Void Cut Volume Clamping**: Clamp void subtraction strictly to AABB overlap against solid forms and `gross_solid_volume_m3` so `0.0 <= void_cut_volume_m3 <= gross_solid_volume_m3` and `net_solid_volume_m3 >= 0.0`.
7. **DoS Caps**: `MAX_PARAMETRIC_FAMILIES = 128`, `MAX_FAMILY_FORMS = 32`, `MAX_FAMILY_FORMULAS = 64`, `MAX_FAMILY_CONSTRAINTS = 64`, `MAX_FAMILY_TYPE_PRESETS = 64`, `MAX_BREP_TRIANGLES = 16_384`, `MAX_RFA_EXPORT_BYTES = 16 MiB`.

## Clean-Room `.rfa` Binary Export
- `GET /api/studio/families/parametric/{id}/rfa` (`Viewer+`) encodes a real MS-CFB `.rfa` binary (`D0 CF 11 E0 A1 B1 1A E1`) via `RvtWriter::new_family` + `with_part_atom(PartAtomSpec)` + `add_family_formula` + `add_family_constraint` + `to_bytes()`, served with `application/octet-stream`, sanitized `Content-Disposition`, and `X-Content-Type-Options: nosniff`.
