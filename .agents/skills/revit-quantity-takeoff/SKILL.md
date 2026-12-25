---
name: revit-quantity-takeoff
description: Count and measure Revit elements by category, type and level through the Autodesk MCP and summarize quantities. Load this before calling any Autodesk tool, even for a single count question such as "how many windows are on level 2?" or "how many doors are there?". Use for quantity take-offs, door and window counts, wall lengths and areas, room areas, material quantities, or comparing quantities between levels. Read-only.
---

# Revit quantity take-off

Read-only. Run `autodesk-session-check` first; note the project units.

1. **Scope.** Categories, levels, and the measure: count, length, area or volume. Ask only what is missing. **Default for a bare count** ("how many windows are on level 2?"): placed instances in the active document, grouped by level, as `revit_quantity_takeoff` returns them (it already leaves out demolished, nested and non-primary design-option elements). Linked models are not counted, so state that and, if the question is about the building, give the linked-model number separately when `revit_list_links` shows links. Do not choose between counts silently.
2. **Take off.** `revit_quantity_takeoff` with the categories, `groupBy` (`type`, `level`, `material`) and `units`. It reads built-in quantities, so it works in any Revit language.
3. **Other measures** (width, height, a custom parameter): `revit_list_elements`, then `revit_get_elements` in batches of ~100 ids, with `parameterNames` set to the measures you need. If a measure is missing, say so rather than estimating from the bounding box.
4. **Report.** A table: type, level or material, count, quantity, unit, with totals per category. Put the answer first (one number for the level asked about), then the table. Show the family and type behind the number and call out families that are not physical objects (for example names with "Opening Cut", "Schematic" or "Void"): give the count with and without them and say which you led with. Repeat the tool's `excluded` counts, point out groups where `elementsWithArea` (or length, volume) is below the count, and say that a null measure means no data, not zero. Wall Area is net of openings and counts one face. With `groupBy` material, do not add up the counts.
5. **Cross-check** against a schedule if one exists (`revit_get_schedule_data`) and explain any difference. If the user wants the take-off to stay in the model, offer `revit_create_schedule` (a change: use `autodesk-safe-edit`).

Linked-model elements are not in the active document's list; say so if the user expects them. For anything this does not measure, use `revit_execute_csharp` without a `transactionName` (read-only) and include the code in your answer.
