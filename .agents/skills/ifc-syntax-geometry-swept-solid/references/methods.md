# IFC Swept Solid Geometry : Methods Reference

Complete verified entity definitions for the swept-solid family. Every EXPRESS block
below was verified via WebFetch against the IFC4.3.2 official HTML specification on
2026-05-20, with IFC4 and IFC2x3 deltas verified against the IFC4 ADD2 TC1 and
IFC2x3 TC1 specifications.

Applies to IFC2x3, IFC4, IFC4.3.

The schema-qualified prefix shown as `IFC4X3_DEV` inside WHERE rules is the schema
identifier of the IFC4.3 specification snapshot ; the rule logic does not depend on
it.

## IfcSweptAreaSolid : the abstract supertype

IFC4.3 :

```
ENTITY IfcSweptAreaSolid
 ABSTRACT SUPERTYPE OF (ONEOF
	(IfcDirectrixCurveSweptAreaSolid
	,IfcExtrudedAreaSolid
	,IfcRevolvedAreaSolid))
 SUBTYPE OF (IfcSolidModel);
	SweptArea : IfcProfileDef;
	Position : OPTIONAL IfcAxis2Placement3D;
 WHERE
	SweptAreaType : SweptArea.ProfileType = IfcProfileTypeEnum.Area;
END_ENTITY;
```

Supertype chain : `IfcRepresentationItem` to `IfcGeometricRepresentationItem` to
`IfcSolidModel` to `IfcSweptAreaSolid`.

- `SweptArea` : `IfcProfileDef`, required. The cross-section, given in the XY plane
  of the position coordinate system.
- `Position` : `IfcAxis2Placement3D`. OPTIONAL from IFC4 ; MANDATORY in IFC2x3.
- `SweptAreaType` : the profile MUST have `ProfileType = AREA`.

IFC4 form : `ABSTRACT SUPERTYPE OF (ONEOF(IfcExtrudedAreaSolid,
IfcFixedReferenceSweptAreaSolid, IfcRevolvedAreaSolid, IfcSurfaceCurveSweptAreaSolid))`.
IFC2x3 form : `ABSTRACT SUPERTYPE OF (ONEOF(IfcExtrudedAreaSolid, IfcRevolvedAreaSolid,
IfcSurfaceCurveSweptAreaSolid))`, `Position` mandatory, the WHERE rule named `WR22`.

## IfcExtrudedAreaSolid

```
ENTITY IfcExtrudedAreaSolid
 SUPERTYPE OF (ONEOF
	(IfcExtrudedAreaSolidTapered))
 SUBTYPE OF (IfcSweptAreaSolid);
	ExtrudedDirection : IfcDirection;
	Depth : IfcPositiveLengthMeasure;
 WHERE
	ValidExtrusionDirection : IfcDotProduct(IfcRepresentationItem() ||
		IfcGeometricRepresentationItem() || IfcDirection([0.0,0.0,1.0]),
		SELF.ExtrudedDirection) <> 0.0;
END_ENTITY;
```

- `ExtrudedDirection` : `IfcDirection`, required. The direction the profile moves.
- `Depth` : `IfcPositiveLengthMeasure`, required. The distance moved.
- `ValidExtrusionDirection` : the dot product of `ExtrudedDirection` with the local
  Z axis `[0,0,1]` must be non-zero. `ExtrudedDirection` cannot be perpendicular to
  local Z. The standard value `(0.,0.,1.)` gives a dot product of `1.0`.

In IFC2x3 `IfcExtrudedAreaSolid` carries no `SUPERTYPE OF` clause :
`IfcExtrudedAreaSolidTapered` was added in IFC4.

### IfcExtrudedAreaSolidTapered

```
ENTITY IfcExtrudedAreaSolidTapered
 SUBTYPE OF (IfcExtrudedAreaSolid);
	EndSweptArea : IfcProfileDef;
 WHERE
	CorrectProfileAssignment : IfcTaperedSweptAreaProfiles(SELF\IfcSweptAreaSolid.SweptArea, SELF.EndSweptArea);
END_ENTITY;
```

`EndSweptArea` is a second profile at the end of the extrusion, producing a tapered
solid. `CorrectProfileAssignment` requires the start and end profiles to be
compatible. NEW IN IFC4 ; absent in IFC2x3.

## IfcRevolvedAreaSolid

```
ENTITY IfcRevolvedAreaSolid
 SUPERTYPE OF (ONEOF
	(IfcRevolvedAreaSolidTapered))
 SUBTYPE OF (IfcSweptAreaSolid);
	Axis : IfcAxis1Placement;
	Angle : IfcPlaneAngleMeasure;
 DERIVE
	AxisLine : IfcLine := IfcRepresentationItem() || IfcGeometricRepresentationItem()
		|| IfcCurve() || IfcLine(Axis.Location, IfcRepresentationItem()
		|| IfcGeometricRepresentationItem() || IfcVector(Axis.Z,1.0));
 WHERE
	AxisDirectionInXY : Axis.Z.DirectionRatios[3] = 0.0;
	AxisStartInXY : ('IFC4X3_DEV.IFCCARTESIANPOINT' IN TYPEOF(Axis.Location))
		AND (Axis.Location\IfcCartesianPoint.Coordinates[3] = 0.0);
END_ENTITY;
```

- `Axis` : `IfcAxis1Placement`, required. The axis the profile is revolved around.
- `Angle` : `IfcPlaneAngleMeasure`, required. The revolution angle.
- `AxisLine` : DERIVED, the axis exposed as a formal line ; never serialized.
- `AxisDirectionInXY` : the axis direction must have a zero Z ratio.
- `AxisStartInXY` : the axis start point must have a zero Z coordinate.

`IfcRevolvedAreaSolidTapered` (NEW IN IFC4) adds an end profile, like the extruded
tapered solid. In IFC2x3 `IfcRevolvedAreaSolid` carries no `SUPERTYPE OF` clause.

## The directrix family

### IfcDirectrixCurveSweptAreaSolid

```
ENTITY IfcDirectrixCurveSweptAreaSolid
 ABSTRACT SUPERTYPE OF (ONEOF
	(IfcFixedReferenceSweptAreaSolid
	,IfcSurfaceCurveSweptAreaSolid))
 SUBTYPE OF (IfcSweptAreaSolid);
	Directrix : IfcCurve;
	StartParam : OPTIONAL IfcCurveMeasureSelect;
	EndParam : OPTIONAL IfcCurveMeasureSelect;
 WHERE
	DirectrixBounded : (EXISTS(StartParam) AND EXISTS(EndParam)) OR
		(SIZEOF(['IFC4X3_DEV.IFCCONIC', 'IFC4X3_DEV.IFCBOUNDEDCURVE'] * TYPEOF(Directrix)) = 1);
END_ENTITY;
```

- `Directrix` : `IfcCurve`, required. The curve along which the profile is swept.
- `StartParam` / `EndParam` : `IfcCurveMeasureSelect`, OPTIONAL. Where the sweep
  begins and ends.
- `DirectrixBounded` : if a parameter is omitted, the `Directrix` must be a bounded
  or conic curve.

NEW IN IFC4.3. This abstract supertype is an IFC4.3 refactor : in IFC4 the
`Directrix`, `StartParam`, and `EndParam` attributes were declared directly on each
of `IfcSurfaceCurveSweptAreaSolid` and `IfcFixedReferenceSweptAreaSolid`. The
attribute set a reader sees is unchanged ; only the inheritance path moved.

### IfcSurfaceCurveSweptAreaSolid

```
ENTITY IfcSurfaceCurveSweptAreaSolid
 SUBTYPE OF (IfcDirectrixCurveSweptAreaSolid);
	ReferenceSurface : IfcSurface;
END_ENTITY;
```

Supertype chain (IFC4.3) : `IfcSolidModel` to `IfcSweptAreaSolid` to
`IfcDirectrixCurveSweptAreaSolid` to `IfcSurfaceCurveSweptAreaSolid`.

`ReferenceSurface` : `IfcSurface`, required. The surface on which the directrix
lies ; it orients the profile as it sweeps. Present in IFC2x3, IFC4, and IFC4.3 ; in
IFC2x3 and IFC4 its parent was `IfcSweptAreaSolid` directly and it carried the
directrix attributes itself.

### IfcFixedReferenceSweptAreaSolid

```
ENTITY IfcFixedReferenceSweptAreaSolid
 SUPERTYPE OF (ONEOF
	(IfcDirectrixDerivedReferenceSweptAreaSolid))
 SUBTYPE OF (IfcDirectrixCurveSweptAreaSolid);
	FixedReference : IfcDirection;
END_ENTITY;
```

`FixedReference` : `IfcDirection`, required. A constant direction that orients the
profile along the whole sweep so it does not twist with the curve.

NEW IN IFC4 ; absent in IFC2x3. The subtype `IfcDirectrixDerivedReferenceSweptAreaSolid`
is NEW IN IFC4.3.

The IFC4.3 specification states three INFORMAL propositions (guidance, not formal
WHERE rules) : the `SweptArea` lies in the plane z = 0 ; the `FixedReference` is not
parallel to a directrix tangent at any point ; the directrix is tangent continuous.
The formal `DirectrixBounded` rule is inherited.

## IfcSweptDiskSolid

```
ENTITY IfcSweptDiskSolid
 SUPERTYPE OF (ONEOF
	(IfcSweptDiskSolidPolygonal))
 SUBTYPE OF (IfcSolidModel);
	Directrix : IfcCurve;
	Radius : IfcPositiveLengthMeasure;
	InnerRadius : OPTIONAL IfcPositiveLengthMeasure;
	StartParam : OPTIONAL IfcParameterValue;
	EndParam : OPTIONAL IfcParameterValue;
 WHERE
	DirectrixBounded : (EXISTS(StartParam) AND EXISTS(EndParam)) OR
		(SIZEOF(['IFC4X3_DEV.IFCCONIC', 'IFC4X3_DEV.IFCBOUNDEDCURVE'] * TYPEOF(Directrix)) = 1);
	DirectrixDim : Directrix.Dim = 3;
	InnerRadiusSize : (NOT EXISTS(InnerRadius)) OR (Radius > InnerRadius);
END_ENTITY;
```

Supertype chain : `IfcSolidModel` to `IfcSweptDiskSolid`. NOTE : `IfcSweptDiskSolid`
is NOT an `IfcSweptAreaSolid` ; it sweeps a circular disk, not a profile.

- `Directrix` : `IfcCurve`, required. The 3D sweep path.
- `Radius` : `IfcPositiveLengthMeasure`, required. The outer disk radius.
- `InnerRadius` : `IfcPositiveLengthMeasure`, OPTIONAL. Present makes a hollow tube.
- `StartParam` / `EndParam` : `IfcParameterValue`, OPTIONAL from IFC4 ; MANDATORY in
  IFC2x2 / IFC2x3.
- `DirectrixBounded` : a parameter omitted means the directrix must be bounded or
  conic.
- `DirectrixDim` : the directrix MUST be 3-dimensional.
- `InnerRadiusSize` : `Radius` MUST be strictly greater than `InnerRadius`.

`IfcSweptDiskSolid` was introduced in IFC2x2 ; it is present in IFC2x3, IFC4, IFC4.3.
The subtype `IfcSweptDiskSolidPolygonal` was added in IFC4 ; non-tangent transitions
between its directrix segments produce mitred joints.

## WHERE rule summary

| Entity | Rule | Effect |
|--------|------|--------|
| `IfcSweptAreaSolid` | `SweptAreaType` (`WR22` in IFC2x3) | `SweptArea.ProfileType` must be `AREA` |
| `IfcExtrudedAreaSolid` | `ValidExtrusionDirection` | `ExtrudedDirection` not perpendicular to local Z |
| `IfcExtrudedAreaSolidTapered` | `CorrectProfileAssignment` | start and end profiles compatible |
| `IfcRevolvedAreaSolid` | `AxisDirectionInXY` | revolution axis direction has zero Z ratio |
| `IfcRevolvedAreaSolid` | `AxisStartInXY` | revolution axis start point has zero Z coordinate |
| `IfcDirectrixCurveSweptAreaSolid` | `DirectrixBounded` | start/end params omitted means bounded or conic directrix |
| `IfcSweptDiskSolid` | `DirectrixBounded` | as above |
| `IfcSweptDiskSolid` | `DirectrixDim` | `Directrix.Dim = 3` |
| `IfcSweptDiskSolid` | `InnerRadiusSize` | `Radius > InnerRadius` |

## RepresentationType mapping

| Entity | RepresentationType |
|--------|--------------------|
| `IfcExtrudedAreaSolid` | `SweptSolid` |
| `IfcRevolvedAreaSolid` | `SweptSolid` |
| `IfcExtrudedAreaSolidTapered` | `AdvancedSweptSolid` |
| `IfcRevolvedAreaSolidTapered` | `AdvancedSweptSolid` |
| `IfcSurfaceCurveSweptAreaSolid` | `AdvancedSweptSolid` |
| `IfcFixedReferenceSweptAreaSolid` | `AdvancedSweptSolid` |
| `IfcSweptDiskSolid` | `AdvancedSweptSolid` |

`AdvancedSweptSolid` was introduced with IFC4. The IFC4 Reference View permits
`AdvancedSweptSolid` only in the restricted form of swept disk solids.

## Version difference summary

| Item | IFC2x3 | IFC4 | IFC4.3 |
|------|--------|------|--------|
| `IfcSweptAreaSolid.Position` | mandatory | OPTIONAL | OPTIONAL |
| `IfcSweptAreaSolid` WHERE rule name | `WR22` | `SweptAreaType` | `SweptAreaType` |
| `IfcExtrudedAreaSolidTapered` | absent | present | present |
| `IfcRevolvedAreaSolidTapered` | absent | present | present |
| `IfcFixedReferenceSweptAreaSolid` | absent | present | present |
| `IfcDirectrixCurveSweptAreaSolid` (abstract) | absent | absent | present |
| `IfcSurfaceCurveSweptAreaSolid` parent | `IfcSweptAreaSolid` | `IfcSweptAreaSolid` | `IfcDirectrixCurveSweptAreaSolid` |
| `IfcDirectrixDerivedReferenceSweptAreaSolid` | absent | absent | present |
| `IfcSweptDiskSolid` | present | present | present |
| `IfcSweptDiskSolid.StartParam` / `EndParam` | mandatory | OPTIONAL | OPTIONAL |
| `IfcSweptDiskSolidPolygonal` | absent | present | present |

## Verified sources

| URL | Verified |
|-----|----------|
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSweptAreaSolid.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcExtrudedAreaSolid.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcExtrudedAreaSolidTapered.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcRevolvedAreaSolid.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcDirectrixCurveSweptAreaSolid.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSurfaceCurveSweptAreaSolid.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcFixedReferenceSweptAreaSolid.htm | 2026-05-20 |
| https://ifc43-docs.standards.buildingsmart.org/IFC/RELEASE/IFC4x3/HTML/lexical/IfcSweptDiskSolid.htm | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC4/ADD2_TC1/HTML/schema/ifcgeometricmodelresource/lexical/ifcsweptareasolid.htm | 2026-05-20 |
| https://standards.buildingsmart.org/IFC/RELEASE/IFC2x3/TC1/HTML/ifcgeometricmodelresource/lexical/ifcsweptareasolid.htm | 2026-05-20 |
