# Methods : IFC Spatial Structure

Entity and attribute signatures for the IFC spatial structure. Every entity
name, attribute name, attribute type, enumeration value, and WHERE rule below
was verified via WebFetch against the official buildingSMART specification on
2026-05-20. Source URLs are listed per entity.

Notation : attributes are listed in declared positional order, which is the
order they appear in a STEP physical file. `OPT` marks an OPTIONAL attribute.

---

## IfcProject

The context root of an exchange. `IfcProject` is NOT a spatial element. It is
the apex that the spatial tree hangs beneath via `IfcRelAggregates`.

- IFC4 / IFC4.3 : subtype of `IfcContext` (which is a subtype of
  `IfcObjectDefinition`).
- IFC2x3 : `IfcContext` did not exist; `IfcProject` carried the context
  attributes directly.

Attributes (IFC4.3, positional order, 9 total) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `GlobalId` | `IfcGloballyUniqueId` |
| 2 | `OwnerHistory` | OPT `IfcOwnerHistory` |
| 3 | `Name` | OPT `IfcLabel` (promoted to required by WHERE rule `HasName`) |
| 4 | `Description` | OPT `IfcText` |
| 5 | `ObjectType` | OPT `IfcLabel` |
| 6 | `LongName` | OPT `IfcLabel` |
| 7 | `Phase` | OPT `IfcLabel` |
| 8 | `RepresentationContexts` | OPT `SET [1:?] OF IfcRepresentationContext` |
| 9 | `UnitsInContext` | OPT `IfcUnitAssignment` |

WHERE rules (verbatim) :
- `HasName` : `EXISTS(SELF\IfcRoot.Name)`
- `NoDecomposition` : `SIZEOF(SELF\IfcObjectDefinition.Decomposes) = 0`
- `CorrectContext` : `NOT(EXISTS(SELF\IfcContext.RepresentationContexts)) OR
  (SIZEOF(QUERY(Temp <* SELF\IfcContext.RepresentationContexts |
  'IFC4X3_DEV_60d451f9.IFCGEOMETRICREPRESENTATIONSUBCONTEXT' IN TYPEOF(Temp)))
  = 0)`

`NoDecomposition` means nothing can aggregate the project : it has no parent.
There is no schema WHERE rule that literally enforces "exactly one IfcProject
per file"; that single-apex requirement is conventional and enforced by Model
View Definitions.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcProject.htm

---

## IfcSpatialElement

Abstract. The base of everything spatial. Introduced in IFC4 (it does not exist
in IFC2x3, where its one attribute lived on `IfcSpatialStructureElement`).

- Supertype : `IfcProduct`.
- Direct subtypes : `IfcSpatialStructureElement`,
  `IfcExternalSpatialStructureElement`, `IfcSpatialZone`.

Direct attribute :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `LongName` | OPT `IfcLabel` |

Key inverse attributes :
- `ContainsElements` : `SET [0:?] OF IfcRelContainedInSpatialStructure` :
  the physical elements contained in this spatial element.
- `ReferencesElements` : `SET [0:?] OF IfcRelReferencedInSpatialStructure` :
  the elements referenced by, but not contained in, this spatial element.
- `ServicedBySystems` : `SET [0:?] OF IfcRelServicesBuildings`.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSpatialElement.htm

---

## IfcSpatialStructureElement

Abstract. The base of the spatial tree nodes (`IfcSite`, `IfcBuilding`,
`IfcBuildingStorey`, `IfcSpace`, and in IFC4.3 `IfcFacility` and
`IfcFacilityPart`).

- IFC4 / IFC4.3 : subtype of `IfcSpatialElement`.
- IFC2x3 : subtype of `IfcProduct` directly (`IfcSpatialElement` did not exist).

Direct attribute :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `CompositionType` | `IfcElementCompositionEnum` |

Version note : `CompositionType` is MANDATORY in IFC2x3 and was made OPTIONAL in
IFC4. In IFC2x3 `LongName` was also declared here; in IFC4 it moved up to
`IfcSpatialElement`. The positional slot of `LongName` is unchanged across
versions.

Direct subtypes :
- IFC2x3 / IFC4 : `IfcSite`, `IfcBuilding`, `IfcBuildingStorey`, `IfcSpace`.
- IFC4.3 : `ABSTRACT SUPERTYPE OF (ONEOF (IfcBuildingStorey, IfcFacility,
  IfcFacilityPart, IfcSite, IfcSpace))`. Note that `IfcBuildingStorey` remains a
  direct subtype here; it is NOT a subtype of `IfcFacilityPart` in released
  IFC4.3.

WHERE rule `WR41` (verbatim) : "All spatial structure elements shall be
associated (using the IfcRelAggregates relationship) with another spatial
structure element, or with IfcProject."

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSpatialStructureElement.htm

---

## IfcElementCompositionEnum

Enumeration used by `CompositionType`. Exactly three values (verified) :

| Value | Meaning |
|-------|---------|
| `COMPLEX` | A group or aggregation of similar elements. |
| `ELEMENT` | An (undivided) element itself. The normal value. |
| `PARTIAL` | A subelement or part. |

The third value is `PARTIAL`, not `PART`.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcElementCompositionEnum.htm

---

## IfcSite

A site node. Direct subtype of `IfcSpatialStructureElement` in all versions.

Inherited chain up to and including `IfcSpatialStructureElement`, then 5 direct
attributes (IFC4.3, positional order) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `RefLatitude` | OPT `IfcCompoundPlaneAngleMeasure` |
| 2 | `RefLongitude` | OPT `IfcCompoundPlaneAngleMeasure` |
| 3 | `RefElevation` | OPT `IfcLengthMeasure` |
| 4 | `LandTitleNumber` | OPT `IfcLabel` (deprecated in IFC4.3) |
| 5 | `SiteAddress` | OPT `IfcPostalAddress` (deprecated in IFC4.3) |

IFC4.3 deprecation note for `LandTitleNumber` : use `Pset_LandRegistration`.
For `SiteAddress` : use `Pset_Address`.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSite.htm

---

## IfcBuilding

A building node.

- IFC2x3 / IFC4 : direct subtype of `IfcSpatialStructureElement`.
- IFC4.3 : subtype of `IfcFacility`.

Direct attributes (3, positional order) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `ElevationOfRefHeight` | OPT `IfcLengthMeasure` (deprecated in IFC4.3) |
| 2 | `ElevationOfTerrain` | OPT `IfcLengthMeasure` (deprecated in IFC4.3) |
| 3 | `BuildingAddress` | OPT `IfcPostalAddress` (deprecated in IFC4.3) |

IFC4.3 deprecation note for `BuildingAddress` : use `Pset_Address`.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcBuilding.htm

---

## IfcBuildingStorey

A storey node. Direct subtype of `IfcSpatialStructureElement` in all versions,
including released IFC4.3 (a development build briefly re-parented it under
`IfcFacilityPart`, then changed it back : the released changelog reads "Changed
from 'IfcFacilityPart' to 'IfcSpatialStructureElement'").

Direct attribute (1) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `Elevation` | OPT `IfcLengthMeasure` (deprecated in IFC4.3) |

IFC4.3 deprecation note : within `Pset_BuildingStoreyCommon` use
`ElevationOfSSLRelative` or `ElevationOfFFLRelative` instead of `Elevation`.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcBuildingStorey.htm

---

## IfcSpace

A space node : a room or other bounded volume. Subtype of
`IfcSpatialStructureElement` in all versions. Usually the leaf of the tree.

Direct attributes (IFC4 / IFC4.3) :
- `PredefinedType` : OPT `IfcSpaceTypeEnum`.
- `ElevationWithFlooring` : OPT `IfcLengthMeasure`.

Version note : IFC2x3 had `InteriorOrExteriorSpace` (`IfcInternalOrExternalEnum`)
plus `ElevationWithFlooring`. IFC4 replaced `InteriorOrExteriorSpace` with
`PredefinedType`; interior or exterior status is now carried by the `IsExternal`
property of `Pset_SpaceCommon`.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSpace.htm

---

## IfcFacility (IFC4.3 only)

Generalises the building node so the spatial tree can describe infrastructure.
Subtype of `IfcSpatialStructureElement`. Introduced in IFC4.2 (a withdrawn
release) and consolidated into IFC4.3. It does NOT exist in IFC2x3 or IFC4
ADD2 TC1.

- Direct subtypes : `IfcBridge`, `IfcBuilding`, `IfcMarineFacility`,
  `IfcRailway`, `IfcRoad`.
- `IfcFacility` has no `PredefinedType`; the facility kind is the concrete
  subtype.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcFacility.htm

---

## IfcFacilityPart (IFC4.3 only)

Generalises the storey node for infrastructure. Subtype of
`IfcSpatialStructureElement`, abstract in IFC4.3.

- Direct subtypes : `IfcBridgePart`, `IfcFacilityPartCommon`, `IfcMarinePart`,
  `IfcRailwayPart`, `IfcRoadPart`.
- Direct attribute : `UsageType` : `IfcFacilityUsageEnum` : the convention used
  to subdivide the facility.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcFacilityPart.htm

---

## IfcRelAggregates

Builds the spatial tree : it wires a parent spatial node to its child spatial
nodes. Also used for general whole-to-part decomposition such as element
assemblies. Unordered (the children form a `SET`).

- Supertype chain : `IfcRelAggregates` to `IfcRelDecomposes` to
  `IfcRelationship` to `IfcRoot`.

Attributes (positional order, 6 total) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `GlobalId` | `IfcGloballyUniqueId` |
| 2 | `OwnerHistory` | OPT `IfcOwnerHistory` |
| 3 | `Name` | OPT `IfcLabel` |
| 4 | `Description` | OPT `IfcText` |
| 5 | `RelatingObject` | `IfcObjectDefinition` (the whole, the parent) |
| 6 | `RelatedObjects` | `SET [1:?] OF IfcObjectDefinition` (the parts) |

Direction : `RelatingObject` is the parent node, `RelatedObjects` is the set of
child nodes. In IFC4 `RelatingObject` and `RelatedObjects` were demoted from the
abstract supertype `IfcRelDecomposes` onto `IfcRelAggregates` itself.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelAggregates.htm

---

## IfcRelContainedInSpatialStructure

Places physical elements into one spatial node. This is the relationship that
puts a wall on a storey.

- Supertype : `IfcRelConnects` (which adds no explicit attributes).

Attributes (positional order, 6 total) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `GlobalId` | `IfcGloballyUniqueId` |
| 2 | `OwnerHistory` | OPT `IfcOwnerHistory` |
| 3 | `Name` | OPT `IfcLabel` |
| 4 | `Description` | OPT `IfcText` |
| 5 | `RelatedElements` | `SET [1:?] OF IfcProduct` (the contained elements) |
| 6 | `RelatingStructure` | `IfcSpatialElement` (the containing node) |

`RelatingStructure` is typed `IfcSpatialElement` in IFC4 and IFC4.3; in IFC2x3
it was typed `IfcSpatialStructureElement`. The change provided upward
compatibility for file-based exchange.

WHERE rule `WR31` (verbatim) : "The relationship object shall not be used to
include other spatial structure elements into a spatial structure element. The
hierarchy of the spatial structure is defined using IfcRelAggregates."

Note : WR31 forbids putting spatial nodes in `RelatedElements`. The separate
"at most one container" property is enforced by the inverse attribute
`IfcElement.ContainedInStructure`, which is `SET [0:1] OF
IfcRelContainedInSpatialStructure` : an element can be contained at most once.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelContainedInSpatialStructure.htm

---

## IfcRelReferencedInSpatialStructure

Adds a non-hierarchical secondary spatial reference. An element is CONTAINED in
exactly one node and may be REFERENCED in any number of additional nodes. Use it
for elements that span several spatial nodes, such as a multi-storey column or
curtain wall. Exists in all three versions.

- Supertype : `IfcRelConnects`.

Attributes (positional order, 6 total) :

| # | Attribute | Type |
|---|-----------|------|
| 1 | `GlobalId` | `IfcGloballyUniqueId` |
| 2 | `OwnerHistory` | OPT `IfcOwnerHistory` |
| 3 | `Name` | OPT `IfcLabel` |
| 4 | `Description` | OPT `IfcText` |
| 5 | `RelatedElements` | the referenced elements (see version note) |
| 6 | `RelatingStructure` | `IfcSpatialElement` (the referencing node) |

Version note : `RelatedElements` is `SET [1:?] OF IfcProduct` in IFC2x3 and
IFC4, and `SET [1:?] OF IfcSpatialReferenceSelect` in IFC4.3. The IFC4.3 WHERE
rule `AllowedRelatedElements` forbids referencing other spatial structure
elements, with the single exception that an `IfcSpace` may be referenced by
another spatial structure element.

Source :
https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelReferencedInSpatialStructure.htm
