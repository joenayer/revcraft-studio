---
name: ifc43-alignment-infra
description: ISO 16739-1:2024 (IFC4X3_ADD2) linear infrastructure & structural rebar serialization: IfcProjectedCRS, IfcMapConversion, IfcAlignment, IfcAlignmentHorizontal/Vertical, IfcRelNests, zero-length terminating segments, Fresnel clothoids, IfcLinearPlacement, and 14-slot IfcReinforcingBar.
---

# IFC4X3 Linear Infrastructure & Rebar (`ifc43-alignment-infra`)

Use this skill when authoring, parsing, validating, or extending ISO 16739-1:2024 (`IFC4X3_ADD2`) georeferencing, road/rail/bridge alignments, linear placements, or structural rebar in `proprietary/revcraft-engineering/src/bim/mod.rs` and `proprietary/revcraft-rvt-writer`.

## 1. Georeferencing (`IFCPROJECTEDCRS` + `IFCMAPCONVERSION`)

- Attach `IFCMAPCONVERSION` to the primary 3D `IFCGEOMETRICREPRESENTATIONCONTEXT` (`SourceCRS`) and a populated `IFCPROJECTEDCRS` (`TargetCRS`, e.g. `EPSG:32618`, `WGS84`, `NAVD88`, `UTM`, `18N`).
- Exact 8-attribute `IFCMAPCONVERSION` slot layout:
  `(#source_crs, #target_crs, Eastings, Northings, OrthogonalHeight, XAxisAbscissa, XAxisOrdinate, Scale)`
- `XAxisAbscissa` and `XAxisOrdinate` encode the grid rotation $(\cos\theta, \sin\theta)$; default `(1.0, 0.0)` and `Scale = 1.0` when unrotated.

## 2. Alignment Topology (`IFCALIGNMENT` + `IFCRELNESTS`)

ISO 16739-1:2024 mandates a strict nesting hierarchy — **never** use `IFCRELAGGREGATES` between an alignment layout and its segments:
1. `IFCALIGNMENT` is spatially contained in `IFCSITE` (or `IFCROAD`/`IFCBRIDGE`) via `IFCRELCONTAINEDINSPATIALSTRUCTURE`.
2. `IFCALIGNMENT` nests `IFCALIGNMENTHORIZONTAL` and `IFCALIGNMENTVERTICAL` via **`IFCRELNESTS`**.
3. Each layout nests ordered `IFCALIGNMENTSEGMENT` instances via **`IFCRELNESTS`**, whose attribute 8 (`DesignParameters`) points to `IFCALIGNMENTHORIZONTALSEGMENT` or `IFCALIGNMENTVERTICALSEGMENT`.
4. **Mandatory Zero-Length Terminating Segment**: Every horizontal and vertical layout MUST end with a final zero-length `IFCALIGNMENTSEGMENT` (`SegmentLength = 0.` / `HorizontalLength = 0.`) capturing the terminal station, elevation, and tangent direction. Skip zero-length terminators on import so round-trip segment counts remain exact.
5. **Geometric Representation**: Emit `IFCCOMPOSITECURVE((#cseg1, #cseg2, ...), .F.)` containing ONLY `#id` references to `IFCCURVESEGMENT` (each referencing a valid `IfcCurve` `ParentCurve` subtype: `IFCLINE`, `IFCCIRCLE`, or `IFCCLOTHOID`), wrapped in `IFCSHAPEREPRESENTATION(#ctx, 'Axis', 'Curve2D', (#basis_curve))` -> `IFCPRODUCTDEFINITIONSHAPE` on `IFCALIGNMENT` attribute 7 (`Representation`) whenever horizontal segments are present.

## 3. Horizontal & Vertical Curves + Fresnel Clothoid Evaluation

- **Horizontal `PredefinedType`**: `.LINE.`, `.CIRCULARARC.`, `.CLOTHOID.`.
  - Sign convention: positive radius $R > 0$ curves left (CCW, $\kappa = +1/R$); $R = 0$ represents $\kappa = 0$ (straight end of clothoid).
  - For a clothoid of length $L$ with $\kappa(s) = \kappa_0 + \frac{\kappa_1 - \kappa_0}{L} s$, evaluate local coordinates $(x(s), y(s)) = \int_0^s (\cos\theta(u), \sin\theta(u))\,du$ using Gauss–Legendre or high-order Fresnel Taylor series ($\ge 10$ terms / composite Gauss quadrature) so $|\text{err}| < 10^{-10}\text{ m}$ even at tight spiral angles.
- **Vertical `PredefinedType`**: `.CONSTANTGRADIENT.`, `.PARABOLICARC.`.
  - Parabolic elevation: $z(d) = z_0 + g_0 d + \frac{g_1 - g_0}{2 L_h} d^2$ with instantaneous grade $g(d) = g_0 + \frac{g_1 - g_0}{L_h} d$.

## 4. Linear Placement (`IFCLINEARPLACEMENT`)

Exact 3-entity chain for station-offset placement of piers, girders, or rebar along an alignment:
1. `IFCPOINTBYDISTANCEEXPRESSION(IFCLENGTHMEASURE(s), OffsetLateral, OffsetVertical, OffsetLongitudinal, #basis_curve)`
2. `IFCAXIS2PLACEMENTLINEAR(#point_by_dist, $, $)`
3. `IFCLINEARPLACEMENT(#placement_rel_to, #axis2_linear, $)`

On import, resolve `#basis_curve` back to `IFCALIGNMENT.Name` via `IFCALIGNMENT.Representation -> IFCPRODUCTDEFINITIONSHAPE -> IFCSHAPEREPRESENTATION.Items`.

## 5. 14-Slot `IFCREINFORCINGBAR`

ISO 16739-1:2024 `IFCREINFORCINGBAR` has **14 attributes**:
`(GlobalId, OwnerHistory, Name, Description, ObjectType, ObjectPlacement, Representation, Tag, SteelGrade, NominalDiameter, CrossSectionArea, BarLength, PredefinedType, BarSurface)`
- Preserve `SteelGrade` (e.g. `'B500B'`), `NominalDiameter` (mm), `CrossSectionArea` (mm²), `BarLength` (mm), `PredefinedType` (`.MAIN.`, `.LIGATURE.`, `.SHEAR.`, etc.), and `BarSurface` (`.PLAIN.`, `.TEXTURED.`).
- Verify lossless export -> import round-trip via `revcraft_formats::ifc::tests::ifc4x3_alignment_map_conversion_and_rebar_round_trip_with_fresnel_clothoid`.
