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

async fn spawn_phase58_studio() -> (TempDir, SocketAddr, String, String, String) {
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
        .expect("add editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-peer", Role::Editor, now).expect("add peer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-viewer", Role::Viewer, now)
        .expect("add viewer");

    let app = build_studio_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    (dir, addr, editor_tok, peer_tok, viewer_tok)
}

#[tokio::test]
async fn phase58_mirror_copy_inplace_line_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase58_studio().await;

    // Create a curved, yaw-rotated wall with material so we verify reflection of center, yaw, and arc_sagitta_m.
    let (st, raw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({
            "category": "Wall",
            "x_m": 1.0, "y_m": 2.0, "z_m": 0.0,
            "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0,
            "yaw_deg": 30.0,
            "arc_sagitta_m": 0.4,
            "material_name": "Limestone Ashlar"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create wall: {}", String::from_utf8_lossy(&raw));
    let created: serde_json::Value = serde_json::from_slice(&raw).expect("json");
    let wall_id = created["id"].as_u64().expect("id") as u32;

    // 1. Viewer RBAC must fail with 403.
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &viewer_tok,
        Some(json!({ "element_ids": [wall_id], "axis": "x", "axis_offset_m": 5.0, "copy": true })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // 2. Degenerate line axis must fail with 400.
    let (st_bad, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({
            "element_ids": [wall_id],
            "axis": "line",
            "line_start_m": [1.0, 1.0],
            "line_end_m": [1.0, 1.0],
            "copy": true
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // 3. Mirror Copy across X = 5.0: center X = 2.0 -> 2*5.0 - 2.0 = 8.0, yaw 30 deg -> 150 deg, arc_sagitta_m 0.4 -> -0.4.
    let (st_m, raw_m) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({ "element_ids": [wall_id], "axis": "x", "axis_offset_m": 5.0, "copy": true })),
    )
    .await;
    assert_eq!(st_m, StatusCode::CREATED, "mirror copy: {}", String::from_utf8_lossy(&raw_m));
    let m_json: serde_json::Value = serde_json::from_slice(&raw_m).expect("json");
    assert_eq!(m_json["affected_count"], 1);
    assert_eq!(m_json["copy"], true);
    let mirrored_id = m_json["affected_element_ids"][0].as_u64().expect("mirrored id") as u32;
    assert_ne!(mirrored_id, wall_id);

    let (st_sc, raw_sc) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    assert_eq!(st_sc, StatusCode::OK);
    let scene: StudioSceneResponse = serde_json::from_slice(&raw_sc).expect("scene");
    let mirrored = scene.elements.iter().find(|e| e.id == mirrored_id).expect("mirrored element");
    let cx = 0.5 * (mirrored.bbox_min_m[0] + mirrored.bbox_max_m[0]);
    let cy = 0.5 * (mirrored.bbox_min_m[1] + mirrored.bbox_max_m[1]);
    assert!((cx - 8.0).abs() < 1e-3, "expected mirrored cx=8.0, got {cx}");
    assert!((cy - 2.1).abs() < 1e-3, "expected mirrored cy=2.1, got {cy}");
    assert!((mirrored.yaw_rad.to_degrees() - 150.0).abs() < 1e-2, "expected yaw=150 deg, got {}", mirrored.yaw_rad.to_degrees());
    assert!((mirrored.arc_sagitta_m + 0.4).abs() < 1e-3, "expected sagitta=-0.4, got {}", mirrored.arc_sagitta_m);
    assert_eq!(mirrored.material_name, "Limestone Ashlar");

    // 4. Mirror In-Place across Y = 0.0 on mirrored_id: cy = 2.1 -> -2.1, yaw 150 -> -150, sagitta -0.4 -> +0.4.
    let (st_ip, raw_ip) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({ "element_ids": [mirrored_id], "axis": "y", "axis_offset_m": 0.0, "copy": false })),
    )
    .await;
    assert_eq!(st_ip, StatusCode::OK, "mirror in-place: {}", String::from_utf8_lossy(&raw_ip));

    let (_, raw_sc2) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let scene2: StudioSceneResponse = serde_json::from_slice(&raw_sc2).expect("scene2");
    let m2 = scene2.elements.iter().find(|e| e.id == mirrored_id).expect("mirrored in-place");
    let cy2 = 0.5 * (m2.bbox_min_m[1] + m2.bbox_max_m[1]);
    assert!((cy2 + 2.1).abs() < 1e-3, "expected cy=-2.1, got {cy2}");
    assert!((m2.yaw_rad.to_degrees() + 150.0).abs() < 1e-2, "expected yaw=-150 deg, got {}", m2.yaw_rad.to_degrees());
    assert!((m2.arc_sagitta_m - 0.4).abs() < 1e-3, "expected sagitta=+0.4, got {}", m2.arc_sagitta_m);

    // 5. Undo in-place mirror restores exact pre-mirror state.
    let (st_u1, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u1, StatusCode::OK);
    let (_, raw_sc3) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let scene3: StudioSceneResponse = serde_json::from_slice(&raw_sc3).expect("scene3");
    let m3 = scene3.elements.iter().find(|e| e.id == mirrored_id).expect("restored");
    let cy3 = 0.5 * (m3.bbox_min_m[1] + m3.bbox_max_m[1]);
    assert!((cy3 - 2.1).abs() < 1e-3);
    assert!((m3.yaw_rad.to_degrees() - 150.0).abs() < 1e-2);

    // 6. Diagonal line mirror (y = x) swaps (cx, cy).
    let (st_diag, raw_diag) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({
            "element_ids": [wall_id],
            "axis": "line",
            "line_start_m": [0.0, 0.0],
            "line_end_m": [10.0, 10.0],
            "copy": true
        })),
    )
    .await;
    assert_eq!(st_diag, StatusCode::CREATED, "diag mirror: {}", String::from_utf8_lossy(&raw_diag));
    let d_json: serde_json::Value = serde_json::from_slice(&raw_diag).expect("json");
    let diag_id = d_json["affected_element_ids"][0].as_u64().expect("diag id") as u32;
    let (_, raw_scd) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let scened: StudioSceneResponse = serde_json::from_slice(&raw_scd).expect("scened");
    let md = scened.elements.iter().find(|e| e.id == diag_id).expect("diag elem");
    let dcx = 0.5 * (md.bbox_min_m[0] + md.bbox_max_m[0]);
    let dcy = 0.5 * (md.bbox_min_m[1] + md.bbox_max_m[1]);
    assert!((dcx - 2.1).abs() < 1e-3, "expected swapped cx=2.1, got {dcx}");
    assert!((dcy - 2.0).abs() < 1e-3, "expected swapped cy=2.0, got {dcy}");
    assert!((md.yaw_rad.to_degrees() - 60.0).abs() < 1e-2, "expected yaw=60 deg, got {}", md.yaw_rad.to_degrees());

    // 7. Peer borrows Architecture workset -> mirror blocked with 409 Conflict.
    let (st_b, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    let (st_c, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({ "element_ids": [wall_id], "axis": "x", "axis_offset_m": 0.0, "copy": true })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase58_batch_transform_move_rotate_and_undo_redo() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase58_studio().await;

    // Create two walls at (2, 0) and (4, 0).
    let (_, r1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 1.5, "y_m": -0.1, "z_m": 0.0, "length_x_m": 1.0, "width_y_m": 0.2, "height_z_m": 3.0, "yaw_deg": 0.0 })),
    )
    .await;
    let id1 = serde_json::from_slice::<serde_json::Value>(&r1).unwrap()["id"].as_u64().unwrap() as u32;

    let (_, r2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 3.5, "y_m": -0.1, "z_m": 0.0, "length_x_m": 1.0, "width_y_m": 0.2, "height_z_m": 3.0, "yaw_deg": 15.0 })),
    )
    .await;
    let id2 = serde_json::from_slice::<serde_json::Value>(&r2).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer RBAC -> 403.
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &viewer_tok,
        Some(json!({ "element_ids": [id1, id2], "offset_m": [1.0, 0.0, 0.0], "rotate_deg": 0.0 })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // No-op transform -> 400.
    let (st_noop, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [id1, id2], "offset_m": [0.0, 0.0, 0.0], "rotate_deg": 0.0 })),
    )
    .await;
    assert_eq!(st_noop, StatusCode::BAD_REQUEST);

    // Rotate 90 deg CCW around pivot [0, 0] + translate [1, 2, 3]:
    // (2, 0) -> rot90 -> (0, 2) + (1, 2, 3) = (1, 4, z+3), yaw = 90
    // (4, 0) -> rot90 -> (0, 4) + (1, 2, 3) = (1, 6, z+3), yaw = 105
    let (st_t, raw_t) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({
            "element_ids": [id1, id2],
            "offset_m": [1.0, 2.0, 3.0],
            "rotate_deg": 90.0,
            "pivot_m": [0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st_t, StatusCode::OK, "transform: {}", String::from_utf8_lossy(&raw_t));
    let tj: serde_json::Value = serde_json::from_slice(&raw_t).expect("json");
    assert_eq!(tj["transformed_count"], 2);

    let (_, raw_sc) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc: StudioSceneResponse = serde_json::from_slice(&raw_sc).expect("scene");
    let e1 = sc.elements.iter().find(|e| e.id == id1).unwrap();
    let e2 = sc.elements.iter().find(|e| e.id == id2).unwrap();
    assert!((0.5 * (e1.bbox_min_m[0] + e1.bbox_max_m[0]) - 1.0).abs() < 1e-3);
    assert!((0.5 * (e1.bbox_min_m[1] + e1.bbox_max_m[1]) - 4.0).abs() < 1e-3);
    assert!((e1.bbox_min_m[2] - 3.0).abs() < 1e-3);
    assert!((e1.yaw_rad.to_degrees() - 90.0).abs() < 1e-2);
    assert!((0.5 * (e2.bbox_min_m[1] + e2.bbox_max_m[1]) - 6.0).abs() < 1e-3);
    assert!((e2.yaw_rad.to_degrees() - 105.0).abs() < 1e-2);

    // 1-step Undo restores both elements and their yaws.
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, raw_scu) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let scu: StudioSceneResponse = serde_json::from_slice(&raw_scu).expect("scene");
    let e1u = scu.elements.iter().find(|e| e.id == id1).unwrap();
    let e2u = scu.elements.iter().find(|e| e.id == id2).unwrap();
    assert!((0.5 * (e1u.bbox_min_m[0] + e1u.bbox_max_m[0]) - 2.0).abs() < 1e-3);
    assert!((e1u.yaw_rad.to_degrees() - 0.0).abs() < 1e-2);
    assert!((e2u.yaw_rad.to_degrees() - 15.0).abs() < 1e-2);

    // 1-step Redo re-applies both.
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, raw_scr) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let scr: StudioSceneResponse = serde_json::from_slice(&raw_scr).expect("scene");
    let e2r = scr.elements.iter().find(|e| e.id == id2).unwrap();
    assert!((e2r.yaw_rad.to_degrees() - 105.0).abs() < 1e-2);
}

#[tokio::test]
async fn phase58_batch_delete_atomic_undo_redo_and_mcp_177() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase58_studio().await;

    let (_, raw_sc0) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc0: StudioSceneResponse = serde_json::from_slice(&raw_sc0).expect("scene0");
    let initial_count = sc0.elements.len();
    assert!(initial_count >= 3);
    let target_ids: Vec<u32> = sc0.elements.iter().take(3).map(|e| e.id).collect();

    // Viewer RBAC -> 403.
    let (st_v, _) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &viewer_tok, Some(json!({ "element_ids": target_ids }))).await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Atomic batch delete of 3 elements.
    let (st_d, raw_d) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &editor_tok, Some(json!({ "element_ids": target_ids }))).await;
    assert_eq!(st_d, StatusCode::OK, "batch delete: {}", String::from_utf8_lossy(&raw_d));
    let dj: serde_json::Value = serde_json::from_slice(&raw_d).expect("json");
    assert_eq!(dj["deleted_count"], 3);

    let (_, raw_sc1) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc1: StudioSceneResponse = serde_json::from_slice(&raw_sc1).expect("scene1");
    assert_eq!(sc1.elements.len(), initial_count - 3);

    // 1-step Undo restores all 3 elements atomically.
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, raw_sc2) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc2: StudioSceneResponse = serde_json::from_slice(&raw_sc2).expect("scene2");
    assert_eq!(sc2.elements.len(), initial_count);

    // 1-step Redo deletes all 3 again.
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, raw_sc3) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc3: StudioSceneResponse = serde_json::from_slice(&raw_sc3).expect("scene3");
    assert_eq!(sc3.elements.len(), initial_count - 3);

    // Undo back so showcase is intact for MCP checks.
    let (st_u2, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u2, StatusCode::OK);

    // Workset lease check on batch-delete (peer borrows Architecture).
    let (st_b, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    let (st_c, _) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &editor_tok, Some(json!({ "element_ids": target_ids }))).await;
    assert_eq!(st_c, StatusCode::CONFLICT);

    // Verify MCP tools/list reports 180 tools including #175, #176, #177.
    let (st_mcp, raw_mcp) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st_mcp, StatusCode::OK);
    let mcp_v: serde_json::Value = serde_json::from_slice(&raw_mcp).expect("mcp json");
    let tools = mcp_v["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 312, "expected 303 MCP tools");
    for name in ["revcraft_mirror_elements", "revcraft_batch_transform_elements", "revcraft_batch_delete_elements"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Verify UI assets include Phase 58 Modify Ribbon modals & zero innerHTML.
    let (st_html, raw_html) = http_req(addr, Method::GET, "/", None, None, Vec::new()).await;
    assert_eq!(st_html, StatusCode::OK);
    let html = String::from_utf8(raw_html).expect("utf8");
    for needle in ["btn-mirror-selected", "btn-transform-selected", "mirror-modal", "transform-modal"] {
        assert!(html.contains(needle), "studio_app.html missing {needle}");
    }
    let (st_js, raw_js) = http_req(addr, Method::GET, "/app.js", None, None, Vec::new()).await;
    assert_eq!(st_js, StatusCode::OK);
    let js = String::from_utf8(raw_js).expect("utf8");
    assert!(!js.contains("innerHTML") && !js.contains("outerHTML"));
    assert!(js.contains("/api/studio/elements/mirror"));
    assert!(js.contains("/api/studio/elements/transform"));
    assert!(js.contains("/api/studio/elements/batch-delete"));
}

#[tokio::test]
async fn phase58_mcp_tools_call_auto_pivot_and_unknown_field_rejection() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase58_studio().await;

    let (_, r1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    let id1 = serde_json::from_slice::<serde_json::Value>(&r1).unwrap()["id"].as_u64().unwrap() as u32;

    // 1. MCP revcraft_mirror_elements (copy)
    let (st1, b1) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "revcraft_mirror_elements",
                "arguments": { "element_ids": [id1], "axis": "x", "axis_offset_m": 4.0, "copy": true }
            }
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let v1: serde_json::Value = serde_json::from_slice(&b1).unwrap();
    assert_ne!(v1["result"]["isError"], true, "mirror MCP error: {v1}");
    let id2 = v1["result"]["structuredContent"]["affected_element_ids"][0].as_u64().unwrap() as u32;

    // 2. MCP revcraft_batch_transform_elements (auto group centroid pivot)
    let (st2, b2) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "revcraft_batch_transform_elements",
                "arguments": { "element_ids": [id1, id2], "offset_m": [0.0, 1.0, 0.0], "rotate_deg": 180.0 }
            }
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert_ne!(v2["result"]["isError"], true, "transform MCP error: {v2}");
    let pivot_x = v2["result"]["structuredContent"]["pivot_m"][0].as_f64().unwrap();
    assert!((pivot_x - 4.0).abs() < 1e-3, "expected auto pivot_x=4.0, got {pivot_x}");

    // 3. MCP revcraft_batch_delete_elements
    let (st3, b3) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "revcraft_batch_delete_elements",
                "arguments": { "element_ids": [id1, id2] }
            }
        })),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);
    let v3: serde_json::Value = serde_json::from_slice(&b3).unwrap();
    assert_ne!(v3["result"]["isError"], true, "batch delete MCP error: {v3}");
    assert_eq!(v3["result"]["structuredContent"]["deleted_count"], 2);

    // 4. UNKNOWN_FIELD rejection on all 3 new tools (exact error code)
    for (tool, args) in [
        ("revcraft_mirror_elements", json!({ "element_ids": [1], "axis": "x", "bogus": 1 })),
        ("revcraft_batch_transform_elements", json!({ "element_ids": [1], "offset_m": [1.0, 0.0, 0.0], "bogus": 1 })),
        ("revcraft_batch_delete_elements", json!({ "element_ids": [1], "bogus": 1 })),
    ] {
        let (st_u, bu) = json_req(
            addr,
            Method::POST,
            "/api/studio/mcp",
            &editor_tok,
            Some(json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })),
        )
        .await;
        assert_eq!(st_u, StatusCode::OK);
        let vu: serde_json::Value = serde_json::from_slice(&bu).unwrap();
        assert_eq!(vu["result"]["isError"], true, "expected UNKNOWN_FIELD error for {tool}: {vu}");
        assert_eq!(
            vu["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD",
            "expected structured error code UNKNOWN_FIELD for {tool}: {vu}"
        );
    }

    // 5. Viewer RBAC rejection (FORBIDDEN_ROLE) on all 3 new MCP tools
    for (tool, args) in [
        ("revcraft_mirror_elements", json!({ "element_ids": [1], "axis": "x", "copy": true })),
        ("revcraft_batch_transform_elements", json!({ "element_ids": [1], "offset_m": [1.0, 0.0, 0.0] })),
        ("revcraft_batch_delete_elements", json!({ "element_ids": [1] })),
    ] {
        let (st_v, bv) = json_req(
            addr,
            Method::POST,
            "/api/studio/mcp",
            &viewer_tok,
            Some(json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })),
        )
        .await;
        assert_eq!(st_v, StatusCode::OK);
        let vv: serde_json::Value = serde_json::from_slice(&bv).unwrap();
        assert_eq!(vv["result"]["isError"], true, "expected viewer MCP error for {tool}: {vv}");
        assert_eq!(
            vv["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE",
            "expected FORBIDDEN_ROLE for viewer calling {tool}: {vv}"
        );
    }
}

#[tokio::test]
async fn phase58_atomicity_validation_bounds_and_transform_workset_conflict() {
    let (_dir, addr, editor_tok, peer_tok, _viewer_tok) = spawn_phase58_studio().await;

    // Create two fresh Walls + a StructuralColumn with hosted rebar
    let (_, b1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    let wall_id = serde_json::from_slice::<serde_json::Value>(&b1).unwrap()["id"].as_u64().unwrap() as u32;

    let (_, b2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "StructuralColumn", "x_m": 5.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.5, "width_y_m": 0.5, "height_z_m": 3.0 })),
    )
    .await;
    let col_id = serde_json::from_slice::<serde_json::Value>(&b2).unwrap()["id"].as_u64().unwrap() as u32;

    // Attach hosted rebar cage to col_id
    let (st_rb, rb_body) = json_req(
        addr,
        Method::POST,
        "/api/studio/rebar/cages",
        &editor_tok,
        Some(json!({
            "host_element_id": col_id,
            "mark": "C-01"
        })),
    )
    .await;
    assert_eq!(st_rb, StatusCode::CREATED, "rebar cage creation failed: {}", String::from_utf8_lossy(&rb_body));

    // 1. Mixed batch-delete [valid wall_id, missing 999999] -> 400 AND wall_id survives untouched
    let (st_miss, _) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &editor_tok, Some(json!({ "element_ids": [wall_id, 999_999] })))
            .await;
    assert_eq!(st_miss, StatusCode::BAD_REQUEST);
    let (_, sc_after_miss) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc_v: serde_json::Value = serde_json::from_slice(&sc_after_miss).unwrap();
    assert!(
        sc_v["elements"].as_array().unwrap().iter().any(|e| e["id"] == wall_id),
        "valid element must survive failed mixed batch-delete (400)"
    );

    // 2. Mixed batch-delete [valid wall_id, hosted-rebar col_id] -> 409 AND both survive untouched
    let (st_rebar_del, _) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &editor_tok, Some(json!({ "element_ids": [wall_id, col_id] })))
            .await;
    assert_eq!(st_rebar_del, StatusCode::CONFLICT);
    let (_, sc_after_rebar) = json_req(addr, Method::GET, "/api/studio/scene", &editor_tok, None).await;
    let sc_v2: serde_json::Value = serde_json::from_slice(&sc_after_rebar).unwrap();
    assert!(
        sc_v2["elements"].as_array().unwrap().iter().any(|e| e["id"] == wall_id),
        "valid wall_id must survive failed hosted-rebar batch-delete (409)"
    );
    assert!(
        sc_v2["elements"].as_array().unwrap().iter().any(|e| e["id"] == col_id),
        "hosted-rebar col_id must survive failed batch-delete (409)"
    );

    // 3. Empty [], duplicate [id, id], and >64 element_ids validation -> 400 across all 3 endpoints
    let over_limit: Vec<u32> = (1..=65).collect();
    for (path, payload) in [
        ("/api/studio/elements/mirror", json!({ "element_ids": [], "axis": "x" })),
        ("/api/studio/elements/mirror", json!({ "element_ids": [wall_id, wall_id], "axis": "x" })),
        ("/api/studio/elements/mirror", json!({ "element_ids": over_limit, "axis": "x" })),
        ("/api/studio/elements/transform", json!({ "element_ids": [], "offset_m": [1.0, 0.0, 0.0] })),
        ("/api/studio/elements/transform", json!({ "element_ids": [wall_id, wall_id], "offset_m": [1.0, 0.0, 0.0] })),
        ("/api/studio/elements/transform", json!({ "element_ids": over_limit, "offset_m": [1.0, 0.0, 0.0] })),
        ("/api/studio/elements/batch-delete", json!({ "element_ids": [] })),
        ("/api/studio/elements/batch-delete", json!({ "element_ids": [wall_id, wall_id] })),
        ("/api/studio/elements/batch-delete", json!({ "element_ids": over_limit })),
    ] {
        let (st, b) = json_req(addr, Method::POST, path, &editor_tok, Some(payload)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 on {path}, got {st}: {}", String::from_utf8_lossy(&b));
    }

    // 4. Peer workset lease on Architecture blocks POST /api/studio/elements/transform with 409 Conflict
    let (st_lease, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "ttl_seconds": 300 })),
    )
    .await;
    assert_eq!(st_lease, StatusCode::OK);

    let (st_tf_conflict, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [wall_id], "offset_m": [1.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st_tf_conflict, StatusCode::CONFLICT, "peer Architecture lease must block transform with 409");
}
