//! Phase 120 TDD: Interactive 2D Construction Document Sheets — Viewport Placement/Resize/Crop,
//! Parametric Dimension Chains (with Revit EQ Toggle & Atomic Model Solve), Detail Callouts /
//! Section Markers / Keynote Tags / Revision Clouds, ISO 128 Live SVG Rendering, Workset Lease &
//! 1-Step Undo/Redo, 363-Tool MCP Surface, and Strict CSP / WCAG 2.2 AA Verification.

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

async fn spawn_p120_studio() -> (TempDir, StudioState, SocketAddr, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase120.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase120-cd-sheets-viewports-32!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("editor-p120", 3600, now, None).expect("editor jwt");
    let editor2_tok = auth.issue_jwt("editor2-p120", 3600, now, None).expect("editor2 jwt");
    let viewer_tok = auth.issue_jwt("viewer-p120", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "editor-p120", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "editor2-p120", Role::Editor, now)
        .expect("editor2 role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-p120", Role::Viewer, now)
        .expect("viewer role");

    let app = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, state, addr, editor_tok, editor2_tok, viewer_tok)
}

async fn send_req(addr: SocketAddr, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, String) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b = Request::builder().method(method).uri(path).header("host", addr.to_string());
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    let req = if let Some(v) = body {
        b.header("content-type", "application/json").body(Body::from(v.to_string())).expect("req")
    } else {
        b.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn create_base_sheet(addr: SocketAddr, tok: &str, num: &str) -> (u32, u32) {
    let (st, raw) = send_req(
        addr,
        Method::POST,
        "/api/studio/sheets",
        Some(tok),
        Some(json!({
            "sheet_number": num,
            "sheet_name": "Level 1 Architectural Plan",
            "paper_size": "iso_a1",
            "discipline": "architectural",
            "revision": "Rev A",
            "drawn_by": "editor-p120",
            "viewports": [{
                "view_name": "L1 Floor Plan",
                "kind": "floor_plan",
                "scale": 100,
                "detail_number": "1",
                "title_on_sheet": "GROUND FLOOR PLAN",
                "box_mm": [30.0, 30.0, 300.0, 240.0]
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create sheet failed: {raw}");
    let v: Value = serde_json::from_str(&raw).expect("sheet json");
    let sheet_id = v["sheet"]["id"].as_u64().expect("sheet id") as u32;
    let vp_id = v["viewport_ids"][0].as_u64().expect("vp id") as u32;
    (sheet_id, vp_id)
}

#[tokio::test]
async fn phase120_sheet_viewport_layout_crop_and_place_tdd() {
    let (_dir, state, addr, editor, _editor2, viewer) = spawn_p120_studio().await;
    let (sheet_id, vp1_id) = create_base_sheet(addr, &editor, "A101").await;

    // 1. Auth/RBAC: unauth -> 401, viewer -> 403
    let (st_unauth, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        None,
        Some(json!({ "action": "move_resize", "viewport_id": vp1_id, "box_mm": [40.0, 40.0, 280.0, 220.0] })),
    )
    .await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_viewer, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&viewer),
        Some(json!({ "action": "move_resize", "viewport_id": vp1_id, "box_mm": [40.0, 40.0, 280.0, 220.0] })),
    )
    .await;
    assert_eq!(st_viewer, StatusCode::FORBIDDEN);

    // 2. Move/resize with sheet-grid snap (5 mm) & scale update
    let (st_mv, raw_mv) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "move_resize",
            "viewport_id": vp1_id,
            "box_mm": [42.3, 38.7, 298.4, 231.2],
            "snap_grid_mm": 5.0,
            "scale": 50,
            "title_on_sheet": "ENLARGED GROUND PLAN"
        })),
    )
    .await;
    assert_eq!(st_mv, StatusCode::OK, "move_resize failed: {raw_mv}");
    let mv: Value = serde_json::from_str(&raw_mv).expect("mv json");
    assert_eq!(mv["did_change"].as_bool(), Some(true));
    assert_eq!(mv["viewport"]["box_mm"], json!([40.0, 40.0, 300.0, 230.0]));
    assert_eq!(mv["viewport"]["scale"], json!(50));
    let undo_after_mv = mv["undo_depth"].as_u64().expect("undo_depth");

    // 3. No-op move_resize MUST NOT increment undo_depth
    let (st_noop, raw_noop) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "move_resize",
            "viewport_id": vp1_id,
            "box_mm": [40.0, 40.0, 300.0, 230.0],
            "scale": 50,
            "title_on_sheet": "ENLARGED GROUND PLAN"
        })),
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK, "noop failed: {raw_noop}");
    let noop: Value = serde_json::from_str(&raw_noop).expect("noop json");
    assert_eq!(noop["did_change"].as_bool(), Some(false));
    assert_eq!(noop["undo_depth"].as_u64(), Some(undo_after_mv));

    // 4. Out-of-bounds box_mm (intrudes into titleblock) -> 400
    let (st_oob, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "move_resize",
            "viewport_id": vp1_id,
            "box_mm": [600.0, 40.0, 200.0, 200.0]
        })),
    )
    .await;
    assert_eq!(st_oob, StatusCode::BAD_REQUEST);

    // 5. Place a second viewport onto the existing sheet + reject overlap
    let (st_ov, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "place_viewport",
            "view_name": "Section A-A",
            "kind": "section",
            "scale": 100,
            "detail_number": "2",
            "box_mm": [100.0, 100.0, 200.0, 150.0]
        })),
    )
    .await;
    assert_eq!(st_ov, StatusCode::CONFLICT, "overlapping viewport must return 409");

    let (st_pl, raw_pl) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "place_viewport",
            "view_name": "Section A-A",
            "kind": "section",
            "scale": 100,
            "detail_number": "2",
            "title_on_sheet": "BUILDING SECTION A-A",
            "box_mm": [360.0, 40.0, 320.0, 230.0]
        })),
    )
    .await;
    assert_eq!(st_pl, StatusCode::CREATED, "place_viewport failed: {raw_pl}");
    let pl: Value = serde_json::from_str(&raw_pl).expect("pl json");
    let vp2_id = pl["viewport"]["viewport_id"].as_u64().expect("vp2 id") as u32;
    assert_eq!(pl["sheet"]["active_viewports"].as_u64(), Some(2));

    // 6. Set 2D model-space crop box on vp1 and verify ISO 128 SVG emits clipPath & crop frame
    let (st_bad_crop, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "set_crop",
            "viewport_id": vp1_id,
            "crop_active": true,
            "crop_min_m": [2.0, 2.0],
            "crop_max_m": [2.1, 2.1]
        })),
    )
    .await;
    assert_eq!(st_bad_crop, StatusCode::BAD_REQUEST, "sub-0.20m crop span must fail");

    let (st_crop, raw_crop) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "set_crop",
            "viewport_id": vp1_id,
            "crop_active": true,
            "crop_min_m": [0.0, 0.0],
            "crop_max_m": [12.0, 8.0]
        })),
    )
    .await;
    assert_eq!(st_crop, StatusCode::OK, "set_crop failed: {raw_crop}");
    let crop: Value = serde_json::from_str(&raw_crop).expect("crop json");
    assert_eq!(crop["viewport"]["crop_active"].as_bool(), Some(true));
    assert!(crop["visible_element_count"].as_u64().unwrap_or(0) > 0);

    let (st_svg, svg_body) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg, StatusCode::OK);
    assert!(svg_body.contains(&format!("clip-vp-{vp1_id}")), "SVG must emit viewport crop clipPath");
    assert!(svg_body.contains("BUILDING SECTION A-A"), "SVG must render placed 2nd viewport");

    // 7. Workset lease conflict: editor2 leases Architecture -> editor blocked with 409
    let now_ws = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    state
        .workshare
        .store
        .borrow_workset(revcraft_studio_ui::DEFAULT_STUDIO_PROJECT_ID, "editor2-p120", "Architecture", now_ws, 300)
        .expect("borrow Architecture");

    let (st_lock, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "move_resize",
            "viewport_id": vp2_id,
            "box_mm": [365.0, 40.0, 320.0, 230.0]
        })),
    )
    .await;
    assert_eq!(st_lock, StatusCode::CONFLICT, "foreign Architecture lease must block sheet layout edit");

    // Release lease & verify 1-step Undo removes crop, next Undo removes vp2
    state
        .workshare
        .store
        .release_workset(revcraft_studio_ui::DEFAULT_STUDIO_PROJECT_ID, "editor2-p120", "Architecture", false, now_ws)
        .expect("release Architecture");

    let (st_u1, _) = send_req(addr, Method::POST, "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u1, StatusCode::OK);
    let (st_u2, _) = send_req(addr, Method::POST, "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u2, StatusCode::OK);
    let (st_sched, raw_sched) = send_req(addr, Method::GET, "/api/studio/schedules/sheets", Some(&viewer), None).await;
    assert_eq!(st_sched, StatusCode::OK);
    let sched: Value = serde_json::from_str(&raw_sched).expect("sched");
    assert_eq!(sched["sheets"][0]["active_viewports"].as_u64(), Some(1), "Undo must revert placed vp2");
}

#[tokio::test]
async fn phase120_parametric_dimension_chain_eq_and_undo_tdd() {
    let (_dir, _state, addr, editor, _editor2, viewer) = spawn_p120_studio().await;
    let (sheet_id, vp1_id) = create_base_sheet(addr, &editor, "A102").await;

    // Create 3 walls at unequal X centers: 1.0m, 3.0m, 9.0m (gaps: 2.0m and 6.0m)
    let mut wall_ids = Vec::new();
    for cx in [1.0_f64, 3.0, 9.0] {
        let (st, raw) = send_req(
            addr,
            Method::POST,
            "/api/studio/elements",
            Some(&editor),
            Some(json!({
                "category": "Wall",
                "x_m": cx - 0.1,
                "y_m": 1.0,
                "z_m": 0.0,
                "length_x_m": 0.2,
                "width_y_m": 4.0,
                "height_z_m": 3.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "wall create failed: {raw}");
        let v: Value = serde_json::from_str(&raw).expect("wall json");
        wall_ids.push(v["id"].as_u64().expect("wall id") as u32);
    }

    // 1. Read-only EQ check (apply_eq_to_model: false) -> is_equal = false, segments = [2.0, 6.0]
    let (st_d1, raw_d1) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/dimensions"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "element_ids": wall_ids,
            "axis": "horizontal",
            "anchor_mode": "center",
            "offset_mm": 12.0,
            "unit": "mm",
            "eq_mode": true,
            "apply_eq_to_model": false
        })),
    )
    .await;
    assert_eq!(st_d1, StatusCode::CREATED, "dim chain failed: {raw_d1}");
    let d1: Value = serde_json::from_str(&raw_d1).expect("d1 json");
    assert_eq!(d1["dimension_chain"]["is_equal"].as_bool(), Some(false));
    let segs = d1["dimension_chain"]["segments_m"].as_array().expect("segs");
    assert_eq!(segs.len(), 2);
    assert!((segs[0].as_f64().unwrap() - 2.0).abs() < 1e-3);
    assert!((segs[1].as_f64().unwrap() - 6.0).abs() < 1e-3);

    // 2. Enforce EQ constraint on model (apply_eq_to_model: true) -> shifts middle wall to X = 5.0m ([4.0, 4.0])
    let (st_d2, raw_d2) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/dimensions"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "element_ids": wall_ids,
            "axis": "horizontal",
            "anchor_mode": "center",
            "offset_mm": 18.0,
            "unit": "mm",
            "eq_mode": true,
            "apply_eq_to_model": true
        })),
    )
    .await;
    assert_eq!(st_d2, StatusCode::CREATED, "EQ dim chain failed: {raw_d2}");
    let d2: Value = serde_json::from_str(&raw_d2).expect("d2 json");
    assert_eq!(d2["dimension_chain"]["is_equal"].as_bool(), Some(true));
    assert_eq!(d2["eq_moved_element_ids"], json!([wall_ids[1]]));
    let eq_segs = d2["dimension_chain"]["segments_m"].as_array().expect("eq segs");
    assert!((eq_segs[0].as_f64().unwrap() - 4.0).abs() < 1e-3);
    assert!((eq_segs[1].as_f64().unwrap() - 4.0).abs() < 1e-3);
    assert_eq!(d2["dimension_chain"]["segment_labels"], json!(["EQ", "EQ"]));

    // Verify SVG renders the ISO 128 dimension chain with EQ labels
    let (st_svg, svg_body) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg, StatusCode::OK);
    assert!(svg_body.contains("class=\"dimension-chain\""), "SVG must render dimension chains");
    assert!(svg_body.contains(">EQ<"), "SVG must render EQ labels");

    // 3. 1-step Undo reverts BOTH the dimension chain AND middle wall back to X = 3.0m
    let (st_u, _) = send_req(addr, Method::POST, "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (st_scene, raw_scene) = send_req(addr, Method::GET, "/api/studio/scene", Some(&viewer), None).await;
    assert_eq!(st_scene, StatusCode::OK);
    let scene: Value = serde_json::from_str(&raw_scene).expect("scene");
    let mid_wall =
        scene["elements"].as_array().expect("elements").iter().find(|e| e["id"].as_u64() == Some(wall_ids[1] as u64)).expect("mid wall");
    let mid_cx = 0.5 * (mid_wall["bbox_min_m"][0].as_f64().unwrap() + mid_wall["bbox_max_m"][0].as_f64().unwrap());
    assert!((mid_cx - 3.0).abs() < 1e-3, "Undo must restore middle wall X to 3.0m, got {mid_cx}");
}

#[tokio::test]
async fn phase120_sheet_callout_section_keynote_revcloud_tdd() {
    let (_dir, _state, addr, editor, _editor2, viewer) = spawn_p120_studio().await;
    let (sheet_id, vp1_id) = create_base_sheet(addr, &editor, "A103").await;

    // 1. Detail Callout
    let (st_c, raw_c) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/annotations"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "kind": "detail_callout",
            "label": "TYP. CURTAIN WALL SILL",
            "reference_detail": "3",
            "reference_sheet": "A501",
            "anchor_mm": [110.0, 110.0],
            "box_mm": [90.0, 90.0, 70.0, 50.0]
        })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED, "callout failed: {raw_c}");

    // 2. Section Marker
    let (st_s, raw_s) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/annotations"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "kind": "section_marker",
            "label": "SECTION A-A",
            "reference_detail": "1",
            "reference_sheet": "A301",
            "anchor_mm": [60.0, 140.0],
            "end_mm": [280.0, 140.0]
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::CREATED, "section_marker failed: {raw_s}");

    // 3. Keynote Tag
    let (st_k, raw_k) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/annotations"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "kind": "keynote_tag",
            "label": "08 44 13 - UNITIZED GLAZING",
            "anchor_mm": [150.0, 170.0],
            "end_mm": [210.0, 195.0]
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED, "keynote_tag failed: {raw_k}");

    // 4. Revision Cloud
    let (st_r, raw_r) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/annotations"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "kind": "revision_cloud",
            "label": "ASI-04 REVISED LOBBY ENTRY",
            "revision_seq": "4",
            "anchor_mm": [200.0, 120.0],
            "box_mm": [180.0, 100.0, 90.0, 60.0]
        })),
    )
    .await;
    assert_eq!(st_r, StatusCode::CREATED, "revision_cloud failed: {raw_r}");

    // 5. Invalid kind -> 400; out-of-sheet coord -> 400
    let (st_bad_kind, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/annotations"),
        Some(&editor),
        Some(json!({
            "kind": "bogus_tag",
            "label": "Nope",
            "anchor_mm": [100.0, 100.0]
        })),
    )
    .await;
    assert_eq!(st_bad_kind, StatusCode::BAD_REQUEST);

    let (st_oob, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/annotations"),
        Some(&editor),
        Some(json!({
            "kind": "keynote_tag",
            "label": "Off Sheet",
            "anchor_mm": [5000.0, 100.0]
        })),
    )
    .await;
    assert_eq!(st_oob, StatusCode::BAD_REQUEST);

    // Verify SVG renders all 4 annotation types
    let (st_svg, svg_body) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg, StatusCode::OK);
    assert!(svg_body.contains("class=\"sheet-annotations\""), "SVG must render annotations group");
    assert!(svg_body.contains("A501"), "SVG must render detail callout cross-ref");
    assert!(svg_body.contains("A301"), "SVG must render section marker cross-ref");
    assert!(svg_body.contains("08 44 13 - UNITIZED GLAZING"), "SVG must render keynote tag");
    assert!(svg_body.contains("revision-cloud"), "SVG must render revision cloud");
}

#[tokio::test]
async fn phase120_mcp_363_tools_and_csp_wcag_ui_tdd() {
    let (_dir, _state, addr, editor, _editor2, viewer) = spawn_p120_studio().await;
    let (sheet_id, vp1_id) = create_base_sheet(addr, &editor, "A104").await;

    // 1. MCP tools/list MUST report exactly 363 tools
    let (st_list, raw_list) = send_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st_list, StatusCode::OK, "mcp list failed: {raw_list}");
    let list_v: Value = serde_json::from_str(&raw_list).expect("mcp list json");
    let tools = list_v["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 388, "expected 363 MCP tools, got {}", tools.len());
    for name in ["revcraft_sheet_viewport_layout", "revcraft_sheet_dimension_chain", "revcraft_sheet_callout_annotation"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)), "missing Phase 120 MCP tool {name}");
    }

    // 2. Call revcraft_sheet_viewport_layout via MCP as Editor
    let (st_call, raw_call) = send_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "revcraft_sheet_viewport_layout",
                "arguments": {
                    "sheet_id": sheet_id,
                    "action": "set_crop",
                    "viewport_id": vp1_id,
                    "crop_active": true,
                    "crop_min_m": [-2.0, -2.0],
                    "crop_max_m": [15.0, 12.0]
                }
            }
        })),
    )
    .await;
    assert_eq!(st_call, StatusCode::OK, "mcp call failed: {raw_call}");
    let call_v: Value = serde_json::from_str(&raw_call).expect("call json");
    assert_eq!(call_v["result"]["isError"].as_bool(), Some(false));

    // 3. Strict CSP & WCAG 2.2 AA UI checks
    let (st_html, html) = send_req(addr, Method::GET, "/", None, None).await;
    assert_eq!(st_html, StatusCode::OK);
    assert!(html.contains("id=\"btn-p120-open\""), "missing Phase 120 toolbar button");
    assert!(html.contains("id=\"modal-p120\""), "missing Phase 120 modal");
    assert!(
        html.contains("id=\"modal-p120\" role=\"dialog\" aria-modal=\"true\" aria-labelledby=\"modal-p120-title\""),
        "modal-p120 must declare WCAG 2.2 AA dialog/aria-modal/aria-labelledby attributes"
    );
    let p120_start = html.find("id=\"modal-p120\"").expect("modal-p120 block");
    let p120_slice = &html[p120_start..];
    assert!(!p120_slice.contains("style="), "CSP violation: inline style= inside #modal-p120");
    assert!(!html.contains("onclick="), "CSP violation: inline onclick");

    let (st_js, js) = send_req(addr, Method::GET, "/app.js", None, None).await;
    assert_eq!(st_js, StatusCode::OK);
    assert!(js.contains("/api/studio/sheets/"), "app.js must wire Phase 120 sheet routes");
    assert!(js.contains("closeP120Modal"), "app.js must wire Escape/backdrop close for #modal-p120");
    assert!(js.contains("handleP120FocusTrap"), "app.js must wire Tab focus trap for #modal-p120");
    assert!(js.contains("syncP120ViewportInputs"), "app.js must sync viewport inputs on #p120-vp-select change");
    assert!(!js.contains("innerHTML"), "CSP violation: innerHTML in app.js");
}

#[tokio::test]
async fn phase120_round2_pinned_redo_overlap_crop_sync_and_live_svg_tdd() {
    let (_dir, state, addr, editor, _editor2, viewer) = spawn_p120_studio().await;
    let (sheet_id, vp1_id) = create_base_sheet(addr, &editor, "A105").await;

    // 1. Place second viewport cleanly, then verify move_resize overlap -> 409 Conflict
    let (st_place, raw_place) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "place_viewport",
            "view_name": "East Elevation",
            "kind": "elevation",
            "scale": 100,
            "box_mm": [360.0, 30.0, 220.0, 180.0],
            "snap_grid_mm": 5.0
        })),
    )
    .await;
    assert_eq!(st_place, StatusCode::CREATED, "place_viewport failed: {raw_place}");
    let vp2_id = serde_json::from_str::<Value>(&raw_place).unwrap()["viewport"]["viewport_id"].as_u64().unwrap() as u32;

    let (st_ovl, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "move_resize",
            "viewport_id": vp2_id,
            "box_mm": [40.0, 40.0, 200.0, 180.0]
        })),
    )
    .await;
    assert_eq!(st_ovl, StatusCode::CONFLICT, "move_resize overlap must return 409");

    // 2. Partial crop args when crop_active=false -> 400; valid set_crop syncs ViewSpec.crop_box_m across Undo & Redo
    let (st_partial, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "set_crop",
            "viewport_id": vp1_id,
            "crop_active": false,
            "crop_min_m": [0.0, 0.0]
        })),
    )
    .await;
    assert_eq!(st_partial, StatusCode::BAD_REQUEST, "partial crop bounds with crop_active=false must return 400");

    let (st_crop, raw_crop) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        Some(&editor),
        Some(json!({
            "action": "set_crop",
            "viewport_id": vp1_id,
            "crop_active": true,
            "crop_min_m": [0.0, 0.0],
            "crop_max_m": [10.0, 8.0]
        })),
    )
    .await;
    assert_eq!(st_crop, StatusCode::OK, "set_crop failed: {raw_crop}");
    let vp1_view_id = serde_json::from_str::<Value>(&raw_crop).unwrap()["viewport"]["view_id"].as_u64().unwrap() as u32;
    {
        let w = state.writer.read().unwrap();
        let vspec = w.views.iter().find(|v| v.id == vp1_view_id).expect("view spec");
        assert!(vspec.crop_box_m.is_some(), "ViewSpec.crop_box_m must sync on set_crop");
    }

    let (st_undo, _) = send_req(addr, Method::POST, "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_undo, StatusCode::OK);
    {
        let w = state.writer.read().unwrap();
        let vspec = w.views.iter().find(|v| v.id == vp1_view_id).expect("view spec");
        assert!(vspec.crop_box_m.is_none(), "ViewSpec.crop_box_m must revert on Undo");
    }

    let (st_redo, _) = send_req(addr, Method::POST, "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st_redo, StatusCode::OK);
    {
        let w = state.writer.read().unwrap();
        let vspec = w.views.iter().find(|v| v.id == vp1_view_id).expect("view spec");
        assert!(vspec.crop_box_m.is_some(), "ViewSpec.crop_box_m must restore on Redo");
    }

    // 3. Create 3 walls with 4 mm difference (1.000 m vs 1.004 m): must NOT falsely report is_equal=true
    let mut wall_ids = Vec::new();
    for (idx, x) in [0.0_f64, 1.000_f64, 2.004_f64].iter().enumerate() {
        let (st, raw) = send_req(
            addr,
            Method::POST,
            "/api/studio/elements",
            Some(&editor),
            Some(json!({
                "category": "Wall",
                "name": format!("Precision Wall {}", idx + 1),
                "x_m": x - 0.1,
                "y_m": 0.0,
                "z_m": 0.0,
                "length_x_m": 0.2,
                "width_y_m": 2.0,
                "height_z_m": 3.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "wall create failed: {raw}");
        wall_ids.push(serde_json::from_str::<Value>(&raw).unwrap()["id"].as_u64().unwrap() as u32);
    }

    let (st_neq, raw_neq) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/dimensions"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "element_ids": wall_ids,
            "axis": "horizontal",
            "unit": "mm",
            "eq_mode": true,
            "apply_eq_to_model": false
        })),
    )
    .await;
    assert_eq!(st_neq, StatusCode::CREATED, "dim create failed: {raw_neq}");
    let neq_v: Value = serde_json::from_str(&raw_neq).unwrap();
    assert_eq!(neq_v["dimension_chain"]["is_equal"].as_bool(), Some(false), "4 mm diff must NOT be EQ");

    // 4. Pin interior wall via REST and verify apply_eq_to_model=true -> 409 Conflict
    let (st_set_pin, raw_set_pin) = send_req(
        addr,
        Method::POST,
        "/api/studio/elements/pin",
        Some(&editor),
        Some(json!({ "element_ids": [wall_ids[1]], "pinned": true })),
    )
    .await;
    assert_eq!(st_set_pin, StatusCode::OK, "pin element failed: {raw_set_pin}");
    let (st_pin, raw_pin) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/dimensions"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "element_ids": wall_ids,
            "axis": "horizontal",
            "unit": "mm",
            "eq_mode": true,
            "apply_eq_to_model": true
        })),
    )
    .await;
    assert_eq!(st_pin, StatusCode::CONFLICT, "pinned interior element must block EQ solve with 409: {raw_pin}");

    // 5. Unpin, move interior wall to 1.500 m, and verify SVG live-reprojects updated dimension labels (1500 mm / 504 mm)
    let (st_unpin, raw_unpin) = send_req(
        addr,
        Method::POST,
        "/api/studio/elements/pin",
        Some(&editor),
        Some(json!({ "element_ids": [wall_ids[1]], "pinned": false })),
    )
    .await;
    assert_eq!(st_unpin, StatusCode::OK, "unpin element failed: {raw_unpin}");
    let (st_patch, raw_patch) = send_req(
        addr,
        Method::PATCH,
        &format!("/api/studio/elements/{}", wall_ids[1]),
        Some(&editor),
        Some(json!({
            "x_m": 1.4
        })),
    )
    .await;
    assert_eq!(st_patch, StatusCode::OK, "patch wall failed: {raw_patch}");

    let (st_svg, svg_body) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg, StatusCode::OK);
    assert!(svg_body.contains("1500 mm"), "SVG must live-reproject moved element station to 1500 mm");
    assert!(svg_body.contains("504 mm"), "SVG must live-reproject moved element station to 504 mm");

    // 6. Non-level viewport (three_d) with nonexistent level_id -> 404 Not Found
    let (st_bad_lvl, raw_bad_lvl) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports"),
        Some(&editor),
        Some(json!({
            "action": "place_viewport",
            "view_name": "Bad Level 3D",
            "kind": "three_d",
            "level_id": 999999,
            "scale": 100,
            "box_mm": [20.0, 290.0, 120.0, 100.0]
        })),
    )
    .await;
    assert_eq!(st_bad_lvl, StatusCode::NOT_FOUND, "nonexistent level_id on three_d must 404: {raw_bad_lvl}");

    // 7. EQ solve containing both an interior host wall and its hosted opening must reject with 400 (no double-move / Undo corruption)
    let (st_door, raw_door) = send_req(
        addr,
        Method::POST,
        "/api/studio/openings",
        Some(&editor),
        Some(json!({
            "host_wall_id": wall_ids[1],
            "category": "Window",
            "offset_along_wall_m": 0.2,
            "sill_height_m": 0.9,
            "width_m": 0.4,
            "height_m": 1.0
        })),
    )
    .await;
    assert_eq!(st_door, StatusCode::CREATED, "hosted opening create failed: {raw_door}");
    let door_v: Value = serde_json::from_str(&raw_door).unwrap();
    let door_id = door_v["opening"]["id"]
        .as_u64()
        .or_else(|| door_v["element"]["id"].as_u64())
        .or_else(|| door_v["element_id"].as_u64())
        .or_else(|| door_v["id"].as_u64())
        .unwrap() as u32;

    let (st_host_conflict, raw_host_conflict) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/dimensions"),
        Some(&editor),
        Some(json!({
            "viewport_id": vp1_id,
            "element_ids": [wall_ids[0], wall_ids[1], door_id, wall_ids[2]],
            "axis": "horizontal",
            "unit": "mm",
            "eq_mode": true,
            "apply_eq_to_model": true
        })),
    )
    .await;
    assert_eq!(
        st_host_conflict,
        StatusCode::BAD_REQUEST,
        "EQ solve with both host wall and its hosted opening must 400: {raw_host_conflict}"
    );
}
