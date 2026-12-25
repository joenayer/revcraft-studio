# Examples : IFC STEP Physical File Syntax

Verified `.ifc` STEP Physical File fragments. The SPF syntax is identical
across IFC2x3, IFC4, and IFC4.3; the `FILE_SCHEMA` identifier and the
entity set differ. Entity reference numbers are illustrative.

## Example 1 : a minimal complete .ifc file

The smallest well-formed STEP Physical File frame. The DATA section here
holds a single empty instance, mirroring the skeleton in the buildingSMART
Header Data Implementation Guide:

```step
ISO-10303-21;
HEADER;
  FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
  FILE_NAME('project.ifc',
    '2026-05-20T11:35:07',
    ('A. Author'),
    ('Example Organization'),
    'IfcOpenShell 0.8',
    'ExampleApp 1.0',
    'A. Author');
  FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
  #1=();
ENDSEC;
END-ISO-10303-21;
```

The file ALWAYS opens with `ISO-10303-21;` and closes with
`END-ISO-10303-21;`. Each section closes with `ENDSEC;`.

## Example 2 : the header for each IFC version

The only header difference between versions is the `FILE_SCHEMA` value.

IFC2x3:

```step
FILE_SCHEMA(('IFC2X3'));
```

IFC4:

```step
FILE_SCHEMA(('IFC4'));
```

IFC4.3:

```step
FILE_SCHEMA(('IFC4X3'));
```

A reader dispatches its parser by this value. An IFC4 file declaring
`IFC2X3` here is mis-parsed against the wrong schema.

## Example 3 : a ViewDefinition with two keywords

The `FILE_DESCRIPTION` description list carries the Model View Definition.
Multiple keywords go in one comma-separated string:

```step
FILE_DESCRIPTION(
  ('ViewDefinition [CoordinationView, QuantityTakeOffAddOnView]'),
  '2;1');
```

`implementation_level` is ALWAYS `'2;1'`.

## Example 4 : a DATA instance in declared order

`IfcWall` in IFC4 and IFC4.3 has 9 explicit attributes (4 from `IfcRoot`,
1 from `IfcObject`, 2 from `IfcProduct`, 1 from `IfcElement`, 1 from
`IfcWall`). In a real file the instance is one line; it is broken here for
readability:

```step
#21=IFCWALL(
  '3t3TDZl_D9NOIWB0BSjzJI',  /* GlobalId       */
  #5,                        /* OwnerHistory   */
  'Wall-001',                /* Name           */
  $,                         /* Description    (unset optional) */
  $,                         /* ObjectType     (unset optional) */
  #18,                       /* ObjectPlacement */
  #19,                       /* Representation  */
  'A-101',                   /* Tag            */
  .SOLIDWALL.                /* PredefinedType */
);
```

Every explicit slot is present. The two `$` tokens are unset optionals.

## Example 5 : forward references

`#21` references `#5` before `#5` appears. This is legal SPF:

```step
#21=IFCWALL('3t3TDZl_D9NOIWB0BSjzJI',#5,'Wall-001',$,$,#18,#19,'A-101',.SOLIDWALL.);
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,1700000000);
```

A conformant reader indexes every `#id` in a first pass, then resolves
references in a second pass.

## Example 6 : aggregates

An aggregate is comma-separated values inside parentheses.
`IfcCartesianPoint` has exactly one explicit attribute, the coordinate
list (`LIST [1:3] OF IfcLengthMeasure`), so the list is nested inside the
attribute parentheses:

```step
#100=IFCCARTESIANPOINT((0.,0.,0.));
#101=IFCCARTESIANPOINT((5.,0.,0.));
```

A list of references looks the same with `#id` tokens:

```step
#110=IFCPOLYLINE((#100,#101));
```

An empty aggregate is written `()`.

## Example 7 : typed values

A typed value wraps the value in its defined-type keyword. It is required
where the schema declares a `SELECT` or measure type. Here
`IfcPropertySingleValue.NominalValue` is an `IfcValue` SELECT:

```step
#46=IFCPROPERTYSINGLEVALUE('LoadBearing',$,IFCBOOLEAN(.T.),$);
#47=IFCPROPERTYSINGLEVALUE('ThermalTransmittance',$,IFCREAL(0.24),$);
#48=IFCPROPERTYSINGLEVALUE('Reference',$,IFCLABEL('WT-200'),$);
```

The bare value `.T.` alone would not tell the reader which SELECT member
applies; `IFCBOOLEAN(.T.)` does.

## Example 8 : string notation and escaping

An embedded apostrophe is doubled:

```step
#60=IFCBUILDINGSTOREY('1aRq8mNt0X9y0cr1e7GA8z',#5,'Owner''s level',$,$,$,$,$,.ELEMENT.,0.);
```

Non-ASCII characters use control directives, never raw bytes:

```step
/* the section sign U+00A7  */   #61=IFCLABEL('see \X\A7 4.1');
/* the Greek letter pi U+03C0 */ #62=IFCLABEL('\X2\03C0\X0\');
/* an emoji U+1F600          */  #63=IFCLABEL('\X4\0001F600\X0\');
/* a literal backslash       */  #64=IFCLABEL('C:\\models\\a.ifc');
```

`\X\` takes two hex digits. `\X2\` takes groups of four hex digits and is
closed by `\X0\`. `\X4\` takes groups of eight hex digits and is closed by
`\X0\`.

## Example 9 : the asterisk for a derived re-declared slot

When an entity re-declares a supertype's explicit attribute as `DERIVE`,
the positional slot remains and is held by `*`. The value is computed by
the reader, not stored. Schematically, for an entity whose third attribute
is explicit in its supertype but derived in this entity:

```step
#70=SOMEENTITY('value1',#5,*,'value4');
         /* slot 1 : explicit value     */
         /* slot 2 : a reference        */
         /* slot 3 : * , derived slot   */
         /* slot 4 : explicit value     */
```

The `*` marks the derived slot. A plain unset optional uses `$`, not `*`.
The two tokens are NOT interchangeable: `$` means "optional, no value",
`*` means "this slot's value is derived in this entity".

## Example 10 : an ifcZIP archive

An ifcZIP is a ZIP archive holding exactly one model file:

```
project.ifcZIP            (PKZip 2.04g archive)
  └── project.ifc         (exactly one .ifc OR one ifcXML, never both, never two)
```

Create it with any PKZip 2.04g compatible tool, for example Info-ZIP:

```bash
zip project.ifcZIP project.ifc
```

The archive holds exactly one `.ifc` or one ifcXML file in its main
directory. NEVER add a second model file.
