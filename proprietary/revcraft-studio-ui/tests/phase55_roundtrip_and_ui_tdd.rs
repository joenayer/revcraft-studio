#![forbid(unsafe_code)]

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
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, SceneElementDto, StudioSceneResponse, StudioState, build_studio_router};
use tempfile::TempDir;
use tokio::net::TcpStream;

async fn http_req(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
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
    let req = b.body(Body::from(body)).expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, bytes)
}

async fn json_req(addr: SocketAddr, method: Method, uri: &str, token: &str, body: Option<serde_json::Value>) -> (StatusCode, Vec<u8>) {
    match body {
        Some(j) => http_req(addr, method, uri, Some(token), Some("application/json"), j.to_string().into_bytes()).await,
        None => http_req(addr, method, uri, Some(token), None, Vec::new()).await,
    }
}

async fn spawn_phase55_studio() -> (TempDir, SocketAddr, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("studio.db")).expect("db");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"0123456789abcdef0123456789abcdef".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("studio-editor", 3600, now, None).expect("editor jwt");
    let viewer_tok = auth.issue_jwt("studio-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("showcase");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-editor", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-viewer", Role::Viewer, now)
        .expect("viewer role");

    let router = build_studio_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (dir, addr, editor_tok, viewer_tok)
}

#[tokio::test]
async fn phase55_curved_sloped_cantilevered_authoring_undo_redo_and_rvt_roundtrip() {
    let (_dir, addr, tok, viewer_tok) = spawn_phase55_studio().await;

    // 0. Negative bounds & RBAC checks
    for (label, payload) in [
        (
            "slope_deg > 60",
            serde_json::json!({ "category": "Roof", "x_m": 0.0, "y_m": 0.0, "z_m": 3.0, "length_x_m": 6.0, "width_y_m": 4.0, "height_z_m": 0.25, "slope_deg": 65.0 }),
        ),
        (
            "slope_deg < -60",
            serde_json::json!({ "category": "Roof", "x_m": 0.0, "y_m": 0.0, "z_m": 3.0, "length_x_m": 6.0, "width_y_m": 4.0, "height_z_m": 0.25, "slope_deg": -61.0 }),
        ),
        (
            "arc_sagitta_m > 25",
            serde_json::json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.3, "height_z_m": 3.0, "arc_sagitta_m": 30.0 }),
        ),
        (
            "cantilever_m < 0",
            serde_json::json!({ "category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": 3.0, "length_x_m": 6.0, "width_y_m": 4.0, "height_z_m": 0.3, "cantilever_m": -1.0 }),
        ),
        (
            "cantilever_m > 25",
            serde_json::json!({ "category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": 3.0, "length_x_m": 6.0, "width_y_m": 4.0, "height_z_m": 0.3, "cantilever_m": 30.0 }),
        ),
        (
            "material_name ctrl char",
            serde_json::json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.3, "height_z_m": 3.0, "material_name": "Bad\nName" }),
        ),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/elements", &tok, Some(payload)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{label} must be rejected");
    }

    // Viewer RBAC negative tests on Phase 55 mutating endpoints
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/scene/reset", &viewer_tok, Some(serde_json::json!({ "project_name": "Denied" }))).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "Viewer cannot reset scene");
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &viewer_tok,
        Some(serde_json::json!({ "category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.25, "height_z_m": 3.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "Viewer cannot create elements");
    let (st, _) = http_req(
        addr,
        Method::POST,
        "/api/studio/import/rvt?mode=replace&filename=denied.rvt",
        Some(&viewer_tok),
        Some("application/octet-stream"),
        b"not-rvt".to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "Viewer cannot import .rvt");

    // Malformed .rvt upload must fail closed with 400
    let (st, _) = http_req(
        addr,
        Method::POST,
        "/api/studio/import/rvt?mode=merge&filename=corrupt.rvt",
        Some(&tok),
        Some("application/octet-stream"),
        b"corrupt-not-ole2-payload".to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "corrupt .rvt payload must return 400");

    // 1. Reset to blank scene
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        &tok,
        Some(serde_json::json!({ "project_name": "Phase55-Fallingwater.rvt" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Author curved wall, cantilevered slab, and sloped roof
    let (st, wb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(serde_json::json!({
            "category": "Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 8.0, "width_y_m": 0.3, "height_z_m": 3.2,
            "yaw_deg": 15.0,
            "arc_sagitta_m": 1.4,
            "material_name": "Sandstone Ashlar"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let wall: SceneElementDto = serde_json::from_slice(&wb).expect("wall dto");
    assert!((wall.yaw_rad - 15.0_f64.to_radians()).abs() < 1e-5, "wall yaw_rad must match 15 deg");
    assert!((wall.arc_sagitta_m - 1.4).abs() < 1e-6);
    assert_eq!(wall.material_name, "Sandstone Ashlar");
    assert!(wall.mesh_triangles_m.as_ref().map_or(0, Vec::len) >= 32, "curved wall must emit triangle mesh");

    let (st, sb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(serde_json::json!({
            "category": "Floor",
            "x_m": 0.0, "y_m": 0.0, "z_m": 3.2,
            "length_x_m": 9.0, "width_y_m": 5.0, "height_z_m": 0.35,
            "cantilever_m": 3.2,
            "material_name": "Board-Formed Concrete"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let slab: SceneElementDto = serde_json::from_slice(&sb).expect("slab dto");
    assert!((slab.cantilever_m - 3.2).abs() < 1e-6);
    assert!(slab.mesh_triangles_m.as_ref().map_or(0, Vec::len) >= 12, "cantilevered slab must emit triangle mesh");

    let (st, rb) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(serde_json::json!({
            "category": "Roof",
            "x_m": 0.0, "y_m": 0.0, "z_m": 6.4,
            "length_x_m": 10.0, "width_y_m": 6.0, "height_z_m": 0.25,
            "slope_deg": 22.0,
            "material_name": "Standing Seam Zinc"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let roof: SceneElementDto = serde_json::from_slice(&rb).expect("roof dto");
    assert!((roof.slope_deg - 22.0).abs() < 1e-6);
    assert!(roof.mesh_triangles_m.as_ref().map_or(0, Vec::len) >= 8, "sloped roof must emit triangle mesh");

    // 3. Patch roof slope + verify undo/redo restores exact shape parameters
    let (st, pb) =
        json_req(addr, Method::PATCH, &format!("/api/studio/elements/{}", roof.id), &tok, Some(serde_json::json!({ "slope_deg": 30.0 })))
            .await;
    assert_eq!(st, StatusCode::OK);
    let patched: SceneElementDto = serde_json::from_slice(&pb).expect("patched");
    assert!((patched.slope_deg - 30.0).abs() < 1e-6);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, sc_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc: StudioSceneResponse = serde_json::from_slice(&sc_bytes).expect("scene");
    let roof_undone = sc.elements.iter().find(|e| e.id == roof.id).expect("roof");
    assert!((roof_undone.slope_deg - 22.0).abs() < 1e-6);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, sc_redo_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc_redo: StudioSceneResponse = serde_json::from_slice(&sc_redo_bytes).expect("redo scene");
    let roof_redone = sc_redo.elements.iter().find(|e| e.id == roof.id).expect("roof after redo");
    assert!((roof_redone.slope_deg - 30.0).abs() < 1e-6, "redo must restore slope_deg == 30.0");

    // 3b. Delete curved wall -> undo restores transform & yaw -> redo -> undo
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/elements/{}", wall.id), &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, sc_del_undo_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let sc_del_undo: StudioSceneResponse = serde_json::from_slice(&sc_del_undo_bytes).expect("del undo scene");
    let wall_restored = sc_del_undo.elements.iter().find(|e| e.id == wall.id).expect("restored wall");
    assert!((wall_restored.arc_sagitta_m - 1.4).abs() < 1e-6);
    assert!((wall_restored.yaw_rad - 15.0_f64.to_radians()).abs() < 1e-5);
    assert_eq!(wall_restored.material_name, "Sandstone Ashlar");

    // 4. Export .rvt -> reset -> re-import .rvt (replace) -> verify lossless geometry/transform/material round-trip
    let (st, rvt_bytes) = json_req(addr, Method::GET, "/api/studio/export/rvt", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(rvt_bytes.len() >= 8192);

    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        &tok,
        Some(serde_json::json!({ "project_name": "EmptyBeforeRoundtrip.rvt" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = http_req(
        addr,
        Method::POST,
        "/api/studio/import/rvt?mode=replace&filename=roundtrip.rvt",
        Some(&tok),
        Some("application/octet-stream"),
        rvt_bytes,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (_, rt_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    let rt_scene: StudioSceneResponse = serde_json::from_slice(&rt_bytes).expect("rt scene");
    assert_eq!(rt_scene.elements.len(), 3);
    assert!(rt_scene.elements.iter().any(|e| {
        e.category == "Wall"
            && (e.yaw_rad - 15.0_f64.to_radians()).abs() < 1e-5
            && (e.arc_sagitta_m - 1.4).abs() < 1e-5
            && e.material_name == "Sandstone Ashlar"
            && e.mesh_triangles_m.as_ref().map_or(0, Vec::len) >= 32
    }));
    assert!(rt_scene.elements.iter().any(|e| {
        e.category == "Floor"
            && (e.cantilever_m - 3.2).abs() < 1e-5
            && e.material_name == "Board-Formed Concrete"
            && e.mesh_triangles_m.as_ref().map_or(0, Vec::len) >= 12
    }));
    assert!(rt_scene.elements.iter().any(|e| {
        e.category == "Roof"
            && (e.slope_deg - 30.0).abs() < 1e-5
            && e.material_name == "Standing Seam Zinc"
            && e.mesh_triangles_m.as_ref().map_or(0, Vec::len) >= 8
    }));

    // 5. Verify HTML & JS expose new interactive toolbar controls & 3D mesh renderer (zero innerHTML)
    let (st, html_bytes) = http_req(addr, Method::GET, "/", None, None, Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8(html_bytes).expect("utf8");
    assert!(html.contains("id=\"btn-new-project\""));
    assert!(html.contains("id=\"btn-delete-selected\""));
    assert!(html.contains("id=\"add-slope\""));
    assert!(html.contains("id=\"add-arc\""));
    assert!(html.contains("id=\"add-cantilever\""));
    assert!(html.contains("min=\"-60\" max=\"60\""));

    let (st, js_bytes) = http_req(addr, Method::GET, "/app.js", None, None, Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    let js = String::from_utf8(js_bytes).expect("utf8");
    assert!(js.contains("btn-new-project"));
    assert!(js.contains("btn-delete-selected"));
    assert!(js.contains("mesh_triangles_m"));
    assert!(js.contains("clipTriangleToSectionBox"));
    assert!(js.contains("anyModalOpen"));
    assert!(js.contains("256 * 1024 * 1024"));
    assert!(!js.contains("innerHTML"));
}
