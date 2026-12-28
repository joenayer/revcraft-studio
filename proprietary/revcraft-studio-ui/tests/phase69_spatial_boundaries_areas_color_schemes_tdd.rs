#![forbid(unsafe_code)]
//! Phase 69 Strict RED->GREEN TDD:
//! 1. Room Separation Lines (`RS`, `GET/POST/DELETE /api/studio/spatial/room-separations`, MCP `#208 revcraft_manage_room_separations`)
//! 2. Area Boundaries & Area Plans (`AB`, `GET/POST/DELETE /api/studio/spatial/area-boundaries`, MCP `#209 revcraft_manage_area_boundaries`)
//! 3. Color Fill Schemes & Legends (`CF`, `GET/POST/DELETE /api/studio/spatial/color-schemes`, MCP `#210 revcraft_manage_color_schemes`)
//! 4. MCP 210-tool parity, RBAC (`Viewer`/`Reviewer`/`Editor`), Undo/Redo, locked guard, DoS caps, and scene reset.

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
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn spawn_phase69_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase69.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase69-spatial-areas-color-schemes-!!!!".to_vec()).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let alice = auth.issue_jwt("alice", 3600, now, None).unwrap();
    let viewer = auth.issue_jwt("viewer", 3600, now, None).unwrap();
    let reviewer = auth.issue_jwt("reviewer", 3600, now, None).unwrap();
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer", Role::Viewer, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "reviewer", Role::Reviewer, now).unwrap();
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, addr, alice, viewer, reviewer)
}

async fn json_req(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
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

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/mcp", token, Some(body)).await;
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn phase69_room_separations_crud_planar_locked_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase69_studio().await;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/room-separations", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_room_separations"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/spatial/room-separations",
            tok,
            Some(json!({ "name": "Blocked", "start_m": [0.0, 0.0, 0.0], "end_m": [6.0, 0.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/spatial/room-separations/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid payloads -> 400 (blank name, zero length, non-planar Z delta, bad phase)
    for bad in [
        json!({ "name": "   ", "start_m": [0.0, 0.0, 0.0], "end_m": [6.0, 0.0, 0.0] }),
        json!({ "name": "Zero", "start_m": [1.0, 1.0, 0.0], "end_m": [1.0, 1.0, 0.0] }),
        json!({ "name": "SlopedZ", "start_m": [0.0, 0.0, 0.0], "end_m": [4.0, 0.0, 1.5] }),
        json!({ "name": "JustOverPlanarTol", "start_m": [0.0, 0.0, 0.0], "end_m": [4.0, 0.0, 0.0011] }),
        json!({ "name": "BadPhase", "phase": "future", "start_m": [0.0, 0.0, 0.0], "end_m": [4.0, 0.0, 0.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/spatial/room-separations", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Locked Room Separation Line -> 201 CREATED, DELETE blocked with 409 CONFLICT
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/room-separations",
        &alice,
        Some(json!({
            "name": "Lobby-Corridor Split",
            "level_name": "Level 1",
            "start_m": [0.0, 0.0, 0.0],
            "end_m": [3.0, 4.0, 0.0],
            "phase": "new_construction",
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rs: Value = serde_json::from_slice(&bytes).unwrap();
    let rs_locked_id = rs["room_separation"]["id"].as_u64().unwrap() as u32;
    assert!((rs["room_separation"]["length_m"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/room-separations/{rs_locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Unlocked Room Separation Line -> 201, DELETE 200, double DELETE 404, Undo/Redo
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/room-separations",
        &alice,
        Some(json!({
            "name": "Open Office Zone B",
            "level_name": "Level 2",
            "start_m": [0.0, 2.0, 3.5],
            "end_m": [8.0, 2.0, 3.5],
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rs2: Value = serde_json::from_slice(&bytes).unwrap();
    let rs2_id = rs2["room_separation"]["id"].as_u64().unwrap() as u32;
    assert!((rs2["room_separation"]["length_m"].as_f64().unwrap() - 8.0).abs() < 1e-6);

    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/room-separations/{rs2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/room-separations/{rs2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/room-separations", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_room_separations"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/room-separations", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_room_separations"], 1);
}

#[tokio::test]
async fn phase69_area_boundaries_crud_far_origin_shoelace_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase69_studio().await;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/area-boundaries", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_area_boundaries"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/spatial/area-boundaries",
            tok,
            Some(json!({ "name": "Blocked", "boundary_m": [[0.0, 0.0], [5.0, 0.0], [5.0, 4.0], [0.0, 4.0]] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/spatial/area-boundaries/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    for bad in [
        json!({ "name": "   ", "boundary_m": [[0.0, 0.0], [5.0, 0.0], [5.0, 4.0]] }),
        json!({ "name": "TwoPts", "boundary_m": [[0.0, 0.0], [5.0, 0.0]] }),
        json!({ "name": "Collinear", "boundary_m": [[0.0, 0.0], [2.0, 0.0], [4.0, 0.0]] }),
        json!({ "name": "DupVertex", "boundary_m": [[0.0, 0.0], [0.0, 0.0], [5.0, 0.0], [5.0, 4.0]] }),
        json!({ "name": "TinyEdge", "boundary_m": [[0.0, 0.0], [0.005, 0.0], [5.0, 0.0], [5.0, 4.0]] }),
        json!({ "name": "BowtieSelfIntersect", "boundary_m": [[0.0, 0.0], [4.0, 4.0], [4.0, 0.0], [0.0, 4.0]] }),
        json!({ "name": "BadScheme", "area_scheme": "boma_magic", "boundary_m": [[0.0, 0.0], [5.0, 0.0], [5.0, 4.0]] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/spatial/area-boundaries", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Far-from-origin 10m x 5m rentable area -> exact 50.0 m2, 538.1955 sf, 30.0 m perimeter
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/area-boundaries",
        &alice,
        Some(json!({
            "name": "Suite 100 Rentable",
            "level_name": "Level 1",
            "area_scheme": "rentable",
            "department": "Engineering",
            "boundary_m": [[1000.0, 1000.0], [1010.0, 1000.0], [1010.0, 1005.0], [1000.0, 1005.0]]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ab: Value = serde_json::from_slice(&bytes).unwrap();
    let ab_id = ab["area_boundary"]["id"].as_u64().unwrap() as u32;
    assert!((ab["area_boundary"]["area_m2"].as_f64().unwrap() - 50.0).abs() < 1e-6);
    assert!((ab["area_boundary"]["area_sf"].as_f64().unwrap() - 538.19552).abs() < 1e-3);
    assert!((ab["area_boundary"]["perimeter_m"].as_f64().unwrap() - 30.0).abs() < 1e-6);

    // Undo -> 0; Redo -> 1; Delete -> 200; Undo -> 1
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/area-boundaries", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_area_boundaries"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/area-boundaries/{ab_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/area-boundaries/{ab_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/area-boundaries", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_area_boundaries"], 1);
}

#[tokio::test]
async fn phase69_color_schemes_crud_unique_entries_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase69_studio().await;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/color-schemes", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_color_schemes"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/spatial/color-schemes",
            tok,
            Some(json!({
                "name": "Blocked",
                "entries": [{ "label": "Office", "color_hex": "#3B82F6" }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/spatial/color-schemes/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid payloads -> 400 (empty entries, duplicate labels case-insensitive, bad hex, bad category/color_by/pattern)
    for bad in [
        json!({ "name": "Empty", "entries": [] }),
        json!({
            "name": "DupLabel",
            "entries": [
                { "label": "Office", "color_hex": "#3B82F6" },
                { "label": " office ", "color_hex": "#10B981" }
            ]
        }),
        json!({ "name": "BadHex", "entries": [{ "label": "Office", "color_hex": "blue" }] }),
        json!({ "name": "BadCat", "category": "walls", "entries": [{ "label": "Office", "color_hex": "#3B82F6" }] }),
        json!({ "name": "BadBy", "color_by": "height", "entries": [{ "label": "Office", "color_hex": "#3B82F6" }] }),
        json!({ "name": "BadPat", "entries": [{ "label": "Office", "color_hex": "#3B82F6", "fill_pattern": "zigzags" }] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/spatial/color-schemes", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create Department Color Fill Scheme -> 201 CREATED
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/color-schemes",
        &alice,
        Some(json!({
            "name": "Level 1 Departments",
            "category": "rooms",
            "color_by": "department",
            "view_name": "Level 1 Plan",
            "include_in_legend": true,
            "entries": [
                { "label": "Engineering", "color_hex": "#3b82f6", "fill_pattern": "solid_fill" },
                { "label": "Circulation", "color_hex": "#e5e7eb", "fill_pattern": "diagonal_crosshatch" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cs: Value = serde_json::from_slice(&bytes).unwrap();
    let cs_id = cs["color_scheme"]["id"].as_u64().unwrap() as u32;
    assert_eq!(cs["color_scheme"]["entries"][0]["color_hex"], "#3B82F6");
    assert_eq!(cs["color_scheme"]["entries"].as_array().unwrap().len(), 2);

    // Delete -> 200; double delete -> 404; Undo restores -> 1; Redo removes -> 0
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/color-schemes/{cs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/spatial/color-schemes/{cs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/color-schemes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_color_schemes"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/spatial/color-schemes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_color_schemes"], 0);
}

#[tokio::test]
async fn phase69_mcp_210_tools_call_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase69_studio().await;

    let (st, list_resp) = mcp_call(addr, &alice, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 225, "expected 213 MCP tools");
    for name in ["revcraft_manage_room_separations", "revcraft_manage_area_boundaries", "revcraft_manage_color_schemes"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    for (tool, id_field) in [
        ("revcraft_manage_room_separations", "room_separation_id"),
        ("revcraft_manage_area_boundaries", "area_boundary_id"),
        ("revcraft_manage_color_schemes", "color_scheme_id"),
    ] {
        let (_, r) = mcp_call(addr, &viewer, "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert_eq!(r["result"]["isError"], false, "viewer list failed for {tool}: {r}");
        for tok in [&viewer, &reviewer] {
            let (_, r) = mcp_call(addr, tok, "tools/call", json!({ "name": tool, "arguments": { "action": "create" } })).await;
            assert_eq!(r["result"]["isError"], true, "expected create RBAC block on {tool}");
            let (_, r) = mcp_call(addr, tok, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", id_field: 1 } })).await;
            assert_eq!(r["result"]["isError"], true, "expected delete RBAC block on {tool}");
        }
    }

    // #208 revcraft_manage_room_separations
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_room_separations",
            "arguments": {
                "action": "create",
                "name": "MCP Room Split",
                "start_m": [0.0, 0.0, 0.0],
                "end_m": [6.0, 0.0, 0.0]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "room separation create failed: {r}");
    let rs_id = r["result"]["structuredContent"]["room_separation"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_room_separations", "arguments": { "action": "delete", "room_separation_id": rs_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);

    // #209 revcraft_manage_area_boundaries
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_area_boundaries",
            "arguments": {
                "action": "create",
                "name": "MCP Gross Floor",
                "area_scheme": "gross_building",
                "boundary_m": [[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "area boundary create failed: {r}");
    let ab_id = r["result"]["structuredContent"]["area_boundary"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_area_boundaries", "arguments": { "action": "delete", "area_boundary_id": ab_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);

    // #210 revcraft_manage_color_schemes
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_color_schemes",
            "arguments": {
                "action": "create",
                "name": "MCP Area Legend",
                "category": "areas",
                "color_by": "area_scheme",
                "entries": [{ "label": "Rentable", "color_hex": "#10B981" }]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "color scheme create failed: {r}");
    let cs_id = r["result"]["structuredContent"]["color_scheme"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_color_schemes", "arguments": { "action": "delete", "color_scheme_id": cs_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);

    for tool in ["revcraft_manage_room_separations", "revcraft_manage_area_boundaries", "revcraft_manage_color_schemes"] {
        let (_, r) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool, "arguments": { "action": "bogus" } })).await;
        assert_eq!(r["result"]["isError"], true);
        // Missing required ID on delete -> isError: true
        let (_, r) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool, "arguments": { "action": "delete" } })).await;
        assert_eq!(r["result"]["isError"], true);
        // Missing required args on create -> isError: true
        let (_, r) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool, "arguments": { "action": "create" } })).await;
        assert_eq!(r["result"]["isError"], true);
    }

    // MCP 404 missing/double-delete parity across all 3 tools
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_room_separations", "arguments": { "action": "delete", "room_separation_id": 9999 } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r.to_string().to_ascii_lowercase().contains("not found"));

    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_area_boundaries", "arguments": { "action": "delete", "area_boundary_id": 9999 } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r.to_string().to_ascii_lowercase().contains("not found"));

    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_color_schemes", "arguments": { "action": "delete", "color_scheme_id": 9999 } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r.to_string().to_ascii_lowercase().contains("not found"));

    // MCP 409 Conflict parity on locked Room Separation delete
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_room_separations",
            "arguments": {
                "action": "create",
                "name": "MCP Locked Split",
                "start_m": [0.0, 0.0, 0.0],
                "end_m": [4.0, 0.0, 0.0009],
                "locked": true
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "expected planar tolerance <= 1e-3 to pass: {r}");
    let locked_id = r["result"]["structuredContent"]["room_separation"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_room_separations", "arguments": { "action": "delete", "room_separation_id": locked_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r.to_string().to_ascii_lowercase().contains("locked"));

    // MCP 400 validation parity: sloped RS, bowtie AB, duplicate CF entries
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_room_separations",
            "arguments": { "action": "create", "name": "Sloped", "start_m": [0.0, 0.0, 0.0], "end_m": [4.0, 0.0, 0.5] }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);

    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_area_boundaries",
            "arguments": {
                "action": "create",
                "name": "Bowtie",
                "boundary_m": [[0.0, 0.0], [4.0, 4.0], [4.0, 0.0], [0.0, 4.0]]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r.to_string().to_ascii_lowercase().contains("self-intersect"));

    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_color_schemes",
            "arguments": {
                "action": "create",
                "name": "DupCF",
                "entries": [
                    { "label": "Office", "color_hex": "#3B82F6" },
                    { "label": "office", "color_hex": "#10B981" }
                ]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], true);
    assert!(r.to_string().to_ascii_lowercase().contains("duplicate"));
}

#[tokio::test]
async fn phase69_cap_limits_and_reset_scene() {
    let (_dir, addr, alice, viewer, _reviewer) = spawn_phase69_studio().await;

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/room-separations",
        &alice,
        Some(json!({ "name": "RS-Reset", "start_m": [0.0, 0.0, 0.0], "end_m": [3.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/area-boundaries",
        &alice,
        Some(json!({ "name": "AB-Reset", "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0]] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/color-schemes",
        &alice,
        Some(json!({ "name": "CS-Reset", "entries": [{ "label": "Office", "color_hex": "#2563EB" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);

    let (_, b1) = json_req(addr, Method::GET, "/api/studio/spatial/room-separations", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_room_separations"], 0);
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/spatial/area-boundaries", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_area_boundaries"], 0);
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/spatial/color-schemes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_color_schemes"], 0);

    // Room Separation Lines DoS cap (512 -> 513th rejected with 400)
    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/spatial/room-separations",
            &alice,
            Some(json!({
                "name": format!("RS-{i}"),
                "start_m": [0.0, 0.0, 0.0],
                "end_m": [3.0, 0.0, 0.0]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/room-separations",
        &alice,
        Some(json!({
            "name": "RS-Overflow",
            "start_m": [0.0, 0.0, 0.0],
            "end_m": [3.0, 0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Area Boundaries DoS cap (256 -> 257th rejected with 400)
    for i in 0..256 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/spatial/area-boundaries",
            &alice,
            Some(json!({
                "name": format!("AB-{i}"),
                "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0]]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/area-boundaries",
        &alice,
        Some(json!({
            "name": "AB-Overflow",
            "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0]]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Color Scheme DoS cap (128 -> 129th rejected with 400)
    for i in 0..128 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/spatial/color-schemes",
            &alice,
            Some(json!({
                "name": format!("CS-{i}"),
                "entries": [{ "label": "Zone", "color_hex": "#2563EB" }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/spatial/color-schemes",
        &alice,
        Some(json!({
            "name": "CS-Overflow",
            "entries": [{ "label": "Zone", "color_hex": "#2563EB" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
