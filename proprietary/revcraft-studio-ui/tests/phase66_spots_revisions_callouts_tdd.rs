//! Phase 66 strict RED->GREEN TDD suite:
//! 1. Spot Elevation & Spot Slope Annotations (EL / SL) (`GET/POST /api/studio/annotations/spots`, `DELETE /api/studio/annotations/spots/{id}`, MCP `#199 revcraft_manage_spot_annotations`)
//! 2. Revision Clouds & Issue Register (`GET/POST /api/studio/annotations/revisions`, `DELETE /api/studio/annotations/revisions/{id}`, MCP `#200 revcraft_manage_revision_clouds`)
//! 3. Callout / Section / Detail Views (`GET/POST /api/studio/views/callouts`, `DELETE /api/studio/views/callouts/{id}`, MCP `#201 revcraft_manage_callout_views`)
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

async fn spawn_phase66_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase66.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase66-spots-revisions-callouts-secret!!".to_vec()).unwrap();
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
async fn phase66_spot_elevation_and_spot_slope_crud_prune_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase66_studio().await;

    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;
    let el0_max_z = scene["elements"][0]["bbox_max_m"][2].as_f64().unwrap();

    // Viewer can list (initially 0); Viewer & Reviewer cannot create or delete (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/spots", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let list0: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list0["total_spots"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) =
            json_req(addr, Method::POST, "/api/studio/annotations/spots", tok, Some(json!({ "kind": "elevation", "element_id": el0 })))
                .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/annotations/spots/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected (unknown kind, neither element_id nor point_m, zero horizontal run on slope, out-of-bounds coord)
    for bad in [
        json!({ "kind": "bogus", "point_m": [0.0, 0.0, 0.0] }),
        json!({ "kind": "elevation" }),
        json!({ "kind": "slope", "point_m": [0.0, 0.0, 0.0], "to_point_m": [0.0, 0.0, 2.0] }),
        json!({ "kind": "elevation", "point_m": [20000.0, 0.0, 0.0] }),
        json!({ "kind": "elevation", "element_id": 999_999 }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/annotations/spots", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create Spot Elevation attached to el0 (top, datum_offset_m = 0.5)
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/spots",
        &alice,
        Some(json!({ "kind": "elevation", "element_id": el0, "reference": "top", "datum_offset_m": 0.5 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let sp_el: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let sp1_id = sp_el["spot"]["id"].as_u64().unwrap() as u32;
    assert_eq!(sp_el["spot"]["kind"], "elevation");
    assert!((sp_el["spot"]["elevation_m"].as_f64().unwrap() - el0_max_z).abs() < 1e-3);
    assert!((sp_el["spot"]["relative_elevation_m"].as_f64().unwrap() - (el0_max_z - 0.5)).abs() < 1e-3);

    // Create Spot Slope between two points: rise 1.0m over run 10.0m -> 10.0%, 1:10.0
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/spots",
        &alice,
        Some(json!({ "kind": "slope", "point_m": [0.0, 0.0, 0.0], "to_point_m": [10.0, 0.0, 1.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let sp_sl: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let sp2_id = sp_sl["spot"]["id"].as_u64().unwrap() as u32;
    assert_eq!(sp_sl["spot"]["kind"], "slope");
    assert!((sp_sl["spot"]["slope_percent"].as_f64().unwrap() - 10.0).abs() < 1e-4);
    assert_eq!(sp_sl["spot"]["slope_ratio"], "1:10.0");

    // Delete spot 2 -> OK; deleting again -> 404
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/spots/{sp2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/spots/{sp2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Undo restores spot 2; Redo removes it again
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/spots", &viewer, None).await;
    let after_undo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_undo["total_spots"], 2);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/spots", &viewer, None).await;
    let after_redo: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_redo["total_spots"], 1);

    // Deleting host element el0 prunes attached spot sp1_id
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{el0}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/spots", &viewer, None).await;
    let after_el_del: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_el_del["total_spots"], 0);
    assert!(!after_el_del["spots"].as_array().unwrap().iter().any(|s| s["id"].as_u64().unwrap() as u32 == sp1_id));
}

#[tokio::test]
async fn phase66_revision_clouds_crud_bounds_prune_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase66_studio().await;

    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;
    let el1 = scene["elements"][1]["id"].as_u64().unwrap() as u32;

    // Viewer can list (0); Viewer & Reviewer cannot create or delete (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/revisions", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let list0: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list0["total_revisions"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/revisions",
            tok,
            Some(json!({ "description": "Permit Addendum 1", "element_ids": [el0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/annotations/revisions/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected (empty description, inverted bbox, unknown status, missing both element_ids and bounds)
    for bad in [
        json!({ "description": "   ", "element_ids": [el0] }),
        json!({ "description": "Bad status", "status": "bogus", "element_ids": [el0] }),
        json!({ "description": "No region" }),
        json!({ "description": "Inverted", "min_m": [5.0, 0.0, 0.0], "max_m": [1.0, 2.0, 3.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/annotations/revisions", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create Revision Cloud auto-fitted around [el0, el1] with padding
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/revisions",
        &alice,
        Some(json!({
            "description": "RFI-042 Wall Shift",
            "issued_by": "Structural Lead",
            "issued_to": "GC",
            "issue_date": "2026-12-27",
            "status": "Issued",
            "element_ids": [el0, el1],
            "padding_m": 0.5
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rev1: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let rev1_id = rev1["revision"]["id"].as_u64().unwrap() as u32;
    assert_eq!(rev1["revision"]["sequence_number"], 1);
    assert_eq!(rev1["revision"]["status"], "Issued");
    assert_eq!(rev1["revision"]["element_ids"].as_array().unwrap().len(), 2);

    // Delete revision -> OK; second delete -> 404; Undo restores; Redo removes
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/revisions/{rev1_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/revisions/{rev1_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/revisions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_revisions"], 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/revisions", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_revisions"], 0);

    // Undo again to restore rev1 before testing element-delete pruning & monotonic sequence_number
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    // Deleting el0 prunes el0 from revision's element_ids while keeping el1
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{el0}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/annotations/revisions", &viewer, None).await;
    let after_el_del: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(after_el_del["revisions"][0]["element_ids"], json!([el1]));

    // Duplicate element_ids rejected (400)
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/revisions",
        &alice,
        Some(json!({ "description": "Dup IDs", "element_ids": [el1, el1] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Deleting rev1 and creating a new revision produces strictly monotonic sequence_number (2, never reused 1)
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/annotations/revisions/{rev1_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/revisions",
        &alice,
        Some(json!({ "description": "Rev 2 after delete", "element_ids": [el1] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rev2: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(rev2["revision"]["sequence_number"], 2);
    assert_eq!(rev2["revision"]["element_ids"], json!([el1]));
}

#[tokio::test]
async fn phase66_callout_views_crud_crop_count_rbac_and_undo_redo() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase66_studio().await;

    // Viewer can list (0); Viewer & Reviewer cannot create or delete (403)
    let (st, bytes) = json_req(addr, Method::GET, "/api/studio/views/callouts", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_callouts"], 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/views/callouts",
            tok,
            Some(json!({ "name": "Stair Detail", "view_kind": "detail", "scale_denom": 20, "min_m": [-5.0, -5.0, -1.0], "max_m": [20.0, 20.0, 10.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = json_req(addr, Method::DELETE, "/api/studio/views/callouts/1", tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Invalid inputs rejected (unknown view_kind, invalid scale_denom, inverted crop box, empty name)
    for bad in [
        json!({ "name": "  ", "view_kind": "detail", "scale_denom": 20, "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] }),
        json!({ "name": "Bad kind", "view_kind": "bogus", "scale_denom": 20, "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] }),
        json!({ "name": "Bad scale", "view_kind": "detail", "scale_denom": 0, "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] }),
        json!({ "name": "Inverted", "view_kind": "section", "scale_denom": 50, "min_m": [5.0, 0.0, 0.0], "max_m": [1.0, 5.0, 3.0] }),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/views/callouts", &alice, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create Callout View covering the showcase building -> elements_in_crop > 0
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/views/callouts",
        &alice,
        Some(json!({
            "name": "Core Wall Section A-A",
            "view_kind": "wall_section",
            "scale_denom": 20,
            "parent_view": "Level 1",
            "min_m": [-20.0, -20.0, -5.0],
            "max_m": [50.0, 50.0, 20.0]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let c1: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let cid = c1["callout"]["id"].as_u64().unwrap() as u32;
    assert_eq!(c1["callout"]["view_kind"], "wall_section");
    assert_eq!(c1["callout"]["scale_label"], "1:20");
    assert!(c1["callout"]["elements_in_crop"].as_u64().unwrap() > 0);

    // Delete -> OK; second delete -> 404; Undo restores; Redo removes
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/views/callouts/{cid}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/views/callouts/{cid}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/views/callouts", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_callouts"], 1);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/views/callouts", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["total_callouts"], 0);
}

#[tokio::test]
async fn phase66_mcp_201_tools_call_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase66_studio().await;

    let (st, list_resp) = mcp_call(addr, &alice, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 294, "expected 294 MCP tools");
    for name in ["revcraft_manage_spot_annotations", "revcraft_manage_revision_clouds", "revcraft_manage_callout_views"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;

    // #199 revcraft_manage_spot_annotations
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_spot_annotations", "arguments": { "action": " LIST " } }))
            .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_spots"], 0);

    for tok in [&viewer, &reviewer] {
        let (_, res) = mcp_call(
            addr,
            tok,
            "tools/call",
            json!({ "name": "revcraft_manage_spot_annotations", "arguments": { "action": "create", "kind": "elevation", "element_id": el0 } }),
        )
        .await;
        assert_eq!(res["result"]["isError"], true);
        assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
    }

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_spot_annotations", "arguments": { "action": "create", "kind": "elevation", "element_id": el0 } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    let sid = res["result"]["structuredContent"]["spot"]["id"].as_u64().unwrap() as u32;

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_spot_annotations", "arguments": { "action": "delete", "spot_id": sid } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_spot_id"], sid);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_spot_annotations", "arguments": { "action": "delete", "spot_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    // #200 revcraft_manage_revision_clouds
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "list" } }))
            .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_revisions"], 0);

    let (_, res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "create", "description": "Blocked", "element_ids": [el0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "create", "description": "Addendum A", "element_ids": [el0] } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    let rid = res["result"]["structuredContent"]["revision"]["id"].as_u64().unwrap() as u32;

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "delete", "revision_id": rid } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_revision_id"], rid);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "delete", "revision_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    let (_, res) = mcp_call(
        addr,
        &reviewer,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "delete", "revision_id": rid } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");

    // #201 revcraft_manage_callout_views
    let (_, res) =
        mcp_call(addr, &viewer, "tools/call", json!({ "name": "revcraft_manage_callout_views", "arguments": { "action": "list" } })).await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["total_callouts"], 0);

    for tok in [&viewer, &reviewer] {
        let (_, res) = mcp_call(
            addr,
            tok,
            "tools/call",
            json!({
                "name": "revcraft_manage_callout_views",
                "arguments": { "action": "create", "name": "Blocked", "view_kind": "detail", "scale_denom": 20, "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] }
            }),
        )
        .await;
        assert_eq!(res["result"]["isError"], true);
        assert_eq!(res["result"]["structuredContent"]["error"]["code"], "FORBIDDEN_ROLE");
    }

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({
            "name": "revcraft_manage_callout_views",
            "arguments": { "action": "create", "name": "Plan Detail 1", "view_kind": "plan_callout", "scale_denom": 25, "min_m": [-5.0, -5.0, -1.0], "max_m": [20.0, 20.0, 10.0] }
        }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    let cid = res["result"]["structuredContent"]["callout"]["id"].as_u64().unwrap() as u32;

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_callout_views", "arguments": { "action": "delete", "callout_id": cid } }),
    )
    .await;
    assert_ne!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["deleted_callout_id"], cid);

    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_callout_views", "arguments": { "action": "delete", "callout_id": 999_999 } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "NOT_FOUND");

    // Unknown actions & missing required args on all 3 MCP tools
    for tool_name in ["revcraft_manage_spot_annotations", "revcraft_manage_revision_clouds", "revcraft_manage_callout_views"] {
        let (_, res) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool_name, "arguments": { "action": "bogus" } })).await;
        assert_eq!(res["result"]["isError"], true);
        let (_, res) = mcp_call(addr, &alice, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete" } })).await;
        assert_eq!(res["result"]["isError"], true);
    }
}

#[tokio::test]
async fn phase66_cap_limits_and_secondary_validation_branches() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase66_studio().await;
    let (_, bytes) = json_req(addr, Method::GET, "/api/studio/scene", &alice, None).await;
    let scene: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let el0 = scene["elements"][0]["id"].as_u64().unwrap() as u32;

    // Secondary validation branches: spot references bottom/center, slope on element, flat slope, custom label
    for (ref_name, label) in [("bottom", "TOS-B"), ("center", "CTR-1")] {
        let (st, bytes) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/spots",
            &alice,
            Some(json!({ "kind": "elevation", "element_id": el0, "reference": ref_name, "label": label })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["spot"]["label"], label);
    }
    let (st, bytes) =
        json_req(addr, Method::POST, "/api/studio/annotations/spots", &alice, Some(json!({ "kind": "slope", "element_id": el0 }))).await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["spot"]["slope_percent"].is_number());

    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/spots",
        &alice,
        Some(json!({ "kind": "slope", "point_m": [0.0, 0.0, 1.0], "to_point_m": [4.0, 0.0, 1.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["spot"]["slope_ratio"], "flat");

    // Partial bounds, out-of-range padding, MAX_REVISION_ELEMENTS=64 breach, scale_denom > 5000
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/revisions",
        &alice,
        Some(json!({ "description": "Partial", "min_m": [0.0, 0.0, 0.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/revisions",
        &alice,
        Some(json!({ "description": "Bad pad", "element_ids": [el0], "padding_m": 55.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let too_many_els: Vec<u32> = (1..=65).collect();
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "create", "description": "65 els", "element_ids": too_many_els } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/views/callouts",
        &alice,
        Some(
            json!({ "name": "Huge scale", "view_kind": "detail", "scale_denom": 5001, "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Cap test: MAX_SPOT_ANNOTATIONS = 256 (already created 4 above -> add 252 more, 257th fails OUT_OF_RANGE)
    for i in 0..252 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/spots",
            &alice,
            Some(json!({ "kind": "elevation", "point_m": [i as f64 * 0.1, 0.0, 1.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_spot_annotations", "arguments": { "action": "create", "kind": "elevation", "point_m": [0.0, 0.0, 1.0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    // Cap test: MAX_REVISION_CLOUDS = 128 (129th fails OUT_OF_RANGE)
    for i in 0..128 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/annotations/revisions",
            &alice,
            Some(json!({ "description": format!("Rev {i}"), "min_m": [0.0, 0.0, 0.0], "max_m": [2.0, 2.0, 2.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_revision_clouds", "arguments": { "action": "create", "description": "Overflow", "min_m": [0.0, 0.0, 0.0], "max_m": [2.0, 2.0, 2.0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");

    // Cap test: MAX_CALLOUT_VIEWS = 128 (129th fails OUT_OF_RANGE)
    for i in 0..128 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/views/callouts",
            &alice,
            Some(json!({ "name": format!("Callout {i}"), "view_kind": "detail", "scale_denom": 20, "min_m": [0.0, 0.0, 0.0], "max_m": [2.0, 2.0, 2.0] })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (_, res) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({ "name": "revcraft_manage_callout_views", "arguments": { "action": "create", "name": "Overflow", "view_kind": "detail", "scale_denom": 20, "min_m": [0.0, 0.0, 0.0], "max_m": [2.0, 2.0, 2.0] } }),
    )
    .await;
    assert_eq!(res["result"]["isError"], true);
    assert_eq!(res["result"]["structuredContent"]["error"]["code"], "OUT_OF_RANGE");
}

#[tokio::test]
async fn phase66_reset_scene_clears_spots_revisions_and_callouts() {
    let (_dir, addr, alice, viewer, _reviewer) = spawn_phase66_studio().await;

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/spots",
        &alice,
        Some(json!({ "kind": "elevation", "point_m": [1.0, 2.0, 3.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/annotations/revisions",
        &alice,
        Some(json!({ "description": "Rev 1", "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/views/callouts",
        &alice,
        Some(json!({ "name": "Detail 1", "view_kind": "detail", "scale_denom": 10, "min_m": [0.0, 0.0, 0.0], "max_m": [5.0, 5.0, 3.0] })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, None).await;
    assert_eq!(st, StatusCode::OK);

    let (_, b1) = json_req(addr, Method::GET, "/api/studio/annotations/spots", &viewer, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/annotations/revisions", &viewer, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/views/callouts", &viewer, None).await;
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b1).unwrap()["total_spots"], 0);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b2).unwrap()["total_revisions"], 0);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&b3).unwrap()["total_callouts"], 0);
}
