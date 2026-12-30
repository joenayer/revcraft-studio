---
name: compound-structure-assemblies
description: Revit-parity Compound Multi-Layer Assemblies (Wall, Floor, Roof, Ceiling types) with Core Boundaries, ISO 6946 thermal R-value/U-value physics, end/insert wrapping rules, live element thickness sync, IFC4 IFCMATERIALLAYERSET metadata, 1-step Undo/Redo, RBAC, and multi-workset 409 guards.
---

# Compound Multi-Layer Assemblies (`phase127`)

## Core Invariants
1. **Revit Compound Structure Rules**:
   - Host categories: `Wall`, `Floor`, `Roof`, `Ceiling`.
   - Layer functions: `Structure` (1), `Substrate` (2), `ThermalAir` (3), `Membrane` (0), `Finish1` (4), `Finish2` (5).
   - `Membrane` layers allow `0.0..=5.0 mm` thickness; non-membrane layers require `1.0..=2000.0 mm`.
   - Total assembly thickness must be within `5.0..=5000.0 mm` across `1..=24` layers.
   - Core boundaries satisfy `core_start_idx <= core_end_idx < layers.len()`. Layers inside the core MUST NOT set `wraps = true`.
   - At most one layer per assembly may set `variable = true`.
   - `wrap_at_ends` permits `None | Exterior | Interior` (never `Both`); `wrap_at_inserts` permits `None | Exterior | Interior | Both`.
2. **ISO 6946 / ASHRAE Thermal & Mass Physics**:
   - Total thermal resistance $R_T = R_{se} + R_{si} + \sum_i \frac{d_i}{k_i}$ with orientation-aware surface film resistances:
     - `Wall` (horizontal flow): $R_{se} = 0.04$, $R_{si} = 0.13$ ($0.17\ \text{m}^2\cdot\text{K/W}$).
     - `Roof` / `Ceiling` (upward flow): $R_{se} = 0.04$, $R_{si} = 0.10$ ($0.14\ \text{m}^2\cdot\text{K/W}$).
     - `Floor` (downward flow): $R_{se} = 0.04$, $R_{si} = 0.17$ ($0.21\ \text{m}^2\cdot\text{K/W}$).
   - $U = 1 / R_T$ ($\text{W/m}^2\cdot\text{K}$) and area mass $\sum_i (d_i \cdot \rho_i)$ ($\text{kg/m}^2$).
3. **Live Element Thickness Sync & Cascading Safety**:
   - Assigning a compound assembly to matching host elements (`Wall` -> `Wall`, etc.) updates physical thickness (`width_y_m` centered on wall midplane, or `height_z_m` from `z_min` for `Floor`/`Roof`/`Ceiling`), updates `element_meta.material_name` to the primary core material, and invalidates stale Phase 126 joins/attachments cleanly.
   - Every write enforces `writer` -> `history` -> `catalog` lock ordering, `Role::Editor+` RBAC (`Viewer` -> `403`), pre-mutation multi-workset lease checks (`409`), `MAX_COMPOUND_ASSEMBLIES = 128`, and 1-step atomic Undo/Redo (boxed `StudioCommand` payload).
4. **Endpoints & MCP Tools (`381 -> 384`)**:
   - `POST /api/studio/assemblies/compound` (`revcraft_compound_assembly_upsert`)
   - `POST /api/studio/assemblies/compound/assign` (`revcraft_compound_assembly_assign`)
   - `GET /api/studio/assemblies/compound` (`revcraft_compound_assembly_list`)
