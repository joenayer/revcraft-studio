---
name: rvt-cleanroom-writer
description: Clean-room pure-Rust .rvt and .rfa binary container writer invariants for revcraft-studio: MS-CFB stream layout, 64-bit vs 32-bit ElementId framing, Global/History MS-DTYP mixed-endian GUIDs, Global/PartitionTable, typed ParameterSet SI-to-feet conversion, .rfa PartAtom solid primitives, XML/BasicFileInfo sanitization, and atomic writes.
---

# Clean-Room `.rvt` / `.rfa` Binary Writer Skill

## Legal & Isolation Boundaries
1. **Strict Clean-Room**: Zero Autodesk templates, `.rfa` families, icons, binaries, or proprietary SDK code anywhere in the repo. Every stream is synthesized from public MS-CFB, MS-DTYP, RFC 1952 gzip, PNG, and UTF-16LE/XML standards.
2. **Upstream Isolation**: All writing code lives under `proprietary/revcraft-rvt-writer/` inside the isolated `proprietary/` Cargo workspace. Root `Cargo.toml`, `crates/core`, `crates/rvt`, and `crates/cowork` MUST remain at **0 diff** and **0 untracked files** vs `upstream/main`.
3. **Memory Safety**: Every crate entrypoint MUST enforce un-commented `#![forbid(unsafe_code)]`.

## Binary Encoding Guardrails
- **`/BasicFileInfo`**: Reject `\r`, `\n`, and `\0` in all caller-supplied string fields before emitting UTF-16LE `Key: value\r\n` lines so callers cannot inject fake `Format:` or `Unique Document GUID:` headers.
- **`/Global/ElemTable`**:
  - Reject `ElementId == 0` and `ElementId == u32::MAX`.
  - 2024+ uses **40-byte** records (64-bit `ElementId`); <=2023 uses **28-byte** records (32-bit `ElementId`).
  - Pad with 5 non-colliding sentinel IDs so table stride detection is unambiguous.
- **`/Partitions/21`**:
  - Patch frame length headers dynamically (`f[8..12]` for 64-bit, `f[4..8]` for 32-bit) so `refs.len() != 1` never emits a stale length.
  - Reject `refs > u32::MAX` when targeting `<= 2023`.
  - Interleave 16-byte page trailers after every `32_768`-byte payload chunk (`PAGE_STORED = 32_784`).
- **`/Global/History`**: Encode canonical UUIDs into 16-byte Microsoft mixed-endian GUIDs per [MS-DTYP §2.3.4.2] (`Data1` u32 LE, `Data2` u16 LE, `Data3` u16 LE, `Data4[0..8]` BE) prefixed with `EPIS`, gzip-compressed.
- **`/Global/PartitionTable`**: Emit `Workset: <name>` (`.rvt`) or `Partition: <name>` (`.rfa`) lines, rejecting CR/LF/NUL, gzip-compressed.
- **`/Global/ParameterSet`**: Validate finite values, SI-to-internal-feet conversion (`1 ft = 0.3048 m`, `sq ft`, `cu ft`), and canonical UUIDs for shared parameters.
- **`/PartAtom` (`.rfa`), `/ProjectInformation` (`.rvt`), & `/TransmissionData`**: Escape all XML attributes/text (`&`, `<`, `>`, `"`, `'`). Validate positive finite solid dimensions (`Extrusion`, `Sweep`, `Revolve` in `(0, 360]`, `Blend`), dotted numeric OmniClass terms, and valid DEFLATE ZIP framing for `/ProjectInformation` so `bimcraft-rvt::Revit::document_atom()` round-trips both `.rfa` and `.rvt`.
- **Native `/Partitions/21` Geometry & Type Data (Phase 3)**:
  - Open element data blocks with `CellList` header (`ff ff ff ff` + `CELL_LIST_TAG` (16) + `01 00 00 00` + id).
  - Emit release-accurate `VerticalRegionsStructure` compound layer records (`29B` <=2023, `37B` 2024–2025, `41B` 2026+) after framed UTF-16LE type names, plus `OST_Materials` (`-2_000_700`) records and `0x47`/`0x27`-aligned material objects so `bimcraft-rvt::import` resolves real compound types and material names.
  - Emit native `BoundedLine`/`BoundedArc` wall curves + `WallOrientation` (`WALL_FLIP_ANCHOR`), and `ROOM_NUMBER` (`-1006901`) / `ROOM_NAME` (`-1006900`) room identity blocks.
- **Native `/Partitions/21+` Architectural & Structural Streams (Phase 4)**:
  - Hosted Doors (`OST_Doors`) and Windows (`OST_Windows`): emit placed opening frame with `refs: [host_wall_id, symbol_id]`, matching family symbol frame, and partition symbol-name entry (`u64 id + u32 len + UTF-16LE + i64 cat` for 2024+, `1u32 + u32 id + u32 len + UTF-16LE` for <=2023).
  - Native Floors (`OST_Floors`), Ceilings (`OST_Ceilings`, `-2_000_038`), and Footprint Roofs (`OST_Roofs` with `ProfileRoof` class tag `21`): emit closed outer + void `OST_SketchLines` (`-2_000_045`) with `refs: [level_id]` and `refs2: [owner_id]` (no separator between `refs` and `refs2`; `refs` MUST be non-empty in 64-bit mode so `list_at` parses `refs2`), plus `CellList` `BoundedLine` curve blocks.
  - Architectural/Structural Columns (`OST_Columns`, `OST_StructuralColumns` `-2_001_330`), Structural Framing Beams (`OST_StructuralFraming` `-2_001_320`, axis-aligned with `width <= length/3 && depth < length`), and Isolated Foundations (`OST_StructuralFoundation` `-2_001_300`).
  - Multi-partition sharding (`/Partitions/21`, `/Partitions/22`, `/Partitions/23`, ...) via `assign_partition(element_id, pid)` with `pid >= 21`.
- **Native MEP Streams & `bimcraft_core::Model` Bridge (Phase 5)**:
  - Ducts (`OST_DuctCurves` `-2_008_000`, rectangular & round) and Cable Trays (`OST_CableTray` `-2_008_130`, rectangular only): `CellList` data with 48B padding + `width_ft` at offset 48 + `height_ft` at offset 56 + `BoundedLine` centerline at offset 64 (`width_ft`/`height_ft` in `(1e-3, 30.0]`).
  - Pipes (`OST_PipeCurves` `-2_008_044`): exact cylinder bbox (`pad_k = 0.5 * d * sqrt(1 - u_k^2)`, `d_ft` in `(1e-3, 20.0)`) + `CellList` Connector 0 and Connector 1 records (`[1,0,0,0]` + `origin[3]` + `0.0` + `[3,0,0,0]` + `idx` + `[0xff; 4]`).
  - Direct `export_model_to_rvt(&bimcraft_core::Model, &ModelExportOptions)` bridge sharding Arch (`/Partitions/21`), Struct (`/Partitions/22`), and MEP (`/Partitions/23`) for end-to-end `Model -> .rvt` and `IFC4 -> Model -> .rvt` export (with `report.skipped` / `report.warnings` diagnostics for curved-wall openings, diagonal beams, and square-duct coercion).
- **Phase 6 Assemblies (Extruded Roofs, Curtain Walls, Stairs/Railings, MEP Fittings & Equipment)**:
  - Extruded/Sloped Roofs (`OST_Roofs`, class `Roof` tag `22`): open-chain 3D `OST_SketchLines` top profile (`profile_top_m`) with exact perpendicular-offset underside bbox (`roof_underside_m`) so `bimcraft-rvt::roofs::extruded()` verifies to sub-millimetre precision.
  - Curtain Walls (`OST_CurtainWallMullions` `-2_000_171`, `OST_CurtainWallPanels` `-2_000_170`): vertical mullions (`length <= dz / 4`), horizontal transoms & glazed panels (`across <= length / 3`) with shared named symbols.
  - Stairs (`OST_Stairs` `-2_000_120`, `OST_StairsRuns` `-2_000_919`, `OST_StairsLandings` `-2_000_920`) and Railings (`OST_Railings` `-2_000_126`).
  - MEP Fittings & Equipment (`OST_PipeFitting`, `OST_DuctFitting`, `OST_CableTrayFitting`, `OST_AirTerminal`, `OST_Sprinklers`, `OST_MechanicalEquipment`, `OST_ElectricalEquipment`, `OST_PlumbingFixtures`) with native multi-port `CellList` Connector `0..N` records.
- **Phase 7 Datum Grids, Phases, Views/Sheets & Typed MEP System Graphs**:
  - Structural Grids (`OST_Grids` `-2_000_220`): `GridCurve::Straight` / `GridCurve::Arc` with tight cardinal-angle arc bbox, 64-bit/32-bit frames, and `CellList` curve blocks.
  - Construction Phases (`OST_Phases` `-2_000_112`): native Revit 2024+ (`wide`) phase table (`[0xff; 37]`, `>= 16` for `phases.rs` and `< 56` so it never collides with `inventory::blocks`) + sorted ascending phase IDs merged into phased elements' `refs` so `bimcraft-rvt::import` restores `model.phases`, `Phase Created`, and `Phase Demolished` (Revit `<=2023` preserves them losslessly in `/Global/DatumViewCatalog`).
  - Views/Sheets/Viewports (`OST_Views`, `OST_Sheets`, `OST_Viewports`): enforce plan-view `level_id`, unique view names, unique sheet numbers, 1-sheet-per-view rule, viewport center inside sheet bounds, and unique detail numbers per sheet; persisted losslessly in `/Global/DatumViewCatalog` (`RCVD` v1).
  - Typed MEP System Graphs (`OST_DuctSystem`, `OST_PipingSystem`, `OST_ElectricalCircuit`): emit schema classes `26..=41` + Revit 2024+ (`wide`) native `RbsHvacSystem*`/`RbsPipingSystem*` + `RbsDuctCurve`/`RbsPipeCurve` objects so `bimcraft-rvt::systems` resolves `run.system` and override colors; persisted losslessly in `/Global/MepSystemGraph` (`RCMG` v1) with `analyze_mep_system_topology()`.
- **Phase 8 Native `GElement` 3D Family Geometry, Multi-Material Meshes & Nested Families**:
  - Emit schema classes `42..=47` (`GElement`, `GPolyMesh`, `FacetedTopology`, `Trf`, `GInstanceInfo`, `GInstance`) in `/Formats/Latest`.
  - Emit `KIND_SYMBOL` (`placed: false`) symbol records + `SymbolNameSpec` + BFS-ordered `GElement` trees (root index `2`, level 1 `GPolyMesh`/`GInstance`, level 2 `FacetedTopology`/`GInstanceInfo`) in `/Partitions/{pid}` (Revit 2024+ `wide`), with `Trf.m_3x3` stored column-major (`row r = [axes[0][r], axes[1][r], axes[2][r]]`) matching `bimcraft-rvt::graphics::drawn_by`.
  - Validate orthonormal `Transform3D` (`<= 1e-6`), non-degenerate mesh triangles, material IDs, acyclic nested symbols (`depth <= 8`), and exact transformed world bounding boxes matching `bimcraft-rvt::generic::fits`; persist losslessly in `/Global/FamilyGeometryCatalog` (`RCFG` v1, bounded 16 MiB gzip).
- **Phase 9 Schedules, Annotation Tags & Dimensions**:
  - Schedules (`OST_Schedules` `-2_000_573`): `ScheduleSpec` with `evaluate_schedule(id)` (built-in + custom `ParameterEntry` fields, phase filtering, numeric-aware sorting, `itemize_every_instance = false` grouping, `Sum`/`Min`/`Max`/`Count` aggregation, grand totals, RFC-4180 CSV & Markdown export).
  - Annotation Tags (`OST_*Tags`): `AnnotationTagSpec` validating `tag_category_compatible_with_host()`, view & host element existence, and leader geometry (`has_leader`, `AttachedEnd`/`FreeEnd`, elbow/end points).
  - Dimensions (`OST_Dimensions` `-2_000_260`): `DimensionSpec` validating kind-specific reference/segment/measured counts, unit `dimension_line_dir`, witness target IDs (elements, grids, levels), and `compute_chain_distances_m()`.
  - Persist losslessly across Revit 2023–2026 in `/Global/AnnotationScheduleCatalog` (`RCAS` v1, bounded 16 MiB gzip, strict semantic validation on encode & decode).
- **Phase 10 Structural Rebar, Site Toposurface, Design Options & Linked Models / Shared Coordinates**:
  - Structural Rebar (`OST_Rebar` `-2_009_000`), Toposurface (`OST_Topography` `-2_001_340`) with pure-Rust Bowyer-Watson Delaunay triangulation + Building Pads (`OST_BuildingPad` `-2_001_263`) with earthwork cut/fill, Design Options (`OST_DesignOptionSets` `-2_006_112`, `OST_DesignOptions` `-2_006_114`, exactly 1 primary per set), Project Coordinates (`OST_ProjectBasePoint` `-2_001_271`, `OST_SharedBasePoint` `-2_001_272`), and Linked Revit Models (`OST_RvtLinks` `-2_001_352`, rejecting `..` traversal & absolute paths).
  - Persist losslessly across Revit 2023–2026 in `/Global/SiteRebarLinkCatalog` (`RCSR` v1, bounded 16 MiB gzip, strict semantic validation on encode & decode).
- **Phase 11 View Templates, Graphic Filters/Overrides, 2D Detailing, Keynotes & Revisions**:
  - View Templates & Graphic Filters (`ViewTemplateSpec`, `ViewFilterSpec`, `GraphicOverrideSpec`, live `resolve_element_graphics_in_view()`), 2D Filled/Masking Regions (`OST_FilledRegion` `-2_000_190`, `OST_MaskingRegion` `-2_000_194`) & Detail Lines (`OST_Lines` `-2_000_051`; `OST_DetailComponents` `-2_002_000` implemented in Phase 13), hierarchical acyclic Keynotes (`OST_KeynoteTags` `-2_005_029`), and Revisions / Revision Clouds / Cloud Tags (`OST_Revisions` `-2_006_070`, `OST_RevisionClouds` `-2_006_060`, `OST_RevisionCloudTags` `-2_006_080`) with live `sheet_revision_schedule()` (escaped Markdown & formula-safe CSV).
  - Persist losslessly across Revit 2023–2026 in `/Global/DetailRevisionCatalog` (`RCDR` v1, bounded 16 MiB gzip, strict semantic validation on encode & decode).
- **Phase 12 Parametric Family Formulas/Constraints, MEP Hydraulics & Panel Schedules, Structural Analytical Model/Loads & Native Sheet Titleblocks**:
  - Bounded recursive-descent Revit family formula parser/evaluator (`FamilyFormulaSpec`, acyclic DAG, lazy `if()`, degree-based trig, `FamilyConstraintSpec`, live `evaluate_family_formulas()`), MEP fitting hydraulics (`MepFittingHydraulicSpec`, `analyze_mep_hydraulics()`) & electrical panel schedules (`ElectricalCircuitLoadSpec`, NEC 80% continuous-load check, `analyze_electrical_panel()`), structural analytical nodes/members/load cases/loads (`OST_AnalyticalNodes` `-2_009_601`, `OST_AnalyticalMember` `-2_009_600`, `OST_LoadCases` `-2_009_603`, `OST_Loads` `-2_009_604`; `OST_BoundaryConditions` `-2_009_602` reserved in `CategoryId` and deferred — supports live on `AnalyticalNodeSpec::support`; `analyze_structural_loads()` integrating forces & applied moments), and native sheet titleblocks (`OST_TitleBlocks` `-2_000_280`, 1-to-1 per sheet within `TITLEBLOCK_DIM_TOL_MM`, live `drawing_list()`).
  - Persist losslessly across Revit 2023–2026 (`.rvt` & `.rfa`) in `/Global/EngineeringFamilyCatalog` (`RCEF` v1, bounded 16 MiB gzip, strict semantic validation on encode & decode).
- **Phase 13 Building Energy/Thermal Model (gbXML 6.01), Area Plans & IBC Egress, Model Groups & Assemblies, Detail Components & AISC Steel Connections**:
  - Energy/thermal spaces & HVAC zones (`OST_MEPSpaces` `-2_003_600`, `OST_HVAC_Zones` `-2_008_107`, `analyze_energy_performance()`, XML-escaped `export_gbxml()`), Area plans/Color Fill/IBC life-safety egress (`OST_Areas` `-2_003_200`, `OST_AreaSchemes` `-2_003_201`, `analyze_life_safety_egress()`), Model Groups & Assemblies (`OST_IOSModelGroups` `-2_000_095`, `OST_Assemblies` `-2_000_267`), 2D Detail Components (`OST_DetailComponents` `-2_002_000`), and Structural Steel Connections (`OST_StructConnections` `-2_009_030`, live `analyze_steel_connections()` AISC LRFD bolt utilization).
  - Persist losslessly across Revit 2023–2026 in `/Global/BuildingPerformanceCatalog` (`RCBP` v1, bounded 16 MiB gzip, strict semantic validation on encode & decode).
- **Phase 14 OpenBIM Interchange (IFC4 STEP & COBie 2.4), 2D Vector Plotting (SVG 1.1 & DXF R12) & 4D CPM / 5D QTO**:
  - Direct clean-room IFC4 STEP (`export_ifc4()`, deterministic 22-char base64 GlobalIds, STEP `\X2\` escaping, `IFCPROJECT`->`IFCSITE`->`IFCBUILDING`->`IFCBUILDINGSTOREY` + multi-discipline elements + `IFCPROPERTYSET`, parsed by `bimcraft_core::import::ifc`) and 10-sheet COBie 2.4 handover bundle (`export_cobie_2_4()`, formula-safe RFC-4180 CSV).
  - 2D Vector plotting: SVG 1.1 sheet plotting (`export_sheet_svg(sheet_id)`) and AutoCAD DXF R12 (`AC1009`) 2D plan export (`export_plan_dxf(view_id)`, `$MEASUREMENT = 1` metric, `LTYPE CONTINUOUS`, AIA layers).
  - 4D CPM construction sequencing (`ScheduleTask4DSpec`, Kahn DAG cycle check, forward/backward float) and 5D QTO cost takeoff (`CostRateSpec`, ISO-4217 multi-currency totals, `evaluate_4d_5d_qto()`), persisted losslessly in `/Global/InterchangeQtoCatalog` (`RCIQ` v1, bounded 16 MiB gzip).
- **Phase 15 Scan-to-BIM Point Clouds (`E57`/`LAS 1.4`), Fabrication Spools & Cut Lists, Phased Demolition/Renovation Deltas & Coordination Views**:
  - `PointCloudScanSpec` (`OST_PointClouds` `-2_006_110`, orthonormal `Transform3D`, path-traversal check, `build_voxel_index`, live `analyze_scan_deviations()`), `FabricationSpoolSpec` (live `generate_fabrication_cut_list()` / `evaluate_all_fabrication_cut_lists()`), live 4-state `evaluate_phased_renovation_delta()`, and `CoordinationViewSpec` (`evaluate_coordination_view()`), persisted losslessly in `/Global/FabricationScanCatalog` (`RCFS` v1, bounded 16 MiB gzip). See `.agents/skills/openbim-interchange-qto/SKILL.md`.
- **`/Global/GeometryTable` (`RCGM` v1) & `/Global/FamilyTypeCatalog`**: Encode 3D solids, closed sketch loops with voids, and triangulated B-Rep meshes in internal feet with bounded decoding; encode Revit `ParamName##TYPE##UNITS` Type Catalogs into both `/Global/FamilyTypeCatalog` and companion `.txt` RFC-4180 CSV files.
- **Error Propagation & Durability**: Never swallow `flate2` write/finish errors. Write files atomically via same-directory unique temp file + `sync_all()` + `rename()`.

## Verification Bar
- Run `bash scripts/verify_revcraft_proprietary.sh` (6/6 guardrails PASS).
- Round-trip generated `.rvt` and `.rfa` files through both `bimcraft-rvt` (`Revit::open`, `BasicFileInfo::parse`, `inventory()`, `preview::find`) and `rvt-binary-forensics` decoders (`Global/History`, `Global/PartitionTable`, `ParameterSet`, `PartAtom`).
