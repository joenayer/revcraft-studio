//! Phase 65 TDD: Revit Linear Array, Tag All Not Tagged & Measure Parity:
//! 1. Linear Array (AR — Move To 2nd / Move To Last) (`POST /api/studio/elements/linear-array`, MCP `#196 revcraft_linear_array`)
//! 2. Tag All Not Tagged (TG) (`GET /api/studio/tags`, `POST /api/studio/tags/tag-all`, `DELETE /api/studio/tags/{element_id}`, MCP `#197 revcraft_tag_all_elements`)
//! 3. Measure Between References / Chain Distance (DI) (`POST /api/studio/measure`, MCP `#198 revcraft_measure_references`)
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

async fn spawn_phase65_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase65.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase65-linear-array-tags-measure-secret!!".to_vec()).unwrap();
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
        axum::serve(listener, app).await.unwrap();
    });
    (dir, addr, alice, viewer, reviewer)
}

async fn mcp_call(addr: SocketAddr, bearer: &str, method: &str, params: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let (status, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        bearer,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        })),
    )
    .await;
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, body)
}

#[tokio::test]
async fn phase65_linear_array_move_to_second_last_caps_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase65_studio().await;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let elements = scene["elements"].as_array().unwrap();
    let initial_count = elements.len();
    let src_el = &elements[0];
    let src_id = src_el["id"].as_u64().unwrap() as u32;
    let src_min_x = src_el["bbox_min_m"][0].as_f64().unwrap();
    let src_min_y = src_el["bbox_min_m"][1].as_f64().unwrap();
    let five_ids: Vec<u32> = elements.iter().take(5).map(|e| e["id"].as_u64().unwrap() as u32).collect();
    assert_eq!(five_ids.len(), 5);

    // Viewer & Reviewer refused (403)
    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/elements/linear-array",
            tok,
            Some(json!({
                "element_ids": [src_id],
                "count": 3,
                "offset_m": [2.0, 0.0, 0.0],
                "mode": "move_to_second"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected (count < 2, count > 32, zero vector, unknown mode, duplicate id, bounds overflow)
    for bad in [
        json!({ "element_ids": [src_id], "count": 1, "offset_m": [2.0, 0.0, 0.0] }),
        json!({ "element_ids": [src_id], "count": 33, "offset_m": [2.0, 0.0, 0.0] }),
        json!({ "element_ids": [src_id], "count": 3, "offset_m": [0.0, 0.0, 0.0] }),
        json!({ "element_ids": [src_id], "count": 3, "offset_m": [2.0, 0.0, 0.0], "mode": "bogus" }),
        json!({ "element_ids": [src_id, src_id], "count": 3, "offset_m": [2.0, 0.0, 0.0] }),
        json!({ "element_ids": [src_id], "count": 5, "offset_m": [5000.0, 0.0, 0.0], "mode": "move_to_second" }),
        // MAX_LINEAR_ARRAY_CREATED = 128 cap: 5 sources * 31 copies = 155 > 128
        json!({ "element_ids": five_ids, "count": 32, "offset_m": [1.0, 0.0, 0.0], "mode": "move_to_second" }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/elements/linear-array", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Move To 2nd: count=4, offset=[3.0, 0.0, 0.0] -> 3 new copies at +3, +6, +9m
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/linear-array",
        &alice,
        Some(json!({
            "element_ids": [src_id],
            "count": 4,
            "offset_m": [3.0, 0.0, 0.0],
            "mode": "move_to_second"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let resp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp["created_count"], 3);
    assert_eq!(resp["mode"], "move_to_second");
    assert!((resp["step_m"][0].as_f64().unwrap() - 3.0).abs() < 1e-6);
    assert!((resp["total_span_m"][0].as_f64().unwrap() - 9.0).abs() < 1e-6);
    let created_ids: Vec<u32> = resp["created_element_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(created_ids.len(), 3);

    // Verify scene has +3 elements and last copy is shifted by +9.0m
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene2: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let els2 = scene2["elements"].as_array().unwrap();
    assert_eq!(els2.len(), initial_count + 3);
    let last_el = els2.iter().find(|e| e["id"].as_u64().unwrap() as u32 == created_ids[2]).unwrap();
    assert!((last_el["bbox_min_m"][0].as_f64().unwrap() - (src_min_x + 9.0)).abs() < 1e-3);

    // Undo restores initial_count; Redo restores +3
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene_undo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(scene_undo["elements"].as_array().unwrap().len(), initial_count);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene_redo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(scene_redo["elements"].as_array().unwrap().len(), initial_count + 3);

    // Move To Last: count=5, offset=[0.0, 10.0, 0.0] -> step=[0.0, 2.5, 0.0], 4 new copies
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/linear-array",
        &alice,
        Some(json!({
            "element_ids": [src_id],
            "count": 5,
            "offset_m": [0.0, 10.0, 0.0],
            "mode": "move_to_last"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let resp2: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp2["created_count"], 4);
    assert_eq!(resp2["mode"], "move_to_last");
    assert!((resp2["step_m"][1].as_f64().unwrap() - 2.5).abs() < 1e-6);
    assert!((resp2["total_span_m"][1].as_f64().unwrap() - 10.0).abs() < 1e-6);
    let created_ids2: Vec<u32> = resp2["created_element_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(created_ids2.len(), 4);

    // Verify move_to_last scene geometry (+10.0m on Y for last copy) and Undo/Redo
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene_ml: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let els_ml = scene_ml["elements"].as_array().unwrap();
    assert_eq!(els_ml.len(), initial_count + 3 + 4);
    let last_ml = els_ml.iter().find(|e| e["id"].as_u64().unwrap() as u32 == created_ids2[3]).unwrap();
    assert!((last_ml["bbox_min_m"][1].as_f64().unwrap() - (src_min_y + 10.0)).abs() < 1e-3);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene_ml_undo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(scene_ml_undo["elements"].as_array().unwrap().len(), initial_count + 3);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene_ml_redo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(scene_ml_redo["elements"].as_array().unwrap().len(), initial_count + 3 + 4);
}

#[tokio::test]
async fn phase65_tag_all_not_tagged_idempotent_delete_prune_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase65_studio().await;

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let wall_ids: Vec<u32> = scene["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["category"].as_str() == Some("Wall"))
        .map(|e| e["id"].as_u64().unwrap() as u32)
        .collect();
    assert!(!wall_ids.is_empty());

    // Viewer can GET /api/studio/tags
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/tags", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let initial_tags: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(initial_tags["total_tags"], 0);

    // Viewer & Reviewer cannot tag-all or delete tags (403)
    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/tags/tag-all", tok, Some(json!({ "category": "Wall" }))).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/tags/{}", wall_ids[0]), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid leader offset or prefix rejected
    for bad in [json!({ "category": "Wall", "leader_offset_m": [20.0, 0.0] }), json!({ "category": "Wall", "prefix": "BAD\nCTRL" })] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/tags/tag-all", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Tag All Walls
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/tags/tag-all",
        &alice,
        Some(json!({
            "category": "Wall",
            "prefix": "W-",
            "leader_offset_m": [0.5, 0.25],
            "has_leader": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tag_resp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(tag_resp["tagged_count"].as_u64().unwrap() as usize, wall_ids.len());
    assert_eq!(tag_resp["skipped_already_tagged"].as_u64().unwrap(), 0);
    assert_eq!(tag_resp["total_tags"].as_u64().unwrap() as usize, wall_ids.len());
    let undo_after_first = tag_resp["undo_depth"].as_u64().unwrap();

    // Idempotent second call without overwrite_existing skips all and does not push undo
    let (st, bytes) =
        json_req(addr, Method::POST, "/api/studio/tags/tag-all", &alice, Some(json!({ "category": "Wall", "prefix": "W2-" }))).await;
    assert_eq!(st, StatusCode::OK);
    let tag_resp2: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(tag_resp2["tagged_count"], 0);
    assert_eq!(tag_resp2["skipped_already_tagged"].as_u64().unwrap() as usize, wall_ids.len());
    assert_eq!(tag_resp2["undo_depth"].as_u64().unwrap(), undo_after_first);

    // overwrite_existing: true updates prefix and pushes undo
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/tags/tag-all",
        &alice,
        Some(json!({
            "category": "Wall",
            "level_name": "Level 1",
            "prefix": "OW-",
            "leader_offset_m": [0.5, 0.25],
            "has_leader": true,
            "overwrite_existing": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tag_ow: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(tag_ow["tagged_count"].as_u64().unwrap() as usize, wall_ids.len());
    let undo_after_ow = tag_ow["undo_depth"].as_u64().unwrap();
    assert_eq!(undo_after_ow, undo_after_first + 1);

    // overwrite_existing: true with IDENTICAL tag parameters is an idempotent no-op (0 tagged, 0 undo pushed)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/tags/tag-all",
        &alice,
        Some(json!({
            "category": "Wall",
            "level_name": "Level 1",
            "prefix": "OW-",
            "leader_offset_m": [0.5, 0.25],
            "has_leader": true,
            "overwrite_existing": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tag_ow_noop: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(tag_ow_noop["tagged_count"], 0);
    assert_eq!(tag_ow_noop["skipped_already_tagged"].as_u64().unwrap() as usize, wall_ids.len());
    assert_eq!(tag_ow_noop["undo_depth"].as_u64().unwrap(), undo_after_ow);

    // element_ids filter + MAX_TAG_LABEL_LEN (64) truncation check via long prefix + mark
    let long_prefix = "P".repeat(24);
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/tags/tag-all",
        &alice,
        Some(json!({
            "element_ids": [wall_ids[0]],
            "prefix": long_prefix,
            "overwrite_existing": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/tags", &alice, None).await;
    let tags_after_prefix: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let t0 =
        tags_after_prefix["tags"].as_array().unwrap().iter().find(|t| t["element_id"].as_u64().unwrap() as u32 == wall_ids[0]).unwrap();
    assert!(t0["tag_label"].as_str().unwrap().starts_with(&long_prefix));
    assert!(t0["tag_label"].as_str().unwrap().chars().count() <= 64);

    // Delete single tag -> succeeds; deleting again -> 404 NOT_FOUND
    let target_id = wall_ids[0];
    let (st, bytes) = json_req(addr, Method::DELETE, &format!("/api/studio/tags/{target_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let del_resp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(del_resp["deleted_element_id"].as_u64().unwrap() as u32, target_id);
    assert_eq!(del_resp["total_tags"].as_u64().unwrap() as usize, wall_ids.len() - 1);

    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/tags/{target_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Undo restores deleted tag; Redo removes it again; Undo restores it once more before element deletion
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/tags", &alice, None).await;
    let after_undo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_undo["total_tags"].as_u64().unwrap() as usize, wall_ids.len());

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/tags", &alice, None).await;
    let after_redo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_redo["total_tags"].as_u64().unwrap() as usize, wall_ids.len() - 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    // Deleting a tagged element prunes its tag immediately
    let del_el_id = wall_ids[0];
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{del_el_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/tags", &alice, None).await;
    let after_el_del: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_el_del["total_tags"].as_u64().unwrap() as usize, wall_ids.len() - 1);
    assert!(!after_el_del["tags"].as_array().unwrap().iter().any(|t| t["element_id"].as_u64().unwrap() as u32 == del_el_id));
}

#[tokio::test]
async fn phase65_measure_references_elements_points_closed_polygon_and_validation() {
    let (_dir, addr, alice, viewer, _reviewer) = spawn_phase65_studio().await;

    // 1. Points measurement (3-4-5 right triangle + closed polygon area = 6.0 m^2)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/measure",
        &viewer, // Viewer+ allowed!
        Some(json!({
            "points_m": [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 4.0, 0.0]],
            "closed": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let m: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(m["reference_count"], 3);
    assert_eq!(m["segments"].as_array().unwrap().len(), 2);
    assert!((m["total_distance_3d_m"].as_f64().unwrap() - 7.0).abs() < 1e-6);
    assert!((m["perimeter_m"].as_f64().unwrap() - 12.0).abs() < 1e-6);
    assert!((m["polygon_area_m2"].as_f64().unwrap() - 6.0).abs() < 1e-6);
    assert!(m["clear_gap_m"].is_null());
    assert!((m["segments"][0]["bearing_deg"].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert!((m["segments"][1]["bearing_deg"].as_f64().unwrap() - 90.0).abs() < 1e-6);
    assert!((m["net_delta_z_m"].as_f64().unwrap() - 0.0).abs() < 1e-6);

    // 2. Measure between two live elements (with exact AABB clearance) + 3-element chain + overlap_detected
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let els = scene["elements"].as_array().unwrap();
    let id_a = els[0]["id"].as_u64().unwrap() as u32;
    let id_b = els[1]["id"].as_u64().unwrap() as u32;
    let id_c = els[2]["id"].as_u64().unwrap() as u32;

    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/measure", &viewer, Some(json!({ "element_ids": [id_a, id_b] }))).await;
    assert_eq!(st, StatusCode::OK);
    let m2: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(m2["reference_count"], 2);
    assert_eq!(m2["segments"].as_array().unwrap().len(), 1);
    assert!(m2["clear_gap_m"].as_f64().unwrap() >= 0.0);

    // 3-element chain -> clear_gap_m is null, 2 segments
    let (st, bytes) =
        json_req(addr, Method::POST, "/api/studio/measure", &viewer, Some(json!({ "element_ids": [id_a, id_b, id_c] }))).await;
    assert_eq!(st, StatusCode::OK);
    let m3: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(m3["reference_count"], 3);
    assert_eq!(m3["segments"].as_array().unwrap().len(), 2);
    assert!(m3["clear_gap_m"].is_null());

    // Overlap check: array id_a by 0.02m so copy overlaps original bbox -> clear_gap_m == 0.0 & overlap_detected == true
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements/linear-array",
        &alice,
        Some(json!({ "element_ids": [id_a], "count": 2, "offset_m": [0.02, 0.0, 0.0], "mode": "move_to_second" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let arr_ov: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let ov_id = arr_ov["created_element_ids"][0].as_u64().unwrap() as u32;
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/measure", &viewer, Some(json!({ "element_ids": [id_a, ov_id] }))).await;
    assert_eq!(st, StatusCode::OK);
    let m_ov: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(m_ov["overlap_detected"], true);
    assert!((m_ov["clear_gap_m"].as_f64().unwrap() - 0.0).abs() < 1e-6);

    // 3. Validation errors (neither, both, <2 refs, >32 refs, nonexistent element, out-of-bounds point)
    let thirty_three_pts: Vec<[f64; 3]> = (0..33).map(|i| [i as f64, 0.0, 0.0]).collect();
    for bad in [
        json!({}),
        json!({ "element_ids": [id_a, id_b], "points_m": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]] }),
        json!({ "points_m": [[0.0, 0.0, 0.0]] }),
        json!({ "points_m": thirty_three_pts }),
        json!({ "element_ids": [id_a] }),
        json!({ "element_ids": [id_a, 999_999] }),
        json!({ "points_m": [[0.0, 0.0, 0.0], [20000.0, 0.0, 0.0]] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/measure", &viewer, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn phase65_mcp_198_tools_call_and_error_contracts() {
    let (_dir, addr, alice, viewer, _reviewer) = spawn_phase65_studio().await;

    let (st, list_resp) = mcp_call(addr, &alice, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 363, "expected 303 MCP tools");
    for name in ["revcraft_linear_array", "revcraft_tag_all_elements", "revcraft_measure_references"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;

    // #196 revcraft_linear_array: Viewer refused with FORBIDDEN_ROLE; Alice succeeds
    let (_, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({
            "name": "revcraft_linear_array",
            "arguments": { "element_ids": [el0], "count": 3, "offset_m": [2.0, 0.0, 0.0] }
        }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_linear_array",
            "arguments": { "element_ids": [el0], "count": 3, "offset_m": [2.0, 0.0, 0.0], "mode": "move_to_second" }
        }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["created_count"], 2);

    // #197 revcraft_tag_all_elements: Viewer LIST (uppercase) allowed; Viewer tag_all/delete -> FORBIDDEN_ROLE; Alice tag_all & delete nonexistent -> NOT_FOUND; unknown action -> error
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": " LIST " } })).await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_tags"], 0);

    let (_, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "tag_all", "category": "Wall" } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "delete", "element_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    let (_, res) =
        mcp_call(addr, &alice, "tools/call", json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "bogus" } })).await;
    assert_eq!(res["result"]["isError"], true);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "tag_all", "element_ids": [el0], "prefix": "T-" } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["tagged_count"], 1);

    // #197 Viewer delete -> FORBIDDEN_ROLE; Alice delete missing element_id -> error; Alice delete el0 -> success
    let (_, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "delete", "element_id": el0 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (_, res) =
        mcp_call(addr, &alice, "tools/call", json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "delete" } })).await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "INVALID_PARAM_VALUE");

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_tag_all_elements", "arguments": { "action": "delete", "element_id": el0 } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_element_id"], el0);
    assert_eq!(res["result"]["structuredContent"]["total_tags"], 0);

    // #196 cap breach classifies as OUT_OF_RANGE via MCP
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_linear_array",
            "arguments": { "element_ids": [el0], "count": 99, "offset_m": [2.0, 0.0, 0.0] }
        }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    // #198 revcraft_measure_references: Viewer succeeds (with delta_z_m & net_delta_z_m)
    let (_, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({
            "name": "revcraft_measure_references",
            "arguments": { "points_m": [[0.0, 0.0, 0.0], [0.0, 5.0, 12.0]] }
        }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert!((res["result"]["structuredContent"]["total_distance_3d_m"].as_f64().unwrap() - 13.0).abs() < 1e-6);
    assert!((res["result"]["structuredContent"]["net_delta_z_m"].as_f64().unwrap() - 12.0).abs() < 1e-6);
}

#[tokio::test]
async fn phase65_reset_scene_clears_element_tags() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase65_studio().await;

    let (st, _) = json_req(addr, Method::POST, "/api/studio/tags/tag-all", &alice, Some(json!({ "category": "Wall" }))).await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/tags", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let tags: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(tags["total_tags"], 0);
}
