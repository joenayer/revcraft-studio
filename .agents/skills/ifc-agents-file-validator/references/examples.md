# Examples : Worked Validation Runs

Worked orchestration runs for `ifc-agents-file-validator`. These show the
pipeline executed in order and the structured report produced. Pipeline stages,
severities, and skill names are verified against the masterplan and the
buildingSMART validation service user guide on 2026-05-20.

## Example 1 : A file that fails at stage 1

Request : "Validate office-model.ifc before I send it to the client."

### Run

```
Stage 1 : STEP Syntax
  FILE_DESCRIPTION descriptor is empty : (('')).
  ISO 10303-21 rejects an empty FILE_DESCRIPTION.
  -> error. STOP the pipeline.

Stages 2 to 5 : NOT RUN. A file that does not parse cannot be schema-checked.
```

### Report

```
File          : office-model.ifc
Declared schema : IFC4 (FILE_SCHEMA), unverified : stage 2 not reached
Declared MVD    : unreadable, header malformed

Verdict : NON-CONFORMANT

Errors :
  Stage 1 | anti-pattern 10 | ifc-errors-encoding-issues
    Empty FILE_DESCRIPTION descriptor rejects the file at STEP syntax.

Warnings : none (stage 4 not reached)

Not checked :
  Stage 2 Schema, Stage 3 Normative, Stage 4 Industry Practice : not run,
  pipeline stopped at stage 1.
  Stage 5 bSDD : disabled in the service (v0.6.6+).

Next actions :
  1. Invoke ifc-errors-encoding-issues to repair the FILE_DESCRIPTION header.
  2. Re-run the full pipeline from stage 1.
```

The lesson : NEVER report stage 2 or 3 results for a file that failed stage 1.
A stop-on-syntax gate produces an honest "not checked" section instead.

## Example 2 : A file that is conformant with warnings

Request : "Is wing-b.ifc valid?"

### Run

```
Stage 1 : STEP Syntax            -> pass (hidden)
Stage 2 : version check          -> pass : FILE_SCHEMA is IFC4
Stage 2 : compliance check       -> pass (hidden)
Stage 3 : Implementer Agreements -> pass (hidden)
Stage 3 : Informal Propositions  -> pass (hidden)
Stage 4 : Industry Practice
  Several IfcWall instances have no IfcRelAssociatesMaterial link.
  -> warning (anti-pattern 8)
  Only default IFC property sets are present ; no project Psets.
  -> warning (anti-pattern 9)
Stage 5 : bSDD                   -> disabled
```

### Report

```
File          : wing-b.ifc
Declared schema : IFC4
Declared MVD    : ReferenceView_V1.2

Verdict : CONFORMANT (with warnings)

Errors : none

Warnings :
  Stage 4 | anti-pattern 8 | ifc-errors-property-set-mistakes
    Walls without a material association ; schedules will be empty.
  Stage 4 | anti-pattern 9 | ifc-errors-property-set-mistakes
    No project-defined property sets ; the model is schema-valid but
    information-incomplete.

Not checked :
  Stage 5 bSDD : disabled in the service (v0.6.6+).

Next actions :
  1. The file is a valid IFC file. It MAY be delivered as-is for schema
     conformance.
  2. For information completeness, invoke ifc-agents-quality-checker and decide
     with the user whether to enrich materials and property sets.
```

The lesson : warnings do NOT invalidate the file. The verdict is CONFORMANT.
NEVER block delivery on a stage-4 warning ; surface it and let the user decide.

## Example 3 : A file that fails at stage 2 and stage 3

Request : "Run a quality gate on bridge.ifc."

### Run

```
Stage 1 : STEP Syntax            -> pass (hidden)
Stage 2 : version check          -> pass : FILE_SCHEMA is IFC4X3_ADD2
Stage 2 : compliance check
  An instance of IfcBuiltElement is present (abstract supertype).
  -> error (anti-pattern 5)
  An IfcBuildingElement instance is present ; that name was renamed to
  IfcBuiltElement in IFC4.3.
  -> error (anti-pattern 6)
Stage 3 : Implementer Agreements
  A GEM051 failure : an IfcShapeRepresentation references no context.
  -> error (anti-pattern 4)
Stage 3 : Informal Propositions  -> pass (hidden)
Stage 4 : Industry Practice      -> pass (hidden)
Stage 5 : bSDD                   -> disabled
```

### Report

```
File          : bridge.ifc
Declared schema : IFC4X3_ADD2
Declared MVD    : ReferenceView_V1.2

Verdict : NON-CONFORMANT

Errors :
  Stage 2 | anti-pattern 5 | ifc-errors-schema-validation
    IfcBuiltElement instantiated directly ; it is an abstract supertype.
  Stage 2 | anti-pattern 6 | ifc-errors-version-mismatch
    IfcBuildingElement used in an IFC4.3 file ; the entity was renamed
    IfcBuiltElement.
  Stage 3 | anti-pattern 4 (GEM051) | ifc-errors-geometry-issues
    A shape representation has no resolvable representation context.

Warnings : none

Not checked :
  Stage 5 bSDD : disabled in the service (v0.6.6+).

Next actions :
  1. ifc-errors-schema-validation : replace abstract IfcBuiltElement instances
     with concrete leaf subtypes.
  2. ifc-errors-version-mismatch : apply the IFC4.3 rename matrix.
  3. ifc-errors-geometry-issues : add the missing representation context.
  4. Re-run the full pipeline from stage 1.
```

The lesson : route each error to its owning skill rather than improvising the
fix. The validator orchestrates ; the `ifc-errors-*` skills hold the repairs.

## Example 4 : Triaging an existing validation report

Request : "The buildingSMART validation report says my file passed, but the
client says the rooms are missing. Triage this."

### Triage

```
Read the report : verdict valid, no error rows, no warning rows.
|
+-- Any error?  No. The file IS schema-conformant.
+-- Any warning? No.
+-- The expected room data is absent from the file, but absent data is not a
    schema fault : an IFC file with no IfcSpace instances is still valid IFC.
```

### Conclusion

```
The validation report is correct : the file is CONFORMANT.
The missing rooms are a PROJECT INFORMATION gap, not a schema fault.
Schema validity never proves completeness.

Next action :
  Invoke ifc-agents-quality-checker to audit information completeness
  (presence of IfcSpace instances, spatial containment, room properties).
  Project-specific room requirements belong to IDS, outside this package.
```

The lesson : a clean validation report answers "is this valid IFC", NEVER
"does this file carry what the project needed". Keep conformance and
completeness separate, and route completeness to `ifc-agents-quality-checker`.
