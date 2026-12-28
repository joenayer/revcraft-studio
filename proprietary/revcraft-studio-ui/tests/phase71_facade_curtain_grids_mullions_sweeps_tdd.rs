#![forbid(unsafe_code)]
//! Phase 71 Strict RED->GREEN TDD:
//! 1. Curtain Grids (`CG`, `GET/POST/DELETE /api/studio/facade/curtain-grids`, MCP `#214 revcraft_manage_curtain_grids`)
//! 2. Curtain Mullions (`CM`, `GET/POST/DELETE /api/studio/facade/mullions`, MCP `#215 revcraft_manage_curtain_mullions`)
//! 3. Wall Sweeps & Reveals (`WS`, `GET/POST/DELETE /api/studio/facade/wall-sweeps`, MCP `#216 revcraft_manage_wall_sweeps`)
//! 4. Host & grid cascade pruning, Undo/Redo symmetry, locked 409 guard, validation bounds, DoS caps, scene reset, and MCP 216-tool parity.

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

async fn spawn_phase71_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase71.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase71-facade-curtain-grids-mullions-sweeps-tdd!".to_vec()).unwrap();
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
        "id": 71,
        "method": method,
        "params": params
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/mcp", token, Some(payload)).await;
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (st, v)
}

async fn first_placed_element_id(addr: SocketAddr, token: &str) -> u32 {
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/scene", token, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene: Value = serde_json::from_slice(&bytes).unwrap();
    scene["elements"][0]["id"].as_u64().expect("showcase scene should contain at least one element") as u32
}

#[tokio::test]
async fn phase71_curtain_grids_crud_rbac_host_pruning_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase71_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // Missing host element -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/curtain-grids",
        &alice,
        Some(json!({
            "name": "Orphan Grid",
            "host_element_id": 999999,
            "axis": "vertical",
            "offset_m": 1.2,
            "span_start_m": 0.0,
            "span_end_m": 3.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // RBAC: Viewer & Reviewer cannot create
    let cg_payload = json!({
        "name": "North Facade Grid V1",
        "host_element_id": host_id,
        "axis": "vertical",
        "offset_m": 1.5,
        "span_start_m": 0.0,
        "span_end_m": 3.6,
        "locked": false
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/curtain-grids", &viewer, Some(cg_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/curtain-grids", &reviewer, Some(cg_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create curtain grid
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/facade/curtain-grids", &alice, Some(cg_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let cg_id = created["curtain_grid"]["id"].as_u64().unwrap() as u32;
    assert_eq!(created["curtain_grid"]["host_element_id"], host_id);
    assert_eq!(created["curtain_grid"]["axis"], "vertical");
    assert!((created["curtain_grid"]["segment_length_m"].as_f64().unwrap() - 3.6).abs() < 1e-6);

    // RBAC: Viewer & Reviewer cannot delete
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{cg_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{cg_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete -> Double-delete 404 -> Undo -> Redo -> Undo
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{cg_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{cg_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_grids"], 1);

    // Locked grid -> 409 on direct delete
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/curtain-grids",
        &alice,
        Some(json!({
            "name": "Locked Transom Grid",
            "host_element_id": host_id,
            "axis": "horizontal",
            "offset_m": 2.4,
            "span_start_m": 0.0,
            "span_end_m": 6.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_cg_id = serde_json::from_slice::<Value>(&bytes).unwrap()["curtain_grid"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{locked_cg_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Deleting host element prunes all curtain grids hosted on it; Undo -> Redo preserves non-dangling state
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{host_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_grids"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_grids"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    // Validation boundaries: bad axis, span_end <= span_start, offset < 0.05, unknown field
    for bad in [
        json!({"name": "BadAxis", "host_element_id": host_id, "axis": "diagonal", "offset_m": 1.0, "span_start_m": 0.0, "span_end_m": 2.0}),
        json!({"name": "BadSpan", "host_element_id": host_id, "axis": "vertical", "offset_m": 1.0, "span_start_m": 2.0, "span_end_m": 2.0}),
        json!({"name": "TinyOffset", "host_element_id": host_id, "axis": "vertical", "offset_m": 0.01, "span_start_m": 0.0, "span_end_m": 2.0}),
        json!({"name": "Extra", "host_element_id": host_id, "axis": "vertical", "offset_m": 1.0, "span_start_m": 0.0, "span_end_m": 2.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/curtain-grids", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

async fn first_two_placed_element_ids(addr: SocketAddr, token: &str) -> (u32, u32) {
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/scene", token, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene: Value = serde_json::from_slice(&bytes).unwrap();
    let elems = scene["elements"].as_array().expect("showcase scene should contain elements");
    assert!(elems.len() >= 2, "showcase scene should contain at least two placed elements");
    (elems[0]["id"].as_u64().unwrap() as u32, elems[1]["id"].as_u64().unwrap() as u32)
}

#[tokio::test]
async fn phase71_curtain_mullions_crud_grid_cascade_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase71_studio().await;
    let (host_id, host_id_2) = first_two_placed_element_ids(addr, &alice).await;

    // Create a parent curtain grid first
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/curtain-grids",
        &alice,
        Some(json!({
            "name": "Grid G1",
            "host_element_id": host_id,
            "axis": "vertical",
            "offset_m": 1.2,
            "span_start_m": 0.0,
            "span_end_m": 3.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let grid_id = serde_json::from_slice::<Value>(&bytes).unwrap()["curtain_grid"]["id"].as_u64().unwrap() as u32;

    // Missing host -> 404; missing grid_id -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/mullions",
        &alice,
        Some(json!({"name": "Orphan M", "host_element_id": 999999, "width_m": 0.05, "depth_m": 0.15, "length_m": 3.0})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/mullions",
        &alice,
        Some(
            json!({"name": "BadGrid M", "host_element_id": host_id, "grid_id": 888888, "width_m": 0.05, "depth_m": 0.15, "length_m": 3.0}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Cross-host grid_id mismatch (mullion on Host B referencing valid grid_id on Host A) -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/mullions",
        &alice,
        Some(
            json!({"name": "CrossHost M", "host_element_id": host_id_2, "grid_id": grid_id, "width_m": 0.05, "depth_m": 0.15, "length_m": 3.0}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // RBAC denial
    let m_payload = json!({
        "name": "50x150 Rect Mullion",
        "host_element_id": host_id,
        "grid_id": grid_id,
        "profile_kind": "rectangular",
        "width_m": 0.05,
        "depth_m": 0.15,
        "length_m": 3.0,
        "material": "Dark Bronze Aluminum",
        "locked": false
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/mullions", &viewer, Some(m_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/mullions", &reviewer, Some(m_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create rectangular mullion (section_area = 0.0075 m2, volume = 0.0225 m3)
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/facade/mullions", &alice, Some(m_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let m_id = created["curtain_mullion"]["id"].as_u64().unwrap() as u32;
    assert!((created["curtain_mullion"]["section_area_m2"].as_f64().unwrap() - 0.0075).abs() < 1e-6);
    assert!((created["curtain_mullion"]["volume_m3"].as_f64().unwrap() - 0.0225).abs() < 1e-6);

    // RBAC delete 403
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/mullions/{m_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/mullions/{m_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete -> Double-delete 404 -> Undo restores mullion
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/mullions/{m_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/mullions/{m_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    // Deleting parent curtain grid prunes unlocked bound mullions; Undo atomically restores BOTH grid and pruned mullion; Redo re-applies cascade
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{grid_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_mullions"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, cg_undo) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    let (_, cm_undo) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&cg_undo).unwrap()["total_curtain_grids"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&cm_undo).unwrap()["total_curtain_mullions"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, cg_redo) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    let (_, cm_redo) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&cg_redo).unwrap()["total_curtain_grids"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&cm_redo).unwrap()["total_curtain_mullions"], 0);

    // Parent curtain grid with a LOCKED bound mullion -> 409 Conflict (grid and mullion stay intact)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/curtain-grids",
        &alice,
        Some(json!({
            "name": "Grid With Locked Mullion",
            "host_element_id": host_id,
            "axis": "horizontal",
            "offset_m": 1.8,
            "span_start_m": 0.0,
            "span_end_m": 3.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let guarded_grid_id = serde_json::from_slice::<Value>(&bytes).unwrap()["curtain_grid"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/mullions",
        &alice,
        Some(json!({
            "name": "Locked Bound Mullion",
            "host_element_id": host_id,
            "grid_id": guarded_grid_id,
            "profile_kind": "rectangular",
            "width_m": 0.05,
            "depth_m": 0.15,
            "length_m": 3.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/curtain-grids/{guarded_grid_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT, "deleting parent grid with locked bound mullion must return 409");
    let (_, cg_intact) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    let (_, cm_intact) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&cg_intact).unwrap()["total_curtain_grids"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&cm_intact).unwrap()["total_curtain_mullions"], 1);

    // Create a standalone locked mullion on host -> 409 on direct delete; pruned when host deleted; host-delete Undo -> Redo stays non-dangling
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/mullions",
        &alice,
        Some(json!({
            "name": "Locked Corner Mullion",
            "host_element_id": host_id,
            "profile_kind": "circular",
            "width_m": 0.1,
            "depth_m": 0.1,
            "length_m": 3.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_m_id = serde_json::from_slice::<Value>(&bytes).unwrap()["curtain_mullion"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/mullions/{locked_m_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{host_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_mullions"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_mullions"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_curtain_mullions"], 0);

    // Validation boundaries
    for bad in [
        json!({"name": "BadProfile", "host_element_id": host_id, "profile_kind": "hex", "width_m": 0.05, "depth_m": 0.1, "length_m": 2.0}),
        json!({"name": "Thin", "host_element_id": host_id, "width_m": 0.001, "depth_m": 0.1, "length_m": 2.0}),
        json!({"name": "HugeDepth", "host_element_id": host_id, "width_m": 0.05, "depth_m": 3.0, "length_m": 2.0}),
        json!({"name": "Extra", "host_element_id": host_id, "width_m": 0.05, "depth_m": 0.1, "length_m": 2.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/mullions", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase71_wall_sweeps_and_reveals_crud_host_pruning_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase71_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // Missing host -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/wall-sweeps",
        &alice,
        Some(json!({
            "name": "Orphan Cornice",
            "host_element_id": 999999,
            "sweep_kind": "sweep",
            "width_m": 0.15,
            "depth_m": 0.2,
            "length_m": 6.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // RBAC denial
    let ws_payload = json!({
        "name": "Parapet Cornice Sweep",
        "host_element_id": host_id,
        "sweep_kind": "sweep",
        "orientation": "horizontal",
        "profile_name": "Cornice 150x200",
        "elevation_offset_m": 3.2,
        "width_m": 0.15,
        "depth_m": 0.2,
        "length_m": 6.0,
        "material": "Precast Concrete",
        "locked": false
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/wall-sweeps", &viewer, Some(ws_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/wall-sweeps", &reviewer, Some(ws_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create wall sweep (volume = 0.15 * 0.2 * 6.0 = 0.18 m3, is_subtractive = false)
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/facade/wall-sweeps", &alice, Some(ws_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let ws_id = created["wall_sweep"]["id"].as_u64().unwrap() as u32;
    assert_eq!(created["wall_sweep"]["is_subtractive"], false);
    assert!((created["wall_sweep"]["volume_m3"].as_f64().unwrap() - 0.18).abs() < 1e-6);

    // Create locked reveal (is_subtractive = true)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/wall-sweeps",
        &alice,
        Some(json!({
            "name": "Shadow Gap Reveal",
            "host_element_id": host_id,
            "sweep_kind": "reveal",
            "orientation": "horizontal",
            "profile_name": "Reveal 20x20",
            "elevation_offset_m": 0.15,
            "width_m": 0.02,
            "depth_m": 0.02,
            "length_m": 6.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rev_json: Value = serde_json::from_slice(&bytes).unwrap();
    let rev_id = rev_json["wall_sweep"]["id"].as_u64().unwrap() as u32;
    assert_eq!(rev_json["wall_sweep"]["is_subtractive"], true);

    // Locked reveal -> 409; RBAC delete 403 on unlocked sweep
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/wall-sweeps/{rev_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/wall-sweeps/{ws_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/wall-sweeps/{ws_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete unlocked -> Double-delete 404 -> Undo -> Redo
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/wall-sweeps/{ws_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/facade/wall-sweeps/{ws_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/wall-sweeps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_wall_sweeps"], 2);

    // Deleting host prunes both sweep & reveal; host-delete Undo -> Redo keeps non-dangling state
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{host_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/wall-sweeps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_wall_sweeps"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/wall-sweeps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_wall_sweeps"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/facade/wall-sweeps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_wall_sweeps"], 0);

    // Validation boundaries
    for bad in [
        json!({"name": "BadKind", "host_element_id": host_id, "sweep_kind": "mold", "width_m": 0.1, "depth_m": 0.1, "length_m": 2.0}),
        json!({"name": "BadOrient", "host_element_id": host_id, "sweep_kind": "sweep", "orientation": "skew", "width_m": 0.1, "depth_m": 0.1, "length_m": 2.0}),
        json!({"name": "TinyW", "host_element_id": host_id, "sweep_kind": "sweep", "width_m": 0.001, "depth_m": 0.1, "length_m": 2.0}),
        json!({"name": "Extra", "host_element_id": host_id, "sweep_kind": "sweep", "width_m": 0.1, "depth_m": 0.1, "length_m": 2.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/facade/wall-sweeps", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase71_dos_caps_and_scene_reset() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase71_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/facade/curtain-grids",
            &alice,
            Some(json!({
                "name": format!("CG-{i}"),
                "host_element_id": host_id,
                "axis": "vertical",
                "offset_m": 0.5,
                "span_start_m": 0.0,
                "span_end_m": 3.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "curtain grid #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/curtain-grids",
        &alice,
        Some(json!({"name": "CG-overflow", "host_element_id": host_id, "axis": "vertical", "offset_m": 0.5, "span_start_m": 0.0, "span_end_m": 3.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "513th curtain grid must be rejected");

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/facade/mullions",
            &alice,
            Some(json!({"name": format!("CM-{i}"), "host_element_id": host_id, "width_m": 0.05, "depth_m": 0.12, "length_m": 3.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "mullion #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/mullions",
        &alice,
        Some(json!({"name": "CM-overflow", "host_element_id": host_id, "width_m": 0.05, "depth_m": 0.12, "length_m": 3.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "513th mullion must be rejected");

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/facade/wall-sweeps",
            &alice,
            Some(json!({"name": format!("WS-{i}"), "host_element_id": host_id, "sweep_kind": "sweep", "width_m": 0.1, "depth_m": 0.1, "length_m": 4.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "wall sweep #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/facade/wall-sweeps",
        &alice,
        Some(json!({"name": "WS-overflow", "host_element_id": host_id, "sweep_kind": "sweep", "width_m": 0.1, "depth_m": 0.1, "length_m": 4.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "513th wall sweep must be rejected");

    // Scene reset clears all 3 collections
    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b1) = json_req(addr, Method::GET, "/api/studio/facade/curtain-grids", &alice, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/facade/mullions", &alice, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/facade/wall-sweeps", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_curtain_grids"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_curtain_mullions"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_wall_sweeps"], 0);
}

#[tokio::test]
async fn phase71_mcp_216_tools_parity_rbac_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase71_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // 1. tools/list has exactly 216 tools including all 3 Phase 71 tools
    let (st, resp) = mcp_call(addr, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 216, "expected 216 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_manage_curtain_grids", "revcraft_manage_curtain_mullions", "revcraft_manage_wall_sweeps"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // 2. Viewer/Reviewer can list, denied on create
    for role_tok in [&viewer, &reviewer] {
        let (st, r) =
            mcp_call(addr, role_tok, "tools/call", json!({"name": "revcraft_manage_curtain_grids", "arguments": {"action": "list"}})).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], false, "list must succeed: {r}");

        for (tool, args) in [
            (
                "revcraft_manage_curtain_grids",
                json!({"action": "create", "name": "Denied", "host_element_id": host_id, "axis": "vertical", "offset_m": 1.0, "span_start_m": 0.0, "span_end_m": 3.0}),
            ),
            (
                "revcraft_manage_curtain_mullions",
                json!({"action": "create", "name": "Denied", "host_element_id": host_id, "width_m": 0.05, "depth_m": 0.15, "length_m": 3.0}),
            ),
            (
                "revcraft_manage_wall_sweeps",
                json!({"action": "create", "name": "Denied", "host_element_id": host_id, "sweep_kind": "sweep", "width_m": 0.1, "depth_m": 0.1, "length_m": 4.0}),
            ),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true, "expected MCP RBAC error for {tool} create: {r}");
        }
    }

    // 3. Editor creates locked & unlocked items via MCP
    let (_, r_cg) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_curtain_grids",
            "arguments": {"action": "create", "name": "MCP Grid", "host_element_id": host_id, "axis": "vertical", "offset_m": 1.2, "span_start_m": 0.0, "span_end_m": 3.0, "locked": true}
        }),
    )
    .await;
    assert_eq!(r_cg["result"]["isError"], false, "unexpected error: {r_cg}");
    let cg_id = r_cg["result"]["structuredContent"]["curtain_grid"]["id"].as_u64().unwrap() as u32;

    let (_, r_cm) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_curtain_mullions",
            "arguments": {"action": "create", "name": "MCP Mullion", "host_element_id": host_id, "grid_id": cg_id, "width_m": 0.05, "depth_m": 0.15, "length_m": 3.0, "locked": false}
        }),
    )
    .await;
    assert_eq!(r_cm["result"]["isError"], false, "unexpected error: {r_cm}");
    let cm_id = r_cm["result"]["structuredContent"]["curtain_mullion"]["id"].as_u64().unwrap() as u32;

    let (_, r_ws) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_wall_sweeps",
            "arguments": {"action": "create", "name": "MCP Sweep", "host_element_id": host_id, "sweep_kind": "reveal", "width_m": 0.02, "depth_m": 0.02, "length_m": 5.0, "locked": false}
        }),
    )
    .await;
    assert_eq!(r_ws["result"]["isError"], false, "unexpected error: {r_ws}");
    let ws_id = r_ws["result"]["structuredContent"]["wall_sweep"]["id"].as_u64().unwrap() as u32;

    // 4. Viewer/Reviewer denied on MCP delete
    for role_tok in [&viewer, &reviewer] {
        for (tool, args) in [
            ("revcraft_manage_curtain_grids", json!({"action": "delete", "curtain_grid_id": cg_id})),
            ("revcraft_manage_curtain_mullions", json!({"action": "delete", "mullion_id": cm_id})),
            ("revcraft_manage_wall_sweeps", json!({"action": "delete", "wall_sweep_id": ws_id})),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true, "expected MCP delete RBAC error for {tool}: {r}");
        }
    }

    // 5. MCP locked 409 (CG, CM, and WS), missing 404, missing arg 400
    let (_, r_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_curtain_grids", "arguments": {"action": "delete", "curtain_grid_id": cg_id}}),
    )
    .await;
    assert_eq!(r_lock["result"]["isError"], true);
    assert!(r_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_cm_locked_create) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_curtain_mullions",
            "arguments": {"action": "create", "name": "MCP Locked Mullion", "host_element_id": host_id, "width_m": 0.05, "depth_m": 0.15, "length_m": 3.0, "locked": true}
        }),
    )
    .await;
    assert_eq!(r_cm_locked_create["result"]["isError"], false);
    let locked_cm_id = r_cm_locked_create["result"]["structuredContent"]["curtain_mullion"]["id"].as_u64().unwrap() as u32;
    let (_, r_cm_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_curtain_mullions", "arguments": {"action": "delete", "mullion_id": locked_cm_id}}),
    )
    .await;
    assert_eq!(r_cm_lock["result"]["isError"], true);
    assert!(r_cm_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_ws_locked_create) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_wall_sweeps",
            "arguments": {"action": "create", "name": "MCP Locked Sweep", "host_element_id": host_id, "sweep_kind": "sweep", "width_m": 0.1, "depth_m": 0.1, "length_m": 4.0, "locked": true}
        }),
    )
    .await;
    assert_eq!(r_ws_locked_create["result"]["isError"], false);
    let locked_ws_id = r_ws_locked_create["result"]["structuredContent"]["wall_sweep"]["id"].as_u64().unwrap() as u32;
    let (_, r_ws_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_wall_sweeps", "arguments": {"action": "delete", "wall_sweep_id": locked_ws_id}}),
    )
    .await;
    assert_eq!(r_ws_lock["result"]["isError"], true);
    assert!(r_ws_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_404) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_curtain_mullions", "arguments": {"action": "delete", "mullion_id": 999999}}),
    )
    .await;
    assert_eq!(r_404["result"]["isError"], true);

    let (_, r_arg) =
        mcp_call(addr, &alice, "tools/call", json!({"name": "revcraft_manage_wall_sweeps", "arguments": {"action": "delete"}})).await;
    assert_eq!(r_arg["result"]["isError"], true);

    // 6. Editor deletes unlocked mullion & wall sweep via MCP
    let (_, r_del_cm) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_curtain_mullions", "arguments": {"action": "delete", "mullion_id": cm_id}}),
    )
    .await;
    assert_eq!(r_del_cm["result"]["isError"], false, "unexpected CM delete error: {r_del_cm}");
    assert_eq!(r_del_cm["result"]["structuredContent"]["deleted_mullion_id"], cm_id);

    let (_, r_del_ws) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_wall_sweeps", "arguments": {"action": "delete", "wall_sweep_id": ws_id}}),
    )
    .await;
    assert_eq!(r_del_ws["result"]["isError"], false, "unexpected WS delete error: {r_del_ws}");
    assert_eq!(r_del_ws["result"]["structuredContent"]["deleted_wall_sweep_id"], ws_id);
}
