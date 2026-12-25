# IFC Swept Solid Geometry : Anti-Patterns

Each entry is a real failure mode : the mistake, the schema rule or version fact it
breaks, why it fails, and the correct form. All rules verified against the IFC4.3.2
official specification on 2026-05-20. Applies to IFC2x3, IFC4, IFC4.3.

## 1. Feeding a CURVE-type profile into a solid sweep

**Mistake** : setting `IfcSweptAreaSolid.SweptArea` to a profile whose
`ProfileType` is `CURVE` (for example an `IfcArbitraryOpenProfileDef`).

**Rule broken** : `SweptAreaType` on `IfcSweptAreaSolid` (`WR22` in IFC2x3) :
`SweptArea.ProfileType = IfcProfileTypeEnum.Area`.

**Why it fails** : a `CURVE` profile is a one-dimensional outline ; it has no
enclosed area to extrude into a solid. A `CURVE` profile sweeps a SURFACE, not a
solid. The WHERE rule rejects the file.

**Fix** : ALWAYS give a swept area solid a closed `AREA`-type profile. NEVER pass an
open profile to an `IfcSweptAreaSolid`. See `ifc-syntax-geometry-profiles`.

## 2. An extrusion direction perpendicular to local Z

**Mistake** : setting `IfcExtrudedAreaSolid.ExtrudedDirection` to a direction such as
`(1.,0.,0.)` that has a zero Z component.

**Rule broken** : `ValidExtrusionDirection` on `IfcExtrudedAreaSolid` : the dot
product of `ExtrudedDirection` with the local Z axis `[0,0,1]` must be non-zero.

**Why it fails** : the profile lies in the XY plane. An extrusion direction
perpendicular to Z moves the profile within its own plane, producing zero projected
height : there is no solid. The WHERE rule rejects it.

**Fix** : ALWAYS keep a non-zero Z component in `ExtrudedDirection`. The standard
value is `(0.,0.,1.)`, a straight extrusion up the local Z axis.

## 3. A revolution axis outside the XY plane

**Mistake** : giving `IfcRevolvedAreaSolid.Axis` a direction with a non-zero Z ratio,
or a start point with a non-zero Z coordinate.

**Rule broken** : `AxisDirectionInXY` (`Axis.Z.DirectionRatios[3] = 0.0`) and
`AxisStartInXY` (`Axis.Location` Z coordinate `= 0.0`) on `IfcRevolvedAreaSolid`.

**Why it fails** : the profile lies in the XY plane and the revolution axis must lie
in that same plane for the swept volume to be well defined. An axis tilted out of XY
has no valid revolution and the WHERE rules reject it.

**Fix** : ALWAYS place the revolution `Axis` entirely in the XY plane : both its
direction and its start point must have a zero Z component.

## 4. An unbounded directrix with no start and end parameters

**Mistake** : on an `IfcSweptDiskSolid` or a directrix-driven sweep, using an
unbounded `Directrix` (a plain `IfcLine`) while leaving both `StartParam` and
`EndParam` as `$`.

**Rule broken** : `DirectrixBounded` on `IfcSweptDiskSolid` and
`IfcDirectrixCurveSweptAreaSolid` : either both parameters exist, or the directrix is
a bounded or conic curve.

**Why it fails** : an `IfcLine` is infinite. With no parameters there is no defined
start and end for the sweep, so the solid has infinite length. The WHERE rule rejects
it.

**Fix** : ALWAYS supply both `StartParam` and `EndParam` for an unbounded directrix,
or use a bounded curve (`IfcPolyline`, `IfcTrimmedCurve`) or a conic (`IfcCircle`).

## 5. A 2D directrix on a swept disk solid

**Mistake** : setting `IfcSweptDiskSolid.Directrix` to a 2D curve.

**Rule broken** : `DirectrixDim` on `IfcSweptDiskSolid` : `Directrix.Dim = 3`.

**Why it fails** : a swept disk solid models pipes, ducts, and rebar that run through
3D space. A 2D directrix cannot describe a 3D run. The WHERE rule rejects it.

**Fix** : ALWAYS give an `IfcSweptDiskSolid` a 3-dimensional `Directrix`.

## 6. An InnerRadius equal to or larger than the Radius

**Mistake** : setting `IfcSweptDiskSolid.InnerRadius` to a value greater than or
equal to `Radius`.

**Rule broken** : `InnerRadiusSize` on `IfcSweptDiskSolid` :
`(NOT EXISTS(InnerRadius)) OR (Radius > InnerRadius)`.

**Why it fails** : the inner radius carves the hollow core out of the disk. An inner
radius equal to the outer radius leaves zero wall ; larger inverts the geometry.
The WHERE rule rejects it.

**Fix** : ALWAYS keep `Radius` strictly greater than `InnerRadius`. Omit
`InnerRadius` entirely for a solid (non-hollow) disk.

## 7. Labelling an advanced sweep as plain SweptSolid

**Mistake** : putting an `IfcSweptDiskSolid`, `IfcExtrudedAreaSolidTapered`, or a
directrix-driven solid into an `IfcShapeRepresentation` with
`RepresentationType = 'SweptSolid'`.

**Rule broken** : the `RepresentationType` contract : `SweptSolid` is reserved for
`IfcExtrudedAreaSolid` and `IfcRevolvedAreaSolid` ; all other swept solids require
`AdvancedSweptSolid`.

**Why it fails** : an MVD-conformant consumer reads `SweptSolid` and expects only
extrusions and revolutions. A swept disk or tapered solid under that label is
rejected or misinterpreted.

**Fix** : ALWAYS label tapered, directrix-driven, and swept-disk geometry
`AdvancedSweptSolid`. ALWAYS reserve `SweptSolid` for `IfcExtrudedAreaSolid` and
`IfcRevolvedAreaSolid`. See `ifc-syntax-geometry-representations`.

## 8. Omitting Position on a swept area solid in IFC2x3

**Mistake** : writing `$` for `IfcSweptAreaSolid.Position` in a file declared
`FILE_SCHEMA(('IFC2X3'))`.

**Rule broken** : a version fact : `Position` is mandatory in IFC2x3 ; it became
`OPTIONAL` only in IFC4.

**Why it fails** : an IFC2x3 parser expects a value in the `Position` slot. A `$`
there is a schema-conformance failure against the IFC2x3 schema.

**Fix** : ALWAYS supply an `IfcAxis2Placement3D` for `Position` in an IFC2x3 file.
`Position` may be `$` only from IFC4 onward.

## 9. Using an IFC4 swept entity in an IFC2x3 file

**Mistake** : writing `IfcExtrudedAreaSolidTapered`, `IfcRevolvedAreaSolidTapered`,
or `IfcFixedReferenceSweptAreaSolid` into a file declared `FILE_SCHEMA(('IFC2X3'))`.

**Rule broken** : a version fact : these entities were ADDED in IFC4. They do not
exist in the IFC2x3 schema.

**Why it fails** : the entity names are absent from the IFC2x3 schema ; the instance
lines are unparseable.

**Fix** : ALWAYS restrict tapered solids and `IfcFixedReferenceSweptAreaSolid` to
IFC4 and IFC4.3. In IFC2x3 use a plain `IfcExtrudedAreaSolid` or
`IfcRevolvedAreaSolid`.

## 10. Omitting the swept-disk parameters in IFC2x3

**Mistake** : leaving `StartParam` and `EndParam` as `$` on an `IfcSweptDiskSolid` in
an IFC2x3 file.

**Rule broken** : a version fact : `StartParam` and `EndParam` are mandatory in
IFC2x2 and IFC2x3 ; they became `OPTIONAL` only in IFC4.

**Why it fails** : an IFC2x3 parser expects values in those slots. A `$` there fails
schema conformance against the IFC2x3 schema.

**Fix** : ALWAYS supply `StartParam` and `EndParam` on an `IfcSweptDiskSolid` in an
IFC2x3 file. They may be `$` only from IFC4.

## 11. Treating IfcSweptDiskSolid as an IfcSweptAreaSolid

**Mistake** : expecting an `IfcSweptDiskSolid` to carry a `SweptArea` profile, or
querying it as a subtype of `IfcSweptAreaSolid`.

**Rule broken** : no WHERE rule, but a hierarchy fact : `IfcSweptDiskSolid` is a
direct subtype of `IfcSolidModel`, NOT of `IfcSweptAreaSolid`. It sweeps a circular
disk defined by `Radius`, not a profile.

**Why it fails** : code that walks `IfcSweptAreaSolid` subtypes misses every
`IfcSweptDiskSolid` ; code that reads `SweptArea` on a swept disk finds no such
attribute.

**Fix** : ALWAYS treat `IfcSweptDiskSolid` as a separate `IfcSolidModel` subtype. It
has `Directrix` and `Radius`, never a `SweptArea`.
