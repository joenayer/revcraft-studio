# Methods: entity signatures for the IFC setup skeleton

Every signature below lists explicit attributes in EXPRESS declared
order, which is the exact positional order they take in a STEP (`.ifc`)
instance. Inverse and derived attributes are NOT serialized; a derived
slot is written `*`. Verified against the buildingSMART IFC4.3
specification, with IFC4 ADD2 TC1 and IFC2x3 TC1 deltas noted.

## Ownership entities

These four entities carry no `GlobalId` (they are resource entities, not
`IfcRoot` subtypes).

### IfcPerson

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | Identification | IfcIdentifier | yes |
| 2 | FamilyName | IfcLabel | yes |
| 3 | GivenName | IfcLabel | yes |
| 4 | MiddleNames | LIST OF IfcLabel | yes |
| 5 | PrefixTitles | LIST OF IfcLabel | yes |
| 6 | SuffixTitles | LIST OF IfcLabel | yes |
| 7 | Roles | LIST OF IfcActorRole | yes |
| 8 | Addresses | LIST OF IfcAddress | yes (deprecated) |

`IFCPERSON($,'Heijting','Freek',$,$,$,$,$);`

### IfcOrganization

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | Identification | IfcIdentifier | yes |
| 2 | Name | IfcLabel | no |
| 3 | Description | IfcText | yes |
| 4 | Roles | LIST OF IfcActorRole | yes |
| 5 | Addresses | LIST OF IfcAddress | yes (deprecated) |

`IFCORGANIZATION($,'OpenAEC Foundation',$,$,$);`

### IfcPersonAndOrganization

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | ThePerson | IfcPerson | no |
| 2 | TheOrganization | IfcOrganization | no |
| 3 | Roles | LIST OF IfcActorRole | yes |

`IFCPERSONANDORGANIZATION(#1,#2,$);`

### IfcApplication

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | ApplicationDeveloper | IfcOrganization | no |
| 2 | Version | IfcLabel | no |
| 3 | ApplicationFullName | IfcLabel | no |
| 4 | ApplicationIdentifier | IfcIdentifier | no |

`IFCAPPLICATION(#2,'1.0','IFC Authoring Example','AUTHEX');`

### IfcOwnerHistory

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | OwningUser | IfcPersonAndOrganization | no |
| 2 | OwningApplication | IfcApplication | no |
| 3 | State | IfcStateEnum | yes |
| 4 | ChangeAction | IfcChangeActionEnum | yes |
| 5 | LastModifiedDate | IfcTimeStamp | yes |
| 6 | LastModifyingUser | IfcPersonAndOrganization | yes |
| 7 | LastModifyingApplication | IfcApplication | yes |
| 8 | CreationDate | IfcTimeStamp | no |

`IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,1747699200);`

`IfcChangeActionEnum` values (verified): `NOCHANGE`, `MODIFIED`, `ADDED`,
`DELETED`, `NOTDEFINED`. `IfcTimeStamp` is an integer count of seconds
since 1970-01-01 00:00:00 UTC.

Version note: in IFC2x3, `IfcRoot.OwnerHistory` is MANDATORY, so every
rooted instance MUST reference an `IfcOwnerHistory` and that history MUST
be complete. In IFC4 and IFC4.3, `IfcRoot.OwnerHistory` is OPTIONAL and
may be `$`.

## Unit entities

### IfcSIUnit

`IfcSIUnit` is a subtype of `IfcNamedUnit`. Positional order including
the inherited slots:

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1 | Dimensions | IfcDimensionalExponents | derived; ALWAYS written `*` |
| 2 | UnitType | IfcUnitEnum | the quantity kind |
| 3 | Prefix | IfcSIPrefix | optional; `$` for none |
| 4 | Name | IfcSIUnitName | the SI unit |

`IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);`

`IfcUnitEnum` (30 values, verified) includes `LENGTHUNIT`, `AREAUNIT`,
`VOLUMEUNIT`, `PLANEANGLEUNIT`, `MASSUNIT`, `TIMEUNIT`,
`THERMODYNAMICTEMPERATUREUNIT`, `SOLIDANGLEUNIT`, and others.

`IfcSIUnitName` (30 values, verified) includes `METRE`, `SQUARE_METRE`,
`CUBIC_METRE`, `RADIAN`, `STERADIAN`, `GRAM`, `SECOND`, `KELVIN`,
`NEWTON`, `PASCAL`, `WATT`, `JOULE`.

A common `IfcSIPrefix` is `MILLI` (for millimetre length units). Use `$`
when no prefix applies.

### IfcUnitAssignment

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | Units | SET OF IfcUnit | no |

`IFCUNITASSIGNMENT((#6,#7,#8,#9));`

## Geometric context entities

### IfcCartesianPoint

| # | Attribute | Type |
|---|-----------|------|
| 1 | Coordinates | LIST [1:3] OF IfcLengthMeasure |

`IFCCARTESIANPOINT((0.,0.,0.));`

### IfcDirection

| # | Attribute | Type |
|---|-----------|------|
| 1 | DirectionRatios | LIST [2:3] OF IfcReal |

`IFCDIRECTION((0.,0.,1.));`

### IfcAxis2Placement3D

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | Location | IfcCartesianPoint | no |
| 2 | Axis | IfcDirection (Z axis) | yes; default [0,0,1] |
| 3 | RefDirection | IfcDirection (X axis) | yes; default [1,0,0] |

`IFCAXIS2PLACEMENT3D(#11,$,$);`

`Axis` and `RefDirection` MUST both be present or both omitted.

### IfcGeometricRepresentationContext

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1 | ContextIdentifier | IfcLabel | optional |
| 2 | ContextType | IfcLabel | `'Model'`, `'Plan'`, `'NotDefined'` |
| 3 | CoordinateSpaceDimension | IfcDimensionCount | 2 or 3 |
| 4 | Precision | IfcReal | optional tolerance, e.g. `1.E-05` |
| 5 | WorldCoordinateSystem | IfcAxis2Placement | the engineering origin |
| 6 | TrueNorth | IfcDirection | optional 2D; default [0,1] |

`IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#12,$);`

One context with `ContextType = 'Model'` is mandatory for any project
carrying 3D geometry.

### IfcGeometricRepresentationSubContext

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1 | ContextIdentifier | IfcLabel | e.g. `'Body'`, `'Axis'` |
| 2 | ContextType | IfcLabel | `'Model'` |
| 3 | CoordinateSpaceDimension | derived | ALWAYS `*` |
| 4 | Precision | derived | ALWAYS `*` |
| 5 | WorldCoordinateSystem | derived | ALWAYS `*` |
| 6 | TrueNorth | derived | ALWAYS `*` |
| 7 | ParentContext | IfcGeometricRepresentationContext | required |
| 8 | TargetScale | IfcPositiveRatioMeasure | optional |
| 9 | TargetView | IfcGeometricProjectionEnum | required |
| 10 | UserDefinedTargetView | IfcLabel | optional |

`IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Body','Model',*,*,*,*,#13,$,.MODEL_VIEW.,$);`

`IfcGeometricProjectionEnum` (9 values, verified): `ELEVATION_VIEW`,
`GRAPH_VIEW`, `MODEL_VIEW`, `PLAN_VIEW`, `REFLECTED_PLAN_VIEW`,
`SECTION_VIEW`, `SKETCH_VIEW`, `USERDEFINED`, `NOTDEFINED`. A `Body`
sub-context uses `MODEL_VIEW`; an `Axis` sub-context uses `GRAPH_VIEW`.

## Context root and spatial entities

All entities below are `IfcRoot` subtypes: attributes 1 to 4 are ALWAYS
`GlobalId`, `OwnerHistory`, `Name`, `Description`.

### IfcProject

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1-4 | GlobalId, OwnerHistory, Name, Description | (IfcRoot) | `Name` required by the `HasName` rule |
| 5 | ObjectType | IfcLabel | optional |
| 6 | LongName | IfcLabel | optional |
| 7 | Phase | IfcLabel | optional |
| 8 | RepresentationContexts | SET OF IfcRepresentationContext | the parent context(s) |
| 9 | UnitsInContext | IfcUnitAssignment | the unit assignment |

`IFCPROJECT('1aBcD2eFgH3iJkL4mNoP5q',#5,'Minimal Project',$,$,$,$,(#13),#10);`

A file has exactly one `IfcProject`. The `NoDecomposition` rule requires
`IfcProject.Decomposes` to be empty: nothing aggregates the project.

### IfcLocalPlacement

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | PlacementRelTo | IfcObjectPlacement | yes; `$` means absolute |
| 2 | RelativePlacement | IfcAxis2Placement | no |

`IFCLOCALPLACEMENT(#16,#12);`

### IfcSite

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | GlobalId, OwnerHistory, Name, Description | (IfcRoot) |
| 5 | ObjectType | IfcLabel |
| 6 | ObjectPlacement | IfcObjectPlacement |
| 7 | Representation | IfcProductRepresentation |
| 8 | LongName | IfcLabel |
| 9 | CompositionType | IfcElementCompositionEnum |
| 10 | RefLatitude | IfcCompoundPlaneAngleMeasure |
| 11 | RefLongitude | IfcCompoundPlaneAngleMeasure |
| 12 | RefElevation | IfcLengthMeasure |
| 13 | LandTitleNumber | IfcLabel |
| 14 | SiteAddress | IfcPostalAddress |

`IFCSITE('2qP5oNm4LkJi3HgFe2DcBa',#5,'Default Site',$,$,#16,$,$,.ELEMENT.,$,$,$,$,$);`

`IfcElementCompositionEnum`: `COMPLEX`, `ELEMENT`, `PARTIAL`. Use
`.ELEMENT.` for a normal site, building, or storey.

### IfcBuilding

| # | Attribute | Type |
|---|-----------|------|
| 1-9 | as IfcSite columns 1-9 | |
| 10 | ElevationOfRefHeight | IfcLengthMeasure |
| 11 | ElevationOfTerrain | IfcLengthMeasure |
| 12 | BuildingAddress | IfcPostalAddress |

`IFCBUILDING('3rStUvWxYz0AbCdEfGhIjK',#5,'Default Building',$,$,#18,$,$,.ELEMENT.,$,$,$);`

Version note: in IFC4.3 `IfcBuilding` is a subtype of `IfcFacility`. The
Project to Site to Building to Storey chain remains valid in IFC4.3.

### IfcBuildingStorey

| # | Attribute | Type |
|---|-----------|------|
| 1-9 | as IfcSite columns 1-9 | |
| 10 | Elevation | IfcLengthMeasure |

`IFCBUILDINGSTOREY('0KjIhGfEdCbA0zYxWvUtSr',#5,'Ground Floor',$,$,#20,$,$,.ELEMENT.,0.);`

Version note: in IFC4.3 `IfcBuildingStorey` remains a direct subtype of
`IfcSpatialStructureElement` (the dev-build re-parenting under
`IfcFacilityPart` was reverted in the released schema). `IfcBuilding` is a
subtype of `IfcFacility` in IFC4.3. Entity names and attribute lists are
unchanged, so the Project to Site to Building to Storey chain is written
exactly as in IFC4.

## Relationship entities

### IfcRelAggregates

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1-4 | GlobalId, OwnerHistory, Name, Description | (IfcRoot) | |
| 5 | RelatingObject | IfcObjectDefinition | the whole |
| 6 | RelatedObjects | SET OF IfcObjectDefinition | the parts |

`IFCRELAGGREGATES('1LmNoPqRsTuVwXyZ012345',#5,$,$,#15,(#17));`

Wires the spatial tree: one `IfcRelAggregates` per parent-to-child link.

### IfcRelContainedInSpatialStructure

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1-4 | GlobalId, OwnerHistory, Name, Description | (IfcRoot) | |
| 5 | RelatedElements | SET OF IfcProduct | the physical elements |
| 6 | RelatingStructure | IfcSpatialElement | the one container |

`IFCRELCONTAINEDINSPATIALSTRUCTURE('1hS2iR3jQ4kP5lO6mN7nM8',#5,$,$,(#31),#21);`

The `WR31` rule allows an element in at most one container. Note the
attribute order: `RelatedElements` comes BEFORE `RelatingStructure`,
which is the reverse of `IfcRelAggregates`.

## Geometry entities

### IfcRectangleProfileDef

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1 | ProfileType | IfcProfileTypeEnum | `.AREA.` for swept solids |
| 2 | ProfileName | IfcLabel | optional |
| 3 | Position | IfcAxis2Placement2D | optional; `$` centers at origin |
| 4 | XDim | IfcPositiveLengthMeasure | width |
| 5 | YDim | IfcPositiveLengthMeasure | depth |

`IFCRECTANGLEPROFILEDEF(.AREA.,$,$,5.0,0.2);`

### IfcExtrudedAreaSolid

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1 | SweptArea | IfcProfileDef | profile of `ProfileType = AREA` |
| 2 | Position | IfcAxis2Placement3D | optional |
| 3 | ExtrudedDirection | IfcDirection | sweep direction |
| 4 | Depth | IfcPositiveLengthMeasure | sweep distance |

`IFCEXTRUDEDAREASOLID(#25,#12,#26,3.0);`

`ExtrudedDirection` MUST NOT be perpendicular to the local Z axis.

### IfcShapeRepresentation

`IfcShapeRepresentation` inherits all explicit attributes from
`IfcRepresentation`:

| # | Attribute | Type | Notes |
|---|-----------|------|-------|
| 1 | ContextOfItems | IfcRepresentationContext | the (sub)context |
| 2 | RepresentationIdentifier | IfcLabel | e.g. `'Body'`, `'Axis'` |
| 3 | RepresentationType | IfcLabel | e.g. `'SweptSolid'` |
| 4 | Items | SET OF IfcRepresentationItem | the geometry items |

`IFCSHAPEREPRESENTATION(#14,'Body','SweptSolid',(#27));`

### IfcProductDefinitionShape

Inherits all explicit attributes from `IfcProductRepresentation`:

| # | Attribute | Type | Optional |
|---|-----------|------|----------|
| 1 | Name | IfcLabel | yes |
| 2 | Description | IfcText | yes |
| 3 | Representations | LIST OF IfcRepresentation | no |

`IFCPRODUCTDEFINITIONSHAPE($,$,(#28));`

### IfcWall (IFC4, IFC4.3)

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | GlobalId, OwnerHistory, Name, Description | (IfcRoot) |
| 5 | ObjectType | IfcLabel |
| 6 | ObjectPlacement | IfcObjectPlacement |
| 7 | Representation | IfcProductRepresentation |
| 8 | Tag | IfcIdentifier |
| 9 | PredefinedType | IfcWallTypeEnum |

`IFCWALL('0aZ9bY8cX7dW6eV5fU4gT3',#5,'Wall 1',$,$,#30,#29,'W-001',.SOLIDWALL.);`

`IfcWallTypeEnum` (13 values, verified): `ELEMENTEDWALL`, `MOVABLE`,
`PARAPET`, `PARTITIONING`, `PLUMBINGWALL`, `POLYGONAL`, `RETAININGWALL`,
`SHEAR`, `SOLIDWALL`, `STANDARD`, `WAVEWALL`, `USERDEFINED`,
`NOTDEFINED`. `IfcWall` is a subtype of `IfcBuiltElement` in IFC4.3 and
of `IfcBuildingElement` in IFC4.

### IfcWallStandardCase (IFC2x3)

In IFC2x3, `IfcWall` has no `PredefinedType`; the standard wall is
`IfcWallStandardCase`, a subtype of `IfcWall`, with 8 attributes:

| # | Attribute | Type |
|---|-----------|------|
| 1-4 | GlobalId, OwnerHistory, Name, Description | (IfcRoot) |
| 5 | ObjectType | IfcLabel |
| 6 | ObjectPlacement | IfcObjectPlacement |
| 7 | Representation | IfcProductRepresentation |
| 8 | Tag | IfcIdentifier |

`IFCWALLSTANDARDCASE('0aZ9bY8cX7dW6eV5fU4gT3',#5,'Wall 1',$,$,#30,#29,'W-001');`

`IfcWallStandardCase` was deprecated in IFC4 and removed in IFC4.3.
