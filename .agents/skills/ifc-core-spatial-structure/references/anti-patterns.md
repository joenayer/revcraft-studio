# Anti-Patterns : IFC Spatial Structure

The common spatial-structure mistakes, what they look like, and why each one
fails. Every rule references the entity behaviour verified in
`references/methods.md`.

---

## 1. The orphan element

NEVER leave a physical element out of the spatial tree.

Wrong : an `IfcWall` is created with geometry but no
`IfcRelContainedInSpatialStructure` links it to any node.

Why it fails : `IfcElement.ContainedInStructure` is empty. The buildingSMART
validation service flags the element, and most viewers and quantity take-off
tools either drop it or place it at the world origin. The symptom reported by
users is "the wall is not showing up" or "the element is missing in the viewer".

Fix : add one `IfcRelContainedInSpatialStructure` with the element in
`RelatedElements` and the chosen node (usually a storey) in `RelatingStructure`.

---

## 2. Using IfcRelAggregates to place a physical element

NEVER aggregate a wall, slab, or door onto a storey with `IfcRelAggregates`.

Wrong : `IFCRELAGGREGATES(...,#storey,(#wall))`.

Why it fails : `IfcRelAggregates` expresses whole-to-part DECOMPOSITION of
objects, not spatial containment. A wall is not a "part of" a storey in the
decomposition sense. The element gets no `ContainedInStructure` link, so it is
still an orphan (anti-pattern 1) even though a relationship exists. Viewers that
look for `ContainedInStructure` will not find the element.

Fix : use `IfcRelContainedInSpatialStructure` for physical elements. Reserve
`IfcRelAggregates` for wiring spatial nodes and for genuine element assemblies.

---

## 3. Nesting spatial nodes with IfcRelContainedInSpatialStructure

NEVER put a spatial structure element in
`IfcRelContainedInSpatialStructure.RelatedElements`.

Wrong : `IFCRELCONTAINEDINSPATIALSTRUCTURE(...,(#storey),#building)` to attach a
storey to a building.

Why it fails : this directly violates WHERE rule WR31, verbatim : "The
relationship object shall not be used to include other spatial structure
elements into a spatial structure element. The hierarchy of the spatial
structure is defined using IfcRelAggregates." A schema-conformant validator
rejects the file.

Fix : wire spatial nodes with `IfcRelAggregates` (parent in `RelatingObject`,
children in `RelatedObjects`).

---

## 4. Containing one element in two storeys

NEVER give a physical element two `IfcRelContainedInSpatialStructure` links.

Wrong : a column that runs through two storeys gets one containment
relationship per storey.

Why it fails : `IfcElement.ContainedInStructure` is `SET [0:1]` : it permits at
most one containment relationship. A second one makes the model
schema-non-conformant.

Fix : contain the element in exactly one storey (its primary home) and use
`IfcRelReferencedInSpatialStructure` for every additional storey it reaches.
See `references/examples.md` Example 3.

---

## 5. Treating IfcProject as a spatial node

NEVER aggregate anything above `IfcProject`, and NEVER expect `IfcProject` to
behave like a spatial element.

Wrong : creating a parent node and aggregating `IfcProject` under it, or
contained physical elements directly on the project expecting a storey-like
result.

Why it fails : `IfcProject` is a subtype of `IfcContext`, not of
`IfcSpatialElement`. Its WHERE rule `NoDecomposition` requires
`IfcObjectDefinition.Decomposes` to be empty : the project is the apex of the
tree and has no parent. `IfcProject` carries units and representation contexts,
not a spatial position.

Fix : the project is the single root. Aggregate `IfcSite` under it; never the
other way round.

---

## 6. Reversing Relating and Related

NEVER swap the parent and child roles in a spatial relationship.

Wrong : `IFCRELAGGREGATES(...,#storey,(#building))`, putting the storey as
`RelatingObject` and the building as `RelatedObjects`.

Why it fails : the model is structurally valid (the types match) but means the
opposite of the intent : it says the building is a part of the storey. Tree
traversal then produces an inverted or broken hierarchy, and WR41 may fail for
the misplaced node.

Fix : `RelatingObject` is always the parent (the whole). `RelatedObjects` is
always the set of children (the parts). For
`IfcRelContainedInSpatialStructure`, `RelatingStructure` is the node and
`RelatedElements` is the contained products.

---

## 7. Assuming the IFC4.3 storey sits under IfcFacilityPart

NEVER assume `IfcBuildingStorey` is a subtype of `IfcFacilityPart` in IFC4.3.

Wrong : code or migration logic that re-parents `IfcBuildingStorey` under
`IfcFacilityPart` because IFC4.3 "moved storeys into the facility model".

Why it fails : in released IFC4.3 `IfcBuildingStorey` is a DIRECT subtype of
`IfcSpatialStructureElement`. A development build briefly re-parented it; the
released changelog records the reversal, verbatim : "Changed from
'IfcFacilityPart' to 'IfcSpatialStructureElement'". `IfcBuilding`, by contrast,
genuinely did become a subtype of `IfcFacility`.

Fix : in IFC4.3 keep `IfcBuildingStorey` as an `IfcSpatialStructureElement`
subtype. Use `IfcFacilityPart` subtypes (`IfcRoadPart`, `IfcBridgePart`, ...)
only for infrastructure facilities.

---

## 8. Omitting CompositionType in IFC2x3

NEVER write `$` for `CompositionType` in an IFC2x3 file.

Wrong : `IFCSITE(...,$,...)` with `$` in the `CompositionType` slot, exported as
IFC2x3.

Why it fails : `CompositionType` is MANDATORY on `IfcSpatialStructureElement` in
IFC2x3. It became OPTIONAL only in IFC4. An IFC2x3 file with `$` there is
schema-non-conformant.

Fix : always supply a value, normally `.ELEMENT.`. This is also the safe choice
for IFC4 and IFC4.3, where the attribute is optional but still recommended.

---

## 9. Skipping intermediate spatial levels

NEVER contain a normal building element directly in `IfcSite` or `IfcProject`.

Wrong : a wall is contained in `IfcSite` because no storey was created.

Why it fails : the schema does not forbid it, but every consuming tool expects
ordinary building elements at storey level. Floor plans, storey-based quantity
take-off, and storey filters in viewers all break when the storey is missing.
The model is valid yet practically unusable.

Fix : build the full Project to Site to Building to Storey chain before placing
elements. Contain ordinary elements in the `IfcBuildingStorey`; reserve
`IfcSite` containment for terrain and site-wide features, and `IfcSpace`
containment for furniture and equipment inside rooms.

---

## 10. Multiple IfcProject instances

NEVER place more than one `IfcProject` in a single exchange file.

Wrong : merging two models by concatenating their STEP data, leaving two
`IfcProject` instances.

Why it fails : although no schema WHERE rule literally counts projects, every
Model View Definition and every consuming tool assumes one project as the single
context root. Two projects mean two unit assignments and two representation
context sets, and traversal from "the project" becomes ambiguous.

Fix : keep exactly one `IfcProject`. When merging models, re-parent the second
model's `IfcSite` nodes under the surviving project and discard the duplicate
project.
