# Anti-Patterns : IFC STEP Physical File Syntax

What fails when the `.ifc` STEP Physical File syntax is used incorrectly,
and the mechanism of each failure. Applies to IFC2x3, IFC4, IFC4.3: the
SPF syntax is identical across all three.

## 1. Wrong attribute count

WRONG (an explicit slot omitted):

```step
#21=IFCWALL('3t3TDZl_D9NOIWB0BSjzJI',#5,'Wall-001',$,$,#18,#19,'A-101');
```

WHY THIS FAILS: `IfcWall` in IFC4 and IFC4.3 has 9 explicit attributes;
the instance above has 8, missing the final `PredefinedType`. The parser
maps positional values to declared attributes by index. A missing or extra
slot makes every following attribute land in the wrong place, or makes the
instance fail to satisfy the entity definition outright. This is the most
common SPF parse failure.

RIGHT: emit exactly the explicit attributes of the entity, in declared
order, inherited ones first. Use `$` for an unset optional so the slot is
still present. The slot count ALWAYS equals the entity's explicit
attribute count.

## 2. Serializing an INVERSE or DERIVED attribute

WRONG: writing an extra value for an `INVERSE` attribute (such as a wall's
`IsDefinedBy`) or for a `DERIVE` attribute declared in the entity.

WHY THIS FAILS: only EXPLICIT attributes occupy positional slots. INVERSE
and DERIVED attributes are omitted. Writing one adds an extra slot, which
shifts every following attribute by one position. The reader then maps
values to the wrong attributes for the rest of the instance.

RIGHT: serialize explicit attributes only. The reader rebuilds INVERSE
attributes by scanning references and computes DERIVED attributes itself.
The one nuance: an attribute that is explicit in a supertype but
re-declared `DERIVE` keeps its slot, held by `*`.

## 3. Confusing the dollar token with the asterisk token

WRONG: writing `*` for a plain unset optional, or `$` for a derived
re-declared slot.

WHY THIS FAILS: `$` and `*` are not interchangeable. `$` means "this
optional attribute has no value". `*` means "this slot's value is derived
in this entity and is computed, not stored". A reader that sees `*` where
`$` was meant tries to compute a value that was simply absent; a reader
that sees `$` where `*` was meant treats a derived slot as an unset
optional and may skip the computation.

RIGHT: `$` for an explicit OPTIONAL attribute with no value. `*` only for
an attribute that is explicit in a supertype but re-declared `DERIVE`.
A `DERIVE` or `INVERSE` declared in the entity itself gets no slot at all.

## 4. Writing raw non-ASCII bytes into a string

WRONG:

```step
#61=IFCLABEL('Café Münster');
```

WHY THIS FAILS: IFC follows the ISO 10303-21:2002 string model, which
encodes non-ASCII characters with control directives. A raw multi-byte
UTF-8 sequence in the string is outside that model. Different readers
guess different encodings; the text comes back garbled (mojibake), or the
parse fails on an unexpected byte.

RIGHT: encode every non-ASCII character with a control directive:
`\X\` for U+0000 to U+00FF, `\X2\`..`\X0\` for 16-bit code points,
`\X4\`..`\X0\` for 32-bit code points.

```step
#61=IFCLABEL('Caf\X\E9 M\X\FCnster');
```

## 5. Forgetting to double an apostrophe or a backslash

WRONG:

```step
#60=IFCBUILDINGSTOREY('1aRq...',#5,'Owner's level',$,$,$,$,$,.ELEMENT.,0.);
```

WHY THIS FAILS: the apostrophe in `Owner's` closes the string early. The
parser reads `Owner` as the complete `Name` value, then chokes on the
trailing `s level'` as unexpected tokens. The same happens with a lone
backslash, which a reader may treat as the start of a control directive.

RIGHT: double an embedded apostrophe (`''`) and double a literal
backslash (`\\`):

```step
#60=IFCBUILDINGSTOREY('1aRq...',#5,'Owner''s level',$,$,$,$,$,.ELEMENT.,0.);
```

## 6. Assuming instances are defined before use

WRONG (conceptual): a single-pass parser that resolves a `#id` the moment
it is read and fails when the target has not appeared yet.

WHY THIS FAILS: SPF allows forward references. An instance may reference a
`#id` defined later in the file. A single-pass resolve hits an undefined
reference and either errors or drops the link.

RIGHT: parse in two passes. First index every `#id=...` definition, then
resolve all references. NEVER assume file order matches definition order.

## 7. Lower-case entity keyword or missing semicolon

WRONG:

```step
#21=IfcWall('3t3TDZl_D9NOIWB0BSjzJI',#5,'Wall-001',$,$,#18,#19,'A-101',.SOLIDWALL.)
```

WHY THIS FAILS: two faults. The entity keyword `IfcWall` is mixed case;
SPF requires the keyword in UPPER CASE (`IFCWALL`). The line also has no
terminating `;`, so the parser runs this instance into the next line.

RIGHT: upper-case keyword, semicolon terminator:

```step
#21=IFCWALL('3t3TDZl_D9NOIWB0BSjzJI',#5,'Wall-001',$,$,#18,#19,'A-101',.SOLIDWALL.);
```

## 8. Putting more than one model file in an ifcZIP

WRONG: a `.ifcZIP` archive containing `building.ifc` and `site.ifc`.

WHY THIS FAILS: the implementation agreement CV-2x3-154 states "There
shall be only a single *.ifc file (or only a single ifcXML file) in the
main directory of the ifcZIP". A conformant reader opens the archive
expecting exactly one model file and cannot decide which of two is the
model.

RIGHT: one `.ifcZIP` wraps exactly one `.ifc` file OR exactly one ifcXML
file. Use PKZip 2.04g compression: no encryption, no deflate64, no ZIP
unicode extensions.

## 9. Wrong FILE_SCHEMA for the entity set

WRONG: a file using IFC4.3 entities but declaring `FILE_SCHEMA(('IFC4'))`,
or an IFC4 file declaring `IFC2X3`.

WHY THIS FAILS: a reader dispatches its parser and validator by the
`FILE_SCHEMA` value. If the declared schema does not match the entities
actually used, the reader validates against the wrong entity definitions:
entities introduced in a later version are rejected as unknown, and
attribute counts that changed between versions are checked against the
wrong layout.

RIGHT: `FILE_SCHEMA` ALWAYS names the schema the file's entities actually
conform to: `IFC2X3`, `IFC4`, or `IFC4X3`. Honour the cross-version
entity renames (for example `IfcBuildingElement` in IFC2x3 and IFC4
becomes `IfcBuiltElement` in IFC4.3); the keyword written in the DATA
section must belong to the declared schema.

## 10. Inventing a FILE_NAME field value

WRONG: filling `author`, `organization`, or `originating_system` with a
placeholder such as `'unknown author'` when the value is genuinely not
available.

WHY THIS FAILS: downstream tools and audit processes read these header
fields as provenance. A fabricated value is misinformation: it asserts an
author or system that did not produce the file.

RIGHT: an unavailable header field takes `''` (empty string) or `$`.
NEVER invent provenance data.
