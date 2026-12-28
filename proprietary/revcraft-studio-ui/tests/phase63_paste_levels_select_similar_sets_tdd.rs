//! Phase 63 TDD Suite: Revit Multi-Story & Selection/View Parity —
//! Paste Aligned to Selected Levels, Select All Instances & Filtered Query (SA),
//! and Saved Selection Sets (Save/Load/List/Delete), plus MCP tools #190-#192 (192 total).
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn json_req(addr: SocketAddr, method: Method, path: &str, bearer: &str, body: Option<serde_json::Value>) -> (StatusCode, Vec<u8>) {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {bearer}"));
    let req = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(serde_json::to_vec(&v).unwrap())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

async fn spawn_phase63_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase63.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase63-paste-levels-sa-sets-secret-key-32b!".to_vec()).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let alice = auth.issue_jwt("alice", 3600, now, None).unwrap();
    let bob = auth.issue_jwt("bob", 3600, now, None).unwrap();
    let viewer = auth.issue_jwt("viewer", 3600, now, None).unwrap();
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "bob", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer", Role::Viewer, now).unwrap();
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (dir, addr, alice, bob, viewer)
}

async fn mcp_call(addr: SocketAddr, bearer: &str, method: &str, params: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let (status, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        bearer,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        })),
    )
    .await;
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, body)
}

#[tokio::test]
async fn phase63_paste_aligned_to_levels_z_shift_hosted_remap_guards_and_undo_redo() {
    let (_dir, addr, alice, bob, viewer) = spawn_phase63_studio().await;

    // Add Level 3 at 7.2 m
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/levels",
        &alice,
        Some(json!({ "name": "Level 3", "elevation_m": 7.2, "building_story": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Create a Wall on Level 1, a hosted Door on that wall, and a Column on Level 1
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &alice,
        Some(json!({
            "category": "Wall",
            "x_m": 10.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 6.0, "width_y_m": 0.25, "height_z_m": 3.0,
            "level_name": "Level 1",
            "yaw_deg": 30.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let wall_id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"].as_u64().unwrap() as u32;

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &alice,
        Some(json!({
            "host_wall_id": wall_id,
            "category": "Door",
            "offset_along_wall_m": 2.0,
            "sill_height_m": 0.0,
            "width_m": 0.9,
            "height_m": 2.1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "opening create: {}", String::from_utf8_lossy(&bytes));
    let door_id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["element"]["id"].as_u64().unwrap() as u32;

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &alice,
        Some(json!({
            "category": "Beam",
            "x_m": 15.0, "y_m": 2.0, "z_m": 0.0,
            "length_x_m": 4.0, "width_y_m": 0.3, "height_z_m": 0.5,
            "level_name": "Level 1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let col_id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"].as_u64().unwrap() as u32;

    let (_, scene_before_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let count_before = serde_json::from_slice::<serde_json::Value>(&scene_before_bytes).unwrap()["elements"].as_array().unwrap().len();

    // Viewer RBAC -> 403
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &viewer,
        Some(json!({ "element_ids": [wall_id], "target_level_names": ["Level 2"] })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Bob leases Structure workset -> pasting Column must fail atomically with 409
    let (st, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Structure/borrow"),
        &bob,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [wall_id, col_id], "target_level_names": ["Level 2"] })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Structure/release"),
        &bob,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // Paste Wall + hosted Door + Column to Level 1 (skipped!), Level 2 (+3.6m), Level 3 (+7.2m)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({
            "element_ids": [wall_id, door_id, col_id],
            "target_level_names": ["Level 1", "Level 2", "Level 3"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "paste failed: {}", String::from_utf8_lossy(&bytes));
    let resp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp["created_count"], 6);
    assert_eq!(resp["skipped_same_level"], 3);
    let created_ids: Vec<u32> = resp["created_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(created_ids.len(), 6);

    // Verify scene elements shifted to Z=3.6 and Z=7.2 and yaw preserved
    let (_, scene_after_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene_after: serde_json::Value = serde_json::from_slice(&scene_after_bytes).unwrap();
    let elems = scene_after["elements"].as_array().unwrap();
    assert_eq!(elems.len(), count_before + 6);

    let pasted_walls: Vec<&serde_json::Value> =
        elems.iter().filter(|e| created_ids.contains(&(e["id"].as_u64().unwrap() as u32)) && e["category"] == "Wall").collect();
    assert_eq!(pasted_walls.len(), 2);
    let mut z_mins: Vec<f64> = pasted_walls.iter().map(|w| w["bbox_min_m"][2].as_f64().unwrap()).collect();
    z_mins.sort_by(|a, b| a.total_cmp(b));
    assert!((z_mins[0] - 3.6).abs() < 0.02, "expected L2 wall Z=3.6, got {}", z_mins[0]);
    assert!((z_mins[1] - 7.2).abs() < 0.02, "expected L3 wall Z=7.2, got {}", z_mins[1]);
    for pw in &pasted_walls {
        let yaw_deg = pw["yaw_rad"].as_f64().unwrap().to_degrees();
        assert!((yaw_deg - 30.0).abs() < 0.05, "expected yaw 30 deg, got {yaw_deg}");
    }

    // 1-step Undo removes all 6 copies; 1-step Redo restores all 6 copies
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, scene_undo_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&scene_undo_bytes).unwrap()["elements"].as_array().unwrap().len(), count_before);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, scene_redo_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&scene_redo_bytes).unwrap()["elements"].as_array().unwrap().len(),
        count_before + 6
    );
}

#[tokio::test]
async fn phase63_select_all_instances_sa_filters_and_hidden_respect() {
    let (_dir, addr, alice, _bob, viewer) = spawn_phase63_studio().await;

    // Fetch demo scene elements
    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&scene_bytes).unwrap();
    let elems = scene["elements"].as_array().unwrap();
    let first_wall = elems.iter().find(|e| e["category"] == "Wall").unwrap();
    let wall_id = first_wall["id"].as_u64().unwrap() as u32;
    let all_walls_count = elems.iter().filter(|e| e["category"] == "Wall").count();
    assert!(all_walls_count >= 2);

    // Empty filter -> 400
    let (st, _) = json_req(addr, Method::POST, "/api/studio/elements/select-instances", &viewer, Some(json!({}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // SA by source_element_id (Viewer allowed)
    let (st, bytes) =
        json_req(addr, Method::POST, "/api/studio/elements/select-instances", &viewer, Some(json!({ "source_element_id": wall_id }))).await;
    assert_eq!(st, StatusCode::OK, "SA failed: {}", String::from_utf8_lossy(&bytes));
    let resp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp["matched_count"].as_u64().unwrap() as usize, all_walls_count);
    assert_eq!(resp["by_category"]["Wall"].as_u64().unwrap() as usize, all_walls_count);

    // Hide one wall -> include_hidden: false excludes it; include_hidden: true includes it
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &alice,
        Some(json!({ "action": "hide", "element_ids": [wall_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/select-instances",
        &viewer,
        Some(json!({ "category": "Wall", "include_hidden": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let resp_vis: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp_vis["matched_count"].as_u64().unwrap() as usize, all_walls_count - 1);

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/select-instances",
        &viewer,
        Some(json!({ "category": "Wall", "include_hidden": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let resp_all: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp_all["matched_count"].as_u64().unwrap() as usize, all_walls_count);

    // Explicit workset filter
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/select-instances",
        &viewer,
        Some(json!({ "workset": "Architecture", "include_hidden": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["matched_count"].as_u64().unwrap() >= all_walls_count as u64);
}

#[tokio::test]
async fn phase63_selection_sets_save_list_load_delete_pruning_and_undo_redo() {
    let (_dir, addr, alice, _bob, viewer) = spawn_phase63_studio().await;

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let elems = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"].as_array().unwrap().clone();
    let id1 = elems[0]["id"].as_u64().unwrap() as u32;
    let id2 = elems[1]["id"].as_u64().unwrap() as u32;

    // Viewer can list (empty initially), cannot save or delete
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["sets"].as_array().unwrap().len(), 0);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/selection-sets",
        &viewer,
        Some(json!({ "name": "Core Walls", "element_ids": [id1, id2] })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Save selection set
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/selection-sets",
        &alice,
        Some(json!({ "name": "Core Walls", "element_ids": [id1, id2] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "save set: {}", String::from_utf8_lossy(&bytes));
    let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(saved["name"], "Core Walls");
    assert_eq!(saved["count"], 2);

    // List reflects saved set
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let listed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(listed["sets"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sets"][0]["name"], "Core Walls");

    // Undo removes saved set; Redo restores it
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["sets"].as_array().unwrap().len(), 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["sets"].as_array().unwrap().len(), 1);

    // Deleting an element prunes it from the saved selection set
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{id2}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &viewer, None).await;
    let after_del: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_del["sets"][0]["element_ids"], json!([id1]));

    // Delete selection set + Undo restores
    let (st, _) = json_req(addr, Method::DELETE, "/api/studio/selection-sets/Core%20Walls", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, "/api/studio/selection-sets/MissingSet", &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["sets"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn phase63_mcp_192_tools_call_and_error_contracts() {
    let (_dir, addr, alice, _bob, viewer) = spawn_phase63_studio().await;

    let (st, list_body) = mcp_call(addr, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_body["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 225, "expected 213 MCP tools, got {}", tools.len());
    for name in ["revcraft_paste_aligned_levels", "revcraft_select_instances", "revcraft_manage_selection_set"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Select instances via MCP (Viewer allowed)
    let (st, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_select_instances", "arguments": { "category": "Wall" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(res["result"]["isError"], true, "select_instances MCP err: {res}");
    let sc = &res["result"]["structuredContent"];
    let wall_ids: Vec<u32> = sc["element_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert!(!wall_ids.is_empty());

    // Paste aligned levels via MCP (Editor)
    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_paste_aligned_levels",
            "arguments": { "element_ids": [wall_ids[0]], "target_level_names": ["Level 2"] }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(res["result"]["isError"], true, "paste MCP err: {res}");
    assert_eq!(res["result"]["structuredContent"]["created_count"], 1);

    // Manage selection set via MCP: save (Editor), load (Viewer), list (Viewer), delete (Editor)
    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_selection_set",
            "arguments": { "action": "save", "name": "MCP Walls", "element_ids": wall_ids }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(res["result"]["isError"], true, "save set MCP err: {res}");

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({
            "name": "revcraft_manage_selection_set",
            "arguments": { "action": "load", "name": "MCP Walls" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(res["result"]["isError"], true, "load set MCP err: {res}");
    assert_eq!(res["result"]["structuredContent"]["name"], "MCP Walls");

    // Viewer cannot save via MCP
    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({
            "name": "revcraft_manage_selection_set",
            "arguments": { "action": "save", "name": "Forbidden", "element_ids": [wall_ids[0]] }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);

    // Unknown field rejected
    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_select_instances",
            "arguments": { "category": "Wall", "bogus_field": 1 }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
}

#[tokio::test]
async fn phase63_edge_cases_bounds_caps_duplicates_and_reset() {
    let (_dir, addr, alice, _bob, _viewer) = spawn_phase63_studio().await;

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let elems = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"].as_array().unwrap().clone();
    let wall_id = elems.iter().find(|e| e["category"] == "Wall").unwrap()["id"].as_u64().unwrap() as u32;

    // Duplicate target_level_names -> 400
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [wall_id], "target_level_names": ["Level 2", "level 2"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Non-existent target level -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [wall_id], "target_level_names": ["Level 99"] })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // All same level -> 400 (nothing to paste)
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [wall_id], "target_level_names": ["Level 1"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Duplicate element_ids -> 400
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [wall_id, wall_id], "target_level_names": ["Level 2"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Selection set with slash or empty name -> 400
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/selection-sets", &alice, Some(json!({ "name": "bad/name", "element_ids": [wall_id] })))
            .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Save a set, then reset scene -> selection sets cleared
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/selection-sets", &alice, Some(json!({ "name": "Temp Set", "element_ids": [wall_id] })))
            .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/selection-sets", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["sets"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn phase63_hosted_remap_bounds_filters_caps_redo_and_mcp_contracts() {
    let (_dir, addr, alice, _bob, viewer) = spawn_phase63_studio().await;

    let (st, wall_bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &alice,
        Some(json!({
            "category": "Wall",
            "x_m": 12.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 6.0, "width_y_m": 0.25, "height_z_m": 3.0,
            "level_name": "Level 1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let wall_id = serde_json::from_slice::<serde_json::Value>(&wall_bytes).unwrap()["id"].as_u64().unwrap() as u32;

    let (st, door_bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &alice,
        Some(json!({
            "host_wall_id": wall_id,
            "category": "Door",
            "offset_along_wall_m": 2.0,
            "sill_height_m": 0.0,
            "width_m": 0.9,
            "height_m": 2.1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let door_id = serde_json::from_slice::<serde_json::Value>(&door_bytes).unwrap()["element"]["id"].as_u64().unwrap() as u32;

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let elems = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"].as_array().unwrap().clone();
    let all_ids: Vec<u32> = elems.iter().map(|e| e["id"].as_u64().unwrap() as u32).collect();

    // 1. Hosted Door + host Wall pasted together to Level 2 -> door host_wall_id remaps to copied wall ID
    //    and multi-level copy generates distinct marks.
    let (st, _) = json_req(addr, Method::POST, "/api/studio/levels", &alice, Some(json!({ "name": "Level 3", "elevation_m": 6.4 }))).await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({
            "element_ids": [wall_id, door_id],
            "target_level_names": ["Level 2", "Level 3"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "hosted paste failed: {}", String::from_utf8_lossy(&bytes));
    let paste_val: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(paste_val["created_count"], 4);
    let created_ids: Vec<u32> = paste_val["created_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();

    let (_, scene_after) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let elems_after = serde_json::from_slice::<serde_json::Value>(&scene_after).unwrap()["elements"].as_array().unwrap().clone();
    let l2_wall = elems_after.iter().find(|e| e["id"] == created_ids[0]).unwrap();
    let l2_door = elems_after.iter().find(|e| e["id"] == created_ids[1]).unwrap();
    let l3_wall = elems_after.iter().find(|e| e["id"] == created_ids[2]).unwrap();
    let l3_door = elems_after.iter().find(|e| e["id"] == created_ids[3]).unwrap();
    assert_eq!(l2_door["host_wall_id"].as_u64(), Some(u64::from(created_ids[0])));
    assert_eq!(l3_door["host_wall_id"].as_u64(), Some(u64::from(created_ids[2])));
    assert_ne!(l2_wall["mark"], l3_wall["mark"], "multi-level copies must receive distinct unique marks");
    assert_ne!(l2_door["mark"], l3_door["mark"]);

    // 2. Standalone Door pasted without its host wall -> host_wall_id detached (null)
    let (st, _) = json_req(addr, Method::POST, "/api/studio/levels", &alice, Some(json!({ "name": "Level 4", "elevation_m": 9.6 }))).await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [door_id], "target_level_names": ["Level 4"] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let solo_door_id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["created_ids"][0].as_u64().unwrap();
    let (_, scene_solo) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let solo_door = serde_json::from_slice::<serde_json::Value>(&scene_solo).unwrap()["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == solo_door_id)
        .unwrap()
        .clone();
    assert!(solo_door["host_wall_id"].is_null(), "standalone pasted door must detach host_wall_id");

    // 3. Z-bounds (+/-10,000 m) overflow rejection -> 400
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/levels", &alice, Some(json!({ "name": "Stratosphere", "elevation_m": 9999.5 }))).await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": [wall_id], "target_level_names": ["Stratosphere"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "Z > 10,000 m must be rejected");

    // 4. MAX_PASTE_OUTPUT_ELEMENTS (256) cap -> 400 (create 24 extra levels, paste all 11 starter elements -> 11*24 = 264 > 256)
    let mut many_levels = Vec::new();
    for i in 10..34 {
        let name = format!("CapLvl{i}");
        let (st, _) =
            json_req(addr, Method::POST, "/api/studio/levels", &alice, Some(json!({ "name": name, "elevation_m": (i as f64) * 3.0 })))
                .await;
        assert_eq!(st, StatusCode::CREATED);
        many_levels.push(name);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/paste-aligned-levels",
        &alice,
        Some(json!({ "element_ids": all_ids, "target_level_names": many_levels })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "paste output > 256 must be rejected");

    // 5. SA filter matrix: match_type, match_level, match_workset, mark_contains, invalid filters -> 400, missing source -> 404
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/select-instances",
        &alice,
        Some(json!({ "source_element_id": wall_id, "match_type": true, "match_level": true, "match_workset": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sa_l1: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(sa_l1["matched_count"].as_u64().unwrap() >= 1);
    assert!(sa_l1["by_level"].get("Level 1").is_some());
    assert!(sa_l1["by_level"].get("Level 2").is_none());

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/select-instances",
        &alice,
        Some(json!({ "category": "Wall", "mark_contains": "W" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["matched_count"].as_u64().unwrap() >= 1);

    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/elements/select-instances", &alice, Some(json!({ "source_element_id": 999_999 }))).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    for bad_body in [json!({ "category": "   " }), json!({ "level_name": "bad\nlevel" }), json!({ "workset": "" })] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/elements/select-instances", &alice, Some(bad_body)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 6. Selection-set dot-segment rejection, overwrite Undo/Redo, idempotent no-op save, Delete-Redo pruning, and 64-set cap
    for bad_name in [".", "..", "  ..  "] {
        let (st, _) =
            json_req(addr, Method::POST, "/api/studio/selection-sets", &alice, Some(json!({ "name": bad_name, "element_ids": [wall_id] })))
                .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    let (st, bytes) =
        json_req(addr, Method::POST, "/api/studio/selection-sets", &alice, Some(json!({ "name": "Core", "element_ids": [wall_id] }))).await;
    assert_eq!(st, StatusCode::CREATED);
    let depth1 = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["undo_depth"].as_u64().unwrap();

    // Idempotent no-op save must not push an extra undo frame
    let (st, bytes) =
        json_req(addr, Method::POST, "/api/studio/selection-sets", &alice, Some(json!({ "name": "Core", "element_ids": [wall_id] }))).await;
    assert_eq!(st, StatusCode::CREATED);
    let depth_noop = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["undo_depth"].as_u64().unwrap();
    assert_eq!(depth_noop, depth1, "idempotent no-op save must not grow undo stack");

    // Overwrite -> Undo restores [wall_id], Redo restores [wall_id, door_id]
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/selection-sets",
        &alice,
        Some(json!({ "name": "Core", "element_ids": [wall_id, door_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_u) = json_req(addr, Method::GET, "/api/studio/selection-sets", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_u).unwrap()["sets"][0]["count"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_r) = json_req(addr, Method::GET, "/api/studio/selection-sets", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_r).unwrap()["sets"][0]["count"], 2);

    // Delete door_id -> Undo -> Redo must keep door_id pruned from "Core"
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{door_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_del_redo) = json_req(addr, Method::GET, "/api/studio/selection-sets", &alice, None).await;
    let core_ids =
        serde_json::from_slice::<serde_json::Value>(&list_del_redo).unwrap()["sets"][0]["element_ids"].as_array().unwrap().clone();
    assert!(!core_ids.iter().any(|v| v.as_u64() == Some(u64::from(door_id))), "Delete Redo must prune deleted element from selection sets");

    // 7. MCP revcraft_manage_selection_set: list, delete, Viewer delete refusal, invalid action
    let (st, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_selection_set", "arguments": { "action": "list" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_manage_selection_set", "arguments": { "action": "delete", "name": "Core" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true, "Viewer must not delete selection sets via MCP");

    let (st, res) =
        mcp_call(addr, &alice, "tools/call", json!({ "name": "revcraft_manage_selection_set", "arguments": { "action": "bogus" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);

    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_selection_set", "arguments": { "action": "delete", "name": "Core" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    // 8. MAX_SELECTION_SETS (64) cap -> 65th set rejected with 400
    for i in 0..64 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/selection-sets",
            &alice,
            Some(json!({ "name": format!("Set-{i:02}"), "element_ids": [wall_id] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/selection-sets",
        &alice,
        Some(json!({ "name": "Set-64-Overflow", "element_ids": [wall_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "65th selection set must be rejected");
}
