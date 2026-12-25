# IFC Property Sets : Methods Reference

Complete verified entity definitions for the property-set machinery. Every EXPRESS
block below was verified via WebFetch against the IFC4.3.2 official HTML specification
on 2026-05-20. Version-specific notes mark IFC2x3 and IFC4 differences.

Applies to IFC2x3, IFC4, IFC4.3.

## Containers and relationships

### IfcPropertySet

```
ENTITY IfcPropertySet
 SUBTYPE OF (IfcPropertySetDefinition);
	HasProperties : SET [1:?] OF IfcProperty;
 WHERE
	ExistsName : EXISTS(SELF\IfcRoot.Name);
	UniquePropertyNames : IfcUniquePropertyName(HasProperties);
END_ENTITY;
```

- Supertype chain : `IfcRoot` to `IfcPropertyDefinition` to `IfcPropertySetDefinition`
  to `IfcPropertySet`.
- Inherited `IfcRoot` attributes : `GlobalId` (`IfcGloballyUniqueId`), `OwnerHistory`
  (`OPTIONAL IfcOwnerHistory`), `Name` (`OPTIONAL IfcLabel`), `Description`
  (`OPTIONAL IfcText`). The `ExistsName` rule makes `Name` effectively mandatory for
  `IfcPropertySet`.
- `HasProperties` : `SET [1:?] OF IfcProperty` : the contained properties.
- `UniquePropertyNames` rejects two contained properties with the same `Name`.

### IfcPropertySetDefinition

Abstract supertype of `IfcPropertySet`, `IfcPreDefinedPropertySet`, and
`IfcQuantitySet` (the supertype of `IfcElementQuantity`). Because a quantity set is
an `IfcPropertySetDefinition`, an `IfcElementQuantity` is attached by the SAME
`IfcRelDefinesByProperties` relationship as a property set. It carries the inverse
attributes `HasContext` and `DefinesType` / `IsDefinedBy` / `DefinesOccurrence`
linking it back to templates, type objects, and the defining relationship.

### IfcRelDefinesByProperties

```
ENTITY IfcRelDefinesByProperties
 SUBTYPE OF (IfcRelDefines);
	RelatedObjects : SET [1:?] OF IfcObjectDefinition;
	RelatingPropertyDefinition : IfcPropertySetDefinitionSelect;
 WHERE
	NoRelatedTypeObject : SIZEOF(QUERY(Types <* SELF\IfcRelDefinesByProperties.RelatedObjects |
	'IFC4X3_DEV.IFCTYPEOBJECT' IN TYPEOF(Types))) = 0;
END_ENTITY;
```

- Supertype chain : `IfcRoot` to `IfcRelationship` to `IfcRelDefines` to
  `IfcRelDefinesByProperties`.
- `RelatedObjects` : `SET [1:?] OF IfcObjectDefinition` : the objects receiving the
  property set definition. One relationship can serve many objects.
- `RelatingPropertyDefinition` : `IfcPropertySetDefinitionSelect` : an
  `IfcPropertySet` or an `IfcElementQuantity`.
- `NoRelatedTypeObject` forbids any `IfcTypeObject` instance in `RelatedObjects`.
- IFC2x3 note : in IFC2x3 `RelatedObjects` was `SET [1:?] OF IfcObject` and the
  attribute pair carried the historical `WR21` constraint. The mechanism is
  functionally identical : occurrences only, never types.

### Type-object attachment : HasPropertySets

A property set is attached to a type object NOT through `IfcRelDefinesByProperties`
but through the direct aggregation attribute `HasPropertySets` on `IfcTypeObject` :

```
ENTITY IfcTypeObject
 ...
	HasPropertySets : OPTIONAL SET [1:?] OF IfcPropertySetDefinition;
 ...
END_ENTITY;
```

`IfcRelDefinesByType` then binds the type to its occurrences. The occurrences inherit
the type's property sets as defaults. See `ifc-core-entity-hierarchy`.

## The IfcProperty tree

### IfcProperty

```
ENTITY IfcProperty
 ABSTRACT SUPERTYPE OF (ONEOF
	(IfcComplexProperty
	,IfcSimpleProperty))
 SUBTYPE OF (IfcPropertyAbstraction);
	Name : IfcIdentifier;
	Specification : OPTIONAL IfcText;
 INVERSE
	PartOfPset : SET [0:?] OF IfcPropertySet FOR HasProperties;
	PropertyForDependance : SET [0:?] OF IfcPropertyDependencyRelationship FOR DependingProperty;
	PropertyDependsOn : SET [0:?] OF IfcPropertyDependencyRelationship FOR DependantProperty;
	PartOfComplex : SET [0:?] OF IfcComplexProperty FOR HasProperties;
	HasConstraints : SET [0:?] OF IfcResourceConstraintRelationship FOR RelatedResourceObjects;
	HasApprovals : SET [0:?] OF IfcResourceApprovalRelationship FOR RelatedResourceObjects;
END_ENTITY;
```

The block above is the IFC4.3 form.

- `Name` : `IfcIdentifier` : the significant identifier of the property.
- Second text attribute : version-dependent.
  - IFC2x3 and IFC4 : `Description : OPTIONAL IfcText`.
  - IFC4.3 : `Specification : OPTIONAL IfcText` (the attribute was renamed ; the
    IFC4.3 text states it holds a URI reference to a semantic definition).
- IFC2x3 note : in IFC2x3 `IfcProperty` is a root abstract entity with no
  `IfcPropertyAbstraction` supertype ; `IfcPropertyAbstraction` was introduced in
  IFC4. The inverse set was `PropertyForDependance`, `PropertyDependsOn`,
  `PartOfComplex` only.

### IfcSimpleProperty

```
ENTITY IfcSimpleProperty
 ABSTRACT SUPERTYPE OF (ONEOF
	(IfcPropertyBoundedValue
	,IfcPropertyEnumeratedValue
	,IfcPropertyListValue
	,IfcPropertyReferenceValue
	,IfcPropertySingleValue
	,IfcPropertyTableValue))
 SUBTYPE OF (IfcProperty);
END_ENTITY;
```

Abstract. Six concrete subtypes, defined below.

## The six IfcSimpleProperty subtypes

### IfcPropertySingleValue

```
ENTITY IfcPropertySingleValue
 SUBTYPE OF (IfcSimpleProperty);
	NominalValue : OPTIONAL IfcValue;
	Unit : OPTIONAL IfcUnit;
END_ENTITY;
```

- `NominalValue` : `OPTIONAL IfcValue` : one typed value (`IfcLengthMeasure`,
  `IfcBoolean`, `IfcLabel`, `IfcThermalTransmittanceMeasure`, ...).
- `Unit` : `OPTIONAL IfcUnit` : explicit local unit override. When omitted the unit
  is resolved from the value's measure type through the project `IfcUnitAssignment`.
- The most common property entity in any IFC model.

### IfcPropertyEnumeratedValue

```
ENTITY IfcPropertyEnumeratedValue
 SUBTYPE OF (IfcSimpleProperty);
	EnumerationValues : OPTIONAL LIST [1:?] OF IfcValue;
	EnumerationReference : OPTIONAL IfcPropertyEnumeration;
 WHERE
	WR21 : NOT(EXISTS(EnumerationReference))
	OR  NOT(EXISTS(EnumerationValues))
	OR  (SIZEOF(QUERY(temp <* EnumerationValues |
        temp IN EnumerationReference.EnumerationValues))
        = SIZEOF(EnumerationValues));
END_ENTITY;
```

- `EnumerationValues` : the selected value(s).
- `EnumerationReference` : the `IfcPropertyEnumeration` holding the permitted set.
- `WR21` : every assigned value must exist in the referenced enumeration's list.

### IfcPropertyEnumeration

```
ENTITY IfcPropertyEnumeration
 SUBTYPE OF (IfcPropertyAbstraction);
	Name : IfcLabel;
	EnumerationValues : LIST [1:?] OF UNIQUE IfcValue;
	Unit : OPTIONAL IfcUnit;
 UNIQUE
	UR1 : Name;
 WHERE
	WR01 : SIZEOF(QUERY(temp <* SELF.EnumerationValues |
  NOT(TYPEOF(SELF.EnumerationValues[1]) = TYPEOF(temp))
  )) = 0;
END_ENTITY;
```

A separate, reusable container of permitted values. `Name` is unique (`UR1`). `WR01`
requires every value in the list to share one measure type. `Unit` establishes the
enumeration's unit.

### IfcPropertyBoundedValue

```
ENTITY IfcPropertyBoundedValue
 SUBTYPE OF (IfcSimpleProperty);
	UpperBoundValue : OPTIONAL IfcValue;
	LowerBoundValue : OPTIONAL IfcValue;
	Unit : OPTIONAL IfcUnit;
	SetPointValue : OPTIONAL IfcValue;
 WHERE
	SameUnitLowerSet : NOT(EXISTS(LowerBoundValue)) OR NOT(EXISTS(SetPointValue)) OR
    (TYPEOF(LowerBoundValue) = TYPEOF(SetPointValue));
	SameUnitUpperLower : NOT(EXISTS(UpperBoundValue)) OR NOT(EXISTS(LowerBoundValue)) OR
    (TYPEOF(UpperBoundValue) = TYPEOF(LowerBoundValue));
	SameUnitUpperSet : NOT(EXISTS(UpperBoundValue)) OR NOT(EXISTS(SetPointValue)) OR
    (TYPEOF(UpperBoundValue) = TYPEOF(SetPointValue));
END_ENTITY;
```

- An interval. An omitted bound denotes an open interval.
- `SetPointValue` is NEW IN IFC4 : it is absent in IFC2x3.
- The three `WHERE` rules require all present values to share one measure type.

### IfcPropertyListValue

```
ENTITY IfcPropertyListValue
 SUBTYPE OF (IfcSimpleProperty);
	ListValues : OPTIONAL LIST [1:?] OF IfcValue;
	Unit : OPTIONAL IfcUnit;
 WHERE
	WR31 : SIZEOF(QUERY(temp <* SELF.ListValues |
      NOT(TYPEOF(SELF.ListValues[1]) = TYPEOF(temp))
      )) = 0;
END_ENTITY;
```

An ordered list of values ; `WR31` requires all members to share one data type.

### IfcPropertyTableValue

```
ENTITY IfcPropertyTableValue
 SUBTYPE OF (IfcSimpleProperty);
	DefiningValues : OPTIONAL LIST [1:?] OF UNIQUE IfcValue;
	DefinedValues : OPTIONAL LIST [1:?] OF IfcValue;
	Expression : OPTIONAL IfcText;
	DefiningUnit : OPTIONAL IfcUnit;
	DefinedUnit : OPTIONAL IfcUnit;
	CurveInterpolation : OPTIONAL IfcCurveInterpolationEnum;
 WHERE
	WR21 : (NOT(EXISTS(DefiningValues)) AND NOT(EXISTS(DefinedValues)))
    OR (SIZEOF(DefiningValues) = SIZEOF(DefinedValues));
	WR22 : NOT(EXISTS(DefiningValues)) OR
    (SIZEOF(QUERY(temp <* SELF.DefiningValues | TYPEOF(temp) <> TYPEOF(SELF.DefiningValues[1])
    )) = 0);
	WR23 : NOT(EXISTS(DefinedValues)) OR
    (SIZEOF(QUERY(temp <* SELF.DefinedValues | TYPEOF(temp) <> TYPEOF(SELF.DefinedValues[1])
    )) = 0);
END_ENTITY;
```

- A two-column lookup table mapping `DefiningValues` to `DefinedValues`.
- `WR21` : the two lists must have equal length.
- `WR22` / `WR23` : each list must be internally type-consistent.
- `DefiningValues` is `LIST OF UNIQUE IfcValue` : no repeated defining key.

### IfcPropertyReferenceValue

```
ENTITY IfcPropertyReferenceValue
 SUBTYPE OF (IfcSimpleProperty);
	UsageName : OPTIONAL IfcText;
	PropertyReference : OPTIONAL IfcObjectReferenceSelect;
END_ENTITY;
```

The value is itself a resource-level entity. `IfcObjectReferenceSelect` (IFC4.3)
resolves to nine entities :

```
IfcObjectReferenceSelect (SELECT)
├── IfcAddress
├── IfcAppliedValue
├── IfcExternalReference
├── IfcMaterialDefinition
├── IfcOrganization
├── IfcPerson
├── IfcPersonAndOrganization
├── IfcTable
└── IfcTimeSeries
```

IFC2x3 note : the IFC2x3 `IfcObjectReferenceSelect` membership is narrower ; verify
against the IFC2x3 spec before using a specific reference entity in an IFC2x3 file.

## Complex (nested) properties

### IfcComplexProperty

```
ENTITY IfcComplexProperty
 SUBTYPE OF (IfcProperty);
	UsageName : IfcIdentifier;
	HasProperties : SET [1:?] OF IfcProperty;
 WHERE
	WR21 : SIZEOF(QUERY(temp <* HasProperties | SELF :=: temp)) = 0;
	WR22 : IfcUniquePropertyName(HasProperties);
END_ENTITY;
```

- `UsageName` : `IfcIdentifier` : describes how the group of sub-properties is used.
- `HasProperties` : `SET [1:?] OF IfcProperty` : may contain further
  `IfcComplexProperty` instances, enabling nesting.
- `WR21` : a complex property cannot contain itself.
- `WR22` : sub-property names must be unique.

## Templates

### IfcPropertySetTemplate

```
ENTITY IfcPropertySetTemplate
 SUBTYPE OF (IfcPropertyTemplateDefinition);
	TemplateType : OPTIONAL IfcPropertySetTemplateTypeEnum;
	ApplicableEntity : OPTIONAL IfcIdentifier;
	HasPropertyTemplates : SET [1:?] OF IfcPropertyTemplate;
 INVERSE
	Defines : SET [0:?] OF IfcRelDefinesByTemplate FOR RelatingTemplate;
 WHERE
	ExistsName : EXISTS(SELF\IfcRoot.Name);
	UniquePropertyNames : IfcUniquePropertyTemplateNames(HasPropertyTemplates);
END_ENTITY;
```

- `TemplateType` : an `IfcPropertySetTemplateTypeEnum` value : it declares whether
  the template defines a `Pset_` property set or a `Qto_` quantity set, and whether
  it applies to occurrences, types, or both.
- `ApplicableEntity` : the IFC entity name the template applies to (for example
  `IfcWall`).
- `HasPropertyTemplates` : the per-property shape declarations.
- `IfcPropertySetTemplate` and `IfcRelDefinesByTemplate` are NEW IN IFC4 : they do
  not exist in IFC2x3. The published `Pset_` library is itself defined with these
  templates.

`IfcRelDefinesByTemplate` binds an `IfcPropertySetTemplate` (its `RelatingTemplate`)
to the `IfcPropertySetDefinition` instances it shapes (its `RelatedPropertySets`).

## Version difference summary

| Item | IFC2x3 | IFC4 | IFC4.3 |
|------|--------|------|--------|
| `IfcProperty` supertype | root abstract entity | `IfcPropertyAbstraction` | `IfcPropertyAbstraction` |
| `IfcProperty` second text attribute | `Description` (`OPTIONAL IfcText`) | `Description` (`OPTIONAL IfcText`) | `Specification` (`OPTIONAL IfcText`) |
| `IfcPropertyBoundedValue.SetPointValue` | absent | present | present |
| `IfcPropertySetTemplate` / `IfcRelDefinesByTemplate` | absent | present | present |
| `IfcObjectReferenceSelect` membership | narrower | nine entities | nine entities |

## Verified sources

| URL | Verified |
|-----|----------|
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertySet.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelDefinesByProperties.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcProperty.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSimpleProperty.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertySingleValue.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertyEnumeratedValue.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertyEnumeration.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertyBoundedValue.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertyListValue.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertyTableValue.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertyReferenceValue.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcObjectReferenceSelect.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcComplexProperty.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPropertySetTemplate.htm | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC4/ADD2_TC1/HTML/schema/ifcpropertyresource/lexical/ifcproperty.htm | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC2x3/TC1/HTML/ifcpropertyresource/lexical/ifcproperty.htm | 2026-05-20 |
