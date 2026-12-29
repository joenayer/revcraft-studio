//! Phase 61 TDD Suite: Revit Modify Ribbon Part 4 — Trim/Extend to Corner (TR),
//! Radial Array (AR-R), and Scale (RE), plus MCP tools #184-#186 (186 total).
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

async fn spawn_phase61_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase61.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase61-trim-radial-scale-secret-key-32b!!".to_vec()).unwrap();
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

async fn find_opt_element(addr: SocketAddr, token: &str, id: u32) -> Option<serde_json::Value> {
    let (st, body) = json_req(addr, Method::GET, "/api/studio/scene", token, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene: serde_json::Value = serde_json::from_slice(&body).unwrap();
    scene["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(id as u64)).cloned()
}

#[tokio::test]
async fn phase61_trim_extend_corner_guards_yaw_hosted_and_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, viewer_tok) = spawn_phase61_studio().await;

    // Create two orthogonal walls that don't yet meet at corner (10.0, 10.0):
    // Wall A: X in [0.0, 6.0], Y centered at 10.0 (thickness 0.2) -> extends +X to 10.0
    // Wall B: X centered at 10.0 (thickness 0.2), Y in [0.0, 14.0] -> trims +Y end from 14.0 to 10.0
    let (st_a, ba) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 9.9, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED);
    let wa = serde_json::from_slice::<serde_json::Value>(&ba).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_b, bb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 9.9, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 14.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::CREATED);
    let wb = serde_json::from_slice::<serde_json::Value>(&bb).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer -> 403; identical IDs -> 400; missing -> 404
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &viewer_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": wb })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_same, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": wa })),
    )
    .await;
    assert_eq!(st_same, StatusCode::BAD_REQUEST);
    let (st_404, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": 999_999 })),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // Parallel wall -> 400
    let (st_par_w, b_par) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 5.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_par_w, StatusCode::CREATED);
    let w_par = serde_json::from_slice::<serde_json::Value>(&b_par).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_par, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": w_par })),
    )
    .await;
    assert_eq!(st_par, StatusCode::BAD_REQUEST);

    // Pinned element -> 409
    let (st_pin, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [wa], "pinned": true }))).await;
    assert_eq!(st_pin, StatusCode::OK);
    let (st_tr_pin, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": wb })),
    )
    .await;
    assert_eq!(st_tr_pin, StatusCode::CONFLICT);
    let (st_unpin, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [wa], "pinned": false }))).await;
    assert_eq!(st_unpin, StatusCode::OK);

    // Workset lease by peer -> 409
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
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": wb })),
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

    // Trim/Extend to corner (10.0, 10.0): Wall A extends [0, 10], Wall B trims [0, 10]
    let (st_tr, b_tr) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": wb })),
    )
    .await;
    assert_eq!(st_tr, StatusCode::OK, "trim-corner failed: {}", String::from_utf8_lossy(&b_tr));
    let vtr: serde_json::Value = serde_json::from_slice(&b_tr).unwrap();
    assert!((vtr["corner_x_m"].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((vtr["corner_y_m"].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((vtr["new_length_a_m"].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((vtr["new_length_b_m"].as_f64().unwrap() - 10.0).abs() < 1e-4);

    let ea = find_opt_element(addr, &editor_tok, wa).await.unwrap();
    let eb = find_opt_element(addr, &editor_tok, wb).await.unwrap();
    assert!((ea["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((eb["bbox_max_m"][1].as_f64().unwrap() - 10.0).abs() < 1e-4);

    // 1-step Undo restores Wall A to 6.0m and Wall B to 14.0m; Redo re-applies 10.0m
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, wa).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 6.0).abs() < 1e-4);
    assert!((find_opt_element(addr, &editor_tok, wb).await.unwrap()["bbox_max_m"][1].as_f64().unwrap() - 14.0).abs() < 1e-4);

    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert!((find_opt_element(addr, &editor_tok, wa).await.unwrap()["bbox_max_m"][0].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert!((find_opt_element(addr, &editor_tok, wb).await.unwrap()["bbox_max_m"][1].as_f64().unwrap() - 10.0).abs() < 1e-4);
}

#[tokio::test]
async fn phase61_radial_array_full_circle_arc_rotate_and_undo_redo() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase61_studio().await;

    // Column at center (5.0, 0.0) -> bbox [4.75..5.25, -0.25..0.25]
    let (st_c, bc) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(
            json!({ "category": "Column", "x_m": 4.75, "y_m": -0.25, "z_m": 0.0, "length_x_m": 0.5, "width_y_m": 0.5, "height_z_m": 3.0 }),
        ),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED);
    let col = serde_json::from_slice::<serde_json::Value>(&bc).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer -> 403; count=1 -> 400; angle=0.5 -> 400; duplicate IDs -> 400
    let (st_v, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &viewer_tok,
        Some(json!({ "element_ids": [col], "center_x_m": 0.0, "center_y_m": 0.0, "count": 4, "total_angle_deg": 360.0 })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_c1, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [col], "center_x_m": 0.0, "center_y_m": 0.0, "count": 1, "total_angle_deg": 360.0 })),
    )
    .await;
    assert_eq!(st_c1, StatusCode::BAD_REQUEST);
    let (st_a0, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [col], "center_x_m": 0.0, "center_y_m": 0.0, "count": 4, "total_angle_deg": 0.5 })),
    )
    .await;
    assert_eq!(st_a0, StatusCode::BAD_REQUEST);
    let (st_dup, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [col, col], "center_x_m": 0.0, "center_y_m": 0.0, "count": 4, "total_angle_deg": 360.0 })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);

    // Pin original: radial array creates unpinned copies cleanly
    let (st_p, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [col], "pinned": true }))).await;
    assert_eq!(st_p, StatusCode::OK);

    // 360 deg full circle with count=4 -> step=90 deg -> 3 copies at (0,5), (-5,0), (0,-5)
    let (st_ra, b_ra) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [col], "center_x_m": 0.0, "center_y_m": 0.0, "count": 4, "total_angle_deg": 360.0, "rotate_elements": true })),
    )
    .await;
    assert_eq!(st_ra, StatusCode::CREATED, "radial-array failed: {}", String::from_utf8_lossy(&b_ra));
    let vra: serde_json::Value = serde_json::from_slice(&b_ra).unwrap();
    assert_eq!(vra["created_count"], 3);
    assert!((vra["step_angle_deg"].as_f64().unwrap() - 90.0).abs() < 1e-4);
    let ids: Vec<u32> = vra["created_element_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(ids.len(), 3);

    // Copy 1 at 90 deg -> center (0.0, 5.0), yaw = 90 deg, unpinned
    // Copy 2 at 180 deg -> center (-5.0, 0.0), yaw = 180 deg
    // Copy 3 at 270 deg -> center (0.0, -5.0), yaw = -90 deg (normalized)
    let expected = [(0.0, 5.0, std::f64::consts::FRAC_PI_2), (-5.0, 0.0, std::f64::consts::PI), (0.0, -5.0, -std::f64::consts::FRAC_PI_2)];
    for (idx, (ex, ey, eyaw)) in expected.iter().enumerate() {
        let ei = find_opt_element(addr, &editor_tok, ids[idx]).await.unwrap();
        let cxi = 0.5 * (ei["bbox_min_m"][0].as_f64().unwrap() + ei["bbox_max_m"][0].as_f64().unwrap());
        let cyi = 0.5 * (ei["bbox_min_m"][1].as_f64().unwrap() + ei["bbox_max_m"][1].as_f64().unwrap());
        assert!((cxi - ex).abs() < 1e-4 && (cyi - ey).abs() < 1e-4, "copy {idx}: expected ({ex},{ey}), got ({cxi},{cyi})");
        let yaw_i = ei["yaw_rad"].as_f64().unwrap();
        let diff = (yaw_i - eyaw).rem_euclid(std::f64::consts::TAU);
        assert!(diff.min(std::f64::consts::TAU - diff) < 1e-3, "copy {idx}: expected yaw {eyaw}, got {yaw_i}");
        assert_eq!(ei["pinned"], false);
    }

    // 1-step Undo removes all 3 copies; Redo restores all 3 copies
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    for id in &ids {
        assert!(find_opt_element(addr, &editor_tok, *id).await.is_none());
    }
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    for id in &ids {
        assert!(find_opt_element(addr, &editor_tok, *id).await.is_some());
    }
}

#[tokio::test]
async fn phase61_scale_elements_xy_and_3d_guards_and_undo_redo() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase61_studio().await;

    // Floor [2.0..6.0, 2.0..4.0, 0.0..0.3] -> center (4.0, 3.0, 0.15), dims (4.0, 2.0, 0.3)
    let (st_f, bf) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Floor", "x_m": 2.0, "y_m": 2.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 2.0, "height_z_m": 0.3 })),
    )
    .await;
    assert_eq!(st_f, StatusCode::CREATED);
    let fl = serde_json::from_slice::<serde_json::Value>(&bf).unwrap()["id"].as_u64().unwrap() as u32;

    // Viewer -> 403; factor=1.0 -> 400; factor=11.0 -> 400
    let (st_v, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &viewer_tok, Some(json!({ "element_ids": [fl], "factor": 2.0 }))).await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_f1, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [fl], "factor": 1.0 }))).await;
    assert_eq!(st_f1, StatusCode::BAD_REQUEST);
    let (st_f11, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [fl], "factor": 11.0 }))).await;
    assert_eq!(st_f11, StatusCode::BAD_REQUEST);

    // Pinned blocks scale (409)
    let (st_p, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [fl], "pinned": true }))).await;
    assert_eq!(st_p, StatusCode::OK);
    let (st_sp, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [fl], "factor": 2.0 }))).await;
    assert_eq!(st_sp, StatusCode::CONFLICT);
    let (st_up, _) =
        json_req(addr, Method::POST, "/api/studio/elements/pin", &editor_tok, Some(json!({ "element_ids": [fl], "pinned": false }))).await;
    assert_eq!(st_up, StatusCode::OK);

    // Scale 2.0x in XY around origin (0, 0, 5.0), scale_z=false -> center (8.0, 6.0), bbox [4..12, 4..8, 0..0.3]
    let (st_sc, b_sc) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/scale",
        &editor_tok,
        Some(json!({ "element_ids": [fl], "factor": 2.0, "origin_x_m": 0.0, "origin_y_m": 0.0, "origin_z_m": 5.0, "scale_z": false })),
    )
    .await;
    assert_eq!(st_sc, StatusCode::OK, "scale failed: {}", String::from_utf8_lossy(&b_sc));
    let vsc: serde_json::Value = serde_json::from_slice(&b_sc).unwrap();
    assert!((vsc["origin_m"][0].as_f64().unwrap() - 0.0).abs() < 1e-4);
    assert!((vsc["origin_m"][1].as_f64().unwrap() - 0.0).abs() < 1e-4);
    assert!((vsc["origin_m"][2].as_f64().unwrap() - 5.0).abs() < 1e-4);
    let ef = find_opt_element(addr, &editor_tok, fl).await.unwrap();
    assert!((ef["bbox_min_m"][0].as_f64().unwrap() - 4.0).abs() < 1e-4);
    assert!((ef["bbox_max_m"][0].as_f64().unwrap() - 12.0).abs() < 1e-4);
    assert!((ef["bbox_min_m"][1].as_f64().unwrap() - 4.0).abs() < 1e-4);
    assert!((ef["bbox_max_m"][1].as_f64().unwrap() - 8.0).abs() < 1e-4);
    // Z must stay unchanged despite explicit non-zero origin_z_m when scale_z=false
    assert!((ef["bbox_min_m"][2].as_f64().unwrap() - 0.0).abs() < 1e-4);
    assert!((ef["bbox_max_m"][2].as_f64().unwrap() - 0.3).abs() < 1e-4);

    // 1-step Undo restores dims (4.0, 2.0, 0.3); Redo re-applies (8.0, 4.0, 0.3)
    let (st_u, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let ef_u = find_opt_element(addr, &editor_tok, fl).await.unwrap();
    assert!((ef_u["bbox_max_m"][0].as_f64().unwrap() - ef_u["bbox_min_m"][0].as_f64().unwrap() - 4.0).abs() < 1e-4);
    let (st_r, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let ef_r = find_opt_element(addr, &editor_tok, fl).await.unwrap();
    assert!((ef_r["bbox_max_m"][0].as_f64().unwrap() - ef_r["bbox_min_m"][0].as_f64().unwrap() - 8.0).abs() < 1e-4);
}

#[tokio::test]
async fn phase61_mcp_186_tools_call_and_error_contracts() {
    let (_dir, addr, editor_tok, _peer_tok, viewer_tok) = spawn_phase61_studio().await;

    let (st_l, b_l) =
        json_req(addr, Method::POST, "/api/studio/mcp", &editor_tok, Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })))
            .await;
    assert_eq!(st_l, StatusCode::OK);
    let vl: serde_json::Value = serde_json::from_slice(&b_l).unwrap();
    let tools = vl["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 300, "expected 300 MCP tools");
    for name in ["revcraft_trim_extend_corner", "revcraft_radial_array", "revcraft_scale_elements"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Unknown field & Viewer RBAC checks on all 3 new tools
    for (tool, bad_args, ok_args) in [
        (
            "revcraft_trim_extend_corner",
            json!({ "element_a_id": 1, "element_b_id": 2, "bogus": 1 }),
            json!({ "element_a_id": 1, "element_b_id": 2 }),
        ),
        (
            "revcraft_radial_array",
            json!({ "element_ids": [1], "center_x_m": 0.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": 90.0, "bogus": 1 }),
            json!({ "element_ids": [1], "center_x_m": 0.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": 90.0 }),
        ),
        ("revcraft_scale_elements", json!({ "element_ids": [1], "factor": 2.0, "bogus": 1 }), json!({ "element_ids": [1], "factor": 2.0 })),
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

    // Live editor_tok MCP calls for #184, #185, #186
    let (st_wa, bwa) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 7.9, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_wa, StatusCode::CREATED);
    let wa = serde_json::from_slice::<serde_json::Value>(&bwa).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_wb, bwb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 7.9, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 4.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_wb, StatusCode::CREATED);
    let wb = serde_json::from_slice::<serde_json::Value>(&bwb).unwrap()["id"].as_u64().unwrap() as u32;

    // #184 Trim/Extend to Corner
    let (st_184, b184) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 184, "method": "tools/call",
            "params": { "name": "revcraft_trim_extend_corner", "arguments": { "element_a_id": wa, "element_b_id": wb } }
        })),
    )
    .await;
    assert_eq!(st_184, StatusCode::OK);
    let v184: serde_json::Value = serde_json::from_slice(&b184).unwrap();
    assert_ne!(v184["result"]["isError"], true, "MCP #184 failed: {v184}");
    assert!((v184["result"]["structuredContent"]["corner_x_m"].as_f64().unwrap() - 8.0).abs() < 1e-4);

    // #185 Radial Array
    let (st_185, b185) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 185, "method": "tools/call",
            "params": { "name": "revcraft_radial_array", "arguments": { "element_ids": [wa], "center_x_m": 0.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": 90.0 } }
        })),
    )
    .await;
    assert_eq!(st_185, StatusCode::OK);
    let v185: serde_json::Value = serde_json::from_slice(&b185).unwrap();
    assert_ne!(v185["result"]["isError"], true, "MCP #185 failed: {v185}");
    assert_eq!(v185["result"]["structuredContent"]["created_count"], 2);

    // #186 Scale Elements
    let (st_186, b186) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 186, "method": "tools/call",
            "params": { "name": "revcraft_scale_elements", "arguments": { "element_ids": [wb], "factor": 1.5, "scale_z": true } }
        })),
    )
    .await;
    assert_eq!(st_186, StatusCode::OK);
    let v186: serde_json::Value = serde_json::from_slice(&b186).unwrap();
    assert_ne!(v186["result"]["isError"], true, "MCP #186 failed: {v186}");
    assert_eq!(v186["result"]["structuredContent"]["affected_count"], 1);
}

#[tokio::test]
async fn phase61_edge_cases_hosted_openings_groups_rotated_yaw_arc_and_bounds() {
    let (_dir, addr, editor_tok, _peer_tok, _viewer_tok) = spawn_phase61_studio().await;

    // 1. Hosted opening cut-off 409 on Trim/Extend Corner + hosted opening 409 on Scale
    let (st_w1, bw1) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 4.9, "z_m": 0.0, "length_x_m": 10.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_w1, StatusCode::CREATED);
    let w1 = serde_json::from_slice::<serde_json::Value>(&bw1).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_w2, bw2) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 4.9, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.2, "width_y_m": 10.0, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_w2, StatusCode::CREATED);
    let w2 = serde_json::from_slice::<serde_json::Value>(&bw2).unwrap()["id"].as_u64().unwrap() as u32;

    // Place a door near the +X end of w1 (offset 8.0m) that would be cut off if w1 trims to x=5.0
    let (st_d, bd) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        &editor_tok,
        Some(json!({ "host_wall_id": w1, "category": "Door", "offset_along_wall_m": 8.0, "width_m": 1.0, "height_m": 2.1, "sill_height_m": 0.0 })),
    )
    .await;
    assert_eq!(st_d, StatusCode::CREATED);
    let bd_val: serde_json::Value = serde_json::from_slice(&bd).unwrap();
    let door_id = bd_val["element"]["id"].as_u64().unwrap() as u32;

    let (st_tr_op, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": w1, "element_b_id": w2 })),
    )
    .await;
    assert_eq!(st_tr_op, StatusCode::CONFLICT, "trimming wall past hosted opening must return 409");

    // Scaling wall without its hosted opening -> 409; scaling hosted opening without its host wall -> 409
    let (st_sc_op, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [w1], "factor": 0.5 }))).await;
    assert_eq!(st_sc_op, StatusCode::CONFLICT, "scaling wall without hosted opening must return 409");
    let (st_sc_door, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [door_id], "factor": 1.2 })))
            .await;
    assert_eq!(st_sc_door, StatusCode::CONFLICT, "scaling hosted opening without host wall must return 409");
    // Scaling [wall, door] together -> 200 OK, then Undo cleanly
    let (st_sc_both, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/scale",
        &editor_tok,
        Some(json!({ "element_ids": [w1, door_id], "factor": 1.2 })),
    )
    .await;
    assert_eq!(st_sc_both, StatusCode::OK, "scaling wall together with its hosted opening must succeed");
    let (st_undo_both, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_undo_both, StatusCode::OK);

    // 2. Non-linear category (Column) -> 400, vertically disjoint walls -> 400, grouped wall -> 409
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
    let (st_nl, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": w2, "element_b_id": col })),
    )
    .await;
    assert_eq!(st_nl, StatusCode::BAD_REQUEST);

    let (st_hi, bhi) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 0.0, "y_m": 4.9, "z_m": 10.0, "length_x_m": 6.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_hi, StatusCode::CREATED);
    let whi = serde_json::from_slice::<serde_json::Value>(&bhi).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_disj, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": w2, "element_b_id": whi })),
    )
    .await;
    assert_eq!(st_disj, StatusCode::BAD_REQUEST);

    // Group w2 + col -> Trim/Extend Corner on w2 returns 409, AND Scale on grouped col returns 409
    let (st_g, bg) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/group",
        &editor_tok,
        Some(json!({ "action": "create", "name": "Locked Corner Group", "element_ids": [w2, col] })),
    )
    .await;
    assert_eq!(st_g, StatusCode::CREATED);
    let grp_id = serde_json::from_slice::<serde_json::Value>(&bg).unwrap()["group_id"].as_u64().unwrap() as u32;
    let (st_tr_grp, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": w2, "element_b_id": w1 })),
    )
    .await;
    assert_eq!(st_tr_grp, StatusCode::CONFLICT);
    let (st_sc_grp, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [col], "factor": 2.0 }))).await;
    assert_eq!(st_sc_grp, StatusCode::CONFLICT, "scaling grouped element must return 409");

    // Ungroup so col can be scaled cleanly below
    let (st_ug, _) =
        json_req(addr, Method::POST, "/api/studio/elements/group", &editor_tok, Some(json!({ "action": "ungroup", "group_id": grp_id })))
            .await;
    assert_eq!(st_ug, StatusCode::OK);

    // 3. Radial array arc (count=3, total_angle_deg=90.0 -> step=45 deg, rotate_elements=false) & MAX_COORD_M overflow -> 400
    let (st_arc, b_arc) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [col], "center_x_m": 15.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": 90.0, "rotate_elements": false })),
    )
    .await;
    assert_eq!(st_arc, StatusCode::CREATED);
    let varc: serde_json::Value = serde_json::from_slice(&b_arc).unwrap();
    assert!((varc["step_angle_deg"].as_f64().unwrap() - 45.0).abs() < 1e-4);
    let arc_copy_id = varc["created_element_ids"][0].as_u64().unwrap() as u32;
    assert!(find_opt_element(addr, &editor_tok, arc_copy_id).await.unwrap()["yaw_rad"].as_f64().unwrap().abs() < 1e-6);

    let (st_ovf, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [col], "center_x_m": -9000.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": 180.0 })),
    )
    .await;
    assert_eq!(st_ovf, StatusCode::BAD_REQUEST);

    // 4. Scale 3D (scale_z=true) + duplicate/missing/MIN_DIM_M/MAX_DIM_M guards -> 400
    let (st_s3d, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/scale",
        &editor_tok,
        Some(json!({ "element_ids": [col], "factor": 2.0, "scale_z": true })),
    )
    .await;
    assert_eq!(st_s3d, StatusCode::OK);
    let ec = find_opt_element(addr, &editor_tok, col).await.unwrap();
    assert!((ec["bbox_max_m"][0].as_f64().unwrap() - ec["bbox_min_m"][0].as_f64().unwrap() - 1.0).abs() < 1e-4);
    assert!((ec["bbox_max_m"][1].as_f64().unwrap() - ec["bbox_min_m"][1].as_f64().unwrap() - 1.0).abs() < 1e-4);
    assert!((ec["bbox_max_m"][2].as_f64().unwrap() - ec["bbox_min_m"][2].as_f64().unwrap() - 6.0).abs() < 1e-4);

    // MIN_DIM_M guard (0.05m element * 0.1 = 0.005m < MIN_DIM_M 0.01m -> 400)
    let (st_thin, bthin) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 30.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 2.0, "width_y_m": 0.05, "height_z_m": 2.0 })),
    )
    .await;
    assert_eq!(st_thin, StatusCode::CREATED);
    let thin_id = serde_json::from_slice::<serde_json::Value>(&bthin).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_min_dim, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [thin_id], "factor": 0.1 })))
            .await;
    assert_eq!(st_min_dim, StatusCode::BAD_REQUEST, "scaling below MIN_DIM_M must return 400");
    // MAX_DIM_M guard (10m * 10 = 100m, or 300m * 10 = 3000m > MAX_DIM_M -> 400)
    let (st_big, bbig) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 150.0, "width_y_m": 20.0, "height_z_m": 0.3 })),
    )
    .await;
    assert_eq!(st_big, StatusCode::CREATED);
    let big_id = serde_json::from_slice::<serde_json::Value>(&bbig).unwrap()["id"].as_u64().unwrap() as u32;
    let (st_max_dim, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [big_id], "factor": 10.0 })))
            .await;
    assert_eq!(st_max_dim, StatusCode::BAD_REQUEST, "scaling above MAX_DIM_M must return 400");

    let (st_sdup, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [col, col], "factor": 2.0 })))
            .await;
    assert_eq!(st_sdup, StatusCode::BAD_REQUEST);
    let (st_smiss, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [999_999], "factor": 2.0 })))
            .await;
    assert_eq!(st_smiss, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase61_yaw_rotated_trim_workset_locks_negative_angle_and_transforms_undo_redo() {
    let (_dir, addr, editor_tok, peer_tok, _viewer_tok) = spawn_phase61_studio().await;

    // 1. Yaw-rotated Trim/Extend to Corner (+45 deg & -45 deg walls) + element_transforms Undo/Redo
    // Wall A: center (0, 0), length 4.0 along X, then rotated +45 deg -> line y = x
    // Wall B: center (6, 0), length 4.0 along X, then rotated -45 deg -> line y = -x + 6
    // Intersection corner: (3.0, 3.0). Wall A extends along +u (t_a > 0); Wall B extends along -u (t_b < 0)!
    let (st_a, ba) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": -2.0, "y_m": -0.1, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED);
    let wa = serde_json::from_slice::<serde_json::Value>(&ba).unwrap()["id"].as_u64().unwrap() as u32;

    let (st_b, bb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor_tok,
        Some(json!({ "category": "Wall", "x_m": 4.0, "y_m": -0.1, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::CREATED);
    let wb = serde_json::from_slice::<serde_json::Value>(&bb).unwrap()["id"].as_u64().unwrap() as u32;

    // Rotate wa by +45 deg and wb by -45 deg (this also creates ElementTransformRecord entries!)
    let (st_ra, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [wa], "rotate_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_ra, StatusCode::OK);
    let (st_rb, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/transform",
        &editor_tok,
        Some(json!({ "element_ids": [wb], "rotate_deg": -45.0 })),
    )
    .await;
    assert_eq!(st_rb, StatusCode::OK);

    let (st_tr, b_tr) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/trim-corner",
        &editor_tok,
        Some(json!({ "element_a_id": wa, "element_b_id": wb })),
    )
    .await;
    assert_eq!(st_tr, StatusCode::OK, "yaw-rotated trim-corner failed: {}", String::from_utf8_lossy(&b_tr));
    let vtr: serde_json::Value = serde_json::from_slice(&b_tr).unwrap();
    assert!((vtr["corner_x_m"].as_f64().unwrap() - 3.0).abs() < 1e-3);
    assert!((vtr["corner_y_m"].as_f64().unwrap() - 3.0).abs() < 1e-3);
    let expected_len = 2.0 + (3.0_f64 * 3.0 + 3.0 * 3.0).sqrt();
    assert!((vtr["new_length_a_m"].as_f64().unwrap() - expected_len).abs() < 1e-3);
    assert!((vtr["new_length_b_m"].as_f64().unwrap() - expected_len).abs() < 1e-3);
    // Verify yaw_rad preserved on both walls through Trim, Undo, and Redo
    let ea = find_opt_element(addr, &editor_tok, wa).await.unwrap();
    let eb = find_opt_element(addr, &editor_tok, wb).await.unwrap();
    assert!((ea["yaw_rad"].as_f64().unwrap() - std::f64::consts::FRAC_PI_4).abs() < 1e-3);
    assert!((eb["yaw_rad"].as_f64().unwrap() + std::f64::consts::FRAC_PI_4).abs() < 1e-3);

    let (st_u1, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u1, StatusCode::OK);
    let ea_u = find_opt_element(addr, &editor_tok, wa).await.unwrap();
    assert!((ea_u["bbox_max_m"][0].as_f64().unwrap() - ea_u["bbox_min_m"][0].as_f64().unwrap() - 4.0).abs() < 1e-3);
    let (st_r1, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r1, StatusCode::OK);
    let ea_r = find_opt_element(addr, &editor_tok, wa).await.unwrap();
    assert!((ea_r["bbox_max_m"][0].as_f64().unwrap() - ea_r["bbox_min_m"][0].as_f64().unwrap() - expected_len).abs() < 1e-3);

    // 2. Peer workset lock -> 409 CONFLICT on both Radial Array and Scale
    let (st_brw, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &peer_tok,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_brw, StatusCode::OK);
    let (st_ra_ws, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [wa], "center_x_m": 0.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": 90.0 })),
    )
    .await;
    assert_eq!(st_ra_ws, StatusCode::CONFLICT, "radial-array must respect peer workset lock");
    let (st_sc_ws, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [wa], "factor": 1.2 }))).await;
    assert_eq!(st_sc_ws, StatusCode::CONFLICT, "scale must respect peer workset lock");
    let (st_rel, _) = json_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/release"),
        &peer_tok,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_rel, StatusCode::NO_CONTENT);

    // 3. Negative total_angle_deg (-90 deg clockwise) on transformed wa -> verifies ElementTransformRecord yaw_rad update + Undo/Redo
    let (st_neg, b_neg) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/radial-array",
        &editor_tok,
        Some(json!({ "element_ids": [wa], "center_x_m": 0.0, "center_y_m": 0.0, "count": 3, "total_angle_deg": -90.0, "rotate_elements": true })),
    )
    .await;
    assert_eq!(st_neg, StatusCode::CREATED);
    let vneg: serde_json::Value = serde_json::from_slice(&b_neg).unwrap();
    assert!((vneg["step_angle_deg"].as_f64().unwrap() + 45.0).abs() < 1e-4);
    let copy0_id = vneg["created_element_ids"][0].as_u64().unwrap() as u32;
    let copy0 = find_opt_element(addr, &editor_tok, copy0_id).await.unwrap();
    // +45 deg + (-45 deg) = 0 deg
    assert!(copy0["yaw_rad"].as_f64().unwrap().abs() < 1e-3, "expected rotated copy yaw 0, got {}", copy0["yaw_rad"]);

    // 4. Scale transformed element wa + Undo/Redo (exercises element_transforms update/revert)
    let (st_sc_trf, _) =
        json_req(addr, Method::POST, "/api/studio/elements/scale", &editor_tok, Some(json!({ "element_ids": [wa], "factor": 1.25 }))).await;
    assert_eq!(st_sc_trf, StatusCode::OK);
    let (st_u2, _) = json_req(addr, Method::POST, "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st_u2, StatusCode::OK);
    let (st_r2, _) = json_req(addr, Method::POST, "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st_r2, StatusCode::OK);

    // 5. MCP domain error code verification (404 / 400)
    let (st_mcp_err, b_mcp_err) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        &editor_tok,
        Some(json!({
            "jsonrpc": "2.0", "id": 999, "method": "tools/call",
            "params": { "name": "revcraft_trim_extend_corner", "arguments": { "element_a_id": wa, "element_b_id": wa } }
        })),
    )
    .await;
    assert_eq!(st_mcp_err, StatusCode::OK);
    let vm_err: serde_json::Value = serde_json::from_slice(&b_mcp_err).unwrap();
    assert_eq!(vm_err["result"]["isError"], true);
    assert_eq!(vm_err["result"]["structuredContent"]["error"]["code"], "INVALID_PARAM_VALUE");
}
