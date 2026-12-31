//! Wave 4 TDD: ISO 16739-1 IFC4 Standard `Pset_*Common` Property Sets,
//! Type/Occurrence Objects (`IFCWALLTYPE`/`IFCSLABTYPE`/`IFCROOFTYPE`/`IFCDOORTYPE`/
//! `IFCWINDOWTYPE` + `IFCRELDEFINESBYTYPE` with `HasPropertySets`), Complete
//! `Qto_*BaseQuantities` (Door, Window, Roof, Space), and Stage 3 `[Pset/Type/Qto]`
//! validation with 0 errors and 0 warnings.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn spawn_studio() -> (SocketAddr, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave4.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave4-ifc4-psets-types-qto-tdd-32b!!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, dir)
}

async fn mcp_ok(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> Value {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/studio/mcp")
        .header("host", addr.to_string())
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(payload.to_string()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK, "HTTP 200 expected for MCP call {name}");
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let v: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(v.get("error").is_none(), "MCP call {name} returned JSON-RPC error: {v}");
    let result = v.get("result").expect("result");
    assert_ne!(result.get("isError").and_then(Value::as_bool), Some(true), "MCP tool {name} returned isError=true: {result}");
    result.get("structuredContent").cloned().unwrap_or(Value::Null)
}

fn parse_entities(step: &str) -> BTreeMap<u64, (String, String)> {
    let mut map = BTreeMap::new();
    for line in step.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('#')
            && let Some((id_s, rhs)) = rest.split_once('=')
            && let Ok(id) = id_s.trim().parse::<u64>()
            && let Some((etype, _)) = rhs.split_once('(')
        {
            map.insert(id, (etype.trim().to_ascii_uppercase(), rhs.to_string()));
        }
    }
    map
}

fn extract_refs(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(id) = s[start..end].parse::<u64>()
            {
                out.push(id);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

fn find_quantity_value(entities: &BTreeMap<u64, (String, String)>, qto_name: &str, qty_name: &str) -> Option<f64> {
    for (etype, rhs) in entities.values() {
        if etype == "IFCELEMENTQUANTITY" && rhs.contains(&format!("'{qto_name}'")) {
            for r in extract_refs(rhs) {
                if let Some((qtype, qrhs)) = entities.get(&r)
                    && matches!(qtype.as_str(), "IFCQUANTITYAREA" | "IFCQUANTITYVOLUME" | "IFCQUANTITYLENGTH")
                    && qrhs.contains(&format!("'{qty_name}'"))
                {
                    let inner = qrhs.split_once('(')?.1.trim_end_matches(");");
                    let parts: Vec<&str> = inner.split(',').collect();
                    if let Some(val_s) = parts.get(3) {
                        return val_s.trim().parse::<f64>().ok();
                    }
                }
            }
        }
    }
    None
}

fn find_pset_prop_rhs(entities: &BTreeMap<u64, (String, String)>, pset_name: &str, prop_name: &str) -> Option<String> {
    for (etype, rhs) in entities.values() {
        if etype == "IFCPROPERTYSET" && rhs.contains(&format!("'{pset_name}'")) {
            for r in extract_refs(rhs) {
                if let Some((ptype, prhs)) = entities.get(&r)
                    && ptype == "IFCPROPERTYSINGLEVALUE"
                    && prhs.contains(&format!("'{prop_name}'"))
                {
                    return Some(prhs.clone());
                }
            }
        }
    }
    None
}

#[tokio::test]
async fn wave4_tdd1_pset_common_emitted_with_thermal_transmittance_and_fire_rating() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &tok,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.2,
            "thickness_m": 0.345,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [8.0, 0.0], "name": "Exterior South Wall" },
                { "start_m": [8.0, 0.0], "end_m": [8.0, 6.0], "name": "Exterior East Wall" },
                { "start_m": [8.0, 6.0], "end_m": [0.0, 6.0], "name": "Exterior North Wall" },
                { "start_m": [0.0, 6.0], "end_m": [0.0, 0.0], "name": "Exterior West Wall" }
            ]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall_id");

    let asm = mcp_ok(
        addr,
        &tok,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "W4-Ext-Brick-2HR",
            "host_category": "Wall",
            "layers": [
                { "name": "Face Brick", "function": "Finish1", "material_name": "Brick Masonry", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.77, "density_kg_m3": 1920.0 },
                { "name": "Mineral Wool", "function": "ThermalAir", "material_name": "Mineral Wool Insulation", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.038, "density_kg_m3": 45.0 },
                { "name": "CMU Core", "function": "Structure", "material_name": "Concrete Masonry Unit", "thickness_mm": 130.0, "thermal_conductivity_w_mk": 1.10, "density_kg_m3": 2100.0, "structural": true },
                { "name": "Gypsum Board", "function": "Finish2", "material_name": "Gypsum Wallboard", "thickness_mm": 15.0, "thermal_conductivity_w_mk": 0.25, "density_kg_m3": 800.0 }
            ],
            "core_start_idx": 2,
            "core_end_idx": 2
        }),
    )
    .await;
    let asm_id = asm["assembly"]["id"].as_u64().expect("asm_id");
    mcp_ok(addr, &tok, "revcraft_compound_assembly_assign", json!({ "assembly_id": asm_id, "element_ids": [wall_id] })).await;

    let door = mcp_ok(
        addr,
        &tok,
        "revcraft_place_hosted_opening",
        json!({
            "host_wall_id": wall_id,
            "category": "Door",
            "offset_along_wall_m": 2.0,
            "width_m": 1.0,
            "height_m": 2.2,
            "sill_height_m": 0.0
        }),
    )
    .await;
    let door_id = door["element"]["id"].as_u64().expect("door_id");

    mcp_ok(
        addr,
        &tok,
        "revcraft_schedule_cell_edit",
        json!({
            "edits": [
                { "element_ids": [wall_id], "field": "fire_rating", "value": "2HR" },
                { "element_ids": [door_id], "field": "fire_rating", "value": "90MIN" }
            ]
        }),
    )
    .await;

    mcp_ok(
        addr,
        &tok,
        "revcraft_place_hosted_opening",
        json!({
            "host_wall_id": wall_id,
            "category": "Window",
            "offset_along_wall_m": 5.5,
            "width_m": 1.5,
            "height_m": 1.2,
            "sill_height_m": 0.9
        }),
    )
    .await;

    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": -0.25, "length_x_m": 8.0, "width_y_m": 6.0, "height_z_m": 0.25 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Roof", "x_m": 0.0, "y_m": 0.0, "z_m": 3.2, "length_x_m": 8.0, "width_y_m": 6.0, "height_z_m": 0.3 }),
    )
    .await;
    mcp_ok(addr, &tok, "revcraft_detect_rooms", json!({ "apply": true })).await;

    let exported = mcp_ok(addr, &tok, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = exported["content"].as_str().expect("ifc4 content");
    let entities = parse_entities(step);

    // Pset_WallCommon with ThermalTransmittance, IsExternal, LoadBearing, FireRating
    let wall_u = find_pset_prop_rhs(&entities, "Pset_WallCommon", "ThermalTransmittance")
        .expect("Pset_WallCommon must contain ThermalTransmittance");
    assert!(wall_u.contains("IFCTHERMALTRANSMITTANCEMEASURE("), "ThermalTransmittance must use IFCTHERMALTRANSMITTANCEMEASURE: {wall_u}");
    let wall_fire = find_pset_prop_rhs(&entities, "Pset_WallCommon", "FireRating").expect("Pset_WallCommon must contain FireRating");
    assert!(wall_fire.contains("IFCLABEL('2HR')"), "expected 2HR fire rating: {wall_fire}");
    let wall_ext = find_pset_prop_rhs(&entities, "Pset_WallCommon", "IsExternal").expect("Pset_WallCommon must contain IsExternal");
    assert!(wall_ext.contains("IFCBOOLEAN(.T.)"), "exterior wall must have IsExternal=.T.: {wall_ext}");
    let wall_lb = find_pset_prop_rhs(&entities, "Pset_WallCommon", "LoadBearing").expect("Pset_WallCommon must contain LoadBearing");
    assert!(wall_lb.contains("IFCBOOLEAN(.T.)"), "structural core wall must have LoadBearing=.T.: {wall_lb}");

    // Other standard Pset_*Common sets
    assert!(
        find_pset_prop_rhs(&entities, "Pset_DoorCommon", "FireRating").is_some_and(|s| s.contains("IFCLABEL('90MIN')")),
        "Pset_DoorCommon must include FireRating='90MIN'"
    );
    assert!(
        find_pset_prop_rhs(&entities, "Pset_DoorCommon", "IsExternal").is_some_and(|s| s.contains("IFCBOOLEAN(.T.)")),
        "door hosted on exterior wall must inherit IsExternal=.T."
    );
    assert!(find_pset_prop_rhs(&entities, "Pset_WindowCommon", "IsExternal").is_some(), "Pset_WindowCommon must be emitted");
    assert!(find_pset_prop_rhs(&entities, "Pset_SlabCommon", "Reference").is_some(), "Pset_SlabCommon must be emitted");
    assert!(find_pset_prop_rhs(&entities, "Pset_RoofCommon", "IsExternal").is_some(), "Pset_RoofCommon must be emitted");
    assert!(
        find_pset_prop_rhs(&entities, "Pset_SpaceCommon", "GrossPlannedArea").is_some(),
        "Pset_SpaceCommon must include GrossPlannedArea"
    );

    // Must pass Stage 1-3 validation with 0 errors and 0 warnings
    let validation = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(validation["valid"].as_bool(), Some(true), "IFC4 must validate cleanly: {validation}");
    assert_eq!(validation["warnings"].as_array().map(Vec::len), Some(0), "expected 0 validation warnings: {validation}");
}

#[tokio::test]
async fn wave4_tdd2_type_objects_and_rel_defines_by_type_no_related_type_object() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &tok,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.172,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [4.0, 0.0], "name": "Partition A" },
                { "start_m": [0.0, 4.0], "end_m": [4.0, 4.0], "name": "Partition B" }
            ]
        }),
    )
    .await;
    let w1 = wl["created_wall_ids"][0].as_u64().unwrap();
    let w2 = wl["created_wall_ids"][1].as_u64().unwrap();

    let asm = mcp_ok(
        addr,
        &tok,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "W4-Type-Wall-Assembly",
            "host_category": "Wall",
            "layers": [
                { "name": "Gypsum", "function": "Finish2", "material_name": "Gypsum Board", "thickness_mm": 16.0, "thermal_conductivity_w_mk": 0.25, "density_kg_m3": 800.0 },
                { "name": "Stud", "function": "Structure", "material_name": "Timber Frame", "thickness_mm": 140.0, "thermal_conductivity_w_mk": 0.13, "density_kg_m3": 500.0, "structural": true },
                { "name": "Gypsum", "function": "Finish2", "material_name": "Gypsum Board", "thickness_mm": 16.0, "thermal_conductivity_w_mk": 0.25, "density_kg_m3": 800.0 }
            ],
            "core_start_idx": 1,
            "core_end_idx": 1
        }),
    )
    .await;
    let asm_id = asm["assembly"]["id"].as_u64().expect("asm_id");
    mcp_ok(addr, &tok, "revcraft_compound_assembly_assign", json!({ "assembly_id": asm_id, "element_ids": [w1, w2] })).await;

    mcp_ok(
        addr,
        &tok,
        "revcraft_place_hosted_opening",
        json!({ "host_wall_id": w1, "category": "Door", "offset_along_wall_m": 1.5, "width_m": 0.9, "height_m": 2.1, "sill_height_m": 0.0 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_place_hosted_opening",
        json!({ "host_wall_id": w1, "category": "Window", "offset_along_wall_m": 3.0, "width_m": 1.0, "height_m": 1.0, "sill_height_m": 1.2 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": -0.2, "length_x_m": 4.0, "width_y_m": 4.2, "height_z_m": 0.2 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Roof", "x_m": 0.0, "y_m": 0.0, "z_m": 3.0, "length_x_m": 4.0, "width_y_m": 4.2, "height_z_m": 0.3 }),
    )
    .await;

    let exported = mcp_ok(addr, &tok, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = exported["content"].as_str().expect("ifc4 content");
    let entities = parse_entities(step);

    assert!(entities.values().any(|(t, _)| t == "IFCWALLTYPE"), "expected IFCWALLTYPE");
    assert!(entities.values().any(|(t, _)| t == "IFCSLABTYPE"), "expected IFCSLABTYPE");
    assert!(entities.values().any(|(t, _)| t == "IFCROOFTYPE"), "expected IFCROOFTYPE");
    assert!(entities.values().any(|(t, _)| t == "IFCDOORTYPE"), "expected IFCDOORTYPE");
    assert!(entities.values().any(|(t, _)| t == "IFCWINDOWTYPE"), "expected IFCWINDOWTYPE");
    assert!(entities.values().any(|(t, _)| t == "IFCRELDEFINESBYTYPE"), "expected IFCRELDEFINESBYTYPE");

    // Verify type-level custom Pset uses non-reserved 'RevCraft_AssemblyType' (never Pset_*)
    assert!(
        entities.values().any(|(t, rhs)| t == "IFCPROPERTYSET" && rhs.contains("'RevCraft_AssemblyType'")),
        "expected type-level RevCraft_AssemblyType property set attached via IFCWALLTYPE.HasPropertySets"
    );

    // Verify validator passes with 0 errors and 0 warnings (no NoRelatedTypeObject, no false unattached PSE)
    let validation = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(validation["valid"].as_bool(), Some(true), "IFC4 must validate cleanly: {validation}");
    assert_eq!(
        validation["warnings"].as_array().map(Vec::len),
        Some(0),
        "type-attached Pset must NOT trigger unattached PSE warning: {validation}"
    );
}

#[tokio::test]
async fn wave4_tdd3_complete_qto_door_window_roof_space_base_quantities() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Door", "x_m": 1.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 1.2, "width_y_m": 0.2, "height_z_m": 2.2 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Window", "x_m": 3.0, "y_m": 0.0, "z_m": 0.8, "length_x_m": 1.8, "width_y_m": 0.2, "height_z_m": 1.5 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({ "category": "Roof", "x_m": 0.0, "y_m": 0.0, "z_m": 3.0, "length_x_m": 10.0, "width_y_m": 8.0, "height_z_m": 0.3 }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.20,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [5.0, 0.0], "name": "R-S" },
                { "start_m": [5.0, 0.0], "end_m": [5.0, 4.0], "name": "R-E" },
                { "start_m": [5.0, 4.0], "end_m": [0.0, 4.0], "name": "R-N" },
                { "start_m": [0.0, 4.0], "end_m": [0.0, 0.0], "name": "R-W" }
            ]
        }),
    )
    .await;
    mcp_ok(addr, &tok, "revcraft_detect_rooms", json!({ "apply": true })).await;

    let exported = mcp_ok(addr, &tok, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = exported["content"].as_str().expect("ifc4 content");
    let entities = parse_entities(step);

    let door_area = find_quantity_value(&entities, "Qto_DoorBaseQuantities", "Area").expect("Qto_DoorBaseQuantities.Area missing");
    assert!((door_area - 2.64).abs() < 0.02, "door area expected 2.64 m2, got {door_area}");
    let door_w = find_quantity_value(&entities, "Qto_DoorBaseQuantities", "Width").expect("Qto_DoorBaseQuantities.Width missing");
    assert!((door_w - 1.2).abs() < 0.02, "door width expected 1.2 m, got {door_w}");
    let door_h = find_quantity_value(&entities, "Qto_DoorBaseQuantities", "Height").expect("Qto_DoorBaseQuantities.Height missing");
    assert!((door_h - 2.2).abs() < 0.02, "door height expected 2.2 m, got {door_h}");

    let win_area = find_quantity_value(&entities, "Qto_WindowBaseQuantities", "Area").expect("Qto_WindowBaseQuantities.Area missing");
    assert!((win_area - 2.70).abs() < 0.02, "window area expected 2.70 m2, got {win_area}");

    let roof_area =
        find_quantity_value(&entities, "Qto_RoofBaseQuantities", "GrossArea").expect("Qto_RoofBaseQuantities.GrossArea missing");
    assert!((roof_area - 80.0).abs() < 0.05, "roof gross area expected 80.0 m2, got {roof_area}");

    let space_area =
        find_quantity_value(&entities, "Qto_SpaceBaseQuantities", "NetFloorArea").expect("Qto_SpaceBaseQuantities.NetFloorArea missing");
    let space_vol =
        find_quantity_value(&entities, "Qto_SpaceBaseQuantities", "NetVolume").expect("Qto_SpaceBaseQuantities.NetVolume missing");
    assert!((space_area - 20.0).abs() < 0.05, "space area expected 20.0 m2, got {space_area}");
    assert!((space_vol - 60.0).abs() < 0.1, "space vol expected 60.0 m3, got {space_vol}");

    let validation = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(validation["valid"].as_bool(), Some(true), "IFC4 must validate cleanly: {validation}");
    assert_eq!(validation["warnings"].as_array().map(Vec::len), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wave4_compound_wall_enforces_max_one_material_association() {
    let (addr, tok, _tmp) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    let layout = mcp_ok(
        addr,
        &tok,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "structural": true,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [6.0, 0.0], "name": "Brownstone Front" },
                { "start_m": [6.0, 0.0], "end_m": [6.0, 5.0], "name": "Unassigned Party Wall" }
            ]
        }),
    )
    .await;
    let wall_ids: Vec<u64> = layout["created_wall_ids"].as_array().expect("wall_ids").iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(wall_ids.len(), 2);

    fn related_objects_refs(rhs: &str) -> Vec<u64> {
        let open = rhs.find('(').expect("open paren");
        let close = rhs.rfind(')').expect("close paren");
        let inner = &rhs[open + 1..close];
        let list_open = inner.find('(').expect("RelatedObjects open");
        let list_close = inner.rfind(')').expect("RelatedObjects close");
        extract_refs(&inner[list_open + 1..list_close])
    }

    // Assign compound assembly ONLY to wall 0 first (tests partial stripping of shared base IFCRELASSOCIATESMATERIAL)
    mcp_ok(
        addr,
        &tok,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Exterior Brownstone Cavity",
            "host_category": "Wall",
            "core_start_idx": 1,
            "core_end_idx": 1,
            "apply_to_element_ids": [wall_ids[0]],
            "layers": [
                { "name": "Brownstone", "function": "Finish1", "material_name": "Brownstone", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 1.45, "density_kg_m3": 2250.0 },
                { "name": "CMU Core", "function": "Structure", "material_name": "CMU", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.10, "density_kg_m3": 2100.0, "structural": true }
            ]
        }),
    )
    .await;

    let exported = mcp_ok(addr, &tok, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = exported["content"].as_str().expect("ifc4 content");
    let entities = parse_entities(step);

    let mut mat_rel_count: BTreeMap<u64, usize> = BTreeMap::new();
    for (&rel_id, (etype, rhs)) in &entities {
        if etype == "IFCRELASSOCIATESMATERIAL" {
            let related = related_objects_refs(rhs);
            assert!(!related.is_empty(), "IFCRELASSOCIATESMATERIAL #{rel_id} must not have empty RelatedObjects ()");
            for elem_sid in related {
                *mat_rel_count.entry(elem_sid).or_insert(0) += 1;
            }
        }
    }
    let wall_steps: Vec<u64> = entities.iter().filter(|(_, (t, _))| t == "IFCWALL").map(|(&id, _)| id).collect();
    assert_eq!(wall_steps.len(), 2);
    for ws in &wall_steps {
        let c = mat_rel_count.get(ws).copied().unwrap_or(0);
        assert!(c <= 1, "ISO 16739-1 MaxOneMaterialAssociation: wall #{ws} has {c} IFCRELASSOCIATESMATERIAL refs (expected <= 1)");
    }
    assert_eq!(mat_rel_count.values().copied().sum::<usize>(), 1, "assigned wall 0 must have exactly 1 material rel");

    // Now assign ALL walls to the compound assembly (tests dropping the obsolete empty base IFCRELASSOCIATESMATERIAL)
    mcp_ok(
        addr,
        &tok,
        "revcraft_compound_assembly_upsert",
        json!({
            "id": 1,
            "name": "Exterior Brownstone Cavity",
            "host_category": "Wall",
            "core_start_idx": 1,
            "core_end_idx": 1,
            "apply_to_element_ids": [wall_ids[0], wall_ids[1]],
            "layers": [
                { "name": "Brownstone", "function": "Finish1", "material_name": "Brownstone", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 1.45, "density_kg_m3": 2250.0 },
                { "name": "CMU Core", "function": "Structure", "material_name": "CMU", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.10, "density_kg_m3": 2100.0, "structural": true }
            ]
        }),
    )
    .await;

    let exported2 = mcp_ok(addr, &tok, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step2 = exported2["content"].as_str().expect("ifc4 content 2");
    let entities2 = parse_entities(step2);

    let mut mat_rel_count2: BTreeMap<u64, usize> = BTreeMap::new();
    for (&rel_id, (etype, rhs)) in &entities2 {
        if etype == "IFCRELASSOCIATESMATERIAL" {
            let related = related_objects_refs(rhs);
            assert!(!related.is_empty(), "IFCRELASSOCIATESMATERIAL #{rel_id} must not have empty RelatedObjects ()");
            for elem_sid in related {
                *mat_rel_count2.entry(elem_sid).or_insert(0) += 1;
            }
        }
    }
    for (&ws, (t, _)) in &entities2 {
        if t == "IFCWALL" {
            let c = mat_rel_count2.get(&ws).copied().unwrap_or(0);
            assert_eq!(c, 1, "ISO 16739-1 MaxOneMaterialAssociation (all-assigned): wall #{ws} has {c} material rels");
        }
    }

    let validation = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(validation["valid"].as_bool(), Some(true), "IFC4 must validate cleanly: {validation}");
}
