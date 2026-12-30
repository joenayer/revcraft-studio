//! Phase 72 Strict RED->GREEN TDD:
//! 1. Stairs (`ST`, `GET/POST/DELETE /api/studio/circulation/stairs`, MCP `#217 revcraft_manage_stairs`)
//! 2. Ramps (`RP`, `GET/POST/DELETE /api/studio/circulation/ramps`, MCP `#218 revcraft_manage_ramps`)
//! 3. Railings (`RL`, `GET/POST/DELETE /api/studio/circulation/railings`, MCP `#222 revcraft_manage_railings`)
//! 4. IBC/ADA compliance calculations, stair/ramp->railing cascade & locked-bound 409 guard, atomic cascade Undo/Redo,
//!    RBAC, validation bounds, DoS caps, scene reset, and MCP 222-tool parity.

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

async fn spawn_phase72_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase72.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase72-circulation-stairs-ramps-railings-tdd!".to_vec()).unwrap();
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
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 72,
        "method": method,
        "params": params
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/mcp", token, Some(payload)).await;
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (st, v)
}

#[tokio::test]
async fn phase72_stairs_crud_ibc_metrics_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase72_studio().await;

    let st_payload = json!({
        "name": "Main Lobby Stair S1",
        "stair_kind": "straight",
        "base_level_m": 0.0,
        "top_level_m": 3.2,
        "run_width_m": 1.2,
        "riser_count": 20,
        "tread_depth_m": 0.28,
        "material": "Cast-in-Place Concrete",
        "locked": false
    });
    // RBAC create 403
    let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/stairs", &viewer, Some(st_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/stairs", &reviewer, Some(st_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create IBC-compliant stair: rise=3.2, riser=0.16 <= 0.178, tread=0.28 >= 0.279, width=1.2 >= 1.118
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/circulation/stairs", &alice, Some(st_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let stair_id = created["stair"]["id"].as_u64().unwrap() as u32;
    assert!((created["stair"]["total_rise_m"].as_f64().unwrap() - 3.2).abs() < 1e-6);
    assert!((created["stair"]["actual_riser_height_m"].as_f64().unwrap() - 0.16).abs() < 1e-6);
    assert!((created["stair"]["total_run_length_m"].as_f64().unwrap() - (19.0 * 0.28)).abs() < 1e-6);
    assert!((created["stair"]["blondel_2r_plus_t_m"].as_f64().unwrap() - (0.32 + 0.28)).abs() < 1e-6);
    assert_eq!(created["stair"]["code_compliant"], true);

    // RBAC delete 403
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{stair_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{stair_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete -> double-delete 404 -> Undo restores -> Redo removes -> Undo restores
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{stair_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{stair_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/circulation/stairs", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_stairs"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/circulation/stairs", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_stairs"], 0);

    // Locked stair -> 409
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/stairs",
        &alice,
        Some(json!({
            "name": "Locked Fire Stair",
            "stair_kind": "u_shaped",
            "base_level_m": 0.0,
            "top_level_m": 4.0,
            "run_width_m": 1.0,
            "riser_count": 20,
            "tread_depth_m": 0.25,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(locked_v["stair"]["code_compliant"], false);
    let locked_id = locked_v["stair"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Validation boundaries
    for bad in [
        json!({"name": "BadKind", "stair_kind": "escalator", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28}),
        json!({"name": "Flat", "stair_kind": "straight", "base_level_m": 3.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28}),
        json!({"name": "OneRiser", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 1, "tread_depth_m": 0.28}),
        json!({"name": "Extra", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/stairs", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase72_ramps_crud_ada_metrics_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase72_studio().await;

    let rp_payload = json!({
        "name": "Entry ADA Ramp R1",
        "ramp_kind": "straight",
        "base_level_m": 0.0,
        "top_level_m": 0.6,
        "run_length_m": 7.2,
        "width_m": 1.2,
        "material": "Brushed Concrete",
        "locked": false
    });
    // RBAC create 403
    let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/ramps", &viewer, Some(rp_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/ramps", &reviewer, Some(rp_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create ADA-compliant ramp: rise=0.6 <= 0.762, slope_ratio = 7.2/0.6 = 12.0 >= 12.0, width=1.2 >= 0.914
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/circulation/ramps", &alice, Some(rp_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let ramp_id = created["ramp"]["id"].as_u64().unwrap() as u32;
    assert!((created["ramp"]["slope_ratio"].as_f64().unwrap() - 12.0).abs() < 1e-6);
    assert!((created["ramp"]["slope_percent"].as_f64().unwrap() - (0.6 / 7.2 * 100.0)).abs() < 1e-5);
    assert_eq!(created["ramp"]["ada_compliant"], true);

    // RBAC delete 403
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{ramp_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{ramp_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete -> 404 -> Undo -> Redo
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{ramp_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{ramp_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/circulation/ramps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_ramps"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/circulation/ramps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_ramps"], 0);

    // Steep locked ramp -> ada_compliant false, 409 on delete
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/ramps",
        &alice,
        Some(json!({
            "name": "Loading Dock Ramp",
            "ramp_kind": "switchback",
            "base_level_m": 0.0,
            "top_level_m": 1.2,
            "run_length_m": 8.0,
            "width_m": 2.4,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["ramp"]["ada_compliant"], false);
    let locked_id = v["ramp"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Validation boundaries
    for bad in [
        json!({"name": "BadKind", "ramp_kind": "spiral", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2}),
        json!({"name": "ZeroRise", "ramp_kind": "straight", "base_level_m": 1.0, "top_level_m": 1.0, "run_length_m": 7.2, "width_m": 1.2}),
        json!({"name": "Narrow", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 0.4}),
        json!({"name": "Extra", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/ramps", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase72_railings_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase72_studio().await;

    // Create parent stair & parent ramp
    let (st, sb) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/stairs",
        &alice,
        Some(json!({"name": "Stair P1", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let stair_id = serde_json::from_slice::<Value>(&sb).unwrap()["stair"]["id"].as_u64().unwrap() as u32;

    let (st, rb) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/ramps",
        &alice,
        Some(json!({"name": "Ramp P1", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.5, "run_length_m": 6.0, "width_m": 1.2})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ramp_id = serde_json::from_slice::<Value>(&rb).unwrap()["ramp"]["id"].as_u64().unwrap() as u32;

    // Missing host_stair_id / host_ramp_id -> 404; both set -> 400
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "MissingStair", "host_stair_id": 999999, "railing_kind": "guardrail", "height_m": 1.1, "length_m": 5.0, "post_spacing_m": 1.25})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "MissingRamp", "host_ramp_id": 999999, "railing_kind": "handrail", "height_m": 0.9, "length_m": 6.0, "post_spacing_m": 1.5})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "BothHosts", "host_stair_id": stair_id, "host_ramp_id": ramp_id, "railing_kind": "guardrail", "height_m": 1.1, "length_m": 5.0, "post_spacing_m": 1.25})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // RBAC create 403
    let rl_payload = json!({
        "name": "Stair Glass Guardrail",
        "host_stair_id": stair_id,
        "railing_kind": "glass_balustrade",
        "height_m": 1.1,
        "length_m": 5.0,
        "post_spacing_m": 1.25,
        "material": "Tempered Glass + Stainless",
        "locked": false
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/railings", &viewer, Some(rl_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/railings", &reviewer, Some(rl_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create stair-bound unlocked railing: post_count = ceil(5.0 / 1.25) + 1 = 5
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/circulation/railings", &alice, Some(rl_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let rl_id = created["railing"]["id"].as_u64().unwrap() as u32;
    assert_eq!(created["railing"]["post_count"], 5);
    assert_eq!(created["railing"]["ibc_guard_compliant"], true);

    // RBAC delete 403
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/railings/{rl_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/railings/{rl_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Deleting parent stair cascades unlocked railing; Undo atomically restores BOTH stair & railing; Redo re-applies cascade
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{stair_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_railings"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bs) = json_req(addr, Method::GET, "/api/studio/circulation/stairs", &alice, None).await;
    let (_, br) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bs).unwrap()["total_stairs"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&br).unwrap()["total_railings"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, br) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&br).unwrap()["total_railings"], 0);

    // Locked railing bound to parent ramp -> parent ramp delete returns 409 (both ramp & railing stay intact)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({
            "name": "Locked Ramp Handrail",
            "host_ramp_id": ramp_id,
            "railing_kind": "handrail",
            "height_m": 0.9,
            "length_m": 6.0,
            "post_spacing_m": 1.5,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_rl_id = serde_json::from_slice::<Value>(&bytes).unwrap()["railing"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/railings/{locked_rl_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{ramp_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT, "deleting ramp with locked bound railing must return 409");
    let (_, rp_intact) = json_req(addr, Method::GET, "/api/studio/circulation/ramps", &alice, None).await;
    let (_, rl_intact) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&rp_intact).unwrap()["total_ramps"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&rl_intact).unwrap()["total_railings"], 1);

    // Ramp-hosted unlocked railing cascade delete + atomic Undo/Redo (exercises delete_ramp_inner + RampsChanged)
    let (st, b_rp2) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/ramps",
        &alice,
        Some(json!({"name": "Cascade Ramp R2", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ramp2_id = serde_json::from_slice::<Value>(&b_rp2).unwrap()["ramp"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "Ramp2 Unlocked Rail", "host_ramp_id": ramp2_id, "railing_kind": "guardrail", "height_m": 1.1, "length_m": 7.2, "post_spacing_m": 1.2})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/ramps/{ramp2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, rl_after_rp_del) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&rl_after_rp_del).unwrap()["total_railings"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, rp_after_undo) = json_req(addr, Method::GET, "/api/studio/circulation/ramps", &alice, None).await;
    let (_, rl_after_undo) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&rp_after_undo).unwrap()["total_ramps"], 2);
    assert_eq!(serde_json::from_slice::<Value>(&rl_after_undo).unwrap()["total_railings"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, rl_after_redo) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&rl_after_redo).unwrap()["total_railings"], 1);

    // Locked railing bound to parent stair -> parent stair delete returns 409 (exercises delete_stair_inner guard)
    let (st, b_st2) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/stairs",
        &alice,
        Some(json!({"name": "Guarded Stair S2", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let stair2_id = serde_json::from_slice::<Value>(&b_st2).unwrap()["stair"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "Locked Stair Guard", "host_stair_id": stair2_id, "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0, "locked": true})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/stairs/{stair2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT, "deleting stair with locked bound railing must return 409");

    // Freestanding non-compliant railing CRUD + double-delete 404 + Undo/Redo + Viewer/Reviewer REST GET 200
    let (st, b_fs) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(
            json!({"name": "Low Freestanding Rail", "railing_kind": "guardrail", "height_m": 0.9, "length_m": 3.0, "post_spacing_m": 1.0}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let fs_v: Value = serde_json::from_slice(&b_fs).unwrap();
    assert_eq!(fs_v["railing"]["ibc_guard_compliant"], false);
    let fs_id = fs_v["railing"]["id"].as_u64().unwrap() as u32;
    for tok in [&viewer, &reviewer] {
        for path in ["/api/studio/circulation/stairs", "/api/studio/circulation/ramps", "/api/studio/circulation/railings"] {
            let (st, _) = json_req(addr, Method::GET, path, tok, None).await;
            assert_eq!(st, StatusCode::OK, "read-only GET {path} must succeed");
        }
    }
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/railings/{fs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/circulation/railings/{fs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    // Validation boundaries
    for bad in [
        json!({"name": "BadKind", "railing_kind": "rope", "height_m": 1.1, "length_m": 5.0, "post_spacing_m": 1.25}),
        json!({"name": "TooLow", "railing_kind": "guardrail", "height_m": 0.3, "length_m": 5.0, "post_spacing_m": 1.25}),
        json!({"name": "Extra", "railing_kind": "guardrail", "height_m": 1.1, "length_m": 5.0, "post_spacing_m": 1.25, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/circulation/railings", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase72_dos_caps_and_scene_reset() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase72_studio().await;

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/circulation/stairs",
            &alice,
            Some(json!({"name": format!("ST-{i}"), "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "stair #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/stairs",
        &alice,
        Some(json!({"name": "ST-overflow", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/circulation/ramps",
            &alice,
            Some(json!({"name": format!("RP-{i}"), "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "ramp #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/ramps",
        &alice,
        Some(json!({"name": "RP-overflow", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/circulation/railings",
            &alice,
            Some(json!({"name": format!("RL-{i}"), "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "railing #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "RL-overflow", "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b1) = json_req(addr, Method::GET, "/api/studio/circulation/stairs", &alice, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/circulation/ramps", &alice, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/circulation/railings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_stairs"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_ramps"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_railings"], 0);

    // Verify ID counters reset back to 1 across all three collections
    let (st, b_st_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/stairs",
        &alice,
        Some(json!({"name": "ST-reset-1", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_st_new).unwrap()["stair"]["id"], 1);

    let (st, b_rp_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/ramps",
        &alice,
        Some(json!({"name": "RP-reset-1", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_rp_new).unwrap()["ramp"]["id"], 1);

    let (st, b_rl_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/circulation/railings",
        &alice,
        Some(json!({"name": "RL-reset-1", "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_rl_new).unwrap()["railing"]["id"], 1);
}

#[tokio::test]
async fn phase72_mcp_219_tools_parity_rbac_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase72_studio().await;

    let (st, resp) = mcp_call(addr, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 354, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_manage_stairs", "revcraft_manage_ramps", "revcraft_manage_railings"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // Viewer/Reviewer list OK, create denied
    for role_tok in [&viewer, &reviewer] {
        for tool in ["revcraft_manage_stairs", "revcraft_manage_ramps", "revcraft_manage_railings"] {
            let (st, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], false, "list must succeed for {tool}: {r}");
        }
        for (tool, args) in [
            (
                "revcraft_manage_stairs",
                json!({"action": "create", "name": "Denied", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28}),
            ),
            (
                "revcraft_manage_ramps",
                json!({"action": "create", "name": "Denied", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2}),
            ),
            (
                "revcraft_manage_railings",
                json!({"action": "create", "name": "Denied", "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0}),
            ),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true);
        }
    }

    // Editor creates locked items via MCP and verifies locked 409 parity across all 3 tools
    let (_, r_st) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_stairs", "arguments": {"action": "create", "name": "MCP Locked Stair", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28, "locked": true}}),
    )
    .await;
    assert_eq!(r_st["result"]["isError"], false);
    let st_id = r_st["result"]["structuredContent"]["stair"]["id"].as_u64().unwrap() as u32;
    let (_, r_st_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_stairs", "arguments": {"action": "delete", "stair_id": st_id}}),
    )
    .await;
    assert_eq!(r_st_lock["result"]["isError"], true);
    assert!(r_st_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_rp) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_ramps", "arguments": {"action": "create", "name": "MCP Locked Ramp", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2, "locked": true}}),
    )
    .await;
    assert_eq!(r_rp["result"]["isError"], false);
    let rp_id = r_rp["result"]["structuredContent"]["ramp"]["id"].as_u64().unwrap() as u32;
    let (_, r_rp_lock) =
        mcp_call(addr, &alice, "tools/call", json!({"name": "revcraft_manage_ramps", "arguments": {"action": "delete", "ramp_id": rp_id}}))
            .await;
    assert_eq!(r_rp_lock["result"]["isError"], true);
    assert!(r_rp_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_rl) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_railings", "arguments": {"action": "create", "name": "MCP Locked Railing", "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0, "locked": true}}),
    )
    .await;
    assert_eq!(r_rl["result"]["isError"], false);
    let rl_id = r_rl["result"]["structuredContent"]["railing"]["id"].as_u64().unwrap() as u32;
    let (_, r_rl_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_railings", "arguments": {"action": "delete", "railing_id": rl_id}}),
    )
    .await;
    assert_eq!(r_rl_lock["result"]["isError"], true);
    assert!(r_rl_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    // Viewer/Reviewer MCP delete RBAC denial (403 -> isError: true) across all 3 tools
    for role_tok in [&viewer, &reviewer] {
        for (tool, args) in [
            ("revcraft_manage_stairs", json!({"action": "delete", "stair_id": st_id})),
            ("revcraft_manage_ramps", json!({"action": "delete", "ramp_id": rp_id})),
            ("revcraft_manage_railings", json!({"action": "delete", "railing_id": rl_id})),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true, "{tool} delete must be denied for non-editor");
        }
    }

    // MCP error contracts: unsupported action, missing delete ID, nonexistent ID (404), unknown fields
    for (tool, id_field) in
        [("revcraft_manage_stairs", "stair_id"), ("revcraft_manage_ramps", "ramp_id"), ("revcraft_manage_railings", "railing_id")]
    {
        for bad_args in [
            json!({"action": "bogus"}),
            json!({"action": "delete"}),
            json!({"action": "delete", id_field: 999_999}),
            json!({"action": "list", "bogus_field": 1}),
        ] {
            let (_, r) = mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": bad_args})).await;
            assert_eq!(r["result"]["isError"], true, "{tool} bad args {bad_args} must error");
        }
    }

    // Unlocked MCP create + delete happy path across all 3 tools
    for (tool, create_args, id_key, id_field) in [
        (
            "revcraft_manage_stairs",
            json!({"action": "create", "name": "MCP Unlocked ST", "stair_kind": "straight", "base_level_m": 0.0, "top_level_m": 3.0, "run_width_m": 1.2, "riser_count": 18, "tread_depth_m": 0.28}),
            "stair",
            "stair_id",
        ),
        (
            "revcraft_manage_ramps",
            json!({"action": "create", "name": "MCP Unlocked RP", "ramp_kind": "straight", "base_level_m": 0.0, "top_level_m": 0.6, "run_length_m": 7.2, "width_m": 1.2}),
            "ramp",
            "ramp_id",
        ),
        (
            "revcraft_manage_railings",
            json!({"action": "create", "name": "MCP Unlocked RL", "railing_kind": "guardrail", "height_m": 1.1, "length_m": 4.0, "post_spacing_m": 1.0}),
            "railing",
            "railing_id",
        ),
    ] {
        let (_, r_c) = mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert_eq!(r_c["result"]["isError"], false, "{tool} create failed: {r_c}");
        let created_id = r_c["result"]["structuredContent"][id_key]["id"].as_u64().unwrap() as u32;
        let (_, r_d) =
            mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": {"action": "delete", id_field: created_id}})).await;
        assert_eq!(r_d["result"]["isError"], false, "{tool} unlocked delete failed: {r_d}");
    }
}
