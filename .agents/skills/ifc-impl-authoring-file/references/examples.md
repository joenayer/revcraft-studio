# Examples: complete minimal IFC files

Each file below is a complete, copy-paste minimal model: a project, a
site, a building, a ground-floor storey, and one 5.0 by 0.2 by 3.0 metre
wall placed on the storey. The three files differ only where the schema
forces a difference. Entity and attribute names are verified against the
buildingSMART specifications.

The `GlobalId` strings here are illustrative 22-character tokens with the
correct format (first character `0` to `3`, custom base64 alphabet). In a
real authoring tool, ALWAYS derive each `GlobalId` from a fresh 128-bit
UUID and persist it; NEVER reuse these literal strings across different
objects.

## Example 1: minimal IFC4 file

```
ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('minimal-ifc4.ifc','2025-05-20T10:00:00',('OpenAEC'),
  ('OpenAEC Foundation'),'IFC authoring example',
  'IFC authoring example','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPERSON($,'Heijting','Freek',$,$,$,$,$);
#2=IFCORGANIZATION($,'OpenAEC Foundation',$,$,$);
#3=IFCPERSONANDORGANIZATION(#1,#2,$);
#4=IFCAPPLICATION(#2,'1.0','IFC Authoring Example','AUTHEX');
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,1747699200);
#6=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#7=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#8=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);
#9=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);
#10=IFCUNITASSIGNMENT((#6,#7,#8,#9));
#11=IFCCARTESIANPOINT((0.,0.,0.));
#12=IFCAXIS2PLACEMENT3D(#11,$,$);
#13=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#12,$);
#14=IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Body','Model',*,*,*,*,
  #13,$,.MODEL_VIEW.,$);
#15=IFCPROJECT('1aBcD2eFgH3iJkL4mNoP5q',#5,'Minimal Project',
  $,$,$,$,(#13),#10);
#16=IFCLOCALPLACEMENT($,#12);
#17=IFCSITE('2qP5oNm4LkJi3HgFe2DcBa',#5,'Default Site',$,$,#16,$,$,
  .ELEMENT.,$,$,$,$,$);
#18=IFCLOCALPLACEMENT(#16,#12);
#19=IFCBUILDING('3rStUvWxYz0AbCdEfGhIjK',#5,'Default Building',
  $,$,#18,$,$,.ELEMENT.,$,$,$);
#20=IFCLOCALPLACEMENT(#18,#12);
#21=IFCBUILDINGSTOREY('0KjIhGfEdCbA0zYxWvUtSr',#5,'Ground Floor',
  $,$,#20,$,$,.ELEMENT.,0.);
#22=IFCRELAGGREGATES('1LmNoPqRsTuVwXyZ012345',#5,$,$,#15,(#17));
#23=IFCRELAGGREGATES('2$abc_DEF123ghi456JKL7',#5,$,$,#17,(#19));
#24=IFCRELAGGREGATES('3MnOpQrStUvWxYz_$01234',#5,$,$,#19,(#21));
#25=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,5.0,0.2);
#26=IFCDIRECTION((0.,0.,1.));
#27=IFCEXTRUDEDAREASOLID(#25,#12,#26,3.0);
#28=IFCSHAPEREPRESENTATION(#14,'Body','SweptSolid',(#27));
#29=IFCPRODUCTDEFINITIONSHAPE($,$,(#28));
#30=IFCLOCALPLACEMENT(#20,#12);
#31=IFCWALL('0aZ9bY8cX7dW6eV5fU4gT3',#5,'Wall 1',$,$,#30,#29,
  'W-001',.SOLIDWALL.);
#32=IFCRELCONTAINEDINSPATIALSTRUCTURE('1hS2iR3jQ4kP5lO6mN7nM8',
  #5,$,$,(#31),#21);
ENDSEC;
END-ISO-10303-21;
```

### Reading the file top to bottom

- `#1` to `#5`: the ownership chain. `IfcOwnerHistory` is optional in
  IFC4, but supplying it satisfies importers that still expect it.
- `#6` to `#10`: four SI units gathered into one `IfcUnitAssignment`.
- `#11` to `#14`: the geometric frame. `#13` is the `Model` context;
  `#14` is the `Body` sub-context where solid geometry is placed.
- `#15`: the single `IfcProject`. Its `RepresentationContexts` is `(#13)`
  and its `UnitsInContext` is `#10`.
- `#16` to `#21`: the spatial elements with their placements. The site
  placement (`#16`) is absolute; building, storey, and wall placements
  chain upward.
- `#22` to `#24`: `IfcRelAggregates` wires Project to Site to Building to
  Storey.
- `#25` to `#29`: the wall geometry, a 5.0 by 0.2 profile extruded 3.0
  along +Z, wrapped in a shape representation and a product shape.
- `#31`: the wall, referencing placement `#30` and shape `#29`.
- `#32`: `IfcRelContainedInSpatialStructure` places the wall on the
  storey. Without this line the wall is an orphan.

## Example 2: minimal IFC2x3 file

Differences from IFC4 (all forced by the schema):

- `FILE_SCHEMA` is `IFC2X3`.
- The ViewDefinition keyword is `CoordinationView_V2.0`.
- `IfcOwnerHistory` is MANDATORY: every rooted instance MUST reference a
  complete `IfcOwnerHistory`; `$` in that slot is non-conformant.
- The standard wall is `IfcWallStandardCase` with 8 attributes; it has no
  `PredefinedType`.

```
ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView_V2.0]'),'2;1');
FILE_NAME('minimal-ifc2x3.ifc','2025-05-20T10:00:00',('OpenAEC'),
  ('OpenAEC Foundation'),'IFC authoring example',
  'IFC authoring example','');
FILE_SCHEMA(('IFC2X3'));
ENDSEC;
DATA;
#1=IFCPERSON($,'Heijting','Freek',$,$,$,$,$);
#2=IFCORGANIZATION($,'OpenAEC Foundation',$,$,$);
#3=IFCPERSONANDORGANIZATION(#1,#2,$);
#4=IFCAPPLICATION(#2,'1.0','IFC Authoring Example','AUTHEX');
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,1747699200);
#6=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#7=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#8=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);
#9=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);
#10=IFCUNITASSIGNMENT((#6,#7,#8,#9));
#11=IFCCARTESIANPOINT((0.,0.,0.));
#12=IFCAXIS2PLACEMENT3D(#11,$,$);
#13=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#12,$);
#14=IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Body','Model',*,*,*,*,
  #13,$,.MODEL_VIEW.,$);
#15=IFCPROJECT('1aBcD2eFgH3iJkL4mNoP5q',#5,'Minimal Project',
  $,$,$,$,(#13),#10);
#16=IFCLOCALPLACEMENT($,#12);
#17=IFCSITE('2qP5oNm4LkJi3HgFe2DcBa',#5,'Default Site',$,$,#16,$,$,
  .ELEMENT.,$,$,$,$,$);
#18=IFCLOCALPLACEMENT(#16,#12);
#19=IFCBUILDING('3rStUvWxYz0AbCdEfGhIjK',#5,'Default Building',
  $,$,#18,$,$,.ELEMENT.,$,$,$);
#20=IFCLOCALPLACEMENT(#18,#12);
#21=IFCBUILDINGSTOREY('0KjIhGfEdCbA0zYxWvUtSr',#5,'Ground Floor',
  $,$,#20,$,$,.ELEMENT.,0.);
#22=IFCRELAGGREGATES('1LmNoPqRsTuVwXyZ012345',#5,$,$,#15,(#17));
#23=IFCRELAGGREGATES('2$abc_DEF123ghi456JKL7',#5,$,$,#17,(#19));
#24=IFCRELAGGREGATES('3MnOpQrStUvWxYz_$01234',#5,$,$,#19,(#21));
#25=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,5.0,0.2);
#26=IFCDIRECTION((0.,0.,1.));
#27=IFCEXTRUDEDAREASOLID(#25,#12,#26,3.0);
#28=IFCSHAPEREPRESENTATION(#14,'Body','SweptSolid',(#27));
#29=IFCPRODUCTDEFINITIONSHAPE($,$,(#28));
#30=IFCLOCALPLACEMENT(#20,#12);
#31=IFCWALLSTANDARDCASE('0aZ9bY8cX7dW6eV5fU4gT3',#5,'Wall 1',$,$,
  #30,#29,'W-001');
#32=IFCRELCONTAINEDINSPATIALSTRUCTURE('1hS2iR3jQ4kP5lO6mN7nM8',
  #5,$,$,(#31),#21);
ENDSEC;
END-ISO-10303-21;
```

The only line that changes shape is `#31`: `IFCWALLSTANDARDCASE` ends at
the `Tag` attribute (`'W-001'`) and has no `PredefinedType`.

## Example 3: minimal IFC4.3 file

Differences from IFC4:

- `FILE_SCHEMA` is `IFC4X3` (some tools emit `IFC4X3_ADD2`).
- `IfcWall` is a subtype of `IfcBuiltElement`; the name `IfcBuildingElement`
  no longer exists in the schema.
- `IfcWallStandardCase` was removed; ALWAYS use `IfcWall`.
- `IfcBuilding` is a subtype of `IfcFacility` in IFC4.3; `IfcBuildingStorey`
  remains a direct subtype of `IfcSpatialStructureElement`. Entity names and
  attribute lists are unchanged, so the Project to Site to Building to Storey
  chain is written exactly as in IFC4.

```
ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView]'),'2;1');
FILE_NAME('minimal-ifc4x3.ifc','2025-05-20T10:00:00',('OpenAEC'),
  ('OpenAEC Foundation'),'IFC authoring example',
  'IFC authoring example','');
FILE_SCHEMA(('IFC4X3'));
ENDSEC;
DATA;
#1=IFCPERSON($,'Heijting','Freek',$,$,$,$,$);
#2=IFCORGANIZATION($,'OpenAEC Foundation',$,$,$);
#3=IFCPERSONANDORGANIZATION(#1,#2,$);
#4=IFCAPPLICATION(#2,'1.0','IFC Authoring Example','AUTHEX');
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,1747699200);
#6=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#7=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);
#8=IFCSIUNIT(*,.VOLUMEUNIT.,$,.CUBIC_METRE.);
#9=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);
#10=IFCUNITASSIGNMENT((#6,#7,#8,#9));
#11=IFCCARTESIANPOINT((0.,0.,0.));
#12=IFCAXIS2PLACEMENT3D(#11,$,$);
#13=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#12,$);
#14=IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Body','Model',*,*,*,*,
  #13,$,.MODEL_VIEW.,$);
#15=IFCPROJECT('1aBcD2eFgH3iJkL4mNoP5q',#5,'Minimal Project',
  $,$,$,$,(#13),#10);
#16=IFCLOCALPLACEMENT($,#12);
#17=IFCSITE('2qP5oNm4LkJi3HgFe2DcBa',#5,'Default Site',$,$,#16,$,$,
  .ELEMENT.,$,$,$,$,$);
#18=IFCLOCALPLACEMENT(#16,#12);
#19=IFCBUILDING('3rStUvWxYz0AbCdEfGhIjK',#5,'Default Building',
  $,$,#18,$,$,.ELEMENT.,$,$,$);
#20=IFCLOCALPLACEMENT(#18,#12);
#21=IFCBUILDINGSTOREY('0KjIhGfEdCbA0zYxWvUtSr',#5,'Ground Floor',
  $,$,#20,$,$,.ELEMENT.,0.);
#22=IFCRELAGGREGATES('1LmNoPqRsTuVwXyZ012345',#5,$,$,#15,(#17));
#23=IFCRELAGGREGATES('2$abc_DEF123ghi456JKL7',#5,$,$,#17,(#19));
#24=IFCRELAGGREGATES('3MnOpQrStUvWxYz_$01234',#5,$,$,#19,(#21));
#25=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,5.0,0.2);
#26=IFCDIRECTION((0.,0.,1.));
#27=IFCEXTRUDEDAREASOLID(#25,#12,#26,3.0);
#28=IFCSHAPEREPRESENTATION(#14,'Body','SweptSolid',(#27));
#29=IFCPRODUCTDEFINITIONSHAPE($,$,(#28));
#30=IFCLOCALPLACEMENT(#20,#12);
#31=IFCWALL('0aZ9bY8cX7dW6eV5fU4gT3',#5,'Wall 1',$,$,#30,#29,
  'W-001',.SOLIDWALL.);
#32=IFCRELCONTAINEDINSPATIALSTRUCTURE('1hS2iR3jQ4kP5lO6mN7nM8',
  #5,$,$,(#31),#21);
ENDSEC;
END-ISO-10303-21;
```

## Adding a second element

To add (for example) a slab, ALWAYS extend the file in this order:

1. Build the slab geometry: profile, extrusion, `IfcShapeRepresentation`,
   `IfcProductDefinitionShape`.
2. Build the slab placement (`IfcLocalPlacement` relative to the storey).
3. Create the slab entity (`IfcSlab` in IFC4 and IFC4.3) with a fresh
   `GlobalId`.
4. Add the slab to the EXISTING `IfcRelContainedInSpatialStructure` for
   that storey, or create a new one. NEVER leave the slab uncontained.

The skeleton (`#1` to `#24`) is reused unchanged: it is built once per
file.

## Worked GlobalId generation

The 22-character `GlobalId` encodes a 128-bit UUID. The procedure:

1. Generate a version-4 UUID, e.g. `f70dd363-bfe3-495d-84a0-2c02dcb7d4d2`.
2. Treat it as 16 bytes.
3. Encode with the IFC base64 alphabet `0-9`, `A-Z`, `a-z`, `_`, `$`:
   the first byte becomes 2 characters, each following group of 3 bytes
   becomes 4 characters, giving 22 characters total.
4. The result for this UUID is `3t3TDZl_D9NOIWB0BSjzJI` (verified
   example from the buildingSMART `IfcGloballyUniqueId` documentation).

ALWAYS store the resulting string with the logical object and reuse it on
every export. Most IFC libraries (for example IfcOpenShell) expose a
`guid` helper that performs this compression.
