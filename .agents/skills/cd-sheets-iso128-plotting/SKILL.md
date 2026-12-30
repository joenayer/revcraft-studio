---
name: cd-sheets-iso128-plotting
description: ISO 128 2D Construction Document sheet detailing, true orthographic cut-plane & hidden-line removal (HLR) projection, interactive on-sheet viewport drag/crop layout, and pure-Rust multi-sheet Vector PDF 1.7 & strict AutoCAD DXF R12 (AC1009) batch plotting invariants for RevCraft Studio.
---

# ISO 128 2D CD Sheets, Cut/Section HLR Projection & Multi-Sheet Vector Plotting

Use this skill whenever implementing, modifying, or reviewing 2D Construction Document (CD) sheets, viewports, cut/section/elevation HLR projections, parametric dimension chains, callout/section/keynote/revision-cloud annotations, on-sheet interactive viewport drag/crop handles, or multi-sheet Vector PDF 1.7 / AutoCAD DXF R12 plotting in `proprietary/revcraft-studio-ui/`.

## 1. ISO 128 Architectural Lineweight & Poché Hierarchy
- **Cut Elements (`0.50 mm` / `1.42 pt`)**: Model elements whose 3D bounding box intersects the viewport's cut plane (`min_d <= cut_plane_m <= max_d`). Render with heavy `0.50 mm` stroke (`#0f172a`) and architectural poché fill (`#cbd5e1`) when `poche_cut_fill` is enabled.
- **Projected Visible Elements (`0.25 mm` / `0.71 pt`)**: Elements strictly beyond the cut plane within `[cut_plane_m - view_depth_m, cut_plane_m)` (for plans looking down) or `[cut_plane_m, cut_plane_m + view_depth_m]` (for sections/elevations/RCP looking forward/up) that are not occluded by a closer solid element. Render with medium `0.25 mm` stroke (`#334155`, or `#0369a1` for MEP).
- **Hidden / Occluded Elements (`0.18 mm` / `0.51 pt`, dashed `3,2`)**: Elements behind a closer solid occluder whose 2D projected `(u, v)` bounds overlap the occluder's `(u, v)` bounds (`depth_dist_far > depth_dist_near + 1e-4`). Render with `stroke-dasharray="3,2"` when `show_hidden_lines: true`, otherwise omit.
- **Dimension, Extension & Hatch Lines (`0.13–0.18 mm`)**: Fine `0.15 mm` witness/dimension lines with `45°` architectural tick marks (`±1.5 mm`), live re-projected from active `w.elements` during SVG/PDF/DXF rendering.
- **Painter's Order & Clipping**: Sort projected elements back-to-front (largest depth distance first, `Cut` elements last on top) and always clip viewport geometry and dimension chains to the viewport inner frame (`<clipPath id="clip-vp-{id}">` in SVG; `q x y w h re W n ... Q` in PDF 1.7).

## 2. Coordinate, Margin & Snap Invariants
- **Sheet Physical Space**: All sheet coordinates (`box_mm`, `anchor_mm`, `end_mm`) are physical millimeters (`mm`) inside `[200, 2000] mm` paper sizes (`ISO A1 841×594`, `ISO A3 420×297`, `ARCH D 914.4×609.6`, `ARCH E 1219.2×914.4`, `ANSI D 863.6×558.8`).
- **Drawable Area**: `x ∈ [SHEET_MARGIN_MM, width_mm - SHEET_MARGIN_MM - TITLEBLOCK_WIDTH_MM]`, `y ∈ [SHEET_MARGIN_MM, height_mm - SHEET_MARGIN_MM]`. Snap viewport origins relative to `SHEET_MARGIN_MM` (`snap_origin_mm`), never `0.0`.
- **ViewSpec Crop Sync**: Any viewport crop update (`set_crop`) and its Undo/Redo (`StudioCommand::SheetViewportUpdated`) MUST symmetrically sync `ViewSpec.crop_box_m` in `RvtWriter`. Reject partial `crop_min_m`/`crop_max_m` when `crop_active == false` with `400 Bad Request`.
- **Non-Negative Zero Normalization**: Normalize `-0.0` to `0.0` before persisting or emitting SVG/PDF/DXF coordinates.

## 3. Multi-Sheet Vector PDF 1.7 Plotting (`%PDF-1.7`)
- **Pure-Rust Zero-Unsafe**: Synthesize PDF 1.7 directly in safe Rust (`#![forbid(unsafe_code)]`) with valid cross-reference (`xref`) byte offsets, `/Root` `/Catalog`, `/Pages` tree (1 `/Page` per plotted sheet), `/Type1` `/BaseFont /Helvetica`, and exact `/MediaBox [0 0 width_pt height_pt]` where `pt = mm * 72.0 / 25.4`.
- **Coordinate Inversion**: PDF origin is bottom-left (`y_pdf = (height_mm - y_svg_mm) * 72.0 / 25.4`), whereas SVG origin is top-left. Convert every rectangle, line, tick, and text baseline accurately.
- **PDF String Safety**: Escape `\`, `(`, and `)` in PDF literal strings, strip control characters, and map non-ASCII characters to safe ASCII fallback for `/Helvetica` WinAnsiEncoding.
- **DoS Caps**: Cap batch plot requests at `MAX_PLOT_SHEETS = 32` sheets and `MAX_PLOT_BYTES = 16 MiB`; run pure-CPU plot synthesis without holding `StudioState` locks (`drop` read locks before serializing).

## 4. Multi-Sheet AutoCAD DXF R12 (`AC1009`) Plotting
- **Strict R12 Header**: Emit `$ACADVER = AC1009` and `$MEASUREMENT = 1` (metric); NEVER emit `$INSUNITS` (R2000+).
- **Tables**: Define `LTYPE` entries for `CONTINUOUS` and `DASHED`, and AIA `LAYER` entries (`G-ANNO-TTLB`, `A-WALL-CUT`, `A-WALL-PROJ`, `A-HIDN`, `A-DIMS`, `A-ANNO-SYMB`, `A-REVN`).
- **Multi-Sheet Tiling**: Offset each sheet horizontally in paper-space mm by `sheet_index * (max_sheet_width_mm + 100.0)` so multi-sheet exports never overlap in CAD viewers. Invert Y (`y_dxf = height_mm - y_svg_mm`) so sheet plans read right-side up.
- **Text Sanitization**: Strip all ASCII control characters (`\r`, `\n`, `\0`, etc.) from DXF `TEXT` entities.

## 5. Interactive On-Sheet Viewport Drag & Crop UI
- **Strict CSP (`script-src 'self'`)**: Zero inline `<script>` or `onclick=` handlers; build interactive SVG overlay elements in `studio_app.js` using `document.createElementNS("http://www.w3.org/2000/svg", ...)`.
- **1:1 Sheet Coordinate Mapping**: Map pointer coordinates via `overlay.getBoundingClientRect()` into `[0, width_mm] × [0, height_mm]`, clamp inside drawable area, snap to `snap_grid_mm`, and commit via existing REST endpoints (`POST /api/studio/sheets/{id}/viewports`) with full Undo/Redo and keyboard-accessible numeric inputs preserved alongside drag/resize/crop handles.

## 6. Multi-Category Element Tags, CSI MasterFormat Keynote Legend & Cross-Sheet Reference Sync (Phase 122)
- **Auto-Tag-All-Not-Tagged (`POST /api/studio/sheets/{id}/tags/auto`, MCP `#367`)**: Iterate plottable model elements in the target viewport's HLR projection (skipping datums/non-model items and already-tagged elements for strict idempotency — zero Undo push when `tagged_count == 0`). Map categories to Revit/ISO 128 tag symbols (`Door` → `circle`, `Window` → `hexagon`, `Wall` → `pill`, `Column` → `diamond`, `Room`/other → `box`), resolve live element positions during SVG/PDF/DXF rendering, and clamp leader/tag coordinates inside the sheet drawable area.
- **CSI MasterFormat Keynote Legend (`POST /api/studio/sheets/{id}/keynotes/legend`, MCP `#368`)**: Collect `keynote` annotations across `sheet` or `project` scope, normalize & deduplicate CSI MasterFormat numbers (e.g., `03 30 00`, `08 11 13`), sort ascending, and render a bordered two-column schedule (`KEYNOTE | DESCRIPTION`) in SVG (`<g class="keynote-legend">`), PDF 1.7 (grayscale/monochrome-safe), and DXF R12 (`A-ANNO-SYMB`).
- **Cross-Sheet Callout/Section Reference Sync (`POST /api/studio/sheets/{id}/references/sync`, MCP `#369`)**: Resolve `target_sheet_id` / `target_viewport_id` (or fallback `ref_sheet`/`ref_detail` matching) against live sheets/viewports, updating `ref_sheet` and `ref_detail` atomically when target sheets are renumbered or details change, reporting `broken_count` for orphaned references without mutating unrelated annotations.
