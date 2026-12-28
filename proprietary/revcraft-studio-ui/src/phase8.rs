//! Phase 8: AI-Agent-Native MCP Server (`2025-03-26`, Streamable HTTP + stdio)
//! and Structured BIM Tool/Resource Surface for RevCraft Studio.
//!
//! Exposes 17 typed, schema-validated BIM tools and 4 live JSON resources over
//! JSON-RPC 2.0, sharing the exact same `writer -> history -> catalog` lock
//! order, discipline workset-lease enforcement, RBAC hierarchy, and live
//! WebSocket event broadcast as the interactive 3D Studio REST API.

use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::blob_store::sha256_hex;
use revcraft_cloud_workshare::phase4::{IssueKind, IssuePriority};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    CreateElementRequest, CreateFamilyTypeRequest, CreateStudioBcfPinRequest, DEFAULT_SHEET_ID, DEFAULT_VIEW_ID, MAX_COORD_M, MAX_DIM_M,
    MAX_YAW_DEG, MIN_DIM_M, StudioEngineeringQuery, StudioState, SyncClashesBcfRequest, UpdateElementMetaRequest, UpdateElementRequest,
    UpdateFamilyTypeRequest, build_collaboration_snapshot, compute_clash_report_async, create_studio_bcf_pin_inner,
    create_studio_element_inner, create_studio_family_inner, delete_studio_element_inner, export_clash_csv, export_schedule_csv,
    get_studio_analytics_inner, get_studio_engineering_summary_async, get_studio_scene_inner, get_studio_schedule_qto_inner,
    list_studio_bcf_pins_inner, list_studio_families_inner, prevalidate_studio_element_meta, redo_studio_action_inner,
    require_studio_role_with_member_role, sync_studio_clashes_to_bcf_inner, sync_studio_to_cloud_inner, undo_studio_action_inner,
    unix_now_s, update_studio_element_inner, update_studio_element_meta_inner, update_studio_family_inner,
};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_SERVER_NAME: &str = "revcraft-studio-mcp";
pub const MAX_MCP_EXPORT_TEXT_CHARS: usize = 128_000;
pub const MAX_MCP_SCENE_LIMIT: usize = 500;
pub const DEFAULT_MCP_SCENE_LIMIT: usize = 100;
pub const MAX_MCP_CLASH_LIMIT: usize = 500;

/// MCP tool behavioral annotations per MCP 2025-03-26 specification.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

/// Typed MCP tool metadata returned by `tools/list`.
#[derive(Debug, Clone, Serialize)]
pub struct McpToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    #[serde(skip_serializing)]
    pub min_role: Role,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    pub annotations: McpToolAnnotations,
}

/// Typed MCP resource metadata returned by `resources/list`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceSpec {
    pub uri: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
}

/// Machine-actionable structured error payload returned inside `tools/call`
/// (`isError: true`) so AI agents can self-heal without regex-parsing prose.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolError {
    pub code: &'static str,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub message: String,
    pub suggestion: String,
}

fn ro_annotations() -> McpToolAnnotations {
    McpToolAnnotations { read_only_hint: true, destructive_hint: false, idempotent_hint: true, open_world_hint: false }
}

fn mut_annotations(destructive: bool, idempotent: bool) -> McpToolAnnotations {
    McpToolAnnotations { read_only_hint: false, destructive_hint: destructive, idempotent_hint: idempotent, open_world_hint: false }
}

/// Returns the complete catalog of 17 RevCraft Studio MCP tools with JSON Schema Draft 2020-12.
pub fn list_mcp_tools() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            name: "revcraft_get_scene",
            description: "Inspect live 3D BIM model elements (bounds, yaw_rad, category, mark, level, type) with optional filtering and pagination.",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "category": { "type": "string", "description": "Optional category filter (e.g. Wall, Floor, Roof, Door, Window, Column, Beam, Pipe, Duct)." },
                    "level": { "type": "string", "description": "Optional case-insensitive substring match on element level_name." },
                    "search": { "type": "string", "description": "Optional case-insensitive substring match on mark, type_name, or comments." },
                    "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Zero-based pagination offset." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_MCP_SCENE_LIMIT, "default": DEFAULT_MCP_SCENE_LIMIT, "description": "Max elements returned per page." }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_families",
            description: "List all parametric BIM family types in the live catalog with default dimensions, unit costs, fire ratings, parameters, and live instance counts.",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_get_schedule_qto",
            description: "Compute the live BIM Schedule & 5D Quantity Takeoff (QTO) with category subtotals and grand total USD cost.",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "include_rows": { "type": "boolean", "default": true, "description": "When false, returns only category subtotals and grand totals to save context." }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_detect_clashes",
            description: "Run live 15-axis OrientedBox3D OBB/SAT 3D clash detection across physical BIM elements (ingesting native and catalog yaw rotations).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "tolerance_m": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.0, "description": "Clearance tolerance in meters (0.0 for hard clashes only, up to 1.0 m)." },
                    "discipline_a": { "type": "string", "enum": ["Architecture", "Structure", "MEP"], "description": "Optional discipline filter for side A." },
                    "discipline_b": { "type": "string", "enum": ["Architecture", "Structure", "MEP"], "description": "Optional discipline filter for side B." },
                    "include_hosted_openings": { "type": "boolean", "default": false, "description": "Include Door/Window openings hosted in Walls." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_MCP_CLASH_LIMIT, "default": 100, "description": "Max clashes to include in the returned list." }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_bcf_pins",
            description: "List all 3D BCF coordination issues and camera viewpoints in the active project.",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_get_collaboration",
            description: "Inspect active collaborator presence, 3D cursors, and live discipline workset leases (Architecture, Structure, MEP).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_get_analytics",
            description: "Retrieve 4D CPM schedule duration, 5D QTO cost summary, Scan-to-BIM deviation stats, fabrication spool mass/welds, renovation deltas, and coordination view status.",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_export_model",
            description: "Export the live BIM model to IFC4 STEP, DXF R12, SVG 1.1, Schedule CSV, Clash CSV, COBie 2.4 JSON, or native .rvt metadata (SHA-256 + byte length).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["format"],
                "properties": {
                    "format": {
                        "type": "string",
                        "enum": ["ifc4", "dxf", "svg", "schedule_csv", "clash_csv", "cobie", "rvt"],
                        "description": "Target export format."
                    },
                    "tolerance_m": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 1.0,
                        "default": 0.0,
                        "description": "Optional clearance tolerance in meters when format is clash_csv."
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_bcf_pin",
            description: "Place a 3D BCF coordination pin with camera viewpoint in the active project (Reviewer+).",
            min_role: Role::Reviewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["title", "pin_m"],
                "properties": {
                    "title": { "type": "string", "minLength": 1, "maxLength": 160, "description": "Concise issue title." },
                    "description": { "type": "string", "maxLength": 2000, "default": "", "description": "Detailed coordination note." },
                    "pin_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "3D pin target coordinates [x, y, z] in meters." },
                    "camera_position_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "Optional 3D camera eye position [x, y, z] in meters." },
                    "element_ids": { "type": "array", "items": { "type": "string" }, "maxItems": 32, "description": "Optional linked element IDs (e.g. [\"el-2001\"])." },
                    "kind": { "type": "string", "enum": ["Clash", "Design", "Constructability", "Rfi", "Safety"], "default": "Clash" },
                    "priority": { "type": "string", "enum": ["Low", "Medium", "High", "Critical"], "default": "High" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_sync_clashes_bcf",
            description: "Auto-generate deduplicated IssueKind::Clash BCF pins at exact intersection centroids for live detected clashes (Reviewer+).",
            min_role: Role::Reviewer,
            annotations: mut_annotations(false, true),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "tolerance_m": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.0 },
                    "discipline_a": { "type": "string", "enum": ["Architecture", "Structure", "MEP"] },
                    "discipline_b": { "type": "string", "enum": ["Architecture", "Structure", "MEP"] },
                    "include_hosted_openings": { "type": "boolean", "default": false },
                    "max_create": { "type": "integer", "minimum": 1, "maximum": 100, "default": 50 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_element",
            description: "Place a new parametric 3D BIM element into the live model with workset-lease enforcement, atomic undo push, and live WebSocket broadcast (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["category", "x_m", "y_m", "z_m", "length_x_m", "width_y_m", "height_z_m"],
                "properties": {
                    "id": { "type": "integer", "minimum": 1, "description": "Optional explicit element ID." },
                    "category": { "type": "string", "enum": ["Wall", "Floor", "Roof", "Door", "Window", "Column", "Beam", "Pipe", "Duct"] },
                    "level_id": { "type": "integer", "minimum": 1, "description": "Optional level ID (defaults to Level 1 = 1001)." },
                    "type_id": { "type": "integer", "minimum": 1, "description": "Optional family type ID matching category." },
                    "x_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M },
                    "y_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M },
                    "z_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M },
                    "length_x_m": { "type": "number", "minimum": MIN_DIM_M, "maximum": MAX_DIM_M },
                    "width_y_m": { "type": "number", "minimum": MIN_DIM_M, "maximum": MAX_DIM_M },
                    "height_z_m": { "type": "number", "minimum": MIN_DIM_M, "maximum": MAX_DIM_M },
                    "yaw_deg": { "type": "number", "minimum": -MAX_YAW_DEG, "maximum": MAX_YAW_DEG, "description": "Optional Z-axis rotation in degrees." }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_update_element",
            description: "Translate, resize, rotate (yaw_deg), and/or update BIM metadata (type_id, mark, level_name, comments, unit_cost_override_usd) on an existing 3D element (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, true),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_id"],
                "properties": {
                    "element_id": { "type": "integer", "minimum": 1 },
                    "x_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M },
                    "y_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M },
                    "z_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M },
                    "length_x_m": { "type": "number", "minimum": MIN_DIM_M, "maximum": MAX_DIM_M },
                    "width_y_m": { "type": "number", "minimum": MIN_DIM_M, "maximum": MAX_DIM_M },
                    "height_z_m": { "type": "number", "minimum": MIN_DIM_M, "maximum": MAX_DIM_M },
                    "yaw_deg": { "type": "number", "minimum": -MAX_YAW_DEG, "maximum": MAX_YAW_DEG },
                    "type_id": { "type": "integer", "minimum": 1 },
                    "mark": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "comments": { "type": "string", "maxLength": 512 },
                    "unit_cost_override_usd": { "type": ["number", "null"], "minimum": 0.0, "maximum": 1_000_000.0 },
                    "apply_type_dims": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_delete_element",
            description: "Delete an existing 3D BIM element from the live model (reversible via revcraft_undo_redo; Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(true, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_id"],
                "properties": {
                    "element_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_upsert_family",
            description: "Create a new parametric BIM family type (omit family_id) or update an existing family type with optional apply_to_instances propagation (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "family_id": { "type": "integer", "minimum": 1, "description": "When provided, updates this existing family type; when omitted, creates a new family type." },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "category": { "type": "string", "enum": ["Wall", "Floor", "Roof", "Door", "Window", "Column", "Beam", "Pipe", "Duct"], "description": "Required when creating a new family type." },
                    "default_dims_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "[length_x_m, width_y_m, height_z_m] in meters." },
                    "unit_cost_usd": { "type": "number", "minimum": 0.0, "maximum": 1_000_000.0 },
                    "fire_rating": { "type": "string", "maxLength": 64, "default": "" },
                    "parameters": { "type": "object", "maxProperties": 16, "additionalProperties": { "type": "string" }, "default": {} },
                    "apply_to_instances": { "type": "boolean", "default": false, "description": "When updating a family, propagate new default_dims_m to all placed instances with atomic undo." }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_undo_redo",
            description: "Undo or redo the latest server-authoritative BIM modeling command (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["undo", "redo"] }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_cloud_sync",
            description: "Borrow discipline worksets, commit live BIM deltas and native .rvt SHA-256 snapshot artifact to Cloud Workshare, and release leases (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_run_engineering_analysis",
            description: "Bridges the live Studio RvtWriter model into revcraft-engineering and executes SAF v2.1.0, 3D FEA, EC2/ACI 318 structural checks, BS 8666 BBS, ISO 13790/NYCECC 2020 BEM, MEP hydraulic/duct sizing, and 5D QTO.",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "design_code": { "type": "string", "enum": ["aci318", "ec2", "both"], "default": "aci318" },
                    "support_type": { "type": "string", "enum": ["rigid", "pinned", "hinged"], "default": "rigid" },
                    "structural_walls": { "type": "boolean", "default": false },
                    "default_wall_assembly": { "type": "string", "minLength": 1, "maxLength": 64, "default": "Ext_Brick_300" },
                    "saf_snap_tol_m": { "type": "number", "minimum": 0.01, "maximum": 2.0, "default": 0.25 },
                    "fea_beam_udl_kn_m": { "type": "number", "minimum": 0.0, "maximum": 500.0, "default": 12.0 },
                    "fea_slab_pressure_kpa": { "type": "number", "minimum": 0.0, "maximum": 200.0, "default": 4.0 },
                    "mep_supply_head_m": { "type": "number", "minimum": 5.0, "maximum": 200.0, "default": 35.0 },
                    "qto_cci": { "type": "number", "minimum": 0.1, "maximum": 10.0, "default": 1.0 },
                    "generate_saf_xlsx": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_export_architectural_sheet",
            description: "Renders a 2D architectural construction sheet in pure Rust as Vector PDF 1.7 (ARCH D / ANSI D / A1 / A3) or ISO 128 HLR SVG (floor plan, North/South/East/West elevation, or Section A-A).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "format": { "type": "string", "enum": ["svg", "pdf"], "default": "svg" },
                    "view": { "type": "string", "enum": ["plan", "north", "south", "east", "west", "section-aa"], "default": "plan" },
                    "sheet_size": { "type": "string", "enum": ["arch-d", "ansi-d", "a1", "a3"], "default": "arch-d" },
                    "level": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "show_hidden": { "type": "boolean", "default": false },
                    "include_svg_preview": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_solve_parametric_constraints",
            description: "Runs the native 2D/3D Revit-style parametric geometric constraint solver (Pin, Align, Offset, LockedDimension, EqualityChain EQ, DimensionSize) over live Studio elements. Supports dry-run (apply=false, Viewer+) and atomic Undo/Redo apply (apply=true, Editor+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["constraints"],
                "properties": {
                    "constraints": { "type": "array", "minItems": 1, "maxItems": 2000 },
                    "options": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "max_iterations": { "type": "integer", "minimum": 1, "maximum": 500, "default": 100 },
                            "tolerance_m": { "type": "number", "minimum": 0.000001, "maximum": 0.05, "default": 0.0001 },
                            "damping": { "type": "number", "minimum": 0.1, "maximum": 1.0, "default": 0.85 }
                        }
                    },
                    "apply": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_datums",
            description: "Lists all parametric Levels (with elevation_m and live hosted element counts), Structural Grids, and exact 2D Grid-Grid intersections (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_level",
            description: "Creates a new parametric Level (action='create') or updates an existing Level's elevation/name (action='update') with atomic Z-propagation to hosted elements and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "update"] },
                    "level_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "elevation_m": { "type": "number", "minimum": -1000.0, "maximum": 10000.0 },
                    "building_story": { "type": "boolean", "default": true },
                    "propagate_elements": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_place_hosted_opening",
            description: "Places a Wall-hosted Door or Window opening validated against host wall bounds and existing openings, with automatic wall-move propagation and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["host_wall_id", "category", "offset_along_wall_m", "width_m", "height_m"],
                "properties": {
                    "host_wall_id": { "type": "integer", "minimum": 1 },
                    "category": { "type": "string", "enum": ["Door", "Window"] },
                    "offset_along_wall_m": { "type": "number", "minimum": 0.0 },
                    "sill_height_m": { "type": "number", "minimum": 0.0 },
                    "width_m": { "type": "number", "minimum": 0.2, "maximum": 20.0 },
                    "height_m": { "type": "number", "minimum": 0.2, "maximum": 20.0 },
                    "mark": { "type": "string", "minLength": 1, "maxLength": 32 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_detect_rooms",
            description: "Runs 2D planar closed-loop wall-boundary detection to extract Rooms/Spaces with exact area, perimeter, volume, and bounding wall IDs. Supports dry-run (apply=false, Viewer+) and atomic Room + RoomTag creation with 1-step Undo/Redo (apply=true, Editor+).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, true),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "level_id": { "type": "integer", "minimum": 1 },
                    "snap_tol_m": { "type": "number", "minimum": 0.01, "maximum": 1.0, "default": 0.25 },
                    "min_area_m2": { "type": "number", "minimum": 0.1, "maximum": 100.0, "default": 0.5 },
                    "apply": { "type": "boolean", "default": false },
                    "auto_tag": { "type": "boolean", "default": true },
                    "name_prefix": { "type": "string", "minLength": 1, "maxLength": 32, "default": "Room" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_room_schedule",
            description: "Returns the live BIM Room Schedule (room_id, mark, name, level, area_m2, perimeter_m, height_m, volume_m3, linked RoomTag label, and totals) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_wall_joins",
            description: "Analyzes 2D wall L/T/X-joins with exact miter-polygon geometry (outer/inner corners, miter angle, host-face butt point, trim delta). Supports dry-run (apply_trim=false, Viewer+) and atomic corner/butt trim with 1-step Undo/Redo (apply_trim=true, Editor+).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, true),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "level_id": { "type": "integer", "minimum": 1 },
                    "join_tol_m": { "type": "number", "minimum": 0.01, "maximum": 1.0, "default": 0.30 },
                    "apply_trim": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_curtain_wall",
            description: "Atomically creates a parametric curtain wall assembly (vertical mullions, horizontal transoms, and glazed curtain panels) along an axis-aligned line with native IFC4 IFCMEMBER/IFCPLATE export, Architecture workset lease enforcement, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["start_m", "end_m", "height_m", "bay_count"],
                "properties": {
                    "level_id": { "type": "integer", "minimum": 1 },
                    "start_m": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                    "end_m": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                    "height_m": { "type": "number", "minimum": 0.5, "maximum": 200.0 },
                    "base_offset_m": { "type": "number", "default": 0.0 },
                    "bay_count": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "transom_count": { "type": "integer", "minimum": 0, "maximum": 32, "default": 1 },
                    "mullion_width_m": { "type": "number", "minimum": 0.02, "maximum": 0.5, "default": 0.06 },
                    "mullion_depth_m": { "type": "number", "minimum": 0.04, "maximum": 1.0, "default": 0.15 },
                    "panel_thickness_m": { "type": "number", "minimum": 0.006, "maximum": 0.25, "default": 0.028 },
                    "mullion_type_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "panel_type_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_curtain_wall_schedule",
            description: "Returns the live curtain wall takeoff schedule with active mullion counts, panel counts, linear mullion length (m), glazing area (m2), and gross wall area (m2) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_stair",
            description: "Atomically authors a multi-story parametric stair & railing assembly (Straight or Switchback, 1..=8 stories) with IBC 2021 §1011 / ADA §504 riser/tread/width/railing compliance checks, native IFC4 IFCSTAIR/IFCSTAIRFLIGHT/IFCSLAB(.LANDING.)/IFCRAILING export, Architecture workset lease enforcement, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["origin_m"],
                "properties": {
                    "base_level_id": { "type": "integer", "minimum": 1 },
                    "top_level_id": { "type": "integer", "minimum": 1 },
                    "origin_m": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                    "direction": { "type": "string", "enum": ["PosX", "NegX", "PosY", "NegY"], "default": "PosX" },
                    "layout": { "type": "string", "enum": ["Straight", "Switchback"], "default": "Switchback" },
                    "story_count": { "type": "integer", "minimum": 1, "maximum": 8, "default": 1 },
                    "story_height_m": { "type": "number", "minimum": 1.5, "maximum": 12.0, "default": 3.6 },
                    "run_width_m": { "type": "number", "minimum": 0.6, "maximum": 6.0, "default": 1.2 },
                    "max_riser_m": { "type": "number", "minimum": 0.10, "maximum": 0.25, "default": 0.175 },
                    "tread_depth_m": { "type": "number", "minimum": 0.20, "maximum": 0.50, "default": 0.28 },
                    "landing_depth_m": { "type": "number", "minimum": 0.8, "maximum": 6.0 },
                    "include_railings": { "type": "boolean", "default": true },
                    "railing_height_m": { "type": "number", "minimum": 0.3, "maximum": 3.0, "default": 1.07 },
                    "railing_thickness_m": { "type": "number", "minimum": 0.02, "maximum": 0.30, "default": 0.05 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_stair_schedule",
            description: "Returns the live stair & railing schedule takeoff with active run, landing, and railing counts, total railing length (m), Blondel 2R+T ergonomics, and IBC 2021 §1011 / ADA §504 code-compliance flags (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_framing_bay",
            description: "Atomically authors a multi-story structural framing bay grid (Structural Columns, Framing Beams, Floor Slabs, and Pad Footings) with span-to-depth serviceability checks, native IFC4 IFCCOLUMN/IFCBEAM/IFCSLAB/IFCFOOTING export, Structure/Architecture workset lease enforcement, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["origin_m", "bays_x", "bays_y", "bay_spacing_x_m", "bay_spacing_y_m"],
                "properties": {
                    "base_level_id": { "type": "integer", "minimum": 1 },
                    "origin_m": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                    "bays_x": { "type": "integer", "minimum": 1, "maximum": 12 },
                    "bays_y": { "type": "integer", "minimum": 1, "maximum": 12 },
                    "bay_spacing_x_m": { "type": "number", "minimum": 2.0, "maximum": 24.0 },
                    "bay_spacing_y_m": { "type": "number", "minimum": 2.0, "maximum": 24.0 },
                    "story_count": { "type": "integer", "minimum": 1, "maximum": 12, "default": 1 },
                    "story_height_m": { "type": "number", "minimum": 2.4, "maximum": 12.0, "default": 3.6 },
                    "column_width_m": { "type": "number", "minimum": 0.15, "maximum": 2.0, "default": 0.45 },
                    "column_depth_m": { "type": "number", "minimum": 0.15, "maximum": 2.0, "default": 0.45 },
                    "beam_width_m": { "type": "number", "minimum": 0.10, "maximum": 1.5, "default": 0.30 },
                    "beam_depth_m": { "type": "number", "minimum": 0.15, "maximum": 2.0, "default": 0.55 },
                    "slab_thickness_m": { "type": "number", "minimum": 0.08, "maximum": 1.0, "default": 0.22 },
                    "include_slabs": { "type": "boolean", "default": true },
                    "include_foundations": { "type": "boolean", "default": true },
                    "footing_size_m": { "type": "number", "minimum": 0.6, "maximum": 6.0, "default": 1.80 },
                    "footing_thickness_m": { "type": "number", "minimum": 0.2, "maximum": 2.0, "default": 0.55 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_structural_framing_schedule",
            description: "Returns the live structural framing schedule takeoff with active column, beam, slab, and foundation counts, linear lengths (m), slab area (m2), concrete volume (m3), estimated mass (t), and L/d serviceability status (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_roof",
            description: "Atomically authors a parametric Flat, Gable, or Hip roof with exact area/slope/eave/ridge QTO, IBC 2021 §1507 drainage compliance check, native IFC4 IFCROOF(.FLAT_ROOF.|.GABLE_ROOF.|.HIP_ROOF.) export, Architecture workset lease enforcement, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["origin_m", "width_x_m", "depth_y_m", "kind"],
                "properties": {
                    "level_id": { "type": "integer", "minimum": 1 },
                    "origin_m": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 2, "maxItems": 2 },
                    "width_x_m": { "type": "number", "minimum": 1.0, "maximum": 200.0 },
                    "depth_y_m": { "type": "number", "minimum": 1.0, "maximum": 200.0 },
                    "kind": { "type": "string", "enum": ["flat", "gable", "hip"] },
                    "slope_deg": { "type": "number", "minimum": 0.0, "maximum": 60.0 },
                    "ridge_axis": { "type": "string", "enum": ["x", "y"], "default": "x" },
                    "eave_overhang_m": { "type": "number", "minimum": 0.0, "maximum": 3.0, "default": 0.60 },
                    "thickness_m": { "type": "number", "minimum": 0.10, "maximum": 1.50, "default": 0.28 },
                    "base_offset_m": { "type": "number", "minimum": -10.0, "maximum": 50.0, "default": 0.0 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_roof_schedule",
            description: "Returns the live roof schedule takeoff with active roof counts, plan area (m2), true sloped surface area (m2), roof assembly volume (m3), eave perimeter (m), ridge length (m), slope (deg & in:12), and IBC 2021 §1507 drainage compliance (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_mep_run",
            description: "Atomically authors a multi-segment 3D MEP duct (duct_rect/duct_round), pipe, or cable_tray run with ASHRAE Ch. 21 HVAC duct velocity/friction and Darcy-Weisbach pipe hydraulic checks, native IFC4 IFCDUCTSEGMENT/IFCPIPESEGMENT/IFCCABLECARRIERSEGMENT export, MEP workset lease enforcement, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "waypoints_m"],
                "properties": {
                    "level_id": { "type": "integer", "minimum": 1 },
                    "kind": { "type": "string", "enum": ["duct_rect", "duct_round", "pipe", "cable_tray"] },
                    "system_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "waypoints_m": {
                        "type": "array",
                        "description": "Ordered 3D centerline waypoints in meters (2..=32 points; each coordinate plus half-section padding must stay within +/-10000 m).",
                        "minItems": 2,
                        "maxItems": 32,
                        "items": {
                            "type": "array",
                            "minItems": 3,
                            "maxItems": 3,
                            "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                        }
                    },
                    "width_m": { "type": "number", "description": "Cross-section width in meters (duct_rect & cable_tray only: 0.05..=5.0 m; rejected for duct_round/pipe).", "minimum": 0.05, "maximum": 5.0 },
                    "height_m": { "type": "number", "description": "Cross-section height in meters (duct_rect & cable_tray only: 0.05..=5.0 m; rejected for duct_round/pipe).", "minimum": 0.05, "maximum": 5.0 },
                    "diameter_m": { "type": "number", "description": "Nominal diameter in meters (duct_round: 0.05..=3.0 m, pipe: 0.015..=2.0 m; rejected for duct_rect/cable_tray).", "minimum": 0.015, "maximum": 3.0 },
                    "flow_rate_l_s": { "type": "number", "minimum": 0.0, "maximum": 50000.0 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_mep_schedule",
            description: "Returns the live MEP duct, pipe, and cable-tray schedule takeoff reconciled against active scene segments (linear lengths m, sheet-metal/insulation surface area m2, velocities m/s, pressure drops Pa, head losses m, and sizing compliance) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_sheet",
            description: "Atomically authors a construction drawing sheet (SheetSpec) with 1..=8 backing ViewSpec viewports (floor_plan/reflected_ceiling_plan/section/elevation/three_d/drafting), ISO/ANSI paper presets (iso_a1/iso_a3/arch_d/arch_e/ansi_d/custom), non-overlapping titleblock layout validation, live ISO 128 SVG export (/api/studio/sheets/{id}/svg), discipline workset lease enforcement, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["sheet_number", "sheet_name", "viewports"],
                "properties": {
                    "sheet_number": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "sheet_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "paper_size": { "type": "string", "enum": ["iso_a1", "iso_a3", "arch_d", "arch_e", "ansi_d", "custom"] },
                    "width_mm": { "type": "number", "description": "Custom sheet width in mm (200..=2000; only valid when paper_size is 'custom').", "minimum": 200.0, "maximum": 2000.0 },
                    "height_mm": { "type": "number", "description": "Custom sheet height in mm (200..=2000; only valid when paper_size is 'custom').", "minimum": 200.0, "maximum": 2000.0 },
                    "title_block_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "discipline": { "type": "string", "enum": ["architectural", "structural", "mechanical", "electrical", "plumbing", "coordination"] },
                    "revision": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "drawn_by": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "viewports": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 8,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["view_name", "kind"],
                            "properties": {
                                "view_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["floor_plan", "reflected_ceiling_plan", "section", "elevation", "three_d", "drafting"] },
                                "scale": { "type": "integer", "minimum": 1, "maximum": 5000 },
                                "level_id": { "type": "integer", "minimum": 1 },
                                "detail_number": { "type": "string", "minLength": 1, "maxLength": 32 },
                                "title_on_sheet": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "box_mm": {
                                    "type": "array",
                                    "description": "Optional explicit viewport box [x_min_mm, y_min_mm, width_mm, height_mm] inside drawable area (auto-tiled if omitted).",
                                    "minItems": 4,
                                    "maxItems": 4,
                                    "items": { "type": "number" }
                                }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_sheet_schedule",
            description: "Returns the live Drawing Register / Sheet Index schedule reconciled against active sheets and viewports (paper size, discipline, revision, active viewport count, and sheet coverage %) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_rebar_cage",
            description: "Authors a parametric structural rebar cage (longitudinal bars + closed stirrups/ties with 135° seismic or 90° standard hooks) inside an existing concrete host element (Beam, StructuralColumn, StructuralFoundation, Wall, Floor), computing BS 8666 shape codes (00/51), ACI 318-19/EC2 reinforcement ratio compliance, native IFC4 IFCREINFORCINGBAR export, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["host_element_id", "mark"],
                "properties": {
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "mark": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "grade": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "main_bar_diameter_mm": { "type": "number", "minimum": 10.0, "maximum": 40.0 },
                    "main_bar_count": { "type": "integer", "minimum": 2, "maximum": 32 },
                    "stirrup_diameter_mm": { "type": "number", "minimum": 6.0, "maximum": 20.0 },
                    "stirrup_spacing_mm": { "type": "number", "minimum": 50.0, "maximum": 500.0 },
                    "cover_mm": { "type": "number", "minimum": 20.0, "maximum": 150.0 },
                    "seismic_hooks": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_rebar_schedule",
            description: "Returns the live BS 8666 / ACI 318-19 Bar Bending Schedule (BBS) reconciled against active rebar cages and hosts (bar marks, shape codes 00/51, cut lengths, steel mass kg & tonnage, and reinforcement ratio %) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_toposurface",
            description: "Authors a parametric Site Toposurface (2D Bowyer-Watson Delaunay TIN, OST_Topography) with 3D sloped surface area, projected plan area, relief, native IFC4 IFCGEOGRAPHICELEMENT(.TERRAIN.) export, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "points_m"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "points_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 256,
                        "items": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } }
                    },
                    "triangles": {
                        "type": "array",
                        "items": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "integer", "minimum": 0 } }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_building_pad",
            description: "Authors a Site Building Pad (OST_BuildingPad) cut into an existing Toposurface, computing exact earthworks cut/fill volume (m3), net export/import balance, native IFC4 IFCSLAB(.BASESLAB.) export, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "toposurface_id", "boundary_xy_m"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "toposurface_id": { "type": "integer", "minimum": 1 },
                    "level_id": { "type": "integer", "minimum": 1 },
                    "elevation_offset_m": { "type": "number", "minimum": -500.0, "maximum": 500.0 },
                    "thickness_m": { "type": "number", "minimum": 0.05, "maximum": 10.0 },
                    "boundary_xy_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 64,
                        "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_site_schedule",
            description: "Returns the live Site Topography & Earthworks Cut/Fill Schedule reconciled against active toposurfaces and building pads (projected/sloped areas, cut/fill volumes m3, net earthwork balance) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_schedule_task_4d",
            description: "Authors a 4D construction schedule activity with Finish-to-Start predecessors, linked BIM element IDs, and live CPM critical path evaluation (ES/EF/LS/LF/Float, IFC4 IFCTASK/IFCRELSEQUENCE/IFCRELASSIGNSTOPROCESS export) (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["wbs_code", "name", "duration_days"],
                "properties": {
                    "wbs_code": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "start_day": { "type": "integer", "minimum": 0, "maximum": 36500, "default": 0 },
                    "duration_days": { "type": "integer", "minimum": 1, "maximum": 36500 },
                    "predecessor_task_ids": { "type": "array", "maxItems": 64, "uniqueItems": true, "items": { "type": "integer", "minimum": 1 } },
                    "element_ids": { "type": "array", "maxItems": 256, "uniqueItems": true, "items": { "type": "integer", "minimum": 1 } },
                    "percent_complete": { "type": "number", "minimum": 0.0, "maximum": 100.0, "default": 0.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_cost_rate",
            description: "Authors a 5D CSI MasterFormat / UNIFORMAT II unit cost rate with ISO-4217 currency and waste factor, returning live QTO takeoff totals and IFC4 IFCCOSTITEM export (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["classification_code", "description", "category", "unit", "unit_cost"],
                "properties": {
                    "classification_code": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "category": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "unit": { "type": "string", "enum": ["EA", "m", "m2", "m3", "kg"] },
                    "unit_cost": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0 },
                    "currency": { "type": "string", "minLength": 3, "maxLength": 3, "pattern": "^[A-Z]{3}$", "default": "USD" },
                    "waste_factor_pct": { "type": "number", "minimum": 0.0, "maximum": 100.0, "default": 0.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_4d5d_schedule",
            description: "Returns the live 4D CPM Critical Path schedule, 5D CSI QTO cost roll-up grouped strictly by ISO-4217 currency, and duration-weighted Earned Value summary (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_energy_space",
            description: "Authors an analytical MEP Energy Space (OST_MEPSpaces) with thermal envelope surfaces, NYCECC 2020 / ASHRAE 90.1-2022 Zone 4A compliance, BRE split-flux daylight factor, gbXML 6.01, IFC4 IFCSPACE + Pset_SpaceThermalRequirements, and 1-step Undo/Redo (Editor+, MEP workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: {
                let mut props = serde_json::Map::new();
                props.insert("name".into(), json!({ "type": "string", "minLength": 1, "maxLength": 64 }));
                props.insert("number".into(), json!({ "type": "string", "minLength": 1, "maxLength": 32 }));
                props.insert("level_id".into(), json!({ "type": "integer", "minimum": 1 }));
                props.insert("room_id".into(), json!({ "type": "integer", "minimum": 1 }));
                props.insert(
                    "condition".into(),
                    json!({ "type": "string", "enum": ["conditioned", "unconditioned", "plenum", "vented"], "default": "conditioned" }),
                );
                props.insert("floor_area_m2".into(), json!({ "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 }));
                props.insert("volume_m3".into(), json!({ "type": "number", "exclusiveMinimum": 0.0, "maximum": 50000000.0 }));
                props.insert("occupant_count".into(), json!({ "type": "number", "minimum": 0.0, "default": 0.0 }));
                props.insert("lighting_w_m2".into(), json!({ "type": "number", "minimum": 0.0, "default": 8.0 }));
                props.insert("equipment_w_m2".into(), json!({ "type": "number", "minimum": 0.0, "default": 10.0 }));
                props.insert("outdoor_air_l_s_person".into(), json!({ "type": "number", "minimum": 0.0, "default": 8.5 }));
                props.insert("heating_setpoint_c".into(), json!({ "type": "number", "minimum": -20.0, "maximum": 40.0, "default": 20.0 }));
                props.insert("cooling_setpoint_c".into(), json!({ "type": "number", "minimum": -20.0, "maximum": 50.0, "default": 24.0 }));
                props.insert("infiltration_ach".into(), json!({ "type": "number", "minimum": 0.0, "maximum": 20.0, "default": 0.3 }));
                props.insert(
                    "interior_reflectance".into(),
                    json!({ "type": "number", "exclusiveMinimum": 0.0, "maximum": 0.95, "default": 0.5 }),
                );
                props
                    .insert("sky_angle_deg".into(), json!({ "type": "number", "exclusiveMinimum": 0.0, "maximum": 90.0, "default": 80.0 }));
                props.insert(
                    "maintenance_factor".into(),
                    json!({ "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0, "default": 0.85 }),
                );
                props.insert("bbox_min_m".into(), json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }));
                props.insert("bbox_max_m".into(), json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }));
                props.insert(
                    "envelope_surfaces".into(),
                    json!({
                        "type": "array",
                        "maxItems": 64,
                        "default": [],
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["kind", "area_m2", "u_value_w_m2k", "azimuth_deg", "tilt_deg"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["exterior_wall", "roof", "slab_on_grade", "exposed_floor", "glazing", "skylight"] },
                                "area_m2": { "type": "number", "exclusiveMinimum": 0.0 },
                                "u_value_w_m2k": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 20.0 },
                                "shgc": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 },
                                "visible_transmittance": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0, "default": 0.65 },
                                "azimuth_deg": { "type": "number", "minimum": 0.0, "exclusiveMaximum": 360.0 },
                                "tilt_deg": { "type": "number", "minimum": 0.0, "maximum": 180.0 }
                            }
                        }
                    }),
                );
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "number", "floor_area_m2", "volume_m3", "bbox_min_m", "bbox_max_m"],
                    "properties": Value::Object(props)
                })
            },
        },
        McpToolSpec {
            name: "revcraft_create_hvac_zone",
            description: "Authors an HVAC Thermal Zone (OST_HVAC_Zones) binding one or more Energy Spaces with design airflow and heating/cooling capacities, undersizing diagnostics, gbXML 6.01, IFC4 IFCZONE, and 1-step Undo/Redo (Editor+, MEP workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "service_kind", "space_ids", "design_supply_airflow_l_s", "cooling_capacity_w", "heating_capacity_w"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "service_kind": { "type": "string", "enum": ["vav", "fcu", "radiant", "heat_pump", "doas", "natural_ventilation"] },
                    "space_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "minItems": 1, "maxItems": 256, "uniqueItems": true },
                    "design_supply_airflow_l_s": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                    "cooling_capacity_w": { "type": "number", "minimum": 0.0, "maximum": 100000000.0 },
                    "heating_capacity_w": { "type": "number", "minimum": 0.0, "maximum": 100000000.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_energy_schedule",
            description: "Returns the live ISO 13790 Building Energy Model (peak loads, annual kWh, EUI SI/IP), NYCECC 2020 / ASHRAE 90.1-2022 Zone 4A envelope compliance, BRE/CIBSE split-flux Daylight Factor, and HVAC zone sizing report (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "winter_c": { "type": "number", "default": -10.0 },
                    "summer_c": { "type": "number", "default": 33.5 },
                    "lpd_limit_w_m2": { "type": "number", "exclusiveMinimum": 0.0, "default": 9.0 },
                    "code": { "type": "string", "enum": ["nycecc2020", "ashrae901"], "default": "nycecc2020" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_register_point_cloud",
            description: "Registers a Scan-to-BIM Point Cloud (OST_PointClouds, E57 or LAS 1.4), builds a deterministic spatial voxel index, computes USIBD LOA 10-50 P95 deviation audit against placed BIM elements, exports IFC4 IFCGROUP + Pset_RevCraftPointCloud, and supports 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "format", "source_path", "voxel_size_m", "samples"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "format": { "type": "string", "enum": ["e57", "las14"] },
                    "source_path": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "origin_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "default": [0.0, 0.0, 0.0] },
                    "yaw_deg": { "type": "number", "minimum": -360.0, "maximum": 360.0, "default": 0.0 },
                    "voxel_size_m": { "type": "number", "exclusiveMinimum": 0.01, "maximum": 10.0 },
                    "tolerance_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10.0, "default": 0.015 },
                    "samples": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4096,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["position_m"],
                            "properties": {
                                "position_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                                "intensity": { "type": "integer", "minimum": 0, "maximum": 65535 },
                                "classification": { "type": "integer", "minimum": 0, "maximum": 255 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_fabrication_spool",
            description: "Authors a Structural Steel or MEP (Piping/Ductwork/Conduit) Fabrication Spool referencing model elements, computes cut-list lengths/mass/welds, exports IFC4 IFCGROUP + IFCRELASSIGNSTOGROUP + Pset_RevCraftFabricationSpool, and supports 1-step Undo/Redo (Editor+, Structure/MEP workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["spool_code", "name", "discipline", "material_grade", "member_element_ids", "unit_weight_kg_per_m"],
                "properties": {
                    "spool_code": { "type": "string", "minLength": 1, "maxLength": 48 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "discipline": { "type": "string", "enum": ["structural_steel", "piping", "ductwork", "conduit"] },
                    "status": { "type": "string", "enum": ["detailing", "issued_for_fab", "in_shop", "shipped", "erected"], "default": "detailing" },
                    "material_grade": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "member_element_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "minItems": 1, "maxItems": 512, "uniqueItems": true },
                    "shop_weld_count": { "type": "integer", "minimum": 0, "default": 0 },
                    "field_weld_count": { "type": "integer", "minimum": 0, "default": 0 },
                    "unit_weight_kg_per_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_fabrication_cut_lists",
            description: "Returns the project-wide Structural & MEP Fabrication Spool Cut-List schedule (spools, piece dimensions, total length, total mass, shop/field weld counts) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_evaluate_renovation_delta",
            description: "Evaluates Revit's 4-state Phased Demolition & Renovation Delta Schedule (Existing, NewConstruction, Demolished, Temporary) per category with net count and volume deltas for a target project phase (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "phase_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_design_option",
            description: "Atomically creates a Revit Design Option Set and/or Design Option (OST_DesignOptionSets / OST_DesignOptions; provide set_id or set_name) with optional element assignments, IFC4 IFCGROUP export, and 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["option_name"],
                "properties": {
                    "set_id": { "type": "integer", "minimum": 1 },
                    "set_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "option_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "is_primary": { "type": "boolean", "default": false },
                    "member_element_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": 512, "uniqueItems": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_revision",
            description: "Atomically creates a sequential Project Revision (OST_Revisions) with optional Revision Clouds (OST_RevisionClouds), IFC4 Pset_RevCraftRevision export, and 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["revision_number", "date", "description"],
                "properties": {
                    "sequence_number": { "type": "integer", "minimum": 1 },
                    "revision_number": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "number_type": { "type": "string", "enum": ["numeric", "alphanumeric", "none"], "default": "numeric" },
                    "date": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "issued": { "type": "boolean", "default": false },
                    "issued_to": { "type": "string", "maxLength": 128 },
                    "issued_by": { "type": "string", "maxLength": 128 },
                    "clouds": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["view_or_sheet_id", "boundary_xy_m"],
                            "properties": {
                                "view_or_sheet_id": { "type": "integer", "minimum": 1 },
                                "boundary_xy_m": {
                                    "type": "array",
                                    "minItems": 3,
                                    "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }
                                },
                                "mark": { "type": "string", "minLength": 1, "maxLength": 32 },
                                "comments": { "type": "string", "minLength": 1, "maxLength": 256 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_audit_model_health",
            description: "Runs a read-only Revit Model Health Audit (model statistics, duplicate Marks, missing Mark parameters, unplaced elements/views, duplicate level elevations, sheet metadata, and 0-100 health score) (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_bulk_edit_parameters",
            description: "Previews (dry_run: true) or atomically applies (1-step Undo/Redo) a constant value or sequential renumbering rule (provide element_ids or category, and value or sequence_prefix) enforcing Mark uniqueness and discipline worksets (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["parameter_name"],
                "properties": {
                    "parameter_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "group": { "type": "string", "enum": ["identity_data", "dimensions", "materials_and_finishes", "constraints", "structural", "mechanical", "other"], "default": "identity_data" },
                    "element_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "minItems": 1, "maxItems": 512, "uniqueItems": true },
                    "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "value": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "sequence_prefix": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "start_index": { "type": "integer", "minimum": 0, "default": 1 },
                    "pad_width": { "type": "integer", "minimum": 0, "maximum": 8, "default": 0 },
                    "dry_run": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_area_plan",
            description: "Creates a placed Revit Area element inside a BOMA/Gross/Usable Area Scheme, computing net area, IBC Table 1004.5 occupant load, and IBC minimum exits with 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["level_id", "name", "number", "occupancy", "boundary_m"],
                "properties": {
                    "scheme_id": { "type": "integer", "minimum": 1 },
                    "scheme_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "scheme_kind": { "type": "string", "enum": ["gross_building", "rentable_boma", "usable", "custom"], "default": "rentable_boma" },
                    "scheme_description": { "type": "string", "maxLength": 256 },
                    "level_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "number": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "occupancy": { "type": "string", "enum": ["business", "assembly_concentrated", "assembly_unconcentrated", "mercantile", "residential", "educational", "storage", "industrial"] },
                    "custom_load_factor_m2_per_person": { "type": "number", "exclusiveMinimum": 0 },
                    "boundary_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 64,
                        "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_assembly",
            description: "Creates a shop-drawing/prefabrication Assembly grouping placed BIM elements with pre-lock discipline workset verification, centroid origin, estimated mass, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "assembly_code", "member_element_ids", "estimated_mass_kg"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "assembly_code": { "type": "string", "minLength": 1, "maxLength": 48 },
                    "member_element_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "minItems": 1, "maxItems": 64, "uniqueItems": true },
                    "estimated_mass_kg": { "type": "number", "minimum": 0 },
                    "origin_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "sheet_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_quantity_takeoff",
            description: "Computes a clean Revit Quantity Takeoff (count, length, area, volume) grouped by category, level, type, or material, excluding unplaced, demolished, non-primary design-option, and linked elements (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "group_by": { "type": "string", "enum": ["category", "level", "type", "material"], "default": "category" },
                    "category": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_validate_ifc4",
            description: "Runs a live 3-stage IFC4 ADD2 TC1 normative validator (ISO 10303-21 STEP syntax, referential integrity, and PJS/SPS/WR31/PSE/QTO rules) against the current Studio model (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_wall_layout",
            description: "Creates or previews (dry_run) a multi-segment wall layout atomically in one call with closed-loop detection, workset lease checks, and 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["segments"],
                "properties": {
                    "level_id": { "type": "integer", "minimum": 1 },
                    "height_m": { "type": "number" },
                    "thickness_m": { "type": "number" },
                    "type_id": { "type": "integer", "minimum": 1 },
                    "structural": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                    "segments": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["start_m", "end_m"],
                            "properties": {
                                "start_m": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                                "end_m": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                                "name": { "type": "string" }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_keynote_tag",
            description: "Creates/reuses a CSI MasterFormat keynote entry and places a Keynote Tag on a view with 1-step Undo/Redo (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["key", "text", "view_id", "leader_x_m", "leader_y_m"],
                "properties": {
                    "key": { "type": "string" },
                    "text": { "type": "string" },
                    "parent_key": { "type": "string" },
                    "view_id": { "type": "integer", "minimum": 1 },
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "leader_x_m": { "type": "number" },
                    "leader_y_m": { "type": "number" },
                    "leader_end_x_m": { "type": "number" },
                    "leader_end_y_m": { "type": "number" },
                    "numbering": { "type": "string", "enum": ["ByKeynote", "BySheet"] }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_steel_connection",
            description: "Creates a structural steel connection with live AISC 360-22 Section J3.7 LRFD bolt-group shear/tension capacity and combined interaction check (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "kind", "primary_member_id", "bolt_count"],
                "properties": {
                    "name": { "type": "string" },
                    "kind": { "type": "string", "enum": ["ShearTab", "MomentEndPlate", "BasePlate", "GussetBrace", "SplicePlate"] },
                    "primary_member_id": { "type": "integer", "minimum": 1 },
                    "secondary_member_id": { "type": "integer", "minimum": 1 },
                    "origin_m": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "bolt_grade": { "type": "string", "enum": ["A325", "A490", "Iso8_8", "Iso10_9"] },
                    "bolt_diameter_mm": { "type": "number" },
                    "bolt_count": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "plate_thickness_mm": { "type": "number" },
                    "weld_size_mm": { "type": "number" },
                    "design_shear_kn": { "type": "number" },
                    "design_tension_kn": { "type": "number" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_list_steel_connections",
            description: "Lists all structural steel connections in the Studio model with live AISC 360-22 J3.7 LRFD utilization ratios and pass/fail status (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        McpToolSpec {
            name: "revcraft_create_custom_schedule",
            description: "Creates and evaluates a custom BIM Schedule (fields, filters, sorting, aggregates, grand totals) with 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "category", "fields"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "fields": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["key"],
                            "properties": {
                                "key": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "heading": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "aggregate": { "type": "string", "enum": ["None", "Sum", "Count", "Min", "Max"] },
                                "hidden": { "type": "boolean" },
                                "column_width_mm": { "type": "number", "minimum": 5.0, "maximum": 500.0 }
                            }
                        }
                    },
                    "filters": {
                        "type": "array",
                        "maxItems": 16,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["field_key", "op", "value"],
                            "properties": {
                                "field_key": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "op": { "type": "string", "enum": ["Equals", "NotEquals", "Contains", "GreaterThan", "LessThan", "GreaterOrEqual", "LessOrEqual"] },
                                "value": { "type": "string", "maxLength": 128 }
                            }
                        }
                    },
                    "sort_by": {
                        "type": "array",
                        "maxItems": 8,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["field_key"],
                            "properties": {
                                "field_key": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "ascending": { "type": "boolean" },
                                "show_header": { "type": "boolean" },
                                "show_footer": { "type": "boolean" },
                                "blank_line": { "type": "boolean" }
                            }
                        }
                    },
                    "itemize_every_instance": { "type": "boolean" },
                    "show_grand_totals": { "type": "boolean" },
                    "phase_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_export_custom_schedule",
            description: "Exports a custom BIM schedule as JSON, RFC-4180 CSV (formula-injection safe), or Markdown table (Viewer+).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["schedule_id"],
                "properties": {
                    "schedule_id": { "type": "integer", "minimum": 1 },
                    "format": { "type": "string", "enum": ["json", "csv", "md", "markdown"], "default": "csv" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_view_template",
            description: "Creates a Revit View Template (scale, detail level, visual style, hidden categories, applied views) with 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "scale", "detail_level", "visual_style"],
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "scale": { "type": "integer", "minimum": 1, "maximum": 10000 },
                    "detail_level": { "type": "string", "enum": ["Coarse", "Medium", "Fine"] },
                    "visual_style": { "type": "string", "enum": ["Wireframe", "HiddenLine", "Shaded", "ConsistentColors", "Realistic"] },
                    "hidden_categories": { "type": "array", "items": { "type": "string" }, "maxItems": 64 },
                    "applied_view_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": 128 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_configure_shared_coordinates",
            description: "Configures Project Base Point, Survey Point, Shared Origin (Easting/Northing/Elevation), True North rotation, and EPSG CRS (exported natively as IFC4 IFCPROJECTEDCRS + IFCMAPCONVERSION) with 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["site_name"],
                "properties": {
                    "site_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "project_base_point_m": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                    "survey_point_m": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                    "shared_origin_easting_m": { "type": "number", "minimum": -100000000.0, "maximum": 100000000.0 },
                    "shared_origin_northing_m": { "type": "number", "minimum": -100000000.0, "maximum": 100000000.0 },
                    "shared_origin_elevation_m": { "type": "number", "minimum": -100000000.0, "maximum": 100000000.0 },
                    "angle_to_true_north_deg": { "type": "number", "exclusiveMinimum": -360.0, "exclusiveMaximum": 360.0 },
                    "crs_epsg": { "type": "integer", "minimum": 1024 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_view_filters",
            description: "Lists or creates rule-based Revit View Filters (categories, parameter predicates, graphic overrides, and optional atomic attachment to a View Template) with 1-step Undo/Redo (list: Viewer+; create: Editor+, Architecture workset).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "categories": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 64 },
                    "rules": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["field_name", "op"],
                            "properties": {
                                "field_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "op": { "type": "string", "enum": ["Equals", "NotEquals", "Contains", "GreaterThan", "LessThan"] },
                                "value": { "type": "string", "maxLength": 256 }
                            }
                        }
                    },
                    "match_all": { "type": "boolean" },
                    "overrides": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "visible": { "type": "boolean" },
                            "halftone": { "type": "boolean" },
                            "transparency_pct": { "type": "integer", "minimum": 0, "maximum": 100 },
                            "projection_line_color": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "minItems": 3, "maxItems": 3 },
                            "projection_line_weight": { "type": "integer", "minimum": 1, "maximum": 16 },
                            "cut_line_color": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "minItems": 3, "maxItems": 3 },
                            "cut_line_weight": { "type": "integer", "minimum": 1, "maximum": 16 },
                            "surface_fill_pattern": { "type": "string", "minLength": 1, "maxLength": 128 },
                            "cut_fill_pattern": { "type": "string", "minLength": 1, "maxLength": 128 }
                        }
                    },
                    "attach_template_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_color_fill_schemes",
            description: "Lists or creates Room/Area/MepSpace Color Fill Schemes mapping parameter values to RGB color swatches with 1-step Undo/Redo (list: Viewer+; create: Editor+, Architecture workset).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "category": { "type": "string", "enum": ["Room", "Area", "MepSpace"] },
                    "parameter_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "swatches": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 512,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["label", "match_value", "color_rgb"],
                            "properties": {
                                "label": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "match_value": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "color_rgb": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "minItems": 3, "maxItems": 3 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_model_groups",
            description: "Lists or creates Reusable Model Group types and placed instances (exported natively as IFC4 IFCGROUP + IFCRELASSIGNSTOGROUP + Pset_RevCraftModelGroup) with 1-step Undo/Redo (list: Viewer+; create: Editor+, Architecture workset; pass either name+member_ids for a new type OR group_type_id+instances for an existing type, not both).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "group_type_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "member_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "minItems": 1, "maxItems": 4096 },
                    "instances": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["level_id"],
                            "properties": {
                                "level_id": { "type": "integer", "minimum": 1 },
                                "origin_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 3, "maxItems": 3 },
                                "yaw_deg": { "type": "number", "minimum": -MAX_YAW_DEG, "maximum": MAX_YAW_DEG }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_2d_detailing",
            description: "Creates view-specific 2D Detailing elements (Filled/Masking Regions with outer/void loops or Detail Lines with style/weight/color) with 1-step Undo/Redo (Editor+, Architecture workset).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "view_id"],
                "properties": {
                    "kind": { "type": "string", "enum": ["filled_region", "detail_line"] },
                    "view_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "is_masking": { "type": "boolean" },
                    "pattern_kind": { "type": "string", "enum": ["Drafting", "Model", "Solid"] },
                    "pattern_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "foreground_color": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "minItems": 3, "maxItems": 3 },
                    "background_opaque": { "type": "boolean" },
                    "outer_loop_xy_m": { "type": "array", "items": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 2, "maxItems": 2 }, "minItems": 3, "maxItems": 4096 },
                    "void_loops_xy_m": { "type": "array", "maxItems": 64, "items": { "type": "array", "items": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 2, "maxItems": 2 }, "minItems": 3, "maxItems": 4096 } },
                    "start_xy_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 2, "maxItems": 2 },
                    "end_xy_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 2, "maxItems": 2 },
                    "style": { "type": "string", "enum": ["ThinLines", "MediumLines", "WideLines", "HiddenLines", "Centerline", "Demolished"] },
                    "line_weight": { "type": "integer", "minimum": 1, "maximum": 16 },
                    "color": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "minItems": 3, "maxItems": 3 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_analytical_model",
            description: "Lists or authors Structural Analytical Model entities (nodes with supports/springs, 1D members with end releases, ASCE/Eurocode load cases, and point/line structural loads) with live equilibrium load resultants and 1-step Undo/Redo (list: Viewer+; create: Editor+, Structure workset).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "kind": { "type": "string", "enum": ["node", "member", "load_case", "structural_load"] },
                    "position_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 3, "maxItems": 3 },
                    "support": { "type": "string", "enum": ["Free", "Pinned", "Fixed", "RollerX", "RollerY", "RollerZ", "Spring"] },
                    "translational_stiffness_kn_per_m": { "type": "array", "items": { "type": "number", "minimum": 0.0, "maximum": 1.0e12 }, "minItems": 3, "maxItems": 3 },
                    "physical_element_id": { "type": "integer", "minimum": 1 },
                    "start_node_id": { "type": "integer", "minimum": 1 },
                    "end_node_id": { "type": "integer", "minimum": 1 },
                    "section_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "area_cm2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0e12 },
                    "ix_cm4": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0e12 },
                    "iy_cm4": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0e12 },
                    "elastic_modulus_mpa": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0e12 },
                    "start_release": { "type": "string", "enum": ["Fixed", "Pinned", "MomentY", "MomentZ"] },
                    "end_release": { "type": "string", "enum": ["Fixed", "Pinned", "MomentY", "MomentZ"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "category": { "type": "string", "enum": ["Dead", "Live", "Wind", "Snow", "Seismic", "Temperature", "RoofLive"] },
                    "load_factor": { "type": "number", "minimum": 0.0, "maximum": 100.0 },
                    "load_case_id": { "type": "integer", "minimum": 1 },
                    "target_id": { "type": "integer", "minimum": 1 },
                    "load_kind": { "type": "string", "enum": ["PointLoad", "LineLoad"] },
                    "force_kn": { "type": "array", "items": { "type": "number", "minimum": -1.0e9, "maximum": 1.0e9 }, "minItems": 3, "maxItems": 3 },
                    "moment_knm": { "type": "array", "items": { "type": "number", "minimum": -1.0e9, "maximum": 1.0e9 }, "minItems": 3, "maxItems": 3 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_electrical_circuits",
            description: "Lists Electrical Panel Schedules (with NEC 80% continuous-load breaker checks) or creates Electrical Circuit Loads with 1-step Undo/Redo (list: Viewer+; create: Editor+, MEP workset).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "system_id": { "type": "integer", "minimum": 1 },
                    "panel_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "circuit_number": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "voltage_v": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                    "phases": { "type": "integer", "enum": [1, 3] },
                    "power_factor": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 },
                    "apparent_load_va": { "type": "number", "minimum": 0.0, "maximum": 1.0e9 },
                    "demand_factor": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 },
                    "breaker_rating_a": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                    "wire_size_awg": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_family_formulas",
            description: "Lists, evaluates (topological DAG + constraint checks), or creates Parametric Family Formulas and Constraints with 1-step Undo/Redo (list/evaluate: Viewer+; create: Editor+, Architecture workset).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "evaluate", "create"] },
                    "kind": { "type": "string", "enum": ["formula", "constraint"] },
                    "parameter_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "expression": { "type": "string", "minLength": 1, "maxLength": 1024 },
                    "unit_label": { "type": "string", "maxLength": 64 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "constraint_kind": { "type": "string", "enum": ["DimensionLock", "AlignmentLock", "EqualityChain", "MinMaxBound"] },
                    "target_element_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": 256 },
                    "min_value": { "type": "number" },
                    "max_value": { "type": "number" },
                    "locked_value": { "type": "number" },
                    "locked": { "type": "boolean" },
                    "base_values": { "type": "object", "maxProperties": 1024, "additionalProperties": { "type": "number" } }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_sheet_details",
            description: "Lists Detail Components, Custom Title Blocks & the live Drawing List, or places a Detail Component / binds a Custom Title Block to a sheet with 1-step Undo/Redo (list: Viewer+; create: Editor+, Architecture workset).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "kind": { "type": "string", "enum": ["detail_component", "title_block"] },
                    "family_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "type_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "view_id": { "type": "integer", "minimum": 1 },
                    "origin_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 2, "maxItems": 2 },
                    "width_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": MAX_COORD_M },
                    "height_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": MAX_COORD_M },
                    "rotation_deg": { "type": "number", "minimum": -MAX_YAW_DEG, "maximum": MAX_YAW_DEG },
                    "mirrored": { "type": "boolean" },
                    "draw_order": { "type": "integer" },
                    "sheet_id": { "type": "integer", "minimum": 1 },
                    "paper_size": { "type": "string", "enum": ["AnsiA", "AnsiB", "AnsiC", "AnsiD", "AnsiE", "ArchC", "ArchD", "ArchE", "IsoA4", "IsoA3", "IsoA2", "IsoA1", "IsoA0", "Custom"] },
                    "width_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000.0 },
                    "height_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000.0 },
                    "drawn_by": { "type": "string", "maxLength": 128 },
                    "checked_by": { "type": "string", "maxLength": 128 },
                    "designed_by": { "type": "string", "maxLength": 128 },
                    "approved_by": { "type": "string", "maxLength": 128 },
                    "issue_date": { "type": "string", "maxLength": 64 },
                    "project_number": { "type": "string", "maxLength": 64 },
                    "project_name": { "type": "string", "maxLength": 128 },
                    "client_name": { "type": "string", "maxLength": 128 },
                    "scale_label": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "custom_parameters": {
                        "type": "array",
                        "maxItems": 64,
                        "items": { "type": "array", "items": { "type": "string", "maxLength": 256 }, "minItems": 2, "maxItems": 2 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_scope_boxes",
            description: "List or create Revit-style 3D Scope Boxes (OST_VolumeOfInterest) with yaw rotation, view/datum assignment, and live OBB/AABB element containment audit (Viewer+ list, Editor+ create).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "min_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 3, "maxItems": 3 },
                    "max_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 3, "maxItems": 3 },
                    "yaw_deg": { "type": "number", "minimum": -MAX_YAW_DEG, "maximum": MAX_YAW_DEG },
                    "assigned_view_ids": { "type": "array", "maxItems": 256, "items": { "type": "integer", "minimum": 1 } },
                    "assigned_datum_ids": { "type": "array", "maxItems": 256, "items": { "type": "integer", "minimum": 1 } }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_shared_parameters",
            description: "List or author GUID-backed Revit Shared Parameter definitions, type-checked element parameter values, and Project Information metadata (Viewer+ list, Editor+ create).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "kind": { "type": "string", "enum": ["definition", "value", "project_info"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "group_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "data_type": { "type": "string", "enum": ["text", "length", "area", "volume", "number", "integer", "yes_no"] },
                    "binding": { "type": "string", "enum": ["instance", "type"] },
                    "categories": { "type": "array", "minItems": 1, "maxItems": 32, "items": { "type": "string", "minLength": 1, "maxLength": 64 } },
                    "guid": { "type": "string", "minLength": 36, "maxLength": 36 },
                    "user_modifiable": { "type": "boolean" },
                    "parameter_id": { "type": "integer", "minimum": 1 },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "value": { "type": "string", "minLength": 1, "maxLength": 512 },
                    "organization_name": { "type": "string", "maxLength": 128 },
                    "building_name": { "type": "string", "maxLength": 128 },
                    "project_number": { "type": "string", "maxLength": 64 },
                    "client_name": { "type": "string", "maxLength": 128 },
                    "project_status": { "type": "string", "maxLength": 64 },
                    "issue_date": { "type": "string", "maxLength": 64 },
                    "project_address": { "type": "string", "maxLength": 256 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_linked_models",
            description: "List or register Revit Linked Models (.rvt/.ifc/.dwg) with safe relative paths, positioning/reference type, and live Copy/Monitor level elevation drift alerts (Viewer+ list, Editor+ create).",
            min_role: Role::Viewer,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "source_path": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "format": { "type": "string", "enum": ["rvt", "ifc", "dwg"] },
                    "discipline": { "type": "string", "enum": ["architecture", "structure", "mep", "site", "coordination"] },
                    "positioning": { "type": "string", "enum": ["origin_to_origin", "shared_coordinates", "center_to_center"] },
                    "reference_type": { "type": "string", "enum": ["overlay", "attachment"] },
                    "loaded": { "type": "boolean" },
                    "offset_m": { "type": "array", "items": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }, "minItems": 3, "maxItems": 3 },
                    "rotation_deg": { "type": "number", "minimum": -MAX_YAW_DEG, "maximum": MAX_YAW_DEG },
                    "monitored_levels": {
                        "type": "array",
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["level_name", "elevation_m"],
                            "properties": {
                                "level_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "elevation_m": { "type": "number", "minimum": -MAX_COORD_M, "maximum": MAX_COORD_M }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_audit_building_code",
            description: "Run deterministic IBC 2024 & ADA 2010 building code and egress compliance checks on the live Studio model with optional SARIF 2.1.0 output (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "strict_metric_815mm": { "type": "boolean", "default": false },
                    "include_sarif": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_phase_filters",
            description: "List/evaluate Revit phased renovation filters (Viewer+) or create phase filters & assign element phase_created/phase_demolished (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "active_phase": { "type": "string" },
                    "filter_name": { "type": "string" },
                    "kind": { "type": "string", "enum": ["filter", "assign"] },
                    "name": { "type": "string" },
                    "new_display": { "type": "string", "enum": ["by_category", "overridden", "not_displayed"] },
                    "existing_display": { "type": "string", "enum": ["by_category", "overridden", "not_displayed"] },
                    "demolished_display": { "type": "string", "enum": ["by_category", "overridden", "not_displayed"] },
                    "temporary_display": { "type": "string", "enum": ["by_category", "overridden", "not_displayed"] },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "phase_created": { "type": "string" },
                    "phase_demolished": { "type": "string" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_materials",
            description: "List material library, fill/hatch patterns, and embodied-carbon rollups (Viewer+) or create materials/fill patterns and assign to elements (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create"] },
                    "kind": { "type": "string", "enum": ["material", "fill_pattern", "assign"] },
                    "name": { "type": "string" },
                    "target": { "type": "string", "enum": ["drafting", "model"] },
                    "angle_deg": { "type": "number" },
                    "line_spacing_mm": { "type": "number" },
                    "crosshatch_angle_deg": { "type": "number" },
                    "material_class": { "type": "string" },
                    "thermal_conductivity_w_mk": { "type": "number" },
                    "density_kg_m3": { "type": "number" },
                    "specific_heat_j_kgk": { "type": "number" },
                    "youngs_modulus_gpa": { "type": "number" },
                    "embodied_carbon_kgco2e_per_kg": { "type": "number" },
                    "appearance_hex": { "type": "string" },
                    "surface_pattern_id": { "type": "integer", "minimum": 1 },
                    "cut_pattern_id": { "type": "integer", "minimum": 1 },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "material_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_model_warnings",
            description: "Scan live Revit model warnings (duplicate overlaps, degenerate geometry, mark collisions, link drift, NEC overloads) (Viewer+) or acknowledge/resolve warnings (Editor+).",
            min_role: Role::Editor,
            annotations: mut_annotations(false, false),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "update"] },
                    "warning_key": { "type": "string" },
                    "status": { "type": "string", "enum": ["unresolved", "acknowledged", "resolved"] },
                    "resolution_note": { "type": "string" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_run_structural_code_check",
            description: "Run deterministic ACI 318-19 and/or Eurocode 2 structural member code checks (RC beams & tied columns) on the live Studio model with optional Markdown report (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "design_code": { "type": "string", "enum": ["ec2", "aci318", "both"], "default": "both" },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_solve_mep_network",
            description: "Run pressurized pipe network hydraulics (EPANET 2.2 Todini-Pilati GGA) and ASHRAE Ch. 21 equal-friction HVAC duct tree sizing on the live Studio model or custom network inputs (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mode": { "type": "string", "enum": ["model", "custom"], "default": "model" },
                    "reservoir_head_m": { "type": "number", "default": 35.0 },
                    "target_friction_pa_m": { "type": "number", "default": 0.8 },
                    "pipe_network": { "type": "object" },
                    "duct_segments": { "type": "array" },
                    "duct_options": { "type": "object" },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_run_4d_evm_schedule",
            description: "Run 4D/5D Critical Path Method (PDM) scheduling, daily cashflow S-curve generation, and PMI/EIA-748 Earned Value Management (PV/EV/AC/SPI/CPI/EAC) on the live Studio model or custom schedule activities (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_name": { "type": "string" },
                    "cci": { "type": "number", "default": 1.0 },
                    "activities": { "type": "array" },
                    "dependencies": { "type": "array" },
                    "data_date": { "type": "number" },
                    "progress": { "type": "array" },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_run_structural_fea",
            description: "Run 3D direct-stiffness structural FEA (portal frames + flat shells, RCM + skyline LDL^T, optional geometric-stiffness P-Delta and subspace modal eigenvalues) on the live Studio model (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "saf_snap_tol_m": { "type": "number", "default": 0.25 },
                    "saf_support_type": { "type": "string", "enum": ["Rigid", "Pinned", "Hinged"], "default": "Rigid" },
                    "beam_udl_kn_m": { "type": "number", "default": 12.0 },
                    "self_weight_factor": { "type": "number", "default": 1.35 },
                    "slab_pressure_kpa": { "type": "number", "default": 0.0 },
                    "nodal_loads": { "type": "array" },
                    "p_delta": { "type": "boolean", "default": false },
                    "p_delta_max_iters": { "type": "integer", "default": 20 },
                    "p_delta_tol": { "type": "number", "default": 0.00001 },
                    "modal_modes": { "type": "integer", "default": 0 },
                    "lateral_x_kn": { "type": "number", "default": 0.0 },
                    "story_drift_limit": { "type": "number", "default": 0.02 },
                    "element_ids": { "type": "array", "items": { "type": "integer" } },
                    "include_surface_members": { "type": "boolean", "default": true },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_run_bem_daylight",
            description: "Run ISO 13790 / NYCECC 2020 / ASHRAE 90.1-2022 monthly thermal balance BEM and BRE/CIBSE split-flux Daylight Factor analysis on the live Studio model and optional custom rooms (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "preset": { "type": "string", "enum": ["nycecc_2020_zone4a", "ashrae_90_1_zone4a"], "default": "nycecc_2020_zone4a" },
                    "daylight_rooms": { "type": "array" },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_point_cloud",
            description: "Run deterministic voxel-downsampled SplitMix64 RANSAC + 3x3 Jacobi PCA plane extraction, USIBD LOA 10-50 deviation audit, and candidate RevCraft-Pipe DSL generation on ASCII XYZ/PTS or Base64 LAS 1.2-1.4 point clouds (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "format": { "type": "string", "enum": ["ascii_xyz", "las_base64"] },
                    "ascii_xyz": { "type": "string" },
                    "las_base64": { "type": "string" },
                    "seed": { "type": "integer", "minimum": 0 },
                    "voxel_size_m": { "type": "number", "exclusiveMinimum": 0.001, "maximum": 5.0 },
                    "dist_threshold_m": { "type": "number", "exclusiveMinimum": 0.0005, "maximum": 1.0 },
                    "iterations": { "type": "integer", "minimum": 1, "maximum": 2000 },
                    "min_inliers": { "type": "integer", "minimum": 3, "maximum": 100000 },
                    "max_planes": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "tolerance_mm": { "type": "number", "exclusiveMinimum": 0.1, "maximum": 500.0 },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_room_acoustics",
            description: "Compute 6-band octave (125 Hz-4 kHz) Sabine and Eyring-Norris RT60 with ISO 9613-1 air absorption (20 C, 50% RH), Schroeder frequency, single-band IEC 60268-16 MTF/STI estimate, and ANSI S12.60 / ISO 3382 compliance on live Studio rooms or custom enclosures (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: {
                let surface_item = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "area_m2"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1 },
                        "area_m2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                        "material": { "type": "string", "enum": ["concrete", "gypsum", "glass", "acoustic_tile", "carpet", "wood", "acoustic_panel"] },
                        "alpha_bands": {
                            "type": "array",
                            "minItems": 6,
                            "maxItems": 6,
                            "items": { "type": "number", "minimum": 0.0, "maximum": 0.99 }
                        }
                    }
                });
                let room_item = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "volume_m3", "surfaces"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1 },
                        "volume_m3": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                        "surfaces": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 64,
                            "items": surface_item
                        }
                    }
                });
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "mode": { "type": "string", "enum": ["model", "custom"] },
                        "use_type": { "type": "string", "enum": ["classroom", "conference", "open_office", "auditorium", "studio"], "default": "classroom" },
                        "background_noise_dba": { "type": "number", "minimum": 15.0, "maximum": 90.0 },
                        "speech_level_dba": { "type": "number", "minimum": 40.0, "maximum": 100.0 },
                        "ceiling_material": { "type": "string", "enum": ["concrete", "gypsum", "glass", "acoustic_tile", "carpet", "wood", "acoustic_panel"] },
                        "wall_material": { "type": "string", "enum": ["concrete", "gypsum", "glass", "acoustic_tile", "carpet", "wood", "acoustic_panel"] },
                        "floor_material": { "type": "string", "enum": ["concrete", "gypsum", "glass", "acoustic_tile", "carpet", "wood", "acoustic_panel"] },
                        "allow_baseline_fallback": { "type": "boolean", "default": false },
                        "rooms": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 128,
                            "items": room_item
                        },
                        "include_markdown": { "type": "boolean", "default": false }
                    }
                })
            },
        },
        McpToolSpec {
            name: "revcraft_generate_rebar_bbs",
            description: "Generate a BS 8666:2020 Bar Bending Schedule (BBS) with Table 2 mandrel radii, Table 3 shape codes, 25 mm cut-length rounding, steel mass takeoff, and optional CSV/Markdown export from live Studio concrete elements (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "rounding_mode": { "type": "string", "enum": ["ceil25", "nearest25"], "default": "ceil25" },
                    "strict_bs8666": { "type": "boolean", "default": true },
                    "element_ids": { "type": "array", "minItems": 1, "maxItems": 2000, "items": { "type": "integer", "minimum": 1 } },
                    "include_csv": { "type": "boolean", "default": false },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_export_saf_xlsx",
            description: "Extract a SAF v2.1.0 Structural Analytical Format model from live Studio structural elements and export an 8-sheet SCIA/RFEM/ETABS-compatible .xlsx workbook (Base64) with node snapping and element isolation (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "saf_snap_tol_m": { "type": "number", "minimum": 0.01, "maximum": 2.0 },
                    "saf_support_type": { "type": "string", "enum": ["Rigid", "Pinned", "Hinged"], "default": "Rigid" },
                    "element_ids": { "type": "array", "minItems": 1, "maxItems": 2000, "items": { "type": "integer", "minimum": 1 } },
                    "include_surface_members": { "type": "boolean", "default": true },
                    "include_xlsx_base64": { "type": "boolean", "default": true },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_iso6946_thermal",
            description: "Compute ISO 6946 compound wall/roof/floor assembly thermal resistance (R_si, R_se, R-total SI/IP, U-value) and NYCECC 2020 / ASHRAE 90.1 Zone 4A compliance with optional Markdown report (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: {
                let layer_item = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "thickness_m"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "thickness_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 2.0 },
                        "conductivity_w_mk": { "type": "number", "exclusiveMinimum": 0.005, "maximum": 500.0 },
                        "r_value_m2kw": { "type": "number", "minimum": 0.0, "maximum": 50.0 }
                    }
                });
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["assembly_name", "layers"],
                    "properties": {
                        "assembly_name": { "type": "string", "minLength": 1, "maxLength": 256 },
                        "element_type": { "type": "string", "enum": ["wall", "roof", "floor"], "default": "wall" },
                        "heat_flow": { "type": "string", "enum": ["horizontal", "upward", "downward"], "default": "horizontal" },
                        "layers": { "type": "array", "minItems": 1, "maxItems": 64, "items": layer_item },
                        "include_markdown": { "type": "boolean", "default": false }
                    }
                })
            },
        },
        McpToolSpec {
            name: "revcraft_generate_hlr_section",
            description: "Generate ISO 128 orthographic Hidden-Line Removal (HLR) 2D elevation or section SVG 1.1 and Vector PDF 1.7 sheets from the live Studio BIM model (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "preset": { "type": "string", "enum": ["north", "south", "east", "west", "section-aa"], "default": "section-aa" },
                    "sheet_size": { "type": "string", "enum": ["ansi-d", "arch-d", "a1", "a3"], "default": "arch-d" },
                    "show_hidden": { "type": "boolean", "default": true },
                    "include_svg": { "type": "boolean", "default": true },
                    "include_pdf_base64": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc43_alignment",
            description: "Evaluate ISO 16739-1:2024 (IFC4X3_ADD2) horizontal/vertical infrastructure alignments with Gauss-Legendre Fresnel clothoids, parabolic profiles, linear placements, and optional IFC4X3 STEP export (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: {
                let hseg = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "length_m"],
                    "properties": {
                        "kind": { "type": "string", "enum": ["line", "circular_arc", "clothoid"] },
                        "length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                        "start_radius_m": { "type": "number", "minimum": -100000000.0, "maximum": 100000000.0 },
                        "end_radius_m": { "type": "number", "minimum": -100000000.0, "maximum": 100000000.0 }
                    }
                });
                let vseg = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "horizontal_length_m", "start_height_m", "start_gradient"],
                    "properties": {
                        "kind": { "type": "string", "enum": ["constant_gradient", "parabolic_arc"] },
                        "horizontal_length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                        "start_height_m": { "type": "number", "minimum": -100000.0, "maximum": 100000.0 },
                        "start_gradient": { "type": "number", "minimum": -1.0, "maximum": 1.0 },
                        "end_gradient": { "type": "number", "minimum": -1.0, "maximum": 1.0 }
                    }
                });
                let lp = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "station_m"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "station_m": { "type": "number", "minimum": -10000000.0, "maximum": 10000000.0 },
                        "offset_lateral_m": { "type": "number", "minimum": -1000.0, "maximum": 1000.0 },
                        "offset_vertical_m": { "type": "number", "minimum": -1000.0, "maximum": 1000.0 }
                    }
                });
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "horizontal_segments"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 256 },
                        "crs_epsg": { "type": "string", "minLength": 1, "maxLength": 64, "default": "EPSG:32618" },
                        "eastings": { "type": "number", "minimum": -1000000000.0, "maximum": 1000000000.0 },
                        "northings": { "type": "number", "minimum": -1000000000.0, "maximum": 1000000000.0 },
                        "orthogonal_height": { "type": "number", "minimum": -100000.0, "maximum": 100000.0 },
                        "start_station_m": { "type": "number", "minimum": -10000000.0, "maximum": 10000000.0 },
                        "start_azimuth_rad": { "type": "number", "minimum": -100.0, "maximum": 100.0 },
                        "sample_interval_m": { "type": "number", "exclusiveMinimum": 0.1, "maximum": 10000.0 },
                        "horizontal_segments": { "type": "array", "minItems": 1, "maxItems": 256, "items": hseg },
                        "vertical_segments": { "type": "array", "maxItems": 256, "items": vseg },
                        "linear_placements": { "type": "array", "maxItems": 512, "items": lp },
                        "include_ifc43_step": { "type": "boolean", "default": false },
                        "include_markdown": { "type": "boolean", "default": false }
                    }
                })
            },
        },
        McpToolSpec {
            name: "revcraft_analyze_parametric_solids",
            description: "Build and verify watertight parametric B-Rep solids for AISC W-shape steel members (with SectionProperties), sloped glazing curtain systems, or IBC 2024 multi-story stairs with railings (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string", "enum": ["w_shape", "sloped_glazing", "multi_story_stair"] },
                    "preset": { "type": "string", "enum": ["W14X90", "W18X50"] },
                    "length_m": { "type": "number", "exclusiveMinimum": 0.05, "maximum": 100.0 },
                    "depth_d_m": { "type": "number", "exclusiveMinimum": 0.05, "maximum": 3.0 },
                    "flange_width_bf_m": { "type": "number", "exclusiveMinimum": 0.05, "maximum": 2.0 },
                    "flange_thickness_tf_m": { "type": "number", "exclusiveMinimum": 0.002, "maximum": 0.2 },
                    "web_thickness_tw_m": { "type": "number", "exclusiveMinimum": 0.002, "maximum": 0.2 },
                    "span_u_m": { "type": "number", "exclusiveMinimum": 0.3, "maximum": 100.0 },
                    "slant_v_m": { "type": "number", "exclusiveMinimum": 0.3, "maximum": 100.0 },
                    "slope_deg": { "type": "number", "minimum": 0.0, "maximum": 85.0 },
                    "max_spacing_u_m": { "type": "number", "exclusiveMinimum": 0.2, "maximum": 10.0 },
                    "max_spacing_v_m": { "type": "number", "exclusiveMinimum": 0.2, "maximum": 10.0 },
                    "topology": { "type": "string", "enum": ["straight", "l_shape", "u_shape"] },
                    "width_m": { "type": "number", "exclusiveMinimum": 0.6, "maximum": 6.0 },
                    "story_heights_m": { "type": "array", "minItems": 1, "maxItems": 40, "items": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 12.0 } },
                    "max_riser_m": { "type": "number", "exclusiveMinimum": 0.10, "maximum": 0.25 },
                    "tread_depth_m": { "type": "number", "exclusiveMinimum": 0.20, "maximum": 0.50 },
                    "include_railings": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_curved_wall",
            description: "Evaluate straight, 3-point circular arc, DXF-bulge arc, or cubic Bezier walls with exact arc length, adaptive <=2mm tessellation, radial opening cutouts, watertight 3D mesh invariants, and 2D footprint polygon (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "start", "end", "thickness_m", "height_m"],
                "properties": {
                    "kind": { "type": "string", "enum": ["line", "arc", "arc_bulge", "cubic_bezier"] },
                    "start": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "end": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "mid": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "bulge": { "type": "number", "minimum": -10.0, "maximum": 10.0 },
                    "c1": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "c2": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "thickness_m": { "type": "number", "exclusiveMinimum": 0.02, "maximum": 5.0 },
                    "base_z_m": { "type": "number", "minimum": -500.0, "maximum": 2000.0, "default": 0.0 },
                    "height_m": { "type": "number", "exclusiveMinimum": 0.1, "maximum": 100.0 },
                    "max_chord_err_m": { "type": "number", "minimum": 0.0005, "maximum": 0.05, "default": 0.002 },
                    "openings": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["s_min_m", "s_max_m", "z_min_m", "z_max_m"],
                            "properties": {
                                "s_min_m": { "type": "number", "minimum": 0.0 },
                                "s_max_m": { "type": "number", "exclusiveMinimum": 0.0 },
                                "z_min_m": { "type": "number", "minimum": -500.0, "maximum": 2100.0 },
                                "z_max_m": { "type": "number", "minimum": -500.0, "maximum": 2100.0 }
                            }
                        }
                    },
                    "include_footprint": { "type": "boolean", "default": true },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_solve_wall_joins",
            description: "Solve 2D mitered L-joins, acute bevel fallbacks, T-joins, and priority X-joins into disjoint CCW wall footprint polygons for the live Studio model or custom wall centerlines (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mode": { "type": "string", "enum": ["model", "custom"], "default": "model" },
                    "walls": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 512,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "start", "end", "thickness_m"],
                            "properties": {
                                "id": { "type": "integer", "minimum": 0 },
                                "start": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                                "end": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                                "thickness_m": { "type": "number", "exclusiveMinimum": 0.02, "maximum": 5.0 },
                                "priority": { "type": "integer", "minimum": 0, "maximum": 255, "default": 1 }
                            }
                        }
                    },
                    "snap_radius_m": { "type": "number", "minimum": 0.001, "maximum": 1.0, "default": 0.02 },
                    "max_miter_ratio": { "type": "number", "minimum": 1.0, "maximum": 20.0, "default": 4.0 },
                    "min_miter_angle_deg": { "type": "number", "minimum": 1.0, "maximum": 89.0, "default": 15.0 },
                    "include_polygons": { "type": "boolean", "default": true },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_sheet_svg",
            description: "Render a live architectural 2D floor plan SVG 1.1 sheet with cut-plane wall hatching, door swings, window glazing, grid bubbles, room tags, and titleblock (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "level_filter": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "include_svg": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_inspect_rvt_forensics",
            description: "Run clean-room OLE2 CFB binary forensics on the live Studio .rvt export or a base64 .rvt/.rfa payload: verifies D0 CF 11 E0 A1 B1 1A E1 signature, parses BasicFileInfo, checks RevitPreview4.0 PNG, and reports semantic stream coverage grades (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "source": { "type": "string", "enum": ["model", "rvt_base64"], "default": "model" },
                    "rvt_base64": { "type": "string", "minLength": 4, "maxLength": 22369624 },
                    "include_stream_list": { "type": "boolean", "default": true },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_rebar_cage",
            description: "Generate a 3D structural reinforced-concrete column/beam rebar cage with longitudinal bars, closed stirrups, concrete cover, steel mass & volumetric ratio, and watertight mesh invariants (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["p0", "p1", "width_b", "height_h"],
                "properties": {
                    "p0": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                    "p1": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                    "width_b": { "type": "number", "minimum": 0.15, "maximum": 5.0 },
                    "height_h": { "type": "number", "minimum": 0.15, "maximum": 5.0 },
                    "clear_cover_c": { "type": "number", "minimum": 0.015, "maximum": 0.25, "default": 0.04 },
                    "long_bar_dia": { "type": "number", "minimum": 0.008, "maximum": 0.060, "default": 0.020 },
                    "stirrup_dia": { "type": "number", "minimum": 0.006, "maximum": 0.025, "default": 0.010 },
                    "nx": { "type": "integer", "minimum": 2, "maximum": 20, "default": 3 },
                    "ny": { "type": "integer", "minimum": 2, "maximum": 20, "default": 3 },
                    "stirrup_spacing": { "type": "number", "minimum": 0.05, "maximum": 1.0, "default": 0.20 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_check_obb_clash",
            description: "Run exact 15-axis Separating Axis Theorem (SAT) 3D Oriented Bounding Box (OBB) hard-clash and clearance detection across rotated segments and axis-aligned elements (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["elements"],
                "properties": {
                    "clearance_m": { "type": "number", "minimum": 0.0, "maximum": 5.0, "default": 0.0 },
                    "include_clear_pairs": { "type": "boolean", "default": false },
                    "elements": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "kind"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "kind": { "type": "string", "enum": ["aabb", "segment"] },
                                "min": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                                "max": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                                "p0": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                                "p1": { "type": "array", "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }, "minItems": 3, "maxItems": 3 },
                                "width_m": { "type": "number", "minimum": 0.005, "maximum": 50.0 },
                                "height_m": { "type": "number", "minimum": 0.005, "maximum": 50.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_size_mep_segment",
            description: "Size an air duct or water pipe segment via ASHRAE / Darcy-Weisbach & Swamee-Jain friction factor: computes hydraulic/equivalent diameter, velocity, Reynolds number, flow regime, pressure drop (Pa/m & total Pa), and compliance (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["section_kind", "flow_m3_s"],
                "properties": {
                    "section_kind": { "type": "string", "enum": ["round", "rectangular"] },
                    "diameter_m": { "type": "number", "minimum": 0.01, "maximum": 5.0 },
                    "width_m": { "type": "number", "minimum": 0.02, "maximum": 5.0 },
                    "height_m": { "type": "number", "minimum": 0.02, "maximum": 5.0 },
                    "flow_m3_s": { "type": "number", "minimum": 0.0, "maximum": 500.0 },
                    "fluid": { "type": "string", "enum": ["air", "water"], "default": "air" },
                    "roughness_m": { "type": "number", "minimum": 0.0, "maximum": 0.05 },
                    "max_velocity_m_s": { "type": "number", "minimum": 0.1, "maximum": 100.0 },
                    "max_dp_pa_per_m": { "type": "number", "minimum": 0.01, "maximum": 50000.0 },
                    "length_m": { "type": "number", "minimum": 0.1, "maximum": 5000.0, "default": 10.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_compute_csi_qto",
            description: "Compute a deterministic CSI MasterFormat Quantity Takeoff (Divisions 03-23) and AACE Class 5 cost estimate with Construction Cost Index (CCI) scaling and optional CSV/Markdown reports on the live Studio model (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "cci": { "type": "number", "minimum": 0.1, "maximum": 10.0, "default": 1.0 },
                    "include_csv": { "type": "boolean", "default": false },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_solve_family_formulas",
            description: "Resolve a Revit-style parametric family formula dependency DAG with cycle detection and optional final expression evaluation (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "values": {
                        "type": "object",
                        "additionalProperties": { "type": "number" },
                        "maxProperties": 128
                    },
                    "formulas": {
                        "type": "object",
                        "additionalProperties": { "type": "string", "minLength": 1, "maxLength": 512 },
                        "maxProperties": 128
                    },
                    "eval_expr": { "type": "string", "minLength": 1, "maxLength": 512 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_extract_saf_model",
            description: "Extract a SAF v2.1.0 structural analytical frame (nodes, curve/surface members, point supports, load cases) from the live Studio BIM model with optional CSV bundle and Markdown summary (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "snap_tol_m": { "type": "number", "minimum": 0.001, "maximum": 0.50, "default": 0.05 },
                    "support_type": { "type": "string", "enum": ["Pinned", "Rigid", "Roller"], "default": "Pinned" },
                    "include_csv_bundle": { "type": "boolean", "default": false },
                    "include_markdown": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_polygon_2d",
            description: "Compute signed/unsigned area, winding, perimeter, bounding box, exact shoelace centroid, batch point-in-polygon tests, and optional watertight 3D prism extrusion invariants for a 2D polygon (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["vertices"],
                "properties": {
                    "vertices": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 256,
                        "items": {
                            "type": "array",
                            "minItems": 2,
                            "maxItems": 2,
                            "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                        }
                    },
                    "query_points": {
                        "type": "array",
                        "maxItems": 256,
                        "items": {
                            "type": "array",
                            "minItems": 2,
                            "maxItems": 2,
                            "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                        }
                    },
                    "extrude_height_m": { "type": "number", "minimum": 0.01, "maximum": 500.0 },
                    "base_z_m": { "type": "number", "minimum": -500.0, "maximum": 2000.0, "default": 0.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_transform_map_coordinates",
            description: "Transform 3D coordinates between local project space and projected geodetic map coordinates using ISO 16739-1 IfcMapConversion 2D Helmert rotation, scale, and orthogonal height (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["direction", "points"],
                "properties": {
                    "direction": { "type": "string", "enum": ["local_to_map", "map_to_local"] },
                    "crs_name": { "type": "string", "minLength": 1, "maxLength": 64, "default": "EPSG:32618" },
                    "eastings": { "type": "number", "minimum": -25000000.0, "maximum": 25000000.0, "default": 0.0 },
                    "northings": { "type": "number", "minimum": -25000000.0, "maximum": 25000000.0, "default": 0.0 },
                    "orthogonal_height": { "type": "number", "minimum": -10000.0, "maximum": 20000.0, "default": 0.0 },
                    "x_axis_abscissa": { "type": "number", "minimum": -1000.0, "maximum": 1000.0, "default": 1.0 },
                    "x_axis_ordinate": { "type": "number", "minimum": -1000.0, "maximum": 1000.0, "default": 0.0 },
                    "scale": { "type": "number", "minimum": 0.5, "maximum": 2.0, "default": 1.0 },
                    "points": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "items": {
                            "type": "array",
                            "minItems": 3,
                            "maxItems": 3,
                            "items": { "type": "number", "minimum": -25000000.0, "maximum": 25000000.0 }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_design_rc_member",
            description: "Run standalone Eurocode 2 (EN 1992-1-1:2004) and/or ACI 318-19 structural code design checks on a custom rectangular RC beam or short tied column (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["member_kind"],
                "properties": {
                    "member_kind": { "type": "string", "enum": ["beam", "column"] },
                    "design_code": { "type": "string", "enum": ["eurocode2", "aci318", "both"], "default": "both" },
                    "id": { "type": "string", "minLength": 1, "maxLength": 64, "default": "M-1" },
                    "b_mm": { "type": "number", "minimum": 100.0, "maximum": 5000.0, "default": 300.0 },
                    "h_mm": { "type": "number", "minimum": 150.0, "maximum": 5000.0, "default": 500.0 },
                    "span_mm": { "type": "number", "minimum": 500.0, "maximum": 40000.0, "default": 6000.0 },
                    "height_mm": { "type": "number", "minimum": 500.0, "maximum": 30000.0, "default": 3600.0 },
                    "cover_mm": { "type": "number", "minimum": 15.0, "maximum": 150.0, "default": 35.0 },
                    "f_ck_mpa": { "type": "number", "minimum": 12.0, "maximum": 100.0, "default": 30.0 },
                    "f_yk_mpa": { "type": "number", "minimum": 250.0, "maximum": 700.0, "default": 500.0 },
                    "main_bar_dia_mm": { "type": "number", "minimum": 6.0, "maximum": 50.0, "default": 20.0 },
                    "main_bar_count": { "type": "integer", "minimum": 1, "maximum": 64, "default": 4 },
                    "stirrup_dia_mm": { "type": "number", "minimum": 6.0, "maximum": 25.0, "default": 10.0 },
                    "stirrup_legs": { "type": "integer", "minimum": 1, "maximum": 8, "default": 2 },
                    "stirrup_spacing_mm": { "type": "number", "minimum": 50.0, "maximum": 600.0, "default": 150.0 },
                    "m_ed_knm": { "type": "number", "minimum": 0.0, "maximum": 50000.0 },
                    "v_ed_kn": { "type": "number", "minimum": 0.0, "maximum": 50000.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_calculate_rebar_shape",
            description: "Calculate BS 8666:2020 minimum mandrel diameter, scheduling radius, rounded cut length, and total steel mass for a parametric reinforcement shape code ('00': a_mm; '11'/'51'/'63'/'custom_seismic_135': a_mm+b_mm; '21': a_mm+b_mm+c_mm; '99': custom_length_mm or a_mm) (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["bar_dia_mm", "shape_code", "a_mm"],
                "properties": {
                    "member": { "type": "string", "minLength": 1, "maxLength": 64, "default": "Member-1" },
                    "bar_mark": { "type": "string", "minLength": 1, "maxLength": 32, "default": "01" },
                    "steel_grade": { "type": "string", "enum": ["B500A", "B500B", "B500C"], "default": "B500B" },
                    "bar_dia_mm": { "type": "number", "minimum": 6.0, "maximum": 50.0 },
                    "no_of_members": { "type": "integer", "minimum": 1, "maximum": 10000, "default": 1 },
                    "no_in_each": { "type": "integer", "minimum": 1, "maximum": 10000, "default": 1 },
                    "shape_code": { "type": "string", "enum": ["00", "11", "21", "51", "63", "99", "custom_seismic_135"] },
                    "a_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "b_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "c_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "d_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "e_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "r_override_mm": { "type": "number", "minimum": 1.0, "maximum": 20000.0 },
                    "custom_length_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "seismic_hook_ext_mm": { "type": "number", "minimum": 0.0, "maximum": 20000.0 },
                    "rounding": { "type": "string", "enum": ["ceil25", "nearest25"], "default": "ceil25" },
                    "strict_bs8666": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_calculate_pipe_headloss",
            description: "Compute Darcy-Weisbach / Swamee-Jain / Hagen-Poiseuille hydraulic headloss, Reynolds number, flow regime, velocity, friction factor, and dh/dQ derivative across 1..=64 pipe segments (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["segments"],
                "properties": {
                    "segments": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "flow_l_s", "length_m", "diameter_mm"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "flow_l_s": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                                "length_m": { "type": "number", "minimum": 0.01, "maximum": 50000.0 },
                                "diameter_mm": { "type": "number", "minimum": 5.0, "maximum": 5000.0 },
                                "roughness_mm": { "type": "number", "minimum": 0.0, "maximum": 50.0, "default": 0.045 },
                                "minor_loss_k": { "type": "number", "minimum": 0.0, "maximum": 1000.0, "default": 0.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_envelope_transfer",
            description: "Compute EN ISO 52016-1 / ISO 13790 building envelope transmission (H_tr), ventilation (H_ve), thermal time constant, WWR, and NYCECC 2020 / ASHRAE 90.1 Zone 4A compliance (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["floor_area_m2", "volume_m3", "roof", "ground_floor", "net_walls", "glazing"],
                "properties": {
                    "preset": { "type": "string", "enum": ["nycecc2020_zone4a", "ashrae901_zone4a"], "default": "nycecc2020_zone4a" },
                    "floor_area_m2": { "type": "number", "minimum": 1.0, "maximum": 1000000.0 },
                    "volume_m3": { "type": "number", "minimum": 1.0, "maximum": 10000000.0 },
                    "roof": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["area_m2", "u_w_m2k"],
                        "properties": {
                            "area_m2": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                            "u_w_m2k": { "type": "number", "minimum": 0.01, "maximum": 15.0 }
                        }
                    },
                    "ground_floor": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["area_m2", "u_w_m2k"],
                        "properties": {
                            "area_m2": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                            "u_w_m2k": { "type": "number", "minimum": 0.01, "maximum": 15.0 }
                        }
                    },
                    "net_walls": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["area_m2", "u_w_m2k"],
                        "properties": {
                            "area_m2": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                            "u_w_m2k": { "type": "number", "minimum": 0.01, "maximum": 15.0 }
                        }
                    },
                    "glazing": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["area_m2", "u_w_m2k"],
                        "properties": {
                            "area_m2": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                            "u_w_m2k": { "type": "number", "minimum": 0.01, "maximum": 15.0 }
                        }
                    },
                    "bridges": {
                        "type": "array",
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["length_m", "psi_w_mk"],
                            "properties": {
                                "length_m": { "type": "number", "minimum": 0.0, "maximum": 100000.0 },
                                "psi_w_mk": { "type": "number", "minimum": 0.0, "maximum": 10.0 }
                            }
                        }
                    },
                    "ach_mech": { "type": "number", "minimum": 0.0, "maximum": 50.0, "default": 0.5 },
                    "eta_hr": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.70 },
                    "ach_inf": { "type": "number", "minimum": 0.0, "maximum": 20.0, "default": 0.15 },
                    "c_m_j_k": { "type": "number", "minimum": 1000.0, "maximum": 10000000000000.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_downsample_point_cloud",
            description: "Deterministic BTreeMap voxel-grid centroid downsampling of structured 3D point arrays or ASCII XYZ/PTS point clouds (provide exactly one of 'points' or 'ascii_xyz') (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["voxel_size_m"],
                "properties": {
                    "voxel_size_m": { "type": "number", "minimum": 0.001, "maximum": 100.0 },
                    "points": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 50000,
                        "items": {
                            "type": "array",
                            "minItems": 3,
                            "maxItems": 3,
                            "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 }
                        }
                    },
                    "ascii_xyz": { "type": "string", "minLength": 1, "maxLength": 393216 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_simulate_monthly_energy",
            description: "Run EN ISO 52016-1 / ISO 13790 monthly heating and cooling energy simulation using NYC Zone 4A preset or custom 1..=12 monthly climate inputs (climate_preset and months are mutually exclusive; defaults to nyc_zone4a), returning annual EUI (kWh/m2·yr and kBtu/ft2·yr), is_full_year, and nullable peak months (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: {
                let comp = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["area_m2", "u_w_m2k"],
                    "properties": {
                        "area_m2": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                        "u_w_m2k": { "type": "number", "minimum": 0.01, "maximum": 20.0 }
                    }
                });
                let bridge_item = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["length_m", "psi_w_mk"],
                    "properties": {
                        "length_m": { "type": "number", "minimum": 0.0, "maximum": 100000.0 },
                        "psi_w_mk": { "type": "number", "minimum": 0.0, "maximum": 10.0 }
                    }
                });
                let month_item = json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["month", "hours", "t_ext_c"],
                    "properties": {
                        "month": { "type": "integer", "minimum": 1, "maximum": 12 },
                        "hours": { "type": "number", "minimum": 1.0, "maximum": 744.0 },
                        "t_ext_c": { "type": "number", "minimum": -60.0, "maximum": 60.0 },
                        "q_sol_kwh": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0, "default": 0.0 },
                        "q_plug_kwh": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0, "default": 0.0 },
                        "q_light_kwh": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0, "default": 0.0 }
                    }
                });
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["floor_area_m2", "volume_m3", "roof", "ground_floor", "net_walls", "glazing"],
                    "properties": {
                        "climate_preset": { "type": "string", "enum": ["nyc_zone4a"], "default": "nyc_zone4a" },
                        "floor_area_m2": { "type": "number", "minimum": 1.0, "maximum": 1000000.0 },
                        "volume_m3": { "type": "number", "minimum": 1.0, "maximum": 10000000.0 },
                        "roof": comp,
                        "ground_floor": comp,
                        "net_walls": comp,
                        "glazing": comp,
                        "bridges": { "type": "array", "maxItems": 128, "items": bridge_item },
                        "ach_mech": { "type": "number", "minimum": 0.0, "maximum": 50.0, "default": 0.5 },
                        "eta_hr": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.70 },
                        "ach_inf": { "type": "number", "minimum": 0.0, "maximum": 20.0, "default": 0.15 },
                        "c_m_j_k": { "type": "number", "minimum": 1000.0, "maximum": 10000000000000.0 },
                        "phi_int_w_m2": { "type": "number", "minimum": 0.0, "maximum": 500.0, "default": 5.0 },
                        "t_set_heat_c": { "type": "number", "minimum": 5.0, "maximum": 35.0, "default": 20.0 },
                        "t_set_cool_c": { "type": "number", "minimum": 10.0, "maximum": 40.0, "default": 26.0 },
                        "cop_heat": { "type": "number", "minimum": 0.5, "maximum": 10.0, "default": 3.0 },
                        "cop_cool": { "type": "number", "minimum": 0.5, "maximum": 10.0, "default": 3.5 },
                        "months": { "type": "array", "minItems": 1, "maxItems": 12, "items": month_item }
                    }
                })
            },
        },
        McpToolSpec {
            name: "revcraft_calculate_duct_equivalence",
            description: "Calculate ASHRAE Fundamentals Huebscher rectangular-to-round equivalent duct diameter, hydraulic diameter, 4:1 aspect ratio compliance, area, perimeter, and optional air velocity for 1..=64 ducts (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ducts"],
                "properties": {
                    "ducts": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "width_mm", "height_mm"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "width_mm": { "type": "number", "minimum": 25.0, "maximum": 5000.0 },
                                "height_mm": { "type": "number", "minimum": 25.0, "maximum": 5000.0 },
                                "airflow_m3_s": { "type": "number", "minimum": 0.0, "maximum": 500.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_resolve_arc_3pt",
            description: "Resolve exact 2D 3-point circular arc geometry (center, radius, sweep, arc length, chord, DXF bulge, CCW orientation) with optional curved wall left/right plan face sampling (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["start", "mid", "end"],
                "properties": {
                    "start": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                    "mid": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                    "end": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                    "thickness_m": { "type": "number", "minimum": 0.01, "maximum": 5.0 },
                    "max_chord_err_m": { "type": "number", "minimum": 0.001, "maximum": 1.0, "default": 0.02 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_guid",
            description: "Generate deterministic 22-character buildingSMART IFC4/IFC4X3 Base64 GlobalIds (with hyphenated lowercase 36-char UUIDs) and/or validate & decode candidate IFC GlobalIds. Provide at least one entry in 'items' (requires 'doc_guid') or 'validate_guids' (empty strings are evaluated and reported as valid: false; omit 'doc_guid' when 'items' is empty) (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "anyOf": [
                    { "required": ["items"], "properties": { "items": { "minItems": 1 } } },
                    { "required": ["validate_guids"], "properties": { "validate_guids": { "minItems": 1 } } }
                ],
                "dependentRequired": {
                    "items": ["doc_guid"]
                },
                "properties": {
                    "doc_guid": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "items": {
                        "type": "array",
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["tag", "element_id"],
                            "properties": {
                                "tag": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "element_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 }
                            }
                        }
                    },
                    "validate_guids": {
                        "type": "array",
                        "maxItems": 128,
                        "items": { "type": "string", "maxLength": 64 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_compute_grid_stations",
            description: "Compute curtain wall / facade parametric gridline stations and bay widths using Revit-style 'fixed_number' (requires 'count', rejects 'spacing_m'), 'maximum_spacing' (requires 'spacing_m', rejects 'count'), or 'fixed_distance' (requires 'spacing_m', rejects 'count') layouts; 'count' and 'spacing_m' are mutually exclusive (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["span_m", "layout"],
                "allOf": [
                    {
                        "if": { "properties": { "layout": { "const": "fixed_number" } } },
                        "then": { "required": ["count"], "not": { "required": ["spacing_m"] } }
                    },
                    {
                        "if": { "properties": { "layout": { "enum": ["maximum_spacing", "fixed_distance"] } } },
                        "then": { "required": ["spacing_m"], "not": { "required": ["count"] } }
                    }
                ],
                "properties": {
                    "span_m": { "type": "number", "minimum": 0.05, "maximum": 10000.0 },
                    "layout": { "type": "string", "enum": ["fixed_number", "maximum_spacing", "fixed_distance"] },
                    "count": { "type": "integer", "minimum": 1, "maximum": 512 },
                    "spacing_m": { "type": "number", "minimum": 0.05, "maximum": 1000.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_analyze_mep_topology",
            description: "Analyze undirected MEP system connectivity graph (connected components, orphan members, cycle detection, tree check, and sum of per-edge flow_l_s attributes) for 1..=256 unique members and 0..=512 edges; rejects self-loops, duplicate/parallel/antiparallel edges, and non-member endpoints (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["system_id", "name", "member_ids"],
                "properties": {
                    "system_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "member_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 }
                    },
                    "edges": {
                        "type": "array",
                        "maxItems": 512,
                        "default": [],
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["from_element_id", "to_element_id"],
                            "properties": {
                                "from_element_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                                "to_element_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                                "flow_l_s": { "type": "number", "minimum": 0.0, "maximum": 100000.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_compute_dimension_chain",
            description: "Compute exact 3D projected chain dimension segment distances (m & mm), cumulative stations, total span, and Revit EQ equal-spacing compliance along a non-zero measurement axis; points_m must advance strictly monotonically along direction (signed consecutive projection > 1e-6 m) (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["direction", "points_m"],
                "properties": {
                    "direction": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 3,
                        "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 }
                    },
                    "points_m": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 128,
                        "items": {
                            "type": "array",
                            "minItems": 3,
                            "maxItems": 3,
                            "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 }
                        }
                    },
                    "eq_tolerance_m": { "type": "number", "minimum": 0.000001, "maximum": 1.0, "default": 0.001 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_calculate_daylight_factor",
            description: "Calculate BRE / CIBSE LG10 / BS 8206-2 split-flux Average Daylight Factor (DF_avg %), mean surface reflectance, daylight band, and CIBSE 2% office compliance across 1..=64 rooms (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["rooms"],
                "properties": {
                    "rooms": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["room_name", "width_m", "depth_m", "height_m"],
                            "properties": {
                                "room_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "width_m": { "type": "number", "minimum": 0.1, "maximum": 500.0 },
                                "depth_m": { "type": "number", "minimum": 0.1, "maximum": 500.0 },
                                "height_m": { "type": "number", "minimum": 0.1, "maximum": 100.0 },
                                "r_ceiling": { "type": "number", "minimum": 0.0, "maximum": 0.99, "default": 0.70 },
                                "r_wall": { "type": "number", "minimum": 0.0, "maximum": 0.99, "default": 0.50 },
                                "r_floor": { "type": "number", "minimum": 0.0, "maximum": 0.99, "default": 0.20 },
                                "windows": {
                                    "type": "array",
                                    "maxItems": 64,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["net_area_m2"],
                                        "properties": {
                                            "net_area_m2": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                                            "t_vis": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.70 },
                                            "sky_angle_deg": { "type": "number", "minimum": 0.0, "maximum": 90.0, "default": 70.0 },
                                            "maintenance_factor": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.85 },
                                            "reflectance": { "type": "number", "minimum": 0.0, "maximum": 0.99, "default": 0.10 }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_solve_pdm_evm",
            description: "Solve a 4D/5D Precedence Diagram Method (PDM) Critical Path schedule (FS/SS/FF/SF + lags, Total/Free Float, cycle detection) and optional PMI PMBOK / ANSI EIA-748 Earned Value Management (EVM) snapshot (PV, EV, AC, SPI, CPI, EAC, ETC, VAC, TCPI) (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["project_name", "activities"],
                "dependentRequired": { "progress": ["data_date"] },
                "properties": {
                    "project_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "activities": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "name", "duration_days"],
                            "allOf": [{
                                "if": { "properties": { "is_milestone": { "const": true } }, "required": ["is_milestone"] },
                                "then": { "properties": { "duration_days": { "const": 0.0 } } }
                            }],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "csi_code": { "type": "string", "minLength": 1, "maxLength": 32 },
                                "duration_days": { "type": "number", "minimum": 0.0, "maximum": 3650.0 },
                                "budget_cost": { "type": "number", "minimum": 0.0, "maximum": 1000000000000.0, "default": 0.0 },
                                "is_milestone": { "type": "boolean", "default": false },
                                "assigned_element_ids": {
                                    "type": "array",
                                    "maxItems": 64,
                                    "items": { "type": "string", "minLength": 1, "maxLength": 64 }
                                }
                            }
                        }
                    },
                    "dependencies": {
                        "type": "array",
                        "maxItems": 1024,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["predecessor", "successor", "dep_type"],
                            "properties": {
                                "predecessor": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "successor": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "dep_type": { "type": "string", "enum": ["FS", "SS", "FF", "SF", "FINISH_START", "START_START", "FINISH_FINISH", "START_FINISH"] },
                                "lag_days": { "type": "number", "minimum": -365.0, "maximum": 3650.0, "default": 0.0 }
                            }
                        }
                    },
                    "data_date": { "type": "number", "minimum": 0.0, "maximum": 36500.0 },
                    "progress": {
                        "type": "array",
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "actual_pct", "actual_cost"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "actual_pct": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                "actual_cost": { "type": "number", "minimum": 0.0, "maximum": 1000000000000.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_intersect_lines_2d",
            description: "Batch-compute exact 2D infinite-line and segment intersections for 1..=128 segment pairs, returning intersection coordinates (x, y), parametric coordinates (t, u), and segment_intersect / line_intersect_only / parallel classifications (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["pairs"],
                "properties": {
                    "pairs": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "a_start", "a_end", "b_start", "b_end"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "a_start": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                                "a_end": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                                "b_start": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                                "b_end": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } }
                            }
                        }
                    },
                    "parallel_eps": { "type": "number", "minimum": 1e-12, "maximum": 0.01, "default": 1e-9 },
                    "segment_tol": { "type": "number", "minimum": 0.0, "maximum": 0.01, "default": 1e-9 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_quantity_set",
            description: "Generate ISO 10303-21 STEP entities for an IFC4 / IFC4X3 IfcElementQuantity (Qto_*BaseQuantities) and IfcRelDefinesByProperties with deterministic 22-char IFC GlobalIds, enforcing UniqueQuantityNames, WR22 >= 0.0, and IFC4X3-only IFCQUANTITYNUMBER (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ifc_schema", "doc_guid", "element_id", "element_step_ref", "qto_name", "quantities"],
                "allOf": [{
                    "if": { "properties": { "ifc_schema": { "const": "IFC4" } } },
                    "then": {
                        "properties": {
                            "quantities": {
                                "items": {
                                    "properties": {
                                        "kind": { "enum": ["length", "area", "volume", "weight", "time", "count"] }
                                    }
                                }
                            }
                        }
                    }
                }],
                "properties": {
                    "ifc_schema": { "type": "string", "enum": ["IFC4", "IFC4X3"] },
                    "doc_guid": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "element_id": { "type": "integer", "minimum": 1, "maximum": 4_294_967_295_u64 },
                    "element_step_ref": {
                        "type": "string",
                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                    },
                    "qto_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "method_of_measurement": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 1000000000, "default": 1000 },
                    "quantities": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "kind", "value"],
                            "properties": {
                                "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["length", "area", "volume", "weight", "time", "count", "number"] },
                                "value": { "type": "number", "minimum": 0.0, "maximum": 1000000000000.0 },
                                "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "formula": { "type": "string", "minLength": 1, "maxLength": 128 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_compute_w_shape_section",
            description: "Compute AISC / Eurocode 3 wide-flange W-shape steel section properties (area, Ix, Iy, Sx, Sy, plastic modulus Zx, rx, ry, flange/web slenderness, and kg/m steel mass) for 1..=64 sections (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["sections"],
                "properties": {
                    "sections": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "depth_d_m", "flange_width_bf_m", "flange_thickness_tf_m", "web_thickness_tw_m"],
                            "properties": {
                                "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "depth_d_m": { "type": "number", "minimum": 0.01, "maximum": 5.0 },
                                "flange_width_bf_m": { "type": "number", "minimum": 0.01, "maximum": 3.0 },
                                "flange_thickness_tf_m": { "type": "number", "minimum": 0.001, "maximum": 0.5 },
                                "web_thickness_tw_m": { "type": "number", "minimum": 0.001, "maximum": 0.5 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_size_ashrae_duct_tree",
            description: "Size a multi-branch HVAC duct tree (1..=64 segments) using the ASHRAE Equal-Friction method with velocity caps, returning round & rectangular duct sizes, critical index run, fan static/total pressure, and path pressure summaries (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["segments"],
                "properties": {
                    "target_friction_pa_m": { "type": "number", "minimum": 0.05, "maximum": 50.0 },
                    "terminal_static_pa": { "type": "number", "minimum": 0.0, "maximum": 2000.0 },
                    "max_main_velocity_m_s": { "type": "number", "minimum": 0.5, "maximum": 40.0 },
                    "max_branch_velocity_m_s": { "type": "number", "minimum": 0.5, "maximum": 30.0 },
                    "roughness_m": { "type": "number", "minimum": 0.000001, "maximum": 0.05 },
                    "increment_mm": { "type": "number", "minimum": 1.0, "maximum": 200.0 },
                    "segments": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "is_main", "airflow_m3_s", "length_m"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "parent": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "is_main": { "type": "boolean" },
                                "airflow_m3_s": { "type": "number", "minimum": 0.0001, "maximum": 500.0 },
                                "length_m": { "type": "number", "minimum": 0.01, "maximum": 5000.0 },
                                "sum_c": { "type": "number", "minimum": 0.0, "maximum": 100.0 },
                                "aspect_ratio": { "type": "number", "minimum": 1.0, "maximum": 4.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_solve_pipe_network",
            description: "Solve a looped or branched hydronic pipe & pump network (1..=64 nodes, 1..=128 links) via the Todini-Pilati Global Gradient Algorithm (GGA), returning converged nodal heads, pipe flows, velocities, Reynolds numbers, and mass residuals (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["nodes", "links"],
                "properties": {
                    "max_iterations": { "type": "integer", "minimum": 1, "maximum": 500 },
                    "head_tol_m": { "type": "number", "minimum": 0.00000001, "maximum": 0.1 },
                    "nodes": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "kind"],
                            "allOf": [
                                {
                                    "if": { "properties": { "kind": { "const": "reservoir" } } },
                                    "then": {
                                        "required": ["fixed_head_m"],
                                        "not": { "anyOf": [{ "required": ["demand_m3_s"] }, { "required": ["elevation_m"] }] }
                                    }
                                },
                                {
                                    "if": { "properties": { "kind": { "const": "junction" } } },
                                    "then": { "not": { "required": ["fixed_head_m"] } }
                                }
                            ],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["reservoir", "junction"] },
                                "fixed_head_m": { "type": "number", "minimum": -1000.0, "maximum": 5000.0 },
                                "demand_m3_s": { "type": "number", "minimum": -10.0, "maximum": 10.0 },
                                "elevation_m": { "type": "number", "minimum": -1000.0, "maximum": 5000.0 }
                            }
                        }
                    },
                    "links": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "from", "to", "kind"],
                            "allOf": [
                                {
                                    "if": { "properties": { "kind": { "const": "pipe" } } },
                                    "then": {
                                        "required": ["length_m", "diameter_m"],
                                        "not": {
                                            "anyOf": [
                                                { "required": ["shutoff_head_m"] },
                                                { "required": ["resistance_r"] },
                                                { "required": ["exponent_n"] },
                                                { "required": ["speed_ratio"] }
                                            ]
                                        }
                                    }
                                },
                                {
                                    "if": { "properties": { "kind": { "const": "pump" } } },
                                    "then": {
                                        "required": ["shutoff_head_m", "resistance_r"],
                                        "not": {
                                            "anyOf": [
                                                { "required": ["length_m"] },
                                                { "required": ["diameter_m"] },
                                                { "required": ["roughness_m"] },
                                                { "required": ["minor_loss_k"] }
                                            ]
                                        }
                                    }
                                }
                            ],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "from": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "to": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["pipe", "pump"] },
                                "length_m": { "type": "number", "minimum": 0.01, "maximum": 50000.0 },
                                "diameter_m": { "type": "number", "minimum": 0.005, "maximum": 5.0 },
                                "roughness_m": { "type": "number", "minimum": 0.0000001, "maximum": 0.05 },
                                "minor_loss_k": { "type": "number", "minimum": 0.0, "maximum": 500.0 },
                                "shutoff_head_m": { "type": "number", "minimum": 0.1, "maximum": 1000.0 },
                                "resistance_r": { "type": "number", "minimum": 0.000001, "maximum": 1000000000.0 },
                                "exponent_n": { "type": "number", "minimum": 1.0, "maximum": 4.0 },
                                "speed_ratio": { "type": "number", "minimum": 0.1, "maximum": 2.0 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_property_set",
            description: "Generate ISO 10303-21 STEP entities for an IFC4 / IFC4X3 IfcPropertySet (Pset_*Common), IfcPropertySingleValue items, and IfcRelDefinesByProperties with deterministic GlobalIds, UniquePropertyNames, 10 typed IFC value wrappers, and \\X2\\/\\X4\\ non-ASCII escaping (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ifc_schema", "doc_guid", "element_id", "element_step_ref", "pset_name", "properties"],
                "properties": {
                    "ifc_schema": { "type": "string", "enum": ["IFC4", "IFC4X3"] },
                    "doc_guid": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "element_id": { "type": "integer", "minimum": 1, "maximum": 4_294_967_295_u64 },
                    "element_step_ref": {
                        "type": "string",
                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                    },
                    "pset_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 1000000000, "default": 1000 },
                    "properties": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "value_type"],
                            "allOf": [
                                {
                                    "if": { "properties": { "value_type": { "enum": ["label", "text", "identifier"] } } },
                                    "then": {
                                        "required": ["string_value"],
                                        "not": { "anyOf": [{ "required": ["bool_value"] }, { "required": ["integer_value"] }, { "required": ["number_value"] }] }
                                    }
                                },
                                {
                                    "if": { "properties": { "value_type": { "const": "boolean" } } },
                                    "then": {
                                        "required": ["bool_value"],
                                        "not": { "anyOf": [{ "required": ["string_value"] }, { "required": ["integer_value"] }, { "required": ["number_value"] }] }
                                    }
                                },
                                {
                                    "if": { "properties": { "value_type": { "const": "integer" } } },
                                    "then": {
                                        "required": ["integer_value"],
                                        "not": { "anyOf": [{ "required": ["string_value"] }, { "required": ["bool_value"] }, { "required": ["number_value"] }] }
                                    }
                                },
                                {
                                    "if": { "properties": { "value_type": { "enum": ["real", "length", "area", "volume", "thermal_transmittance"] } } },
                                    "then": {
                                        "required": ["number_value"],
                                        "not": { "anyOf": [{ "required": ["string_value"] }, { "required": ["bool_value"] }, { "required": ["integer_value"] }] }
                                    }
                                },
                                {
                                    "if": { "properties": { "value_type": { "enum": ["length", "area", "volume", "thermal_transmittance"] } } },
                                    "then": {
                                        "properties": { "number_value": { "minimum": 0.0 } }
                                    }
                                }
                            ],
                            "properties": {
                                "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "value_type": {
                                    "type": "string",
                                    "enum": ["label", "text", "identifier", "boolean", "integer", "real", "length", "area", "volume", "thermal_transmittance"]
                                },
                                "string_value": { "type": "string", "minLength": 1, "maxLength": 256 },
                                "bool_value": { "type": "boolean" },
                                "integer_value": { "type": "integer" },
                                "number_value": { "type": "number", "minimum": -1000000000000.0, "maximum": 1000000000000.0 },
                                "description": { "type": "string", "minLength": 1, "maxLength": 128 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_swept_solid",
            description: "Generate ISO 10303-21 STEP entities for an IFC4 / IFC4X3 IfcExtrudedAreaSolid (rectangle, circle, or i_shape .AREA. profile), IfcAxis2Placement3D, IfcDirection, IfcShapeRepresentation (SweptSolid), and IfcProductDefinitionShape enforcing SweptAreaType and ValidExtrusionDirection (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ifc_schema", "context_step_ref", "profile_kind", "depth_m"],
                "allOf": [
                    {
                        "if": { "required": ["profile_kind"], "properties": { "profile_kind": { "const": "rectangle" } } },
                        "then": {
                            "required": ["x_dim_m", "y_dim_m"],
                            "not": { "anyOf": [
                                { "required": ["radius_m"] },
                                { "required": ["overall_width_m"] },
                                { "required": ["overall_depth_m"] },
                                { "required": ["web_thickness_m"] },
                                { "required": ["flange_thickness_m"] }
                            ] }
                        }
                    },
                    {
                        "if": { "required": ["profile_kind"], "properties": { "profile_kind": { "const": "circle" } } },
                        "then": {
                            "required": ["radius_m"],
                            "not": { "anyOf": [
                                { "required": ["x_dim_m"] },
                                { "required": ["y_dim_m"] },
                                { "required": ["overall_width_m"] },
                                { "required": ["overall_depth_m"] },
                                { "required": ["web_thickness_m"] },
                                { "required": ["flange_thickness_m"] }
                            ] }
                        }
                    },
                    {
                        "if": { "required": ["profile_kind"], "properties": { "profile_kind": { "const": "i_shape" } } },
                        "then": {
                            "required": ["overall_width_m", "overall_depth_m", "web_thickness_m", "flange_thickness_m"],
                            "not": { "anyOf": [
                                { "required": ["x_dim_m"] },
                                { "required": ["y_dim_m"] },
                                { "required": ["radius_m"] }
                            ] }
                        }
                    }
                ],
                "properties": {
                    "ifc_schema": { "type": "string", "enum": ["IFC4", "IFC4X3"] },
                    "context_step_ref": {
                        "type": "string",
                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                    },
                    "profile_kind": { "type": "string", "enum": ["rectangle", "circle", "i_shape"] },
                    "profile_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "x_dim_m": { "type": "number", "minimum": 0.0001, "maximum": 500.0 },
                    "y_dim_m": { "type": "number", "minimum": 0.0001, "maximum": 500.0 },
                    "radius_m": { "type": "number", "minimum": 0.0001, "maximum": 250.0 },
                    "overall_width_m": { "type": "number", "minimum": 0.01, "maximum": 5.0 },
                    "overall_depth_m": { "type": "number", "minimum": 0.01, "maximum": 5.0 },
                    "web_thickness_m": { "type": "number", "minimum": 0.001, "maximum": 0.5 },
                    "flange_thickness_m": { "type": "number", "minimum": 0.001, "maximum": 0.5 },
                    "depth_m": { "type": "number", "minimum": 0.0001, "maximum": 1000.0 },
                    "origin_m": { "type": "array", "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 }, "minItems": 3, "maxItems": 3 },
                    "extrude_dir": { "type": "array", "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 }, "minItems": 3, "maxItems": 3 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 1000000000, "default": 1000 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_build_ifc_spatial_tree",
            description: "Build and validate an IFC4 / IFC4X3 spatial structure hierarchy (IfcProject -> IfcSite -> IfcBuilding/IfcFacility -> IfcBuildingStorey/IfcFacilityPart -> IfcSpace) with IfcRelAggregates, IfcRelContainedInSpatialStructure, and optional IfcRelReferencedInSpatialStructure enforcing WR41, NoDecomposition, and WR31 (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ifc_schema", "doc_guid", "nodes"],
                "allOf": [
                    {
                        "if": { "required": ["ifc_schema"], "properties": { "ifc_schema": { "const": "IFC4" } } },
                        "then": {
                            "properties": {
                                "nodes": {
                                    "items": {
                                        "properties": {
                                            "kind": { "enum": ["project", "site", "building", "storey", "space"] }
                                        }
                                    }
                                }
                            }
                        }
                    }
                ],
                "properties": {
                    "ifc_schema": { "type": "string", "enum": ["IFC4", "IFC4X3"] },
                    "doc_guid": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 1000000000, "default": 1000 },
                    "nodes": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "kind", "name"],
                            "allOf": [
                                {
                                    "if": { "properties": { "kind": { "const": "project" } } },
                                    "then": { "not": { "anyOf": [{ "required": ["parent"] }, { "required": ["elevation_m"] }] } }
                                },
                                {
                                    "if": { "properties": { "kind": { "enum": ["site", "building", "facility", "storey", "facility_part", "space"] } } },
                                    "then": { "required": ["parent"] }
                                },
                                {
                                    "if": { "properties": { "kind": { "enum": ["site", "building", "facility", "facility_part", "space"] } } },
                                    "then": { "not": { "required": ["elevation_m"] } }
                                }
                            ],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["project", "site", "building", "facility", "storey", "facility_part", "space"] },
                                "parent": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "elevation_m": { "type": "number", "minimum": -1000.0, "maximum": 5000.0 }
                            }
                        }
                    },
                    "containments": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["spatial_node_id", "element_step_refs"],
                            "properties": {
                                "spatial_node_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "element_step_refs": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 128,
                                    "uniqueItems": true,
                                    "items": {
                                        "type": "string",
                                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                                    }
                                }
                            }
                        }
                    },
                    "references": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["spatial_node_id", "element_step_refs"],
                            "properties": {
                                "spatial_node_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "element_step_refs": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 128,
                                    "uniqueItems": true,
                                    "items": {
                                        "type": "string",
                                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_opening_void",
            description: "Generate ISO 10303-21 STEP entities for the IFC4 / IFC4X3 opening/void/fill triad (IfcOpeningElement, IfcRelVoidsElement, optional IfcRelFillsElement with reversed Relating anchor, and optional IfcExtrudedAreaSolid opening prism) with deterministic GlobalIds (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ifc_schema", "doc_guid", "element_id", "host_step_ref", "opening_name"],
                "dependentRequired": {
                    "context_step_ref": ["width_m", "height_m", "depth_m"],
                    "width_m": ["context_step_ref", "height_m", "depth_m"],
                    "height_m": ["context_step_ref", "width_m", "depth_m"],
                    "depth_m": ["context_step_ref", "width_m", "height_m"]
                },
                "properties": {
                    "ifc_schema": { "type": "string", "enum": ["IFC4", "IFC4X3"] },
                    "doc_guid": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "element_id": { "type": "integer", "minimum": 1, "maximum": 4_294_967_295_u64 },
                    "host_step_ref": {
                        "type": "string",
                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                    },
                    "filling_step_ref": {
                        "type": "string",
                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                    },
                    "opening_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "tag": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "predefined_type": { "type": "string", "enum": ["opening", "recess"], "default": "opening" },
                    "context_step_ref": {
                        "type": "string",
                        "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                    },
                    "width_m": { "type": "number", "minimum": 0.05, "maximum": 100.0 },
                    "height_m": { "type": "number", "minimum": 0.05, "maximum": 100.0 },
                    "depth_m": { "type": "number", "minimum": 0.01, "maximum": 20.0 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 1000000000, "default": 1000 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_audit_ifc_step_fragment",
            description: "Audit an ISO 10303-21 STEP / IFC4 / IFC4X3 fragment (up to 256 KiB) for raw non-ASCII bytes, unclosed quotes, unbalanced parens, duplicate STEP IDs, dangling #refs, 22-char IFC GlobalId validity, and WR31 spatial-in-containment violations (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["step_text"],
                "properties": {
                    "step_text": { "type": "string", "minLength": 1, "maxLength": 262144 },
                    "external_refs": {
                        "type": "array",
                        "maxItems": 512,
                        "items": {
                            "type": "string",
                            "pattern": "^#([1-9][0-9]{0,8}|[1-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-5])$"
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_file_skeleton",
            description: "Generate a complete standalone ISO 10303-21 IFC4 or IFC4X3 STEP Physical File (.ifc) skeleton with HEADER, FILE_SCHEMA, IfcOwnerHistory, SI units, Model/Body geometric contexts, IfcProject, and optional default spatial hierarchy (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["project_name"],
                "properties": {
                    "schema": { "type": "string", "enum": ["IFC4", "IFC4X3", "IFC4X3_ADD2"] },
                    "project_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "project_description": { "type": "string", "maxLength": 128 },
                    "file_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "author_given_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "author_family_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "organization": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "application_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "application_version": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "application_id": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "timestamp_iso": { "type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}$" },
                    "creation_timestamp_unix": { "type": "integer", "minimum": 0, "maximum": 4102444800_i64 },
                    "length_unit": { "type": "string", "enum": ["metre", "millimetre"] },
                    "include_default_spatial_tree": { "type": "boolean" },
                    "site_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "building_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "storey_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "storey_elevation": { "type": "number", "minimum": -1000.0, "maximum": 10000.0 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 4294967195_u32 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_generate_ifc_building_element",
            description: "Generate an IFC4 or IFC4X3 concrete building element occurrence (IfcWall, IfcSlab, IfcBeam, IfcColumn, IfcDoor, IfcWindow, etc.) with validated PredefinedType, CorrectPredefinedType enforcement, optional matching *Type + IfcRelDefinesByType, and optional IfcRelContainedInSpatialStructure (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_class", "name"],
                "properties": {
                    "schema": { "type": "string", "enum": ["IFC4", "IFC4X3", "IFC4X3_ADD2"] },
                    "element_class": { "type": "string", "enum": ["IfcWall", "IfcSlab", "IfcBeam", "IfcColumn", "IfcMember", "IfcPlate", "IfcDoor", "IfcWindow", "IfcRoof", "IfcCovering", "IfcStair", "IfcRailing", "IfcFooting", "IfcBuildingElementProxy"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "description": { "type": "string", "maxLength": 128 },
                    "object_type": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "tag": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "predefined_type": { "type": "string", "minLength": 1, "maxLength": 48 },
                    "overall_height_m": { "type": "number", "minimum": 0.01, "maximum": 100.0 },
                    "overall_width_m": { "type": "number", "minimum": 0.01, "maximum": 100.0 },
                    "operation_type": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "user_defined_operation_type": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "partitioning_type": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "user_defined_partitioning_type": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "parameter_takes_precedence": { "type": "boolean" },
                    "create_type_object": { "type": "boolean" },
                    "type_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "owner_history_step_ref": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 },
                    "placement_step_ref": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 },
                    "representation_step_ref": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 },
                    "storey_step_ref": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 4294967275_u32 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_build_ifc_relationship",
            description: "Build a schema-valid IFC4/IFC4X3 objectified IfcRel* relationship (defines_by_type, defines_by_properties, associates_material, associates_classification, assigns_to_group, aggregates, nests, connects_elements, declares) with exact Relating/Related positional order and NoSelfReference enforcement (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["relationship_kind", "relating_step_ref", "related_step_refs"],
                "properties": {
                    "relationship_kind": { "type": "string", "enum": ["defines_by_type", "defines_by_properties", "associates_material", "associates_classification", "assigns_to_group", "aggregates", "nests", "connects_elements", "declares"] },
                    "relating_step_ref": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 },
                    "related_step_refs": { "type": "array", "minItems": 1, "maxItems": 128, "uniqueItems": true, "items": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 } },
                    "related_objects_type": { "type": "string", "enum": ["PRODUCT", "PROCESS", "CONTROL", "RESOURCE", "ACTOR", "GROUP", "PROJECT", "NOTDEFINED"] },
                    "name": { "type": "string", "maxLength": 64 },
                    "description": { "type": "string", "maxLength": 128 },
                    "owner_history_step_ref": { "type": "integer", "minimum": 1, "maximum": 4294967295_u32 },
                    "base_step_id": { "type": "integer", "minimum": 1, "maximum": 4294967285_u32 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_parse_ifc_entity_graph",
            description: "Run a conformant two-pass ISO 10303-21 IFC STEP parser that dispatches on FILE_SCHEMA, indexes all entities without resolving forward refs in pass 1, detects dangling #refs in pass 2, and computes INVERSE relationships (IsDefinedBy, IsTypedBy, ContainedInStructure, HasAssociations, IsDecomposedBy/Decomposes, HasOpenings/HasFillings) (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["step_text"],
                "properties": {
                    "step_text": { "type": "string", "minLength": 1, "maxLength": 262144 },
                    "max_entities": { "type": "integer", "minimum": 1, "maximum": 2000 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_validate_ifc_file",
            description: "Run the ordered 5-stage buildingSMART IFC validation pipeline on a STEP Physical File: Stage 1 stop-on-syntax STEP gate, Stage 2 schema & GlobalId compliance, Stage 3 normative rules (IfcProject, IfcUnitAssignment, dangling refs, WR31, NoRelatedTypeObject), Stage 4 advisory industry-practice warnings, and Stage 5 bSDD reported as disabled (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["step_text"],
                "properties": {
                    "step_text": { "type": "string", "minLength": 1, "maxLength": 262144 },
                    "expected_schema": { "type": "string", "enum": ["IFC2X3", "IFC4", "IFC4X3", "IFC4X3_ADD2"] }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_inspect_ifc_schema",
            description: "Inspect an IFC2X3 / IFC4 / IFC4X3_ADD2 entity's 4-layer architecture (Resource/Core/Interoperability/Domain), GlobalId inheritance (IfcRoot), abstract vs concrete status, schema availability, and optional IFC Ladder Principle downward/sideways/upward reference check (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["entity_name"],
                "properties": {
                    "entity_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "schema": { "type": "string", "enum": ["IFC2X3", "IFC4", "IFC4X3", "IFC4X3_ADD2"] },
                    "target_entity": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_simulate_crdt_merge",
            description: "Simulate a delta-CRDT join-semilattice merge with Hybrid Logical Clocks (HLC), commutativity & idempotency verification, cross-discipline geometric clash escalation, and Causal Stability Barrier tombstone GC eligibility (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["active_peers"],
                "properties": {
                    "active_peers": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 16,
                        "uniqueItems": true,
                        "items": { "type": "string", "minLength": 1, "maxLength": 64 }
                    },
                    "ack_vector": {
                        "type": "object",
                        "maxProperties": 16,
                        "propertyNames": { "minLength": 1, "maxLength": 64 },
                        "additionalProperties": {
                            "type": "object",
                            "maxProperties": 16,
                            "propertyNames": { "minLength": 1, "maxLength": 64 },
                            "additionalProperties": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "replica_a": {
                        "type": "array",
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["element_id", "discipline", "field", "physical_ms", "logical", "peer_id", "seq"],
                            "properties": {
                                "element_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "discipline": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "field": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "value": { "type": ["string", "null"], "maxLength": 512 },
                                "physical_ms": { "type": "integer", "minimum": 0 },
                                "logical": { "type": "integer", "minimum": 0, "maximum": 4294967295u64 },
                                "peer_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "seq": { "type": "integer", "minimum": 1 },
                                "is_geometry": { "type": "boolean" }
                            }
                        }
                    },
                    "replica_b": {
                        "type": "array",
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["element_id", "discipline", "field", "physical_ms", "logical", "peer_id", "seq"],
                            "properties": {
                                "element_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "discipline": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "field": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "value": { "type": ["string", "null"], "maxLength": 512 },
                                "physical_ms": { "type": "integer", "minimum": 0 },
                                "logical": { "type": "integer", "minimum": 0, "maximum": 4294967295u64 },
                                "peer_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "seq": { "type": "integer", "minimum": 1 },
                                "is_geometry": { "type": "boolean" }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_estimate_wasm_fuel_budget",
            description: "Estimate BIMCraft WASM plugin instruction fuel against wasmi's 20M instruction cap, enforce 1.25 MiB binary & zero-WASI guardrails, detect opt-level='z' OutOfFuel risks and duplicate category fetches, and compute explicit room-sampling truncation disclosure (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["host_queries"],
                "properties": {
                    "wasm_binary_bytes": { "type": "integer", "minimum": 0, "maximum": 100000000 },
                    "opt_level": { "type": "string", "enum": ["s", "z", "2", "3"] },
                    "wasi_imports": { "type": "integer", "minimum": 0, "maximum": 4294967295u64 },
                    "host_queries": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["kind", "estimated_json_bytes"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["inspect", "elements", "assets_full", "assets_brief"] },
                                "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "estimated_json_bytes": { "type": "integer", "minimum": 0, "maximum": 100000000 },
                                "element_count": { "type": "integer", "minimum": 0, "maximum": 10000000 }
                            }
                        }
                    },
                    "solver_steps": { "type": "integer", "minimum": 0, "maximum": 500000000 },
                    "room_total": { "type": "integer", "minimum": 0, "maximum": 100000 },
                    "room_limit": { "type": "integer", "minimum": 0, "maximum": 100000 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_run_revit_model_audit",
            description: "Run a deterministic Revit model quality audit over levels, views, sheets, elements, families (distinguishing without-instances from Revit-unused), links, and warnings with capped example IDs and suggested non-destructive fixes (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["project_name"],
                "properties": {
                    "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "levels": {
                        "type": "array",
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "name", "elevation_m"],
                            "properties": {
                                "id": { "type": "string", "maxLength": 128 },
                                "name": { "type": "string", "maxLength": 256 },
                                "elevation_m": { "type": "number", "minimum": -100000, "maximum": 100000 }
                            }
                        }
                    },
                    "views": {
                        "type": "array",
                        "maxItems": 2000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "name"],
                            "properties": {
                                "id": { "type": "string", "maxLength": 128 },
                                "name": { "type": "string", "maxLength": 256 },
                                "placed_on": { "type": "string", "maxLength": 256 }
                            }
                        }
                    },
                    "sheets": {
                        "type": "array",
                        "maxItems": 1000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "number", "title"],
                            "properties": {
                                "id": { "type": "string", "maxLength": 128 },
                                "number": { "type": "string", "maxLength": 128 },
                                "title": { "type": "string", "maxLength": 256 }
                            }
                        }
                    },
                    "elements": {
                        "type": "array",
                        "maxItems": 5000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "category"],
                            "properties": {
                                "id": { "type": "string", "maxLength": 128 },
                                "category": { "type": "string", "maxLength": 256 },
                                "type_name": { "type": "string", "maxLength": 256 },
                                "level": { "type": "string", "maxLength": 256 },
                                "mark": { "type": "string", "maxLength": 128 },
                                "area_m2": { "type": "number" },
                                "placed": { "type": "boolean" },
                                "parameters": {
                                    "type": "object",
                                    "maxProperties": 64,
                                    "additionalProperties": { "type": "string", "maxLength": 512 }
                                }
                            }
                        }
                    },
                    "families": {
                        "type": "array",
                        "maxItems": 2000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "instance_count"],
                            "properties": {
                                "name": { "type": "string", "maxLength": 256 },
                                "instance_count": { "type": "integer", "minimum": 0 },
                                "revit_says_unused": { "type": "boolean" }
                            }
                        }
                    },
                    "links": {
                        "type": "array",
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "loaded", "pinned"],
                            "properties": {
                                "name": { "type": "string", "maxLength": 256 },
                                "loaded": { "type": "boolean" },
                                "pinned": { "type": "boolean" },
                                "mirrored": { "type": "boolean" },
                                "path_type": { "type": "string", "maxLength": 128 }
                            }
                        }
                    },
                    "warnings": {
                        "type": "array",
                        "maxItems": 2000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["severity", "description"],
                            "properties": {
                                "severity": { "type": "string", "enum": ["error", "warning", "info"] },
                                "description": { "type": "string", "maxLength": 1024 },
                                "element_ids": {
                                    "type": "array",
                                    "maxItems": 256,
                                    "items": { "type": "string", "maxLength": 128 }
                                }
                            }
                        }
                    },
                    "required_parameters": {
                        "type": "array",
                        "maxItems": 64,
                        "items": { "type": "string", "maxLength": 256 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_preview_parameter_bulk_edit",
            description: "Dry-run preview and validation planner for Revit bulk parameter edits supporting constant/sequential modes, storage-type validation, type-level parameter targeting, Mark collision detection, and 200-element chunking above 500 targets (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["parameter_name", "storage_type", "mode", "elements"],
                "properties": {
                    "parameter_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "storage_type": { "type": "string", "enum": ["text", "number", "yes_no", "element_id"] },
                    "is_type_parameter": { "type": "boolean" },
                    "filter": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "category": { "type": "string", "maxLength": 256 },
                            "level": { "type": "string", "maxLength": 256 },
                            "type_name": { "type": "string", "maxLength": 256 },
                            "current_value": { "type": "string", "maxLength": 512 },
                            "name_contains": { "type": "string", "maxLength": 256 }
                        }
                    },
                    "mode": { "type": "string", "enum": ["constant", "sequential"] },
                    "value": { "type": "string", "maxLength": 512 },
                    "prefix": { "type": "string", "maxLength": 128 },
                    "start": { "type": "integer" },
                    "step": { "type": "integer" },
                    "elements": {
                        "type": "array",
                        "maxItems": 5000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "category"],
                            "properties": {
                                "id": { "type": "string", "maxLength": 128 },
                                "category": { "type": "string", "maxLength": 256 },
                                "level": { "type": "string", "maxLength": 256 },
                                "type_id": { "type": "string", "maxLength": 128 },
                                "type_name": { "type": "string", "maxLength": 256 },
                                "current_value": { "type": "string", "maxLength": 512 },
                                "read_only": { "type": "boolean" }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_export_revit_schedule",
            description: "Format Revit schedule rows into a 40-row-capped Markdown table and RFC 4180 CSV, compute unit-consistent numeric column totals, audit blank/zero/duplicate cells, and cross-check row count against model elements (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["schedule_name", "headers", "rows"],
                "properties": {
                    "schedule_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "headers": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "string", "maxLength": 256 }
                    },
                    "rows": {
                        "type": "array",
                        "maxItems": 5000,
                        "items": {
                            "type": "array",
                            "maxItems": 64,
                            "items": { "type": "string", "maxLength": 1024 }
                        }
                    },
                    "mark_column": { "type": "string", "maxLength": 256 },
                    "model_element_count": { "type": "integer", "minimum": 0, "maximum": 10000000 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_plan_walls_from_description",
            description: "Generate a deterministic straight-wall Revit layout plan (rectangle, l_shape, u_shape, or explicit segments) with unit normalization to meters, closed-loop & self-intersection validation, total length, and shoelace enclosed area (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["shape", "unit", "height"],
                "properties": {
                    "shape": { "type": "string", "enum": ["rectangle", "l_shape", "u_shape", "segments"] },
                    "unit": { "type": "string", "enum": ["mm", "cm", "m", "ft", "in"] },
                    "width": { "type": "number", "exclusiveMinimum": 0 },
                    "depth": { "type": "number", "exclusiveMinimum": 0 },
                    "wing_width": { "type": "number", "exclusiveMinimum": 0 },
                    "wing_depth": { "type": "number", "exclusiveMinimum": 0 },
                    "height": { "type": "number", "exclusiveMinimum": 0, "maximum": 100000 },
                    "thickness": { "type": "number", "exclusiveMinimum": 0, "maximum": 5000 },
                    "origin_x": { "type": "number" },
                    "origin_y": { "type": "number" },
                    "level": { "type": "string", "maxLength": 256 },
                    "wall_type": { "type": "string", "maxLength": 256 },
                    "segments": {
                        "type": "array",
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["start", "end"],
                            "properties": {
                                "start": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } },
                                "end": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } }
                            }
                        }
                    },
                    "has_curved_walls": { "type": "boolean" },
                    "has_openings": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_run_revit_quantity_takeoff",
            description: "Run a deterministic Revit quantity takeoff with explicit unit conversion (m|mm|ft), demolished/nested/non-primary-option exclusions, grouped type/level/material rollups, missing-measure warnings, linked-model disclosures, and optional schedule cross-check (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["project_name", "units", "group_by", "measure", "elements"],
                "properties": {
                    "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "units": { "type": "string", "enum": ["m", "mm", "ft"] },
                    "group_by": { "type": "string", "enum": ["type", "level", "material"] },
                    "measure": { "type": "string", "enum": ["count", "length", "area", "volume"] },
                    "categories": {
                        "type": "array",
                        "maxItems": 64,
                        "items": { "type": "string", "minLength": 1, "maxLength": 256 }
                    },
                    "levels": {
                        "type": "array",
                        "maxItems": 64,
                        "items": { "type": "string", "minLength": 1, "maxLength": 256 }
                    },
                    "elements": {
                        "type": "array",
                        "maxItems": 5000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "category"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "category": { "type": "string", "minLength": 1, "maxLength": 256 },
                                "family": { "type": "string", "maxLength": 256 },
                                "type_name": { "type": "string", "maxLength": 256 },
                                "level": { "type": "string", "maxLength": 256 },
                                "material": { "type": "string", "maxLength": 256 },
                                "length_m": { "type": "number", "minimum": 0, "maximum": 1000000000 },
                                "area_m2": { "type": "number", "minimum": 0, "maximum": 1000000000 },
                                "volume_m3": { "type": "number", "minimum": 0, "maximum": 1000000000 },
                                "demolished": { "type": "boolean" },
                                "nested": { "type": "boolean" },
                                "non_primary_design_option": { "type": "boolean" }
                            }
                        }
                    },
                    "linked_models": {
                        "type": "array",
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "element_count"],
                            "properties": {
                                "name": { "type": "string", "minLength": 1, "maxLength": 256 },
                                "element_count": { "type": "integer", "minimum": 0, "maximum": 10000000 }
                            }
                        }
                    },
                    "schedule_cross_check": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["schedule_name", "row_count"],
                        "properties": {
                            "schedule_name": { "type": "string", "minLength": 1, "maxLength": 256 },
                            "row_count": { "type": "integer", "minimum": 0, "maximum": 10000000 }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_evaluate_room_rt60_sti",
            description: "Evaluate 6-octave-band (125 Hz–4 kHz) room acoustics RT60 using Sabine and Eyring-Norris with ISO 9613-1 air absorption, automatic Eyring selection at alpha_bar >= 0.25, C80/D50 clarity, 6-band simplified IEC 60268-16 STI approximation, and ANSI S12.60 / ISO 3382-3 / conference room compliance (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["room_name", "volume_m3", "surfaces"],
                "properties": {
                    "room_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "volume_m3": { "type": "number", "minimum": 1, "maximum": 1000000 },
                    "space_standard": {
                        "type": "string",
                        "enum": ["ansi_s12_60_classroom", "iso_3382_3_open_office", "conference_room"]
                    },
                    "snr_db": { "type": "number", "minimum": -15, "maximum": 45 },
                    "surfaces": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "area_m2", "alpha_bands"],
                            "properties": {
                                "name": { "type": "string", "minLength": 1, "maxLength": 256 },
                                "area_m2": { "type": "number", "exclusiveMinimum": 0, "maximum": 1000000 },
                                "alpha_bands": {
                                    "type": "array",
                                    "minItems": 6,
                                    "maxItems": 6,
                                    "items": { "type": "number", "minimum": 0, "maximum": 1 }
                                }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_audit_ifc43_alignment_rebar",
            description: "Audit an IFC4X3_ADD2 STEP fragment for CRS/MapConversion georeferencing, IfcAlignment horizontal/vertical/cant nesting, mandatory zero-length terminator segments, IfcLinearPlacement chain completeness, and 14-slot IfcReinforcingBar positional schema compliance (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["step_text"],
                "properties": {
                    "step_text": { "type": "string", "minLength": 1, "maxLength": 262144 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_grade_rvt_stream_forensics",
            description: "Grade clean-room Autodesk Revit (.rvt/.rfa) MS-CFB v3/v4 binary container forensics, 65,249-byte checksum-paged ECC depaging math, zlib/LZ4 framing classification, Episode GUID & 32/64-bit ElementId width detection, ElemTable density, and weighted semantic stream coverage grade (Viewer+, read-only).",
            min_role: Role::Viewer,
            annotations: ro_annotations(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["file_name", "major_version", "sector_shift", "streams"],
                "properties": {
                    "file_name": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "cfb_magic_hex": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "major_version": { "type": "integer", "minimum": 0, "maximum": 65535 },
                    "sector_shift": { "type": "integer", "minimum": 0, "maximum": 32 },
                    "episode_guid_hex": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "sample_element_id": { "type": "integer", "minimum": -9223372036854775808_i64, "maximum": 9223372036854775807_i64 },
                    "elem_table": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["record_count", "payload_bytes"],
                        "properties": {
                            "record_count": { "type": "integer", "minimum": 0, "maximum": 100000000 },
                            "payload_bytes": { "type": "integer", "minimum": 0, "maximum": 17179869184_i64 }
                        }
                    },
                    "streams": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "raw_bytes"],
                            "properties": {
                                "name": { "type": "string", "minLength": 1, "maxLength": 256 },
                                "raw_bytes": { "type": "integer", "minimum": 0, "maximum": 17179869184_i64 },
                                "header_hex": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "parsed_format_year": { "type": "boolean" },
                                "parsed_revit_build": { "type": "boolean" },
                                "semantic_records_parsed": { "type": "integer", "minimum": 0, "maximum": 100000000 },
                                "gstep_marker_count": { "type": "integer", "minimum": 0, "maximum": 100000000 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_plan_wasmi_plugin_fuel_budget",
            description: "Plan and audit a wasmi WebAssembly plugin against the 20M instruction cap, 1.25 MiB binary limit, zero-WASI constraint, opt-level='z' OutOfFuel trap, brief-mode flag, duplicate category fetches, and explicit pagination truncation disclosures.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["plugin_name", "wasm_bytes", "opt_level", "categories"],
                "properties": {
                    "plugin_name": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "wasm_bytes": { "type": "integer", "minimum": 1, "maximum": 100000000 },
                    "opt_level": { "type": "string", "enum": ["0", "1", "2", "3", "s", "z", "wasm-opt-os", "wasm-opt-oz"] },
                    "wasi_import_count": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "uses_brief_mode": { "type": "boolean" },
                    "inspect_or_assets_calls": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "max_fuel_cap": { "type": "integer", "minimum": 100000, "maximum": 100000000 },
                    "categories": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["category", "total_elements", "page_limit", "pages_fetched"],
                            "properties": {
                                "category": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "total_elements": { "type": "integer", "minimum": 0, "maximum": 1000000 },
                                "page_limit": { "type": "integer", "minimum": 1, "maximum": 1000 },
                                "pages_fetched": { "type": "integer", "minimum": 1, "maximum": 100 },
                                "fetches_in_run": { "type": "integer", "minimum": 1, "maximum": 100 },
                                "params_per_element": { "type": "integer", "minimum": 0, "maximum": 200 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_audit_crdt_hlc_sync",
            description: "Audit distributed BIM CRDT worksharing sync: strict HLC (physical_ms, logical_counter, peer_id) LWW scalar register merges, Causal Stability Barrier tombstone GC eligibility, Git refs/revcraft/worksets/<peer> CAS updates, and cross-discipline 3D geometry conflict escalation.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["branch_name", "active_peers"],
                "properties": {
                    "branch_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "active_peers": { "type": "array", "minItems": 1, "maxItems": 64, "items": { "type": "string", "minLength": 1, "maxLength": 128 } },
                    "scalar_ops": {
                        "type": "array",
                        "maxItems": 2000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["element_id", "parameter", "value", "physical_ms", "logical_counter", "peer_id"],
                            "properties": {
                                "element_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "parameter": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "value": { "type": "string", "maxLength": 256 },
                                "physical_ms": { "type": "integer", "minimum": 0 },
                                "logical_counter": { "type": "integer", "minimum": 0 },
                                "peer_id": { "type": "string", "minLength": 1, "maxLength": 128 }
                            }
                        }
                    },
                    "tombstones": {
                        "type": "array",
                        "maxItems": 1000,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["element_id", "origin_peer", "origin_clock"],
                            "properties": {
                                "element_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "origin_peer": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "origin_clock": { "type": "integer", "minimum": 1 }
                            }
                        }
                    },
                    "peer_vector_clocks": {
                        "type": "object",
                        "maxProperties": 64,
                        "additionalProperties": {
                            "type": "object",
                            "maxProperties": 64,
                            "additionalProperties": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "ref_updates": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["peer_id", "ref_name", "old_oid", "new_oid"],
                            "properties": {
                                "peer_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "ref_name": { "type": "string", "minLength": 1, "maxLength": 256 },
                                "old_oid": { "type": "string", "minLength": 40, "maxLength": 40 },
                                "new_oid": { "type": "string", "minLength": 40, "maxLength": 40 },
                                "current_remote_oid": { "anyOf": [{ "type": "string", "minLength": 40, "maxLength": 40 }, { "type": "null" }] }
                            }
                        }
                    },
                    "geometry_edits": {
                        "type": "array",
                        "maxItems": 500,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["element_id", "discipline", "peer_id", "physical_ms", "logical_counter", "bbox_delta_mm"],
                            "properties": {
                                "element_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "discipline": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "peer_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                                "physical_ms": { "type": "integer", "minimum": 0 },
                                "logical_counter": { "type": "integer", "minimum": 0 },
                                "bbox_delta_mm": { "type": "number", "minimum": 0, "maximum": 10000000 }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_audit_stair_curtainwall_detail",
            description: "Audit IBC 2024 / ADA 2010 multi-story stair & railing compliance (riser/tread uniformity, Blondel 2R+T, headroom, landings, handrail extensions, guards/balusters) and sloped glazing / curtain wall orthonormal 3D framing, grid stations, zero-overlap transom/panel counts, and IFC4X3 mappings.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["project_name"],
                "anyOf": [{ "required": ["stair"] }, { "required": ["curtain_wall"] }],
                "properties": {
                    "project_name": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "stair": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": [
                            "occupancy_type", "riser_heights_mm", "tread_depths_mm", "clear_width_mm",
                            "headroom_mm", "flight_vertical_rise_mm", "landing_depth_mm",
                            "handrail_height_mm", "handrail_top_ext_mm", "handrail_bottom_ext_mm", "drop_height_mm"
                        ],
                        "properties": {
                            "occupancy_type": { "type": "string", "enum": ["commercial", "residential"] },
                            "occupant_load": { "type": "integer", "minimum": 0 },
                            "riser_heights_mm": { "type": "array", "minItems": 1, "maxItems": 200, "items": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 } },
                            "tread_depths_mm": { "type": "array", "minItems": 1, "maxItems": 200, "items": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 2000.0 } },
                            "clear_width_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 20000.0 },
                            "headroom_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 20000.0 },
                            "flight_vertical_rise_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 50000.0 },
                            "landing_depth_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 20000.0 },
                            "is_straight_run": { "type": "boolean" },
                            "handrail_height_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 5000.0 },
                            "handrail_top_ext_mm": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                            "handrail_bottom_ext_mm": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                            "drop_height_mm": { "type": "number", "minimum": 0.0, "maximum": 100000.0 },
                            "guard_height_mm": { "anyOf": [{ "type": "number", "exclusiveMinimum": 0.0, "maximum": 5000.0 }, { "type": "null" }] },
                            "baluster_clear_spacing_mm": { "anyOf": [{ "type": "number", "minimum": 0.0, "maximum": 2000.0 }, { "type": "null" }] },
                            "open_sided": { "type": "boolean" }
                        }
                    },
                    "curtain_wall": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["width_m", "slope_length_m", "tilt_deg", "u_layout_rule", "u_spacing_or_count", "v_layout_rule", "v_spacing_or_count"],
                        "properties": {
                            "width_m": { "type": "number", "minimum": 0.2, "maximum": 200.0 },
                            "slope_length_m": { "type": "number", "minimum": 0.2, "maximum": 200.0 },
                            "tilt_deg": { "type": "number", "minimum": 0.0, "maximum": 85.0 },
                            "azimuth_deg": { "type": "number", "minimum": 0.0, "maximum": 360.0 },
                            "u_layout_rule": { "type": "string", "enum": ["fixed_distance", "fixed_number", "maximum_spacing"] },
                            "u_spacing_or_count": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 399.0 },
                            "v_layout_rule": { "type": "string", "enum": ["fixed_distance", "fixed_number", "maximum_spacing"] },
                            "v_spacing_or_count": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 399.0 },
                            "mullion_width_mm": { "type": "number", "minimum": 10.0, "maximum": 300.0 },
                            "mullion_depth_mm": { "type": "number", "minimum": 20.0, "maximum": 500.0 },
                            "transom_height_mm": { "type": "number", "minimum": 10.0, "maximum": 300.0 },
                            "glass_thickness_mm": { "type": "number", "minimum": 4.0, "maximum": 60.0 },
                            "glazing_bite_mm": { "type": "number", "minimum": 0.0, "maximum": 50.0 }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_evaluate_bem_daylight_thermal",
            description: "Evaluate ISO 13790 / ISO 52016-1 building thermal balance & EUI (kWh/m²·yr and kBtu/ft²·yr), NYCECC 2020 / ASHRAE 90.1-2022 Climate Zone 4A envelope compliance (U-value, SHGC, 40% WWR), and BRE / CIBSE Split-Flux average daylight factor.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase48_bem_input_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_structural_code_design_saf",
            description: "Evaluates Eurocode 2 (EN 1992-1-1) or ACI 318-19 ULS flexure/shear/axial and SLS deflection checks for RC beams/columns plus Nemetschek SAF v2.1.0 workbook schema & formula-injection compliance.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase49_code_design_saf_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_fea_solver_benchmark",
            description: "Audits FEA skyline LDL^T DOF/memory caps (native vs wasm32) with Reverse Cuthill-McKee bandwidth reduction, closed-form analytical benchmarks (Euler-Bernoulli, Navier plate), and 3D SAF intermediate curve-member node splits.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase49_fea_solver_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_pointcloud_scan_to_bim",
            description: "Audits ASPRS LAS 1.2/1.4 headers (rejecting compressed LAZ), performs deterministic BTreeMap voxel downsampling and SplitMix64 RANSAC + 3x3 Jacobi PCA plane extraction, grades USIBD LOA 10-50, and synthesizes RevCraft-Pipe DSL statements.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase49_pointcloud_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_bim_4d5d_cost_schedule",
            description: "Runs Kahn-validated 4D CPM forward/backward pass (FS/SS/FF/SF + lags), 5D CSI MasterFormat net QTO with opening deductions, CCI scaling, AACE Class 1-5 cost accuracy bands, and Earned Value Management (SPI/CPI/EAC/TCPI).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase49_4d5d_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_mep_gga_duct",
            description: "Solves pressurized pipe networks using EPANET 2.2 Todini-Pilati Global Gradient Algorithm (3-regime Darcy-Weisbach, parabolic pumps, dense Cholesky) and sizes ASHRAE Ch. 21 equal-friction HVAC duct trees with Altshul-Tsal friction, Huebscher rectangular equivalence, and critical index run fan static pressure.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase50_mep_gga_duct_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_parametric_constraints",
            description: "Solves 2D/3D Revit-style parametric geometric constraints (Pin, Align, Offset, LockedDimension, EqualityChain, DimensionSize) using damped Gauss-Seidel projection with strict coordinate/size bounds and fail-closed conflict reporting.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase50_parametric_constraints_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_cloud_workshare_security",
            description: "Audits RevCraft Cloud Worksharing security invariants: HS256/RS256/ES256 JWT & OIDC claims, webhook/OIDC SSRF URL safety, ISO 19650 CDE submittal lifecycle & approver rules, and BCF 2.1/3.0 .bcfzip archive decompression/XXE/path-traversal guards.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase50_cloud_security_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_openbim_fabrication",
            description: "Audits OpenBIM COBie 2.4 10-sheet completeness & CSV formula-injection neutralization, AutoCAD DXF R12 (AC1009) compliance, fabrication spool cut-list mass/weld rollups, and Revit 4-state phased renovation volume/count deltas.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase50_openbim_fabrication_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_rvt_cfb_binary",
            description: "Audits clean-room .rvt/.rfa MS-CFB binary framing: BasicFileInfo CR/LF/NUL injection, 28B vs 40B ElemTable stride, 32 KiB page trailers, MS-DTYP mixed-endian EPIS GUID encoding, SI-to-internal-feet ParameterSet conversions, and .rfa PartAtom OmniClass/solid validation.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase51_rvt_cfb_binary_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_rvt_native_geometry",
            description: "Audits clean-room .rvt native geometry: release-accurate VerticalRegionsStructure compound layers (29B/37B/41B), GElement Transform3D orthonormality & world AABB + acyclic nested symbol depth <= 8, MEP connector bounds & pipe cylinder bbox padding, and beam/mullion aspect ratios.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase51_rvt_native_geometry_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_electrical_panel_steel",
            description: "Audits NEC 215.2 / 210.20 125% continuous-load electrical panel schedules (1-phase & 3-phase VA/amps, main breaker utilization, phase imbalance) and AISC 360-22 J3.6/J3.7 LRFD steel bolt-group shear-tension interaction & J2.4 fillet weld capacity.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase51_electrical_steel_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_studio_viewport_csp",
            description: "Audits RevCraft Studio 3D viewport security & geometry guardrails: zero-CDN strict CSP directives & forbidden DOM sinks, 192-bit CSPRNG SHA-256 WebSocket ticket caps, StudioSectionBox AABB clipping, and 15-axis rotated OBB/SAT clash classification.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase51_studio_viewport_csp_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_structural_foundation_geotech",
            description: "Audits isolated spread footings (kern eccentricity, Terzaghi/Meyerhof bearing, overturning/sliding FS, ACI 318-19 two-way punching & one-way beam shear) and pile-cap groups (Converse-Labarre efficiency, biaxial pile reaction envelope & uplift).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase52_foundation_geotech_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_fire_life_safety_egress",
            description: "Audits IBC 2024 Chapter 10 life-safety egress (Table 1004.5 occupant load, minimum exit count, sprinklered/unsprinklered stair & door width capacity, ADA clear width, diagonal exit separation, travel distance & common path) and Table 716.1(2) fire-barrier opening ratings.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase52_fire_life_safety_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_plumbing_sanitary_storm",
            description: "Audits IPC 2024 domestic water supply (Hunter WSFU peak demand, hot/cold velocity caps, residual fixture pressure), sanitary DWV drainage (Manning self-scouring velocity, Table 704.1 min slope, Table 710.1(1) DFU capacity), and Rational roof storm leader sizing.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase52_plumbing_sanitary_storm_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_lighting_photometric_ashrae",
            description: "Audits IESNA Lumen Method interior photometrics (Room Cavity Ratio, maintained average illuminance vs space targets, spacing-to-mounting-height ratio, luminaire efficacy) and ASHRAE 90.1-2022 Table 9.5.1 space-by-space Lighting Power Density with daylight control credits.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase52_lighting_photometric_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_seismic_wind_lateral",
            description: "Audits ASCE 7-22 Ch. 12 Seismic Equivalent Lateral Force (ELF) base shear, vertical story force distribution, and Table 12.12-1 inelastic drift limits, plus Ch. 26/27 Wind MWFRS velocity pressure, external pressure coefficients, base shear, and overturning moment.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase53_seismic_wind_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_embodied_carbon_lca",
            description: "Audits EN 15978 / ISO 14040 Whole-Building Life Cycle Assessment (WBLCA) upfront embodied carbon (A1-A3 product, A4 freight transport, A5 construction waste) against LETI 2030 upfront (A1-A5) targets (with RIBA 2030 A1-C4 whole-life reference) and optional LEED v4.1 10% baseline reduction with category hotspot rollups.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase53_embodied_carbon_lca_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_hvac_psychrometrics_load",
            description: "Audits ASHRAE Fundamentals Ch. 1 moist-air psychrometrics (saturation/partial vapor pressure, humidity ratio, enthalpy, dew point, Stull wet-bulb, ASHRAE 55 comfort) and ASHRAE 62.1-2022 Table 6-1 outdoor-air ventilation & sensible/latent cooling coil load.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase53_hvac_psychrometrics_load_schema(),
        },
        McpToolSpec {
            name: "revcraft_audit_vertical_transport_ada",
            description: "Audits CIBSE Guide D up-peak elevator traffic (highest reversal floor, probable stops, round-trip time, interval, 5-minute handling capacity) and ADA 2010 §405 accessible ramp slope/rise/width/landings/handrails plus Table 208.2 accessible & van parking counts.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: phase53_vertical_transport_ada_schema(),
        },
        McpToolSpec {
            name: "revcraft_reset_scene",
            description: "Resets the active RevCraft Studio scene to a clean blank project with a single base level, default phases, and seeded family catalog so a new building can be authored from scratch.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "base_level_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "base_level_elevation_m": { "type": "number", "minimum": -1000.0, "maximum": 10000.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_duplicate_elements",
            description: "Duplicates or creates a linear/stepped array of 1..=64 placed 3D elements with an (dx, dy, dz) offset and optional yaw rotation step, preserving curved/sloped/cantilevered geometry and material in a single atomic Undo step.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "offset_m"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "count": { "type": "integer", "minimum": 1, "maximum": 64, "default": 1 },
                    "offset_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 3,
                        "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                    },
                    "yaw_step_deg": { "type": "number", "minimum": -360.0, "maximum": 360.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_mirror_elements",
            description: "Mirrors 1..=64 placed 3D elements across an X-plane (axis='x', axis_offset_m), Y-plane (axis='y', axis_offset_m), or arbitrary 2D line (axis='line', requiring line_start_m and line_end_m at least 1e-4 m apart), Copy or Move in-place, reflecting yaw and arc_sagitta_m in a single atomic Undo step.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "axis"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "axis": { "type": "string", "enum": ["x", "y", "line"] },
                    "axis_offset_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0, "default": 0.0 },
                    "line_start_m": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 2,
                        "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                    },
                    "line_end_m": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 2,
                        "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                    },
                    "copy": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_batch_transform_elements",
            description: "Atomically transforms 1..=64 placed 3D elements in a single Undo step: rotates by rotate_deg around pivot_m (or auto group centroid) then translates by offset_m [dx, dy, dz].",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "offset_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 3,
                        "default": [0.0, 0.0, 0.0],
                        "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                    },
                    "rotate_deg": { "type": "number", "minimum": -360.0, "maximum": 360.0, "default": 0.0 },
                    "pivot_m": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 2,
                        "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_batch_delete_elements",
            description: "Atomically deletes 1..=64 placed 3D elements (checking workset leases and hosted rebar before mutating) with full cascade cleanup and 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_set_elements_pinned",
            description: "Pins or unpins 1..=64 placed 3D elements (Revit PN/UP). Pinned elements block destructive move, rotate, in-place mirror, resize, and delete operations while allowing non-destructive duplication and copy-mirror. 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "pinned"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "pinned": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_align_distribute_elements",
            description: "Aligns 2..=64 placed 3D elements (or 1..=64 to an optional reference_element_id, which may be pinned) along X/Y/Z min, max, or center, or evenly distributes 3..=64 elements along X/Y/Z between their fixed outer endpoints (Revit AL/EQ). 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "mode"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "mode": {
                        "type": "string",
                        "enum": [
                            "min_x", "max_x", "center_x",
                            "min_y", "max_y", "center_y",
                            "min_z", "max_z", "center_z",
                            "distribute_x", "distribute_y", "distribute_z"
                        ]
                    },
                    "reference_element_id": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional anchor element ID for align modes (omitted for distribute modes)."
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_match_type_properties",
            description: "Copies family type assignment, cost override, and optionally material (default true), level (default false), and cross-section width/height dimensions (default false) from a source element onto 1..=64 target elements while preserving each target's distinct Mark (Revit MA). 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["source_element_id", "target_element_ids"],
                "properties": {
                    "source_element_id": { "type": "integer", "minimum": 1 },
                    "target_element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "include_material": { "type": "boolean", "default": true },
                    "include_level": { "type": "boolean", "default": false },
                    "include_dimensions": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_split_element",
            description: "Splits a linear or planar BIM element (Wall, Beam, Duct, Pipe, Floor, Roof, Ceiling, Foundation, Railing, CurtainPanel) into two collinear segments at split_ratio (0.05..=0.95, default 0.5) with optional gap_m (0..=5.0), reassigning hosted openings to the right segment and blocking cuts through openings or pinned elements (Revit SL). 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_id"],
                "properties": {
                    "element_id": { "type": "integer", "minimum": 1 },
                    "split_ratio": { "type": "number", "minimum": 0.05, "maximum": 0.95, "default": 0.5 },
                    "gap_m": { "type": "number", "minimum": 0.0, "maximum": 5.0, "default": 0.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_offset_elements",
            description: "Offsets 1..=64 placed 3D elements perpendicular to each element's yaw normal by distance_m (-500..=500, non-zero), either creating offset copies (copy=true, default) or moving unpinned elements in-place (copy=false) (Revit OF). 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "distance_m"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "distance_m": { "type": "number", "minimum": -500.0, "maximum": 500.0, "not": { "const": 0 } },
                    "copy": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_model_group",
            description: "Creates or ungroups a named Revit-style Model Group (action='create' with 2..=64 element_ids and non-empty name, or action='ungroup' by group_id) (Revit GP/UG). 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "ungroup"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "element_ids": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 64,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "group_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_trim_extend_corner",
            description: "Trims or extends two intersecting linear elements (Wall, Beam, Duct, Pipe, Railing, CurtainPanel) to their exact 2D yaw-rotated corner intersection (Revit TR). Rejects parallel, vertically disjoint, pinned, grouped, or hosted-opening-truncating pairs. 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_a_id", "element_b_id"],
                "properties": {
                    "element_a_id": { "type": "integer", "minimum": 1 },
                    "element_b_id": { "type": "integer", "minimum": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_radial_array",
            description: "Creates a radial/polar array of 1..=64 placed 3D elements around a 2D center point (center_x_m, center_y_m) with total instance count 2..=36 and sweep total_angle_deg in [-360..-1] U [1..360] (Revit AR-R). Optional rotate_elements (default true) rotates each copy's yaw to follow the path. 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "center_x_m", "center_y_m", "count", "total_angle_deg"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "center_x_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "center_y_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "count": { "type": "integer", "minimum": 2, "maximum": 36 },
                    "total_angle_deg": { "type": "number", "minimum": -360.0, "maximum": 360.0, "not": { "const": 0 } },
                    "rotate_elements": { "type": "boolean", "default": true }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_scale_elements",
            description: "Scales 1..=64 placed 3D elements by factor in [0.1, 10.0] (not 1.0) around an optional explicit origin or selection centroid, in XY plan (default) or full 3D when scale_z=true (Revit RE). Rejects pinned or workset-locked elements. 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "factor"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "factor": { "type": "number", "minimum": 0.1, "maximum": 10.0, "not": { "const": 1.0 } },
                    "origin_x_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "origin_y_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "origin_z_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "scale_z": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_create_similar",
            description: "Creates a new placed 3D element cloning the source element's category, family type, dimensions, yaw, phase, and non-Mark parameters at (x_m, y_m) with optional overrides (Revit CS). 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["source_element_id", "x_m", "y_m"],
                "properties": {
                    "source_element_id": { "type": "integer", "minimum": 1 },
                    "x_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "y_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "z_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 },
                    "yaw_deg": { "type": "number", "minimum": -360.0, "maximum": 360.0 },
                    "length_x_m": { "type": "number", "minimum": 0.01, "maximum": 500.0 },
                    "width_y_m": { "type": "number", "minimum": 0.01, "maximum": 500.0 },
                    "height_z_m": { "type": "number", "minimum": 0.01, "maximum": 500.0 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 64 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_trim_extend_boundary",
            description: "Trims or extends 1..=64 linear elements (Wall, Beam, Duct, Pipe, Railing, CurtainPanel) to a single read-only boundary element (Revit TR-E). Supports keep_side='far' (default) or 'near', yaw-rotated axes, hosted-opening / pin / group / workset guards, and 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["boundary_element_id", "target_element_ids"],
                "properties": {
                    "boundary_element_id": { "type": "integer", "minimum": 1 },
                    "target_element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "keep_side": { "type": "string", "enum": ["far", "near"], "default": "far" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_element_visibility",
            description: "Controls view visibility for placed 3D elements: hide (EH), unhide (EU), isolate (HI), or reset (HR) with 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["hide", "unhide", "isolate", "reset"] },
                    "element_ids": {
                        "type": "array",
                        "minItems": 0,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_paste_aligned_levels",
            description: "Paste Aligned to Selected Levels: replicates 1..=64 placed 3D elements onto 1..=32 target levels with exact Z shift, hosted-opening host remapping, and 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "target_level_names"],
                "properties": {
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "target_level_names": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "uniqueItems": true,
                        "items": { "type": "string", "minLength": 1, "maxLength": 80 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_select_instances",
            description: "Select All Instances (SA) and filtered query: returns placed 3D element IDs matching a seed element (category/type/level/workset) or explicit filters, respecting view visibility.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "source_element_id": { "type": "integer", "minimum": 1 },
                    "match_type": { "type": "boolean", "default": false },
                    "match_level": { "type": "boolean", "default": false },
                    "match_workset": { "type": "boolean", "default": false },
                    "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "workset": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "type_id": { "type": "integer", "minimum": 1 },
                    "mark_contains": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "include_hidden": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_selection_set",
            description: "Manages named Saved Selection Sets (list, load, save, delete) with automatic delete pruning and 1-step Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "load", "save", "delete"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_override_element_graphics",
            description: "Revit Override Graphics in View by Element (EOD): apply, clear, or list per-element color (#RRGGBB), transparency (0-90%), halftone, and line weight (1-16) overrides with Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["apply", "clear", "list"] },
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "color_hex": { "type": "string", "pattern": "^#[0-9A-Fa-f]{6}$" },
                    "transparency_pct": { "type": "integer", "minimum": 0, "maximum": 90 },
                    "halftone": { "type": "boolean" },
                    "line_weight": { "type": "integer", "minimum": 1, "maximum": 16 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_selection_box_bx",
            description: "Revit Selection Box (BX): fit the 3D Section Box tightly around selected elements with configurable padding (0-50 m), inspect status, or clear with Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["fit", "clear", "status"] },
                    "element_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1 }
                    },
                    "padding_m": { "type": "number", "minimum": 0.0, "maximum": 50.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_view_filter",
            description: "Revit Rule-Based View Filters (VV/VG): upsert, delete, or list named visibility & graphic override rules matching category, level, workset, or mark substring with Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["upsert", "delete", "list"] },
                    "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "workset": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "mark_contains": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "color_hex": { "type": "string", "pattern": "^#[0-9A-Fa-f]{6}$" },
                    "transparency_pct": { "type": "integer", "minimum": 0, "maximum": 90 },
                    "halftone": { "type": "boolean" },
                    "visible": { "type": "boolean" },
                    "enabled": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_linear_array",
            description: "Revit Linear Array (AR — Move To 2nd or Move To Last): copy 1..=16 placed 3D elements count times (2..=32) along a 3D offset vector with unique marks, workset lease checks, and 1-step Undo/Redo.",
            min_role: Role::Editor,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["element_ids", "count", "offset_m"],
                "properties": {
                    "element_ids": { "type": "array", "minItems": 1, "maxItems": 16, "items": { "type": "integer", "minimum": 1 } },
                    "count": { "type": "integer", "minimum": 2, "maximum": 32 },
                    "offset_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "mode": { "type": "string", "enum": ["move_to_second", "move_to_last"] }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_tag_all_elements",
            description: "Revit Tag All Not Tagged (TG): batch-tag elements by category, level, or element_ids (skipping already-tagged unless overwrite_existing=true), delete a single tag, or list live element tags with Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["tag_all", "delete", "list"] },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "element_ids": { "type": "array", "minItems": 1, "maxItems": 64, "items": { "type": "integer", "minimum": 1 } },
                    "prefix": { "type": "string", "maxLength": 24 },
                    "leader_offset_m": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } },
                    "has_leader": { "type": "boolean" },
                    "overwrite_existing": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_measure_references",
            description: "Revit Measure Between Two References / Chain Distance (DI): read-only 3D distance, horizontal XY distance, delta-Z, bearing, AABB clear gap/overlap (for 2 elements), and optional closed polygon area/perimeter.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "element_ids": { "type": "array", "minItems": 2, "maxItems": 32, "items": { "type": "integer", "minimum": 1 } },
                    "points_m": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 32,
                        "items": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } }
                    },
                    "closed": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_spot_annotations",
            description: "Revit Spot Elevation (EL) & Spot Slope (SL) Annotations: create, delete, or list spot elevation and spot slope annotations attached to 3D elements or explicit 3D points with Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "spot_id": { "type": "integer", "minimum": 1 },
                    "kind": { "type": "string", "enum": ["elevation", "slope"] },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "point_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "to_point_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "reference": { "type": "string", "enum": ["top", "bottom", "center"] },
                    "datum_offset_m": { "type": "number" },
                    "label": { "type": "string", "minLength": 1, "maxLength": 128 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_revision_clouds",
            description: "Revit Revision Clouds & Issue Register: create, delete, or list numbered revision clouds with issue metadata, auto-fit element bounds or explicit 3D bounds, and Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "revision_id": { "type": "integer", "minimum": 1 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "issued_by": { "type": "string", "maxLength": 128 },
                    "issued_to": { "type": "string", "maxLength": 128 },
                    "issue_date": { "type": "string", "maxLength": 32 },
                    "status": { "type": "string", "enum": ["Open", "Issued", "Closed"] },
                    "element_ids": { "type": "array", "minItems": 1, "maxItems": 64, "items": { "type": "integer", "minimum": 1 } },
                    "min_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "max_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "padding_m": { "type": "number", "minimum": 0.0, "maximum": 50.0 }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_callout_views",
            description: "Revit Callout / Section / Detail Views: create, delete, or list named plan callouts, wall sections, building sections, and detail views with crop box bounds, drawing scale, live element count, and Undo/Redo.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "callout_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "view_kind": { "type": "string", "enum": ["plan_callout", "wall_section", "building_section", "detail"] },
                    "scale_denom": { "type": "integer", "minimum": 1, "maximum": 5000 },
                    "parent_view": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "min_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "max_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_reference_planes",
            description: "Manage named Revit Reference Planes (RP) with strength classification, optional Scope Box binding, pin state, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "reference_plane_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "start_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "end_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "strength": { "type": "string", "enum": ["strong_reference", "weak_reference", "not_a_reference", "center_left_right", "center_front_back"] },
                    "scope_box_id": { "type": "integer", "minimum": 1 },
                    "pinned": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_text_notes",
            description: "Manage view-anchored Revit Text Notes & Leader Callouts (TX) with multi-line text, optional host element attachment/pruning, alignment, bold styling, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "text_note_id": { "type": "integer", "minimum": 1 },
                    "text": { "type": "string", "minLength": 1, "maxLength": 512 },
                    "view_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "anchor_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "leader_end_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "text_size_mm": { "type": "number", "minimum": 1.0, "maximum": 50.0 },
                    "alignment": { "type": "string", "enum": ["left", "center", "right"] },
                    "bold": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_matchlines",
            description: "Manage Revit Matchlines & Dependent View Splits (ML) with left/right sheet references, live 2D side-split element counts, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "matchline_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "parent_view": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "left_sheet": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "right_sheet": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "start_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "end_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_filled_regions",
            description: "Manage Revit Filled Regions & Masking Regions (FR/MR) with 2D boundary polygons, shoelace area/perimeter, hatch patterns, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "filled_region_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "view_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "kind": { "type": "string", "enum": ["filled_region", "masking_region"] },
                    "pattern": { "type": "string", "enum": ["solid_fill", "diagonal_crosshatch", "concrete", "earth", "gypsum_plaster", "insulation", "masonry", "steel", "wood", "none"] },
                    "color_hex": { "type": "string", "pattern": "^#[0-9A-Fa-f]{6}$" },
                    "masking": { "type": "boolean" },
                    "boundary_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 64,
                        "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_detail_lines",
            description: "Manage Revit Detail Lines (2D view-specific DL) and Model Lines (3D LI) with line styles, lock-delete protection (409 Conflict), and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "detail_line_id": { "type": "integer", "minimum": 1 },
                    "kind": { "type": "string", "enum": ["detail_line", "model_line"] },
                    "line_style": { "type": "string", "enum": ["thin_lines", "medium_lines", "wide_lines", "hidden", "centerline", "overhead", "demolished"] },
                    "view_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "start_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "end_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_keynotes",
            description: "Manage Revit Keynote Annotations (KN) with CSI/MasterFormat codes, element/material/user kinds, optional leaders, host-element pruning, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "keynote_id": { "type": "integer", "minimum": 1 },
                    "keynote_code": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "description": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "kind": { "type": "string", "enum": ["element", "material", "user"] },
                    "view_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "element_id": { "type": "integer", "minimum": 1 },
                    "anchor_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "leader_end_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_room_separations",
            description: "Manage Revit Room Separation Lines (RS) on floor levels with planar Z-tolerance, lock-delete protection (409 Conflict), and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "room_separation_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "start_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "end_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } },
                    "phase": { "type": "string", "enum": ["existing", "new_construction", "demolished"] },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_area_boundaries",
            description: "Manage Revit Area Boundaries & Area Plans (AB) with BOMA/gross/rentable schemes, origin-shifted shoelace m2/sf/perimeter calculation, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "area_boundary_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "area_scheme": { "type": "string", "enum": ["gross_building", "rentable", "usable", "circulation", "mechanical"] },
                    "department": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "boundary_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 64,
                        "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_color_schemes",
            description: "Manage Revit Color Fill Schemes & Legends (CF) for rooms, areas, spaces, and zones with unique swatch entries, #RRGGBB hex colors, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "color_scheme_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "category": { "type": "string", "enum": ["rooms", "areas", "spaces", "zones"] },
                    "color_by": { "type": "string", "enum": ["name", "department", "area_scheme", "occupancy", "fire_rating"] },
                    "view_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "include_in_legend": { "type": "boolean" },
                    "entries": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["label", "color_hex"],
                            "properties": {
                                "label": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "color_hex": { "type": "string", "pattern": "^#[0-9A-Fa-f]{6}$" },
                                "fill_pattern": { "type": "string", "enum": ["solid_fill", "diagonal_crosshatch", "horizontal", "vertical", "dots", "none"] }
                            }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_shaft_openings",
            description: "Manage Revit multi-level Shaft Openings (SH) with 2D simple polygon boundaries, base/top elevations, computed area/perimeter/height/volume, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "shaft_opening_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "shaft_kind": { "type": "string", "enum": ["elevator", "stair", "mep_riser", "atrium", "utility"] },
                    "base_level": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "top_level": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "base_elevation_m": { "type": "number" },
                    "top_elevation_m": { "type": "number" },
                    "boundary_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 64,
                        "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } }
                    },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_wall_openings",
            description: "Manage Revit hosted Wall Openings (WO) with width, height, sill height, offset along wall, locked 409 delete guard, host-element pruning, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "wall_opening_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "opening_kind": { "type": "string", "enum": ["rectangular", "pass_through", "structural_chase", "louver"] },
                    "width_m": { "type": "number", "minimum": 0.1, "maximum": 50.0 },
                    "height_m": { "type": "number", "minimum": 0.1, "maximum": 50.0 },
                    "sill_height_m": { "type": "number", "minimum": 0.0, "maximum": 50.0 },
                    "offset_along_wall_m": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_floor_openings",
            description: "Manage Revit Floor/Slab Openings (FO) with 2D simple polygon cutouts, optional host element pruning, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "floor_opening_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "level_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "opening_kind": { "type": "string", "enum": ["vertical_penetration", "skylight_well", "mechanical_curb", "stair_well"] },
                    "boundary_m": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 64,
                        "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "number" } }
                    },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_curtain_grids",
            description: "Manage Revit Curtain Grids (CG) hosted on placed elements with vertical/horizontal axis, offset, span bounds, locked 409 delete guard, parent-grid cascade pruning, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "curtain_grid_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "axis": { "type": "string", "enum": ["vertical", "horizontal"] },
                    "offset_m": { "type": "number" },
                    "span_start_m": { "type": "number" },
                    "span_end_m": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_curtain_mullions",
            description: "Manage Revit Curtain Mullions (CM) hosted on placed elements (optionally bound to a curtain grid) with profile geometry, computed section area/volume, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "mullion_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "grid_id": { "type": "integer", "minimum": 1 },
                    "profile_kind": { "type": "string", "enum": ["rectangular", "circular", "l_corner", "trapezoid", "quad_corner"] },
                    "width_m": { "type": "number" },
                    "depth_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_wall_sweeps",
            description: "Manage Revit Wall Sweeps & Reveals (WS) hosted on placed elements with additive sweep / subtractive reveal semantics, horizontal/vertical orientation, profile dimensions, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "wall_sweep_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_element_id": { "type": "integer", "minimum": 1 },
                    "sweep_kind": { "type": "string", "enum": ["sweep", "reveal"] },
                    "orientation": { "type": "string", "enum": ["horizontal", "vertical"] },
                    "profile_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "elevation_offset_m": { "type": "number" },
                    "width_m": { "type": "number" },
                    "depth_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_stairs",
            description: "Manage Revit Stairs (ST) with IBC riser/tread/Blondel 2R+T compliance calculation, locked-railing 409 delete guard, and atomic Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "stair_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "stair_kind": { "type": "string", "enum": ["straight", "l_shaped", "u_shaped", "spiral"] },
                    "base_level_m": { "type": "number" },
                    "top_level_m": { "type": "number" },
                    "run_width_m": { "type": "number" },
                    "riser_count": { "type": "integer", "minimum": 2, "maximum": 200 },
                    "tread_depth_m": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_ramps",
            description: "Manage Revit Accessibility Ramps (RP) with ADA 1:12 slope & rise compliance calculation, locked-railing 409 delete guard, and atomic Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "ramp_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "ramp_kind": { "type": "string", "enum": ["straight", "switchback", "curved"] },
                    "base_level_m": { "type": "number" },
                    "top_level_m": { "type": "number" },
                    "run_length_m": { "type": "number" },
                    "width_m": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_railings",
            description: "Manage Revit Railings & Guardrails (RL) hosted on a stair, ramp, or standalone with IBC height & post-count calculation, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "railing_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_stair_id": { "type": "integer", "minimum": 1 },
                    "host_ramp_id": { "type": "integer", "minimum": 1 },
                    "railing_kind": { "type": "string", "enum": ["guardrail", "handrail", "glass_balustrade", "pipe_rail"] },
                    "height_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "post_spacing_m": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_ceilings",
            description: "Manage Revit Ceilings (CL) with plenum height, acoustic grid tile count, IBC §1208.2 clear height check, locked/hosted-skylight 409 guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "ceiling_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "ceiling_kind": { "type": "string", "enum": ["acoustic_grid_600", "acoustic_grid_1200", "gypsum_board", "linear_metal", "open_plenum"] },
                    "floor_elevation_m": { "type": "number" },
                    "ceiling_elevation_m": { "type": "number" },
                    "slab_elevation_m": { "type": "number" },
                    "width_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "nrc_rating": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_soffits",
            description: "Manage Revit Roof Soffits, Fascia & Gutters (SO) with IPC rainfall flow rate, recommended downspout count, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "soffit_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "accessory_kind": { "type": "string", "enum": ["soffit", "vented_soffit", "fascia", "box_gutter", "half_round_gutter"] },
                    "length_m": { "type": "number" },
                    "profile_width_m": { "type": "number" },
                    "drainage_area_m2": { "type": "number" },
                    "rainfall_mm_hr": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_skylights",
            description: "Manage Revit Skylights & Roof Hatches (SK) hosted on a ceiling or standalone with glazed area, SFR %, IECC C402.4.1.2 compliance check, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "skylight_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_ceiling_id": { "type": "integer", "minimum": 1 },
                    "skylight_kind": { "type": "string", "enum": ["fixed_skylight", "venting_skylight", "tubular_daylight", "roof_hatch"] },
                    "width_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "room_floor_area_m2": { "type": "number" },
                    "u_factor_w_m2k": { "type": "number" },
                    "shgc": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_footings",
            description: "Manage Revit Structural Footings (FT: isolated_pad, strip_wall, combined_footing, mat_raft) with ACI 318 bearing pressure & thickness compliance, locked & bound-pile 409 delete guards, atomic footing->pile cascade, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "footing_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "footing_kind": { "type": "string", "enum": ["isolated_pad", "strip_wall", "combined_footing", "mat_raft"] },
                    "width_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "thickness_m": { "type": "number" },
                    "factored_load_kn": { "type": "number" },
                    "allowable_bearing_kpa": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_piles",
            description: "Manage Revit Deep Foundation Piles (PL: driven_steel_h, bored_cast_in_place, precast_concrete, micropile, helical_pier) hosted on a footing/pile cap or standalone with slenderness L/D, axial utilization & geotechnical compliance check, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "pile_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_footing_id": { "type": "integer", "minimum": 1 },
                    "pile_kind": { "type": "string", "enum": ["driven_steel_h", "bored_cast_in_place", "precast_concrete", "micropile", "helical_pier"] },
                    "diameter_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "design_load_kn": { "type": "number" },
                    "axial_capacity_kn": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_retaining_walls",
            description: "Manage Revit Geotechnical Retaining Walls (RW: cantilever_concrete, gravity_masonry, soldier_pile_lagging, mse_segmental, sheet_pile) with Rankine active earth pressure Ka, overturning & sliding factors of safety, IBC 1807.2 stability compliance, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "retaining_wall_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "wall_kind": { "type": "string", "enum": ["cantilever_concrete", "gravity_masonry", "soldier_pile_lagging", "mse_segmental", "sheet_pile"] },
                    "retained_height_m": { "type": "number" },
                    "length_m": { "type": "number" },
                    "base_width_m": { "type": "number" },
                    "soil_unit_weight_kn_m3": { "type": "number" },
                    "friction_angle_deg": { "type": "number" },
                    "resisting_moment_knm_per_m": { "type": "number" },
                    "sliding_resistance_kn_per_m": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_beams",
            description: "Manage Revit Structural Beams & Joists (BM: wide_flange_steel, rc_rectangular, open_web_joist, glulam_timber, composite_steel) with AISC/ACI span-to-depth and shear/moment utilization checks, locked & bound-bracing 409 delete guards, atomic beam->bracing cascade, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "beam_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "beam_kind": { "type": "string", "enum": ["wide_flange_steel", "rc_rectangular", "open_web_joist", "glulam_timber", "composite_steel"] },
                    "span_m": { "type": "number" },
                    "depth_m": { "type": "number" },
                    "width_m": { "type": "number" },
                    "factored_moment_knm": { "type": "number" },
                    "moment_capacity_knm": { "type": "number" },
                    "factored_shear_kn": { "type": "number" },
                    "shear_capacity_kn": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_bracing",
            description: "Manage Revit Lateral Bracing & Shear Connections (BR: diagonal_x_brace, chevron_inverted_v, k_brace, eccentric_ebf, buckling_restrained_brb) hosted on a beam or standalone with AISC 360 KL/r buckling & axial utilization checks, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "bracing_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "host_beam_id": { "type": "integer", "minimum": 1 },
                    "bracing_kind": { "type": "string", "enum": ["diagonal_x_brace", "chevron_inverted_v", "k_brace", "eccentric_ebf", "buckling_restrained_brb"] },
                    "unbraced_length_m": { "type": "number" },
                    "radius_of_gyration_mm": { "type": "number" },
                    "effective_length_k": { "type": "number" },
                    "axial_force_kn": { "type": "number" },
                    "axial_capacity_kn": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_trusses",
            description: "Manage Revit Structural Trusses (TR: pratt_steel, warren_steel, howe_timber, bowstring_arch, vierendeel_frame) with panel length, midspan moment, max chord force, L/d & chord utilization compliance, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "truss_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "truss_kind": { "type": "string", "enum": ["pratt_steel", "warren_steel", "howe_timber", "bowstring_arch", "vierendeel_frame"] },
                    "span_m": { "type": "number" },
                    "depth_m": { "type": "number" },
                    "panel_count": { "type": "integer", "minimum": 2, "maximum": 64 },
                    "uniform_load_kn_m": { "type": "number" },
                    "chord_capacity_kn": { "type": "number" },
                    "material": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_rebar",
            description: "Manage Revit Structural Rebar Sets (RB: flexural_main, shear_stirrup, column_tie, slab_mesh, temperature_shrinkage) with ACI 318 reinforcement ratio rho_min/rho_max, clear cover, and spacing checks, locked 409 cascade guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "rebar_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "rebar_kind": { "type": "string", "enum": ["flexural_main", "shear_stirrup", "column_tie", "slab_mesh", "temperature_shrinkage"] },
                    "bar_diameter_mm": { "type": "number" },
                    "bar_count": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "section_width_mm": { "type": "number" },
                    "effective_depth_mm": { "type": "number" },
                    "clear_cover_mm": { "type": "number" },
                    "bar_spacing_mm": { "type": "number" },
                    "grade": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_connections",
            description: "Manage Revit Steel Baseplates & Moment Connections (SC: baseplate_anchor, bolted_moment_endplate, welded_flange_bolted_web, shear_tab, gusset_brace_plate) with AISC 360-22 bolt shear, weld, and baseplate bearing utilization checks, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "connection_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "connection_kind": { "type": "string", "enum": ["baseplate_anchor", "bolted_moment_endplate", "welded_flange_bolted_web", "shear_tab", "gusset_brace_plate"] },
                    "bolt_count": { "type": "integer", "minimum": 2, "maximum": 64 },
                    "bolt_shear_demand_kn": { "type": "number" },
                    "bolt_shear_capacity_kn": { "type": "number" },
                    "weld_demand_kn": { "type": "number" },
                    "weld_capacity_kn": { "type": "number" },
                    "plate_bearing_stress_mpa": { "type": "number" },
                    "allowable_bearing_mpa": { "type": "number" },
                    "steel_grade": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_tendons",
            description: "Manage Revit Post-Tensioned Tendons & Cables (PT: unbonded_monostrand, bonded_multistrand, external_cable, slab_banded, slab_distributed) with effective prestress after losses, balanced load ratio, and eccentricity checks, locked 409 delete guard, and 1-step Undo/Redo (list: Viewer+, create/delete: Editor+).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "tendon_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "tendon_kind": { "type": "string", "enum": ["unbonded_monostrand", "bonded_multistrand", "external_cable", "slab_banded", "slab_distributed"] },
                    "host_rebar_id": { "type": "integer", "minimum": 1 },
                    "jacking_force_kn": { "type": "number" },
                    "prestress_loss_pct": { "type": "number" },
                    "span_m": { "type": "number" },
                    "sag_eccentricity_m": { "type": "number" },
                    "section_depth_m": { "type": "number" },
                    "dead_load_kn_m": { "type": "number" },
                    "strand_spec": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_ducts",
            description: "Phase 77: Create, delete, or list Revit MEP HVAC duct runs (DT) with ASHRAE Ch. 21 Altshul-Tsal friction loss, hydraulic diameter, velocity caps, and aspect-ratio checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "duct_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "duct_kind": { "type": "string", "enum": ["supply_main", "return_main", "exhaust_main", "branch_run", "fresh_air_intake"] },
                    "width_mm": { "type": "number" },
                    "height_mm": { "type": "number" },
                    "length_m": { "type": "number" },
                    "airflow_l_s": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_air_terminals",
            description: "Phase 77: Create, delete, or list Revit MEP air terminals and diffusers (AT) with optional host_duct_id cascade/locked guards, ADPI throw ratio, NC noise, and CFM face-velocity checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "terminal_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "terminal_kind": { "type": "string", "enum": ["supply_diffuser", "return_grille", "exhaust_grille", "linear_slot", "jet_nozzle"] },
                    "host_duct_id": { "type": "integer", "minimum": 1 },
                    "airflow_cfm": { "type": "number" },
                    "face_area_ft2": { "type": "number" },
                    "throw_m": { "type": "number" },
                    "characteristic_length_m": { "type": "number" },
                    "nc_rating": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_mechanical_equipment",
            description: "Phase 77: Create, delete, or list Revit MEP mechanical equipment and AHUs (ME) with ASHRAE 90.1 COP/EER, airflow balance ratio, and external static pressure utilization checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "equipment_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "equipment_kind": { "type": "string", "enum": ["ahu", "rtu", "chiller", "heat_pump", "vav_box"] },
                    "cooling_capacity_kw": { "type": "number" },
                    "heating_capacity_kw": { "type": "number" },
                    "electrical_input_kw": { "type": "number" },
                    "design_airflow_l_s": { "type": "number" },
                    "connected_airflow_l_s": { "type": "number" },
                    "external_static_pressure_pa": { "type": "number" },
                    "system_pressure_drop_pa": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_pipes",
            description: "Phase 78: Create, delete, or list Revit MEP pipe runs (PP) with Darcy-Weisbach 3-regime and Hazen-Williams head loss, velocity caps, drain slope, and pressure-rating compliance checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "pipe_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "pipe_kind": { "type": "string", "enum": ["domestic_cold_water", "domestic_hot_water", "sanitary_drain", "storm_drain", "fire_main"] },
                    "diameter_mm": { "type": "number" },
                    "length_m": { "type": "number" },
                    "flow_l_s": { "type": "number" },
                    "roughness_mm": { "type": "number" },
                    "hazen_williams_c": { "type": "number" },
                    "slope_pct": { "type": "number" },
                    "operating_pressure_kpa": { "type": "number" },
                    "rated_pressure_kpa": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_plumbing_fixtures",
            description: "Phase 78: Create, delete, or list Revit MEP plumbing fixtures (PF) with optional host_pipe_id cascade/locked guards and IPC WSFU/DFU demand and trap/vent compliance checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "fixture_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "fixture_kind": { "type": "string", "enum": ["water_closet", "lavatory", "kitchen_sink", "shower", "floor_drain"] },
                    "host_pipe_id": { "type": "integer", "minimum": 1 },
                    "wsfu": { "type": "number" },
                    "dfu": { "type": "number" },
                    "trap_diameter_mm": { "type": "number" },
                    "vent_diameter_mm": { "type": "number" },
                    "vent_distance_m": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_fire_sprinklers",
            description: "Phase 78: Create, delete, or list Revit MEP fire sprinkler systems (FS) with NFPA 13 hazard class density/area, Q = K*sqrt(P) discharge, coverage-area, and residual-pressure checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "sprinkler_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "hazard_class": { "type": "string", "enum": ["light", "ordinary_1", "ordinary_2", "extra_1", "extra_2"] },
                    "k_factor_metric": { "type": "number" },
                    "residual_pressure_bar": { "type": "number" },
                    "coverage_area_m2": { "type": "number" },
                    "design_area_m2": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_panels",
            description: "Phase 79: Create, delete, or list Revit MEP electrical panelboards (EP) with NEC 220 demand factors, 3-phase load balancing, 80% continuous breaker utilization, and NEC 110.9 AIC fault-current checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "panel_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "system_voltage_v": { "type": "number" },
                    "phases": { "type": "integer", "enum": [1, 3] },
                    "main_breaker_a": { "type": "number" },
                    "aic_rating_ka": { "type": "number" },
                    "available_fault_ka": { "type": "number" },
                    "phase_a_kva": { "type": "number" },
                    "phase_b_kva": { "type": "number" },
                    "phase_c_kva": { "type": "number" },
                    "occupancy_kind": { "type": "string", "enum": ["office", "retail", "residential", "industrial", "healthcare"] },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_lighting",
            description: "Phase 79: Create, delete, or list Revit MEP lighting fixtures & circuits (LT) with optional host_panel_id cascade/locked guards, IES lumen-method illuminance, ASHRAE 90.1-2022 LPD, and 80% circuit utilization checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "lighting_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "space_type": { "type": "string", "enum": ["office", "corridor", "classroom", "warehouse", "lobby", "retail"] },
                    "host_panel_id": { "type": "integer", "minimum": 1 },
                    "fixture_count": { "type": "integer", "minimum": 1, "maximum": 5000 },
                    "lumens_per_fixture": { "type": "number" },
                    "watts_per_fixture": { "type": "number" },
                    "room_area_m2": { "type": "number" },
                    "coefficient_of_utilization": { "type": "number" },
                    "light_loss_factor": { "type": "number" },
                    "circuit_voltage_v": { "type": "number" },
                    "circuit_breaker_a": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_conduits",
            description: "Phase 79: Create, delete, or list Revit MEP conduits & cable trays (CT) with NEC Chapter 9 Table 1 / Article 392 fill-ratio caps, conductor ampacity, and Table 8 75C voltage-drop <= 3%/5% checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "conduit_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "raceway_kind": { "type": "string", "enum": ["emt", "pvc_sch40", "rmc", "cable_tray"] },
                    "circuit_role": { "type": "string", "enum": ["branch", "feeder", "combined"] },
                    "conductor_material": { "type": "string", "enum": ["copper", "aluminum"] },
                    "phases": { "type": "integer", "enum": [1, 3] },
                    "system_voltage_v": { "type": "number" },
                    "load_current_a": { "type": "number" },
                    "conductor_ampacity_a": { "type": "number" },
                    "length_m": { "type": "number" },
                    "conductor_count": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "conductor_area_mm2": { "type": "number" },
                    "conductor_outer_area_mm2": { "type": "number" },
                    "raceway_inner_area_mm2": { "type": "number" },
                    "power_factor": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_mep_supports",
            description: "Phase 80: Create, delete, or list Revit MEP hangers & seismic supports (HS) with NFPA 13 / MSS SP-58 / SMACNA gravity hanger spacing, ASCE 7-16 Eq. 13.3-1 horizontal seismic force F_p, SDC C-F lateral & longitudinal seismic bracing spacing, and ASTM A36 threaded rod tensile load checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "support_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "service_kind": { "type": "string", "enum": ["piping", "ductwork", "fire_sprinkler", "conduit_tray"] },
                    "nominal_size_mm": { "type": "number" },
                    "hanger_spacing_m": { "type": "number" },
                    "seismic_design_category": { "type": "string", "enum": ["A", "B", "C", "D", "E", "F"] },
                    "lateral_brace_spacing_m": { "type": "number" },
                    "longitudinal_brace_spacing_m": { "type": "number" },
                    "operating_weight_kg_per_m": { "type": "number" },
                    "rod_diameter_mm": { "type": "number" },
                    "sds_g": { "type": "number" },
                    "importance_factor_ip": { "type": "number" },
                    "height_ratio_z_over_h": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_mep_insulation",
            description: "Phase 80: Create, delete, or list Revit MEP pipe/duct thermal insulation & acoustic liners (IN) with ASHRAE 90.1-2022 Table 6.8.3 minimum R-value, Magnus-Tetens dew-point surface condensation check, and ASHRAE duct liner acoustic insertion-loss check.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "insulation_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "application_kind": { "type": "string", "enum": ["chilled_water_pipe", "hot_water_pipe", "steam_pipe", "supply_duct_conditioned", "supply_duct_unconditioned", "return_duct_unconditioned"] },
                    "material_kind": { "type": "string", "enum": ["fiberglass", "elastomeric_foam", "mineral_wool", "cellular_glass"] },
                    "thickness_mm": { "type": "number" },
                    "thermal_conductivity_w_mk": { "type": "number" },
                    "fluid_temp_c": { "type": "number" },
                    "ambient_temp_c": { "type": "number" },
                    "ambient_rh_pct": { "type": "number" },
                    "surface_film_r_m2k_w": { "type": "number" },
                    "acoustic_liner_length_m": { "type": "number" },
                    "acoustic_nrc": { "type": "number" },
                    "duct_perimeter_over_area_m_inv": { "type": "number" },
                    "target_insertion_loss_db": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_bms_controls",
            description: "Phase 80: Create, delete, or list Revit MEP BMS / controls points & sequences (BM) with ANSI/ASHRAE 135 BACnet device/object mapping, ASHRAE Guideline 36 deadband & Trim-and-Respond loops, controller I/O reserve, polling rate, and safety interlock validation.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "delete", "list"] },
                    "control_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                    "sequence_kind": { "type": "string", "enum": ["vav_cooling_reheat", "ahu_sat_reset", "chiller_plant_lead_lag", "boiler_hw_reset", "exhaust_demand_control"] },
                    "bacnet_device_instance": { "type": "integer", "minimum": 0, "maximum": 4194302 },
                    "bacnet_object_type": { "type": "string", "enum": ["AI", "AO", "AV", "BI", "BO", "BV", "MSI", "MSO", "MSV"] },
                    "point_count": { "type": "integer", "minimum": 1, "maximum": 256 },
                    "controller_point_capacity": { "type": "integer", "minimum": 1, "maximum": 512 },
                    "polling_interval_sec": { "type": "number" },
                    "cooling_setpoint_c": { "type": "number" },
                    "heating_setpoint_c": { "type": "number" },
                    "trim_respond_max_requests": { "type": "integer", "minimum": 0, "maximum": 50 },
                    "has_freeze_stat_interlock": { "type": "boolean" },
                    "has_smoke_shutdown_interlock": { "type": "boolean" },
                    "has_high_static_interlock": { "type": "boolean" },
                    "has_flow_proving_interlock": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_site_grading",
            description: "Phase 81: List, create, or delete site grading & cut/fill earthwork regions (SG) with IBC §1804.4 pad/swale drainage slopes, soil-class max embankment slopes, and shrinkage-adjusted cut/fill earthwork balance checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "grading_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 120 },
                    "grading_kind": { "type": "string", "enum": ["building_pad", "embankment_slope", "drainage_swale", "retention_basin"] },
                    "area_m2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                    "existing_elev_m": { "type": "number", "minimum": -500.0, "maximum": 6000.0 },
                    "proposed_elev_m": { "type": "number", "minimum": -500.0, "maximum": 6000.0 },
                    "cut_volume_m3": { "type": "number", "minimum": 0.0, "maximum": 10000000.0 },
                    "fill_volume_m3": { "type": "number", "minimum": 0.0, "maximum": 10000000.0 },
                    "shrinkage_factor": { "type": "number", "minimum": 0.5, "maximum": 2.0 },
                    "slope_pct": { "type": "number", "minimum": 0.0, "maximum": 100.0 },
                    "soil_class": { "type": "string", "enum": ["rock", "dense_gravel", "stiff_clay", "sandy_loam", "soft_clay"] },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_stormwater",
            description: "Phase 81: List, create, or delete stormwater pipes, trapezoidal channels, and detention basins (SW) with SI Rational Method (Q = C*I*A/360) peak runoff, Manning's capacity/velocity checks, and single-duration rectangular Rational detention storage & outlet-pipe sizing.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "stormwater_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 120 },
                    "conveyance_kind": { "type": "string", "enum": ["circular_pipe", "trapezoidal_channel", "detention_basin"] },
                    "catchment_area_ha": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000.0 },
                    "runoff_coeff_c": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 },
                    "rainfall_intensity_mm_hr": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 500.0 },
                    "manning_n": { "type": "number", "minimum": 0.008, "maximum": 0.15 },
                    "channel_slope_m_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 0.25 },
                    "pipe_diameter_mm": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                    "channel_bottom_width_m": { "type": "number", "minimum": 0.0, "maximum": 100.0 },
                    "channel_depth_m": { "type": "number", "minimum": 0.0, "maximum": 20.0 },
                    "channel_side_slope_z": { "type": "number", "minimum": 0.0, "maximum": 10.0 },
                    "storm_duration_min": { "type": "number", "minimum": 5.0, "maximum": 1440.0 },
                    "detention_provided_m3": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                    "pre_dev_runoff_m3_s": { "type": "number", "minimum": 0.0, "maximum": 1000.0 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_parking_ada",
            description: "Phase 81: List, create, or delete parking facilities and accessible routes (PK) with ADA 2010 Standards Table 208.2 / §208.2.1 / §208.2.4 accessible and van-accessible stall counts, drive-aisle widths by angle, and §403.3 / §405.2 / §502.4 slope compliance.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "parking_id": { "type": "integer", "minimum": 1 },
                    "name": { "type": "string", "minLength": 1, "maxLength": 120 },
                    "facility_kind": { "type": "string", "enum": ["surface_lot", "parking_garage", "hospital_outpatient", "drop_off_zone"] },
                    "total_spaces": { "type": "integer", "minimum": 1, "maximum": 100000 },
                    "accessible_spaces_provided": { "type": "integer", "minimum": 0, "maximum": 100000 },
                    "van_accessible_spaces_provided": { "type": "integer", "minimum": 0, "maximum": 100000 },
                    "stall_width_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10.0 },
                    "drive_aisle_width_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 30.0 },
                    "parking_angle_deg": { "type": "number", "minimum": 0.0, "maximum": 90.0 },
                    "accessible_route_slope_pct": { "type": "number", "minimum": 0.0, "maximum": 25.0 },
                    "cross_slope_pct": { "type": "number", "minimum": 0.0, "maximum": 15.0 },
                    "is_ramp": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_tower_cranes",
            description: "Phase 82: List, create, or delete tower cranes & hoists (TC) with jib radius, load-moment chart checks, ASME B30.3 / OSHA 1926.1400 swing-zone clearance (>= 2.0 m), freestanding tie-in, wind, and foundation bearing validation.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "crane_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "phase": { "type": "string" },
                    "crane_type": { "type": "string", "enum": ["hammerhead", "luffing_jib", "self_erecting", "material_hoist"] },
                    "jib_radius_m": { "type": "number" },
                    "rated_load_moment_tm": { "type": "number" },
                    "max_capacity_t": { "type": "number" },
                    "design_pick_t": { "type": "number" },
                    "design_pick_radius_m": { "type": "number" },
                    "hook_height_m": { "type": "number" },
                    "freestanding_height_m": { "type": "number" },
                    "tie_in_count": { "type": "integer", "minimum": 0, "maximum": 40 },
                    "swing_clearance_m": { "type": "number" },
                    "in_service_wind_ms": { "type": "number" },
                    "foundation_bearing_kpa": { "type": "number" },
                    "allowable_bearing_kpa": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_shoring_formwork",
            description: "Phase 82: List, create, or delete shoring, scaffolding & formwork systems (SF) with OSHA 29 CFR 1926.451 4:1 safety-factor / duty checks, ACI 347R-14 SI concrete lateral pressure, and multi-level slab reshoring checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "shoring_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "phase": { "type": "string" },
                    "system_type": { "type": "string", "enum": ["supported_scaffold", "wall_formwork", "column_formwork", "slab_shoring_reshoring"] },
                    "duty_class": { "type": "string", "enum": ["light", "medium", "heavy"] },
                    "applied_load_kpa": { "type": "number" },
                    "ultimate_capacity_kpa": { "type": "number" },
                    "pour_height_m": { "type": "number" },
                    "pour_rate_m_hr": { "type": "number" },
                    "concrete_temp_c": { "type": "number" },
                    "unit_weight_kn_m3": { "type": "number" },
                    "c_w": { "type": "number" },
                    "c_c": { "type": "number" },
                    "reshoring_levels": { "type": "integer", "minimum": 0, "maximum": 10 },
                    "min_reshoring_levels": { "type": "integer", "minimum": 0, "maximum": 10 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_site_logistics",
            description: "Phase 82: List, create, or delete construction site logistics, laydown & haul-route zones (SL) with road width, WB-15/WB-20 turning radius, max grade, laydown bearing pressure, and gate 85% throughput saturation checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "logistics_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "phase": { "type": "string" },
                    "zone_type": { "type": "string", "enum": ["haul_road_one_way", "haul_road_two_way", "laydown_yard", "gate_staging"] },
                    "road_width_m": { "type": "number" },
                    "turning_radius_m": { "type": "number" },
                    "road_grade_pct": { "type": "number" },
                    "laydown_area_m2": { "type": "number" },
                    "laydown_load_kpa": { "type": "number" },
                    "allowable_bearing_kpa": { "type": "number" },
                    "peak_trucks_per_hr": { "type": "number" },
                    "gate_capacity_trucks_hr": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_commissioning_tests",
            description: "Phase 83: List, create, or delete commissioning & functional performance tests (CX) with ASHRAE Guideline 0 / 1.1 setpoint tolerances, trend stabilization, CxA witness, and pass/conditional/fail deficiency tracking.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "test_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "system_discipline": { "type": "string", "enum": ["hvac", "electrical", "plumbing", "fire_life_safety", "building_automation", "envelope"] },
                    "test_stage": { "type": "string", "enum": ["pre_functional", "functional_performance", "integrated_systems", "seasonal_deferred"] },
                    "equipment_tag": { "type": "string" },
                    "test_parameter": { "type": "string" },
                    "setpoint_value": { "type": "number" },
                    "measured_value": { "type": "number" },
                    "tolerance_abs": { "type": "number" },
                    "stabilization_min": { "type": "number" },
                    "min_stabilization_min": { "type": "number" },
                    "open_deficiencies": { "type": "integer", "minimum": 0, "maximum": 500 },
                    "critical_deficiencies": { "type": "integer", "minimum": 0, "maximum": 500 },
                    "witnessed_by_cxa": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_cobie_handover",
            description: "Phase 83: List, create, or delete COBie 2.4 asset handover & O&M schedule records (OM) with serial/barcode tagging, parts/labor warranties, spare parts, O&M manuals/training, and 10-sheet COBie completeness checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "handover_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "asset_category": { "type": "string", "enum": ["hvac_equipment", "electrical_switchgear", "plumbing_pumps", "fire_protection", "vertical_transport", "building_envelope"] },
                    "cobie_space": { "type": "string" },
                    "cobie_type_name": { "type": "string" },
                    "component_count": { "type": "integer", "minimum": 1, "maximum": 50000 },
                    "serial_tagged_count": { "type": "integer", "minimum": 0, "maximum": 50000 },
                    "barcode_tagged_count": { "type": "integer", "minimum": 0, "maximum": 50000 },
                    "warranty_parts_months": { "type": "integer", "minimum": 0, "maximum": 360 },
                    "warranty_labor_months": { "type": "integer", "minimum": 0, "maximum": 360 },
                    "spare_parts_listed": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "min_spare_parts_required": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "om_manual_attached": { "type": "boolean" },
                    "training_completed": { "type": "boolean" },
                    "cobie_sheets_populated": { "type": "integer", "minimum": 0, "maximum": 10 },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_preventive_maintenance",
            description: "Phase 83: List, create, or delete preventive maintenance & lifecycle replacement plans (PM) with ASHRAE Equipment Service Life defaults, ISO 55000 / ASHRAE Std 180 PM interval & compliance, remaining useful life (RUL), condition index, and capital reserve funding checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "pm_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "equipment_class": { "type": "string", "enum": ["chiller_centrifugal", "boiler_steel", "ahu_rooftop", "cooling_tower", "switchgear_mv", "emergency_generator", "elevator_traction", "pump_centrifugal"] },
                    "criticality": { "type": "string", "enum": ["mission_critical", "essential", "standard"] },
                    "expected_service_life_yr": { "type": "number" },
                    "current_age_yr": { "type": "number" },
                    "pm_interval_days": { "type": "integer", "minimum": 1, "maximum": 1825 },
                    "max_recommended_pm_interval_days": { "type": "integer", "minimum": 1, "maximum": 1825 },
                    "pm_compliance_pct": { "type": "number" },
                    "replacement_cost_usd": { "type": "number" },
                    "accumulated_reserve_usd": { "type": "number" },
                    "annual_reserve_funded_usd": { "type": "number" },
                    "condition_index": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_embodied_carbon",
            description: "Phase 84: List, create, or delete whole-building embodied carbon & LCA assessments (EC) per EN 15978 / EC3 (upfront A1-A5, whole-life A-C, separate biogenic carbon disclosure, and Type III EPD verified mass coverage).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "lca_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "building_type": { "type": "string", "enum": ["office", "residential_multifamily", "school", "hospital", "warehouse", "laboratory"] },
                    "structural_system": { "type": "string", "enum": ["concrete_cast_in_place", "steel_frame", "mass_timber", "hybrid_timber_concrete", "masonry"] },
                    "reference_study_period_yr": { "type": "integer", "minimum": 10, "maximum": 120 },
                    "gross_floor_area_m2": { "type": "number" },
                    "a1_a3_product_tco2e": { "type": "number" },
                    "a4_a5_construction_tco2e": { "type": "number" },
                    "b4_replacement_tco2e": { "type": "number" },
                    "c1_c4_eol_tco2e": { "type": "number" },
                    "biogenic_sequestration_tco2e": { "type": "number" },
                    "epd_verified_mass_pct": { "type": "number" },
                    "target_upfront_kgco2e_m2": { "type": "number" },
                    "target_whole_life_kgco2e_m2": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_energy_benchmark",
            description: "Phase 84: List, create, or delete building energy & ASHRAE 90.1 / EUI benchmarks (BE) with Site & Source EUI (kWh/m2/yr and kBtu/ft2/yr), onsite renewables, WWR <= 40% prescriptive check, and operational carbon intensity.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "energy_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "building_type": { "type": "string", "enum": ["office", "residential_multifamily", "school", "hospital", "warehouse", "laboratory"] },
                    "climate_zone": { "type": "string", "enum": ["1A", "2A", "3A", "3B", "3C", "4A", "4C", "5A", "6A", "7"] },
                    "fossil_fuel_type": { "type": "string", "enum": ["natural_gas", "propane", "fuel_oil", "district_steam"] },
                    "gross_floor_area_m2": { "type": "number" },
                    "annual_electricity_kwh": { "type": "number" },
                    "annual_fossil_fuel_kwh": { "type": "number" },
                    "onsite_renewable_kwh": { "type": "number" },
                    "grid_emission_factor_kg_per_kwh": { "type": "number" },
                    "wwr_pct": { "type": "number" },
                    "baseline_site_eui_kwh_m2": { "type": "number" },
                    "target_eui_reduction_pct": { "type": "number" },
                    "max_carbon_intensity_kgco2e_m2": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_water_circularity",
            description: "Phase 84: List, create, or delete water, C&D waste & circularity records (WD) per LEED v5 / BREEAM v6 / Living Building (potable water reduction with non-potable reuse, C&D diversion, recycled content, and ISO 20887 disassembly).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "circularity_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "rating_system": { "type": "string", "enum": ["leed_v5", "breeam_v6", "living_building"] },
                    "baseline_potable_water_m3_yr": { "type": "number" },
                    "design_potable_water_m3_yr": { "type": "number" },
                    "non_potable_reuse_m3_yr": { "type": "number" },
                    "non_potable_demand_share_pct": { "type": "number" },
                    "cd_waste_total_tonnes": { "type": "number" },
                    "cd_waste_diverted_tonnes": { "type": "number" },
                    "zero_waste_attested": { "type": "boolean" },
                    "recycled_content_mass_pct": { "type": "number" },
                    "reusable_disassembly_mass_pct": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_acoustics",
            description: "Phase 85: List, create, or delete acoustic reverberation & transmission assessments (AC) per ISO 3382 / ANSI S12.60 / IEC 60268-16 STI / ASTM E90 STC / ASTM E492 IIC.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "acoustic_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "space_type": { "type": "string", "enum": ["classroom", "conference", "office_open", "healthcare", "residential", "auditorium"] },
                    "room_volume_m3": { "type": "number" },
                    "surface_area_m2": { "type": "number" },
                    "mean_absorption_alpha": { "type": "number" },
                    "partition_stc": { "type": "number" },
                    "floor_ceiling_iic": { "type": "number" },
                    "background_noise_dba": { "type": "number" },
                    "speech_level_dba": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_smoke_compartmentation",
            description: "Phase 85: List, create, or delete smoke control & fire-resistance compartmentation records (FS) per NFPA 92 / IBC Ch. 7 / UL 555S.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "compartment_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "compartment_type": { "type": "string", "enum": ["healthcare_smoke_zone", "atrium_smoke_control", "stairwell_pressurization", "fire_wall_barrier", "high_rise_zone"] },
                    "sprinklered": { "type": "boolean" },
                    "compartment_area_m2": { "type": "number" },
                    "fire_rating_hr": { "type": "number" },
                    "opening_protective_rating_hr": { "type": "number" },
                    "smoke_damper_leakage_class": { "type": "string", "enum": ["class_i", "class_ii", "class_iii", "none"] },
                    "pressure_diff_pa": { "type": "number" },
                    "door_opening_force_n": { "type": "number" },
                    "smoke_exhaust_rate_m3_s": { "type": "number" },
                    "design_plume_rate_m3_s": { "type": "number" },
                    "tenable_clear_height_m": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_egress_simulation",
            description: "Phase 85: List, create, or delete egress capacity, travel distance & RSET/ASET evacuation simulations (EG) per NFPA 101 / IBC Ch. 10 / SFPE.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "egress_id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "occupancy_group": { "type": "string", "enum": ["business_b", "assembly_a", "mercantile_m", "institutional_i2", "educational_e", "residential_r", "storage_s"] },
                    "sprinklered": { "type": "boolean" },
                    "floor_area_m2": { "type": "number" },
                    "occupant_load_override": { "type": "integer", "minimum": 1 },
                    "exit_count": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "total_exit_width_mm": { "type": "number" },
                    "min_door_clear_width_mm": { "type": "number" },
                    "stair_egress": { "type": "boolean" },
                    "max_travel_distance_m": { "type": "number" },
                    "common_path_of_travel_m": { "type": "number" },
                    "dead_end_corridor_m": { "type": "number" },
                    "aset_sec": { "type": "number" },
                    "pre_movement_time_sec": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_seismic_analysis",
            description: "Phase 86: List, create, or delete seismic base shear & story drift analyses (SM) per ASCE 7-22 Ch. 12 ELF.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "risk_category": { "type": "string", "enum": ["I", "II", "III", "IV"] },
                    "structural_system": { "type": "string", "enum": ["special_rc_moment_frame", "special_steel_moment_frame", "special_rc_shear_wall", "steel_eccentrically_braced", "steel_special_concentrically_braced", "ordinary_rc_shear_wall"] },
                    "sds_g": { "type": "number" },
                    "sd1_g": { "type": "number" },
                    "s1_g": { "type": "number" },
                    "long_period_tl_sec": { "type": "number" },
                    "building_height_m": { "type": "number" },
                    "story_height_m": { "type": "number" },
                    "seismic_weight_kn": { "type": "number" },
                    "computed_period_sec": { "type": "number" },
                    "elastic_story_drift_mm": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_wind_loads",
            description: "Phase 86: List, create, or delete MWFRS & Components/Cladding wind pressure analyses (WL) per ASCE 7-22 Ch. 26-30.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "exposure_category": { "type": "string", "enum": ["B", "C", "D"] },
                    "enclosure_class": { "type": "string", "enum": ["enclosed", "partially_enclosed", "open"] },
                    "basic_wind_speed_m_s": { "type": "number" },
                    "mean_roof_height_m": { "type": "number" },
                    "elevation_m": { "type": "number" },
                    "k_zt": { "type": "number" },
                    "k_d": { "type": "number" },
                    "gust_effect_g": { "type": "number" },
                    "cladding_effective_area_m2": { "type": "number" },
                    "mwfrs_design_capacity_kpa": { "type": "number" },
                    "cladding_design_capacity_kpa": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_foundation_design",
            description: "Phase 86: List, create, or delete shallow/deep foundation bearing, settlement & pile group designs (FN) per ACI 318-19 / IBC Ch. 18.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "foundation_type": { "type": "string", "enum": ["spread_footing", "mat_foundation", "driven_pile_group", "drilled_shaft_group"] },
                    "service_axial_load_kn": { "type": "number" },
                    "factored_axial_load_kn": { "type": "number" },
                    "service_moment_kn_m": { "type": "number" },
                    "footing_width_m": { "type": "number" },
                    "footing_length_m": { "type": "number" },
                    "footing_thickness_m": { "type": "number" },
                    "column_width_m": { "type": "number" },
                    "concrete_fc_mpa": { "type": "number" },
                    "allowable_bearing_kpa": { "type": "number" },
                    "soil_modulus_mpa": { "type": "number" },
                    "max_settlement_mm": { "type": "number" },
                    "pile_count": { "type": "integer", "minimum": 0, "maximum": 400 },
                    "pile_rows": { "type": "integer", "minimum": 1, "maximum": 25 },
                    "pile_cols": { "type": "integer", "minimum": 1, "maximum": 25 },
                    "pile_diameter_m": { "type": "number" },
                    "pile_spacing_m": { "type": "number" },
                    "single_pile_allowable_kn": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_medical_gas",
            description: "Phase 87: List, create, or delete NFPA 99 medical gas & vacuum pipe sizing analyses (MG).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "gas_service": { "type": "string", "enum": ["oxygen", "medical_air", "nitrous_oxide", "nitrogen", "medical_vacuum", "wagd"] },
                    "risk_category": { "type": "string", "enum": ["category_1", "category_2", "category_3"] },
                    "outlet_count": { "type": "integer", "minimum": 1, "maximum": 2000 },
                    "per_outlet_flow_lpm": { "type": "number" },
                    "diversity_factor": { "type": "number" },
                    "pipe_nominal_diameter_mm": { "type": "number" },
                    "equivalent_pipe_length_m": { "type": "number" },
                    "source_pressure_kpa": { "type": "number" },
                    "zone_valve_box_installed": { "type": "boolean" },
                    "master_area_alarms_installed": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_cleanroom",
            description: "Phase 87: List, create, or delete ISO 14644 cleanroom ACH, HEPA/ULPA filtration & pressurization designs (CR).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "iso_class": { "type": "integer", "minimum": 3, "maximum": 8 },
                    "room_area_m2": { "type": "number" },
                    "ceiling_height_m": { "type": "number" },
                    "supply_airflow_m3_h": { "type": "number" },
                    "exhaust_return_airflow_m3_h": { "type": "number" },
                    "filter_grade": { "type": "string", "enum": ["MERV14", "H13", "H14", "U15", "U16", "U17"] },
                    "ceiling_filter_coverage_pct": { "type": "number" },
                    "design_diff_pressure_pa": { "type": "number" },
                    "pressurization_mode": { "type": "string", "enum": ["positive", "negative"] },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_fume_hood",
            description: "Phase 87: List, create, or delete ANSI/ASSP Z9.5 laboratory fume hood exhaust, face velocity & VAV designs (FH).",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "hood_type": { "type": "string", "enum": ["vav_bench", "cav_bench", "walk_in", "radioisotope", "perchloric"] },
                    "sash_width_m": { "type": "number" },
                    "operating_sash_height_m": { "type": "number" },
                    "exhaust_airflow_m3_h": { "type": "number" },
                    "vav_turndown_ratio": { "type": "number" },
                    "exhaust_duct_diameter_mm": { "type": "number" },
                    "stack_discharge_velocity_m_s": { "type": "number" },
                    "lab_volume_m3": { "type": "number" },
                    "face_velocity_alarm_installed": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_data_center_cooling",
            description: "List, create, or delete ASHRAE TC 9.9 data center cooling & PUE sizing assessments with hot/cold aisle containment bypass factors, N/N+1/2N firm cooling checks, and ISO/IEC 30134-2 PUE/DCiE.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "ashrae_class": { "type": "string", "enum": ["a1", "a2", "a3", "a4"] },
                    "containment_type": { "type": "string", "enum": ["hot_aisle_containment", "cold_aisle_containment", "open_aisle", "liquid_direct_to_chip"] },
                    "redundancy_topology": { "type": "string", "enum": ["n", "n_plus_1", "2n"] },
                    "rack_count": { "type": "integer", "minimum": 1, "maximum": 5000 },
                    "kw_per_rack": { "type": "number" },
                    "supply_air_temp_c": { "type": "number" },
                    "delta_t_c": { "type": "number" },
                    "cooling_unit_capacity_kw": { "type": "number" },
                    "cooling_unit_count": { "type": "integer", "minimum": 1, "maximum": 128 },
                    "cooling_cop": { "type": "number" },
                    "ups_and_pd_loss_pct": { "type": "number" },
                    "lighting_and_misc_kw": { "type": "number" },
                    "target_pue": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_compressed_air",
            description: "List, create, or delete CAGI/ISO 11011 compressed air and industrial vacuum plant sizings with 3-regime Darcy-Weisbach header pressure drop, receiver tank sizing, N+1 firm capacity, and ISO 8573-1 air quality checks.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "service_type": { "type": "string", "enum": ["plant_air", "instrument_air", "oil_free_process", "industrial_vacuum"] },
                    "pipe_material": { "type": "string", "enum": ["carbon_steel", "stainless_steel", "aluminum_extruded"] },
                    "peak_demand_fad_m3_min": { "type": "number" },
                    "diversity_factor": { "type": "number" },
                    "working_pressure_kpa_abs": { "type": "number" },
                    "compressor_unit_capacity_m3_min": { "type": "number" },
                    "compressor_unit_count": { "type": "integer", "minimum": 1, "maximum": 32 },
                    "receiver_volume_m3": { "type": "number" },
                    "header_diameter_mm": { "type": "number" },
                    "equivalent_header_length_m": { "type": "number" },
                    "pressure_dew_point_c": { "type": "number" },
                    "oil_free_certified": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_ups_generator",
            description: "List, create, or delete IEEE 446 / NFPA 110 / Uptime Tier I-IV UPS and standby generator plants with N/N+1/N+2/2N/2N+1 firm loading, IEEE 485 battery sizing, fuel autonomy, and ATS transfer-time verification.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "tier_level": { "type": "string", "enum": ["tier_1", "tier_2", "tier_3", "tier_4"] },
                    "redundancy_topology": { "type": "string", "enum": ["n", "n_plus_1", "n_plus_2", "2n", "2n_plus_1"] },
                    "critical_it_load_kw": { "type": "number" },
                    "mechanical_aux_load_kw": { "type": "number" },
                    "power_factor": { "type": "number" },
                    "ups_module_kva": { "type": "number" },
                    "ups_module_count": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "ups_efficiency": { "type": "number" },
                    "battery_runtime_min": { "type": "number" },
                    "battery_bank_kwh": { "type": "number" },
                    "generator_unit_kw": { "type": "number" },
                    "generator_unit_count": { "type": "integer", "minimum": 1, "maximum": 32 },
                    "fuel_storage_hours": { "type": "number" },
                    "ats_transfer_time_s": { "type": "number" },
                    "dual_bus_sts_installed": { "type": "boolean" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_airport_terminal",
            description: "List, create, or delete IATA ADRM (11th Ed.) / FAA AC 150/5360-13A airport terminal passenger flow, gate count, holdroom LoS, security checkpoint lane, and baggage claim carousel sizing assessments.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "aircraft_mix": { "type": "string", "enum": ["regional", "narrowbody", "mixed", "widebody"] },
                    "target_los": { "type": "string", "enum": ["optimum", "suboptimum"] },
                    "peak_hour_departing_pax": { "type": "integer", "minimum": 1 },
                    "peak_hour_arriving_pax": { "type": "integer", "minimum": 1 },
                    "avg_seats_per_flight": { "type": "integer", "minimum": 1 },
                    "turnaround_min": { "type": "number" },
                    "gate_count": { "type": "integer", "minimum": 1 },
                    "holdroom_area_m2": { "type": "number" },
                    "security_lanes": { "type": "integer", "minimum": 1 },
                    "lane_throughput_pax_hr": { "type": "number" },
                    "baggage_carousels": { "type": "integer", "minimum": 1 },
                    "carousel_claim_length_m": { "type": "number" },
                    "baggage_hall_area_m2": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_tunnel_ventilation",
            description: "List, create, or delete NFPA 130 (2023) Annex B / ASHRAE Ch. 15 transit tunnel ventilation, Kennedy iterative critical velocity with downhill slope factor, Darcy-Weisbach/Swamee-Jain wall friction, jet-fan thrust, and 4-min/6-min station emergency egress assessments.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "lining_material": { "type": "string", "enum": ["smooth_precast", "concrete_lined", "shotcrete"] },
                    "tunnel_length_m": { "type": "number" },
                    "tunnel_area_m2": { "type": "number" },
                    "tunnel_height_m": { "type": "number" },
                    "tunnel_grade_pct": { "type": "number" },
                    "design_fire_mw": { "type": "number" },
                    "jet_fan_thrust_n": { "type": "number" },
                    "jet_fan_count": { "type": "integer", "minimum": 1 },
                    "platform_occupant_load": { "type": "integer", "minimum": 1 },
                    "platform_egress_width_m": { "type": "number" },
                    "total_egress_width_m": { "type": "number" },
                    "max_travel_distance_m": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
        McpToolSpec {
            name: "revcraft_manage_pedestrian_bridge",
            description: "List, create, or delete AASHTO LRFD Pedestrian Bridge / AISC Design Guide 11 / ISO 10137 skybridge and concourse deck live-load, L/360 deflection, vertical/lateral fundamental frequency, and synchronous walking acceleration assessments.",
            min_role: Role::Viewer,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "delete"] },
                    "id": { "type": "integer", "minimum": 1, "maximum": 4294967295u64 },
                    "name": { "type": "string" },
                    "support_condition": { "type": "string", "enum": ["simply_supported", "continuous_two_span", "fixed_fixed"] },
                    "environment_class": { "type": "string", "enum": ["indoor_concourse", "outdoor_skybridge"] },
                    "span_length_m": { "type": "number" },
                    "deck_clear_width_m": { "type": "number" },
                    "dead_load_kpa": { "type": "number" },
                    "design_live_load_kpa": { "type": "number" },
                    "flexural_rigidity_ei_mn_m2": { "type": "number" },
                    "lateral_frequency_hz": { "type": "number" },
                    "damping_ratio": { "type": "number" },
                    "locked": { "type": "boolean" }
                }
            }),
        },
    ]
}

fn phase49_code_design_saf_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["project_name", "design_code"],
        "anyOf": [
            { "required": ["beam"] },
            { "required": ["column"] },
            { "required": ["saf_workbook"] }
        ],
        "properties": {
            "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "design_code": { "type": "string", "enum": ["ec2", "en1992", "aci318_19", "aci318-19"] },
            "beam": {
                "type": "object",
                "additionalProperties": false,
                "required": ["width_mm", "depth_mm", "effective_depth_mm", "span_m", "fck_or_fc_mpa", "fyk_or_fy_mpa", "as_tension_mm2", "m_ed_knm", "v_ed_kn"],
                "properties": {
                    "width_mm": { "type": "number", "exclusiveMinimum": 50.0, "maximum": 10000.0 },
                    "depth_mm": { "type": "number", "exclusiveMinimum": 50.0, "maximum": 10000.0 },
                    "effective_depth_mm": { "type": "number", "exclusiveMinimum": 30.0, "maximum": 10000.0 },
                    "span_m": { "type": "number", "exclusiveMinimum": 0.2, "maximum": 100.0 },
                    "fck_or_fc_mpa": { "type": "number", "minimum": 12.0, "maximum": 90.0 },
                    "fyk_or_fy_mpa": { "type": "number", "minimum": 200.0, "maximum": 700.0 },
                    "as_tension_mm2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 500000.0 },
                    "asw_over_s_mm2_per_mm": { "type": "number", "minimum": 0.0, "maximum": 50.0 },
                    "cot_theta": { "type": "number", "minimum": 1.0, "maximum": 2.5 },
                    "m_ed_knm": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                    "v_ed_kn": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                    "support_condition": { "type": "string", "enum": ["simply_supported", "one_end_continuous", "both_ends_continuous", "cantilever"] }
                }
            },
            "column": {
                "type": "object",
                "additionalProperties": false,
                "required": ["width_mm", "depth_mm", "fck_or_fc_mpa", "fyk_or_fy_mpa", "as_total_mm2", "n_ed_kn"],
                "properties": {
                    "width_mm": { "type": "number", "exclusiveMinimum": 100.0, "maximum": 10000.0 },
                    "depth_mm": { "type": "number", "exclusiveMinimum": 100.0, "maximum": 10000.0 },
                    "fck_or_fc_mpa": { "type": "number", "minimum": 12.0, "maximum": 90.0 },
                    "fyk_or_fy_mpa": { "type": "number", "minimum": 200.0, "maximum": 700.0 },
                    "as_total_mm2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                    "n_ed_kn": { "type": "number", "minimum": 0.0, "maximum": 10000000.0 }
                }
            },
            "saf_workbook": {
                "type": "object",
                "additionalProperties": false,
                "required": ["saf_version", "global_coord_system", "lcs_cross_section", "unit_system", "worksheets"],
                "properties": {
                    "saf_version": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "global_coord_system": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "lcs_cross_section": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "unit_system": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "worksheets": { "type": "array", "maxItems": 64, "items": { "type": "string", "minLength": 1, "maxLength": 128 } },
                    "sample_cell_values": { "type": "array", "maxItems": 256, "items": { "type": "string", "maxLength": 512 } }
                }
            }
        }
    })
}

fn phase49_fea_solver_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["model_name", "node_count"],
        "properties": {
            "model_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "target_arch": { "type": "string", "enum": ["native", "wasm32"] },
            "dofs_per_node": { "type": "integer", "minimum": 1, "maximum": 12 },
            "max_diag_stiffness": { "type": "number", "exclusiveMinimum": 0.0 },
            "node_count": { "type": "integer", "minimum": 1, "maximum": 512 },
            "edges": {
                "type": "array",
                "maxItems": 2048,
                "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "integer", "minimum": 0 } }
            },
            "benchmarks": {
                "type": "array",
                "maxItems": 32,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "span_m", "e_mpa", "load_value", "computed_deflection_mm"],
                    "properties": {
                        "kind": { "type": "string", "enum": ["euler_bernoulli_cantilever", "simply_supported_udl", "fixed_fixed_udl", "navier_square_plate"] },
                        "span_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 200.0 },
                        "thickness_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10.0 },
                        "e_mpa": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000000.0 },
                        "nu": { "type": "number", "minimum": 0.0, "maximum": 0.49 },
                        "i_m4": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 },
                        "load_value": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000000.0 },
                        "computed_deflection_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                        "computed_reaction_kn": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0 },
                        "tolerance_pct": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 50.0 }
                    }
                }
            },
            "curve_members": {
                "type": "array",
                "maxItems": 128,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "start", "end"],
                    "properties": {
                        "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "start": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } },
                        "end": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } }
                    }
                }
            },
            "split_tol_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 }
        }
    })
}

fn phase49_pointcloud_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["scan_name", "voxel_m", "points"],
        "properties": {
            "scan_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "voxel_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10.0 },
            "max_planes": { "type": "integer", "minimum": 1, "maximum": 16 },
            "dist_tol_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 2.0 },
            "min_inliers": { "type": "integer", "minimum": 3, "maximum": 5000 },
            "las_header": {
                "type": "object",
                "additionalProperties": false,
                "required": ["magic", "version_major", "version_minor", "header_size", "point_data_record_format", "point_data_record_length", "offset_to_point_data", "point_count", "file_size_bytes", "scale", "offset"],
                "properties": {
                    "magic": { "type": "string", "minLength": 1, "maxLength": 16 },
                    "version_major": { "type": "integer", "minimum": 0, "maximum": 255 },
                    "version_minor": { "type": "integer", "minimum": 0, "maximum": 255 },
                    "header_size": { "type": "integer", "minimum": 0, "maximum": 65535 },
                    "point_data_record_format": { "type": "integer", "minimum": 0, "maximum": 63 },
                    "point_data_record_length": { "type": "integer", "minimum": 0, "maximum": 65535 },
                    "offset_to_point_data": { "type": "integer", "minimum": 0 },
                    "point_count": { "type": "integer", "minimum": 0 },
                    "file_size_bytes": { "type": "integer", "minimum": 0 },
                    "scale": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "exclusiveMinimum": 0.0 } },
                    "offset": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number" } }
                }
            },
            "points": {
                "type": "array",
                "minItems": 3,
                "maxItems": 5000,
                "items": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0 } }
            }
        }
    })
}

fn phase49_4d5d_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["project_name", "tasks"],
        "properties": {
            "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "aace_class": { "type": "integer", "minimum": 1, "maximum": 5 },
            "cci": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10.0 },
            "data_date_days": { "type": "number", "minimum": 0.0, "maximum": 100000.0 },
            "tasks": {
                "type": "array",
                "minItems": 1,
                "maxItems": 256,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "name", "duration_days"],
                    "properties": {
                        "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "duration_days": { "type": "number", "minimum": 0.0, "maximum": 10000.0 },
                        "phase": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "planned_cost": { "type": "number", "minimum": 0.0, "maximum": 1000000000000.0 },
                        "percent_complete": { "type": "number", "minimum": 0.0, "maximum": 100.0 },
                        "actual_cost": { "type": "number", "minimum": 0.0, "maximum": 1000000000000.0 }
                    }
                }
            },
            "dependencies": {
                "type": "array",
                "maxItems": 1024,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["pred_id", "succ_id"],
                    "properties": {
                        "pred_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "succ_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "kind": { "type": "string", "enum": ["FS", "SS", "FF", "SF"] },
                        "lag_days": { "type": "number", "minimum": -1000.0, "maximum": 1000.0 }
                    }
                }
            },
            "qto_items": {
                "type": "array",
                "maxItems": 512,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["csi_division", "description", "uom", "quantity", "unit_rate"],
                    "properties": {
                        "csi_division": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "description": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "uom": { "type": "string", "minLength": 1, "maxLength": 32 },
                        "quantity": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0 },
                        "opening_deduction_qty": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0 },
                        "unit_rate": { "type": "number", "minimum": 0.0, "maximum": 1000000000.0 }
                    }
                }
            }
        }
    })
}

fn phase51_rvt_cfb_binary_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["container_name"],
        "anyOf": [
            { "required": ["basic_file_info"] },
            { "required": ["history_guids"] },
            { "required": ["parameter_set"] },
            { "required": ["part_atom_solids"] }
        ],
        "properties": {
            "container_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "basic_file_info": {
                "type": "object",
                "additionalProperties": false,
                "required": ["revit_year", "format_label", "username", "elem_table_stride_bytes", "element_ids", "partition_id", "partition_payload_bytes"],
                "properties": {
                    "revit_year": { "type": "integer", "minimum": 2018, "maximum": 2026 },
                    "format_label": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "username": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "central_path": { "type": "string", "maxLength": 512 },
                    "elem_table_stride_bytes": { "type": "integer", "minimum": 1, "maximum": 256 },
                    "element_ids": { "type": "array", "maxItems": 256, "items": { "type": "integer", "minimum": 0 } },
                    "partition_id": { "type": "integer", "minimum": 0 },
                    "partition_payload_bytes": { "type": "integer", "minimum": 0 }
                }
            },
            "history_guids": {
                "type": "array",
                "minItems": 1,
                "maxItems": 128,
                "items": { "type": "string", "minLength": 1, "maxLength": 64 }
            },
            "parameter_set": {
                "type": "array",
                "minItems": 1,
                "maxItems": 256,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "kind", "value_si"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "kind": { "type": "string", "enum": ["length", "area", "volume", "angle_deg"] },
                        "value_si": { "type": "number", "minimum": -1000000000000.0, "maximum": 1000000000000.0 },
                        "shared_guid": { "type": "string", "maxLength": 64 }
                    }
                }
            },
            "part_atom_solids": {
                "type": "object",
                "additionalProperties": false,
                "required": ["family_name", "omniclass_number", "solids"],
                "properties": {
                    "family_name": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "omniclass_number": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "solids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["kind", "width_m", "depth_m", "height_m"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["extrusion", "sweep", "revolve", "blend"] },
                                "width_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 },
                                "depth_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 },
                                "height_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 },
                                "revolve_angle_deg": { "type": "number", "minimum": -3600.0, "maximum": 3600.0 }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn phase51_rvt_native_geometry_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["assembly_name"],
        "anyOf": [
            { "required": ["compound_layers"] },
            { "required": ["gelement_transform"] },
            { "required": ["mep_connectors"] },
            { "required": ["structural_beam_mullion"] }
        ],
        "properties": {
            "assembly_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "compound_layers": {
                "type": "object",
                "additionalProperties": false,
                "required": ["revit_year", "record_size_bytes", "layers"],
                "properties": {
                    "revit_year": { "type": "integer", "minimum": 2018, "maximum": 2026 },
                    "record_size_bytes": { "type": "integer", "minimum": 1, "maximum": 256 },
                    "layers": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["material_id", "thickness_mm"],
                            "properties": {
                                "material_id": { "type": "integer", "minimum": 0 },
                                "thickness_mm": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 5000.0 }
                            }
                        }
                    }
                }
            },
            "gelement_transform": {
                "type": "object",
                "additionalProperties": false,
                "required": ["basis_x", "basis_y", "basis_z", "origin_m", "local_min_m", "local_max_m"],
                "properties": {
                    "basis_x": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10.0, "maximum": 10.0 } },
                    "basis_y": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10.0, "maximum": 10.0 } },
                    "basis_z": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10.0, "maximum": 10.0 } },
                    "origin_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "local_min_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "local_max_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "nested_symbol_edges": {
                        "type": "array",
                        "maxItems": 128,
                        "items": { "type": "array", "minItems": 2, "maxItems": 2, "items": { "type": "string", "minLength": 1, "maxLength": 64 } }
                    }
                }
            },
            "mep_connectors": {
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "connector_indices"],
                "properties": {
                    "kind": { "type": "string", "enum": ["duct", "cable_tray", "pipe"] },
                    "width_ft": { "type": "number" },
                    "height_ft": { "type": "number" },
                    "diameter_ft": { "type": "number" },
                    "direction_unit": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10.0, "maximum": 10.0 } },
                    "connector_indices": { "type": "array", "minItems": 1, "maxItems": 64, "items": { "type": "integer", "minimum": 0 } }
                }
            },
            "structural_beam_mullion": {
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "length_m", "width_m", "depth_m"],
                "properties": {
                    "kind": { "type": "string", "enum": ["beam", "mullion_vertical", "transom_panel"] },
                    "length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 500.0 },
                    "width_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 500.0 },
                    "depth_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 500.0 }
                }
            }
        }
    })
}

fn phase51_electrical_steel_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["project_name"],
        "anyOf": [
            { "required": ["electrical_panel"] },
            { "required": ["steel_connection"] }
        ],
        "properties": {
            "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "electrical_panel": {
                "type": "object",
                "additionalProperties": false,
                "required": ["panel_name", "phases", "line_voltage_v", "main_breaker_amps", "circuits"],
                "properties": {
                    "panel_name": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "phases": { "type": "integer", "enum": [1, 3] },
                    "line_voltage_v": { "type": "number", "exclusiveMinimum": 10.0, "maximum": 50000.0 },
                    "main_breaker_amps": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 10000.0 },
                    "circuits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["circuit_id", "phase", "load_va", "breaker_amps"],
                            "properties": {
                                "circuit_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "phase": { "type": "string", "enum": ["A", "B", "C", "ABC"] },
                                "load_va": { "type": "number", "minimum": 0.0, "maximum": 100000000.0 },
                                "continuous": { "type": "boolean" },
                                "breaker_amps": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 5000.0 }
                            }
                        }
                    }
                }
            },
            "steel_connection": {
                "type": "object",
                "additionalProperties": false,
                "required": ["connection_id", "bolt_grade", "bolt_diameter_mm", "bolt_count", "factored_shear_kn"],
                "properties": {
                    "connection_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "bolt_grade": { "type": "string", "enum": ["A325", "A490"] },
                    "bolt_diameter_mm": { "type": "number", "exclusiveMinimum": 6.0, "maximum": 64.0 },
                    "bolt_count": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "factored_shear_kn": { "type": "number", "minimum": 0.0, "maximum": 50000.0 },
                    "factored_tension_kn": { "type": "number", "minimum": 0.0, "maximum": 50000.0 },
                    "weld_fexx_mpa": { "type": "number", "exclusiveMinimum": 200.0, "maximum": 1000.0 },
                    "weld_leg_mm": { "type": "number", "exclusiveMinimum": 2.0, "maximum": 50.0 },
                    "weld_length_mm": { "type": "number", "exclusiveMinimum": 10.0, "maximum": 20000.0 }
                }
            }
        }
    })
}

fn phase51_studio_viewport_csp_schema() -> Value {
    let obb_schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["center_m", "half_extents_m", "yaw_deg"],
        "properties": {
            "center_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
            "half_extents_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 250.0 } },
            "yaw_deg": { "type": "number", "minimum": -360.0, "maximum": 360.0 }
        }
    });
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["surface_name"],
        "anyOf": [
            { "required": ["csp_audit"] },
            { "required": ["ws_ticket_audit"] },
            { "required": ["section_box_clip"] },
            { "required": ["obb_sat_clash"] }
        ],
        "properties": {
            "surface_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "csp_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["csp_header"],
                "properties": {
                    "csp_header": { "type": "string", "minLength": 1, "maxLength": 2048 },
                    "source_snippets": { "type": "array", "maxItems": 64, "items": { "type": "string", "maxLength": 2048 } }
                }
            },
            "ws_ticket_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ticket_hex_len", "ttl_s", "per_user_active", "global_active", "hashed_sha256_storage"],
                "properties": {
                    "ticket_hex_len": { "type": "integer", "minimum": 0, "maximum": 1024 },
                    "ttl_s": { "type": "integer", "minimum": 0, "maximum": 86400 },
                    "per_user_active": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "global_active": { "type": "integer", "minimum": 0, "maximum": 100000 },
                    "hashed_sha256_storage": { "type": "boolean" }
                }
            },
            "section_box_clip": {
                "type": "object",
                "additionalProperties": false,
                "required": ["box_min_m", "box_max_m", "elem_min_m", "elem_max_m"],
                "properties": {
                    "box_min_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "box_max_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "elem_min_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                    "elem_max_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } }
                }
            },
            "obb_sat_clash": {
                "type": "object",
                "additionalProperties": false,
                "required": ["box_a", "box_b"],
                "properties": {
                    "box_a": obb_schema,
                    "box_b": obb_schema,
                    "clearance_tolerance_m": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                }
            }
        }
    })
}

fn phase52_foundation_geotech_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["foundation_name"],
        "anyOf": [
            { "required": ["spread_footing"] },
            { "required": ["pile_cap"] }
        ],
        "properties": {
            "foundation_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "spread_footing": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "length_m", "width_m", "thickness_m", "cover_m",
                    "col_x_m", "col_y_m", "fc_mpa",
                    "service_axial_kn", "service_moment_x_knm", "service_shear_kn",
                    "factored_axial_kn", "allowable_bearing_kpa", "friction_coeff"
                ],
                "properties": {
                    "length_m": { "type": "number", "exclusiveMinimum": 0.3, "maximum": 50.0 },
                    "width_m": { "type": "number", "exclusiveMinimum": 0.3, "maximum": 50.0 },
                    "thickness_m": { "type": "number", "exclusiveMinimum": 0.15, "maximum": 5.0 },
                    "cover_m": { "type": "number", "minimum": 0.025, "maximum": 0.25 },
                    "col_x_m": { "type": "number", "exclusiveMinimum": 0.1, "maximum": 50.0 },
                    "col_y_m": { "type": "number", "exclusiveMinimum": 0.1, "maximum": 50.0 },
                    "fc_mpa": { "type": "number", "minimum": 17.0, "maximum": 100.0 },
                    "service_axial_kn": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                    "service_moment_x_knm": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0, "description": "Service overturning moment in the X-Z plane acting along length_m (e = |M|/P vs length_m/6)." },
                    "service_shear_kn": { "type": "number", "minimum": 0.0, "maximum": 1000000.0 },
                    "factored_axial_kn": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 2000000.0 },
                    "allowable_bearing_kpa": { "type": "number", "exclusiveMinimum": 10.0, "maximum": 5000.0 },
                    "friction_coeff": { "type": "number", "exclusiveMinimum": 0.05, "maximum": 1.5 }
                }
            },
            "pile_cap": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "pile_diameter_m", "pile_spacing_m", "rows", "cols",
                    "pile_capacity_kn", "axial_load_kn", "moment_x_knm", "moment_y_knm"
                ],
                "properties": {
                    "pile_diameter_m": { "type": "number", "exclusiveMinimum": 0.15, "maximum": 3.0 },
                    "pile_spacing_m": { "type": "number", "exclusiveMinimum": 0.3, "maximum": 20.0 },
                    "rows": { "type": "integer", "minimum": 1, "maximum": 20 },
                    "cols": { "type": "integer", "minimum": 1, "maximum": 20 },
                    "pile_capacity_kn": { "type": "number", "exclusiveMinimum": 10.0, "maximum": 50000.0 },
                    "axial_load_kn": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                    "moment_x_knm": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0, "description": "Bending moment about X-axis (induces reactions proportional to pile y-coordinate)." },
                    "moment_y_knm": { "type": "number", "minimum": -1000000.0, "maximum": 1000000.0, "description": "Bending moment about Y-axis (induces reactions proportional to pile x-coordinate)." }
                }
            }
        }
    })
}

fn phase52_fire_life_safety_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["floor_name"],
        "anyOf": [
            { "required": ["egress_floor"] },
            { "required": ["fire_barriers"] }
        ],
        "properties": {
            "floor_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "egress_floor": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "occupancy", "floor_area_m2", "sprinklered", "exit_count",
                    "stair_clear_width_mm", "door_clear_width_mm", "floor_diagonal_m",
                    "exit_separation_m", "max_travel_distance_m", "common_path_m"
                ],
                "properties": {
                    "occupancy": {
                        "type": "string",
                        "enum": [
                            "business", "assembly_unconcentrated", "assembly_concentrated",
                            "mercantile", "residential", "educational", "storage", "industrial"
                        ]
                    },
                    "floor_area_m2": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 500000.0 },
                    "sprinklered": { "type": "boolean" },
                    "exit_count": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "stair_clear_width_mm": { "type": "number", "exclusiveMinimum": 200.0, "maximum": 20000.0 },
                    "door_clear_width_mm": { "type": "number", "exclusiveMinimum": 200.0, "maximum": 20000.0 },
                    "floor_diagonal_m": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 5000.0 },
                    "exit_separation_m": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                    "max_travel_distance_m": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                    "common_path_m": { "type": "number", "minimum": 0.0, "maximum": 5000.0 }
                }
            },
            "fire_barriers": {
                "type": "array",
                "minItems": 1,
                "maxItems": 128,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["barrier_id", "wall_rating_hr", "opening_rating_hr", "opening_kind"],
                    "properties": {
                        "barrier_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "wall_rating_hr": { "type": "number", "minimum": 0.5, "maximum": 4.0 },
                        "opening_rating_hr": { "type": "number", "minimum": 0.0, "maximum": 4.0 },
                        "opening_kind": { "type": "string", "enum": ["door", "window", "damper"] }
                    }
                }
            }
        }
    })
}

fn phase52_plumbing_sanitary_storm_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["system_name"],
        "anyOf": [
            { "required": ["domestic_water"] },
            { "required": ["sanitary_dwv"] },
            { "required": ["storm_drain"] }
        ],
        "properties": {
            "system_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "domestic_water": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "total_wsfu", "flush_valve_predominant", "hot_water", "pipe_diameter_mm",
                    "supply_pressure_kpa", "static_elevation_m", "friction_loss_kpa", "min_fixture_pressure_kpa"
                ],
                "properties": {
                    "total_wsfu": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                    "flush_valve_predominant": { "type": "boolean" },
                    "hot_water": { "type": "boolean" },
                    "pipe_diameter_mm": { "type": "number", "exclusiveMinimum": 10.0, "maximum": 600.0 },
                    "supply_pressure_kpa": { "type": "number", "exclusiveMinimum": 10.0, "maximum": 2000.0 },
                    "static_elevation_m": { "type": "number", "minimum": -50.0, "maximum": 500.0 },
                    "friction_loss_kpa": { "type": "number", "minimum": 0.0, "maximum": 2000.0 },
                    "min_fixture_pressure_kpa": { "type": "number", "minimum": 20.0, "maximum": 600.0 }
                }
            },
            "sanitary_dwv": {
                "type": "object",
                "additionalProperties": false,
                "required": ["pipe_diameter_mm", "slope_pct", "manning_n", "total_dfu"],
                "properties": {
                    "pipe_diameter_mm": { "type": "number", "exclusiveMinimum": 32.0, "maximum": 1200.0 },
                    "slope_pct": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 25.0 },
                    "manning_n": { "type": "number", "minimum": 0.008, "maximum": 0.030 },
                    "total_dfu": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 50000.0 }
                }
            },
            "storm_drain": {
                "type": "object",
                "additionalProperties": false,
                "required": ["roof_area_m2", "rainfall_mm_hr", "runoff_coeff", "leader_diameter_mm", "leader_count"],
                "properties": {
                    "roof_area_m2": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 500000.0 },
                    "rainfall_mm_hr": { "type": "number", "exclusiveMinimum": 5.0, "maximum": 500.0 },
                    "runoff_coeff": { "type": "number", "minimum": 0.1, "maximum": 1.0 },
                    "leader_diameter_mm": { "type": "number", "exclusiveMinimum": 50.0, "maximum": 600.0 },
                    "leader_count": { "type": "integer", "minimum": 1, "maximum": 128 }
                }
            }
        }
    })
}

fn phase52_lighting_photometric_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["space_name"],
        "anyOf": [
            { "required": ["photometrics"] },
            { "required": ["lpd_audit"] }
        ],
        "properties": {
            "space_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "photometrics": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "space_type", "length_m", "width_m", "cavity_height_m",
                    "luminaire_count", "lumens_per_luminaire", "watts_per_luminaire",
                    "cu", "llf", "spacing_m", "max_spacing_ratio"
                ],
                "properties": {
                    "space_type": { "type": "string", "enum": ["office", "classroom", "corridor", "warehouse", "lab", "retail"] },
                    "length_m": { "type": "number", "exclusiveMinimum": 0.5, "maximum": 500.0 },
                    "width_m": { "type": "number", "exclusiveMinimum": 0.5, "maximum": 500.0 },
                    "cavity_height_m": { "type": "number", "exclusiveMinimum": 0.5, "maximum": 30.0 },
                    "luminaire_count": { "type": "integer", "minimum": 1, "maximum": 10000 },
                    "lumens_per_luminaire": { "type": "number", "exclusiveMinimum": 50.0, "maximum": 200000.0 },
                    "watts_per_luminaire": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 2000.0 },
                    "cu": { "type": "number", "minimum": 0.05, "maximum": 1.0 },
                    "llf": { "type": "number", "minimum": 0.1, "maximum": 1.0 },
                    "spacing_m": { "type": "number", "exclusiveMinimum": 0.1, "maximum": 100.0 },
                    "max_spacing_ratio": { "type": "number", "minimum": 0.5, "maximum": 2.5 }
                }
            },
            "lpd_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["space_type", "floor_area_m2", "connected_watts", "daylight_control_credit_pct"],
                "properties": {
                    "space_type": { "type": "string", "enum": ["office", "classroom", "corridor", "warehouse", "lab", "retail"] },
                    "floor_area_m2": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 500000.0 },
                    "connected_watts": { "type": "number", "minimum": 0.0, "maximum": 10000000.0 },
                    "daylight_control_credit_pct": { "type": "number", "minimum": 0.0, "maximum": 30.0 }
                }
            }
        }
    })
}

fn phase53_seismic_wind_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["building_name"],
        "anyOf": [
            { "required": ["seismic_elf"] },
            { "required": ["wind_mwfrs"] }
        ],
        "properties": {
            "building_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "seismic_elf": {
                "type": "object",
                "additionalProperties": false,
                "required": ["sds", "sd1", "s1", "risk_category", "structural_system", "r_factor", "cd_factor", "stories"],
                "properties": {
                    "sds": { "type": "number", "minimum": 0.01, "maximum": 4.0 },
                    "sd1": { "type": "number", "minimum": 0.01, "maximum": 3.0 },
                    "s1": { "type": "number", "minimum": 0.0, "maximum": 3.0 },
                    "risk_category": { "type": "string", "enum": ["I", "II", "III", "IV"] },
                    "structural_system": { "type": "string", "enum": ["steel_moment", "concrete_moment", "eccentric_braced", "other"] },
                    "r_factor": { "type": "number", "minimum": 1.0, "maximum": 8.0 },
                    "cd_factor": { "type": "number", "minimum": 1.0, "maximum": 6.5 },
                    "stories": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["story_id", "elevation_m", "story_height_m", "weight_kn", "elastic_drift_mm"],
                            "properties": {
                                "story_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "elevation_m": { "type": "number", "minimum": 0.5, "maximum": 600.0 },
                                "story_height_m": { "type": "number", "minimum": 1.5, "maximum": 30.0 },
                                "weight_kn": { "type": "number", "minimum": 1.0, "maximum": 10000000.0 },
                                "elastic_drift_mm": { "type": "number", "minimum": 0.0, "maximum": 2000.0 }
                            }
                        }
                    }
                }
            },
            "wind_mwfrs": {
                "type": "object",
                "additionalProperties": false,
                "required": ["basic_wind_speed_m_s", "exposure", "height_m", "width_b_m", "depth_l_m", "kzt", "ke"],
                "properties": {
                    "basic_wind_speed_m_s": { "type": "number", "minimum": 15.0, "maximum": 120.0 },
                    "exposure": { "type": "string", "enum": ["B", "C", "D"] },
                    "height_m": { "type": "number", "minimum": 3.0, "maximum": 600.0 },
                    "width_b_m": { "type": "number", "minimum": 2.0, "maximum": 500.0 },
                    "depth_l_m": { "type": "number", "minimum": 2.0, "maximum": 500.0 },
                    "kzt": { "type": "number", "minimum": 1.0, "maximum": 3.0 },
                    "ke": { "type": "number", "minimum": 0.5, "maximum": 1.0 }
                }
            }
        }
    })
}

fn phase53_embodied_carbon_lca_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["project_name", "gross_floor_area_m2", "target_benchmark", "materials"],
        "properties": {
            "project_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "gross_floor_area_m2": { "type": "number", "minimum": 10.0, "maximum": 2000000.0 },
            "target_benchmark": { "type": "string", "enum": ["riba_2030_domestic", "riba_2030_office", "riba_2030_school"] },
            "baseline_intensity_kgco2e_m2": { "type": "number", "minimum": 50.0, "maximum": 5000.0 },
            "materials": {
                "type": "array",
                "minItems": 1,
                "maxItems": 64,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "category", "mass_kg", "ec_factor_a1_a3_kgco2e_per_kg", "transport_distance_km", "transport_mode", "waste_pct"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "mass_kg": { "type": "number", "minimum": 0.1, "maximum": 1000000000.0 },
                        "ec_factor_a1_a3_kgco2e_per_kg": { "type": "number", "minimum": -2.0, "maximum": 50.0 },
                        "transport_distance_km": { "type": "number", "minimum": 0.0, "maximum": 30000.0 },
                        "transport_mode": { "type": "string", "enum": ["truck", "rail", "ship"] },
                        "waste_pct": { "type": "number", "minimum": 0.0, "maximum": 30.0 }
                    }
                }
            }
        }
    })
}

fn phase53_hvac_psychrometrics_load_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["zone_name"],
        "anyOf": [
            { "required": ["psychrometrics"] },
            { "required": ["ventilation_coil"] }
        ],
        "properties": {
            "zone_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "psychrometrics": {
                "type": "object",
                "additionalProperties": false,
                "required": ["dry_bulb_c", "rh_pct", "barometric_kpa"],
                "properties": {
                    "dry_bulb_c": { "type": "number", "minimum": -20.0, "maximum": 60.0 },
                    "rh_pct": { "type": "number", "minimum": 1.0, "maximum": 100.0 },
                    "barometric_kpa": { "type": "number", "minimum": 70.0, "maximum": 110.0 }
                }
            },
            "ventilation_coil": {
                "type": "object",
                "additionalProperties": false,
                "required": ["space_type", "floor_area_m2", "occupants", "ez_effectiveness", "supplied_oa_l_s", "supply_airflow_l_s", "entering_db_c", "entering_rh_pct", "leaving_db_c", "leaving_rh_pct", "rated_coil_kw"],
                "properties": {
                    "space_type": { "type": "string", "enum": ["office", "classroom", "conference", "retail", "lobby", "residential"] },
                    "floor_area_m2": { "type": "number", "minimum": 2.0, "maximum": 100000.0 },
                    "occupants": { "type": "integer", "minimum": 0, "maximum": 50000 },
                    "ez_effectiveness": { "type": "number", "minimum": 0.5, "maximum": 1.2 },
                    "supplied_oa_l_s": { "type": "number", "minimum": 0.0, "maximum": 500000.0 },
                    "supply_airflow_l_s": { "type": "number", "minimum": 10.0, "maximum": 1000000.0 },
                    "entering_db_c": { "type": "number", "minimum": 10.0, "maximum": 55.0 },
                    "entering_rh_pct": { "type": "number", "minimum": 5.0, "maximum": 100.0 },
                    "leaving_db_c": { "type": "number", "minimum": 4.0, "maximum": 30.0 },
                    "leaving_rh_pct": { "type": "number", "minimum": 10.0, "maximum": 100.0 },
                    "rated_coil_kw": { "type": "number", "minimum": 0.5, "maximum": 50000.0 }
                }
            }
        }
    })
}

fn phase53_vertical_transport_ada_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["site_name"],
        "anyOf": [
            { "required": ["elevator_traffic"] },
            { "required": ["ada_ramp"] },
            { "required": ["ada_parking"] }
        ],
        "properties": {
            "site_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "elevator_traffic": {
                "type": "object",
                "additionalProperties": false,
                "required": ["building_type", "population", "served_floors", "floor_height_m", "car_capacity_persons", "rated_speed_m_s", "num_cars", "door_open_close_s", "passenger_transfer_s"],
                "properties": {
                    "building_type": { "type": "string", "enum": ["office", "residential", "hotel"] },
                    "population": { "type": "integer", "minimum": 1, "maximum": 100000 },
                    "served_floors": { "type": "integer", "minimum": 2, "maximum": 120 },
                    "floor_height_m": { "type": "number", "minimum": 2.5, "maximum": 10.0 },
                    "car_capacity_persons": { "type": "integer", "minimum": 4, "maximum": 30 },
                    "rated_speed_m_s": { "type": "number", "minimum": 0.5, "maximum": 12.0 },
                    "num_cars": { "type": "integer", "minimum": 1, "maximum": 24 },
                    "door_open_close_s": { "type": "number", "minimum": 2.0, "maximum": 10.0 },
                    "passenger_transfer_s": { "type": "number", "minimum": 0.8, "maximum": 3.0 },
                    "acceleration_m_s2": { "type": "number", "minimum": 0.4, "maximum": 2.0 },
                    "jerk_m_s3": { "type": "number", "minimum": 0.5, "maximum": 4.0 }
                }
            },
            "ada_ramp": {
                "type": "object",
                "additionalProperties": false,
                "required": ["rise_mm", "run_mm", "clear_width_mm", "top_landing_mm", "bottom_landing_mm", "has_handrails"],
                "properties": {
                    "rise_mm": { "type": "number", "minimum": 1.0, "maximum": 5000.0 },
                    "run_mm": { "type": "number", "minimum": 100.0, "maximum": 100000.0 },
                    "clear_width_mm": { "type": "number", "minimum": 300.0, "maximum": 10000.0 },
                    "top_landing_mm": { "type": "number", "minimum": 300.0, "maximum": 10000.0 },
                    "bottom_landing_mm": { "type": "number", "minimum": 300.0, "maximum": 10000.0 },
                    "has_handrails": { "type": "boolean" }
                }
            },
            "ada_parking": {
                "type": "object",
                "additionalProperties": false,
                "required": ["total_spaces", "accessible_spaces", "van_accessible_spaces"],
                "properties": {
                    "total_spaces": { "type": "integer", "minimum": 1, "maximum": 100000 },
                    "accessible_spaces": { "type": "integer", "minimum": 0, "maximum": 100000 },
                    "van_accessible_spaces": { "type": "integer", "minimum": 0, "maximum": 100000 }
                }
            }
        }
    })
}

fn phase50_mep_gga_duct_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["system_name"],
        "anyOf": [
            { "required": ["pipe_network"] },
            { "required": ["duct_tree"] }
        ],
        "properties": {
            "system_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "pipe_network": {
                "type": "object",
                "additionalProperties": false,
                "required": ["nodes", "links"],
                "properties": {
                    "max_iterations": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "nodes": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "kind"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["reservoir", "junction"] },
                                "fixed_head_m": { "type": "number", "minimum": -500.0, "maximum": 5000.0 },
                                "demand_m3_s": { "type": "number", "minimum": -10.0, "maximum": 10.0 }
                            }
                        }
                    },
                    "links": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 256,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "kind", "from_node", "to_node"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["pipe", "pump"] },
                                "from_node": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "to_node": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                                "diameter_mm": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 10000.0 },
                                "roughness_mm": { "type": "number", "minimum": 0.0, "maximum": 50.0 },
                                "minor_loss_k": { "type": "number", "minimum": 0.0, "maximum": 1000.0 },
                                "pump_a_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 },
                                "pump_b_coeff": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000000.0 },
                                "pump_c_exp": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10.0 }
                            }
                        }
                    }
                }
            },
            "duct_tree": {
                "type": "object",
                "additionalProperties": false,
                "required": ["segments"],
                "properties": {
                    "target_dp_per_m_pa": { "type": "number", "exclusiveMinimum": 0.05, "maximum": 20.0 },
                    "max_main_vel_m_s": { "type": "number", "exclusiveMinimum": 0.5, "maximum": 30.0 },
                    "max_branch_vel_m_s": { "type": "number", "exclusiveMinimum": 0.5, "maximum": 30.0 },
                    "increment_mm": { "type": "number", "exclusiveMinimum": 1.0, "maximum": 200.0 },
                    "segments": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 128,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "kind", "shape", "flow_m3_s", "length_m"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "parent_id": { "type": ["string", "null"], "minLength": 1, "maxLength": 64 },
                                "kind": { "type": "string", "enum": ["main", "branch"] },
                                "shape": { "type": "string", "enum": ["round", "rectangular"] },
                                "flow_m3_s": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 500.0 },
                                "length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 5000.0 },
                                "fitting_c0": { "type": "number", "minimum": 0.0, "maximum": 50.0 },
                                "terminal_dp_pa": { "type": "number", "minimum": 0.0, "maximum": 5000.0 },
                                "target_aspect_ratio": { "type": "number", "minimum": 1.0, "maximum": 4.0 }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn phase50_parametric_constraints_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["model_name", "elements", "constraints"],
        "properties": {
            "model_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "max_iterations": { "type": "integer", "minimum": 1, "maximum": 500 },
            "tolerance_m": { "type": "number", "minimum": 0.000001, "maximum": 0.05 },
            "damping": { "type": "number", "minimum": 0.1, "maximum": 1.0 },
            "elements": {
                "type": "array",
                "minItems": 1,
                "maxItems": 128,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "min_m", "max_m"],
                    "properties": {
                        "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "min_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } },
                        "max_m": { "type": "array", "minItems": 3, "maxItems": 3, "items": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 } }
                    }
                }
            },
            "constraints": {
                "type": "array",
                "minItems": 1,
                "maxItems": 256,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "kind"],
                    "properties": {
                        "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "kind": { "type": "string", "enum": ["pin", "align", "offset", "locked_dimension", "equality_chain", "dimension_size"] },
                        "axis": { "type": "string", "enum": ["x", "y", "z"] },
                        "face": { "type": "string", "enum": ["min", "center", "max"] },
                        "reference_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "target_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "element_ids": { "type": "array", "minItems": 3, "maxItems": 128, "items": { "type": "string", "minLength": 1, "maxLength": 64 } },
                        "value_m": { "type": "number", "minimum": -10000.0, "maximum": 10000.0 }
                    }
                }
            }
        }
    })
}

fn phase50_cloud_security_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["deployment_name"],
        "anyOf": [
            { "required": ["jwt_audit"] },
            { "required": ["ssrf_urls"] },
            { "required": ["submittal_audit"] },
            { "required": ["bcfzip_audit"] }
        ],
        "properties": {
            "deployment_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "jwt_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["alg", "typ", "expected_iss", "token_iss", "now_unix", "exp_unix", "iat_unix"],
                "properties": {
                    "alg": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "typ": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "secret_bytes_len": { "type": "integer", "minimum": 0, "maximum": 4096 },
                    "rsa_modulus_bits": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "expected_iss": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "token_iss": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "expected_aud": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "token_aud": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "now_unix": { "type": "integer" },
                    "exp_unix": { "type": "integer" },
                    "iat_unix": { "type": "integer" },
                    "nbf_unix": { "type": "integer" },
                    "jwk_public_key_used": { "type": "boolean" }
                }
            },
            "ssrf_urls": {
                "type": "array",
                "maxItems": 64,
                "items": { "type": "string", "minLength": 1, "maxLength": 512 }
            },
            "submittal_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["current_state", "target_state", "actor_role", "required_approvers", "approvals"],
                "properties": {
                    "current_state": { "type": "string", "enum": ["wip", "shared", "published", "archived", "rejected"] },
                    "target_state": { "type": "string", "enum": ["wip", "shared", "published", "archived", "rejected"] },
                    "actor_role": { "type": "string", "enum": ["viewer", "editor", "admin"] },
                    "required_approvers": { "type": "array", "maxItems": 64, "items": { "type": "string", "minLength": 1, "maxLength": 64 } },
                    "approvals": {
                        "type": "object",
                        "maxProperties": 64,
                        "propertyNames": { "minLength": 1, "maxLength": 64 },
                        "additionalProperties": { "type": "string", "maxLength": 64 }
                    }
                }
            },
            "bcfzip_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["bcf_version", "total_compressed_bytes", "entries"],
                "properties": {
                    "bcf_version": { "type": "string", "minLength": 1, "maxLength": 16 },
                    "total_compressed_bytes": { "type": "integer", "minimum": 0 },
                    "clipping_plane_count": { "type": "integer", "minimum": 0, "maximum": 1000 },
                    "entries": {
                        "type": "array",
                        "maxItems": 512,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["name", "compressed_bytes", "decompressed_bytes"],
                            "properties": {
                                "name": { "type": "string", "maxLength": 256 },
                                "compressed_bytes": { "type": "integer", "minimum": 0 },
                                "decompressed_bytes": { "type": "integer", "minimum": 0 },
                                "xml_snippet": { "type": "string", "maxLength": 4096 }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn phase50_openbim_fabrication_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["package_name"],
        "anyOf": [
            { "required": ["cobie_audit"] },
            { "required": ["dxf_r12_audit"] },
            { "required": ["fabrication_spools"] },
            { "required": ["renovation_delta"] }
        ],
        "properties": {
            "package_name": { "type": "string", "minLength": 1, "maxLength": 128 },
            "cobie_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["sheets"],
                "properties": {
                    "sheets": { "type": "array", "maxItems": 64, "items": { "type": "string", "minLength": 1, "maxLength": 64 } },
                    "sample_cells": { "type": "array", "maxItems": 256, "items": { "type": "string", "maxLength": 512 } }
                }
            },
            "dxf_r12_audit": {
                "type": "object",
                "additionalProperties": false,
                "required": ["dxf_version", "measurement_flag"],
                "properties": {
                    "dxf_version": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "measurement_flag": { "type": "integer" },
                    "has_insunits": { "type": "boolean" },
                    "has_ltype_continuous": { "type": "boolean" },
                    "text_entities": { "type": "array", "maxItems": 256, "items": { "type": "string", "maxLength": 512 } }
                }
            },
            "fabrication_spools": {
                "type": "array",
                "minItems": 1,
                "maxItems": 64,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["spool_code", "unit_weight_kg_per_m", "members"],
                    "properties": {
                        "spool_code": { "type": "string", "minLength": 1, "maxLength": 64 },
                        "unit_weight_kg_per_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000.0 },
                        "weld_count": { "type": "integer", "minimum": 0 },
                        "members": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 128,
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["element_id", "length_m"],
                                "properties": {
                                    "element_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                    "length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000.0 }
                                }
                            }
                        }
                    }
                }
            },
            "renovation_delta": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ordered_phases", "target_phase", "elements"],
                "properties": {
                    "ordered_phases": { "type": "array", "minItems": 1, "maxItems": 32, "items": { "type": "string", "minLength": 1, "maxLength": 64 } },
                    "target_phase": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "elements": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 512,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["id", "category", "created_phase", "volume_m3"],
                            "properties": {
                                "id": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "category": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "created_phase": { "type": "string", "minLength": 1, "maxLength": 64 },
                                "demolished_phase": { "type": ["string", "null"], "minLength": 1, "maxLength": 64 },
                                "volume_m3": { "type": "number", "minimum": 0.0, "maximum": 100000000.0 }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn phase48_bem_input_schema() -> Value {
    let daylight_schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["total_interior_surface_area_m2", "area_weighted_reflectance", "windows"],
        "properties": {
            "total_interior_surface_area_m2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 10000000.0 },
            "area_weighted_reflectance": { "type": "number", "minimum": 0.0, "maximum": 0.95 },
            "windows": {
                "type": "array",
                "minItems": 1,
                "maxItems": 64,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "area_m2", "visible_transmittance", "sky_angle_deg", "maintenance_factor"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "area_m2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                        "visible_transmittance": { "type": "number", "minimum": 0.01, "maximum": 1.0 },
                        "sky_angle_deg": { "type": "number", "minimum": 1.0, "maximum": 90.0 },
                        "maintenance_factor": { "type": "number", "minimum": 0.1, "maximum": 1.0 }
                    }
                }
            }
        }
    });
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "project_name", "code_standard", "floor_area_m2", "volume_m3",
            "thermal_capacitance_j_per_k", "ach_mech", "heat_recovery_eff", "ach_inf",
            "envelope_surfaces", "annual_heating_degree_hours", "annual_cooling_degree_hours",
            "annual_heating_gains_kwh", "annual_cooling_gains_kwh"
        ],
        "properties": {
            "project_name": { "type": "string", "minLength": 1, "maxLength": 256 },
            "code_standard": { "type": "string", "enum": ["nycecc2020", "ashrae901_2022"] },
            "floor_area_m2": { "type": "number", "minimum": 1.0, "maximum": 1000000.0 },
            "volume_m3": { "type": "number", "minimum": 2.0, "maximum": 10000000.0 },
            "thermal_capacitance_j_per_k": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000000000000.0 },
            "ach_mech": { "type": "number", "minimum": 0.0, "maximum": 30.0 },
            "heat_recovery_eff": { "type": "number", "minimum": 0.0, "maximum": 0.95 },
            "ach_inf": { "type": "number", "minimum": 0.0, "maximum": 20.0 },
            "envelope_surfaces": {
                "type": "array",
                "minItems": 1,
                "maxItems": 128,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "category", "area_m2", "u_value_w_m2k"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "category": { "type": "string", "enum": ["roof", "wall", "fenestration", "floor"] },
                        "area_m2": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1000000.0 },
                        "u_value_w_m2k": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 15.0 },
                        "shgc": { "anyOf": [{ "type": "number", "minimum": 0.0, "maximum": 1.0 }, { "type": "null" }] }
                    }
                }
            },
            "thermal_bridges": {
                "type": "array",
                "maxItems": 128,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "length_m", "psi_w_mk"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "length_m": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 100000.0 },
                        "psi_w_mk": { "type": "number", "minimum": -1.0, "maximum": 5.0 }
                    }
                }
            },
            "annual_heating_degree_hours": { "type": "number", "minimum": 0.0, "maximum": 500000.0 },
            "annual_cooling_degree_hours": { "type": "number", "minimum": 0.0, "maximum": 500000.0 },
            "annual_heating_gains_kwh": { "type": "number", "minimum": 0.0, "maximum": 10000000000.0 },
            "annual_cooling_gains_kwh": { "type": "number", "minimum": 0.0, "maximum": 10000000000.0 },
            "heating_cop": { "type": "number", "minimum": 0.1, "maximum": 10.0 },
            "cooling_cop": { "type": "number", "minimum": 0.5, "maximum": 12.0 },
            "plug_lighting_eui_kwh_m2_yr": { "type": "number", "minimum": 0.0, "maximum": 500.0 },
            "daylight": daylight_schema
        }
    })
}

/// Returns the 4 live MCP resources readable via `resources/read`.
pub fn list_mcp_resources() -> Vec<McpResourceSpec> {
    vec![
        McpResourceSpec {
            uri: "revcraft://studio/scene",
            name: "Live 3D Studio Scene",
            description: "Current 3D BIM elements, bounds, yaw rotations, levels, grids, section box, and undo/redo depths.",
            mime_type: "application/json",
        },
        McpResourceSpec {
            uri: "revcraft://studio/clashes",
            name: "Live OBB/SAT 3D Clash Report",
            description: "Current hard-clash report computed by the 15-axis OrientedBox3D SAT engine.",
            mime_type: "application/json",
        },
        McpResourceSpec {
            uri: "revcraft://studio/schedule/qto",
            name: "Live 5D QTO Schedule",
            description: "Current BIM schedule rows, category subtotals, and total USD quantity takeoff.",
            mime_type: "application/json",
        },
        McpResourceSpec {
            uri: "revcraft://studio/spec",
            name: "RevCraft Studio MCP Capabilities",
            description: "Protocol version, supported categories, validation bounds, and live tool/resource inventory.",
            mime_type: "application/json",
        },
    ]
}

pub(crate) fn role_satisfies(actual: Role, required: Role) -> bool {
    match required {
        Role::Viewer => true,
        Role::Reviewer => matches!(actual, Role::Reviewer | Role::Editor | Role::Admin),
        Role::Editor => matches!(actual, Role::Editor | Role::Admin),
        Role::Admin => matches!(actual, Role::Admin),
    }
}

fn map_http_err_to_mcp(tool: &str, status: StatusCode, msg: String) -> McpToolError {
    let lower = msg.to_ascii_lowercase();
    let (code, suggestion) = match status {
        StatusCode::BAD_REQUEST => {
            if lower.contains("within") || lower.contains("limit") || lower.contains("exceeds") {
                (
                    "OUT_OF_RANGE",
                    "Adjust numeric coordinates, dimensions, or pagination limits to stay within the documented schema bounds.".to_string(),
                )
            } else {
                ("INVALID_PARAM_VALUE", "Inspect tools/list inputSchema for valid enum values and required fields.".to_string())
            }
        }
        StatusCode::NOT_FOUND => {
            ("NOT_FOUND", "Call revcraft_get_scene or revcraft_list_families first to verify valid element/family IDs.".to_string())
        }
        StatusCode::CONFLICT => {
            if lower.contains("nothing to undo") || lower.contains("nothing to redo") {
                (
                    "UNDO_REDO_EMPTY",
                    "Check undo_depth and redo_depth via revcraft_get_scene before invoking revcraft_undo_redo.".to_string(),
                )
            } else if lower.contains("workset") || lower.contains("locked") || lower.contains("borrow") {
                (
                    "WORKSET_CONFLICT",
                    "Inspect active workset leases with revcraft_get_collaboration and wait for the lock holder to relinquish or switch discipline.".to_string(),
                )
            } else {
                ("CONFLICT", "Refresh the live scene state via revcraft_get_scene and retry with non-conflicting identifiers.".to_string())
            }
        }
        StatusCode::FORBIDDEN => {
            ("FORBIDDEN_ROLE", "Authenticate with a principal holding Reviewer or Editor role for this project.".to_string())
        }
        StatusCode::UNPROCESSABLE_ENTITY => (
            "CONSTRAINT_CONFLICT",
            "Inspect report.conflicts, relax or unpin conflicting constraints, and re-run with apply=false before applying.".to_string(),
        ),
        _ => ("INTERNAL_ERROR", "Retry the request or inspect server logs if the error persists.".to_string()),
    };
    McpToolError { code, tool: tool.to_string(), field: None, message: msg, suggestion }
}

fn mcp_tool_ok(structured: Value, summary_text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": summary_text }],
        "structuredContent": structured,
        "isError": false
    })
}

fn mcp_tool_err(err: McpToolError) -> Value {
    let text = format!("[{}] {} — {}", err.code, err.message, err.suggestion);
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": { "error": err },
        "isError": true
    })
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i32, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut err = json!({
        "code": code,
        "message": message.into()
    });
    if let Some(d) = data
        && let Some(obj) = err.as_object_mut()
    {
        obj.insert("data".to_string(), d);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": err
    })
}

fn truncate_utf8_chars(s: &str, max_chars: usize) -> (String, bool) {
    for (count, (idx, _)) in s.char_indices().enumerate() {
        if count == max_chars {
            return (s[..idx].to_string(), true);
        }
    }
    (s.to_string(), false)
}

fn reject_unknown_keys(tool: &str, obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), McpToolError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(McpToolError {
                code: "UNKNOWN_FIELD",
                tool: tool.to_string(),
                field: Some(key.clone()),
                message: format!("unexpected argument '{key}' for {tool}"),
                suggestion: format!("Allowed fields for {tool}: {}", allowed.join(", ")),
            });
        }
    }
    Ok(())
}

fn opt_str<'a>(tool: &str, obj: &'a serde_json::Map<String, Value>, key: &str) -> Result<Option<&'a str>, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a string"),
            suggestion: format!("Pass '{key}' as a JSON string or omit it."),
        }),
    }
}

fn req_str<'a>(tool: &str, obj: &'a serde_json::Map<String, Value>, key: &str, suggestion: &str) -> Result<&'a str, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Err(McpToolError {
            code: "MISSING_REQUIRED",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("missing required field '{key}'"),
            suggestion: suggestion.to_string(),
        }),
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a string"),
            suggestion: suggestion.to_string(),
        }),
    }
}

fn opt_u64(tool: &str, obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a non-negative integer"),
            suggestion: format!("Pass '{key}' as an unsigned JSON integer."),
        }),
    }
}

fn opt_u32_pos(tool: &str, obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u32>, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0).map(Some).ok_or_else(|| McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a positive integer"),
            suggestion: format!("Pass '{key}' as a positive 32-bit integer."),
        }),
    }
}

fn req_u32_pos(tool: &str, obj: &serde_json::Map<String, Value>, key: &str, suggestion: &str) -> Result<u32, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Err(McpToolError {
            code: "MISSING_REQUIRED",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("missing required positive integer '{key}'"),
            suggestion: suggestion.to_string(),
        }),
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0).ok_or_else(|| McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a positive integer"),
            suggestion: suggestion.to_string(),
        }),
    }
}

fn opt_f64(tool: &str, obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<f64>, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a finite number"),
            suggestion: format!("Pass '{key}' as a JSON number."),
        }),
    }
}

fn req_f64(tool: &str, obj: &serde_json::Map<String, Value>, key: &str, suggestion: &str) -> Result<f64, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Err(McpToolError {
            code: "MISSING_REQUIRED",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("missing required field '{key}'"),
            suggestion: suggestion.to_string(),
        }),
        Some(v) => v.as_f64().ok_or_else(|| McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a finite number"),
            suggestion: suggestion.to_string(),
        }),
    }
}

fn opt_bool(tool: &str, obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<bool>, McpToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(McpToolError {
            code: "INVALID_TYPE",
            tool: tool.to_string(),
            field: Some(key.to_string()),
            message: format!("argument '{key}' must be a boolean"),
            suggestion: format!("Pass '{key}' as true or false."),
        }),
    }
}

fn parse_issue_kind(raw: Option<&str>) -> Result<IssueKind, McpToolError> {
    match raw.unwrap_or("Clash") {
        "Clash" => Ok(IssueKind::Clash),
        "Design" => Ok(IssueKind::Design),
        "Constructability" => Ok(IssueKind::Constructability),
        "Rfi" => Ok(IssueKind::Rfi),
        "Safety" => Ok(IssueKind::Safety),
        other => Err(McpToolError {
            code: "INVALID_PARAM_VALUE",
            tool: "revcraft_create_bcf_pin".to_string(),
            field: Some("kind".to_string()),
            message: format!("invalid BCF issue kind '{other}'"),
            suggestion: "Use one of: Clash, Design, Constructability, Rfi, Safety.".to_string(),
        }),
    }
}

fn parse_issue_priority(raw: Option<&str>) -> Result<IssuePriority, McpToolError> {
    match raw.unwrap_or("High") {
        "Low" => Ok(IssuePriority::Low),
        "Medium" => Ok(IssuePriority::Medium),
        "High" => Ok(IssuePriority::High),
        "Critical" => Ok(IssuePriority::Critical),
        other => Err(McpToolError {
            code: "INVALID_PARAM_VALUE",
            tool: "revcraft_create_bcf_pin".to_string(),
            field: Some("priority".to_string()),
            message: format!("invalid BCF issue priority '{other}'"),
            suggestion: "Use one of: Low, Medium, High, Critical.".to_string(),
        }),
    }
}

async fn execute_mcp_tool(state: &StudioState, actor: &str, role: Role, read_only: bool, tool_name: &str, args: Value) -> Value {
    let tools = list_mcp_tools();
    let Some(spec) = tools.iter().find(|t| t.name == tool_name) else {
        return mcp_tool_err(McpToolError {
            code: "UNKNOWN_TOOL",
            tool: tool_name.to_string(),
            field: Some("name".to_string()),
            message: format!("unknown MCP tool '{tool_name}'"),
            suggestion: format!("Call tools/list to inspect all {} supported revcraft_* tools.", tools.len()),
        });
    };

    if !role_satisfies(role, spec.min_role) {
        return mcp_tool_err(McpToolError {
            code: "FORBIDDEN_ROLE",
            tool: tool_name.to_string(),
            field: None,
            message: format!("role {role:?} is insufficient for {tool_name} (requires {:?})", spec.min_role),
            suggestion: format!("Use a token or API key with {:?} or higher project permissions.", spec.min_role),
        });
    }

    let subaction = args.as_object().and_then(|o| o.get("action")).and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase());
    let subaction_ref = subaction.as_deref();
    let is_readonly_subaction = (matches!(
        tool_name,
        "revcraft_manage_view_filters"
            | "revcraft_manage_color_fill_schemes"
            | "revcraft_manage_model_groups"
            | "revcraft_manage_analytical_model"
            | "revcraft_manage_electrical_circuits"
            | "revcraft_manage_sheet_details"
            | "revcraft_manage_scope_boxes"
            | "revcraft_manage_shared_parameters"
            | "revcraft_manage_linked_models"
            | "revcraft_manage_phase_filters"
            | "revcraft_manage_materials"
            | "revcraft_manage_model_warnings"
    ) && subaction_ref == Some("list"))
        || (tool_name == "revcraft_manage_family_formulas" && matches!(subaction_ref, Some("list") | Some("evaluate")))
        || (tool_name == "revcraft_manage_selection_set" && matches!(subaction_ref, Some("list") | Some("load")))
        || (tool_name == "revcraft_override_element_graphics" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_selection_box_bx" && matches!(subaction_ref, Some("status")))
        || (tool_name == "revcraft_manage_view_filter" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_tag_all_elements" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_spot_annotations" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_revision_clouds" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_callout_views" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_reference_planes" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_text_notes" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_matchlines" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_filled_regions" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_detail_lines" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_keynotes" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_room_separations" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_area_boundaries" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_color_schemes" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_shaft_openings" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_wall_openings" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_floor_openings" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_curtain_grids" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_curtain_mullions" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_wall_sweeps" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_stairs" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_ramps" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_railings" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_ceilings" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_soffits" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_skylights" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_footings" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_piles" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_retaining_walls" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_beams" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_bracing" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_trusses" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_rebar" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_connections" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_tendons" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_ducts" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_air_terminals" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_mechanical_equipment" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_pipes" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_plumbing_fixtures" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_fire_sprinklers" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_panels" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_lighting" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_conduits" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_mep_supports" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_mep_insulation" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_bms_controls" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_site_grading" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_stormwater" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_parking_ada" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_tower_cranes" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_shoring_formwork" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_site_logistics" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_commissioning_tests" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_cobie_handover" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_preventive_maintenance" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_embodied_carbon" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_energy_benchmark" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_water_circularity" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_acoustics" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_smoke_compartmentation" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_egress_simulation" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_seismic_analysis" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_wind_loads" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_foundation_design" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_medical_gas" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_cleanroom" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_fume_hood" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_data_center_cooling" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_compressed_air" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_ups_generator" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_airport_terminal" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_tunnel_ventilation" && matches!(subaction_ref, Some("list")))
        || (tool_name == "revcraft_manage_pedestrian_bridge" && matches!(subaction_ref, Some("list")));

    if read_only && !spec.annotations.read_only_hint && !is_readonly_subaction {
        return mcp_tool_err(McpToolError {
            code: "READ_ONLY_BLOCKED",
            tool: tool_name.to_string(),
            field: None,
            message: format!("mutation tool '{tool_name}' is blocked in --read-only mode"),
            suggestion: "Restart revcraft-studio-mcp without --read-only to enable BIM editing tools.".to_string(),
        });
    }

    let args_obj = match args {
        Value::Object(map) => map,
        Value::Null => serde_json::Map::new(),
        _ => {
            return mcp_tool_err(McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("arguments".to_string()),
                message: "tool arguments must be a JSON object".to_string(),
                suggestion: "Pass an object matching the tool's inputSchema.".to_string(),
            });
        }
    };

    let outcome: Result<(Value, String, Option<u32>), McpToolError> = match tool_name {
        "revcraft_get_scene" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["category", "level", "search", "offset", "limit"])?;
            let category_filter = opt_str(tool_name, &args_obj, "category")?.map(|s| s.trim().to_ascii_lowercase());
            let level_filter = opt_str(tool_name, &args_obj, "level")?.map(|s| s.trim().to_ascii_lowercase());
            let search_filter = opt_str(tool_name, &args_obj, "search")?.map(|s| s.trim().to_ascii_lowercase());
            let offset = opt_u64(tool_name, &args_obj, "offset")?.unwrap_or(0) as usize;
            let limit = opt_u64(tool_name, &args_obj, "limit")?.unwrap_or(DEFAULT_MCP_SCENE_LIMIT as u64) as usize;
            if !(1..=MAX_MCP_SCENE_LIMIT).contains(&limit) {
                return Err(McpToolError {
                    code: "OUT_OF_RANGE",
                    tool: tool_name.to_string(),
                    field: Some("limit".to_string()),
                    message: format!("limit must be within 1..={MAX_MCP_SCENE_LIMIT}"),
                    suggestion: "Pass limit between 1 and 500 (default 100).".to_string(),
                });
            }
            let scene = get_studio_scene_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let filtered: Vec<_> = scene
                .elements
                .into_iter()
                .filter(|el| {
                    if let Some(ref cat) = category_filter
                        && !cat.is_empty()
                        && el.category.to_ascii_lowercase() != *cat
                    {
                        return false;
                    }
                    if let Some(ref lvl) = level_filter
                        && !lvl.is_empty()
                        && !el.level_name.to_ascii_lowercase().contains(lvl)
                    {
                        return false;
                    }
                    if let Some(ref q) = search_filter
                        && !q.is_empty()
                    {
                        let hit = el.mark.to_ascii_lowercase().contains(q)
                            || el.type_name.to_ascii_lowercase().contains(q)
                            || el.comments.to_ascii_lowercase().contains(q)
                            || el.category.to_ascii_lowercase().contains(q);
                        if !hit {
                            return false;
                        }
                    }
                    true
                })
                .collect();
            let total_matched = filtered.len();
            let start = offset.min(total_matched);
            let end = start.saturating_add(limit).min(total_matched);
            let page = filtered[start..end].to_vec();
            let has_more = end < total_matched;
            let payload = json!({
                "project_name": scene.project_name,
                "revit_release": scene.revit_release,
                "level_count": scene.level_count,
                "grid_count": scene.grid_count,
                "total_matched": total_matched,
                "offset": offset,
                "limit": limit,
                "returned": page.len(),
                "has_more": has_more,
                "undo_depth": scene.undo_depth,
                "redo_depth": scene.redo_depth,
                "section_box": scene.section_box,
                "elements": page,
            });
            let text = format!(
                "Scene '{}' ({}): returned {}/{} matched elements (undo={}, redo={}).",
                scene.project_name,
                scene.revit_release,
                end.saturating_sub(start),
                total_matched,
                scene.undo_depth,
                scene.redo_depth
            );
            Ok((payload, text, None))
        })(),

        "revcraft_list_families" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let fams = list_studio_families_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let count = fams.len();
            let payload = json!({ "total_families": count, "families": fams });
            Ok((payload, format!("Listed {count} BIM family types."), None))
        })(),

        "revcraft_get_schedule_qto" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["include_rows"])?;
            let include_rows = opt_bool(tool_name, &args_obj, "include_rows")?.unwrap_or(true);
            let sched = get_studio_schedule_qto_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let total_elements = sched.total_elements;
            let grand_total_usd = sched.grand_total_cost_usd;
            let payload = if include_rows {
                serde_json::to_value(&sched).unwrap_or_else(|_| json!({}))
            } else {
                json!({
                    "total_elements": sched.total_elements,
                    "grand_total_cost_usd": sched.grand_total_cost_usd,
                    "category_subtotals": sched.category_subtotals,
                })
            };
            Ok((payload, format!("5D QTO Schedule: {total_elements} elements, grand total USD {grand_total_usd:.2}."), None))
        })(),

        "revcraft_detect_clashes" => {
            async {
                reject_unknown_keys(
                    tool_name,
                    &args_obj,
                    &["tolerance_m", "discipline_a", "discipline_b", "include_hosted_openings", "limit"],
                )?;
                let tol = opt_f64(tool_name, &args_obj, "tolerance_m")?.unwrap_or(0.0);
                if !tol.is_finite() || !(0.0..=1.0).contains(&tol) {
                    return Err(McpToolError {
                        code: "OUT_OF_RANGE",
                        tool: tool_name.to_string(),
                        field: Some("tolerance_m".to_string()),
                        message: "tolerance_m must be finite within 0.0..=1.0".to_string(),
                        suggestion: "Pass tolerance_m between 0.0 (hard clashes only) and 1.0 meters.".to_string(),
                    });
                }
                let limit = opt_u64(tool_name, &args_obj, "limit")?.unwrap_or(100) as usize;
                if !(1..=MAX_MCP_CLASH_LIMIT).contains(&limit) {
                    return Err(McpToolError {
                        code: "OUT_OF_RANGE",
                        tool: tool_name.to_string(),
                        field: Some("limit".to_string()),
                        message: format!("limit must be within 1..={MAX_MCP_CLASH_LIMIT}"),
                        suggestion: "Pass limit between 1 and 500.".to_string(),
                    });
                }
                let disc_a = normalize_mcp_discipline(tool_name, "discipline_a", opt_str(tool_name, &args_obj, "discipline_a")?)?;
                let disc_b = normalize_mcp_discipline(tool_name, "discipline_b", opt_str(tool_name, &args_obj, "discipline_b")?)?;
                let include_hosted = opt_bool(tool_name, &args_obj, "include_hosted_openings")?.unwrap_or(false);
                let mut report = compute_clash_report_async(state, tol, disc_a, disc_b, include_hosted)
                    .await
                    .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                let total = report.total_clashes;
                let rotated = report.rotated_obb_clashes;
                if report.clashes.len() > limit {
                    report.clashes.truncate(limit);
                    report.truncated = true;
                }
                let payload = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
                Ok((
                    payload,
                    format!(
                        "Detected {total} clash(es) (rotated OBB/SAT: {rotated}, hard: {}, clearance: {}).",
                        report.hard_clashes, report.clearance_clashes
                    ),
                    None,
                ))
            }
            .await
        }

        "revcraft_list_bcf_pins" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let pins = list_studio_bcf_pins_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let count = pins.len();
            Ok((json!({ "total_pins": count, "pins": pins }), format!("Listed {count} 3D BCF coordination pin(s)."), None))
        })(),

        "revcraft_get_collaboration" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let snap = build_collaboration_snapshot(state, unix_now_s(), Some(actor.to_string()))
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let active_count = snap.presence.len();
            let lock_count = snap.workset_locks.len();
            let payload = serde_json::to_value(&snap).unwrap_or_else(|_| json!({}));
            Ok((payload, format!("Collaboration snapshot: {active_count} active collaborator(s), {lock_count} workset lease(s)."), None))
        })(),

        "revcraft_get_analytics" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let summary = get_studio_analytics_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let text = format!(
                "Analytics: 4D duration {}d ({} critical), 5D QTO {}, {} scan pts, {} coord clashes.",
                summary.schedule_duration_days,
                summary.critical_task_count,
                summary.qto_total_cost_summary,
                summary.scan_total_points,
                summary.coordination_clash_count
            );
            let payload = serde_json::to_value(&summary).unwrap_or_else(|_| json!({}));
            Ok((payload, text, None))
        })(),

        "revcraft_export_model" => {
            async {
                reject_unknown_keys(tool_name, &args_obj, &["format", "tolerance_m"])?;
                let fmt =
                    req_str(tool_name, &args_obj, "format", "Pass format as one of: ifc4, dxf, svg, schedule_csv, clash_csv, cobie, rvt.")?;
                match fmt {
                    "ifc4" => {
                        let raw = {
                            let w = state.writer.read().map_err(|_| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string())
                            })?;
                            w.export_ifc4().map(|ifc| ifc.step_text).map_err(|e| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("ifc4 export failed: {e}"))
                            })?
                        };
                        let byte_len = raw.len();
                        let (content, truncated) = truncate_utf8_chars(&raw, MAX_MCP_EXPORT_TEXT_CHARS);
                        Ok((
                            json!({ "format": "ifc4", "byte_len": byte_len, "truncated": truncated, "content": content }),
                            format!("Exported IFC4 STEP ({byte_len} bytes, truncated={truncated})."),
                            None,
                        ))
                    }
                    "dxf" => {
                        let raw = {
                            let w = state.writer.read().map_err(|_| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string())
                            })?;
                            w.export_plan_dxf(DEFAULT_VIEW_ID).map_err(|e| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("dxf export failed: {e}"))
                            })?
                        };
                        let byte_len = raw.len();
                        let (content, truncated) = truncate_utf8_chars(&raw, MAX_MCP_EXPORT_TEXT_CHARS);
                        Ok((
                            json!({ "format": "dxf", "byte_len": byte_len, "truncated": truncated, "content": content }),
                            format!("Exported DXF R12 ({byte_len} bytes, truncated={truncated})."),
                            None,
                        ))
                    }
                    "svg" => {
                        let raw = {
                            let w = state.writer.read().map_err(|_| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string())
                            })?;
                            w.export_sheet_svg(DEFAULT_SHEET_ID).map_err(|e| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("svg export failed: {e}"))
                            })?
                        };
                        let byte_len = raw.len();
                        let (content, truncated) = truncate_utf8_chars(&raw, MAX_MCP_EXPORT_TEXT_CHARS);
                        Ok((
                            json!({ "format": "svg", "byte_len": byte_len, "truncated": truncated, "content": content }),
                            format!("Exported SVG 1.1 sheet ({byte_len} bytes, truncated={truncated})."),
                            None,
                        ))
                    }
                    "schedule_csv" => {
                        let sched = get_studio_schedule_qto_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                        let raw = export_schedule_csv(&sched);
                        let byte_len = raw.len();
                        let (content, truncated) = truncate_utf8_chars(&raw, MAX_MCP_EXPORT_TEXT_CHARS);
                        Ok((
                            json!({ "format": "schedule_csv", "byte_len": byte_len, "truncated": truncated, "content": content }),
                            format!("Exported 5D QTO Schedule CSV ({byte_len} bytes)."),
                            None,
                        ))
                    }
                    "clash_csv" => {
                        let tol = opt_f64(tool_name, &args_obj, "tolerance_m")?.unwrap_or(0.0);
                        if !tol.is_finite() || !(0.0..=1.0).contains(&tol) {
                            return Err(McpToolError {
                                code: "OUT_OF_RANGE",
                                tool: tool_name.to_string(),
                                field: Some("tolerance_m".to_string()),
                                message: "tolerance_m must be finite within 0.0..=1.0".to_string(),
                                suggestion: "Pass tolerance_m between 0.0 and 1.0 meters.".to_string(),
                            });
                        }
                        let report = compute_clash_report_async(state, tol, None, None, false)
                            .await
                            .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                        let raw = export_clash_csv(&report);
                        let byte_len = raw.len();
                        let (content, truncated) = truncate_utf8_chars(&raw, MAX_MCP_EXPORT_TEXT_CHARS);
                        Ok((
                            json!({ "format": "clash_csv", "byte_len": byte_len, "truncated": truncated, "content": content }),
                            format!("Exported Clash CSV ({byte_len} bytes)."),
                            None,
                        ))
                    }
                    "cobie" => {
                        let raw_sheets = {
                            let w = state.writer.read().map_err(|_| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string())
                            })?;
                            let bundle = w.export_cobie_2_4();
                            BTreeMap::from([
                                ("Facility".to_string(), bundle.facility_csv),
                                ("Floor".to_string(), bundle.floor_csv),
                                ("Space".to_string(), bundle.space_csv),
                                ("Zone".to_string(), bundle.zone_csv),
                                ("Type".to_string(), bundle.type_csv),
                                ("Component".to_string(), bundle.component_csv),
                                ("System".to_string(), bundle.system_csv),
                                ("Assembly".to_string(), bundle.assembly_csv),
                                ("Attribute".to_string(), bundle.attribute_csv),
                                ("Coordinate".to_string(), bundle.coordinate_csv),
                            ])
                        };
                        let sheet_names: Vec<String> = raw_sheets.keys().cloned().collect();
                        let total_bytes: usize = raw_sheets.values().map(String::len).sum();
                        let mut remaining_chars = MAX_MCP_EXPORT_TEXT_CHARS;
                        let mut truncated = false;
                        let mut bounded_sheets = BTreeMap::new();
                        for (name, csv) in raw_sheets {
                            if remaining_chars == 0 {
                                truncated = true;
                                bounded_sheets.insert(name, String::new());
                            } else {
                                let (slice, was_trunc) = truncate_utf8_chars(&csv, remaining_chars);
                                let used = slice.chars().count();
                                remaining_chars = remaining_chars.saturating_sub(used);
                                if was_trunc {
                                    truncated = true;
                                }
                                bounded_sheets.insert(name, slice);
                            }
                        }
                        Ok((
                            json!({
                                "format": "cobie",
                                "sheet_count": sheet_names.len(),
                                "sheet_names": sheet_names,
                                "sheets": bounded_sheets,
                                "byte_len": total_bytes,
                                "truncated": truncated
                            }),
                            format!("Exported COBie 2.4 ({} sheets, {total_bytes} bytes, truncated={truncated}).", sheet_names.len()),
                            None,
                        ))
                    }
                    "rvt" => {
                        let bytes = {
                            let w = state.writer.read().map_err(|_| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string())
                            })?;
                            w.to_bytes().map_err(|e| {
                                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("rvt serialize failed: {e}"))
                            })?
                        };
                        let sha256 = sha256_hex(&bytes);
                        let byte_len = bytes.len();
                        Ok((
                            json!({ "format": "rvt", "byte_len": byte_len, "sha256": sha256 }),
                            format!("Serialized native .rvt container ({byte_len} bytes, sha256={sha256})."),
                            None,
                        ))
                    }
                    other => Err(McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("format".to_string()),
                        message: format!("unsupported export format '{other}'"),
                        suggestion: "Use one of: ifc4, dxf, svg, schedule_csv, clash_csv, cobie, rvt.".to_string(),
                    }),
                }
            }
            .await
        }

        "revcraft_create_bcf_pin" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["title", "description", "pin_m", "camera_position_m", "element_ids", "kind", "priority"],
            )?;
            let title = req_str(tool_name, &args_obj, "title", "Provide a concise non-empty title (1..=160 chars).")?.to_string();
            let pin_m: [f64; 3] = serde_json::from_value(args_obj.get("pin_m").cloned().ok_or_else(|| McpToolError {
                code: "MISSING_REQUIRED",
                tool: tool_name.to_string(),
                field: Some("pin_m".to_string()),
                message: "missing required field 'pin_m'".to_string(),
                suggestion: "Provide pin_m as [x_m, y_m, z_m] in meters.".to_string(),
            })?)
            .map_err(|_| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("pin_m".to_string()),
                message: "pin_m must be an array of 3 numbers [x, y, z]".to_string(),
                suggestion: "Example: [4.0, 2.5, 2.75].".to_string(),
            })?;
            let camera_position_m: Option<[f64; 3]> = match args_obj.get("camera_position_m") {
                Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone()).map_err(|_| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("camera_position_m".to_string()),
                    message: "camera_position_m must be an array of 3 numbers [x, y, z]".to_string(),
                    suggestion: "Pass 3 finite coordinates distinct from pin_m, or omit camera_position_m.".to_string(),
                })?),
                _ => None,
            };
            let description = opt_str(tool_name, &args_obj, "description")?.unwrap_or("").to_string();
            let element_ids: Vec<String> = match args_obj.get("element_ids") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone()).map_err(|_| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("element_ids".to_string()),
                    message: "element_ids must be an array of strings".to_string(),
                    suggestion: "Example: [\"el-2001\", \"el-2010\"].".to_string(),
                })?,
                _ => Vec::new(),
            };
            let kind = parse_issue_kind(opt_str(tool_name, &args_obj, "kind")?)?;
            let priority = parse_issue_priority(opt_str(tool_name, &args_obj, "priority")?)?;
            let pin = create_studio_bcf_pin_inner(
                state,
                actor,
                CreateStudioBcfPinRequest { title, description, kind, priority, element_ids, pin_m, camera_position_m },
            )
            .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let text = format!("Created BCF pin '{}' ({}).", pin.title, pin.id);
            Ok((serde_json::to_value(&pin).unwrap_or_else(|_| json!({})), text, None))
        })(),

        "revcraft_sync_clashes_bcf" => {
            async {
                reject_unknown_keys(
                    tool_name,
                    &args_obj,
                    &["tolerance_m", "discipline_a", "discipline_b", "include_hosted_openings", "max_create"],
                )?;
                let req: SyncClashesBcfRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid sync arguments: {e}"),
                    suggestion: "Check tolerance_m (0.0..=1.0), max_create (1..=100), and discipline names.".to_string(),
                })?;
                let resp =
                    sync_studio_clashes_to_bcf_inner(state, actor, req).await.map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                let text = format!(
                    "Synced clashes to BCF: {} created, {} skipped (existing), {} total detected.",
                    resp.created_count, resp.skipped_existing_count, resp.total_detected
                );
                Ok((serde_json::to_value(&resp).unwrap_or_else(|_| json!({})), text, None))
            }
            .await
        }

        "revcraft_create_element" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["id", "category", "level_id", "type_id", "x_m", "y_m", "z_m", "length_x_m", "width_y_m", "height_z_m", "yaw_deg"],
            )?;
            let req: CreateElementRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                code: "INVALID_PARAM_VALUE",
                tool: tool_name.to_string(),
                field: None,
                message: format!("invalid element creation payload: {e}"),
                suggestion: "Provide category, x_m, y_m, z_m, length_x_m, width_y_m, height_z_m (and optional yaw_deg/type_id/level_id)."
                    .to_string(),
            })?;
            let dto = create_studio_element_inner(state, actor, req).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let id = dto.id;
            let text = format!("Created {} #{} (mark={}, yaw_rad={:.3}).", dto.category, dto.id, dto.mark, dto.yaw_rad);
            Ok((serde_json::to_value(&dto).unwrap_or_else(|_| json!({})), text, Some(id)))
        })(),

        "revcraft_update_element" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "element_id",
                    "x_m",
                    "y_m",
                    "z_m",
                    "length_x_m",
                    "width_y_m",
                    "height_z_m",
                    "yaw_deg",
                    "type_id",
                    "mark",
                    "level_name",
                    "comments",
                    "unit_cost_override_usd",
                    "apply_type_dims",
                ],
            )?;
            let element_id = req_u32_pos(tool_name, &args_obj, "element_id", "Call revcraft_get_scene to find valid element_id values.")?;

            let has_geom =
                ["x_m", "y_m", "z_m", "length_x_m", "width_y_m", "height_z_m", "yaw_deg"].iter().any(|k| args_obj.contains_key(*k));
            let has_meta = ["type_id", "mark", "level_name", "comments", "unit_cost_override_usd", "apply_type_dims"]
                .iter()
                .any(|k| args_obj.contains_key(*k));
            if !has_geom && !has_meta {
                return Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: "revcraft_update_element requires at least one geometry or metadata field to update".to_string(),
                    suggestion: "Pass x_m/y_m/z_m/length_x_m/width_y_m/height_z_m/yaw_deg and/or mark/comments/type_id/level_name."
                        .to_string(),
                });
            }

            // Strictly parse both geometry and metadata inputs upfront before any mutation.
            let geom_req_opt = if has_geom {
                Some(UpdateElementRequest {
                    x_m: opt_f64(tool_name, &args_obj, "x_m")?,
                    y_m: opt_f64(tool_name, &args_obj, "y_m")?,
                    z_m: opt_f64(tool_name, &args_obj, "z_m")?,
                    length_x_m: opt_f64(tool_name, &args_obj, "length_x_m")?,
                    width_y_m: opt_f64(tool_name, &args_obj, "width_y_m")?,
                    height_z_m: opt_f64(tool_name, &args_obj, "height_z_m")?,
                    yaw_deg: opt_f64(tool_name, &args_obj, "yaw_deg")?,
                    slope_deg: None,
                    arc_sagitta_m: None,
                    cantilever_m: None,
                    material_name: None,
                })
            } else {
                None
            };

            let meta_req_opt = if has_meta {
                let unit_cost_override_usd = if let Some(val) = args_obj.get("unit_cost_override_usd") {
                    if val.is_null() {
                        Some(None)
                    } else if let Some(n) = val.as_f64() {
                        Some(Some(n))
                    } else {
                        return Err(McpToolError {
                            code: "INVALID_TYPE",
                            tool: tool_name.to_string(),
                            field: Some("unit_cost_override_usd".to_string()),
                            message: "unit_cost_override_usd must be a number or null".to_string(),
                            suggestion: "Pass a non-negative USD number or null to clear the override.".to_string(),
                        });
                    }
                } else {
                    None
                };
                let meta_req = UpdateElementMetaRequest {
                    type_id: opt_u32_pos(tool_name, &args_obj, "type_id")?,
                    mark: opt_str(tool_name, &args_obj, "mark")?.map(ToString::to_string),
                    level_name: opt_str(tool_name, &args_obj, "level_name")?.map(ToString::to_string),
                    comments: opt_str(tool_name, &args_obj, "comments")?.map(ToString::to_string),
                    unit_cost_override_usd,
                    apply_type_dims: opt_bool(tool_name, &args_obj, "apply_type_dims")?.unwrap_or(false),
                };
                // Pre-validate metadata before committing geometry so invalid metadata fails atomically.
                prevalidate_studio_element_meta(state, actor, element_id, &meta_req)
                    .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                Some(meta_req)
            } else {
                None
            };

            let geom_dto = if let Some(geom_req) = geom_req_opt {
                Some(
                    update_studio_element_inner(state, actor, element_id, geom_req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?,
                )
            } else {
                None
            };

            let meta_out = if let Some(meta_req) = meta_req_opt {
                Some(
                    update_studio_element_meta_inner(state, actor, element_id, meta_req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?,
                )
            } else {
                None
            };

            let payload = json!({
                "element_id": element_id,
                "geometry": geom_dto,
                "metadata": meta_out,
            });
            Ok((payload, format!("Updated element #{element_id} (geometry={has_geom}, metadata={has_meta})."), Some(element_id)))
        })(),

        "revcraft_delete_element" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["element_id"])?;
            let element_id =
                req_u32_pos(tool_name, &args_obj, "element_id", "Call revcraft_get_scene to locate the element_id to delete.")?;
            let resp = delete_studio_element_inner(state, actor, element_id).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let text = format!("Deleted element #{} (undo_depth={}, redo_depth={}).", resp.deleted_id, resp.undo_depth, resp.redo_depth);
            Ok((serde_json::to_value(&resp).unwrap_or_else(|_| json!({})), text, Some(element_id)))
        })(),

        "revcraft_upsert_family" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["family_id", "name", "category", "default_dims_m", "unit_cost_usd", "fire_rating", "parameters", "apply_to_instances"],
            )?;
            if let Some(fid_val) = args_obj.get("family_id") {
                let fid = fid_val.as_u64().and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0).ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("family_id".to_string()),
                    message: "family_id must be a positive integer".to_string(),
                    suggestion: "Call revcraft_list_families to inspect existing family_id values.".to_string(),
                })?;
                let default_dims_m: Option<[f64; 3]> = match args_obj.get("default_dims_m") {
                    Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone()).map_err(|_| McpToolError {
                        code: "INVALID_TYPE",
                        tool: tool_name.to_string(),
                        field: Some("default_dims_m".to_string()),
                        message: "default_dims_m must be [length_x_m, width_y_m, height_z_m]".to_string(),
                        suggestion: "Provide 3 positive finite dimensions in meters.".to_string(),
                    })?),
                    _ => None,
                };
                let parameters: Option<BTreeMap<String, String>> = match args_obj.get("parameters") {
                    Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone()).map_err(|_| McpToolError {
                        code: "INVALID_TYPE",
                        tool: tool_name.to_string(),
                        field: Some("parameters".to_string()),
                        message: "parameters must be a string-to-string object".to_string(),
                        suggestion: "Example: {\"Material\": \"Concrete\"}.".to_string(),
                    })?),
                    _ => None,
                };
                if let Some(cat_str) = opt_str(tool_name, &args_obj, "category")? {
                    let existing_cat = state.catalog.read().ok().and_then(|c| c.families.get(&fid).map(|f| f.category.clone()));
                    if let Some(existing) = existing_cat
                        && !existing.eq_ignore_ascii_case(cat_str.trim())
                    {
                        return Err(McpToolError {
                            code: "INVALID_PARAM_VALUE",
                            tool: tool_name.to_string(),
                            field: Some("category".to_string()),
                            message: format!("cannot change category of existing family #{fid} from '{existing}' to '{cat_str}'"),
                            suggestion: "Omit 'category' when updating an existing family, or create a new family type.".to_string(),
                        });
                    }
                }
                let req = UpdateFamilyTypeRequest {
                    name: opt_str(tool_name, &args_obj, "name")?.map(ToString::to_string),
                    default_dims_m,
                    unit_cost_usd: opt_f64(tool_name, &args_obj, "unit_cost_usd")?,
                    fire_rating: opt_str(tool_name, &args_obj, "fire_rating")?.map(ToString::to_string),
                    parameters,
                    apply_to_instances: opt_bool(tool_name, &args_obj, "apply_to_instances")?.unwrap_or(false),
                };
                let dto = update_studio_family_inner(state, actor, fid, req).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                let text = format!("Updated family type #{} '{}' ({} instances).", dto.family.id, dto.family.name, dto.instance_count);
                Ok((serde_json::to_value(&dto).unwrap_or_else(|_| json!({})), text, None))
            } else {
                let name = req_str(tool_name, &args_obj, "name", "Provide name, category, default_dims_m, and unit_cost_usd.")?.to_string();
                let category =
                    req_str(tool_name, &args_obj, "category", "Use one of: Wall, Floor, Roof, Door, Window, Column, Beam, Pipe, Duct.")?
                        .to_string();
                let default_dims_m: [f64; 3] =
                    serde_json::from_value(args_obj.get("default_dims_m").cloned().ok_or_else(|| McpToolError {
                        code: "MISSING_REQUIRED",
                        tool: tool_name.to_string(),
                        field: Some("default_dims_m".to_string()),
                        message: "missing required field 'default_dims_m'".to_string(),
                        suggestion: "Provide [length_x_m, width_y_m, height_z_m] in meters.".to_string(),
                    })?)
                    .map_err(|_| McpToolError {
                        code: "INVALID_TYPE",
                        tool: tool_name.to_string(),
                        field: Some("default_dims_m".to_string()),
                        message: "default_dims_m must be an array of 3 numbers".to_string(),
                        suggestion: "Example: [4.0, 0.25, 3.0].".to_string(),
                    })?;
                let unit_cost_usd = req_f64(tool_name, &args_obj, "unit_cost_usd", "Provide a non-negative finite USD unit cost.")?;
                let fire_rating = opt_str(tool_name, &args_obj, "fire_rating")?.unwrap_or("").to_string();
                let parameters: BTreeMap<String, String> = match args_obj.get("parameters") {
                    Some(v) if !v.is_null() => serde_json::from_value(v.clone()).map_err(|_| McpToolError {
                        code: "INVALID_TYPE",
                        tool: tool_name.to_string(),
                        field: Some("parameters".to_string()),
                        message: "parameters must be a string-to-string object".to_string(),
                        suggestion: "Example: {\"STC\": \"54\"}.".to_string(),
                    })?,
                    _ => BTreeMap::new(),
                };
                let dto = create_studio_family_inner(
                    state,
                    actor,
                    CreateFamilyTypeRequest { name, category, default_dims_m, unit_cost_usd, fire_rating, parameters },
                )
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                let text = format!("Created family type #{} '{}' ({}).", dto.family.id, dto.family.name, dto.family.category);
                Ok((serde_json::to_value(&dto).unwrap_or_else(|_| json!({})), text, None))
            }
        })(),

        "revcraft_undo_redo" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["action"])?;
            let action = req_str(tool_name, &args_obj, "action", "Pass action as \"undo\" or \"redo\".")?;
            let resp = match action {
                "undo" => undo_studio_action_inner(state, actor),
                "redo" => redo_studio_action_inner(state, actor),
                other => {
                    return Err(McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("action".to_string()),
                        message: format!("invalid action '{other}'"),
                        suggestion: "Use \"undo\" or \"redo\".".to_string(),
                    });
                }
            }
            .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let text =
                format!("Executed {} on element #{} (undo={}, redo={}).", resp.action, resp.element_id, resp.undo_depth, resp.redo_depth);
            Ok((serde_json::to_value(&resp).unwrap_or_else(|_| json!({})), text, Some(resp.element_id)))
        })(),

        "revcraft_cloud_sync" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = sync_studio_to_cloud_inner(state, actor).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let text =
                format!("Synced to Cloud Workshare rev {} (.rvt {} bytes, {} clashes).", resp.revision, resp.rvt_bytes, resp.clash_count);
            Ok((serde_json::to_value(&resp).unwrap_or_else(|_| json!({})), text, None))
        })(),

        "revcraft_run_engineering_analysis" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "design_code",
                    "support_type",
                    "structural_walls",
                    "default_wall_assembly",
                    "saf_snap_tol_m",
                    "fea_beam_udl_kn_m",
                    "fea_slab_pressure_kpa",
                    "mep_supply_head_m",
                    "qto_cci",
                    "generate_saf_xlsx",
                ],
            )?;
            let query = StudioEngineeringQuery {
                design_code: opt_str(tool_name, &args_obj, "design_code")?.map(str::to_string),
                support_type: opt_str(tool_name, &args_obj, "support_type")?.map(str::to_string),
                structural_walls: opt_bool(tool_name, &args_obj, "structural_walls")?,
                default_wall_assembly: opt_str(tool_name, &args_obj, "default_wall_assembly")?.map(str::to_string),
                saf_snap_tol_m: opt_f64(tool_name, &args_obj, "saf_snap_tol_m")?,
                fea_beam_udl_kn_m: opt_f64(tool_name, &args_obj, "fea_beam_udl_kn_m")?,
                fea_slab_pressure_kpa: opt_f64(tool_name, &args_obj, "fea_slab_pressure_kpa")?,
                mep_supply_head_m: opt_f64(tool_name, &args_obj, "mep_supply_head_m")?,
                qto_cci: opt_f64(tool_name, &args_obj, "qto_cci")?,
                generate_saf_xlsx: opt_bool(tool_name, &args_obj, "generate_saf_xlsx")?,
            };
            let rep = get_studio_engineering_summary_async(state, &query).await.map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&rep).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize engineering report: {e}"))
            })?;
            let text = format!(
                "Engineering suite complete for '{}': FEA solved={}, SAF nodes={}, EC2/ACI checked={} ({} pass), EUI={:.1} kWh/m2/yr, QTO=${:.2}.",
                rep.project_name,
                rep.fea_solved,
                rep.saf_nodes,
                rep.structural_code_checked_members,
                rep.structural_code_passing,
                rep.bem_eui_kwh_m2_yr,
                rep.qto_grand_total_usd
            );
            Ok((structured, text, None))
        })
        .await,

        "revcraft_export_architectural_sheet" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["format", "view", "sheet_size", "level", "show_hidden", "include_svg_preview"],
            )?;
            let fmt = opt_str(tool_name, &args_obj, "format")?.unwrap_or("svg").trim().to_ascii_lowercase();
            let include_svg_preview = opt_bool(tool_name, &args_obj, "include_svg_preview")?.unwrap_or(false);
            let query = crate::phase9::StudioSheetQuery {
                view: opt_str(tool_name, &args_obj, "view")?.map(str::to_string),
                sheet_size: opt_str(tool_name, &args_obj, "sheet_size")?.map(str::to_string),
                level: opt_str(tool_name, &args_obj, "level")?.map(str::to_string),
                show_hidden: opt_bool(tool_name, &args_obj, "show_hidden")?,
            };
            match fmt.as_str() {
                "pdf" => {
                    let (bytes, meta) = crate::phase9::render_studio_sheet_pdf_async(state, &query)
                        .await
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = json!({
                        "meta": meta,
                        "pdf_header_valid": bytes.starts_with(b"%PDF-1.7"),
                    });
                    let text = format!(
                        "Rendered Vector PDF 1.7 architectural sheet ({}, view={}, {} bytes).",
                        structured["meta"]["sheet_size"].as_str().unwrap_or("ARCH D"),
                        structured["meta"]["view"].as_str().unwrap_or("plan"),
                        bytes.len()
                    );
                    Ok((structured, text, None))
                }
                "svg" => {
                    let (svg, meta) = crate::phase9::render_studio_hlr_svg_async(state, &query)
                        .await
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let mut structured = json!({
                        "meta": meta,
                        "svg_root_valid": svg.trim_start().starts_with("<svg"),
                    });
                    if include_svg_preview {
                        let preview: String = svg.chars().take(16_384).collect();
                        structured["svg_preview"] = json!(preview);
                        structured["svg_truncated"] = json!(svg.chars().count() > 16_384);
                    }
                    let text = format!(
                        "Rendered ISO 128 HLR architectural SVG (view={}, {} bytes).",
                        structured["meta"]["view"].as_str().unwrap_or("plan"),
                        svg.len()
                    );
                    Ok((structured, text, None))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("format".to_string()),
                    message: format!("unsupported sheet format '{other}'; expected 'svg' or 'pdf'"),
                    suggestion: "Pass format='svg' or format='pdf'.".to_string(),
                }),
            }
        })
        .await,

        "revcraft_solve_parametric_constraints" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["constraints", "options", "apply"])?;
            let req: crate::phase9::StudioConstraintSolveRequest = serde_json::from_value(Value::Object(args_obj.clone()))
                .map_err(|e| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("constraints".to_string()),
                    message: format!("invalid parametric constraint payload: {e}"),
                    suggestion: "Pass a valid constraints array (Pin/Align/Offset/LockedDimension/EqualityChain/DimensionSize).".to_string(),
                })?;
            if req.apply {
                if read_only {
                    return Err(McpToolError {
                        code: "READ_ONLY_BLOCKED",
                        tool: tool_name.to_string(),
                        field: Some("apply".to_string()),
                        message: "revcraft_solve_parametric_constraints with apply=true is disabled in --read-only mode".to_string(),
                        suggestion: "Retry with apply=false for a dry-run preview, or restart without --read-only.".to_string(),
                    });
                }
                if !role_satisfies(role, Role::Editor) {
                    return Err(McpToolError {
                        code: "FORBIDDEN",
                        tool: tool_name.to_string(),
                        field: Some("apply".to_string()),
                        message: format!("role '{role:?}' cannot apply constraint mutations (requires Editor+)"),
                        suggestion: "Authenticate as an Editor/Admin or call with apply=false for dry-run.".to_string(),
                    });
                }
            }
            let resp = crate::phase9::solve_studio_constraints_async(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize constraint report: {e}"))
            })?;
            let text = format!(
                "Parametric constraints solved (converged={}, iterations={}, moved={}, conflicts={}, applied={}).",
                resp.report.converged,
                resp.report.iterations,
                resp.report.moved_elements.len(),
                resp.report.conflicts.len(),
                resp.applied
            );
            if resp.applied && resp.applied_count > 0 {
                state.emit_studio_event("mcp_tool_called", actor, None, Some(format!("{tool_name}: {text}")));
            }
            Ok((structured, text, None))
        })
        .await,

        "revcraft_list_datums" => (async {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase10::list_studio_datums_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize datums: {e}"))
            })?;
            let text = format!(
                "Datums: {} levels, {} grids, {} grid intersections.",
                resp.levels.len(),
                resp.grids.len(),
                resp.intersections.len()
            );
            Ok((structured, text, None))
        })
        .await,

        "revcraft_manage_level" => (async {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='create' or action='update'.")?
                .trim()
                .to_ascii_lowercase();
            let resp = match action.as_str() {
                "create" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action", "name", "elevation_m", "building_story"])?;
                    let name = req_str(tool_name, &args_obj, "name", "Pass a non-empty level name (1..=64 chars).")?.to_string();
                    let elevation_m = req_f64(tool_name, &args_obj, "elevation_m", "Pass finite elevation_m in [-1000, 10000].")?;
                    let building_story = opt_bool(tool_name, &args_obj, "building_story")?.unwrap_or(true);
                    crate::phase10::create_studio_level_inner(
                        state,
                        actor,
                        crate::phase10::CreateLevelRequest { name, elevation_m, building_story },
                    )
                    .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?
                }
                "update" => {
                    reject_unknown_keys(
                        tool_name,
                        &args_obj,
                        &["action", "level_id", "name", "elevation_m", "building_story", "propagate_elements"],
                    )?;
                    let level_id_raw = opt_u64(tool_name, &args_obj, "level_id")?.ok_or_else(|| McpToolError {
                        code: "MISSING_REQUIRED_PARAM",
                        tool: tool_name.to_string(),
                        field: Some("level_id".to_string()),
                        message: "level_id is required when action='update'".to_string(),
                        suggestion: "Call revcraft_list_datums to inspect valid level IDs.".to_string(),
                    })?;
                    let level_id = u32::try_from(level_id_raw).map_err(|_| McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("level_id".to_string()),
                        message: format!("level_id {level_id_raw} out of u32 range"),
                        suggestion: "Call revcraft_list_datums to inspect valid level IDs.".to_string(),
                    })?;
                    let name = opt_str(tool_name, &args_obj, "name")?.map(str::to_string);
                    let elevation_m = opt_f64(tool_name, &args_obj, "elevation_m")?;
                    let building_story = opt_bool(tool_name, &args_obj, "building_story")?;
                    let propagate_elements = opt_bool(tool_name, &args_obj, "propagate_elements")?.unwrap_or(true);
                    crate::phase10::update_studio_level_inner(
                        state,
                        actor,
                        level_id,
                        crate::phase10::UpdateLevelRequest { name, elevation_m, building_story, propagate_elements },
                    )
                    .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?
                }
                other => {
                    return Err(McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("action".to_string()),
                        message: format!("unsupported action '{other}' (expected 'create' or 'update')"),
                        suggestion: "Pass action='create' or action='update'.".to_string(),
                    });
                }
            };
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize level response: {e}"))
            })?;
            let text = format!(
                "Level {} ('{}') @ {:.3} m (delta_z={:.3} m, propagated={} elements).",
                resp.level.id,
                resp.level.name,
                resp.level.elevation_m,
                resp.delta_z_m,
                resp.propagated_element_ids.len()
            );
            state.emit_studio_event("mcp_tool_called", actor, Some(resp.level.id), Some(format!("{tool_name}: {text}")));
            Ok((structured, text, Some(resp.level.id)))
        })
        .await,

        "revcraft_place_hosted_opening" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["host_wall_id", "category", "offset_along_wall_m", "sill_height_m", "width_m", "height_m", "mark"],
            )?;
            let host_wall_raw = opt_u64(tool_name, &args_obj, "host_wall_id")?.ok_or_else(|| McpToolError {
                code: "MISSING_REQUIRED_PARAM",
                tool: tool_name.to_string(),
                field: Some("host_wall_id".to_string()),
                message: "host_wall_id is required".to_string(),
                suggestion: "Call revcraft_get_scene to inspect Wall element IDs.".to_string(),
            })?;
            let host_wall_id = u32::try_from(host_wall_raw).map_err(|_| McpToolError {
                code: "INVALID_PARAM_VALUE",
                tool: tool_name.to_string(),
                field: Some("host_wall_id".to_string()),
                message: format!("host_wall_id {host_wall_raw} out of u32 range"),
                suggestion: "Call revcraft_get_scene to inspect Wall element IDs.".to_string(),
            })?;
            let category =
                req_str(tool_name, &args_obj, "category", "Pass category='Door' or category='Window'.")?.to_string();
            let offset_along_wall_m =
                req_f64(tool_name, &args_obj, "offset_along_wall_m", "Pass finite offset_along_wall_m >= 0.0.")?;
            let sill_height_m = opt_f64(tool_name, &args_obj, "sill_height_m")?;
            let width_m = req_f64(tool_name, &args_obj, "width_m", "Pass finite width_m in [0.2, 20.0].")?;
            let height_m = req_f64(tool_name, &args_obj, "height_m", "Pass finite height_m in [0.2, 20.0].")?;
            let mark = opt_str(tool_name, &args_obj, "mark")?.map(str::to_string);
            let req = crate::phase10::CreateHostedOpeningRequest {
                host_wall_id,
                category,
                offset_along_wall_m,
                sill_height_m,
                width_m,
                height_m,
                mark,
            };
            let resp = crate::phase10::create_studio_hosted_opening_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize opening: {e}"))
            })?;
            let text = format!(
                "Placed hosted {} {} on Wall {} at offset {:.2} m (sill {:.2} m).",
                resp.element.category, resp.element.id, resp.host_wall_id, resp.offset_along_wall_m, resp.sill_height_m
            );
            state.emit_studio_event("mcp_tool_called", actor, Some(resp.element.id), Some(format!("{tool_name}: {text}")));
            Ok((structured, text, Some(resp.element.id)))
        })
        .await,

        "revcraft_detect_rooms" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["level_id", "snap_tol_m", "min_area_m2", "apply", "auto_tag", "name_prefix"],
            )?;
            let apply = opt_bool(tool_name, &args_obj, "apply")?.unwrap_or(false);
            if apply {
                if read_only {
                    return Err(McpToolError {
                        code: "READ_ONLY_BLOCKED",
                        tool: tool_name.to_string(),
                        field: Some("apply".to_string()),
                        message: "revcraft_detect_rooms with apply=true is blocked in --read-only mode".to_string(),
                        suggestion: "Omit apply or pass apply=false for a read-only room boundary preview.".to_string(),
                    });
                }
                if !role_satisfies(role, Role::Editor) {
                    return Err(McpToolError {
                        code: "FORBIDDEN",
                        tool: tool_name.to_string(),
                        field: Some("apply".to_string()),
                        message: format!("role {role:?} cannot apply room creation (Editor+ required)"),
                        suggestion: "Authenticate as Editor/Admin or pass apply=false for dry-run detection.".to_string(),
                    });
                }
            }
            let level_id = match opt_u64(tool_name, &args_obj, "level_id")? {
                Some(raw) => Some(u32::try_from(raw).map_err(|_| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("level_id".to_string()),
                    message: format!("level_id {raw} out of u32 range"),
                    suggestion: "Call revcraft_list_datums to inspect valid level IDs.".to_string(),
                })?),
                None => None,
            };
            let snap_tol_m = opt_f64(tool_name, &args_obj, "snap_tol_m")?;
            let min_area_m2 = opt_f64(tool_name, &args_obj, "min_area_m2")?;
            let auto_tag = opt_bool(tool_name, &args_obj, "auto_tag")?.unwrap_or(true);
            let name_prefix = opt_str(tool_name, &args_obj, "name_prefix")?.map(str::to_string);
            let req = crate::phase11::DetectRoomsRequest { level_id, snap_tol_m, min_area_m2, apply, auto_tag, name_prefix };
            let resp = crate::phase11::detect_studio_rooms_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize rooms: {e}"))
            })?;
            let text = format!(
                "Detected {} rooms (total {:.2} m², {:.2} m³; applied={}, created={} rooms, {} tags).",
                resp.detected_rooms.len(),
                resp.total_area_m2,
                resp.total_volume_m3,
                resp.applied,
                resp.created_room_ids.len(),
                resp.created_tag_ids.len()
            );
            state.emit_studio_event("mcp_tool_called", actor, resp.created_room_ids.first().copied(), Some(format!("{tool_name}: {text}")));
            Ok((structured, text, resp.created_room_ids.first().copied()))
        })
        .await,

        "revcraft_list_room_schedule" => (async {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase11::get_studio_room_schedule_inner(state).map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize room schedule: {e}"))
            })?;
            let text = format!(
                "Room Schedule: {} rooms, total {:.2} m², {:.2} m³.",
                resp.total_rooms, resp.total_area_m2, resp.total_volume_m3
            );
            Ok((structured, text, None))
        })
        .await,

        "revcraft_analyze_wall_joins" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["level_id", "join_tol_m", "apply_trim"])?;
            let apply_trim = opt_bool(tool_name, &args_obj, "apply_trim")?.unwrap_or(false);
            if apply_trim {
                if read_only {
                    return Err(McpToolError {
                        code: "READ_ONLY_BLOCKED",
                        tool: tool_name.to_string(),
                        field: Some("apply_trim".to_string()),
                        message: "revcraft_analyze_wall_joins with apply_trim=true is blocked in --read-only mode".to_string(),
                        suggestion: "Omit apply_trim or pass apply_trim=false for a read-only wall-join miter analysis.".to_string(),
                    });
                }
                if !role_satisfies(role, Role::Editor) {
                    return Err(McpToolError {
                        code: "FORBIDDEN",
                        tool: tool_name.to_string(),
                        field: Some("apply_trim".to_string()),
                        message: format!("role {role:?} cannot apply wall join trimming (Editor+ required)"),
                        suggestion: "Authenticate as Editor/Admin or pass apply_trim=false for dry-run wall-join analysis.".to_string(),
                    });
                }
            }
            let level_id = match opt_u64(tool_name, &args_obj, "level_id")? {
                Some(raw) => Some(u32::try_from(raw).map_err(|_| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("level_id".to_string()),
                    message: format!("level_id {raw} out of u32 range"),
                    suggestion: "Call revcraft_list_datums to inspect valid level IDs.".to_string(),
                })?),
                None => None,
            };
            let join_tol_m = opt_f64(tool_name, &args_obj, "join_tol_m")?;
            let req = crate::phase12::AnalyzeWallJoinsRequest { level_id, join_tol_m, apply_trim };
            let resp = crate::phase12::analyze_studio_wall_joins_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize wall joins: {e}"))
            })?;
            let text = format!(
                "Analyzed {} wall joins ({} L-joins, {} T-joins, {} X-joins; applied_trim={}, trimmed={} walls, skipped_hosted={}).",
                resp.joins.len(),
                resp.l_join_count,
                resp.t_join_count,
                resp.x_join_count,
                resp.applied_trim,
                resp.trimmed_wall_ids.len(),
                resp.skipped_hosted_wall_ids.len()
            );
            state.emit_studio_event(
                "mcp_tool_called",
                actor,
                resp.trimmed_wall_ids.first().copied(),
                Some(format!("{tool_name}: {text}")),
            );
            Ok((structured, text, resp.trimmed_wall_ids.first().copied()))
        })
        .await,

        "revcraft_create_curtain_wall" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "level_id",
                    "start_m",
                    "end_m",
                    "height_m",
                    "base_offset_m",
                    "bay_count",
                    "transom_count",
                    "mullion_width_m",
                    "mullion_depth_m",
                    "panel_thickness_m",
                    "mullion_type_name",
                    "panel_type_name",
                    "name",
                ],
            )?;
            let parse_pt2 = |key: &str| -> Result<[f64; 2], McpToolError> {
                let arr = args_obj
                    .get(key)
                    .and_then(Value::as_array)
                    .filter(|a| a.len() == 2)
                    .ok_or_else(|| McpToolError {
                        code: "INVALID_TYPE",
                        tool: tool_name.to_string(),
                        field: Some(key.to_string()),
                        message: format!("argument '{key}' must be a 2-element [x_m, y_m] number array"),
                        suggestion: format!("Pass '{key}' as [x_m, y_m], e.g. [0.0, 10.0]."),
                    })?;
                let x = arr[0].as_f64().ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some(key.to_string()),
                    message: format!("'{key}[0]' must be a finite number"),
                    suggestion: format!("Pass '{key}' as [x_m, y_m]."),
                })?;
                let y = arr[1].as_f64().ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some(key.to_string()),
                    message: format!("'{key}[1]' must be a finite number"),
                    suggestion: format!("Pass '{key}' as [x_m, y_m]."),
                })?;
                Ok([x, y])
            };
            let level_id = opt_u32_pos(tool_name, &args_obj, "level_id")?;
            let start_m = parse_pt2("start_m")?;
            let end_m = parse_pt2("end_m")?;
            let height_m = req_f64(tool_name, &args_obj, "height_m", "Pass height_m between 0.5 and 200.0 meters.")?;
            let base_offset_m = opt_f64(tool_name, &args_obj, "base_offset_m")?;
            let bay_count = req_u32_pos(tool_name, &args_obj, "bay_count", "Pass bay_count between 1 and 64.")? as usize;
            let transom_count = match opt_u64(tool_name, &args_obj, "transom_count")? {
                Some(raw) => Some(usize::try_from(raw).map_err(|_| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("transom_count".to_string()),
                    message: format!("transom_count {raw} out of range"),
                    suggestion: "Pass transom_count between 0 and 32.".to_string(),
                })?),
                None => None,
            };
            let mullion_width_m = opt_f64(tool_name, &args_obj, "mullion_width_m")?;
            let mullion_depth_m = opt_f64(tool_name, &args_obj, "mullion_depth_m")?;
            let panel_thickness_m = opt_f64(tool_name, &args_obj, "panel_thickness_m")?;
            let mullion_type_name = opt_str(tool_name, &args_obj, "mullion_type_name")?.map(ToString::to_string);
            let panel_type_name = opt_str(tool_name, &args_obj, "panel_type_name")?.map(ToString::to_string);
            let name = opt_str(tool_name, &args_obj, "name")?.map(ToString::to_string);

            let req = crate::phase13::CreateCurtainWallRequest {
                level_id,
                start_m,
                end_m,
                height_m,
                base_offset_m,
                bay_count,
                transom_count,
                mullion_width_m,
                mullion_depth_m,
                panel_thickness_m,
                mullion_type_name,
                panel_type_name,
                name,
            };
            let resp = crate::phase13::create_studio_curtain_wall_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize curtain wall: {e}"))
            })?;
            let text = format!(
                "Created curtain wall {} ({}): {} mullions ({:.2} m total), {} glazed panels ({:.2} m2 glazing).",
                resp.curtain_wall.mark,
                resp.curtain_wall.name,
                resp.mullion_ids.len(),
                resp.total_mullion_length_m,
                resp.panel_count,
                resp.total_glazing_area_m2
            );
            state.emit_studio_event(
                "mcp_tool_called",
                actor,
                resp.mullion_ids.first().copied(),
                Some(format!("{tool_name}: {text}")),
            );
            Ok((structured, text, resp.mullion_ids.first().copied()))
        })
        .await,

        "revcraft_list_curtain_wall_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase13::get_studio_curtain_wall_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize curtain wall schedule: {e}"),
                )
            })?;
            let text = format!(
                "Curtain wall schedule: {} curtain walls, {} mullions ({:.2} m), {} panels ({:.2} m2 glazing).",
                resp.total_curtain_walls,
                resp.total_mullions,
                resp.total_mullion_length_m,
                resp.total_panels,
                resp.total_glazing_area_m2
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_stair" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "base_level_id",
                    "top_level_id",
                    "origin_m",
                    "direction",
                    "layout",
                    "story_count",
                    "story_height_m",
                    "run_width_m",
                    "max_riser_m",
                    "tread_depth_m",
                    "landing_depth_m",
                    "include_railings",
                    "railing_height_m",
                    "railing_thickness_m",
                    "name",
                ],
            )?;
            let origin_arr = args_obj
                .get("origin_m")
                .and_then(Value::as_array)
                .filter(|a| a.len() == 2)
                .ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("origin_m".to_string()),
                    message: "argument 'origin_m' must be a 2-element [x_m, y_m] number array".to_string(),
                    suggestion: "Pass 'origin_m' as [x_m, y_m], e.g. [4.0, 2.0].".to_string(),
                })?;
            let ox = origin_arr[0].as_f64().ok_or_else(|| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("origin_m".to_string()),
                message: "'origin_m[0]' must be a finite number".to_string(),
                suggestion: "Pass 'origin_m' as [x_m, y_m].".to_string(),
            })?;
            let oy = origin_arr[1].as_f64().ok_or_else(|| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("origin_m".to_string()),
                message: "'origin_m[1]' must be a finite number".to_string(),
                suggestion: "Pass 'origin_m' as [x_m, y_m].".to_string(),
            })?;
            let base_level_id = opt_u32_pos(tool_name, &args_obj, "base_level_id")?;
            let top_level_id = opt_u32_pos(tool_name, &args_obj, "top_level_id")?;
            let direction = opt_str(tool_name, &args_obj, "direction")?.map(ToString::to_string);
            let layout = opt_str(tool_name, &args_obj, "layout")?.map(ToString::to_string);
            let story_count = match opt_u64(tool_name, &args_obj, "story_count")? {
                Some(raw) => Some(usize::try_from(raw).map_err(|_| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("story_count".to_string()),
                    message: format!("story_count {raw} out of range"),
                    suggestion: "Pass story_count between 1 and 8.".to_string(),
                })?),
                None => None,
            };
            let story_height_m = opt_f64(tool_name, &args_obj, "story_height_m")?;
            let run_width_m = opt_f64(tool_name, &args_obj, "run_width_m")?;
            let max_riser_m = opt_f64(tool_name, &args_obj, "max_riser_m")?;
            let tread_depth_m = opt_f64(tool_name, &args_obj, "tread_depth_m")?;
            let landing_depth_m = opt_f64(tool_name, &args_obj, "landing_depth_m")?;
            let include_railings = opt_bool(tool_name, &args_obj, "include_railings")?;
            let railing_height_m = opt_f64(tool_name, &args_obj, "railing_height_m")?;
            let railing_thickness_m = opt_f64(tool_name, &args_obj, "railing_thickness_m")?;
            let name = opt_str(tool_name, &args_obj, "name")?.map(ToString::to_string);

            let req = crate::phase14::CreateStairRequest {
                base_level_id,
                top_level_id,
                origin_m: [ox, oy],
                direction,
                layout,
                story_count,
                story_height_m,
                run_width_m,
                max_riser_m,
                tread_depth_m,
                landing_depth_m,
                include_railings,
                railing_height_m,
                railing_thickness_m,
                name,
            };
            let resp = crate::phase14::create_studio_stair_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize stair: {e}"))
            })?;
            let text = format!(
                "Created stair {} ({}): {} stories, {} runs, {} landings, {} railings ({:.2} m), IBC/ADA compliant={}.",
                resp.stair.mark,
                resp.stair.name,
                resp.stair.story_count,
                resp.run_ids.len(),
                resp.landing_ids.len(),
                resp.railing_ids.len(),
                resp.stair.total_railing_length_m,
                resp.stair.code_compliant
            );
            state.emit_studio_event(
                "mcp_tool_called",
                actor,
                Some(resp.stair_element_id),
                Some(format!("{tool_name}: {text}")),
            );
            Ok((structured, text, Some(resp.stair_element_id)))
        })
        .await,

        "revcraft_list_stair_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase14::get_studio_stair_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize stair schedule: {e}"),
                )
            })?;
            let text = format!(
                "Stair schedule: {} stairs ({} IBC/ADA compliant), {} runs, {} landings, {} railings ({:.2} m).",
                resp.total_stairs,
                resp.compliant_stairs,
                resp.total_runs,
                resp.total_landings,
                resp.total_railings,
                resp.total_railing_length_m
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_framing_bay" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "base_level_id",
                    "origin_m",
                    "bays_x",
                    "bays_y",
                    "bay_spacing_x_m",
                    "bay_spacing_y_m",
                    "story_count",
                    "story_height_m",
                    "column_width_m",
                    "column_depth_m",
                    "beam_width_m",
                    "beam_depth_m",
                    "slab_thickness_m",
                    "include_slabs",
                    "include_foundations",
                    "footing_size_m",
                    "footing_thickness_m",
                    "name",
                ],
            )?;
            let origin_arr = args_obj
                .get("origin_m")
                .and_then(Value::as_array)
                .filter(|a| a.len() == 2)
                .ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("origin_m".to_string()),
                    message: "argument 'origin_m' must be a 2-element [x_m, y_m] number array".to_string(),
                    suggestion: "Pass 'origin_m' as [x_m, y_m], e.g. [20.0, 20.0].".to_string(),
                })?;
            let ox = origin_arr[0].as_f64().ok_or_else(|| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("origin_m".to_string()),
                message: "'origin_m[0]' must be a finite number".to_string(),
                suggestion: "Pass 'origin_m' as [x_m, y_m].".to_string(),
            })?;
            let oy = origin_arr[1].as_f64().ok_or_else(|| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("origin_m".to_string()),
                message: "'origin_m[1]' must be a finite number".to_string(),
                suggestion: "Pass 'origin_m' as [x_m, y_m].".to_string(),
            })?;
            let base_level_id = opt_u32_pos(tool_name, &args_obj, "base_level_id")?;
            let bays_x = req_u32_pos(tool_name, &args_obj, "bays_x", "Pass bays_x between 1 and 12.")? as usize;
            let bays_y = req_u32_pos(tool_name, &args_obj, "bays_y", "Pass bays_y between 1 and 12.")? as usize;
            let bay_spacing_x_m = req_f64(tool_name, &args_obj, "bay_spacing_x_m", "Pass bay_spacing_x_m in [2.0, 24.0] m.")?;
            let bay_spacing_y_m = req_f64(tool_name, &args_obj, "bay_spacing_y_m", "Pass bay_spacing_y_m in [2.0, 24.0] m.")?;
            let story_count = opt_u32_pos(tool_name, &args_obj, "story_count")?.map(|v| v as usize);
            let story_height_m = opt_f64(tool_name, &args_obj, "story_height_m")?;
            let column_width_m = opt_f64(tool_name, &args_obj, "column_width_m")?;
            let column_depth_m = opt_f64(tool_name, &args_obj, "column_depth_m")?;
            let beam_width_m = opt_f64(tool_name, &args_obj, "beam_width_m")?;
            let beam_depth_m = opt_f64(tool_name, &args_obj, "beam_depth_m")?;
            let slab_thickness_m = opt_f64(tool_name, &args_obj, "slab_thickness_m")?;
            let include_slabs = opt_bool(tool_name, &args_obj, "include_slabs")?;
            let include_foundations = opt_bool(tool_name, &args_obj, "include_foundations")?;
            let footing_size_m = opt_f64(tool_name, &args_obj, "footing_size_m")?;
            let footing_thickness_m = opt_f64(tool_name, &args_obj, "footing_thickness_m")?;
            let name = opt_str(tool_name, &args_obj, "name")?.map(ToString::to_string);

            let req = crate::phase15::CreateFramingBayRequest {
                base_level_id,
                origin_m: [ox, oy],
                bays_x,
                bays_y,
                bay_spacing_x_m,
                bay_spacing_y_m,
                story_count,
                story_height_m,
                column_width_m,
                column_depth_m,
                beam_width_m,
                beam_depth_m,
                slab_thickness_m,
                include_slabs,
                include_foundations,
                footing_size_m,
                footing_thickness_m,
                name,
            };
            let resp = crate::phase15::create_studio_framing_bay_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize framing bay: {e}"))
            })?;
            let text = format!(
                "Created framing bay {} ({}): {} cols, {} beams, {} slabs, {} footings ({:.2} m3 concrete).",
                resp.framing_bay.mark,
                resp.framing_bay.name,
                resp.column_ids.len(),
                resp.beam_ids.len(),
                resp.slab_ids.len(),
                resp.foundation_ids.len(),
                resp.framing_bay.total_concrete_volume_m3
            );
            state.emit_studio_event(
                "mcp_tool_called",
                actor,
                resp.column_ids.first().copied(),
                Some(format!("{tool_name}: {text}")),
            );
            Ok((structured, text, resp.column_ids.first().copied()))
        })
        .await,

        "revcraft_list_structural_framing_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase15::get_studio_framing_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize structural framing schedule: {e}"),
                )
            })?;
            let text = format!(
                "Structural framing schedule: {} bays, {} cols, {} beams, {} slabs, {} footings ({:.2} m3 concrete / {:.2} t).",
                resp.total_framing_bays,
                resp.total_columns,
                resp.total_beams,
                resp.total_slabs,
                resp.total_foundations,
                resp.total_concrete_volume_m3,
                resp.estimated_concrete_mass_t
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_roof" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "level_id",
                    "origin_m",
                    "width_x_m",
                    "depth_y_m",
                    "kind",
                    "slope_deg",
                    "ridge_axis",
                    "eave_overhang_m",
                    "thickness_m",
                    "base_offset_m",
                    "name",
                ],
            )?;
            let origin_arr = args_obj
                .get("origin_m")
                .and_then(Value::as_array)
                .filter(|a| a.len() == 2)
                .ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("origin_m".to_string()),
                    message: "argument 'origin_m' must be a 2-element [x_m, y_m] number array".to_string(),
                    suggestion: "Pass 'origin_m' as [x_m, y_m], e.g. [0.0, 0.0].".to_string(),
                })?;
            let ox = origin_arr[0].as_f64().ok_or_else(|| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("origin_m".to_string()),
                message: "'origin_m[0]' must be a finite number".to_string(),
                suggestion: "Pass 'origin_m' as [x_m, y_m].".to_string(),
            })?;
            let oy = origin_arr[1].as_f64().ok_or_else(|| McpToolError {
                code: "INVALID_TYPE",
                tool: tool_name.to_string(),
                field: Some("origin_m".to_string()),
                message: "'origin_m[1]' must be a finite number".to_string(),
                suggestion: "Pass 'origin_m' as [x_m, y_m].".to_string(),
            })?;
            let level_id = opt_u32_pos(tool_name, &args_obj, "level_id")?;
            let width_x_m = req_f64(tool_name, &args_obj, "width_x_m", "Pass width_x_m in [1.0, 200.0] m.")?;
            let depth_y_m = req_f64(tool_name, &args_obj, "depth_y_m", "Pass depth_y_m in [1.0, 200.0] m.")?;
            let kind_str = req_str(tool_name, &args_obj, "kind", "Pass kind as 'flat', 'gable', or 'hip'.")?;
            let kind = match kind_str {
                "flat" => crate::phase16::RoofKind::Flat,
                "gable" => crate::phase16::RoofKind::Gable,
                "hip" => crate::phase16::RoofKind::Hip,
                other => {
                    return Err(McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("kind".to_string()),
                        message: format!("unknown roof kind '{other}'"),
                        suggestion: "Pass kind as 'flat', 'gable', or 'hip'.".to_string(),
                    });
                }
            };
            let slope_deg = opt_f64(tool_name, &args_obj, "slope_deg")?;
            let ridge_axis = match opt_str(tool_name, &args_obj, "ridge_axis")? {
                None => None,
                Some("x") => Some(crate::phase16::RidgeAxis::X),
                Some("y") => Some(crate::phase16::RidgeAxis::Y),
                Some(other) => {
                    return Err(McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("ridge_axis".to_string()),
                        message: format!("unknown ridge_axis '{other}'"),
                        suggestion: "Pass ridge_axis as 'x' or 'y'.".to_string(),
                    });
                }
            };
            let eave_overhang_m = opt_f64(tool_name, &args_obj, "eave_overhang_m")?;
            let thickness_m = opt_f64(tool_name, &args_obj, "thickness_m")?;
            let base_offset_m = opt_f64(tool_name, &args_obj, "base_offset_m")?;
            let name = opt_str(tool_name, &args_obj, "name")?.map(ToString::to_string);

            let req = crate::phase16::CreateRoofRequest {
                level_id,
                origin_m: [ox, oy],
                width_x_m,
                depth_y_m,
                kind,
                slope_deg,
                ridge_axis,
                eave_overhang_m,
                thickness_m,
                base_offset_m,
                name,
            };
            let resp = crate::phase16::create_studio_roof_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize roof: {e}"))
            })?;
            let text = format!(
                "Created roof {} ({}, {}, {:.1} deg): {:.2} m2 sloped area, {:.2} m3 volume.",
                resp.roof.mark,
                resp.roof.name,
                resp.roof.ifc_predefined_type,
                resp.roof.slope_deg,
                resp.roof.sloped_surface_area_m2,
                resp.roof.roof_volume_m3
            );
            state.emit_studio_event("mcp_tool_called", actor, Some(resp.roof_element_id), Some(format!("{tool_name}: {text}")));
            Ok((structured, text, Some(resp.roof_element_id)))
        })
        .await,

        "revcraft_list_roof_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase16::get_studio_roof_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize roof schedule: {e}"),
                )
            })?;
            let text = format!(
                "Roof schedule: {}/{} active roofs, {:.2} m2 plan / {:.2} m2 sloped, {:.2} m3 volume ({} drainage-compliant).",
                resp.active_roofs,
                resp.total_roofs,
                resp.total_plan_area_m2,
                resp.total_sloped_surface_area_m2,
                resp.total_roof_volume_m3,
                resp.drainage_compliant_count
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_mep_run" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["level_id", "kind", "system_name", "waypoints_m", "width_m", "height_m", "diameter_m", "flow_rate_l_s", "name"],
            )?;
            let level_id = opt_u32_pos(tool_name, &args_obj, "level_id")?;
            let kind_str = req_str(tool_name, &args_obj, "kind", "Pass kind as 'duct_rect', 'duct_round', 'pipe', or 'cable_tray'.")?;
            let kind = match kind_str {
                "duct_rect" => crate::phase17::MepRunKind::DuctRect,
                "duct_round" => crate::phase17::MepRunKind::DuctRound,
                "pipe" => crate::phase17::MepRunKind::Pipe,
                "cable_tray" => crate::phase17::MepRunKind::CableTray,
                other => {
                    return Err(McpToolError {
                        code: "INVALID_PARAM_VALUE",
                        tool: tool_name.to_string(),
                        field: Some("kind".to_string()),
                        message: format!("unknown MEP run kind '{other}'"),
                        suggestion: "Pass kind as 'duct_rect', 'duct_round', 'pipe', or 'cable_tray'.".to_string(),
                    });
                }
            };
            let wp_arr = args_obj
                .get("waypoints_m")
                .and_then(Value::as_array)
                .ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("waypoints_m".to_string()),
                    message: "argument 'waypoints_m' must be an array of [x_m, y_m, z_m] 3D points".to_string(),
                    suggestion: "Pass at least 2 [x_m, y_m, z_m] waypoints.".to_string(),
                })?;
            let mut waypoints_m = Vec::with_capacity(wp_arr.len());
            for (idx, item) in wp_arr.iter().enumerate() {
                let coords = item.as_array().filter(|a| a.len() == 3).ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("waypoints_m".to_string()),
                    message: format!("waypoints_m[{idx}] must be a 3-element [x_m, y_m, z_m] number array"),
                    suggestion: "Pass each waypoint as [x_m, y_m, z_m].".to_string(),
                })?;
                let x = coords[0].as_f64().ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("waypoints_m".to_string()),
                    message: format!("waypoints_m[{idx}][0] must be a finite number"),
                    suggestion: "Pass numeric coordinates in meters.".to_string(),
                })?;
                let y = coords[1].as_f64().ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("waypoints_m".to_string()),
                    message: format!("waypoints_m[{idx}][1] must be a finite number"),
                    suggestion: "Pass numeric coordinates in meters.".to_string(),
                })?;
                let z = coords[2].as_f64().ok_or_else(|| McpToolError {
                    code: "INVALID_TYPE",
                    tool: tool_name.to_string(),
                    field: Some("waypoints_m".to_string()),
                    message: format!("waypoints_m[{idx}][2] must be a finite number"),
                    suggestion: "Pass numeric coordinates in meters.".to_string(),
                })?;
                waypoints_m.push([x, y, z]);
            }
            let system_name = opt_str(tool_name, &args_obj, "system_name")?.map(ToString::to_string);
            let width_m = opt_f64(tool_name, &args_obj, "width_m")?;
            let height_m = opt_f64(tool_name, &args_obj, "height_m")?;
            let diameter_m = opt_f64(tool_name, &args_obj, "diameter_m")?;
            let flow_rate_l_s = opt_f64(tool_name, &args_obj, "flow_rate_l_s")?;
            let name = opt_str(tool_name, &args_obj, "name")?.map(ToString::to_string);

            let req = crate::phase17::CreateMepRunRequest {
                level_id,
                kind,
                system_name,
                waypoints_m,
                width_m,
                height_m,
                diameter_m,
                flow_rate_l_s,
                name,
            };
            let resp = crate::phase17::create_studio_mep_run_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize MEP run: {e}"))
            })?;
            let text = format!(
                "Created MEP run {} ({}, {}, {} segs): {:.2} m, {:.2} m/s, {:.2} Pa drop (sizing_ok={}).",
                resp.run.mark,
                resp.run.name,
                resp.run.ifc_entity,
                resp.run.segment_count,
                resp.run.total_length_m,
                resp.run.velocity_m_s,
                resp.run.pressure_drop_pa,
                resp.run.sizing_ok
            );
            let first_id = resp.segment_ids.first().copied();
            state.emit_studio_event("mcp_tool_called", actor, first_id, Some(format!("{tool_name}: {text}")));
            Ok((structured, text, first_id))
        })
        .await,

        "revcraft_list_mep_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase17::get_studio_mep_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize MEP schedule: {e}"),
                )
            })?;
            let text = format!(
                "MEP schedule: {}/{} active runs ({} segments), {:.2} m ducts, {:.2} m pipes, {:.2} m trays, {:.2} m2 surface ({} sizing-compliant).",
                resp.active_runs,
                resp.total_runs,
                resp.active_segments,
                resp.total_duct_length_m,
                resp.total_pipe_length_m,
                resp.total_cable_tray_length_m,
                resp.total_surface_area_m2,
                resp.sizing_compliant_count
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_sheet" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "sheet_number",
                    "sheet_name",
                    "paper_size",
                    "width_mm",
                    "height_mm",
                    "title_block_name",
                    "discipline",
                    "revision",
                    "drawn_by",
                    "viewports",
                ],
            )?;
            let req: crate::phase18::CreateSheetRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid sheet arguments: {e}"),
                    suggestion: "Pass sheet_number, sheet_name, and 1..=8 viewports matching the tool schema.".to_string(),
                }
            })?;
            let resp = crate::phase18::create_studio_sheet_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize sheet: {e}"))
            })?;
            let text = format!(
                "Created sheet {} ({}, {}, {} viewports, {:.1}% coverage).",
                resp.sheet.sheet_number,
                resp.sheet.sheet_name,
                resp.sheet.paper_size,
                resp.sheet.viewport_count,
                resp.sheet.sheet_coverage_pct
            );
            let el_id = Some(resp.sheet.sheet_element_id);
            state.emit_studio_event("mcp_tool_called", actor, el_id, Some(format!("{tool_name}: {text}")));
            Ok((structured, text, el_id))
        })
        .await,

        "revcraft_list_sheet_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase18::get_studio_sheet_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize sheet schedule: {e}"),
                )
            })?;
            let text = format!(
                "Sheet register: {}/{} active sheets ({} active viewports).",
                resp.active_sheets, resp.total_sheets, resp.active_viewports
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_rebar_cage" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "host_element_id",
                    "mark",
                    "grade",
                    "main_bar_diameter_mm",
                    "main_bar_count",
                    "stirrup_diameter_mm",
                    "stirrup_spacing_mm",
                    "cover_mm",
                    "seismic_hooks",
                ],
            )?;
            let req: crate::phase19::CreateRebarCageRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid rebar cage arguments: {e}"),
                    suggestion: "Pass host_element_id, mark, and optional bar diameters, count, spacing, cover_mm, grade, seismic_hooks.".to_string(),
                }
            })?;
            let resp = crate::phase19::create_studio_rebar_cage_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize rebar cage: {e}"))
            })?;
            let text = format!(
                "Created rebar cage {} on {} #{} ({} bars, {:.1} kg, rho={:.2}%).",
                resp.cage.mark,
                resp.cage.host_category,
                resp.cage.host_element_id,
                resp.cage.total_bar_count,
                resp.cage.total_steel_mass_kg,
                resp.cage.reinforcement_ratio_pct
            );
            let el_id = resp.created_rebar_ids.first().copied();
            Ok((structured, text, el_id))
        })
        .await,

        "revcraft_list_rebar_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase19::get_studio_rebar_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize rebar schedule: {e}"),
                )
            })?;
            let text = format!(
                "Rebar schedule (BBS): {}/{} active cages, {} bars, {:.2} kg ({:.3} t).",
                resp.active_cages, resp.total_cages, resp.total_bar_count, resp.total_steel_mass_kg, resp.total_steel_tonnes
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_toposurface" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["name", "points_m", "triangles"])?;
            let req: crate::phase20::CreateToposurfaceRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid toposurface arguments: {e}"),
                    suggestion: "Pass name, points_m (3..=256 [x,y,z] m), and optional triangles.".to_string(),
                }
            })?;
            let resp = crate::phase20::create_studio_toposurface_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize toposurface: {e}"))
            })?;
            let text = format!(
                "Created toposurface '{}' #{} ({} pts, {} tris, {:.1} m2 projected, {:.1} m2 sloped).",
                resp.toposurface.name,
                resp.toposurface.toposurface_id,
                resp.toposurface.point_count,
                resp.toposurface.triangle_count,
                resp.toposurface.projected_area_m2,
                resp.toposurface.surface_area_m2
            );
            Ok((structured, text, Some(resp.toposurface.toposurface_id)))
        })
        .await,

        "revcraft_create_building_pad" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["name", "toposurface_id", "level_id", "elevation_offset_m", "thickness_m", "boundary_xy_m"],
            )?;
            let req: crate::phase20::CreateBuildingPadRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid building pad arguments: {e}"),
                    suggestion: "Pass name, toposurface_id, boundary_xy_m (3..=64 [x,y] m), and optional level_id, elevation_offset_m, thickness_m.".to_string(),
                }
            })?;
            let resp = crate::phase20::create_studio_building_pad_inner(state, actor, req)
                .await
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize building pad: {e}"))
            })?;
            let text = format!(
                "Created building pad '{}' #{} ({:.1} m2, cut {:.1} m3, fill {:.1} m3, {}).",
                resp.pad.name,
                resp.pad.pad_id,
                resp.pad.area_m2,
                resp.pad.cut_m3,
                resp.pad.fill_m3,
                resp.pad.balance_status
            );
            Ok((structured, text, Some(resp.pad.pad_id)))
        })
        .await,

        "revcraft_list_site_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase20::get_studio_site_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize site schedule: {e}"),
                )
            })?;
            let text = format!(
                "Site schedule: {}/{} toposurfaces, {}/{} pads, cut {:.1} m3, fill {:.1} m3 (net {:.1} m3, {}).",
                resp.active_toposurfaces,
                resp.total_toposurfaces,
                resp.active_building_pads,
                resp.total_building_pads,
                resp.total_cut_m3,
                resp.total_fill_m3,
                resp.net_earthwork_m3,
                resp.overall_balance_status
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_schedule_task_4d" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["wbs_code", "name", "start_day", "duration_days", "predecessor_task_ids", "element_ids", "percent_complete"],
            )?;
            let req: crate::phase21::CreateScheduleTask4DRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, format!("invalid 4D task arguments: {e}"))
                })?;
            let resp = crate::phase21::create_studio_schedule_task_4d_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize 4D task response: {e}"),
                )
            })?;
            let text = format!(
                "Created 4D task '{}' ({}) #{} ({}d, ES {}..EF {}, float {}, critical={}, project {}d).",
                resp.task.name,
                resp.task.wbs_code,
                resp.task.task_id,
                resp.task.duration_days,
                resp.task.early_start,
                resp.task.early_finish,
                resp.task.total_float,
                resp.task.is_critical,
                resp.project_duration_days
            );
            Ok((structured, text, Some(resp.task.task_id)))
        })
        .await,

        "revcraft_create_cost_rate" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["classification_code", "description", "category", "unit", "unit_cost", "currency", "waste_factor_pct"],
            )?;
            let req: crate::phase21::CreateCostRateRequest = serde_json::from_value(Value::Object(args_obj.clone()))
                .map_err(|e| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, format!("invalid 5D cost rate arguments: {e}")))?;
            let resp = crate::phase21::create_studio_cost_rate_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize 5D cost rate response: {e}"),
                )
            })?;
            let text = format!(
                "Created 5D cost rate {} '{}' #{} ({} matched, {:.2} {}, total {:.2} {}).",
                resp.cost_rate.classification_code,
                resp.cost_rate.description,
                resp.cost_rate.cost_rate_id,
                resp.cost_rate.matched_element_count,
                resp.cost_rate.gross_quantity_with_waste,
                resp.cost_rate.unit,
                resp.cost_rate.total_cost,
                resp.cost_rate.currency
            );
            Ok((structured, text, Some(resp.cost_rate.cost_rate_id)))
        })
        .await,

        "revcraft_list_4d5d_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase21::get_studio_4d5d_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize 4D/5D schedule: {e}"),
                )
            })?;
            let text = format!(
                "4D/5D schedule: {} tasks ({} critical, {}d total, {:.1}% complete), {} cost rates.",
                resp.task_count,
                resp.critical_task_count,
                resp.project_duration_days,
                resp.weighted_percent_complete,
                resp.cost_rate_count
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_energy_space" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "name",
                    "number",
                    "level_id",
                    "room_id",
                    "condition",
                    "floor_area_m2",
                    "volume_m3",
                    "occupant_count",
                    "lighting_w_m2",
                    "equipment_w_m2",
                    "outdoor_air_l_s_person",
                    "heating_setpoint_c",
                    "cooling_setpoint_c",
                    "infiltration_ach",
                    "envelope_surfaces",
                    "bbox_min_m",
                    "bbox_max_m",
                    "interior_reflectance",
                    "sky_angle_deg",
                    "maintenance_factor",
                ],
            )?;
            let req: crate::phase22::CreateEnergySpaceRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid energy space payload: {e}"),
                    suggestion: "Provide valid name, number, floor_area_m2, volume_m3, bbox_min_m, bbox_max_m, and envelope_surfaces."
                        .to_string(),
                })?;
            let resp = crate::phase22::create_studio_energy_space_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize energy space response: {e}"),
                )
            })?;
            let text = format!(
                "Created energy space #{} '{}' ({}): {} surfaces, DF={:.2}% ({}), NYCECC-2020 compliant={}.",
                resp.space_id,
                resp.name,
                resp.number,
                resp.surface_count,
                resp.daylight_factor_pct,
                resp.daylight_band,
                resp.envelope_compliant
            );
            Ok((structured, text, Some(resp.space_id)))
        })
        .await,

        "revcraft_create_hvac_zone" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "name",
                    "service_kind",
                    "space_ids",
                    "design_supply_airflow_l_s",
                    "cooling_capacity_w",
                    "heating_capacity_w",
                ],
            )?;
            let req: crate::phase22::CreateHvacZoneRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid HVAC zone payload: {e}"),
                    suggestion: "Provide valid name, service_kind, space_ids, design_supply_airflow_l_s, cooling_capacity_w, and heating_capacity_w."
                        .to_string(),
                })?;
            let resp = crate::phase22::create_studio_hvac_zone_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize HVAC zone response: {e}"),
                )
            })?;
            let text = format!(
                "Created HVAC zone #{} '{}' ({}, {} spaces): undersized_heating={}, undersized_cooling={}.",
                resp.zone_id, resp.name, resp.service_kind, resp.space_count, resp.undersized_heating, resp.undersized_cooling
            );
            Ok((structured, text, Some(resp.zone_id)))
        })
        .await,

        "revcraft_list_energy_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["winter_c", "summer_c", "lpd_limit_w_m2", "code"])?;
            let q: crate::phase22::EnergyScheduleQuery =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid energy schedule query: {e}"),
                    suggestion: "Provide optional winter_c, summer_c, lpd_limit_w_m2, and code (nycecc2020 or ashrae901).".to_string(),
                })?;
            let resp = crate::phase22::get_studio_energy_schedule_inner(state, q)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize energy schedule: {e}"),
                )
            })?;
            let text = format!(
                "Energy schedule ({}): {} spaces, {} zones, EUI={:.1} kWh/(m^2*yr) ({:.1} kBtu/(ft^2*yr)), envelope_compliant={}, lpd_violations={}.",
                resp.code_preset,
                resp.space_count,
                resp.zone_count,
                resp.eui_kwh_m2_yr,
                resp.eui_kbtu_ft2_yr,
                resp.envelope_compliant,
                resp.lpd_violations
            );
            Ok((structured, text, None))
        })(),

        "revcraft_register_point_cloud" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["name", "format", "source_path", "origin_m", "yaw_deg", "voxel_size_m", "tolerance_m", "samples"],
            )?;
            let req: crate::phase23::RegisterPointCloudRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid point cloud payload: {e}"),
                    suggestion: "Provide valid name, format (e57|las14), source_path, voxel_size_m, and samples.".to_string(),
                })?;
            let resp = crate::phase23::register_studio_point_cloud_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize point cloud response: {e}"),
                )
            })?;
            let p95_display = resp.p95_deviation_mm.map_or_else(|| "N/A".to_string(), |v| format!("{v:.2} mm"));
            let text = format!(
                "Registered point cloud #{} '{}' ({}, {} pts, {} matched, {} voxels): P95={} ({}, within_tol={}).",
                resp.scan_id,
                resp.name,
                resp.format,
                resp.total_points,
                resp.matched_points,
                resp.occupied_voxels,
                p95_display,
                resp.usibd_loa,
                resp.all_within_tolerance
            );
            Ok((structured, text, Some(resp.scan_id)))
        })
        .await,

        "revcraft_create_fabrication_spool" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "spool_code",
                    "name",
                    "discipline",
                    "status",
                    "material_grade",
                    "member_element_ids",
                    "shop_weld_count",
                    "field_weld_count",
                    "unit_weight_kg_per_m",
                ],
            )?;
            let req: crate::phase23::CreateFabricationSpoolRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid fabrication spool payload: {e}"),
                    suggestion: "Provide valid spool_code, name, discipline, material_grade, member_element_ids, and unit_weight_kg_per_m.".to_string(),
                })?;
            let resp = crate::phase23::create_studio_fabrication_spool_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize fabrication spool response: {e}"),
                )
            })?;
            let text = format!(
                "Created fabrication spool #{} '{}' ({}, {}): {} pieces, {:.2} m, {:.2} kg, {} shop / {} field welds.",
                resp.spool_id, resp.spool_code, resp.discipline, resp.status, resp.piece_count, resp.total_length_m, resp.total_mass_kg, resp.shop_weld_count, resp.field_weld_count
            );
            Ok((structured, text, Some(resp.spool_id)))
        })
        .await,

        "revcraft_list_fabrication_cut_lists" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let (resp, _csv, _md) = crate::phase23::get_studio_fabrication_schedule_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize fabrication cut list: {e}"),
                )
            })?;
            let text = format!(
                "Fabrication cut list: {} spools, {} pieces, {:.2} m, {:.2} kg, {} shop / {} field welds.",
                resp.spool_count, resp.total_pieces, resp.total_length_m, resp.total_mass_kg, resp.total_shop_welds, resp.total_field_welds
            );
            Ok((structured, text, None))
        })(),

        "revcraft_evaluate_renovation_delta" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["phase_id"])?;
            let phase_id = opt_u32_pos(tool_name, &args_obj, "phase_id")?;
            let (resp, _csv, _md) = crate::phase23::get_studio_renovation_delta_inner(state, phase_id)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize renovation delta: {e}"),
                )
            })?;
            let text = format!(
                "Renovation delta ({}): existing={}, new={}, demolished={}, temporary={}, net_count={:+}, net_vol={:+.3} m^3.",
                resp.target_phase_name,
                resp.total_existing,
                resp.total_new,
                resp.total_demolished,
                resp.total_temporary,
                resp.total_net_count_delta,
                resp.total_net_volume_delta_m3
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_design_option" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["set_id", "set_name", "option_name", "is_primary", "member_element_ids"],
            )?;
            let req: crate::phase24::CreateDesignOptionRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid design option payload: {e}"),
                    suggestion: "Provide set_id or set_name, option_name, optional is_primary, and member_element_ids.".to_string(),
                })?;
            let resp = crate::phase24::create_studio_design_option_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize design option response: {e}"),
                )
            })?;
            let text = format!(
                "Created design option #{} '{}' in set #{} '{}' (primary={}, assigned={}).",
                resp.option_id, resp.option_name, resp.set_id, resp.set_name, resp.is_primary, resp.assigned_elements
            );
            Ok((structured, text, Some(resp.option_id)))
        })
        .await,

        "revcraft_create_revision" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "sequence_number",
                    "revision_number",
                    "number_type",
                    "date",
                    "description",
                    "issued",
                    "issued_to",
                    "issued_by",
                    "clouds",
                ],
            )?;
            let req: crate::phase24::CreateRevisionRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid revision payload: {e}"),
                    suggestion: "Provide revision_number, date, description, and optional clouds.".to_string(),
                })?;
            let resp = crate::phase24::create_studio_revision_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize revision response: {e}"),
                )
            })?;
            let text = format!(
                "Created revision #{} (seq {}, num '{}', date {}, clouds={}).",
                resp.revision_id, resp.sequence_number, resp.revision_number, resp.date, resp.cloud_count
            );
            Ok((structured, text, Some(resp.revision_id)))
        })
        .await,

        "revcraft_audit_model_health" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let (resp, _md) = crate::phase24::get_studio_model_health_audit_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize model health audit: {e}"),
                )
            })?;
            let text = format!(
                "Model health audit: score {}/100, {} placed/{} total elements, {} findings.",
                resp.health_score, resp.statistics.placed_elements, resp.statistics.total_elements, resp.findings.len()
            );
            Ok((structured, text, None))
        })(),

        "revcraft_bulk_edit_parameters" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "parameter_name",
                    "group",
                    "element_ids",
                    "category",
                    "value",
                    "sequence_prefix",
                    "start_index",
                    "pad_width",
                    "dry_run",
                ],
            )?;
            let req: crate::phase24::BulkParameterEditRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid bulk parameter edit payload: {e}"),
                    suggestion: "Provide parameter_name, element_ids or category, and value or sequence_prefix.".to_string(),
                })?;
            let resp = crate::phase24::bulk_edit_studio_parameters_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize bulk parameter edit response: {e}"),
                )
            })?;
            let text = format!(
                "Bulk edit '{}' (dry_run={}): targeted={}, applied={}, skipped={}.",
                resp.parameter_name, resp.dry_run, resp.total_targeted, resp.applied, resp.skipped
            );
            Ok((structured, text, None))
        })
        .await,

        "revcraft_create_area_plan" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "scheme_id",
                    "scheme_name",
                    "scheme_kind",
                    "scheme_description",
                    "level_id",
                    "name",
                    "number",
                    "occupancy",
                    "custom_load_factor_m2_per_person",
                    "boundary_m",
                ],
            )?;
            let req: crate::phase25::CreateAreaPlanRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid area plan payload: {e}"),
                    suggestion: "Provide level_id, name, number, occupancy, boundary_m, and scheme_id or scheme_name.".to_string(),
                })?;
            let resp = crate::phase25::create_studio_area_plan_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize area plan: {e}"))
            })?;
            let text = format!(
                "Created area '{}' (#{}) in scheme '{}': {:.2} m², {} occupants, {} min exits.",
                resp.name, resp.number, resp.scheme_name, resp.net_area_m2, resp.occupant_load, resp.min_exits_required
            );
            Ok((structured, text, None))
        })
        .await,

        "revcraft_create_assembly" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["name", "assembly_code", "member_element_ids", "estimated_mass_kg", "origin_m", "sheet_id"],
            )?;
            let req: crate::phase25::CreateAssemblyRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid assembly payload: {e}"),
                    suggestion: "Provide name, assembly_code, member_element_ids, and estimated_mass_kg.".to_string(),
                })?;
            let resp = crate::phase25::create_studio_assembly_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize assembly: {e}"))
            })?;
            let text = format!(
                "Created assembly '{}' ({}) with {} members ({:.1} kg).",
                resp.name, resp.assembly_code, resp.member_count, resp.estimated_mass_kg
            );
            Ok((structured, text, None))
        })
        .await,

        "revcraft_quantity_takeoff" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["group_by", "category"])?;
            let group_by = opt_str(tool_name, &args_obj, "group_by")?;
            let category = opt_str(tool_name, &args_obj, "category")?;
            let resp = crate::phase25::get_studio_quantity_takeoff_inner(state, group_by, category)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize quantity takeoff: {e}"))
            })?;
            let text = format!(
                "Quantity takeoff (by {}): {} elements across {} groups, {:.2} m² area, {:.2} m³ volume.",
                resp.group_by,
                resp.total_counted_elements,
                resp.groups.len(),
                resp.total_area_m2,
                resp.total_volume_m3
            );
            Ok((structured, text, None))
        })(),

        "revcraft_validate_ifc4" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase25::get_studio_ifc4_validation_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize IFC4 validation: {e}"))
            })?;
            let text = format!(
                "IFC4 ADD2 TC1 validation: {} ({} entities, {} errors, {} warnings).",
                if resp.valid { "PASS" } else { "FAIL" },
                resp.entity_count,
                resp.error_count,
                resp.warning_count
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_wall_layout" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["level_id", "height_m", "thickness_m", "type_id", "structural", "dry_run", "segments"],
            )?;
            let req: crate::phase26::CreateWallLayoutRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, format!("invalid wall layout arguments: {e}"))
            })?;
            let resp = crate::phase26::create_studio_wall_layout_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize wall layout: {e}"))
            })?;
            let first_id = resp.created_wall_ids.first().copied();
            let text = if resp.dry_run {
                format!(
                    "Wall layout preview: {} segments, total {:.2} m, closed_loop={} (no elements created).",
                    resp.segment_count, resp.total_length_m, resp.closed_loop
                )
            } else {
                format!(
                    "Created {} walls (total {:.2} m, closed_loop={}) on {}.",
                    resp.created_wall_ids.len(),
                    resp.total_length_m,
                    resp.closed_loop,
                    resp.level_name
                )
            };
            Ok((structured, text, first_id))
        })(),

        "revcraft_create_keynote_tag" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "key",
                    "text",
                    "parent_key",
                    "view_id",
                    "host_element_id",
                    "leader_x_m",
                    "leader_y_m",
                    "leader_end_x_m",
                    "leader_end_y_m",
                    "numbering",
                ],
            )?;
            let req: crate::phase26::CreateKeynoteRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, format!("invalid keynote arguments: {e}"))
            })?;
            let resp = crate::phase26::create_studio_keynote_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize keynote: {e}"))
            })?;
            let text = format!(
                "Created keynote tag #{} for CSI key '{}' on view #{}.",
                resp.tag.id, resp.entry.key, resp.tag.view_id
            );
            Ok((structured, text, Some(resp.tag.id)))
        })(),

        "revcraft_create_steel_connection" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "name",
                    "kind",
                    "primary_member_id",
                    "secondary_member_id",
                    "origin_m",
                    "bolt_grade",
                    "bolt_diameter_mm",
                    "bolt_count",
                    "plate_thickness_mm",
                    "weld_size_mm",
                    "design_shear_kn",
                    "design_tension_kn",
                ],
            )?;
            let req: crate::phase26::CreateSteelConnectionRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, format!("invalid steel connection arguments: {e}"))
                })?;
            let resp = crate::phase26::create_studio_steel_connection_inner(state, actor, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize steel connection: {e}"))
            })?;
            let text = format!(
                "Created {} connection '{}' (#{}, AISC J3.7 D/C={:.3}, {}).",
                resp.connection.kind,
                resp.connection.name,
                resp.connection.id,
                resp.connection.combined_utilization,
                if resp.connection.passes_aisc_j37 { "PASS" } else { "OVERSTRESSED" }
            );
            Ok((structured, text, Some(resp.connection.id)))
        })(),

        "revcraft_list_steel_connections" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &[])?;
            let resp = crate::phase26::get_studio_steel_connections_inner(state)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize steel connections: {e}"))
            })?;
            let text = format!(
                "Steel connections: {} total ({} pass, {} fail, max D/C {:.3}).",
                resp.connection_count, resp.passing_count, resp.failing_count, resp.max_utilization
            );
            Ok((structured, text, None))
        })(),

        "revcraft_create_custom_schedule" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "name",
                    "category",
                    "fields",
                    "filters",
                    "sort_by",
                    "itemize_every_instance",
                    "show_grand_totals",
                    "phase_id",
                ],
            )?;
            let req: crate::phase27::CreateCustomScheduleRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid custom schedule arguments: {e}"),
                    suggestion: "Pass name, category, and fields (optional filters, sort_by, itemize_every_instance, show_grand_totals, phase_id).".to_string(),
                }
            })?;
            let resp = crate::phase27::create_studio_custom_schedule_inner(state, actor, &req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let sid = resp.schedule_id;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize custom schedule: {e}"))
            })?;
            let text = format!(
                "Created custom schedule '{}' (id={}, {} rows, {} matched elements).",
                resp.name, sid, resp.rows.len(), resp.matched_element_count
            );
            Ok((structured, text, Some(sid)))
        })(),

        "revcraft_export_custom_schedule" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["schedule_id", "format"])?;
            let sid_raw = opt_u64(tool_name, &args_obj, "schedule_id")?.ok_or_else(|| McpToolError {
                code: "MISSING_REQUIRED_PARAM",
                tool: tool_name.to_string(),
                field: Some("schedule_id".to_string()),
                message: "schedule_id is required".to_string(),
                suggestion: "Pass the integer schedule_id returned by revcraft_create_custom_schedule.".to_string(),
            })?;
            let schedule_id = u32::try_from(sid_raw).map_err(|_| McpToolError {
                code: "OUT_OF_RANGE",
                tool: tool_name.to_string(),
                field: Some("schedule_id".to_string()),
                message: "schedule_id out of u32 range".to_string(),
                suggestion: "Pass a valid positive 32-bit integer schedule_id.".to_string(),
            })?;
            let fmt = opt_str(tool_name, &args_obj, "format")?.unwrap_or("csv").trim().to_ascii_lowercase();
            if fmt == "json" {
                let resp = crate::phase27::get_studio_custom_schedules_inner(state, Some(schedule_id))
                    .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                let structured = serde_json::to_value(&resp).map_err(|e| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize custom schedule: {e}"))
                })?;
                return Ok((structured, format!("Exported custom schedule {schedule_id} as JSON."), None));
            }
            let (raw, ctype) = crate::phase27::export_studio_custom_schedule_inner(state, schedule_id, &fmt)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let byte_len = raw.len();
            let (content, truncated) = truncate_utf8_chars(&raw, MAX_MCP_EXPORT_TEXT_CHARS);
            let structured = json!({
                "schedule_id": schedule_id,
                "format": fmt,
                "content_type": ctype,
                "byte_len": byte_len,
                "truncated": truncated,
                "content": content
            });
            let text = format!("Exported custom schedule {schedule_id} as {fmt} ({byte_len} bytes, truncated={truncated}).");
            Ok((structured, text, None))
        })(),

        "revcraft_create_view_template" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["name", "scale", "detail_level", "visual_style", "hidden_categories", "applied_view_ids"],
            )?;
            let req: crate::phase27::CreateViewTemplateRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid view template arguments: {e}"),
                    suggestion: "Pass name, scale (1..=10000), detail_level, and visual_style.".to_string(),
                }
            })?;
            let resp = crate::phase27::create_studio_view_template_inner(state, actor, &req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let vid = resp.template.id;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize view template: {e}"))
            })?;
            let text = format!("Created view template '{}' (id={}, 1:{}).", resp.template.name, vid, resp.template.scale);
            Ok((structured, text, Some(vid)))
        })(),

        "revcraft_configure_shared_coordinates" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "site_name",
                    "project_base_point_m",
                    "survey_point_m",
                    "shared_origin_easting_m",
                    "shared_origin_northing_m",
                    "shared_origin_elevation_m",
                    "angle_to_true_north_deg",
                    "crs_epsg",
                ],
            )?;
            let req: crate::phase27::UpdateCoordinatesRequest = serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid shared coordinates arguments: {e}"),
                    suggestion: "Pass site_name (optional shared_origin_{easting,northing,elevation}_m, project_base_point_m, survey_point_m, angle_to_true_north_deg, crs_epsg).".to_string(),
                }
            })?;
            let resp = crate::phase27::update_studio_coordinates_inner(state, actor, &req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let pbp_id = resp.coordinates.as_ref().map(|c| c.project_base_point_id);
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize coordinates: {e}"))
            })?;
            let text = format!("Configured shared coordinates for '{}'.", req.site_name);
            Ok((structured, text, pbp_id))
        })(),

        "revcraft_manage_view_filters" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["action", "name", "categories", "rules", "match_all", "overrides", "attach_template_id"],
            )?;
            let action = args_obj.get("action").and_then(Value::as_str).unwrap_or("").trim();
            match action {
                "list" => {
                    let resp = crate::phase28::get_studio_view_filters_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize view filters: {e}"))
                    })?;
                    let text = format!("Listed {} view filter(s).", resp.count);
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(map_http_err_to_mcp(
                            tool_name,
                            StatusCode::FORBIDDEN,
                            "Editor role required to create view filters".to_string(),
                        ));
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase28::CreateViewFilterRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAM_VALUE",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid view filter arguments: {e}"),
                            suggestion: "Pass action='create', name, categories, rules (optional match_all, overrides, attach_template_id)."
                                .to_string(),
                        })?;
                    let resp = crate::phase28::create_studio_view_filter_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize view filter: {e}"))
                    })?;
                    let text = format!("Created view filter '{}' (id={id}).", resp.name);
                    Ok((structured, text, Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}'"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_color_fill_schemes" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["action", "name", "category", "parameter_name", "swatches"])?;
            let action = args_obj.get("action").and_then(Value::as_str).unwrap_or("").trim();
            match action {
                "list" => {
                    let resp = crate::phase28::get_studio_color_fill_schemes_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize color fill schemes: {e}"),
                        )
                    })?;
                    let text = format!("Listed {} color fill scheme(s).", resp.count);
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(map_http_err_to_mcp(
                            tool_name,
                            StatusCode::FORBIDDEN,
                            "Editor role required to create color fill schemes".to_string(),
                        ));
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase28::CreateColorFillSchemeRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAM_VALUE",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid color fill scheme arguments: {e}"),
                            suggestion: "Pass action='create', name, category (Room|Area|MepSpace), parameter_name, and swatches."
                                .to_string(),
                        })?;
                    let resp = crate::phase28::create_studio_color_fill_scheme_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize color fill scheme: {e}"),
                        )
                    })?;
                    let text = format!("Created color fill scheme '{}' (id={id}).", resp.name);
                    Ok((structured, text, Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}'"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_model_groups" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["action", "group_type_id", "name", "member_ids", "instances"])?;
            let action = args_obj.get("action").and_then(Value::as_str).unwrap_or("").trim();
            match action {
                "list" => {
                    let resp = crate::phase28::get_studio_model_groups_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize model groups: {e}"))
                    })?;
                    let text = format!("Listed {} model group type(s) and {} instance(s).", resp.type_count, resp.instance_count);
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(map_http_err_to_mcp(
                            tool_name,
                            StatusCode::FORBIDDEN,
                            "Editor role required to create model groups".to_string(),
                        ));
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase28::CreateModelGroupRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAM_VALUE",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid model group arguments: {e}"),
                            suggestion: "Pass action='create' with either (name + member_ids) or (group_type_id + instances).".to_string(),
                        })?;
                    let resp = crate::phase28::create_studio_model_group_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.group_type_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize model group: {e}"))
                    })?;
                    let text = format!("Model group type id={id} updated ({} instance(s) placed).", resp.instance_ids.len());
                    Ok((structured, text, Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}'"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_create_2d_detailing" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "kind",
                    "view_id",
                    "name",
                    "is_masking",
                    "pattern_kind",
                    "pattern_name",
                    "foreground_color",
                    "background_opaque",
                    "outer_loop_xy_m",
                    "void_loops_xy_m",
                    "start_xy_m",
                    "end_xy_m",
                    "style",
                    "line_weight",
                    "color",
                ],
            )?;
            let req: crate::phase28::CreateDetailingRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid 2D detailing arguments: {e}"),
                    suggestion: "Pass kind='filled_region' (view_id, name, outer_loop_xy_m) or kind='detail_line' (view_id, start_xy_m, end_xy_m)."
                        .to_string(),
                })?;
            let resp = crate::phase28::create_studio_detailing_inner(state, actor, &req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let id = resp.id;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize 2D detailing: {e}"))
            })?;
            let text = format!("Created 2D detailing {} (id={id}) in view {}.", resp.kind, resp.view_id);
            Ok((structured, text, Some(id)))
        })(),

        "revcraft_manage_analytical_model" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list' or action='create'.")?;
            match action.trim() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action"])?;
                    let resp = crate::phase29::get_studio_analytical_model_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize analytical model: {e}"))
                    })?;
                    let text = format!(
                        "Analytical model: {} nodes ({} supported), {} members ({:.2} m total), {} load cases, {} loads.",
                        resp.summary.node_count,
                        resp.summary.supported_node_count,
                        resp.summary.member_count,
                        resp.summary.total_member_length_m,
                        resp.load_cases.len(),
                        resp.structural_loads.len()
                    );
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} cannot create analytical entities (requires Editor)"),
                            suggestion: "Use action='list' as Viewer or authenticate as Editor/Admin.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase29::CreateAnalyticalEntityRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid analytical entity arguments: {e}"),
                            suggestion: "Pass kind ('node'|'member'|'load_case'|'structural_load') and required fields.".to_string(),
                        })?;
                    let resp = crate::phase29::create_studio_analytical_entity_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.created_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize analytical entity: {e}"))
                    })?;
                    let text = format!("Created analytical {} (id={id}).", resp.kind);
                    Ok((structured, text, Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list' or 'create')"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_electrical_circuits" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list' or action='create'.")?;
            match action.trim() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action", "panel_name"])?;
                    let panel_name = opt_str(tool_name, &args_obj, "panel_name")?;
                    let resp = crate::phase29::get_studio_electrical_circuits_inner(state, panel_name)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize panel schedules: {e}"))
                    })?;
                    let text = format!("Listed {} electrical circuit(s) across {} panel(s).", resp.total_circuits, resp.panels.len());
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} cannot create electrical circuits (requires Editor)"),
                            suggestion: "Use action='list' as Viewer or authenticate as Editor/Admin.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase29::CreateElectricalCircuitRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid electrical circuit arguments: {e}"),
                            suggestion: "Pass panel_name, circuit_number, description, voltage_v, phases, power_factor, apparent_load_va, demand_factor, breaker_rating_a, wire_size_awg.".to_string(),
                        })?;
                    let resp = crate::phase29::create_studio_electrical_circuit_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.circuit_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize electrical circuit: {e}"))
                    })?;
                    let text = format!(
                        "Created electrical circuit id={id} on panel '{}' (demand {:.1} VA, overloaded={}).",
                        resp.panel.panel_name, resp.panel.total_demand_va, resp.panel.overloaded_circuit_count
                    );
                    Ok((structured, text, Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list' or 'create')"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_family_formulas" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list', 'evaluate', or 'create'.")?;
            match action.trim() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action"])?;
                    let resp = crate::phase29::get_studio_family_formulas_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize family formulas: {e}"))
                    })?;
                    let text = format!("Listed {} family formula(s) and {} constraint(s).", resp.formulas.len(), resp.constraints.len());
                    Ok((structured, text, None))
                }
                "evaluate" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action", "base_values"])?;
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase29::EvaluateFamilyFormulasRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: Some("base_values".to_string()),
                            message: format!("invalid base_values for formula evaluation: {e}"),
                            suggestion: "Pass base_values as an object mapping parameter names to finite numbers.".to_string(),
                        })?;
                    let resp = crate::phase29::evaluate_studio_family_formulas_inner(state, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize evaluation: {e}"))
                    })?;
                    let text = format!(
                        "Evaluated {} formula(s); all_constraints_satisfied={}.",
                        resp.evaluation_order.len(),
                        resp.all_constraints_satisfied
                    );
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} cannot create family formulas/constraints (requires Editor)"),
                            suggestion: "Use action='list' or 'evaluate' as Viewer, or authenticate as Editor/Admin.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase29::CreateFamilyFormulaOrConstraintRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid family formula/constraint arguments: {e}"),
                            suggestion: "Pass kind ('formula'|'constraint'), parameter_name, and kind-specific fields.".to_string(),
                        })?;
                    let resp = crate::phase29::create_studio_family_formula_or_constraint_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let cid = resp.constraint_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize formula/constraint: {e}"))
                    })?;
                    let text = format!("Created family {} for parameter '{}'.", resp.kind, resp.parameter_name);
                    Ok((structured, text, cid))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list', 'evaluate', or 'create')"),
                    suggestion: "Pass action='list', action='evaluate', or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_sheet_details" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list' or action='create'.")?;
            match action.trim() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action"])?;
                    let resp = crate::phase29::get_studio_sheet_details_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize sheet details: {e}"))
                    })?;
                    let text = format!(
                        "Listed {} detail component(s), {} title block(s), and {} drawing list row(s).",
                        resp.detail_components.len(),
                        resp.title_blocks.len(),
                        resp.drawing_list.rows.len()
                    );
                    Ok((structured, text, None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} cannot create detail components or title blocks (requires Editor)"),
                            suggestion: "Use action='list' as Viewer or authenticate as Editor/Admin.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase29::CreateSheetDetailRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid sheet detail arguments: {e}"),
                            suggestion: "Pass kind ('detail_component'|'title_block'), family_name, type_name, and target view_id or sheet_id.".to_string(),
                        })?;
                    let resp = crate::phase29::create_studio_sheet_detail_inner(state, actor, &req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.created_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize sheet detail: {e}"))
                    })?;
                    let text = format!("Created {} (id={id}).", resp.kind);
                    Ok((structured, text, Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list' or 'create')"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_scope_boxes" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list' or action='create'.")?.trim().to_ascii_lowercase();
            match action.as_str() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action"])?;
                    let summary = crate::phase30::get_studio_scope_boxes_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let count = summary.total_scope_boxes;
                    let structured = serde_json::to_value(&summary).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize scope boxes: {e}"))
                    })?;
                    Ok((structured, format!("Listed {count} scope box(es)."), None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} is insufficient to create scope boxes (requires Editor)"),
                            suggestion: "Use an Editor or Admin token for scope box creation.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase30::CreateScopeBoxRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid scope box arguments: {e}"),
                            suggestion: "Pass name, min_m, max_m, and optional yaw_deg/assigned_view_ids/assigned_datum_ids.".to_string(),
                        })?;
                    let resp = crate::phase30::create_studio_scope_box_inner(state, actor, req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.created_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize scope box: {e}"))
                    })?;
                    Ok((structured, format!("Created scope box (id={id})."), Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list' or 'create')"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_shared_parameters" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list' or action='create'.")?.trim().to_ascii_lowercase();
            match action.as_str() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action"])?;
                    let summary = crate::phase30::get_studio_shared_parameters_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let count = summary.definition_count;
                    let structured = serde_json::to_value(&summary).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize shared parameters: {e}"),
                        )
                    })?;
                    Ok((structured, format!("Listed {count} shared parameter definition(s)."), None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} is insufficient to mutate shared parameters (requires Editor)"),
                            suggestion: "Use an Editor or Admin token for shared parameter mutations.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase30::CreateSharedParameterRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid shared parameter arguments: {e}"),
                            suggestion: "Pass kind ('definition'|'value'|'project_info') with its required fields.".to_string(),
                        })?;
                    let resp = crate::phase30::create_studio_shared_parameter_inner(state, actor, req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.created_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize shared parameter response: {e}"),
                        )
                    })?;
                    Ok((structured, format!("Updated shared parameters ({}).", resp.kind), (id > 0).then_some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list' or 'create')"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_linked_models" => (|| {
            let action = req_str(tool_name, &args_obj, "action", "Pass action='list' or action='create'.")?.trim().to_ascii_lowercase();
            match action.as_str() {
                "list" => {
                    reject_unknown_keys(tool_name, &args_obj, &["action"])?;
                    let summary = crate::phase30::get_studio_linked_models_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let count = summary.link_count;
                    let structured = serde_json::to_value(&summary).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize linked models: {e}"))
                    })?;
                    Ok((structured, format!("Listed {count} linked model(s)."), None))
                }
                "create" => {
                    if !role_satisfies(role, Role::Editor) {
                        return Err(McpToolError {
                            code: "FORBIDDEN_ROLE",
                            tool: tool_name.to_string(),
                            field: Some("action".to_string()),
                            message: format!("role {role:?} is insufficient to create linked models (requires Editor)"),
                            suggestion: "Use an Editor or Admin token for linked model creation.".to_string(),
                        });
                    }
                    let mut payload = args_obj.clone();
                    payload.remove("action");
                    let req: crate::phase30::CreateLinkedModelRequest =
                        serde_json::from_value(Value::Object(payload)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid linked model arguments: {e}"),
                            suggestion: "Pass name, source_path, format ('rvt'|'ifc'|'dwg'), and discipline.".to_string(),
                        })?;
                    let resp = crate::phase30::create_studio_linked_model_inner(state, actor, req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let id = resp.created_id;
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize linked model: {e}"))
                    })?;
                    Ok((structured, format!("Created linked model (id={id})."), Some(id)))
                }
                other => Err(McpToolError {
                    code: "INVALID_PARAM_VALUE",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{other}' (expected 'list' or 'create')"),
                    suggestion: "Pass action='list' or action='create'.".to_string(),
                }),
            }
        })(),

        "revcraft_audit_building_code" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["strict_metric_815mm", "include_sarif"])?;
            let req: crate::phase30::CodeComplianceAuditRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid building code audit arguments: {e}"),
                    suggestion: "Pass optional booleans strict_metric_815mm and include_sarif.".to_string(),
                })?;
            let resp = crate::phase30::run_studio_code_compliance_inner(state, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let passed = resp.report.passed_count;
            let failed = resp.report.failed_errors;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize code compliance report: {e}"),
                )
            })?;
            Ok((structured, format!("Building code audit complete: {passed} passed, {failed} error(s)."), None))
        })(),

        "revcraft_manage_phase_filters" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "action",
                    "active_phase",
                    "filter_name",
                    "kind",
                    "name",
                    "new_display",
                    "existing_display",
                    "demolished_display",
                    "temporary_display",
                    "element_id",
                    "phase_created",
                    "phase_demolished",
                ],
            )?;
            let action = args_obj.get("action").and_then(Value::as_str).unwrap_or("").trim();
            match action {
                "list" => {
                    let active_phase = args_obj.get("active_phase").and_then(Value::as_str);
                    let filter_name = args_obj.get("filter_name").and_then(Value::as_str);
                    let summary = crate::phase31::get_studio_phase_filters_inner(state, active_phase, filter_name)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let msg = format!(
                        "Phase '{}' ({}): {} filter(s), {} new, {} existing, {} demolished.",
                        summary.active_phase,
                        summary.active_filter_name,
                        summary.total_filters,
                        summary.new_count,
                        summary.existing_count,
                        summary.demolished_count
                    );
                    let structured = serde_json::to_value(&summary).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize phase filter summary: {e}"),
                        )
                    })?;
                    Ok((structured, msg, None))
                }
                "create" => {
                    let mut req_obj = args_obj.clone();
                    req_obj.remove("action");
                    req_obj.remove("active_phase");
                    req_obj.remove("filter_name");
                    let req: crate::phase31::CreatePhaseFilterRequest =
                        serde_json::from_value(Value::Object(req_obj)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid phase filter create arguments: {e}"),
                            suggestion: "Pass kind ('filter' or 'assign') with required fields.".to_string(),
                        })?;
                    let resp = crate::phase31::create_studio_phase_filter_inner(state, actor, req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let created_id = resp.created_id;
                    let msg = resp.message.clone();
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize phase filter response: {e}"),
                        )
                    })?;
                    Ok((structured, msg, Some(created_id)))
                }
                _ => Err(McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{action}' (expected 'list' or 'create')"),
                    suggestion: "Pass action: 'list' or 'create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_materials" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "action",
                    "kind",
                    "name",
                    "target",
                    "angle_deg",
                    "line_spacing_mm",
                    "crosshatch_angle_deg",
                    "material_class",
                    "thermal_conductivity_w_mk",
                    "density_kg_m3",
                    "specific_heat_j_kgk",
                    "youngs_modulus_gpa",
                    "embodied_carbon_kgco2e_per_kg",
                    "appearance_hex",
                    "surface_pattern_id",
                    "cut_pattern_id",
                    "element_id",
                    "material_id",
                ],
            )?;
            let action = args_obj.get("action").and_then(Value::as_str).unwrap_or("").trim();
            match action {
                "list" => {
                    let summary = crate::phase31::get_studio_materials_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let msg = format!(
                        "{} material(s), {} fill pattern(s), {} assigned element(s), {:.1} kgCO2e (gross AABB est).",
                        summary.total_materials,
                        summary.total_fill_patterns,
                        summary.assigned_element_count,
                        summary.gross_bbox_embodied_carbon_kgco2e_est
                    );
                    let structured = serde_json::to_value(&summary).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize materials summary: {e}"),
                        )
                    })?;
                    Ok((structured, msg, None))
                }
                "create" => {
                    let mut req_obj = args_obj.clone();
                    req_obj.remove("action");
                    let req: crate::phase31::CreateMaterialRequest =
                        serde_json::from_value(Value::Object(req_obj)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid material arguments: {e}"),
                            suggestion: "Pass kind ('material', 'fill_pattern', or 'assign') with required fields.".to_string(),
                        })?;
                    let resp = crate::phase31::create_studio_material_inner(state, actor, req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let created_id = resp.created_id;
                    let msg = resp.message.clone();
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize material response: {e}"),
                        )
                    })?;
                    Ok((structured, msg, Some(created_id)))
                }
                _ => Err(McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{action}' (expected 'list' or 'create')"),
                    suggestion: "Pass action: 'list' or 'create'.".to_string(),
                }),
            }
        })(),

        "revcraft_manage_model_warnings" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["action", "warning_key", "status", "resolution_note"])?;
            let action = args_obj.get("action").and_then(Value::as_str).unwrap_or("").trim();
            match action {
                "list" => {
                    let summary = crate::phase31::get_studio_model_warnings_inner(state)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let msg = format!(
                        "{} model warning(s): {} unresolved, {} acknowledged, {} resolved.",
                        summary.total_warnings, summary.unresolved_count, summary.acknowledged_count, summary.resolved_count
                    );
                    let structured = serde_json::to_value(&summary).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize model warnings summary: {e}"),
                        )
                    })?;
                    Ok((structured, msg, None))
                }
                "update" => {
                    let mut req_obj = args_obj.clone();
                    req_obj.remove("action");
                    let req: crate::phase31::UpdateModelWarningRequest =
                        serde_json::from_value(Value::Object(req_obj)).map_err(|e| McpToolError {
                            code: "INVALID_PARAMS",
                            tool: tool_name.to_string(),
                            field: None,
                            message: format!("invalid model warning update arguments: {e}"),
                            suggestion: "Pass warning_key, status ('unresolved'|'acknowledged'|'resolved'), and optional resolution_note.".to_string(),
                        })?;
                    let resp = crate::phase31::update_studio_model_warning_inner(state, actor, req)
                        .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
                    let msg = format!("Updated warning '{}'.", resp.warning_key);
                    let structured = serde_json::to_value(&resp).map_err(|e| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed to serialize model warning update response: {e}"),
                        )
                    })?;
                    Ok((structured, msg, None))
                }
                _ => Err(McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: Some("action".to_string()),
                    message: format!("unsupported action '{action}' (expected 'list' or 'update')"),
                    suggestion: "Pass action: 'list' or 'update'.".to_string(),
                }),
            }
        })(),

        "revcraft_run_structural_code_check" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["design_code", "include_markdown"])?;
            let req: crate::phase31::StructuralCodeCheckRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid structural code check arguments: {e}"),
                    suggestion: "Pass optional design_code ('ec2'|'aci318'|'both') and include_markdown.".to_string(),
                })?;
            let resp = crate::phase31::run_studio_structural_code_check_inner(state, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let passed = resp.report.total_pass;
            let failed = resp.report.total_fail;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize structural code check report: {e}"),
                )
            })?;
            Ok((structured, format!("Structural code check complete: {passed} passed, {failed} failed."), None))
        })(),

        "revcraft_solve_mep_network" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "mode",
                    "reservoir_head_m",
                    "target_friction_pa_m",
                    "pipe_network",
                    "duct_segments",
                    "duct_options",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase32::MepNetworkSolveRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid MEP network arguments: {e}"),
                    suggestion: "Pass mode ('model'|'custom') and optional reservoir_head_m, pipe_network, or duct_segments.".to_string(),
                })?;
            let resp = crate::phase32::solve_studio_mep_network_inner(state, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let mode = resp.mode.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize MEP network report: {e}"),
                )
            })?;
            Ok((structured, format!("MEP network analysis complete (mode={mode})."), None))
        })(),

        "revcraft_run_4d_evm_schedule" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["project_name", "cci", "activities", "dependencies", "data_date", "progress", "include_markdown"],
            )?;
            let req: crate::phase32::ScheduleEvmRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid 4D/5D EVM schedule arguments: {e}"),
                    suggestion: "Pass optional cci, activities/dependencies, data_date, and progress.".to_string(),
                })?;
            let resp = crate::phase32::run_studio_4d_evm_schedule_inner(state, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let dur = resp.report.project_duration_days;
            let n_act = resp.report.activities.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize 4D/5D EVM report: {e}"),
                )
            })?;
            Ok((structured, format!("4D/5D schedule complete: {n_act} activities, duration {dur:.1} days."), None))
        })(),

        "revcraft_run_structural_fea" => (|| {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "saf_snap_tol_m",
                    "saf_support_type",
                    "beam_udl_kn_m",
                    "self_weight_factor",
                    "slab_pressure_kpa",
                    "nodal_loads",
                    "p_delta",
                    "p_delta_max_iters",
                    "p_delta_tol",
                    "modal_modes",
                    "lateral_x_kn",
                    "story_drift_limit",
                    "element_ids",
                    "include_surface_members",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase32::StructuralFeaRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid structural FEA arguments: {e}"),
                    suggestion: "Pass optional saf_snap_tol_m, saf_support_type, beam_udl_kn_m, p_delta, modal_modes.".to_string(),
                })?;
            let resp = crate::phase32::run_studio_structural_fea_inner(state, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n_mem = resp.report.members.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize structural FEA report: {e}"),
                )
            })?;
            Ok((structured, format!("3D structural FEA complete across {n_mem} members."), None))
        })(),

        "revcraft_run_bem_daylight" => (|| {
            reject_unknown_keys(tool_name, &args_obj, &["preset", "daylight_rooms", "include_markdown"])?;
            let req: crate::phase32::BemDaylightRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid BEM/daylight arguments: {e}"),
                    suggestion: "Pass optional preset ('nycecc_2020_zone4a'|'ashrae_90_1_zone4a') and daylight_rooms.".to_string(),
                })?;
            let resp = crate::phase32::run_studio_bem_daylight_inner(state, req)
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let eui = resp.report.site_eui_kwh_m2_yr;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize BEM/daylight report: {e}"),
                )
            })?;
            Ok((structured, format!("ISO 13790 BEM & daylight analysis complete: site EUI {eui:.1} kWh/m2/yr."), None))
        })(),

        "revcraft_analyze_point_cloud" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "format",
                    "ascii_xyz",
                    "las_base64",
                    "seed",
                    "voxel_size_m",
                    "dist_threshold_m",
                    "iterations",
                    "min_inliers",
                    "max_planes",
                    "tolerance_mm",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase33::PointCloudAnalyzeRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid point cloud arguments: {e}"),
                    suggestion: "Pass ascii_xyz or las_base64 with optional RANSAC parameters.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase33::analyze_studio_pointcloud_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "point cloud task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let planes = resp.report.planes.len();
            let loa = resp.report.usibd_loa.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize point cloud report: {e}"),
                )
            })?;
            Ok((structured, format!("Point cloud Scan-to-BIM complete: {planes} planes extracted ({loa})."), None))
        })
        .await,

        "revcraft_analyze_room_acoustics" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "mode",
                    "use_type",
                    "background_noise_dba",
                    "speech_level_dba",
                    "ceiling_material",
                    "wall_material",
                    "floor_material",
                    "allow_baseline_fallback",
                    "rooms",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase33::RoomAcousticsRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid room acoustics arguments: {e}"),
                    suggestion: "Pass optional use_type, mode ('model'|'custom'), and custom rooms array.".to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase33::analyze_studio_room_acoustics_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "room acoustics task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n_rooms = resp.rooms.len();
            let ok_rooms = resp.compliant_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize room acoustics report: {e}"),
                )
            })?;
            Ok((structured, format!("Room acoustics RT60/STI complete: {ok_rooms}/{n_rooms} rooms compliant."), None))
        })
        .await,

        "revcraft_generate_rebar_bbs" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["rounding_mode", "strict_bs8666", "element_ids", "include_csv", "include_markdown"],
            )?;
            let req: crate::phase33::RebarBbsRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid rebar BBS arguments: {e}"),
                    suggestion: "Pass optional rounding_mode ('ceil25'|'nearest25'), strict_bs8666, element_ids, include_csv.".to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase33::generate_studio_rebar_bbs_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "rebar BBS task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let rows = resp.row_count;
            let kg = resp.total_mass_kg;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize rebar BBS report: {e}"),
                )
            })?;
            Ok((structured, format!("BS 8666:2020 rebar BBS complete: {rows} rows, {kg:.1} kg total steel."), None))
        })
        .await,

        "revcraft_export_saf_xlsx" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "saf_snap_tol_m",
                    "saf_support_type",
                    "element_ids",
                    "include_surface_members",
                    "include_xlsx_base64",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase33::SafExportRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid SAF export arguments: {e}"),
                    suggestion: "Pass optional saf_snap_tol_m, saf_support_type, element_ids, include_xlsx_base64.".to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase33::export_studio_saf_xlsx_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "SAF export task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let nodes = resp.node_count;
            let bytes = resp.xlsx_byte_len;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize SAF export report: {e}"),
                )
            })?;
            Ok((structured, format!("SAF v2.1.0 8-sheet XLSX export complete: {nodes} nodes, {bytes} bytes."), None))
        })
        .await,

        "revcraft_analyze_iso6946_thermal" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["assembly_name", "element_type", "heat_flow", "layers", "include_markdown"],
            )?;
            let req: crate::phase34::Iso6946ThermalRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid ISO 6946 thermal arguments: {e}"),
                    suggestion: "Pass assembly_name, layers[{name, thickness_m, conductivity_w_mk|r_value_m2kw}], and optional element_type/heat_flow.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase34::analyze_studio_iso6946_thermal_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "ISO 6946 thermal task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let u = resp.report.u_value_w_m2k;
            let ok = resp.nycecc_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize ISO 6946 report: {e}"),
                )
            })?;
            Ok((structured, format!("ISO 6946 thermal analysis complete: U={u:.3} W/(m2*K), NYCECC compliant={ok}."), None))
        })
        .await,

        "revcraft_generate_hlr_section" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["preset", "sheet_size", "show_hidden", "include_svg", "include_pdf_base64"],
            )?;
            let req: crate::phase34::HlrSectionRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid HLR section arguments: {e}"),
                    suggestion: "Pass optional preset (north|south|east|west|section-aa), sheet_size (ansi-d|arch-d|a1|a3), show_hidden, include_svg, include_pdf_base64.".to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase34::generate_studio_hlr_section_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "HLR section task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let preset = resp.preset.clone();
            let pdf_len = resp.pdf_byte_len;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize HLR section report: {e}"),
                )
            })?;
            Ok((structured, format!("ISO 128 HLR {preset} generated ({pdf_len} B PDF)."), None))
        })
        .await,

        "revcraft_generate_ifc43_alignment" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "name",
                    "crs_epsg",
                    "eastings",
                    "northings",
                    "orthogonal_height",
                    "start_station_m",
                    "start_azimuth_rad",
                    "sample_interval_m",
                    "horizontal_segments",
                    "vertical_segments",
                    "linear_placements",
                    "include_ifc43_step",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase34::Ifc43AlignmentRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid IFC4X3 alignment arguments: {e}"),
                    suggestion: "Pass name and horizontal_segments[{kind, length_m, ...}] with optional vertical_segments, linear_placements, include_ifc43_step.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase34::generate_studio_ifc43_alignment_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC4X3 alignment task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let len = resp.total_length_m;
            let n_st = resp.stations.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC4X3 alignment report: {e}"),
                )
            })?;
            Ok((structured, format!("IFC4X3 alignment complete: {len:.2} m, {n_st} sampled stations."), None))
        })
        .await,

        "revcraft_analyze_parametric_solids" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "kind",
                    "preset",
                    "length_m",
                    "depth_d_m",
                    "flange_width_bf_m",
                    "flange_thickness_tf_m",
                    "web_thickness_tw_m",
                    "span_u_m",
                    "slant_v_m",
                    "slope_deg",
                    "max_spacing_u_m",
                    "max_spacing_v_m",
                    "topology",
                    "width_m",
                    "story_heights_m",
                    "max_riser_m",
                    "tread_depth_m",
                    "include_railings",
                ],
            )?;
            let req: crate::phase34::ParametricSolidsRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid parametric solids arguments: {e}"),
                    suggestion: "Pass kind ('w_shape'|'sloped_glazing'|'multi_story_stair') and its geometry parameters.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase34::analyze_studio_parametric_solids_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "parametric solids task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let kind = resp.kind.clone();
            let tris = resp.triangle_count;
            let wt = resp.watertight;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize parametric solids report: {e}"),
                )
            })?;
            Ok((structured, format!("Parametric solid ({kind}) complete: {tris} triangles, watertight={wt}."), None))
        })
        .await,

        "revcraft_analyze_curved_wall" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "kind",
                    "start",
                    "end",
                    "mid",
                    "bulge",
                    "c1",
                    "c2",
                    "thickness_m",
                    "base_z_m",
                    "height_m",
                    "max_chord_err_m",
                    "openings",
                    "include_footprint",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase35::CurvedWallRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid curved wall arguments: {e}"),
                    suggestion: "Pass kind ('line'|'arc'|'arc_bulge'|'cubic_bezier'), start, end, thickness_m, height_m, and curve params."
                        .to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase35::analyze_studio_curved_wall_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "curved wall task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let kind = resp.kind.clone();
            let len = resp.centerline_length_m;
            let wt = resp.watertight;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize curved wall report: {e}"))
            })?;
            Ok((structured, format!("Curved wall ({kind}) analyzed: length={len:.3}m, watertight={wt}."), None))
        })
        .await,

        "revcraft_solve_wall_joins" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "mode",
                    "walls",
                    "snap_radius_m",
                    "max_miter_ratio",
                    "min_miter_angle_deg",
                    "include_polygons",
                    "include_markdown",
                ],
            )?;
            let req: crate::phase35::WallJoinsRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid wall joins arguments: {e}"),
                    suggestion: "Pass mode ('model'|'custom') and optional walls/snap_radius_m/max_miter_ratio/min_miter_angle_deg."
                        .to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase35::solve_studio_wall_joins_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "wall joins task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let wc = resp.wall_count;
            let ml = resp.summary.miter_l_count;
            let tt = resp.summary.trim_t_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize wall joins report: {e}"))
            })?;
            Ok((structured, format!("Wall joins solved for {wc} walls ({ml} miter L, {tt} trim T)."), None))
        })
        .await,

        "revcraft_generate_sheet_svg" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["level_filter", "include_svg"])?;
            let req: crate::phase35::SheetSvgRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid sheet svg arguments: {e}"),
                    suggestion: "Pass optional level_filter (string) and include_svg (boolean).".to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase35::generate_studio_sheet_svg_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "sheet svg task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let walls = resp.wall_count;
            let bytes = resp.svg_bytes;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize sheet svg report: {e}"))
            })?;
            Ok((structured, format!("Architectural floor plan SVG generated ({walls} walls, {bytes} bytes)."), None))
        })
        .await,

        "revcraft_inspect_rvt_forensics" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["source", "rvt_base64", "include_stream_list", "include_markdown"])?;
            let req: crate::phase35::RvtForensicsRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid rvt forensics arguments: {e}"),
                    suggestion: "Pass source ('model'|'rvt_base64'), optional rvt_base64, include_stream_list, include_markdown."
                        .to_string(),
                })?;
            let st_owned = state.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase35::inspect_studio_rvt_forensics_inner(&st_owned, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "rvt forensics task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let sc = resp.stream_count;
            let fb = resp.file_bytes;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize rvt forensics report: {e}"))
            })?;
            Ok((structured, format!("RVT forensics complete: {fb} bytes, {sc} OLE2 streams inspected."), None))
        })
        .await,

        "revcraft_generate_rebar_cage" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["p0", "p1", "width_b", "height_h", "clear_cover_c", "long_bar_dia", "stirrup_dia", "nx", "ny", "stirrup_spacing"],
            )?;
            let req: crate::phase36::RebarCageRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid rebar cage arguments: {e}"),
                    suggestion: "Pass p0, p1, width_b, height_h, and optional cover/bar/stirrup parameters.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase36::generate_studio_rebar_cage_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "rebar cage task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let bars = resp.longitudinal_bar_count;
            let stirrups = resp.stirrup_count;
            let mass = resp.total_steel_mass_kg;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize rebar cage: {e}"))
            })?;
            Ok((structured, format!("Rebar cage generated: {bars} longitudinal bars, {stirrups} stirrups, {mass:.1} kg steel."), None))
        })
        .await,

        "revcraft_check_obb_clash" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["elements", "clearance_m", "include_clear_pairs"])?;
            let req: crate::phase36::ObbClashRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid OBB clash arguments: {e}"),
                    suggestion: "Pass elements (2..=64 items with id, kind='aabb'|'segment'), optional clearance_m, include_clear_pairs."
                        .to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase36::check_studio_obb_clash_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "OBB clash task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let hc = resp.hard_clash_count;
            let cc = resp.clearance_clash_count;
            let pairs = resp.pairs_checked;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize OBB clash report: {e}"))
            })?;
            Ok((structured, format!("OBB SAT clash check: {pairs} pairs checked, {hc} hard clashes, {cc} clearance clashes."), None))
        })
        .await,

        "revcraft_size_mep_segment" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "section_kind",
                    "diameter_m",
                    "width_m",
                    "height_m",
                    "flow_m3_s",
                    "fluid",
                    "roughness_m",
                    "max_velocity_m_s",
                    "max_dp_pa_per_m",
                    "length_m",
                ],
            )?;
            let req: crate::phase36::MepSizeSegmentRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid MEP sizing arguments: {e}"),
                    suggestion: "Pass section_kind ('round'|'rectangular'), dimensions, flow_m3_s, and optional fluid/limits.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase36::size_studio_mep_segment_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "MEP sizing task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let v = resp.velocity_m_s;
            let dp = resp.pressure_drop_pa_per_m;
            let ok = resp.compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize MEP sizing report: {e}"))
            })?;
            Ok((structured, format!("MEP segment sized: v={v:.2} m/s, dp={dp:.3} Pa/m, compliant={ok}."), None))
        })
        .await,

        "revcraft_compute_csi_qto" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["cci", "include_csv", "include_markdown"])?;
            let req: crate::phase36::CsiQtoRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid CSI QTO arguments: {e}"),
                    suggestion: "Pass optional cci (0.1..=10.0), include_csv, include_markdown.".to_string(),
                })?;
            let writer_snapshot = state.writer.read().map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("model lock poisoned: {e}"))
            })?.clone();
            let resp = tokio::task::spawn_blocking(move || crate::phase36::compute_studio_csi_qto_inner(writer_snapshot, req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "CSI QTO task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let divs = resp.division_count;
            let total = resp.direct_total_usd;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize CSI QTO report: {e}"))
            })?;
            Ok((structured, format!("CSI QTO complete: {divs} divisions, ${total:.2} direct total USD."), None))
        })
        .await,

        "revcraft_solve_family_formulas" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["values", "formulas", "eval_expr"])?;
            let req: crate::phase37::SolveFormulasRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid formula solver arguments: {e}"),
                    suggestion: "Pass optional values map, formulas map, and/or eval_expr string.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase37::solve_studio_family_formulas_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "formula solver task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let f_cnt = resp.formula_count;
            let r_cnt = resp.resolved_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize formula solver response: {e}"),
                )
            })?;
            Ok((structured, format!("Solved {f_cnt} formulas ({r_cnt} total resolved parameters)."), None))
        })
        .await,

        "revcraft_extract_saf_model" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["snap_tol_m", "support_type", "include_csv_bundle", "include_markdown"],
            )?;
            let req: crate::phase37::ExtractSafModelRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid SAF extraction arguments: {e}"),
                    suggestion: "Pass optional snap_tol_m (0.001..=0.50), support_type (Pinned|Rigid|Roller), include_csv_bundle, include_markdown.".to_string(),
                })?;
            let writer_snapshot = state
                .writer
                .read()
                .map_err(|e| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("model lock poisoned: {e}"))
                })?
                .clone();
            let resp =
                tokio::task::spawn_blocking(move || crate::phase37::extract_studio_saf_model_inner(writer_snapshot, req))
                    .await
                    .map_err(|_| {
                        map_http_err_to_mcp(
                            tool_name,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "SAF extraction task panicked".to_string(),
                        )
                    })?
                    .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let nodes = resp.node_count;
            let curves = resp.curve_member_count;
            let surfaces = resp.surface_member_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize SAF model response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("SAF v2.1.0 extracted: {nodes} nodes, {curves} curve members, {surfaces} surface members."),
                None,
            ))
        })
        .await,

        "revcraft_analyze_polygon_2d" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["vertices", "query_points", "extrude_height_m", "base_z_m"],
            )?;
            let req: crate::phase37::PolygonAnalysisRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid polygon analysis arguments: {e}"),
                    suggestion: "Pass vertices (3..=256 [x, y] pairs) and optional query_points, extrude_height_m, base_z_m.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase37::analyze_studio_polygon_2d_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "polygon analysis task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let area = resp.area_m2;
            let winding = resp.winding.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize polygon analysis response: {e}"),
                )
            })?;
            Ok((structured, format!("Polygon analyzed: area {area:.3} m2 ({winding})."), None))
        })
        .await,

        "revcraft_transform_map_coordinates" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "direction",
                    "crs_name",
                    "eastings",
                    "northings",
                    "orthogonal_height",
                    "x_axis_abscissa",
                    "x_axis_ordinate",
                    "scale",
                    "points",
                ],
            )?;
            let req: crate::phase37::MapConversionRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid map conversion arguments: {e}"),
                    suggestion: "Pass direction (local_to_map|map_to_local), points (1..=256 [x, y, z] triples), and optional CRS/Helmert parameters.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase37::transform_studio_map_coordinates_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "map conversion task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let cnt = resp.point_count;
            let crs = resp.crs_name.clone();
            let dir = resp.direction.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize map conversion response: {e}"),
                )
            })?;
            Ok((structured, format!("Transformed {cnt} coordinates ({dir}, {crs})."), None))
        })
        .await,

        "revcraft_design_rc_member" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "member_kind",
                    "design_code",
                    "id",
                    "b_mm",
                    "h_mm",
                    "span_mm",
                    "height_mm",
                    "cover_mm",
                    "f_ck_mpa",
                    "f_yk_mpa",
                    "main_bar_dia_mm",
                    "main_bar_count",
                    "stirrup_dia_mm",
                    "stirrup_legs",
                    "stirrup_spacing_mm",
                    "m_ed_knm",
                    "v_ed_kn",
                ],
            )?;
            let req: crate::phase38::DesignRcMemberRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid RC member design arguments: {e}"),
                    suggestion: "Pass member_kind ('beam'|'column') and valid section/rebar dimensions.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase38::design_studio_rc_member_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "RC member design task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let id = resp.id.clone();
            let kind = resp.member_kind.clone();
            let pass = resp.overall_pass;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize RC member design response: {e}"),
                )
            })?;
            Ok((structured, format!("Designed RC {kind} '{id}' (overall_pass={pass})."), None))
        })
        .await,

        "revcraft_calculate_rebar_shape" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "member",
                    "bar_mark",
                    "steel_grade",
                    "bar_dia_mm",
                    "no_of_members",
                    "no_in_each",
                    "shape_code",
                    "a_mm",
                    "b_mm",
                    "c_mm",
                    "d_mm",
                    "e_mm",
                    "r_override_mm",
                    "custom_length_mm",
                    "seismic_hook_ext_mm",
                    "rounding",
                    "strict_bs8666",
                ],
            )?;
            let req: crate::phase38::CalculateRebarShapeRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| McpToolError {
                    code: "INVALID_PARAMS",
                    tool: tool_name.to_string(),
                    field: None,
                    message: format!("invalid rebar shape arguments: {e}"),
                    suggestion: "Pass bar_dia_mm, shape_code, a_mm, and required shape leg dimensions.".to_string(),
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase38::calculate_studio_rebar_shape_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "rebar shape calculation task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let shape_code = resp.row.shape_code.clone();
            let cut_mm = resp.row.cut_length_mm;
            let mass_kg = resp.row.total_mass_kg;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize rebar shape response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Calculated BS 8666 shape {shape_code}: cut_length={cut_mm:.0} mm, total_mass={mass_kg:.2} kg."),
                None,
            ))
        })
        .await,

        "revcraft_calculate_pipe_headloss" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["segments"])?;
            let req: crate::phase38::PipeHeadlossRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    let msg = e.to_string();
                    let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
                    McpToolError {
                        code,
                        tool: tool_name.to_string(),
                        field: Some("segments".to_string()),
                        message: format!("invalid pipe headloss arguments: {msg}"),
                        suggestion: "Pass segments array (1..=64) with id, flow_l_s, length_m, and diameter_mm.".to_string(),
                    }
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase38::calculate_studio_pipe_headloss_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "pipe headloss calculation task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let segs = resp.segment_count;
            let hl = resp.total_headloss_m;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize pipe headloss response: {e}"),
                )
            })?;
            Ok((structured, format!("Computed hydraulic headloss across {segs} pipe segment(s): total={hl:.4} m."), None))
        })
        .await,

        "revcraft_analyze_envelope_transfer" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "preset",
                    "floor_area_m2",
                    "volume_m3",
                    "roof",
                    "ground_floor",
                    "net_walls",
                    "glazing",
                    "bridges",
                    "ach_mech",
                    "eta_hr",
                    "ach_inf",
                    "c_m_j_k",
                ],
            )?;
            let req: crate::phase38::EnvelopeTransferRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    let msg = e.to_string();
                    let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
                    McpToolError {
                        code,
                        tool: tool_name.to_string(),
                        field: None,
                        message: format!("invalid envelope transfer arguments: {msg}"),
                        suggestion: "Pass floor_area_m2, volume_m3, roof, ground_floor, net_walls, glazing, and optional bridges/ACH."
                            .to_string(),
                    }
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase38::analyze_studio_envelope_transfer_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "envelope transfer analysis task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let h_tot = resp.h_tot_w_k;
            let pass = resp.compliance.all_pass;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize envelope transfer response: {e}"),
                )
            })?;
            Ok((structured, format!("Analyzed envelope heat transfer: H_tot={h_tot:.2} W/K, compliance_pass={pass}."), None))
        })
        .await,

        "revcraft_downsample_point_cloud" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["voxel_size_m", "points", "ascii_xyz"])?;
            let req: crate::phase39::DownsamplePointCloudRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    let msg = e.to_string();
                    let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
                    McpToolError {
                        code,
                        tool: tool_name.to_string(),
                        field: None,
                        message: format!("invalid point cloud downsample arguments: {msg}"),
                        suggestion: "Pass voxel_size_m and either points ([[x,y,z], ...]) or ascii_xyz text.".to_string(),
                    }
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase39::downsample_studio_point_cloud_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "point cloud downsample task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let in_n = resp.input_point_count;
            let out_n = resp.output_point_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize point cloud downsample response: {e}"),
                )
            })?;
            Ok((structured, format!("Downsampled point cloud from {in_n} to {out_n} voxel centroids."), None))
        })
        .await,

        "revcraft_simulate_monthly_energy" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "climate_preset",
                    "floor_area_m2",
                    "volume_m3",
                    "roof",
                    "ground_floor",
                    "net_walls",
                    "glazing",
                    "bridges",
                    "ach_mech",
                    "eta_hr",
                    "ach_inf",
                    "c_m_j_k",
                    "phi_int_w_m2",
                    "t_set_heat_c",
                    "t_set_cool_c",
                    "cop_heat",
                    "cop_cool",
                    "months",
                ],
            )?;
            let req: crate::phase39::MonthlyEnergyRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    let msg = e.to_string();
                    let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
                    McpToolError {
                        code,
                        tool: tool_name.to_string(),
                        field: None,
                        message: format!("invalid monthly energy simulation arguments: {msg}"),
                        suggestion: "Pass floor_area_m2, volume_m3, roof, ground_floor, net_walls, glazing, and optional climate_preset or months."
                            .to_string(),
                    }
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase39::simulate_studio_monthly_energy_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "monthly energy simulation task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n_months = resp.months.len();
            let eui = resp.eui_kwh_m2_yr;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize monthly energy response: {e}"),
                )
            })?;
            Ok((structured, format!("Simulated {n_months} months of EN ISO 52016 energy demand: EUI={eui:.2} kWh/m2·yr."), None))
        })
        .await,

        "revcraft_calculate_duct_equivalence" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["ducts"])?;
            let req: crate::phase39::DuctEquivalenceRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    let msg = e.to_string();
                    let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
                    McpToolError {
                        code,
                        tool: tool_name.to_string(),
                        field: None,
                        message: format!("invalid duct equivalence arguments: {msg}"),
                        suggestion: "Pass ducts[{id, width_mm, height_mm, airflow_m3_s?}].".to_string(),
                    }
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase39::calculate_studio_duct_equivalence_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "duct equivalence calculation task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let count = resp.duct_count;
            let all_ok = resp.all_aspect_ratios_ok;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize duct equivalence response: {e}"),
                )
            })?;
            Ok((structured, format!("Calculated Huebscher equivalence for {count} ducts (all_aspect_ratios_ok={all_ok})."), None))
        })
        .await,

        "revcraft_resolve_arc_3pt" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["start", "mid", "end", "thickness_m", "max_chord_err_m"])?;
            let req: crate::phase39::ResolveArc3PtRequest =
                serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
                    let msg = e.to_string();
                    let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
                    McpToolError {
                        code,
                        tool: tool_name.to_string(),
                        field: None,
                        message: format!("invalid 3-point arc arguments: {msg}"),
                        suggestion: "Pass non-collinear start, mid, end [x,y] points and optional thickness_m/max_chord_err_m."
                            .to_string(),
                    }
                })?;
            let resp = tokio::task::spawn_blocking(move || crate::phase39::resolve_studio_arc_3pt_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "3-point arc resolution task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let r = resp.radius_m;
            let sweep = resp.sweep_deg;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize 3-point arc response: {e}"),
                )
            })?;
            Ok((structured, format!("Resolved 3-point arc: radius={r:.3} m, sweep={sweep:.2} deg."), None))
        })
        .await,

        "revcraft_generate_ifc_guid" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["doc_guid", "items", "validate_guids"])?;
            let req: crate::phase40::GenerateIfcGuidRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC GUID",
                "Pass items (with doc_guid) and/or validate_guids (omit doc_guid if items is empty).",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase40::generate_studio_ifc_guid_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC GUID task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let gen_n = resp.generated.len();
            let val_n = resp.validations.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC GUID response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {gen_n} IFC GlobalId(s) and validated {val_n} candidate(s)."), None))
        })
        .await,

        "revcraft_compute_grid_stations" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["span_m", "layout", "count", "spacing_m"])?;
            let req: crate::phase40::ComputeGridStationsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "grid stations",
                "Pass span_m, layout ('fixed_number' with count only, or 'maximum_spacing'/'fixed_distance' with spacing_m only).",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase40::compute_studio_grid_stations_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "grid stations task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let bays = resp.bay_count;
            let layout = resp.layout.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize grid stations response: {e}"),
                )
            })?;
            Ok((structured, format!("Computed {bays} parametric grid bay(s) using {layout} layout."), None))
        })
        .await,

        "revcraft_analyze_mep_topology" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["system_id", "name", "member_ids", "edges"])?;
            let req: crate::phase40::AnalyzeMepTopologyRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP topology",
                "Pass system_id, name, unique member_ids, and simple undirected edges connecting listed members.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase40::analyze_studio_mep_topology_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "MEP topology task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let comps = resp.connected_components;
            let cyc = resp.has_cycle;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize MEP topology response: {e}"),
                )
            })?;
            Ok((structured, format!("Analyzed MEP topology: components={comps}, has_cycle={cyc}."), None))
        })
        .await,

        "revcraft_compute_dimension_chain" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["direction", "points_m", "eq_tolerance_m"])?;
            let req: crate::phase40::ComputeDimensionChainRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "dimension chain",
                "Pass non-zero direction [dx,dy,dz] and 2..=128 3D points_m advancing strictly monotonically along direction.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase40::compute_studio_dimension_chain_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "dimension chain task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let segs = resp.segment_count;
            let tot = resp.total_length_m;
            let eq = resp.is_equal_spacing;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize dimension chain response: {e}"),
                )
            })?;
            Ok((structured, format!("Computed {segs} chain dimension segment(s): total={tot:.3} m, EQ={eq}."), None))
        })
        .await,

        "revcraft_calculate_daylight_factor" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["rooms"])?;
            let req: crate::phase41::DaylightFactorRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "daylight factor",
                "Pass 1..=64 rooms with room_name, width_m, depth_m, height_m, and optional windows.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase41::calculate_studio_daylight_factor_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "daylight factor task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n = resp.room_count;
            let pass = resp.passing_office_2pct_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize daylight factor response: {e}"),
                )
            })?;
            Ok((structured, format!("Calculated split-flux daylight factor for {n} room(s): {pass}/{n} pass CIBSE 2% office."), None))
        })
        .await,

        "revcraft_solve_pdm_evm" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["project_name", "activities", "dependencies", "data_date", "progress"])?;
            let req: crate::phase41::PdmEvmRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "PDM/EVM schedule",
                "Pass project_name, 1..=256 activities, optional acyclic dependencies, and optional data_date + progress.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase41::solve_studio_pdm_evm_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "PDM/EVM task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let dur = resp.project_duration_days;
            let cp = resp.critical_path_ids.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize PDM/EVM response: {e}"),
                )
            })?;
            Ok((structured, format!("Solved 4D/5D PDM schedule: duration={dur:.2} days, critical_path={cp} activities."), None))
        })
        .await,

        "revcraft_intersect_lines_2d" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["pairs", "parallel_eps", "segment_tol"])?;
            let req: crate::phase41::LineIntersect2dRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "2D line intersection",
                "Pass 1..=128 non-degenerate segment pairs (id, a_start, a_end, b_start, b_end).",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase41::intersect_studio_lines_2d_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "2D line intersection task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n = resp.pair_count;
            let segs = resp.intersecting_segment_count;
            let lines = resp.intersecting_line_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize line intersection response: {e}"),
                )
            })?;
            Ok((structured, format!("Evaluated {n} 2D line pair(s): {segs} segment intersections, {lines} line intersections."), None))
        })
        .await,

        "revcraft_generate_ifc_quantity_set" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "ifc_schema",
                    "doc_guid",
                    "element_id",
                    "element_step_ref",
                    "qto_name",
                    "method_of_measurement",
                    "base_step_id",
                    "quantities",
                ],
            )?;
            let req: crate::phase41::GenerateIfcQuantitySetRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC quantity set",
                "Pass ifc_schema ('IFC4'|'IFC4X3'), doc_guid, element_id >= 1, element_step_ref ('#42'), qto_name, and 1..=64 unique non-negative quantities.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase41::generate_studio_ifc_quantity_set_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC quantity set task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let qn = resp.quantity_count;
            let qname = resp.qto_name.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC quantity set response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {qname} ({qn} quantities) STEP fragment."), None))
        })
        .await,

        "revcraft_compute_w_shape_section" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["sections"])?;
            let req: crate::phase42::WShapeSectionRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "W-shape section",
                "Pass sections (1..=64) with name, depth_d_m, flange_width_bf_m, flange_thickness_tf_m, and web_thickness_tw_m.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase42::compute_studio_w_shape_section_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "W-shape section task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n = resp.section_count;
            let mass = resp.total_mass_kg_per_m;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize W-shape section response: {e}"),
                )
            })?;
            Ok((structured, format!("Computed {n} W-shape section(s) (total mass {mass:.2} kg/m)."), None))
        })
        .await,

        "revcraft_size_ashrae_duct_tree" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "segments",
                    "target_friction_pa_m",
                    "terminal_static_pa",
                    "max_main_velocity_m_s",
                    "max_branch_velocity_m_s",
                    "roughness_m",
                    "increment_mm",
                ],
            )?;
            let req: crate::phase42::DuctTreeSizingRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "ASHRAE duct tree",
                "Pass segments (1..=64) with unique id, optional parent, is_main, airflow_m3_s, length_m, and optional sizing options.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase42::size_studio_ashrae_duct_tree_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "ASHRAE duct tree task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let n = resp.segment_count;
            let fsp = resp.fan_static_pressure_pa;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize duct tree response: {e}"),
                )
            })?;
            Ok((structured, format!("Sized {n} duct segment(s) (fan static pressure {fsp:.1} Pa)."), None))
        })
        .await,

        "revcraft_solve_pipe_network" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["nodes", "links", "max_iterations", "head_tol_m"])?;
            let req: crate::phase42::PipeNetworkSolveRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "pipe network",
                "Pass nodes (1..=64, reservoir/junction) and links (1..=128, pipe/pump) with valid hydraulic parameters.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase42::solve_studio_pipe_network_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "pipe network task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let nn = resp.node_count;
            let nl = resp.link_count;
            let it = resp.iterations;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize pipe network response: {e}"),
                )
            })?;
            Ok((structured, format!("Solved pipe network ({nn} nodes, {nl} links) in {it} iteration(s)."), None))
        })
        .await,

        "revcraft_generate_ifc_property_set" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "ifc_schema",
                    "doc_guid",
                    "element_id",
                    "element_step_ref",
                    "pset_name",
                    "description",
                    "base_step_id",
                    "properties",
                ],
            )?;
            let req: crate::phase42::GenerateIfcPropertySetRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC property set",
                "Pass ifc_schema ('IFC4'|'IFC4X3'), doc_guid, element_id >= 1, element_step_ref ('#42'), pset_name, and 1..=64 unique typed properties.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase42::generate_studio_ifc_property_set_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC property set task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let pn = resp.property_count;
            let pname = resp.pset_name.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC property set response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {pname} ({pn} properties) STEP fragment."), None))
        })
        .await,

        "revcraft_generate_ifc_swept_solid" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "ifc_schema",
                    "context_step_ref",
                    "profile_kind",
                    "profile_name",
                    "x_dim_m",
                    "y_dim_m",
                    "radius_m",
                    "overall_width_m",
                    "overall_depth_m",
                    "web_thickness_m",
                    "flange_thickness_m",
                    "depth_m",
                    "origin_m",
                    "extrude_dir",
                    "base_step_id",
                ],
            )?;
            let req: crate::phase43::GenerateIfcSweptSolidRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC swept solid",
                "Pass ifc_schema, context_step_ref ('#10'), profile_kind ('rectangle'|'circle'|'i_shape'), matching profile dimensions, and depth_m > 0.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase43::generate_studio_ifc_swept_solid_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC swept solid task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let pk = resp.profile_kind.clone();
            let vol = resp.volume_m3;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC swept solid response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {pk} IfcExtrudedAreaSolid STEP fragment (volume {vol:.4} m^3)."), None))
        })
        .await,

        "revcraft_build_ifc_spatial_tree" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["ifc_schema", "doc_guid", "base_step_id", "nodes", "containments", "references"],
            )?;
            let req: crate::phase43::BuildIfcSpatialTreeRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC spatial tree",
                "Pass ifc_schema, doc_guid, 1..=64 spatial nodes (with exactly 1 project root), and optional containments/references.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase43::build_studio_ifc_spatial_tree_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC spatial tree task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let nn = resp.node_count;
            let ce = resp.contained_element_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC spatial tree response: {e}"),
                )
            })?;
            Ok((structured, format!("Built IFC spatial tree ({nn} nodes, {ce} contained element(s))."), None))
        })
        .await,

        "revcraft_generate_ifc_opening_void" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "ifc_schema",
                    "doc_guid",
                    "element_id",
                    "host_step_ref",
                    "filling_step_ref",
                    "opening_name",
                    "description",
                    "tag",
                    "predefined_type",
                    "context_step_ref",
                    "width_m",
                    "height_m",
                    "depth_m",
                    "base_step_id",
                ],
            )?;
            let req: crate::phase43::GenerateIfcOpeningVoidRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC opening void",
                "Pass ifc_schema, doc_guid, element_id >= 1, host_step_ref, opening_name, and optional filling_step_ref or geometry dimensions.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase43::generate_studio_ifc_opening_void_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC opening void task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let oname = resp.opening_name.clone();
            let filled = if resp.has_filling { "with filling" } else { "unfilled" };
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC opening void response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated IfcOpeningElement '{oname}' ({filled}) STEP fragment."), None))
        })
        .await,

        "revcraft_audit_ifc_step_fragment" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["step_text", "external_refs"])?;
            let req: crate::phase43::AuditIfcStepRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC STEP audit",
                "Pass step_text (1..=262144 bytes) and optional external_refs (STEP '#id' allowlist).",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase43::audit_studio_ifc_step_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "IFC STEP audit task panicked".to_string())
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let ec = resp.entity_count;
            let errs = resp.error_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC STEP audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited {ec} STEP entities ({errs} error(s))."), None))
        })
        .await,

        "revcraft_generate_ifc_file_skeleton" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "schema",
                    "project_name",
                    "project_description",
                    "file_name",
                    "author_given_name",
                    "author_family_name",
                    "organization",
                    "application_name",
                    "application_version",
                    "application_id",
                    "timestamp_iso",
                    "creation_timestamp_unix",
                    "length_unit",
                    "include_default_spatial_tree",
                    "site_name",
                    "building_name",
                    "storey_name",
                    "storey_elevation",
                    "base_step_id",
                ],
            )?;
            let req: crate::phase44::GenerateIfcFileSkeletonRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC STEP file skeleton",
                "Pass project_name and optional schema (IFC4/IFC4X3/IFC4X3_ADD2), length_unit, and spatial tree options.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase44::generate_ifc_file_skeleton_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC file skeleton task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let sc = resp.schema.clone();
            let ec = resp.entity_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC file skeleton response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {sc} STEP file skeleton ({ec} entities)."), None))
        })
        .await,

        "revcraft_generate_ifc_building_element" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "schema",
                    "element_class",
                    "name",
                    "description",
                    "object_type",
                    "tag",
                    "predefined_type",
                    "overall_height_m",
                    "overall_width_m",
                    "operation_type",
                    "user_defined_operation_type",
                    "partitioning_type",
                    "user_defined_partitioning_type",
                    "parameter_takes_precedence",
                    "create_type_object",
                    "type_name",
                    "owner_history_step_ref",
                    "placement_step_ref",
                    "representation_step_ref",
                    "storey_step_ref",
                    "base_step_id",
                ],
            )?;
            let req: crate::phase44::GenerateIfcBuildingElementRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC building element",
                "Pass element_class, name, and optional predefined_type, create_type_object, and step refs.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase44::generate_ifc_building_element_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC building element task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let et = resp.entity_type.clone();
            let eid = resp.element_step_id;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC building element response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {et} (#{eid}) STEP fragment."), None))
        })
        .await,

        "revcraft_build_ifc_relationship" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "relationship_kind",
                    "relating_step_ref",
                    "related_step_refs",
                    "related_objects_type",
                    "name",
                    "description",
                    "owner_history_step_ref",
                    "base_step_id",
                ],
            )?;
            let req: crate::phase44::BuildIfcRelationshipRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC objectified relationship",
                "Pass relationship_kind, relating_step_ref, and non-empty related_step_refs.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase44::build_ifc_relationship_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC relationship task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let et = resp.entity_type.clone();
            let rid = resp.relationship_step_id;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC relationship response: {e}"),
                )
            })?;
            Ok((structured, format!("Generated {et} (#{rid}) STEP fragment."), None))
        })
        .await,

        "revcraft_parse_ifc_entity_graph" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["step_text", "max_entities"])?;
            let req: crate::phase44::ParseIfcEntityGraphRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC entity graph parse",
                "Pass step_text (1..=262144 bytes) and optional max_entities (1..=2000).",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase44::parse_ifc_entity_graph_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC entity graph parse task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let ec = resp.entity_count;
            let dr = resp.dangling_refs.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC entity graph response: {e}"),
                )
            })?;
            Ok((structured, format!("Parsed {ec} IFC entities ({dr} dangling ref(s))."), None))
        })
        .await,

        "revcraft_validate_ifc_file" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["step_text", "expected_schema"])?;
            let req: crate::phase45::ValidateIfcFileRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "5-stage IFC file validation",
                "Pass step_text (1..=262144 bytes) and optional expected_schema (IFC2X3/IFC4/IFC4X3/IFC4X3_ADD2).",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase45::validate_ifc_file_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC file validation task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let conf = resp.conformant;
            let ec = resp.errors.len();
            let wc = resp.warnings.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC validation response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("5-stage IFC validation: conformant={conf} ({ec} error(s), {wc} warning(s))."),
                None,
            ))
        })
        .await,

        "revcraft_inspect_ifc_schema" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["entity_name", "schema", "target_entity"])?;
            let req: crate::phase45::InspectIfcSchemaRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC schema inspection",
                "Pass entity_name and optional schema (IFC2X3/IFC4/IFC4X3/IFC4X3_ADD2) and target_entity.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase45::inspect_ifc_schema_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC schema inspector task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let cn = resp.canonical_name.clone();
            let ly = resp.layer.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC schema inspector response: {e}"),
                )
            })?;
            Ok((structured, format!("Inspected {cn} ({ly} layer)."), None))
        })
        .await,

        "revcraft_simulate_crdt_merge" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["active_peers", "ack_vector", "replica_a", "replica_b"])?;
            let req: crate::phase45::SimulateCrdtMergeRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "CRDT merge simulation",
                "Pass active_peers (1..=16), optional ack_vector, replica_a, and replica_b.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase45::simulate_crdt_merge_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "CRDT merge simulation task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let mc = resp.merged_state.len();
            let gc = resp.geometric_conflicts.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize CRDT merge response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Merged {mc} CRDT entries ({gc} geometric conflict(s))."),
                None,
            ))
        })
        .await,

        "revcraft_estimate_wasm_fuel_budget" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "wasm_binary_bytes",
                    "opt_level",
                    "wasi_imports",
                    "host_queries",
                    "solver_steps",
                    "room_total",
                    "room_limit",
                ],
            )?;
            let req: crate::phase45::EstimateWasmFuelBudgetRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "WASM fuel budget estimation",
                "Pass host_queries (1..=32) and optional wasm_binary_bytes, opt_level, wasi_imports, solver_steps, room_total, room_limit.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase45::estimate_wasm_fuel_budget_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "WASM fuel budget task panicked".to_string(),
                    )
                })?
                .map_err(|(s, m)| map_http_err_to_mcp(tool_name, s, m))?;
            let ok = resp.within_fuel_budget;
            let pct = resp.utilization_pct;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize WASM fuel budget response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Estimated WASM fuel utilization: {pct:.2}% (within_budget={ok})."),
                None,
            ))
        })
        .await,

        "revcraft_run_revit_model_audit" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "project_name",
                    "levels",
                    "views",
                    "sheets",
                    "elements",
                    "families",
                    "links",
                    "warnings",
                    "required_parameters",
                ],
            )?;
            let req: crate::phase46::RevitModelAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Revit model audit",
                "Pass project_name and optional levels, views, sheets, elements, families, links, warnings, required_parameters.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase46::run_revit_model_audit_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Revit model audit task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let errs = resp.summary.errors;
            let warns = resp.summary.warnings;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize Revit model audit response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Revit model audit complete: {errs} error(s), {warns} warning(s)."),
                None,
            ))
        })
        .await,

        "revcraft_preview_parameter_bulk_edit" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "parameter_name",
                    "storage_type",
                    "is_type_parameter",
                    "filter",
                    "mode",
                    "value",
                    "prefix",
                    "start",
                    "step",
                    "elements",
                ],
            )?;
            let req: crate::phase46::ParameterBulkEditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Revit parameter bulk-edit preview",
                "Pass parameter_name, storage_type, mode, elements, and optional filter/value/prefix/start/step.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase46::preview_parameter_bulk_edit_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "parameter bulk-edit task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let matched = resp.matched_count;
            let modify = resp.will_modify_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize parameter bulk-edit response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Parameter bulk-edit preview: {modify} of {matched} matched element(s) will change."),
                None,
            ))
        })
        .await,

        "revcraft_export_revit_schedule" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "schedule_name",
                    "headers",
                    "rows",
                    "mark_column",
                    "model_element_count",
                ],
            )?;
            let req: crate::phase46::RevitScheduleExportRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Revit schedule export",
                "Pass schedule_name, headers, rows, and optional mark_column / model_element_count.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase46::export_revit_schedule_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "schedule export task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let rows = resp.row_count;
            let cols = resp.column_count;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize schedule export response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Exported Revit schedule ({rows} rows x {cols} cols) to Markdown & RFC 4180 CSV."),
                None,
            ))
        })
        .await,

        "revcraft_plan_walls_from_description" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "shape",
                    "unit",
                    "width",
                    "depth",
                    "wing_width",
                    "wing_depth",
                    "height",
                    "thickness",
                    "origin_x",
                    "origin_y",
                    "level",
                    "wall_type",
                    "segments",
                    "has_curved_walls",
                    "has_openings",
                ],
            )?;
            let req: crate::phase46::WallsFromDescriptionRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Revit walls-from-description planner",
                "Pass shape (rectangle|l_shape|u_shape|segments), unit (mm|cm|m|ft|in), height, and shape dimensions or segments.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase46::plan_walls_from_description_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "walls planner task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let cnt = resp.wall_count;
            let len = resp.total_length_m;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize walls planner response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Planned {cnt} straight wall(s) totaling {len:.2} m."),
                None,
            ))
        })
        .await,

        "revcraft_run_revit_quantity_takeoff" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "project_name",
                    "units",
                    "group_by",
                    "measure",
                    "categories",
                    "levels",
                    "elements",
                    "linked_models",
                    "schedule_cross_check",
                ],
            )?;
            let req: crate::phase47::RevitQuantityTakeoffRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Revit quantity takeoff",
                "Pass project_name, units (m|mm|ft), group_by (type|level|material), measure (count|length|area|volume), and elements.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase47::run_revit_quantity_takeoff_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "quantity takeoff task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let groups = resp.groups.len();
            let qty = resp.total_quantity;
            let unit = resp.unit_label.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize quantity takeoff response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Completed Revit QTO across {groups} group(s), grand total {qty:.2} {unit}."),
                None,
            ))
        })
        .await,

        "revcraft_evaluate_room_rt60_sti" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &["room_name", "volume_m3", "space_standard", "snr_db", "surfaces"],
            )?;
            let req: crate::phase47::RoomRt60StiRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "room acoustics RT60/STI evaluator",
                "Pass room_name, volume_m3 (1..=1e6), optional space_standard/snr_db, and non-empty surfaces with 6-band alpha_bands.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase47::evaluate_room_rt60_sti_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "acoustics RT60/STI task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let rt_mid = resp.speech_band_rt60_avg_s;
            let sti = resp.sti;
            let rating = resp.sti_rating.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize room RT60/STI response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Evaluated room acoustics: RT60_mid={rt_mid:.3} s, STI={sti:.3} ({rating})."),
                None,
            ))
        })
        .await,

        "revcraft_audit_ifc43_alignment_rebar" => (async {
            reject_unknown_keys(tool_name, &args_obj, &["step_text"])?;
            let req: crate::phase47::Ifc43AlignmentRebarAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IFC4X3 alignment & rebar auditor",
                "Pass non-empty step_text containing ISO 10303-21 IFC4X3_ADD2 entities.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase47::audit_ifc43_alignment_rebar_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "IFC4X3 alignment/rebar audit task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let valid = resp.valid;
            let ent = resp.entity_count;
            let issues = resp.issues.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize IFC4X3 alignment/rebar audit response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Audited {ent} IFC4X3 entities: valid={valid}, {issues} issue(s)."),
                None,
            ))
        })
        .await,

        "revcraft_grade_rvt_stream_forensics" => (async {
            reject_unknown_keys(
                tool_name,
                &args_obj,
                &[
                    "file_name",
                    "cfb_magic_hex",
                    "major_version",
                    "sector_shift",
                    "episode_guid_hex",
                    "sample_element_id",
                    "elem_table",
                    "streams",
                ],
            )?;
            let req: crate::phase47::RvtForensicsGradeRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "RVT binary forensics grader",
                "Pass file_name, major_version, sector_shift, optional cfb_magic_hex/episode_guid_hex/sample_element_id/elem_table, and non-empty streams.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase47::grade_rvt_stream_forensics_inner(req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "RVT forensics grader task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let stream_cnt = resp.stream_grades.len();
            let cfb_ok = resp.cfb_valid;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize RVT forensics response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Graded RVT binary forensics across {stream_cnt} stream(s) (cfb_valid={cfb_ok})."),
                None,
            ))
        })
        .await,

        "revcraft_plan_wasmi_plugin_fuel_budget" => (async {
            let req: crate::phase48::WasmiFuelBudgetRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "wasmi fuel budget planner",
                "Provide plugin_name, wasm_bytes, opt_level, and categories[].",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase48::compute_wasmi_fuel_budget(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "wasmi fuel budget planner task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let est = resp.estimated_fuel;
            let ok = resp.compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize wasmi fuel budget response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Planned wasmi plugin fuel budget: {est} instructions (compliant={ok})."),
                None,
            ))
        })
        .await,

        "revcraft_audit_crdt_hlc_sync" => (async {
            let req: crate::phase48::CrdtHlcAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "CRDT HLC sync auditor",
                "Provide branch_name, active_peers[], and optional scalar_ops/tombstones/ref_updates/geometry_edits.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase48::compute_crdt_hlc_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "CRDT HLC sync auditor task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let regs = resp.resolved_registers.len();
            let clean = resp.sync_clean;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize CRDT HLC sync response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Audited CRDT HLC sync across {regs} register(s) (sync_clean={clean})."),
                None,
            ))
        })
        .await,

        "revcraft_audit_stair_curtainwall_detail" => (async {
            let req: crate::phase48::StairCurtainwallDetailRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "stair/curtain wall detailing auditor",
                "Provide project_name and at least one of stair or curtain_wall.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase48::compute_stair_curtainwall_detail(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "stair/curtain wall auditor task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize stair/curtain wall response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Audited IBC stair / sloped curtain wall detailing (overall_compliant={ok})."),
                None,
            ))
        })
        .await,

        "revcraft_evaluate_bem_daylight_thermal" => (async {
            let req: crate::phase48::BemDaylightThermalRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "BEM daylight/thermal evaluator",
                "Provide project_name, code_standard, floor_area_m2, volume_m3, envelope_surfaces[], and annual degree-hours/gains.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase48::compute_bem_daylight_thermal(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "BEM daylight/thermal evaluator task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let eui = resp.thermal_balance.eui_kwh_m2_yr;
            let env_ok = resp.envelope_compliance.compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize BEM daylight/thermal response: {e}"),
                )
            })?;
            Ok((
                structured,
                format!("Evaluated BEM ISO 13790 thermal & daylight balance: EUI={eui:.1} kWh/(m²·yr) (envelope_compliant={env_ok})."),
                None,
            ))
        })
        .await,

        "revcraft_audit_structural_code_design_saf" => (async {
            let req: crate::phase49::StructuralCodeDesignSafRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "structural code design & SAF v2.1.0 auditor",
                "Provide project_name, design_code ('ec2' or 'aci318_19'), and at least one of beam, column, or saf_workbook.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase49::compute_structural_code_design_saf(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "structural code design & SAF auditor task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize structural code design response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited structural code design & SAF v2.1.0 (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_fea_solver_benchmark" => (async {
            let req: crate::phase49::FeaSolverAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "FEA solver benchmark & skyline auditor",
                "Provide model_name, node_count, and optional edges, benchmarks, or curve_members.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase49::compute_fea_solver_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "FEA solver auditor task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let dofs = resp.skyline.total_dofs;
            let ok = resp.all_benchmarks_passed;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize FEA solver audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited FEA skyline ({dofs} DOFs) & analytical benchmarks (passed={ok})."), None))
        })
        .await,

        "revcraft_audit_pointcloud_scan_to_bim" => (async {
            let req: crate::phase49::PointCloudBimAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "point-cloud scan-to-BIM auditor",
                "Provide scan_name, voxel_m, points (3..=5000 3D coords), and optional las_header.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase49::compute_pointcloud_bim_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "point-cloud scan-to-BIM auditor task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let n_planes = resp.planes.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize point-cloud audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited point-cloud scan-to-BIM: extracted {n_planes} planes with USIBD LOA grading."), None))
        })
        .await,

        "revcraft_audit_bim_4d5d_cost_schedule" => (async {
            let req: crate::phase49::Bim4d5dCostScheduleRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "4D/5D BIM cost & schedule auditor",
                "Provide project_name, tasks[], and optional dependencies[], qto_items[], aace_class, cci, data_date_days.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase49::compute_bim_4d5d_cost_schedule(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "4D/5D BIM auditor task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let dur = resp.cpm.project_duration_days;
            let cost = resp.qto.total_cost_adjusted;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize 4D/5D BIM response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited 4D/5D BIM schedule ({dur:.1} d) & cost ({cost:.2} adjusted)."), None))
        })
        .await,

        "revcraft_audit_mep_gga_duct" => (async {
            let req: crate::phase50::MepGgaDuctAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP GGA & ASHRAE duct auditor",
                "Provide system_name and at least one of pipe_network or duct_tree.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase50::compute_mep_gga_duct_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "MEP audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let sys = resp.system_name.clone();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, format!("failed to serialize MEP audit response: {e}"))
            })?;
            Ok((structured, format!("Audited MEP hydraulics & ASHRAE duct sizing for '{sys}'."), None))
        })
        .await,

        "revcraft_audit_parametric_constraints" => (async {
            let req: crate::phase50::ParametricConstraintsAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "parametric geometric constraint solver auditor",
                "Provide model_name, elements[], and constraints[].",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase50::compute_parametric_constraints_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "parametric constraint audit task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let conv = resp.converged;
            let conflicts = resp.conflicts.len();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize constraint audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Solved parametric constraints (converged={conv}, conflicts={conflicts})."), None))
        })
        .await,

        "revcraft_audit_cloud_workshare_security" => (async {
            let req: crate::phase50::CloudWorkshareSecurityAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "cloud workshare security & ISO 19650 auditor",
                "Provide deployment_name and at least one of jwt_audit, ssrf_urls, submittal_audit, or bcfzip_audit.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase50::compute_cloud_workshare_security_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "cloud security audit task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_secure;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize cloud security audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited Cloud Worksharing security & ISO 19650 (overall_secure={ok})."), None))
        })
        .await,

        "revcraft_audit_openbim_fabrication" => (async {
            let req: crate::phase50::OpenBimFabricationAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "OpenBIM interchange, fabrication & renovation auditor",
                "Provide package_name and at least one of cobie_audit, dxf_r12_audit, fabrication_spools, or renovation_delta.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase50::compute_openbim_fabrication_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "OpenBIM audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_valid;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize OpenBIM audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited OpenBIM COBie/DXF R12/fabrication/renovation (overall_valid={ok})."), None))
        })
        .await,

        "revcraft_audit_rvt_cfb_binary" => (async {
            let req: crate::phase51::RvtCfbBinaryAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "RVT/RFA MS-CFB binary framing auditor",
                "Provide container_name and at least one of basic_file_info, history_guids, parameter_set, or part_atom_solids.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase51::compute_rvt_cfb_binary_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "RVT CFB audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_valid;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize RVT CFB audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited RVT/RFA MS-CFB binary framing (overall_valid={ok})."), None))
        })
        .await,

        "revcraft_audit_rvt_native_geometry" => (async {
            let req: crate::phase51::RvtNativeGeometryAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "RVT native geometry & GElement auditor",
                "Provide assembly_name and at least one of compound_layers, gelement_transform, mep_connectors, or structural_beam_mullion.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase51::compute_rvt_native_geometry_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "RVT geometry audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_valid;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize RVT geometry audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited RVT native geometry & GElement transforms (overall_valid={ok})."), None))
        })
        .await,

        "revcraft_audit_electrical_panel_steel" => (async {
            let req: crate::phase51::ElectricalSteelAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "NEC electrical panel & AISC steel connection auditor",
                "Provide project_name and at least one of electrical_panel or steel_connection.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase51::compute_electrical_steel_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(
                        tool_name,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "electrical/steel audit task panicked".to_string(),
                    )
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_pass;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize electrical/steel audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited NEC electrical panel & AISC steel connection (overall_pass={ok})."), None))
        })
        .await,

        "revcraft_audit_studio_viewport_csp" => (async {
            let req: crate::phase51::StudioViewportCspAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Studio 3D viewport CSP, WS ticket & OBB/SAT auditor",
                "Provide surface_name and at least one of csp_audit, ws_ticket_audit, section_box_clip, or obb_sat_clash.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase51::compute_studio_viewport_csp_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "viewport/CSP audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_secure;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize viewport/CSP audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited Studio 3D viewport CSP, WS tickets & OBB/SAT (overall_secure={ok})."), None))
        })
        .await,

        "revcraft_audit_structural_foundation_geotech" => (async {
            let req: crate::phase52::FoundationGeotechAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Structural foundation geotech & ACI 318-19 auditor",
                "Provide foundation_name and at least one of spread_footing or pile_cap.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase52::compute_foundation_geotech_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "foundation audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_pass;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize foundation audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited structural foundation & geotech (overall_pass={ok})."), None))
        })
        .await,

        "revcraft_audit_fire_life_safety_egress" => (async {
            let req: crate::phase52::FireLifeSafetyAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IBC 2024 Chapter 10 fire & life-safety egress auditor",
                "Provide floor_name and at least one of egress_floor or fire_barriers.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase52::compute_fire_life_safety_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "fire/egress audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize fire/egress audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited IBC 2024 fire & life-safety egress (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_plumbing_sanitary_storm" => (async {
            let req: crate::phase52::PlumbingSanitaryStormAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IPC 2024 plumbing domestic water, sanitary DWV & storm auditor",
                "Provide system_name and at least one of domestic_water, sanitary_dwv, or storm_drain.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase52::compute_plumbing_sanitary_storm_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "plumbing audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize plumbing audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited IPC 2024 plumbing, sanitary DWV & storm drainage (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_lighting_photometric_ashrae" => (async {
            let req: crate::phase52::LightingPhotometricAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "IESNA Lumen Method photometrics & ASHRAE 90.1-2022 LPD auditor",
                "Provide space_name and at least one of photometrics or lpd_audit.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase52::compute_lighting_photometric_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "lighting audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize lighting audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited IESNA photometrics & ASHRAE 90.1-2022 LPD (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_seismic_wind_lateral" => (async {
            let req: crate::phase53::SeismicWindAuditRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "ASCE 7-22 Seismic ELF & Wind MWFRS auditor",
                "Provide building_name and at least one of seismic_elf or wind_mwfrs.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase53::compute_seismic_wind_audit(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "seismic/wind audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize seismic/wind audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited ASCE 7-22 Seismic ELF & Wind MWFRS (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_embodied_carbon_lca" => (async {
            let req: crate::phase53::EmbodiedCarbonLcaRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "EN 15978 Embodied Carbon WBLCA auditor",
                "Provide project_name, gross_floor_area_m2, target_benchmark, and 1..=64 materials.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase53::compute_embodied_carbon_lca(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "embodied carbon audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize embodied carbon audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited EN 15978 Embodied Carbon WBLCA (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_hvac_psychrometrics_load" => (async {
            let req: crate::phase53::HvacPsychrometricsLoadRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "ASHRAE Psychrometrics & 62.1 Ventilation/Coil auditor",
                "Provide zone_name and at least one of psychrometrics or ventilation_coil.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase53::compute_hvac_psychrometrics_load(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "psychrometrics audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize psychrometrics audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited ASHRAE Psychrometrics & 62.1 Ventilation/Coil (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_audit_vertical_transport_ada" => (async {
            let req: crate::phase53::VerticalTransportAdaRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "CIBSE Guide D Elevator & ADA 2010 Ramp/Parking auditor",
                "Provide site_name and at least one of elevator_traffic, ada_ramp, or ada_parking.",
            )?;
            let resp = tokio::task::spawn_blocking(move || crate::phase53::compute_vertical_transport_ada(&req))
                .await
                .map_err(|_| {
                    map_http_err_to_mcp(tool_name, StatusCode::INTERNAL_SERVER_ERROR, "vertical transport/ADA audit task panicked".to_string())
                })?
                .map_err(|m| map_http_err_to_mcp(tool_name, StatusCode::BAD_REQUEST, m))?;
            let ok = resp.overall_compliant;
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize vertical transport/ADA audit response: {e}"),
                )
            })?;
            Ok((structured, format!("Audited CIBSE Guide D Elevator & ADA 2010 Site (overall_compliant={ok})."), None))
        })
        .await,

        "revcraft_reset_scene" => (async {
            let req: crate::ResetSceneRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Studio scene reset",
                "Optional project_name, base_level_name, and base_level_elevation_m.",
            )?;
            let resp = crate::reset_studio_scene_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Reset Studio scene to blank project '{}' (levels={}, elements={}).",
                resp.project_name, resp.level_count, resp.element_count
            );
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize reset scene response: {e}"),
                )
            })?;
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_duplicate_elements" => (async {
            let req: crate::DuplicateElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Duplicate / linear array elements",
                "Provide element_ids (1..=64), offset_m ([dx, dy, dz]), optional count (1..=64), and optional yaw_step_deg.",
            )?;
            let resp = crate::duplicate_studio_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Duplicated {} source element(s) into {} new element(s) (first id={:?}).",
                resp.source_count,
                resp.created_count,
                resp.created_element_ids.first()
            );
            let first_id = resp.created_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize duplicate response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_mirror_elements" => (async {
            let req: crate::MirrorElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Mirror elements across an X/Y plane or 2D line",
                "Provide element_ids (1..=64), axis ('x'|'y'|'line'), optional axis_offset_m or line_start_m/line_end_m, and optional copy (bool).",
            )?;
            let resp = crate::mirror_studio_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let mode = if resp.copy { "copy" } else { "in-place" };
            let summary = format!(
                "Mirrored ({mode}) {} element(s) (first id={:?}).",
                resp.affected_count,
                resp.affected_element_ids.first()
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize mirror response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_batch_transform_elements" => (async {
            let req: crate::BatchTransformElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Batch move and/or rotate elements",
                "Provide element_ids (1..=64), and non-zero offset_m ([dx, dy, dz]) and/or rotate_deg with optional pivot_m.",
            )?;
            let resp = crate::batch_transform_studio_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Transformed {} element(s) around pivot [{:.2}, {:.2}] m.",
                resp.transformed_count, resp.pivot_m[0], resp.pivot_m[1]
            );
            let first_id = resp.transformed_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize batch transform response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_batch_delete_elements" => (async {
            let req: crate::BatchDeleteElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Atomically batch-delete elements",
                "Provide element_ids (1..=64 unique placed 3D element IDs).",
            )?;
            let resp = crate::batch_delete_studio_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Deleted {} element(s) atomically (undo_depth={}).",
                resp.deleted_count, resp.undo_depth
            );
            let first_id = resp.deleted_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize batch delete response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_set_elements_pinned" => (async {
            let req: crate::SetElementsPinnedRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Pin or unpin placed 3D elements",
                "Provide element_ids (1..=64 unique IDs) and pinned (boolean).",
            )?;
            let resp = crate::set_elements_pinned_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "{} {} element(s) (undo_depth={}).",
                if resp.pinned { "Pinned" } else { "Unpinned" },
                resp.affected_count,
                resp.undo_depth
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize pin response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_align_distribute_elements" => (async {
            let req: crate::AlignDistributeElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Align or evenly distribute elements",
                "Provide element_ids (1..=64), mode (min/max/center/distribute on x/y/z), and optional reference_element_id.",
            )?;
            let resp = crate::align_distribute_studio_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Aligned {} element(s) via {} (undo_depth={}).",
                resp.affected_count, resp.mode, resp.undo_depth
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize align response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_match_type_properties" => (async {
            let req: crate::MatchTypePropertiesRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Match type properties from source element onto targets",
                "Provide source_element_id, target_element_ids (1..=64), and optional include_material, include_level, include_dimensions.",
            )?;
            let resp = crate::match_type_properties_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Matched properties from element {} onto {} target(s) (undo_depth={}).",
                resp.source_element_id, resp.affected_count, resp.undo_depth
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize match-type response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_split_element" => (async {
            let req: crate::SplitElementRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Split linear/planar BIM element into two segments",
                "Provide element_id, optional split_ratio (0.05..=0.95), and optional gap_m (0..=5.0).",
            )?;
            let resp = crate::split_studio_element_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Split element {} into {} + {} along {} (gap={}m, reassigned_openings={}, undo_depth={}).",
                resp.original_element_id,
                resp.original_element_id,
                resp.created_element_id,
                resp.split_axis,
                resp.gap_m,
                resp.reassigned_opening_ids.len(),
                resp.undo_depth
            );
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize split response: {e}"),
                )
            })?;
            Ok((structured, summary, Some(resp.created_element_id)))
        })
        .await,

        "revcraft_offset_elements" => (async {
            let req: crate::OffsetElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Offset elements perpendicular to their yaw normal",
                "Provide element_ids (1..=64), non-zero distance_m (-500..=500), and optional copy (bool).",
            )?;
            let resp = crate::offset_studio_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Offset {} element(s) by {}m (copy={}, undo_depth={}).",
                resp.affected_count, resp.distance_m, resp.copy, resp.undo_depth
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize offset response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_manage_model_group" => (async {
            let req: crate::ManageModelGroupRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Create or ungroup a named BIM model group",
                "Provide action ('create' with name + 2..=64 element_ids, or 'ungroup' with group_id).",
            )?;
            let resp = crate::manage_studio_model_group_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "{} model group #{} '{}' ({} members, undo_depth={}).",
                if resp.action == "create" { "Created" } else { "Ungrouped" },
                resp.group_id,
                resp.name,
                resp.member_ids.len(),
                resp.undo_depth
            );
            let first_id = resp.member_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize model group response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_trim_extend_corner" => (async {
            let req: crate::phase61::TrimCornerRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Trim or extend two intersecting linear elements to a corner",
                "Provide distinct element_a_id and element_b_id of intersecting linear elements.",
            )?;
            let resp = crate::phase61::trim_extend_corner_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Trimmed/extended #{} ({:.2} m) & #{} ({:.2} m) to corner ({:.2}, {:.2}) (undo_depth={}).",
                resp.element_a_id,
                resp.new_length_a_m,
                resp.element_b_id,
                resp.new_length_b_m,
                resp.corner_x_m,
                resp.corner_y_m,
                resp.undo_depth
            );
            let a_id = Some(resp.element_a_id);
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize trim-corner response: {e}"),
                )
            })?;
            Ok((structured, summary, a_id))
        })
        .await,

        "revcraft_radial_array" => (async {
            let req: crate::phase61::RadialArrayRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Create a radial array of elements around a 2D center",
                "Provide 1..=64 element_ids, center_x_m, center_y_m, count (2..=36), and total_angle_deg.",
            )?;
            let resp = crate::phase61::radial_array_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Created {} radial-array copy(ies) at {:.1} deg step (undo_depth={}).",
                resp.created_count, resp.step_angle_deg, resp.undo_depth
            );
            let first_id = resp.created_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize radial-array response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_scale_elements" => (async {
            let req: crate::phase61::ScaleElementsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Scale placed 3D elements around an origin",
                "Provide 1..=64 element_ids and factor in [0.1, 10.0] (not 1.0).",
            )?;
            let resp = crate::phase61::scale_elements_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Scaled {} element(s) by {:.2}x around ({:.2}, {:.2}, {:.2}) (undo_depth={}).",
                resp.affected_count, resp.factor, resp.origin_m[0], resp.origin_m[1], resp.origin_m[2], resp.undo_depth
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize scale response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_create_similar" => (async {
            let req: crate::phase62::CreateSimilarRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Create a new element similar to a source element",
                "Provide source_element_id, x_m, y_m, and optional z_m/yaw_deg/dims/level_name.",
            )?;
            let resp = crate::phase62::create_similar_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Created similar {} #{} (Mark '{}') from #{} (undo_depth={}).",
                resp.category, resp.created_element_id, resp.mark, resp.source_element_id, resp.undo_depth
            );
            let created_id = Some(resp.created_element_id);
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize create-similar response: {e}"),
                )
            })?;
            Ok((structured, summary, created_id))
        })
        .await,

        "revcraft_trim_extend_boundary" => (async {
            let req: crate::phase62::TrimBoundaryRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Trim or extend 1..=64 linear elements to a boundary element",
                "Provide boundary_element_id, 1..=64 target_element_ids, and optional keep_side ('far'|'near').",
            )?;
            let resp = crate::phase62::trim_extend_boundary_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Trimmed/extended {} element(s) to boundary #{} (undo_depth={}).",
                resp.affected_count, resp.boundary_element_id, resp.undo_depth
            );
            let first_id = resp.affected_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize trim-boundary response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_element_visibility" => (async {
            let req: crate::phase62::ElementVisibilityRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Hide, unhide, isolate, or reset visibility of placed 3D elements",
                "Provide action ('hide'|'unhide'|'isolate'|'reset') and element_ids (empty for reset).",
            )?;
            let resp = crate::phase62::element_visibility_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Visibility {:?}: {} hidden, {} visible (undo_depth={}).",
                resp.action, resp.hidden_count, resp.visible_count, resp.undo_depth
            );
            let first_id = resp.hidden_element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize visibility response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_paste_aligned_levels" => (async {
            let req: crate::phase63::PasteAlignedLevelsRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Paste selected 3D elements aligned to target levels",
                "Provide element_ids (1..=64) and target_level_names (1..=32).",
            )?;
            let resp = crate::phase63::paste_aligned_levels_inner(state, actor, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!(
                "Pasted {} element(s) to {} level(s) (skipped_same_level={}, undo_depth={}).",
                resp.created_count,
                resp.target_levels.len(),
                resp.skipped_same_level,
                resp.undo_depth
            );
            let first_id = resp.created_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize paste-aligned-levels response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_select_instances" => (async {
            let req: crate::phase63::SelectInstancesRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Select all instances matching a seed element or explicit filters",
                "Provide at least one of source_element_id, category, level_name, workset, type_id, or mark_contains.",
            )?;
            let resp = crate::phase63::select_instances_inner(state, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!("Matched {} element(s).", resp.matched_count);
            let first_id = resp.element_ids.first().copied();
            let structured = serde_json::to_value(&resp).map_err(|e| {
                map_http_err_to_mcp(
                    tool_name,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to serialize select-instances response: {e}"),
                )
            })?;
            Ok((structured, summary, first_id))
        })
        .await,

        "revcraft_manage_selection_set" => (async {
            let req: crate::phase63::ManageSelectionSetMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Manage named saved selection sets (list, load, save, delete)",
                "Provide action ('list'|'load'|'save'|'delete') and name/element_ids as required.",
            )?;
            let action_label = req.action.clone();
            let structured = crate::phase63::manage_selection_set_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!("Selection set action '{action_label}' completed.");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_override_element_graphics" => (async {
            let req: crate::phase64::OverrideElementGraphicsMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Override element graphics in view (EOD)",
                "Provide action ('apply'|'clear'|'list') and element_ids / color_hex / transparency_pct / halftone / line_weight.",
            )?;
            let action_label = req.action.clone();
            let structured = crate::phase64::override_element_graphics_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!("Element graphics override action '{action_label}' completed.");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_selection_box_bx" => (async {
            let req: crate::phase64::SelectionBoxBxMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Fit 3D Selection Box (BX) around selected elements",
                "Provide action ('fit'|'clear'|'status') and optional element_ids / padding_m.",
            )?;
            let action_label = req.action.clone();
            let structured = crate::phase64::selection_box_bx_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!("Selection Box (BX) action '{action_label}' completed.");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_manage_view_filter" => (async {
            let req: crate::phase64::ManageViewFilterMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Manage rule-based View Graphic Filters (VV/VG)",
                "Provide action ('upsert'|'delete'|'list') and name/predicates/graphic overrides.",
            )?;
            let action_label = req.action.clone();
            let structured = crate::phase64::manage_view_filter_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!("View filter action '{action_label}' completed.");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_linear_array" => (async {
            let req: crate::phase65::LinearArrayRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Linear Array (AR) placed 3D elements",
                "Provide element_ids (1..=16), count (2..=32), offset_m [dx, dy, dz], and optional mode ('move_to_second'|'move_to_last').",
            )?;
            let structured = crate::phase65::linear_array_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let created = structured.get("created_count").and_then(Value::as_u64).unwrap_or(0);
            let summary = format!("Linear Array (AR) created {created} element(s).");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_tag_all_elements" => (async {
            let req: crate::phase65::TagAllMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Tag All Not Tagged (TG) element annotations",
                "Provide action ('tag_all'|'delete'|'list') and optional category/level_name/element_ids/prefix/leader_offset_m.",
            )?;
            let action_label = req.action.clone();
            let structured = crate::phase65::tag_all_elements_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let summary = format!("Element tag action '{action_label}' completed.");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_measure_references" => (async {
            let req: crate::phase65::MeasureReferencesRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Measure Between Two References / Chain Distance (DI)",
                "Provide either element_ids (2..=32) or points_m (2..=32 [x,y,z] points) and optional closed=true.",
            )?;
            let structured = crate::phase65::measure_references_mcp_inner(state, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let dist = structured.get("total_distance_3d_m").and_then(Value::as_f64).unwrap_or(0.0);
            let summary = format!("Measured total 3D distance {dist:.3} m.");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_manage_spot_annotations" => (async {
            let req: crate::phase66::SpotAnnotationMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Spot Elevation (EL) & Spot Slope (SL) Annotations",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let action_label = req.action.trim().to_ascii_lowercase();
            let structured = crate::phase66::manage_spot_annotations_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let total = structured.get("total_spots").and_then(Value::as_u64).unwrap_or(0);
            let summary = format!("Spot annotations ({action_label}): {total} active spot(s).");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_manage_revision_clouds" => (async {
            let req: crate::phase66::RevisionCloudMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Revision Clouds & Issue Register",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let action_label = req.action.trim().to_ascii_lowercase();
            let structured = crate::phase66::manage_revision_clouds_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let total = structured.get("total_revisions").and_then(Value::as_u64).unwrap_or(0);
            let summary = format!("Revision clouds ({action_label}): {total} active revision(s).");
            Ok((structured, summary, None))
        })
        .await,

        "revcraft_manage_callout_views" => (async {
            let req: crate::phase66::CalloutViewMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Callout / Section / Detail Views",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let action_label = req.action.trim().to_ascii_lowercase();
            let structured = crate::phase66::manage_callout_views_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            let total = structured.get("total_callouts").and_then(Value::as_u64).unwrap_or(0);
            let summary = format!("Callout views ({action_label}): {total} active callout view(s).");
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_reference_planes" => (async {
            let req: crate::phase67::ReferencePlaneMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Reference Planes (RP)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase67::manage_reference_planes_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_text_notes" => (async {
            let req: crate::phase67::TextNoteMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Text Notes & Leaders (TX)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let elem_id = req.element_id;
            let (structured, summary) = crate::phase67::manage_text_notes_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, elem_id))
        })
        .await,
        "revcraft_manage_matchlines" => (async {
            let req: crate::phase67::MatchlineMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Matchlines & Dependent View Splits (ML)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase67::manage_matchlines_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_filled_regions" => (async {
            let req: crate::phase68::FilledRegionMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Filled Regions & Masking Regions (FR/MR)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase68::manage_filled_regions_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_detail_lines" => (async {
            let req: crate::phase68::DetailLineMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Detail Lines & Model Lines (DL/LI)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase68::manage_detail_lines_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_keynotes" => (async {
            let req: crate::phase68::KeynoteMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Keynote Annotations (KN)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let elem_id = req.element_id;
            let (structured, summary) = crate::phase68::manage_keynotes_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, elem_id))
        })
        .await,
        "revcraft_manage_room_separations" => (async {
            let req: crate::phase69::RoomSeparationMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Room Separation Lines (RS)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase69::manage_room_separations_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_area_boundaries" => (async {
            let req: crate::phase69::AreaBoundaryMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Area Boundaries & Area Plans (AB)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase69::manage_area_boundaries_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_color_schemes" => (async {
            let req: crate::phase69::ColorSchemeMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Color Fill Schemes & Legends (CF)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase69::manage_color_schemes_mcp_inner(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_shaft_openings" => (async {
            let req: crate::phase70::ShaftOpeningMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Shaft Openings (SH)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase70::mcp_manage_shaft_openings(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_wall_openings" => (async {
            let req: crate::phase70::WallOpeningMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Wall Openings (WO)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase70::mcp_manage_wall_openings(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_floor_openings" => (async {
            let req: crate::phase70::FloorOpeningMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Floor/Slab Openings (FO)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase70::mcp_manage_floor_openings(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_curtain_grids" => (async {
            let req: crate::phase71::CurtainGridMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Curtain Grids (CG)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase71::mcp_manage_curtain_grids(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_curtain_mullions" => (async {
            let req: crate::phase71::CurtainMullionMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Curtain Mullions (CM)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase71::mcp_manage_curtain_mullions(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_wall_sweeps" => (async {
            let req: crate::phase71::WallSweepMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Wall Sweeps & Reveals (WS)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase71::mcp_manage_wall_sweeps(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_stairs" => (async {
            let req: crate::phase72::StairMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Stairs (ST)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase72::mcp_manage_stairs(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_ramps" => (async {
            let req: crate::phase72::RampMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Ramps (RP)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase72::mcp_manage_ramps(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_railings" => (async {
            let req: crate::phase72::RailingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Railings (RL)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase72::mcp_manage_railings(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_ceilings" => (async {
            let req: crate::phase73::CeilingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Ceilings (CL)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase73::mcp_manage_ceilings(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_soffits" => (async {
            let req: crate::phase73::SoffitMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Roof Soffits & Gutters (SO)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase73::mcp_manage_soffits(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_skylights" => (async {
            let req: crate::phase73::SkylightMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Skylights & Roof Hatches (SK)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase73::mcp_manage_skylights(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_footings" => (async {
            let req: crate::phase74::FootingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Structural Footings (FT)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase74::mcp_manage_footings(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_piles" => (async {
            let req: crate::phase74::PileMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Deep Foundation Piles (PL)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase74::mcp_manage_piles(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_retaining_walls" => (async {
            let req: crate::phase74::RetainingWallMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Geotechnical Retaining Walls (RW)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase74::mcp_manage_retaining_walls(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_beams" => (async {
            let req: crate::phase75::BeamMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Structural Beams & Joists (BM)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase75::mcp_manage_beams(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_bracing" => (async {
            let req: crate::phase75::BracingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Lateral Bracing & Shear Connections (BR)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase75::mcp_manage_bracing(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_trusses" => (async {
            let req: crate::phase75::TrussMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Structural Trusses (TR)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase75::mcp_manage_trusses(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_rebar" => (async {
            let req: crate::phase76::RebarMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Structural Rebar Sets (RB)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase76::mcp_manage_rebar(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_connections" => (async {
            let req: crate::phase76::ConnectionMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Steel Baseplates & Moment Connections (SC)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) =
                crate::phase76::mcp_manage_connections(state, actor, role, req)
                    .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_tendons" => (async {
            let req: crate::phase76::TendonMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Post-Tensioned Tendons & Cables (PT)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) =
                crate::phase76::mcp_manage_tendons(state, actor, role, req)
                    .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_ducts" => (async {
            let req: crate::phase77::DuctMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Duct Runs (DT)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase77::mcp_manage_ducts(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_air_terminals" => (async {
            let req: crate::phase77::AirTerminalMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Air Terminals & Diffusers (AT)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) =
                crate::phase77::mcp_manage_air_terminals(state, actor, role, req)
                    .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_mechanical_equipment" => (async {
            let req: crate::phase77::EquipmentMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Mechanical Equipment & AHUs (ME)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) =
                crate::phase77::mcp_manage_mechanical_equipment(state, actor, role, req)
                    .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_pipes" => (async {
            let req: crate::phase78::PipeMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Pipe Runs (PP)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase78::mcp_manage_pipes(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_plumbing_fixtures" => (async {
            let req: crate::phase78::PlumbingFixtureMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Plumbing Fixtures (PF)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) =
                crate::phase78::mcp_manage_plumbing_fixtures(state, actor, role, req)
                    .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_fire_sprinklers" => (async {
            let req: crate::phase78::FireSprinklerMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Fire Sprinkler Systems (FS)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) =
                crate::phase78::mcp_manage_fire_sprinklers(state, actor, role, req)
                    .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_panels" => (async {
            let req: crate::phase79::PanelMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Electrical Panelboards (EP)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase79::mcp_manage_panels(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_lighting" => (async {
            let req: crate::phase79::LightingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Lighting Fixtures & Circuits (LT)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase79::mcp_manage_lighting(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_conduits" => (async {
            let req: crate::phase79::ConduitMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Conduits & Cable Trays (CT)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase79::mcp_manage_conduits(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_mep_supports" => (async {
            let req: crate::phase80::MepSupportMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Hangers & Seismic Supports (HS)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase80::mcp_manage_mep_supports(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_mep_insulation" => (async {
            let req: crate::phase80::MepInsulationMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MEP Insulation & Acoustic Liners (IN)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase80::mcp_manage_mep_insulation(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_bms_controls" => (async {
            let req: crate::phase80::MepBmsControlMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "BMS / Controls Points & Sequences (BM)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase80::mcp_manage_bms_controls(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_site_grading" => (async {
            let req: crate::phase81::SiteGradingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Site Grading & Cut/Fill Earthworks (SG)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase81::mcp_manage_site_grading(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_stormwater" => (async {
            let req: crate::phase81::StormwaterMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Stormwater Drainage & Detention (SW)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase81::mcp_manage_stormwater(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_parking_ada" => (async {
            let req: crate::phase81::ParkingAdaMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Parking, Roadways & ADA Accessibility (PK)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase81::mcp_manage_parking_ada(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_tower_cranes" => (async {
            let req: crate::phase82::TowerCraneMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Tower Cranes & Hoists (TC)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase82::mcp_manage_tower_cranes(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_shoring_formwork" => (async {
            let req: crate::phase82::ShoringFormworkMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Shoring, Scaffolding & Formwork (SF)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase82::mcp_manage_shoring_formwork(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_site_logistics" => (async {
            let req: crate::phase82::SiteLogisticsMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Site Logistics, Laydown & Haul Routes (SL)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase82::mcp_manage_site_logistics(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_commissioning_tests" => (async {
            let req: crate::phase83::CommissioningTestMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Commissioning & Functional Performance Testing (CX)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase83::mcp_manage_commissioning_tests(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_cobie_handover" => (async {
            let req: crate::phase83::CobieHandoverMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "COBie Asset Handover & O&M Schedules (OM)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase83::mcp_manage_cobie_handover(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_preventive_maintenance" => (async {
            let req: crate::phase83::PreventiveMaintenanceMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Preventive Maintenance & Lifecycle Replacement (PM)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase83::mcp_manage_preventive_maintenance(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_embodied_carbon" => (async {
            let req: crate::phase84::EmbodiedCarbonMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Embodied Carbon & LCA (EC)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase84::mcp_manage_embodied_carbon(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_energy_benchmark" => (async {
            let req: crate::phase84::EnergyBenchmarkMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Building Energy & ASHRAE 90.1 / EUI Benchmarking (BE)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase84::mcp_manage_energy_benchmark(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_water_circularity" => (async {
            let req: crate::phase84::WaterCircularityMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Water, Waste & Circularity (WD)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase84::mcp_manage_water_circularity(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_acoustics" => (async {
            let req: crate::phase85::AcousticsMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Acoustic Reverberation & STC/IIC (AC)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase85::mcp_manage_acoustics(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_smoke_compartmentation" => (async {
            let req: crate::phase85::SmokeCompartmentMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Smoke Control & Fire Compartmentation (FS)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase85::mcp_manage_smoke_compartmentation(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_egress_simulation" => (async {
            let req: crate::phase85::EgressMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Egress Capacity & Evacuation (EG)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase85::mcp_manage_egress_simulation(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_seismic_analysis" => (async {
            let req: crate::phase86::SeismicAnalysisMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Seismic Base Shear & Drift Analysis (SM)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase86::mcp_manage_seismic_analysis(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_wind_loads" => (async {
            let req: crate::phase86::WindLoadMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "MWFRS & Cladding Wind Pressure (WL)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase86::mcp_manage_wind_loads(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_foundation_design" => (async {
            let req: crate::phase86::FoundationDesignMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Shallow/Deep Foundation Design (FN)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase86::mcp_manage_foundation_design(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_medical_gas" => (async {
            let req: crate::phase87::MedicalGasMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Medical Gas & Vacuum Sizing (MG)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase87::mcp_manage_medical_gas(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_cleanroom" => (async {
            let req: crate::phase87::CleanroomMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Cleanroom ACH, Filtration & Pressurization (CR)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase87::mcp_manage_cleanroom(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_fume_hood" => (async {
            let req: crate::phase87::FumeHoodMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Laboratory Fume Hood Exhaust & VAV Control (FH)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase87::mcp_manage_fume_hood(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_data_center_cooling" => (async {
            let req: crate::phase88::DataCenterCoolingMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Data Center Thermal & PUE Sizing (DC)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase88::mcp_manage_data_center_cooling(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_compressed_air" => (async {
            let req: crate::phase88::CompressedAirMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "Industrial Compressed Air & Vacuum Plant Sizing (CA)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase88::mcp_manage_compressed_air(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_ups_generator" => (async {
            let req: crate::phase88::UpsGeneratorMcpRequest = parse_phase40_args(
                tool_name,
                &args_obj,
                "UPS, Standby Generator & Redundancy Power (UP)",
                "Provide action ('create', 'delete', or 'list') and required fields.",
            )?;
            let (structured, summary) = crate::phase88::mcp_manage_ups_generator(state, actor, role, req)
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, summary, None))
        })
        .await,
        "revcraft_manage_airport_terminal" => (async {
            let structured = crate::phase89::mcp_manage_airport_terminal(state, actor, role, Value::Object(args_obj.clone()))
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, "Airport terminal passenger flow assessment updated".to_string(), None))
        })
        .await,
        "revcraft_manage_tunnel_ventilation" => (async {
            let structured = crate::phase89::mcp_manage_tunnel_ventilation(state, actor, role, Value::Object(args_obj.clone()))
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, "Transit tunnel ventilation & NFPA 130 egress assessment updated".to_string(), None))
        })
        .await,
        "revcraft_manage_pedestrian_bridge" => (async {
            let structured = crate::phase89::mcp_manage_pedestrian_bridge(state, actor, role, Value::Object(args_obj.clone()))
                .map_err(|(st, m)| map_http_err_to_mcp(tool_name, st, m))?;
            Ok((structured, "Pedestrian skybridge vibration & live-load assessment updated".to_string(), None))
        })
        .await,

        _ => Err(McpToolError {
            code: "UNKNOWN_TOOL",
            tool: tool_name.to_string(),
            field: None,
            message: format!("unhandled tool '{tool_name}'"),
            suggestion: "Call tools/list to inspect supported tools.".to_string(),
        }),
    };

    match outcome {
        Ok((structured, summary, elem_id)) => {
            if !spec.annotations.read_only_hint && !is_readonly_subaction {
                state.emit_studio_event("mcp_tool_called", actor, elem_id, Some(format!("{tool_name}: {summary}")));
            }
            mcp_tool_ok(structured, summary)
        }
        Err(err) => mcp_tool_err(err),
    }
}

fn extract_serde_field(msg: &str) -> Option<String> {
    for marker in ["unknown field `", "missing field `"] {
        if let Some(rest) = msg.split_once(marker).map(|(_, r)| r)
            && let Some(field) = rest.split('`').next()
            && !field.is_empty()
        {
            return Some(field.to_string());
        }
    }
    None
}

fn parse_phase40_args<T: serde::de::DeserializeOwned>(
    tool_name: &str,
    args_obj: &serde_json::Map<String, Value>,
    label: &str,
    suggestion: &str,
) -> Result<T, McpToolError> {
    serde_json::from_value(Value::Object(args_obj.clone())).map_err(|e| {
        let msg = e.to_string();
        let code = if msg.contains("unknown field") { "UNKNOWN_FIELD" } else { "INVALID_PARAMS" };
        McpToolError {
            code,
            tool: tool_name.to_string(),
            field: extract_serde_field(&msg),
            message: format!("invalid {label} arguments: {msg}"),
            suggestion: suggestion.to_string(),
        }
    })
}

fn normalize_mcp_discipline(tool: &str, field: &str, raw: Option<&str>) -> Result<Option<&'static str>, McpToolError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match val.to_ascii_lowercase().as_str() {
        "architecture" | "arch" => Ok(Some("Architecture")),
        "structure" | "struct" | "structural" => Ok(Some("Structure")),
        "mep" => Ok(Some("MEP")),
        "all" | "*" => Ok(None),
        other => Err(McpToolError {
            code: "INVALID_PARAM_VALUE",
            tool: tool.to_string(),
            field: Some(field.to_string()),
            message: format!("unsupported discipline '{other}'"),
            suggestion: "Use one of: Architecture, Structure, MEP (or omit for all disciplines).".to_string(),
        }),
    }
}

async fn read_mcp_resource(state: &StudioState, uri: &str) -> Result<Value, (i32, String)> {
    let json_text = match uri {
        "revcraft://studio/scene" => {
            let scene = get_studio_scene_inner(state).map_err(|(_, m)| (-32603, m))?;
            serde_json::to_string(&scene).map_err(|e| (-32603, e.to_string()))?
        }
        "revcraft://studio/clashes" => {
            let report = compute_clash_report_async(state, 0.0, None, None, false).await.map_err(|(_, m)| (-32603, m))?;
            serde_json::to_string(&report).map_err(|e| (-32603, e.to_string()))?
        }
        "revcraft://studio/schedule/qto" => {
            let sched = get_studio_schedule_qto_inner(state).map_err(|(_, m)| (-32603, m))?;
            serde_json::to_string(&sched).map_err(|e| (-32603, e.to_string()))?
        }
        "revcraft://studio/spec" => {
            let spec = json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "server": MCP_SERVER_NAME,
                "version": env!("CARGO_PKG_VERSION"),
                "tool_count": list_mcp_tools().len(),
                "resource_count": list_mcp_resources().len(),
                "categories": ["Wall", "Floor", "Roof", "Door", "Window", "Column", "Beam", "Pipe", "Duct"],
                "bounds": {
                    "max_coord_m": MAX_COORD_M,
                    "min_dim_m": MIN_DIM_M,
                    "max_dim_m": MAX_DIM_M,
                    "max_yaw_deg": MAX_YAW_DEG,
                }
            });
            serde_json::to_string(&spec).map_err(|e| (-32603, e.to_string()))?
        }
        other => {
            return Err((-32602, format!("unknown resource URI '{other}' (call resources/list)")));
        }
    };
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": json_text
        }]
    }))
}

/// Core JSON-RPC 2.0 dispatcher shared by Streamable HTTP (`POST /api/studio/mcp`),
/// stdio (`revcraft-studio-mcp serve-stdio`), and direct CLI (`revcraft-studio-mcp cli`).
/// Returns `None` for JSON-RPC notifications (which must not emit a response body).
pub async fn handle_mcp_jsonrpc(state: &StudioState, actor: &str, role: Role, read_only: bool, payload: Value) -> Option<Value> {
    let Some(obj) = payload.as_object() else {
        return Some(jsonrpc_error(Value::Null, -32600, "Invalid Request: expected JSON object", None));
    };

    let id_opt = obj.get("id").cloned();
    if let Some(ref id_val) = id_opt
        && !matches!(id_val, Value::Null | Value::String(_) | Value::Number(_))
    {
        return Some(jsonrpc_error(Value::Null, -32600, "Invalid Request: id must be a string, number, or null", None));
    }
    let jsonrpc = obj.get("jsonrpc").and_then(Value::as_str);
    if jsonrpc != Some("2.0") {
        let id = id_opt.unwrap_or(Value::Null);
        return Some(jsonrpc_error(id, -32600, "Invalid Request: jsonrpc must be \"2.0\"", None));
    }

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        let id = id_opt.unwrap_or(Value::Null);
        return Some(jsonrpc_error(id, -32600, "Invalid Request: missing string method", None));
    };

    // JSON-RPC 2.0 notifications have no `id` member and receive no response payload.
    let id = id_opt?;
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => Some(jsonrpc_result(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": MCP_SERVER_NAME,
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": "RevCraft Studio live BIM MCP server. Call revcraft_get_scene to inspect elements before editing. All mutations enforce discipline workset leases, atomic undo/redo, and live WebSocket broadcast."
            }),
        )),
        "ping" => Some(jsonrpc_result(id, json!({}))),
        "tools/list" => Some(jsonrpc_result(id, json!({ "tools": list_mcp_tools() }))),
        "tools/call" => {
            let Some(p_obj) = params.as_object() else {
                return Some(jsonrpc_error(id, -32602, "Invalid params: expected object with name and arguments", None));
            };
            let Some(name) = p_obj.get("name").and_then(Value::as_str) else {
                return Some(jsonrpc_error(id, -32602, "Invalid params: missing tool name", None));
            };
            let arguments = p_obj.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let res = execute_mcp_tool(state, actor, role, read_only, name, arguments).await;
            Some(jsonrpc_result(id, res))
        }
        "resources/list" => Some(jsonrpc_result(id, json!({ "resources": list_mcp_resources() }))),
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return Some(jsonrpc_error(id, -32602, "Invalid params: missing resource uri", None));
            };
            match read_mcp_resource(state, uri).await {
                Ok(res) => Some(jsonrpc_result(id, res)),
                Err((code, msg)) => Some(jsonrpc_error(id, code, msg, None)),
            }
        }
        other => Some(jsonrpc_error(id, -32601, format!("Method not found: '{other}'"), None)),
    }
}

/// Streamable HTTP MCP endpoint: `POST /api/studio/mcp` (`Viewer+`; individual tools enforce `Reviewer`/`Editor`).
pub(crate) async fn handle_studio_mcp_http(
    State(state): State<StudioState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let (principal, member_role) = require_studio_role_with_member_role(&state, &headers, Role::Viewer)?;
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            let err_body = jsonrpc_error(Value::Null, -32700, format!("Parse error: {e}"), None);
            let mut res = (StatusCode::OK, axum::Json(err_body)).into_response();
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            return Ok(res);
        }
    };

    match handle_mcp_jsonrpc(&state, &principal.user, member_role, false, payload).await {
        Some(resp) => {
            let mut res = (StatusCode::OK, axum::Json(resp)).into_response();
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            Ok(res)
        }
        None => {
            let mut res = StatusCode::ACCEPTED.into_response();
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            Ok(res)
        }
    }
}
