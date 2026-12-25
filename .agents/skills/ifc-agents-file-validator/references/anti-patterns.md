# Anti-Patterns : Validation Process Mistakes

This catalog is about mistakes in the validation PROCESS, not mistakes in IFC
files. The fifteen IFC file faults are in `references/methods.md` section 2 ;
each is owned by an `ifc-errors-*` skill. The entries here are the ways an
orchestrator runs the validation itself wrong.

Determinism : each entry states ALWAYS / NEVER. The phrase "you might want to"
is never used. Verified against the buildingSMART validation service user
guide on 2026-05-20.

## AP-1 : Skipping the STEP-syntax gate

The mistake : running schema or normative checks first, or running all stages
in parallel, instead of clearing stage 1 first.

Why it fails : a file that does not parse as ISO 10303-21 cannot be loaded into
a schema checker. Any stage 2 or stage 3 result reported for an unparseable
file is fabricated. The validation service itself stops at stage 1 on a syntax
error.

The fix : ALWAYS run stage 1 first and alone. On a stage-1 `error`, STOP, and
report stages 2 to 5 as "not checked". NEVER invent later-stage results for a
file that failed to parse.

## AP-2 : Treating a warning as a file-invalidating error

The mistake : reporting a file as NON-CONFORMANT because a stage-4
industry-practice check produced a `warning`.

Why it fails : industry-practice checks are non-normative. A `warning` is
advice about common practice ; it does NOT invalidate the file. Blocking a
valid deliverable on a warning wastes effort and misinforms the user.

The fix : ALWAYS derive the verdict only from stage 1 to 3 `error` findings. A
file with warnings and no errors is CONFORMANT. NEVER let a stage-4 warning
flip the verdict.

## AP-3 : Treating an error as a warning

The mistake : downgrading a stage 2 or stage 3 `error` to advice, and shipping
the file anyway.

Why it fails : schema errors and normative-rule failures invalidate the file.
The file is non-conformant. A strict importer will reject it. Calling an error
a warning ships a broken file under a false "valid" label.

The fix : ALWAYS treat every stage 1 to 3 `error` as file-invalidating. NEVER
report a file with an open error as deliverable.

## AP-4 : Reading a hidden pass as a skipped check

The mistake : seeing that a check the user expected is absent from the visible
report, and concluding the checker skipped it or does not support it.

Why it fails : `pass`, `not applicable`, and `disabled` results are hidden by
default. A check absent from the visible report almost always passed. Reading
absence as a gap sends the user chasing a non-problem.

The fix : ALWAYS read an absent check as `pass`, `not applicable`, or
`disabled`. ALWAYS list disabled and not-applicable stages explicitly in the
report's "not checked" section so absence is never ambiguous.

## AP-5 : Validating against the wrong schema

The mistake : running the stage 2 compliance check, or interpreting stage 3
rules, against a schema version that is not the one the file declares.

Why it fails : `WHERE` rules, abstract-supertype lists, entity names, and
Gherkin rule `Background` conditions all differ between IFC2x3, IFC4 and
IFC4.3. A compliance check against the wrong schema produces both false errors
and false passes.

The fix : ALWAYS read `FILE_SCHEMA` and confirm it is `IFC2X3`, `IFC4`, or
`IFC4X3_ADD2` before stage 2 compliance. ALWAYS confirm each Gherkin rule's
`Background` schema and MVD match the file before treating its result as
binding.

## AP-6 : Confusing schema conformance with project completeness

The mistake : reporting that a file "passed validation" and therefore "is
done", or conversely treating missing project data as a validation error.

Why it fails : the validation service checks conformance to the IFC standard
only. It explicitly excludes project-specific, national, and organisational
requirements. A file with no property sets, no materials, and no rooms can be
fully conformant. Conformance never proves the file carries what a project
demanded.

The fix : ALWAYS state the verdict as "conformant" or "non-conformant", NEVER
as "done" or "complete". ALWAYS route information-completeness questions to
`ifc-agents-quality-checker` and project-requirement questions to IDS, which is
outside this package.

## AP-7 : Improvising fixes inside the validator

The mistake : when a finding appears, editing the IFC file directly from this
skill instead of routing to the owning `ifc-errors-*` skill.

Why it fails : this skill is the conductor. It holds the pipeline order and the
routing map, not the detailed repair procedures. Each `ifc-errors-*` skill
holds the verified entity-level fix, the version annotations, and the
worked examples. Improvising here duplicates that knowledge badly and drifts
from the verified source.

The fix : ALWAYS route each finding to its owning skill per the anti-pattern
map. NEVER author the repair inside `ifc-agents-file-validator`.

## AP-8 : Producing a verdict word instead of a structured report

The mistake : answering a validation request with a single word, "valid" or
"invalid", and nothing else.

Why it fails : a bare verdict hides which stages ran, which were disabled, what
each finding was, and what to do next. The user cannot act on it and cannot
audit it.

The fix : ALWAYS produce the six-section report from SKILL.md Pattern 5 :
header, verdict, errors, warnings, not-checked, next-actions. The verdict is
one line inside the report, never the whole answer.

## AP-9 : Reporting bSDD as passed

The mistake : listing stage 5 (bSDD compliance) as `pass` in the report.

Why it fails : stage 5 is temporarily DISABLED in the public validation
service as of service version v0.6.6. A disabled stage did not run ; reporting
it as `pass` claims a check that never happened.

The fix : ALWAYS report stage 5 as `disabled` and place it in the "not checked"
section. NEVER present a disabled stage as a pass.

## AP-10 : Stopping at the first error

The mistake : finding one stage-2 error and ending the run there, without
completing stage 2 and running stage 3.

Why it fails : stages 2 and 3 each surface multiple independent faults. Stopping
at the first error hides the rest, so the user fixes one fault, re-runs, finds
the next, and iterates slowly. Only stage 1 is a hard stop, because nothing
can run on an unparseable file.

The fix : ALWAYS complete the full set of checks within a stage and run every
stage from 2 onward, collecting ALL findings, before producing the report.
Stop the pipeline ONLY on a stage-1 syntax error.
