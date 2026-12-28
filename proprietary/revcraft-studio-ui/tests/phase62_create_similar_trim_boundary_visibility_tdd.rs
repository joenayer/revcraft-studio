//! Phase 62 TDD Suite: Revit Modify Ribbon Part 5 + View Visibility —
//! Create Similar (CS), Trim/Extend Single/Multiple to Boundary (TR-E),
//! and Hide/Unhide/Isolate/Reset Elements in View (EH/EU/HI/HR),
//! plus MCP tools #187-#189 (189 total).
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

async fn spawn_phase62_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase62.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase62-cs-trim-boundary-vis-secret-key-32b!".to_vec()).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let editor_tok = auth.issue_jwt("studio-editor", 3600, now, None).unwrap();
    let peer_tok = auth.issue_jwt("studio-peer", 3600, now, None).unwrap();
    let viewer_tok = auth.issue_jwt("studio-viewer", 3600, now, None).unwrap();
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-editor", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-peer", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-viewer", Role::Viewer, now).unwrap();
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (dir, addr, editor_tok, peer_tok, viewer_tok)
}

async fn get_scene(addr: SocketAddr, token: &str) -> serde_json::Value {
    let (st, body) = json_req(addr, Method::GET, "/api/studio/scene", token, None).await;
    assert_eq!(st, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

async fn find_opt_element(addr: SocketAddr, token: &str, id: u32) -> Option<serde_json::Value> {
    let scene = get_scene(addr, token).await;
    scene["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(id as u64)).cloned()
}

#[tokio::test]
async fn phase62_create_similar_clones_type_dims_yaw_guards_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase62_studio().await;

    // Create a custom Wall family type and place a rotated wall using it
    let (st_ft, b_ft) = json_req(
        addr,
        Method::POST,
        "/api/studio/families",
        &editor_tok,
        Some(json!({
            "name": "P62 Acoustic Wall 250",
            "category": "Wall",
            "default_dims_m": [5.0, 0.25, 3.2],
            "unit_cost_usd": 180.0,
            "cost_unit": "m2",
            "fire_rating": "2-Hour",
            "parameters": { "STC": "58" }
        })),
    )
    .await;
    assert_eq!(st_ft, StatusCode::CREATED);
    let ft_val: serde_json::Value = serde_json::from_slice(&b_ft).unwrap();
    let type_id = ft_val["id"].as_u64().or_else(|| ft_val["family"]["id"].as_u64()).unwrap() as u32;

    let (st_w, bw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({
            "category": "Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.5,
            "length_x_m": 5.0, "width_y_m": 0.25, "height_z_m": 3.2,
            "type_id": type_id,
            "level_name": "Level 1",
            "comments": "Acoustic partition"
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED);
    let src_id = serde_json::from_slice::<serde_json::Value>(&bw).unwrap()["id"].as_u64().unwrap() as u32;

    // Set instance comments on source wall via PATCH /meta so Create Similar clones it
    let (st_meta, _) = json_req(
        addr,
        Method::PATCH,
        &format!("/api/studio/elements/{src_id}/meta"),
        &editor_tok,
        Some(json!({ "comments": "Acoustic partition" })),
    )
    .await;
    assert_eq!(st_meta, StatusCode::OK);

    // Rotate source wall by +30 deg
    let (st_rot, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [src_id], "rotate_deg": 30.0 })),
    )
    .await;
    assert_eq!(st_rot, StatusCode::OK);

    // Guards: Viewer -> 403, missing source -> 404, out-of-bounds coord -> 400, MIN/MAX_DIM_M -> 400, invalid yaw -> 400
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &viewer_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 10.0, "y_m": 5.0 })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_404, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": 999_999, "x_m": 10.0, "y_m": 5.0 })),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);
    let (st_oob, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 20_000.0, "y_m": 5.0 })),
    )
    .await;
    assert_eq!(st_oob, StatusCode::BAD_REQUEST);
    let (st_min_d, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 10.0, "y_m": 5.0, "length_x_m": 0.005 })),
    )
    .await;
    assert_eq!(st_min_d, StatusCode::BAD_REQUEST);
    let (st_max_d, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 10.0, "y_m": 5.0, "length_x_m": 600.0 })),
    )
    .await;
    assert_eq!(st_max_d, StatusCode::BAD_REQUEST);
    let (st_yaw, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 10.0, "y_m": 5.0, "yaw_deg": 400.0 })),
    )
    .await;
    assert_eq!(st_yaw, StatusCode::BAD_REQUEST);

    // Peer workset lock -> 409
    let (st_brw, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_brw, StatusCode::OK);
    let (st_ws, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 10.0, "y_m": 5.0 })),
    )
    .await;
    assert_eq!(st_ws, StatusCode::CONFLICT);
    let (st_rel, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/release"),
        &peer_tok,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_rel, StatusCode::NO_CONTENT);

    // Create Similar inheriting dims, z_m=0.5, type_id, and yaw=+30 deg at center (10.0, 5.0)
    let (st_cs, b_cs) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": src_id, "x_m": 10.0, "y_m": 5.0 })),
    )
    .await;
    assert_eq!(st_cs, StatusCode::CREATED, "create-similar failed: {}", String::from_utf8_lossy(&b_cs));
    let vcs: serde_json::Value = serde_json::from_slice(&b_cs).unwrap();
    let new_id = vcs["created_element_id"].as_u64().unwrap() as u32;
    assert_ne!(new_id, src_id);
    assert_eq!(vcs["source_element_id"].as_u64().unwrap() as u32, src_id);
    assert_eq!(vcs["category"], "Wall");
    assert_eq!(vcs["type_id"].as_u64().unwrap() as u32, type_id);
    assert!((vcs["yaw_rad"].as_f64().unwrap() - 30.0_f64.to_radians()).abs() < 1e-3);
    assert!((vcs["bbox_min_m"][0].as_f64().unwrap() - 7.5).abs() < 1e-4);
    assert!((vcs["bbox_max_m"][0].as_f64().unwrap() - 12.5).abs() < 1e-4);
    assert!((vcs["bbox_min_m"][1].as_f64().unwrap() - 4.875).abs() < 1e-4);
    assert!((vcs["bbox_max_m"][1].as_f64().unwrap() - 5.125).abs() < 1e-4);
    assert!((vcs["bbox_min_m"][2].as_f64().unwrap() - 0.5).abs() < 1e-4);
    assert!((vcs["bbox_max_m"][2].as_f64().unwrap() - 3.7).abs() < 1e-4);

    let src_el = find_opt_element(addr, &editor_tok, src_id).await.unwrap();
    let new_el = find_opt_element(addr, &editor_tok, new_id).await.unwrap();
    assert_ne!(src_el["mark"], new_el["mark"]);
    assert_eq!(new_el["type_id"].as_u64().unwrap() as u32, type_id);
    assert_eq!(new_el["comments"], "Acoustic partition");
    assert!((new_el["yaw_rad"].as_f64().unwrap() - 30.0_f64.to_radians()).abs() < 1e-3);

    // Create Similar with explicit overrides (z_m, yaw_deg, dims, level_name)
    let (st_cs2, b_cs2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({
            "source_element_id": src_id,
            "x_m": -4.0, "y_m": 8.0, "z_m": 3.5,
            "yaw_deg": -45.0,
            "length_x_m": 6.0, "width_y_m": 0.3, "height_z_m": 2.8,
            "level_name": "Level 2"
        })),
    )
    .await;
    assert_eq!(st_cs2, StatusCode::CREATED);
    let vcs2: serde_json::Value = serde_json::from_slice(&b_cs2).unwrap();
    let new_id2 = vcs2["created_element_id"].as_u64().unwrap() as u32;
    let new_el2 = find_opt_element(addr, &editor_tok, new_id2).await.unwrap();
    assert_eq!(new_el2["level_name"], "Level 2");
    assert!((new_el2["yaw_rad"].as_f64().unwrap() + std::f64::consts::FRAC_PI_4).abs() < 1e-3);
    assert!((new_el2["bbox_max_m"][0].as_f64().unwrap() - new_el2["bbox_min_m"][0].as_f64().unwrap() - 6.0).abs() < 1e-4);
    assert!((new_el2["bbox_min_m"][2].as_f64().unwrap() - 3.5).abs() < 1e-4);
    assert!((new_el2["bbox_max_m"][2].as_f64().unwrap() - 6.3).abs() < 1e-4);

    // 1-step Undo removes new_id2; Redo restores new_id2 with exact yaw & level
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!(find_opt_element(addr, &editor_tok, new_id2).await.is_none());
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let restored = find_opt_element(addr, &editor_tok, new_id2).await.unwrap();
    assert!((restored["yaw_rad"].as_f64().unwrap() + std::f64::consts::FRAC_PI_4).abs() < 1e-3);
    assert_eq!(restored["level_name"], "Level 2");
}

#[tokio::test]
async fn phase62_trim_extend_boundary_multi_far_near_yaw_guards_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase62_studio().await;

    // Boundary Wall at X=10.0, Y in [0..20] — pin it to prove read-only boundary stays allowed!
    let (st_b, bb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 9.9, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 20.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::CREATED);
    let bnd = serde_json::from_slice::<serde_json::Value>(&bb).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_pin_b, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [bnd], "pinned": true }))).await;
    assert_eq!(st_pin_b, StatusCode::OK);

    // Target 1: X in [0..6], Y=4 -> extends +X to 10.0
    let (st_1, b1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 3.9, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_1, StatusCode::CREATED);
    let w1 = serde_json::from_slice::<serde_json::Value>(&b1).unwrap()["id"].as_u64().unwrap() as u32;

    // Target 2: X in [0..14], Y=12 -> trims +X from 14.0 to 10.0 (keep_side=far -> [0..10])
    let (st_2, b2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 11.9, "z_m": 0.0, "length_x_m": 14.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_2, StatusCode::CREATED);
    let w2 = serde_json::from_slice::<serde_json::Value>(&b2).unwrap()["id"].as_u64().unwrap() as u32;

    // Target 3: X in [4..14], Y=16 -> center 9.0, crosses X=10.0 (t=+1.0); keep_side=near keeps [10..14] (len 4.0)
    let (st_3, b3) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 4.0, "y_m": 15.9, "z_m": 0.0, "length_x_m": 10.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_3, StatusCode::CREATED);
    let w3 = serde_json::from_slice::<serde_json::Value>(&b3).unwrap()["id"].as_u64().unwrap() as u32;

    // Guards: Viewer -> 403, missing boundary -> 404, missing target -> 404, boundary in targets -> 400, dup targets -> 400
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &viewer_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [w1] })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_404b, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": 999_999, "target_element_ids": [w1] })),
    )
    .await;
    assert_eq!(st_404b, StatusCode::NOT_FOUND);
    let (st_404t, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [999_999] })),
    )
    .await;
    assert_eq!(st_404t, StatusCode::NOT_FOUND);
    let (st_self, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [bnd] })),
    )
    .await;
    assert_eq!(st_self, StatusCode::BAD_REQUEST);
    let (st_dup, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [w1, w1] })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);

    // keep_side=near on non-crossing w1 -> 400
    let (st_near_ext, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [w1], "keep_side": "near" })),
    )
    .await;
    assert_eq!(st_near_ext, StatusCode::BAD_REQUEST);

    // Peer workset lock -> 409
    let (st_brw, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_brw, StatusCode::OK);
    let (st_ws, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [w1] })),
    )
    .await;
    assert_eq!(st_ws, StatusCode::CONFLICT);
    let (st_rel, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/release"),
        &peer_tok,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_rel, StatusCode::NO_CONTENT);

    // Multi-element Trim/Extend to Boundary (keep_side=far default) on [w1, w2]
    let (st_tb, b_tb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [w1, w2] })),
    )
    .await;
    assert_eq!(st_tb, StatusCode::OK, "trim-boundary failed: {}", String::from_utf8_lossy(&b_tb));
    let vtb: serde_json::Value = serde_json::from_slice(&b_tb).unwrap();
    assert_eq!(vtb["boundary_element_id"].as_u64().unwrap() as u32, bnd);
    assert_eq!(vtb["affected_count"], 2);
    assert!((vtb["results"][0]["new_length_m"].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((vtb["results"][1]["new_length_m"].as_f64().unwrap() - 10.0).abs() < 1e-4);

    // Verify w1=[0..10], w2=[0..10], boundary untouched [0..20]
    assert!((find_opt_element(addr, &editor_tok, w1).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((find_opt_element(addr, &editor_tok, w2).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((find_opt_element(addr, &editor_tok, bnd).await.unwrap()["bbox_max_m"][1].as_f64().unwrap() - 20.0).abs() < 1e-4);

    // 1-step Undo restores both w1 (6.0m) & w2 (14.0m); Redo re-applies both (10.0m)
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, w1).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 6.0).abs() < 1e-4);
    assert!((find_opt_element(addr, &editor_tok, w2).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 14.0).abs() < 1e-4);
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, w1).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((find_opt_element(addr, &editor_tok, w2).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);

    // keep_side="near" on w3 ([4..14] crossing X=10) -> keeps [10..14] (len 4.0)
    let (st_near, b_near) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [w3], "keep_side": "near" })),
    )
    .await;
    assert_eq!(st_near, StatusCode::OK, "trim-boundary near failed: {}", String::from_utf8_lossy(&b_near));
    let ew3 = find_opt_element(addr, &editor_tok, w3).await.unwrap();
    assert!((ew3["bbox_min_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((ew3["bbox_max_m"][0].as_f64().unwrap() - 14.0).abs() < 1e-4);

    // Hosted opening cut-off guard -> 409
    let (st_op, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &editor_tok,
        Some(json!({ "host_wall_id": w3, "category": "Door", "offset_along_wall_m": 2.0, "width_m": 1.0, "height_m": 2.1, "sill_height_m": 0.0 })),
    )
    .await;
    assert_eq!(st_op, StatusCode::CREATED);
    // Boundary at X=12.5 would cut through the door centered at X=12.0
    let (st_b2, bb2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 12.4, "y_m": 14.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 6.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_b2, StatusCode::CREATED);
    let bnd2 = serde_json::from_slice::<serde_json::Value>(&bb2).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_op_409, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd2, "target_element_ids": [w3], "keep_side": "near" })),
    )
    .await;
    assert_eq!(st_op_409, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase62_visibility_hide_unhide_isolate_reset_and_undo_redo() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase62_studio().await;

    let scene0 = get_scene(addr, &editor_tok).await;
    let all_ids: Vec<u32> = scene0["elements"].as_array().unwrap().iter().map(|e| e["id"].as_u64().unwrap() as u32).collect();
    assert!(all_ids.len() >= 3);
    let e0 = all_ids[0];
    let e1 = all_ids[1];
    let total = all_ids.len();

    // Guards: Viewer -> 403, empty element_ids on hide -> 400, non-empty on reset -> 400, dup -> 400, missing -> 404
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &viewer_tok,
        Some(json!({ "action": "hide", "element_ids": [e0] })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_empty, _) =
        json_req(addr, Method::POST, "/api/studio/elements/visibility", &editor_tok, Some(json!({ "action": "hide", "element_ids": [] })))
            .await;
    assert_eq!(st_empty, StatusCode::BAD_REQUEST);
    let (st_rst_bad, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "reset", "element_ids": [e0] })),
    )
    .await;
    assert_eq!(st_rst_bad, StatusCode::BAD_REQUEST);
    let (st_dup, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": [e0, e0] })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);
    let (st_404, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": [999_999] })),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // 1. Hide [e0]
    let (st_h, bh) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": [e0] })),
    )
    .await;
    assert_eq!(st_h, StatusCode::OK, "hide failed: {}", String::from_utf8_lossy(&bh));
    let vh: serde_json::Value = serde_json::from_slice(&bh).unwrap();
    assert_eq!(vh["hidden_count"], 1);
    assert_eq!(vh["visible_count"], total - 1);
    assert_eq!(find_opt_element(addr, &editor_tok, e0).await.unwrap()["hidden"], true);
    assert_eq!(find_opt_element(addr, &editor_tok, e1).await.unwrap()["hidden"], false);

    // 2. Unhide [e0]
    let (st_uh, buh) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "unhide", "element_ids": [e0] })),
    )
    .await;
    assert_eq!(st_uh, StatusCode::OK);
    let vuh: serde_json::Value = serde_json::from_slice(&buh).unwrap();
    assert_eq!(vuh["hidden_count"], 0);
    assert_eq!(find_opt_element(addr, &editor_tok, e0).await.unwrap()["hidden"], false);

    // 3. Isolate [e1] -> only e1 visible
    let (st_iso, biso) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "isolate", "element_ids": [e1] })),
    )
    .await;
    assert_eq!(st_iso, StatusCode::OK);
    let viso: serde_json::Value = serde_json::from_slice(&biso).unwrap();
    assert_eq!(viso["visible_count"], 1);
    assert_eq!(viso["hidden_count"], total - 1);
    assert_eq!(find_opt_element(addr, &editor_tok, e1).await.unwrap()["hidden"], false);
    assert_eq!(find_opt_element(addr, &editor_tok, e0).await.unwrap()["hidden"], true);

    // 4. Reset -> all visible; Undo restores Isolate; Redo restores Reset
    let (st_rst, brst) =
        json_req(addr, Method::POST, "/api/studio/elements/visibility", &editor_tok, Some(json!({ "action": "reset" }))).await;
    assert_eq!(st_rst, StatusCode::OK);
    let vrst: serde_json::Value = serde_json::from_slice(&brst).unwrap();
    assert_eq!(vrst["hidden_count"], 0);
    assert_eq!(vrst["visible_count"], total);

    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert_eq!(find_opt_element(addr, &editor_tok, e0).await.unwrap()["hidden"], true);
    assert_eq!(find_opt_element(addr, &editor_tok, e1).await.unwrap()["hidden"], false);

    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert_eq!(find_opt_element(addr, &editor_tok, e0).await.unwrap()["hidden"], false);
    assert_eq!(find_opt_element(addr, &editor_tok, e1).await.unwrap()["hidden"], false);
}

#[tokio::test]
async fn phase62_mcp_189_tools_call_and_error_contracts() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase62_studio().await;

    let (st_l, b_l) =
        json_req(addr, Method::POST, "/api/studio/mcp", &editor_tok, Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })))
            .await;
    assert_eq!(st_l, StatusCode::OK);
    let vl: serde_json::Value = serde_json::from_slice(&b_l).unwrap();
    let tools = vl["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 273, "expected 273 MCP tools");
    for name in ["revcraft_create_similar", "revcraft_trim_extend_boundary", "revcraft_element_visibility"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Unknown field & Viewer RBAC checks on all 3 new tools
    for (tool, bad_args, ok_args) in [
        (
            "revcraft_create_similar",
            json!({ "source_element_id": 1, "x_m": 1.0, "y_m": 2.0, "bogus": 1 }),
            json!({ "source_element_id": 1, "x_m": 1.0, "y_m": 2.0 }),
        ),
        (
            "revcraft_trim_extend_boundary",
            json!({ "boundary_element_id": 1, "target_element_ids": [2], "bogus": 1 }),
            json!({ "boundary_element_id": 1, "target_element_ids": [2] }),
        ),
        ("revcraft_element_visibility", json!({ "action": "reset", "bogus": 1 }), json!({ "action": "reset" })),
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

    // Live editor_tok MCP calls for #187, #188, #189
    let (st_wa, bwa) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 4.9, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_wa, StatusCode::CREATED);
    let wa = serde_json::from_slice::<serde_json::Value>(&bwa).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_wb, bwb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 7.9, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 10.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_wb, StatusCode::CREATED);
    let wb = serde_json::from_slice::<serde_json::Value>(&bwb).unwrap()["id"].as_u64().unwrap() as u32;

    // #187 Create Similar
    let (st_187, b187) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 187, "method": "tools/call",
            "params": { "name": "revcraft_create_similar", "arguments": { "source_element_id": wa, "x_m": 2.0, "y_m": 8.0 } }
        })),
    )
    .await;
    assert_eq!(st_187, StatusCode::OK);
    let v187: serde_json::Value = serde_json::from_slice(&b187).unwrap();
    assert_ne!(v187["result"]["isError"], true, "MCP #187 failed: {v187}");
    let cs_id = v187["result"]["structuredContent"]["created_element_id"].as_u64().unwrap() as u32;
    assert_ne!(cs_id, wa);

    // #188 Trim/Extend to Boundary
    let (st_188, b188) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 188, "method": "tools/call",
            "params": { "name": "revcraft_trim_extend_boundary", "arguments": { "boundary_element_id": wb, "target_element_ids": [wa, cs_id] } }
        })),
    )
    .await;
    assert_eq!(st_188, StatusCode::OK);
    let v188: serde_json::Value = serde_json::from_slice(&b188).unwrap();
    assert_ne!(v188["result"]["isError"], true, "MCP #188 failed: {v188}");
    assert_eq!(v188["result"]["structuredContent"]["affected_count"], 2);

    // #189 Element Visibility (hide -> reset)
    let (st_189, b189) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 189, "method": "tools/call",
            "params": { "name": "revcraft_element_visibility", "arguments": { "action": "hide", "element_ids": [wa] } }
        })),
    )
    .await;
    assert_eq!(st_189, StatusCode::OK);
    let v189: serde_json::Value = serde_json::from_slice(&b189).unwrap();
    assert_ne!(v189["result"]["isError"], true, "MCP #189 failed: {v189}");
    assert_eq!(v189["result"]["structuredContent"]["hidden_count"], 1);

    // Domain error code via MCP (missing source -> NOT_FOUND / INVALID_PARAM_VALUE)
    let (st_err, b_err) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 190, "method": "tools/call",
            "params": { "name": "revcraft_element_visibility", "arguments": { "action": "reset", "element_ids": [wa] } }
        })),
    )
    .await;
    assert_eq!(st_err, StatusCode::OK);
    let verr: serde_json::Value = serde_json::from_slice(&b_err).unwrap();
    assert_eq!(verr["result"]["isError"], true);
    assert_eq!(verr["result"]["structuredContent"]["error"]["code"], "INVALID_PARAM_VALUE");
}

#[tokio::test]
async fn phase62_yaw_rotated_trim_boundary_guards_and_hosted_create_similar() {
    let (_dir, addr, editor_tok, _peer_tok, _viewer_tok) = spawn_phase62_studio().await;

    // 1. Yaw-rotated Trim/Extend to Boundary (+45 deg boundary, -45 deg target) + element_transforms Undo/Redo
    // Boundary A: center (0, 0), length 4.0, rotated +45 deg -> line y = x
    // Target B: center (6, 0), length 4.0, rotated -45 deg -> line y = -x + 6
    // Intersection: (3.0, 3.0). Boundary A stays 4.0m; Target B extends to 2.0 + sqrt(18).
    let (st_a, ba) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": -2.0, "y_m": -0.1, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED);
    let bnd = serde_json::from_slice::<serde_json::Value>(&ba).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_b, bb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 4.0, "y_m": -0.1, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::CREATED);
    let tgt = serde_json::from_slice::<serde_json::Value>(&bb).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_ra, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [bnd], "rotate_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_ra, StatusCode::OK);
    let (st_rb, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [tgt], "rotate_deg": -45.0 })),
    )
    .await;
    assert_eq!(st_rb, StatusCode::OK);

    // Pinned target -> 409
    let (st_pin, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [tgt], "pinned": true }))).await;
    assert_eq!(st_pin, StatusCode::OK);
    let (st_tp, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [tgt] })),
    )
    .await;
    assert_eq!(st_tp, StatusCode::CONFLICT);
    let (st_unpin, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [tgt], "pinned": false }))).await;
    assert_eq!(st_unpin, StatusCode::OK);

    // Non-linear target (Column) -> 400, vertically disjoint -> 400, grouped target -> 409
    let (st_col, bcol) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Column", "x_m": 15.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.5, "width_y_m": 0.5, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_col, StatusCode::CREATED);
    let col = serde_json::from_slice::<serde_json::Value>(&bcol).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_nl, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [col] })),
    )
    .await;
    assert_eq!(st_nl, StatusCode::BAD_REQUEST);

    let (st_hi, bhi) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 4.0, "y_m": 0.0, "z_m": 10.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_hi, StatusCode::CREATED);
    let whi = serde_json::from_slice::<serde_json::Value>(&bhi).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_disj, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [whi] })),
    )
    .await;
    assert_eq!(st_disj, StatusCode::BAD_REQUEST);

    let (st_grp, bgrp) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "P62 Locked Target Group", "element_ids": [tgt, col] })),
    )
    .await;
    assert_eq!(st_grp, StatusCode::CREATED);
    let gid = serde_json::from_slice::<serde_json::Value>(&bgrp).unwrap()["group_id"].as_u64().unwrap() as u32;
    let (st_g409, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [tgt] })),
    )
    .await;
    assert_eq!(st_g409, StatusCode::CONFLICT);
    let (st_ug, _) =
        json_req(addr, Method::POST, "/api/studio/elements/group", &editor_tok, Some(json!({ "action": "ungroup", "group_id": gid })))
            .await;
    assert_eq!(st_ug, StatusCode::OK);

    // Execute yaw-rotated Trim/Extend to Boundary
    let (st_tr, b_tr) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": bnd, "target_element_ids": [tgt] })),
    )
    .await;
    assert_eq!(st_tr, StatusCode::OK, "yaw trim-boundary failed: {}", String::from_utf8_lossy(&b_tr));
    let vtr: serde_json::Value = serde_json::from_slice(&b_tr).unwrap();
    assert!((vtr["results"][0]["intersection_x_m"].as_f64().unwrap() - 3.0).abs() < 1e-3);
    assert!((vtr["results"][0]["intersection_y_m"].as_f64().unwrap() - 3.0).abs() < 1e-3);
    let expected_len = 2.0 + (18.0_f64).sqrt();
    assert!((vtr["results"][0]["new_length_m"].as_f64().unwrap() - expected_len).abs() < 1e-3);

    // Boundary unchanged (4.0m), target extended and yaw preserved through Undo/Redo
    let ebnd = find_opt_element(addr, &editor_tok, bnd).await.unwrap();
    assert!((ebnd["bbox_max_m"][0].as_f64().unwrap() - ebnd["bbox_min_m"][0].as_f64().unwrap() - 4.0).abs() < 1e-3);
    let etgt = find_opt_element(addr, &editor_tok, tgt).await.unwrap();
    assert!((etgt["yaw_rad"].as_f64().unwrap() + std::f64::consts::FRAC_PI_4).abs() < 1e-3);

    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let etgt_u = find_opt_element(addr, &editor_tok, tgt).await.unwrap();
    assert!((etgt_u["bbox_max_m"][0].as_f64().unwrap() - etgt_u["bbox_min_m"][0].as_f64().unwrap() - 4.0).abs() < 1e-3);
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let etgt_r = find_opt_element(addr, &editor_tok, tgt).await.unwrap();
    assert!((etgt_r["bbox_max_m"][0].as_f64().unwrap() - etgt_r["bbox_min_m"][0].as_f64().unwrap() - expected_len).abs() < 1e-3);

    // 2. Create Similar on a hosted Door clears host_wall_id (no dangling host reference)
    let (st_hw, bhw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 20.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_hw, StatusCode::CREATED);
    let hw = serde_json::from_slice::<serde_json::Value>(&bhw).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_d, bd) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &editor_tok,
        Some(json!({ "host_wall_id": hw, "category": "Door", "offset_along_wall_m": 3.0, "width_m": 1.0, "height_m": 2.1, "sill_height_m": 0.0 })),
    )
    .await;
    assert_eq!(st_d, StatusCode::CREATED);
    let door_id = serde_json::from_slice::<serde_json::Value>(&bd).unwrap()["element"]["id"].as_u64().unwrap() as u32;
    let (st_csd, bcsd) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/create-similar",
        &editor_tok,
        Some(json!({ "source_element_id": door_id, "x_m": 30.0, "y_m": 10.0 })),
    )
    .await;
    assert_eq!(st_csd, StatusCode::CREATED);
    let cs_door_id = serde_json::from_slice::<serde_json::Value>(&bcsd).unwrap()["created_element_id"].as_u64().unwrap() as u32;
    let cs_door = find_opt_element(addr, &editor_tok, cs_door_id).await.unwrap();
    assert!(cs_door.get("host_wall_id").is_none() || cs_door["host_wall_id"].is_null());
}

#[tokio::test]
async fn phase62_round2_edge_cases_atomicity_axis_flip_rotated_opening_and_idempotency() {
    let (_dir, addr, editor_tok, _peer_tok, _viewer_tok) = spawn_phase62_studio().await;

    // 1. Create Similar edge cases: bounds overflow near +/-10000m, whitespace & over-length level_name, z_m/width_y_m/height_z_m bounds
    let (st_w, bw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.3, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED);
    let src_w = serde_json::from_slice::<serde_json::Value>(&bw).unwrap()["id"].as_u64().unwrap() as u32;

    for bad_cs in [
        json!({ "source_element_id": src_w, "x_m": 9999.0, "y_m": 0.0, "length_x_m": 4.0 }),
        json!({ "source_element_id": src_w, "x_m": 5.0, "y_m": 0.0, "level_name": "   " }),
        json!({ "source_element_id": src_w, "x_m": 5.0, "y_m": 0.0, "level_name": "L".repeat(80) }),
        json!({ "source_element_id": src_w, "x_m": 5.0, "y_m": 0.0, "z_m": 15_000.0 }),
        json!({ "source_element_id": src_w, "x_m": 5.0, "y_m": 0.0, "width_y_m": 0.001 }),
        json!({ "source_element_id": src_w, "x_m": 5.0, "y_m": 0.0, "height_z_m": 999.0 }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/elements/create-similar", &editor_tok, Some(bad_cs)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 2. Trim/Extend to Boundary edge cases: empty, >64, non-linear boundary, parallel target, axis-flip (< gt.width), multi-target atomicity
    let (st_col, bcol) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Column", "x_m": 20.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.5, "width_y_m": 0.5, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_col, StatusCode::CREATED);
    let col = serde_json::from_slice::<serde_json::Value>(&bcol).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_par, bpar) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 5.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_par, StatusCode::CREATED);
    let par_w = serde_json::from_slice::<serde_json::Value>(&bpar).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_vb, bvb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 9.9, "y_m": -2.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 12.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_vb, StatusCode::CREATED);
    let vert_bnd = serde_json::from_slice::<serde_json::Value>(&bvb).unwrap()["id"].as_u64().unwrap() as u32;

    let over65: Vec<u32> = (1..=65).collect();
    for bad_tb in [
        json!({ "boundary_element_id": vert_bnd, "target_element_ids": [] }),
        json!({ "boundary_element_id": vert_bnd, "target_element_ids": over65 }),
        json!({ "boundary_element_id": col, "target_element_ids": [src_w] }),
        json!({ "boundary_element_id": src_w, "target_element_ids": [par_w] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/elements/trim-boundary", &editor_tok, Some(bad_tb)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Axis-flip guard: trimming a 0.30m-thick wall (X in [0..4]) with boundary at X=0.15 -> new_len=0.15 < width 0.30 -> 400
    let (st_bflip, bbflip) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.05, "y_m": -2.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 6.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_bflip, StatusCode::CREATED);
    let flip_bnd = serde_json::from_slice::<serde_json::Value>(&bbflip).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_flip, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": flip_bnd, "target_element_ids": [src_w], "keep_side": "near" })),
    )
    .await;
    assert_eq!(st_flip, StatusCode::BAD_REQUEST);

    // Multi-target partial-failure atomicity: valid target src_w + invalid target col -> 400 and src_w stays at 4.0m
    let (st_atom, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": vert_bnd, "target_element_ids": [src_w, col] })),
    )
    .await;
    assert_eq!(st_atom, StatusCode::BAD_REQUEST);
    let src_after = find_opt_element(addr, &editor_tok, src_w).await.unwrap();
    assert!((src_after["bbox_max_m"][0].as_f64().unwrap() - 4.0).abs() < 1e-4);

    // 3. Yaw-rotated wall (+45 deg) with hosted opening cutoff -> 409
    // Wall centered at (30, 0), length 6.0, width 0.2, rotated +45 deg; Door at offset 3.0 (center (30,0)), width 1.0 -> spans [-0.5, +0.5] along wall
    let (st_rw, brw) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 27.0, "y_m": -0.1, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_rw, StatusCode::CREATED);
    let rw = serde_json::from_slice::<serde_json::Value>(&brw).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_rd, brd) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &editor_tok,
        Some(json!({ "host_wall_id": rw, "category": "Door", "offset_along_wall_m": 3.0, "width_m": 1.0, "height_m": 2.1, "sill_height_m": 0.0 })),
    )
    .await;
    assert_eq!(st_rd, StatusCode::CREATED);
    let rd = serde_json::from_slice::<serde_json::Value>(&brd).unwrap()["element"]["id"].as_u64().unwrap() as u32;
    let (st_rr, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [rw, rd], "rotate_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_rr, StatusCode::OK);
    // Boundary perpendicular at s = +0.46 along rotated wall (inside 0.50m door half-width, outside buggy 0.424m underestimate!)
    let c45 = std::f64::consts::FRAC_1_SQRT_2;
    let bx = 30.0 + 0.46 * c45;
    let by = 0.46 * c45;
    let (st_rbnd, brbnd) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": bx - 2.0, "y_m": by - 0.1, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_rbnd, StatusCode::CREATED);
    let rbnd = serde_json::from_slice::<serde_json::Value>(&brbnd).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_rr2, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [rbnd], "rotate_deg": -45.0 })),
    )
    .await;
    assert_eq!(st_rr2, StatusCode::OK);
    let (st_rot_409, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-boundary",
        &editor_tok,
        Some(json!({ "boundary_element_id": rbnd, "target_element_ids": [rw] })),
    )
    .await;
    assert_eq!(st_rot_409, StatusCode::CONFLICT, "rotated wall opening cutoff at s=+0.46 must be blocked");

    // 4. Visibility no-op idempotency + >64 cap + delete hidden element + scene reset clears hidden_elements
    let (st_v65, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": over65 })),
    )
    .await;
    assert_eq!(st_v65, StatusCode::BAD_REQUEST);

    let (st_h1, bh1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": [par_w] })),
    )
    .await;
    assert_eq!(st_h1, StatusCode::OK);
    let u1 = serde_json::from_slice::<serde_json::Value>(&bh1).unwrap()["undo_depth"].as_u64().unwrap();
    // Re-hiding already-hidden element is a no-op -> undo_depth unchanged
    let (st_h2, bh2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": [par_w] })),
    )
    .await;
    assert_eq!(st_h2, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bh2).unwrap()["undo_depth"].as_u64().unwrap(), u1);
    // Deleting hidden element prunes it cleanly
    let (st_del, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{par_w}"), &editor_tok, None).await;
    assert_eq!(st_del, StatusCode::OK);
    // Reset when nothing is hidden is a no-op
    let (st_r0, br0) =
        json_req(addr, Method::POST, "/api/studio/elements/visibility", &editor_tok, Some(json!({ "action": "reset" }))).await;
    assert_eq!(st_r0, StatusCode::OK);
    let vr0: serde_json::Value = serde_json::from_slice(&br0).unwrap();
    assert_eq!(vr0["hidden_count"], 0);

    // 5. MCP #187 and #188 domain-level error contracts
    let (st_m187, bm187) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 621, "method": "tools/call",
            "params": { "name": "revcraft_create_similar", "arguments": { "source_element_id": 999_999, "x_m": 1.0, "y_m": 1.0 } }
        })),
    )
    .await;
    assert_eq!(st_m187, StatusCode::OK);
    let vm187: serde_json::Value = serde_json::from_slice(&bm187).unwrap();
    assert_eq!(vm187["result"]["isError"], true);
    assert_eq!(vm187["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    let (st_m188, bm188) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 622, "method": "tools/call",
            "params": { "name": "revcraft_trim_extend_boundary", "arguments": { "boundary_element_id": col, "target_element_ids": [src_w] } }
        })),
    )
    .await;
    assert_eq!(st_m188, StatusCode::OK);
    let vm188: serde_json::Value = serde_json::from_slice(&bm188).unwrap();
    assert_eq!(vm188["result"]["isError"], true);
    assert_eq!(vm188["result"]["structuredContent"]["error"]["code"], "INVALID_PARAM_VALUE");

    // Hide src_w, then reset scene -> hidden_elements cleared
    let (st_hs, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/visibility",
        &editor_tok,
        Some(json!({ "action": "hide", "element_ids": [src_w] })),
    )
    .await;
    assert_eq!(st_hs, StatusCode::OK);
    let (st_sreset, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &editor_tok, Some(json!({}))).await;
    assert_eq!(st_sreset, StatusCode::OK);
    let scene_reset = get_scene(addr, &editor_tok).await;
    assert!(scene_reset["elements"].as_array().unwrap().iter().all(|e| e["hidden"] == false));
}
