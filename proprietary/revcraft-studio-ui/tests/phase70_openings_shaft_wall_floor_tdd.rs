#![forbid(unsafe_code)]
//! Phase 70 Strict RED->GREEN TDD:
//! 1. Shaft Openings (`SH`, `GET/POST/DELETE /api/studio/openings/shafts`, MCP `#211 revcraft_manage_shaft_openings`)
//! 2. Wall Openings (`WO`, `GET/POST/DELETE /api/studio/openings/walls`, MCP `#212 revcraft_manage_wall_openings`)
//! 3. Floor/Slab Openings (`FO`, `GET/POST/DELETE /api/studio/openings/floors`, MCP `#213 revcraft_manage_floor_openings`)
//! 4. Host-element pruning, Undo/Redo symmetry, locked 409 guard, polygon & dimension validation, DoS caps, scene reset, and MCP 213-tool parity.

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

async fn spawn_phase70_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase70.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase70-openings-shaft-wall-floor-tdd!!!".to_vec()).unwrap();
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
async fn phase70_shaft_openings_crud_undo_redo_locked_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase70_studio().await;

    // Initial list is empty
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/openings/shafts", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let list0: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list0["total_shaft_openings"], 0);

    // RBAC: Viewer & Reviewer cannot create
    let valid_payload = json!({
        "name": "Core Elevator Shaft A",
        "shaft_kind": "elevator",
        "base_level": "Level 1",
        "top_level": "Roof",
        "base_elevation_m": 0.0,
        "top_elevation_m": 12.0,
        "boundary_m": [[0.0, 0.0], [3.0, 0.0], [3.0, 2.5], [0.0, 2.5]],
        "locked": true
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/shafts", &viewer, Some(valid_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/shafts", &reviewer, Some(valid_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor creates locked shaft opening (3.0 x 2.5 x 12.0 = 7.5 m2, 11.0 m perimeter, 90.0 m3)
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/openings/shafts", &alice, Some(valid_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let sh_id = created["shaft_opening"]["id"].as_u64().unwrap() as u32;
    assert_eq!(created["total_shaft_openings"], 1);
    assert_eq!(created["shaft_opening"]["shaft_kind"], "elevator");
    assert!((created["shaft_opening"]["area_m2"].as_f64().unwrap() - 7.5).abs() < 1e-6);
    assert!((created["shaft_opening"]["perimeter_m"].as_f64().unwrap() - 11.0).abs() < 1e-6);
    assert!((created["shaft_opening"]["height_m"].as_f64().unwrap() - 12.0).abs() < 1e-6);
    assert!((created["shaft_opening"]["volume_m3"].as_f64().unwrap() - 90.0).abs() < 1e-6);

    // Locked shaft opening rejects DELETE with 409 Conflict
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/shafts/{sh_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Unlocked shaft opening supports create -> delete -> undo -> redo
    let unlocked = json!({
        "name": "MEP Riser Chase",
        "shaft_kind": "mep_riser",
        "base_elevation_m": 0.0,
        "top_elevation_m": 4.0,
        "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [0.0, 1.0]],
        "locked": false
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/openings/shafts", &alice, Some(unlocked)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created2: Value = serde_json::from_slice(&bytes).unwrap();
    let sh2_id = created2["shaft_opening"]["id"].as_u64().unwrap() as u32;

    // RBAC: Viewer & Reviewer cannot delete
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/shafts/{sh2_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/shafts/{sh2_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor deletes unlocked shaft
    let (st, bytes) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/shafts/{sh2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let del: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(del["deleted_shaft_opening_id"], sh2_id);
    assert_eq!(del["total_shaft_openings"], 1);

    // Double delete -> 404
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/shafts/{sh2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Undo restores deleted shaft; Redo deletes it again
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/shafts", &alice, None).await;
    let after_undo: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_undo["total_shaft_openings"], 2);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/shafts", &alice, None).await;
    let after_redo: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_redo["total_shaft_openings"], 1);

    // Validation boundaries: top <= base, bowtie self-intersection, duplicate vertex, <3 vertices, collinear zero-area, bad kind, unknown field
    for bad in [
        json!({"name": "Bad Elev", "base_elevation_m": 4.0, "top_elevation_m": 4.0, "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0]]}),
        json!({"name": "Bowtie", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[4.0,4.0],[4.0,0.0],[0.0,4.0]]}),
        json!({"name": "DupEdge", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[0.0,0.0],[2.0,0.0],[2.0,2.0]]}),
        json!({"name": "TooFew", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[2.0,0.0]]}),
        json!({"name": "Collinear", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[2.0,0.0],[4.0,0.0]]}),
        json!({"name": "BadKind", "shaft_kind": "wormhole", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0]]}),
        json!({"name": "Extra", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0]], "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/shafts", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase70_wall_openings_crud_host_pruning_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase70_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // Missing host element -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/walls",
        &alice,
        Some(json!({"name": "Orphan WO", "host_element_id": 999999, "width_m": 1.2, "height_m": 2.1})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // RBAC: Viewer & Reviewer cannot create
    let wo_payload = json!({
        "name": "Pass-Through Window Opening",
        "host_element_id": host_id,
        "opening_kind": "pass_through",
        "width_m": 1.5,
        "height_m": 1.2,
        "sill_height_m": 0.9,
        "offset_along_wall_m": 2.0,
        "locked": false
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/walls", &viewer, Some(wo_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/walls", &reviewer, Some(wo_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create wall opening
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/openings/walls", &alice, Some(wo_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let wo_id = created["wall_opening"]["id"].as_u64().unwrap() as u32;
    assert_eq!(created["wall_opening"]["host_element_id"], host_id);
    assert!((created["wall_opening"]["area_m2"].as_f64().unwrap() - 1.8).abs() < 1e-6);

    // RBAC: Viewer & Reviewer cannot delete
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/walls/{wo_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/walls/{wo_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete -> Double-delete 404 -> Undo (so it exists again)
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/walls/{wo_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/walls/{wo_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/walls", &alice, None).await;
    let list_after_undo: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list_after_undo["total_wall_openings"], 1);

    // Create a locked wall opening on the same host, verify 409 on direct delete
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/walls",
        &alice,
        Some(json!({
            "name": "Locked Chase",
            "host_element_id": host_id,
            "opening_kind": "structural_chase",
            "width_m": 0.6,
            "height_m": 0.6,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_wo_id = serde_json::from_slice::<Value>(&bytes).unwrap()["wall_opening"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/walls/{locked_wo_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Deleting the host element prunes all wall openings hosted on it
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{host_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/walls", &alice, None).await;
    let after_prune: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_prune["total_wall_openings"], 0);

    // Host-delete Undo restores host element cleanly without resurrecting dangling wall openings; Redo re-deletes host
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/walls", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_wall_openings"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/walls", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_wall_openings"], 0);

    // Validation boundaries: width < 0.1, width > 50, height < 0.1, height > 50, sill < 0, bad opening_kind, unknown field
    for bad in [
        json!({"name": "Narrow", "host_element_id": host_id, "width_m": 0.05, "height_m": 1.0}),
        json!({"name": "TooWide", "host_element_id": host_id, "width_m": 55.0, "height_m": 1.0}),
        json!({"name": "TooShort", "host_element_id": host_id, "width_m": 1.0, "height_m": 0.05}),
        json!({"name": "Huge", "host_element_id": host_id, "width_m": 1.0, "height_m": 55.0}),
        json!({"name": "NegSill", "host_element_id": host_id, "width_m": 1.0, "height_m": 1.0, "sill_height_m": -0.1}),
        json!({"name": "BadKind", "host_element_id": host_id, "width_m": 1.0, "height_m": 1.0, "opening_kind": "portal"}),
        json!({"name": "Extra", "host_element_id": host_id, "width_m": 1.0, "height_m": 1.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/walls", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase70_floor_openings_crud_host_pruning_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase70_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // Missing host element -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/floors",
        &alice,
        Some(json!({
            "name": "Missing Host FO",
            "host_element_id": 888888,
            "boundary_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // RBAC denial
    let unhosted_payload = json!({
        "name": "Atrium Skylight Well",
        "level_name": "Level 2",
        "opening_kind": "skylight_well",
        "boundary_m": [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]],
        "locked": false
    });
    let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/floors", &viewer, Some(unhosted_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/floors", &reviewer, Some(unhosted_payload.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Create unhosted floor opening (4 x 3 = 12 m2, 14 m perimeter)
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/openings/floors", &alice, Some(unhosted_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let fo1: Value = serde_json::from_slice(&bytes).unwrap();
    let fo1_id = fo1["floor_opening"]["id"].as_u64().unwrap() as u32;
    assert!((fo1["floor_opening"]["area_m2"].as_f64().unwrap() - 12.0).abs() < 1e-6);
    assert!((fo1["floor_opening"]["perimeter_m"].as_f64().unwrap() - 14.0).abs() < 1e-6);

    // Create hosted floor opening
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/floors",
        &alice,
        Some(json!({
            "name": "Hosted Stair Cutout",
            "host_element_id": host_id,
            "opening_kind": "stair_well",
            "boundary_m": [[0.0, 0.0], [2.5, 0.0], [2.5, 2.0], [0.0, 2.0]],
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let fo2_id = serde_json::from_slice::<Value>(&bytes).unwrap()["floor_opening"]["id"].as_u64().unwrap() as u32;

    // Locked floor opening -> 409 on direct delete
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/floors/{fo2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Deleting host element prunes hosted floor opening while preserving unhosted one
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{host_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/floors", &alice, None).await;
    let remaining: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(remaining["total_floor_openings"], 1);
    assert_eq!(remaining["floor_openings"][0]["id"], fo1_id);

    // Host-delete Undo -> Redo keeps unhosted floor opening intact and never resurrects dangling hosted openings
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/floors", &alice, None).await;
    let after_host_undo: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_host_undo["total_floor_openings"], 1);
    assert_eq!(after_host_undo["floor_openings"][0]["id"], fo1_id);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/floors", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_floor_openings"], 1);

    // RBAC: Viewer & Reviewer cannot delete unhosted floor opening
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/floors/{fo1_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/floors/{fo1_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Delete unhosted -> Double-delete 404 -> Undo -> Redo
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/floors/{fo1_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/openings/floors/{fo1_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/floors", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_floor_openings"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/openings/floors", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["total_floor_openings"], 0);

    // Bowtie, duplicate edge, <3 vertices, collinear zero-area, bad opening_kind, unknown field rejected
    for bad in [
        json!({"name": "Bowtie FO", "boundary_m": [[0.0,0.0],[3.0,3.0],[3.0,0.0],[0.0,3.0]]}),
        json!({"name": "Dup FO", "boundary_m": [[0.0,0.0],[0.0,0.0],[2.0,0.0],[2.0,2.0]]}),
        json!({"name": "TooFew FO", "boundary_m": [[0.0,0.0],[2.0,0.0]]}),
        json!({"name": "Collinear FO", "boundary_m": [[0.0,0.0],[2.0,0.0],[4.0,0.0]]}),
        json!({"name": "BadKind FO", "opening_kind": "trapdoor", "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0]]}),
        json!({"name": "Extra FO", "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0]], "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/openings/floors", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase70_dos_caps_and_scene_reset() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase70_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // 1. Shaft Openings DoS cap = 256
    for i in 0..256 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/openings/shafts",
            &alice,
            Some(json!({
                "name": format!("SH-{i}"),
                "base_elevation_m": 0.0,
                "top_elevation_m": 3.0,
                "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "shaft #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/shafts",
        &alice,
        Some(json!({
            "name": "SH-overflow",
            "base_elevation_m": 0.0,
            "top_elevation_m": 3.0,
            "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "257th shaft opening must be rejected");

    // 2. Wall Openings DoS cap = 512
    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/openings/walls",
            &alice,
            Some(json!({
                "name": format!("WO-{i}"),
                "host_element_id": host_id,
                "width_m": 0.8,
                "height_m": 1.2
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "wall opening #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/walls",
        &alice,
        Some(json!({
            "name": "WO-overflow",
            "host_element_id": host_id,
            "width_m": 0.8,
            "height_m": 1.2
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "513th wall opening must be rejected");

    // 3. Floor Openings DoS cap = 256
    for i in 0..256 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/openings/floors",
            &alice,
            Some(json!({
                "name": format!("FO-{i}"),
                "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "floor opening #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/openings/floors",
        &alice,
        Some(json!({
            "name": "FO-overflow",
            "boundary_m": [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "257th floor opening must be rejected");

    // 4. Scene reset clears all 3 collections
    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b1) = json_req(addr, Method::GET, "/api/studio/openings/shafts", &alice, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/openings/walls", &alice, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/openings/floors", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_shaft_openings"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_wall_openings"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_floor_openings"], 0);
}

#[tokio::test]
async fn phase70_mcp_213_tools_parity_rbac_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase70_studio().await;
    let host_id = first_placed_element_id(addr, &alice).await;

    // 1. tools/list has exactly 213 tools including all 3 Phase 70 tools
    let (st, resp) = mcp_call(addr, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 348, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_manage_shaft_openings", "revcraft_manage_wall_openings", "revcraft_manage_floor_openings"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // 2. Viewer/Reviewer can list via MCP, but are denied on create
    for role_tok in [&viewer, &reviewer] {
        let (st, r) =
            mcp_call(addr, role_tok, "tools/call", json!({"name": "revcraft_manage_shaft_openings", "arguments": {"action": "list"}}))
                .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], false, "viewer/reviewer list failed: {r}");

        for (tool, args) in [
            (
                "revcraft_manage_shaft_openings",
                json!({"action": "create", "name": "Denied", "base_elevation_m": 0.0, "top_elevation_m": 3.0, "boundary_m": [[0.0,0.0],[1.0,0.0],[1.0,1.0]]}),
            ),
            (
                "revcraft_manage_wall_openings",
                json!({"action": "create", "name": "Denied", "host_element_id": host_id, "width_m": 1.0, "height_m": 1.0}),
            ),
            (
                "revcraft_manage_floor_openings",
                json!({"action": "create", "name": "Denied", "boundary_m": [[0.0,0.0],[1.0,0.0],[1.0,1.0]]}),
            ),
        ] {
            let (_st, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true, "expected MCP RBAC error for {tool} create: {r}");
        }
    }

    // 3. Editor creates unlocked & locked items via MCP
    let (_, r_sh) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_shaft_openings",
            "arguments": {
                "action": "create",
                "name": "MCP Shaft",
                "base_elevation_m": 0.0,
                "top_elevation_m": 6.0,
                "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0],[0.0,2.0]],
                "locked": true
            }
        }),
    )
    .await;
    assert_eq!(r_sh["result"]["isError"], false, "unexpected error: {r_sh}");
    let sh_id = r_sh["result"]["structuredContent"]["shaft_opening"]["id"].as_u64().unwrap() as u32;

    let (_, r_wo) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_wall_openings",
            "arguments": {
                "action": "create",
                "name": "MCP Wall Opening",
                "host_element_id": host_id,
                "width_m": 1.2,
                "height_m": 2.0,
                "locked": false
            }
        }),
    )
    .await;
    assert_eq!(r_wo["result"]["isError"], false, "unexpected error: {r_wo}");
    let wo_id = r_wo["result"]["structuredContent"]["wall_opening"]["id"].as_u64().unwrap() as u32;

    let (_, r_fo) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_floor_openings",
            "arguments": {
                "action": "create",
                "name": "MCP Floor Opening",
                "boundary_m": [[0.0,0.0],[3.0,0.0],[3.0,2.0],[0.0,2.0]],
                "locked": false
            }
        }),
    )
    .await;
    assert_eq!(r_fo["result"]["isError"], false, "unexpected error: {r_fo}");
    let fo_id = r_fo["result"]["structuredContent"]["floor_opening"]["id"].as_u64().unwrap() as u32;

    // 4. Viewer/Reviewer denied on MCP delete
    for role_tok in [&viewer, &reviewer] {
        for (tool, args) in [
            ("revcraft_manage_shaft_openings", json!({"action": "delete", "shaft_opening_id": sh_id})),
            ("revcraft_manage_wall_openings", json!({"action": "delete", "wall_opening_id": wo_id})),
            ("revcraft_manage_floor_openings", json!({"action": "delete", "floor_opening_id": fo_id})),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true, "expected MCP delete RBAC error for {tool}: {r}");
        }
    }

    // 5. MCP error-contract parity: locked 409 across SH/WO/FO, missing 404, missing required args 400
    let (_, r_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_shaft_openings", "arguments": {"action": "delete", "shaft_opening_id": sh_id}}),
    )
    .await;
    assert_eq!(r_lock["result"]["isError"], true, "locked shaft delete via MCP must error: {r_lock}");
    let lock_txt = r_lock["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(lock_txt.to_lowercase().contains("locked"), "expected locked message, got: {lock_txt}");

    let (_, r_wo_locked) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_wall_openings",
            "arguments": {"action": "create", "name": "Locked MCP WO", "host_element_id": host_id, "width_m": 0.9, "height_m": 1.2, "locked": true}
        }),
    )
    .await;
    assert_eq!(r_wo_locked["result"]["isError"], false, "unexpected error: {r_wo_locked}");
    let locked_wo_id = r_wo_locked["result"]["structuredContent"]["wall_opening"]["id"].as_u64().unwrap() as u32;
    let (_, r_wo_lock_del) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_wall_openings", "arguments": {"action": "delete", "wall_opening_id": locked_wo_id}}),
    )
    .await;
    assert_eq!(r_wo_lock_del["result"]["isError"], true, "locked WO delete via MCP must error: {r_wo_lock_del}");
    assert!(
        r_wo_lock_del["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"),
        "expected locked message on WO delete: {r_wo_lock_del}"
    );

    let (_, r_fo_locked) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_floor_openings",
            "arguments": {"action": "create", "name": "Locked MCP FO", "boundary_m": [[0.0,0.0],[2.0,0.0],[2.0,2.0],[0.0,2.0]], "locked": true}
        }),
    )
    .await;
    assert_eq!(r_fo_locked["result"]["isError"], false, "unexpected error: {r_fo_locked}");
    let locked_fo_id = r_fo_locked["result"]["structuredContent"]["floor_opening"]["id"].as_u64().unwrap() as u32;
    let (_, r_fo_lock_del) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_floor_openings", "arguments": {"action": "delete", "floor_opening_id": locked_fo_id}}),
    )
    .await;
    assert_eq!(r_fo_lock_del["result"]["isError"], true, "locked FO delete via MCP must error: {r_fo_lock_del}");
    assert!(
        r_fo_lock_del["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"),
        "expected locked message on FO delete: {r_fo_lock_del}"
    );

    let (_, r_404) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_wall_openings", "arguments": {"action": "delete", "wall_opening_id": 999999}}),
    )
    .await;
    assert_eq!(r_404["result"]["isError"], true, "missing wall opening delete via MCP must error: {r_404}");

    let (_, r_missing_arg) =
        mcp_call(addr, &alice, "tools/call", json!({"name": "revcraft_manage_floor_openings", "arguments": {"action": "delete"}})).await;
    assert_eq!(r_missing_arg["result"]["isError"], true, "missing floor_opening_id must error: {r_missing_arg}");

    // 6. Editor deletes unlocked WO and FO via MCP
    let (_, r_del_wo) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_wall_openings", "arguments": {"action": "delete", "wall_opening_id": wo_id}}),
    )
    .await;
    assert_eq!(r_del_wo["result"]["isError"], false, "unexpected WO delete error: {r_del_wo}");
    assert_eq!(r_del_wo["result"]["structuredContent"]["deleted_wall_opening_id"], wo_id);

    let (_, r_del_fo) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_floor_openings", "arguments": {"action": "delete", "floor_opening_id": fo_id}}),
    )
    .await;
    assert_eq!(r_del_fo["result"]["isError"], false, "unexpected FO delete error: {r_del_fo}");
    assert_eq!(r_del_fo["result"]["structuredContent"]["deleted_floor_opening_id"], fo_id);
}
