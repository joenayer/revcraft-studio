# Examples : IFC Relationships

Verified STEP physical file instances for the `IfcRelationship` family.
Every snippet uses IFC4.3 attribute order; the order is identical in IFC4
and IFC2x3 for these entities unless a version note says otherwise. `$`
marks an unset optional attribute. Entity reference numbers (`#21`) are
illustrative.

Shared context for the examples below:

```step
#1=IFCPROJECT('0YvctVUKr0kugbFTf53O9L',#5,'Project',$,$,$,$,(#7),#6);
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,1700000000);
#10=IFCBUILDING('1aRq8mNt0X9y0cr1e7GA8z',#5,'Building',$,$,$,$,$,.ELEMENT.,$,$,$);
#11=IFCBUILDINGSTOREY('2bSt9nPu1Y0z1ds2f8HB9$',#5,'Level 0',$,$,$,$,$,.ELEMENT.,0.);
#21=IFCWALL('3cTu0oQv2Z1$2et3g9IC0_',#5,'Wall-001',$,$,#18,#19,'A-1',.SOLIDWALL.);
#22=IFCWALL('4dUv1pRw3$2$3fu4h0JD1A',#5,'Wall-002',$,$,#28,#29,'A-2',.SOLIDWALL.);
```

## Example 1 : aggregate storeys into a building

The whole goes on `RelatingObject`, the parts on `RelatedObjects`.

```step
#30=IFCRELAGGREGATES(
  '5eVw2qSx4A3A4gv5i1KE2B',
  #5,
  $,
  $,
  #10,                       /* RelatingObject : the IfcBuilding */
  (#11)                      /* RelatedObjects : the IfcBuildingStorey set */
);
```

The spatial tree ALWAYS uses `IfcRelAggregates`. The same pattern attaches
the building to the site and the site to the project.

## Example 2 : contain walls in a storey

`RelatedElements` comes first, `RelatingStructure` second.

```step
#40=IFCRELCONTAINEDINSPATIALSTRUCTURE(
  '6fWx3rTy5B4B5hw6j2LF3C',
  #5,
  'Level 0 contents',
  $,
  (#21,#22),                 /* RelatedElements : the two IfcWall occurrences */
  #11                        /* RelatingStructure : the IfcBuildingStorey */
);
```

Each wall appears in `RelatedElements` of exactly one such relationship.

## Example 3 : attach a property set to two walls

```step
#46=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);
#48=IFCPROPERTYSET('7gXy4sUz6C5C6ix7k3MG4D',#5,'Pset_WallCommon',$,(#46));
#50=IFCRELDEFINESBYPROPERTIES(
  '8hYz5tV$7D6D7jy8l4NH5E',
  #5,
  $,
  $,
  (#21,#22),                 /* RelatedObjects : the elements */
  #48                        /* RelatingPropertyDefinition : the IfcPropertySet */
);
```

One `IfcRelDefinesByProperties` serves many objects. To read the set back,
follow `wall.IsDefinedBy` and read `RelatingPropertyDefinition`.

## Example 4 : link occurrences to a wall type

```step
#20=IFCWALLTYPE('9iZ$6uW_8E7E8kz9m5OI6F',#5,'WT-200',$,$,$,$,$,$,.SOLIDWALL.);
#52=IFCRELDEFINESBYTYPE(
  '0j$_7vXA9F8F9l$0n6PJ7G',
  #5,
  $,
  $,
  (#21,#22),                 /* RelatedObjects : the IfcWall occurrences */
  #20                        /* RelatingType : the IfcWallType */
);
```

`RelatedObjects` holds occurrences only. The type `#20` is reached through
`RelatingType`, never listed among `RelatedObjects`.

## Example 5 : associate a material with elements

```step
#53=IFCMATERIAL('Concrete C30/37',$,'Concrete');
#54=IFCRELASSOCIATESMATERIAL(
  '1k$A8wYB0G9G0m$1o7QK8H',
  #5,
  $,
  $,
  (#21,#22),                 /* RelatedObjects : the elements */
  #53                        /* RelatingMaterial : the IfcMaterial */
);
```

`RelatingMaterial` also accepts a layer set, a profile set, or a
constituent set. See `ifc-syntax-materials`.

## Example 6 : the door-in-wall void then fill

Two relationships in order: void first, then fill. The opening `#58` is
created by the void and consumed by the fill.

```step
#58=IFCOPENINGELEMENT('2lAB9xZC1H0H1n$2p8RL9I',#5,'Opening-D1',$,$,#56,#57,$,.OPENING.);
#59=IFCDOOR('3mBC0yAD2I1I2o$3q9SM0J',#5,'Door-D1',$,$,#66,#67,'D-1',2100.,900.,$,$,$);

/* step 1 : the wall voids the opening */
#60=IFCRELVOIDSELEMENT(
  '4nCD1zBE3J2J3p$4r0TN1K',
  #5,
  $,
  $,
  #21,                       /* RelatingBuildingElement : the IfcWall */
  #58                        /* RelatedOpeningElement : the IfcOpeningElement */
);

/* step 2 : the opening is filled by the door */
#62=IFCRELFILLSELEMENT(
  '5oDE2$CF4K3K4q$5s1UO2L',
  #5,
  $,
  $,
  #58,                       /* RelatingOpeningElement : the same IfcOpeningElement */
  #59                        /* RelatedBuildingElement : the IfcDoor */
);
```

The anchor reverses: the wall is the `Relating` side of the void; the
opening is the `Relating` side of the fill. The window case is identical
with `IfcWindow` in place of `IfcDoor`.

## Example 7 : connect two walls at a corner

`IfcRelConnectsPathElements` adds priorities and connection types after the
inherited `IfcRelConnectsElements` attributes.

```step
#70=IFCRELCONNECTSPATHELEMENTS(
  '6pEF3ADG5L4L5r$6t2VP3M',
  #5,
  $,
  $,
  $,                         /* ConnectionGeometry (optional) */
  #21,                       /* RelatingElement : Wall-001 */
  #22,                       /* RelatedElement  : Wall-002 */
  (0),                       /* RelatingPriorities */
  (0),                       /* RelatedPriorities  */
  .ATEND.,                   /* RelatedConnectionType  */
  .ATSTART.                  /* RelatingConnectionType */
);
```

`RelatingElement` and `RelatedElement` must be different instances
(WHERE rule `NoSelfReference`). `RelatedConnectionType` precedes
`RelatingConnectionType` in the declared order.

## Example 8 : a space boundary

```step
#23=IFCSPACE('7qFG4BEH6M5M6s$7u3WQ4N',#5,'Office 1',$,$,#88,#89,$,.ELEMENT.,.INTERNAL.,$);
#80=IFCRELSPACEBOUNDARY(
  '8rGH5CFI7N6N7t$8v4XR5O',
  #5,
  $,
  $,
  #23,                       /* RelatingSpace : the IfcSpace */
  #21,                       /* RelatedBuildingElement : the bounding IfcWall */
  $,                         /* ConnectionGeometry (optional) */
  .PHYSICAL.,                /* PhysicalOrVirtualBoundary */
  .INTERNAL.                 /* InternalOrExternalBoundary */
);
```

For energy analysis use `IfcRelSpaceBoundary2ndLevel` instead, which adds
`CorrespondingBoundary`.

## Example 9 : group elements into a system

`IfcRelAssignsToGroup` collects objects under an `IfcGroup` or `IfcSystem`.

```step
#90=IFCSYSTEM('9sHI6DGJ8O7O8u$9w5YS6P',#5,'Heating system',$,$);
#92=IFCRELASSIGNSTOGROUP(
  '0tIJ7EHK9P8P9v$0x6ZT7Q',
  #5,
  $,
  $,
  (#21,#22),                 /* RelatedObjects */
  $,                         /* RelatedObjectsType (optional) */
  #90                        /* RelatingGroup */
);
```

The `IfcSystem` is also declared into the project context with
`IfcRelDeclares` or aggregated under the relevant spatial element; the
grouping itself stays in `IfcRelAssignsToGroup`.
