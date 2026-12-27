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
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioSceneResponse, StudioState, build_studio_router};
use serde_json::json;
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

async fn spawn_phase56_studio() -> (TempDir, SocketAddr, String, String) {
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
async fn phase56_ifc4_export_reset_import_roundtrips_curved_sloped_cantilever_yaw_and_materials() {
    let (_dir, addr, tok, viewer_tok) = spawn_phase56_studio().await;

    // 1. Reset to clean empty scene
    let (st, _) =
        json_req(addr, Method::POST, "/api/studio/scene/reset", &tok, Some(json!({"project_name": "Phase56 IFC4 Roundtrip"}))).await;
    assert_eq!(st, StatusCode::OK);

    // 2. Place a curved rotated wall with material
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Wall",
            "x_m": 1.0, "y_m": 2.0, "z_m": 0.0,
            "length_x_m": 6.0, "width_y_m": 0.25, "height_z_m": 3.0,
            "yaw_deg": 30.0,
            "arc_sagitta_m": 0.85,
            "material_name": "Board-Formed Concrete"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 3. Place a cantilevered slab with material
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Floor",
            "x_m": 1.0, "y_m": 2.0, "z_m": 3.0,
            "length_x_m": 6.0, "width_y_m": 4.0, "height_z_m": 0.3,
            "cantilever_m": 1.4,
            "material_name": "Post-Tensioned Slab"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 3b. Place a sloped roof with material
    let (st, roof_body) = json_req(
        addr,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Roof",
            "x_m": 1.0, "y_m": 2.0, "z_m": 6.0,
            "length_x_m": 6.0, "width_y_m": 4.0, "height_z_m": 0.3,
            "slope_deg": 22.5,
            "material_name": "Standing Seam Zinc"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let roof_created: serde_json::Value = serde_json::from_slice(&roof_body).expect("roof json");
    let roof_id = roof_created["id"].as_u64().expect("roof id");

    // 3c. Verify PATCH omitting material_name preserves it, and PATCH with "" clears it (then restore)
    let (st, _) = json_req(addr, Method::PATCH, &format!("/api/studio/elements/{roof_id}"), &tok, Some(json!({ "slope_deg": 22.5 }))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, s_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let sc: StudioSceneResponse = serde_json::from_slice(&s_bytes).expect("scene");
    assert_eq!(sc.elements.iter().find(|e| e.id == roof_id as u32).expect("roof").material_name, "Standing Seam Zinc");

    let (st, _) =
        json_req(addr, Method::PATCH, &format!("/api/studio/elements/{roof_id}"), &tok, Some(json!({ "material_name": "" }))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, s_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let sc: StudioSceneResponse = serde_json::from_slice(&s_bytes).expect("scene");
    assert_eq!(sc.elements.iter().find(|e| e.id == roof_id as u32).expect("roof").material_name, "");

    let (st, _) = json_req(
        addr,
        Method::PATCH,
        &format!("/api/studio/elements/{roof_id}"),
        &tok,
        Some(json!({ "material_name": "Standing Seam Zinc" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Export IFC4
    let (st, ifc_bytes) = http_req(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None, Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    let ifc_text = std::str::from_utf8(&ifc_bytes).expect("utf8 ifc");
    assert!(ifc_text.contains("IFCTRIANGULATEDFACESET("), "exported IFC4 must contain IFCTRIANGULATEDFACESET");
    assert!(ifc_text.contains("'Body','Tessellation'"), "exported IFC4 must use standard 'Body' identifier");
    assert!(ifc_text.contains("IFCMATERIAL('Board-Formed Concrete',$,$)"));
    assert!(ifc_text.contains("IFCMATERIAL('Post-Tensioned Slab',$,$)"));
    assert!(ifc_text.contains("IFCMATERIAL('Standing Seam Zinc',$,$)"));
    assert!(ifc_text.contains("'Pset_RevCraftGeometry'"));

    // 5. Viewer cannot import (403)
    let (st, _) = http_req(
        addr,
        Method::POST,
        "/api/studio/import/ifc?mode=replace&filename=roundtrip.ifc",
        Some(&viewer_tok),
        Some("application/octet-stream"),
        ifc_bytes.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 6. Malformed Pset_RevCraftGeometry (specifically out-of-bounds SlopeDeg) is rejected fail-closed with 400
    let tampered = ifc_text.replacen("'SlopeDeg',$,IFCREAL(0.000000)", "'SlopeDeg',$,IFCREAL(95.000000)", 1);
    assert_ne!(tampered, ifc_text, "tampered IFC4 must differ");
    let (st, _) = http_req(
        addr,
        Method::POST,
        "/api/studio/import/ifc?mode=replace&filename=tampered.ifc",
        Some(&tok),
        Some("application/octet-stream"),
        tampered.into_bytes(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Re-import valid IFC4 in replace mode
    let (st, _) = http_req(
        addr,
        Method::POST,
        "/api/studio/import/ifc?mode=replace&filename=roundtrip.ifc",
        Some(&tok),
        Some("application/octet-stream"),
        ifc_bytes,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 8. Verify GET /api/studio/scene restored yaw_rad, arc_sagitta_m, cantilever_m, slope_deg, material_name, and 3D meshes
    let (st, scene_bytes) = json_req(addr, Method::GET, "/api/studio/scene", &tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let scene: StudioSceneResponse = serde_json::from_slice(&scene_bytes).expect("scene json");
    assert_eq!(scene.elements.len(), 3, "expected 3 imported elements");

    let wall = scene.elements.iter().find(|e| e.category == "Wall").expect("imported wall");
    assert!((wall.yaw_rad - 30.0_f64.to_radians()).abs() < 1e-3, "yaw_rad lost on IFC4 round-trip");
    assert!((wall.arc_sagitta_m - 0.85).abs() < 1e-3, "arc_sagitta_m lost on IFC4 round-trip");
    assert_eq!(wall.material_name, "Board-Formed Concrete");
    assert!(wall.mesh_triangles_m.as_ref().is_some_and(|t| !t.is_empty()), "curved wall must regenerate mesh_triangles_m");

    let floor = scene.elements.iter().find(|e| e.category == "Floor").expect("imported floor");
    assert!((floor.cantilever_m - 1.4).abs() < 1e-3, "cantilever_m lost on IFC4 round-trip");
    assert_eq!(floor.material_name, "Post-Tensioned Slab");
    assert!(floor.mesh_triangles_m.as_ref().is_some_and(|t| !t.is_empty()), "cantilevered slab must regenerate mesh_triangles_m");

    let roof = scene.elements.iter().find(|e| e.category == "Roof").expect("imported roof");
    assert!((roof.slope_deg - 22.5).abs() < 1e-3, "slope_deg lost on IFC4 round-trip");
    assert_eq!(roof.material_name, "Standing Seam Zinc");
    assert!(roof.mesh_triangles_m.as_ref().is_some_and(|t| !t.is_empty()), "sloped roof must regenerate mesh_triangles_m");
}

#[tokio::test]
async fn phase56_ui_includes_material_inputs_filter_and_section_box_toolbar_toggle() {
    let (_dir, addr, _tok, _viewer_tok) = spawn_phase56_studio().await;

    let (st, html_bytes) = http_req(addr, Method::GET, "/", None, None, Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8(html_bytes).expect("utf8");
    assert!(html.contains("id=\"add-material\""), "Quick-Add must include #add-material");
    assert!(html.contains("id=\"elem-filter-input\""), "Elements panel must include #elem-filter-input");
    assert!(html.contains("aria-label=\"Filter elements\""), "Filter input must have aria-label");
    assert!(html.contains("id=\"btn-toggle-section-box\""), "Toolbar must include #btn-toggle-section-box");
    assert!(html.contains("aria-pressed=\"false\""), "Section Box toggle must have aria-pressed");

    let (st, js_bytes) = http_req(addr, Method::GET, "/app.js", None, None, Vec::new()).await;
    assert_eq!(st, StatusCode::OK);
    let js = String::from_utf8(js_bytes).expect("utf8");
    assert!(js.contains("edit-material"), "Properties inspector must include #edit-material");
    assert!(js.contains("elem-filter-input"), "JS must wire #elem-filter-input");
    assert!(js.contains("btn-toggle-section-box"), "JS must wire #btn-toggle-section-box");
    assert!(!js.contains("innerHTML"), "Strict CSP: zero innerHTML allowed");
}
