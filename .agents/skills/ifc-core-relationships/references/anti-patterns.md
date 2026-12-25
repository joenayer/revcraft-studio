# Anti-Patterns : IFC Relationships

What fails when relationships are used incorrectly, and the mechanism of
each failure. Every item is a concrete, verifiable error. Applies to
IFC2x3, IFC4, IFC4.3 unless a version is named.

## 1. Reversing the Relating and Related sides

WRONG:

```step
/* a storey aggregating a building */
#30=IFCRELAGGREGATES('5eVw2qSx4A3A4gv5i1KE2B',#5,$,$,#11,(#10));
```

WHY THIS FAILS: `#11` is the `IfcBuildingStorey` and `#10` is the
`IfcBuilding`. Putting the storey on `RelatingObject` and the building on
`RelatedObjects` states that the storey is the whole and the building is a
part. The file parses and validates against the schema, so no tool reports
an error, but every consumer reads the spatial tree inverted. Viewers nest
the building under the storey; quantity take-off and navigation break
silently.

RIGHT: the whole goes on `RelatingObject`, the parts on `RelatedObjects`.
ALWAYS read the attribute documentation to confirm which object is the
anchor. Direction is semantics, not formatting.

## 2. Using IfcRelAggregates to contain a physical element

WRONG:

```step
/* placing a wall into a storey with aggregation */
#40=IFCRELAGGREGATES('6fWx3rTy5B4B5hw6j2LF3C',#5,$,$,#11,(#21));
```

WHY THIS FAILS: `IfcRelAggregates` expresses whole and part decomposition
between object definitions of the same conceptual kind. A physical element
is not a part of a storey in the decomposition sense; it is contained in
it. `IfcRelContainedInSpatialStructure` is the entity the schema and every
MVD expect for that link. Tools that read containment through
`IfcElement.ContainedInStructure` find nothing; the wall is invisible to
spatial navigation and to the storey contents listing.

RIGHT: use `IfcRelContainedInSpatialStructure` to place physical elements
into a spatial level. Reserve `IfcRelAggregates` for spatial-to-spatial
nesting and for element assemblies.

## 3. Containing one element in two spatial structures

WRONG:

```step
#40=IFCRELCONTAINEDINSPATIALSTRUCTURE('6fWx...',#5,$,$,(#21),#11);
#41=IFCRELCONTAINEDINSPATIALSTRUCTURE('7gXy...',#5,$,$,(#21),#12);
```

WHY THIS FAILS: wall `#21` is listed in `RelatedElements` of two
`IfcRelContainedInSpatialStructure` instances. The WR31 rule on that entity
requires an element to be contained at most once. The buildingSMART
validation service flags it, and importers disagree on which storey owns
the wall.

RIGHT: keep exactly one `IfcRelContainedInSpatialStructure` per element.
For a legitimate secondary spatial link (an element spanning two storeys),
add an `IfcRelReferencedInSpatialStructure` instead. The primary
containment stays single.

## 4. Filling an opening straight from the wall to the door

WRONG:

```step
/* skipping the IfcOpeningElement */
#62=IFCRELFILLSELEMENT('5oDE2$CF4K3K4q$5s1UO2L',#5,$,$,#21,#59);
```

WHY THIS FAILS: `IfcRelFillsElement.RelatingOpeningElement` is typed
`IfcOpeningElement`. Wall `#21` is an `IfcWall`, not an `IfcOpeningElement`,
so the instance violates the attribute type. Even where a parser tolerates
it, the door has no opening to fill: the wall geometry is not cut, and the
door floats inside solid wall geometry.

RIGHT: create the void first, then the fill, with the opening between them:

```step
#60=IFCRELVOIDSELEMENT('4nCD...',#5,$,$,#21,#58);   /* wall voids opening */
#62=IFCRELFILLSELEMENT('5oDE...',#5,$,$,#58,#59);   /* opening fills with door */
```

The opening `#58` is the `Related` side of the void and the `Relating`
side of the fill.

## 5. Treating a relationship as a pointer attribute

WRONG (conceptual): editing a wall instance to "add" a property set, or
expecting a `PropertySets` attribute on `IfcWall`.

WHY THIS FAILS: IFC objectifies relationships. `IfcWall` has no forward
attribute for property sets, materials, or containment. Those facts exist
only as separate `IfcRel*` instances. Code that mutates the wall to connect
it produces nothing; code that reads a non-existent forward attribute
returns null.

RIGHT: create or read the relationship instance. To attach a property set,
write an `IfcRelDefinesByProperties`. To read one, follow the wall's
`IsDefinedBy` INVERSE. The participants are never edited to express a
connection.

## 6. Instantiating an abstract relationship supertype

WRONG:

```step
#30=IFCRELDECOMPOSES('5eVw2qSx4A3A4gv5i1KE2B',#5,$,$,#10,(#11));
```

WHY THIS FAILS: `IfcRelationship`, `IfcRelDecomposes`, `IfcRelConnects`,
`IfcRelDefines`, `IfcRelAssigns`, and `IfcRelAssociates` are all declared
`ABSTRACT SUPERTYPE`. The EXPRESS schema states an abstract definition may
not be instantiated. A STEP file holding such an instance fails IFC schema
conformance.

RIGHT: instantiate a concrete subtype: `IfcRelAggregates`, `IfcRelNests`,
`IfcRelContainedInSpatialStructure`, `IfcRelDefinesByProperties`, and so on.

## 7. Using IfcRelNests for the spatial tree

WRONG:

```step
#30=IFCRELNESTS('5eVw2qSx4A3A4gv5i1KE2B',#5,$,$,#10,(#11));
```

WHY THIS FAILS: `IfcRelNests.RelatedObjects` is a `LIST`, which asserts a
meaningful order. The spatial tree is an unordered whole and part
decomposition; the schema and every MVD model it with `IfcRelAggregates`.
Tools reading the spatial structure through aggregation inverses
(`IsDecomposedBy`) miss the nested children entirely.

RIGHT: use `IfcRelAggregates` for the spatial tree and for unordered
assemblies. Reserve `IfcRelNests` for genuinely ordered parts: distribution
ports, ordered cost items, ordered subtasks.

## 8. Putting a type object in RelatedObjects of IfcRelDefinesByType

WRONG:

```step
#52=IFCRELDEFINESBYTYPE('0j$_...',#5,$,$,(#20),#21);
```

WHY THIS FAILS: `IfcRelDefinesByType.RelatedObjects` is typed
`SET [1:?] OF IfcObject`, and `RelatingType` is typed `IfcTypeObject`. Here
the type `#20` sits in `RelatedObjects` and the occurrence `#21` sits in
`RelatingType`: both attributes carry the wrong entity kind. The
type-to-occurrence link is inverted; `IfcObject.IsTypedBy` resolves to
nothing.

RIGHT: `RelatingType` is the single `IfcTypeObject`; `RelatedObjects` is the
set of `IfcObject` occurrences. See `ifc-core-entity-hierarchy` for the
type and occurrence model.

## 9. Self-connecting an element with IfcRelConnectsElements

WRONG:

```step
#70=IFCRELCONNECTSELEMENTS('6pEF...',#5,$,$,$,#21,#21);
```

WHY THIS FAILS: `RelatingElement` and `RelatedElement` are the same
instance `#21`. The WHERE rule `NoSelfReference` on `IfcRelConnectsElements`
states the two shall not be the same instance. The buildingSMART
validation service reports the rule violation.

RIGHT: connect two distinct element instances. A connection of an element
to itself carries no meaning.

## 10. Omitting OwnerHistory on a relationship in IFC2x3

WRONG (IFC2x3):

```step
#30=IFCRELAGGREGATES('5eVw2qSx4A3A4gv5i1KE2B',$,$,$,#10,(#11));
```

WHY THIS FAILS: `OwnerHistory` is inherited from `IfcRoot`. In IFC2x3 it is
MANDATORY on every rooted instance, including every relationship. A `$` in
that slot makes the IFC2x3 file schema-non-conformant.

RIGHT: in IFC2x3, supply a valid `IfcOwnerHistory` reference on every
relationship. In IFC4 and IFC4.3, `OwnerHistory` is optional and `$` is
allowed.
