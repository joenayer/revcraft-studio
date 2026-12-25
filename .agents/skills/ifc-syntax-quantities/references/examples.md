# Examples : IFC Quantities

Worked STEP (ISO 10303-21) scenarios for IFC quantities. Instance numbers (`#n`)
are illustrative ; `OwnerHistory` is shown as `#9`. STEP attribute order for each
quantity entity is the inherited `Name`, `Description`, `Unit`, then the value
attribute, then `Formula`. `$` marks an unset optional attribute.

## Example 1 : a Qto_WallBaseQuantities set on a wall (IFC4 / IFC4.3)

A wall (`#100`) receives a standardised quantity set. Each simple quantity leaves
`Unit` ($) unset, so the project `IfcUnitAssignment` supplies the unit.

```
#200=IFCQUANTITYLENGTH('Length',$,$,5.0,$);
#201=IFCQUANTITYLENGTH('Width',$,$,0.3,$);
#202=IFCQUANTITYLENGTH('Height',$,$,3.0,$);
#203=IFCQUANTITYAREA('NetSideArea',$,$,14.4,$);
#204=IFCQUANTITYVOLUME('NetVolume',$,$,4.32,$);
#205=IFCQUANTITYWEIGHT('NetWeight',$,$,10368.0,$);
#210=IFCELEMENTQUANTITY('1Hk9m2Aj5Dxue0WlS$8a3R',#9,'Qto_WallBaseQuantities',$,$,
     (#200,#201,#202,#203,#204,#205));
#220=IFCRELDEFINESBYPROPERTIES('3Pv7w1Cd9Fxqg2YnU$0c5T',#9,$,$,(#100),#210);
```

- `#210` is the `IfcElementQuantity`. Its `Name` is the published `Qto_` identifier.
  `MethodOfMeasurement` ($) is unset.
- `#220` links the quantity set to the wall occurrence. `RelatedObjects` is
  `(#100)`, `RelatingPropertyDefinition` is `#210`.
- Every quantity `Name` in `#210.Quantities` is unique : the `UniqueQuantityNames`
  rule is satisfied.

## Example 2 : one quantity of each simple subtype

Each line shows the value attribute filled and `Formula` ($) unset.

```
#300=IFCQUANTITYLENGTH('Perimeter',$,$,24.0,$);
#301=IFCQUANTITYAREA('GrossFloorArea',$,$,86.5,$);
#302=IFCQUANTITYVOLUME('GrossVolume',$,$,259.5,$);
#303=IFCQUANTITYWEIGHT('Mass',$,$,4200.0,$);
#304=IFCQUANTITYTIME('InstallationDuration',$,$,8.0,$);
#305=IFCQUANTITYCOUNT('NumberOfRebars',$,$,48,$);
```

- `#303` carries an `IfcMassMeasure` value : the entity is named `IfcQuantityWeight`
  but the underlying measure is mass.
- `#305` `CountValue` is a whole-item count. The `WR21` rule requires it to be
  `>= 0`.
- `IfcQuantityNumber` is not shown here : it is IFC4.3 only. See Example 5.

## Example 3 : an explicit Unit that overrides the project unit

A quantity may carry its own `Unit` (an `IfcNamedUnit`). It MUST match the
quantity's unit type. Here a length quantity is forced to millimetres while the
project default is metres.

```
#400=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#401=IFCQUANTITYLENGTH('NominalThickness',$,#400,250.0,$);
```

- `#400` is a millimetre `IfcSIUnit` (`UnitType = LENGTHUNIT`).
- `#401` sets `Unit` to `#400`, so `LengthValue` `250.0` reads as 250 millimetres
  regardless of the project length unit. The `WR21` rule passes because the unit
  type is `LENGTHUNIT`.

NEVER point `Unit` at a unit of the wrong type : an `IfcQuantityArea` with `#400`
(a length unit) breaks `WR21`. See `ifc-syntax-units` for `IfcNamedUnit`.

## Example 4 : a complex quantity grouped per material layer

A two-layer wall reports area and volume per layer. Each layer is an
`IfcPhysicalComplexQuantity` with `Discrimination = 'layer'`. The complex
quantities sit directly inside the `IfcElementQuantity.Quantities` set.

```
#500=IFCQUANTITYAREA('NetSideArea',$,$,14.4,$);
#501=IFCQUANTITYVOLUME('NetVolume',$,$,2.88,$);
#502=IFCPHYSICALCOMPLEXQUANTITY('Concrete',$,(#500,#501),'layer',$,$);
#510=IFCQUANTITYAREA('NetSideArea',$,$,14.4,$);
#511=IFCQUANTITYVOLUME('NetVolume',$,$,1.44,$);
#512=IFCPHYSICALCOMPLEXQUANTITY('Insulation',$,(#510,#511),'layer',$,$);
#520=IFCELEMENTQUANTITY('5Tn3x8Ke2Gyrh6ZpV$1d7U',#9,'Qto_WallLayerQuantities',$,$,
     (#502,#512));
#530=IFCRELDEFINESBYPROPERTIES('7Wq5z0Mf4Hasj8$rX2e9V',#9,$,$,(#100),#520);
```

- `#502` and `#512` each group one area and one volume. `Discrimination` is
  `'layer'`.
- Quantity names repeat across layers (`NetSideArea` appears in both `#502` and
  `#512`), which is allowed : `UniqueQuantityNames` applies within a single
  `HasQuantities` set, not across sibling complex quantities.
- The two complex quantities have distinct names (`Concrete`, `Insulation`) inside
  `#520.Quantities`, satisfying `UniqueQuantityNames` at the element-quantity level.

## Example 5 : IfcQuantityNumber, IFC4.3 only

`IfcQuantityNumber` carries a dimensionless numeric that is not a whole-item count.
It exists only from IFC4.3.0.0.

```
#600=IFCQUANTITYNUMBER('AcousticRating',$,$,52.0,$);
#601=IFCQUANTITYCOUNT('NumberOfPanels',$,$,6,$);
```

- `#600` (`IfcQuantityNumber`) is valid ONLY in an IFC4.3 file. In IFC2x3 or IFC4
  the entity does not exist and the file fails schema validation.
- `#601` (`IfcQuantityCount`) is valid in every version and is the correct choice
  for a whole-item count.

## Example 6 : IFC2x3 versus IFC4 : the same wall quantities

The instance records look almost identical, but three things differ.

IFC4 / IFC4.3 :

```
#700=IFCQUANTITYAREA('NetSideArea',$,$,14.4,$);
#701=IFCELEMENTQUANTITY('1Hk9m2Aj5Dxue0WlS$8a3R',#9,'Qto_WallBaseQuantities',$,$,
     (#700));
```

IFC2x3 :

```
#700=IFCQUANTITYAREA('NetSideArea',$,$,14.4,$);
#701=IFCELEMENTQUANTITY('1Hk9m2Aj5Dxue0WlS$8a3R',#9,'BaseQuantities',$,$,(#700));
```

Differences :

1. **Supertype** : in IFC4+ `IfcElementQuantity` is an `IfcQuantitySet` ; in IFC2x3
   it is a direct `IfcPropertySetDefinition`. The STEP record layout is the same
   because `IfcQuantitySet` adds no attributes, but a schema validator resolves the
   chain differently.
2. **Naming** : IFC4+ uses the `Qto_` identifier (`Qto_WallBaseQuantities`). IFC2x3
   has no schema-level naming rule ; exporters commonly used the bare name
   `BaseQuantities`. The IFC2x3 spec states recognisable names are agreed in
   implementer agreements.
3. **Formula** : the `Formula` attribute on `IfcQuantityArea` is present in IFC4+
   and absent in IFC2x3. The trailing `$` shown above is the `Formula` slot ; when
   targeting IFC2x3 that attribute slot does not exist in the schema.

## Example 7 : reading quantities back from a model

To collect an element's quantities :

1. Follow the element's `IsDefinedBy` inverse to its `IfcRelDefinesByProperties`
   relationships.
2. For each relationship, take `RelatingPropertyDefinition` and keep only the
   instances that are `IfcElementQuantity`.
3. For each `IfcElementQuantity`, iterate `Quantities`. A member that is an
   `IfcPhysicalSimpleQuantity` yields one value ; a member that is an
   `IfcPhysicalComplexQuantity` is a group, iterate its `HasQuantities`.
4. Resolve each quantity's unit : use its `Unit` attribute if set, otherwise the
   project `IfcUnitAssignment` entry for the quantity's measure type.

ALWAYS check the subtype of each `Quantities` member before reading a value :
`IfcQuantityArea` exposes `AreaValue`, `IfcQuantityVolume` exposes `VolumeValue`,
and so on. See `ifc-impl-property-extraction` for the full read workflow.
