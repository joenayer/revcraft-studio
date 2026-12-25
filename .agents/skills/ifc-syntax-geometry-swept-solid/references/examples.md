# IFC Swept Solid Geometry : Examples

Worked STEP (ISO 10303-21, the `.ifc` physical file) snippets for swept solids.
Every entity, attribute order, and WHERE rule was verified against the IFC4.3.2
official specification on 2026-05-20.

Examples use IFC4 / IFC4.3 syntax and millimetre units. STEP entity numbers (`#n`)
are illustrative ; the cross-references are what matter. The profile entities
(`IfcRectangleProfileDef` and the rest) are covered by `ifc-syntax-geometry-profiles`
and are shown here only as the input to a sweep.

STEP attribute order follows the entity inheritance : inherited attributes first,
then the entity's own attributes.

## Example 1 : a wall as an extruded rectangle

A 4000 mm long, 200 mm thick, 3000 mm high wall, modelled as an
`IfcExtrudedAreaSolid` of an `IfcRectangleProfileDef`.

```
/* the 2D rectangular cross-section : 4000 x 200, ProfileType = AREA */
#100=IFCCARTESIANPOINT((0.,0.));
#101=IFCDIRECTION((1.,0.));
#102=IFCAXIS2PLACEMENT2D(#100,#101);
#103=IFCRECTANGLEPROFILEDEF(.AREA.,'Wall 200mm',#102,4000.,200.);

/* the 3D placement coordinate system for the extrusion */
#110=IFCCARTESIANPOINT((0.,0.,0.));
#111=IFCDIRECTION((0.,0.,1.));
#112=IFCDIRECTION((1.,0.,0.));
#113=IFCAXIS2PLACEMENT3D(#110,#111,#112);

/* the extrusion : straight up Z for 3000 */
#120=IFCDIRECTION((0.,0.,1.));
#121=IFCEXTRUDEDAREASOLID(#103,#113,#120,3000.);

/* wrap into a shape representation, RepresentationType SweptSolid */
#130=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#121));
#131=IFCPRODUCTDEFINITIONSHAPE($,$,(#130));
```

`IFCEXTRUDEDAREASOLID` attribute order : `SweptArea` (`#103`), `Position` (`#113`),
`ExtrudedDirection` (`#120`), `Depth` (`3000.`). The profile `#103` has
`ProfileType = .AREA.`, satisfying the `SweptAreaType` rule. The extrusion direction
`(0.,0.,1.)` satisfies `ValidExtrusionDirection` : its dot product with the local Z
axis `[0,0,1]` is `1.0`, non-zero. `RepresentationType` is `SweptSolid` because the
`Items` set holds only an `IfcExtrudedAreaSolid`.

## Example 2 : a revolved arch

A profile revolved 180 degrees around an axis lying in the XY plane.

```
/* the cross-section profile (an AREA profile defined elsewhere) : #200 */

/* the revolution axis : start point and direction both in the XY plane */
#210=IFCCARTESIANPOINT((0.,0.,0.));
#211=IFCDIRECTION((1.,0.,0.));
#212=IFCAXIS1PLACEMENT(#210,#211);

/* the revolved solid : 180 degrees = 3.14159 radians */
#220=IFCREVOLVEDAREASOLID(#200,$,#212,3.14159265);

#230=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#220));
```

`IFCREVOLVEDAREASOLID` order : `SweptArea` (`#200`), `Position` (`$`, omitted),
`Axis` (`#212`), `Angle` (`3.14159265` radians). `IFCAXIS1PLACEMENT` order :
`Location` (`#210`), `Axis` (`#211`).

The axis `#212` satisfies both revolution rules : its direction `(1.,0.,0.)` has a
zero Z ratio (`AxisDirectionInXY`) and its start point `(0.,0.,0.)` has a zero Z
coordinate (`AxisStartInXY`). `Angle` is an `IfcPlaneAngleMeasure` ; in a project
whose plane-angle unit is the radian it is given in radians.

## Example 3 : a pipe as a swept disk solid

A hollow pipe : a disk of outer radius 50 mm and inner radius 45 mm swept along a 3D
poly-line directrix.

```
/* the 3D directrix : a bounded poly-line */
#300=IFCCARTESIANPOINT((0.,0.,0.));
#301=IFCCARTESIANPOINT((0.,0.,2000.));
#302=IFCCARTESIANPOINT((0.,1500.,2000.));
#303=IFCPOLYLINE((#300,#301,#302));

/* the swept disk solid : outer 50, inner 45, hollow tube */
#310=IFCSWEPTDISKSOLID(#303,50.,45.,$,$);

#320=IFCSHAPEREPRESENTATION(#10,'Body','AdvancedSweptSolid',(#310));
```

`IFCSWEPTDISKSOLID` order : `Directrix` (`#303`), `Radius` (`50.`), `InnerRadius`
(`45.`), `StartParam` (`$`), `EndParam` (`$`). The directrix `#303` is an
`IfcPolyline`, a bounded curve, so omitting `StartParam` and `EndParam` satisfies
`DirectrixBounded`. The poly-line is 3-dimensional, satisfying `DirectrixDim`.
`Radius` (`50.`) is strictly greater than `InnerRadius` (`45.`), satisfying
`InnerRadiusSize`.

`RepresentationType` is `AdvancedSweptSolid` : `IfcSweptDiskSolid` is never a plain
`SweptSolid`.

In an IFC2x3 file `StartParam` and `EndParam` are MANDATORY :

```
/* IFC2x3 : StartParam and EndParam must be supplied */
#310=IFCSWEPTDISKSOLID(#303,50.,45.,0.,3500.);
```

## Example 4 : a tapered extrusion

A column that narrows from a 400 x 400 base profile to a 300 x 300 top profile.

```
/* the start profile : 400 x 400 (#400) and the end profile : 300 x 300 (#401) */

#410=IFCEXTRUDEDAREASOLIDTAPERED(#400,#113,#120,3000.,#401);

#420=IFCSHAPEREPRESENTATION(#10,'Body','AdvancedSweptSolid',(#410));
```

`IFCEXTRUDEDAREASOLIDTAPERED` order : the inherited `IfcExtrudedAreaSolid` attributes
`SweptArea` (`#400`), `Position` (`#113`), `ExtrudedDirection` (`#120`), `Depth`
(`3000.`), then the own attribute `EndSweptArea` (`#401`). The `CorrectProfileAssignment`
rule requires the start profile `#400` and end profile `#401` to be compatible.

`RepresentationType` is `AdvancedSweptSolid` : a tapered solid is never a plain
`SweptSolid`. `IfcExtrudedAreaSolidTapered` exists only from IFC4.

## Example 5 : a profile with a void

A swept solid whose cross-section has a hole : the profile is an
`IfcArbitraryProfileDefWithVoids`. The sweep itself is unchanged ; the void travels
through the solid.

```
/* an arbitrary closed profile with one inner void curve : #500 (ProfileType AREA) */

#510=IFCEXTRUDEDAREASOLID(#500,#113,#120,3000.);
#520=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#510));
```

The hole in the resulting solid comes entirely from the profile's inner curve. The
`IfcExtrudedAreaSolid` is identical to Example 1 ; only the `SweptArea` differs. See
`ifc-syntax-geometry-profiles` for `IfcArbitraryProfileDefWithVoids`.

## Example 6 : the position of the solid versus the placement of the element

A swept solid carries SHAPE. The element's `ObjectPlacement` carries LOCATION.

```
/* the solid : its Position (#113) sits at the local origin */
#121=IFCEXTRUDEDAREASOLID(#103,#113,#120,3000.);
#130=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#121));
#131=IFCPRODUCTDEFINITIONSHAPE($,$,(#130));

/* the wall : ObjectPlacement (#150) positions the whole solid in the storey */
#150=IFCLOCALPLACEMENT($,#160);
#170=IFCWALL('3vB2YO$MX4xv5uCqZZG05x',$,'Wall-01',$,$,#150,#131,$,.SOLIDWALL.);
```

The `IfcExtrudedAreaSolid.Position` (`#113`) places the solid inside the shape's own
coordinate system. The `IfcWall.ObjectPlacement` (`#150`) places that whole shape in
the building storey. ALWAYS keep the two separate : the swept solid models the
shape, the placement models where the element sits. See `ifc-syntax-geometry-placement`.
