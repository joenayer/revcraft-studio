# Clean-Room `.rvt` & `.rfa` Binary Writer Specification

**Repository:** `joenayer/revcraft-studio` (Private & Proprietary)  
**Crate:** `proprietary/revcraft-rvt-writer`  
**Status:** Phase 1–14 Completed & Verified (Full end-to-end `bimcraft-rvt::import` multi-discipline buildings + direct `bimcraft_core::Model -> RvtWriter` & IFC4-to-RVT export bridge: compound Walls, Curtain Walls [mullions + panels], hosted Doors/Windows, sketched Floors/Ceilings/Footprint Roofs, Sloped/Extruded `Roof` assemblies, Stairs & Railings, Architectural & Structural Columns, Beams, Isolated Foundations, Rooms, Materials, native MEP Ducts/Cable Trays/Pipes + MEP Fittings & Equipment with multi-port Connectors, Structural Grids `OST_Grids`, Construction Phases `OST_Phases` + per-element `Phase Created`/`Phase Demolished`, 2D Views/Sheets/Viewports catalog, Typed MEP System Graphs `RbsHvacSystem`/`RbsPipingSystem` + `/Global/MepSystemGraph`, Native `GElement` 3D Family Geometry, Multi-Material Meshes, 3D Instanced Placement & Nested Families + `/Global/FamilyGeometryCatalog`, Schedules/Annotation Tags/Dimensions + `/Global/AnnotationScheduleCatalog`, Structural Rebar/Toposurface/Building Pads/Design Options/Shared Coordinates/Linked RVT Models + `/Global/SiteRebarLinkCatalog`, View Templates/Graphic Filters/2D Filled Regions & Detail Lines/Keynotes/Revisions & Revision Clouds + `/Global/DetailRevisionCatalog`, Parametric Family Formulas/Constraints, Multi-Discipline MEP Hydraulics & Electrical Panel Schedules, Structural Analytical Model & Loads, Native Sheet Titleblocks & Drawing List + `/Global/EngineeringFamilyCatalog`, Building Energy/Thermal Analytical Model [gbXML 6.01], Area Plans/Color Fill/IBC Egress, Model Groups & Assemblies, 2D Detail Components & AISC Steel Connections + `/Global/BuildingPerformanceCatalog`, OpenBIM IFC4 STEP Exporter, COBie 2.4 10-Sheet Handover Bundle, 2D Vector SVG 1.1 Sheet Plot & AutoCAD DXF R12 Plan Export, 4D CPM Construction Sequencing & 5D QTO Cost Takeoff + `/Global/InterchangeQtoCatalog`, Multi-Partition Sharding `/Partitions/21+`, `document_atom()`, `GeometryTable`, and `FamilyTypeCatalog`)

---

## 1. Clean-Room Interoperability Policy

1. **Zero proprietary assets:** Never copy, extract, or bundle any Autodesk templates, `.rfa` families, icons, binaries, or proprietary code.
2. **Lawful clean-room basis:** All binary layouts are derived strictly from public MS-CFB (OLE2) specifications, standard RFC 1952 gzip/deflate framing, synthetic test fixtures, and lawful interoperability analysis.
3. **Upstream isolation:** `crates/core`, `crates/rvt`, `crates/cowork`, and root `Cargo.toml` in `revcraft-studio` remain at **0 diff** against `IPedrax/BIMCraft` `upstream/main`. All writing logic lives strictly under `proprietary/revcraft-rvt-writer/`.

---

## 2. Container & Stream Architecture

A Revit `.rvt` project or `.rfa` family file is an **MS-CFB (OLE2 Compound File Binary)** container holding structured storages and streams:

| Stream Path | Encoding | Purpose |
|---|---|---|
| `/BasicFileInfo` | Binary head + UTF-16LE `Key: value\r\n` lines | Release year (`Format:`), build, document GUID, worksharing mode, username, paths, locale, and narrow-string `IsSingleUserCloudModel` marker. |
| `/Formats/Latest` | Paged gzip (`PAGE_PAYLOAD` / `PAGE_STORED`) | Class schema table (`Outline`, `ElementParents`, `ElementHeader`, `Plane`, `CellList`, `VerticalRegionsStructure`, `Material`, etc.) assigning 16-bit class tags. |
| `/Global/ElemTable` | Paged `[1,0,0,0,0,0,0,0]` + gzip | Element ID directory (`0xaa 0x05` + `u32` count + fixed-width 40-byte [2024+] or 28-byte [<=2023] records). |
| `/Global/History` | Paged gzip (`EPIS` + 16B MS-DTYP GUID) | Episode history GUIDs ([MS-DTYP §2.3.4.2] mixed-endian) for Revit `UniqueId` synthesis (Phase 2). |
| `/Global/PartitionTable` | Paged gzip (`Workset:` / `Partition:`) | Workset (`.rvt`) and partition (`.rfa`) directory (Phase 2). |
| `/Global/ParameterSet` | Paged gzip (`RCPS` v1 typed binary) | Clean-room typed built-in & shared parameter table with SI-to-internal-feet conversion (Phase 2). |
| `/Global/GeometryTable` | Paged gzip (`RCGM` v1 typed binary) | Clean-room 3D solids (`Extrusion`/`Sweep`/`Revolve`/`Blend`), closed sketch loops with voids, and triangulated B-Rep meshes in internal feet (Phase 3). |
| `/Global/FamilyTypeCatalog` | Paged gzip UTF-8 RFC-4180 CSV | Revit `ParamName##TYPE##UNITS` Family Type Catalog (also exportable as companion `.txt`) (Phase 3). |
| `/Global/DatumViewCatalog` | Paged gzip (`RCVD` v1 typed binary) | Clean-room lossless catalog of Structural Grids, Construction Phases, 2D Views, Sheets, and Viewport placements (Phase 7). |
| `/Global/MepSystemGraph` | Paged gzip (`RCMG` v1 typed binary) | Clean-room lossless typed MEP System Graph (system types, system instances, member sets, port-to-port connectivity edges) (Phase 7). |
| `/Global/FamilyGeometryCatalog` | Paged gzip (`RCFG` v1 typed binary) | Clean-room lossless catalog of 3D family geometry symbols, nested family placements, 3D placed instances, and direct-body solids (Phase 8). |
| `/Global/AnnotationScheduleCatalog` | Paged gzip (`RCAS` v1 typed binary) | Clean-room lossless catalog of live schedules, annotation tags, and multi-segment dimensions (Phase 9). |
| `/Global/SiteRebarLinkCatalog` | Paged gzip (`RCSR` v1 typed binary) | Clean-room lossless catalog of structural rebar, site toposurfaces, building pads, design options, project coordinates, and linked `.rvt` models (Phase 10). |
| `/Global/DetailRevisionCatalog` | Paged gzip (`RCDR` v1 typed binary) | Clean-room lossless catalog of view templates, graphic filters/overrides, 2D filled/masking regions, detail lines, keynotes, revisions, and revision clouds (Phase 11). |
| `/Global/EngineeringFamilyCatalog` | Paged gzip (`RCEF` v1 typed binary) | Clean-room lossless catalog of parametric family formulas & constraints, MEP fitting hydraulics & electrical panel circuits, structural analytical nodes/members/load cases/loads, and native sheet titleblocks (Phase 12). |
| `/Global/BuildingPerformanceCatalog` | Paged gzip (`RCBP` v1 typed binary) | Clean-room lossless catalog of building energy/thermal spaces & HVAC zones (gbXML 6.01), area schemes/areas/color-fill schemes (IBC egress), model groups & assemblies, 2D detail components, and AISC structural steel connections (Phase 13). |
| `/Global/InterchangeQtoCatalog` | Paged gzip (`RCIQ` v1 typed binary) | Clean-room lossless catalog of 4D CPM construction schedule tasks (`ScheduleTask4DSpec`) and 5D QTO cost rates (`CostRateSpec`), paired with IFC4 STEP (`ISO-10303-21`), COBie 2.4 10-sheet handover CSVs, SVG 1.1 sheet plots, and AutoCAD DXF R12 plan exports (Phase 14). |
| `/Partitions/21+` | Paged 44-byte header + gzip member(s) | Multi-partition sharded element streams (`/Partitions/21`, `/Partitions/22`, ...): element frames, `OST_SketchLines` (`refs`/`refs2`), `CellList` element-data blocks (native `BoundedLine`/`BoundedArc` wall & sketch curves, `WallOrientation`, release-accurate `VerticalRegionsStructure` 29B/37B/41B compound layers, `ROOM_NUMBER`/`ROOM_NAME`), symbol name entries (64-bit/32-bit), level records, type/material objects (`0x47`/`0x27` aligned). |
| `/PartAtom` | UTF-8 Atom XML (`.rfa` families, Phase 2/3) | Family title, `<updated>`, `<A:product-version>`, OmniClass `<category term="..."/>`, `<A:part>` types, `<A:param>` parameters, and parametric solids. |
| `/ProjectInformation` | Single-entry DEFLATE ZIP (`.rvt` projects, Phase 3) | Clean-room ZIP wrapping project Atom XML readable by `bimcraft-rvt::Revit::document_atom()`. |
| `/RevitPreview4.0` | Clean-room PNG stream (Phase 1 default) | Clean-room generated minimal PNG preview thumbnail (never copied from Autodesk). |
| `/TransmissionData` | UTF-16LE XML (Phase 1 default) | Clean-room external reference manifest with XML-escaped document GUID. |

### Key Encoding Details
- **Units:** Internal coordinates and bounding boxes are stored in **decimal feet** (`1 ft = 0.3048 m`), IEEE 754 `f64` little-endian.
- **64-bit vs 32-bit `ElementId`:** Releases `>= 2024` use 64-bit `ElementId` frames (`u64`); releases `<= 2023` use 32-bit `ElementId` frames (`u32`).
- **Paging:** Streams exceeding one Revit storage page (`PAGE_PAYLOAD = 32_768` bytes) interleave 16-byte page trailers (`PAGE_STORED = 32_784` bytes).
- **Built-in Category IDs (signed 64-bit):**
  - `-2_000_240` Level
  - `-2_000_011` Wall
  - `-2_000_023` Door
  - `-2_000_014` Window
  - `-2_000_032` Floor
  - `-2_000_038` Ceiling
  - `-2_000_035` Roof (`ProfileRoof` class tag `21`)
  - `-2_000_045` SketchLines (`OST_SketchLines`)
  - `-2_000_100` Architectural Column
  - `-2_001_330` Structural Column (`OST_StructuralColumns`)
  - `-2_001_320` Structural Framing / Beam (`OST_StructuralFraming`)
  - `-2_001_300` Structural Foundation (`OST_StructuralFoundation`)
  - `-2_000_160` Room
  - `-2_008_000` Duct (`OST_DuctCurves`)
  - `-2_008_130` Cable Tray (`OST_CableTray`)
  - `-2_008_044` Pipe (`OST_PipeCurves`)
  - `-2_000_151` Generic Model (`.rfa` family default)

---

## 3. Phased Delivery Roadmap

### Phase 1 — Valid Minimal `.rvt` & `.rfa` Containers (Completed)
- Pure-Rust `revcraft-rvt-writer` crate (`#![forbid(unsafe_code)]`, zero Autodesk assets).
- Writes spec-compliant MS-CFB containers for both **`.rvt` projects** and **`.rfa` families** (supporting both 2024+ 64-bit and <=2023 32-bit `ElementId` encodings) with `/BasicFileInfo`, `/Formats/Latest`, `/Global/ElemTable`, `/Partitions/21`, `/RevitPreview4.0`, and `/TransmissionData`.

### Phase 2 — History, Worksets, Typed Parameters & `.rfa` PartAtom (Completed)
- `/Global/History` (MS-DTYP mixed-endian GUIDs), `/Global/PartitionTable`, `/Global/ParameterSet` (`RCPS` v1 with SI-to-feet conversion), and `/PartAtom` XML with parametric solids (`Extrusion`, `Sweep`, `Revolve`, `Blend`).

### Phase 3 — Native Wall Geometry, Compound Types, Rooms, GeometryTable & Type Catalogs (Completed)
- Native `/Partitions/21` `CellList` element-data blocks (`BoundedLine`/`BoundedArc` wall curves, `WallOrientation`, release-accurate 29B/37B/41B `VerticalRegionsStructure` compound layers, `OST_Materials`, `ROOM_NUMBER`/`ROOM_NAME`).
- `/Global/GeometryTable` (`RCGM` v1), `/Global/FamilyTypeCatalog` + atomic `.txt` CSV export, `/ProjectInformation` ZIP Atom, and OmniClass `/PartAtom` metadata.

### Phase 4 — Multi-Discipline Hosted Openings, Sketched Slabs/Roofs, Structural & Multi-Partition Sharding (Completed)
- Hosted Doors and Windows with wall-aligned opening boxes and 64-bit/32-bit partition symbol-name entries.
- Sketched Floors (with interior void loops), Ceilings, and Footprint Roofs (`ProfileRoof` class tag `21`) via `OST_SketchLines` (`refs`/`refs2`).
- Architectural & Structural Columns, Structural Framing Beams, Isolated Foundations, and multi-partition sharding (`/Partitions/21+`) with automatic sketch-line partition inheritance.

### Phase 5 — Native MEP Streams (Ducts, Cable Trays, Pipes) & Direct `bimcraft_core::Model` Export Bridge (Completed)
- Native MEP streams in `/Partitions/23` (or caller-assigned partitions `>= 21`):
  - Rectangular & round Ducts (`OST_DuctCurves` `-2_008_000`) and Cable Trays (`OST_CableTray` `-2_008_130`) with `CellList` 48B/56B section width/height (`f64` ft) + `BoundedLine` centerline.
  - Horizontal & sloped Pipes (`OST_PipeCurves` `-2_008_044`) with exact cylinder bounding boxes (`pad_k = 0.5 * d * sqrt(1 - u_k^2)`) and dual `CellList` Connector 0/1 origin records.
- Direct `export_model_to_rvt(&bimcraft_core::Model, &ModelExportOptions)` bridge with deterministic ID allocation, discipline partition sharding (`/Partitions/21` Arch, `/Partitions/22` Struct, `/Partitions/23` MEP), full architectural/structural/MEP mapping (with explicit `report.skipped` / `report.warnings` diagnostics for curved-wall hosted openings, non-axis-aligned beams, and square-duct round coercion), and end-to-end `IFC4 -> bimcraft_core::import::ifc -> .rvt -> bimcraft_rvt::import` round-trip verification.

### Phase 6 — Curtain Walls, Sloped/Extruded Roofs, Stairs/Railings & MEP Fittings/Equipment Connectors (Completed)
- **Sloped/Extruded Roofs** (`OST_Roofs` `-2_000_035`, schema class `Roof` tag `22`): open-chain 3D `OST_SketchLines` top-surface profile with exact perpendicular-offset underside bounding-box calculation (`roof_underside_m` / `roof_top_from_underside_m`) round-tripping through `bimcraft-rvt::roofs::extruded()` and `export_model_to_rvt()`.
- **Curtain Walls**: axis-aligned multi-bay assemblies emitting shared family symbols, vertical mullions & horizontal transoms (`OST_CurtainWallMullions` `-2_000_171`), and glazed panels (`OST_CurtainWallPanels` `-2_000_170`) satisfying Revit `Shape::Path` proportions.
- **Stairs & Railings**: `OST_Stairs` (`-2_000_120`) enclosing `OST_StairsRuns` (`-2_000_919`) and `OST_StairsLandings` (`-2_000_920`), plus axis-aligned `OST_Railings` (`-2_000_126`), wired into `export_model_to_rvt()`.
- **MEP Fittings & Equipment**: `OST_PipeFitting` (`-2_008_049`), `OST_DuctFitting` (`-2_008_010`), `OST_CableTrayFitting` (`-2_008_126`), `OST_AirTerminal` (`-2_008_013`), `OST_Sprinklers` (`-2_008_099`), `OST_MechanicalEquipment` (`-2_001_140`), `OST_ElectricalEquipment` (`-2_001_040`), and `OST_PlumbingFixtures` (`-2_001_160`) with native multi-port `CellList` Connector `0..N` records in `/Partitions/23` (component shells round-trip through `bimcraft-rvt::import`, and connector port coordinates are binary-verified in `/Partitions/23`).

### Phase 7 — Datum Grids, Construction Phases, Views/Sheets & Typed MEP System Graphs (Completed)
- **Structural Grids (`OST_Grids` `-2_000_220`)**: Straight and arc grid datum elements (`GridSpec`, `GridCurve`) with 64-bit/32-bit partition frames, `CellList` `BoundedLine`/`BoundedArc` curves, tight arc bounding boxes, and unique grid labels, verified in `bimcraft-rvt::Revit::inventory()`.
- **Construction Phases (`OST_Phases` `-2_000_112`)**: Ordered native Revit 2024+ (`wide`) phase entries + phase-order table (`PhaseSpec`) and per-element `ElementPhaseSpec` (`created_phase_id` / optional `demolished_phase_id`) appended in sorted order to element `refs`, round-tripping through `bimcraft-rvt::import` (`model.phases`, `Phase Created`, `Phase Demolished`); Revit `<=2023` preserves them losslessly in `/Global/DatumViewCatalog`.
- **2D Views, Sheets & Viewports (`OST_Views` `-2_000_279`, `OST_Sheets` `-2_003_100`, `OST_Viewports` `-2_000_510`)**: `ViewSpec` (floor/ceiling/area plans, sections, elevations, 3D, drafting), `SheetSpec` (width/height mm, titleblock, unique sheet numbers), and `ViewportPlacementSpec` enforcing Revit's 1-sheet-per-view rule, sheet bounds containment, and unique detail numbers per sheet, stored losslessly in `/Global/DatumViewCatalog` (`RCVD` v1).
- **Typed MEP System Graphs (`OST_DuctSystem` `-2_008_015`, `OST_PipingSystem` `-2_008_043`, `OST_ElectricalCircuit` `-2_008_037`)**: `MepSystemTypeSpec`, `MepSystemSpec`, `MepSystemEdgeSpec`, and `analyze_mep_system_topology()` (connected components, cycle detection including parallel multi-edges, orphan members, and edge flow sum). Emits Revit 2024+ (`wide`) native `RbsHvacSystemType`/`RbsPipingSystemType`, `RbsHvacSystem`/`RbsPipingSystem`, and `RbsDuctCurve`/`RbsPipeCurve`/`FamilyInstance` objects (schema classes `26..=41`) so `bimcraft-rvt::import` populates `duct.system`/`pipe.system` and system override colors, plus lossless `/Global/MepSystemGraph` (`RCMG` v1) across all Revit versions.

### Phase 8 — Native `GElement` 3D Family Geometry, Multi-Material Meshes, 3D Instanced Placement & Nested Families (Completed)
- **Schema Classes `42..=47` (`/Formats/Latest`)**: Emits full clean-room `GElement` (`42`), `GPolyMesh` (`43`), `FacetedTopology` (`44`), `Trf` (`45`), `GInstanceInfo` (`46`), and `GInstance` (`47`) class definitions parsed natively by `bimcraft-rvt::graphics::Layouts::of`.
- **Reusable 3D Family Symbols (`FamilyGeometrySymbolSpec`) & Procedural Solids (`FamilyMeshPartSpec`)**: Clean-room box, ear-clipped extruded simple polygon (convex & concave), and N-gon cylinder generators in meters with outward unit normals, per-part `material_id` binding (`GPolyMesh.m_materialID`), and recursive nested family composition (`NestedInstanceSpec`, acyclic graph with depth `<= 8`).
- **3D Instanced Placement (`PlacedFamilyGeometrySpec` + `Transform3D`)**: Full orthonormal 3×3 + origin placement supporting plan rotation, mirroring (`det < 0`), and arbitrary 3D tilt, emitting exact BFS-ordered `GElement -> GInstance -> GInstanceInfo(m_symbolId, Trf)` trees plus `KIND_SYMBOL` records and exact transformed world bounding boxes matching `bimcraft-rvt::generic::fits` to sub-millimetre precision.
- **Direct-Body Solids (`DirectGeometryElementSpec`)**: Elements whose `GElement` owns `GPolyMesh` solids directly in world coordinates without symbol indirection (e.g., custom in-place generic models).
- **Lossless Cross-Release Catalog (`/Global/FamilyGeometryCatalog`, `RCFG` v1)**: Bounded 16 MiB gzip decompression, bounded allocation caps, strict trailing-byte and non-finite rejection for full round-trip fidelity across Revit 2023–2026.

### Phase 9 — Schedules, Annotation Tags & Dimensions (Completed)
- **Live Schedules (`OST_Schedules` `-2_000_573`)**: `ScheduleSpec`, `ScheduleFieldSpec`, `ScheduleFilterSpec` (`Equals`, `NotEquals`, `Contains`, `GreaterThan`, `LessThan`, `GreaterOrEqual`, `LessOrEqual`), `ScheduleSortSpec`, and `RvtWriter::evaluate_schedule(id)` supporting built-in element attributes (`ElementId`, `Category`, `Level`, `FamilyAndType`, `PhaseCreated`, `PhaseDemolished`, `RoomNumber`, `RoomName`, `Length_m`, `Width_m`, `Height_m`, `Area_m2`, `Volume_m3`, `Count`) and custom `ParameterEntry` fields, phase filtering, numeric-aware sorting, `itemize_every_instance = false` grouping with `Sum`/`Min`/`Max`/`Count` aggregation, grand totals, RFC-4180 CSV (`to_csv()`, with formula-injection neutralization), and Markdown table (`to_markdown()`, pipe + CR/LF escaped) export.
- **Annotation Tags (`OST_WallTags`, `OST_DoorTags`, `OST_WindowTags`, `OST_RoomTags`, `OST_FurnitureTags`, `OST_GenericModelTags`, `OST_DuctTags`, `OST_PipeTags`)**: `AnnotationTagSpec` with strict tag-to-host category compatibility (`tag_category_compatible_with_host`), view/host reference validation, orientation (`Horizontal`/`Vertical`/`Model`), attached vs. free-end leaders with optional elbow, and tight head+leader bounding boxes.
- **Dimensions (`OST_Dimensions` `-2_000_260`)**: `DimensionSpec` supporting `Aligned`, `Linear`, `Angular`, `Radial`, `Diameter`, `ArcLength`, and `SpotElevation` kinds, multi-segment dimension chains (`references.len() - 1` segments), `compute_chain_distances_m()`, `EQ` constraints, lock flags, and `prefix`/`suffix`/`above`/`below`/`value_override` overrides.
- **Lossless Cross-Release Catalog (`/Global/AnnotationScheduleCatalog`, `RCAS` v1)**: Bounded 16 MiB gzip decompression, bounded allocation caps, and strict semantic validation on both encode and decode across Revit 2023–2026.

### Phase 10 — Structural Rebar, Site Toposurface, Design Options & Linked Models / Shared Coordinates (Completed)
- **Structural Rebar (`OST_Rebar` `-2_009_000`)**: `RebarBarTypeSpec`, `RebarLayoutRule` (`Single`, `FixedNumber`, `MaximumSpacing`, `NumberWithSpacing`), `RebarHookSpec`, and `RebarSpec` with structural host category validation (`StructuralColumn`, `Beam`, `StructuralFoundation`, `Wall`, `Floor`, `GenericModel`), developed bar length, 7,850 kg/m³ steel mass calculation, and exact multi-bar array bounding boxes.
- **Site Toposurface (`OST_Topography` `-2_001_340`) & Building Pads (`OST_BuildingPad` `-2_001_263`)**: `ToposurfaceSpec` with pure-Rust deterministic 2D Bowyer-Watson Delaunay triangulation, barycentric elevation sampling, 3D sloped vs. projected plan surface area, `BuildingPadSpec` (simple non-self-intersecting polygon), and `compute_pad_cut_fill_m3()` earthwork volume estimation.
- **Design Options (`OST_DesignOptionSets` `-2_006_112`, `OST_DesignOptions` `-2_006_114`)**: `DesignOptionSetSpec`, `DesignOptionSpec` (strict exactly-1-primary-per-set invariant), `ElementDesignOptionSpec`, and `RvtWriter::elements_visible_for_design_options()` visibility resolver.
- **Project Coordinates (`OST_ProjectBasePoint` `-2_001_271`, `OST_SharedBasePoint` `-2_001_272`) & Linked Revit Models (`OST_RvtLinks` `-2_001_352`)**: `ProjectCoordinatesSpec` with exact orthogonal `internal_to_shared_m()` / `shared_to_internal_m()` True North transformations and optional EPSG CRS code; `RvtLinkSpec` with path-traversal rejection, `LinkPositioning`, orthonormal `Transform3D`, and exact transformed world bounding boxes.
- **Lossless Cross-Release Catalog (`/Global/SiteRebarLinkCatalog`, `RCSR` v1)**: Bounded 16 MiB gzip decompression, bounded allocation caps, and strict semantic validation on both encode and decode across Revit 2023–2026.

### Phase 11 — View Templates, Graphic Filters/Overrides, 2D Detailing, Keynotes & Revisions (Completed)
- **View Templates & Graphic Filters/Overrides**: `ViewTemplateSpec` (scale, `DetailLevel`, `VisualStyle`, per-category `GraphicOverrideSpec`, ordered `filter_ids`, 1-template-per-view enforcement) and `ViewFilterSpec` (AND/OR multi-rule predicates across element attributes and `ParameterEntry` values) with live `RvtWriter::resolve_element_graphics_in_view()`.
- **2D Detailing (`OST_FilledRegion` `-2_000_190`, `OST_MaskingRegion` `-2_000_194`, `OST_Lines` `-2_000_051`; `OST_DetailComponents` `-2_002_000` implemented in Phase 13)**: `FilledRegionSpec` (simple outer loop + strictly contained, pairwise-disjoint void loops, `net_area_m2()`, pattern kind/color/opacity) and `DetailLineSpec` (`DetailLineStyle`, optional pen weight `1..=16` and RGB color, `length_m()`).
- **Keynotes (`OST_KeynoteTags` `-2_005_029`)**: Hierarchical acyclic `KeynoteEntrySpec` table (CSI MasterFormat / Uniformat) and `KeynoteTagSpec` (`ByKeynote` / `BySheet` numbering, optional host element & leader).
- **Revisions (`OST_Revisions` `-2_006_070`), Revision Clouds (`OST_RevisionClouds` `-2_006_060`) & Revision Cloud Tags (`OST_RevisionCloudTags` `-2_006_080`)**: `RevisionSpec` (unique positive `sequence_number`), `RevisionCloudSpec` (placed on a `ViewSpec` or directly on a `SheetSpec`), and live `RvtWriter::sheet_revision_schedule(sheet_id)` aggregating sheet + placed-viewport clouds into escaped Markdown and formula-safe RFC-4180 CSV.
- **Lossless Cross-Release Catalog (`/Global/DetailRevisionCatalog`, `RCDR` v1)**: Bounded 16 MiB gzip decompression, bounded allocation caps, and strict semantic validation on both encode and decode across Revit 2023–2026.

### Phase 12 — Parametric Family Formulas/Constraints, MEP Hydraulics & Panel Schedules, Structural Analytical Model/Loads & Native Sheet Titleblocks (Completed)
- **Parametric Family Formulas & Constraints**: `FamilyFormulaSpec` (bounded recursive-descent Revit expression parser supporting `+ - * / ^`, comparisons, lazy `if(cond, then, else)`, `and`/`or`/`not`, `min`/`max`/`abs`/`sqrt`/`round`/`roundup`/`rounddown`, degree-based `sin`/`cos`/`tan`, `pi()`, and Kahn topological DAG cycle detection) and `FamilyConstraintSpec` (`DimensionLock`, `AlignmentLock`, `EqualityChain`, `MinMaxBound`) with live `RvtWriter::evaluate_family_formulas()`.
- **Multi-Discipline MEP Hydraulics & Electrical Panel Schedules**: `MepFittingHydraulicSpec` (ASHRAE/Darcy-Weisbach loss coefficient $K$, equivalent length, flow, velocity, pressure drop, insulation/lining) with live `RvtWriter::analyze_mep_hydraulics()` (10.0 m/s HVAC / 2.4 m/s Piping ASHRAE velocity checks), plus `ElectricalCircuitLoadSpec` (1-phase/3-phase voltage, power factor, demand factor, breaker rating, AWG) with live `RvtWriter::analyze_electrical_panel()` (NEC 80% continuous-load overload detection, escaped Markdown & formula-safe RFC-4180 CSV).
- **Structural Analytical Model & Loads (`OST_AnalyticalNodes` `-2_009_601`, `OST_AnalyticalMember` `-2_009_600`, `OST_LoadCases` `-2_009_603`, `OST_Loads` `-2_009_604`; `OST_BoundaryConditions` `-2_009_602` reserved in `CategoryId` and deferred — supports live on `AnalyticalNodeSpec::support`)**: `AnalyticalNodeSpec` (pinned/fixed/roller/spring supports with spring stiffness validation), `AnalyticalMemberSpec` (non-degenerate 3D span, section properties, end releases, optional structural physical element binding), `LoadCaseSpec`, and `StructuralLoadSpec` (`PointLoad` / `LineLoad`) with live `RvtWriter::analyze_structural_loads()` integrating line loads over 3D member lengths into unfactored & factored force and applied moment resultants.
- **Native Sheet Titleblocks (`OST_TitleBlocks` `-2_000_280`) & Drawing List**: `TitleBlockSpec` (1-to-1 per sheet, sheet-dimension match within 1.0 mm, standard ANSI/ARCH/ISO paper sizes, drawn/checked/designed/approved/issue metadata, custom parameters) with live `RvtWriter::drawing_list()` joining sheets, titleblocks, and latest revisions into escaped Markdown & formula-safe RFC-4180 CSV.
- **Lossless Cross-Release Catalog (`/Global/EngineeringFamilyCatalog`, `RCEF` v1)**: Bounded 16 MiB gzip decompression, bounded allocation caps, native `ElemTable` & `/Partitions/21+` emission, and strict semantic validation on both encode and decode across Revit 2023–2026 (`.rvt` and `.rfa`).

### Phase 13 — Building Energy/Thermal Model (gbXML), Area Plans & IBC Egress, Model Groups & Assemblies, Detail Components & Steel Connections (Completed)
- **Building Energy & Thermal Analytical Model (`OST_MEPSpaces` `-2_003_600`, `OST_HVAC_Zones` `-2_008_107`)**: `EnergySpaceSpec` (envelope `ThermalEnvelopeSurfaceSpec` with U-value & SHGC, infiltration ACH, ventilation, LPD/equipment loads, setpoints) and `HvacZoneSpec` (exclusive space assignment, service kind, cooling/heating capacity) with live `RvtWriter::analyze_energy_performance()` (UA envelope/infiltration/ventilation/internal loads, LPD compliance, zone undersizing flags) and XML-escaped `RvtWriter::export_gbxml()` (gbXML 6.01).
- **Area Plans, Color Fill Schemes & IBC Life-Safety Egress (`OST_Areas` `-2_003_200`, `OST_AreaSchemes` `-2_003_201`)**: `AreaSchemeSpec`, `AreaSpec` (simple non-self-intersecting 2D polygon, IBC Table 1004.5 `OccupancyGroup`), and `ColorFillSchemeSpec` (`Room`/`Area`/`MepSpace`) with live `RvtWriter::analyze_life_safety_egress()` (occupant loads, IBC Table 1006.3.2 minimum exits, IBC §1005.3.2 egress width with 915 mm floor, BOMA Gross-to-Net efficiency ratio, Markdown & formula-safe CSV).
- **Reusable Model Groups & Fabrication Assemblies (`OST_IOSModelGroups` `-2_000_095`, `OST_Assemblies` `-2_000_267`)**: `ModelGroupTypeSpec` (acyclic model element members), `ModelGroupInstanceSpec` (orthonormal `Transform3D` + level binding), and `AssemblySpec` (unique `assembly_code`, mass roll-up, optional `SheetSpec` binding).
- **2D Detail Components (`OST_DetailComponents` `-2_002_000`) & Structural Steel Connections (`OST_StructConnections` `-2_009_030`)**: `DetailComponentSpec` (placed 2D family instance on a `ViewSpec`) and `StructuralConnectionSpec` (shear tab, moment end plate, base plate, gusset, splice; A325/A490/ISO 8.8/10.9 bolts) with live `RvtWriter::analyze_steel_connections()` computing AISC 360 LRFD ($\phi = 0.75$) bolt-group shear/tension combined D/C utilization.
- **Lossless Cross-Release Catalog (`/Global/BuildingPerformanceCatalog`, `RCBP` v1)**: Bounded 16 MiB gzip decompression, bounded allocation caps, native `ElemTable` & `/Partitions/21+` emission, and strict semantic validation on both encode and decode across Revit 2023–2026.

### Phase 14 — OpenBIM Interchange (IFC4 STEP & COBie 2.4), 2D Vector Sheet/Plan Plotting (SVG + DXF R12) & 4D CPM / 5D QTO Cost Takeoff (Completed)
- **Clean-Room IFC4 STEP (`ISO-10303-21`) Exporter (`RvtWriter::export_ifc4()`)**: Deterministic 22-char buildingSMART base64 GlobalIds (`deterministic_ifc_guid`), STEP Part 21 string escaping (`''`, `\\`, `\X2\XXXX\X0\`), `IFCPROJECT` -> `IFCSITE` (True North from `ProjectCoordinatesSpec`) -> `IFCBUILDING` -> `IFCBUILDINGSTOREY` (with `IFCSPACE` aggregated via `IFCRELAGGREGATES` per IFC4 WR31), multi-discipline element mapping (`IFCWALL`, `IFCSLAB`, `IFCCOVERING`, `IFCROOF`, `IFCDOOR`, `IFCWINDOW`, `IFCCOLUMN`, `IFCBEAM`, `IFCFOOTING`, `IFCSTAIR`, `IFCRAILING`, `IFCSPACE`, `IFCZONE`, `IFCDUCTSEGMENT`, `IFCPIPESEGMENT`, `IFCCABLECARRIERSEGMENT`, `IFCREINFORCINGBAR`, `IFCELEMENTASSEMBLY`, `IFCMECHANICALFASTENER`) with `IFCEXTRUDEDAREASOLID` geometry, `IFCRELCONTAINEDINSPATIALSTRUCTURE`, and `IFCPROPERTYSET` (`Pset_RevCraftParameters`) round-tripping through `bimcraft_core::import::ifc`.
- **COBie 2.4 Facility Handover Bundle (`RvtWriter::export_cobie_2_4()`)**: 10 formula-injection-safe RFC-4180 CSV sheets (`Facility`, `Floor`, `Space`, `Zone`, `Type`, `Component`, `System`, `Assembly`, `Attribute`, `Coordinate`).
- **2D Vector Sheet & Plan Plotting**: Exact physical-mm **SVG 1.1 Sheet Plot** (`export_sheet_svg(sheet_id)` with titleblock, viewports, grids, elements, filled regions, detail lines, detail components, revision clouds, XML-escaped) and **AutoCAD DXF R12 (`AC1009`) 2D Plan Export** (`export_plan_dxf(view_id)` in metric units `$MEASUREMENT = 1` with `LTYPE CONTINUOUS` table and AIA CAD layers, `LINE`, `POLYLINE`/`VERTEX`/`SEQEND`, `CIRCLE`, `TEXT`).
- **4D CPM Construction Sequencing & 5D QTO Cost Takeoff**: `ScheduleTask4DSpec` (acyclic Kahn-verified Finish-to-Start DAG, forward/backward CPM critical path & total float) and `CostRateSpec` (CSI/Uniformat codes, `Each`/`LinearMeter`/`SquareMeter`/`CubicMeter`/`Kilogram`, ISO-4217 multi-currency totals, waste factor) with live `RvtWriter::evaluate_4d_5d_qto()` (escaped Markdown & formula-safe CSV) and lossless `/Global/InterchangeQtoCatalog` (`RCIQ` v1, bounded 16 MiB gzip) across Revit 2023–2026.
