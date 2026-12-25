# IFC Data Model : Anti-Patterns

What fails when the four-layer architecture and its rules are ignored, and why.

## AP1 : The upward reference

Mistake : designing a reference that points from a lower layer to a higher
layer, for example a Resource-layer `IfcMaterial` carrying a link back to the
Interoperability-layer `IfcWall` that uses it.

Why it fails : the layering exists so that lower layers have no dependency on
higher layers. An upward reference makes the Resource schema depend on an
Interoperability or Domain schema, which breaks the change-management guarantee
(a Domain change could now ripple down into Resource) and the reusability
guarantee (the Resource entity is no longer discipline-neutral). It is invalid
IFC architecture.

Fix : ALWAYS arrange the reference so the higher-layer entity points down.
Where a link between two same-or-different-layer entities is genuinely needed,
IFC uses an objectified relationship (an `IfcRelationship` subtype, Core layer)
that holds both sides and references each downward.

## AP2 : Expecting a GlobalId on a Resource entity

Mistake : reading the first positional attribute of a Resource instance (for
example `IfcCartesianPoint`, `IfcLocalPlacement`, `IfcExtrudedAreaSolid`) as a
GlobalId, or trying to look an entity up by GUID when that entity is a Resource
entity.

Why it fails : RULE 2. Resource definitions "do not include a globally unique
identifier". Resource instances have no GlobalId attribute at all. The first
attribute of a Resource instance is ordinary data. Treating it as an identifier
produces wrong cross-references and lookups that never match.

Fix : determine the layer first (DT1, DT3). Only Core, Interoperability and
Domain entities carry a GlobalId. Resource instances are identified only by
their position in the file (the STEP `#id`, which is local to that one file).

## AP3 : Treating a Resource instance as independently meaningful

Mistake : creating, storing or reasoning about a Resource instance as if it
were a standalone object, for example a free-floating `IfcMaterial` or
`IfcCartesianPoint` that nothing references.

Why it fails : resource definitions "shall not be used independently of a
definition declared at a higher layer". A Resource instance only has meaning
because a higher-layer entity references it. An unreferenced Resource instance
is orphaned data : it carries no identity, no owner history, and no place in the
model.

Fix : ALWAYS reach a Resource instance through the higher-layer entity that
owns the reference. When building a model, create the higher-layer entity and
let it point down to the Resource data it needs.

## AP4 : Editing an encoding as if it were the schema

Mistake : reasoning about which attributes an entity has, or what is valid, by
reading a sample `.ifc`, `.ifcXML` or `.ifcJSON` file instead of the EXPRESS
schema.

Why it fails : every encoding serializes explicit attributes only. DERIVE
attributes (computed) and INVERSE attributes (back-references) exist solely in
the EXPRESS schema and are absent from every file. A model conclusion drawn
from a file alone will miss them, and will also miss WHERE rules, cardinalities
and exact types.

Fix : the EXPRESS schema is the single source of truth. ALWAYS read an entity's
complete definition (explicit, DERIVE, INVERSE attributes, WHERE rules) from the
official EXPRESS schema or the entity's lexical documentation page.

## AP5 : Guessing an entity's layer from its name

Mistake : assuming `IfcWall` lives in a "wall" or "building element" schema, or
assuming an entity is Core because it sounds fundamental.

Why it fails : layer membership is a property of the schema the entity is
declared in, not of how the entity name reads. `IfcWall` is declared in
`IfcSharedBldgElements`, an Interoperability schema. `IfcElement` is declared in
`IfcProductExtension`, a Core schema. The name alone does not tell you the
schema.

Fix : ALWAYS read the schema name from the entity's lexical-page breadcrumb,
then apply the schema-name rule (`*Resource` is Resource, `IfcShared*` is
Interoperability, `*Domain` is Domain, `IfcKernel` and `*Extension` are Core).

## AP6 : Confusing chapter rank with layer rank

Mistake : assuming the documentation chapter order matches the layer order, so
that "Chapter 8" content is treated as the topmost layer.

Why it fails : the IFC4 and IFC4.3 documentation orders chapters Core (5),
Shared (6), Domain (7), Resource (8). The Resource layer is the lowest layer
but carries the highest chapter number. Inferring layer rank from chapter rank
inverts the architecture and leads straight to AP1 (upward references).

Fix : use the fixed mapping. Chapter 5 Core, Chapter 6 Interoperability,
Chapter 7 Domain, Chapter 8 Resource. Layer rank, bottom to top, is Resource,
Core, Interoperability, Domain.

## AP7 : Assuming schema membership is the same across versions

Mistake : assuming the IFC4.3 schema list (for example
`IfcSharedInfrastructureElements`, `IfcRailDomain`, `IfcRoadDomain`,
`IfcPortsAndWaterwaysDomain`) is present in IFC2x3 or IFC4.

Why it fails : the four-layer architecture and the ladder principle are
invariant across IFC2x3, IFC4 and IFC4.3, but schema membership is not. The
infrastructure schemas were added in IFC4.3. Targeting an IFC2x3 or IFC4 model
with an IFC4.3-only schema produces an invalid file for that version.

Fix : ALWAYS confirm the target IFC version first, then use the member-schema
list for that version. The architectural rules carry across versions ; the
specific schema and entity inventory does not.
