# IFC Building Elements : Examples

Worked STEP (ISO 10303-21, the `.ifc` physical file) snippets for building elements
and their relationships. Every entity, attribute order, and rule was verified against
the IFC4.3.2 official specification on 2026-05-20.

Examples use IFC4 / IFC4.3 syntax. `OwnerHistory` is shown as `$` (it is `OPTIONAL`
on `IfcRoot` from IFC4 onward ; it is mandatory in IFC2x3). `ObjectPlacement` and
`Representation` are shown as `$` to keep the focus on the element and its
relationships ; placement and geometry are covered in the `ifc-syntax-geometry-*`
skills. The 22-character GUID strings are illustrative.

STEP attribute order follows entity inheritance : the inherited attributes come
first (oldest supertype first), then the entity's own attributes.

## Example 1 : a wall occurrence with a shared type

An `IfcWall` occurrence, an `IfcWallType`, and the `IfcRelDefinesByType` linking
them.

```
/* the type object : shared by every cavity-wall occurrence */
#10=IFCWALLTYPE('1WallType0AaaaaaaaaaaA',$,'Cavity Wall 300',$,
    $,$,$,$,$,.STANDARD.);

/* two wall occurrences */
#20=IFCWALL('2Wall0001AaaaaaaaaaaaB',$,'Wall-A1',$,$,$,$,$,.STANDARD.);
#21=IFCWALL('3Wall0002AaaaaaaaaaaaC',$,'Wall-A2',$,$,$,$,$,.STANDARD.);

/* the type-to-occurrence link : RelatingType = type, RelatedObjects = occurrences */
#30=IFCRELDEFINESBYTYPE('4WallRel0AaaaaaaaaaaD',$,$,$,(#20,#21),#10);
```

`IFCWALL` attribute order : `GlobalId`, `OwnerHistory`, `Name`, `Description`,
`ObjectType`, `ObjectPlacement`, `Representation`, `Tag`, `PredefinedType`.
`IFCWALLTYPE` order : the four `IfcRoot` attributes, then `ApplicableOccurrence`,
`HasPropertySets`, `RepresentationMaps`, `Tag`, `ElementType`, `PredefinedType`.
`IFCRELDEFINESBYTYPE` order : the four `IfcRoot` attributes, then `RelatedObjects`,
`RelatingType`.

The `CorrectTypeAssigned` rule is satisfied : an `IfcWall` is typed by an
`IfcWallType`.

## Example 2 : placing elements in the spatial structure

Every physical element MUST be contained in exactly one spatial container. Here two
walls are placed in a building storey (`#100`, defined in the spatial structure).

```
#40=IFCRELCONTAINEDINSPATIALSTRUCTURE('5Contain0AaaaaaaaaaE',$,$,$,
    (#20,#21),#100);
```

`IFCRELCONTAINEDINSPATIALSTRUCTURE` order : the four `IfcRoot` attributes, then
`RelatedElements` (a `SET`), `RelatingStructure` (the single container). ALWAYS use
one relationship for many elements in the same storey. See
`ifc-core-spatial-structure` for `#100`.

## Example 3 : the door-in-wall void and fill triad

A door in a wall is THREE relationships. First the void, then the fill.

```
/* the wall */
#20=IFCWALL('2Wall0001AaaaaaaaaaaaB',$,'Wall-A1',$,$,$,$,$,.STANDARD.);

/* step 1 : the opening element (the void itself) */
#50=IFCOPENINGELEMENT('6Opening0AaaaaaaaaaaF',$,'Opening for Door-1',$,
    $,$,$,$,.OPENING.);

/* step 2 : subtract the opening from the wall */
/*          RelatingBuildingElement = wall, RelatedOpeningElement = opening */
#51=IFCRELVOIDSELEMENT('7Voids000AaaaaaaaaaaG',$,$,$,#20,#50);

/* the door */
#60=IFCDOOR('8Door0001AaaaaaaaaaaaH',$,'Door-1',$,$,$,$,$,
    2100.,900.,.DOOR.,.SINGLE_SWING_LEFT.,$);

/* step 3 : fill the opening with the door */
/*          RelatingOpeningElement = opening, RelatedBuildingElement = door */
#61=IFCRELFILLSELEMENT('9Fills000AaaaaaaaaaaaI',$,$,$,#50,#60);

/* the wall, the opening, and the door are each contained separately */
#62=IFCRELCONTAINEDINSPATIALSTRUCTURE('0Contain1AaaaaaaaaaJ',$,$,$,
    (#20,#60),#100);
```

`IFCOPENINGELEMENT` order : the four `IfcRoot` attributes, `ObjectType`,
`ObjectPlacement`, `Representation`, `Tag`, `PredefinedType`.
`IFCRELVOIDSELEMENT` order : the four `IfcRoot` attributes, `RelatingBuildingElement`,
`RelatedOpeningElement`.
`IFCRELFILLSELEMENT` order : the four `IfcRoot` attributes, `RelatingOpeningElement`,
`RelatedBuildingElement`.

The "Relating" anchor reverses : the wall anchors the void, the opening anchors the
fill. NEVER swap them.

## Example 4 : a door's size and operation attributes

```
#60=IFCDOOR('8Door0001AaaaaaaaaaaaH',$,'Door-1',$,$,$,$,$,
    2100.,900.,.DOOR.,.SINGLE_SWING_LEFT.,$);
```

`IFCDOOR` order : the four `IfcRoot` attributes, `ObjectType`, `ObjectPlacement`,
`Representation`, `Tag`, then `OverallHeight` (`2100.`), `OverallWidth` (`900.`),
`PredefinedType` (`.DOOR.`), `OperationType` (`.SINGLE_SWING_LEFT.`),
`UserDefinedOperationType` (`$`).

IFC2x3 form : `IfcDoor` has ONLY `OverallHeight` and `OverallWidth`, so an IFC2x3
door ends after the size attributes :

```
/* IFC2x3 : OwnerHistory is mandatory (#5), no PredefinedType / OperationType */
#60=IFCDOOR('8Door0001AaaaaaaaaaaaH',#5,'Door-1',$,$,$,$,$,2100.,900.);
```

## Example 5 : a window

```
#80=IFCWINDOW('1Window00AaaaaaaaaaaK',$,'Window-1',$,$,$,$,$,
    1500.,1200.,.WINDOW.,.SINGLE_PANEL.,$);
```

`IFCWINDOW` order : the four `IfcRoot` attributes, `ObjectType`, `ObjectPlacement`,
`Representation`, `Tag`, then `OverallHeight`, `OverallWidth`, `PredefinedType`
(`.WINDOW.`), `PartitioningType` (`.SINGLE_PANEL.`), `UserDefinedPartitioningType`
(`$`). A window fills an opening through the same void / fill triad as a door.

## Example 6 : a beam with a PredefinedType

```
#90=IFCBEAM('2Beam0001AaaaaaaaaaaL',$,'Beam-B1',$,$,$,$,'B1',.JOIST.);
```

`IFCBEAM` order : the four `IfcRoot` attributes, `ObjectType`, `ObjectPlacement`,
`Representation`, `Tag` (`'B1'`), `PredefinedType` (`.JOIST.`). The `Tag` is an
occurrence-level serial / position label. `.JOIST.` is a value of `IfcBeamTypeEnum`.

## Example 7 : a USERDEFINED PredefinedType needs ObjectType

When `PredefinedType` is `USERDEFINED`, the `CorrectPredefinedType` rule requires the
inherited `ObjectType` to be set.

```
/* WRONG : USERDEFINED but ObjectType is $ -- breaks CorrectPredefinedType */
#91=IFCBEAM('3BeamBad00AaaaaaaaaaM',$,'Beam-B2',$,$,$,$,$,.USERDEFINED.);

/* CORRECT : ObjectType carries the user's term */
#92=IFCBEAM('4BeamGood0AaaaaaaaaaN',$,'Beam-B2',$,'CompositeTrussBeam',
    $,$,$,.USERDEFINED.);
```

In the correct form the fifth attribute (`ObjectType`) is `'CompositeTrussBeam'`.

## Example 8 : a building element proxy

Use `IfcBuildingElementProxy` ONLY for a real construction element with no matching
concrete entity.

```
#110=IFCBUILDINGELEMENTPROXY('5Proxy000AaaaaaaaaaO',$,'PV-Mount-1',$,
    'SolarPanelMountingBracket',$,$,$,.USERDEFINED.);

#111=IFCRELCONTAINEDINSPATIALSTRUCTURE('6ContainPAaaaaaaaaaP',$,$,$,
    (#110),#100);
```

`PredefinedType` is `.USERDEFINED.`, so `ObjectType` carries
`'SolarPanelMountingBracket'`. NEVER use `IfcBuildingElementProxy` as a spatial or
void placeholder : use `IfcVirtualElement` for that.

## Example 9 : the version rename of the supertype

The element entities are identical across versions ; only the abstract supertype
name differs. A wall is `SUBTYPE OF IfcBuiltElement` in IFC4.3 and
`SUBTYPE OF IfcBuildingElement` in IFC4 and IFC2x3. The STEP instance line for an
`IfcWall` is the same text in IFC4 and IFC4.3 :

```
/* valid in IFC4 and IFC4.3 : the entity name IfcWall is unchanged */
#20=IFCWALL('2Wall0001AaaaaaaaaaaaB',$,'Wall-A1',$,$,$,$,$,.STANDARD.);
```

The rename bites when code or a query walks the supertype : asking for all
`IfcBuildingElement` instances returns nothing in an IFC4.3 file ; the query MUST
ask for `IfcBuiltElement`. ALWAYS branch the supertype name on the file's
`FILE_SCHEMA` header.
