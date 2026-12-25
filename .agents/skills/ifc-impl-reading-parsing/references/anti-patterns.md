# Anti-Patterns: Reading and Parsing

Each anti-pattern names the mistake, the symptom it produces, the root
cause, and the correct approach. Verified against ISO 10303-21 and the
IFC 4.3.2 specification. Applies to IFC2x3, IFC4, IFC4.3.

## 1. Resolving references in a single pass

The mistake: read the `DATA` section line by line and dereference each
`#id` the moment it is seen.

Symptom: a `KeyError`, a null reference, or an "id not found" failure on
the first instance that references an id defined further down the file.

Root cause: ISO 10303-21 permits forward references. The referenced `#id`
line may appear anywhere later in the file. At the moment a single-pass
reader sees the reference, the target is not yet indexed.

Correct approach: ALWAYS run two passes. Pass 1 indexes every instance with
its raw tokens and resolves nothing. Pass 2 resolves `#id` tokens against
the completed index. After pass 1, every id, forward or backward, is in the
index.

## 2. Expecting INVERSE attributes to be in the file

The mistake: search the `DATA` section for a wall's `IsDefinedBy`,
`ContainedInStructure`, or `HasAssociations` value.

Symptom: the attribute is never found. The wall instance has fewer tokens
than the schema seems to list. The reader concludes the file is incomplete.

Root cause: only explicit attributes are serialized in SPF. INVERSE,
DERIVED, and re-declared attributes are omitted from the value list.
INVERSE attributes exist in the schema but are computed by the reader, not
stored.

Correct approach: compute INVERSE attributes in pass 2. For each
relationship, read the attribute named in the schema `FOR` clause and index
the back-link onto every referenced object. NEVER look for an inverse as a
token in the file.

## 3. Dropping $ or * when counting positional slots

The mistake: skip `$` and `*` tokens when mapping the comma-separated values
to attribute names, on the assumption that they hold "nothing".

Symptom: every attribute after the first `$` or `*` is read into the wrong
slot. `ObjectPlacement` becomes `Representation`, geometry attaches to the
wrong object, the model misreads silently.

Root cause: `$` is an unset OPTIONAL explicit attribute and `*` is a slot
for an inherited explicit attribute re-declared as DERIVED. Both occupy a
position in the ordered sequence. They are absent VALUES, not absent SLOTS.

Correct approach: ALWAYS treat `$` and `*` as occupied positional slots.
Map slot N to the Nth explicit attribute in EXPRESS declared order, counting
inherited attributes first.

## 4. Skipping the FILE_SCHEMA dispatch

The mistake: parse the `DATA` section with one hardcoded schema, ignoring
`FILE_SCHEMA` in the header.

Symptom: attributes read into the wrong slots on files of a different
schema. An `IFC2X3` wall has 8 attributes; reading it with the IFC4
9-attribute definition misaligns every slot from `PredefinedType` onward.
Entity names that do not exist in the file's schema fail to match.

Root cause: the schema set determines which entities exist and how many
explicit attributes each has. IFC4 added attributes that IFC2x3 lacks; IFC4.3
renamed entities (`IfcBuildingElement` to `IfcBuiltElement`).

Correct approach: ALWAYS read `FILE_SCHEMA` first and dispatch the entity
definitions on its value (`IFC2X3`, `IFC4`, `IFC4X3`, `IFC4X3_ADD2`). Fail
loudly on an unknown schema; NEVER guess.

## 5. Looking for the type link in IsDefinedBy on an IFC4 file

The mistake: on an IFC4 or IFC4.3 file, traverse `IsDefinedBy` and expect to
find the `IfcRelDefinesByType` relationship there.

Symptom: the element's type is never found on a valid IFC4 file, even though
the type relationship exists in the `DATA` section.

Root cause: IFC4 split the occurrence inverses. In IFC4 and IFC4.3,
`IsDefinedBy` reaches ONLY `IfcRelDefinesByProperties`; the type link moved
to the separate `IsTypedBy` inverse. Only IFC2x3 mixes both in `IsDefinedBy`.

Correct approach: dispatch on `FILE_SCHEMA`. On `IFC4` and `IFC4X3`, follow
`IsTypedBy` for the type and `IsDefinedBy` for properties. On `IFC2X3`,
follow `IsDefinedBy` for both and filter by relationship keyword.

## 6. Treating a #id as a stable cross-file identifier

The mistake: store `#id` values and use them to match the same object
across two file versions, or expect `#id` numbering to be ordered or
contiguous.

Symptom: the same logical object has a different `#id` after a re-export.
Cross-version matching produces wrong pairings. Logic that assumes `#1` is
the project or that ids increase monotonically breaks.

Root cause: the `#id` instance name is locally valid within one file only.
Numbering need not be contiguous and carries no semantic meaning. A
re-export renumbers freely.

Correct approach: use `GlobalId` (the 22-character `IfcGloballyUniqueId` at
slot 1 of every rooted instance) for cross-file identity. It is stable
across edits. Use `#id` ONLY for resolving references inside one file.

## 7. Forgetting to un-escape string control directives

The mistake: expose the raw string token to the user without processing
SPF control directives.

Symptom: text shows literal escape sequences such as `\X\A7` or
`\X2\03C0\X0\` instead of the section sign or the Greek letter pi. Doubled
apostrophes (`don''t`) appear instead of a single one.

Root cause: SPF strings encode non-ASCII characters and embedded
apostrophes with control directives, not raw UTF-8 in the general case.

Correct approach: ALWAYS un-escape before exposing a string value. Decode
`\X\`, `\X2\...\X0\`, `\X4\...\X0\`, and `\S\` directives, and collapse a
doubled apostrophe to a single one.

## 8. Silently substituting null for an unresolved reference

The mistake: when pass 2 cannot find a `#id` in the index, substitute null
and continue.

Symptom: downstream traversal hits null where an instance is required, far
from the actual fault. The malformed file is reported as a logic bug
elsewhere.

Root cause: an unresolved reference means the file is malformed (an id is
referenced but never defined). Masking it converts a clear data fault into
an obscure null-propagation bug. This is a fallback that hides the root
cause.

Correct approach: when pass 2 cannot resolve a `#id`, ALWAYS fail loudly and
name the missing id and the referencing instance. NEVER substitute null.

## 9. Assuming IfcBuiltElement entity names on an IFC2x3 file

The mistake: write a reader that matches `IfcBuiltElement` or expects the
IFC4.3 entity hierarchy on every file.

Symptom: elements on an `IFC2X3` or `IFC4` file are not recognised, because
those schemas use `IfcBuildingElement` as the supertype and `IfcBuiltElement`
does not exist.

Root cause: IFC4.3 renamed `IfcBuildingElement` to `IfcBuiltElement` and
made it non-abstract. The old name returns HTTP 404 in the IFC4.3
documentation. This is a hard, file-breaking rename keyed to the schema.

Correct approach: select the entity hierarchy by `FILE_SCHEMA`. Use
`IfcBuildingElement` for `IFC2X3` and `IFC4`; use `IfcBuiltElement` for
`IFC4X3`. Concrete keywords such as `IFCWALL` are stable across all three,
so element matching keys on the concrete keyword, not the supertype name.

## 10. Indexing relationships by the Relating side for inverses

The mistake: when building an object's INVERSE attribute, index the
relationship onto the object named by the `Relating...` attribute.

Symptom: the inverse lands on the wrong object. A storey ends up with an
`IsDefinedBy` it should not have; a wall's `ContainedInStructure` is empty.

Root cause: the schema `FOR` clause names which relationship attribute the
inverse is computed from. `IfcObject.IsDefinedBy` is
`FOR RelatedObjects`, `IfcElement.ContainedInStructure` is
`FOR RelatedElements`. The inverse populates the objects on the side named
by the `FOR` clause, which for these is the `Related...` side.

Correct approach: ALWAYS read the `FOR` clause for the inverse being
computed (see the catalogue in `references/methods.md`) and index the
relationship onto exactly the objects in that named attribute.
