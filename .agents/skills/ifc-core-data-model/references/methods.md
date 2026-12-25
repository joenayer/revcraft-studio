# IFC Data Model : Reference

Verbatim layer definitions, complete member-schema lists, the `IfcRoot`
top-of-tree structure, the GlobalId rule, and version differences. All entity
and schema names verified against the official buildingSMART IFC4.3
specification on 2026-05-20.

## 1. The four conceptual layers : verbatim definitions

The IFC4.3 introduction states : "The data schema architecture of IFC defines
four conceptual layers, each individual schema is assigned to exactly one
conceptual layer."

The four layers, quoted verbatim from the IFC4.3 introduction :

- Resource layer : "the lowest layer includes all individual schemas containing
  resource definitions, those definitions do not include a globally unique
  identifier and shall not be used independently of a definition declared at a
  higher layer".
- Core layer : "the next layer includes the kernel schema and the core
  extension schemas, containing the most general entity definitions, all
  entities defined at the core layer, or above carry a globally unique id and
  optionally owner and history information".
- Interoperability layer : "the next layer includes schemas containing entity
  definitions that are specific to a general product, process or resource
  specialization used across several disciplines".
- Domain layer : "the highest layer includes schemas containing entity
  definitions that are specializations of products, processes or resources
  specific to a certain discipline".

Source : https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/content/introduction.htm

## 2. The ladder principle

The layering enforces a downward-only referencing rule, known in IFC practice
as the ladder principle :

- ALWAYS : a schema references schemas in the same layer or any lower layer.
- NEVER : a schema references a schema in a higher layer.

This is the direct consequence of two verified facts. First, resource
definitions "shall not be used independently of a definition declared at a
higher layer" : Resource entities are consumed from above, never the reverse.
Second, each individual schema is assigned to exactly one layer, so the
referencing direction between any two schemas is well defined. The rule
guarantees that Resource schemas have no dependency on Domain schemas, that the
Core is independent of every Domain, and that no Domain depends on another
Domain.

Concrete consequences :
- A Domain schema may reference Core, Interoperability and Resource schemas.
- An Interoperability schema may reference Core and Resource schemas.
- A Core schema may reference Resource schemas.
- A Resource schema may reference only other Resource schemas.

## 3. The GlobalId rule

- Entities at the Core layer or above ALWAYS carry a globally unique id. They
  inherit it from `IfcRoot` (see section 5).
- Entities at the Resource layer NEVER carry a globally unique id, and NEVER
  stand alone : a Resource instance is always reachable from a higher-layer
  entity that does carry the id.

The globally unique id is the `GlobalId` attribute, of EXPRESS defined type
`IfcGloballyUniqueId`. Its uniqueness across a model is enforced by the
`IfcRoot` UNIQUE rule `UR1`.

## 4. Member schemas per layer (IFC4.3)

The schema names below are the IFC4.3 set, verified from the IFC4.3
documentation chapters. The documentation chapter numbers are : Chapter 5 Core,
Chapter 6 Shared, Chapter 7 Domain, Chapter 8 Resource.

### 4.1 Core layer : Chapter 5, four schemas

| Schema | Role |
|--------|------|
| `IfcKernel` | The most abstract part of the architecture : `IfcRoot` and the general object / relationship / property constructs |
| `IfcControlExtension` | Core extension for controls (general directives and constraints on work) |
| `IfcProcessExtension` | Core extension for processes (tasks, procedures, sequencing) |
| `IfcProductExtension` | Core extension for products : `IfcElement`, spatial structure and the general physical-product framework |

`IfcKernel` is the schema chapter 5.1 ; `IfcProductExtension` is chapter 5.4.

### 4.2 Interoperability layer : Chapter 6, six schemas

| Schema |
|--------|
| `IfcSharedBldgElements` |
| `IfcSharedBldgServiceElements` |
| `IfcSharedComponentElements` |
| `IfcSharedFacilitiesElements` |
| `IfcSharedMgmtElements` |
| `IfcSharedInfrastructureElements` |

`IfcSharedInfrastructureElements` is an IFC4.3 addition (see section 7).

### 4.3 Domain layer : Chapter 7, eleven schemas

| Schema |
|--------|
| `IfcArchitectureDomain` |
| `IfcBuildingControlsDomain` |
| `IfcConstructionMgmtDomain` |
| `IfcElectricalDomain` |
| `IfcHvacDomain` |
| `IfcPlumbingFireProtectionDomain` |
| `IfcPortsAndWaterwaysDomain` |
| `IfcRailDomain` |
| `IfcRoadDomain` |
| `IfcStructuralAnalysisDomain` |
| `IfcStructuralElementsDomain` |

`IfcPortsAndWaterwaysDomain`, `IfcRailDomain` and `IfcRoadDomain` are IFC4.3
additions (see section 7).

### 4.4 Resource layer : Chapter 8, twenty-one schemas

| Schema |
|--------|
| `IfcActorResource` |
| `IfcApprovalResource` |
| `IfcConstraintResource` |
| `IfcCostResource` |
| `IfcDateTimeResource` |
| `IfcExternalReferenceResource` |
| `IfcGeometricConstraintResource` |
| `IfcGeometricModelResource` |
| `IfcGeometryResource` |
| `IfcMaterialResource` |
| `IfcMeasureResource` |
| `IfcPresentationAppearanceResource` |
| `IfcPresentationDefinitionResource` |
| `IfcPresentationOrganizationResource` |
| `IfcProfileResource` |
| `IfcPropertyResource` |
| `IfcQuantityResource` |
| `IfcRepresentationResource` |
| `IfcStructuralLoadResource` |
| `IfcTopologyResource` |
| `IfcUtilityResource` |

Every Resource schema name ends in `Resource`. This naming is exact and is the
fastest reliable signal that an entity belongs to the Resource layer.

## 5. IfcRoot : the top of the identified-entity tree

Every entity that carries a `GlobalId` inherits, over some intermediate steps,
from `IfcRoot`. `IfcRoot` is defined in the `IfcKernel` schema (Core layer).

Verified verbatim, `IfcRoot` (IFC4.3) :

```
ENTITY IfcRoot
 ABSTRACT SUPERTYPE OF (ONEOF
    (IfcObjectDefinition, IfcPropertyDefinition, IfcRelationship));
    GlobalId : IfcGloballyUniqueId;
    OwnerHistory : OPTIONAL IfcOwnerHistory;
    Name : OPTIONAL IfcLabel;
    Description : OPTIONAL IfcText;
 UNIQUE
    UR1 : GlobalId;
END_ENTITY;
```

`IfcRoot` has exactly three direct subtypes, and they are mutually exclusive
(`ONEOF`) :

- `IfcObjectDefinition` : objects and object types (the physical and conceptual
  things in the model).
- `IfcRelationship` : objectified relationships (IFC makes relationships
  first-class entities).
- `IfcPropertyDefinition` : property and property-set definitions.

The detailed tree below these three subtypes (`IfcObject`, `IfcProduct`,
`IfcElement`, the type-versus-occurrence split) is the scope of
`ifc-core-entity-hierarchy`.

Version note on the three subtypes : `IfcObjectDefinition` was introduced in
IFC4. In IFC2x3 the three direct subtypes of `IfcRoot` were `IfcObject`,
`IfcRelationship` and `IfcPropertyDefinition`. The principle is unchanged :
`IfcRoot` provides identity, ownership and naming, and everything that carries
a `GlobalId` descends from it.

## 6. EXPRESS as the single canonical model

The schema is written once in the EXPRESS data specification language
(ISO 10303-11). Every exchange encoding is derived from that one EXPRESS model :

- STEP Physical File (`.ifc`, ISO 10303-21) : the prevalent format.
- ifcXML (`.ifcXML`, mapped via ISO 10303-28).
- ifcJSON (`.json`, provisional, community-maintained).

The IFC4.3 introduction states : "The prevalent exchange format for IFC is the
Step Physical File Format (ISO 10303-21:2002) based on the schema publication
using the EXPRESS language (ISO 10303-11:2004)."

Consequences for reasoning about the data model :

- Encodings serialize explicit attributes only. DERIVE attributes (computed) and
  INVERSE attributes (back-references) exist in the EXPRESS schema and are
  reconstructed by the reader. They are never in any file.
- The authoritative attribute list, type, cardinality and WHERE rules of any
  entity come from the EXPRESS schema, never from a sample file.
- Transcoding between encodings preserves the EXPRESS model (entities, explicit
  attributes, references) but not the byte-level file (instance ids, aggregate
  order, comments, numeric formatting).

The EXPRESS language constructs themselves are the scope of `ifc-syntax-express`.

## 7. Version differences

The four-layer architecture and the ladder principle are invariant across
IFC2x3, IFC4 and IFC4.3. Schema membership and a few structural details differ.

| Aspect | IFC2x3 | IFC4 | IFC4.3 |
|--------|--------|------|--------|
| Four layers (Resource / Core / Interoperability / Domain) | Yes | Yes | Yes |
| Ladder principle (downward-only referencing) | Yes | Yes | Yes |
| GlobalId at Core and above, none at Resource | Yes | Yes | Yes |
| `IfcObjectDefinition` as a direct `IfcRoot` subtype | No | Yes | Yes |
| `IfcSharedInfrastructureElements` schema | No | No | Yes |
| `IfcRailDomain`, `IfcRoadDomain`, `IfcPortsAndWaterwaysDomain` schemas | No | No | Yes |

Notes :

- The documentation chapter numbering (Chapter 5 Core, 6 Shared, 7 Domain,
  8 Resource) is the IFC4 and IFC4.3 layout. IFC2x3 groups schemas by the same
  four layers but uses a different documentation structure ; classify IFC2x3
  entities by schema name, not by chapter number.
- The IFC4.3 infrastructure additions (`IfcSharedInfrastructureElements` and the
  rail / road / ports-and-waterways domains) are the visible result of
  IFC4.3 extending IFC into civil infrastructure. They are members of the
  existing Interoperability and Domain layers ; they did not add a fifth layer.
- The schema-name-to-layer rules in this skill (`*Resource` is Resource,
  `IfcShared*` is Interoperability, `*Domain` is Domain, `IfcKernel` and
  `*Extension` are Core) hold for IFC2x3, IFC4 and IFC4.3.

## 8. Verified sources

| URL | Verified | Date |
|-----|----------|------|
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/content/introduction.htm | Four-layer definitions verbatim, GlobalId rule, EXPRESS / SPF as canonical-and-derived | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/toc.html | Member schema lists for Chapters 5, 6, 7, 8 | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRoot.htm | `IfcRoot` EXPRESS, IfcKernel schema, three direct subtypes | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcElement.htm | `IfcElement` in `IfcProductExtension`, supertype `IfcProduct` | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC2x3/TC1/HTML/ifckernel/ifckernel.htm | IfcKernel as the most abstract layer | 2026-05-20 |
