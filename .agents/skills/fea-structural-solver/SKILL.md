---
name: fea-structural-solver
description: Direct-stiffness 3D frame and flat-shell (CST + Batoz DKT) finite-element analysis in pure Rust: SAF automatic intermediate node splitting, Reverse Cuthill-McKee (RCM) bandwidth minimization, Bathe COLSOL skyline LDL^T sparse solver, ULS rebar detailing (Eurocode 2 / ACI 318-19), and analytical benchmark verification.
---

# FEA Structural Solver (Frames + Flat Shells + Skyline LDL^T)

## Scope & Layering
- **Crate**: `revcraft-engineering` (`proprietary/revcraft-engineering/src/saf.rs`, `fea.rs`, and `bridge.rs`), exposed via `revcraft-studio-ui` HTTP API & MCP.
- **Constraints**: `#![forbid(unsafe_code)]`, zero external BLAS/LAPACK or C++ solvers, zero `unwrap`/`expect`/`panic`, deterministic ordering, bounded memory on native and `wasm32`.

## 1. SAF Automatic Intermediate Node Splitting (`saf.rs`)
Continuous multi-story columns and multi-bay beams must be subdivided before FEA assembly so intermediate floor beams and slabs share exact node DOFs:
1. **Pass 1 (Interior Crossings)**: Compute exact 3D segment-to-segment closest points (`segment_segment_closest`) across all 1D `SafCurveMember` pairs. Whenever `dist <= tol_m` and either parameter `(t, s)` lies strictly inside `(eps, 1 - eps)`, insert the midpoint into `NodeSnapper`.
2. **Pass 2 (Curve Member Splitting)**: For every `SafCurveMember`, collect all snapped nodes lying strictly inside `(eps, 1 - eps)` within `tol_m` of the axis, sort by `(t, node_name)`, deduplicate within `tol_m`, and emit deterministic sub-members named `{Name}#1`, `{Name}#2`, ... with deterministic `SPLIT:{orig_id}:{idx}:{n0}:{n1}` UUIDs.
3. **Pass 3 (Surface Boundary Conformance)**: For every `SafSurfaceMember`, insert any collinear interior nodes along each boundary edge into `surf.nodes` and extend `surf.edges` so slabs and shear walls share DOFs with intermediate columns and beams.

## 2. RCM Reordering & Sparse Skyline `LDL^T` (`fea.rs`)
- **Graph Ordering**: Build the undirected node adjacency graph from 1D curve members and triangulated 2D shell triangles, find a pseudo-peripheral starting node per connected component (maximum BFS eccentricity), and run **Reverse Cuthill-McKee (RCM)** (`rcm_node_ordering`).
- **Profile Storage (`SkylineMatrix`)**: Store only the upper-triangle column envelopes (`col_height[j]` + `diag_idx[j]`) in a single contiguous `Vec<f64>`.
- **Memory & DOF Caps**:
  - `MAX_SOLVER_DOFS`: `12_000` (native) / `4_800` (`wasm32`)
  - `MAX_SKYLINE_BYTES`: `256 MiB` (native) / `64 MiB` (`wasm32`)
- **Factorization (`COLSOL` In-Place `LDL^T`)**:
  - Relative pivot tolerance: `pivot_tol = 1e-12 * max_diag.max(1.0)` (never a bare absolute tolerance).
  - Non-positive or non-finite pivot returns `FeaError::SingularMatrix` (mechanism / unsupported rigid-body mode).
- **Support Reaction Recovery**: Compute `R = K_free * u - F` element-by-element (both 1D frames and 2D shells) without allocating an $O(n^2)$ dense matrix.

## 3. 18×18 3D Flat Shell Element (`CST` + Batoz `DKT` + Drilling DOF)
- **Polygon Triangulation**: Compute Newell plane normal + orthonormal local basis `R = [e1, e2, e3]`, project boundary loop to 2D, ensure CCW winding, and ear-clip (`triangulate_surface_polygon`) into triangles.
- **Membrane (`CST`)**: Constant-strain triangle plane-stress stiffness `t * A * B_m^T D_m B_m` on `(u, v)`.
- **Bending (`Batoz DKT`)**: 9-DOF Discrete Kirchhoff Triangle integrated with 3-point Hammer quadrature (`(1/2, 1/2, 0)` cyclic, weight `A/3`) on `(w, theta_x, theta_y)` with bending rigidity `D = E t^3 / (12 (1 - nu^2))`.
- **Drilling DOF Stabilization**: Zero-rigid-body-mode stabilization `k_drill = alpha * E * t * A` (`alpha = 1e-3`) distributed as `+1` on diagonal and `-0.5` on off-diagonal pairs of `(theta_z1, theta_z2, theta_z3)` so pure rotation about local `z` produces zero spurious strain energy.
- **Consistent Load & Resultants**: Uniform out-of-plane pressure + self-weight (`rho * g * t`) distributed `F_z = q * A / 3` per vertex; centroid bending moments `(m_xx, m_yy, m_xy)`, membrane shear `n_xy`, and top/bottom fiber von Mises stress (MPa).

## 4. Analytical Verification Benchmarks (Mandatory)
Every change to `fea.rs` must keep all analytical benchmarks green:
- **Euler-Bernoulli Cantilever**: $\delta = P L^3 / (3 E I)$
- **Simply Supported UDL**: $M_{\max} = w L^2 / 8$, $\delta_{\max} = 5 w L^4 / (384 E I)$
- **Fixed-Fixed UDL**: $M_{\text{end}} = w L^2 / 12$, $M_{\text{mid}} = w L^2 / 24$
- **Navier Simply-Supported Square Plate** ($a = 6.0\text{ m}, t = 0.20\text{ m}, E = 30\text{ GPa}, \nu = 0.2, q = 10\text{ kPa}$):
  - $w_{\max} = 0.00406235 \cdot q a^4 / D = 2.5271\text{ mm}$ (verified within `< 3%` on 8×8 mesh; total vertical reaction $= q a^2 = 360\text{ kN}$).
- **Multi-Story Split Frame + Slabs**: Continuous 2-story columns + 2-bay beams + slabs split automatically and solve cleanly with equilibrium verified.

## 5. Common Anti-Patterns to Avoid
- Never assemble a dense `Vec<f64>` of size `n_dof * n_dof` in `fea.rs`.
- Never use raw `pivot.abs() < 1e-12` without scaling by `max_diag.max(1.0)`.
- Never run concrete EC2/ACI rebar detailing on non-concrete steel members.
- Never omit EC2 $V_{Rd,\max}$ / ACI $V_{s,\max}$ shear-strut crushing checks.
- Never assume `SafCurveMember` vertical axes are aligned with global `+Z` without Gram-Schmidt orthonormalization.
