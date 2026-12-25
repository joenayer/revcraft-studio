# Examples: Reading and Parsing

Working STEP physical file fragments and worked resolution walkthroughs.
Every fragment uses verified IFC syntax. Inline `/* */` comments name the
positional attribute and are NOT part of the file format. Applies to
IFC2x3, IFC4, IFC4.3; version-specific lines are marked.

## Example 1: a minimal complete file

A complete `.ifc` file with a header and a small `DATA` section. The
instance ids deliberately use a non-contiguous, non-ordered numbering to
show that `#id` carries no semantic meaning.

```step
ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition[CoordinationView]'),'2;1');
FILE_NAME('example.ifc','2026-05-20T10:00:00',('Author'),('Org'),
  'preprocessor 1.0','authoring app 2.0','authorizer');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#5=IFCWALL('1Hkj5pQ9X8x9bq0d6FZ7yA',$,'Wall-01',$,$,#80,#90,$,$);
#80=IFCLOCALPLACEMENT($,#81);
#90=IFCPRODUCTDEFINITIONSHAPE($,$,(#91));
#100=IFCRELDEFINESBYPROPERTIES('2k7sB$Qe9X8x9bq0d6FZ7y',$,$,$,
  (#5),#120);
#120=IFCPROPERTYSET('3mNp7rTf0Y9y0cr1e7GA8z',$,'Pset_WallCommon',$,
  (#121));
ENDSEC;
END-ISO-10303-21;
```

Reading notes:

- `FILE_SCHEMA(('IFC4'))` tells the reader to use IFC4 entity definitions.
- `#5=IFCWALL(...)` references `#80` and `#90`, which appear LATER in the
  file. These are forward references. They resolve only because pass 1
  indexes the whole `DATA` section first.
- `#100` references `#5` (a backward reference) and `#120` (a forward
  reference) in the same instance.
- `OwnerHistory` on `#5` is `$`: legal in IFC4 because `OwnerHistory` is
  optional. On an `IFC2X3` file a `$` here is schema non-conformant.

## Example 2: pass 1 produces the index

After pass 1 over Example 1, the index holds raw tokens, NOT resolved
instances:

```
index = {
  5:   ('IFCWALL',                   ["'1Hkj5pQ9X8x9bq0d6FZ7yA'", '$',
                                       "'Wall-01'", '$', '$', '#80',
                                       '#90', '$', '$']),
  80:  ('IFCLOCALPLACEMENT',         ['$', '#81']),
  90:  ('IFCPRODUCTDEFINITIONSHAPE', ['$', '$', '(#91)']),
  100: ('IFCRELDEFINESBYPROPERTIES', ["'2k7sB$Qe9X8x9bq0d6FZ7y'", '$',
                                       '$', '$', '(#5)', '#120']),
  120: ('IFCPROPERTYSET',            ["'3mNp7rTf0Y9y0cr1e7GA8z'", '$',
                                       "'Pset_WallCommon'", '$', '(#121)']),
}
```

No `#id` token is dereferenced yet. `#81` and `#91` are referenced but not
defined in this fragment; a complete file would index them too. If pass 2
cannot find `#81`, the reader fails loudly with the missing id.

## Example 3: mapping positional tokens on the wall

Instance `#5` is an `IFCWALL` on an `IFC4` file. Pass 2 maps each token to
its attribute by EXPRESS declared order:

| Slot | Token | Attribute | Declared on | Resolved value |
|------|-------|-----------|-------------|----------------|
| 1 | `'1Hkj5pQ9X8x9bq0d6FZ7yA'` | `GlobalId` | `IfcRoot` | the GUID string |
| 2 | `$` | `OwnerHistory` | `IfcRoot` | null (unset) |
| 3 | `'Wall-01'` | `Name` | `IfcRoot` | "Wall-01" |
| 4 | `$` | `Description` | `IfcRoot` | null (unset) |
| 5 | `$` | `ObjectType` | `IfcObject` | null (unset) |
| 6 | `#80` | `ObjectPlacement` | `IfcProduct` | instance `#80` |
| 7 | `#90` | `Representation` | `IfcProduct` | instance `#90` |
| 8 | `$` | `Tag` | `IfcElement` | null (unset) |
| 9 | `$` | `PredefinedType` | `IfcWall` | null (unset) |

The two `$` tokens at slots 2 and 4, and again at 5, 8, 9, each consume one
position. Dropping any of them would shift `ObjectPlacement` and
`Representation` to the wrong slots.

Version contrast: on an `IFC2X3` file, `IFCWALL` has only 8 attributes;
slot 9 (`PredefinedType`) does not exist. The reader knows this from the
`FILE_SCHEMA` dispatch.

## Example 4: the * token for a re-declared derived attribute

Some subtypes re-declare an inherited explicit attribute as DERIVED. The
slot stays in the positional sequence and is written `*`.

```step
#200=IFCPOLYLINE((#201,#202,#203));
#210=IFCAXIS2PLACEMENT3D(#211,#212,#213);
```

In an entity that re-declares an inherited attribute as derived, that slot
appears as `*`:

```step
#220=IFCDIRECTION((1.,0.,0.));
```

The reader treats `*` exactly like a filled slot for counting purposes: it
advances the position counter, records the value as "computed by schema",
and continues. NEVER skip a `*` token when aligning tokens to attributes.

## Example 5: building the inverse index

After pass 2 resolves Example 1, the reader scans relationships to compute
INVERSE attributes. There is one relationship, `#100`:

```
#100 IFCRELDEFINESBYPROPERTIES
  RelatedObjects             = (#5)
  RelatingPropertyDefinition = #120
```

`#100` is an `IfcRelDefinesByProperties`. Its `FOR` clause for `IsDefinedBy`
is `FOR RelatedObjects`. So for every id in `RelatedObjects`, the reader
records the back-link:

```
inverse[5]['IsDefinedBy'] = [100]
```

The wall `#5` now has a computed `IsDefinedBy` inverse, even though the file
never stored that attribute on `#5`.

## Example 6: navigate the wall to its property set

With the inverse index from Example 5, reaching the wall's properties on an
`IFC4` file:

```
wall = resolved[5]
rels = inverse[5]['IsDefinedBy']            # -> [100]
for rel_id in rels:
    rel = resolved[rel_id]                  # IfcRelDefinesByProperties
    pset = rel.RelatingPropertyDefinition   # -> resolved[120], the IfcPropertySet
    # read pset.HasProperties for the individual IfcProperty instances
```

On `IFC4` and `IFC4X3`, `IsDefinedBy` holds ONLY
`IfcRelDefinesByProperties`, so no filter is needed.

## Example 7: the IFC2x3 IsDefinedBy filter

On an `IFC2X3` file the same wall might carry both a property set and a
type, BOTH reachable through `IsDefinedBy`:

```step
DATA;
#5=IFCWALLSTANDARDCASE('1Hkj5pQ9X8x9bq0d6FZ7yA',#2,'Wall-01',$,$,#80,#90,$);
#100=IFCRELDEFINESBYPROPERTIES('2k7sB$Qe9X8x9bq0d6FZ7y',#2,$,$,(#5),#120);
#140=IFCRELDEFINESBYTYPE('4pQr9sUg1Z0z1ds2f8HB9$',#2,$,$,(#5),#150);
ENDSEC;
```

Both `#100` and `#140` list `#5` in their related objects, so:

```
inverse[5]['IsDefinedBy'] = [100, 140]
```

The reader MUST filter by keyword:

```
properties_rels = [r for r in inverse[5]['IsDefinedBy']
                   if index[r][0] == 'IFCRELDEFINESBYPROPERTIES']
type_rels       = [r for r in inverse[5]['IsDefinedBy']
                   if index[r][0] == 'IFCRELDEFINESBYTYPE']
```

On an `IFC4` or `IFC4X3` file the type relationship would instead populate
`inverse[5]['IsTypedBy']`, and `IsDefinedBy` would hold only the property
relationship. The same wall, two schemas, two traversal paths.

Note: `IFCWALLSTANDARDCASE` is the IFC2x3 / IFC4 entity for a wall with a
standard extruded representation. In IFC4 it is deprecated in favour of
`IfcWall` with a `PredefinedType` of `STANDARD`. A reader handles whichever
keyword the file uses.

## Example 8: navigate the wall to its spatial container

```step
#5=IFCWALL('1Hkj5pQ9X8x9bq0d6FZ7yA',$,'Wall-01',$,$,#80,#90,$,$);
#300=IFCBUILDINGSTOREY('5qRs0tVh2$1$2et3g9IC0_',$,'Level 1',$,$,#82,$,$,
  $,$);
#320=IFCRELCONTAINEDINSPATIALSTRUCTURE('6rSt1uWi3_2_3fu4h0JD1A',$,$,$,
  (#5),#300);
```

`#320` is an `IfcRelContainedInSpatialStructure`. Its `FOR` clause for
`ContainedInStructure` is `FOR RelatedElements`, so:

```
inverse[5]['ContainedInStructure'] = [320]
container = resolved[320].RelatingStructure   # -> #300, the IfcBuildingStorey
```

`ContainedInStructure` has cardinality `SET [0:1]`. If the inverse list has
more than one entry, the file violates the at-most-once rule and the reader
ALWAYS reports it rather than picking one silently.

## Example 9: navigate the wall to its material

```step
#5=IFCWALL('1Hkj5pQ9X8x9bq0d6FZ7yA',$,'Wall-01',$,$,#80,#90,$,$);
#400=IFCMATERIAL('Concrete',$,$);
#420=IFCRELASSOCIATESMATERIAL('7sTu2vXj4A3A4gv5i1KE2B',$,$,$,(#5),#400);
```

`#420` is an `IfcRelAssociatesMaterial`. `HasAssociations` is defined on
`IfcObjectDefinition` with `FOR RelatedObjects`:

```
inverse[5]['HasAssociations'] = [420]
material = resolved[420].RelatingMaterial     # -> #400, the IfcMaterial
```

If the same wall also had an `IfcRelAssociatesClassification`, that
relationship would ALSO land in `HasAssociations`. Filter by keyword to
separate material from classification, the same way Example 7 filters
`IsDefinedBy`.

## Example 10: a string with control directives

```step
#500=IFCPROPERTYSINGLEVALUE('Note',$,IFCTEXT('see \X\A7 4.1'),$);
```

The value text `see \X\A7 4.1` decodes to "see " followed by U+00A7 (the
section sign) followed by " 4.1". The reader un-escapes `\X\A7` before
exposing the string. A reader that returns the raw token shows the escape
sequence to the user instead of the section sign.
