#![forbid(unsafe_code)]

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
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioSceneResponse, StudioState, build_studio_router};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpStream;

async fn http_req(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b = Request::builder().method(method).uri(uri).header("host", addr.to_string());
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(ct) = content_type {
        b = b.header("content-type", ct);
    }
    let req = b.body(Body::from(body)).expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, bytes)
}

async fn json_req(addr: SocketAddr, method: Method, uri: &str, token: &str, body: Option<serde_json::Value>) -> (StatusCode, Vec<u8>) {
    match body {
        Some(j) => http_req(addr, method, uri, Some(token), Some("application/json"), j.to_string().into_bytes()).await,
        None => http_req(addr, method, uri, Some(token), None, Vec::new()).await,
    }
}

async fn spawn_phase57_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("studio.db")).expect("db");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"0123456789abcdef0123456789abcdef".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("studio-editor", 3600, now, None).expect("editor jwt");
    let peer_tok = auth.issue_jwt("studio-peer", 3600, now, None).expect("peer jwt");
    let viewer_tok = auth.issue_jwt("studio-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("showcase");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-editor", Role::Editor, now)
        .expect("editor role");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-peer", Role::Editor, now).expect("peer role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-viewer", Role::Viewer, now)
        .expect("viewer role");

    let router = build_studio_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (dir, addr, editor_tok, peer_tok, viewer_tok)
}

#[tokio::test]
async fn phase57_duplicate_linear_array_preserves_geometry_material_undo_redo_and_rbac() {
    let (_dir, addr, tok, peer_tok, viewer_tok) = spawn_phase57_studio().await;

    // Reset to clean empty project
    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &tok, Some(json!({"project_name": "Phase57 Array"}))).await;
    assert_eq!(st, StatusCode::OK);

    // Create 1 curved architectural wall + 1 structural column
    let (st_w, bw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 4.0, "width_y_m": 0.3, "height_z_m": 3.0,
            "yaw_deg": 15.0,
            "arc_sagitta_m": 0.6,
            "material_name": "Board-Formed Concrete"
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED);
    let wall_id = serde_json::from_slice::<serde_json::Value>(&bw).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_c, bc) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Column",
            "x_m": 1.0, "y_m": 1.0, "z_m": 0.0,
            "length_x_m": 0.5, "width_y_m": 0.5, "height_z_m": 3.0,
            "material_name": "W14x90 Steel"
        })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED);
    let col_id = serde_json::from_slice::<serde_json::Value>(&bc).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer must be denied (403)
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/duplicate",
        &viewer_tok,
        Some(json!({"element_ids": [wall_id], "count": 1, "offset_m": [0.0, 0.0, 3.0]})),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Duplicate both elements upward by 3.0m x 2 copies with 10 deg yaw step
    let (st_dup, bdup) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/duplicate",
        &tok,
        Some(json!({
            "element_ids": [wall_id, col_id],
            "count": 2,
            "offset_m": [0.0, 0.0, 3.0],
            "yaw_step_deg": 10.0
        })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::CREATED, "duplicate failed: {}", String::from_utf8_lossy(&bdup));
    let dup_json: serde_json::Value = serde_json::from_slice(&bdup).unwrap();
    assert_eq!(dup_json["created_count"].as_u64(), Some(4));
    assert_eq!(dup_json["source_count"].as_u64(), Some(2));
    let created_ids: Vec<u32> = dup_json["created_element_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(created_ids.len(), 4);

    // Verify scene has 6 elements and copies preserved arc_sagitta_m, yaw_rad, material_name, and Z offset
    let (st_sc, bsc) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    assert_eq!(st_sc, StatusCode::OK);
    let sc: StudioSceneResponse = serde_json::from_slice(&bsc).unwrap();
    assert_eq!(sc.elements.len(), 6);
    let copy2_wall = sc.elements.iter().find(|e| e.id == created_ids[2]).expect("copy2 wall");
    assert!((copy2_wall.bbox_min_m[2] - 6.0).abs() < 1e-3, "expected Z=6.0m, got {:?}", copy2_wall.bbox_min_m);
    assert!((copy2_wall.arc_sagitta_m - 0.6).abs() < 1e-4);
    assert!((copy2_wall.yaw_rad - 35.0_f64.to_radians()).abs() < 1e-3);
    assert_eq!(copy2_wall.material_name, "Board-Formed Concrete");

    // 1-step Undo removes all 4 duplicated elements atomically
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, bsc_u) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc_u: StudioSceneResponse = serde_json::from_slice(&bsc_u).unwrap();
    assert_eq!(sc_u.elements.len(), 2);

    // 1-step Redo restores all 4 duplicated elements with exact geometry/material
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, bsc_r) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc_r: StudioSceneResponse = serde_json::from_slice(&bsc_r).unwrap();
    assert_eq!(sc_r.elements.len(), 6);
    let restored_w = sc_r.elements.iter().find(|e| e.id == created_ids[2]).expect("restored copy2 wall");
    assert!((restored_w.arc_sagitta_m - 0.6).abs() < 1e-4);
    assert_eq!(restored_w.material_name, "Board-Formed Concrete");

    // Negative / fail-closed checks
    for bad in [
        json!({"element_ids": [], "count": 1, "offset_m": [1.0, 0.0, 0.0]}),
        json!({"element_ids": [wall_id, wall_id], "count": 1, "offset_m": [1.0, 0.0, 0.0]}),
        json!({"element_ids": [wall_id], "count": 0, "offset_m": [1.0, 0.0, 0.0]}),
        json!({"element_ids": [wall_id], "count": 65, "offset_m": [1.0, 0.0, 0.0]}),
        json!({"element_ids": [999_999], "count": 1, "offset_m": [1.0, 0.0, 0.0]}),
        json!({"element_ids": [wall_id], "count": 1, "offset_m": [20_000.0, 0.0, 0.0]}),
        json!({"element_ids": [wall_id], "count": 1, "offset_m": [1.0, 0.0, 0.0], "yaw_step_deg": 999.0}),
    ] {
        let (st_bad, _) = json_req(addr, Method::POST, "/api/studio/elements/duplicate", &tok, Some(bad)).await;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    }

    // Workset lease held by peer on Structure blocks duplicating mixed [wall_id, col_id] atomically with 409 Conflict (zero partial writes)
    let (_, b_before_409) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc_before_409: StudioSceneResponse = serde_json::from_slice(&b_before_409).unwrap();
    let borrow_url = format!("/v1/projects/{}/worksets/Structure/borrow", revcraft_studio_ui::DEFAULT_STUDIO_PROJECT_ID);
    let (st_lk, blk) = json_req(addr, Method::POST, &borrow_url, &peer_tok, Some(json!({"lease_ttl_s": 300}))).await;
    assert_eq!(st_lk, StatusCode::OK, "workset borrow failed: {}", String::from_utf8_lossy(&blk));
    let (st_409, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/duplicate",
        &tok,
        Some(json!({"element_ids": [wall_id, col_id], "count": 1, "offset_m": [2.0, 0.0, 0.0]})),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT);
    let (_, b_after_409) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc_after_409: StudioSceneResponse = serde_json::from_slice(&b_after_409).unwrap();
    assert_eq!(sc_after_409.elements.len(), sc_before_409.elements.len(), "409 must leave zero partial writes");

    // Batch cap: 5 elements * 64 copies = 320 > 256 must fail closed with 400
    let five_ids: Vec<u32> = sc_after_409.elements.iter().take(5).map(|e| e.id).collect();
    let (st_cap, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/duplicate",
        &tok,
        Some(json!({"element_ids": five_ids, "count": 64, "offset_m": [0.5, 0.0, 0.0]})),
    )
    .await;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase57_mcp_duplicate_tool_and_ui_controls_contract() {
    let (_dir, addr, tok, _peer_tok, viewer_tok) = spawn_phase57_studio().await;

    // Check MCP tools/list includes revcraft_duplicate_elements (#174)
    let (st_l, bl) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &tok,
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})),
    )
    .await;
    assert_eq!(st_l, StatusCode::OK);
    let lj: serde_json::Value = serde_json::from_slice(&bl).unwrap();
    let tools = lj["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 198, "expected 198 MCP tools including revcraft_duplicate_elements");
    assert!(tools.iter().any(|t| t["name"] == "revcraft_duplicate_elements"));

    // Invoke revcraft_duplicate_elements via MCP
    let (_, bsc) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc: StudioSceneResponse = serde_json::from_slice(&bsc).unwrap();
    let first_id = sc.elements[0].id;
    let (st_call, bcall) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "revcraft_duplicate_elements",
                "arguments": {
                    "element_ids": [first_id],
                    "count": 2,
                    "offset_m": [0.0, 0.0, 3.5]
                }
            }
        })),
    )
    .await;
    assert_eq!(st_call, StatusCode::OK);
    let cj: serde_json::Value = serde_json::from_slice(&bcall).unwrap();
    assert_ne!(cj["result"]["isError"], true, "MCP duplicate failed: {cj}");

    // Viewer RBAC denial on MCP revcraft_duplicate_elements
    let (st_v, bv) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &viewer_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "revcraft_duplicate_elements",
                "arguments": {
                    "element_ids": [first_id],
                    "count": 1,
                    "offset_m": [1.0, 0.0, 0.0]
                }
            }
        })),
    )
    .await;
    assert_eq!(st_v, StatusCode::OK);
    let vj: serde_json::Value = serde_json::from_slice(&bv).unwrap();
    assert_eq!(vj["result"]["isError"], true, "Viewer must be denied on MCP revcraft_duplicate_elements: {vj}");

    // Verify UI HTML & JS contain Phase 57 controls and zero innerHTML
    let (st_h, bh) = http_req(addr, Method::GET, "/", None, None, Vec::new()).await;
    assert_eq!(st_h, StatusCode::OK);
    let html = String::from_utf8(bh).unwrap();
    for id in ["btn-duplicate-selected", "duplicate-modal", "btn-select-filtered", "btn-clear-selection", "sel-count-badge"] {
        assert!(html.contains(id), "missing HTML element #{id}");
    }
    let (st_j, bj) = http_req(addr, Method::GET, "/app.js", None, None, Vec::new()).await;
    assert_eq!(st_j, StatusCode::OK);
    let js = String::from_utf8(bj).unwrap();
    for sym in ["openDuplicateModal", "confirmDuplicateElements", "applyBulkParameterEdit", "runModelHealthAudit", "selectedIds"] {
        assert!(js.contains(sym), "missing JS symbol {sym}");
    }
    assert!(!js.contains("innerHTML"), "strict CSP forbids innerHTML");
}
