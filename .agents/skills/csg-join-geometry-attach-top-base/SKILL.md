---
name: csg-join-geometry-attach-top-base
description: True 3D CSG Join Geometry, Switch Join Order, Unjoin Geometry, and Wall Attach/Detach Top/Base to sloped roofs and floors in RevCraft Studio (Phase 126, MCP Tools 379-381).
---

# CSG Join Geometry & Wall Attach Top/Base Invariants

## 1. Revit Join Geometry Precedence & True 3D BSP Cutting
- Default automatic cutting precedence (lower rank cuts higher rank):
  1. `Column` / `Beam` (rank 10)
  2. `Floor` (rank 20)
  3. `Roof` (rank 30)
  4. `Wall` (rank 40)
  5. `Ceiling` / other solids (rank 50)
  - Tie-breaker: lower `element_id` cuts higher `element_id`.
- `switch_order: true` (or `mode: "switch"`) inverts `(cutter_id, cut_id)` and atomically restores the prior cut element's `csg_void_meshes` entry while cutting the new target.
- `mode: "unjoin"` removes the `GeometryJoinRecord` and restores the cut element's base solid cleanly.
- Non-intersecting elements (where `void_cut_volume_m3 <= 1e-6`) MUST fail closed with `422 Unprocessable Entity` — never store a phantom join.
- Self-join (`element_a_id == element_b_id`) MUST fail with `400 Bad Request`.

## 2. Wall Attach / Detach Top & Base (Sloped Roof / Floor Half-Space Clipping)
- Attaches a `Wall` (`attachment: "top" | "base"`) to a target `Roof` or `Floor`.
- Computes the exact target pitch plane from the target's `bbox_min_m`, `bbox_max_m`, `yaw_rad`, and `ElementTransformRecord.slope_deg` (tilted around the target's local X/Y span center, matching `tessellate_sloped_element_m`).
- Builds an oriented 3D half-space cutting box above the roof/floor soffit (for `top`) or below the floor top (for `base`) and subtracts it from the wall solid using Phase 125's 3D BSP CSG pipeline (`run_csg_subtraction_pipeline`).
- Verifies watertight 2-manifold output (`boundary_edges == 0 && non_manifold_edges == 0`) and fails closed (`422`) if the clip leaves zero solid volume or does not intersect the wall.
- `detach: true` removes the `WallAttachmentRecord` and restores the wall's unclipped solid.

## 3. State, Concurrency, RBAC & Undo/Redo
- Canonical lock order: `writer -> history -> catalog`.
- Workset 409: Check `ensure_workset_not_locked_by_other` for BOTH elements' worksets under write locks (zero TOCTOU).
- RBAC: `Role::Editor` / `Role::Admin` required for `POST /api/studio/geometry/join` and `POST /api/studio/geometry/wall-attach`; `Role::Viewer`+ allowed for `GET /api/studio/geometry/joins`.
- Catalog caps: `MAX_GEOMETRY_JOINS = 512`, `MAX_WALL_ATTACHMENTS = 512` (prune orphaned entries before cap checks).
- 1-step Undo/Redo via `StudioCommand::GeometryJoinUpdated` and `StudioCommand::WallAttachmentUpdated`, restoring both catalog relationship records and affected `csg_void_meshes` entries atomically.
- Strict-CSP `#p126-join-card` in `studio_app.js` with `.p126-err` in `studio_app.html` (zero inline scripts/handlers/styles).
