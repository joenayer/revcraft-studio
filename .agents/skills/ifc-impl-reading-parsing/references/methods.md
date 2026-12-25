# Methods: Reading and Parsing Reference

Verified against ISO 10303-21 (the STEP physical file encoding) and the
IFC 4.3.2 specification (ISO 16739-1:2024). IFC4 and IFC2x3 deltas are noted
inline. All entity names, attributes, and cardinalities are taken from
official buildingSMART sources listed at the end.

## 1. The STEP physical file skeleton

A `.ifc` file is an ISO 10303-21 STEP physical file. Verified structure:

```
ISO-10303-21;
HEADER;
  FILE_DESCRIPTION(...);
  FILE_NAME(...);
  FILE_SCHEMA(...);
ENDSEC;
DATA;
  #1=...;
  #2=...;
ENDSEC;
END-ISO-10303-21;
```

- The file starts with `ISO-10303-21;` and ends with `END-ISO-10303-21;`.
- Each section is closed by `ENDSEC;`.
- IFC files in practice use only `HEADER` and `DATA`. Later Part 21 editions
  define optional `ANCHOR`, `REFERENCE`, `FILE_POPULATION`,
  `SECTION_LANGUAGE`, and `SECTION_CONTEXT` groups; IFC files do not use
  them. A reader handles their absence as the normal case.

Applies to IFC2x3, IFC4, IFC4.3. The skeleton is fixed by ISO 10303-21 and
is NOT changed by IFC.

## 2. The HEADER entities

The header contains three fixed-order entities. The EXPRESS for them is
taken from ISO 10303-21 unchanged by IFC.

### FILE_DESCRIPTION

```
ENTITY file_description;
    description        : LIST [1:?] OF STRING (256);
    implementation_level : STRING (256);
END_ENTITY;
```

- `description`: buildingSMART repurposes this as a formal field carrying
  the Model View Definition, for example
  `('ViewDefinition[CoordinationView]')`.
- `implementation_level`: "currently always `2;1` for IFC files".

### FILE_NAME

Positional fields, in order: `name` (file path), `time_stamp` (ISO 8601
text), `author` (LIST OF STRING), `organization` (LIST OF STRING),
`preprocessor_version`, `originating_system`, `authorization`.

### FILE_SCHEMA

`FILE_SCHEMA(('<name>'));` where `<name>` is the schema identifier. A reader
MUST dispatch its entity definitions on this value.

| Value | Schema | Last verified |
|-------|--------|---------------|
| `IFC2X3` | IFC2x3 TC1 | 2026-05-20 |
| `IFC4` | IFC4 ADD2 TC1 | 2026-05-20 |
| `IFC4X3`, `IFC4X3_ADD2` | IFC4.3 ADD2 | 2026-05-20 |

## 3. The DATA section instance grammar

Each instance is `#<id>=ENTITYNAME(attr1,attr2,...);`. Verified rules from
ISO 10303-21:

- The instance name is `#` followed by a positive integer, locally valid
  within the file only. Numbering need not be contiguous and carries no
  semantic meaning.
- The entity keyword is upper-case.
- Attributes are an ordered, unnamed, positional sequence in EXPRESS
  declared order, INCLUDING all inherited explicit attributes.
- Only explicit attributes are serialized. INVERSE, DERIVED, and re-declared
  attributes are omitted from the value list.

### Token table

| Token form | Meaning |
|------------|---------|
| `$` | An unset OPTIONAL explicit attribute. Occupies one slot. |
| `*` | A slot for an inherited explicit attribute re-declared as DERIVED by this subtype. Occupies one slot; value is computed by the schema. |
| `#id` | A reference to another instance. May be forward or backward. |
| `'text'` | A string. An embedded apostrophe is doubled (`'don''t'`). |
| `.NAME.` | An enumeration, boolean (`.T.`, `.F.`), or logical (`.U.`) value, with leading and trailing dots. |
| `(a,b,c)` | An aggregate (LIST, SET, BAG, or ARRAY). Members comma-separated. |
| `TYPE(value)` | A typed select or measure value, for example `IFCBOOLEAN(.T.)`, `IFCINTEGER(255)`, `IFCLABEL('Wall')`. |
| `123`, `1.5`, `1.E3` | Integer or real literals. |

### String control directives

Non-ASCII characters in strings use control directives, verified from
ISO 10303-21 edition 3:

- `\X\` followed by two hex digits: a code point U+0000 to U+00FF.
- `\X2\` ... `\X0\`: 16-bit code points in groups of four hex digits.
- `\X4\` ... `\X0\`: 32-bit code points in groups of eight hex digits.
- `\S\`: an extended-ASCII shift of the next character by 128.
- `\\`: a single literal backslash, written doubled.

A reader ALWAYS un-escapes these before exposing string values.

## 4. IfcRoot: the first four positional attributes

Every rooted entity (any subtype of `IfcRoot`) begins with these four
explicit attributes, in this order. Source: the IfcRoot lexical page.

| # | Attribute | Type | Cardinality | Version note |
|---|-----------|------|-------------|--------------|
| 1 | `GlobalId` | `IfcGloballyUniqueId` | required | 22-character string encoding a 128-bit GUID. Stable across edits. |
| 2 | `OwnerHistory` | `IfcOwnerHistory` | optional | Became OPTIONAL in IFC4. Mandatory in IFC2x3; a `$` here in IFC2x3 is non-conformant. |
| 3 | `Name` | `IfcLabel` | optional | Some subtypes promote it to required via a WHERE rule. |
| 4 | `Description` | `IfcText` | optional | Free text. |

`GlobalId` is the cross-file identity. `#id` is local. ALWAYS use
`GlobalId` to match an object across file versions; NEVER use `#id`.

## 5. Positional attribute order for entities in this skill

The reader maps token N to the Nth explicit attribute. Inherited explicit
attributes come first, then the entity's own.

### IfcWall (example concrete element, IFC4 / IFC4.3)

| # | Attribute | Declared on |
|---|-----------|-------------|
| 1 | `GlobalId` | `IfcRoot` |
| 2 | `OwnerHistory` | `IfcRoot` |
| 3 | `Name` | `IfcRoot` |
| 4 | `Description` | `IfcRoot` |
| 5 | `ObjectType` | `IfcObject` |
| 6 | `ObjectPlacement` | `IfcProduct` |
| 7 | `Representation` | `IfcProduct` |
| 8 | `Tag` | `IfcElement` |
| 9 | `PredefinedType` | `IfcWall` (IFC4+ only) |

In IFC2x3 `IfcWall` has 8 attributes: `PredefinedType` was added in IFC4.
This is why the `FILE_SCHEMA` dispatch is mandatory before mapping slots.

Version note: in IFC4.3 wall, slab, beam, and similar elements are subtypes
of `IfcBuiltElement`. In IFC2x3 and IFC4 they are subtypes of
`IfcBuildingElement`. The rename does not change the four `IfcRoot`
attributes or the `IfcObject` / `IfcProduct` / `IfcElement` attribute slots.

### IfcRelDefinesByProperties (links a property set to objects)

Subtype of `IfcRelDefines`. Verified attribute order:

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | `IfcRoot` attributes | as above |
| 5 | `RelatedObjects` | `SET [1:?] OF IfcObjectDefinition` |
| 6 | `RelatingPropertyDefinition` | `IfcPropertySetDefinitionSelect` |

### IfcRelDefinesByType (links occurrences to a type)

Subtype of `IfcRelDefines`. A 1-to-N relationship.

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | `IfcRoot` attributes | as above |
| 5 | `RelatedObjects` | `SET [1:?] OF IfcObject` (occurrences) |
| 6 | `RelatingType` | `IfcTypeObject` (the single type) |

### IfcRelContainedInSpatialStructure (places elements in a spatial level)

Subtype of `IfcRelConnects`.

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | `IfcRoot` attributes | as above |
| 5 | `RelatedElements` | `SET [1:?] OF IfcProduct` |
| 6 | `RelatingStructure` | `IfcSpatialElement` |

### IfcRelAggregates (whole and part decomposition)

Subtype of `IfcRelDecomposes`.

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | `IfcRoot` attributes | as above |
| 5 | `RelatingObject` | `IfcObjectDefinition` (the whole) |
| 6 | `RelatedObjects` | `SET [1:?] OF IfcObjectDefinition` (the parts) |

### IfcRelAssociatesMaterial / IfcRelAssociatesClassification

Subtypes of `IfcRelAssociates`. `RelatedObjects` is inherited; the relating
attribute is added last.

| Entity | Slot 5 | Slot 6 |
|--------|--------|--------|
| `IfcRelAssociatesMaterial` | `RelatedObjects`: `SET [1:?] OF IfcDefinitionSelect` | `RelatingMaterial`: `IfcMaterialSelect` |
| `IfcRelAssociatesClassification` | `RelatedObjects`: `SET [1:?] OF IfcDefinitionSelect` | `RelatingClassification`: `IfcClassificationSelect` |

## 6. The INVERSE attribute catalogue

INVERSE attributes are declared in the schema but NEVER serialized in the
file. The reader computes each one by scanning the relationship named in the
`FOR` clause and indexing the back-link. Verified from the IfcElement,
IfcObject, and IfcObjectDefinition lexical pages.

### On IfcObjectDefinition (both occurrences and types expose these)

| INVERSE attribute | Definition |
|-------------------|------------|
| `HasAssignments` | `SET [0:?] OF IfcRelAssigns FOR RelatedObjects` |
| `Nests` | `SET [0:1] OF IfcRelNests FOR RelatedObjects` |
| `IsNestedBy` | `SET [0:?] OF IfcRelNests FOR RelatingObject` |
| `HasContext` | `SET [0:1] OF IfcRelDeclares FOR RelatedDefinitions` |
| `IsDecomposedBy` | `SET [0:?] OF IfcRelAggregates FOR RelatingObject` |
| `Decomposes` | `SET [0:1] OF IfcRelAggregates FOR RelatedObjects` |
| `HasAssociations` | `SET [0:?] OF IfcRelAssociates FOR RelatedObjects` |

### On IfcObject (occurrences only)

| INVERSE attribute | Definition | Version |
|-------------------|------------|---------|
| `IsDeclaredBy` | `SET [0:1] OF IfcRelDefinesByObject FOR RelatedObjects` | IFC4+ |
| `Declares` | `SET [0:?] OF IfcRelDefinesByObject FOR RelatingObject` | IFC4+ |
| `IsTypedBy` | `SET [0:1] OF IfcRelDefinesByType FOR RelatedObjects` | IFC4+ |
| `IsDefinedBy` | `SET [0:?] OF IfcRelDefinesByProperties FOR RelatedObjects` | IFC4+ |

Version note: in IFC2x3 there is NO `IsTypedBy`. The IFC2x3 `IsDefinedBy`
inverse reaches BOTH `IfcRelDefinesByType` and `IfcRelDefinesByProperties`.
A reader on an `IFC2X3` file MUST filter `IsDefinedBy` by relationship
keyword. IFC4 split the type link out into `IsTypedBy`.

### On IfcProduct

| INVERSE attribute | Definition |
|-------------------|------------|
| `ReferencedBy` | `SET [0:?] OF IfcRelAssignsToProduct FOR RelatingProduct` |
| `PositionedRelativeTo` | `SET [0:?] OF IfcRelPositions FOR RelatedProducts` (IFC4.3) |
| `ReferencedInStructures` | `SET [0:?] OF IfcRelReferencedInSpatialStructure FOR RelatedElements` |

### On IfcElement (verified from the IFC4.3 IfcElement lexical page)

| INVERSE attribute | Definition |
|-------------------|------------|
| `FillsVoids` | `SET [0:1] OF IfcRelFillsElement FOR RelatedBuildingElement` |
| `ConnectedTo` | `SET [0:?] OF IfcRelConnectsElements FOR RelatingElement` |
| `IsInterferedByElements` | `SET [0:?] OF IfcRelInterferesElements FOR RelatedElement` |
| `InterferesElements` | `SET [0:?] OF IfcRelInterferesElements FOR RelatingElement` |
| `HasProjections` | `SET [0:?] OF IfcRelProjectsElement FOR RelatingElement` |
| `HasOpenings` | `SET [0:?] OF IfcRelVoidsElement FOR RelatingBuildingElement` |
| `IsConnectionRealization` | `SET [0:?] OF IfcRelConnectsWithRealizingElements FOR RealizingElements` |
| `ProvidesBoundaries` | `SET [0:?] OF IfcRelSpaceBoundary FOR RelatedBuildingElement` |
| `ConnectedFrom` | `SET [0:?] OF IfcRelConnectsElements FOR RelatedElement` |
| `ContainedInStructure` | `SET [0:1] OF IfcRelContainedInSpatialStructure FOR RelatedElements` |
| `HasCoverings` | `SET [0:?] OF IfcRelCoversBldgElements FOR RelatingBuildingElement` |
| `HasSurfaceFeatures` | `SET [0:?] OF IfcRelAdheresToElement FOR RelatingElement` |

Version note: `HasSurfaceFeatures` is new in IFC4.3. It replaced the older
`ReferencedInStructures` placement on `IfcElement`; in IFC2x3 and IFC4 the
inverse set is smaller. ALWAYS read the inverse list for the schema named in
`FILE_SCHEMA`.

The `FOR` clause names the relationship attribute that points back. To
compute `element.ContainedInStructure`, scan every
`IfcRelContainedInSpatialStructure` and keep those whose `RelatedElements`
SET contains the element id. The cardinality `SET [0:1]` tells the reader
the result is at most one relationship.

## 7. The two-pass algorithm contract

| Pass | Reads | Produces | Resolves references |
|------|-------|----------|---------------------|
| 1 | every `DATA` instance line | `index`: id to (keyword, raw tokens) | NO |
| 2 | the `index` | resolved instances plus the inverse index | YES |

Pass 1 MUST complete over the whole `DATA` section before pass 2 begins,
because a `#id` reference may point forward to a line not yet seen. A reader
that resolves during pass 1 fails on every forward reference.

## Verified sources

- ISO 10303-21 overview: https://en.wikipedia.org/wiki/ISO_10303-21
- ISO 10303-21 edition 3: https://www.steptools.com/stds/step/IS_final_p21e3.html
- IFC header data guide: https://standards.buildingsmart.org/documents/Implementation/ImplementationGuide_IFCHeaderData_Version_1.0.2.pdf
- IfcRoot: https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRoot.htm
- IfcObject: https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcObject.htm
- IfcElement: https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcElement.htm
- IfcRelDefinesByProperties: https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelDefinesByProperties.htm
- IfcRelContainedInSpatialStructure: https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelContainedInSpatialStructure.htm
