//! Phase 60 TDD: Revit Modify Ribbon Part 3 — Split Element (SL), Offset Element (OF),
//! and Model Groups (GP/UG), plus MCP tools #181-#183 (183 total).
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
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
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

async fn spawn_phase60_studio() -> (TempDir, SocketAddr, String, String, String) {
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

async fn find_opt_element(addr: SocketAddr, token: &str, id: u32) -> Option<serde_json::Value> {
    let (st, raw) = json_req(addr, Method::GET, "/api/studio/scene", token, None).await;
    assert_eq!(st, StatusCode::OK);
    let sc: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    sc["elements"].as_array().unwrap().iter().find(|e| e["id"] == id).cloned()
}

#[tokio::test]
async fn phase60_split_element_with_gap_guards_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase60_studio().await;

    // Create a 10m Wall along X
    let (st_c, b_c) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 10.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED);
    let w1 = serde_json::from_slice::<serde_json::Value>(&b_c).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer cannot split (403)
    let (st_v, _) = json_req(addr, Method::POST, "/api/studio/elements/split", &viewer_tok, Some(json!({ "element_id": w1 }))).await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Invalid split_ratio / gap_m -> 400
    let (st_r0, _) =
        json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": w1, "split_ratio": 0.99 })))
            .await;
    assert_eq!(st_r0, StatusCode::BAD_REQUEST);
    let (st_g0, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/split",
        &editor_tok,
        Some(json!({ "element_id": w1, "split_ratio": 0.5, "gap_m": -0.1 })),
    )
    .await;
    assert_eq!(st_g0, StatusCode::BAD_REQUEST);
    let (st_g5, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/split",
        &editor_tok,
        Some(json!({ "element_id": w1, "split_ratio": 0.5, "gap_m": 5.1 })),
    )
    .await;
    assert_eq!(st_g5, StatusCode::BAD_REQUEST);

    // Pinned element blocks split (409)
    let (st_p, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1], "pinned": true }))).await;
    assert_eq!(st_p, StatusCode::OK);
    let (st_sp_pin, _) = json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": w1 }))).await;
    assert_eq!(st_sp_pin, StatusCode::CONFLICT);
    let (st_up, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1], "pinned": false }))).await;
    assert_eq!(st_up, StatusCode::OK);

    // Split w1 at ratio 0.4 with 0.2m gap:
    // Segment 1: [0.0, 3.9], Segment 2: [4.1, 10.0]
    let (st_sp, b_sp) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/split",
        &editor_tok,
        Some(json!({ "element_id": w1, "split_ratio": 0.4, "gap_m": 0.2 })),
    )
    .await;
    assert_eq!(st_sp, StatusCode::CREATED, "split failed: {}", String::from_utf8_lossy(&b_sp));
    let vsp: serde_json::Value = serde_json::from_slice(&b_sp).unwrap();
    let w2 = vsp["created_element_id"].as_u64().unwrap() as u32;
    assert_eq!(vsp["split_axis"], "x");

    let e1 = find_opt_element(addr, &editor_tok, w1).await.unwrap();
    let e2 = find_opt_element(addr, &editor_tok, w2).await.unwrap();
    assert!((e1["bbox_min_m"][0].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((e1["bbox_max_m"][0].as_f64().unwrap() - 3.9).abs() < 1e-3);
    assert!((e2["bbox_min_m"][0].as_f64().unwrap() - 4.1).abs() < 1e-3);
    assert!((e2["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-3);
    assert_ne!(e1["mark"], e2["mark"], "second split segment must have distinct mark");

    // Undo restores w1 to [0.0, 10.0] and removes w2; Redo re-splits cleanly
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let e1_u = find_opt_element(addr, &editor_tok, w1).await.unwrap();
    assert!((e1_u["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-3);
    assert!(find_opt_element(addr, &editor_tok, w2).await.is_none());

    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let e1_r = find_opt_element(addr, &editor_tok, w1).await.unwrap();
    let e2_r = find_opt_element(addr, &editor_tok, w2).await.unwrap();
    assert!((e1_r["bbox_max_m"][0].as_f64().unwrap() - 3.9).abs() < 1e-3);
    assert!((e2_r["bbox_min_m"][0].as_f64().unwrap() - 4.1).abs() < 1e-3);

    // Peer workset lease blocks split (409)
    let (st_b, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    let (st_lc, _) = json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": w2 }))).await;
    assert_eq!(st_lc, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase60_offset_elements_copy_and_inplace_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase60_studio().await;

    let (st_c, b_c) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED);
    let w1 = serde_json::from_slice::<serde_json::Value>(&b_c).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer cannot offset (403); zero distance -> 400
    let (st_v, _) =
        json_req(addr, Method::POST, "/api/studio/elements/offset", &viewer_tok, Some(json!({ "element_ids": [w1], "distance_m": 1.5 })))
            .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_z, _) =
        json_req(addr, Method::POST, "/api/studio/elements/offset", &editor_tok, Some(json!({ "element_ids": [w1], "distance_m": 0.0 })))
            .await;
    assert_eq!(st_z, StatusCode::BAD_REQUEST);

    // Pin w1: copy=true succeeds (copy is unpinned, offset by +2.0m along Y normal); copy=false -> 409
    let (st_pin, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1], "pinned": true }))).await;
    assert_eq!(st_pin, StatusCode::OK);
    let (st_oc, b_oc) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [w1], "distance_m": 2.0, "copy": true })),
    )
    .await;
    assert_eq!(st_oc, StatusCode::CREATED, "offset copy failed: {}", String::from_utf8_lossy(&b_oc));
    let voc: serde_json::Value = serde_json::from_slice(&b_oc).unwrap();
    let copy_id = voc["affected_element_ids"][0].as_u64().unwrap() as u32;
    let ec = find_opt_element(addr, &editor_tok, copy_id).await.unwrap();
    assert!((ec["bbox_min_m"][1].as_f64().unwrap() - 2.0).abs() < 1e-3);
    assert_eq!(ec["pinned"], false);

    let (st_oi_pin, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [w1], "distance_m": -1.0, "copy": false })),
    )
    .await;
    assert_eq!(st_oi_pin, StatusCode::CONFLICT);

    // In-place offset on unpinned copy_id by -1.0m -> y_min becomes 1.0; Undo restores 2.0; Redo restores 1.0
    let (st_oi, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [copy_id], "distance_m": -1.0, "copy": false })),
    )
    .await;
    assert_eq!(st_oi, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, copy_id).await.unwrap()["bbox_min_m"][1].as_f64().unwrap() - 1.0).abs() < 1e-3);

    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, copy_id).await.unwrap()["bbox_min_m"][1].as_f64().unwrap() - 2.0).abs() < 1e-3);
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, copy_id).await.unwrap()["bbox_min_m"][1].as_f64().unwrap() - 1.0).abs() < 1e-3);

    // Peer workset lease blocks offset (409)
    let (st_b, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    let (st_lc, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [copy_id], "distance_m": 1.0, "copy": true })),
    )
    .await;
    assert_eq!(st_lc, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase60_model_groups_create_ungroup_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase60_studio().await;

    let mut ids = Vec::new();
    for x in [0.0, 5.0] {
        let (st_w, b) = json_req(
            addr,
            Method::POST,
            "/api/studio/elements",
            &editor_tok,
            Some(json!({ "category": "Wall", "x_m": x, "y_m": 0.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
        )
        .await;
        assert_eq!(st_w, StatusCode::CREATED);
        ids.push(serde_json::from_slice::<serde_json::Value>(&b).unwrap()["id"].as_u64().unwrap() as u32);
    }
    let (w1, w2) = (ids[0], ids[1]);

    // Viewer cannot group (403); <2 elements -> 400
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &viewer_tok,
        Some(json!({ "action": "create", "name": "Core Walls", "element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_one, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Too Small", "element_ids": [w1] })),
    )
    .await;
    assert_eq!(st_one, StatusCode::BAD_REQUEST);

    // Create Model Group
    let (st_g, b_g) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Core Walls", "element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_g, StatusCode::CREATED, "group create failed: {}", String::from_utf8_lossy(&b_g));
    let vg: serde_json::Value = serde_json::from_slice(&b_g).unwrap();
    let gid = vg["group_id"].as_u64().unwrap() as u32;
    assert_eq!(find_opt_element(addr, &editor_tok, w1).await.unwrap()["group_id"].as_u64(), Some(gid as u64));
    assert_eq!(find_opt_element(addr, &editor_tok, w2).await.unwrap()["group_name"], "Core Walls");

    // Duplicate membership in another group -> 409 Conflict
    let (st_dup_g, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Overlap", "element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_dup_g, StatusCode::CONFLICT);

    // Ungroup -> clears group_id; Undo restores group_id; Redo clears again
    let (st_ug, _) =
        json_req(addr, Method::POST, "/api/studio/elements/group", &editor_tok, Some(json!({ "action": "ungroup", "group_id": gid })))
            .await;
    assert_eq!(st_ug, StatusCode::OK);
    assert!(find_opt_element(addr, &editor_tok, w1).await.unwrap()["group_id"].is_null());

    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert_eq!(find_opt_element(addr, &editor_tok, w1).await.unwrap()["group_id"].as_u64(), Some(gid as u64));
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert!(find_opt_element(addr, &editor_tok, w1).await.unwrap()["group_id"].is_null());

    // Peer workset lease blocks group create (409)
    let (st_b, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);
    let (st_lc, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Blocked", "element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_lc, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase60_mcp_183_tools_call_and_error_contracts() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase60_studio().await;

    let (st_l, b_l) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st_l, StatusCode::OK);
    let vl: serde_json::Value = serde_json::from_slice(&b_l).unwrap();
    let tools = vl["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 294, "expected 294 MCP tools, got {}", tools.len());
    for name in ["revcraft_split_element", "revcraft_offset_elements", "revcraft_manage_model_group"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // UNKNOWN_FIELD + FORBIDDEN_ROLE on all 3 tools
    for (tool, bad_args, ok_args) in [
        ("revcraft_split_element", json!({ "element_id": 1, "bogus": 1 }), json!({ "element_id": 1 })),
        (
            "revcraft_offset_elements",
            json!({ "element_ids": [1], "distance_m": 1.0, "bogus": 1 }),
            json!({ "element_ids": [1], "distance_m": 1.0 }),
        ),
        (
            "revcraft_manage_model_group",
            json!({ "action": "create", "name": "G", "element_ids": [1, 2], "bogus": 1 }),
            json!({ "action": "create", "name": "G", "element_ids": [1, 2] }),
        ),
    ] {
        let (st_u, bu) = json_req(
            addr,
            Method::POST,
            "/api/studio/mcp",
            &editor_tok,
            Some(json!({ "jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": { "name": tool, "arguments": bad_args } })),
        )
        .await;
        assert_eq!(st_u, StatusCode::OK);
        let vu: serde_json::Value = serde_json::from_slice(&bu).unwrap();
        assert_eq!(vu["result"]["isError"], true);
        assert_eq!(vu["result"]["structuredContent"]["error"]["code"], "UNKNOWN_FIELD");

        let (st_v, bv) = json_req(
            addr,
            Method::POST,
            "/api/studio/mcp",
            &viewer_tok,
            Some(json!({ "jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": { "name": tool, "arguments": ok_args } })),
        )
        .await;
        assert_eq!(st_v, StatusCode::OK);
        let vv: serde_json::Value = serde_json::from_slice(&bv).unwrap();
        assert_eq!(vv["result"]["isError"], true);
        assert_eq!(vv["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
    }

    // Live editor_tok MCP tools/call round-trips for #181, #182, #183
    let (st_w1, b1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 8.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_w1, StatusCode::CREATED);
    let w1 = serde_json::from_slice::<serde_json::Value>(&b1).unwrap()["id"].as_u64().unwrap() as u32;

    // #181 Split
    let (st_181, b181) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 181, "method": "tools/call",
            "params": { "name": "revcraft_split_element", "arguments": { "element_id": w1, "split_ratio": 0.5, "gap_m": 0.1 } }
        })),
    )
    .await;
    assert_eq!(st_181, StatusCode::OK);
    let v181: serde_json::Value = serde_json::from_slice(&b181).unwrap();
    assert_ne!(v181["result"]["isError"], true, "MCP #181 failed: {v181}");
    let w2 = v181["result"]["structuredContent"]["created_element_id"].as_u64().unwrap() as u32;

    // #182 Offset copy
    let (st_182, b182) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 182, "method": "tools/call",
            "params": { "name": "revcraft_offset_elements", "arguments": { "element_ids": [w1], "distance_m": 1.5, "copy": true } }
        })),
    )
    .await;
    assert_eq!(st_182, StatusCode::OK);
    let v182: serde_json::Value = serde_json::from_slice(&b182).unwrap();
    assert_ne!(v182["result"]["isError"], true, "MCP #182 failed: {v182}");
    let w3 = v182["result"]["structuredContent"]["affected_element_ids"][0].as_u64().unwrap() as u32;

    // #183 Create Model Group
    let (st_183, b183) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 183, "method": "tools/call",
            "params": { "name": "revcraft_manage_model_group", "arguments": { "action": "create", "name": "MCP Group", "element_ids": [w1, w2, w3] } }
        })),
    )
    .await;
    assert_eq!(st_183, StatusCode::OK);
    let v183: serde_json::Value = serde_json::from_slice(&b183).unwrap();
    assert_ne!(v183["result"]["isError"], true, "MCP #183 failed: {v183}");
    let gid = v183["result"]["structuredContent"]["group_id"].as_u64().unwrap() as u32;
    assert_eq!(find_opt_element(addr, &editor_tok, w3).await.unwrap()["group_id"].as_u64(), Some(gid as u64));
}

#[tokio::test]
async fn phase60_split_hosted_opening_cut_through_reassignment_and_rotated_yaw() {
    let (_dir, addr, editor_tok, _peer_tok, _viewer_tok) = spawn_phase60_studio().await;

    // 1. Hosted opening cut-through (409) + reassignment + 1-step Undo/Redo
    let (st_w, b_w) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 10.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED);
    let wall_id = serde_json::from_slice::<serde_json::Value>(&b_w).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_op, b_op) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &editor_tok,
        Some(json!({
            "host_wall_id": wall_id,
            "category": "Door",
            "offset_along_wall_m": 7.0,
            "width_m": 1.0,
            "height_m": 2.1
        })),
    )
    .await;
    assert_eq!(st_op, StatusCode::CREATED, "opening create failed: {}", String::from_utf8_lossy(&b_op));
    let door_id = serde_json::from_slice::<serde_json::Value>(&b_op).unwrap()["element"]["id"].as_u64().unwrap() as u32;

    // Split right through the door (at x=7.0 -> ratio 0.7) -> 409 Conflict
    let (st_cut, _) =
        json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": wall_id, "split_ratio": 0.7 })))
            .await;
    assert_eq!(st_cut, StatusCode::CONFLICT);

    // Split cleanly at ratio 0.4 -> door at 7.0m reassigns to created segment; Undo restores original host; Redo reassigns again
    let (st_sp, b_sp) =
        json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": wall_id, "split_ratio": 0.4 })))
            .await;
    assert_eq!(st_sp, StatusCode::CREATED, "split with opening failed: {}", String::from_utf8_lossy(&b_sp));
    let vsp: serde_json::Value = serde_json::from_slice(&b_sp).unwrap();
    let new_wall_id = vsp["created_element_id"].as_u64().unwrap() as u32;
    assert_eq!(vsp["reassigned_opening_ids"], json!([door_id]));
    assert_eq!(find_opt_element(addr, &editor_tok, door_id).await.unwrap()["host_wall_id"].as_u64(), Some(new_wall_id as u64));

    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert_eq!(find_opt_element(addr, &editor_tok, door_id).await.unwrap()["host_wall_id"].as_u64(), Some(wall_id as u64));

    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert_eq!(find_opt_element(addr, &editor_tok, door_id).await.unwrap()["host_wall_id"].as_u64(), Some(new_wall_id as u64));

    // 2. Rotated-yaw (45 deg) wall split: both segment centers shift collinearly along (cos 45, sin 45)
    let (st_rw, b_rw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 10.0, "z_m": 0.0, "length_x_m": 8.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_rw, StatusCode::CREATED);
    let rw_id = serde_json::from_slice::<serde_json::Value>(&b_rw).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_tr, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [rw_id], "offset_m": [0.0, 0.0, 0.0], "rotate_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_tr, StatusCode::OK);
    let rw_before = find_opt_element(addr, &editor_tok, rw_id).await.unwrap();
    let cx = 0.5 * (rw_before["bbox_min_m"][0].as_f64().unwrap() + rw_before["bbox_max_m"][0].as_f64().unwrap());
    let cy = 0.5 * (rw_before["bbox_min_m"][1].as_f64().unwrap() + rw_before["bbox_max_m"][1].as_f64().unwrap());

    let (st_rsp, b_rsp) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/split",
        &editor_tok,
        Some(json!({ "element_id": rw_id, "split_ratio": 0.5, "gap_m": 0.0 })),
    )
    .await;
    assert_eq!(st_rsp, StatusCode::CREATED);
    let rw2_id = serde_json::from_slice::<serde_json::Value>(&b_rsp).unwrap()["created_element_id"].as_u64().unwrap() as u32;
    let e1 = find_opt_element(addr, &editor_tok, rw_id).await.unwrap();
    let e2 = find_opt_element(addr, &editor_tok, rw2_id).await.unwrap();
    let c1x = 0.5 * (e1["bbox_min_m"][0].as_f64().unwrap() + e1["bbox_max_m"][0].as_f64().unwrap());
    let c1y = 0.5 * (e1["bbox_min_m"][1].as_f64().unwrap() + e1["bbox_max_m"][1].as_f64().unwrap());
    let c2x = 0.5 * (e2["bbox_min_m"][0].as_f64().unwrap() + e2["bbox_max_m"][0].as_f64().unwrap());
    let c2y = 0.5 * (e2["bbox_min_m"][1].as_f64().unwrap() + e2["bbox_max_m"][1].as_f64().unwrap());
    let delta = 2.0 * std::f64::consts::FRAC_1_SQRT_2;
    assert!((c1x - (cx - delta)).abs() < 1e-3 && (c1y - (cy - delta)).abs() < 1e-3);
    assert!((c2x - (cx + delta)).abs() < 1e-3 && (c2y - (cy + delta)).abs() < 1e-3);

    // 3. Y-axis split, non-splittable category (400), gap < MIN_DIM_M (400), missing element (404)
    let (st_yw, b_yw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 20.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 6.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_yw, StatusCode::CREATED);
    let yw_id = serde_json::from_slice::<serde_json::Value>(&b_yw).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_ysp, b_ysp) =
        json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": yw_id, "split_ratio": 0.5 })))
            .await;
    assert_eq!(st_ysp, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b_ysp).unwrap()["split_axis"], "y");

    let (st_col, b_col) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Column", "x_m": 25.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.5, "width_y_m": 0.5, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_col, StatusCode::CREATED);
    let col_id = serde_json::from_slice::<serde_json::Value>(&b_col).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_ns, _) = json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": col_id }))).await;
    assert_eq!(st_ns, StatusCode::BAD_REQUEST);

    // Gap too wide leaving < MIN_DIM_M -> 400; missing element -> 404
    let (st_gap, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/split",
        &editor_tok,
        Some(json!({ "element_id": yw_id, "split_ratio": 0.5, "gap_m": 3.0 })),
    )
    .await;
    assert_eq!(st_gap, StatusCode::BAD_REQUEST);
    let (st_404, _) = json_req(addr, Method::POST, "/api/studio/elements/split", &editor_tok, Some(json!({ "element_id": 999_999 }))).await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn phase60_offset_rotated_yaw_y_major_bounds_and_copy_undo_redo() {
    let (_dir, addr, editor_tok, _peer_tok, _viewer_tok) = spawn_phase60_studio().await;

    // 1. X-major wall rotated 45 deg: normal is (-sin 45, cos 45)
    let (st_x, b_x) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_x, StatusCode::CREATED);
    let wx = serde_json::from_slice::<serde_json::Value>(&b_x).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_rx, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [wx], "offset_m": [0.0, 0.0, 0.0], "rotate_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_rx, StatusCode::OK);
    let wx_before = find_opt_element(addr, &editor_tok, wx).await.unwrap();

    let (st_ox, b_ox) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [wx], "distance_m": 2.0, "copy": true })),
    )
    .await;
    assert_eq!(st_ox, StatusCode::CREATED);
    let wx_copy = serde_json::from_slice::<serde_json::Value>(&b_ox).unwrap()["affected_element_ids"][0].as_u64().unwrap() as u32;
    let ec_x = find_opt_element(addr, &editor_tok, wx_copy).await.unwrap();
    let d = 2.0 * std::f64::consts::FRAC_1_SQRT_2;
    assert!((ec_x["bbox_min_m"][0].as_f64().unwrap() - (wx_before["bbox_min_m"][0].as_f64().unwrap() - d)).abs() < 1e-3);
    assert!((ec_x["bbox_min_m"][1].as_f64().unwrap() - (wx_before["bbox_min_m"][1].as_f64().unwrap() + d)).abs() < 1e-3);

    // copy=true Undo removes copy; Redo restores copy
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!(find_opt_element(addr, &editor_tok, wx_copy).await.is_none());
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert!(find_opt_element(addr, &editor_tok, wx_copy).await.is_some());

    // 2. Y-major wall rotated 45 deg: theta = yaw - pi/2 -> normal (cos 45, sin 45)
    let (st_y, b_y) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 10.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 4.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_y, StatusCode::CREATED);
    let wy = serde_json::from_slice::<serde_json::Value>(&b_y).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_ry, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [wy], "offset_m": [0.0, 0.0, 0.0], "rotate_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_ry, StatusCode::OK);
    let wy_before = find_opt_element(addr, &editor_tok, wy).await.unwrap();
    let (st_oy, b_oy) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [wy], "distance_m": 2.0, "copy": true })),
    )
    .await;
    assert_eq!(st_oy, StatusCode::CREATED);
    let wy_copy = serde_json::from_slice::<serde_json::Value>(&b_oy).unwrap()["affected_element_ids"][0].as_u64().unwrap() as u32;
    let ec_y = find_opt_element(addr, &editor_tok, wy_copy).await.unwrap();
    assert!((ec_y["bbox_min_m"][0].as_f64().unwrap() - (wy_before["bbox_min_m"][0].as_f64().unwrap() + d)).abs() < 1e-3);
    assert!((ec_y["bbox_min_m"][1].as_f64().unwrap() - (wy_before["bbox_min_m"][1].as_f64().unwrap() + d)).abs() < 1e-3);

    // 3. Validation errors: distance 501.0 (400), duplicate element_ids (400), missing element (400), MAX_COORD_M overflow (400)
    let (st_big, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [wx], "distance_m": 501.0, "copy": true })),
    )
    .await;
    assert_eq!(st_big, StatusCode::BAD_REQUEST);
    let (st_dup, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [wx, wx], "distance_m": 1.0, "copy": true })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);
    let (st_miss, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [999_999], "distance_m": 1.0, "copy": true })),
    )
    .await;
    assert_eq!(st_miss, StatusCode::BAD_REQUEST);

    let (st_edge, b_edge) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 9990.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_edge, StatusCode::CREATED);
    let w_edge = serde_json::from_slice::<serde_json::Value>(&b_edge).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_oob, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/offset",
        &editor_tok,
        Some(json!({ "element_ids": [w_edge], "distance_m": 50.0, "copy": true })),
    )
    .await;
    assert_eq!(st_oob, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase60_model_group_delete_guard_create_undo_redo_and_edge_cases() {
    let (_dir, addr, editor_tok, _peer_tok, _viewer_tok) = spawn_phase60_studio().await;

    let mut ids = Vec::new();
    for x in [0.0, 5.0] {
        let (st, b) = json_req(
            addr,
            Method::POST,
            "/api/studio/elements",
            &editor_tok,
            Some(json!({ "category": "Wall", "x_m": x, "y_m": 0.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        ids.push(serde_json::from_slice::<serde_json::Value>(&b).unwrap()["id"].as_u64().unwrap() as u32);
    }
    let (w1, w2) = (ids[0], ids[1]);

    // 65-char name -> 400; duplicate element_ids -> 400; missing group on ungroup -> 404
    let long_name = "G".repeat(65);
    let (st_long, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": long_name, "element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_long, StatusCode::BAD_REQUEST);
    let (st_dup, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Dup", "element_ids": [w1, w1] })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);
    let (st_miss_g, _) =
        json_req(addr, Method::POST, "/api/studio/elements/group", &editor_tok, Some(json!({ "action": "ungroup", "group_id": 999_999 })))
            .await;
    assert_eq!(st_miss_g, StatusCode::NOT_FOUND);

    // Create Model Group -> Undo clears group_id -> Redo restores group_id
    let (st_g, b_g) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Protected Group", "element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_g, StatusCode::CREATED);
    let gid = serde_json::from_slice::<serde_json::Value>(&b_g).unwrap()["group_id"].as_u64().unwrap() as u32;

    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!(find_opt_element(addr, &editor_tok, w1).await.unwrap()["group_id"].is_null());
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert_eq!(find_opt_element(addr, &editor_tok, w1).await.unwrap()["group_id"].as_u64(), Some(gid as u64));

    // Grouped-element single delete (409) and batch delete (409)
    let (st_del1, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{w1}"), &editor_tok, None).await;
    assert_eq!(st_del1, StatusCode::CONFLICT);
    let (st_delb, _) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &editor_tok, Some(json!({ "element_ids": [w1, w2] }))).await;
    assert_eq!(st_delb, StatusCode::CONFLICT);

    // Ungroup -> single delete now succeeds (200 OK)
    let (st_ug, _) =
        json_req(addr, Method::POST, "/api/studio/elements/group", &editor_tok, Some(json!({ "action": "ungroup", "group_id": gid })))
            .await;
    assert_eq!(st_ug, StatusCode::OK);
    let (st_del_ok, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{w1}"), &editor_tok, None).await;
    assert_eq!(st_del_ok, StatusCode::OK);
}
