# IFC Core Validation : Worked Examples

Worked scenarios for interpreting IFC validation. Every entity name, category, and
rule code is verified against the sources in `methods.md`. Applies to IFC2x3, IFC4,
and IFC4.3.

---

## Example 1 : Classify a failure by pipeline stage

A reviewer reports four findings on one file. Classify each to find the responsible
stage and decide whether the file is valid.

| Finding | Stage | Severity | Invalidates? |
|---------|-------|----------|--------------|
| "Empty string in `FILE_DESCRIPTION` rejected by the parser" | 1 : STEP Syntax | error | Yes |
| "Schema identifier `IFC4X1` is not supported" | 2a : Schema Version | error | Yes |
| "`IfcWall` references `#42`, which does not exist" | 2b : Schema Compliance | error | Yes |
| "Element is not contained in any spatial structure" | 3 : Normative (SPS) | error | Yes |

Verdict : the file is **invalid**. Because stage 1 already fails, the stage 2 and 3
findings would not even appear in a real Validation Service run : the pipeline stops
at the first STEP syntax error. ALWAYS fix stage 1 first, then re-validate.

---

## Example 2 : Interpret a mixed validation report

A Validation Service report shows :

```
STEP Syntax            : pass
Schema Version         : pass
Schema Compliance      : pass
Normative (agreements) : pass
Normative (propositions): pass
Industry Practices     : warning (3)
bSDD Compliance        : disabled
```

Verdict : the file is **VALID**. All three normative stages pass. The three Industry
Practice findings are `warning`, a non-normative stage : they describe deviations
from common practice and do NOT invalidate the file. `bSDD Compliance` is `disabled`,
which is neutral.

ALWAYS report this as "valid, with 3 industry-practice warnings to review". NEVER
report it as "failed" because of the warnings.

---

## Example 3 : An Informal Proposition failure

A report shows :

```
Normative (agreements)  : pass
Normative (propositions): error (1) - SPS rule
```

Verdict : the file is **INVALID**. An Informal Proposition is a normative check.
Even though it is not ratified as an Implementer Agreement, it is mandatory for
validity. The word "Informal" refers to the ratification status of the rule, NEVER
to whether the rule is optional.

NEVER tell a user "it is only an informal proposition, the file is fine". An
`error` at stage 3 invalidates the file regardless of the subcategory.

---

## Example 4 : Read a Gherkin normative rule

Given this `.feature` file at `features/rules/SPS/SPS001_Basic-spatial-structure-for-buildings.feature` :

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

Read it as :

- `@implementer-agreement` : this is a ratified Implementer Agreement.
- `@SPS` : functional part is Spatial breakdown.
- `@version2` : the rule is scoped to that schema generation.
- `Background` : the rule applies ONLY to a file whose MVD is
  `CoordinationView_V2.0` and whose schema is `IFC2X3`. A file outside that
  `Background` is not checked by this rule.
- `Scenario` : the single proposition is "at most one `IfcSite`".

Conclusion : an IFC4 file is not checked by `SPS001` at all, because the
`Background` requires schema `IFC2X3`. ALWAYS read the `Background` before assuming
a rule applies.

---

## Example 5 : Run a single Gherkin rule locally

To debug one normative rule against a test file, use the repository's local runner :

```bash
# In a clone of buildingSMART/ifc-gherkin-rules
python test/test_main.py alb001
```

This runs only the `ALB001` rule (a positioning-elements sub-part rule) against the
repository's test fixtures. ALWAYS debug one rule code at a time ; the full suite is
large and slow to iterate on.

NEVER hand-edit a rule's Python step implementation to make a file pass : the file
is the artefact under test, not the rule.

---

## Example 6 : Decide validity from the three normative levels

A file is presented with these facts :

- It opens correctly in two desktop IFC viewers.
- STEP syntax : pass.
- Schema compliance : pass.
- Normative checks : one `error` on a `GEM` rule (missing geometric representation
  context, rule `GEM051`).

Verdict : the file is **INVALID**. Two viewers opening it proves nothing : viewers
are permissive and render non-conformant geometry routinely. The single normative
`error` at stage 3 is decisive.

ALWAYS rank the Validation Service result above any viewer behaviour. The viewer is
not a conformance authority ; the Validation Service is.

---

## Example 7 : Separate validation from IDS

A project lead asks : "the Validation Service says the file is valid, but it is
missing the fire-rating properties our contract requires. Is the validation wrong?"

Answer : the validation is correct AND the file is incomplete for the project. These
are two different questions :

- The Validation Service answers "does this conform to the IFC standard?" : yes.
- The project's Exchange Information Requirements are checked by **IDS**, NOT by the
  Validation Service. A missing contractual property set is an IDS failure, not a
  standard-conformance failure.

ALWAYS route project, national, and organisational requirements to IDS. NEVER expect
the Validation Service to enforce them : it explicitly excludes them.

---

## Example 8 : Locate the schema area from a rule prefix

A normative report lists failures with rule codes `PJS003`, `GEM052`, `MAT001`,
`POR014`. Use the functional-part prefix to point the fix at the right schema area :

| Rule code | Prefix | Schema area to inspect |
|-----------|--------|------------------------|
| `PJS003` | `PJS` | Project definition : context, units, object directory |
| `GEM052` | `GEM` | Geometry representation : geometric sub-contexts |
| `MAT001` | `MAT` | Materials : material assignment |
| `POR014` | `POR` | Port connectivity and nesting |

ALWAYS triage normative failures by prefix first : the prefix tells you which part
of the model to open before reading the individual `.feature` file.
