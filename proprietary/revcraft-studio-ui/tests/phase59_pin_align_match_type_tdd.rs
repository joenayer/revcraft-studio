//! Phase 59 TDD: Revit Modify Ribbon Part 2 — Pin/Unpin (PN/UP), Align & Distribute (AL/EQ),
//! and Match Type Properties (MA), plus MCP tools #178-#180 (180 total).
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

async fn spawn_phase59_studio() -> (TempDir, SocketAddr, String, String, String) {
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

async fn find_element(addr: SocketAddr, token: &str, id: u32) -> serde_json::Value {
    let (st, raw) = json_req(addr, Method::GET, "/api/studio/scene", token, None).await;
    assert_eq!(st, StatusCode::OK);
    let sc: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    sc["elements"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap().clone()
}

#[tokio::test]
async fn phase59_pin_unpin_guards_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase59_studio().await;

    // Create two fresh Walls
    let (st_c1, b_c1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_c1, StatusCode::CREATED);
    let w1 = serde_json::from_slice::<serde_json::Value>(&b_c1).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_c2, b_c2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 6.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_c2, StatusCode::CREATED);
    let w2 = serde_json::from_slice::<serde_json::Value>(&b_c2).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer cannot pin (403)
    let (st_v, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &viewer_tok, Some(json!({ "element_ids": [w1], "pinned": true }))).await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Validation errors: empty, duplicate, and >64 element_ids (400)
    let (st_empty, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [], "pinned": true }))).await;
    assert_eq!(st_empty, StatusCode::BAD_REQUEST);
    let (st_dup_id, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1, w1], "pinned": true })))
            .await;
    assert_eq!(st_dup_id, StatusCode::BAD_REQUEST);
    let over_64: Vec<u32> = (1..=65).collect();
    let (st_over, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": over_64, "pinned": true })))
            .await;
    assert_eq!(st_over, StatusCode::BAD_REQUEST);

    // Editor pins w1
    let (st_p, b_p) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1], "pinned": true }))).await;
    assert_eq!(st_p, StatusCode::OK, "pin failed: {}", String::from_utf8_lossy(&b_p));
    let vp: serde_json::Value = serde_json::from_slice(&b_p).unwrap();
    assert_eq!(vp["pinned"], true);
    assert_eq!(vp["affected_count"], 1);
    let undo_after_pin = vp["undo_depth"].as_u64().unwrap();

    // No-op re-pin does NOT pollute undo stack
    let (st_noop, b_noop) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1], "pinned": true }))).await;
    assert_eq!(st_noop, StatusCode::OK);
    let v_noop: serde_json::Value = serde_json::from_slice(&b_noop).unwrap();
    assert_eq!(v_noop["undo_depth"].as_u64().unwrap(), undo_after_pin, "no-op pin must not push undo entry");

    // Scene DTO exposes pinned=true for w1 and pinned=false for w2
    assert_eq!(find_element(addr, &editor_tok, w1).await["pinned"], true);
    assert_eq!(find_element(addr, &editor_tok, w2).await["pinned"], false);

    // Pinned w1 blocks PATCH, DELETE, batch-delete, transform, and in-place mirror (409 Conflict)
    let (st_upd, _) = json_req(addr, Method::PATCH, &format!("/api/studio/elements/{w1}"), &editor_tok, Some(json!({ "x_m": 1.0 }))).await;
    assert_eq!(st_upd, StatusCode::CONFLICT);
    let (st_del, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{w1}"), &editor_tok, None).await;
    assert_eq!(st_del, StatusCode::CONFLICT);
    let (st_bdel, _) =
        json_req(addr, Method::POST, "/api/studio/elements/batch-delete", &editor_tok, Some(json!({ "element_ids": [w2, w1] }))).await;
    assert_eq!(st_bdel, StatusCode::CONFLICT);
    let (st_tf, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [w1], "offset_m": [1.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st_tf, StatusCode::CONFLICT);
    let (st_mir_in, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({ "element_ids": [w1], "axis": "x", "axis_offset_m": 5.0, "copy": false })),
    )
    .await;
    assert_eq!(st_mir_in, StatusCode::CONFLICT);

    // Pinned w1 ALLOWS duplicate & mirror copy=true, and copies are NOT pinned
    let (st_dup, b_dup) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/duplicate",
        &editor_tok,
        Some(json!({ "element_ids": [w1], "offset_m": [0.0, 2.0, 0.0], "count": 1 })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::CREATED);
    let dup_id = serde_json::from_slice::<serde_json::Value>(&b_dup).unwrap()["created_element_ids"][0].as_u64().unwrap() as u32;
    assert_eq!(find_element(addr, &editor_tok, dup_id).await["pinned"], false, "duplicate copy of pinned element must not be pinned");

    let (st_mir_copy, b_mir_copy) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/mirror",
        &editor_tok,
        Some(json!({ "element_ids": [w1], "axis": "x", "axis_offset_m": 5.0, "copy": true })),
    )
    .await;
    assert_eq!(st_mir_copy, StatusCode::CREATED, "mirror copy=true failed: {}", String::from_utf8_lossy(&b_mir_copy));
    let mir_copy_id = serde_json::from_slice::<serde_json::Value>(&b_mir_copy).unwrap()["affected_element_ids"][0].as_u64().unwrap() as u32;
    assert_eq!(find_element(addr, &editor_tok, mir_copy_id).await["pinned"], false, "mirror copy of pinned element must not be pinned");

    // Undo mirror-copy, undo duplicate, then undo pin -> w1 is unpinned; Redo -> w1 is pinned again
    for _ in 0..3 {
        let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
        assert_eq!(st_u, StatusCode::OK);
    }
    assert_eq!(find_element(addr, &editor_tok, w1).await["pinned"], false);
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert_eq!(find_element(addr, &editor_tok, w1).await["pinned"], true);

    // Explicit unpin allows delete on w1
    let (st_up, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w1], "pinned": false }))).await;
    assert_eq!(st_up, StatusCode::OK);
    let (st_del_ok, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{w1}"), &editor_tok, None).await;
    assert_eq!(st_del_ok, StatusCode::OK);

    // Peer workset lease blocks pin/unpin (409 Conflict)
    let (st_borrow, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_borrow, StatusCode::OK);
    let (st_lease_c, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [w2], "pinned": true }))).await;
    assert_eq!(st_lease_c, StatusCode::CONFLICT, "peer-leased workset must block pin/unpin");
}

#[tokio::test]
async fn phase59_align_and_distribute_elements_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, _viewer_tok) = spawn_phase59_studio().await;

    let mut ids = Vec::new();
    for (x, y, z) in [(0.0, 0.0, 0.0), (4.0, 3.0, 2.0), (10.0, 1.0, 8.0)] {
        let (st, b) = json_req(
            addr,
            Method::POST,
            "/api/studio/elements",
            &editor_tok,
            Some(json!({ "category": "Wall", "x_m": x, "y_m": y, "z_m": z, "length_x_m": 2.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        ids.push(serde_json::from_slice::<serde_json::Value>(&b).unwrap()["id"].as_u64().unwrap() as u32);
    }
    let (a, b, c) = (ids[0], ids[1], ids[2]);

    // Pin reference element `a` — using a pinned reference is allowed!
    let (st_pin, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [a], "pinned": true }))).await;
    assert_eq!(st_pin, StatusCode::OK);

    // Trying to align (move) pinned element `a` to reference `c` -> 409 Conflict!
    let (st_pin_al, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b], "mode": "min_y", "reference_element_id": c })),
    )
    .await;
    assert_eq!(st_pin_al, StatusCode::CONFLICT, "align moving pinned element must return 409 Conflict");

    // Align min_y of [b, c] to pinned reference `a` (y=0.0)
    let (st_al, b_al) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [b, c], "mode": "min_y", "reference_element_id": a })),
    )
    .await;
    assert_eq!(st_al, StatusCode::OK, "align failed: {}", String::from_utf8_lossy(&b_al));
    for id in [b, c] {
        let min_y = find_element(addr, &editor_tok, id).await["bbox_min_m"][1].as_f64().unwrap();
        assert!(min_y.abs() < 1e-3, "expected min_y=0.0 for {id}, got {min_y}");
    }

    // Undo restores b to y=3.0; Redo re-aligns b to y=0.0; Undo again restores b to y=3.0
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!((find_element(addr, &editor_tok, b).await["bbox_min_m"][1].as_f64().unwrap() - 3.0).abs() < 1e-3);

    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert!(find_element(addr, &editor_tok, b).await["bbox_min_m"][1].as_f64().unwrap().abs() < 1e-3);

    let (st_u2, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u2, StatusCode::OK);

    // Align WITHOUT reference_element_id: min_y of [b (y=3.0), c (y=1.0)] aligns both to 1.0
    let (st_noref, _) =
        json_req(addr, Method::POST, "/api/studio/elements/align", &editor_tok, Some(json!({ "element_ids": [b, c], "mode": "min_y" })))
            .await;
    assert_eq!(st_noref, StatusCode::OK);
    assert!((find_element(addr, &editor_tok, b).await["bbox_min_m"][1].as_f64().unwrap() - 1.0).abs() < 1e-3);
    assert!((find_element(addr, &editor_tok, c).await["bbox_min_m"][1].as_f64().unwrap() - 1.0).abs() < 1e-3);
    // Undo back to b(y=3.0), c(y=1.0)
    let (st_u3, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u3, StatusCode::OK);

    // Distribute X across [a, b, c]: centers 1.0, 5.0, 11.0 -> b moves to center 6.0 (a is fixed pinned endpoint)
    let (st_dist, b_dist) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b, c], "mode": "distribute_x" })),
    )
    .await;
    assert_eq!(st_dist, StatusCode::OK, "distribute_x failed: {}", String::from_utf8_lossy(&b_dist));
    let eb_d = find_element(addr, &editor_tok, b).await;
    let cx_b = 0.5 * (eb_d["bbox_min_m"][0].as_f64().unwrap() + eb_d["bbox_max_m"][0].as_f64().unwrap());
    assert!((cx_b - 6.0).abs() < 1e-3, "expected evenly distributed center_x=6.0, got {cx_b}");

    // Undo & Redo on distribute_x
    let (st_du, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_du, StatusCode::OK);
    let eb_du = find_element(addr, &editor_tok, b).await;
    let cx_b_u = 0.5 * (eb_du["bbox_min_m"][0].as_f64().unwrap() + eb_du["bbox_max_m"][0].as_f64().unwrap());
    assert!((cx_b_u - 5.0).abs() < 1e-3, "expected restored center_x=5.0, got {cx_b_u}");
    let (st_dr, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_dr, StatusCode::OK);
    let eb_dr = find_element(addr, &editor_tok, b).await;
    let cx_b_r = 0.5 * (eb_dr["bbox_min_m"][0].as_f64().unwrap() + eb_dr["bbox_max_m"][0].as_f64().unwrap());
    assert!((cx_b_r - 6.0).abs() < 1e-3, "expected redone center_x=6.0, got {cx_b_r}");

    // Distribute Y (y mins 0.0, 1.0, 3.0 -> centers 0.1, 1.1, 3.1 -> middle c moves to center 1.6, min_y=1.5)
    let (st_dy, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b, c], "mode": "distribute_y" })),
    )
    .await;
    assert_eq!(st_dy, StatusCode::OK);
    let ec_y = find_element(addr, &editor_tok, c).await;
    assert!((ec_y["bbox_min_m"][1].as_f64().unwrap() - 1.5).abs() < 1e-3);

    // Distribute Z (z mins 0.0, 2.0, 8.0 -> centers 1.5, 3.5, 9.5 -> middle b moves to center 5.5, min_z=4.0)
    let (st_dz, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b, c], "mode": "distribute_z" })),
    )
    .await;
    assert_eq!(st_dz, StatusCode::OK);
    let eb_z = find_element(addr, &editor_tok, b).await;
    assert!((eb_z["bbox_min_m"][2].as_f64().unwrap() - 4.0).abs() < 1e-3);

    // Validation errors: distribute_x with <3 elements -> 400; reference_element_id on distribute -> 400; invalid mode -> 400
    let (st_bad1, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b], "mode": "distribute_x" })),
    )
    .await;
    assert_eq!(st_bad1, StatusCode::BAD_REQUEST);
    let (st_bad_ref, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b, c], "mode": "distribute_x", "reference_element_id": a })),
    )
    .await;
    assert_eq!(st_bad_ref, StatusCode::BAD_REQUEST);
    let (st_bad2, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/align",
        &editor_tok,
        Some(json!({ "element_ids": [a, b], "mode": "bogus_mode" })),
    )
    .await;
    assert_eq!(st_bad2, StatusCode::BAD_REQUEST);

    // Peer workset lease blocks align (409 Conflict)
    let (st_borrow, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_borrow, StatusCode::OK);
    let (st_lease_al, _) =
        json_req(addr, Method::POST, "/api/studio/elements/align", &editor_tok, Some(json!({ "element_ids": [b, c], "mode": "min_x" })))
            .await;
    assert_eq!(st_lease_al, StatusCode::CONFLICT, "peer-leased workset must block align");
}

#[tokio::test]
async fn phase59_match_type_properties_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, _viewer_tok) = spawn_phase59_studio().await;

    // Create source wall, target wall, and a Floor (for cross-category rejection test)
    let (_, b_src) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.35, "height_z_m": 4.0 })),
    )
    .await;
    let src_id = serde_json::from_slice::<serde_json::Value>(&b_src).unwrap()["id"].as_u64().unwrap() as u32;

    let (_, b_tgt) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 8.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 3.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    let tgt_id = serde_json::from_slice::<serde_json::Value>(&b_tgt).unwrap()["id"].as_u64().unwrap() as u32;

    let (_, b_flr) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 4.0, "height_z_m": 0.2 })),
    )
    .await;
    let flr_id = serde_json::from_slice::<serde_json::Value>(&b_flr).unwrap()["id"].as_u64().unwrap() as u32;

    // Capture pre-match target metadata
    let orig_tgt = find_element(addr, &editor_tok, tgt_id).await;
    let orig_mark = orig_tgt["mark"].as_str().unwrap().to_string();
    let orig_level = orig_tgt["level_name"].as_str().unwrap().to_string();
    let orig_mat = orig_tgt["material_name"].as_str().unwrap().to_string();
    let orig_type_id = orig_tgt["type_id"].as_u64();

    // Set source type_id=102, level_name, mark, and material_name
    let (st_m, _) = json_req(
        addr,
        Method::PATCH,
        &format!("/api/studio/elements/{src_id}/meta"),
        &editor_tok,
        Some(json!({ "type_id": 102, "level_name": "Level 2", "mark": "W-SRC" })),
    )
    .await;
    assert_eq!(st_m, StatusCode::OK);
    let (st_mat, _) = json_req(
        addr,
        Method::PATCH,
        &format!("/api/studio/elements/{src_id}"),
        &editor_tok,
        Some(json!({ "material_name": "Cast-in-Place Concrete" })),
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK);

    // Validation errors: source in targets -> 400; cross-category target -> 400
    let (st_self, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/match-type",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "target_element_ids": [src_id] })),
    )
    .await;
    assert_eq!(st_self, StatusCode::BAD_REQUEST, "source_element_id in target_element_ids must fail with 400");
    let (st_xcat, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/match-type",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "target_element_ids": [flr_id] })),
    )
    .await;
    assert_eq!(st_xcat, StatusCode::BAD_REQUEST, "cross-category match-type must fail with 400");

    // Pin target: match-type with include_dimensions=true -> 409 Conflict; include_dimensions=false -> 200 OK
    let (st_p, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [tgt_id], "pinned": true })))
            .await;
    assert_eq!(st_p, StatusCode::OK);
    let (st_pin_dim, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/match-type",
        &editor_tok,
        Some(json!({
            "source_element_id": src_id,
            "target_element_ids": [tgt_id],
            "include_dimensions": true
        })),
    )
    .await;
    assert_eq!(st_pin_dim, StatusCode::CONFLICT, "match-type include_dimensions=true on pinned target must return 409");
    let (st_pin_nodim, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/match-type",
        &editor_tok,
        Some(json!({
            "source_element_id": src_id,
            "target_element_ids": [tgt_id],
            "include_dimensions": false
        })),
    )
    .await;
    assert_eq!(st_pin_nodim, StatusCode::OK);

    // Undo non-dim match-type and unpin tgt_id
    let (st_u0, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u0, StatusCode::OK);
    let (st_up, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [tgt_id], "pinned": false })))
            .await;
    assert_eq!(st_up, StatusCode::OK);

    // Match type + material + level + cross-section dimensions onto tgt_id
    let (st_mt, b_mt) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/match-type",
        &editor_tok,
        Some(json!({
            "source_element_id": src_id,
            "target_element_ids": [tgt_id],
            "include_material": true,
            "include_level": true,
            "include_dimensions": true
        })),
    )
    .await;
    assert_eq!(st_mt, StatusCode::OK, "match-type failed: {}", String::from_utf8_lossy(&b_mt));

    let tgt = find_element(addr, &editor_tok, tgt_id).await;
    assert_eq!(tgt["type_id"].as_u64(), Some(102));
    assert_eq!(tgt["level_name"], "Level 2");
    assert_eq!(tgt["material_name"], "Cast-in-Place Concrete");
    assert_eq!(tgt["mark"].as_str().unwrap(), orig_mark, "target Mark must remain unchanged");
    let dy = tgt["bbox_max_m"][1].as_f64().unwrap() - tgt["bbox_min_m"][1].as_f64().unwrap();
    let dz = tgt["bbox_max_m"][2].as_f64().unwrap() - tgt["bbox_min_m"][2].as_f64().unwrap();
    assert!((dy - 0.35).abs() < 1e-3, "expected matched width_y=0.35, got {dy}");
    assert!((dz - 4.0).abs() < 1e-3, "expected matched height_z=4.0, got {dz}");

    // Undo restores original dimensions (0.2, 3.0), level, material, and type_id
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let tgt_u = find_element(addr, &editor_tok, tgt_id).await;
    let dy_u = tgt_u["bbox_max_m"][1].as_f64().unwrap() - tgt_u["bbox_min_m"][1].as_f64().unwrap();
    let dz_u = tgt_u["bbox_max_m"][2].as_f64().unwrap() - tgt_u["bbox_min_m"][2].as_f64().unwrap();
    assert!((dy_u - 0.2).abs() < 1e-3, "expected restored width_y=0.2, got {dy_u}");
    assert!((dz_u - 3.0).abs() < 1e-3, "expected restored height_z=3.0, got {dz_u}");
    assert_eq!(tgt_u["level_name"].as_str().unwrap(), orig_level);
    assert_eq!(tgt_u["material_name"].as_str().unwrap(), orig_mat);
    assert_eq!(tgt_u["type_id"].as_u64(), orig_type_id);

    // Redo re-applies type_id, level, material, and dimensions
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let tgt_r = find_element(addr, &editor_tok, tgt_id).await;
    assert_eq!(tgt_r["type_id"].as_u64(), Some(102));
    assert_eq!(tgt_r["level_name"], "Level 2");
    assert_eq!(tgt_r["material_name"], "Cast-in-Place Concrete");
    let dz_r = tgt_r["bbox_max_m"][2].as_f64().unwrap() - tgt_r["bbox_min_m"][2].as_f64().unwrap();
    assert!((dz_r - 4.0).abs() < 1e-3);

    // Peer workset lease blocks match-type (409 Conflict)
    let (st_borrow, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "lease_ttl_s": 300 })),
    )
    .await;
    assert_eq!(st_borrow, StatusCode::OK);
    let (st_lease_mt, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/match-type",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "target_element_ids": [tgt_id] })),
    )
    .await;
    assert_eq!(st_lease_mt, StatusCode::CONFLICT, "peer-leased workset must block match-type");
}

#[tokio::test]
async fn phase59_mcp_180_tools_call_and_error_contracts() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase59_studio().await;

    // Verify 189 MCP tools listed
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
    assert_eq!(tools.len(), 300, "expected 300 MCP tools, got {}", tools.len());
    for name in ["revcraft_set_elements_pinned", "revcraft_align_distribute_elements", "revcraft_match_type_properties"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // UNKNOWN_FIELD + FORBIDDEN_ROLE across all 3 new tools
    for (tool, bad_args, ok_args) in [
        (
            "revcraft_set_elements_pinned",
            json!({ "element_ids": [1], "pinned": true, "bogus": 1 }),
            json!({ "element_ids": [1], "pinned": true }),
        ),
        (
            "revcraft_align_distribute_elements",
            json!({ "element_ids": [1, 2], "mode": "min_x", "bogus": 1 }),
            json!({ "element_ids": [1, 2], "mode": "min_x" }),
        ),
        (
            "revcraft_match_type_properties",
            json!({ "source_element_id": 1, "target_element_ids": [2], "bogus": 1 }),
            json!({ "source_element_id": 1, "target_element_ids": [2] }),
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

    // Create 2 fresh Walls for live editor_tok MCP tools/call round-trips on #178, #179, #180
    let (_, b1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    let id1 = serde_json::from_slice::<serde_json::Value>(&b1).unwrap()["id"].as_u64().unwrap() as u32;
    let (_, b2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 5.0, "y_m": 4.0, "z_m": 0.0, "length_x_m": 3.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    let id2 = serde_json::from_slice::<serde_json::Value>(&b2).unwrap()["id"].as_u64().unwrap() as u32;
    let _ =
        json_req(addr, Method::PATCH, &format!("/api/studio/elements/{id1}/meta"), &editor_tok, Some(json!({ "level_name": "Level 2" })))
            .await;

    // #178 revcraft_set_elements_pinned
    let (st_178, b_178) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 178,
            "method": "tools/call",
            "params": { "name": "revcraft_set_elements_pinned", "arguments": { "element_ids": [id1], "pinned": true } }
        })),
    )
    .await;
    assert_eq!(st_178, StatusCode::OK);
    let v178: serde_json::Value = serde_json::from_slice(&b_178).unwrap();
    assert_ne!(v178["result"]["isError"], true, "MCP #178 failed: {v178}");
    assert_eq!(v178["result"]["structuredContent"]["pinned"], true);
    assert_eq!(find_element(addr, &editor_tok, id1).await["pinned"], true);

    // #179 revcraft_align_distribute_elements (align id2 to pinned reference id1 on min_y)
    let (st_179, b_179) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 179,
            "method": "tools/call",
            "params": {
                "name": "revcraft_align_distribute_elements",
                "arguments": { "element_ids": [id2], "mode": "min_y", "reference_element_id": id1 }
            }
        })),
    )
    .await;
    assert_eq!(st_179, StatusCode::OK);
    let v179: serde_json::Value = serde_json::from_slice(&b_179).unwrap();
    assert_ne!(v179["result"]["isError"], true, "MCP #179 failed: {v179}");
    assert_eq!(v179["result"]["structuredContent"]["affected_count"], 1);
    assert!(find_element(addr, &editor_tok, id2).await["bbox_min_m"][1].as_f64().unwrap().abs() < 1e-3);

    // #180 revcraft_match_type_properties (copy level from id1 to id2)
    let (st_180, b_180) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 180,
            "method": "tools/call",
            "params": {
                "name": "revcraft_match_type_properties",
                "arguments": {
                    "source_element_id": id1,
                    "target_element_ids": [id2],
                    "include_level": true
                }
            }
        })),
    )
    .await;
    assert_eq!(st_180, StatusCode::OK);
    let v180: serde_json::Value = serde_json::from_slice(&b_180).unwrap();
    assert_ne!(v180["result"]["isError"], true, "MCP #180 failed: {v180}");
    assert_eq!(v180["result"]["structuredContent"]["affected_count"], 1);
    assert_eq!(find_element(addr, &editor_tok, id2).await["level_name"], "Level 2");
}
