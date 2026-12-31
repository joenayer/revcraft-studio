//! Regression TDD suite for Round 1 Real-Building QA Issues #2, #3, #4, #5.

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

async fn setup_app() -> (SocketAddr, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("qa_r1.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"qa-r1-issues-2-3-4-5-regression-secret-key-012345").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("qa-admin", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", "qa-admin", Role::Admin, now).expect("admin membership");
    let router = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    (addr, tok, dir)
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
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn api_json(addr: SocketAddr, tok: &str, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let s = body.map(|b| b.to_string());
    let (st, raw) = http_call(addr, method, uri, Some(tok), s.as_deref()).await;
    let val = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
    (st, val)
}

#[tokio::test]
async fn issue_2_and_3_ui_ribbon_and_authoring_static_contract() {
    let (addr, _tok, _dir) = setup_app().await;
    let (st_h, html) = http_call(addr, Method::GET, "/", None, None).await;
    assert_eq!(st_h, StatusCode::OK);
    let (st_j, js) = http_call(addr, Method::GET, "/app.js", None, None).await;
    assert_eq!(st_j, StatusCode::OK);

    // Issue #2: Compact auto-height header + discipline ribbon drawers (zero fixed 46px wrap trap)
    assert!(html.contains("grid-template-rows: auto 1fr 26px;"), "app grid must use auto header row");
    assert!(html.contains("class=\"toolbar-core\""), "missing primary toolbar-core");
    assert!(html.contains("class=\"ribbon-bar\""), "missing Revit-style ribbon-bar");
    assert!(html.contains("id=\"ribbon-drawer-specialized\""), "missing specialized ribbon drawer");
    assert!(!html.contains("onclick="), "strict CSP violation: inline onclick found");

    // Issue #3: Web UI authoring controls & Place Element Level selector
    assert!(html.contains("id=\"add-level-id\""), "missing Place Element Level selector");
    assert!(html.contains("id=\"btn-authoring-core\""), "missing authoring core button");
    assert!(html.contains("id=\"authoring-core-modal\""), "missing authoring core modal");
    let ac_start = html.find("id=\"authoring-core-modal\"").expect("authoring-core-modal start");
    assert!(!html[ac_start..].contains("style="), "authoring-core-modal must not contain inline style=");
    for ep in ["/api/studio/levels", "/api/studio/grids", "/api/studio/openings", "/api/studio/rooms/detect", "/api/studio/schedules/rooms"]
    {
        assert!(js.contains(ep), "studio_app.js missing wiring for {ep}");
    }
}

#[tokio::test]
async fn issue_3_place_element_infers_nearest_level_for_floor_top_and_walls() {
    let (addr, tok, _dir) = setup_app().await;
    let (st_rst, _) = api_json(addr, &tok, Method::POST, "/api/studio/scene/reset", Some(json!({}))).await;
    assert_eq!(st_rst, StatusCode::OK);

    let (st_lvl, lvl_body) = api_json(
        addr,
        &tok,
        Method::POST,
        "/api/studio/levels",
        Some(json!({"name": "Level 2", "elevation_m": 3.6, "building_story": true})),
    )
    .await;
    assert_eq!(st_lvl, StatusCode::CREATED, "create level failed: {lvl_body}");
    let l2_id = lvl_body["level"]["id"].as_u64().expect("level 2 id");

    // Floor slab at Base Z = 3.35m, Hgt Z = 0.25m -> top face at 3.60m = Level 2 (omitting level_id)
    let (st_fl, fl_body) = api_json(
        addr,
        &tok,
        Method::POST,
        "/api/studio/elements",
        Some(json!({
            "category": "Floor",
            "x_m": 0.0, "y_m": 0.0, "z_m": 3.35,
            "length_x_m": 10.0, "width_y_m": 8.0, "height_z_m": 0.25
        })),
    )
    .await;
    assert_eq!(st_fl, StatusCode::CREATED, "create floor failed: {fl_body}");
    assert_eq!(fl_body["level_name"].as_str(), Some("Level 2"), "L2 floor must infer Level 2, got: {fl_body}");

    // Wall with explicit level_id
    let (st_w, w_body) = api_json(
        addr,
        &tok,
        Method::POST,
        "/api/studio/elements",
        Some(json!({
            "category": "Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 3.6,
            "length_x_m": 10.0, "width_y_m": 0.2, "height_z_m": 3.0,
            "level_id": l2_id
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED, "create wall failed: {w_body}");
    assert_eq!(w_body["level_name"].as_str(), Some("Level 2"), "explicit level_id must set level_name");
}

#[tokio::test]
async fn issue_4_committed_rooms_excluded_from_qto_cost_and_hard_clashes() {
    let (addr, tok, _dir) = setup_app().await;
    let (st_rst, _) = api_json(addr, &tok, Method::POST, "/api/studio/scene/reset", Some(json!({}))).await;
    assert_eq!(st_rst, StatusCode::OK);

    // 4-wall 6m x 5m room enclosure + interior column
    for w in [
        json!({"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":6.0,"width_y_m":0.2,"height_z_m":3.0}),
        json!({"category":"Wall","x_m":0.0,"y_m":5.0,"z_m":0.0,"length_x_m":6.0,"width_y_m":0.2,"height_z_m":3.0}),
        json!({"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":0.2,"width_y_m":5.2,"height_z_m":3.0}),
        json!({"category":"Wall","x_m":5.8,"y_m":0.0,"z_m":0.0,"length_x_m":0.2,"width_y_m":5.2,"height_z_m":3.0}),
        json!({"category":"Column","x_m":2.8,"y_m":2.3,"z_m":0.0,"length_x_m":0.4,"width_y_m":0.4,"height_z_m":3.0}),
    ] {
        let (st, body) = api_json(addr, &tok, Method::POST, "/api/studio/elements", Some(w)).await;
        assert_eq!(st, StatusCode::CREATED, "place elem failed: {body}");
    }

    let (st_q0, q0) = api_json(addr, &tok, Method::GET, "/api/studio/schedules/qto", None).await;
    assert_eq!(st_q0, StatusCode::OK);
    let cost_before = q0["grand_total_cost_usd"].as_f64().unwrap();

    let (st_rm, rm_body) =
        api_json(addr, &tok, Method::POST, "/api/studio/rooms/detect", Some(json!({"apply": true, "auto_tag": true}))).await;
    assert_eq!(st_rm, StatusCode::CREATED, "detect rooms failed: {rm_body}");
    assert!(!rm_body["created_room_ids"].as_array().unwrap().is_empty(), "expected at least 1 committed room");

    // 5D QTO must NOT bill spatial rooms or classify them as generic "Element"
    let (st_q1, q1) = api_json(addr, &tok, Method::GET, "/api/studio/schedules/qto", None).await;
    assert_eq!(st_q1, StatusCode::OK);
    let cost_after = q1["grand_total_cost_usd"].as_f64().unwrap();
    assert!((cost_after - cost_before).abs() < 0.01, "rooms inflated QTO cost: before={cost_before} after={cost_after}");
    let subtotals = q1["category_subtotals"].as_array().unwrap();
    assert!(
        !subtotals.iter().any(|s| s["category"] == "Element" || s["category"] == "Room"),
        "rooms leaked into QTO subtotals: {subtotals:?}"
    );

    // 3D Clash detection must NOT report Hard clashes against spatial Rooms
    let (st_cl, cl_body) = api_json(addr, &tok, Method::GET, "/api/studio/clashes?tolerance_m=0.0", None).await;
    assert_eq!(st_cl, StatusCode::OK);
    let clashes = cl_body["clashes"].as_array().unwrap();
    assert!(
        !clashes.iter().any(|c| c["element_a_category"] == "Room"
            || c["element_b_category"] == "Room"
            || c["element_a_category"] == "Element"
            || c["element_b_category"] == "Element"),
        "spatial Room caused false-positive 3D clash: {clashes:?}"
    );
}

#[tokio::test]
async fn issue_5_parametric_roof_sketch_lines_use_plan_annotation_subcontext() {
    let (addr, tok, _dir) = setup_app().await;
    let (st_rst, _) = api_json(addr, &tok, Method::POST, "/api/studio/scene/reset", Some(json!({}))).await;
    assert_eq!(st_rst, StatusCode::OK);

    let (st_rf, rf_body) = api_json(
        addr,
        &tok,
        Method::POST,
        "/api/studio/roofs",
        Some(json!({
            "kind": "gable",
            "origin_m": [0.0, 0.0],
            "width_x_m": 12.0, "depth_y_m": 8.0,
            "slope_deg": 18.0, "eave_overhang_m": 0.5
        })),
    )
    .await;
    assert_eq!(st_rf, StatusCode::CREATED, "create roof failed: {rf_body}");

    let (st_ifc, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st_ifc, StatusCode::OK);

    assert!(
        ifc.contains("IFCGEOMETRICREPRESENTATIONSUBCONTEXT('Annotation','Model',*,*,*,*,#"),
        "missing PLAN_VIEW Annotation subcontext for sketch lines"
    );
    assert!(ifc.contains(",'Annotation','Curve2D',("), "sketch lines must use 'Annotation','Curve2D' on subcontext");
    assert!(!ifc.contains(",'FootPrint','Curve2D',("), "sketch lines must not attach FootPrint Curve2D directly to 3D Model context");
}
