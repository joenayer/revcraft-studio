---
name: revit-model-audit
description: Read-only quality audit of the open Revit model using the Autodesk MCP. Load this before calling any Autodesk tool, even for a short yes/no question such as "are there any unplaced rooms?", "any duplicate marks?" or "is anything wrong with this model?". Use when asked to check, audit, QA or review a Revit model, find missing parameters, unnamed or unplaced elements, duplicate marks, or summarize model contents, audit loaded families or check linked models. Changes nothing.
---

# Revit model audit (read-only)

Use only read tools: `revit_get_session_info`, `revit_list_levels`, `revit_list_views`, `revit_list_elements`, `revit_get_elements`, `revit_get_schedule_data`, `revit_audit_families`, `revit_list_families`, `revit_list_links`, `revit_model_health`, `revit_model_statistics`, `revit_list_warnings`, `revit_parameter_fill_check`. Do not change the model. Run `autodesk-session-check` first.

## Steps
1. **Scope.** Ask only if unclear: whole model or specific categories (default: Walls, Doors, Windows, Rooms, Floors, Generic Models) and which parameters matter (default: Mark, Comments, Fire Rating, Level).
2. **Overview.** Start with `revit_model_health` (warnings, rooms not placed or not enclosed, in-place families, imported CAD, links not loaded, views not on sheets) and `revit_model_statistics` (counts); report their findings and use them to decide where to look closer. Then levels (count, names, elevations; flag duplicate elevations or default names like "Level 1" if the project uses a naming scheme), views and sheets (unplaced views, meaning no `placedOn` in `revit_list_views`, following `nextOffset` until it is null; sheets without a number or title).
3. **Per category.** `revit_list_elements` with `category`, following `nextOffset` until it is null. Count instances per type. Flag:
   - Elements with no level, or on an unexpected level
   - Types with zero instances (when `typesOnly` is compared to placed counts)
   - Default or placeholder type names ("Generic", "Default", "Type 1")
   - Unplaced rooms (category Rooms): `revit_model_health` already returns them (`roomsNotPlaced` with ids), so a question such as "are there any unplaced rooms?" needs that one call; confirm a sample with `revit_get_elements` (Area is 0 or "Not Placed") before reporting
4. **Parameters.** For the elements in scope, `revit_get_elements` in batches of ~100 ids, naming only the `parameterNames` you check. Use `revit_parameter_fill_check` first to count empty and missing parameters per category (it returns the ids); read elements only for what it cannot tell you. Flag empty required parameters and duplicate Mark values. Keep the list of ids per finding.
5. **Warnings.** If `revit_model_health` shows warnings, summarise the most common with `revit_list_warnings` (the `byDescription` list) and give example element ids.
6. **Schedules.** If the user names a schedule, read it with `revit_get_schedule_data` and flag blank cells, zero or negative quantities, and rows that disagree with the element counts.
7. **Families.** `revit_audit_families` for types and families without instances, in-place families and likely copies. Call them "without instances", not "unused": only entries with `revitSaysUnused` (Revit 2024+) have Revit's verdict, and categories in `usageNotCounted` were not judged.
8. **Links.** `revit_list_links`: flag links that are not loaded, unpinned instances, mirrored or unexpectedly rotated instances, and absolute paths where the team uses relative ones. Reloading changes the session and cannot be undone: leave it to `autodesk-safe-edit`.

## Report
- **End every audit with the answer**, in the same reply as the checks: yes or no, the count, and example ids. Never end a turn on a progress remark such as "I'm checking…".
- A short table: check, count, severity (error / warning / info).
- For each finding: up to 10 example ids, then "+N more". Offer `revit_set_selection` to select a finding's ids in Revit so the user can see them.
- State what was not checked (paged limits, categories skipped).
- End with suggested fixes. Do not apply them. If the user wants fixes, switch to `autodesk-safe-edit`.
