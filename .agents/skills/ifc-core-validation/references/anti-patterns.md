# IFC Core Validation : Anti-Patterns

Failure modes this skill prevents. Each entry states the mistake and WHY it fails.
All claims are verified against the sources in `methods.md`. Applies to IFC2x3,
IFC4, and IFC4.3.

---

## 1. Treating a file as valid because a viewer opens it

**Mistake** : Concluding a file is valid IFC because it loads and renders in a
desktop or web IFC viewer.

**Why it fails** : Viewers are deliberately permissive. They render partial,
non-conformant, and schema-broken files so a user still sees something. A viewer is
NOT a conformance authority. Validity is defined by the three normative levels
(STEP syntax, IFC schema, normative rules), checked by the buildingSMART Validation
Service. ALWAYS rank the Validation Service result above any viewer behaviour.

---

## 2. Confusing IDS checking with standard validation

**Mistake** : Expecting the buildingSMART Validation Service to confirm that a file
meets a project's contractual information requirements.

**Why it fails** : The Validation Service checks conformance to the IFC **standard**
only : STEP syntax, the EXPRESS schema, and the normative rules. It explicitly
excludes project-specific, national, and organisational requirements. Those belong
to IDS (Information Delivery Specification). A file can be fully valid IFC and still
fail an IDS, because the two ask different questions. ALWAYS route contractual
requirements to IDS, NEVER to the Validation Service.

---

## 3. Treating an Industry Practice warning as a blocker

**Mistake** : Blocking a hand-off or rejecting a file because the Validation Service
reported Industry Practice `warning` results.

**Why it fails** : Industry Practice checks are **non-normative**. They produce
`warning`, never `error`, and a `warning` does NOT invalidate a file. Industry
Practice findings flag deviations from common practice and sensible defaults ; they
are advisory. ALWAYS record warnings and treat the file as valid when all three
normative stages pass. NEVER escalate a `warning` to a conformance failure.

---

## 4. Reading "Informal Proposition" as "optional"

**Mistake** : Telling a user a normative failure can be ignored because it is "only
an Informal Proposition" and the rule is not a ratified Implementer Agreement.

**Why it fails** : Informal Propositions are mandatory for a valid file. The word
"Informal" describes the **ratification status** of the rule (it is not yet ratified
as an Implementer Agreement), NEVER the obligation to satisfy it. An `error` against
an Informal Proposition invalidates the file exactly like an Implementer Agreement
failure. ALWAYS treat both normative subcategories as binding.

---

## 5. Reporting "validation passed" when only STEP syntax ran

**Mistake** : After a STEP syntax error, reporting that earlier stages "passed" or
that the file is "mostly valid".

**Why it fails** : A STEP syntax `error` stops the pipeline. The schema and
normative stages do NOT run, so there is no pass or fail verdict for them : their
results simply do not exist. Reporting them as "passed" is fabrication. ALWAYS fix
the stage 1 syntax error and re-validate before making any claim about stages 2
and 3.

---

## 6. Instantiating an abstract entity

**Mistake** : Writing an instance of an `ABSTRACT` supertype such as
`IfcBuildingElement` (IFC2x3 / IFC4) or `IfcBuiltElement` (IFC4.3) instead of a
concrete subtype.

**Why it fails** : Abstract entities exist only to organize the type hierarchy ; the
EXPRESS schema forbids instantiating them. The Schema Compliance check (stage 2b)
flags this as an `error` and the file is non-conformant. ALWAYS instantiate a
concrete subtype such as `IfcWall`, `IfcSlab`, or `IfcColumn`. Honour the version
rename : the supertype is `IfcBuildingElement` in IFC2x3 / IFC4 and `IfcBuiltElement`
in IFC4.3.

---

## 7. Ignoring dangling references and missing inverse links

**Mistake** : Assuming a file is schema-clean because every line parses, while a
`#id` attribute points to a non-existent or wrong-typed instance, or a required
objectified relationship is absent so an `INVERSE` attribute resolves empty.

**Why it fails** : The IFC instance model is a reference graph. A dangling `#id` is
a hard Schema Compliance `error`. A missing `INVERSE` link is subtler : no single
line is malformed, yet traversal silently breaks (an element with no material, no
property set, or no spatial container). The Schema Compliance check verifies
reference integrity and inverse cardinality precisely to catch both. ALWAYS resolve
every reference and confirm required inverse links exist.

---

## 8. Assuming schema-valid means information-complete

**Mistake** : Concluding that because a file passes all five validation stages it
contains everything a downstream consumer needs.

**Why it fails** : The Validation Service confirms conformance to the IFC standard,
NOT completeness for a use case. A file with no project property sets, no
classification, or no quantities can still be fully valid IFC : the schema does not
require that information to exist. Completeness is a project requirement, checked by
IDS. ALWAYS distinguish "valid" (conforms to the standard) from "complete" (carries
the information a project needs).

---

## 9. Guessing a normative rule's meaning from its code

**Mistake** : Deciding what a rule like `GEM052` or `SPS001` checks from the number
alone, without reading its `.feature` file.

**Why it fails** : The rule code names a functional part and a sequence number, not
the proposition. The actual check, its `Background` applicability (MVD and schema),
and its `Scenario` propositions live in the `.feature` file. A rule may not even
apply to the file at hand : `SPS001` has a `Background` requiring schema `IFC2X3`,
so it never fires on an IFC4 file. ALWAYS read the `.feature` file and its
`Background` before acting on a normative failure.

---

## 10. Using the Validation Service late instead of as the first gate

**Mistake** : Running geometry inspection, property auditing, and project-requirement
checks first, and validating against the standard only at the end.

**Why it fails** : buildingSMART guidance is that validation should be applied at
the **outset** of any IFC model review : it is a foundational conformance gate. A
file that fails STEP syntax or schema compliance cannot be meaningfully reviewed for
geometry or properties, because the very structure those reviews depend on is
broken. ALWAYS validate first, then review geometry, properties, and project
requirements on a file already known to conform.
