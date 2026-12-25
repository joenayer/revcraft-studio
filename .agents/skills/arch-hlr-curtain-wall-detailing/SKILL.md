---
name: arch-hlr-curtain-wall-detailing
description: Parametric sloped glazing curtain wall topology (mullion/transom trimming, glazing inset), IBC 2024/ADA 2010 multi-story stair & railing detailing, IFC4X3 mappings, and 2D HLR architectural linework conventions.
---
# Architectural 2D HLR Detailing, Sloped Glazing & Multi-Story Stairs

Use this skill when implementing or verifying curtain walls, sloped glazing skylights, multi-flight/multi-story stairs and railings, their IFC4X3 decompositions, or 2D HLR architectural sheet detailing.

## 1. Sloped Glazing & Curtain Wall Parametric Topology
- **Tilted 3D Plane Frame `(origin, u_dir, v_dir, normal)`**:
  - Given base line $P_0 \to P_1$ ($L_u = \|P_1 - P_0\| > 0$) and tilt angle $\theta \in [0^\circ, 85^\circ]$ from vertical ($0^\circ$ = vertical curtain wall, $85^\circ$ = low-slope skylight):
  - $u = (P_1 - P_0)/L_u$, $n_0 = u \times \hat{k}$, $v = \cos\theta\,\hat{k} - \sin\theta\,n_0$, $n = u \times v = \sin\theta\,\hat{k} + \cos\theta\,n_0$.
  - $P(u, v, n) = P_0 + u\cdot u_{\text{dir}} + v\cdot v_{\text{dir}} + n\cdot \text{normal}$.
- **Grid Layouts** (`FixedDistance`, `FixedNumber`, `MaximumSpacing`): produce sorted stations $0 = x_0 < x_1 < \dots < x_N = L$. Merge sliver remainders $< 10^{-4}$ m.
- **Zero-Overlap Trimming Topology**:
  - Primary mullions (along $V$) run continuously full-length $v \in [0, L_v]$.
  - Secondary transoms (along $U$) are segmented strictly between inner mullion faces $u \in [u_i^{\text{right}}, u_{i+1}^{\text{left}}]$ — never overlapping mullions.
  - Glazing panels sit cleanly inside $[u_i^{\text{right}}, u_{i+1}^{\text{left}}] \times [v_j^{\text{top}}, v_{j+1}^{\text{bot}}]$ at $n \in [\text{inset} - t/2, \text{inset} + t/2]$.
- **IFC4X3 Schema Gotchas**:
  - `IfcCurtainWall` (vertical) or `IfcRoof` with `PredefinedType = .USERDEFINED.` + `ObjectType = 'SLOPEDGLAZING'` (no `SLOPEDGLAZING` enum literal in `IfcRoofTypeEnum`).
  - Aggregate children via `IfcRelAggregates` (no duplicate `'Body'` representation on parent).
  - Primary mullions: `IfcMember` (`MULLION` or `RAFTER`). Secondary transoms: `IfcMember` with `USERDEFINED` + `ObjectType = 'TRANSOM'` or `PURLIN` (**no `TRANSOM` enum literal in `IfcMemberTypeEnum`**). Glazing: `IfcPlate` (`CURTAIN_PANEL`).

## 2. Multi-Story Stair & Railing Detailing (IBC 2024 / ADA 2010)
- **IBC 2024 §1011 & §1015 Limits**:
  - Riser $R \in [102, 178]$ mm ($4\text{--}7$ in); Tread $T \ge 279$ mm ($11$ in); uniformity $\le 9.5$ mm; Blondel heuristic $2R + T \in [600, 650]$ mm.
  - Min width $W \ge 1,118$ mm ($44$ in commercial) / $914$ mm ($36$ in $<50$ occupants); min headroom $2,032$ mm ($80$ in); landing depth $\ge W$ (straight run capped at $1,219$ mm); max vertical rise per flight $3,658$ mm ($12$ ft).
  - **Handrail** (§1014.2 / §1014.7): height $864\text{--}965$ mm ($34\text{--}38$ in) above nosing line, top extension $\ge 305$ mm, bottom extension $\ge 1 T$ sloped.
  - **Guard** (§1015.3–1015.4): height $\ge 1,067$ mm ($42$ in) where drop $> 762$ mm; clear baluster spacing $< 102$ mm ($4$ in sphere rule). On open-sided commercial stairs, emit both a $42$ in guard AND a separate $34\text{--}38$ in handrail.
- **Topologies & B-Rep**: Support `Straight`, `LShape` (90° turn + quarterspace landing), `UShape` (180° switchback + halfspace landing + stairwell gap), and multi-story stacking. Build watertight flights (monolithic waist slab + triangular steps), flush non-overlapping landings, newel posts, continuous sloped top rails, and trimmed vertical balusters.
- **IFC4X3 Mapping**: `IfcStair` aggregating `IfcStairFlight` (`NumberOfRisers`, `NumberOfTreads`, `RiserHeight`, `TreadLength`), `IfcSlab` (`LANDING`), and `IfcRailing` (`HANDRAIL` / `GUARDRAIL`).

## 3. 2D HLR Architectural Linework (ISO 128)
- Heavy cut lines (`0.50 mm` / `1.4 pt`) + poché fill for cut mullions/slabs/walls; medium visible profiles (`0.25–0.35 mm`); fine dashed lines (`0.18 mm`) for occluded hidden edges and overhead skylight framing; stair plan break lines + `UP`/`DN` walking arrows.
