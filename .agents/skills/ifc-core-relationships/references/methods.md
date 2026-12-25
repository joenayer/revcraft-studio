# Methods : IFC Relationships

Complete positional attribute signatures for the `IfcRelationship` family.
Verified against the IFC 4.3.2 specification (ISO 16739-1:2024). IFC4 and
IFC2x3 deltas are noted per entity.

Attribute order in every table is the EXPRESS declared order, which is also
the positional order used in a STEP physical file. Every `IfcRel*` entity
inherits the same first four attributes from `IfcRoot`.

## IfcRoot inherited attributes

Every relationship instance starts with these four:

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 1 | `GlobalId` | `IfcGloballyUniqueId` | required |
| 2 | `OwnerHistory` | `IfcOwnerHistory` | optional (IFC4, IFC4.3) ; mandatory (IFC2x3) |
| 3 | `Name` | `IfcLabel` | optional |
| 4 | `Description` | `IfcText` | optional |

## IfcRelationship

Abstract. Direct subtype of `IfcRoot`. NEVER instantiate.

Direct subtypes (exactly six, verified): `IfcRelAssigns`,
`IfcRelAssociates`, `IfcRelConnects`, `IfcRelDeclares`,
`IfcRelDecomposes`, `IfcRelDefines`.

Official rationale: objectified relationships are the preferred way to
handle relationships among objects, keeping relationship-specific
properties directly on the relationship and enabling relationship-specific
behaviour.

## The decomposition family

### IfcRelDecomposes

Abstract. Supertype `IfcRelationship`. NEVER instantiate.

Direct subtypes in IFC4.3 (verified, five): `IfcRelAdheresToElement`,
`IfcRelAggregates`, `IfcRelNests`, `IfcRelProjectsElement`,
`IfcRelVoidsElement`.

Version note: in IFC2x3 the decomposition family was organised differently.
The exact IFC2x3 subtype list is NOT asserted here; a version-specific skill
verifies it against the IFC2x3 TC1 spec. `IfcRelAggregates` and `IfcRelNests`
exist in all three versions.

### IfcRelAggregates

Supertype `IfcRelDecomposes`. Unordered whole and part decomposition.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatingObject` | `IfcObjectDefinition` | required (the whole) |
| 6 | `RelatedObjects` | `SET [1:?] OF IfcObjectDefinition` | required (the parts) |

Used for the spatial tree (Project, Site, Building or Facility, Storey or
FacilityPart, Space) and for element assemblies.

### IfcRelNests

Supertype `IfcRelDecomposes`. Ordered whole and part decomposition.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatingObject` | `IfcObjectDefinition` | required (the whole) |
| 6 | `RelatedObjects` | `LIST [1:?] OF IfcObjectDefinition` | required (ordered parts) |

`RelatedObjects` is a `LIST`, not a `SET`: position is meaningful. Used for
distribution ports on equipment, ordered cost items, ordered subtasks.

### IfcRelVoidsElement

Supertype `IfcRelDecomposes` (IFC4, IFC4.3). 1-to-1. Subtracts a feature
from an element.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatingBuildingElement` | `IfcElement` | required (the element being cut) |
| 6 | `RelatedOpeningElement` | `IfcFeatureElementSubtraction` | required (the void, an `IfcOpeningElement`) |

Version note: in IFC2x3 this entity sat under the connectivity branch. The
attribute names and order are stable across IFC2x3, IFC4, IFC4.3.

## The connectivity family

### IfcRelConnects

Abstract. Supertype `IfcRelationship`. NEVER instantiate.

### IfcRelContainedInSpatialStructure

Supertype `IfcRelConnects`. Places physical elements into one spatial level.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedElements` | `SET [1:?] OF IfcProduct` | required (the contained elements) |
| 6 | `RelatingStructure` | `IfcSpatialElement` | required (the container) |

`RelatedElements` precedes `RelatingStructure` in the declared order.
The WR31 rule on this entity enforces that an element is contained at most
once. `RelatedElements` cannot include spatial structure elements: the
spatial hierarchy uses `IfcRelAggregates`.

Version note: `RelatedElements` was `IfcElement` before IFC2x and is
`IfcProduct` in IFC4 and IFC4.3. `RelatingStructure` was promoted to the
`IfcSpatialElement` supertype in IFC4.

### IfcRelReferencedInSpatialStructure

Supertype `IfcRelConnects`. Non-hierarchical secondary spatial reference.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedElements` | `SET [1:?] OF IfcSpatialReferenceSelect` | required |
| 6 | `RelatingStructure` | `IfcSpatialElement` | required |

An element may be referenced by several structures. The single primary
containment stays `IfcRelContainedInSpatialStructure`.

### IfcRelConnectsElements

Supertype `IfcRelConnects`. Generic physical or logical connection between
two elements. Direct subtypes: `IfcRelConnectsPathElements`,
`IfcRelConnectsWithRealizingElements`.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `ConnectionGeometry` | `IfcConnectionGeometry` | optional |
| 6 | `RelatingElement` | `IfcElement` | required |
| 7 | `RelatedElement` | `IfcElement` | required |

WHERE rule `NoSelfReference`: `RelatingElement` shall not be the same
instance as `RelatedElement`.

### IfcRelConnectsPathElements

Supertype `IfcRelConnectsElements`. For path elements meeting end-to-end or
at corners (wall joins).

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `ConnectionGeometry` | `IfcConnectionGeometry` | optional (inherited) |
| 6 | `RelatingElement` | `IfcElement` | required (inherited) |
| 7 | `RelatedElement` | `IfcElement` | required (inherited) |
| 8 | `RelatingPriorities` | `LIST [0:?] OF IfcInteger` | required |
| 9 | `RelatedPriorities` | `LIST [0:?] OF IfcInteger` | required |
| 10 | `RelatedConnectionType` | `IfcConnectionTypeEnum` | required |
| 11 | `RelatingConnectionType` | `IfcConnectionTypeEnum` | required |

`IfcConnectionTypeEnum` values (verified): `ATSTART`, `ATEND`, `ATPATH`,
`NOTDEFINED`. Note that `RelatedConnectionType` precedes
`RelatingConnectionType` in the declared order.

### IfcRelFillsElement

Supertype `IfcRelConnects`. 1-to-1. An element fills an opening.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatingOpeningElement` | `IfcOpeningElement` | required (the opening being filled) |
| 6 | `RelatedBuildingElement` | `IfcElement` | required (the door, window, ...) |

### IfcRelSpaceBoundary

Supertype `IfcRelConnects`. Defines the surfaces bounding a space. Direct
subtype: `IfcRelSpaceBoundary1stLevel`.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatingSpace` | `IfcSpaceBoundarySelect` | required |
| 6 | `RelatedBuildingElement` | `IfcElement` | required (mandatory since IFC4) |
| 7 | `ConnectionGeometry` | `IfcConnectionGeometry` | optional |
| 8 | `PhysicalOrVirtualBoundary` | `IfcPhysicalOrVirtualEnum` | required |
| 9 | `InternalOrExternalBoundary` | `IfcInternalOrExternalEnum` | required |

`IfcPhysicalOrVirtualEnum` values (verified): `PHYSICAL`, `VIRTUAL`,
`NOTDEFINED`. `IfcInternalOrExternalEnum` classifies the boundary as
internal or external (plus extended external values and `NOTDEFINED`);
verify the exact value list per use against the target schema.

`IfcRelSpaceBoundary1stLevel` adds `ParentBoundary` and `InnerBoundaries`.
`IfcRelSpaceBoundary2ndLevel` (subtype of `IfcRelSpaceBoundary1stLevel`)
adds `CorrespondingBoundary` and is required for energy analysis.

## The definition family

### IfcRelDefines

Abstract. Supertype `IfcRelationship`. NEVER instantiate. Subtypes:
`IfcRelDefinesByType`, `IfcRelDefinesByProperties`.

### IfcRelDefinesByProperties

Supertype `IfcRelDefines`. N-to-N. Attaches a property set or quantity set.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedObjects` | `SET [1:?] OF IfcObjectDefinition` | required |
| 6 | `RelatingPropertyDefinition` | `IfcPropertySetDefinitionSelect` | required |

`RelatingPropertyDefinition` accepts an `IfcPropertySet` or an
`IfcElementQuantity` (members of `IfcPropertySetDefinitionSelect`).

Version note: in IFC2x3 `RelatingPropertyDefinition` is typed
`IfcPropertySetDefinition` directly; the select type was introduced in IFC4.

### IfcRelDefinesByType

Supertype `IfcRelDefines`. 1-to-N. Links one type to its occurrences.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedObjects` | `SET [1:?] OF IfcObject` | required (the occurrences) |
| 6 | `RelatingType` | `IfcTypeObject` | required (the type) |

`RelatedObjects` accepts `IfcObject` occurrences only. NEVER place a type
object there.

## The association family

### IfcRelAssociates

Abstract. Supertype `IfcRelationship`. NEVER instantiate. Defines the shared
`RelatedObjects` attribute.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedObjects` | `SET [1:?] OF IfcDefinitionSelect` | required |

`IfcDefinitionSelect` accepts both `IfcObjectDefinition` and
`IfcPropertyDefinition`, so associations reach occurrences and types.

### IfcRelAssociatesMaterial

Supertype `IfcRelAssociates`. Assigns a material definition.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedObjects` | `SET [1:?] OF IfcDefinitionSelect` | required (inherited) |
| 6 | `RelatingMaterial` | `IfcMaterialSelect` | required |

`IfcMaterialSelect` choices: `IfcMaterial`, `IfcMaterialLayerSet`,
`IfcMaterialLayerSetUsage`, `IfcMaterialProfileSet`,
`IfcMaterialProfileSetUsage`, `IfcMaterialConstituentSet`,
`IfcMaterialList`.

### IfcRelAssociatesClassification

Supertype `IfcRelAssociates`. Assigns a classification item.

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatedObjects` | `SET [1:?] OF IfcDefinitionSelect` | required (inherited) |
| 6 | `RelatingClassification` | `IfcClassificationSelect` | required |

`IfcClassificationSelect` accepts `IfcClassification` or
`IfcClassificationReference`.

## The assignment and declaration families

### IfcRelAssigns

Abstract. Supertype `IfcRelationship`. NEVER instantiate. Subtypes handle
cross-domain assignment: `IfcRelAssignsToGroup`, `IfcRelAssignsToProduct`,
`IfcRelAssignsToProcess`, `IfcRelAssignsToControl`,
`IfcRelAssignsToResource`, `IfcRelAssignsToActor`.

`IfcRelAssigns` defines `RelatedObjects` (`SET [1:?] OF IfcObjectDefinition`)
and `RelatedObjectsType` (optional `IfcObjectTypeEnum`). Each concrete
subtype adds its own `Relating...` attribute.

### IfcRelDeclares

Supertype `IfcRelationship`. Declares objects or types into an `IfcContext`
(an `IfcProject` or an `IfcProjectLibrary`).

| # | Attribute | Type | Cardinality |
|---|-----------|------|-------------|
| 5 | `RelatingContext` | `IfcContext` | required |
| 6 | `RelatedDefinitions` | `SET [1:?] OF IfcDefinitionSelect` | required |

## Inverse attributes for traversal

Objects expose INVERSE attributes that point back to the relationships
referencing them. The parser populates them; they are not written into the
STEP file. Key inverses:

| Object entity | INVERSE | Relationship reached |
|---------------|---------|----------------------|
| `IfcObjectDefinition` | `IsDecomposedBy` | `IfcRelAggregates` (this is the whole) |
| `IfcObjectDefinition` | `Decomposes` | `IfcRelAggregates` (this is a part) |
| `IfcObjectDefinition` | `IsNestedBy` | `IfcRelNests` (this is the whole) |
| `IfcObjectDefinition` | `Nests` | `IfcRelNests` (this is a part) |
| `IfcObjectDefinition` | `HasAssociations` | `IfcRelAssociates*` |
| `IfcObjectDefinition` | `HasAssignments` | `IfcRelAssigns*` |
| `IfcObjectDefinition` | `HasContext` | `IfcRelDeclares` |
| `IfcObject` | `IsDefinedBy` | `IfcRelDefinesByProperties`, `IfcRelDefinesByType` |
| `IfcObject` | `IsTypedBy` | `IfcRelDefinesByType` (IFC4 and later) |
| `IfcElement` | `ContainedInStructure` | `IfcRelContainedInSpatialStructure` |
| `IfcElement` | `HasOpenings` | `IfcRelVoidsElement` |
| `IfcOpeningElement` | `HasFillings` | `IfcRelFillsElement` |
| `IfcSpatialElement` | `ContainsElements` | `IfcRelContainedInSpatialStructure` |
