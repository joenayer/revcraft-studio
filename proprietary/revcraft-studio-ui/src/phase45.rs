//! Phase 45: Ordered 5-Stage IFC File Validator, 4-Layer IFC Schema & Ladder-Principle
//! Inspector, Delta-CRDT / HLC / Causal-Stability-Barrier Tombstone GC Simulator, and
//! `wasmi` 20M-Instruction WASM Plugin Fuel Budget Estimator (#137-#140).
//!
//! Grounded in repo-local curated BIM/IFC & RevCraft-Native skills under `.agents/skills/`:
//! - `#137` `POST /api/studio/ifc/validate-file` + `revcraft_validate_ifc_file` (`ifc-agents-file-validator` + `ifc-core-validation`)
//! - `#138` `POST /api/studio/ifc/schema-inspector` + `revcraft_inspect_ifc_schema` (`ifc-core-data-model`)
//! - `#139` `POST /api/studio/workshare/crdt-merge` + `revcraft_simulate_crdt_merge` (`distributed-crdt-git-sync`)
//! - `#140` `POST /api/studio/plugins/fuel-budget` + `revcraft_estimate_wasm_fuel_budget` (`wasmi-plugin-fuel-budget`)

use crate::{Role, StudioState, require_studio_role};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;

pub(crate) const MAX_STEP_BYTES: usize = 32 * 1024 * 1024;
const MAX_VALIDATE_ENTITIES: usize = 100_000;
const MAX_TOTAL_REFS: usize = 500_000;
const MAX_NESTING_DEPTH: i32 = 128;
const MAX_ACTIVE_PEERS: usize = 16;
const MAX_CRDT_ENTRIES: usize = 128;
const MAX_HOST_QUERIES: usize = 32;
const MAX_LABEL_LEN: usize = 64;
const MAX_VALUE_LEN: usize = 512;
const WASMI_FUEL_CAP: u64 = 20_000_000;
const MAX_WASM_BYTES: u64 = 1_310_720; // 1.25 MiB
const MAX_WASM_BINARY_INPUT_BYTES: u64 = 100_000_000;
const MAX_ELEMENT_COUNT: u32 = 10_000_000;

const IFC_GUID_CHARS: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";

fn bad_request(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}

fn validate_label(field: &str, raw: &str, max_len: usize) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request(format!("{field} must not be empty")));
    }
    if trimmed.chars().count() > max_len {
        return Err(bad_request(format!("{field} exceeds max length ({max_len} chars)")));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(bad_request(format!("{field} contains disallowed control characters")));
    }
    Ok(trimmed.to_string())
}

fn normalize_schema_all(raw: &str) -> Result<&'static str, (StatusCode, String)> {
    let tok = validate_label("schema", raw, 32)?;
    match tok.to_ascii_uppercase().as_str() {
        "IFC2X3" => Ok("IFC2X3"),
        "IFC4" => Ok("IFC4"),
        "IFC4X3" => Ok("IFC4X3"),
        "IFC4X3_ADD2" => Ok("IFC4X3_ADD2"),
        _ => Err(bad_request("schema must be one of: IFC2X3, IFC4, IFC4X3, IFC4X3_ADD2")),
    }
}

fn schema_rank(schema: &str) -> u8 {
    match schema {
        "IFC2X3" => 1,
        "IFC4" => 2,
        "IFC4X3" | "IFC4X3_ADD2" => 3,
        _ => 0,
    }
}

fn is_valid_ifc_guid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 22 {
        return false;
    }
    if !matches!(bytes[0], b'0'..=b'3') {
        return false;
    }
    bytes.iter().all(|b| IFC_GUID_CHARS.contains(b))
}

// ============================================================================
// Authoritative IFC 4-Layer Schema Catalog (shared by #137 and #138)
// ============================================================================

#[derive(Clone, Copy)]
struct IfcEntityMeta {
    canonical: &'static str,
    layer: &'static str,
    layer_rank: u8,
    chapter: u8,
    module: &'static str,
    is_abstract: bool,
    has_global_id: bool,
    parent: Option<&'static str>,
    introduced_in: &'static str,
    deprecated_in: Option<&'static str>,
}

const IFC_CATALOG: &[IfcEntityMeta] = &[
    // --- Layer 1: Resource (Chapter 8, NO GlobalId) ---
    IfcEntityMeta {
        canonical: "IfcCartesianPoint",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometryResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPoint"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcDirection",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometryResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcGeometricRepresentationItem"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcAxis2Placement3D",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometryResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPlacement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcLocalPlacement",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometricConstraintResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcObjectPlacement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcExtrudedAreaSolid",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometricModelResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcSweptAreaSolid"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRectangleProfileDef",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcProfileResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcParameterizedProfileDef"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcCircleProfileDef",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcProfileResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcParameterizedProfileDef"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcIShapeProfileDef",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcProfileResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcParameterizedProfileDef"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcProfileDef",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcProfileResource",
        is_abstract: true,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRepresentationItem",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometryResource",
        is_abstract: true,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcGeometricRepresentationItem",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometryResource",
        is_abstract: true,
        has_global_id: false,
        parent: Some("IfcRepresentationItem"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcShapeRepresentation",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcRepresentationResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcShapeModel"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcProductDefinitionShape",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcRepresentationResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcProductRepresentation"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcGeometricRepresentationContext",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcRepresentationResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcRepresentationContext"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcGeometricRepresentationSubContext",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcRepresentationResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcGeometricRepresentationContext"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcSIUnit",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcMeasureResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcNamedUnit"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcUnitAssignment",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcMeasureResource",
        is_abstract: false,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcOwnerHistory",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcUtilityResource",
        is_abstract: false,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPerson",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcActorResource",
        is_abstract: false,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcOrganization",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcActorResource",
        is_abstract: false,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPersonAndOrganization",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcActorResource",
        is_abstract: false,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcApplication",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcUtilityResource",
        is_abstract: false,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcMaterial",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcMaterialResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcMaterialDefinition"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcMaterialLayer",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcMaterialResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcMaterialDefinition"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcMaterialLayerSet",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcMaterialResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcMaterialDefinition"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcProperty",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcPropertyResource",
        is_abstract: true,
        has_global_id: false,
        parent: Some("IfcPropertyAbstraction"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPropertySingleValue",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcPropertyResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcSimpleProperty"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPropertyEnumeratedValue",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcPropertyResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcSimpleProperty"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPropertyBoundedValue",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcPropertyResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcSimpleProperty"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPropertyListValue",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcPropertyResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcSimpleProperty"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPhysicalQuantity",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: true,
        has_global_id: false,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityLength",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityArea",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityVolume",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityWeight",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityCount",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityTime",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcQuantityNumber",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcQuantityResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcPhysicalSimpleQuantity"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcProjectedCRS",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcRepresentationResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcCoordinateReferenceSystem"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcMapConversion",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcRepresentationResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcCoordinateOperation"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    // --- Layer 2: Core (Chapter 5, HAS GlobalId via IfcRoot) ---
    IfcEntityMeta {
        canonical: "IfcRoot",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: true,
        has_global_id: true,
        parent: None,
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcObjectDefinition",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcRoot"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcObject",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcObjectDefinition"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcProduct",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcObject"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcElement",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcProduct"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcSpatialElement",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcProduct"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcSpatialStructureElement",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcSpatialElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcProject",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcContext"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcSite",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcSpatialStructureElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcBuilding",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcSpatialStructureElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcBuildingStorey",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcSpatialStructureElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcSpace",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcSpatialStructureElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcFacility",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcSpatialStructureElement"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcFacilityPart",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcSpatialStructureElement"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcFacilityPartCommon",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFacilityPart"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcOpeningElement",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFeatureElementSubtraction"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPropertySet",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcPropertySetDefinition"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcElementQuantity",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcQuantitySet"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcGroup",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcObject"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcTypeObject",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcObjectDefinition"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcTypeProduct",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcTypeObject"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelationship",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcRoot"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelAggregates",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelDecomposes"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelContainedInSpatialStructure",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelConnects"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelReferencedInSpatialStructure",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelConnects"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelDefinesByProperties",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelDefines"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelDefinesByType",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelDefines"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelAssociatesMaterial",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelAssociates"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelAssociatesClassification",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelAssociates"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelAssignsToGroup",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelAssigns"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelVoidsElement",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelDecomposes"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelFillsElement",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelConnects"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelConnectsElements",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcProductExtension",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelConnects"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelNests",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelDecomposes"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRelDeclares",
        layer: "Core",
        layer_rank: 2,
        chapter: 5,
        module: "IfcKernel",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcRelationship"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    // --- Layer 3: Interoperability (Chapter 6, HAS GlobalId) ---
    IfcEntityMeta {
        canonical: "IfcBuildingElement",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: true,
        has_global_id: true,
        parent: Some("IfcElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcWall",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcWallType",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElementType"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcWallStandardCase",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcWall"),
        introduced_in: "IFC2X3",
        deprecated_in: Some("IFC4X3"),
    },
    IfcEntityMeta {
        canonical: "IfcSlab",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcSlabType",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElementType"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcBeam",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcBeamType",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElementType"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcColumn",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcColumnType",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElementType"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcDoor",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcDoorType",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElementType"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcWindow",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcWindowType",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElementType"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRoof",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcStair",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRailing",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcCurtainWall",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcCovering",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcMember",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcPlate",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcFooting",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcStructuralElementsDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcBuiltElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcReinforcingBar",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcStructuralElementsDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcReinforcingElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcAlignment",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedInfrastructureElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcLinearPositioningElement"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcLinearPlacement",
        layer: "Resource",
        layer_rank: 1,
        chapter: 8,
        module: "IfcGeometricConstraintResource",
        is_abstract: false,
        has_global_id: false,
        parent: Some("IfcObjectPlacement"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    // --- Layer 4: Domain (Chapter 7, HAS GlobalId) ---
    IfcEntityMeta {
        canonical: "IfcPipeSegment",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcHvacDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFlowSegment"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcDuctSegment",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcHvacDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFlowSegment"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcAirTerminal",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcHvacDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFlowTerminal"),
        introduced_in: "IFC4",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcFlowSegment",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgServiceElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcDistributionFlowElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcFlowTerminal",
        layer: "Interoperability",
        layer_rank: 3,
        chapter: 6,
        module: "IfcSharedBldgServiceElements",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcDistributionFlowElement"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcStructuralCurveMember",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcStructuralAnalysisDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcStructuralMember"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcStructuralSurfaceMember",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcStructuralAnalysisDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcStructuralMember"),
        introduced_in: "IFC2X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRoad",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcRoadDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFacility"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcBridge",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcBridgeDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFacility"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcRailway",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcRailDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFacility"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
    IfcEntityMeta {
        canonical: "IfcMarineFacility",
        layer: "Domain",
        layer_rank: 4,
        chapter: 7,
        module: "IfcPortsAndWaterwaysDomain",
        is_abstract: false,
        has_global_id: true,
        parent: Some("IfcFacility"),
        introduced_in: "IFC4X3",
        deprecated_in: None,
    },
];

fn lookup_ifc_entity(name: &str) -> Option<&'static IfcEntityMeta> {
    let upper = name.trim().to_ascii_uppercase();
    IFC_CATALOG.iter().find(|e| e.canonical.eq_ignore_ascii_case(&upper))
}

fn is_available_in_schema(meta: &IfcEntityMeta, schema: &str) -> bool {
    let sr = schema_rank(schema);
    if sr < schema_rank(meta.introduced_in) {
        return false;
    }
    !meta.deprecated_in.is_some_and(|dep| sr >= schema_rank(dep))
}

fn is_ifc_type_object(upper: &str) -> bool {
    let is_type_base = |s: &str| {
        matches!(
            s,
            "IFCTYPEOBJECT"
                | "IFCTYPEPRODUCT"
                | "IFCTYPERESOURCE"
                | "IFCTYPEPROCESS"
                | "IFCELEMENTTYPE"
                | "IFCBUILDINGELEMENTTYPE"
                | "IFCBUILTELEMENTTYPE"
                | "IFCDISTRIBUTIONELEMENTTYPE"
        )
    };
    if is_type_base(upper) {
        return true;
    }
    if let Some(mut meta) = lookup_ifc_entity(upper) {
        for _ in 0..16 {
            let Some(parent) = meta.parent else {
                break;
            };
            let p_up = parent.to_ascii_uppercase();
            if is_type_base(&p_up) || (p_up.starts_with("IFC") && p_up.ends_with("TYPE")) {
                return true;
            }
            let Some(next) = lookup_ifc_entity(parent) else {
                break;
            };
            meta = next;
        }
        return false;
    }
    upper.starts_with("IFC") && upper.ends_with("TYPE")
}

// ============================================================================
// #137 POST /api/studio/ifc/validate-file + revcraft_validate_ifc_file
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidateIfcFileRequest {
    pub step_text: String,
    #[serde(default)]
    pub expected_schema: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ValidationStageReport {
    pub stage: u8,
    pub name: String,
    pub status: String, // "pass" | "fail" | "warn" | "skipped" | "disabled"
    pub error_count: usize,
    pub warning_count: usize,
    pub note: String,
}

#[derive(Debug, Serialize)]
pub struct ValidationIssue {
    pub stage: u8,
    pub severity: String, // "error" | "warning"
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_type: Option<String>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct ValidateIfcFileResponse {
    pub conformant: bool,
    pub detected_schema: Option<String>,
    pub entity_count: usize,
    pub stages: Vec<ValidationStageReport>,
    pub errors: Vec<ValidationIssue>,
    pub warnings: Vec<ValidationIssue>,
    pub recommended_skills: Vec<String>,
}

// Precondition: src.is_ascii() (enforced explicitly so standalone callers cannot produce mojibake).
fn strip_step_comments_checked(src: &str) -> Result<String, String> {
    if !src.is_ascii() {
        return Err("STEP file contains raw non-ASCII bytes".to_string());
    }
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            out.push(b as char);
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
        } else if b == b'\'' {
            in_str = true;
            out.push('\'');
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            if !closed {
                return Err("unclosed /* ... */ block comment in STEP file".to_string());
            }
            out.push(' ');
        } else {
            out.push(b as char);
            i += 1;
        }
    }
    if in_str {
        return Err("unclosed single-quoted STEP string literal".to_string());
    }
    Ok(out)
}

// Precondition: args_str.is_ascii() (enforced explicitly).
fn split_top_level_args(args_str: &str) -> Result<Vec<String>, String> {
    if !args_str.is_ascii() {
        return Err("STEP argument list contains raw non-ASCII bytes".to_string());
    }
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let bytes = args_str.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            cur.push(b as char);
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    cur.push('\'');
                    i += 2;
                    continue;
                }
                in_str = false;
            }
        } else {
            match b {
                b'\'' => {
                    in_str = true;
                    cur.push('\'');
                }
                b'(' => {
                    depth += 1;
                    if depth > MAX_NESTING_DEPTH {
                        return Err(format!("parenthesis nesting depth exceeds limit ({MAX_NESTING_DEPTH})"));
                    }
                    cur.push('(');
                }
                b')' => {
                    depth -= 1;
                    if depth < 0 {
                        return Err("unbalanced closing parenthesis in argument list".to_string());
                    }
                    cur.push(')');
                }
                b',' if depth == 0 => {
                    parts.push(cur.trim().to_string());
                    cur.clear();
                }
                _ => cur.push(b as char),
            }
        }
        i += 1;
    }
    if in_str || depth != 0 {
        return Err("unbalanced parentheses or unclosed string in argument list".to_string());
    }
    let tail = cur.trim();
    if !tail.is_empty() || !parts.is_empty() {
        parts.push(tail.to_string());
    }
    Ok(parts)
}

fn extract_step_refs(text: &str, total_refs: &mut usize) -> Result<Vec<u32>, String> {
    let mut refs = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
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
        if b == b'\'' {
            in_str = true;
            i += 1;
            continue;
        }
        if b == b'#' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == start {
                return Err("malformed '#' reference without numeric ID".to_string());
            }
            if i < bytes.len() && !matches!(bytes[i], b',' | b')' | b';' | b' ' | b'\t' | b'\r' | b'\n') {
                return Err("malformed '#' reference with invalid trailing delimiter".to_string());
            }
            let num: u32 = text[start..i].parse().map_err(|_| "STEP reference ID exceeds u32 range".to_string())?;
            if num == 0 {
                return Err("STEP reference ID must be >= 1".to_string());
            }
            *total_refs += 1;
            if *total_refs > MAX_TOTAL_REFS {
                return Err(format!("total STEP references exceed limit ({MAX_TOTAL_REFS})"));
            }
            refs.push(num);
            continue;
        }
        i += 1;
    }
    Ok(refs)
}

fn unquote_step_str(tok: &str) -> Option<String> {
    let t = tok.trim();
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') { Some(t[1..t.len() - 1].replace("''", "'")) } else { None }
}

fn find_keyword_outside_strings(text: &str, keyword_upper: &str, start_from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let kw = keyword_upper.as_bytes();
    if kw.is_empty() || start_from >= bytes.len() {
        return None;
    }
    let mut i = start_from;
    let mut in_str = false;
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
        if b == b'\'' {
            in_str = true;
            i += 1;
            continue;
        }
        if i + kw.len() <= bytes.len() {
            let boundary_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'-');
            if boundary_ok && bytes[i..i + kw.len()].eq_ignore_ascii_case(kw) {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn detect_header_schema(header_body: &str) -> Option<String> {
    let pos = find_keyword_outside_strings(header_body, "FILE_SCHEMA", 0)?;
    let rest = &header_body[pos..];
    let semi = find_keyword_outside_strings(rest, ";", 0)?;
    let stmt = &rest[..semi];
    let q1 = stmt.find('\'')?;
    let after = &stmt[q1 + 1..];
    let q2 = after.find('\'')?;
    Some(after[..q2].trim().to_ascii_uppercase())
}

fn is_spatial_structure_type(upper: &str) -> bool {
    matches!(
        upper,
        "IFCSITE"
            | "IFCBUILDING"
            | "IFCBUILDINGSTOREY"
            | "IFCSPACE"
            | "IFCFACILITY"
            | "IFCFACILITYPART"
            | "IFCFACILITYPARTCOMMON"
            | "IFCROAD"
            | "IFCBRIDGE"
            | "IFCRAILWAY"
            | "IFCMARINEFACILITY"
    )
}

fn is_standard_pset_name(name: &str) -> bool {
    matches!(
        name,
        "Pset_WallCommon"
            | "Pset_SlabCommon"
            | "Pset_BeamCommon"
            | "Pset_ColumnCommon"
            | "Pset_DoorCommon"
            | "Pset_WindowCommon"
            | "Pset_RoofCommon"
            | "Pset_StairCommon"
            | "Pset_RailingCommon"
            | "Pset_CurtainWallCommon"
            | "Pset_CoveringCommon"
            | "Pset_MemberCommon"
            | "Pset_PlateCommon"
            | "Pset_FootingCommon"
            | "Pset_BuildingCommon"
            | "Pset_BuildingStoreyCommon"
            | "Pset_SpaceCommon"
            | "Pset_SiteCommon"
            | "Pset_PipeSegmentTypeCommon"
            | "Pset_DuctSegmentTypeCommon"
            | "Pset_RevCraftDesignOption"
            | "Pset_RevCraftRevision"
            | "Pset_RevCraftArea"
            | "Pset_RevCraftAssembly"
            | "Pset_RevCraftModelGroup"
    )
}

fn is_standard_qto_name(name: &str) -> bool {
    matches!(
        name,
        "Qto_WallBaseQuantities"
            | "Qto_SlabBaseQuantities"
            | "Qto_BeamBaseQuantities"
            | "Qto_ColumnBaseQuantities"
            | "Qto_DoorBaseQuantities"
            | "Qto_WindowBaseQuantities"
            | "Qto_RoofBaseQuantities"
            | "Qto_SpaceBaseQuantities"
            | "Qto_BuildingBaseQuantities"
            | "Qto_BuildingStoreyBaseQuantities"
            | "Qto_SiteBaseQuantities"
            | "Qto_PipeSegmentBaseQuantities"
            | "Qto_DuctSegmentBaseQuantities"
    )
}

struct ParsedStepEntity {
    id: u32,
    entity_type: String, // UPPERCASE
    args: Vec<String>,
    refs: Vec<u32>,
}

pub fn validate_ifc_file_inner(req: ValidateIfcFileRequest) -> Result<ValidateIfcFileResponse, (StatusCode, String)> {
    if req.step_text.trim().is_empty() {
        return Err(bad_request("step_text must not be empty"));
    }
    if req.step_text.len() > MAX_STEP_BYTES {
        return Err(bad_request(format!("step_text exceeds max size ({MAX_STEP_BYTES} bytes)")));
    }
    let expected_schema = match req.expected_schema.as_deref() {
        Some(raw) => Some(normalize_schema_all(raw)?),
        None => None,
    };

    let mut errors: Vec<ValidationIssue> = Vec::new();
    let mut warnings: Vec<ValidationIssue> = Vec::new();
    let mut skills: BTreeSet<&'static str> = BTreeSet::new();

    // ---- STAGE 1: STEP Physical File Syntax (STOP ON ERROR) ----
    if !req.step_text.is_ascii() {
        errors.push(ValidationIssue {
            stage: 1,
            severity: "error".to_string(),
            code: "NON_ASCII_BYTES".to_string(),
            step_id: None,
            entity_type: None,
            message: "STEP file contains raw non-ASCII bytes; use ISO 10303-21 \\X2\\...\\X0\\ escapes".to_string(),
        });
    }

    let cleaned = match strip_step_comments_checked(&req.step_text) {
        Ok(c) => Some(c),
        Err(msg) => {
            errors.push(ValidationIssue {
                stage: 1,
                severity: "error".to_string(),
                code: "LEXICAL_ERROR".to_string(),
                step_id: None,
                entity_type: None,
                message: msg,
            });
            None
        }
    };

    let mut parsed_entities: BTreeMap<u32, ParsedStepEntity> = BTreeMap::new();
    let mut total_refs: usize = 0;
    let mut header_body_slice: Option<&str> = None;

    if let Some(ref text) = cleaned {
        let framing = (|| -> Option<(&str, &str, usize)> {
            let iso_pos = find_keyword_outside_strings(text, "ISO-10303-21;", 0)?;
            let hdr_pos = find_keyword_outside_strings(text, "HEADER;", iso_pos + 13)?;
            let hdr_end = find_keyword_outside_strings(text, "ENDSEC;", hdr_pos + 7)?;
            let data_pos = find_keyword_outside_strings(text, "DATA;", hdr_end + 7)?;
            let data_end = find_keyword_outside_strings(text, "ENDSEC;", data_pos + 5)?;
            let end_iso = find_keyword_outside_strings(text, "END-ISO-10303-21;", data_end + 7)?;
            Some((&text[hdr_pos + 7..hdr_end], &text[data_pos + 5..data_end], end_iso))
        })();

        if let Some((hdr_body, data_body, end_iso_pos)) = framing {
            header_body_slice = Some(hdr_body);
            if find_keyword_outside_strings(text, "DATA;", end_iso_pos).is_some()
                || find_keyword_outside_strings(hdr_body, "DATA;", 0).is_some()
            {
                errors.push(ValidationIssue {
                    stage: 1,
                    severity: "error".to_string(),
                    code: "DUPLICATE_DATA_SECTION".to_string(),
                    step_id: None,
                    entity_type: None,
                    message: "STEP file contains duplicate DATA; sections".to_string(),
                });
            }

            // Split DATA; statements by top-level ';' (string-aware)
            let mut stmts = Vec::new();
            let mut cur = String::new();
            let mut in_str = false;
            let bytes = data_body.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i];
                if in_str {
                    cur.push(b as char);
                    if b == b'\'' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                            cur.push('\'');
                            i += 2;
                            continue;
                        }
                        in_str = false;
                    }
                } else if b == b'\'' {
                    in_str = true;
                    cur.push('\'');
                } else if b == b';' {
                    let s = cur.trim();
                    if !s.is_empty() {
                        stmts.push(s.to_string());
                    }
                    cur.clear();
                } else {
                    cur.push(b as char);
                }
                i += 1;
            }
            if !cur.trim().is_empty() {
                errors.push(ValidationIssue {
                    stage: 1,
                    severity: "error".to_string(),
                    code: "UNTERMINATED_STATEMENT".to_string(),
                    step_id: None,
                    entity_type: None,
                    message: "trailing statement in DATA; section missing terminating ';'".to_string(),
                });
            }

            for stmt in stmts {
                if parsed_entities.len() >= MAX_VALIDATE_ENTITIES {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "ENTITY_LIMIT_EXCEEDED".to_string(),
                        step_id: None,
                        entity_type: None,
                        message: format!("entity count exceeds validator limit ({MAX_VALIDATE_ENTITIES})"),
                    });
                    break;
                }
                let Some(rest) = stmt.strip_prefix('#') else {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "INVALID_INSTANCE_HEADER".to_string(),
                        step_id: None,
                        entity_type: None,
                        message: "DATA statement must start with #<id>=ENTITY(...)".to_string(),
                    });
                    continue;
                };
                let Some(eq_idx) = rest.find('=') else {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "INVALID_INSTANCE_HEADER".to_string(),
                        step_id: None,
                        entity_type: None,
                        message: "DATA statement missing '=' after STEP ID".to_string(),
                    });
                    continue;
                };
                let id_str = rest[..eq_idx].trim();
                let Ok(step_id) = id_str.parse::<u32>() else {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "INVALID_STEP_ID".to_string(),
                        step_id: None,
                        entity_type: None,
                        message: format!("invalid STEP entity ID '#{id_str}'"),
                    });
                    continue;
                };
                if step_id == 0 {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "INVALID_STEP_ID".to_string(),
                        step_id: Some(0),
                        entity_type: None,
                        message: "STEP entity ID must be >= 1".to_string(),
                    });
                    continue;
                }
                let rhs = rest[eq_idx + 1..].trim();
                let Some(open_p) = rhs.find('(') else {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "MALFORMED_ENTITY_CALL".to_string(),
                        step_id: Some(step_id),
                        entity_type: None,
                        message: format!("#{step_id} missing '(' in entity instantiation"),
                    });
                    continue;
                };
                if !rhs.ends_with(')') {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "UNBALANCED_PARENS".to_string(),
                        step_id: Some(step_id),
                        entity_type: None,
                        message: format!("#{step_id} missing closing ')'"),
                    });
                    continue;
                }
                let etype = rhs[..open_p].trim().to_ascii_uppercase();
                if etype.is_empty() || !etype.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "INVALID_ENTITY_NAME".to_string(),
                        step_id: Some(step_id),
                        entity_type: None,
                        message: format!("#{step_id} has invalid entity type name '{etype}'"),
                    });
                    continue;
                }
                let inner = &rhs[open_p + 1..rhs.len() - 1];
                let args = match split_top_level_args(inner) {
                    Ok(a) => a,
                    Err(msg) => {
                        errors.push(ValidationIssue {
                            stage: 1,
                            severity: "error".to_string(),
                            code: "UNBALANCED_PARENS".to_string(),
                            step_id: Some(step_id),
                            entity_type: Some(etype),
                            message: msg,
                        });
                        continue;
                    }
                };
                let refs = match extract_step_refs(inner, &mut total_refs) {
                    Ok(r) => r,
                    Err(msg) => {
                        errors.push(ValidationIssue {
                            stage: 1,
                            severity: "error".to_string(),
                            code: "INVALID_REF_TOKEN".to_string(),
                            step_id: Some(step_id),
                            entity_type: Some(etype),
                            message: msg,
                        });
                        continue;
                    }
                };
                if parsed_entities.contains_key(&step_id) {
                    errors.push(ValidationIssue {
                        stage: 1,
                        severity: "error".to_string(),
                        code: "DUPLICATE_STEP_ID".to_string(),
                        step_id: Some(step_id),
                        entity_type: Some(etype),
                        message: format!("duplicate STEP entity ID #{step_id}"),
                    });
                    continue;
                }
                parsed_entities.insert(step_id, ParsedStepEntity { id: step_id, entity_type: etype, args, refs });
            }
        } else {
            errors.push(ValidationIssue {
                stage: 1,
                severity: "error".to_string(),
                code: "MISSING_STEP_FRAMING".to_string(),
                step_id: None,
                entity_type: None,
                message: "STEP file must contain ordered ISO-10303-21;, HEADER;...ENDSEC;, DATA;...ENDSEC;, and END-ISO-10303-21; sections outside strings".to_string(),
            });
        }
    }

    let s1_errs = errors.len();
    if s1_errs > 0 {
        skills.insert("ifc-syntax-step-physical-file");
        skills.insert("ifc-agents-file-validator");
        return Ok(ValidateIfcFileResponse {
            conformant: false,
            detected_schema: None,
            entity_count: parsed_entities.len(),
            stages: vec![
                ValidationStageReport {
                    stage: 1,
                    name: "step_syntax".to_string(),
                    status: "fail".to_string(),
                    error_count: s1_errs,
                    warning_count: 0,
                    note: "Stage 1 STEP syntax failed; halted pipeline without fabricating later-stage results.".to_string(),
                },
                ValidationStageReport {
                    stage: 2,
                    name: "schema_compliance".to_string(),
                    status: "skipped".to_string(),
                    error_count: 0,
                    warning_count: 0,
                    note: "Skipped because Stage 1 (step_syntax) failed.".to_string(),
                },
                ValidationStageReport {
                    stage: 3,
                    name: "normative_rules".to_string(),
                    status: "skipped".to_string(),
                    error_count: 0,
                    warning_count: 0,
                    note: "Skipped because Stage 1 (step_syntax) failed.".to_string(),
                },
                ValidationStageReport {
                    stage: 4,
                    name: "industry_practice".to_string(),
                    status: "skipped".to_string(),
                    error_count: 0,
                    warning_count: 0,
                    note: "Skipped because Stage 1 (step_syntax) failed.".to_string(),
                },
                ValidationStageReport {
                    stage: 5,
                    name: "bsdd".to_string(),
                    status: "disabled".to_string(),
                    error_count: 0,
                    warning_count: 0,
                    note: "bSDD dictionary validation is disabled in offline clean-room mode (never reported as pass).".to_string(),
                },
            ],
            errors,
            warnings,
            recommended_skills: skills.into_iter().map(str::to_string).collect(),
        });
    }

    // ---- STAGE 2: Schema Version & Compliance ----
    let s2_err_start = errors.len();
    let detected_schema = header_body_slice.and_then(detect_header_schema);
    let active_schema = match detected_schema.as_deref() {
        Some("IFC2X3") => Some("IFC2X3"),
        Some("IFC4") => Some("IFC4"),
        Some("IFC4X3") => Some("IFC4X3"),
        Some("IFC4X3_ADD2") => Some("IFC4X3_ADD2"),
        other => {
            errors.push(ValidationIssue {
                stage: 2,
                severity: "error".to_string(),
                code: "MISSING_OR_UNKNOWN_SCHEMA".to_string(),
                step_id: None,
                entity_type: None,
                message: format!("FILE_SCHEMA must be IFC2X3, IFC4, IFC4X3, or IFC4X3_ADD2 (found: {other:?})"),
            });
            skills.insert("ifc-impl-authoring-file");
            None
        }
    };
    if let (Some(exp), Some(det)) = (expected_schema, active_schema)
        && exp != det
    {
        errors.push(ValidationIssue {
            stage: 2,
            severity: "error".to_string(),
            code: "SCHEMA_MISMATCH".to_string(),
            step_id: None,
            entity_type: None,
            message: format!("expected schema {exp}, but FILE_SCHEMA declares {det}"),
        });
    }

    let mut seen_guids: BTreeMap<String, u32> = BTreeMap::new();
    for ent in parsed_entities.values() {
        if let Some(meta) = lookup_ifc_entity(&ent.entity_type) {
            if meta.is_abstract {
                errors.push(ValidationIssue {
                    stage: 2,
                    severity: "error".to_string(),
                    code: "ABSTRACT_ENTITY".to_string(),
                    step_id: Some(ent.id),
                    entity_type: Some(ent.entity_type.clone()),
                    message: format!("{} is abstract and cannot be instantiated", meta.canonical),
                });
                skills.insert("ifc-core-data-model");
            }
            if let Some(sc) = active_schema
                && !is_available_in_schema(meta, sc)
            {
                let (code, msg) = if meta.deprecated_in.is_some() && schema_rank(sc) >= schema_rank(meta.introduced_in) {
                    ("DEPRECATED_ENTITY", format!("{} was removed/deprecated in {sc}", meta.canonical))
                } else {
                    ("SCHEMA_UNAVAILABLE_ENTITY", format!("{} requires {}+ and is unavailable in {sc}", meta.canonical, meta.introduced_in))
                };
                errors.push(ValidationIssue {
                    stage: 2,
                    severity: "error".to_string(),
                    code: code.to_string(),
                    step_id: Some(ent.id),
                    entity_type: Some(ent.entity_type.clone()),
                    message: msg,
                });
                skills.insert("ifc-core-data-model");
            }
            if meta.has_global_id {
                let first_arg = ent.args.first().map(String::as_str).unwrap_or("");
                match unquote_step_str(first_arg) {
                    Some(g) if is_valid_ifc_guid(&g) => {
                        if let Some(prev_id) = seen_guids.insert(g.clone(), ent.id) {
                            errors.push(ValidationIssue {
                                stage: 2,
                                severity: "error".to_string(),
                                code: "DUPLICATE_GLOBAL_ID".to_string(),
                                step_id: Some(ent.id),
                                entity_type: Some(ent.entity_type.clone()),
                                message: format!("duplicate GlobalId '{g}' already used by #{prev_id}"),
                            });
                            skills.insert("ifc-core-validation");
                        }
                    }
                    _ => {
                        errors.push(ValidationIssue {
                            stage: 2,
                            severity: "error".to_string(),
                            code: "INVALID_GLOBAL_ID".to_string(),
                            step_id: Some(ent.id),
                            entity_type: Some(ent.entity_type.clone()),
                            message: format!("{} (#{}) must have a valid 22-char IFC Base64 GlobalId", meta.canonical, ent.id),
                        });
                        skills.insert("ifc-core-validation");
                    }
                }
            }
        }
    }
    let s2_errs = errors.len() - s2_err_start;

    // ---- STAGE 3: Normative Rules ----
    let s3_err_start = errors.len();
    let project_count = parsed_entities.values().filter(|e| e.entity_type == "IFCPROJECT").count();
    if project_count == 0 {
        errors.push(ValidationIssue {
            stage: 3,
            severity: "error".to_string(),
            code: "MISSING_IFCPROJECT".to_string(),
            step_id: None,
            entity_type: Some("IFCPROJECT".to_string()),
            message: "IFC file must contain exactly one IfcProject instance (found 0)".to_string(),
        });
        skills.insert("ifc-core-spatial-structure");
    } else if project_count > 1 {
        errors.push(ValidationIssue {
            stage: 3,
            severity: "error".to_string(),
            code: "MULTIPLE_IFCPROJECT".to_string(),
            step_id: None,
            entity_type: Some("IFCPROJECT".to_string()),
            message: format!("IFC file must contain exactly one IfcProject instance (found {project_count})"),
        });
        skills.insert("ifc-core-spatial-structure");
    }

    let has_units = parsed_entities.values().any(|e| e.entity_type == "IFCUNITASSIGNMENT");
    if !has_units {
        errors.push(ValidationIssue {
            stage: 3,
            severity: "error".to_string(),
            code: "MISSING_UNIT_ASSIGNMENT".to_string(),
            step_id: None,
            entity_type: Some("IFCUNITASSIGNMENT".to_string()),
            message: "IFC file is missing IfcUnitAssignment".to_string(),
        });
        skills.insert("ifc-impl-authoring-file");
    }

    for ent in parsed_entities.values() {
        for &target_id in &ent.refs {
            if !parsed_entities.contains_key(&target_id) {
                errors.push(ValidationIssue {
                    stage: 3,
                    severity: "error".to_string(),
                    code: "DANGLING_REF".to_string(),
                    step_id: Some(ent.id),
                    entity_type: Some(ent.entity_type.clone()),
                    message: format!("#{} references undefined entity #{target_id}", ent.id),
                });
                skills.insert("ifc-core-validation");
            }
        }

        // WR31: IfcRelContainedInSpatialStructure cannot contain spatial structure elements
        if ent.entity_type == "IFCRELCONTAINEDINSPATIALSTRUCTURE"
            && let Some(related_arg) = ent.args.get(4)
        {
            let mut tmp = 0usize;
            if let Ok(rel_ids) = extract_step_refs(related_arg, &mut tmp) {
                for rid in rel_ids {
                    if let Some(target) = parsed_entities.get(&rid)
                        && is_spatial_structure_type(&target.entity_type)
                    {
                        errors.push(ValidationIssue {
                            stage: 3,
                            severity: "error".to_string(),
                            code: "WR31_SPATIAL_CONTAINMENT".to_string(),
                            step_id: Some(ent.id),
                            entity_type: Some(ent.entity_type.clone()),
                            message: format!(
                                "WR31 violation: spatial element #{} ({}) must use IFCRELAGGREGATES, not IFCRELCONTAINEDINSPATIALSTRUCTURE",
                                target.id, target.entity_type
                            ),
                        });
                        skills.insert("ifc-core-spatial-structure");
                    }
                }
            }
        }

        // NoRelatedTypeObject: IfcRelDefinesByProperties must not target Ifc*Type
        if ent.entity_type == "IFCRELDEFINESBYPROPERTIES"
            && let Some(related_arg) = ent.args.get(4)
        {
            let mut tmp = 0usize;
            if let Ok(rel_ids) = extract_step_refs(related_arg, &mut tmp) {
                for rid in rel_ids {
                    if let Some(target) = parsed_entities.get(&rid)
                        && is_ifc_type_object(&target.entity_type)
                    {
                        errors.push(ValidationIssue {
                            stage: 3,
                            severity: "error".to_string(),
                            code: "NO_RELATED_TYPE_OBJECT".to_string(),
                            step_id: Some(ent.id),
                            entity_type: Some(ent.entity_type.clone()),
                            message: format!(
                                "NoRelatedTypeObject violation: #{} ({}) is an IfcTypeObject; attach property sets via HasPropertySets on the type, not IFCRELDEFINESBYPROPERTIES",
                                target.id, target.entity_type
                            ),
                        });
                        skills.insert("ifc-syntax-property-sets");
                    }
                }
            }
        }

        // NoSelfReference on IfcRelAggregates / IfcRelNests
        if matches!(ent.entity_type.as_str(), "IFCRELAGGREGATES" | "IFCRELNESTS")
            && let (Some(relating_arg), Some(related_arg)) = (ent.args.get(4), ent.args.get(5))
        {
            let mut t1 = 0usize;
            let mut t2 = 0usize;
            if let (Ok(r_ing), Ok(r_ed)) = (extract_step_refs(relating_arg, &mut t1), extract_step_refs(related_arg, &mut t2))
                && let Some(&parent_id) = r_ing.first()
                && r_ed.contains(&parent_id)
            {
                errors.push(ValidationIssue {
                    stage: 3,
                    severity: "error".to_string(),
                    code: "REL_SELF_REFERENCE".to_string(),
                    step_id: Some(ent.id),
                    entity_type: Some(ent.entity_type.clone()),
                    message: format!("{} (#{}) cannot self-reference #{parent_id}", ent.entity_type, ent.id),
                });
                skills.insert("ifc-core-relationships");
            }
        }
    }
    let s3_errs = errors.len() - s3_err_start;

    // ---- STAGE 4: Industry Practice (WARNINGS ONLY — never invalidates conformant) ----
    let s4_warn_start = warnings.len();
    let has_mat_rel = parsed_entities.values().any(|e| e.entity_type == "IFCRELASSOCIATESMATERIAL");
    if !has_mat_rel {
        warnings.push(ValidationIssue {
            stage: 4,
            severity: "warning".to_string(),
            code: "NO_MATERIAL_ASSOCIATION".to_string(),
            step_id: None,
            entity_type: Some("IFCRELASSOCIATESMATERIAL".to_string()),
            message: "no IfcRelAssociatesMaterial found; consider assigning materials to building elements".to_string(),
        });
    }
    let has_pset = parsed_entities.values().any(|e| e.entity_type == "IFCPROPERTYSET");
    if !has_pset {
        warnings.push(ValidationIssue {
            stage: 4,
            severity: "warning".to_string(),
            code: "NO_PROPERTY_SETS".to_string(),
            step_id: None,
            entity_type: Some("IFCPROPERTYSET".to_string()),
            message: "no IfcPropertySet found; consider attaching standard Pset_*Common property sets".to_string(),
        });
    }
    for ent in parsed_entities.values() {
        if ent.entity_type == "IFCPROPERTYSET"
            && let Some(name_arg) = ent.args.get(2)
            && let Some(name) = unquote_step_str(name_arg)
            && name.starts_with("Pset_")
            && !is_standard_pset_name(&name)
        {
            warnings.push(ValidationIssue {
                stage: 4,
                severity: "warning".to_string(),
                code: "NON_STANDARD_PSET_PREFIX".to_string(),
                step_id: Some(ent.id),
                entity_type: Some("IFCPROPERTYSET".to_string()),
                message: format!("'{name}' uses reserved 'Pset_' prefix but is not a standard buildingSMART property set"),
            });
        }
        if ent.entity_type == "IFCELEMENTQUANTITY"
            && let Some(name_arg) = ent.args.get(2)
            && let Some(name) = unquote_step_str(name_arg)
            && name.starts_with("Qto_")
            && !is_standard_qto_name(&name)
        {
            warnings.push(ValidationIssue {
                stage: 4,
                severity: "warning".to_string(),
                code: "NON_STANDARD_QTO_PREFIX".to_string(),
                step_id: Some(ent.id),
                entity_type: Some("IFCELEMENTQUANTITY".to_string()),
                message: format!("'{name}' uses reserved 'Qto_' prefix but is not a standard buildingSMART quantity set"),
            });
        }
    }
    let s4_warns = warnings.len() - s4_warn_start;

    let conformant = errors.is_empty();
    Ok(ValidateIfcFileResponse {
        conformant,
        detected_schema: active_schema.map(str::to_string).or(detected_schema),
        entity_count: parsed_entities.len(),
        stages: vec![
            ValidationStageReport {
                stage: 1,
                name: "step_syntax".to_string(),
                status: "pass".to_string(),
                error_count: 0,
                warning_count: 0,
                note: "ISO 10303-21 STEP lexical and structural syntax passed.".to_string(),
            },
            ValidationStageReport {
                stage: 2,
                name: "schema_compliance".to_string(),
                status: if s2_errs == 0 { "pass" } else { "fail" }.to_string(),
                error_count: s2_errs,
                warning_count: 0,
                note: if s2_errs == 0 {
                    "Schema declaration, entity availability, concreteness, and GlobalIds passed.".to_string()
                } else {
                    format!("{s2_errs} schema compliance error(s) detected.")
                },
            },
            ValidationStageReport {
                stage: 3,
                name: "normative_rules".to_string(),
                status: if s3_errs == 0 { "pass" } else { "fail" }.to_string(),
                error_count: s3_errs,
                warning_count: 0,
                note: if s3_errs == 0 {
                    "Normative project, unit, referential integrity, WR31, and type-object rules passed.".to_string()
                } else {
                    format!("{s3_errs} normative rule error(s) detected.")
                },
            },
            ValidationStageReport {
                stage: 4,
                name: "industry_practice".to_string(),
                status: if s4_warns == 0 { "pass" } else { "warn" }.to_string(),
                error_count: 0,
                warning_count: s4_warns,
                note: "Advisory industry-practice checks (warnings never invalidate conformance).".to_string(),
            },
            ValidationStageReport {
                stage: 5,
                name: "bsdd".to_string(),
                status: "disabled".to_string(),
                error_count: 0,
                warning_count: 0,
                note: "bSDD dictionary validation is disabled in offline clean-room mode (never reported as pass).".to_string(),
            },
        ],
        errors,
        warnings,
        recommended_skills: skills.into_iter().map(str::to_string).collect(),
    })
}

pub async fn handle_studio_ifc_validate_file(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<ValidateIfcFileRequest>,
) -> ApiResult<ValidateIfcFileResponse> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = tokio::task::spawn_blocking(move || validate_ifc_file_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "IFC file validation task panicked".to_string()))??;
    Ok(Json(resp))
}

// ============================================================================
// #138 POST /api/studio/ifc/schema-inspector + revcraft_inspect_ifc_schema
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectIfcSchemaRequest {
    pub entity_name: String,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub target_entity: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LadderReferenceCheck {
    pub source_entity: String,
    pub target_entity: String,
    pub source_layer: String,
    pub target_layer: String,
    pub source_rank: u8,
    pub target_rank: u8,
    pub direction: String, // "downward" | "sideways" | "upward"
    pub allowed: bool,
    pub rule: String,
}

#[derive(Debug, Serialize)]
pub struct InspectIfcSchemaResponse {
    pub canonical_name: String,
    pub schema: String,
    pub available_in_schema: bool,
    pub introduced_in: String,
    pub deprecated_in: Option<String>,
    pub layer: String,
    pub layer_rank: u8,
    pub chapter: u8,
    pub ifc_schema_module: String,
    pub is_abstract: bool,
    pub has_global_id: bool,
    pub parent_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_check: Option<LadderReferenceCheck>,
}

pub fn inspect_ifc_schema_inner(req: InspectIfcSchemaRequest) -> Result<InspectIfcSchemaResponse, (StatusCode, String)> {
    let entity_tok = validate_label("entity_name", &req.entity_name, MAX_LABEL_LEN)?;
    let schema = match req.schema.as_deref() {
        Some(raw) => normalize_schema_all(raw)?,
        None => "IFC4",
    };
    let meta = lookup_ifc_entity(&entity_tok)
        .ok_or_else(|| bad_request(format!("unknown IFC entity '{entity_tok}' in 4-layer schema catalog")))?;

    let reference_check = match req.target_entity.as_deref() {
        Some(raw_target) => {
            let target_tok = validate_label("target_entity", raw_target, MAX_LABEL_LEN)?;
            let tmeta = lookup_ifc_entity(&target_tok)
                .ok_or_else(|| bad_request(format!("unknown target_entity '{target_tok}' in 4-layer schema catalog")))?;
            let (direction, allowed, rule) = if meta.layer_rank > tmeta.layer_rank {
                (
                    "downward",
                    true,
                    format!(
                        "Allowed by IFC Ladder Principle: {} (Layer {}) may reference {} (Layer {}).",
                        meta.layer, meta.layer_rank, tmeta.layer, tmeta.layer_rank
                    ),
                )
            } else if meta.layer_rank == tmeta.layer_rank {
                (
                    "sideways",
                    true,
                    format!("Allowed by IFC Ladder Principle: same-layer reference within {} (Layer {}).", meta.layer, meta.layer_rank),
                )
            } else {
                (
                    "upward",
                    false,
                    format!(
                        "Forbidden by IFC Ladder Principle: {} (Layer {}) MUST NOT reference upward to {} (Layer {}).",
                        meta.layer, meta.layer_rank, tmeta.layer, tmeta.layer_rank
                    ),
                )
            };
            Some(LadderReferenceCheck {
                source_entity: meta.canonical.to_string(),
                target_entity: tmeta.canonical.to_string(),
                source_layer: meta.layer.to_string(),
                target_layer: tmeta.layer.to_string(),
                source_rank: meta.layer_rank,
                target_rank: tmeta.layer_rank,
                direction: direction.to_string(),
                allowed,
                rule,
            })
        }
        None => None,
    };

    Ok(InspectIfcSchemaResponse {
        canonical_name: meta.canonical.to_string(),
        schema: schema.to_string(),
        available_in_schema: is_available_in_schema(meta, schema),
        introduced_in: meta.introduced_in.to_string(),
        deprecated_in: meta.deprecated_in.map(str::to_string),
        layer: meta.layer.to_string(),
        layer_rank: meta.layer_rank,
        chapter: meta.chapter,
        ifc_schema_module: meta.module.to_string(),
        is_abstract: meta.is_abstract,
        has_global_id: meta.has_global_id,
        parent_class: meta.parent.map(str::to_string),
        reference_check,
    })
}

pub async fn handle_studio_ifc_schema_inspector(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<InspectIfcSchemaRequest>,
) -> ApiResult<InspectIfcSchemaResponse> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = tokio::task::spawn_blocking(move || inspect_ifc_schema_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "IFC schema inspector task panicked".to_string()))??;
    Ok(Json(resp))
}

// ============================================================================
// #139 POST /api/studio/workshare/crdt-merge + revcraft_simulate_crdt_merge
// ============================================================================

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CrdtEntry {
    pub element_id: String,
    pub discipline: String,
    pub field: String,
    #[serde(default)]
    pub value: Option<String>,
    pub physical_ms: u64,
    pub logical: u32,
    pub peer_id: String,
    pub seq: u64,
    #[serde(default)]
    pub is_geometry: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulateCrdtMergeRequest {
    pub active_peers: Vec<String>,
    #[serde(default)]
    pub ack_vector: BTreeMap<String, BTreeMap<String, u64>>,
    #[serde(default)]
    pub replica_a: Vec<CrdtEntry>,
    #[serde(default)]
    pub replica_b: Vec<CrdtEntry>,
}

#[derive(Debug, Serialize)]
pub struct GeometricConflict {
    pub element_id: String,
    pub field: String,
    pub discipline_a: String,
    pub discipline_b: String,
    pub peer_a: String,
    pub peer_b: String,
    pub value_a: String,
    pub value_b: String,
    pub action: String,
}

#[derive(Debug, Serialize)]
pub struct TombstoneGcDecision {
    pub element_id: String,
    pub field: String,
    pub origin_peer: String,
    pub seq: u64,
    pub gc_eligible: bool,
    pub blocking_peers: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct SimulateCrdtMergeResponse {
    pub merged_state: Vec<CrdtEntry>,
    pub commutative_verified: bool,
    pub idempotent_verified: bool,
    pub geometric_conflicts: Vec<GeometricConflict>,
    pub tombstone_gc: Vec<TombstoneGcDecision>,
}

fn validate_crdt_entry(e: &CrdtEntry, side: &str) -> Result<CrdtEntry, (StatusCode, String)> {
    let element_id = validate_label(&format!("{side}.element_id"), &e.element_id, MAX_LABEL_LEN)?;
    let discipline = validate_label(&format!("{side}.discipline"), &e.discipline, MAX_LABEL_LEN)?;
    let field = validate_label(&format!("{side}.field"), &e.field, MAX_LABEL_LEN)?;
    let peer_id = validate_label(&format!("{side}.peer_id"), &e.peer_id, MAX_LABEL_LEN)?;
    if e.seq == 0 {
        return Err(bad_request(format!("{side}.seq must be >= 1")));
    }
    let value = match e.value.as_deref() {
        Some(v) => {
            if v.chars().count() > MAX_VALUE_LEN {
                return Err(bad_request(format!("{side}.value exceeds max length ({MAX_VALUE_LEN} chars)")));
            }
            if v.chars().any(|c| c.is_control()) {
                return Err(bad_request(format!("{side}.value contains disallowed control characters")));
            }
            Some(v.to_string())
        }
        None => None,
    };
    Ok(CrdtEntry {
        element_id,
        discipline,
        field,
        value,
        physical_ms: e.physical_ms,
        logical: e.logical,
        peer_id,
        seq: e.seq,
        is_geometry: e.is_geometry,
    })
}

fn hlc_key(e: &CrdtEntry) -> (u64, u32, &str, u64, Option<&str>, bool, &str) {
    (e.physical_ms, e.logical, e.peer_id.as_str(), e.seq, e.value.as_deref(), e.is_geometry, e.discipline.as_str())
}

fn join_replicas(a: &[CrdtEntry], b: &[CrdtEntry]) -> BTreeMap<(String, String), CrdtEntry> {
    let mut map: BTreeMap<(String, String), CrdtEntry> = BTreeMap::new();
    for entry in a.iter().chain(b.iter()) {
        let key = (entry.element_id.clone(), entry.field.clone());
        match map.get(&key) {
            Some(existing) if hlc_key(existing) >= hlc_key(entry) => {}
            _ => {
                map.insert(key, entry.clone());
            }
        }
    }
    map
}

pub fn simulate_crdt_merge_inner(req: SimulateCrdtMergeRequest) -> Result<SimulateCrdtMergeResponse, (StatusCode, String)> {
    if req.active_peers.is_empty() || req.active_peers.len() > MAX_ACTIVE_PEERS {
        return Err(bad_request(format!("active_peers must contain 1..={MAX_ACTIVE_PEERS} peers")));
    }
    let mut active_peers = Vec::with_capacity(req.active_peers.len());
    let mut seen_peers = BTreeSet::new();
    for p in &req.active_peers {
        let clean = validate_label("active_peers[]", p, MAX_LABEL_LEN)?;
        if !seen_peers.insert(clean.clone()) {
            return Err(bad_request(format!("duplicate peer '{clean}' in active_peers")));
        }
        active_peers.push(clean);
    }
    if req.ack_vector.len() > MAX_ACTIVE_PEERS {
        return Err(bad_request(format!("ack_vector must contain <= {MAX_ACTIVE_PEERS} peer rows")));
    }
    for (peer_key, inner) in &req.ack_vector {
        let _ = validate_label("ack_vector key", peer_key, MAX_LABEL_LEN)?;
        if inner.len() > MAX_ACTIVE_PEERS {
            return Err(bad_request(format!("ack_vector['{peer_key}'] must contain <= {MAX_ACTIVE_PEERS} entries")));
        }
        for origin_key in inner.keys() {
            let _ = validate_label("ack_vector origin key", origin_key, MAX_LABEL_LEN)?;
        }
    }
    if req.replica_a.len() > MAX_CRDT_ENTRIES || req.replica_b.len() > MAX_CRDT_ENTRIES {
        return Err(bad_request(format!("replica_a and replica_b must each contain <= {MAX_CRDT_ENTRIES} entries")));
    }

    let mut clean_a = Vec::with_capacity(req.replica_a.len());
    for e in &req.replica_a {
        clean_a.push(validate_crdt_entry(e, "replica_a")?);
    }
    let mut clean_b = Vec::with_capacity(req.replica_b.len());
    for e in &req.replica_b {
        clean_b.push(validate_crdt_entry(e, "replica_b")?);
    }

    let map_a = join_replicas(&clean_a, &[]);
    let map_b = join_replicas(&clean_b, &[]);
    let ab = join_replicas(&clean_a, &clean_b);
    let ba = join_replicas(&clean_b, &clean_a);
    let ab_vec: Vec<CrdtEntry> = ab.values().cloned().collect();
    let abb = join_replicas(&ab_vec, &clean_b);

    let commutative_verified = ab == ba;
    let idempotent_verified = ab == abb;

    // Detect concurrent geometric conflicts (including move-vs-move and delete-vs-move)
    let mut geometric_conflicts = Vec::new();
    for (key, ea) in &map_a {
        if let Some(eb) = map_b.get(key)
            && (ea.is_geometry || eb.is_geometry)
            && ea.value != eb.value
            && (ea.discipline != eb.discipline || ea.peer_id != eb.peer_id)
        {
            geometric_conflicts.push(GeometricConflict {
                element_id: key.0.clone(),
                field: key.1.clone(),
                discipline_a: ea.discipline.clone(),
                discipline_b: eb.discipline.clone(),
                peer_a: ea.peer_id.clone(),
                peer_b: eb.peer_id.clone(),
                value_a: ea.value.clone().unwrap_or_else(|| "<tombstone>".to_string()),
                value_b: eb.value.clone().unwrap_or_else(|| "<tombstone>".to_string()),
                action: if ea.discipline != eb.discipline {
                    "escalate_obb_sat_clash_review".to_string()
                } else {
                    "escalate_same_discipline_geometry_conflict".to_string()
                },
            });
        }
    }

    // Causal Stability Barrier tombstone GC evaluation (explicit ack_vector presence required)
    let mut tombstone_gc = Vec::new();
    for entry in &ab_vec {
        if entry.value.is_none() {
            let mut blocking_peers = Vec::new();
            for peer in &active_peers {
                let acked_ok =
                    req.ack_vector.get(peer).and_then(|m| m.get(&entry.peer_id)).copied().is_some_and(|acked| acked >= entry.seq);
                if !acked_ok {
                    blocking_peers.push(peer.clone());
                }
            }
            let gc_eligible = !active_peers.is_empty() && blocking_peers.is_empty();
            let reason = if gc_eligible {
                format!(
                    "Causally stable: all {} active peers acknowledged ({}, seq >= {}). Safe to GC.",
                    active_peers.len(),
                    entry.peer_id,
                    entry.seq
                )
            } else {
                format!(
                    "Retained for safety: peer(s) [{}] have not yet acknowledged ({}, seq {}).",
                    blocking_peers.join(", "),
                    entry.peer_id,
                    entry.seq
                )
            };
            tombstone_gc.push(TombstoneGcDecision {
                element_id: entry.element_id.clone(),
                field: entry.field.clone(),
                origin_peer: entry.peer_id.clone(),
                seq: entry.seq,
                gc_eligible,
                blocking_peers,
                reason,
            });
        }
    }

    Ok(SimulateCrdtMergeResponse { merged_state: ab_vec, commutative_verified, idempotent_verified, geometric_conflicts, tombstone_gc })
}

pub async fn handle_studio_workshare_crdt_merge(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<SimulateCrdtMergeRequest>,
) -> ApiResult<SimulateCrdtMergeResponse> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = tokio::task::spawn_blocking(move || simulate_crdt_merge_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "CRDT merge simulation task panicked".to_string()))??;
    Ok(Json(resp))
}

// ============================================================================
// #140 POST /api/studio/plugins/fuel-budget + revcraft_estimate_wasm_fuel_budget
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostQueryEstimate {
    pub kind: String, // "inspect" | "elements" | "assets_full" | "assets_brief"
    #[serde(default)]
    pub category: Option<String>,
    pub estimated_json_bytes: u64,
    #[serde(default)]
    pub element_count: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EstimateWasmFuelBudgetRequest {
    #[serde(default)]
    pub wasm_binary_bytes: Option<u64>,
    #[serde(default)]
    pub opt_level: Option<String>,
    #[serde(default)]
    pub wasi_imports: Option<u32>,
    pub host_queries: Vec<HostQueryEstimate>,
    #[serde(default)]
    pub solver_steps: Option<u64>,
    #[serde(default)]
    pub room_total: Option<u32>,
    #[serde(default)]
    pub room_limit: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct FuelViolation {
    pub code: String,
    pub severity: String, // "error" | "warning"
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct TruncationDisclosure {
    pub rooms_total: u32,
    pub rooms_sampled: u32,
    pub rooms_truncated: bool,
    pub disclosure_markdown: String,
}

#[derive(Debug, Serialize)]
pub struct EstimateWasmFuelBudgetResponse {
    pub fuel_cap: u64,
    pub estimated_json_fuel: u64,
    pub estimated_solver_fuel: u64,
    pub estimated_total_fuel: u64,
    pub utilization_pct: f64,
    pub within_fuel_budget: bool,
    pub max_wasm_bytes: u64,
    pub within_size_budget: bool,
    pub zero_wasi_verified: bool,
    pub opt_level: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation_disclosure: Option<TruncationDisclosure>,
    pub violations: Vec<FuelViolation>,
    pub recommendations: Vec<String>,
}

pub fn estimate_wasm_fuel_budget_inner(req: EstimateWasmFuelBudgetRequest) -> Result<EstimateWasmFuelBudgetResponse, (StatusCode, String)> {
    if req.host_queries.is_empty() || req.host_queries.len() > MAX_HOST_QUERIES {
        return Err(bad_request(format!("host_queries must contain 1..={MAX_HOST_QUERIES} entries")));
    }
    let opt_level = match req.opt_level.as_deref() {
        Some(raw) => {
            let t = validate_label("opt_level", raw, 8)?;
            match t.to_ascii_lowercase().as_str() {
                "s" => "s",
                "z" => "z",
                "2" => "2",
                "3" => "3",
                _ => return Err(bad_request("opt_level must be one of: s, z, 2, 3")),
            }
        }
        None => "s",
    };

    let solver_steps = req.solver_steps.unwrap_or(0);
    if solver_steps > 500_000_000 {
        return Err(bad_request("solver_steps exceeds maximum bound (500,000,000)"));
    }
    if let Some(rt) = req.room_total
        && rt > 100_000
    {
        return Err(bad_request("room_total exceeds maximum bound (100,000)"));
    }
    if let Some(rl) = req.room_limit
        && rl > 100_000
    {
        return Err(bad_request("room_limit exceeds maximum bound (100,000)"));
    }

    let mut violations = Vec::new();
    let mut recommendations = Vec::new();
    let mut seen_categories = BTreeSet::new();

    if opt_level == "z" {
        violations.push(FuelViolation {
            code: "OPT_LEVEL_Z_OUT_OF_FUEL_RISK".to_string(),
            severity: "error".to_string(),
            message: "opt-level = \"z\" strips serde_json loop unrolling and triggers wasmi OutOfFuel traps; use opt-level = \"s\""
                .to_string(),
        });
        recommendations.push("Switch Cargo profile to opt-level = \"s\", lto = true, codegen-units = 1, strip = \"symbols\".".to_string());
    }

    let wasi_imports = req.wasi_imports.unwrap_or(0);
    let zero_wasi_verified = wasi_imports == 0;
    if !zero_wasi_verified {
        violations.push(FuelViolation {
            code: "NON_ZERO_WASI_IMPORTS".to_string(),
            severity: "error".to_string(),
            message: format!("plugin has {wasi_imports} WASI import(s); BIMCraft wasm32-unknown-unknown cdylib must have 0 WASI imports"),
        });
    }

    if let Some(bytes) = req.wasm_binary_bytes
        && bytes > MAX_WASM_BINARY_INPUT_BYTES
    {
        return Err(bad_request(format!("wasm_binary_bytes exceeds maximum bound ({MAX_WASM_BINARY_INPUT_BYTES})")));
    }

    let within_size_budget = req.wasm_binary_bytes.is_none_or(|b| b <= MAX_WASM_BYTES);
    if let Some(bytes) = req.wasm_binary_bytes
        && bytes > MAX_WASM_BYTES
    {
        violations.push(FuelViolation {
            code: "WASM_SIZE_EXCEEDED".to_string(),
            severity: "error".to_string(),
            message: format!("WASM binary size ({bytes} bytes) exceeds 1.25 MiB cap ({MAX_WASM_BYTES} bytes)"),
        });
    }

    let bytes_per_inst_num: u64 = if opt_level == "z" { 123 } else { 85 }; // ~1.45x penalty for opt-level="z"
    let mut estimated_json_fuel: u64 = 0;

    for q in &req.host_queries {
        let kind = validate_label("host_queries[].kind", &q.kind, 32)?.to_ascii_lowercase();
        if q.estimated_json_bytes > 100_000_000 {
            return Err(bad_request("estimated_json_bytes exceeds maximum bound (100,000,000)"));
        }
        if let Some(ec) = q.element_count
            && ec > MAX_ELEMENT_COUNT
        {
            return Err(bad_request(format!("element_count exceeds maximum bound ({MAX_ELEMENT_COUNT})")));
        }
        let overhead: u64 = match kind.as_str() {
            "inspect" => {
                violations.push(FuelViolation {
                    code: "HEAVY_INSPECT_QUERY".to_string(),
                    severity: "warning".to_string(),
                    message: "full 'inspect' host query can dominate wasmi 20M fuel; prefer category-scoped 'elements'".to_string(),
                });
                50_000
            }
            "assets_full" => {
                violations.push(FuelViolation {
                    code: "FULL_ASSETS_INSTEAD_OF_BRIEF".to_string(),
                    severity: "warning".to_string(),
                    message: "prefer assets { \"kind\": \"materials\", \"brief\": true } to avoid parsing textures/styles".to_string(),
                });
                recommendations.push("Replace full assets query with assets { brief: true }.".to_string());
                50_000
            }
            "assets_brief" => 25_000,
            "elements" => {
                match q.category.as_deref() {
                    Some(raw_cat) => {
                        let cat_clean = validate_label("host_queries[].category", raw_cat, MAX_LABEL_LEN)?;
                        let cat_key = cat_clean.to_ascii_lowercase();
                        if !seen_categories.insert(cat_key) {
                            violations.push(FuelViolation {
                                code: "DUPLICATE_CATEGORY_FETCH".to_string(),
                                severity: "error".to_string(),
                                message: format!(
                                    "category '{cat_clean}' fetched more than once; fetch once and pass slice into composite solvers"
                                ),
                            });
                        }
                    }
                    None => {
                        violations.push(FuelViolation {
                            code: "UNFILTERED_ELEMENTS_QUERY".to_string(),
                            severity: "warning".to_string(),
                            message: "unfiltered 'elements' query without category increases JSON deserialization fuel".to_string(),
                        });
                    }
                }
                25_000
            }
            _ => {
                return Err(bad_request("host_queries[].kind must be one of: inspect, elements, assets_full, assets_brief"));
            }
        };

        let parse_fuel = q.estimated_json_bytes.saturating_mul(bytes_per_inst_num);
        let elem_fuel = u64::from(q.element_count.unwrap_or(0)).saturating_mul(1_200);
        estimated_json_fuel = estimated_json_fuel.saturating_add(overhead).saturating_add(parse_fuel).saturating_add(elem_fuel);
    }

    let estimated_solver_fuel = solver_steps.saturating_mul(4);
    let estimated_total_fuel = estimated_json_fuel.saturating_add(estimated_solver_fuel);
    let within_fuel_budget = estimated_total_fuel <= WASMI_FUEL_CAP;
    if !within_fuel_budget {
        violations.push(FuelViolation {
            code: "FUEL_BUDGET_EXCEEDED".to_string(),
            severity: "error".to_string(),
            message: format!("estimated total fuel ({estimated_total_fuel}) exceeds wasmi 20M instruction cap ({WASMI_FUEL_CAP})"),
        });
        recommendations.push("Cap secondary categories (e.g. room_limit) and avoid redundant JSON parsing.".to_string());
    }

    let utilization_pct = ((estimated_total_fuel as f64) / (WASMI_FUEL_CAP as f64) * 100.0 * 100.0).round() / 100.0;

    let truncation_disclosure = req.room_total.map(|total| {
        let sampled = req.room_limit.map_or(total, |lim| lim.min(total));
        let truncated = sampled < total;
        let disclosure_markdown = if truncated {
            let omitted = total - sampled;
            format!(
                "Sampled {sampled} of {total} rooms ({omitted} omitted for WASM fuel budget; run targeted room solver directly for full-model coverage)."
            )
        } else {
            format!("Evaluated all {total} rooms with zero truncation.")
        };
        TruncationDisclosure {
            rooms_total: total,
            rooms_sampled: sampled,
            rooms_truncated: truncated,
            disclosure_markdown,
        }
    });

    Ok(EstimateWasmFuelBudgetResponse {
        fuel_cap: WASMI_FUEL_CAP,
        estimated_json_fuel,
        estimated_solver_fuel,
        estimated_total_fuel,
        utilization_pct,
        within_fuel_budget,
        max_wasm_bytes: MAX_WASM_BYTES,
        within_size_budget,
        zero_wasi_verified,
        opt_level: opt_level.to_string(),
        truncation_disclosure,
        violations,
        recommendations,
    })
}

pub async fn handle_studio_plugins_fuel_budget(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<EstimateWasmFuelBudgetRequest>,
) -> ApiResult<EstimateWasmFuelBudgetResponse> {
    let _principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let resp = tokio::task::spawn_blocking(move || estimate_wasm_fuel_budget_inner(req))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "WASM fuel budget task panicked".to_string()))??;
    Ok(Json(resp))
}
