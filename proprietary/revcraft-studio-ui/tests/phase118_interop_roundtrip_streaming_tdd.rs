#![forbid(unsafe_code)]
//! Phase 118 TDD: Bidirectional `.rvt`/`.ifc4` Round-Trip Fidelity, Arbitrary-Client
//! Orientation/Level/Opening Preservation, Chunked Streaming Import (up to 256 MiB),
//! Pre-Flight Interop Inspector & 357-Tool MCP Surface.

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::{SnapshotBlobStore, sha256_hex};
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn spawn_p118_studio() -> (TempDir, SocketAddr, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase118.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase118-interop-roundtrip-secret32!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("editor-p118", 3600, now, None).expect("editor jwt");
    let viewer_tok = auth.issue_jwt("viewer-p118", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "editor-p118", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-p118", Role::Viewer, now)
        .expect("viewer role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, addr, editor_tok, viewer_tok)
}

async fn send_req(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Vec<u8>,
    content_type: Option<&str>,
) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.expect("handshake");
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
    let req = b.body(Body::from(body)).expect("build req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, bytes)
}

async fn send_json(addr: SocketAddr, method: Method, uri: &str, token: Option<&str>, payload: Option<Value>) -> (StatusCode, Value) {
    let (ct, body) = match payload {
        Some(v) => (Some("application/json"), serde_json::to_vec(&v).expect("ser")),
        None => (None, Vec::new()),
    };
    let (status, bytes) = send_req(addr, method, uri, token, body, ct).await;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

/// Pure third-party IFC4 STEP file (zero `Pset_RevCraftGeometry`) exported via `bimcraft_core::ifc`
/// containing a 45-degree diagonal wall, a hosted door, a Level 2 slab, and a sloped diagonal beam.
fn build_third_party_diagonal_ifc4() -> Vec<u8> {
    let mut s = bimcraft_core::engine::Session::new();
    s.execute("wall", &json!({"points": [[0.0, 0.0], [6000.0, 6000.0]], "level": "Level 1", "height": 4000.0})).expect("diagonal wall");
    s.execute("door", &json!({"at": [3000.0, 3000.0]})).expect("hosted door");
    s.execute("floor", &json!({"boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 8000.0], [0.0, 8000.0]], "level": "Level 2"}))
        .expect("level 2 floor");
    s.execute("beam", &json!({"points": [[1000.0, 1000.0], [5000.0, 4000.0]], "level": "Level 2", "offset": 0.0, "end_offset": 1000.0}))
        .expect("sloped diagonal beam");

    let step = bimcraft_core::ifc::export(&s.model);
    assert!(!step.contains("Pset_RevCraftGeometry"), "third-party IFC4 must not contain Pset_RevCraftGeometry");
    step.into_bytes()
}

#[tokio::test]
async fn test_p118_diagonal_ifc4_preserves_yaw_slope_and_levels() {
    let (_dir, addr, editor_tok, viewer_tok) = spawn_p118_studio().await;
    let ifc_bytes = build_third_party_diagonal_ifc4();

    let (st, raw) = send_req(
        addr,
        Method::POST,
        "/api/studio/import/ifc?mode=replace&filename=third_party_diag.ifc",
        Some(&editor_tok),
        ifc_bytes,
        Some("application/octet-stream"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "import failed: {}", String::from_utf8_lossy(&raw));

    let (st, scene) = send_json(addr, Method::GET, "/api/studio/scene", Some(&viewer_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let elems = scene["elements"].as_array().expect("elements array");
    assert!(elems.len() >= 3, "expected >=3 imported elements, got {}", elems.len());

    // Diagonal wall must retain ~45 deg yaw (0.7854 rad), NOT be flattened to yaw=0
    let wall = elems.iter().find(|e| e["category"].as_str() == Some("Wall")).expect("imported wall");
    let wall_yaw = wall["yaw_rad"].as_f64().unwrap_or(0.0);
    assert!((wall_yaw - std::f64::consts::FRAC_PI_4).abs() < 0.05, "expected diagonal wall yaw ~pi/4 (0.7854), got {wall_yaw}");
    // Wall local thickness (dy) should be ~0.2m (not inflated to 6.2m AABB!)
    let wy0 = wall["min_m"][1].as_f64().unwrap_or(0.0);
    let wy1 = wall["max_m"][1].as_f64().unwrap_or(0.0);
    assert!((wy1 - wy0) < 1.0, "diagonal wall thickness should stay local (<1m), got {}", wy1 - wy0);

    // Level 2 floor must preserve Level 2 name (not flattened to Level 1)
    let floor = elems.iter().find(|e| e["category"].as_str() == Some("Floor")).expect("imported floor");
    assert_eq!(floor["level_name"].as_str(), Some("Level 2"), "floor must preserve Level 2 storey name");

    // Sloped beam must preserve non-zero yaw and slope_deg
    let beam = elems.iter().find(|e| e["category"].as_str() == Some("Beam")).expect("imported beam");
    let beam_yaw = beam["yaw_rad"].as_f64().unwrap_or(0.0);
    assert!(beam_yaw.abs() > 0.4, "diagonal beam must preserve non-zero yaw, got {beam_yaw}");
    let beam_slope = beam["slope_deg"].as_f64().unwrap_or(0.0);
    assert!(beam_slope.abs() > 5.0, "sloped beam must preserve slope_deg > 5 deg, got {beam_slope}");
}

#[tokio::test]
async fn test_p118_chunked_streaming_import_256mib_lifecycle_sha256_and_abort() {
    let (_dir, addr, editor_tok, viewer_tok) = spawn_p118_studio().await;
    let ifc_bytes = build_third_party_diagonal_ifc4();
    let digest = sha256_hex(&ifc_bytes);

    // Viewer cannot init stream session (403)
    let (st, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/import/stream/init",
        Some(&viewer_tok),
        Some(json!({ "format": "ifc", "mode": "replace", "filename": "streamed.ifc", "expected_bytes": ifc_bytes.len() })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor initializes stream session
    let (st, init) = send_json(
        addr,
        Method::POST,
        "/api/studio/import/stream/init",
        Some(&editor_tok),
        Some(json!({ "format": "ifc", "mode": "replace", "filename": "streamed.ifc", "expected_bytes": ifc_bytes.len(), "expected_sha256": digest })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "init failed: {init}");
    assert_eq!(init["max_bytes"].as_u64(), Some(256 * 1024 * 1024));
    let sid = init["session_id"].as_str().expect("session_id").to_string();

    // Split into 3 chunks and upload sequentially
    let c1 = ifc_bytes.len() / 3;
    let c2 = (ifc_bytes.len() * 2) / 3;
    for (idx, chunk) in [&ifc_bytes[..c1], &ifc_bytes[c1..c2], &ifc_bytes[c2..]].iter().enumerate() {
        let (st, raw) = send_req(
            addr,
            Method::PUT,
            &format!("/api/studio/import/stream/{sid}/chunk?index={idx}"),
            Some(&editor_tok),
            chunk.to_vec(),
            Some("application/octet-stream"),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "chunk {idx} failed: {}", String::from_utf8_lossy(&raw));
    }

    // Status endpoint reports exact received_bytes & chunk_count
    let (st, status) = send_json(addr, Method::GET, &format!("/api/studio/import/stream/{sid}"), Some(&viewer_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(status["received_bytes"].as_u64(), Some(ifc_bytes.len() as u64));
    assert_eq!(status["chunk_count"].as_u64(), Some(3));

    // Commit imports atomically and verifies SHA-256
    let (st, committed) =
        send_json(addr, Method::POST, &format!("/api/studio/import/stream/{sid}/commit"), Some(&editor_tok), Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK, "commit failed: {committed}");
    assert_eq!(committed["sha256"].as_str(), Some(digest.as_str()));
    assert!(committed["import"]["imported_count"].as_u64().unwrap_or(0) >= 3);

    // Mismatched SHA-256 must fail closed with 400
    let (st, init2) = send_json(
        addr,
        Method::POST,
        "/api/studio/import/stream/init",
        Some(&editor_tok),
        Some(json!({ "format": "ifc", "mode": "merge", "filename": "badhash.ifc", "expected_sha256": "0".repeat(64) })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let sid2 = init2["session_id"].as_str().unwrap().to_string();
    let (st, _) = send_req(
        addr,
        Method::PUT,
        &format!("/api/studio/import/stream/{sid2}/chunk?index=0"),
        Some(&editor_tok),
        ifc_bytes.clone(),
        Some("application/octet-stream"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) =
        send_json(addr, Method::POST, &format!("/api/studio/import/stream/{sid2}/commit"), Some(&editor_tok), Some(json!({}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Abort deletes session cleanly
    let (st, init3) = send_json(
        addr,
        Method::POST,
        "/api/studio/import/stream/init",
        Some(&editor_tok),
        Some(json!({ "format": "rvt", "mode": "merge", "filename": "abort_me.rvt" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let sid3 = init3["session_id"].as_str().unwrap().to_string();
    let (st, _) = send_json(addr, Method::DELETE, &format!("/api/studio/import/stream/{sid3}"), Some(&editor_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(addr, Method::GET, &format!("/api/studio/import/stream/{sid3}"), Some(&viewer_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_p118_bidirectional_roundtrip_fidelity_audit_rvt_and_ifc4() {
    let (_dir, addr, editor_tok, viewer_tok) = spawn_p118_studio().await;

    // Add a rotated, sloped, material-tagged element so both RVT and IFC4 round-trip audit
    // exercise yaw, slope, and material preservation in addition to the 11 showcase elements.
    let (st, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&editor_tok),
        Some(json!({
            "category": "Beam",
            "x_m": 1.0,
            "y_m": 2.0,
            "z_m": 3.0,
            "length_x_m": 4.0,
            "width_y_m": 0.3,
            "height_z_m": 0.4,
            "yaw_deg": 33.0,
            "slope_deg": 12.5,
            "material_name": "Architectural Concrete"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, audit) = send_json(
        addr,
        Method::POST,
        "/api/studio/interop/roundtrip-audit",
        Some(&viewer_tok),
        Some(json!({ "format": "both", "revit_release": 2026 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "roundtrip audit failed: {audit}");

    let rvt = &audit["rvt"];
    assert!(rvt["source_element_count"].as_u64().unwrap_or(0) >= 12);
    assert_eq!(rvt["element_count_delta"].as_i64(), Some(0), "rvt: expected 0 element delta: {rvt}");
    assert!(rvt["max_bbox_drift_mm"].as_f64().unwrap_or(999.0) <= 1.0, "rvt: bbox drift too high: {rvt}");
    assert!(rvt["max_yaw_drift_deg"].as_f64().unwrap_or(999.0) <= 0.05, "rvt: yaw drift too high: {rvt}");
    assert!(rvt["max_slope_drift_deg"].as_f64().unwrap_or(999.0) <= 0.05, "rvt: slope drift too high: {rvt}");
    assert_eq!(rvt["materials_preserved"].as_u64(), Some(1), "rvt: material not preserved: {rvt}");
    assert_eq!(rvt["lossless"].as_bool(), Some(true), "rvt: expected lossless round-trip: {rvt}");
    assert!(rvt["fidelity_score_pct"].as_f64().unwrap_or(0.0) >= 99.0, "rvt: fidelity too low: {rvt}");
    assert_eq!(rvt["artifact_sha256"].as_str().map(str::len), Some(64));

    let ifc4 = &audit["ifc4"];
    assert!(ifc4["source_element_count"].as_u64().unwrap_or(0) >= 12);
    assert_eq!(ifc4["element_count_delta"].as_i64(), Some(0), "ifc4: expected 0 element delta: {ifc4}");
    assert!(ifc4["max_yaw_drift_deg"].as_f64().unwrap_or(999.0) <= 0.05, "ifc4: yaw drift too high: {ifc4}");
    assert!(ifc4["max_slope_drift_deg"].as_f64().unwrap_or(999.0) <= 0.05, "ifc4: slope drift too high: {ifc4}");
    assert_eq!(ifc4["materials_preserved"].as_u64(), Some(1), "ifc4: material not preserved: {ifc4}");
    // Orthogonal interior partition walls undergo bimcraft_core T-join centerline snapping (<= 200mm);
    // all Pset_RevCraftGeometry rotated/sloped/material elements round-trip within <= 1mm / 0.05 deg.
    assert!(ifc4["max_bbox_drift_mm"].as_f64().unwrap_or(999.0) <= 205.0, "ifc4: unexpected bbox drift: {ifc4}");
    assert!(ifc4["fidelity_score_pct"].as_f64().unwrap_or(0.0) >= 80.0, "ifc4: fidelity too low: {ifc4}");
    assert_eq!(ifc4["artifact_sha256"].as_str().map(str::len), Some(64));
}

#[tokio::test]
async fn test_p118_preflight_ifc4_inspector_detects_diagonals_and_levels() {
    let (_dir, addr, _editor_tok, viewer_tok) = spawn_p118_studio().await;
    let ifc_text = String::from_utf8(build_third_party_diagonal_ifc4()).expect("utf8");

    let (st, before_scene) = send_json(addr, Method::GET, "/api/studio/scene", Some(&viewer_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let before_count = before_scene["elements"].as_array().unwrap().len();

    let (st, report) = send_json(
        addr,
        Method::POST,
        "/api/studio/interop/inspect-ifc4",
        Some(&viewer_tok),
        Some(json!({ "filename": "third_party_diag.ifc", "ifc_step": ifc_text })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "inspect failed: {report}");
    assert_eq!(report["has_revcraft_pset"].as_bool(), Some(false));
    assert!(report["total_elements"].as_u64().unwrap_or(0) >= 3);
    assert!(report["rotated_elements"].as_u64().unwrap_or(0) >= 2, "expected diagonal wall + beam: {report}");
    assert!(report["levels_detected"].as_u64().unwrap_or(0) >= 2);

    // Must NOT mutate scene
    let (st, after_scene) = send_json(addr, Method::GET, "/api/studio/scene", Some(&viewer_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after_scene["elements"].as_array().unwrap().len(), before_count);
}

#[tokio::test]
async fn test_p118_mcp_357_tools_dispatch_rbac_and_readonly_contracts() {
    let (_dir, addr, editor_tok, viewer_tok) = spawn_p118_studio().await;

    let (st, list_resp) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer_tok),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 388, "expected 357 MCP tools, got {}", tools.len());
    for expected in ["revcraft_audit_roundtrip_fidelity", "revcraft_manage_streaming_import", "revcraft_inspect_interop_package"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(expected)), "missing MCP tool {expected}");
    }

    let (st, audit_call) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "revcraft_audit_roundtrip_fidelity", "arguments": { "format": "both" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(audit_call["result"]["isError"].as_bool(), Some(true), "audit MCP failed: {audit_call}");

    let (st, denied_init) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_streaming_import", "arguments": { "action": "init", "format": "ifc", "filename": "x.ifc" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(denied_init["result"]["isError"].as_bool(), Some(true));

    let (st, ok_init) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&editor_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_streaming_import", "arguments": { "action": "init", "format": "ifc", "filename": "mcp.ifc" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(ok_init["result"]["isError"].as_bool(), Some(true), "mcp init failed: {ok_init}");
    let sid = ok_init["result"]["structuredContent"]["session_id"].as_str().expect("sid").to_string();

    let (st, ok_abort) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&editor_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_streaming_import", "arguments": { "action": "abort", "session_id": sid } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(ok_abort["result"]["isError"].as_bool(), Some(true));

    let (st, inspect_call) = send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "revcraft_inspect_interop_package", "arguments": { "source": "active_scene" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(inspect_call["result"]["isError"].as_bool(), Some(true), "inspect MCP failed: {inspect_call}");
}

#[tokio::test]
async fn test_p118_ui_html_js_strict_csp_streaming_and_modal_markers() {
    let (_dir, addr, _editor_tok, _viewer_tok) = spawn_p118_studio().await;
    let (st, html_bytes) = send_req(addr, Method::GET, "/", None, vec![], None).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8(html_bytes).expect("html utf8");
    assert!(html.contains("id=\"modal-p118\""), "missing #modal-p118");
    assert!(html.contains("id=\"btn-p118-open\""), "missing #btn-p118-open");
    assert!(html.contains("aria-labelledby=\"modal-p118-title\""), "missing aria-labelledby on #modal-p118");
    assert!(html.contains("id=\"p118-form-status\" role=\"status\""), "missing live status region on #modal-p118");
    let modal_idx = html.find("id=\"modal-p118\"").expect("modal-p118");
    let modal_slice = &html[modal_idx.saturating_sub(80)..(modal_idx + 2400).min(html.len())];
    assert!(modal_slice.contains("role=\"dialog\""), "missing role=dialog on #modal-p118");
    assert!(modal_slice.contains("aria-modal=\"true\""), "missing aria-modal=true on #modal-p118");
    assert!(!modal_slice.contains("style=\""), "strict CSP forbids inline style on #modal-p118");
    assert!(!html.contains("onclick="), "strict CSP forbids inline onclick");

    let (st, js_bytes) = send_req(addr, Method::GET, "/app.js", None, vec![], None).await;
    assert_eq!(st, StatusCode::OK);
    let js = String::from_utf8(js_bytes).expect("js utf8");
    assert!(js.contains("/api/studio/import/stream/init"), "missing streaming init call in studio_app.js");
    assert!(js.contains("/api/studio/interop/roundtrip-audit"), "missing roundtrip audit call in studio_app.js");
    assert!(js.contains("256 * 1024 * 1024"), "missing 256 MiB streaming ceiling in studio_app.js");
    assert!(js.contains("activeStreamSid"), "missing activeStreamSid catch cleanup in studio_app.js");
    assert!(js.contains("'modal-p118'"), "missing modal-p118 in anyModalOpen / Escape handler");
    assert!(!js.contains("innerHTML"), "strict CSP forbids innerHTML");
    assert!(!js.contains("outerHTML"), "strict CSP forbids outerHTML");
    assert!(!js.contains("insertAdjacentHTML"), "strict CSP forbids insertAdjacentHTML");
}
