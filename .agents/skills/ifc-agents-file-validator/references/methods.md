# Methods : Validation Pipeline, Anti-Pattern Catalog, Rule Prefixes

The orchestration reference for `ifc-agents-file-validator`. All pipeline
stages, severities, and rule prefixes verified against the buildingSMART
validation service user guide and the `ifc-gherkin-rules` repository on
2026-05-20. Applies to IFC2x3, IFC4 and IFC4.3.

## 1. The five-stage validation pipeline

Source : `https://buildingsmart.github.io/validate/` user guide. The service
assesses conformance to the IFC standard. It explicitly EXCLUDES
project-specific, national, and organisational requirements ; those belong to
IDS and are out of this package scope.

### Stage 1 : STEP Syntax

Confirms the file is a valid STEP Physical File per ISO 10303-21 : header
structure, instance encoding, string escaping. A failure is an `error` and the
file is rejected before any later stage runs. Owning skill :
`ifc-errors-encoding-issues`.

### Stage 2 : Schema Validation

Two parts :

- Version check : the schema identifier MUST match a supported version :
  `IFC2X3`, `IFC4`, or `IFC4X3_ADD2`. Owning skill :
  `ifc-errors-version-mismatch`.
- Compliance check : attributes populated with correct types and cardinalities ;
  inverse attributes and their cardinalities ; entity-scoped `WHERE` rules and
  global rules ; unsupported entity types ; instantiation of abstract entities.
  Owning skill : `ifc-errors-schema-validation`.

A failure at stage 2 is an `error` ; the file is non-conformant.

### Stage 3 : Normative Checks

Normative rules that cannot be expressed in EXPRESS, implemented as Gherkin
behaviour-driven specifications. Two subcategories :

- Implementer Agreements : normative checks ratified as official agreements
  among software implementers.
- Informal Propositions : mandatory checks not yet ratified as implementer
  agreements but still required for a valid file.

A failure in either subcategory is an `error`. Routing is per the functional-
part prefix (section 3).

### Stage 4 : Industry Practice Checks

Non-normative checks against common practice and sensible defaults. Failures
are `warning` only : they do NOT invalidate the file. Owning skill for the
follow-up completeness audit : `ifc-agents-quality-checker`.

### Stage 5 : bSDD Compliance

Validates that classification and property references align with buildingSMART
Data Dictionary definitions. This stage is temporarily DISABLED in the public
service as of service version v0.6.6. ALWAYS report it as `disabled`.

A sixth topic, Digital Application Authentication (file integrity and
authenticity), appears in the service documentation as reference information
and is not a conformance stage.

## 2. The fifteen-item anti-pattern catalog

The validation checklist. Each item : the fault, the detection cue, the
pipeline stage, and the owning `ifc-errors-*` skill.

| # | Fault | Detection cue | Stage | Owning skill |
|---|-------|---------------|-------|--------------|
| 1 | Missing spatial containment | A physical element has no `IfcRelContainedInSpatialStructure` link ; INVERSE `ContainedInStructure` is empty | 3 | `ifc-errors-spatial-structure` |
| 2 | Wrong unit assignment | Coordinate magnitudes inconsistent with the `IfcUnitAssignment` length unit ; model off by 1000x | 2 | `ifc-errors-property-set-mistakes` |
| 3 | Invalid or duplicated GlobalId | Two `IfcRoot` instances share a GlobalId, or a GlobalId is not a valid 22-character compressed GUID | 2 | `ifc-errors-schema-validation` |
| 4 | Geometry without a representation context | An `IfcShapeRepresentation.ContextOfItems` resolves to nothing ; no `IfcGeometricRepresentationContext` exists | 3 | `ifc-errors-geometry-issues` |
| 5 | Abstract-entity instantiation | An instance of an `ABSTRACT SUPERTYPE` entity, for example `IfcBuiltElement` instead of `IfcWall` | 2 | `ifc-errors-schema-validation` |
| 6 | Deprecated or removed entity | `IfcWallStandardCase` or `IfcBuildingElement` in a file declaring a schema that removed or renamed it | 2 | `ifc-errors-version-mismatch` |
| 7 | Broken reference, missing INVERSE | A `#id` points at a non-existent or wrong-typed instance ; a required objectified relationship is absent | 2, 3 | `ifc-errors-broken-references` |
| 8 | Broken or missing material association | An element has no `IfcRelAssociatesMaterial` link ; schedules come back empty | 4 | `ifc-errors-property-set-mistakes` |
| 9 | Missing project-defined property sets | Only default IFC properties present ; user-defined `IfcPropertySet` exports never configured | 4 | `ifc-errors-property-set-mistakes` |
| 10 | STEP encoding or header error | Malformed `FILE_DESCRIPTION` / `FILE_NAME` / `FILE_SCHEMA` ; unescaped characters ; wrong encoding | 1 | `ifc-errors-encoding-issues` |
| 11 | Geometry inconsistent with the declared MVD | Geometry type used is forbidden by the MVD named in `FILE_DESCRIPTION` | 3 | `ifc-errors-geometry-issues` |
| 12 | Duplicated or degenerate geometry | Duplicated points in a poly-loop, colinear arc points, zero-area faces, non-manifold solids | 3 | `ifc-errors-geometry-issues` |
| 13 | Reserved `Pset_` prefix misuse | A custom property set named with the reserved `Pset_` prefix, colliding with the standard library | 2, 5 | `ifc-errors-property-set-mistakes` |
| 14 | MaterialLayerSetUsage on a type object | `IfcMaterialLayerSetUsage` or `IfcMaterialProfileSetUsage` attached to a type instead of an occurrence ; a `WHERE` rule break | 2 | `ifc-errors-property-set-mistakes` |
| 15 | Derived `TotalThickness` set by hand | `IfcMaterialLayerSet.TotalThickness` written explicitly when it is a DERIVED attribute | 2 | `ifc-errors-property-set-mistakes` |

Severity summary : items 1, 4, 7, 11, 12 are stage-3 `error` ; items 3, 5, 6,
14, 15 are stage-2 `error` ; item 10 is a stage-1 `error` ; item 2 is a
stage-2 `error` ; item 13 surfaces at stage 2 (naming) and stage 5 (bSDD) ;
items 8 and 9 are stage-4 `warning`. A `warning` never invalidates the file.

## 3. Gherkin functional-part prefixes

Source : `features/Functional-parts.md` in `buildingSMART/ifc-gherkin-rules`,
verified 2026-05-20. Stage-3 rule codes are a three-letter prefix plus a
number, for example `SPS001`, `GEM051`. The prefix is the routing key.

| Prefix | Functional part |
|--------|-----------------|
| PJS | Project definition |
| GRF | Georeferencing |
| BLT | Built elements |
| ASM | Assemblies |
| SPA | Spaces |
| VRT | Virtual elements |
| GEM | Geometry representation |
| OJP | Object placement |
| POS | Positioning elements |
| OJT | Objects typing |
| GRP | Groups |
| SPS | Spatial breakdown |
| MAT | Materials |
| PSE | Properties for objects |
| QTY | Quantities for objects |
| CLS | Classification reference |
| ANN | Annotations |
| LAY | Presentation layer |
| CTX | Presentation colours and textures |
| POR | Port connectivity and nesting |
| STR | Structural items and actions |
| CST | Costing |
| SDL | Scheduling of activities |
| LIB | Library reference |
| DOC | Documentation reference |
| CTR | Constraints |
| VER | Versioning and revision control |

Geometry sub-parts : AXG, ALS, PBG, TAS, BRP, CSG, SWE, TFM, BBX, MPD, RCO,
CPD. Object-placement sub-parts : LOP, LIP, GDP. Positioning sub-parts : GRD,
ALA, ALB, RFT.

The eleven prefixes the orchestration checklist routes on : PJS, GRF, BLT, GEM,
OJP, SPS, MAT, PSE, QTY, CLS, POR. See SKILL.md Pattern 3 for the prefix to
owning-skill map.

## 4. Outcome severities

Five severities : `pass`, `warning`, `error`, `not applicable`, `disabled`.

| Severity | Invalidates file? | Visible by default? |
|----------|-------------------|---------------------|
| error | yes | yes |
| warning | no | yes |
| pass | no | no, hidden |
| not applicable | no | no, hidden |
| disabled | no | no, hidden |

A check absent from the visible report passed, was not applicable, or was
disabled. ALWAYS read absence as one of those three, NEVER as a skipped
requirement.

## 5. Running a single Gherkin rule

The `ifc-gherkin-rules` repository (Python, MIT licensed) holds the normative
rules under `features/rules/<PREFIX>/`, with files named for example
`SPS001_Basic-spatial-structure-for-buildings.feature`. Rules run as Celery
workers inside the validation service ; Python step implementations back the
Gherkin steps and call IfcOpenShell APIs to inspect the model.

A single rule can be debugged locally :

```
python test/test_main.py alb001
```

Each `.feature` file uses standard Gherkin keywords. Tags classify the rule :
`@implementer-agreement` marks a ratified normative rule, `@SPS` marks the
functional part, `@version2` marks schema applicability. The `Background`
section constrains applicability by MVD and schema. ALWAYS confirm the file's
schema and MVD match the rule `Background` before treating a result as binding.

Verified `SPS001` structure :

```gherkin
@implementer-agreement
@SPS
@version2
Feature: SPS001 - Basic spatial structure for buildings
  Background:
    Given A file with Model View Definition 'CoordinationView_V2.0'
    Given A file with Schema 'IFC2X3'

  Scenario: Agreement141 - maximum of one IfcSite
    Then There must be at most 1 instance(s) of .IfcSite.
```

## 6. Scope boundary : conformance versus completeness

This skill validates SCHEMA CONFORMANCE : the file obeys the IFC standard.

- Conformance is what the buildingSMART validation service checks (stages 1 to
  5). A conformant file is a valid IFC file.
- Completeness is whether the file carries the data a project, a discipline, or
  a handover demanded. A file can be fully conformant and still useless because
  it lacks the required property sets, classifications, or materials.

ALWAYS keep the two separate. Route conformance faults through this skill and
the `ifc-errors-*` skills. Route completeness questions to
`ifc-agents-quality-checker`. Project-specific requirements are expressed in
IDS, which this package does not cover.
