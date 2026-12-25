# IFC Building Elements : Anti-Patterns

Each entry is a real failure mode : the mistake, the schema rule or version fact it
breaks, why it fails, and the correct form. All rules verified against the IFC4.3.2
official specification on 2026-05-20. Applies to IFC2x3, IFC4, IFC4.3.

## 1. Using IfcBuildingElement in an IFC4.3 file

**Mistake** : writing `IfcBuildingElement` (as a type query, a supertype reference,
or an instance) in a file declared `FILE_SCHEMA(('IFC4X3'))`.

**Rule broken** : a hard version rename : the IFC4.3.0.0 CHANGE note renamed
`IfcBuildingElement` to `IfcBuiltElement` and made it non-abstract. The name
`IfcBuildingElement` returns HTTP 404 in the IFC4.3 schema.

**Why it fails** : the entity no longer exists under the old name. A query for
`IfcBuildingElement` instances returns nothing ; an instance line is unparseable
against the IFC4.3 schema.

**Fix** : ALWAYS use `IfcBuiltElement` for IFC4.3 and `IfcBuildingElement` for IFC4
and IFC2x3. Branch the name on the `FILE_SCHEMA` header.

## 2. An orphan element with no spatial container

**Mistake** : creating an `IfcWall` (or any physical element) without any
`IfcRelContainedInSpatialStructure` linking it to a storey or space.

**Rule broken** : the spatial-containment requirement : every physical element
occurrence must be contained in exactly one spatial structure element. An uncontained
element is an orphan.

**Why it fails** : the spatial structure is the model's mandatory skeleton. An orphan
element is not reachable by walking the storey tree, fails the buildingSMART
validation service, and is invisible in most IFC viewers.

**Fix** : ALWAYS add an `IfcRelContainedInSpatialStructure` for every element :
`RelatingStructure` is the storey or space, `RelatedElements` lists the elements.
See `ifc-core-spatial-structure`.

## 3. Reversing the void and fill anchors

**Mistake** : putting the opening in `IfcRelVoidsElement.RelatingBuildingElement`, or
the wall in `IfcRelFillsElement.RelatingOpeningElement`.

**Rule broken** : the attribute types : `IfcRelVoidsElement.RelatingBuildingElement`
is `IfcElement` (the wall) and `RelatedOpeningElement` is
`IfcFeatureElementSubtraction` (the opening) ; `IfcRelFillsElement.RelatingOpeningElement`
is `IfcOpeningElement` and `RelatedBuildingElement` is `IfcElement` (the door).

**Why it fails** : the "Relating" anchor reverses between the two relationships. A
swapped model either fails the typed-attribute check or, worse, parses but encodes a
meaningless "the door voids the opening" relationship.

**Fix** : ALWAYS anchor the void on the wall (`RelatingBuildingElement` = wall) and
the fill on the opening (`RelatingOpeningElement` = opening).

## 4. Voiding a door directly into a wall

**Mistake** : creating an `IfcRelVoidsElement` from the wall straight to the
`IfcDoor`, with no `IfcOpeningElement` in between.

**Rule broken** : `IfcRelVoidsElement.RelatedOpeningElement` is typed
`IfcFeatureElementSubtraction` ; an `IfcDoor` is not a subtype of it.

**Why it fails** : a door does not subtract from a wall. The void is a separate
`IfcOpeningElement` ; the door then FILLS that opening. Skipping the opening leaves
the door with no hole to sit in.

**Fix** : ALWAYS use the three-step triad : create `IfcOpeningElement`, void it into
the wall with `IfcRelVoidsElement`, fill it with the door via `IfcRelFillsElement`.

## 5. USERDEFINED PredefinedType with no ObjectType

**Mistake** : setting `PredefinedType` to `USERDEFINED` while leaving the inherited
`IfcObject.ObjectType` as `$`.

**Rule broken** : `CorrectPredefinedType`, present on every element entity : if
`PredefinedType = USERDEFINED` then `EXISTS(SELF\IfcObject.ObjectType)` must hold.

**Why it fails** : `USERDEFINED` declares "the value is named in `ObjectType`". With
`ObjectType` empty there is no name, the predefined type is meaningless, and the
WHERE rule rejects the file.

**Fix** : ALWAYS set `ObjectType` to the user's term whenever `PredefinedType` is
`USERDEFINED`. ALWAYS use `NOTDEFINED` (not `USERDEFINED`) when the type is simply
unknown.

## 6. Typing an element with the wrong type entity

**Mistake** : assigning an `IfcSlabType` as the `RelatingType` for an `IfcWall`
occurrence.

**Rule broken** : `CorrectTypeAssigned`, present on every element entity : if the
occurrence is typed, the relating type MUST be the matching `*Type` entity (an
`IfcWall` accepts only an `IfcWallType`).

**Why it fails** : a wall's type defaults and geometry come from a wall type. A slab
type carries slab semantics ; the mismatch makes property and geometry resolution
incoherent, and the WHERE rule rejects it.

**Fix** : ALWAYS pair an occurrence with its matching type : `IfcWall` with
`IfcWallType`, `IfcBeam` with `IfcBeamType`, and so on.

## 7. Using a deleted *StandardCase entity in IFC4.3

**Mistake** : writing `IfcSlabStandardCase`, `IfcBeamStandardCase`,
`IfcWallElementedCase`, or another `*StandardCase` / `*ElementedCase` entity in an
IFC4.3 file.

**Rule broken** : a version deletion : IFC4.3 DELETED `IfcSlabStandardCase`,
`IfcSlabElementedCase`, `IfcBeamStandardCase`, `IfcColumnStandardCase`,
`IfcMemberStandardCase`, `IfcPlateStandardCase`, and `IfcWallElementedCase`.
`IfcWallStandardCase` is retained but DEPRECATED.

**Why it fails** : the deleted entity names do not exist in the IFC4.3 schema ; the
instance lines are unparseable.

**Fix** : ALWAYS model a layered element as the plain entity (`IfcSlab`, `IfcWall`)
with an `IfcMaterialLayerSetUsage`. The StandardCase distinction is obsolete : a
plain `IfcWall` with a layer-set usage is the IFC4.3 way.

## 8. Setting PredefinedType on an occurrence in IFC2x3

**Mistake** : writing a `PredefinedType` value on an `IfcWall`, `IfcDoor`, or other
element occurrence in a file declared `FILE_SCHEMA(('IFC2X3'))`.

**Rule broken** : a version fact : occurrence-level `PredefinedType` was added in
IFC4. In IFC2x3 `IfcWall` has no attributes of its own ; `IfcDoor` and `IfcWindow`
have only `OverallHeight` and `OverallWidth`.

**Why it fails** : an IFC2x3 parser expects the IFC2x3 attribute count. An extra
`PredefinedType` argument is a parse error against the IFC2x3 schema.

**Fix** : ALWAYS omit occurrence `PredefinedType` in IFC2x3. In IFC2x3 the
generic/specific type lives on the type object (`IfcDoorStyle` for door operation).

## 9. Writing an infrastructure entity into IFC4 or IFC2x3

**Mistake** : writing `IfcKerb`, `IfcRail`, `IfcPavement`, `IfcCourse`, or
`IfcBearing` into an IFC4 or IFC2x3 file.

**Rule broken** : a version fact : these `IfcBuiltElement` subtypes were ADDED in
IFC4.3 for the infrastructure scope. They do not exist in IFC4 or IFC2x3.

**Why it fails** : the entity names are absent from the IFC4 and IFC2x3 schemas ; the
instance lines are unparseable.

**Fix** : ALWAYS restrict the infrastructure entities to IFC4.3. In an IFC4 file,
model an unclassifiable construction element as `IfcBuildingElementProxy`.

## 10. Using IfcBuildingElementProxy when a concrete entity exists

**Mistake** : exporting a wall, beam, or door as `IfcBuildingElementProxy` because it
is convenient.

**Rule broken** : no WHERE rule, but a modelling-quality failure : the proxy is the
escape hatch for elements with no matching entity.

**Why it fails** : a proxy carries no semantics. Downstream tools that count walls,
extract door schedules, or run analysis cannot recognise a proxy-encoded wall, so the
data is effectively lost to them.

**Fix** : ALWAYS use the concrete entity (`IfcWall`, `IfcBeam`, `IfcDoor`) whenever
the semantics are known. ALWAYS reserve `IfcBuildingElementProxy` for genuinely
unclassifiable construction elements.

## 11. Using a proxy as a spatial or void placeholder in IFC4.3

**Mistake** : using `IfcBuildingElementProxy` with `PredefinedType = PROVISIONFORVOID`
or `PROVISIONFORSPACE` to mark a future opening or reserved space in an IFC4.3 file.

**Rule broken** : the IFC4.3.0.0 CHANGE note deprecated `PROVISIONFORVOID` and
`PROVISIONFORSPACE` and states `IfcBuildingElementProxy` should no longer be used as
a spatial placeholder or provision.

**Why it fails** : the deprecated usage produces a model that IFC4.3-aware tools
flag, and the provision semantics are not reliably interpreted.

**Fix** : ALWAYS use `IfcVirtualElement` for a provision or placeholder in IFC4.3.

## 12. Putting a spatial structure element in RelatedElements

**Mistake** : placing an `IfcBuildingStorey` or `IfcSpace` into the `RelatedElements`
set of an `IfcRelContainedInSpatialStructure`.

**Rule broken** : `WR31` on `IfcRelContainedInSpatialStructure` :
`SIZEOF(QUERY(temp <* RelatedElements | 'IFC...IFCSPATIALSTRUCTUREELEMENT' IN TYPEOF(temp))) = 0`.

**Why it fails** : `IfcRelContainedInSpatialStructure` places PHYSICAL elements into a
spatial level. The spatial tree itself (Project to Site to Building to Storey to
Space) is built with `IfcRelAggregates`, not containment. Mixing the two breaks the
hierarchy and `WR31` rejects it.

**Fix** : ALWAYS build the spatial tree with `IfcRelAggregates` and place physical
elements with `IfcRelContainedInSpatialStructure`. NEVER put a storey or space in
`RelatedElements`.
