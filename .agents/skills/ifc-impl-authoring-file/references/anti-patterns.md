# Anti-patterns: what breaks a freshly authored IFC file

Each entry states the mistake, the symptom the user sees, the root cause,
and the fix. These are the failures that turn a newly written `.ifc`
file into one that does not open, shows nothing, or fails the
buildingSMART validation pipeline.

## 1. No IfcUnitAssignment

WRONG: `IfcProject` is written with `$` in the `UnitsInContext` slot, or
no `IfcSIUnit` instances exist.

Symptom: lengths and areas are interpreted with whatever default the
reader assumes; the model is the wrong scale or the importer rejects it.

Root cause: every measure in IFC (`IfcLengthMeasure`, `IfcAreaMeasure`,
...) is a bare number. Its meaning comes entirely from the project unit
assignment. With no assignment, a `3.0` could be 3 metres or 3
millimetres.

Fix: ALWAYS create an `IfcUnitAssignment` with at least length, area,
volume, and plane-angle units, and reference it from
`IfcProject.UnitsInContext`.

## 2. No IfcGeometricRepresentationContext

WRONG: geometry is authored but `IfcProject.RepresentationContexts` is
empty, or no `IfcGeometricRepresentationContext` exists.

Symptom: the file opens but the viewer is empty: "nothing shows in the
viewer", "the model is blank".

Root cause: every `IfcShapeRepresentation` references a context through
`ContextOfItems`. Without a `Model` context (and a `Body` sub-context for
solids) there is no coordinate frame to resolve geometry against, so
viewers draw nothing.

Fix: ALWAYS create one `IfcGeometricRepresentationContext` with
`ContextType = 'Model'`, list it in `IfcProject.RepresentationContexts`,
and place `Body` geometry in a sub-context with
`TargetView = MODEL_VIEW`.

## 3. Regenerating GlobalId on every export

WRONG: the authoring code calls a "new GUID" function each time it writes
the file, so the same logical wall gets a different `GlobalId` per
export.

Symptom: model-comparison and change-tracking tools report every element
as deleted-and-re-added; federated coordination loses element links;
issue references point at nothing.

Root cause: the `GlobalId` IS the cross-version identity of the object.
Regenerating it severs that identity.

Fix: ALWAYS generate the `GlobalId` once, persist it with the logical
object, and reuse it on every subsequent export. NEVER derive it from
volatile data such as the in-memory `#id`.

## 4. Omitting OwnerHistory in IFC2x3

WRONG: an IFC2x3 file is written with `$` in the `OwnerHistory` slot of
rooted instances.

Symptom: strict IFC2x3 importers and the validation service flag a
schema violation; some viewers refuse the file.

Root cause: `IfcRoot.OwnerHistory` is MANDATORY in IFC2x3. It only became
OPTIONAL in IFC4.

Fix: for `FILE_SCHEMA(('IFC2X3'))`, ALWAYS supply a complete
`IfcOwnerHistory` (with `IfcPersonAndOrganization` and `IfcApplication`)
and reference it from every rooted instance. The `$` shortcut is allowed
only for IFC4 and IFC4.3.

## 5. FILE_SCHEMA does not match the entities used

WRONG: `FILE_SCHEMA(('IFC4'))` is declared but the `DATA` section uses
`IFCWALLSTANDARDCASE`, or `FILE_SCHEMA(('IFC4X3'))` is declared with
`IFCBUILDINGELEMENTPROXY` references typed against the IFC4 entity set.

Symptom: the reader dispatches the IFC4 parser, then hits an entity or
attribute count it does not recognise; parsing aborts.

Root cause: a reader selects its schema parser from `FILE_SCHEMA`. Every
entity, every attribute count, and every enum must belong to that exact
schema.

Fix: ALWAYS pick entity names and attribute counts from the single
column matching `FILE_SCHEMA`. See the version table in `SKILL.md`.

## 6. Using IfcBuildingElement names in IFC4.3

WRONG: an IFC4.3 file (or code targeting IFC4.3) uses the name
`IfcBuildingElement`, or expects `IfcWall` to be its subtype.

Symptom: schema validation fails with "unknown entity
IfcBuildingElement"; the IFC4.3 documentation returns HTTP 404 for that
name.

Root cause: IFC4.3 renamed `IfcBuildingElement` to `IfcBuiltElement` and
made it non-abstract. This is a hard, file-breaking rename.

Fix: in IFC4.3 use `IfcBuiltElement`; in IFC2x3 and IFC4 use
`IfcBuildingElement`. `IfcWall` is a subtype of `IfcBuiltElement` in
IFC4.3 and of `IfcBuildingElement` in IFC4.

## 7. Using IfcWallStandardCase in IFC4.3

WRONG: an IFC4.3 file uses `IFCWALLSTANDARDCASE` for a standard wall.

Symptom: schema validation fails: the entity does not exist in IFC4.3.

Root cause: `IfcWallStandardCase` was deprecated in IFC4 and removed in
IFC4.3. The `IfcWall` entity with an `IfcMaterialLayerSetUsage` replaces
it.

Fix: in IFC4.3 ALWAYS use `IfcWall`. In IFC4 prefer `IfcWall` too
(`IfcWallStandardCase` still parses but is deprecated). `IfcWallStandardCase`
is correct ONLY for IFC2x3.

## 8. Containing a wall with IfcRelAggregates

WRONG: a physical element such as `IfcWall` is attached to a storey with
`IfcRelAggregates` instead of `IfcRelContainedInSpatialStructure`.

Symptom: the wall does not appear under the storey in the model tree;
quantity take-off and validation rules that walk containment miss it.

Root cause: `IfcRelAggregates` expresses whole-part decomposition (the
spatial tree, element assemblies). Spatial containment of a physical
element is a different relationship.

Fix: ALWAYS use `IfcRelContainedInSpatialStructure` to put a physical
element into a spatial level, and `IfcRelAggregates` only to nest one
spatial element under another.

## 9. The orphan element

WRONG: an `IfcWall` is created with valid geometry and placement but no
`IfcRelContainedInSpatialStructure` references it.

Symptom: the wall is invisible in spatial navigation; the validation
service reports an uncontained element.

Root cause: an element enters the model tree ONLY through a containment
relationship. Geometry and placement alone do not attach it.

Fix: ALWAYS create (or extend) an `IfcRelContainedInSpatialStructure`
whose `RelatedElements` includes the new element. Verify after authoring
that no physical element lacks a `ContainedInStructure` link.

## 10. One element in two containers

WRONG: the same element appears in the `RelatedElements` of two different
`IfcRelContainedInSpatialStructure` instances.

Symptom: validation fails on rule `WR31`; element counts per storey are
double-counted.

Root cause: `WR31` on `IfcRelContainedInSpatialStructure` allows an
element in at most one spatial container.

Fix: contain each element in exactly ONE spatial level. If an element
genuinely spans two storeys (a stair, a tall facade panel), contain it in
one and use `IfcRelReferencedInSpatialStructure` for the other.

## 11. Reversing the Relating and Related roles

WRONG: `IfcRelAggregates` is written with the parts as `RelatingObject`
and the whole as `RelatedObjects`, or
`IfcRelContainedInSpatialStructure` swaps `RelatingStructure` and
`RelatedElements`.

Symptom: no parse error, but the model tree is upside down or empty;
tools traverse the relationship and find nothing meaningful.

Root cause: relationship direction is part of the semantics.
`IfcRelAggregates`: `RelatingObject` is the whole, `RelatedObjects` the
parts. `IfcRelContainedInSpatialStructure`: `RelatedElements` (a SET)
comes first, `RelatingStructure` (the single container) comes last,
which is the reverse attribute order of `IfcRelAggregates`.

Fix: ALWAYS verify the positional order against `references/methods.md`.
The whole-versus-part direction is never interchangeable.

## 12. More than one IfcProject

WRONG: a file contains two or more `IfcProject` instances, or the single
`IfcProject` is itself aggregated under something.

Symptom: importers pick one project arbitrarily; the
`NoDecomposition` rule fails if the project is decomposed.

Root cause: `IfcProject` is the single context root of the exchange.
The `NoDecomposition` rule requires `IfcProject.Decomposes` to be empty.

Fix: write exactly one `IfcProject`, and ALWAYS make it the apex of the
`IfcRelAggregates` tree (`RelatingObject`), never a `RelatedObject`.

## 13. Authoring elements before the skeleton exists

WRONG: an `IfcWall` is written into the `DATA` section before the
project, units, context, or spatial tree exist.

Symptom: the wall references `#id` values that point nowhere, or the
authoring code crashes resolving a missing container.

Root cause: an element depends on the setup skeleton: units, context,
and a spatial container must all exist for the element to be valid.

Fix: ALWAYS build the file in dependency order: header, ownership,
units, context, project, spatial tree, then elements. STEP allows
forward `#id` references, but the LOGICAL build order is still
skeleton-first.

## 14. Emitting the derived slot as a value

WRONG: `IfcSIUnit` is written as `IFCSIUNIT($,.LENGTHUNIT.,$,.METRE.)`,
putting `$` where the derived `Dimensions` slot belongs, or
`IfcGeometricRepresentationSubContext` puts real values in its four
inherited slots.

Symptom: attribute-count or attribute-type errors during parsing.

Root cause: a derived attribute occupies a positional slot but its value
is computed, not stored. That slot is written with the asterisk token
`*`, never `$` and never a value.

Fix: write `*` for every derived slot:
`IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.)` and
`IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Body','Model',*,*,*,*,#13,$,.MODEL_VIEW.,$)`.
Reserve `$` for unset OPTIONAL attributes only.
