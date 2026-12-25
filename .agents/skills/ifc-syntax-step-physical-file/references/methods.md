# Methods : IFC STEP Physical File Syntax

The complete syntax reference for the `.ifc` STEP Physical File (SPF,
Part 21, ISO 10303-21). Verified against the buildingSMART IFC formats
documentation, the IFC Header Data Implementation Guide v1.0.2, the ifcZIP
implementation agreement CV-2x3-154, and ISO 10303-21 edition 3.

The SPF syntax is identical across IFC2x3, IFC4, and IFC4.3. Only the
`FILE_SCHEMA` identifier and the available entity set change with version.

## The file skeleton

```
ISO-10303-21;
HEADER;
  ...
ENDSEC;
DATA;
  ...
ENDSEC;
END-ISO-10303-21;
```

- The file starts with the literal `ISO-10303-21;` and ends with the
  literal `END-ISO-10303-21;`.
- Each section is closed by `ENDSEC;`.
- IFC files use only `HEADER` and `DATA`.
- ISO 10303-21 edition 3 also defines optional `ANCHOR`, `REFERENCE`,
  `FILE_POPULATION`, `SECTION_LANGUAGE`, and `SECTION_CONTEXT` groups. IFC
  files in practice do NOT use them.

## The HEADER section

The header holds three entities in fixed order. Their EXPRESS definitions
are taken unchanged from ISO 10303-21; IFC does not alter them.

### FILE_DESCRIPTION

EXPRESS definition (verified verbatim, Header Data Implementation Guide):

```
ENTITY file_description;
    description : LIST [1:?] OF STRING (256);
    implementation_level : STRING (256);
END_ENTITY;
```

| # | Field | Notes |
|---|-------|-------|
| 1 | `description` | A `LIST OF STRING`. buildingSMART repurposes it to carry the Model View Definition. |
| 2 | `implementation_level` | ALWAYS `'2;1'` for IFC files. "2" is the Part 21 edition, "1" the conformance option. |

The `description` list uses the agreed ViewDefinition convention: a string
of the form `ViewDefinition [Keyword, Keyword]`. Predefined view keywords:
`CoordinationView`, `PresentationView`, `StructuralAnalysisView`,
`FMHandOverView`, `QuantityTakeOffAddOnView`,
`SpaceBoundary1stLevelAddOnView`, `SpaceBoundary2ndLevelAddOnView`. An
optional `Option [...]` keyword string carries export settings. Each
header string is limited to 256 characters.

### FILE_NAME

Seven fields, in order:

| # | Field | Content |
|---|-------|---------|
| 1 | `name` | The local path or filename. |
| 2 | `time_stamp` | ISO 8601, for example `2026-05-20T11:35:07`. |
| 3 | `author` | A `LIST OF STRING`: the author or authors. |
| 4 | `organization` | A `LIST OF STRING`: the organization or organizations. |
| 5 | `preprocessor_version` | The toolkit or SDK that produced the file. |
| 6 | `originating_system` | The authoring application, with build number. |
| 7 | `authorization` | The responsible person. |

A field whose value is unknown takes `''` (empty string) or `$`. NEVER
invent a value.

### FILE_SCHEMA

One field: `schema_identifiers`, a `LIST OF STRING`. It names the IFC
schema. Common values:

| Value | IFC version |
|-------|-------------|
| `IFC2X3` | IFC2x3 |
| `IFC4` | IFC4 |
| `IFC4X3` | IFC4.3 |

A reader ALWAYS dispatches its parser by this value. An instance that uses
an entity not present in the named schema is invalid against that schema.

## The DATA section instance syntax

Each instance is one statement:

```
#<id>=ENTITYNAME(attr1,attr2,...);
```

### The instance name

- `#` followed by a positive integer.
- Unique within the file. The name is locally valid only within that
  file; it has no meaning outside it.
- Numbering need not be contiguous, sequential, or ordered.

### The entity keyword

- The entity name in UPPER CASE: `IFCWALL`, `IFCPROJECT`,
  `IFCCARTESIANPOINT`.

### The attribute list

- Attributes appear in EXPRESS declared order, with inherited explicit
  attributes first, in the order of the inheritance chain from the root
  supertype down.
- The slot count equals the count of explicit attributes (direct plus
  inherited) of that entity.
- Only EXPLICIT attributes are serialized. INVERSE and DERIVED attributes
  declared in the entity itself are omitted entirely.

## The special tokens

| Token | Meaning | When |
|-------|---------|------|
| `$` | Unset optional. The slot exists, no value. | An explicit OPTIONAL attribute with no value. |
| `*` | Derived re-declaration. The slot is held; the value is computed. | An attribute that is explicit in a supertype but re-declared `DERIVE` in this entity. |
| `#id` | Reference to another instance. | Any attribute typed as an entity reference. |

A `DERIVE` attribute declared in the entity itself is NOT given a `*`
slot; it is omitted completely. The `*` appears ONLY for the re-declaration
case. An `INVERSE` attribute is likewise omitted completely.

## References : forward and backward

A `#id` reference may point to an instance defined earlier (backward) or
later (forward) in the file. Both are legal. A conformant reader performs
a two-pass parse: first index every `#id`, then resolve references. An
instance is never required to appear before its first use.

## Value notation

| Value kind | Notation | Example |
|------------|----------|---------|
| String | Single quotes | `'Level 1'` |
| Embedded apostrophe | Doubled | `'don''t'` |
| Integer | Plain digits | `255` |
| Real | Digits with a decimal point | `3.14`, `0.`, `-1.5E3` |
| Enumeration | Upper case between dots | `.SOLIDWALL.` |
| Boolean | `.T.` or `.F.` between dots | `.T.` |
| Logical | `.T.`, `.F.`, `.U.` | `.U.` |
| Typed value | Type keyword wrapping the value | `IFCBOOLEAN(.T.)`, `IFCLABEL('A')` |
| Aggregate | Parentheses, comma-separated | `(#84,#85)`, `(0.,0.,0.)` |
| Reference | `#id` | `#5` |
| Unset optional | `$` | `$` |
| Derived re-declared slot | `*` | `*` |

A typed value is required where the schema declares a `SELECT` type or a
defined measure type and the reader must know the concrete type. The
keyword is the defined type name in upper case.

## String control directives

IFC follows the ISO 10303-21:2002 string model. Non-ASCII characters use
control directives, NOT raw bytes. Verified against ISO 10303-21 edition 3.

| Directive | Encodes | Example | Result |
|-----------|---------|---------|--------|
| `\X\` | One code point U+0000 to U+00FF, two hex digits | `'see \X\A7 4.1'` | see § 4.1 |
| `\X2\` ... `\X0\` | 16-bit code points, groups of four hex digits, closed by `\X0\` | `'\X2\03C0\X0\'` | the Greek letter pi |
| `\X4\` ... `\X0\` | 32-bit code points, groups of eight hex digits, closed by `\X0\` | `'\X4\0001F600\X0\'` | an emoji |
| `\S\` | Shifts the next character by 128 into the ISO 8859 upper range | `\S\E` | an upper-range character |
| `\PA\` ... `\PZ\` | Selects which ISO 8859 part is active for `\S\` | `\PB\` | activates ISO 8859 part B |
| `\\` | One literal backslash | `'C:\\path'` | C:\path |

The IFC4.3 documentation references the STEP Physical File Format as ISO
10303-21:2002. That edition encodes non-ASCII with the directives above.
Raw UTF-8 octets in an SPF string are NOT part of this model; encode
non-ASCII with `\X\`, `\X2\`, or `\X4\` for interoperability across all
three IFC versions.

## The ifcZIP container

ifcZIP is a plain ZIP archive wrapping one model file. Verified verbatim
from the implementation agreement CV-2x3-154:

- "All ifcZIP files are written using the PKZip 2.04g compression, that
  limits the zip support to exclude encryption, unicode support and usage
  of deflate64 mechanism."
- "There shall be only a single *.ifc file (or only a single ifcXML file)
  in the main directory of the ifcZIP (i.e. zip) file."

| Property | Value |
|----------|-------|
| Extension | `.ifcZIP` |
| MIME type | `application/zip` |
| Compression | PKZip 2.04g (DEFLATE) |
| Forbidden | encryption, deflate64, ZIP unicode extensions |
| Contents | exactly one `.ifc` file OR exactly one ifcXML file |
| Typical size | about 17 percent of the uncompressed SPF |

The PKZip 2.04g constraint guarantees compatibility with Windows
Compressed Folders, WinZip, Info-ZIP, and zlib. A reader ALWAYS fully
decompresses the archive before parsing.
