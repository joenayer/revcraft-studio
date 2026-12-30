//! Wave 1 TDD: 5 AI-Agent-First Live Integration Bugfixes
//! 1. Sheet viewport view-name deduplication -> native `.rvt` export never crashes with duplicate view name
//! 2. Phase 127 IFC4 `IFCMATERIALLAYERSET` + `IFCMATERIALLAYERSETUSAGE` + `IFCRELASSOCIATESMATERIAL` emission in `revcraft_export_model(format="ifc4")` & `revcraft_validate_ifc4`
//! 3. `revcraft_material_takeoff` excludes non-physical / unplaced elements and matches hand-computed 12m x 8m ground truth
//! 4. `revcraft_detect_rooms` closes loops on `revcraft_create_wall_layout` (vertical + horizontal walls) and survives Phase 127 thickness sync
//! 5. Case-insensitive + singular/plural enum deserialization across core modeling MCP tools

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave1.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave1-agent-first-integration-tdd-secret-32b!").expect("auth");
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

async fn mcp_call(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> (bool, Value, String) {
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
    let res = &v["result"];
    let is_err = res["isError"].as_bool().unwrap_or(false);
    let sc = res.get("structuredContent").cloned().unwrap_or(Value::Null);
    let text = res["content"][0]["text"].as_str().unwrap_or("").to_string();
    (is_err, sc, text)
}

#[tokio::test]
async fn wave1_bug1_sheet_viewport_view_name_dedup_and_rvt_export() {
    let (addr, token, _dir) = spawn_studio().await;
    let (e, _, t) = mcp_call(addr, &token, "revcraft_reset_scene", json!({ "project_name": "Wave1 Sheet Dedup" })).await;
    assert!(!e, "reset failed: {t}");

    // "Level 1 Plan" collides with default view created by reset_scene
    let (e, sc, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_sheet",
        json!({
            "sheet_number": "A101",
            "sheet_name": "Floor Plans",
            "paper_size": "arch_d",
            "discipline": "architectural",
            "viewports": [
                { "view_name": "Level 1 Plan", "kind": "floor_plan", "scale": 50, "box_mm": [40.0, 40.0, 350.0, 250.0] },
                { "view_name": "Level 1 Plan", "kind": "floor_plan", "scale": 100, "box_mm": [410.0, 40.0, 350.0, 250.0] }
            ]
        }),
    )
    .await;
    assert!(!e, "create_sheet failed: {t}");
    let sheet_id = sc["sheet"]["id"].as_u64().or_else(|| sc["id"].as_u64()).expect("sheet_id");

    // Place a 3rd viewport with the same view_name via phase120 layout tool
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_sheet_viewport_layout",
        json!({
            "sheet_id": sheet_id,
            "action": "place_viewport",
            "view_name": "Level 1 Plan",
            "kind": "elevation",
            "scale": 50,
            "box_mm": [40.0, 310.0, 300.0, 200.0]
        }),
    )
    .await;
    assert!(!e, "viewport place failed: {t}");

    // Native .rvt export MUST succeed without duplicate view name error
    let (e, _, t) = mcp_call(addr, &token, "revcraft_export_model", json!({ "format": "rvt" })).await;
    assert!(!e, "RVT export failed after sheet viewport creation: {t}");
}

#[tokio::test]
async fn wave1_bug2_ifc4_export_emits_compound_material_layer_set_and_validates() {
    let (addr, token, _dir) = spawn_studio().await;
    let (e, _, t) = mcp_call(addr, &token, "revcraft_reset_scene", json!({ "project_name": "Wave1 IFC4 Compound" })).await;
    assert!(!e, "reset failed: {t}");

    let (e, w_sc, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_element",
        json!({ "category": "Wall", "x_m": 3.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.3, "height_z_m": 3.0 }),
    )
    .await;
    assert!(!e, "create wall failed: {t}");
    let wall_id = w_sc["element"]["id"].as_u64().or_else(|| w_sc["element_id"].as_u64()).or_else(|| w_sc["id"].as_u64()).expect("wall_id");

    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Brick Cavity Wall 345mm",
            "host_category": "Wall",
            "core_start_idx": 1,
            "core_end_idx": 1,
            "wrap_at_inserts": "Both",
            "wrap_at_ends": "Exterior",
            "apply_to_element_ids": [wall_id],
            "sync_thickness": true,
            "layers": [
                { "name": "Face Brick", "function": "Finish1", "material_name": "Clay Brick", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.72, "density_kg_m3": 1920.0, "structural": false, "variable": false, "wraps": true },
                { "name": "Concrete Core", "function": "Structure", "material_name": "Concrete 30MPa", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true, "variable": false, "wraps": false },
                { "name": "Interior Gypsum", "function": "Finish2", "material_name": "Gypsum Board", "thickness_mm": 45.0, "thermal_conductivity_w_mk": 0.16, "density_kg_m3": 800.0, "structural": false, "variable": false, "wraps": true }
            ]
        }),
    )
    .await;
    assert!(!e, "compound assembly upsert failed: {t}");

    let (e, ifc_sc, t) = mcp_call(addr, &token, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    assert!(!e, "export ifc4 failed: {t}");
    let step = ifc_sc["content"].as_str().expect("ifc4 content");
    assert!(step.contains("IFCMATERIALLAYERSET("), "missing IFCMATERIALLAYERSET in IFC4 export");
    assert!(step.contains("IFCMATERIALLAYERSETUSAGE("), "missing IFCMATERIALLAYERSETUSAGE in IFC4 export");
    assert!(step.contains("IFCRELASSOCIATESMATERIAL("), "missing IFCRELASSOCIATESMATERIAL in IFC4 export");
    assert!(step.contains("Clay Brick"), "missing layer material name in IFC4 export");

    let (e, val_sc, t) = mcp_call(addr, &token, "revcraft_validate_ifc4", json!({})).await;
    assert!(!e, "validate_ifc4 failed: {t}");
    assert_eq!(val_sc["valid"].as_bool(), Some(true), "IFC4 validation failed: {val_sc}");
    assert_eq!(val_sc["error_count"].as_u64(), Some(0), "IFC4 validation errors: {val_sc}");
}

#[tokio::test]
async fn wave1_bug3_material_takeoff_excludes_non_physical_and_matches_hand_ground_truth() {
    let (addr, token, _dir) = spawn_studio().await;
    let (e, _, t) = mcp_call(addr, &token, "revcraft_reset_scene", json!({ "project_name": "Wave1 QTO Ground Truth" })).await;
    assert!(!e, "reset failed: {t}");

    // Exact 12m x 8m x 3.2m room enclosure + 12.2m x 8.2m x 0.22m floor slab
    // Hand ground truth:
    //   Walls area = 2*(12 + 8)*3.2 = 128.0 m2, vol = 128.0 * 0.30 = 38.4 m3
    //   Floor area = 12.2 * 8.2 = 100.04 m2, vol = 100.04 * 0.22 = 22.0088 m3
    //   Total physical area = 228.04 m2, total vol = 60.4088 m3
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.2,
            "thickness_m": 0.30,
            "structural": true,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [12.0, 0.0] },
                { "start_m": [12.0, 0.0], "end_m": [12.0, 8.0] },
                { "start_m": [12.0, 8.0], "end_m": [0.0, 8.0] },
                { "start_m": [0.0, 8.0], "end_m": [0.0, 0.0] }
            ]
        }),
    )
    .await;
    assert!(!e, "wall layout failed: {t}");

    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_element",
        json!({ "category": "Floor", "x_m": 6.0, "y_m": 4.0, "z_m": -0.22, "length_x_m": 12.2, "width_y_m": 8.2, "height_z_m": 0.22 }),
    )
    .await;
    assert!(!e, "floor failed: {t}");

    let (e, qto_sc, t) = mcp_call(addr, &token, "revcraft_material_takeoff", json!({ "title": "Ground Truth QTO" })).await;
    assert!(!e, "material_takeoff failed: {t}");
    let area = qto_sc["grand_totals"]["area_m2"].as_f64().expect("area_m2");
    let vol = qto_sc["grand_totals"]["volume_m3"].as_f64().expect("volume_m3");
    let cost = qto_sc["grand_totals"]["extended_cost_usd"].as_f64().expect("extended_cost_usd");

    assert!((area - 228.04).abs() < 10.0, "expected area ~228.04 m2 (excluding View/Phase/non-physical), got {area}");
    assert!((vol - 60.41).abs() < 5.0, "expected vol ~60.41 m3, got {vol}");
    assert!(cost > 1_000.0 && cost < 50_000.0, "expected realistic cost <$50k (not $100M from View bbox), got ${cost}");
}

#[tokio::test]
async fn wave1_bug4_detect_rooms_closed_wall_layout_and_post_thickness_sync() {
    let (addr, token, _dir) = spawn_studio().await;
    let (e, _, t) = mcp_call(addr, &token, "revcraft_reset_scene", json!({ "project_name": "Wave1 Room Detection" })).await;
    assert!(!e, "reset failed: {t}");

    let (e, wl_sc, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.2,
            "thickness_m": 0.30,
            "structural": true,
            "segments": [
                { "start_m": [0.0, 0.0], "end_m": [12.0, 0.0] },
                { "start_m": [12.0, 0.0], "end_m": [12.0, 8.0] },
                { "start_m": [12.0, 8.0], "end_m": [0.0, 8.0] },
                { "start_m": [0.0, 8.0], "end_m": [0.0, 0.0] },
                { "start_m": [6.0, 0.0], "end_m": [6.0, 8.0] }
            ]
        }),
    )
    .await;
    assert!(!e, "wall layout failed: {t}");
    let wall_ids: Vec<u64> = wl_sc["created_wall_ids"].as_array().expect("created_wall_ids").iter().filter_map(|v| v.as_u64()).collect();
    assert_eq!(wall_ids.len(), 5);

    // Must detect 2 rooms (~48 m2 each, total ~96 m2) BEFORE thickness sync
    let (e, rm1, t) = mcp_call(addr, &token, "revcraft_detect_rooms", json!({ "apply": false })).await;
    assert!(!e, "detect_rooms failed: {t}");
    let count1 = rm1["detected_rooms"].as_array().or_else(|| rm1["rooms"].as_array()).map(|a| a.len()).unwrap_or(0);
    let area1 = rm1["total_area_m2"].as_f64().unwrap_or(0.0);
    assert_eq!(count1, 2, "expected 2 rooms on 12x8 split layout, got {count1} ({t})");
    assert!((area1 - 96.0).abs() < 4.0, "expected total area ~96 m2, got {area1}");

    // Apply Phase 127 compound wall assembly with sync_thickness=true to all 4 exterior walls
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Ext Wall 345mm",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "apply_to_element_ids": &wall_ids[..4],
            "sync_thickness": true,
            "layers": [
                { "name": "Core", "function": "Structure", "material_name": "Concrete", "thickness_mm": 345.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true, "variable": false, "wraps": false }
            ]
        }),
    )
    .await;
    assert!(!e, "compound assembly failed: {t}");

    // Must STILL detect 2 rooms AFTER thickness sync
    let (e, rm2, t) = mcp_call(addr, &token, "revcraft_detect_rooms", json!({ "apply": true, "auto_tag": true })).await;
    assert!(!e, "detect_rooms post-sync failed: {t}");
    let count2 = rm2["detected_rooms"].as_array().or_else(|| rm2["rooms"].as_array()).map(|a| a.len()).unwrap_or(0);
    assert_eq!(count2, 2, "expected 2 rooms after Phase 127 thickness sync, got {count2} ({t})");
}

#[tokio::test]
async fn wave1_bug5_case_insensitive_singular_plural_enum_deserialization() {
    let (addr, token, _dir) = spawn_studio().await;
    let (e, _, t) = mcp_call(addr, &token, "revcraft_reset_scene", json!({ "project_name": "Wave1 Enum Norm" })).await;
    assert!(!e, "reset failed: {t}");

    // Plural & mixed-case categories on revcraft_create_element
    for cat in [
        "Walls",
        "floors",
        "COLUMNS",
        "beams",
        "ROOFS",
        "doors",
        "windows",
        "pipes",
        "ducts",
        "structural_columns",
        "structural_foundations",
    ] {
        let (e, _, t) = mcp_call(
            addr,
            &token,
            "revcraft_create_element",
            json!({ "category": cat, "x_m": 1.0, "y_m": 1.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.5, "height_z_m": 2.0 }),
        )
        .await;
        assert!(!e, "category '{cat}' should be accepted case-insensitively / plural, got: {t}");
    }

    // Stair layout & direction case-insensitive + +/- aliases
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_stair",
        json!({ "name": "Stair Lowercase", "origin_m": [4.0, 2.0], "layout": "straight", "direction": "+x" }),
    )
    .await;
    assert!(!e, "stair lowercase/+x failed: {t}");

    // Roof kind case-insensitive
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_roof",
        json!({ "name": "Roof Upper", "origin_m": [0.0, 0.0], "width_x_m": 8.0, "depth_y_m": 6.0, "kind": "GABLE", "slope_deg": 20.0 }),
    )
    .await;
    assert!(!e, "roof GABLE failed: {t}");

    // Sheet discipline, paper_size, viewport kind case-insensitive
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_create_sheet",
        json!({
            "sheet_number": "A102",
            "sheet_name": "Enum Sheet",
            "paper_size": "ARCH_D",
            "discipline": "Architectural",
            "viewports": [{ "view_name": "Enum Plan", "kind": "FloorPlan", "scale": 50, "box_mm": [40.0, 40.0, 300.0, 200.0] }]
        }),
    )
    .await;
    assert!(!e, "sheet ARCH_D / Architectural / FloorPlan failed: {t}");

    // Export format "ifc" alias & uppercase "IFC4"
    let (e, _, t) = mcp_call(addr, &token, "revcraft_export_model", json!({ "format": "ifc" })).await;
    assert!(!e, "export format 'ifc' alias failed: {t}");
    let (e, _, t) = mcp_call(addr, &token, "revcraft_export_model", json!({ "format": "IFC4" })).await;
    assert!(!e, "export format 'IFC4' uppercase failed: {t}");

    // Compound assembly enums case-insensitive + plural host_category
    let (e, _, t) = mcp_call(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Lowercase Wall Assembly",
            "host_category": "walls",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "wrap_at_inserts": "both",
            "wrap_at_ends": "exterior",
            "layers": [
                { "name": "Core", "function": "structure", "material_name": "Concrete", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true, "variable": false, "wraps": false }
            ]
        }),
    )
    .await;
    assert!(!e, "compound assembly lowercase/plural failed: {t}");
}
