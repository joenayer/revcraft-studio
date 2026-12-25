# IFC Core Validation : Methods Reference

Complete reference for the buildingSMART IFC Validation Service pipeline, schema-
conformance checks, the Gherkin normative-rule system, and the functional-part
taxonomy. Applies to IFC2x3, IFC4, and IFC4.3.

All entity names, category names, severities, and prefix codes below are verified
against the official sources listed at the end of this file.

---

## 1. The five-stage validation pipeline

The buildingSMART Validation Service (`validate.buildingsmart.org`) runs five
stages. Stages 1 to 3 are **normative** : a failure (`error`) at any of them makes
the file non-conformant. Stages 4 and 5 are **non-normative**.

### Stage 1 : STEP Syntax

Confirms the file is a well-formed STEP Physical File per **ISO 10303-21**. Checks
the header section structure, instance encoding, and string escaping. A failure
here stops the pipeline : stages 2 and 3 do not run, so their results are
unavailable until the syntax error is fixed.

### Stage 2 : IFC Schema

Two parts :

- **Schema Version** : the schema identifier declared in the `FILE_SCHEMA` header
  entry must match a supported version : `IFC2X3`, `IFC4`, or `IFC4X3_ADD2`. An
  unsupported identifier fails this part before any compliance rule runs.
- **Schema Compliance** : the instances satisfy the EXPRESS schema. See section 2
  for the full check list.

### Stage 3 : Normative Checks

The normative rules that cannot be expressed inside the EXPRESS schema. Two
subcategories :

- **Implementer Agreements** : normative checks ratified as official agreements
  among software implementers.
- **Informal Propositions** : mandatory checks NOT yet ratified as implementer
  agreements, but still required for a valid file.

Both subcategories are binding. An `error` in either invalidates the file. The word
"Informal" describes the ratification status, NEVER the obligation.

### Stage 4 : Industry Practices

Non-normative checks against common practice and sensible defaults. These produce
`warning` results only. An Industry Practice failure NEVER invalidates a file.

### Stage 5 : bSDD Compliance

Non-normative check that classification and property references align with the
buildingSMART Data Dictionary. Informational. This stage is currently disabled in
the service.

---

## 2. Schema-conformance check list (stage 2b)

The Schema Compliance check verifies every instance against the EXPRESS schema :

| Check | What it verifies |
|-------|------------------|
| Attribute types | Every explicit attribute holds a value of the declared type. |
| Cardinality | `OPTIONAL` attributes may be absent ; aggregate bounds (`LIST`, `SET`, `ARRAY`, `BAG` size limits) are respected. |
| `WHERE` rules | Entity-local named propositions inside an entity declaration evaluate true. |
| Global rules | Schema-wide constraints (for example uniqueness rules) hold. |
| Inverse attributes | `INVERSE` links resolve and respect their declared cardinality. |
| Reference integrity | Every `#id` reference resolves to an instance of the correct type ; no dangling references. |
| No abstract instantiation | No instance is written for an `ABSTRACT` supertype. |
| Defined-type domains | `TYPE` defined-type values stay inside their declared base type and constraints. |
| `SELECT` domains | `SELECT` values are instances of one of the listed alternatives. |
| `ENUMERATION` domains | `ENUMERATION` values are one of the declared enumerators. |
| Supported entity types | Every entity is a type that exists in the declared schema version. |

### Abstract entities and the version rename

An `ABSTRACT` supertype exists only to organize the type hierarchy and MUST NEVER
be instantiated. Authoring an instance of an abstract entity fails stage 2b.

Version note : the abstract built-element supertype was renamed across versions.

| Version | Abstract built-element supertype |
|---------|----------------------------------|
| IFC2x3 | `IfcBuildingElement` (abstract) |
| IFC4 | `IfcBuildingElement` (abstract) |
| IFC4.3 | `IfcBuiltElement` (renamed from `IfcBuildingElement`) |

ALWAYS instantiate a concrete subtype (`IfcWall`, `IfcSlab`, `IfcColumn`, ...),
NEVER the supertype, regardless of version.

---

## 3. Severity model

| Severity | Meaning | Effect on validity |
|----------|---------|--------------------|
| `pass` | The check succeeded. Hidden by default in the report UI. | None. |
| `warning` | Non-conformance with a non-normative check. | None : the file stays valid. |
| `error` | Non-conformance with a normative check (stage 1, 2, or 3). | The file is non-conformant. |
| `not applicable` | The check does not apply to this file or schema version. | None. |
| `disabled` | The check is switched off in the service. | None. |

Pass results are hidden by default ; their absence from a report is not a failure
signal. Only an `error` invalidates a file.

---

## 4. The Gherkin normative-rule system

Normative rules that cannot be expressed in EXPRESS are implemented as Gherkin
behaviour-driven specifications in the repository
`https://github.com/buildingSMART/ifc-gherkin-rules` (Python, MIT licensed).

### Architecture

- Rules run as Celery workers inside the validation service.
- Python step implementations back the Gherkin steps and call IfcOpenShell APIs to
  inspect the model.
- Rules are organized under `features/rules/<PREFIX>/`.
- A `.feature` file is named with its rule code, for example
  `SPS001_Basic-spatial-structure-for-buildings.feature`.
- A single rule can be debugged locally with `python test/test_main.py <rulecode>`,
  for example `python test/test_main.py alb001`.

### The `.feature` file structure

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

  Scenario: Agreement142(2) - IfcBuilding assigned to IfcSite
    Given An .IfcSite.
    Given an .IfcBuilding.
    Then It must be assigned to the .IfcSite.
```

| Element | Role |
|---------|------|
| `@implementer-agreement` / `@informal-proposition` | The normative subcategory tag. |
| `@<PREFIX>` | The functional-part tag (see section 5). |
| `@versionN` | Scopes the rule by schema generation. |
| `Feature:` | The rule code and human-readable title. |
| `Background:` | Applicability constraints (MVD, schema). The rule never fires on a file outside this `Background`. |
| `Scenario:` | One independently checkable proposition. |
| `Given` / `Then` | Preconditions and the asserted outcome. |

### Concrete rule examples (verified)

| Rule | Functional part | What it checks |
|------|-----------------|----------------|
| `SPS001` | Spatial breakdown | Basic spatial structure for buildings (for example at most one `IfcSite`). |
| `GEM001` | Geometry representation | Closed-shell edge usage. |
| `GEM003` | Geometry representation | Unique representation identifier. |
| `GEM051` | Geometry representation | Presence of a geometric representation context. |
| `GEM052` | Geometry representation | Correct geometric sub-contexts. |
| `GEM111` | Geometry representation | No duplicated points within a polyloop. |

---

## 5. Functional-part prefix taxonomy

Every normative rule code carries a 3-letter functional-part prefix that names the
schema area it covers. The complete set of functional parts :

| Prefix | Functional part |
|--------|-----------------|
| `PJS` | Project definition (overall context and directory of objects) |
| `GRF` | Georeferencing (geographic location and orientation) |
| `BLT` | Built elements (walls, floors, roofs, stairs, doors, windows, columns) |
| `ASM` | Assemblies (elements composed of other elements) |
| `SPA` | Spaces (rooms, hallways, clearance zones, circulation areas) |
| `VRT` | Virtual elements (imaginary, placeholder, provisional areas) |
| `GEM` | Geometry representation |
| `OJP` | Object placement (location, orientation, scale) |
| `POS` | Positioning elements (objects used to position other elements) |
| `OJT` | Objects typing (elements defined by type or function) |
| `GRP` | Groups (objects grouped by functional or logical criteria) |
| `SPS` | Spatial breakdown (spatial organisation of a project) |
| `MAT` | Materials |
| `PSE` | Properties for object |
| `QTY` | Quantities for objects (dimensions, volume, area, weight) |
| `CLS` | Classification reference |
| `ANN` | Annotations (labels, notes, dimensions) |
| `LAY` | Presentation layer (CAD layer assignment) |
| `CTX` | Presentation colours and textures |
| `POR` | Port connectivity and nesting |
| `STR` | Structural items and actions |
| `CST` | Costing |
| `SDL` | Scheduling of activities |
| `LIB` | Library reference |
| `DOC` | Documentation reference |
| `CTR` | Constraints |
| `VER` | Versioning / revision control |

### Sub-part prefixes

Some functional parts decompose into more specific sub-parts that also appear as
rule-directory prefixes :

| Functional part | Sub-part prefixes |
|-----------------|-------------------|
| Geometry representation | `AXG`, `ALS`, `PBG`, `TAS`, `BRP`, `CSG`, `SWE`, `TFM`, `BBX`, `MPD`, `RCO`, `CPD` |
| Object placement | `LOP`, `LIP`, `GDP` |
| Positioning elements | `GRD`, `ALA`, `ALB`, `RFT` |

Rule directories under `features/rules/` use these prefixes. ALWAYS read the prefix
to locate the schema area a normative failure belongs to.

---

## 6. Validation vs IDS : the scope boundary

The Validation Service checks conformance to the **IFC standard** : STEP syntax, the
EXPRESS schema, and the normative rules. It explicitly **excludes** project-specific,
national, and organisational requirements.

| Question | Tool | In scope of this skill |
|----------|------|------------------------|
| Does the file conform to the IFC standard? | buildingSMART Validation Service | Yes |
| Does the file meet a specific project's information requirements? | IDS (Information Delivery Specification) | No (separate future package) |
| Does the file follow common-practice defaults? | Industry Practice checks (stage 4) | Partial : non-normative |

A file can be fully valid IFC and still fail a project's IDS, because the two ask
different questions. ALWAYS keep the boundary explicit when reporting results.

---

## 7. Verified sources

| Source | What it verifies | Date |
|--------|------------------|------|
| https://buildingsmart.github.io/validate/user/index.html | The five categories, schema sub-parts, normative subcategories, severities, industry-practice = warning | 2026-05-20 |
| https://buildingsmart.github.io/validate/ | Pipeline architecture (Celery, IfcOpenShell, Gherkin) | 2026-05-20 |
| https://technical.buildingsmart.org/services/validation-service/ | Validation as a foundational gate ; IDS excluded | 2026-05-20 |
| https://github.com/buildingSMART/ifc-gherkin-rules | Gherkin rules repo, Python, MIT, single-rule debugging | 2026-05-20 |
| https://github.com/buildingSMART/ifc-gherkin-rules/blob/main/features/Functional-parts.md | The 27 functional-part prefixes and sub-part prefixes | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC4_3/HTML/lexical/IfcGloballyUniqueId.htm | IfcGloballyUniqueId : 22-character compressed GUID | 2026-05-20 |
| https://technical.buildingsmart.org/standards/ifc/ifc-schema-specifications/ifc-release-notes/ | IfcBuildingElement to IfcBuiltElement rename in IFC4.3 | 2026-05-20 |
