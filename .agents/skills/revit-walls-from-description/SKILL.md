---
name: revit-walls-from-description
description: Create Revit walls from a text description or coordinates through the Autodesk MCP, for example a rectangle room, an L-shaped plan or a list of wall segments. Use when asked to draw, lay out or create walls in Revit.
---

# Walls from a description

Follow `autodesk-safe-edit`. Run `autodesk-session-check` first.

1. **Turn the description into segments.** Each wall is `start [x, y]` to `end [x, y]` in one unit (`mm`, `cm`, `m`, `ft` or `in`). Work out corners explicitly, for example a 6 m x 4 m room from 0,0 is (0,0)-(6000,0), (6000,0)-(6000,4000), (6000,4000)-(0,4000), (0,4000)-(0,0). Close loops by sharing exact end points. Show the list.
2. **Pick the level.** `revit_list_levels`; use the named level, or ask. Pass `levelId`.
3. **Pick the wall type.** `revit_list_elements` with `category: "OST_Walls"` and `typesOnly: true`. Use the named type's `wallTypeId`, or omit it to use the document's default and tell the user which that is.
4. **Height and structure.** Pass `height` in the same units. `structural` only if asked.
5. **Preview** the segment table, level, type, height. Confirm before creating, unless the user already gave all of it and said to go ahead.
6. **Create** with `revit_create_walls`, one call for all segments (one undo step). It returns the new element ids.
7. **Verify.** `revit_get_elements` on the ids; check locations and level. Offer `revit_set_selection` so the user sees them selected.

Straight walls only. Curved walls, openings and joins to existing walls need a script (`revit_execute_csharp` with a `transactionName`); offer it, show the code first, and get a yes. Revit coordinates are the project's, not a view's local origin.
