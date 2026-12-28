//! Phase 67 strict RED->GREEN TDD suite:
//! 1. Reference Planes (`RP`, `GET/POST/DELETE /api/studio/datum/reference-planes`, MCP `#202 revcraft_manage_reference_planes`)
//! 2. Text Notes & Leaders (`TX`, `GET/POST/DELETE /api/studio/annotations/text-notes`, MCP `#203 revcraft_manage_text_notes`)
//! 3. Matchlines & Dependent View Splits (`ML`, `GET/POST/DELETE /api/studio/views/matchlines`, MCP `#204 revcraft_manage_matchlines`)
//! 4. MCP 204-tool parity, RBAC (`Viewer`/`Reviewer`/`Editor`), Undo/Redo, element-delete pruning, DoS caps, and scene reset.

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

async fn spawn_phase67_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase67.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase67-refplanes-textnotes-matchlines-!!".to_vec()).unwrap();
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

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/mcp", token, Some(payload)).await;
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (st, v)
}

#[tokio::test]
async fn phase67_reference_planes_crud_scope_box_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase67_studio().await;

    // Viewer can list (0); Viewer & Reviewer cannot create/delete (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_reference_planes"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/datum/reference-planes",
            tok,
            Some(json!({ "name": "Grid-A", "start_m": [0.0, 0.0, 0.0], "end_m": [10.0, 0.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/datum/reference-planes/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected (blank name, bad strength, zero-length segment, missing scope_box_id)
    for bad in [
        json!({ "name": "  ", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] }),
        json!({ "name": "RP-1", "strength": "bogus", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] }),
        json!({ "name": "RP-Zero", "start_m": [1.0, 2.0, 0.0], "end_m": [1.0, 2.0, 0.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/datum/reference-planes", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/datum/reference-planes",
        &alice,
        Some(json!({ "name": "RP-BadSB", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0], "scope_box_id": 999_999 })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Vertical-only (pure-Z) Reference Plane rejected -> 400
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/datum/reference-planes",
        &alice,
        Some(json!({ "name": "RP-Vertical", "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 0.0, 5.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Create a pinned Reference Plane -> 201 CREATED, DELETE blocked with 409 CONFLICT
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/datum/reference-planes",
        &alice,
        Some(json!({
            "name": "Pinned Master Datum",
            "start_m": [0.0, 2.0, 0.0],
            "end_m": [10.0, 2.0, 0.0],
            "strength": "strong_reference",
            "pinned": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let pinned_rp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let pinned_rp_id = pinned_rp["reference_plane"]["id"].as_u64().unwrap() as u32;
    assert_eq!(pinned_rp["reference_plane"]["pinned"], true);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/datum/reference-planes/{pinned_rp_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Undo removes the newly created pinned Reference Plane
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_reference_planes"], 0);

    // Create valid Scope Box, then bind unpinned Reference Plane to scope_box_id -> 201 CREATED
    let (st, sb_bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/scope-boxes",
        &alice,
        Some(json!({ "name": "SB-Core", "min_m": [-5.0, -5.0, 0.0], "max_m": [15.0, 15.0, 10.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let sb_id = serde_json::from_slice::<serde_json::Value>(&sb_bytes).unwrap()["summary"]["scope_boxes"][0]["id"].as_u64().unwrap() as u32;

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/datum/reference-planes",
        &alice,
        Some(json!({
            "name": "Core Centerline",
            "start_m": [0.0, 5.0, 0.0],
            "end_m": [12.0, 5.0, 0.0],
            "strength": "strong_reference",
            "scope_box_id": sb_id,
            "pinned": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let rp_id = rp["reference_plane"]["id"].as_u64().unwrap() as u32;
    assert_eq!(rp["reference_plane"]["strength"], "strong_reference");
    assert_eq!(rp["reference_plane"]["scope_box_id"], sb_id);
    assert_eq!(rp["reference_plane"]["pinned"], false);
    assert!((rp["reference_plane"]["length_m"].as_f64().unwrap() - 12.0).abs() < 1e-6);

    // Post-create Undo removes it; Redo restores it
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_reference_planes"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_reference_planes"], 1);

    // Delete -> 200; second delete -> 404; Undo restores; Redo removes
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/datum/reference-planes/{rp_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/datum/reference-planes/{rp_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_reference_planes"], 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_reference_planes"], 0);
}

#[tokio::test]
async fn phase67_text_notes_crud_leaders_prune_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase67_studio().await;
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;

    // Viewer can list (0); Viewer & Reviewer cannot create/delete (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/text-notes", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_text_notes"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/text-notes",
            tok,
            Some(json!({ "text": "Blocked", "anchor_m": [0.0, 0.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/annotations/text-notes/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected
    for bad in [
        json!({ "text": "   ", "anchor_m": [0.0, 0.0, 0.0] }),
        json!({ "text": "Bell\u{0007}char", "anchor_m": [0.0, 0.0, 0.0] }),
        json!({ "text": "Bad align", "anchor_m": [0.0, 0.0, 0.0], "alignment": "justify" }),
        json!({ "text": "Bad size", "anchor_m": [0.0, 0.0, 0.0], "text_size_mm": 0.5 }),
        json!({ "text": "Huge size", "anchor_m": [0.0, 0.0, 0.0], "text_size_mm": 80.0 }),
        json!({ "text": "Zero leader", "anchor_m": [1.0, 2.0, 0.0], "leader_end_m": [1.0, 2.0, 0.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/annotations/text-notes", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/text-notes",
        &alice,
        Some(json!({ "text": "Missing el", "anchor_m": [0.0, 0.0, 0.0], "element_id": 999_999 })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Create multi-line Text Note with leader & host element
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/text-notes",
        &alice,
        Some(json!({
            "text": "VERIFY IN FIELD\nTYP. AT CORE",
            "view_name": "Level 1",
            "anchor_m": [3.0, 4.0, 0.0],
            "leader_end_m": [0.0, 0.0, 0.0],
            "element_id": el0,
            "text_size_mm": 3.5,
            "alignment": "center",
            "bold": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let tn: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let tn_id = tn["text_note"]["id"].as_u64().unwrap() as u32;
    assert_eq!(tn["text_note"]["alignment"], "center");
    assert_eq!(tn["text_note"]["bold"], true);
    assert!((tn["text_note"]["leader_length_m"].as_f64().unwrap() - 5.0).abs() < 1e-6);

    // Delete -> 200; second delete -> 404; Undo restores; Redo removes; Undo restores
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/text-notes/{tn_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/text-notes/{tn_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/text-notes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_text_notes"], 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/text-notes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_text_notes"], 0);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    // Deleting host element el0 prunes the attached text note
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{el0}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/text-notes", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_text_notes"], 0);
}

#[tokio::test]
async fn phase67_matchlines_crud_side_split_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase67_studio().await;

    // Viewer can list (0); Viewer & Reviewer cannot create/delete (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/views/matchlines", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_matchlines"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/views/matchlines",
            tok,
            Some(json!({ "name": "ML-1", "start_m": [4.0, -10.0, 0.0], "end_m": [4.0, 10.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/views/matchlines/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected
    for bad in [
        json!({ "name": "   ", "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 10.0, 0.0] }),
        json!({ "name": "ML-Zero", "start_m": [4.0, 4.0, 0.0], "end_m": [4.0, 4.0, 0.0] }),
        json!({ "name": "ML-Vertical", "start_m": [4.0, 4.0, 0.0], "end_m": [4.0, 4.0, 5.0] }),
        json!({ "name": "ML-SameSheet", "left_sheet": "A101-A", "right_sheet": "a101-a", "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 10.0, 0.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/views/matchlines", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create Matchline splitting showcase building
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/views/matchlines",
        &alice,
        Some(json!({
            "name": "Matchline North-South",
            "parent_view": "Level 1",
            "left_sheet": "A101-W",
            "right_sheet": "A101-E",
            "start_m": [4.0, -20.0, 0.0],
            "end_m": [4.0, 20.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ml: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let ml_id = ml["matchline"]["id"].as_u64().unwrap() as u32;
    assert!((ml["matchline"]["length_m"].as_f64().unwrap() - 40.0).abs() < 1e-6);
    let left_n = ml["matchline"]["left_elements_count"].as_u64().unwrap();
    let right_n = ml["matchline"]["right_elements_count"].as_u64().unwrap();
    assert!(left_n + right_n > 0);

    // Delete -> 200; second delete -> 404; Undo restores; Redo removes
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/views/matchlines/{ml_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/views/matchlines/{ml_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/views/matchlines", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_matchlines"], 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/views/matchlines", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_matchlines"], 0);
}

#[tokio::test]
async fn phase67_mcp_204_tools_call_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase67_studio().await;

    let (st, list_resp) = mcp_call(addr, &alice, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 246, "expected 246 MCP tools");
    for name in ["revcraft_manage_reference_planes", "revcraft_manage_text_notes", "revcraft_manage_matchlines"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // #202 revcraft_manage_reference_planes
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_reference_planes", "arguments": { "action": " LIST " } }))
            .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_reference_planes"], 0);

    for tok in [&viewer, &reviewer] {
        let (_, res) = mcp_call(
            addr,
            tok,
            "tools/call",
            json!({ "name": "revcraft_manage_reference_planes", "arguments": { "action": "create", "name": "RP-1", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] } }),
        )
        .await;
        assert_eq!(res["result"]["isError"], true);
        assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
    }

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_reference_planes", "arguments": { "action": "create", "name": "RP-1", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    let rp_id = res["result"]["structuredContent"]["reference_plane"]["id"].as_u64().unwrap() as u32;

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_reference_planes", "arguments": { "action": "delete", "reference_plane_id": rp_id } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_reference_plane_id"], rp_id);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_reference_planes", "arguments": { "action": "delete", "reference_plane_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    // #203 revcraft_manage_text_notes
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_text_notes", "arguments": { "action": "list" } })).await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_text_notes"], 0);

    for tok in [&viewer, &reviewer] {
        let (_, res) = mcp_call(
            addr,
            tok,
            "tools/call",
            json!({ "name": "revcraft_manage_text_notes", "arguments": { "action": "create", "text": "Blocked", "anchor_m": [0.0, 0.0, 0.0] } }),
        )
        .await;
        assert_eq!(res["result"]["isError"], true);
        assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
    }

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_text_notes", "arguments": { "action": "create", "text": "Note 1", "anchor_m": [1.0, 2.0, 0.0] } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    let tn_id = res["result"]["structuredContent"]["text_note"]["id"].as_u64().unwrap() as u32;

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_text_notes", "arguments": { "action": "delete", "text_note_id": tn_id } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_text_note_id"], tn_id);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_text_notes", "arguments": { "action": "delete", "text_note_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    // #204 revcraft_manage_matchlines
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_matchlines", "arguments": { "action": "list" } })).await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_matchlines"], 0);

    for tok in [&viewer, &reviewer] {
        let (_, res) = mcp_call(
            addr,
            tok,
            "tools/call",
            json!({ "name": "revcraft_manage_matchlines", "arguments": { "action": "create", "name": "ML-1", "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 10.0, 0.0] } }),
        )
        .await;
        assert_eq!(res["result"]["isError"], true);
        assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
    }

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_matchlines", "arguments": { "action": "create", "name": "ML-1", "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 10.0, 0.0] } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    let ml_id = res["result"]["structuredContent"]["matchline"]["id"].as_u64().unwrap() as u32;

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_matchlines", "arguments": { "action": "delete", "matchline_id": ml_id } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_matchline_id"], ml_id);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_matchlines", "arguments": { "action": "delete", "matchline_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    // Unknown action & missing delete ID on all 3 tools
    for tool_name in ["revcraft_manage_reference_planes", "revcraft_manage_text_notes", "revcraft_manage_matchlines"] {
        let (_, res) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool_name, "arguments": { "action": "bogus" } })).await;
        assert_eq!(res["result"]["isError"], true);
        let (_, res) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete" } })).await;
        assert_eq!(res["result"]["isError"], true);
    }
}

#[tokio::test]
async fn phase67_cap_limits_and_reset_scene() {
    let (_dir, addr, alice, viewer, _reviewer) = spawn_phase67_studio().await;

    // MAX_REFERENCE_PLANES = 256 -> 257th returns OUT_OF_RANGE
    for i in 0..256 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/datum/reference-planes",
            &alice,
            Some(json!({ "name": format!("RP-{i}"), "start_m": [0.0, i as f64 * 0.1, 0.0], "end_m": [5.0, i as f64 * 0.1, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_reference_planes", "arguments": { "action": "create", "name": "Overflow", "start_m": [0.0, 0.0, 0.0], "end_m": [5.0, 0.0, 0.0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    // MAX_TEXT_NOTES = 512 -> 513th returns OUT_OF_RANGE
    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/text-notes",
            &alice,
            Some(json!({ "text": format!("Note {i}"), "anchor_m": [0.0, 0.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_text_notes", "arguments": { "action": "create", "text": "Overflow", "anchor_m": [0.0, 0.0, 0.0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    // MAX_MATCHLINES = 128 -> 129th returns OUT_OF_RANGE
    for i in 0..128 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/views/matchlines",
            &alice,
            Some(json!({ "name": format!("ML-{i}"), "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 10.0, 0.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_matchlines", "arguments": { "action": "create", "name": "Overflow", "start_m": [0.0, 0.0, 0.0], "end_m": [0.0, 10.0, 0.0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    // Reset scene clears all 3 collections
    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    let (_, b1) = json_req(addr, Method::GET, "/api/studio/datum/reference-planes", &viewer, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/annotations/text-notes", &viewer, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/views/matchlines", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b1).unwrap()["total_reference_planes"], 0);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b2).unwrap()["total_text_notes"], 0);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b3).unwrap()["total_matchlines"], 0);
}
