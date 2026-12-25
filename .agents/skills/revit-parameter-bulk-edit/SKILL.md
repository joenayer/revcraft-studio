---
name: revit-parameter-bulk-edit
description: Find Revit elements by category, level, type or current value and set a parameter on all of them through the Autodesk MCP. Load this before calling any Autodesk tool whenever asked to set, change, fill, renumber or clear a parameter on elements, even when the request is short or the new value or the elements are not yet named, such as "change the mark on these doors". Use for filling Mark, Comments, Fire Rating or any other parameter across many elements, or for selected elements.
---

# Revit parameter bulk edit

Follow `autodesk-safe-edit`. Run `autodesk-session-check` first.

1. **Pick the elements.**
   - "The selected ones": `revit_get_selection`.
   - Otherwise `revit_list_elements` with `category`/`className`, `nameContains`, `viewId`; follow `nextOffset` until it is null. Filter by level or type from the returned fields.
2. **Check the parameter exists and is writable.** `revit_get_elements` on 2-3 sample ids. Use the exact name from the Properties palette (or a BuiltInParameter name such as `ALL_MODEL_MARK`). Note the storage type: text, number, yes/no, element id. If the parameter lives on the type, set `includeTypeParameters` and warn that editing it changes every instance of that type, and pass the type id (the element's type id) as `elementId` in `revit_set_parameters`. Setting it on an instance id fails.
3. **Decide the value rule.** One value for all, or a per-element value (for example a sequence `D-101, D-102`, or a value from another parameter). Show the rule.
4. **Preview.** Total count plus a table of up to 10 rows: id, name, current value, new value. Flag read-only parameters, elements already holding the new value (skip them), and duplicates when the parameter must be unique (Mark).
5. **Ask, then apply.** End your reply with the preview and a question, even for a few elements and a value the user named, unless they also said to go ahead without asking. After the yes, apply in one `revit_set_parameters` call. It is all-or-nothing and a single undo step, so one bad element fails the whole batch. If it fails, remove the offender and retry once, then report.
   - `mode: "display"` (default) reads like typing in the Properties palette, in project units: `"3000 mm"`. Use `"internal"` only for raw feet/radians.
   - For element-id parameters pass the id.
6. **Verify** by re-reading a sample (and the full count if under 50) with `revit_get_elements`. Report applied, skipped, failed.
7. Remind the user: Ctrl+Z reverses the whole batch.

Over about 500 elements, split into chunks of 200 only if one call times out, and say that undo then takes several steps.
