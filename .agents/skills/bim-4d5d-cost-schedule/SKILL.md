---
name: bim-4d5d-cost-schedule
description: 4D construction phasing & CPM scheduling (ISO 16739-1 IfcTask / IfcRelAssignsToProcess / IfcRelSequence) linked to 5D CSI MasterFormat / UNIFORMAT II QTO, AACE Class 1–5 cost classes, Earned Value Management (SPI/CPI/EAC), and RevCraft CLI/MCP QTO workflows.
---

# 4D/5D BIM Cost & Schedule Engineering (`bim-4d5d-cost-schedule`)

Use this skill when linking BIM model elements and construction phases to 4D schedules, 5D quantity takeoff (QTO), unit-rate cost assemblies, Earned Value Management (EVM), or IFC `IfcTask`/`IfcCostItem` structures in RevCraft (`crates/revcraft-bim/src/analysis.rs`, `revcraft qto`, `revcraft diff`, MCP `inspect(qto=true)`).

## 1. 4D Construction Phasing & Critical Path Method (CPM)

- **Element-to-Task Linking**: Every physical BIM element (`Wall`, `Floor`, `Column`, `Beam`, `Foundation`, `Stair`, `Duct`, `Pipe`, `ReinforcingBar`) carries a `phase` attribute (`Existing`, `Demolition`, `New Construction`, or custom WBS phase).
- **IFC4X3 Schema Mapping**:
  - `IfcWorkPlan` -> `IfcWorkSchedule` -> `IfcTask` (with `IfcTaskTime`: `ScheduleDuration`, `ScheduleStart`, `ScheduleFinish`, `EarlyStart`, `LateFinish`, `TotalFloat`, `IsCritical`).
  - Precedence dependencies via `IfcRelSequence` (`FINISH_START`, `START_START`, `FINISH_FINISH`, `START_FINISH` with lag `TimeLag`).
  - Product linkage via `IfcRelAssignsToProcess` (connecting `IfcTask` to its target `IfcElement`s).
- **Forward / Backward Pass Rules**:
  - Forward pass: $ES_j = \max_{i \in \text{pred}(j)} (EF_i + \text{lag}_{ij})$, $EF_j = ES_j + D_j$.
  - Backward pass: $LF_i = \min_{j \in \text{succ}(i)} (LS_j - \text{lag}_{ij})$, $LS_i = LF_i - D_i$.
  - Total Float: $TF_i = LS_i - ES_i = LF_i - EF_i$. Critical path: $TF_i = 0$.
  - Guard against dependency cycles using Kahn's topological sort before computing floats.

## 2. 5D Cost Estimation & CSI MasterFormat / AACE Classes

- **RevCraft QTO Pipeline**:
  - `revcraft qto <model.rcp|.ifc> --format md|csv|json --cci <index>` computes CSI MasterFormat divisions (`03 Concrete`, `04 Masonry`, `05 Metals`, `08 Openings`, `09 Finishes`, `22 Plumbing`, `23 HVAC`) scaled by the City Cost Index (`cci`, default `1.0`).
  - Always derive quantities from watertight B-Rep volumes/areas (`PolyMesh::invariants().volume`) or exact rebar lengths (`generate_bbs_for_model` BS 8666:2020) — never hardcode approximate multipliers when geometry is present.
- **AACE International Cost Estimate Classification**:
  - **Class 5** (Concept, 0–2% definition): $-20\%$ to $-50\%$ / $+30\%$ to $+100\%$ (parametric floor-area/envelope rates).
  - **Class 4** (Study/Feasibility, 1–15%): $-15\%$ to $-30\%$ / $+20\%$ to $+50\%$ (UNIFORMAT II elemental assemblies).
  - **Class 3** (Budget/Sanction, 10–40%): $-10\%$ to $-20\%$ / $+10\%$ to $+30\%$ (RevCraft `qto` CSI MasterFormat + compound wall layers + BBS steel tonnage).
  - **Class 2 / 1** (Bid/Check, 30–100%): $-5\%$ to $-15\%$ / $+5\%$ to $+20\%$ (full vendor quotes, labor productivity factors, formwork/shoring, wastage allowances).

## 3. Earned Value Management (EVM) & Change-Order Delta Tracking

- Combine `revcraft diff <base.rcp> <target.rcp>` (semantic element delta + cost delta) with 4D completion % to report:
  - **PV** (Planned Value / BCWS), **EV** (Earned Value / BCWP), **AC** (Actual Cost / ACWP), **BAC** (Budget at Completion).
  - Schedule Performance Index: $\text{SPI} = \text{EV} / \text{PV}$ ($< 1.0$ behind schedule).
  - Cost Performance Index: $\text{CPI} = \text{EV} / \text{AC}$ ($< 1.0$ over budget).
  - Estimate at Completion: $\text{EAC} = \text{BAC} / \text{CPI}$ (typical variance) or $\text{AC} + (\text{BAC} - \text{EV}) / (\text{CPI} \cdot \text{SPI})$ (schedule-weighted).

## 4. Verification Checklist

- Every cost line item must trace cleanly to a CSI division, unit of measure (`m³`, `m²`, `m`, `kg`, `ea`), deterministic quantity, unit rate, and CCI multiplier.
- Never silently double-count openings (doors/windows subtracted from wall net area) or compound layers.
- Emit deterministic CSV/JSON/Markdown output suitable for automated CI cost-regression gates.
