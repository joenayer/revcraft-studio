//! Wave 19: buildingSMART IDS 1.0 (Information Delivery Specification)
//! Compliance Engine, XML 1.0 Authoring & Agent-Native MCP/REST Audit Suite.
//!
//! Pure-Rust, `#![forbid(unsafe_code)]`, fail-closed implementation covering:
//! - All 6 official IDS 1.0 facets: `Entity`, `Attribute`, `Property`, `Material`,
//!   `Classification`, and `PartOf`.
//! - Value restrictions: `Simple`, `Enumeration`, `Bounds` (min/max inclusive &
//!   exclusive), and linear-time ReDoS-proof `Pattern` matching.
//! - Cardinality: `Required`, `Optional`, `Prohibited`.
//! - Standards-compliant `http://standards.buildingsmart.org/IDS` XML 1.0 export.
//! - Full indirect IFC4 `IfcMaterialSelect` resolution (LayerSetUsage, ProfileSetUsage,
//!   ConstituentSet, MaterialList, and direct IfcMaterial).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use revcraft_cloud_workshare::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{StudioState, require_studio_role};

pub const MAX_IDS_IFC_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_IDS_SPECIFICATIONS: usize = 64;
pub const MAX_IDS_FACETS_PER_SPEC: usize = 32;
pub const MAX_IDS_ENUM_VALUES: usize = 64;
pub const MAX_IDS_STRING_LEN: usize = 256;
pub const MAX_IDS_PATTERN_LEN: usize = 128;
pub const MAX_IDS_NFA_STATES: usize = 256;
pub const MAX_IDS_ENTITIES: usize = 100_000;
pub const MAX_IDS_REFS_PER_LIST: usize = 8_192;
pub const MAX_IDS_FAILURES_PER_SPEC: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IdsCardinality {
    #[default]
    Required,
    Optional,
    Prohibited,
}

impl IdsCardinality {
    fn as_xml_attr(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::Prohibited => "prohibited",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IdsValue {
    Simple(String),
    Restriction(IdsRestriction),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdsRestriction {
    #[serde(default)]
    pub enumeration: Option<Vec<String>>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub min_inclusive: Option<f64>,
    #[serde(default)]
    pub max_inclusive: Option<f64>,
    #[serde(default)]
    pub min_exclusive: Option<f64>,
    #[serde(default)]
    pub max_exclusive: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "facet", rename_all = "snake_case")]
pub enum IdsFacet {
    Entity {
        name: IdsValue,
        #[serde(default)]
        predefined_type: Option<IdsValue>,
        #[serde(default)]
        cardinality: Option<IdsCardinality>,
    },
    Attribute {
        name: IdsValue,
        #[serde(default)]
        value: Option<IdsValue>,
        #[serde(default)]
        cardinality: Option<IdsCardinality>,
    },
    Property {
        property_set: IdsValue,
        base_name: IdsValue,
        #[serde(default)]
        data_type: Option<String>,
        #[serde(default)]
        value: Option<IdsValue>,
        #[serde(default)]
        cardinality: Option<IdsCardinality>,
    },
    Material {
        #[serde(default)]
        value: Option<IdsValue>,
        #[serde(default)]
        cardinality: Option<IdsCardinality>,
    },
    Classification {
        #[serde(default)]
        system: Option<IdsValue>,
        #[serde(default)]
        value: Option<IdsValue>,
        #[serde(default)]
        cardinality: Option<IdsCardinality>,
    },
    PartOf {
        entity: IdsValue,
        #[serde(default)]
        relation: Option<String>,
        #[serde(default)]
        cardinality: Option<IdsCardinality>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct IdsInfo {
    pub title: String,
    #[serde(default)]
    pub copyright: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdsSpecification {
    pub name: String,
    #[serde(default = "default_ifc_versions")]
    pub ifc_version: Vec<String>,
    #[serde(default)]
    pub identifier: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub min_occurs: Option<u32>,
    #[serde(default)]
    pub max_occurs: Option<String>,
    pub applicability: Vec<IdsFacet>,
    #[serde(default)]
    pub requirements: Vec<IdsFacet>,
}

fn default_ifc_versions() -> Vec<String> {
    vec!["IFC4".to_string()]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdsDocument {
    pub info: IdsInfo,
    pub specifications: Vec<IdsSpecification>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdsEntityFailure {
    pub step_id: usize,
    pub global_id: String,
    pub entity_type: String,
    pub name: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdsSpecResult {
    pub name: String,
    pub identifier: Option<String>,
    pub passed: bool,
    pub applicable_count: usize,
    pub passed_count: usize,
    pub failed_count: usize,
    pub truncated_failures: usize,
    pub failures: Vec<IdsEntityFailure>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdsAuditReport {
    pub ids_version: &'static str,
    pub title: String,
    pub preset: Option<String>,
    pub passed: bool,
    pub total_specifications: usize,
    pub passed_specifications: usize,
    pub failed_specifications: usize,
    pub total_applicable_entities: usize,
    pub passed_entities: usize,
    pub failed_entities: usize,
    pub pass_rate_pct: f64,
    pub specifications: Vec<IdsSpecResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ids_xml: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdsAuditRequest {
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub ids: Option<IdsDocument>,
    #[serde(default)]
    pub ifc_text: Option<String>,
    #[serde(default)]
    pub include_xml: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdsExportRequest {
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub ids: Option<IdsDocument>,
}

fn bad_req(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}

fn validate_short_text(field: &str, s: &str, allow_empty: bool) -> Result<(), (StatusCode, String)> {
    if !allow_empty && s.trim().is_empty() {
        return Err(bad_req(format!("{field} must not be empty")));
    }
    if s.len() > MAX_IDS_STRING_LEN {
        return Err(bad_req(format!("{field} exceeds {MAX_IDS_STRING_LEN} bytes")));
    }
    if s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(bad_req(format!("{field} contains disallowed control characters")));
    }
    Ok(())
}

fn validate_ids_value(field: &str, v: &IdsValue) -> Result<(), (StatusCode, String)> {
    match v {
        IdsValue::Simple(s) => validate_short_text(field, s, false),
        IdsValue::Restriction(r) => {
            let has_enum = r.enumeration.is_some();
            let has_pat = r.pattern.is_some();
            let has_bounds =
                r.min_inclusive.is_some() || r.max_inclusive.is_some() || r.min_exclusive.is_some() || r.max_exclusive.is_some();
            if !has_enum && !has_pat && !has_bounds {
                return Err(bad_req(format!("{field}: restriction must specify enumeration, pattern, or numeric bounds")));
            }
            if let Some(items) = &r.enumeration {
                if items.is_empty() || items.len() > MAX_IDS_ENUM_VALUES {
                    return Err(bad_req(format!("{field}.enumeration must have 1..={MAX_IDS_ENUM_VALUES} items")));
                }
                for item in items {
                    validate_short_text(&format!("{field}.enumeration[]"), item, false)?;
                }
            }
            if let Some(pat) = &r.pattern {
                if pat.is_empty() || pat.len() > MAX_IDS_PATTERN_LEN {
                    return Err(bad_req(format!("{field}.pattern must be 1..={MAX_IDS_PATTERN_LEN} bytes")));
                }
                validate_short_text(&format!("{field}.pattern"), pat, false)?;
                compile_pattern(pat).map_err(|e| bad_req(format!("{field}.pattern: {e}")))?;
            }
            for (bname, bval) in [
                ("min_inclusive", r.min_inclusive),
                ("max_inclusive", r.max_inclusive),
                ("min_exclusive", r.min_exclusive),
                ("max_exclusive", r.max_exclusive),
            ] {
                if let Some(x) = bval
                    && !x.is_finite()
                {
                    return Err(bad_req(format!("{field}.{bname} must be finite")));
                }
            }
            Ok(())
        }
    }
}

fn validate_ids_facet(field: &str, f: &IdsFacet) -> Result<(), (StatusCode, String)> {
    match f {
        IdsFacet::Entity { name, predefined_type, .. } => {
            validate_ids_value(&format!("{field}.name"), name)?;
            if let Some(pt) = predefined_type {
                validate_ids_value(&format!("{field}.predefined_type"), pt)?;
            }
        }
        IdsFacet::Attribute { name, value, .. } => {
            validate_ids_value(&format!("{field}.name"), name)?;
            if let Some(val) = value {
                validate_ids_value(&format!("{field}.value"), val)?;
            }
        }
        IdsFacet::Property { property_set, base_name, data_type, value, .. } => {
            validate_ids_value(&format!("{field}.property_set"), property_set)?;
            validate_ids_value(&format!("{field}.base_name"), base_name)?;
            if let Some(dt) = data_type {
                validate_short_text(&format!("{field}.data_type"), dt, false)?;
            }
            if let Some(val) = value {
                validate_ids_value(&format!("{field}.value"), val)?;
            }
        }
        IdsFacet::Material { value, .. } => {
            if let Some(val) = value {
                validate_ids_value(&format!("{field}.value"), val)?;
            }
        }
        IdsFacet::Classification { system, value, .. } => {
            if let Some(sys) = system {
                validate_ids_value(&format!("{field}.system"), sys)?;
            }
            if let Some(val) = value {
                validate_ids_value(&format!("{field}.value"), val)?;
            }
        }
        IdsFacet::PartOf { entity, relation, .. } => {
            validate_ids_value(&format!("{field}.entity"), entity)?;
            if let Some(rel) = relation {
                validate_short_text(&format!("{field}.relation"), rel, false)?;
            }
        }
    }
    Ok(())
}

pub fn validate_ids_document(doc: &IdsDocument) -> Result<(), (StatusCode, String)> {
    validate_short_text("info.title", &doc.info.title, false)?;
    for (fname, opt) in [
        ("info.copyright", &doc.info.copyright),
        ("info.version", &doc.info.version),
        ("info.author", &doc.info.author),
        ("info.description", &doc.info.description),
        ("info.date", &doc.info.date),
        ("info.purpose", &doc.info.purpose),
        ("info.milestone", &doc.info.milestone),
    ] {
        if let Some(s) = opt {
            validate_short_text(fname, s, true)?;
        }
    }
    if doc.specifications.is_empty() || doc.specifications.len() > MAX_IDS_SPECIFICATIONS {
        return Err(bad_req(format!("specifications must contain 1..={MAX_IDS_SPECIFICATIONS} entries")));
    }
    for (si, spec) in doc.specifications.iter().enumerate() {
        validate_short_text(&format!("specifications[{si}].name"), &spec.name, false)?;
        for (fname, opt) in [("identifier", &spec.identifier), ("description", &spec.description), ("instructions", &spec.instructions)] {
            if let Some(s) = opt {
                validate_short_text(&format!("specifications[{si}].{fname}"), s, true)?;
            }
        }
        if let Some(max_s) = spec.max_occurs.as_deref()
            && max_s != "unbounded"
        {
            let max_n = max_s
                .parse::<usize>()
                .map_err(|_| bad_req(format!("specifications[{si}].max_occurs '{max_s}' must be 'unbounded' or a non-negative integer")))?;
            if let Some(min_n) = spec.min_occurs
                && (min_n as usize) > max_n
            {
                return Err(bad_req(format!("specifications[{si}].min_occurs ({min_n}) exceeds max_occurs ({max_n})")));
            }
        }
        if spec.ifc_version.is_empty() || spec.ifc_version.len() > 4 {
            return Err(bad_req(format!("specifications[{si}].ifc_version must have 1..=4 entries")));
        }
        for ver in &spec.ifc_version {
            if !matches!(ver.as_str(), "IFC2X3" | "IFC4" | "IFC4X3_ADD2" | "IFC4X3") {
                return Err(bad_req(format!("specifications[{si}].ifc_version '{ver}' must be IFC2X3, IFC4, IFC4X3, or IFC4X3_ADD2")));
            }
        }
        if spec.applicability.is_empty() || spec.applicability.len() > MAX_IDS_FACETS_PER_SPEC {
            return Err(bad_req(format!("specifications[{si}].applicability must have 1..={MAX_IDS_FACETS_PER_SPEC} facets")));
        }
        if spec.requirements.len() > MAX_IDS_FACETS_PER_SPEC {
            return Err(bad_req(format!("specifications[{si}].requirements exceeds {MAX_IDS_FACETS_PER_SPEC} facets")));
        }
        for (fi, f) in spec.applicability.iter().enumerate() {
            validate_ids_facet(&format!("specifications[{si}].applicability[{fi}]"), f)?;
        }
        for (fi, f) in spec.requirements.iter().enumerate() {
            validate_ids_facet(&format!("specifications[{si}].requirements[{fi}]"), f)?;
        }
    }
    Ok(())
}

/// Built-in buildingSMART IDS 1.0 presets.
pub fn preset_ids_document(preset: &str) -> Result<IdsDocument, (StatusCode, String)> {
    match preset {
        "ifc4_design_transfer" => Ok(IdsDocument {
            info: IdsInfo {
                title: "IFC4 Design Transfer View Quality Gate".to_string(),
                version: Some("1.0".to_string()),
                author: Some("revcraft-studio@local".to_string()),
                description: Some(
                    "Baseline buildingSMART IDS 1.0 check for IFC4 architectural & structural model exchange."
                        .to_string(),
                ),
                purpose: Some("Design Coordination & OpenBIM Handover".to_string()),
                ..Default::default()
            },
            specifications: vec![
                IdsSpecification {
                    name: "Walls must have Name, Material, and BuildingStorey containment".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("IDS-DTV-01".to_string()),
                    description: Some("All IfcWall instances require naming, material assignment, and storey containment.".to_string()),
                    instructions: None,
                    min_occurs: Some(1),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Simple("IFCWALL".to_string()),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![
                        IdsFacet::Attribute {
                            name: IdsValue::Simple("Name".to_string()),
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::Material {
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::PartOf {
                            entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                            relation: Some("IFCRELCONTAINEDINSPATIALSTRUCTURE".to_string()),
                            cardinality: Some(IdsCardinality::Required),
                        },
                    ],
                },
                IdsSpecification {
                    name: "Slabs, Columns, and Beams must have Name and Storey containment".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("IDS-DTV-02".to_string()),
                    description: None,
                    instructions: None,
                    min_occurs: Some(0),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Restriction(IdsRestriction {
                            enumeration: Some(vec![
                                "IFCSLAB".to_string(),
                                "IFCCOLUMN".to_string(),
                                "IFCBEAM".to_string(),
                            ]),
                            pattern: None,
                            min_inclusive: None,
                            max_inclusive: None,
                            min_exclusive: None,
                            max_exclusive: None,
                        }),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![
                        IdsFacet::Attribute {
                            name: IdsValue::Simple("Name".to_string()),
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::PartOf {
                            entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                            relation: Some("IFCRELCONTAINEDINSPATIALSTRUCTURE".to_string()),
                            cardinality: Some(IdsCardinality::Required),
                        },
                    ],
                },
                IdsSpecification {
                    name: "Doors and Windows must have Name and Storey containment".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("IDS-DTV-03".to_string()),
                    description: None,
                    instructions: None,
                    min_occurs: Some(0),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Restriction(IdsRestriction {
                            enumeration: Some(vec!["IFCDOOR".to_string(), "IFCWINDOW".to_string()]),
                            pattern: None,
                            min_inclusive: None,
                            max_inclusive: None,
                            min_exclusive: None,
                            max_exclusive: None,
                        }),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![
                        IdsFacet::Attribute {
                            name: IdsValue::Simple("Name".to_string()),
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::PartOf {
                            entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                            relation: Some("IFCRELCONTAINEDINSPATIALSTRUCTURE".to_string()),
                            cardinality: Some(IdsCardinality::Required),
                        },
                    ],
                },
                IdsSpecification {
                    name: "Spaces must have Name and aggregate under BuildingStorey".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("IDS-DTV-04".to_string()),
                    description: None,
                    instructions: None,
                    min_occurs: Some(0),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Simple("IFCSPACE".to_string()),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![
                        IdsFacet::Attribute {
                            name: IdsValue::Simple("Name".to_string()),
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::PartOf {
                            entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                            relation: Some("IFCRELAGGREGATES".to_string()),
                            cardinality: Some(IdsCardinality::Required),
                        },
                    ],
                },
            ],
        }),
        "nyc_dob_nb_submittal" => Ok(IdsDocument {
            info: IdsInfo {
                title: "NYC DOB New Building (NB) OpenBIM Submittal IDS".to_string(),
                version: Some("1.0".to_string()),
                author: Some("revcraft-studio@local".to_string()),
                description: Some(
                    "Pre-submittal IFC4 completeness checks aligned to NYC DOB NB architectural review."
                        .to_string(),
                ),
                purpose: Some("Permitting & Code Review".to_string()),
                ..Default::default()
            },
            specifications: vec![
                IdsSpecification {
                    name: "Walls require Name, Material, and Storey containment".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("NYC-DOB-01".to_string()),
                    description: None,
                    instructions: None,
                    min_occurs: Some(1),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Simple("IFCWALL".to_string()),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![
                        IdsFacet::Attribute {
                            name: IdsValue::Simple("Name".to_string()),
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::Material {
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::PartOf {
                            entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                            relation: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                    ],
                },
                IdsSpecification {
                    name: "Spaces require Name and Storey aggregation".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("NYC-DOB-02".to_string()),
                    description: None,
                    instructions: None,
                    min_occurs: Some(0),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Simple("IFCSPACE".to_string()),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![
                        IdsFacet::Attribute {
                            name: IdsValue::Simple("Name".to_string()),
                            value: None,
                            cardinality: Some(IdsCardinality::Required),
                        },
                        IdsFacet::PartOf {
                            entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                            relation: Some("IFCRELAGGREGATES".to_string()),
                            cardinality: Some(IdsCardinality::Required),
                        },
                    ],
                },
                IdsSpecification {
                    name: "Stairs, Railings, and Doors require Name".to_string(),
                    ifc_version: vec!["IFC4".to_string()],
                    identifier: Some("NYC-DOB-03".to_string()),
                    description: None,
                    instructions: None,
                    min_occurs: Some(0),
                    max_occurs: Some("unbounded".to_string()),
                    applicability: vec![IdsFacet::Entity {
                        name: IdsValue::Restriction(IdsRestriction {
                            enumeration: Some(vec![
                                "IFCSTAIR".to_string(),
                                "IFCRAILING".to_string(),
                                "IFCDOOR".to_string(),
                            ]),
                            pattern: None,
                            min_inclusive: None,
                            max_inclusive: None,
                            min_exclusive: None,
                            max_exclusive: None,
                        }),
                        predefined_type: None,
                        cardinality: None,
                    }],
                    requirements: vec![IdsFacet::Attribute {
                        name: IdsValue::Simple("Name".to_string()),
                        value: None,
                        cardinality: Some(IdsCardinality::Required),
                    }],
                },
            ],
        }),
        "mep_coordination" => Ok(IdsDocument {
            info: IdsInfo {
                title: "MEP Multi-Discipline Coordination IDS".to_string(),
                version: Some("1.0".to_string()),
                author: Some("revcraft-studio@local".to_string()),
                description: Some(
                    "Checks HVAC, plumbing, fire protection, and electrical distribution elements for naming, material, and storey containment."
                        .to_string(),
                ),
                purpose: Some("MEP Clash & Coordination".to_string()),
                ..Default::default()
            },
            specifications: vec![IdsSpecification {
                name: "MEP segments, terminals, and equipment require Name and Storey containment".to_string(),
                ifc_version: vec!["IFC4".to_string()],
                identifier: Some("IDS-MEP-01".to_string()),
                description: None,
                instructions: None,
                min_occurs: Some(0),
                max_occurs: Some("unbounded".to_string()),
                applicability: vec![IdsFacet::Entity {
                    name: IdsValue::Restriction(IdsRestriction {
                        enumeration: Some(vec![
                            "IFCDUCTSEGMENT".to_string(),
                            "IFCPIPESEGMENT".to_string(),
                            "IFCCABLECARRIERSEGMENT".to_string(),
                            "IFCAIRTERMINAL".to_string(),
                            "IFCSANITARYTERMINAL".to_string(),
                            "IFCFIRESUPPRESSIONTERMINAL".to_string(),
                            "IFCUNITARYEQUIPMENT".to_string(),
                            "IFCELECTRICDISTRIBUTIONBOARD".to_string(),
                        ]),
                        pattern: None,
                        min_inclusive: None,
                        max_inclusive: None,
                        min_exclusive: None,
                        max_exclusive: None,
                    }),
                    predefined_type: None,
                    cardinality: None,
                }],
                requirements: vec![
                    IdsFacet::Attribute {
                        name: IdsValue::Simple("Name".to_string()),
                        value: None,
                        cardinality: Some(IdsCardinality::Required),
                    },
                    IdsFacet::PartOf {
                        entity: IdsValue::Simple("IFCBUILDINGSTOREY".to_string()),
                        relation: Some("IFCRELCONTAINEDINSPATIALSTRUCTURE".to_string()),
                        cardinality: Some(IdsCardinality::Required),
                    },
                ],
            }],
        }),
        other => Err(bad_req(format!(
            "unknown IDS preset '{other}'; supported presets: ifc4_design_transfer, nyc_dob_nb_submittal, mep_coordination"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Linear-time ReDoS-proof pattern matcher for IDS xs:pattern subset
// Supports: ^, $, ., literals, \d/\w/\s/escaped chars, [...], ?, *, +, {n}/{n,m}, |
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Atom {
    Any,
    Lit(char),
    Class { negated: bool, ranges: Vec<(char, char)> },
}

impl Atom {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::Any => ch != '\n',
            Self::Lit(c) => *c == ch,
            Self::Class { negated, ranges } => {
                let hit = ranges.iter().any(|&(a, b)| ch >= a && ch <= b);
                if *negated { !hit } else { hit }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Branch {
    anchor_start: bool,
    anchor_end: bool,
    states: Vec<(Atom, bool)>,
    loop_flags: Vec<bool>,
}

#[derive(Debug, Clone)]
struct CompiledPattern {
    branches: Vec<Branch>,
}

fn compile_pattern(pat: &str) -> Result<CompiledPattern, String> {
    if pat.len() > MAX_IDS_PATTERN_LEN {
        return Err(format!("pattern exceeds {MAX_IDS_PATTERN_LEN} bytes"));
    }
    let mut branches = Vec::new();
    for raw_branch in split_top_level_alternation(pat)? {
        branches.push(compile_branch(&raw_branch)?);
    }
    Ok(CompiledPattern { branches })
}

fn split_top_level_alternation(pat: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = pat.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        if c == '\\' {
            cur.push(c);
            if let Some(n) = chars.next() {
                cur.push(n);
            } else {
                return Err("dangling escape '\\' in pattern".to_string());
            }
            continue;
        }
        if c == '[' && !in_class {
            in_class = true;
            cur.push(c);
            continue;
        }
        if c == ']' && in_class {
            in_class = false;
            cur.push(c);
            continue;
        }
        if c == '|' && !in_class {
            out.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(c);
    }
    if in_class {
        return Err("unclosed character class '[' in pattern".to_string());
    }
    out.push(cur);
    Ok(out)
}

fn compile_branch(raw: &str) -> Result<Branch, String> {
    let mut chars = raw.chars().collect::<Vec<_>>();
    let mut anchor_start = false;
    let mut anchor_end = false;
    if chars.first() == Some(&'^') {
        anchor_start = true;
        chars.remove(0);
    }
    if chars.last() == Some(&'$') {
        let escaped = chars.len() >= 2 && chars[chars.len() - 2] == '\\';
        if !escaped {
            anchor_end = true;
            chars.pop();
        }
    }
    let mut items = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let atom = match chars[i] {
            '.' => {
                i += 1;
                Atom::Any
            }
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    return Err("dangling escape '\\'".to_string());
                }
                let esc = chars[i];
                i += 1;
                match esc {
                    'd' => Atom::Class { negated: false, ranges: vec![('0', '9')] },
                    'w' => Atom::Class { negated: false, ranges: vec![('0', '9'), ('A', 'Z'), ('a', 'z'), ('_', '_')] },
                    's' => Atom::Class { negated: false, ranges: vec![(' ', ' '), ('\t', '\t')] },
                    other => Atom::Lit(other),
                }
            }
            '[' => {
                i += 1;
                let mut negated = false;
                if i < chars.len() && chars[i] == '^' {
                    negated = true;
                    i += 1;
                }
                let mut ranges = Vec::new();
                while i < chars.len() && chars[i] != ']' {
                    let start = chars[i];
                    if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] != ']' {
                        let end = chars[i + 2];
                        if start > end {
                            return Err("inverted character range in [...]".to_string());
                        }
                        ranges.push((start, end));
                        i += 3;
                    } else {
                        ranges.push((start, start));
                        i += 1;
                    }
                }
                if i >= chars.len() || chars[i] != ']' {
                    return Err("unclosed '['".to_string());
                }
                i += 1;
                Atom::Class { negated, ranges }
            }
            c => {
                i += 1;
                Atom::Lit(c)
            }
        };

        let (min, max) = if i < chars.len() {
            match chars[i] {
                '*' => {
                    i += 1;
                    (0, None)
                }
                '+' => {
                    i += 1;
                    (1, None)
                }
                '?' => {
                    i += 1;
                    (0, Some(1))
                }
                '{' => {
                    let start = i + 1;
                    let mut end = start;
                    while end < chars.len() && chars[end] != '}' {
                        end += 1;
                    }
                    if end >= chars.len() {
                        return Err("unclosed '{' quantifier".to_string());
                    }
                    let inner: String = chars[start..end].iter().collect();
                    i = end + 1;
                    if let Some((a, b)) = inner.split_once(',') {
                        let mn = a.parse::<usize>().map_err(|_| "invalid quantifier min".to_string())?;
                        let mx =
                            if b.is_empty() { None } else { Some(b.parse::<usize>().map_err(|_| "invalid quantifier max".to_string())?) };
                        if mn > 64 || mx.is_some_and(|m| m > 64 || m < mn) {
                            return Err("quantifier bounds out of range (max 64)".to_string());
                        }
                        (mn, mx)
                    } else {
                        let n = inner.parse::<usize>().map_err(|_| "invalid quantifier count".to_string())?;
                        if n > 64 {
                            return Err("quantifier count exceeds 64".to_string());
                        }
                        (n, Some(n))
                    }
                }
                _ => (1, Some(1)),
            }
        } else {
            (1, Some(1))
        };
        items.push((atom, min, max));
    }
    let mut states: Vec<(Atom, bool)> = Vec::new();
    let mut loop_flags: Vec<bool> = Vec::new();
    for (atom, min, max) in items {
        let added = match max {
            Some(mx) => mx,
            None => min.saturating_add(1),
        };
        if states.len().saturating_add(added) > MAX_IDS_NFA_STATES {
            return Err(format!("pattern expands beyond {MAX_IDS_NFA_STATES} NFA states"));
        }
        for _ in 0..min {
            states.push((atom.clone(), false));
            loop_flags.push(false);
        }
        match max {
            Some(mx) => {
                for _ in min..mx {
                    states.push((atom.clone(), true));
                    loop_flags.push(false);
                }
            }
            None => {
                states.push((atom, true));
                loop_flags.push(true);
            }
        }
    }
    Ok(Branch { anchor_start, anchor_end, states, loop_flags })
}

fn match_branch_at(branch: &Branch, text: &[char], start_pos: usize, active: &mut [bool], next: &mut [bool]) -> bool {
    let n = branch.states.len();
    let act = &mut active[..=n];
    let nxt = &mut next[..=n];
    act.fill(false);
    act[0] = true;
    // Epsilon closure over optional states
    let epsilon_close = |buf: &mut [bool]| {
        for s in 0..n {
            if buf[s] && branch.states[s].1 {
                buf[s + 1] = true;
            }
        }
    };
    epsilon_close(act);
    if !branch.anchor_end && act[n] {
        return true;
    }
    for &ch in &text[start_pos..] {
        nxt.fill(false);
        for s in 0..n {
            if act[s] && branch.states[s].0.matches(ch) {
                if branch.loop_flags[s] {
                    nxt[s] = true;
                }
                nxt[s + 1] = true;
            }
        }
        epsilon_close(nxt);
        act.copy_from_slice(nxt);
        if !branch.anchor_end && act[n] {
            return true;
        }
    }
    act[n]
}

impl CompiledPattern {
    fn is_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let max_states = self.branches.iter().map(|b| b.states.len()).max().unwrap_or(0);
        let mut active = vec![false; max_states + 1];
        let mut next = vec![false; max_states + 1];
        for branch in &self.branches {
            if branch.anchor_start {
                if match_branch_at(branch, &chars, 0, &mut active, &mut next) {
                    return true;
                }
            } else {
                for pos in 0..=chars.len() {
                    if match_branch_at(branch, &chars, pos, &mut active, &mut next) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

fn collect_value_patterns(val: &IdsValue, out: &mut BTreeMap<String, CompiledPattern>) -> Result<(), (StatusCode, String)> {
    if let IdsValue::Restriction(r) = val
        && let Some(pat) = &r.pattern
        && !out.contains_key(pat)
    {
        let compiled = compile_pattern(pat).map_err(bad_req)?;
        out.insert(pat.clone(), compiled);
    }
    Ok(())
}

fn collect_facet_patterns(facet: &IdsFacet, out: &mut BTreeMap<String, CompiledPattern>) -> Result<(), (StatusCode, String)> {
    match facet {
        IdsFacet::Entity { name, predefined_type, .. } => {
            collect_value_patterns(name, out)?;
            if let Some(pt) = predefined_type {
                collect_value_patterns(pt, out)?;
            }
        }
        IdsFacet::Attribute { name, value, .. } => {
            collect_value_patterns(name, out)?;
            if let Some(v) = value {
                collect_value_patterns(v, out)?;
            }
        }
        IdsFacet::Property { property_set, base_name, value, .. } => {
            collect_value_patterns(property_set, out)?;
            collect_value_patterns(base_name, out)?;
            if let Some(v) = value {
                collect_value_patterns(v, out)?;
            }
        }
        IdsFacet::Material { value, .. } => {
            if let Some(v) = value {
                collect_value_patterns(v, out)?;
            }
        }
        IdsFacet::Classification { system, value, .. } => {
            if let Some(s) = system {
                collect_value_patterns(s, out)?;
            }
            if let Some(v) = value {
                collect_value_patterns(v, out)?;
            }
        }
        IdsFacet::PartOf { entity, .. } => {
            collect_value_patterns(entity, out)?;
        }
    }
    Ok(())
}

fn compile_document_patterns(doc: &IdsDocument) -> Result<BTreeMap<String, CompiledPattern>, (StatusCode, String)> {
    let mut patterns = BTreeMap::new();
    for spec in &doc.specifications {
        for f in &spec.applicability {
            collect_facet_patterns(f, &mut patterns)?;
        }
        for f in &spec.requirements {
            collect_facet_patterns(f, &mut patterns)?;
        }
    }
    Ok(patterns)
}

fn match_ids_value(
    val: &IdsValue,
    actual: &str,
    case_insensitive: bool,
    patterns: &BTreeMap<String, CompiledPattern>,
) -> Result<bool, (StatusCode, String)> {
    match val {
        IdsValue::Simple(expected) => {
            if case_insensitive {
                Ok(actual.eq_ignore_ascii_case(expected))
            } else {
                Ok(actual == expected)
            }
        }
        IdsValue::Restriction(r) => {
            if let Some(items) = &r.enumeration {
                let hit =
                    if case_insensitive { items.iter().any(|e| actual.eq_ignore_ascii_case(e)) } else { items.iter().any(|e| actual == e) };
                if !hit {
                    return Ok(false);
                }
            }
            if let Some(pat) = &r.pattern {
                if let Some(compiled) = patterns.get(pat) {
                    if !compiled.is_match(actual) {
                        return Ok(false);
                    }
                } else {
                    let compiled = compile_pattern(pat).map_err(bad_req)?;
                    if !compiled.is_match(actual) {
                        return Ok(false);
                    }
                }
            }
            if r.min_inclusive.is_some() || r.max_inclusive.is_some() || r.min_exclusive.is_some() || r.max_exclusive.is_some() {
                let Ok(num) = actual.trim().parse::<f64>() else {
                    return Ok(false);
                };
                if !num.is_finite() {
                    return Ok(false);
                }
                if let Some(mn) = r.min_inclusive
                    && num < mn
                {
                    return Ok(false);
                }
                if let Some(mx) = r.max_inclusive
                    && num > mx
                {
                    return Ok(false);
                }
                if let Some(mn) = r.min_exclusive
                    && num <= mn
                {
                    return Ok(false);
                }
                if let Some(mx) = r.max_exclusive
                    && num >= mx
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }
    }
}

// ---------------------------------------------------------------------------
// buildingSMART IDS 1.0 XML 1.0 Serializer
// ---------------------------------------------------------------------------

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\t' && c != '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn write_ids_value_xml(out: &mut String, tag: &str, val: &IdsValue, indent: &str) {
    let _ = writeln!(out, "{indent}<{tag}>");
    match val {
        IdsValue::Simple(s) => {
            let _ = writeln!(out, "{indent}  <simpleValue>{}</simpleValue>", xml_escape(s));
        }
        IdsValue::Restriction(r) => {
            let is_numeric =
                r.min_inclusive.is_some() || r.max_inclusive.is_some() || r.min_exclusive.is_some() || r.max_exclusive.is_some();
            let base = if is_numeric { "xs:double" } else { "xs:string" };
            let _ = writeln!(out, "{indent}  <xs:restriction base=\"{base}\">");
            if let Some(items) = &r.enumeration {
                for item in items {
                    let _ = writeln!(out, "{indent}    <xs:enumeration value=\"{}\"/>", xml_escape(item));
                }
            }
            if let Some(pat) = &r.pattern {
                let _ = writeln!(out, "{indent}    <xs:pattern value=\"{}\"/>", xml_escape(pat));
            }
            if let Some(v) = r.min_inclusive {
                let _ = writeln!(out, "{indent}    <xs:minInclusive value=\"{v}\"/>");
            }
            if let Some(v) = r.max_inclusive {
                let _ = writeln!(out, "{indent}    <xs:maxInclusive value=\"{v}\"/>");
            }
            if let Some(v) = r.min_exclusive {
                let _ = writeln!(out, "{indent}    <xs:minExclusive value=\"{v}\"/>");
            }
            if let Some(v) = r.max_exclusive {
                let _ = writeln!(out, "{indent}    <xs:maxExclusive value=\"{v}\"/>");
            }
            let _ = writeln!(out, "{indent}  </xs:restriction>");
        }
    }
    let _ = writeln!(out, "{indent}</{tag}>");
}

fn write_facet_xml(out: &mut String, facet: &IdsFacet, is_requirement: bool) {
    let ind = "        ";
    match facet {
        IdsFacet::Entity { name, predefined_type, .. } => {
            let _ = writeln!(out, "{ind}<entity>");
            write_ids_value_xml(out, "name", name, "          ");
            if let Some(pt) = predefined_type {
                write_ids_value_xml(out, "predefinedType", pt, "          ");
            }
            let _ = writeln!(out, "{ind}</entity>");
        }
        IdsFacet::Attribute { name, value, cardinality } => {
            let card =
                if is_requirement { format!(" cardinality=\"{}\"", cardinality.unwrap_or_default().as_xml_attr()) } else { String::new() };
            let _ = writeln!(out, "{ind}<attribute{card}>");
            write_ids_value_xml(out, "name", name, "          ");
            if let Some(val) = value {
                write_ids_value_xml(out, "value", val, "          ");
            }
            let _ = writeln!(out, "{ind}</attribute>");
        }
        IdsFacet::Property { property_set, base_name, data_type, value, cardinality } => {
            let mut attrs = String::new();
            if let Some(dt) = data_type {
                let _ = write!(attrs, " dataType=\"{}\"", xml_escape(dt));
            }
            if is_requirement {
                let _ = write!(attrs, " cardinality=\"{}\"", cardinality.unwrap_or_default().as_xml_attr());
            }
            let _ = writeln!(out, "{ind}<property{attrs}>");
            write_ids_value_xml(out, "propertySet", property_set, "          ");
            write_ids_value_xml(out, "baseName", base_name, "          ");
            if let Some(val) = value {
                write_ids_value_xml(out, "value", val, "          ");
            }
            let _ = writeln!(out, "{ind}</property>");
        }
        IdsFacet::Material { value, cardinality } => {
            let card =
                if is_requirement { format!(" cardinality=\"{}\"", cardinality.unwrap_or_default().as_xml_attr()) } else { String::new() };
            if let Some(val) = value {
                let _ = writeln!(out, "{ind}<material{card}>");
                write_ids_value_xml(out, "value", val, "          ");
                let _ = writeln!(out, "{ind}</material>");
            } else {
                let _ = writeln!(out, "{ind}<material{card}/>");
            }
        }
        IdsFacet::Classification { system, value, cardinality } => {
            let card =
                if is_requirement { format!(" cardinality=\"{}\"", cardinality.unwrap_or_default().as_xml_attr()) } else { String::new() };
            let _ = writeln!(out, "{ind}<classification{card}>");
            if let Some(val) = value {
                write_ids_value_xml(out, "value", val, "          ");
            }
            if let Some(sys) = system {
                write_ids_value_xml(out, "system", sys, "          ");
            }
            let _ = writeln!(out, "{ind}</classification>");
        }
        IdsFacet::PartOf { entity, relation, cardinality } => {
            let mut attrs = String::new();
            if let Some(rel) = relation {
                let _ = write!(attrs, " relation=\"{}\"", xml_escape(rel));
            }
            if is_requirement {
                let _ = write!(attrs, " cardinality=\"{}\"", cardinality.unwrap_or_default().as_xml_attr());
            }
            let _ = writeln!(out, "{ind}<partOf{attrs}>");
            let _ = writeln!(out, "          <entity>");
            write_ids_value_xml(out, "name", entity, "            ");
            let _ = writeln!(out, "          </entity>");
            let _ = writeln!(out, "{ind}</partOf>");
        }
    }
}

pub fn to_ids_xml(doc: &IdsDocument) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(
        "<ids xmlns=\"http://standards.buildingsmart.org/IDS\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"http://standards.buildingsmart.org/IDS http://standards.buildingsmart.org/IDS/1.0/ids.xsd\">\n",
    );
    out.push_str("  <info>\n");
    let _ = writeln!(out, "    <title>{}</title>", xml_escape(&doc.info.title));
    for (tag, opt) in [
        ("copyright", &doc.info.copyright),
        ("version", &doc.info.version),
        ("description", &doc.info.description),
        ("author", &doc.info.author),
        ("date", &doc.info.date),
        ("purpose", &doc.info.purpose),
        ("milestone", &doc.info.milestone),
    ] {
        if let Some(v) = opt
            && !v.is_empty()
        {
            let _ = writeln!(out, "    <{tag}>{}</{tag}>", xml_escape(v));
        }
    }
    out.push_str("  </info>\n");
    out.push_str("  <specifications>\n");
    for spec in &doc.specifications {
        let mut attrs = format!(" name=\"{}\" ifcVersion=\"{}\"", xml_escape(&spec.name), xml_escape(&spec.ifc_version.join(" ")));
        if let Some(id) = &spec.identifier {
            let _ = write!(attrs, " identifier=\"{}\"", xml_escape(id));
        }
        if let Some(desc) = &spec.description {
            let _ = write!(attrs, " description=\"{}\"", xml_escape(desc));
        }
        if let Some(instr) = &spec.instructions {
            let _ = write!(attrs, " instructions=\"{}\"", xml_escape(instr));
        }
        let _ = writeln!(out, "    <specification{attrs}>");
        let min_o = spec.min_occurs.unwrap_or(1);
        let max_o = spec.max_occurs.as_deref().unwrap_or("unbounded");
        let _ = writeln!(out, "      <applicability minOccurs=\"{min_o}\" maxOccurs=\"{}\">", xml_escape(max_o));
        for f in &spec.applicability {
            write_facet_xml(&mut out, f, false);
        }
        out.push_str("      </applicability>\n");
        out.push_str("      <requirements>\n");
        for f in &spec.requirements {
            write_facet_xml(&mut out, f, true);
        }
        out.push_str("      </requirements>\n");
        out.push_str("    </specification>\n");
    }
    out.push_str("  </specifications>\n");
    out.push_str("</ids>\n");
    out
}

// ---------------------------------------------------------------------------
// Fail-Closed IFC4 STEP Entity Graph Extractor for IDS Auditing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct IfcEntityNode {
    step_id: usize,
    entity_type: String,
    global_id: String,
    name: Option<String>,
    description: Option<String>,
    object_type: Option<String>,
    tag: Option<String>,
    long_name: Option<String>,
    predefined_type: Option<String>,
    properties: BTreeMap<String, BTreeMap<String, String>>,
    materials: Vec<String>,
    classifications: Vec<(String, String)>, // (system, identification_or_name)
    part_of: Vec<(String, String)>,         // (relation_upper, parent_entity_upper)
}

fn unescape_step_str(token: &str) -> Result<String, (StatusCode, String)> {
    let t = token.trim();
    if t.len() < 2 || !t.starts_with('\'') || !t.ends_with('\'') {
        return Err(bad_req(format!("malformed STEP string token: {t}")));
    }
    let inner = &t[1..t.len() - 1];
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                out.push('\'');
                i += 2;
            } else {
                return Err(bad_req("unescaped single quote in STEP string"));
            }
        } else if bytes[i] == b'\\' {
            if i + 1 >= bytes.len() {
                return Err(bad_req("dangling backslash in STEP string"));
            }
            if bytes[i + 1] == b'\\' {
                out.push('\\');
                i += 2;
            } else if inner[i..].starts_with("\\X2\\") {
                let rest = &inner[i + 4..];
                let Some(end_rel) = rest.find("\\X0\\") else {
                    return Err(bad_req("unterminated \\X2\\ STEP escape"));
                };
                let hex = &rest[..end_rel];
                if hex.is_empty() || !hex.len().is_multiple_of(4) {
                    return Err(bad_req("invalid \\X2\\ hex length in STEP string"));
                }
                let mut units = Vec::with_capacity(hex.len() / 4);
                for chunk in hex.as_bytes().as_chunks::<4>().0 {
                    let s = std::str::from_utf8(chunk).map_err(|_| bad_req("invalid UTF-8 in \\X2\\"))?;
                    let code = u16::from_str_radix(s, 16).map_err(|_| bad_req(format!("invalid \\X2\\ hex '{s}' in STEP string")))?;
                    units.push(code);
                }
                for decoded in char::decode_utf16(units) {
                    let ch = decoded.map_err(|_| bad_req("invalid UTF-16 surrogate in \\X2\\"))?;
                    out.push(ch);
                }
                i += 4 + end_rel + 4;
            } else if inner[i..].starts_with("\\X4\\") {
                let rest = &inner[i + 4..];
                let Some(end_rel) = rest.find("\\X0\\") else {
                    return Err(bad_req("unterminated \\X4\\ STEP escape"));
                };
                let hex = &rest[..end_rel];
                if hex.is_empty() || !hex.len().is_multiple_of(8) {
                    return Err(bad_req("invalid \\X4\\ hex length in STEP string"));
                }
                for chunk in hex.as_bytes().as_chunks::<8>().0 {
                    let s = std::str::from_utf8(chunk).map_err(|_| bad_req("invalid UTF-8 in \\X4\\"))?;
                    let code = u32::from_str_radix(s, 16).map_err(|_| bad_req(format!("invalid \\X4\\ hex '{s}' in STEP string")))?;
                    let ch = char::from_u32(code).ok_or_else(|| bad_req("invalid Unicode scalar in \\X4\\"))?;
                    out.push(ch);
                }
                i += 4 + end_rel + 4;
            } else {
                out.push('\\');
                i += 1;
            }
        } else {
            let ch = inner[i..].chars().next().ok_or_else(|| bad_req("invalid UTF-8 in STEP string"))?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Ok(out)
}

fn split_step_args(args: &str) -> Result<Vec<&str>, (StatusCode, String)> {
    let mut out = Vec::new();
    let bytes = args.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_str = true,
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return Err(bad_req("unbalanced ')' in STEP arguments"));
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                out.push(args[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if in_str || depth != 0 {
        return Err(bad_req("unterminated string or parenthesis in STEP arguments"));
    }
    if start < args.len() || !out.is_empty() {
        out.push(args[start..].trim());
    }
    Ok(out)
}

fn parse_step_ref(tok: &str) -> Option<usize> {
    let t = tok.trim();
    t.strip_prefix('#').and_then(|rest| rest.parse::<usize>().ok())
}

fn parse_step_ref_list(tok: &str) -> Result<Vec<usize>, (StatusCode, String)> {
    let t = tok.trim();
    if t == "$" || t == "()" {
        return Ok(Vec::new());
    }
    let inner = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')).ok_or_else(|| bad_req(format!("malformed STEP ref list: {t}")))?;
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for part in inner.split(',') {
        if ids.len() >= MAX_IDS_REFS_PER_LIST {
            return Err(bad_req(format!("STEP ref list exceeds {MAX_IDS_REFS_PER_LIST} items")));
        }
        if let Some(id) = parse_step_ref(part) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn opt_step_str(arg: Option<&&str>) -> Result<Option<String>, (StatusCode, String)> {
    match arg.map(|s| s.trim()) {
        None | Some("$") | Some("*") => Ok(None),
        Some(t) => Ok(Some(unescape_step_str(t)?)),
    }
}

fn opt_step_enum(arg: Option<&&str>) -> Option<String> {
    let t = arg?.trim();
    if t.starts_with('.') && t.ends_with('.') && t.len() >= 3 { Some(t[1..t.len() - 1].to_ascii_uppercase()) } else { None }
}

fn unwrap_ifc_typed_value(tok: &str) -> Result<Option<String>, (StatusCode, String)> {
    let t = tok.trim();
    if t == "$" || t == "*" {
        return Ok(None);
    }
    if t.starts_with('\'') {
        return Ok(Some(unescape_step_str(t)?));
    }
    if let Some(open) = t.find('(')
        && t.ends_with(')')
    {
        let inner = t[open + 1..t.len() - 1].trim();
        if inner.starts_with('\'') {
            return Ok(Some(unescape_step_str(inner)?));
        }
        if inner.starts_with('.') && inner.ends_with('.') && inner.len() >= 3 {
            return Ok(Some(inner[1..inner.len() - 1].to_ascii_uppercase()));
        }
        return Ok(Some(inner.to_string()));
    }
    Ok(Some(t.to_string()))
}

fn parse_ifc4_ids_graph(step_text: &str) -> Result<BTreeMap<usize, IfcEntityNode>, (StatusCode, String)> {
    if step_text.len() > MAX_IDS_IFC_BYTES {
        return Err(bad_req(format!("IFC payload exceeds {MAX_IDS_IFC_BYTES} bytes")));
    }
    let trimmed = step_text.trim_start_matches('\u{feff}').trim();
    if !trimmed.starts_with("ISO-10303-21;") {
        return Err(bad_req("IFC payload must start with STEP Part 21 envelope 'ISO-10303-21;'"));
    }
    let header_pos = trimmed.find("HEADER;").ok_or_else(|| bad_req("IFC payload missing 'HEADER;' section"))?;
    let data_pos = trimmed.find("DATA;").ok_or_else(|| bad_req("IFC payload missing 'DATA;' section"))?;
    let end_pos = trimmed.rfind("END-ISO-10303-21;").ok_or_else(|| bad_req("IFC payload missing 'END-ISO-10303-21;' trailer"))?;
    if !(header_pos < data_pos && data_pos < end_pos) {
        return Err(bad_req("IFC payload STEP Part 21 envelope sections are out of order"));
    }
    let data_body = &trimmed[data_pos + "DATA;".len()..end_pos];

    let mut nodes: BTreeMap<usize, IfcEntityNode> = BTreeMap::new();
    let mut single_props: BTreeMap<usize, (String, String)> = BTreeMap::new();
    let mut psets: BTreeMap<usize, (String, Vec<usize>)> = BTreeMap::new();
    let mut rel_props: Vec<(Vec<usize>, usize)> = Vec::new();

    let mut materials: BTreeMap<usize, String> = BTreeMap::new();
    let mut mat_layers: BTreeMap<usize, (Option<usize>, bool)> = BTreeMap::new();
    let mut mat_layer_sets: BTreeMap<usize, (Vec<usize>, String)> = BTreeMap::new();
    let mut mat_layer_set_usages: BTreeMap<usize, usize> = BTreeMap::new();
    let mut mat_profiles: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    let mut mat_profile_sets: BTreeMap<usize, (Vec<usize>, String)> = BTreeMap::new();
    let mut mat_profile_set_usages: BTreeMap<usize, usize> = BTreeMap::new();
    let mut mat_constituents: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    let mut mat_constituent_sets: BTreeMap<usize, (Vec<usize>, String)> = BTreeMap::new();
    let mut mat_lists: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut rel_mats: Vec<(Vec<usize>, usize)> = Vec::new();

    let mut classifications: BTreeMap<usize, String> = BTreeMap::new();
    let mut class_refs: BTreeMap<usize, (Option<usize>, String)> = BTreeMap::new();
    let mut rel_classes: Vec<(Vec<usize>, usize)> = Vec::new();

    let mut rel_contained: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut rel_aggregates: Vec<(usize, Vec<usize>)> = Vec::new();

    let mut entity_count = 0usize;
    for raw_line in data_body.lines() {
        let line = raw_line.trim();
        if !line.starts_with('#') {
            continue;
        }
        entity_count += 1;
        if entity_count > MAX_IDS_ENTITIES {
            return Err(bad_req(format!("IFC payload exceeds {MAX_IDS_ENTITIES} entities")));
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let Some(step_id) = parse_step_ref(lhs) else {
            continue;
        };
        let rhs = rhs.trim().trim_end_matches(';').trim();
        let Some(open) = rhs.find('(') else {
            continue;
        };
        if !rhs.ends_with(')') {
            continue;
        }
        let etype = rhs[..open].trim().to_ascii_uppercase();
        let args_str = &rhs[open + 1..rhs.len() - 1];

        match etype.as_str() {
            "IFCPROPERTYSINGLEVALUE" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 3
                    && let Some(pname) = opt_step_str(args.first())?
                    && let Some(pval) = unwrap_ifc_typed_value(args[2])?
                {
                    single_props.insert(step_id, (pname, pval));
                }
            }
            "IFCQUANTITYLENGTH" | "IFCQUANTITYAREA" | "IFCQUANTITYVOLUME" | "IFCQUANTITYCOUNT" | "IFCQUANTITYWEIGHT" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 4
                    && let Some(qname) = opt_step_str(args.first())?
                {
                    single_props.insert(step_id, (qname, args[3].trim().to_string()));
                }
            }
            "IFCPROPERTYSET" | "IFCELEMENTQUANTITY" => {
                let args = split_step_args(args_str)?;
                let idx = if etype == "IFCPROPERTYSET" { 4 } else { 5 };
                if args.len() > idx
                    && let Some(sname) = opt_step_str(args.get(2))?
                {
                    let pids = parse_step_ref_list(args[idx])?;
                    psets.insert(step_id, (sname, pids));
                }
            }
            "IFCRELDEFINESBYPROPERTIES" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(pset_id) = parse_step_ref(args[5])
                {
                    let targets = parse_step_ref_list(args[4])?;
                    rel_props.push((targets, pset_id));
                }
            }
            "IFCMATERIAL" => {
                let args = split_step_args(args_str)?;
                if let Some(mname) = opt_step_str(args.first())? {
                    materials.insert(step_id, mname);
                }
            }
            "IFCMATERIALLAYER" => {
                let args = split_step_args(args_str)?;
                let mat_ref = args.first().and_then(|a| parse_step_ref(a));
                let is_structure = opt_step_str(args.get(5))?.is_some_and(|c| c.eq_ignore_ascii_case("Structure"));
                mat_layers.insert(step_id, (mat_ref, is_structure));
            }
            "IFCMATERIALLAYERSET" => {
                let args = split_step_args(args_str)?;
                if !args.is_empty() {
                    let lids = parse_step_ref_list(args[0])?;
                    let sname = opt_step_str(args.get(1))?.unwrap_or_default();
                    mat_layer_sets.insert(step_id, (lids, sname));
                }
            }
            "IFCMATERIALLAYERSETUSAGE" => {
                let args = split_step_args(args_str)?;
                if let Some(sid) = args.first().and_then(|a| parse_step_ref(a)) {
                    mat_layer_set_usages.insert(step_id, sid);
                }
            }
            "IFCMATERIALPROFILE" => {
                let args = split_step_args(args_str)?;
                mat_profiles.insert(step_id, args.get(2).and_then(|a| parse_step_ref(a)));
            }
            "IFCMATERIALPROFILESET" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 3 {
                    let sname = opt_step_str(args.first())?.unwrap_or_default();
                    let pids = parse_step_ref_list(args[2])?;
                    mat_profile_sets.insert(step_id, (pids, sname));
                }
            }
            "IFCMATERIALPROFILESETUSAGE" => {
                let args = split_step_args(args_str)?;
                if let Some(sid) = args.first().and_then(|a| parse_step_ref(a)) {
                    mat_profile_set_usages.insert(step_id, sid);
                }
            }
            "IFCMATERIALCONSTITUENT" => {
                let args = split_step_args(args_str)?;
                mat_constituents.insert(step_id, args.get(2).and_then(|a| parse_step_ref(a)));
            }
            "IFCMATERIALCONSTITUENTSET" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 3 {
                    let sname = opt_step_str(args.first())?.unwrap_or_default();
                    let cids = parse_step_ref_list(args[2])?;
                    mat_constituent_sets.insert(step_id, (cids, sname));
                }
            }
            "IFCMATERIALLIST" => {
                let args = split_step_args(args_str)?;
                if !args.is_empty() {
                    mat_lists.insert(step_id, parse_step_ref_list(args[0])?);
                }
            }
            "IFCRELASSOCIATESMATERIAL" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(mid) = parse_step_ref(args[5])
                {
                    let targets = parse_step_ref_list(args[4])?;
                    rel_mats.push((targets, mid));
                }
            }
            "IFCCLASSIFICATION" => {
                let args = split_step_args(args_str)?;
                if let Some(name) = opt_step_str(args.get(3))?.or(opt_step_str(args.first())?) {
                    classifications.insert(step_id, name);
                }
            }
            "IFCCLASSIFICATIONREFERENCE" => {
                let args = split_step_args(args_str)?;
                let ident = opt_step_str(args.get(1))?.or(opt_step_str(args.get(2))?).unwrap_or_default();
                let sys_ref = args.get(3).and_then(|a| parse_step_ref(a));
                class_refs.insert(step_id, (sys_ref, ident));
            }
            "IFCRELASSOCIATESCLASSIFICATION" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(cid) = parse_step_ref(args[5])
                {
                    let targets = parse_step_ref_list(args[4])?;
                    rel_classes.push((targets, cid));
                }
            }
            "IFCRELCONTAINEDINSPATIALSTRUCTURE" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(container_id) = parse_step_ref(args[5])
                {
                    let elems = parse_step_ref_list(args[4])?;
                    rel_contained.push((elems, container_id));
                }
            }
            "IFCRELAGGREGATES" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(parent_id) = parse_step_ref(args[4])
                {
                    let children = parse_step_ref_list(args[5])?;
                    rel_aggregates.push((parent_id, children));
                }
            }
            _ => {
                // Parse any IfcProduct / IfcSpatialElement entity with a GlobalId string at arg[0].
                if etype == "IFCPROJECT"
                    || etype.starts_with("IFCREL")
                    || etype.starts_with("IFCGEOMETRIC")
                    || etype.ends_with("TYPE")
                    || etype.ends_with("STYLE")
                {
                    continue;
                }
                if args_str.trim_start().starts_with('\'') {
                    let args = split_step_args(args_str)?;
                    if let Some(gid) = opt_step_str(args.first())? {
                        let str_if_quoted = |arg: Option<&&str>| -> Result<Option<String>, (StatusCode, String)> {
                            match arg.map(|s| s.trim()) {
                                Some(t) if t.starts_with('\'') => Ok(Some(unescape_step_str(t)?)),
                                _ => Ok(None),
                            }
                        };
                        let name = str_if_quoted(args.get(2))?;
                        let description = str_if_quoted(args.get(3))?;
                        let object_type = str_if_quoted(args.get(4))?;
                        let is_spatial = matches!(etype.as_str(), "IFCSITE" | "IFCBUILDING" | "IFCBUILDINGSTOREY" | "IFCSPACE");
                        let tag = if !is_spatial { str_if_quoted(args.get(7))? } else { None };
                        let long_name = if is_spatial { str_if_quoted(args.get(7))? } else { None };
                        let predefined_type = if etype == "IFCDOOR" || etype == "IFCWINDOW" {
                            opt_step_enum(args.get(10))
                        } else {
                            opt_step_enum(args.get(8))
                        };
                        nodes.insert(
                            step_id,
                            IfcEntityNode {
                                step_id,
                                entity_type: etype,
                                global_id: gid,
                                name,
                                description,
                                object_type,
                                tag,
                                long_name,
                                predefined_type,
                                properties: BTreeMap::new(),
                                materials: Vec::new(),
                                classifications: Vec::new(),
                                part_of: Vec::new(),
                            },
                        );
                    }
                }
            }
        }
    }

    // Wire properties
    for (targets, pset_id) in rel_props {
        let Some((sname, pids)) = psets.get(&pset_id) else {
            continue;
        };
        let mut kv = Vec::new();
        for pid in pids {
            if let Some((k, v)) = single_props.get(pid) {
                kv.push((k.clone(), v.clone()));
            }
        }
        for target in targets {
            if let Some(node) = nodes.get_mut(&target) {
                let entry = node.properties.entry(sname.clone()).or_default();
                for (k, v) in &kv {
                    entry.insert(k.clone(), v.clone());
                }
            }
        }
    }

    // Wire materials (all IFC4 IfcMaterialSelect indirections)
    let resolve_layer_set = |sid: usize| -> Vec<String> {
        let mut out = Vec::new();
        if let Some((lids, sname)) = mat_layer_sets.get(&sid) {
            for lid in lids {
                if let Some((Some(mid), true)) = mat_layers.get(lid)
                    && let Some(mn) = materials.get(mid)
                    && !mn.is_empty()
                {
                    out.push(mn.clone());
                }
            }
            for lid in lids {
                if let Some((Some(mid), false)) = mat_layers.get(lid)
                    && let Some(mn) = materials.get(mid)
                    && !mn.is_empty()
                    && !out.contains(mn)
                {
                    out.push(mn.clone());
                }
            }
            if !sname.is_empty() && !out.contains(sname) {
                out.push(sname.clone());
            }
        }
        out
    };
    let resolve_profile_set = |sid: usize| -> Vec<String> {
        let mut out = Vec::new();
        if let Some((pids, sname)) = mat_profile_sets.get(&sid) {
            for pid in pids {
                if let Some(Some(mid)) = mat_profiles.get(pid)
                    && let Some(mn) = materials.get(mid)
                    && !mn.is_empty()
                {
                    out.push(mn.clone());
                }
            }
            if !sname.is_empty() && !out.contains(sname) {
                out.push(sname.clone());
            }
        }
        out
    };
    let resolve_constituent_set = |sid: usize| -> Vec<String> {
        let mut out = Vec::new();
        if let Some((cids, sname)) = mat_constituent_sets.get(&sid) {
            for cid in cids {
                if let Some(Some(mid)) = mat_constituents.get(cid)
                    && let Some(mn) = materials.get(mid)
                    && !mn.is_empty()
                {
                    out.push(mn.clone());
                }
            }
            if !sname.is_empty() && !out.contains(sname) {
                out.push(sname.clone());
            }
        }
        out
    };

    for (targets, mid) in rel_mats {
        let resolved: Vec<String> = if let Some(mn) = materials.get(&mid) {
            vec![mn.clone()]
        } else if let Some(&sid) = mat_layer_set_usages.get(&mid) {
            resolve_layer_set(sid)
        } else if mat_layer_sets.contains_key(&mid) {
            resolve_layer_set(mid)
        } else if let Some(&sid) = mat_profile_set_usages.get(&mid) {
            resolve_profile_set(sid)
        } else if mat_profile_sets.contains_key(&mid) {
            resolve_profile_set(mid)
        } else if mat_constituent_sets.contains_key(&mid) {
            resolve_constituent_set(mid)
        } else if let Some(mids) = mat_lists.get(&mid) {
            mids.iter().filter_map(|m| materials.get(m).cloned()).collect()
        } else {
            Vec::new()
        };
        if resolved.is_empty() {
            continue;
        }
        for target in targets {
            if let Some(node) = nodes.get_mut(&target) {
                for m in &resolved {
                    if !node.materials.contains(m) {
                        node.materials.push(m.clone());
                    }
                }
            }
        }
    }

    // Wire classifications
    for (targets, cid) in rel_classes {
        let pair = if let Some((sys_ref, ident)) = class_refs.get(&cid) {
            let sys = sys_ref.and_then(|s| classifications.get(&s)).cloned().unwrap_or_default();
            Some((sys, ident.clone()))
        } else {
            classifications.get(&cid).map(|sys| (sys.clone(), String::new()))
        };
        let Some((sys, ident)) = pair else {
            continue;
        };
        for target in targets {
            if let Some(node) = nodes.get_mut(&target) {
                node.classifications.push((sys.clone(), ident.clone()));
            }
        }
    }

    // Wire PartOf spatial containment & aggregation
    let parent_types: BTreeMap<usize, String> = nodes.iter().map(|(&id, n)| (id, n.entity_type.clone())).collect();
    let mut direct_spatial_containers: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (elems, container_id) in rel_contained {
        if let Some(ptype) = parent_types.get(&container_id) {
            for eid in elems {
                if let Some(node) = nodes.get_mut(&eid) {
                    node.part_of.push(("IFCRELCONTAINEDINSPATIALSTRUCTURE".to_string(), ptype.clone()));
                }
                direct_spatial_containers.entry(eid).or_default().push(ptype.clone());
            }
        }
    }
    let mut agg_children_by_parent: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (parent_id, children) in rel_aggregates {
        if let Some(ptype) = parent_types.get(&parent_id) {
            for &cid in &children {
                if let Some(node) = nodes.get_mut(&cid) {
                    node.part_of.push(("IFCRELAGGREGATES".to_string(), ptype.clone()));
                }
            }
        }
        agg_children_by_parent.entry(parent_id).or_default().extend(children);
    }

    // Per buildingSMART IDS 1.0 + ISO 16739-1 spatial containment exclusivity:
    // Decomposed parts aggregated via IFCRELAGGREGATES under a spatially contained assembly
    // (e.g. StairLanding IFCSLAB(.LANDING.) under IFCSTAIR, Roof Slope IFCSLAB(.ROOF.) under
    // IFCROOF, IFCMEMBER/IFCPLATE under IFCCURTAINWALL) inherit their parent's
    // IFCRELCONTAINEDINSPATIALSTRUCTURE containment. Propagate via cycle-safe BFS.
    let mut queue: std::collections::VecDeque<(usize, String)> = std::collections::VecDeque::new();
    let mut visited: std::collections::BTreeSet<(usize, String)> = std::collections::BTreeSet::new();
    for (eid, containers) in direct_spatial_containers {
        for ctype in containers {
            if visited.insert((eid, ctype.clone())) {
                queue.push_back((eid, ctype));
            }
        }
    }
    while let Some((pid, ctype)) = queue.pop_front() {
        if let Some(children) = agg_children_by_parent.get(&pid) {
            for &cid in children {
                if visited.insert((cid, ctype.clone())) {
                    if let Some(node) = nodes.get_mut(&cid) {
                        let rel = ("IFCRELCONTAINEDINSPATIALSTRUCTURE".to_string(), ctype.clone());
                        if !node.part_of.contains(&rel) {
                            node.part_of.push(rel);
                        }
                    }
                    queue.push_back((cid, ctype.clone()));
                }
            }
        }
    }

    Ok(nodes)
}

fn eval_facet_on_node(
    facet: &IdsFacet,
    node: &IfcEntityNode,
    patterns: &BTreeMap<String, CompiledPattern>,
) -> Result<(bool, String), (StatusCode, String)> {
    match facet {
        IdsFacet::Entity { name, predefined_type, .. } => {
            if !match_ids_value(name, &node.entity_type, true, patterns)? {
                return Ok((false, format!("entity type '{}' does not match", node.entity_type)));
            }
            if let Some(pt_req) = predefined_type {
                let Some(actual_pt) = node.predefined_type.as_deref() else {
                    return Ok((false, "missing PredefinedType".to_string()));
                };
                if !match_ids_value(pt_req, actual_pt, true, patterns)? {
                    return Ok((false, format!("PredefinedType '{actual_pt}' does not match")));
                }
            }
            Ok((true, String::new()))
        }
        IdsFacet::Attribute { name, value, .. } => {
            let attr_candidates = [
                ("GlobalId", Some(node.global_id.as_str())),
                ("Name", node.name.as_deref()),
                ("Description", node.description.as_deref()),
                ("ObjectType", node.object_type.as_deref()),
                ("Tag", node.tag.as_deref()),
                ("LongName", node.long_name.as_deref()),
                ("PredefinedType", node.predefined_type.as_deref()),
            ];
            let mut matched_any_name = false;
            for (aname, aval) in attr_candidates {
                if match_ids_value(name, aname, true, patterns)? {
                    matched_any_name = true;
                    if let Some(actual) = aval
                        && !actual.trim().is_empty()
                    {
                        if let Some(vreq) = value {
                            if match_ids_value(vreq, actual, false, patterns)? {
                                return Ok((true, String::new()));
                            }
                        } else {
                            return Ok((true, String::new()));
                        }
                    }
                }
            }
            if !matched_any_name {
                return Ok((false, "attribute name not supported or missing".to_string()));
            }
            Ok((false, "required attribute missing or value mismatch".to_string()))
        }
        IdsFacet::Property { property_set, base_name, value, .. } => {
            for (pset_name, props) in &node.properties {
                if !match_ids_value(property_set, pset_name, false, patterns)? {
                    continue;
                }
                for (pname, pval) in props {
                    if !match_ids_value(base_name, pname, false, patterns)? {
                        continue;
                    }
                    if let Some(vreq) = value {
                        if match_ids_value(vreq, pval, false, patterns)? {
                            return Ok((true, String::new()));
                        }
                    } else if !pval.trim().is_empty() {
                        return Ok((true, String::new()));
                    }
                }
            }
            Ok((false, "required property missing or value out of specification".to_string()))
        }
        IdsFacet::Material { value, .. } => {
            if node.materials.is_empty() {
                return Ok((false, "missing material assignment".to_string()));
            }
            if let Some(vreq) = value {
                for m in &node.materials {
                    if match_ids_value(vreq, m, false, patterns)? {
                        return Ok((true, String::new()));
                    }
                }
                return Ok((false, format!("material {:?} does not satisfy restriction", node.materials)));
            }
            Ok((true, String::new()))
        }
        IdsFacet::Classification { system, value, .. } => {
            if node.classifications.is_empty() {
                return Ok((false, "missing classification assignment".to_string()));
            }
            for (sys, ident) in &node.classifications {
                let sys_ok = match system {
                    Some(sreq) => match_ids_value(sreq, sys, true, patterns)?,
                    None => true,
                };
                let val_ok = match value {
                    Some(vreq) => match_ids_value(vreq, ident, false, patterns)?,
                    None => !ident.trim().is_empty() || !sys.trim().is_empty(),
                };
                if sys_ok && val_ok {
                    return Ok((true, String::new()));
                }
            }
            Ok((false, "classification does not satisfy specification".to_string()))
        }
        IdsFacet::PartOf { entity, relation, .. } => {
            for (rel, parent) in &node.part_of {
                let rel_ok = match relation {
                    Some(rreq) => rel.eq_ignore_ascii_case(rreq),
                    None => true,
                };
                if rel_ok && match_ids_value(entity, parent, true, patterns)? {
                    return Ok((true, String::new()));
                }
            }
            Ok((false, "missing required PartOf spatial/aggregation relation".to_string()))
        }
    }
}

fn facet_cardinality(f: &IdsFacet) -> IdsCardinality {
    match f {
        IdsFacet::Entity { cardinality, .. }
        | IdsFacet::Attribute { cardinality, .. }
        | IdsFacet::Property { cardinality, .. }
        | IdsFacet::Material { cardinality, .. }
        | IdsFacet::Classification { cardinality, .. }
        | IdsFacet::PartOf { cardinality, .. } => cardinality.unwrap_or_default(),
    }
}

pub fn audit_ifc4_against_ids(
    step_text: &str,
    doc: &IdsDocument,
    preset: Option<String>,
    include_xml: bool,
) -> Result<IdsAuditReport, (StatusCode, String)> {
    validate_ids_document(doc)?;
    let patterns = compile_document_patterns(doc)?;
    let nodes = parse_ifc4_ids_graph(step_text)?;

    let mut spec_results = Vec::with_capacity(doc.specifications.len());
    let mut total_applicable = 0usize;
    let mut total_passed = 0usize;
    let mut total_failed = 0usize;
    let mut passed_specs = 0usize;

    for spec in &doc.specifications {
        let mut applicable_count = 0usize;
        let mut passed_count = 0usize;
        let mut failed_count = 0usize;
        let mut failures = Vec::new();
        let mut truncated_failures = 0usize;

        for node in nodes.values() {
            let mut is_applicable = true;
            for af in &spec.applicability {
                let (ok, _) = eval_facet_on_node(af, node, &patterns)?;
                if !ok {
                    is_applicable = false;
                    break;
                }
            }
            if !is_applicable {
                continue;
            }
            applicable_count += 1;

            let mut reasons = Vec::new();
            for rf in &spec.requirements {
                let card = facet_cardinality(rf);
                let (matched, reason) = eval_facet_on_node(rf, node, &patterns)?;
                match card {
                    IdsCardinality::Required => {
                        if !matched {
                            reasons.push(reason);
                        }
                    }
                    IdsCardinality::Optional => {}
                    IdsCardinality::Prohibited => {
                        if matched {
                            reasons.push("prohibited facet was present".to_string());
                        }
                    }
                }
            }
            if reasons.is_empty() {
                passed_count += 1;
            } else {
                failed_count += 1;
                if failures.len() < MAX_IDS_FAILURES_PER_SPEC {
                    failures.push(IdsEntityFailure {
                        step_id: node.step_id,
                        global_id: node.global_id.clone(),
                        entity_type: node.entity_type.clone(),
                        name: node.name.clone().unwrap_or_default(),
                        reasons,
                    });
                } else {
                    truncated_failures += 1;
                }
            }
        }

        let min_ok = spec.min_occurs.is_none_or(|mn| applicable_count >= mn as usize);
        let max_ok = match spec.max_occurs.as_deref() {
            None | Some("unbounded") => true,
            Some(s) => s.parse::<usize>().is_ok_and(|mx| applicable_count <= mx),
        };
        let spec_passed = failed_count == 0 && min_ok && max_ok;
        if spec_passed {
            passed_specs += 1;
        }
        total_applicable += applicable_count;
        total_passed += passed_count;
        total_failed += failed_count;

        spec_results.push(IdsSpecResult {
            name: spec.name.clone(),
            identifier: spec.identifier.clone(),
            passed: spec_passed,
            applicable_count,
            passed_count,
            failed_count,
            truncated_failures,
            failures,
        });
    }

    let total_specs = spec_results.len();
    let failed_specs = total_specs.saturating_sub(passed_specs);
    let pass_rate_pct = if total_applicable == 0 {
        if failed_specs == 0 { 100.0 } else { 0.0 }
    } else {
        ((total_passed as f64) * 10000.0 / (total_applicable as f64)).round() / 100.0
    };

    Ok(IdsAuditReport {
        ids_version: "1.0",
        title: doc.info.title.clone(),
        preset,
        passed: failed_specs == 0,
        total_specifications: total_specs,
        passed_specifications: passed_specs,
        failed_specifications: failed_specs,
        total_applicable_entities: total_applicable,
        passed_entities: total_passed,
        failed_entities: total_failed,
        pass_rate_pct,
        specifications: spec_results,
        ids_xml: if include_xml { Some(to_ids_xml(doc)) } else { None },
    })
}

fn resolve_ids_doc(preset: Option<&str>, custom: Option<IdsDocument>) -> Result<(IdsDocument, Option<String>), (StatusCode, String)> {
    match (preset, custom) {
        (Some(_), Some(_)) => Err(bad_req("provide either 'preset' or 'ids', not both")),
        (Some(p), None) => Ok((preset_ids_document(p)?, Some(p.to_string()))),
        (None, Some(doc)) => {
            validate_ids_document(&doc)?;
            Ok((doc, None))
        }
        (None, None) => Ok((preset_ids_document("ifc4_design_transfer")?, Some("ifc4_design_transfer".to_string()))),
    }
}

pub async fn api_audit_ids(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<IdsAuditRequest>,
) -> Result<Json<IdsAuditReport>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let (doc, preset_used) = resolve_ids_doc(req.preset.as_deref(), req.ids)?;
    let include_xml = req.include_xml.unwrap_or(false);
    let writer_arc = state.writer.clone();
    let catalog_arc = state.catalog.clone();
    let ifc_text_opt = req.ifc_text;
    let report = tokio::task::spawn_blocking(move || {
        let ifc_text = match ifc_text_opt {
            Some(text) => text,
            None => {
                let writer =
                    writer_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
                let catalog =
                    catalog_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
                let base =
                    writer.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?.step_text;
                crate::phase127::enrich_ifc4_with_studio_semantics(&base, &writer, &catalog)
            }
        };
        audit_ifc4_against_ids(&ifc_text, &doc, preset_used, include_xml)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IDS audit task failed: {e}")))??;
    Ok(Json(report))
}

pub async fn api_export_ids_xml(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<IdsExportRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let (doc, preset_used) = resolve_ids_doc(req.preset.as_deref(), req.ids)?;
    let xml = to_ids_xml(&doc);
    Ok(Json(json!({
        "ids_version": "1.0",
        "title": doc.info.title,
        "preset": preset_used,
        "specification_count": doc.specifications.len(),
        "ids_xml": xml
    })))
}

pub async fn mcp_audit_ids(state: &StudioState, args: Value) -> Result<Value, (StatusCode, String)> {
    let req: IdsAuditRequest = serde_json::from_value(args).map_err(|e| bad_req(format!("invalid IDS audit arguments: {e}")))?;
    let (doc, preset_used) = resolve_ids_doc(req.preset.as_deref(), req.ids)?;
    let include_xml = req.include_xml.unwrap_or(false);
    let writer_arc = state.writer.clone();
    let catalog_arc = state.catalog.clone();
    let ifc_text_opt = req.ifc_text;
    let report = tokio::task::spawn_blocking(move || {
        let ifc_text = match ifc_text_opt {
            Some(text) => text,
            None => {
                let writer =
                    writer_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio writer lock poisoned".to_string()))?;
                let catalog =
                    catalog_arc.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "studio catalog lock poisoned".to_string()))?;
                let base =
                    writer.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IFC4 export failed: {e}")))?.step_text;
                crate::phase127::enrich_ifc4_with_studio_semantics(&base, &writer, &catalog)
            }
        };
        audit_ifc4_against_ids(&ifc_text, &doc, preset_used, include_xml)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("IDS audit task failed: {e}")))??;
    serde_json::to_value(report).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub async fn mcp_export_ids_xml(args: Value) -> Result<Value, (StatusCode, String)> {
    let req: IdsExportRequest = serde_json::from_value(args).map_err(|e| bad_req(format!("invalid IDS export arguments: {e}")))?;
    let (doc, preset_used) = resolve_ids_doc(req.preset.as_deref(), req.ids)?;
    let xml = to_ids_xml(&doc);
    Ok(json!({
        "ids_version": "1.0",
        "title": doc.info.title,
        "preset": preset_used,
        "specification_count": doc.specifications.len(),
        "ids_xml": xml
    }))
}
