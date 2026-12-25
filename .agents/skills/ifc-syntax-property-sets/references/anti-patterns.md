# IFC Property Sets : Anti-Patterns

Each entry is a real failure mode : the mistake, the schema rule it breaks, why it
fails, and the correct form. All rules verified against the IFC4.3.2 official
specification on 2026-05-20. Applies to IFC2x3, IFC4, IFC4.3.

## 1. Pointing IfcRelDefinesByProperties at a type object

**Mistake** : placing an `IfcWallType` (or any `IfcTypeObject`) in the
`RelatedObjects` set of an `IfcRelDefinesByProperties`.

**Rule broken** : `NoRelatedTypeObject` on `IfcRelDefinesByProperties` :
`SIZEOF(QUERY(... | 'IFC...IFCTYPEOBJECT' IN TYPEOF(Types))) = 0`.

**Why it fails** : `IfcRelDefinesByProperties` is the OCCURRENCE attachment
mechanism. A type object carries its property sets through the direct
`HasPropertySets` aggregation. The `WHERE` rule makes the file schema-invalid.

**Fix** : ALWAYS attach a property set to a type by adding the `IfcPropertySet` to
`IfcTypeObject.HasPropertySets`. ALWAYS use `IfcRelDefinesByProperties` only for
element occurrences.

## 2. Two properties with the same Name in one set

**Mistake** : an `IfcPropertySet` whose `HasProperties` contains two `IfcProperty`
instances both named `FireRating`.

**Rule broken** : `UniquePropertyNames` on `IfcPropertySet` :
`IfcUniquePropertyName(HasProperties)`.

**Why it fails** : a property set is addressed by property `Name`. Two properties
with the same `Name` make the value ambiguous and the file schema-invalid. The same
rule (`WR22`) applies inside an `IfcComplexProperty`.

**Fix** : ALWAYS give every property in one set a distinct `Name`. To carry several
values under one concept, use one `IfcPropertyListValue`, or group them in an
`IfcComplexProperty` with distinct sub-property names.

## 3. An unnamed property set

**Mistake** : creating an `IfcPropertySet` with `Name` left as `$`.

**Rule broken** : `ExistsName` on `IfcPropertySet` : `EXISTS(SELF\IfcRoot.Name)`.

**Why it fails** : `Name` is `OPTIONAL` on `IfcRoot`, but `IfcPropertySet` overrides
that with `ExistsName`, making `Name` mandatory. A reader recognises a set (standard
or custom) by its `Name` ; an unnamed set cannot be matched for type-versus-occurrence
override.

**Fix** : ALWAYS give an `IfcPropertySet` a non-empty `Name` : the exact `Pset_`
identifier for a standardised set, a distinct project prefix for a custom set.

## 4. A custom property set using the reserved Pset_ prefix

**Mistake** : naming a project-specific property set `Pset_AssetTracking`.

**Rule broken** : a naming convention, not a `WHERE` rule : the `Pset_` prefix is
reserved for property sets published in the IFC standard.

**Why it fails** : downstream software treats a `Pset_`-named set as the standard
set, expecting the standard properties and data types. A custom set wearing the
prefix collides with the library, and validation tools flag it.

**Fix** : ALWAYS reserve `Pset_` for standardised property sets. NEVER prefix a
custom set with `Pset_` : use a distinct project or vendor prefix (for example
`ACME_AssetTracking`).

## 5. Repeating a property to store a list of values

**Mistake** : adding `Diameter1`, `Diameter2`, `Diameter3` as three separate
`IfcPropertySingleValue` properties to represent a list of diameters.

**Rule broken** : no `WHERE` rule, but the wrong entity for the data shape.

**Why it fails** : the values form one logical list but are scattered under invented
names. A reader cannot tell they belong together, and the count is fixed by however
many names were invented.

**Fix** : ALWAYS use `IfcPropertyListValue` for an ordered list of same-typed values.
Its `ListValues` holds the whole list under one property `Name`.

## 6. An enumerated value not in its referenced enumeration

**Mistake** : an `IfcPropertyEnumeratedValue` whose `EnumerationValues` contains
`IFCLABEL('REFURBISH')` while its `EnumerationReference` enumeration lists only
`NEW`, `EXISTING`, `DEMOLISH`, `TEMPORARY`.

**Rule broken** : `WR21` on `IfcPropertyEnumeratedValue` : every assigned value must
exist in `EnumerationReference.EnumerationValues`.

**Why it fails** : the point of an enumerated property is a controlled vocabulary.
A value outside the referenced list defeats the control and invalidates the file.

**Fix** : ALWAYS add a new permitted value to the `IfcPropertyEnumeration` first,
then assign it. NEVER assign a value the referenced enumeration does not contain.

## 7. Mixed measure types inside one list, table, or enumeration

**Mistake** : an `IfcPropertyListValue` whose `ListValues` mixes
`IfcPositiveLengthMeasure` and `IfcAreaMeasure` values.

**Rule broken** : `WR31` on `IfcPropertyListValue` (all members one type) ; `WR22` /
`WR23` on `IfcPropertyTableValue` (each column internally one type) ; `WR01` on
`IfcPropertyEnumeration` (all enumeration values one type).

**Why it fails** : a list, a table column, or an enumeration represents one quantity
expressed many times. Mixing measure types makes the unit and meaning undefined.

**Fix** : ALWAYS keep every value in one `ListValues`, one table column, or one
enumeration of a single measure type.

## 8. A complex property that contains itself

**Mistake** : an `IfcComplexProperty` whose `HasProperties` set includes a reference
to the same `IfcComplexProperty` instance.

**Rule broken** : `WR21` on `IfcComplexProperty` :
`SIZEOF(QUERY(temp <* HasProperties | SELF :=: temp)) = 0`.

**Why it fails** : a self-reference creates an infinite nesting loop ; a reader
recursing into sub-properties never terminates. The `WHERE` rule rejects it.

**Fix** : ALWAYS build a finite nesting tree. A complex property MAY contain other
distinct `IfcComplexProperty` instances, NEVER itself.

## 9. Using SetPointValue in an IFC2x3 file

**Mistake** : writing an `IfcPropertyBoundedValue` with a fourth `SetPointValue`
argument in a file declared as IFC2x3 (`FILE_SCHEMA(('IFC2X3'))`).

**Rule broken** : a version mismatch : `SetPointValue` was NEW IN IFC4. In IFC2x3
`IfcPropertyBoundedValue` has only `UpperBoundValue`, `LowerBoundValue`, `Unit`.

**Why it fails** : an IFC2x3 parser expects three attributes on the entity ; a fourth
argument is a parse error against the IFC2x3 schema.

**Fix** : ALWAYS write `IfcPropertyBoundedValue` with three attributes in IFC2x3.
ALWAYS use `SetPointValue` only in IFC4 and IFC4.3 files.

## 10. Confusing Description and Specification across versions

**Mistake** : assuming `IfcProperty`'s second text attribute is always called
`Description`, or always `Specification`.

**Rule broken** : a version difference : the attribute is `Description`
(`OPTIONAL IfcText`) in IFC2x3 and IFC4, and was renamed `Specification`
(`OPTIONAL IfcText`) in IFC4.3.

**Why it fails** : the rename affects schema-aware tooling and any code that
addresses the attribute by name. The STEP positional encoding is unchanged, but
schema validation and named-attribute access break against the wrong schema.

**Fix** : ALWAYS map `IfcProperty`'s second text attribute to `Description` for
IFC2x3 and IFC4, and to `Specification` for IFC4.3.

## 11. Assuming a bare NominalValue number has no unit

**Mistake** : reading `IFCPROPERTYSINGLEVALUE('Length',$,IFCLENGTHMEASURE(3.0),$)`
and treating `3.0` as metres without resolving the unit.

**Rule broken** : no `WHERE` rule, but a misread of the unit-propagation model.

**Why it fails** : the value carries a measure TYPE (`IfcLengthMeasure`), not a unit.
The unit comes from the project `IfcUnitAssignment` (which may declare millimetres),
unless the property's own `Unit` attribute overrides it. Treating `3.0` as metres in
a millimetre project is off by 1000x.

**Fix** : ALWAYS resolve a value's unit : if the property `Unit` is set, that wins ;
otherwise the measure type plus the project `IfcUnitAssignment` give the unit. See
`ifc-syntax-units`.

## 12. Storing a measured quantity as a property

**Mistake** : putting a computed gross wall area into an `IfcPropertySingleValue`
inside an `IfcPropertySet`.

**Rule broken** : no `WHERE` rule, but the wrong container for the data kind.

**Why it fails** : a property carries a descriptive or design attribute (a fire
rating, an `IsExternal` flag). A measured magnitude derived from geometry belongs in
an `IfcElementQuantity` (an `IfcPhysicalSimpleQuantity` such as `IfcQuantityArea`).
Quantity take-off and cost tools look for quantities, not properties, and miss the
value.

**Fix** : ALWAYS put a measured magnitude in an `IfcElementQuantity`. ALWAYS keep
`IfcPropertySet` for descriptive and design properties. See `ifc-syntax-quantities`.

## 13. Mismatched DefiningValues and DefinedValues list lengths

**Mistake** : an `IfcPropertyTableValue` with three `DefiningValues` and two
`DefinedValues`.

**Rule broken** : `WR21` on `IfcPropertyTableValue` :
`SIZEOF(DefiningValues) = SIZEOF(DefinedValues)`.

**Why it fails** : a table value is a row-by-row mapping. Unequal lengths leave a
defining key with no defined value, and the lookup is undefined. The rule rejects it.

**Fix** : ALWAYS write `DefiningValues` and `DefinedValues` as two lists of equal
length, one defined value per defining key.
