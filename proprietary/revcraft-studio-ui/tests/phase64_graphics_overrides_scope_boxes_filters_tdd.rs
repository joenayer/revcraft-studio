//! Phase 64 TDD: Revit View Graphics & Selection Box Parity:
//! 1. Override Graphics in View by Element (EOD) (`GET/POST /api/studio/view/overrides`, MCP `#193 revcraft_override_element_graphics`)
//! 2. Selection Box (BX — Fit 3D Section Box to Selection) (`POST /api/studio/section-box/from-selection`, MCP `#194 revcraft_selection_box_bx`)
//! 3. Rule-Based View Filters (VV/VG) (`GET/POST /api/studio/view/filters`, `DELETE /api/studio/view/filters/{name}`, MCP `#195 revcraft_manage_view_filter`)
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

async fn spawn_phase64_studio() -> (TempDir, SocketAddr, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase64.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase64-graphics-scope-filters-secret-32b!".to_vec()).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let alice = auth.issue_jwt("alice", 3600, now, None).unwrap();
    let viewer = auth.issue_jwt("viewer", 3600, now, None).unwrap();
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer", Role::Viewer, now).unwrap();
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (dir, addr, alice, viewer)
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
async fn phase64_override_graphics_eod_apply_clear_pruning_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer) = spawn_phase64_studio().await;
    let _ = DEFAULT_STUDIO_PROJECT_ID;

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let elems = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"].as_array().unwrap().clone();
    let wall_id = elems.iter().find(|e| e["category"] == "Wall").unwrap()["id"].as_u64().unwrap() as u32;
    let slab_id = elems.iter().find(|e| e["category"] == "Floor").unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer can GET, cannot POST
    let (st, _) = json_req(addr, Method::GET, "/api/studio/view/overrides", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &viewer,
        Some(json!({ "element_ids": [wall_id], "color_hex": "#E63946", "transparency_pct": 35, "halftone": true, "line_weight": 4 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Invalid inputs -> 400 / 404
    for bad in [
        json!({ "element_ids": [], "color_hex": "#E63946" }),
        json!({ "element_ids": [wall_id, wall_id], "color_hex": "#E63946" }),
        json!({ "element_ids": [wall_id], "color_hex": "red" }),
        json!({ "element_ids": [wall_id], "transparency_pct": 95 }),
        json!({ "element_ids": [wall_id], "line_weight": 0 }),
        json!({ "element_ids": [wall_id], "line_weight": 17 }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/view/overrides", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &alice,
        Some(json!({ "element_ids": [999_999], "color_hex": "#E63946" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Apply graphic overrides on wall_id & slab_id
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &alice,
        Some(json!({
            "element_ids": [wall_id, slab_id],
            "color_hex": "#e63946",
            "transparency_pct": 35,
            "halftone": true,
            "line_weight": 4
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "apply overrides failed: {}", String::from_utf8_lossy(&bytes));
    let val: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(val["updated_count"], 2);
    assert_eq!(val["total_overrides"], 2);
    let depth1 = val["undo_depth"].as_u64().unwrap();

    // Idempotent no-op apply does NOT increment undo_depth
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &alice,
        Some(json!({
            "element_ids": [wall_id, slab_id],
            "color_hex": "#E63946",
            "transparency_pct": 35,
            "halftone": true,
            "line_weight": 4
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["undo_depth"].as_u64().unwrap(), depth1);

    // Clear wall_id override -> Undo restores it -> Redo clears it again
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/view/overrides", &alice, Some(json!({ "element_ids": [wall_id], "clear": true }))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_clear) = json_req(addr, Method::GET, "/api/studio/view/overrides", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_after_clear).unwrap()["total_overrides"], 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_undo) = json_req(addr, Method::GET, "/api/studio/view/overrides", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_after_undo).unwrap()["total_overrides"], 2);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_redo) = json_req(addr, Method::GET, "/api/studio/view/overrides", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_after_redo).unwrap()["total_overrides"], 1);

    // Boundary: transparency_pct=90 valid, 91 invalid, empty override properties invalid
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &alice,
        Some(json!({ "element_ids": [wall_id], "transparency_pct": 90 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &alice,
        Some(json!({ "element_ids": [wall_id], "transparency_pct": 91 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/view/overrides", &alice, Some(json!({ "element_ids": [wall_id] }))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Delete slab_id -> verify pruned immediately -> Undo -> Redo must keep slab_id pruned from graphic_overrides
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{slab_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_right_after_del) = json_req(addr, Method::GET, "/api/studio/view/overrides", &alice, None).await;
    let ov_after_del = serde_json::from_slice::<serde_json::Value>(&list_right_after_del).unwrap()["overrides"].as_array().unwrap().clone();
    assert!(!ov_after_del.iter().any(|o| o["element_id"].as_u64() == Some(u64::from(slab_id))));
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_del_redo) = json_req(addr, Method::GET, "/api/studio/view/overrides", &alice, None).await;
    let overrides = serde_json::from_slice::<serde_json::Value>(&list_after_del_redo).unwrap()["overrides"].as_array().unwrap().clone();
    assert!(!overrides.iter().any(|o| o["element_id"].as_u64() == Some(u64::from(slab_id))));
}

#[tokio::test]
async fn phase64_selection_box_bx_fit_padding_clear_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer) = spawn_phase64_studio().await;

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let elems = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"].as_array().unwrap().clone();
    let wall_id = elems.iter().find(|e| e["category"] == "Wall").unwrap()["id"].as_u64().unwrap() as u32;
    let slab_id = elems.iter().find(|e| e["category"] == "Floor").unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer RBAC -> 403
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/section-box/from-selection",
        &viewer,
        Some(json!({ "element_ids": [wall_id], "padding_m": 0.5 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Invalid inputs -> 400 / 404
    for bad in [
        json!({ "element_ids": [], "padding_m": 0.5 }),
        json!({ "element_ids": [wall_id, wall_id], "padding_m": 0.5 }),
        json!({ "element_ids": [wall_id], "padding_m": -0.5 }),
        json!({ "element_ids": [wall_id], "padding_m": 55.0 }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/section-box/from-selection", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/section-box/from-selection",
        &alice,
        Some(json!({ "element_ids": [999_999], "padding_m": 0.5 })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Fit 3D section box around wall_id + slab_id with 1.0 m padding
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/section-box/from-selection",
        &alice,
        Some(json!({ "element_ids": [wall_id, slab_id], "padding_m": 1.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "BX fit failed: {}", String::from_utf8_lossy(&bytes));
    let bx: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(bx["section_box"]["enabled"], true);
    assert_eq!(bx["fitted_count"], 2);
    let min_x = bx["section_box"]["min_m"][0].as_f64().unwrap();
    let max_x = bx["section_box"]["max_m"][0].as_f64().unwrap();
    assert!(max_x > min_x + 1.5);
    let depth1 = bx["undo_depth"].as_u64().unwrap();

    // Idempotent no-op BX does NOT grow undo_depth
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/section-box/from-selection",
        &alice,
        Some(json!({ "element_ids": [wall_id, slab_id], "padding_m": 1.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["undo_depth"].as_u64().unwrap(), depth1);

    // Clear BX -> Undo restores enabled section box -> Redo clears it again
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/section-box/from-selection", &alice, Some(json!({ "clear": true }))).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["section_box"]["enabled"], false);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, sb_u) = json_req(addr, Method::GET, "/api/studio/section-box", &alice, None).await;
    let sb_u_val: serde_json::Value = serde_json::from_slice(&sb_u).unwrap();
    assert_eq!(sb_u_val["enabled"], true);
    assert!((sb_u_val["min_m"][0].as_f64().unwrap() - min_x).abs() < 1e-6);
    assert!((sb_u_val["max_m"][0].as_f64().unwrap() - max_x).abs() < 1e-6);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, sb_r) = json_req(addr, Method::GET, "/api/studio/section-box", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&sb_r).unwrap()["enabled"], false);

    // Valid padding_m boundaries (0.0 and 50.0)
    for pad in [0.0_f64, 50.0_f64] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/section-box/from-selection",
            &alice,
            Some(json!({ "element_ids": [wall_id], "padding_m": pad })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
}

#[tokio::test]
async fn phase64_view_filters_vv_upsert_match_delete_caps_and_undo_redo() {
    let (_dir, addr, alice, viewer) = spawn_phase64_studio().await;

    // Viewer RBAC
    let (st, _) = json_req(addr, Method::GET, "/api/studio/view/filters", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/filters",
        &viewer,
        Some(json!({ "name": "Fire Walls", "category": "Wall", "color_hex": "#D62828" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Invalid inputs -> 400
    for bad in [
        json!({ "name": "..", "category": "Wall" }),
        json!({ "name": "Bad/Slash", "category": "Wall" }),
        json!({ "name": "NoPredicates", "color_hex": "#2A9D8F" }),
        json!({ "name": "BadColor", "category": "Wall", "color_hex": "#12345" }),
        json!({ "name": "BadTrans", "category": "Wall", "transparency_pct": 99 }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/view/filters", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    // Nonexistent filter delete -> 404; Viewer delete -> 403
    let (st, _) = json_req(addr, Method::DELETE, "/api/studio/view/filters/DoesNotExist", &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::DELETE, "/api/studio/view/filters/DoesNotExist", &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Upsert View Filter matching Level 1 Walls
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/filters",
        &alice,
        Some(json!({
            "name": "L1 Walls",
            "category": "Wall",
            "level_name": "Level 1",
            "color_hex": "#2A9D8F",
            "transparency_pct": 20,
            "halftone": false,
            "visible": true,
            "enabled": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "filter upsert failed: {}", String::from_utf8_lossy(&bytes));
    let val: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(val["filter"]["matched_count"].as_u64().unwrap() >= 1);
    let depth1 = val["undo_depth"].as_u64().unwrap();

    // Idempotent no-op upsert does not grow undo stack
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/filters",
        &alice,
        Some(json!({
            "name": "L1 Walls",
            "category": "Wall",
            "level_name": "Level 1",
            "color_hex": "#2A9D8F",
            "transparency_pct": 20,
            "halftone": false,
            "visible": true,
            "enabled": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["undo_depth"].as_u64().unwrap(), depth1);

    // Delete -> Undo -> Redo
    let (st, _) = json_req(addr, Method::DELETE, "/api/studio/view/filters/L1%20Walls", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_u) = json_req(addr, Method::GET, "/api/studio/view/filters", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_u).unwrap()["total_filters"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_r) = json_req(addr, Method::GET, "/api/studio/view/filters", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&list_r).unwrap()["total_filters"], 0);

    // Cap at MAX_VIEW_FILTERS (32) -> updating an existing filter still succeeds, 33rd new filter rejected with 400
    for i in 0..32 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/view/filters",
            &alice,
            Some(json!({ "name": format!("F-{i:02}"), "category": "Wall" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/filters",
        &alice,
        Some(json!({ "name": "F-00", "category": "Wall", "workset": "Architecture", "mark_contains": "W" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/view/filters", &alice, Some(json!({ "name": "F-Overflow", "category": "Wall" }))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase64_mcp_195_tools_call_and_error_contracts() {
    let (_dir, addr, alice, viewer) = spawn_phase64_studio().await;

    let (st, list_res) = mcp_call(addr, &alice, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 264, "expected 264 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_override_element_graphics"));
    assert!(names.contains(&"revcraft_selection_box_bx"));
    assert!(names.contains(&"revcraft_manage_view_filter"));

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let wall_id = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["category"] == "Wall")
        .unwrap()["id"]
        .as_u64()
        .unwrap() as u32;

    // #193 revcraft_override_element_graphics: apply (Alice), LIST case-insensitive (Viewer), apply/clear (Viewer refused with FORBIDDEN), unknown action, unknown field rejected
    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_override_element_graphics",
            "arguments": { "action": "apply", "element_ids": [wall_id], "color_hex": "#F4A261", "transparency_pct": 25 }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_override_element_graphics", "arguments": { "action": "LIST" } }))
            .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_override_element_graphics", "arguments": { "action": "apply", "element_ids": [wall_id], "halftone": true } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_override_element_graphics", "arguments": { "action": "clear", "element_ids": [wall_id] } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (st, res) =
        mcp_call(addr, &alice, "tools/call", json!({ "name": "revcraft_override_element_graphics", "arguments": { "action": "bogus" } }))
            .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);

    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_override_element_graphics", "arguments": { "action": "list", "bogus": 1 } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);

    // #194 revcraft_selection_box_bx: fit (Alice), STATUS case-insensitive (Viewer), fit/clear (Viewer refused with INSUFFICIENT_ROLE), clear (Alice)
    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_selection_box_bx",
            "arguments": { "action": "fit", "element_ids": [wall_id], "padding_m": 0.5 }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_selection_box_bx", "arguments": { "action": "STATUS" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_selection_box_bx", "arguments": { "action": "fit", "element_ids": [wall_id] } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (st, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_selection_box_bx", "arguments": { "action": "clear" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (st, res) =
        mcp_call(addr, &alice, "tools/call", json!({ "name": "revcraft_selection_box_bx", "arguments": { "action": "clear" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    // #195 revcraft_manage_view_filter: upsert, LIST (Viewer), Viewer upsert/delete refused, delete nonexistent -> NOT_FOUND, delete (Alice)
    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_view_filter",
            "arguments": { "action": "upsert", "name": "Mech Highlight", "category": "Wall", "color_hex": "#264653", "visible": true }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_view_filter", "arguments": { "action": "LIST" } })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_manage_view_filter", "arguments": { "action": "upsert", "name": "ViewerFilter", "category": "Wall" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (st, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_manage_view_filter", "arguments": { "action": "delete", "name": "Mech Highlight" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_view_filter", "arguments": { "action": "delete", "name": "DoesNotExist" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    let (st, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_view_filter", "arguments": { "action": "delete", "name": "Mech Highlight" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false);
}

#[tokio::test]
async fn phase64_reset_scene_clears_overrides_scope_boxes_and_filters() {
    let (_dir, addr, alice, _viewer) = spawn_phase64_studio().await;

    let (_, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let wall_id = serde_json::from_slice::<serde_json::Value>(&scene_bytes).unwrap()["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["category"] == "Wall")
        .unwrap()["id"]
        .as_u64()
        .unwrap() as u32;

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/overrides",
        &alice,
        Some(json!({ "element_ids": [wall_id], "color_hex": "#E76F51" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/section-box/from-selection",
        &alice,
        Some(json!({ "element_ids": [wall_id], "padding_m": 0.5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/view/filters",
        &alice,
        Some(json!({ "name": "ResetFilter", "category": "Wall", "visible": false })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    let (_, ov) = json_req(addr, Method::GET, "/api/studio/view/overrides", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&ov).unwrap()["total_overrides"], 0);
    let (_, sb) = json_req(addr, Method::GET, "/api/studio/section-box", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&sb).unwrap()["enabled"], false);
    let (_, vf) = json_req(addr, Method::GET, "/api/studio/view/filters", &alice, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&vf).unwrap()["total_filters"], 0);
}
