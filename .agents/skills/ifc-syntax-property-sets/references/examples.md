# IFC Property Sets : Examples

Worked STEP (ISO 10303-21, the `.ifc` physical file) snippets for the property-set
machinery. Every entity, attribute order, and rule shown was verified against the
IFC4.3.2 official specification on 2026-05-20.

Examples use IFC4 / IFC4.3 syntax. `OwnerHistory` is shown as `$` (it is `OPTIONAL`
on `IfcRoot` from IFC4 onward). In an IFC2x3 file `OwnerHistory` is mandatory and the
second text attribute of `IfcProperty` is `Description`, not `Specification`. The
22-character GUID strings are illustrative.

STEP attribute order follows the entity inheritance : an instance lists the inherited
attributes first (oldest supertype first), then the entity's own attributes.

## Example 1 : a standardised property set on a wall occurrence

Attach `Pset_WallCommon` to one `IfcWall` occurrence (`#50`).

```
/* the wall occurrence (geometry omitted) */
#50=IFCWALL('1aBcDeFgHiJkLmNoPqRsT0',$,'Wall-A12',$,$,#60,#70,$,$);

/* two single-value properties */
#101=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);
#102=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('REI 60'),$);

/* the property set container : Name is the exact Pset_ identifier */
#100=IFCPROPERTYSET('2bCdEfGhIjKlMnOpQrStU1',$,'Pset_WallCommon',$,(#101,#102));

/* the relationship binding the set to the occurrence */
#200=IFCRELDEFINESBYPROPERTIES('3cDeFgHiJkLmNoPqRsTuV2',$,$,$,(#50),#100);
```

`IFCPROPERTYSINGLEVALUE` attribute order : `Name`, `Specification`, `NominalValue`,
`Unit`. `IsExternal` has no `Unit` because `IfcBoolean` carries no unit.
`IFCPROPERTYSET` order : `GlobalId`, `OwnerHistory`, `Name`, `Description`,
`HasProperties`. `IFCRELDEFINESBYPROPERTIES` order : `GlobalId`, `OwnerHistory`,
`Name`, `Description`, `RelatedObjects`, `RelatingPropertyDefinition`.

## Example 2 : one shared property set on many occurrences

`RelatedObjects` is a `SET [1:?]`. ALWAYS use one relationship for a set shared by
many occurrences instead of one relationship per element.

```
#100=IFCPROPERTYSET('2bCdEfGhIjKlMnOpQrStU1',$,'Pset_WallCommon',$,(#101,#102));

/* one relationship, three walls */
#200=IFCRELDEFINESBYPROPERTIES('3cDeFgHiJkLmNoPqRsTuV2',$,$,$,
     (#50,#51,#52),#100);
```

## Example 3 : a property with an explicit unit override

A property whose value uses a unit different from the project default carries an
explicit `Unit`. Here a length is stated in millimetres regardless of the project
length unit.

```
/* a millimetre unit : METRE with the MILLI prefix */
#80=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);

#103=IFCPROPERTYSINGLEVALUE('Thickness',$,IFCPOSITIVELENGTHMEASURE(200.),#80);
```

When `Unit` is `$` the value's unit is resolved from its measure type through the
project `IfcUnitAssignment`. See `ifc-syntax-units`.

## Example 4 : an enumerated-value property

A value drawn from a controlled vocabulary. The permitted values live in a separate
`IfcPropertyEnumeration` referenced by `EnumerationReference`.

```
/* the reusable enumeration of permitted values */
#110=IFCPROPERTYENUMERATION('PEnum_ElementStatus',
     (IFCLABEL('NEW'),IFCLABEL('EXISTING'),IFCLABEL('DEMOLISH'),IFCLABEL('TEMPORARY')),$);

/* the property : its value must exist in #110 (rule WR21) */
#104=IFCPROPERTYENUMERATEDVALUE('Status',$,(IFCLABEL('NEW')),#110);
```

`IFCPROPERTYENUMERATEDVALUE` order : `Name`, `Specification`, `EnumerationValues`
(a list), `EnumerationReference`. `IFCPROPERTYENUMERATION` order : `Name`,
`EnumerationValues`, `Unit`. NEVER put a value in `EnumerationValues` that is not in
the referenced enumeration : `WR21` rejects the file.

## Example 5 : a bounded-value property

An interval. `IFCPROPERTYBOUNDEDVALUE` order : `Name`, `Specification`,
`UpperBoundValue`, `LowerBoundValue`, `Unit`, `SetPointValue`.

```
#105=IFCPROPERTYBOUNDEDVALUE('WorkingTemperature',$,
     IFCTHERMODYNAMICTEMPERATUREMEASURE(313.15),
     IFCTHERMODYNAMICTEMPERATUREMEASURE(283.15),$,
     IFCTHERMODYNAMICTEMPERATUREMEASURE(293.15));
```

The upper bound is `313.15`, the lower bound `283.15`, the set point `293.15`. An
omitted bound (`$`) denotes an open interval. `SetPointValue` is the last attribute :
it is NEW IN IFC4. In an IFC2x3 file the entity has no `SetPointValue` attribute, so
the IFC2x3 form ends after `Unit` :

```
/* IFC2x3 form : no SetPointValue */
#105=IFCPROPERTYBOUNDEDVALUE('WorkingTemperature',$,
     IFCTHERMODYNAMICTEMPERATUREMEASURE(313.15),
     IFCTHERMODYNAMICTEMPERATUREMEASURE(283.15),$);
```

## Example 6 : a list-value property

An ordered list ; all members share one data type (rule `WR31`). `IFCPROPERTYLISTVALUE`
order : `Name`, `Specification`, `ListValues`, `Unit`.

```
#106=IFCPROPERTYLISTVALUE('AvailableDiameters',$,
     (IFCPOSITIVELENGTHMEASURE(50.),IFCPOSITIVELENGTHMEASURE(75.),
      IFCPOSITIVELENGTHMEASURE(100.)),$);
```

## Example 7 : a table-value property

A two-column lookup table. `IFCPROPERTYTABLEVALUE` order : `Name`, `Specification`,
`DefiningValues`, `DefinedValues`, `Expression`, `DefiningUnit`, `DefinedUnit`,
`CurveInterpolation`. The two value lists must be the same length (`WR21`).

```
#107=IFCPROPERTYTABLEVALUE('LoadDeflection',$,
     (IFCFORCEMEASURE(0.),IFCFORCEMEASURE(5000.),IFCFORCEMEASURE(10000.)),
     (IFCLENGTHMEASURE(0.),IFCLENGTHMEASURE(0.001),IFCLENGTHMEASURE(0.0025)),
     $,$,$,$);
```

## Example 8 : a reference-value property

The value IS a resource-level entity. `IFCPROPERTYREFERENCEVALUE` order : `Name`,
`Specification`, `UsageName`, `PropertyReference`. The reference must be one of the
nine `IfcObjectReferenceSelect` entities.

```
/* the resource entity used as the value */
#120=IFCORGANIZATION($,'ACME Structural Steel',$,$,$);

#108=IFCPROPERTYREFERENCEVALUE('Manufacturer',$,'SupplierOrganization',#120);
```

## Example 9 : a complex (nested) property

`IfcComplexProperty` groups sub-properties. `IFCCOMPLEXPROPERTY` order : `Name`,
`Specification`, `UsageName`, `HasProperties`. Sub-property names must be unique
(`WR22`).

```
/* the sub-properties of the outer glazing pane */
#130=IFCPROPERTYSINGLEVALUE('GlassThickness',$,IFCPOSITIVELENGTHMEASURE(6.),$);
#131=IFCPROPERTYSINGLEVALUE('GlassColor',$,IFCLABEL('Clear'),$);

/* the complex property : a named group */
#129=IFCCOMPLEXPROPERTY('OuterPane',$,'GlazingPane',(#130,#131));

/* the complex property sits inside a normal property set */
#100=IFCPROPERTYSET('4dEfGhIjKlMnOpQrStUvW3',$,'Pset_DoubleGlazing',$,(#129));
#200=IFCRELDEFINESBYPROPERTIES('5eFgHiJkLmNoPqRsTuVwX4',$,$,$,(#55),#100);
```

A complex property may itself contain a further `IfcComplexProperty` for deeper
nesting. It NEVER contains itself : `WR21` forbids it.

## Example 10 : a property set on a type object

A type object carries its property sets through the direct `HasPropertySets`
aggregation, NOT through `IfcRelDefinesByProperties`.

```
/* the property set */
#140=IFCPROPERTYSINGLEVALUE('IsExternal',$,IFCBOOLEAN(.T.),$);
#141=IFCPROPERTYSET('6fGhIjKlMnOpQrStUvWxY5',$,'Pset_WallCommon',$,(#140));

/* the wall type : HasPropertySets holds #141 directly */
#300=IFCWALLTYPE('7gHiJkLmNoPqRsTuVwXyZ6',$,'ExteriorWall-200',$,$,$,
     (#141),$,$,.STANDARD.);

/* IfcRelDefinesByType binds the type to its occurrences */
#310=IFCRELDEFINESBYTYPE('8hIjKlMnOpQrStUvWxYzA7',$,$,$,(#50,#51),#300);
```

`IFCWALLTYPE` carries `HasPropertySets` as the attribute after `RepresentationMaps`.
The occurrences `#50` and `#51` inherit `Pset_WallCommon` from the type as a default.
An occurrence-level `Pset_WallCommon` on `#50` would OVERRIDE the type values on any
property with a matching `Name`. See `ifc-impl-property-extraction`.

## Example 11 : a custom (project-specific) property set

A custom property set MUST NOT use the reserved `Pset_` prefix.

```
#150=IFCPROPERTYSINGLEVALUE('AssetTag',$,IFCIDENTIFIER('AT-00471'),$);
#151=IFCPROPERTYSINGLEVALUE('InstalledBy',$,IFCLABEL('Subcontractor B'),$);

/* custom Name : a project prefix, NEVER Pset_ */
#152=IFCPROPERTYSET('9iJkLmNoPqRsTuVwXyZaB8',$,'ACME_AssetTracking',$,(#150,#151));
#250=IFCRELDEFINESBYPROPERTIES('0jKlMnOpQrStUvWxYzAbC9',$,$,$,(#50),#152);
```

ALWAYS choose a distinct project or vendor prefix (here `ACME_`) for a custom
property set. NEVER name it `Pset_AssetTracking` : the `Pset_` prefix is reserved for
the standardised library and the custom set would collide with it.

## Reading back : resolve an element's properties

To collect the effective properties of an occurrence :

1. Follow the occurrence inverse `IsDefinedBy` to each `IfcRelDefinesByProperties`,
   then `RelatingPropertyDefinition` to each `IfcPropertySet`.
2. Follow the occurrence inverse `IsTypedBy` to the `IfcRelDefinesByType`, then
   `RelatingType` to the `IfcTypeObject`, and read its `HasPropertySets`.
3. Match property sets by `Name`, then properties by `Name` : the occurrence value
   WINS over the type value on a name collision.

The full resolution algorithm is the subject of `ifc-impl-property-extraction`.
