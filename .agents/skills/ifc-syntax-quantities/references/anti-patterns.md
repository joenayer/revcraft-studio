# Anti-Patterns : IFC Quantities

Each entry is a concrete failure mode, the rule it breaks, and the correct form.
Every rule cited is verified against the official IFC specification.

## 1. Putting a measured magnitude in a property set

**Wrong** : storing a wall's net volume as an `IfcPropertySingleValue` named
`NetVolume` inside an `IfcPropertySet`.

**Why it fails** : a measured magnitude belongs in an `IfcElementQuantity`, not an
`IfcPropertySet`. The two containers are read by different consumers : a quantity
take-off or cost tool scans `IfcElementQuantity` containers and never looks inside
property sets. A volume hidden in a `Pset_` is invisible to take-off, even though
the file is technically schema-valid.

**Correct** : use `IfcQuantityVolume` inside an `IfcElementQuantity`. Reserve
`IfcPropertySet` for descriptive and design attributes (fire rating, `IsExternal`,
load-bearing flag).

## 2. Putting a descriptive attribute in a quantity set

**Wrong** : storing a fire rating or a material name as a quantity.

**Why it fails** : the seven `IfcPhysicalSimpleQuantity` subtypes carry only
measured magnitudes (length, area, volume, count, weight, time, number). A fire
rating is a classification of behaviour, not a measurement. There is no quantity
subtype that fits, and forcing one misrepresents the data.

**Correct** : descriptive attributes go in an `IfcPropertySet`. See
`ifc-syntax-property-sets`.

## 3. A unit of the wrong type on a measured quantity

**Wrong** :

```
#10=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#11=IFCQUANTITYAREA('NetSideArea',$,#10,14.4,$);
```

**Why it fails** : the `WR21` rule on `IfcQuantityArea` requires that, if a `Unit`
is present, `Unit.UnitType = IfcUnitEnum.AREAUNIT`. A length unit on an area
quantity breaks `WR21` and the file fails schema validation. Each measured subtype
has its own `WR21` : `LENGTHUNIT` for `IfcQuantityLength`, `AREAUNIT` for
`IfcQuantityArea`, `VOLUMEUNIT` for `IfcQuantityVolume`, `MASSUNIT` for
`IfcQuantityWeight`, `TIMEUNIT` for `IfcQuantityTime`.

**Correct** : leave `Unit` ($) unset to inherit the project `IfcUnitAssignment`, or
set it to an `IfcNamedUnit` whose `UnitType` matches the quantity kind.

## 4. A negative quantity value

**Wrong** : `#11=IFCQUANTITYVOLUME('NetVolume',$,$,-4.32,$);`

**Why it fails** : the `WR22` rule on every measured subtype (`Length`, `Area`,
`Volume`, `Weight`, `Time`) requires the value to be `>= 0`. `IfcQuantityCount` has
the equivalent `WR21 : CountValue >= 0`. A negative magnitude is schema-invalid.

**Correct** : compute the magnitude as a non-negative number. A geometric
subtraction that produces a negative net volume is a modelling error upstream, not
something to encode as a negative quantity.

## 5. Attaching a quantity set to a type with IfcRelDefinesByProperties

**Wrong** : an `IfcRelDefinesByProperties` whose `RelatedObjects` contains an
`IfcWallType`.

**Why it fails** : the `NoRelatedTypeObject` rule on `IfcRelDefinesByProperties`
forbids `RelatedObjects` from containing an `IfcTypeObject`. Quantity sets attach
to types through a different mechanism.

**Correct** : attach the `IfcElementQuantity` to element **occurrences** with
`IfcRelDefinesByProperties`. For type-level quantity sets, add the
`IfcElementQuantity` to the `IfcTypeObject.HasPropertySets` aggregation, populated
through `IfcRelDefinesByType`. See `ifc-syntax-property-sets`.

## 6. Duplicate quantity names in one set

**Wrong** : two `IfcQuantityArea` instances both named `NetSideArea` in one
`IfcElementQuantity.Quantities` set.

**Why it fails** : the `UniqueQuantityNames` rule on `IfcElementQuantity` (and the
same rule on `IfcPhysicalComplexQuantity.HasQuantities`) forbids two members of one
set sharing a `Name`. A reader keying quantities by name cannot disambiguate them.

**Correct** : give every quantity in one set a unique `Name`. To report the same
quantity kind for several parts (per layer, per region), group them under
`IfcPhysicalComplexQuantity` instances : the uniqueness rule then applies inside
each group separately, so the name may repeat across sibling groups.

## 7. Emitting IfcQuantityNumber into IFC2x3 or IFC4

**Wrong** : writing an `IfcQuantityNumber` record into a file declared as IFC2x3 or
IFC4.

**Why it fails** : `IfcQuantityNumber` was introduced in IFC 4.3.0.0. It does not
exist in the IFC2x3 or IFC4 schemas. A parser validating against those schemas
rejects the unknown entity.

**Correct** : when targeting IFC2x3 or IFC4, use `IfcQuantityCount` for any
dimensionless numeric. `IfcQuantityNumber` is valid only in IFC4.3 output.

## 8. Confusing IfcQuantityCount with IfcQuantityNumber

**Wrong** : using `IfcQuantityNumber` for a whole-item count, or `IfcQuantityCount`
for a non-integer dimensionless value.

**Why it fails** : `IfcQuantityCount` is intended for whole-item counts (number of
bars, panels, fixtures). `IfcQuantityNumber` was added in IFC4.3 so that
`IfcQuantityCount` could be strictly constrained to an integer, with
`IfcQuantityNumber` carrying the non-integer dimensionless case. Swapping them
misrepresents the data type.

**Correct** : a whole-item count is `IfcQuantityCount`. A dimensionless numeric
that is not a count is `IfcQuantityNumber` (IFC4.3 only).

## 9. Reusing the Qto_ prefix for a custom quantity set

**Wrong** : naming a project-specific quantity set `Qto_MyCustomQuantities`, or
giving `Qto_WallBaseQuantities` quantities it does not define.

**Why it fails** : the `Qto_` prefix is reserved for the standardised quantity sets
published by buildingSMART. A custom set wearing a `Qto_` name collides with the
standard library and misleads any reader that resolves the set against the
published definition.

**Correct** : use the exact published `Qto_` name only when the standardised set
fits. For project-specific quantities, choose a name without the `Qto_` prefix.

## 10. Assuming a bare quantity value is in a known unit

**Wrong** : reading `AreaValue 14.4` and treating it as 14.4 square metres without
resolving the unit.

**Why it fails** : `IfcPhysicalSimpleQuantity.Unit` is optional. When it is unset
the unit comes from the project `IfcUnitAssignment`, which may declare square
millimetres or square feet. The number alone is unit-agnostic.

**Correct** : resolve every quantity's unit : use its `Unit` attribute if set,
otherwise look up the `IfcUnitAssignment` entry for the quantity's measure type.
See `ifc-syntax-units` for the resolution chain.

## 11. Setting the IFC2x3 supertype or Formula attribute wrongly

**Wrong** : authoring an IFC2x3 file and treating `IfcElementQuantity` as an
`IfcQuantitySet`, or writing a `Formula` value on an IFC2x3 quantity.

**Why it fails** : `IfcQuantitySet` was introduced in IFC4 ; in IFC2x3
`IfcElementQuantity` is a direct subtype of `IfcPropertySetDefinition`. The
`Formula` attribute on the simple quantity subtypes was also added in IFC4. Neither
exists in the IFC2x3 schema.

**Correct** : version-check before writing. In IFC2x3, `IfcElementQuantity` has no
`IfcQuantitySet` layer and the quantity subtypes have no `Formula` attribute. The
`Qto_` naming convention is likewise IFC4+ ; IFC2x3 names are by implementer
agreement.
