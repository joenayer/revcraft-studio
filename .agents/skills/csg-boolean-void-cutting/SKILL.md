---
name: csg-boolean-void-cutting
description: True 3D CSG Boolean Void Cutting (BSP triangle-mesh B-rep subtraction, T-junction resolution, 2-manifold watertight verification, Euler characteristic & genus diagnostics, live WebGL2 viewport mesh streaming, and 1-step Undo/Redo) for RevCraft Studio (Phase 125, Tools 376-378).
---

# RevCraft Studio — True 3D CSG Boolean Void Cutting (`phase125.rs`)

## Mathematical & Topological Invariants
1. **Exact BSP-Tree CSG Subtraction (`A \ V`)**:
   - Represent solid `A` and each void `V_i` as closed convex-polygon meshes with outward-pointing unit normals (`n`, `d = n · p0`, `COPLANAR_EPS = 1e-6`).
   - Execute standard BSP subtraction (`a.invert(); a.clip_to(&b); b.clip_to(&a); b.invert(); b.clip_to(&a); b.invert(); a.build(b.all_polygons()); a.invert();`) inside `tokio::task::spawn_blocking` with recursion depth capped at `MAX_BSP_DEPTH = 48`.
2. **Vertex Welding & T-Junction Resolution**:
   - Weld vertices onto a `1e-6 m` spatial grid so adjacent coplanar faces share exact canonical vertex indices.
   - Before triangulation, split every polygon edge `(p_i, p_{i+1})` at any welded vertex `q` lying strictly on the open segment (`dist < 2e-6 m`, `t ∈ (1e-6, 1 - 1e-6)`), sorted by `t`. This eliminates BSP T-junction cracks so the resulting triangle mesh is strictly 2-manifold.
   - Triangulate each resolved polygon cleanly (skipping collinear/zero-area triangles `< 1e-10 m²`).
3. **2-Manifold & Watertight Audit**:
   - Count directed half-edges `(u, v)` vs `(v, u)`: `watertight` requires `boundary_edges == 0 && non_manifold_edges == 0 && triangle_count >= 4`.
   - Compute exact Divergence Theorem signed volume $V = \frac{1}{6} \sum v_0 \cdot (v_1 \times v_2)$ and surface area $A = \frac{1}{2} \sum \|(v_1 - v_0) \times (v_2 - v_0)\|$.
   - Compute Euler characteristic $\chi = V - E + F$, connected components $C$ (via union-find over edges), and genus $g = (2 C - \chi) / 2$ (through-hole box: $g = 1, \chi = 0$; blind pocket: $g = 0, \chi = 2$; two disjoint through-holes: $g = 2, \chi = -2$).
   - Fail closed (`422 Unprocessable Entity`) if void subtraction leaves zero/non-positive volume or exceeds `MAX_CSG_TRIANGLES = 16_384`.

## Concurrency, Lock Ordering, RBAC & DoS Caps
1. **Canonical Lock Order**: `state.writer.write() -> state.history.write() -> state.catalog.write()` (reverse drop); zero-TOCTOU element lookup and `ensure_workset_not_locked_by_other` inside held write locks (`409 Conflict`).
2. **1-Step Undo/Redo**: Mutations push `StudioCommand::CsgVoidMeshUpdated { element_id, category, before, after }`.
3. **RBAC & `--read-only`**:
   - `revcraft_csg_void_cut` (`POST /api/studio/geometry/csg/void-cut`): `Editor+`, blocked by `--read-only`.
   - `revcraft_csg_void_reset` (`POST /api/studio/geometry/csg/void-reset`): `Editor+`, blocked by `--read-only`.
   - `revcraft_csg_mesh_inspect` (`POST /api/studio/geometry/csg/inspect`): `Viewer+`, read-only.
4. **DoS Caps**: `MAX_VOIDS_PER_CUT = 16`, `MAX_CSG_TRIANGLES = 16_384`, `MAX_CSG_MESHES_IN_CATALOG = 256`, `MAX_CYLINDER_SEGMENTS = 32` (`3..=32`), `MAX_PRISM_VERTICES = 32` (`3..=32`), `MAX_BSP_DEPTH = 48`, `#[serde(deny_unknown_fields)]`.
5. **Live 3D Viewport Streaming**: `resolve_element_shape_and_mesh` checks `cat.csg_void_meshes.get(&e.id)` first so `/api/studio/scene` and `/api/studio/scene/chunk` stream the subtracted `mesh_triangles_m` directly to WebGL2.
