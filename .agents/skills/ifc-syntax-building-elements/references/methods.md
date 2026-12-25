# IFC Building Elements : Methods Reference

Complete verified entity definitions and `PredefinedType` enumerations for the
building-element entities. Every EXPRESS block and enum list below was verified via
WebFetch against the IFC4.3.2 official HTML specification on 2026-05-20, with IFC4
and IFC2x3 deltas verified against the IFC4 ADD2 TC1 and IFC2x3 TC1 specifications.

Applies to IFC2x3, IFC4, IFC4.3.

## The supertype : IfcBuiltElement / IfcBuildingElement

- IFC2x3 and IFC4 : the abstract supertype is `IfcBuildingElement`.
- IFC4.3 : the IFC4.3.0.0 CHANGE note states the entity was renamed from
  `IfcBuildingElement` and made non-abstract. The name `IfcBuildingElement` returns
  HTTP 404 in the IFC4.3 lexical documentation.

Supertype chain (IFC4.3) :
`IfcRoot` to `IfcObjectDefinition` to `IfcObject` to `IfcProduct` to `IfcElement` to
`IfcBuiltElement` to the concrete element.

Inherited attributes that matter for elements :
`GlobalId`, `OwnerHistory`, `Name`, `Description` (`IfcRoot`) ; `ObjectType`
(`IfcObject`, used when `PredefinedType` is `USERDEFINED`) ; `ObjectPlacement`,
`Representation` (`IfcProduct`) ; `Tag` (`IfcElement`, an occurrence serial number).

## The common element shape

`IfcWall`, `IfcSlab`, `IfcBeam`, `IfcColumn`, `IfcMember`, `IfcPlate`, `IfcRoof`,
`IfcCovering`, `IfcStair`, `IfcRailing`, `IfcFooting` share one shape. `IfcWall` is
shown verbatim (IFC4.3) as the representative :

```
ENTITY IfcWall
 SUPERTYPE OF (ONEOF
	(IfcWallStandardCase))
 SUBTYPE OF (IfcBuiltElement);
	PredefinedType : OPTIONAL IfcWallTypeEnum;
 WHERE
	CorrectPredefinedType : NOT(EXISTS(PredefinedType)) OR
	(PredefinedType <> IfcWallTypeEnum.USERDEFINED) OR
	((PredefinedType = IfcWallTypeEnum.USERDEFINED) AND EXISTS (SELF\IfcObject.ObjectType));
	CorrectTypeAssigned : (SIZEOF(IsTypedBy) = 0) OR
	('IFC4X3_DEV.IFCWALLTYPE' IN TYPEOF(SELF\IfcObject.IsTypedBy[1].RelatingType));
END_ENTITY;
```

`IfcSlab`, `IfcBeam`, `IfcColumn`, `IfcMember`, `IfcPlate`, `IfcRoof`, `IfcStair`,
`IfcRailing`, `IfcFooting` are identical apart from the entity name, the
`PredefinedType` enum, and the schema-qualified type name in `CorrectTypeAssigned` ;
they carry no `SUPERTYPE OF` clause in IFC4.3. `IfcCovering` adds two inverse
attributes :

```
ENTITY IfcCovering
 SUBTYPE OF (IfcBuiltElement);
	PredefinedType : OPTIONAL IfcCoveringTypeEnum;
 INVERSE
	CoversSpaces : SET [0:1] OF IfcRelCoversSpaces FOR RelatedCoverings;
	CoversElements : SET [0:1] OF IfcRelCoversBldgElements FOR RelatedCoverings;
 WHERE
	CorrectPredefinedType : ... ;
	CorrectTypeAssigned : ... ;
END_ENTITY;
```

The schema-qualified prefix shown as `IFC4X3_DEV` in `CorrectTypeAssigned` is the
schema identifier of the IFC4.3 specification snapshot ; the IFC4 specification uses
the prefix `IFCSHAREDBLDGELEMENTS` (for example `IFCSHAREDBLDGELEMENTS.IfcWallType`).
The rule logic is identical.

The two WHERE rules :

- `CorrectPredefinedType` : if `PredefinedType` is `USERDEFINED`, the inherited
  `IfcObject.ObjectType` MUST be set.
- `CorrectTypeAssigned` : if the occurrence is typed (`IsTypedBy` non-empty), the
  relating type MUST be the matching `*Type` entity.

## IfcDoor

```
ENTITY IfcDoor
 SUBTYPE OF (IfcBuiltElement);
	OverallHeight : OPTIONAL IfcPositiveLengthMeasure;
	OverallWidth : OPTIONAL IfcPositiveLengthMeasure;
	PredefinedType : OPTIONAL IfcDoorTypeEnum;
	OperationType : OPTIONAL IfcDoorTypeOperationEnum;
	UserDefinedOperationType : OPTIONAL IfcLabel;
 WHERE
	CorrectPredefinedType : NOT(EXISTS(PredefinedType)) OR
	(PredefinedType <> IfcDoorTypeEnum.USERDEFINED) OR
	((PredefinedType = IfcDoorTypeEnum.USERDEFINED) AND EXISTS (SELF\IfcObject.ObjectType));
	CorrectTypeAssigned : (SIZEOF(IsTypedBy) = 0) OR
	('IFC4X3_DEV.IFCDOORTYPE' IN TYPEOF(SELF\IfcObject.IsTypedBy[1].RelatingType));
END_ENTITY;
```

IFC2x3 form : `IfcDoor SUBTYPE OF (IfcBuildingElement)` with ONLY `OverallHeight` and
`OverallWidth`. `PredefinedType`, `OperationType`, `UserDefinedOperationType` were
added in IFC4 ; in IFC2x3 the operation type was carried on `IfcDoorStyle`.

## IfcWindow

```
ENTITY IfcWindow
 SUBTYPE OF (IfcBuiltElement);
	OverallHeight : OPTIONAL IfcPositiveLengthMeasure;
	OverallWidth : OPTIONAL IfcPositiveLengthMeasure;
	PredefinedType : OPTIONAL IfcWindowTypeEnum;
	PartitioningType : OPTIONAL IfcWindowTypePartitioningEnum;
	UserDefinedPartitioningType : OPTIONAL IfcLabel;
 WHERE
	CorrectPredefinedType : NOT(EXISTS(PredefinedType)) OR
	(PredefinedType <> IfcWindowTypeEnum.USERDEFINED) OR
	((PredefinedType = IfcWindowTypeEnum.USERDEFINED) AND EXISTS (SELF\IfcObject.ObjectType));
	CorrectTypeAssigned : (SIZEOF(IsTypedBy) = 0) OR
	('IFC4X3_DEV.IFCWINDOWTYPE' IN TYPEOF(SELF\IfcObject.IsTypedBy[1].RelatingType));
END_ENTITY;
```

IFC2x3 form : `IfcWindow SUBTYPE OF (IfcBuildingElement)` with ONLY `OverallHeight`
and `OverallWidth`. `PredefinedType`, `PartitioningType`,
`UserDefinedPartitioningType` were added in IFC4.

## IfcBuildingElementProxy

```
ENTITY IfcBuildingElementProxy
 SUBTYPE OF (IfcBuiltElement);
	PredefinedType : OPTIONAL IfcBuildingElementProxyTypeEnum;
 WHERE
	CorrectPredefinedType : ... ;
	CorrectTypeAssigned : ... ;
END_ENTITY;
```

The entity keeps the name `IfcBuildingElementProxy` in IFC4.3 ; only the abstract
supertype `IfcBuildingElement` was renamed. In IFC2x3 and IFC4 it is
`SUBTYPE OF (IfcBuildingElement)`. The matching type object is
`IfcBuildingElementProxyType`.

## IfcOpeningElement

```
ENTITY IfcOpeningElement
 SUBTYPE OF (IfcFeatureElementSubtraction);
	PredefinedType : OPTIONAL IfcOpeningElementTypeEnum;
 INVERSE
	HasFillings : SET [0:?] OF IfcRelFillsElement FOR RelatingOpeningElement;
 WHERE
	CorrectPredefinedType : NOT(EXISTS(PredefinedType)) OR
	(PredefinedType <> IfcOpeningElementTypeEnum.USERDEFINED) OR
	((PredefinedType = IfcOpeningElementTypeEnum.USERDEFINED) AND EXISTS (SELF\IfcObject.ObjectType));
END_ENTITY;
```

Supertype chain : `IfcRoot` to `IfcObjectDefinition` to `IfcObject` to `IfcProduct`
to `IfcElement` to `IfcFeatureElement` to `IfcFeatureElementSubtraction` to
`IfcOpeningElement`. `PredefinedType` was added in IFC4. The `HasFillings` inverse
reaches the `IfcRelFillsElement` instances that fill the opening.

`IfcOpeningElementTypeEnum` (verified, 4 values) : `OPENING`, `RECESS`,
`USERDEFINED`, `NOTDEFINED`.

## The three relationship entities

```
ENTITY IfcRelContainedInSpatialStructure
 SUBTYPE OF (IfcRelConnects);
	RelatedElements : SET [1:?] OF IfcProduct;
	RelatingStructure : IfcSpatialElement;
 WHERE
	WR31 : SIZEOF(QUERY(temp <* RelatedElements |
	'IFC4X3_DEV.IFCSPATIALSTRUCTUREELEMENT' IN TYPEOF(temp))) = 0;
END_ENTITY;
```

`WR31` forbids spatial structure elements in `RelatedElements` ; the spatial tree
itself is built with `IfcRelAggregates`.

```
ENTITY IfcRelVoidsElement
 SUBTYPE OF (IfcRelDecomposes);
	RelatingBuildingElement : IfcElement;
	RelatedOpeningElement : IfcFeatureElementSubtraction;
END_ENTITY;
```

A 1-to-1 relationship : it subtracts ONE opening from ONE element. `RelatedOpeningElement`
is typed `IfcFeatureElementSubtraction`, the supertype of `IfcOpeningElement`.

```
ENTITY IfcRelFillsElement
 SUBTYPE OF (IfcRelConnects);
	RelatingOpeningElement : IfcOpeningElement;
	RelatedBuildingElement : IfcElement;
END_ENTITY;
```

A 1-to-1 relationship : it fills ONE opening with ONE element (door, window). The
"Relating" anchor is the opening here, the wall in `IfcRelVoidsElement`.

## PredefinedType enumerations (all verified IFC4.3)

### IfcWallTypeEnum (13)

`ELEMENTEDWALL`, `MOVABLE`, `PARAPET`, `PARTITIONING`, `PLUMBINGWALL`, `POLYGONAL`,
`RETAININGWALL`, `SHEAR`, `SOLIDWALL`, `STANDARD`, `WAVEWALL`, `USERDEFINED`,
`NOTDEFINED`.

### IfcSlabTypeEnum (11)

`APPROACH_SLAB`, `BASESLAB`, `FLOOR`, `LANDING`, `PAVING`, `ROOF`, `SIDEWALK`,
`TRACKSLAB`, `WEARING`, `USERDEFINED`, `NOTDEFINED`.

### IfcBeamTypeEnum (14)

`BEAM`, `CORNICE`, `DIAPHRAGM`, `EDGEBEAM`, `GIRDER_SEGMENT`, `HATSTONE`,
`HOLLOWCORE`, `JOIST`, `LINTEL`, `PIERCAP`, `SPANDREL`, `T_BEAM`, `USERDEFINED`,
`NOTDEFINED`.

### IfcColumnTypeEnum (7)

`COLUMN`, `PIERSTEM`, `PIERSTEM_SEGMENT`, `PILASTER`, `STANDCOLUMN`, `USERDEFINED`,
`NOTDEFINED`.

### IfcMemberTypeEnum (21)

`ARCH_SEGMENT`, `BRACE`, `CHORD`, `COLLAR`, `MEMBER`, `MULLION`, `PLATE`, `POST`,
`PURLIN`, `RAFTER`, `STAY_CABLE`, `STIFFENING_RIB`, `STRINGER`, `STRUCTURALCABLE`,
`STRUT`, `STUD`, `SUSPENDER`, `SUSPENSION_CABLE`, `TIEBAR`, `USERDEFINED`,
`NOTDEFINED`.

### IfcPlateTypeEnum (11)

`BASE_PLATE`, `COVER_PLATE`, `CURTAIN_PANEL`, `FLANGE_PLATE`, `GUSSET_PLATE`,
`SHEET`, `SPLICE_PLATE`, `STIFFENER_PLATE`, `WEB_PLATE`, `USERDEFINED`,
`NOTDEFINED`.

### IfcDoorTypeEnum (7)

`BOOM_BARRIER`, `DOOR`, `GATE`, `TRAPDOOR`, `TURNSTILE`, `USERDEFINED`,
`NOTDEFINED`.

### IfcDoorTypeOperationEnum (25)

`DOUBLE_DOOR_DOUBLE_SWING`, `DOUBLE_DOOR_FOLDING`, `DOUBLE_DOOR_LIFTING_VERTICAL`,
`DOUBLE_DOOR_SINGLE_SWING`, `DOUBLE_DOOR_SINGLE_SWING_OPPOSITE_LEFT`,
`DOUBLE_DOOR_SINGLE_SWING_OPPOSITE_RIGHT`, `DOUBLE_DOOR_SLIDING`,
`DOUBLE_SWING_LEFT`, `DOUBLE_SWING_RIGHT`, `FOLDING_TO_LEFT`, `FOLDING_TO_RIGHT`,
`LIFTING_HORIZONTAL`, `LIFTING_VERTICAL_LEFT`, `LIFTING_VERTICAL_RIGHT`, `REVOLVING`,
`REVOLVING_VERTICAL`, `ROLLINGUP`, `SINGLE_SWING_LEFT`, `SINGLE_SWING_RIGHT`,
`SLIDING_TO_LEFT`, `SLIDING_TO_RIGHT`, `SWING_FIXED_LEFT`, `SWING_FIXED_RIGHT`,
`USERDEFINED`, `NOTDEFINED`.

### IfcWindowTypeEnum (5)

`LIGHTDOME`, `SKYLIGHT`, `WINDOW`, `USERDEFINED`, `NOTDEFINED`.

### IfcWindowTypePartitioningEnum (11)

`DOUBLE_PANEL_HORIZONTAL`, `DOUBLE_PANEL_VERTICAL`, `SINGLE_PANEL`,
`TRIPLE_PANEL_BOTTOM`, `TRIPLE_PANEL_HORIZONTAL`, `TRIPLE_PANEL_LEFT`,
`TRIPLE_PANEL_RIGHT`, `TRIPLE_PANEL_TOP`, `TRIPLE_PANEL_VERTICAL`, `USERDEFINED`,
`NOTDEFINED`.

### IfcRoofTypeEnum (15)

`BARREL_ROOF`, `BUTTERFLY_ROOF`, `DOME_ROOF`, `FLAT_ROOF`, `FREEFORM`, `GABLE_ROOF`,
`GAMBREL_ROOF`, `HIPPED_GABLE_ROOF`, `HIP_ROOF`, `MANSARD_ROOF`, `PAVILION_ROOF`,
`RAINBOW_ROOF`, `SHED_ROOF`, `USERDEFINED`, `NOTDEFINED`.

### IfcCoveringTypeEnum (14)

`CEILING`, `CLADDING`, `COPING`, `FLOORING`, `INSULATION`, `MEMBRANE`, `MOLDING`,
`ROOFING`, `SKIRTINGBOARD`, `SLEEVING`, `TOPPING`, `WRAPPING`, `USERDEFINED`,
`NOTDEFINED`.

### IfcStairTypeEnum (17)

`CURVED_RUN_STAIR`, `DOUBLE_RETURN_STAIR`, `HALF_TURN_STAIR`, `HALF_WINDING_STAIR`,
`LADDER`, `QUARTER_TURN_STAIR`, `QUARTER_WINDING_STAIR`, `SPIRAL_STAIR`,
`STRAIGHT_RUN_STAIR`, `THREE_QUARTER_TURN_STAIR`, `THREE_QUARTER_WINDING_STAIR`,
`TWO_CURVED_RUN_STAIR`, `TWO_QUARTER_TURN_STAIR`, `TWO_QUARTER_WINDING_STAIR`,
`TWO_STRAIGHT_RUN_STAIR`, `USERDEFINED`, `NOTDEFINED`.

### IfcRailingTypeEnum (6)

`BALUSTRADE`, `FENCE`, `GUARDRAIL`, `HANDRAIL`, `USERDEFINED`, `NOTDEFINED`.

### IfcFootingTypeEnum (7)

`CAISSON_FOUNDATION`, `FOOTING_BEAM`, `PAD_FOOTING`, `PILE_CAP`, `STRIP_FOOTING`,
`USERDEFINED`, `NOTDEFINED`.

### IfcBuildingElementProxyTypeEnum (7)

`COMPLEX`, `ELEMENT`, `PARTIAL`, `PROVISIONFORSPACE`, `PROVISIONFORVOID`,
`USERDEFINED`, `NOTDEFINED`. The IFC4.3 documentation marks `COMPLEX`, `ELEMENT`,
`PARTIAL` as kept only for upward compatibility, and `PROVISIONFORSPACE` /
`PROVISIONFORVOID` as deprecated in favour of `IfcVirtualElement`.

## IFC4.3 infrastructure elements

These subtypes of `IfcBuiltElement` exist ONLY in IFC4.3 :

- `IfcCourse` : a layer / course of a built-up element (a course of bricks, a base
  course of a pavement).
- `IfcKerb` : a kerb or curb edging element.
- `IfcPavement` : a pavement surface-layer element.
- `IfcRail` : a running rail of a railway track.
- `IfcBearing` : a structural bearing transferring load between elements.

## Version difference summary

| Item | IFC2x3 | IFC4 | IFC4.3 |
|------|--------|------|--------|
| Abstract supertype | `IfcBuildingElement` | `IfcBuildingElement` | `IfcBuiltElement` (renamed, non-abstract) |
| Occurrence `PredefinedType` | absent | present | present |
| `IfcDoor` attributes | `OverallHeight`, `OverallWidth` | + `PredefinedType`, `OperationType`, `UserDefinedOperationType` | same as IFC4 |
| `IfcWindow` attributes | `OverallHeight`, `OverallWidth` | + `PredefinedType`, `PartitioningType`, `UserDefinedPartitioningType` | same as IFC4 |
| `IfcWallStandardCase` | present | present | present, DEPRECATED |
| `IfcWallElementedCase` | absent | present | DELETED |
| `IfcSlabStandardCase` / `IfcSlabElementedCase` / `IfcBeamStandardCase` / `IfcColumnStandardCase` / `IfcMemberStandardCase` / `IfcPlateStandardCase` | absent | present | DELETED |
| `IfcOpeningElement.PredefinedType` | absent | present | present |
| Infrastructure (`IfcCourse`, `IfcKerb`, `IfcPavement`, `IfcRail`, `IfcBearing`) | absent | absent | present |

## Verified sources

| URL | Verified |
|-----|----------|
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcWall.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSlab.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcBeam.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcColumn.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcMember.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcPlate.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcDoor.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcWindow.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRoof.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcCovering.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcStair.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRailing.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcFooting.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcOpeningElement.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelContainedInSpatialStructure.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelVoidsElement.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRelFillsElement.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/Ifc*TypeEnum.htm (14 enum pages) | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC4/ADD2_TC1/HTML/schema/ifcsharedbldgelements/lexical/ifcwall.htm | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC2x3/TC1/HTML/ifcsharedbldgelements/lexical/ifcwall.htm | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC2x3/TC1/HTML/ifcsharedbldgelements/lexical/ifcdoor.htm | 2026-05-20 |
