# Examples : IFC Spatial Structure

Verified STEP physical file fragments and traversal patterns for the spatial
structure. Entity names and attribute orders were verified against the official
buildingSMART specification on 2026-05-20. The STEP header is covered by
`ifc-syntax-step-physical-file`; it is shown here only as a valid wrapper.

The `GlobalId` values shown are illustrative 22-character IFC GUIDs. In a real
file each is a stable, unique value (see `ifc-core-entity-hierarchy`).

---

## Example 1 : a minimal spatial tree (IFC4)

A complete Project to Site to Building to Storey to Space tree, wired with one
`IfcRelAggregates` per level. `OwnerHistory` is `$` because it is OPTIONAL in
IFC4. `IfcProject.RepresentationContexts` and `UnitsInContext` are `$` here to
keep the focus on the tree; a real file populates them (see `ifc-syntax-units`
and `ifc-syntax-geometry-placement`).

```
ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('example.ifc','2026-05-20T00:00:00',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
/* context root : NOT a spatial element */
#1=IFCPROJECT('1aBcD2eFgH3iJkL4mNoP5q',$,'Example Project',$,$,$,$,$,$);

/* spatial structure elements */
#10=IFCSITE('2bCdE3fGhI4jKlM5nOpQ6r',$,'Default Site',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);
#20=IFCBUILDING('3cDeF4gHiJ5kLmN6oPqR7s',$,'Office Building',$,$,$,$,$,.ELEMENT.,$,$,$);
#30=IFCBUILDINGSTOREY('0dEfG5hIjK6lMnO7pQrS8t',$,'Ground Floor',$,$,$,$,$,.ELEMENT.,0.);
#40=IFCSPACE('1eFgH6iJkL7mNoP8qRsT9u',$,'Office 101',$,$,$,$,$,.ELEMENT.,$,$);

/* decomposition : IfcRelAggregates wires parent to children */
/* attributes 5 and 6 are RelatingObject (parent) and RelatedObjects (set) */
#100=IFCRELAGGREGATES('2fGhI7jKlM8nOpQ9rStU0v',$,$,$,#1,(#10));
#101=IFCRELAGGREGATES('3gHiJ8kLmN9oPqR0sTuV1w',$,$,$,#10,(#20));
#102=IFCRELAGGREGATES('0hIjK9lMnO0pQrS1tUvW2x',$,$,$,#20,(#30));
#103=IFCRELAGGREGATES('1iJkL0mNoP1qRsT2uVwX3y',$,$,$,#30,(#40));
ENDSEC;
END-ISO-10303-21;
```

Reading the tree : `#1` is the project. `#100` aggregates `#10` (the site)
under `#1`. `#101` aggregates `#20` (the building) under the site, and so on.
Every node from `#10` down satisfies WR41 because each one is the
`RelatedObjects` member of exactly one `IfcRelAggregates`.

---

## Example 2 : contain a physical element in a storey

Once the tree exists, place each physical element into one node with
`IfcRelContainedInSpatialStructure`. Attribute 5 is `RelatedElements` (the
elements), attribute 6 is `RelatingStructure` (the node). The wall instance
`#200` is defined by `ifc-syntax-building-elements`; only the containment
relationship is shown here.

```
/* #200 is an IfcWall, contained in the Ground Floor storey #30 */
#201=IFCRELCONTAINEDINSPATIALSTRUCTURE(
       '2jKlM1nOpQ2rStU3vWxY4z',$,$,$,(#200),#30);
```

One relationship instance carries many elements. To contain a wall, a slab, and
a column in the same storey with a single instance :

```
#202=IFCRELCONTAINEDINSPATIALSTRUCTURE(
       '3kLmN2oPqR3sTuV4wXyZ5a',$,$,$,(#200,#210,#220),#30);
```

---

## Example 3 : an element spanning two storeys

A stair runs from the Ground Floor to the First Floor. It is CONTAINED in one
storey (its primary home) and REFERENCED in the other. NEVER contain it in both.

```
/* #300 is an IfcStair. Primary containment : Ground Floor #30 */
#301=IFCRELCONTAINEDINSPATIALSTRUCTURE(
       '0lMnO3pQrS4tUvW5xYzA6b',$,$,$,(#300),#30);

/* secondary, non-hierarchical reference : First Floor #50 */
#302=IFCRELREFERENCEDINSPATIALSTRUCTURE(
       '1mNoP4qRsT5uVwX6yZaB7c',$,$,$,(#300),#50);
```

The stair now has one `ContainedInStructure` link and one reference link.
Quantity take-off and most viewers follow `ContainedInStructure` only, so the
primary storey choice decides where the stair is counted.

---

## Example 4 : the IFC4.3 facility tree

In IFC4.3 the building-only chain generalises. The wiring (`IfcRelAggregates`,
WR41) is identical; only the node entities change.

```
A building project (IFC4.3) :
  IfcProject
    -> IfcSite
       -> IfcBuilding        (IfcBuilding IS-A IfcFacility)
          -> IfcBuildingStorey
             -> IfcSpace

A road project (IFC4.3) :
  IfcProject
    -> IfcSite
       -> IfcRoad            (a subtype of IfcFacility)
          -> IfcRoadPart     (a subtype of IfcFacilityPart)
             -> IfcSpace
```

Choose the node entity by facility kind : `IfcBuilding` for buildings,
`IfcBridge` / `IfcRoad` / `IfcRailway` / `IfcMarineFacility` for infrastructure.
The `*Part` siblings (`IfcRoadPart`, `IfcBridgePart`, `IfcRailwayPart`,
`IfcMarinePart`, `IfcFacilityPartCommon`) fill the storey-level slot.

---

## Example 5 : traversing the tree when reading a file

To find the storey that contains a given element, follow the element's
`ContainedInStructure` inverse. To walk the tree downward, follow
`IfcRelAggregates` from `IfcProject`.

```
walk_down(node):
    print node
    for rel in node.IsDecomposedBy:          # inverse of IfcRelAggregates
        if rel is IfcRelAggregates:
            for child in rel.RelatedObjects:
                walk_down(child)

containing_storey(element):
    rels = element.ContainedInStructure      # SET [0:1], may be empty
    if rels is empty:
        report "orphan element"              # see anti-patterns.md
    else:
        return rels[0].RelatingStructure
```

`IsDecomposedBy` and `ContainedInStructure` are INVERSE attributes : a parser
populates them by indexing every forward `#id` reference. See
`ifc-impl-reading-parsing` for the two-pass parse that builds these indexes.

---

## Example 6 : CompositionType on a building complex

A campus modelled as several buildings under one complex node sets
`CompositionType` to `.COMPLEX.` on the aggregating node and `.ELEMENT.` on each
ordinary building.

```
/* a building-complex node aggregating two ordinary buildings */
#400=IFCBUILDING('2nOpQ5rStU6vWxY7zAbC8d',$,'Campus',$,$,$,$,$,.COMPLEX.,$,$,$);
#410=IFCBUILDING('3oPqR6sTuV7wXyZ8aBcD9e',$,'Block A',$,$,$,$,$,.ELEMENT.,$,$,$);
#420=IFCBUILDING('0pQrS7tUvW8xYzA9bCdE0f',$,'Block B',$,$,$,$,$,.ELEMENT.,$,$,$);
#430=IFCRELAGGREGATES('1qRsT8uVwX9yZaB0cDeF1g',$,$,$,#400,(#410,#420));
```

In IFC2x3 `CompositionType` is mandatory, so it can never be `$`. In IFC4 and
IFC4.3 it is optional, but setting `.ELEMENT.` explicitly stays best practice.
