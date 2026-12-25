# RevCraft Local BIM/IFC & Revit-Parity Skills

Installed directly in the repository (35 skills total) because the global Gemini Skills Manager account is at the 100-skill cap.
All skills below are pure Markdown (zero executable scripts) and carry preserved MIT licenses under `licenses/`.

## RevCraft Studio Proprietary Skills (5)

- `rvt-cleanroom-writer` — Clean-room `.rvt`/`.rfa` binary authoring, CFB/OLE2 packaging, and round-trip verification
- `openbim-interchange-qto` — OpenBIM IFC4/IFC4X3 interchange and 5D QTO workflows in RevCraft Studio
- `cloud-workshare-wal-ws` — Cloud worksharing WAL, optimistic concurrency, and WebSocket sync (`revcraft-cloud-workshare`)
- `studio-3d-ui` — RevCraft Studio 3D viewport, HTTP API, desktop webview, and MCP 2025-03-26 server (`revcraft-studio-ui`)
- `parametric-constraint-solver` — Native 2D/3D Revit-style parametric geometric constraint solver (`Pin`, `Align`, `Offset`, `LockedDimension`, `EqualityChain` EQ, `DimensionSize`) with damped projection, conflict detection, and atomic Studio UI Undo/Redo integration

## RevCraft Workspace Overview Skill (1)

- `revcraft-bim-ifc` — RevCraft workspace BIM/IFC overview and index

## Core IFC Skills (12) — `Impertio-Studio/IFC-Claude-Skill-Package` (MIT)

Full `SKILL.md` plus `references/` (`methods.md`, `examples.md`, `anti-patterns.md`):

- `ifc-core-data-model` — IFC data model fundamentals
- `ifc-core-spatial-structure` — Project/Site/Building/Storey/Space containment rules (`WR41`/`WR31`)
- `ifc-core-relationships` — `IfcRel*` graph patterns (`IfcRelAggregates` vs `IfcRelContainedInSpatialStructure`)
- `ifc-core-validation` — IFC validation rules and checks
- `ifc-syntax-step-physical-file` — STEP P21 physical file syntax
- `ifc-syntax-building-elements` — Walls, doors, windows, slabs, columns, beams, roofs, stairs
- `ifc-syntax-geometry-swept-solid` — Extruded solid geometry representations
- `ifc-syntax-property-sets` — `Pset_*` property set authoring and rules
- `ifc-syntax-quantities` — `Qto_*` quantity takeoff sets
- `ifc-impl-authoring-file` — Writing valid IFC files from scratch
- `ifc-impl-reading-parsing` — Clean-room IFC parsing patterns
- `ifc-agents-file-validator` — Agentic IFC file validation checklist

License: `licenses/IFC-Claude-Skill-Package-MIT.LICENSE`

## Revit-Parity Workflow Specs (5) — `s81/Autodesk--mcp` (MIT)

> **Important:** These workflow specs were written for the Windows `AutodeskMcp` live named-pipe bridge, **not** RevCraft's 4-tool stdio MCP (`eval`, `inspect`, `tx`, `export`). Use them as Revit-parity domain workflow references (audit checklists, bulk parameter edits, QTO, schedule export, wall layout), mapping tool calls to RevCraft's native CLI/MCP surface.

- `revit-model-audit` — Read-only Revit model QA/health audit checklist
- `revit-parameter-bulk-edit` — Filtering elements and bulk parameter updates
- `revit-quantity-takeoff` — Counting and measuring elements by category, type, and level
- `revit-schedule-export` — Schedule extraction and clean CSV/table export
- `revit-walls-from-description` — Turning text descriptions/coordinates into wall segments

License: `licenses/Autodesk--mcp-MIT.LICENSE`

## RevCraft-Native Domain Skills (12) — Waves 4, 6, 7, 8 & Plugin SDK

- `structural-fea-code-design` — Eurocode 2 (EN 1992-1-1) & ACI 318-19 ULS/SLS structural design checks + pure-Rust OOXML `.xlsx` SAF v2.1.0 writer
- `arch-hlr-curtain-wall-detailing` — Parametric sloped glazing curtain wall topology, IBC 2024 / ADA 2010 multi-story stairs & railings, IFC4X3 mapping, and ISO 128 HLR linework
- `distributed-crdt-git-sync` — $\delta$-CRDTs, Hybrid Logical Clocks, causal stability barrier tombstone GC, atomic `git update-ref` CAS, and multi-discipline BIM conflict semantics
- `fea-structural-solver` — Direct-stiffness 3D frame + flat-shell (CST + Batoz DKT) FEA, SAF automatic intermediate node splitting, RCM + Bathe COLSOL skyline `LDL^T`, P-Delta geometric stiffness & modal seismic analysis, and analytical benchmarks (Navier plate, Euler-Bernoulli, Euler buckling)
- `rvt-binary-forensics` — Clean-room MS-CFB `.rvt`/`.rfa` inspection, 65,249-byte checksum-page stripping, bounded truncated-gzip & RFC 1950 zlib, 12/28/40-byte `ElemTable` strides, `Formats/Latest`, `Global/History` MS-DTYP GUIDs, `Partitions/*` `GStep` markers, and semantic stream-coverage grading
- `mep-network-hardy-cross` — Pressurized pipe network hydraulics (EPANET 2.2 Todini–Pilati GGA, 3-regime Darcy–Weisbach, parabolic pumps, SPD Cholesky) and ASHRAE Handbook Ch. 21 equal-friction HVAC duct sizing (Altshul–Tsal, Huebscher $D_e$, velocity caps, critical index run)
- `ifc43-alignment-infra` — ISO 16739-1:2024 (`IFC4X3_ADD2`) `IfcProjectedCRS` + `IfcMapConversion`, `IfcAlignment` + `IfcRelNests` + zero-length terminators, Fresnel clothoids, `IfcLinearPlacement`, and 14-slot `IfcReinforcingBar` round-trip
- `bim-4d5d-cost-schedule` — 4D construction phasing & CPM scheduling (`IfcTask`/`IfcRelSequence`) linked to 5D CSI MasterFormat / UNIFORMAT II QTO, AACE Class 1–5 cost classes, and Earned Value Management (SPI/CPI/EAC)
- `bem-daylight-thermal` — ISO 13790 / ISO 52016-1 monthly/annual heat balance, NYCECC 2020 Table 5.5-4 / ASHRAE 90.1-2022 Zone 4A envelope compliance, and BRE/CIBSE split-flux average Daylight Factor
- `pointcloud-scan-to-bim` — Clean-room ASPRS LAS 1.2/1.4 & ASCII XYZ/PTS parsing, deterministic `BTreeMap` voxel downsampling, `SplitMix64` RANSAC + 3×3 Jacobi PCA plane refit, USIBD LOA 10–50 deviation audit, and `RevCraft-Pipe` DSL generation
- `acoustic-rt60-raytrace` — Room acoustics RT60 (Sabine, Eyring–Norris), ISO 3382 / ANSI S12.60 targets, IEC 60268-16 STI, and BVH specular/diffuse ray-tracing architecture (Wave 9+)
- `wasmi-plugin-fuel-budget` — Budgeting BIMCraft WASM plugins under `wasmi`'s 20M instruction fuel cap (`assets { brief: true }`, category-scoped pagination, explicit room/entity truncation disclosure, and zero-WASI `cdylib` guardrails)
