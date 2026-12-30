#![forbid(unsafe_code)]
//! Phase 68 Strict RED->GREEN TDD:
//! 1. Filled Regions & Masking Regions (`FR`/`MR`, `GET/POST/DELETE /api/studio/detailing/filled-regions`, MCP `#205 revcraft_manage_filled_regions`)
//! 2. Detail Lines & Model Lines (`DL`/`LI`, `GET/POST/DELETE /api/studio/detailing/lines`, MCP `#206 revcraft_manage_detail_lines`)
//! 3. Keynote Annotations (`KN`, `GET/POST/DELETE /api/studio/annotations/keynotes`, MCP `#207 revcraft_manage_keynotes`)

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

async fn spawn_phase68_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase68.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase68-detailing-regions-lines-keynotes!".to_vec()).unwrap();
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
async fn phase68_filled_regions_crud_area_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase68_studio().await;

    // Viewer can list (0); Viewer & Reviewer cannot mutate (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/filled-regions", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_filled_regions"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/detailing/filled-regions",
            tok,
            Some(json!({
                "name": "Blocked Hatch",
                "boundary_m": [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/detailing/filled-regions/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected -> 400
    for bad in [
        json!({ "name": "   ", "boundary_m": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]] }),
        json!({ "name": "TooFew", "boundary_m": [[0.0, 0.0], [1.0, 0.0]] }),
        json!({ "name": "Collinear", "boundary_m": [[0.0, 0.0], [2.0, 0.0], [4.0, 0.0]] }),
        json!({ "name": "BadKind", "kind": "hatch_magic", "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0]] }),
        json!({ "name": "BadPat", "pattern": "polka_dots", "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0]] }),
        json!({ "name": "BadColor", "color_hex": "red", "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0]] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/detailing/filled-regions", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create 4m x 3m Filled Region -> 201 CREATED, area=12.0, perimeter=14.0
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/detailing/filled-regions",
        &alice,
        Some(json!({
            "name": "Concrete Slab Section",
            "view_name": "Wall Section A-A",
            "kind": "filled_region",
            "pattern": "concrete",
            "color_hex": "#A8B5C2",
            "masking": true,
            "boundary_m": [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let fr: Value = serde_json::from_slice(&bytes).unwrap();
    let fr_id = fr["filled_region"]["id"].as_u64().unwrap() as u32;
    assert!((fr["filled_region"]["area_m2"].as_f64().unwrap() - 12.0).abs() < 1e-6);
    assert!((fr["filled_region"]["perimeter_m"].as_f64().unwrap() - 14.0).abs() < 1e-6);
    assert_eq!(fr["filled_region"]["pattern"], "concrete");

    // Post-create Undo -> 0; Redo -> 1
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/filled-regions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_filled_regions"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/filled-regions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_filled_regions"], 1);

    // Delete -> 200; second delete -> 404; Undo restores; Redo removes
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/detailing/filled-regions/{fr_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/detailing/filled-regions/{fr_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/filled-regions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_filled_regions"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/filled-regions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_filled_regions"], 0);
}

#[tokio::test]
async fn phase68_detail_and_model_lines_crud_locked_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase68_studio().await;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/lines", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_detail_lines"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/detailing/lines",
            tok,
            Some(json!({ "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/detailing/lines/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected -> 400
    for bad in [
        json!({ "kind": "detail_line", "start_m": [1.0, 1.0, 0.0], "end_m": [1.0, 1.0, 0.0] }),
        json!({ "kind": "detail_line", "start_m": [1.0, 1.0, 0.0], "end_m": [1.0, 1.0, 4.0] }),
        json!({ "kind": "bogus_line", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] }),
        json!({ "line_style": "neon_rainbow", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/detailing/lines", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Locked Detail Line -> 201 CREATED, DELETE blocked with 409 CONFLICT
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/detailing/lines",
        &alice,
        Some(json!({
            "kind": "detail_line",
            "line_style": "centerline",
            "view_name": "Level 1 Plan",
            "start_m": [0.0, 0.0, 0.0],
            "end_m": [3.0, 4.0, 0.0],
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let dl: Value = serde_json::from_slice(&bytes).unwrap();
    let dl_id = dl["detail_line"]["id"].as_u64().unwrap() as u32;
    assert!((dl["detail_line"]["length_m"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/detailing/lines/{dl_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Pure-Z vertical Model Line IS allowed (3D linework), unlocked -> DELETE succeeds + Undo/Redo
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/detailing/lines",
        &alice,
        Some(json!({
            "kind": "model_line",
            "line_style": "wide_lines",
            "start_m": [2.0, 2.0, 0.0],
            "end_m": [2.0, 2.0, 6.0],
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ml: Value = serde_json::from_slice(&bytes).unwrap();
    let ml_id = ml["detail_line"]["id"].as_u64().unwrap() as u32;
    assert!((ml["detail_line"]["length_m"].as_f64().unwrap() - 6.0).abs() < 1e-6);
    assert!(ml["detail_line"]["view_name"].is_null());

    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/detailing/lines/{ml_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/detailing/lines/{ml_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/detailing/lines", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_detail_lines"], 2);
}

#[tokio::test]
async fn phase68_keynotes_crud_prune_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase68_studio().await;
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/keynotes", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_keynotes"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/keynotes",
            tok,
            Some(json!({ "keynote_code": "09 29 00", "description": "Gypsum Board", "anchor_m": [0.0, 0.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/annotations/keynotes/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs -> 400; nonexistent element -> 404
    for bad in [
        json!({ "keynote_code": "   ", "description": "Gyp", "anchor_m": [0.0, 0.0, 0.0] }),
        json!({ "keynote_code": "09 29 00", "description": "   ", "anchor_m": [0.0, 0.0, 0.0] }),
        json!({ "keynote_code": "09 29 00", "description": "Gyp", "kind": "unknown", "anchor_m": [0.0, 0.0, 0.0] }),
        json!({ "keynote_code": "09 29 00", "description": "Gyp", "anchor_m": [1.0, 1.0, 0.0], "leader_end_m": [1.0, 1.0, 0.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/annotations/keynotes", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/keynotes",
        &alice,
        Some(json!({ "keynote_code": "09 29 00", "description": "Gyp", "element_id": 999_999, "anchor_m": [0.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Create element-bound Keynote with 5m leader -> 201 CREATED
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/keynotes",
        &alice,
        Some(json!({
            "keynote_code": "09 29 00.A1",
            "description": "5/8 in Type X Gypsum Board on Metal Studs",
            "kind": "element",
            "view_name": "Level 1 Plan",
            "element_id": el0,
            "anchor_m": [3.0, 4.0, 0.0],
            "leader_end_m": [0.0, 0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let kn: Value = serde_json::from_slice(&bytes).unwrap();
    let kn_id = kn["keynote"]["id"].as_u64().unwrap() as u32;
    assert_eq!(kn["keynote"]["keynote_code"], "09 29 00.A1");
    assert!((kn["keynote"]["leader_length_m"].as_f64().unwrap() - 5.0).abs() < 1e-6);

    // Delete -> 200; Undo restores -> 1; Deleting host element prunes element-bound keynote -> 0
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/keynotes/{kn_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/keynotes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_keynotes"], 1);

    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{el0}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/keynotes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_keynotes"], 0);
}

#[tokio::test]
async fn phase68_mcp_207_tools_call_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase68_studio().await;

    let (st, list_resp) = mcp_call(addr, &alice, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 375, "expected 303 MCP tools");
    for name in ["revcraft_manage_filled_regions", "revcraft_manage_detail_lines", "revcraft_manage_keynotes"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Viewer & Reviewer can list (isError=false), cannot create (isError=true)
    for tool in ["revcraft_manage_filled_regions", "revcraft_manage_detail_lines", "revcraft_manage_keynotes"] {
        let (_, r) = mcp_call(addr, &viewer, "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert_eq!(r["result"]["isError"], false, "viewer list failed for {tool}: {r}");
        for tok in [&viewer, &reviewer] {
            let (_, r) = mcp_call(addr, tok, "tools/call", json!({ "name": tool, "arguments": { "action": "create" } })).await;
            assert_eq!(r["result"]["isError"], true, "expected RBAC block on {tool}");
        }
    }

    // #205 revcraft_manage_filled_regions
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_filled_regions",
            "arguments": {
                "action": "create",
                "name": "MCP Insulation Hatch",
                "pattern": "insulation",
                "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "filled region create failed: {r}");
    let fr_id = r["result"]["structuredContent"]["filled_region"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_filled_regions", "arguments": { "action": "delete", "filled_region_id": fr_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);

    // #206 revcraft_manage_detail_lines
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_detail_lines",
            "arguments": {
                "action": "create",
                "kind": "detail_line",
                "line_style": "hidden",
                "start_m": [0.0, 0.0, 0.0],
                "end_m": [8.0, 0.0, 0.0]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "detail line create failed: {r}");
    let dl_id = r["result"]["structuredContent"]["detail_line"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_detail_lines", "arguments": { "action": "delete", "detail_line_id": dl_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);

    // #207 revcraft_manage_keynotes
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_keynotes",
            "arguments": {
                "action": "create",
                "keynote_code": "03 30 00",
                "description": "Cast-in-Place Concrete",
                "kind": "material",
                "anchor_m": [1.0, 1.0, 0.0]
            }
        }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false, "keynote create failed: {r}");
    let kn_id = r["result"]["structuredContent"]["keynote"]["id"].as_u64().unwrap();
    let (_, r) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_keynotes", "arguments": { "action": "delete", "keynote_id": kn_id } }),
    )
    .await;
    assert_eq!(r["result"]["isError"], false);

    // Invalid action -> isError=true
    for tool in ["revcraft_manage_filled_regions", "revcraft_manage_detail_lines", "revcraft_manage_keynotes"] {
        let (_, r) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool, "arguments": { "action": "bogus" } })).await;
        assert_eq!(r["result"]["isError"], true);
    }
}

#[tokio::test]
async fn phase68_cap_limits_and_reset_scene() {
    let (_dir, addr, alice, viewer, _reviewer) = spawn_phase68_studio().await;

    // Seed 1 of each, then reset scene -> all cleared
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/detailing/filled-regions",
        &alice,
        Some(json!({ "name": "FR-Reset", "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/detailing/lines",
        &alice,
        Some(json!({ "start_m": [0.0, 0.0, 0.0], "end_m": [2.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/keynotes",
        &alice,
        Some(json!({ "keynote_code": "05 12 00", "description": "Structural Steel", "anchor_m": [0.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);

    let (_, b1) = json_req(addr, Method::GET, "/api/studio/detailing/filled-regions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_filled_regions"], 0);
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/detailing/lines", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_detail_lines"], 0);
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/annotations/keynotes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_keynotes"], 0);

    // Filled Region DoS cap (256 -> 257th rejected with 400)
    for i in 0..256 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/detailing/filled-regions",
            &alice,
            Some(json!({ "name": format!("FR-{i}"), "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/detailing/filled-regions",
        &alice,
        Some(json!({ "name": "FR-Overflow", "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
