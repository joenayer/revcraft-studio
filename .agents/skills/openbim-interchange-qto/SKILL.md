---
name: openbim-interchange-qto
description: OpenBIM interchange (IFC4 STEP, COBie 2.4), 2D vector plotting (SVG 1.1, DXF R12), 4D CPM / 5D QTO, Scan-to-BIM point clouds (E57/LAS), fabrication spools & cut lists, and phased renovation delta invariants for revcraft-studio.
---

# OpenBIM Interchange, 4D/5D QTO, Scan-to-BIM & Fabrication Skill

## Legal & Isolation Boundaries
1. **Strict Clean-Room**: Zero Autodesk templates, SDKs, or proprietary binaries. All STEP, COBie, SVG, DXF, point-cloud, and fabrication catalog streams are synthesized purely in safe Rust (`#![forbid(unsafe_code)]`) from public ISO/buildingSMART/W3C/ASPRS/ASTM standards.
2. **Upstream Isolation**: All code lives strictly under `proprietary/revcraft-rvt-writer/`. Root `Cargo.toml`, `crates/core`, `crates/rvt`, and `crates/cowork` MUST remain at **0 diff** and **0 untracked files** vs `upstream/main`.

## IFC4 STEP (`ISO-10303-21`) Guardrails
- **GlobalIds**: Deterministic 22-character buildingSMART IFC base64 alphabet (`0-9A-Za-z_$`), top character restricted to `0..=3` (2 + 21×6 = 128 bits).
- **STEP String Escaping**: Escape `'` -> `''`, `\` -> `\\`, strip CR/LF/NUL to space, and encode non-ASCII characters via `\X2\XXXX\X0\` (BMP) or `\X4\XXXXXXXX\X0\` (supplementary planes).
- **Spatial Hierarchy (IFC4 WR31)**: `IFCPROJECT` -> `IFCSITE` -> `IFCBUILDING` -> `IFCBUILDINGSTOREY` -> `IFCSPACE` via **`IFCRELAGGREGATES`** (never place `IFCSPACE` inside `IFCRELCONTAINEDINSPATIALSTRUCTURE`). Physical elements attach to their storey via `IFCRELCONTAINEDINSPATIALSTRUCTURE`.
- **Round-Trip Verification**: Generated IFC4 STEP output MUST parse cleanly through `bimcraft_core::import::ifc` with verified element counts, storey names, and types.

## COBie 2.4 & CSV Formula-Safety Guardrails
- Emit all 10 COBie 2.4 sheets (`Facility`, `Floor`, `Space`, `Zone`, `Type`, `Component`, `System`, `Assembly`, `Attribute`, `Coordinate`).
- **CSV Formula Injection Neutralization**: Prefix any cell whose trimmed or raw start begins with `=`, `+`, `-`, `@`, `\t`, or `\r` with a leading `'` before RFC-4180 quoting. Apply the same neutralization to 4D/5D QTO, fabrication cut list, and phased renovation delta CSV exports.
- **Markdown Table Escaping**: Escape `|` -> `\|` and flatten `\r`/`\n` to spaces in all Markdown schedule exports.

## 2D Vector Plotting Guardrails (SVG 1.1 & DXF R12)
- **SVG 1.1 (`export_sheet_svg`)**: Exact physical millimeter coordinates, XML 1.0 escaping (`&`, `<`, `>`, `"`, `'`, stripping illegal control characters).
- **AutoCAD DXF R12 (`AC1009`, `export_plan_dxf`)**:
  - Emit `$MEASUREMENT = 1` (metric) in `HEADER`; do **NOT** emit `$INSUNITS` (which was introduced in R2000 `AC1015`).
  - Define `LTYPE CONTINUOUS` in the `TABLES` section alongside AIA `LAYER` entries.
  - Strip ASCII control characters from `TEXT` entities.

## 4D CPM & 5D QTO Guardrails (`/Global/InterchangeQtoCatalog`, `RCIQ` v1)
- **4D CPM (`ScheduleTask4DSpec`)**: Enforce unique task IDs, non-empty names, `duration_days: u32` in `1..=36_500`, `percent_complete` in `[0.0, 100.0]`, valid predecessor & element references, and acyclic Finish-to-Start DAG via Kahn topological sort.
- **5D QTO (`CostRateSpec`)**: Validate 3-letter uppercase ISO-4217 currency codes, finite `unit_cost >= 0.0`, `waste_factor_pct` in `[0.0, 100.0]`, and separate multi-currency totals cleanly (never sum USD + EUR into one scalar).
- **Catalog Framing**: Gzip-compressed `RCIQ` v1 with 16 MiB decompressed cap (`MAX_INTERCHANGE_QTO_CATALOG_DECOMPRESSED_BYTES`), bounded collection counts, strict trailing-byte rejection, and full semantic validation on both encode and decode.

## Scan-to-BIM, Fabrication Spools & Phased Renovation Deltas (`/Global/FabricationScanCatalog`, `RCFS` v1)
- **Point Clouds (`PointCloudScanSpec`, `OST_PointClouds` `-2_006_110`)**:
  - Reject path traversal (`..`), absolute paths, backslashes, and NUL/CR/LF in `source_path`.
  - Support `E57` (`ASTM E2807`) and `Las14` (`ASPRS LAS 1.4`) formats with orthonormal `Transform3D` registration, finite sample coordinates, and `voxel_size_m` in `(0.01, 10.0]`.
  - `analyze_scan_deviations(scan_id, tolerance_m)` transforms each point into project coordinates, indexes points by voxel grid, and computes nearest-AABB surface deviation (`rms_deviation_m`, `max_deviation_m`, `out_of_tolerance_count`) per model element.
- **Fabrication Spools (`FabricationSpoolSpec`, `OST_FabricationPipework` / `OST_FabricationDuctwork`)**:
  - Enforce unique `spool_code`, non-empty unique `member_element_ids` referencing real model elements, required positive finite `unit_weight_kg_per_m: f64` in `(0.0, 10_000.0]`, and non-negative weld counts.
  - `generate_fabrication_cut_list(spool_id)`, `evaluate_all_fabrication_cut_lists()`, and `FabricationCutListReport::to_csv(&self)` / `to_markdown(&self)` produce deterministic piece-by-piece cut lengths, mass roll-ups, weld counts, and formula-safe CSV.
- **Phased Demolition / Renovation Deltas & Coordination Views**:
  - `evaluate_phased_renovation_delta(phase_id)` applies Revit's exact 4-state Phase Status rules (`Existing`, `NewConstruction`, `Demolished`, `Temporary`) over ordered `PhaseSpec` indices, computing per-category counts and net count/volume deltas (`new_volume_m3`, `demolished_volume_m3`, `net_volume_delta_m3`).
  - `CoordinationViewSpec` binds a valid `ViewSpec` + optional `PhaseSpec` + discipline filter and verifies clash-free clearance (`evaluate_coordination_view(id)`) across model AABBs.
- **Catalog Framing**: Gzip-compressed `RCFS` v1 with 16 MiB decompressed cap (`MAX_FABRICATION_SCAN_CATALOG_DECOMPRESSED_BYTES`), bounded counts, strict trailing-byte rejection, and semantic validation on both encode and decode.

## Verification Bar
- Run `bash scripts/verify_revcraft_proprietary.sh` (6/6 guardrails PASS, 0 clippy warnings, all workspace tests PASS).
