# Methods : IFC Quantity Entities

Complete verified entity definitions for IFC quantities. All EXPRESS blocks are
quoted verbatim from the IFC4.3.2 specification (ISO 16739-1:2024) unless a version
is stated otherwise. Version notes mark every IFC2x3 / IFC4 / IFC4.3 difference.

## IfcElementQuantity : the quantity container

`IfcElementQuantity` holds the measured quantities of one element. Verified
verbatim (IFC4.3) :

```
ENTITY IfcElementQuantity
 SUBTYPE OF (IfcQuantitySet);
	MethodOfMeasurement : OPTIONAL IfcLabel;
	Quantities : SET [1:?] OF IfcPhysicalQuantity;
 WHERE
	UniqueQuantityNames : IfcUniqueQuantityNames(Quantities);
END_ENTITY;
```

Inherited from `IfcRoot` : `GlobalId` (`IfcGloballyUniqueId`), `OwnerHistory`
(`OPTIONAL IfcOwnerHistory`), `Name` (`OPTIONAL IfcLabel`), `Description`
(`OPTIONAL IfcText`).

- `MethodOfMeasurement` : `OPTIONAL IfcLabel`. The name of the method of
  measurement used to calculate the quantities (for example a national take-off
  standard such as DIN 277).
- `Quantities` : `SET [1:?] OF IfcPhysicalQuantity`. The individual quantities.
  The set is never empty.
- `UniqueQuantityNames` : forbids two members of `Quantities` sharing a `Name`.

The `Name` attribute carries the quantity-set identifier, for example
`Qto_WallBaseQuantities`.

### Supertype chain by version

- IFC4 / IFC4.3 : `IfcElementQuantity` -> `IfcQuantitySet` ->
  `IfcPropertySetDefinition` -> `IfcPropertyDefinition` -> `IfcRoot`.
- IFC2x3 : `IfcElementQuantity` -> `IfcPropertySetDefinition` ->
  `IfcPropertyDefinition` -> `IfcRoot`. There is no `IfcQuantitySet` layer in
  IFC2x3.

### Inverse attribute

`IfcPropertySetDefinition` carries the inverse `DefinesOccurrence : SET [0:?] OF
IfcRelDefinesByProperties FOR RelatingPropertyDefinition` (IFC4+). It is the path
from a quantity set back to the relationships that assign it.

## IfcQuantitySet : abstract supertype (IFC4+)

`IfcQuantitySet` is the abstract supertype of `IfcElementQuantity`, introduced in
IFC4. It is itself a subtype of `IfcPropertySetDefinition`, which is why an
`IfcElementQuantity` is attached to elements with the same `IfcRelDefinesByProperties`
relationship as an `IfcPropertySet`. It adds no attributes of its own.
`IfcQuantitySet` does not exist in IFC2x3.

## IfcPhysicalQuantity : abstract root of all quantities

`IfcPhysicalQuantity` is the abstract supertype of every quantity. It has two
direct subtypes : `IfcPhysicalSimpleQuantity` and `IfcPhysicalComplexQuantity`.

Attributes :

- `Name` : `IfcLabel`, required. The name of the quantity, unique within its
  containing set.
- `Description` : `OPTIONAL IfcText`. A free-text description.

## IfcPhysicalSimpleQuantity : abstract supertype of the single-value quantities

Verified verbatim (IFC4.3) :

```
ENTITY IfcPhysicalSimpleQuantity
 ABSTRACT SUPERTYPE OF (ONEOF
	(IfcQuantityArea
	,IfcQuantityCount
	,IfcQuantityLength
	,IfcQuantityNumber
	,IfcQuantityTime
	,IfcQuantityVolume
	,IfcQuantityWeight))
 SUBTYPE OF (IfcPhysicalQuantity);
	Unit : OPTIONAL IfcNamedUnit;
END_ENTITY;
```

- `Unit` : `OPTIONAL IfcNamedUnit`. If omitted, the project `IfcUnitAssignment`
  supplies the unit for the quantity's measure type. If present, it overrides the
  project unit for this quantity only. `Unit` is an `IfcNamedUnit`, NEVER a generic
  `IfcUnit` : a quantity unit cannot be an `IfcDerivedUnit` or `IfcMonetaryUnit`.

Version note : IFC4.3 lists seven concrete subtypes. IFC2x3 and IFC4 list six,
because `IfcQuantityNumber` is IFC4.3 only.

## The concrete simple quantity subtypes

Each definition below is quoted verbatim (IFC4.3). The attribute order in a STEP
record is the inherited `Name`, `Description`, `Unit`, then the value attribute,
then `Formula`.

### IfcQuantityLength

```
ENTITY IfcQuantityLength
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	LengthValue : IfcLengthMeasure;
	Formula : OPTIONAL IfcLabel;
 WHERE
	WR21 : NOT(EXISTS(SELF\IfcPhysicalSimpleQuantity.Unit)) OR
       (SELF\IfcPhysicalSimpleQuantity.Unit.UnitType = IfcUnitEnum.LENGTHUNIT);
	WR22 : LengthValue >= 0.;
END_ENTITY;
```

### IfcQuantityArea

```
ENTITY IfcQuantityArea
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	AreaValue : IfcAreaMeasure;
	Formula : OPTIONAL IfcLabel;
 WHERE
	WR21 : NOT(EXISTS(SELF\IfcPhysicalSimpleQuantity.Unit)) OR
       (SELF\IfcPhysicalSimpleQuantity.Unit.UnitType = IfcUnitEnum.AREAUNIT);
	WR22 : AreaValue >= 0.;
END_ENTITY;
```

### IfcQuantityVolume

```
ENTITY IfcQuantityVolume
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	VolumeValue : IfcVolumeMeasure;
	Formula : OPTIONAL IfcLabel;
 WHERE
	WR21 : NOT(EXISTS(SELF\IfcPhysicalSimpleQuantity.Unit)) OR
       (SELF\IfcPhysicalSimpleQuantity.Unit.UnitType = IfcUnitEnum.VOLUMEUNIT);
	WR22 : VolumeValue >= 0.;
END_ENTITY;
```

### IfcQuantityWeight

```
ENTITY IfcQuantityWeight
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	WeightValue : IfcMassMeasure;
	Formula : OPTIONAL IfcLabel;
 WHERE
	WR21 : NOT(EXISTS(SELF\IfcPhysicalSimpleQuantity.Unit)) OR
       (SELF\IfcPhysicalSimpleQuantity.Unit.UnitType = IfcUnitEnum.MASSUNIT);
	WR22 : WeightValue >= 0.;
END_ENTITY;
```

The value type is `IfcMassMeasure` and the unit type is `MASSUNIT` : the entity is
named "Weight" but the underlying measure is mass.

### IfcQuantityTime

```
ENTITY IfcQuantityTime
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	TimeValue : IfcTimeMeasure;
	Formula : OPTIONAL IfcLabel;
 WHERE
	WR21 : NOT(EXISTS(SELF\IfcPhysicalSimpleQuantity.Unit)) OR
       (SELF\IfcPhysicalSimpleQuantity.Unit.UnitType = IfcUnitEnum.TIMEUNIT);
	WR22 : TimeValue >= 0.;
END_ENTITY;
```

### IfcQuantityCount

```
ENTITY IfcQuantityCount
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	CountValue : IfcCountMeasure;
	Formula : OPTIONAL IfcLabel;
 WHERE
	WR21 : CountValue >= 0;
END_ENTITY;
```

`IfcQuantityCount` has ONE `WHERE` rule only. There is no unit-type rule because a
count is dimensionless. Use it for whole-item counts.

### IfcQuantityNumber (IFC4.3 only)

```
ENTITY IfcQuantityNumber
 SUBTYPE OF (IfcPhysicalSimpleQuantity);
	NumberValue : IfcNumericMeasure;
	Formula : OPTIONAL IfcLabel;
END_ENTITY;
```

`IfcQuantityNumber` was introduced in **IFC 4.3.0.0**. The official documentation
states it was added so that `IfcQuantityCount` could be strictly constrained to an
integer, with `IfcQuantityNumber` carrying the non-integer dimensionless numeric
case. It has NO `WHERE` rules. NEVER emit it into IFC2x3 or IFC4 output : the
entity does not exist before IFC4.3.

## IfcPhysicalComplexQuantity : grouped quantities

Verified verbatim (IFC4.3) :

```
ENTITY IfcPhysicalComplexQuantity
 SUBTYPE OF (IfcPhysicalQuantity);
	HasQuantities : SET [1:?] OF IfcPhysicalQuantity;
	Discrimination : IfcLabel;
	Quality : OPTIONAL IfcLabel;
	Usage : OPTIONAL IfcLabel;
 WHERE
	NoSelfReference : SIZEOF(QUERY(temp <* HasQuantities | SELF :=: temp)) = 0;
	UniqueQuantityNames : IfcUniqueQuantityNames(HasQuantities);
END_ENTITY;
```

- `HasQuantities` : `SET [1:?] OF IfcPhysicalQuantity`. The child quantities. They
  may be simple or themselves complex.
- `Discrimination` : `IfcLabel`, required. The discriminator that distinguishes the
  group (for example `'layer'`, `'steel bar diameter'`).
- `Quality` : `OPTIONAL IfcLabel`. A quality classifier of the group.
- `Usage` : `OPTIONAL IfcLabel`. How the group is used.
- `NoSelfReference` : forbids the complex quantity containing itself.
- `UniqueQuantityNames` : forbids two children sharing a `Name`.

A complex quantity is an `IfcPhysicalQuantity`, so it can sit directly inside an
`IfcElementQuantity.Quantities` set next to simple quantities.

## Attachment : IfcRelDefinesByProperties

`IfcElementQuantity` is bound to elements by the objectified relationship
`IfcRelDefinesByProperties` (supertype chain `IfcRoot` -> `IfcRelationship` ->
`IfcRelDefines` -> `IfcRelDefinesByProperties`).

- `RelatedObjects` : `SET [1:?] OF IfcObjectDefinition`. The element occurrences
  receiving the quantity set. One quantity set may be shared by several elements.
- `RelatingPropertyDefinition` : `IfcPropertySetDefinitionSelect`. The
  `IfcElementQuantity` being assigned ; it qualifies because `IfcQuantitySet` is an
  `IfcPropertySetDefinition`.
- `WHERE` rule `NoRelatedTypeObject` : `RelatedObjects` MUST NOT contain an
  `IfcTypeObject`. Quantity sets attach to types through the direct
  `HasPropertySets` aggregation on `IfcTypeObject`, populated by
  `IfcRelDefinesByType`, not through `IfcRelDefinesByProperties`.

Version note : in IFC2x3 the relationship's relating attribute is
`RelatingPropertyDefinition : IfcPropertySetDefinition` (a direct entity, not a
select). The select `IfcPropertySetDefinitionSelect` was introduced in IFC4. The
attachment behaviour is identical : an `IfcElementQuantity` qualifies in both.

See `ifc-syntax-property-sets` for the full shared machinery.

## Standardised quantity sets : Qto_

buildingSMART publishes standardised quantity sets with a `Qto_` prefix (IFC4+).
The `Name` of the `IfcElementQuantity` carries the identifier. Verified example,
`Qto_WallBaseQuantities` for `IfcWall` :

| Quantity name | Quantity type |
|---------------|---------------|
| Length, Width, Height | IfcQuantityLength |
| GrossFootprintArea, NetFootprintArea | IfcQuantityArea |
| GrossSideArea, NetSideArea | IfcQuantityArea |
| GrossVolume, NetVolume | IfcQuantityVolume |
| GrossWeight, NetWeight | IfcQuantityWeight |

Parallel sets exist for other element classes (`Qto_SlabBaseQuantities`,
`Qto_BeamBaseQuantities`, `Qto_SpaceBaseQuantities`, and more). Cross-check the
exact quantity names against the specific `Qto_` page before using them.

## Version difference matrix

| Item | IFC2x3 | IFC4 | IFC4.3 |
|------|--------|------|--------|
| `IfcQuantitySet` supertype layer | absent | present | present |
| `IfcElementQuantity` direct supertype | `IfcPropertySetDefinition` | `IfcQuantitySet` | `IfcQuantitySet` |
| `Formula` on simple quantity subtypes | absent | present | present |
| `IfcQuantityNumber` | absent | absent | present (IFC4.3.0.0) |
| Concrete `IfcPhysicalSimpleQuantity` subtypes | 6 | 6 | 7 |
| `IfcRelDefinesByProperties.RelatingPropertyDefinition` | direct entity | `IfcPropertySetDefinitionSelect` | `IfcPropertySetDefinitionSelect` |
| Standardised set naming | implementer agreement, no schema rule | `Qto_` prefix | `Qto_` prefix |
| `IfcQuantityArea` / `Length` / `Volume` / `Weight` / `Time` `WHERE` rules | unique-name and value rules | `WR21` unit-type, `WR22` value `>= 0` | `WR21` unit-type, `WR22` value `>= 0` |

For the IFC2x3 standardised quantity sets there is no schema-level naming rule. The
IFC2x3 `IfcElementQuantity` documentation states that recognisable values for the
`Name` and `MethodOfMeasurement` attributes are agreed upon in further agreement
documents such as implementer agreements. The `Qto_<Class>BaseQuantities` scheme is
an IFC4 formalisation.

## Verified sources

| Entity | URL | Verified |
|--------|-----|----------|
| IfcElementQuantity | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcElementQuantity.htm | 2026-05-20 |
| IfcPhysicalSimpleQuantity | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPhysicalSimpleQuantity.htm | 2026-05-20 |
| IfcPhysicalComplexQuantity | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPhysicalComplexQuantity.htm | 2026-05-20 |
| IfcQuantityLength | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityLength.htm | 2026-05-20 |
| IfcQuantityArea | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityArea.htm | 2026-05-20 |
| IfcQuantityVolume | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityVolume.htm | 2026-05-20 |
| IfcQuantityCount | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityCount.htm | 2026-05-20 |
| IfcQuantityWeight | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityWeight.htm | 2026-05-20 |
| IfcQuantityTime | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityTime.htm | 2026-05-20 |
| IfcQuantityNumber | https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcQuantityNumber.htm | 2026-05-20 |
| Qto_WallBaseQuantities | https://standards.buildingsmart.org/IFC/RELEASE/IFC4/ADD2_TC1/HTML/schema/ifcsharedbldgelements/qset/qto_wallbasequantities.htm | 2026-05-20 |
| IFC2x3 IfcElementQuantity | https://standards.buildingsmart.org/IFC/RELEASE/IFC2x3/TC1/HTML/ifcproductextension/lexical/ifcelementquantity.htm | 2026-05-20 |
