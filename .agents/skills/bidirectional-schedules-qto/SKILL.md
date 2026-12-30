---
name: bidirectional-schedules-qto
description: Bi-Directional BIM Schedules, Calculated Formula Columns, Multi-Key Grouping/Subtotals, Atomic Grouped/Itemized Cell Editing with Undo/Redo, and Multi-Layer Material Takeoffs (Phase 124, Tools 373-375).
---

# Bi-Directional BIM Schedules & Multi-Layer Material Takeoffs (Phase 124)

## Endpoints & MCP Tools (373-375)
1. **`POST /api/studio/schedules/bidirectional/evaluate`** (`Viewer+`, MCP `revcraft_schedule_evaluate`):
   - Evaluates live schedules inside `tokio::task::spawn_blocking` after snapshotting `writer` + `catalog`.
   - Excludes non-physical categories (`Room`, `RoomTag`, `Level`, `Grid`, `Sheet`, `Viewport`, `Dimension`) and reports `quality_audit.excluded_non_physical_count`, `blank_cells`, `duplicate_marks`, and `zero_or_negative_quantities`.
   - Supports chained **Calculated Formula Columns** (`MAX_CALC_COLUMNS = 16`, `MAX_EXPR_LEN = 256`, `MAX_EXPR_DEPTH = 32`) via a safe recursive-descent parser (`+`, `-`, `*`, `/`, comparisons, `min`, `max`, `abs`, `round`, `if`) with DAG topological sort (`400` on cycles/duplicates/unknown identifiers) and fail-closed `422` on divide-by-zero or non-finite output.
   - Supports multi-key `group_by` (`<= 4`), `sort_by` (`<= 4`), `filters` (`<= 16`), `itemize_every_instance: true|false` (collapsed rows carry `element_ids` + `<varies>` merge), per-group subtotals, grand totals (`sum`, `avg`, `min`, `max`, `count`), and RFC-4180 CSV export with formula-injection neutralization (`=`, `+`, `-`, `@`, `\t`, `\r` prefixed with `'`).
2. **`POST /api/studio/schedules/bidirectional/edit`** (`Editor+`, MCP `revcraft_schedule_cell_edit`, blocked in `--read-only`):
   - Applies atomic bi-directional cell edits (`1..=256` edits, `1..=512` `element_ids` per edit) to `mark`, `level`, `comments`, `fire_rating`, `material`, `unit_cost`, and `name`.
   - Acquires canonical `writer -> history -> catalog` write locks, checks every target element exists (`404`), enforces `ensure_workset_not_locked_by_other` for every touched element's discipline workset strictly **inside** held write locks (zero-TOCTOU, atomic all-or-nothing `409`), pushes `StudioCommand::ScheduleMetadataBatchUpdated` only when `did_change == true`, and emits `schedule_cells_edited`.
3. **`POST /api/studio/schedules/material-takeoff`** (`Viewer+` read-only, `Editor+` when `place_on_sheet_id` is set, MCP `revcraft_material_takeoff`):
   - Decomposes physical BIM elements into multi-layer material assemblies with real densities (`kg/m³`), ICE v3.0 cradle-to-gate embodied carbon factors (`kgCO₂e/kg`), net one-face wall areas (deducting hosted openings), and configurable per-material unit rates (`material_rate_overrides_usd_per_m3`).
   - Enforces `revit-quantity-takeoff` rule #4: when `group_by == "material"`, `grand_totals.element_count` MUST be `null` (never double-count elements shared across multiple material layers).
   - Optional `place_on_sheet_id` attaches a `StudioSheetAnnotationRecord` onto the target CD Sheet inside canonical write locks with workset-lease checks and 1-step Undo/Redo (`StudioCommand::SheetAnnotationCreated`).

## Strict-CSP Studio UI Invariants
- `#p124-schedule-card` in `#tab-schedules` uses `apiJson(...)`, resolves `document.getElementById('p124-status') || p124Status` across `refreshAll()` re-renders, renders errors via visible `.p124-err` (`role="alert"`, `aria-live="assertive"`), and forbids `innerHTML` / inline `onclick=` / inline `style=`.
