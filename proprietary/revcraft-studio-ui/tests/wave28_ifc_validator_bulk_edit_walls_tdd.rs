//! Wave 28 TRUE RED -> GREEN TDD integration tests:
//! 1. 5-stage buildingSMART IFC Conformance Validator (`GET/POST /api/studio/ifc/validate`,
//!    strict severity triage, Stage 5 `bSDD` explicitly `"disabled"`, never `"pass"`).
//! 2. Atomic 1-step Undo/Redo Bulk Parameter Edit (`POST /api/studio/parameters/bulk-edit`
//!    with `dry_run`, sequential rules + `step` + `level_id`, duplicate-`Mark` 409 detection,
//!    RBAC + active workset 409 guard).
//! 3. Atomic 1-step Undo/Redo Batch Wall Layout (`POST /api/studio/walls/batch` with
//!    `m`/`mm`/`cm`/`ft`/`in` units, closed-loop corner snapping, RBAC + workset 409 guard).
//! 4. MCP tool parity (`revcraft_validate_studio_ifc`, `revcraft_bulk_edit_parameters`,
//!    `revcraft_batch_create_walls`).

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
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

struct TestHarness {
    addr: SocketAddr,
    state: StudioState,
    admin_tok: String,
    viewer_tok: String,
    _dir: TempDir,
}

async fn setup_app() -> TestHarness {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave28.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave28-ifc-validator-bulk-edit-walls-secret-0123456789").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("qa-admin", 3600, now, None).expect("admin jwt");
    let viewer_tok = auth.issue_jwt("qa-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", "qa-admin", Role::Admin, now).expect("admin");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", "qa-editor-2", Role::Editor, now).expect("editor2");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", "qa-viewer", Role::Viewer, now).expect("viewer");

    let router = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    TestHarness { addr, state, admin_tok, viewer_tok, _dir: dir }
}

async fn http_call(addr: SocketAddr, method: Method, uri: &str, token: Option<&str>, body: Option<&str>) -> (StatusCode, String) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder().method(method).uri(uri).header("host", "localhost");
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(b.to_string())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = sender.send_request(req).await.expect("send_request");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn mcp_call(addr: SocketAddr, token: &str, id: u64, method: &str, params: Value) -> (StatusCode, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();
    let (st, body) = http_call(addr, Method::POST, "/api/studio/mcp", Some(token), Some(&payload)).await;
    let v: Value = serde_json::from_str(&body).unwrap_or_else(|e| panic!("invalid JSON ({st}): {e}\n{body}"));
    (st, v)
}

#[tokio::test]
async fn wave28_ifc_validate_get_and_post_active_model_and_severity_triage() {
    let h = setup_app().await;

    // 1. GET /api/studio/ifc/validate (Viewer allowed) validates live active model
    let (st, body) = http_call(h.addr, Method::GET, "/api/studio/ifc/validate", Some(&h.viewer_tok), None).await;
    assert_eq!(st, StatusCode::OK, "GET /api/studio/ifc/validate failed: {st} {body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["source"].as_str(), Some("active_model"));
    assert_eq!(v["detected_schema"].as_str(), Some("IFC4"));
    assert!(v["entity_count"].as_u64().unwrap_or(0) > 0, "expected active model entities");
    let stages = v["stages"].as_array().expect("stages array");
    assert_eq!(stages.len(), 5, "expected 5 buildingSMART stages");
    assert_eq!(stages[4]["stage"].as_u64(), Some(5));
    assert_eq!(stages[4]["name"].as_str(), Some("bsdd"));
    assert_eq!(stages[4]["status"].as_str(), Some("disabled"), "bSDD must ALWAYS be disabled, never pass");
    assert_eq!(v["strict_severity_triage"]["errors_invalidate"].as_bool(), Some(true));
    assert_eq!(v["strict_severity_triage"]["warnings_invalidate"].as_bool(), Some(false));
    assert_eq!(v["strict_severity_triage"]["bsdd_status"].as_str(), Some("disabled"));

    // 2. POST /api/studio/ifc/validate with empty object validates active model
    let (st, body) = http_call(h.addr, Method::POST, "/api/studio/ifc/validate", Some(&h.viewer_tok), Some("{}")).await;
    assert_eq!(st, StatusCode::OK, "POST /api/studio/ifc/validate {{}} failed: {st} {body}");
    let v_post: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v_post["source"].as_str(), Some("active_model"));
    assert_eq!(v_post["stages"][4]["status"].as_str(), Some("disabled"));

    // 3. POST /api/studio/ifc/validate with invalid STEP syntax -> Stage 1 fail-fast, conformant=false, bSDD still disabled
    let bad_req = json!({ "step_text": "NOT-A-VALID-STEP-HEADER;" }).to_string();
    let (st, body) = http_call(h.addr, Method::POST, "/api/studio/ifc/validate", Some(&h.viewer_tok), Some(&bad_req)).await;
    assert_eq!(st, StatusCode::OK, "invalid STEP should return 200 conformance report: {st} {body}");
    let v_bad: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v_bad["source"].as_str(), Some("step_text"));
    assert_eq!(v_bad["conformant"].as_bool(), Some(false));
    assert_eq!(v_bad["stages"][0]["status"].as_str(), Some("fail"));
    assert_eq!(v_bad["stages"][4]["status"].as_str(), Some("disabled"));
    assert!(!v_bad["errors"].as_array().expect("errors").is_empty());

    // 4. Invalid expected_schema -> 400 Bad Request; empty step_text -> 400 Bad Request
    let (st, _) = http_call(h.addr, Method::GET, "/api/studio/ifc/validate?expected_schema=IFC99", Some(&h.viewer_tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let empty_req = json!({ "step_text": "   " }).to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/ifc/validate", Some(&h.viewer_tok), Some(&empty_req)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wave28_bulk_edit_parameters_level_filter_step_mark_conflict_workset_409_and_1step_undo_redo() {
    let h = setup_app().await;

    // Read an existing level_id directly from the showcase model
    let level_id = h.state.writer.read().expect("writer").levels[0].id;

    // 1. Viewer rejected with 403
    let viewer_req = json!({
        "parameter_name": "Comments",
        "category": "Wall",
        "value": "Unauthorized",
        "dry_run": true
    })
    .to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&h.viewer_tok), Some(&viewer_req)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 2. Dry-run with level_id + sequential rule with step=5 & pad_width=3
    let dry_req = json!({
        "parameter_name": "Mark",
        "category": "Wall",
        "level_id": level_id,
        "sequence_prefix": "W28-",
        "start_index": 100,
        "step": 5,
        "pad_width": 3,
        "dry_run": true
    })
    .to_string();
    let (st, body) = http_call(h.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&h.admin_tok), Some(&dry_req)).await;
    assert_eq!(st, StatusCode::OK, "bulk-edit dry_run failed: {st} {body}");
    let v_dry: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v_dry["dry_run"].as_bool(), Some(true));
    let changes = v_dry["changes"].as_array().expect("changes");
    assert!(changes.len() >= 2, "expected >= 2 walls on level {level_id}, got {}", changes.len());
    assert_eq!(changes[0]["new_value"].as_str(), Some("W28-100"));
    assert_eq!(changes[1]["new_value"].as_str(), Some("W28-105"));
    assert_eq!(changes[0]["status"].as_str(), Some("preview"));

    // 3. Invalid step=0 -> 400 Bad Request
    let bad_step = json!({
        "parameter_name": "Mark",
        "category": "Wall",
        "sequence_prefix": "W28-",
        "step": 0,
        "dry_run": true
    })
    .to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&h.admin_tok), Some(&bad_step)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Duplicate Mark across multiple elements -> 409 Conflict
    let dup_mark = json!({
        "parameter_name": "Mark",
        "category": "Wall",
        "value": "DUP-MARK",
        "dry_run": false
    })
    .to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&h.admin_tok), Some(&dup_mark)).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 5. Apply live + verify 1-step Undo and 1-step Redo
    let live_req = json!({
        "parameter_name": "Mark",
        "category": "Wall",
        "level_id": level_id,
        "sequence_prefix": "W28-",
        "start_index": 100,
        "step": 5,
        "pad_width": 3,
        "dry_run": false
    })
    .to_string();
    let (st, body) = http_call(h.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&h.admin_tok), Some(&live_req)).await;
    assert_eq!(st, StatusCode::OK, "bulk-edit live failed: {st} {body}");
    let v_live: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v_live["applied"].as_u64().unwrap_or(0), changes.len() as u64);

    // Undo in 1 step
    let (st, undo_body) = http_call(h.addr, Method::POST, "/api/studio/undo", Some(&h.admin_tok), None).await;
    assert_eq!(st, StatusCode::OK, "undo failed: {st} {undo_body}");

    // Redo in 1 step
    let (st, redo_body) = http_call(h.addr, Method::POST, "/api/studio/redo", Some(&h.admin_tok), None).await;
    assert_eq!(st, StatusCode::OK, "redo failed: {st} {redo_body}");

    // 6. Workset 409 guard: editor2 locks Architecture -> admin bulk-edit on Walls gets 409 Conflict
    let now_ws = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    h.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "qa-editor-2", "Architecture", now_ws, 300).expect("borrow");

    let blocked_req = json!({
        "parameter_name": "Comments",
        "category": "Wall",
        "value": "Blocked by workset lease",
        "dry_run": false
    })
    .to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/parameters/bulk-edit", Some(&h.admin_tok), Some(&blocked_req)).await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409 when Architecture workset is locked by another editor");
}

#[tokio::test]
async fn wave28_batch_walls_units_corner_snapping_workset_409_and_1step_undo_redo() {
    let h = setup_app().await;

    // 1. Viewer rejected with 403
    let viewer_req = json!({
        "units": "m",
        "segments": [{ "start": [0.0, 0.0], "end": [4.0, 0.0] }]
    })
    .to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/walls/batch", Some(&h.viewer_tok), Some(&viewer_req)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 2. Invalid unit -> 400 Bad Request
    let bad_unit = json!({
        "units": "furlongs",
        "segments": [{ "start": [0.0, 0.0], "end": [4.0, 0.0] }]
    })
    .to_string();
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/walls/batch", Some(&h.admin_tok), Some(&bad_unit)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Dry-run in mm with deliberate 20mm gaps at corners -> corner snapping closes loop
    let mm_dry = json!({
        "units": "mm",
        "height": 3000.0,
        "thickness": 200.0,
        "snap_corners": true,
        "snap_tolerance_m": 0.05,
        "dry_run": true,
        "segments": [
            { "start": [0.0, 0.0], "end": [6000.0, 0.0], "name": "South" },
            { "start": [6020.0, 0.0], "end": [6000.0, 4000.0], "name": "East" },
            { "start": [6000.0, 4020.0], "end": [0.0, 4000.0], "name": "North" },
            { "start": [0.0, 4000.0], "end": [0.0, 15.0], "name": "West" }
        ]
    })
    .to_string();
    let (st, body) = http_call(h.addr, Method::POST, "/api/studio/walls/batch", Some(&h.admin_tok), Some(&mm_dry)).await;
    assert_eq!(st, StatusCode::OK, "walls/batch mm dry_run failed: {st} {body}");
    let v_dry: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v_dry["units"].as_str(), Some("mm"));
    assert_eq!(v_dry["dry_run"].as_bool(), Some(true));
    assert_eq!(v_dry["closed_loop"].as_bool(), Some(true));
    assert!(v_dry["snapped_corners"].as_u64().unwrap_or(0) >= 3, "expected >= 3 snapped corners, got {v_dry}");
    assert!(v_dry["created_wall_ids"].as_array().expect("ids").is_empty());

    // 4. Live create in ft + 1-step Undo removes all 4 walls + 1-step Redo restores all 4 walls
    let (st, m0) = http_call(h.addr, Method::GET, "/api/studio/scene", Some(&h.admin_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let count_before = serde_json::from_str::<Value>(&m0).unwrap()["elements"].as_array().unwrap().len();

    let ft_live = json!({
        "units": "ft",
        "height": 10.0,
        "thickness": 0.75,
        "snap_corners": true,
        "dry_run": false,
        "segments": [
            { "start": [30.0, 0.0], "end": [50.0, 0.0] },
            { "start": [50.05, 0.0], "end": [50.0, 15.0] },
            { "start": [50.0, 15.0], "end": [30.0, 15.0] },
            { "start": [30.0, 15.0], "end": [30.0, 0.05] }
        ]
    })
    .to_string();
    let (st, body) = http_call(h.addr, Method::POST, "/api/studio/walls/batch", Some(&h.admin_tok), Some(&ft_live)).await;
    assert_eq!(st, StatusCode::CREATED, "walls/batch ft live failed: {st} {body}");
    let v_live: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v_live["units"].as_str(), Some("ft"));
    assert_eq!(v_live["closed_loop"].as_bool(), Some(true));
    assert_eq!(v_live["created_wall_ids"].as_array().expect("ids").len(), 4);

    let (_, m1) = http_call(h.addr, Method::GET, "/api/studio/scene", Some(&h.admin_tok), None).await;
    assert_eq!(serde_json::from_str::<Value>(&m1).unwrap()["elements"].as_array().unwrap().len(), count_before + 4);

    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/undo", Some(&h.admin_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, m2) = http_call(h.addr, Method::GET, "/api/studio/scene", Some(&h.admin_tok), None).await;
    assert_eq!(serde_json::from_str::<Value>(&m2).unwrap()["elements"].as_array().unwrap().len(), count_before);

    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/redo", Some(&h.admin_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, m3) = http_call(h.addr, Method::GET, "/api/studio/scene", Some(&h.admin_tok), None).await;
    assert_eq!(serde_json::from_str::<Value>(&m3).unwrap()["elements"].as_array().unwrap().len(), count_before + 4);

    // 5. Workset 409 guard
    let now_ws = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    h.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "qa-editor-2", "Architecture", now_ws, 300).expect("borrow");
    let (st, _) = http_call(h.addr, Method::POST, "/api/studio/walls/batch", Some(&h.admin_tok), Some(&ft_live)).await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn wave28_mcp_tools_validate_ifc_bulk_edit_and_batch_walls() {
    let h = setup_app().await;

    // 1. tools/list advertises all 3 MCP tools
    let (st, list_resp) = mcp_call(h.addr, &h.viewer_tok, 1, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_validate_studio_ifc"), "missing revcraft_validate_studio_ifc");
    assert!(names.contains(&"revcraft_bulk_edit_parameters"), "missing revcraft_bulk_edit_parameters");
    assert!(names.contains(&"revcraft_batch_create_walls"), "missing revcraft_batch_create_walls");

    // 2. Call revcraft_validate_studio_ifc (Viewer)
    let (st, v_ifc) =
        mcp_call(h.addr, &h.viewer_tok, 2, "tools/call", json!({ "name": "revcraft_validate_studio_ifc", "arguments": {} })).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_ifc["result"]["isError"].as_bool(), Some(false), "unexpected MCP error: {v_ifc}");
    let sc = &v_ifc["result"]["structuredContent"];
    assert_eq!(sc["source"].as_str(), Some("active_model"));
    assert_eq!(sc["stages"][4]["status"].as_str(), Some("disabled"));

    // 3. Call revcraft_bulk_edit_parameters with step=2 (Admin)
    let (st, v_be) = mcp_call(
        h.addr,
        &h.admin_tok,
        3,
        "tools/call",
        json!({
            "name": "revcraft_bulk_edit_parameters",
            "arguments": {
                "parameter_name": "Comments",
                "category": "Wall",
                "sequence_prefix": "MCP-",
                "start_index": 10,
                "step": 2,
                "dry_run": true
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_be["result"]["isError"].as_bool(), Some(false), "unexpected MCP error: {v_be}");
    assert_eq!(v_be["result"]["structuredContent"]["changes"][0]["new_value"].as_str(), Some("MCP-10"));
    assert_eq!(v_be["result"]["structuredContent"]["changes"][1]["new_value"].as_str(), Some("MCP-12"));

    // 4. Call revcraft_batch_create_walls with units="ft" & snap_corners=true (Admin)
    let (st, v_bw) = mcp_call(
        h.addr,
        &h.admin_tok,
        4,
        "tools/call",
        json!({
            "name": "revcraft_batch_create_walls",
            "arguments": {
                "units": "ft",
                "height": 9.0,
                "thickness": 0.5,
                "snap_corners": true,
                "dry_run": false,
                "segments": [
                    { "start": [0.0, 0.0], "end": [12.0, 0.0] },
                    { "start": [12.05, 0.0], "end": [12.0, 10.0] },
                    { "start": [12.0, 10.0], "end": [0.0, 10.0] },
                    { "start": [0.0, 10.0], "end": [0.0, 0.0] }
                ]
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_bw["result"]["isError"].as_bool(), Some(false), "unexpected MCP error: {v_bw}");
    assert_eq!(v_bw["result"]["structuredContent"]["closed_loop"].as_bool(), Some(true));
    assert_eq!(v_bw["result"]["structuredContent"]["created_wall_ids"].as_array().unwrap().len(), 4);
}
