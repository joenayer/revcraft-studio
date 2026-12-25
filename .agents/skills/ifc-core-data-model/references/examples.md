# IFC Data Model : Worked Examples

Each example applies the skill's rules to a concrete situation. All entity and
schema names are verified against the official IFC4.3 specification.

## Example 1 : Classify a set of entities into layers

Task : a model creates `IfcWall`, `IfcElement`, `IfcRoot`, `IfcCartesianPoint`
and `IfcArchitectureDomain` content. Place each in a layer.

| Entity | Schema | Layer | GlobalId |
|--------|--------|-------|----------|
| `IfcRoot` | `IfcKernel` | Core | yes (defines it) |
| `IfcElement` | `IfcProductExtension` | Core | yes |
| `IfcWall` | `IfcSharedBldgElements` | Interoperability | yes |
| `IfcCartesianPoint` | `IfcGeometryResource` | Resource | no |
| anything in `IfcArchitectureDomain` | `IfcArchitectureDomain` | Domain | yes |

Method : read each entity's schema from its lexical-page breadcrumb, then apply
the schema-name rule. `IfcCartesianPoint` lives in a `*Resource` schema, so it
is a Resource entity with no GlobalId. `IfcWall` lives in `IfcSharedBldgElements`
(name starts with `IfcShared`), so it is an Interoperability entity and carries
a GlobalId.

## Example 2 : Apply the ladder principle to a reference

Task : a wall is made of a material. Decide which entity holds the reference.

```
IfcWall      -> IfcSharedBldgElements -> Interoperability layer
IfcMaterial  -> IfcMaterialResource   -> Resource layer
```

Resource is below Interoperability. The reference is therefore ALWAYS arranged
so the higher-layer side points down :

- CORRECT : an `IfcRelAssociatesMaterial` relationship (Core layer) associates
  the wall (Interoperability) with the material (Resource). The relationship and
  the wall sit above the material and reference it downward.
- WRONG : making `IfcMaterial` hold a reference back up to `IfcWall`. A Resource
  schema referencing an Interoperability entity violates the ladder principle.

The arrow always runs from the higher layer to the lower layer.

## Example 3 : Predict GlobalId presence from the layer

Task : a STEP Physical File contains these instances. Which carry a GlobalId?

```
#41=IFCWALL('3vB2YO$MX4xv5uCqZZG05x',#5,$,$,$,#90,#120,$,$);
#90=IFCLOCALPLACEMENT($,#89);
#89=IFCAXIS2PLACEMENT3D(#87,$,$);
#87=IFCCARTESIANPOINT((0.,0.,0.));
```

Reasoning :

- `IfcWall` is an Interoperability entity (`IfcSharedBldgElements`). RULE 2 :
  Core and above carry a GlobalId. Its first positional attribute,
  `'3vB2YO$MX4xv5uCqZZG05x'`, is the `GlobalId`.
- `IfcLocalPlacement`, `IfcAxis2Placement3D` and `IfcCartesianPoint` are
  Resource entities (`IfcGeometricConstraintResource`, `IfcGeometryResource`).
  RULE 2 : Resource entities have no GlobalId. Their first attribute is ordinary
  data, not an identifier.

Conclusion : exactly one of the four instances carries a GlobalId. NEVER read
the first attribute of a Resource instance as a GlobalId.

## Example 4 : EXPRESS is the source of truth, not the file

Task : a developer reads a `.ifc` file, sees `IfcObjectDefinition` instances
with no list of their decomposition relationships, and concludes the schema has
no such link.

Why the conclusion is wrong : a serialized file carries explicit attributes
only. `IfcObjectDefinition` declares INVERSE attributes (for example
`IsDecomposedBy` and `HasAssociations`) in the EXPRESS schema. INVERSE and
DERIVE attributes are never serialized in any encoding ; the reader rebuilds
them by indexing the forward references.

Correct method : ALWAYS read the entity's full attribute set, including INVERSE
and DERIVE attributes, from the EXPRESS schema (the entity's lexical page),
NEVER from a sample file.

## Example 5 : Transcoding preserves the model, not the file

Task : convert a model from `.ifc` to `.ifcXML` and back.

```
model.ifc  --(encode)-->  model.ifcXML  --(encode)-->  model_2.ifc
```

What is preserved : the EXPRESS model. Both encodings serialize the same
entities, the same explicit attributes and the same references, because both
derive from the one EXPRESS schema.

What is not preserved : the STEP `#id` integers, the order of unordered
aggregates (SET, BAG), comments, and exact numeric formatting. `model_2.ifc`
represents the same model as `model.ifc` but is not a byte-for-byte copy.

Conclusion : ALWAYS compare two IFC files at the model level (entities,
attributes, references), NEVER by byte-level diff.

## Example 6 : Read the layer from a documentation chapter

Task : a reference says an entity is defined in "Chapter 8" of the IFC4.3
documentation. What layer is it?

Apply Pattern 5 : Chapter 8 is "Resource definition data schemas", which is the
Resource layer. The entity therefore has no GlobalId and is referenced downward
from a higher-layer entity.

Trap : Chapter 8 has the highest chapter number but the Resource layer is the
lowest layer. NEVER infer layer rank from chapter rank. The mapping is fixed :
Chapter 5 Core, Chapter 6 Interoperability, Chapter 7 Domain, Chapter 8
Resource.
