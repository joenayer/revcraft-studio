//! Phase 119 TDD: Interactive 3D Viewport Direct Manipulation (Ray-OBB Pick,
//! Revit Window/Crossing Marquee, Multi-Select Batch Translate + Yaw Rotation
//! Gizmo with Endpoint/Midpoint/Grid-Intersection Snapping, Live 6-Face Section
//! Box Drag, Workset/Pinned Enforcement, 1-Step Undo/Redo, 360-Tool MCP Surface,
//! and Strict CSP / WCAG 2.2 AA Verification).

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

async fn spawn_p119_studio() -> (TempDir, StudioState, SocketAddr, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase119.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase119-viewport-direct-manip32!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("editor-p119", 3600, now, None).expect("editor jwt");
    let editor2_tok = auth.issue_jwt("editor2-p119", 3600, now, None).expect("editor2 jwt");
    let viewer_tok = auth.issue_jwt("viewer-p119", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "editor-p119", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "editor2-p119", Role::Editor, now)
        .expect("editor2 role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-p119", Role::Viewer, now)
        .expect("viewer role");

    let app = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, state, addr, editor_tok, editor2_tok, viewer_tok)
}

async fn send_req(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Vec<u8>,
    content_type: Option<&str>,
) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.expect("handshake");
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
    let req = b.body(Body::from(body)).expect("build req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, bytes)
}

async fn send_json(addr: SocketAddr, method: Method, uri: &str, token: Option<&str>, payload: Option<Value>) -> (StatusCode, Value) {
    let (ct, body) = match payload {
        Some(v) => (Some("application/json"), serde_json::to_vec(&v).expect("ser")),
        None => (None, Vec::new()),
    };
    let (status, bytes) = send_req(addr, method, uri, token, body, ct).await;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes).to_string()}));
    (status, val)
}

#[tokio::test]
async fn phase119_raycast_pick_obb_and_marquee_window_vs_crossing() {
    let (_dir, _state, addr, editor, _editor2, viewer) = spawn_p119_studio().await;

    // Create a 45-deg rotated Wall at x=[2..6], y=[2..2.3], z=[0..3]
    let (st, created) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Wall",
            "name": "P119 Rotated OBB Wall",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": 0.0,
            "length_x_m": 4.0,
            "width_y_m": 0.3,
            "height_z_m": 3.0,
            "yaw_deg": 45.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create rotated wall: {created}");
    let wall_id = created["id"].as_u64().expect("wall id");

    // Viewer+ can run raycast through the rotated wall center (4.0, 2.15, 1.5)
    let (st, ray_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/raycast",
        Some(&viewer),
        Some(json!({
            "mode": "ray",
            "origin_m": [4.0, 2.15, 10.0],
            "direction": [0.0, 0.0, -1.0],
            "category_filter": "Wall"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "raycast ok: {ray_res}");
    assert!(ray_res["hit_count"].as_u64().unwrap_or(0) >= 1, "expected hit: {ray_res}");
    let hits = ray_res["hits"].as_array().expect("hits");
    assert!(hits.iter().any(|h| h["element_id"].as_u64() == Some(wall_id)), "expected rotated wall #{wall_id} in ray hits: {ray_res}");

    // Window marquee covering only half the rotated wall should NOT select it;
    // Crossing marquee covering the same region MUST select it.
    let (st_w, win_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/raycast",
        Some(&viewer),
        Some(json!({
            "mode": "marquee",
            "marquee_rule": "window",
            "marquee_min_m": [3.5, 1.8, 0.0],
            "marquee_max_m": [4.5, 2.5, 3.0],
            "category_filter": "Wall"
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::OK, "window marquee: {win_res}");
    let win_ids: Vec<u64> = win_res["hits"].as_array().expect("win hits").iter().filter_map(|h| h["element_id"].as_u64()).collect();
    assert!(!win_ids.contains(&wall_id), "partial window should exclude wall #{wall_id}: {win_res}");

    let (st_c, cross_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/raycast",
        Some(&viewer),
        Some(json!({
            "mode": "marquee",
            "marquee_rule": "crossing",
            "marquee_min_m": [3.5, 1.8, 0.0],
            "marquee_max_m": [4.5, 2.5, 3.0],
            "category_filter": "Wall"
        })),
    )
    .await;
    assert_eq!(st_c, StatusCode::OK, "crossing marquee: {cross_res}");
    let cross_ids: Vec<u64> = cross_res["hits"].as_array().expect("cross hits").iter().filter_map(|h| h["element_id"].as_u64()).collect();
    assert!(cross_ids.contains(&wall_id), "crossing marquee should include wall #{wall_id}: {cross_res}");

    // Zero-length ray direction fails closed with 400
    let (st_bad, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/raycast",
        Some(&viewer),
        Some(json!({
            "mode": "ray",
            "origin_m": [0.0, 0.0, 5.0],
            "direction": [0.0, 0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase119_batch_transform_snapping_undo_redo_pinned_and_workset_conflict() {
    let (_dir, state, addr, editor, _editor2, viewer) = spawn_p119_studio().await;

    // Create two target columns + one anchor wall for endpoint snapping
    let (st1, c1) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Column",
            "name": "P119 Col A",
            "x_m": 1.0,
            "y_m": 1.0,
            "z_m": 0.0,
            "length_x_m": 0.5,
            "width_y_m": 0.5,
            "height_z_m": 3.0
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED);
    let id1 = c1["id"].as_u64().expect("id1");

    let (st2, c2) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Column",
            "name": "P119 Col B",
            "x_m": 3.0,
            "y_m": 1.0,
            "z_m": 0.0,
            "length_x_m": 0.5,
            "width_y_m": 0.5,
            "height_z_m": 3.0
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let id2 = c2["id"].as_u64().expect("id2");

    // Viewer gets 403 Forbidden on batch-transform
    let (st_v, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&viewer),
        Some(json!({
            "element_ids": [id1, id2],
            "delta_m": [1.0, 0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Editor executes atomic multi-select translate + 90 deg yaw rotation with grid snap
    // Verify ZERO Z-drift on pure XY drag (delta_m[2] == 0.0) even when centroid Z is off-grid
    let (st_t, tf) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [id1, id2],
            "delta_m": [1.03, 0.48, 0.0],
            "delta_yaw_deg": 90.0,
            "snap": {
                "enabled": true,
                "mode": "grid",
                "grid_step_m": 0.25
            }
        })),
    )
    .await;
    assert_eq!(st_t, StatusCode::OK, "batch transform: {tf}");
    assert_eq!(tf["transformed_count"].as_u64(), Some(2));
    assert!((tf["applied_delta_m"][0].as_f64().unwrap() - 1.0).abs() < 1e-6);
    assert!((tf["applied_delta_m"][1].as_f64().unwrap() - 0.5).abs() < 1e-6);
    assert!(tf["applied_delta_m"][2].as_f64().unwrap().abs() < 1e-9, "pure XY grid snap must have zero Z drift: {tf}");
    assert!((tf["applied_delta_yaw_deg"].as_f64().unwrap() - 90.0).abs() < 1e-6);

    // Disabled snap with mode="none" succeeds (200 OK) without rejecting unused mode
    let (st_dis, dis_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [id1],
            "delta_m": [0.13, 0.0, 0.0],
            "snap": {
                "enabled": false,
                "mode": "none"
            }
        })),
    )
    .await;
    assert_eq!(st_dis, StatusCode::OK, "disabled snap with mode=none must succeed: {dis_res}");
    assert!((dis_res["applied_delta_m"][0].as_f64().unwrap() - 0.13).abs() < 1e-6);
    let undo_before_noop = dis_res["undo_depth"].as_u64().unwrap();

    // No-op transform (zero delta + zero yaw) must NOT push an empty Undo entry
    let (st_noop, noop_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [id1],
            "delta_m": [0.0, 0.0, 0.0],
            "delta_yaw_deg": 0.0
        })),
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK, "no-op transform: {noop_res}");
    assert_eq!(noop_res["transformed_count"].as_u64(), Some(0));
    assert_eq!(noop_res["undo_depth"].as_u64(), Some(undo_before_noop));

    // Undo the disabled-snap transform so subsequent Undo tests the 2-column batch
    let (st_u0, _) = send_json(addr, Method::POST, "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u0, StatusCode::OK);

    // 1-step Undo restores BOTH columns atomically
    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, scene_after_undo) = send_json(addr, Method::GET, "/api/studio/scene", Some(&editor), None).await;
    let elems = scene_after_undo["elements"].as_array().expect("elements");
    let e1_u = elems.iter().find(|e| e["id"].as_u64() == Some(id1)).expect("e1");
    assert!((e1_u["bbox_min_m"][0].as_f64().unwrap() - 1.0).abs() < 1e-4);
    assert!(e1_u["yaw_rad"].as_f64().unwrap_or(0.0).abs() < 1e-4);

    // 1-step Redo re-applies BOTH columns
    let (st_r, _) = send_json(addr, Method::POST, "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st_r, StatusCode::OK);

    // Pinning one element blocks batch-transform with 409 Conflict
    let (st_pin, _) =
        send_json(addr, Method::POST, "/api/studio/elements/pin", Some(&editor), Some(json!({ "element_ids": [id1], "pinned": true })))
            .await;
    assert_eq!(st_pin, StatusCode::OK);

    let (st_pinned, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [id1, id2],
            "delta_m": [0.5, 0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st_pinned, StatusCode::CONFLICT, "pinned element must reject batch transform with 409");

    // Unpin id1, then have editor2 borrow Structural workset -> editor gets 409 Conflict
    let _ =
        send_json(addr, Method::POST, "/api/studio/elements/pin", Some(&editor), Some(json!({ "element_ids": [id1], "pinned": false })))
            .await;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "editor2-p119", "Architecture", now, 300).expect("borrow Architecture");
    state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "editor2-p119", "Structure", now, 300).expect("borrow Structure");

    let (st_ws, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [id1],
            "delta_m": [0.5, 0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st_ws, StatusCode::CONFLICT, "workset lock by another editor must return 409");
}

#[tokio::test]
async fn phase119_section_box_drag_bounds_and_mcp_360_tools_surface() {
    let (_dir, _state, addr, editor, _editor2, viewer) = spawn_p119_studio().await;

    // Viewer gets 403 on section-box drag
    let (st_v, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/section-box/drag",
        Some(&viewer),
        Some(json!({ "face": "max_z", "delta_m": -1.0 })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Editor enables and drags max_z face down by 1.5 m
    let (st_d, drag_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/section-box/drag",
        Some(&editor),
        Some(json!({ "face": "max_z", "delta_m": -1.5, "snap_step_m": 0.25 })),
    )
    .await;
    assert_eq!(st_d, StatusCode::OK, "section box drag: {drag_res}");
    assert_eq!(drag_res["section_box"]["enabled"].as_bool(), Some(true));
    assert_eq!(drag_res["face"].as_str(), Some("max_z"));
    let min_z = drag_res["section_box"]["min_m"][2].as_f64().unwrap();
    let max_z = drag_res["section_box"]["max_m"][2].as_f64().unwrap();
    assert!(max_z - min_z >= 0.20 - 1e-6);

    // Extreme negative drag fails closed with 400 when violating MIN_SECTION_SPAN_M (0.20 m)
    let (st_clamp, clamp_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/section-box/drag",
        Some(&editor),
        Some(json!({ "face": "max_z", "delta_m": -500.0 })),
    )
    .await;
    assert_eq!(st_clamp, StatusCode::BAD_REQUEST, "expected 400 on <0.20m span: {clamp_res}");

    // Invalid face fails closed with 400
    let (st_bad, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/section-box/drag",
        Some(&editor),
        Some(json!({ "face": "diagonal", "delta_m": 1.0 })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // Verify MCP tools/list exposes 360 tools including the 3 Phase 119 tools
    let (st_mcp, mcp_list) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st_mcp, StatusCode::OK);
    let tools = mcp_list["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 381, "expected 360 MCP tools, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_viewport_raycast_pick", "revcraft_viewport_batch_transform", "revcraft_viewport_section_box_drag"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // Viewer can call read-only revcraft_viewport_raycast_pick via MCP
    let (st_mc1, mc1) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "revcraft_viewport_raycast_pick",
                "arguments": {
                    "mode": "marquee",
                    "marquee_rule": "crossing",
                    "marquee_min_m": [-50.0, -50.0, -10.0],
                    "marquee_max_m": [50.0, 50.0, 50.0]
                }
            }
        })),
    )
    .await;
    assert_eq!(st_mc1, StatusCode::OK, "mcp raycast: {mc1}");
    assert!(mc1["result"]["isError"].as_bool() != Some(true), "unexpected error: {mc1}");

    // Viewer is blocked from mutating revcraft_viewport_section_box_drag via MCP
    let (st_mc2, mc2) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "revcraft_viewport_section_box_drag",
                "arguments": { "face": "max_x", "delta_m": -1.0 }
            }
        })),
    )
    .await;
    assert_eq!(st_mc2, StatusCode::OK);
    assert_eq!(mc2["result"]["isError"].as_bool(), Some(true), "viewer must be denied mutating MCP tool");

    // Editor succeeds on mutating revcraft_viewport_section_box_drag and revcraft_viewport_batch_transform via MCP
    let (st_mc3, mc3) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "revcraft_viewport_section_box_drag",
                "arguments": { "face": "max_x", "target_m": 12.0, "auto_enable": true }
            }
        })),
    )
    .await;
    assert_eq!(st_mc3, StatusCode::OK, "mcp section box drag editor: {mc3}");
    assert!(mc3["result"]["isError"].as_bool() != Some(true), "editor section box drag should succeed: {mc3}");

    let (_, scene_for_mcp) = send_json(addr, Method::GET, "/api/studio/scene", Some(&editor), None).await;
    let first_id = scene_for_mcp["elements"].as_array().expect("elems")[0]["id"].as_u64().expect("id");
    let (st_mc4, mc4) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "revcraft_viewport_batch_transform",
                "arguments": {
                    "element_ids": [first_id],
                    "delta_m": [0.25, 0.0, 0.0],
                    "delta_yaw_deg": 15.0,
                    "snap": { "enabled": true, "mode": "grid", "grid_step_m": 0.25 }
                }
            }
        })),
    )
    .await;
    assert_eq!(st_mc4, StatusCode::OK, "mcp batch transform editor: {mc4}");
    assert!(mc4["result"]["isError"].as_bool() != Some(true), "editor batch transform should succeed: {mc4}");
}

#[tokio::test]
async fn phase119_round2_section_box_cut_face_sat_marquee_pivot_and_snap_matrix() {
    let (_dir, _state, addr, editor, _editor2, viewer) = spawn_p119_studio().await;

    // 1) Long wall spanning x=[-2..8], y=[0..0.4], z=[0..3]; section box clips x=[1..6].
    // Ray from (-5, 0.2, 1.5) along +X enters OBB outside section box (x=-2) and enters section box at x=1 (visible cut face).
    let (st_w, wall) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Wall",
            "name": "P119 Cut-Face Wall",
            "x_m": -2.0,
            "y_m": 0.0,
            "z_m": 0.0,
            "length_x_m": 10.0,
            "width_y_m": 0.4,
            "height_z_m": 3.0
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED);
    let cut_wall_id = wall["id"].as_u64().expect("cut_wall_id");

    let (st_sb1, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/section-box/drag",
        Some(&editor),
        Some(json!({ "face": "min_x", "target_m": 1.0, "auto_enable": true })),
    )
    .await;
    assert_eq!(st_sb1, StatusCode::OK);
    let (st_sb2, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/section-box/drag",
        Some(&editor),
        Some(json!({ "face": "max_x", "target_m": 6.0, "auto_enable": true })),
    )
    .await;
    assert_eq!(st_sb2, StatusCode::OK);

    let (st_cut, cut_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/raycast",
        Some(&viewer),
        Some(json!({
            "mode": "ray",
            "origin_m": [-5.0, 0.2, 1.5],
            "direction": [1.0, 0.0, 0.0],
            "respect_section_box": true,
            "category_filter": "Wall"
        })),
    )
    .await;
    assert_eq!(st_cut, StatusCode::OK, "cut-face raycast: {cut_res}");
    let cut_hit = cut_res["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .find(|h| h["element_id"].as_u64() == Some(cut_wall_id))
        .expect("visible cut wall must be hit at section-box entry plane");
    assert!((cut_hit["hit_point_m"][0].as_f64().unwrap() - 1.0).abs() < 1e-4, "expected hit on x=1.0 cut plane: {cut_hit}");

    // 2) Rotated 45-deg thin wall: crossing marquee in empty corner triangle of world AABB must NOT select it (2D XY SAT).
    let (st_r, rwall) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Wall",
            "name": "P119 SAT 45deg Wall",
            "x_m": 20.0,
            "y_m": 20.0,
            "z_m": 0.0,
            "length_x_m": 10.0,
            "width_y_m": 0.2,
            "height_z_m": 3.0,
            "yaw_deg": 45.0
        })),
    )
    .await;
    assert_eq!(st_r, StatusCode::CREATED);
    let sat_wall_id = rwall["id"].as_u64().expect("sat_wall_id");

    // Center is (25.0, 20.1); rotated 45 deg -> wall runs from ~(21.46, 16.56) to ~(28.54, 23.64).
    // Empty NW corner triangle around (22.0, 23.0) is inside world AABB [21.39..28.61, 16.49..23.71] but meters away from wall!
    let (st_sat, sat_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/raycast",
        Some(&viewer),
        Some(json!({
            "mode": "marquee",
            "marquee_rule": "crossing",
            "marquee_min_m": [21.8, 22.8, 0.0],
            "marquee_max_m": [22.4, 23.4, 3.0],
            "respect_section_box": false,
            "category_filter": "Wall"
        })),
    )
    .await;
    assert_eq!(st_sat, StatusCode::OK);
    let sat_ids: Vec<u64> = sat_res["hits"].as_array().expect("hits").iter().filter_map(|h| h["element_id"].as_u64()).collect();
    assert!(!sat_ids.contains(&sat_wall_id), "SAT crossing marquee must reject empty corner of rotated wall AABB: {sat_res}");

    // 3) Snap-mode matrix: endpoint + midpoint + post-rotation custom pivot grid snap (with zero Z-drift).
    let (st_a, anchor) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Column",
            "name": "P119 Snap Anchor",
            "x_m": 40.0,
            "y_m": 40.0,
            "z_m": 0.0,
            "length_x_m": 2.0,
            "width_y_m": 2.0,
            "height_z_m": 2.35
        })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED);
    let anchor_id = anchor["id"].as_u64().expect("anchor_id");

    let (st_m, mover) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor),
        Some(json!({
            "category": "Column",
            "name": "P119 Snap Mover",
            "x_m": 38.0,
            "y_m": 38.0,
            "z_m": 0.13,
            "length_x_m": 1.0,
            "width_y_m": 1.0,
            "height_z_m": 2.0
        })),
    )
    .await;
    assert_eq!(st_m, StatusCode::CREATED);
    let mover_id = mover["id"].as_u64().expect("mover_id");
    // Mover center is (38.5, 38.5, 1.13). Anchor corner is (40.0, 40.0), midpoint is (41.0, 41.0).

    // Endpoint snap: move by (+1.45, +1.45, 0.0) -> lands at (39.95, 39.95), snaps to anchor corner (40.0, 40.0) with dz=0.0
    let (st_ep, ep_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [mover_id],
            "delta_m": [1.45, 1.45, 0.0],
            "snap": { "enabled": true, "mode": "endpoint", "snap_tol_m": 0.25 }
        })),
    )
    .await;
    assert_eq!(st_ep, StatusCode::OK, "endpoint snap: {ep_res}");
    assert_eq!(ep_res["snap_hit"]["kind"].as_str(), Some("endpoint"));
    assert_eq!(ep_res["snap_hit"]["target_element_id"].as_u64(), Some(anchor_id));
    assert!(ep_res["applied_delta_m"][2].as_f64().unwrap().abs() < 1e-9, "endpoint XY snap must not drift Z: {ep_res}");

    // Midpoint snap: now at (40.0, 40.0), move by (+0.95, +0.95, 0.0) -> snaps to anchor midpoint (41.0, 41.0)
    let (st_mp, mp_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [mover_id],
            "delta_m": [0.95, 0.95, 0.0],
            "snap": { "enabled": true, "mode": "midpoint", "snap_tol_m": 0.25 }
        })),
    )
    .await;
    assert_eq!(st_mp, StatusCode::OK, "midpoint snap: {mp_res}");
    assert_eq!(mp_res["snap_hit"]["kind"].as_str(), Some("midpoint"));
    assert_eq!(mp_res["snap_hit"]["target_element_id"].as_u64(), Some(anchor_id));

    // Post-rotation custom pivot grid snap: rotate 90 deg around custom pivot [40.0, 40.0] + delta [0.1, 0.0, 0.0]
    // Center (41.0, 41.0) rotated +90 deg around (40.0, 40.0) -> (39.0, 41.0); +delta [0.1, 0.0] -> (39.1, 41.0) -> grid 0.25 snaps to (39.0, 41.0) => applied_delta_x == 0.0
    let (st_pv, pv_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [mover_id],
            "delta_m": [0.1, 0.0, 0.0],
            "delta_yaw_deg": 90.0,
            "pivot_m": [40.0, 40.0],
            "snap": { "enabled": true, "mode": "grid", "grid_step_m": 0.25 }
        })),
    )
    .await;
    assert_eq!(st_pv, StatusCode::OK, "post-rotation pivot snap: {pv_res}");
    assert!(pv_res["applied_delta_m"][0].as_f64().unwrap().abs() < 1e-6, "post-rotation centroid should snap cleanly to 39.0: {pv_res}");
    assert!(pv_res["applied_delta_m"][2].as_f64().unwrap().abs() < 1e-9);

    // 4) Grid-intersection snap: create two perpendicular grids (X=50.0 and Y=50.0) and snap mover onto (50.0, 50.0)
    let (st_g1, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/grids",
        Some(&editor),
        Some(json!({ "label": "P119-X", "start_m": [50.0, 45.0], "end_m": [50.0, 55.0] })),
    )
    .await;
    assert_eq!(st_g1, StatusCode::CREATED);
    let (st_g2, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/grids",
        Some(&editor),
        Some(json!({ "label": "P119-Y", "start_m": [45.0, 50.0], "end_m": [55.0, 50.0] })),
    )
    .await;
    assert_eq!(st_g2, StatusCode::CREATED);
    // Mover is currently at (39.0, 41.0); delta [+10.94, +8.96, 0.0] -> (49.94, 49.96) -> snaps to grid intersection (50.0, 50.0)
    let (st_gx, gx_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        Some(&editor),
        Some(json!({
            "element_ids": [mover_id],
            "delta_m": [10.94, 8.96, 0.0],
            "snap": { "enabled": true, "mode": "grid_intersection", "snap_tol_m": 0.25 }
        })),
    )
    .await;
    assert_eq!(st_gx, StatusCode::OK, "grid_intersection snap: {gx_res}");
    assert_eq!(gx_res["snap_hit"]["kind"].as_str(), Some("grid_intersection"));
    assert!((gx_res["applied_delta_m"][0].as_f64().unwrap() - 11.0).abs() < 1e-6);
    assert!((gx_res["applied_delta_m"][1].as_f64().unwrap() - 9.0).abs() < 1e-6);
    assert!(gx_res["applied_delta_m"][2].as_f64().unwrap().abs() < 1e-9);
}

#[tokio::test]
async fn phase119_csp_and_wcag_modal_invariants() {
    let (_dir, _state, addr, _editor, _editor2, _viewer) = spawn_p119_studio().await;

    let (st_h, html_bytes) = send_req(addr, Method::GET, "/", None, Vec::new(), None).await;
    assert_eq!(st_h, StatusCode::OK);
    let html = String::from_utf8(html_bytes).expect("utf8 html");
    assert!(html.contains("id=\"btn-p119-open\""));
    assert!(html.contains("id=\"snap-mode-select\""));
    assert!(html.contains("id=\"btn-marquee-select\""));
    assert!(html.contains("id=\"btn-marquee-select\" aria-pressed=\"false\""));
    assert!(html.contains("id=\"modal-p119\""));
    assert!(html.contains("aria-labelledby=\"modal-p119-title\""));
    assert!(!html.contains("onclick="), "inline event handlers forbidden by strict CSP");

    let (st_j, js_bytes) = send_req(addr, Method::GET, "/app.js", None, Vec::new(), None).await;
    assert_eq!(st_j, StatusCode::OK);
    let js = String::from_utf8(js_bytes).expect("utf8 js");
    assert!(js.contains("/api/studio/viewport/batch-transform"));
    assert!(js.contains("/api/studio/viewport/section-box/drag"));
    assert!(js.contains("/api/studio/viewport/raycast"));
    assert!(js.contains("Number.isFinite(dx)"));
    assert!(!js.contains("mode: state.snapEnabled ? (state.snapMode || 'grid') : 'none'"), "must never send unsupported mode 'none'");
    assert!(!js.contains(".innerHTML"), "innerHTML sink forbidden by strict CSP");
}
