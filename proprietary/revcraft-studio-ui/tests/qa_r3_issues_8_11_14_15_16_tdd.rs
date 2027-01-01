//! RED-GREEN TDD regressions for White House QA Round 3 Slice 1:
//! - Issue #8  (P2): gbXML export synthesizes <Space> and <Surface> from committed Rooms & envelope
//! - Issue #11 (P1): 2D HLR SVG filters strictly by level and renders curved walls (arc_sagitta_m) as SVG <path> arcs
//! - Issue #14 (P2): Model Health Audit does not flag shared Stair/Railing family symbols as unplaced_elements
//! - Issue #15 (P2): Ribbon Row 1 #project-badge truncates long filenames with ellipsis so .toolbar-core never clips
//! - Issue #16 (P1): DXF export emits all levels with level-prefixed AIA layers, curved walls, rooms, stairs, MEP,
//!   and supports ?level_id= / ?level= filtering.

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
    let store = SqliteWorkshareStore::open(dir.path().join("qa_r3_s1.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"qa-r3-slice1-regression-secret-key-0123456789abcdef").expect("auth");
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

async fn reset_new_project(addr: SocketAddr, tok: &str) -> u32 {
    let (st, body) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(tok),
        Some(
            &json!({"project_name": "White House QA Slice 1", "base_level_name": "Ground Floor", "base_level_elevation_m": 0.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scene/reset failed: {body}");
    serde_json::from_str::<Value>(&body).expect("json")["base_level_id"].as_u64().expect("base_level_id") as u32
}

async fn add_box(
    addr: SocketAddr,
    tok: &str,
    category: &str,
    level_id: u32,
    min: [f64; 3],
    max: [f64; 3],
    arc_sagitta_m: Option<f64>,
) -> u32 {
    let mut payload = json!({
        "category": category,
        "level_id": level_id,
        "x_m": min[0],
        "y_m": min[1],
        "z_m": min[2],
        "length_x_m": max[0] - min[0],
        "width_y_m": max[1] - min[1],
        "height_z_m": max[2] - min[2],
    });
    if let Some(sag) = arc_sagitta_m {
        payload["arc_sagitta_m"] = json!(sag);
    }
    let (st, body) = http_call(addr, Method::POST, "/api/studio/elements", Some(tok), Some(&payload.to_string())).await;
    assert!(st == StatusCode::OK || st == StatusCode::CREATED, "add_box({category}) failed ({st}): {body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    v["element"]["id"].as_u64().or_else(|| v["element_id"].as_u64()).or_else(|| v["id"].as_u64()).expect("element id") as u32
}

#[allow(clippy::too_many_arguments)]
async fn add_enclosing_room(
    addr: SocketAddr,
    tok: &str,
    level_id: u32,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    z0: f64,
    z1: f64,
    prefix: &str,
    south_arc_sagitta: Option<f64>,
) {
    let t = 0.3;
    add_box(addr, tok, "Wall", level_id, [x0, y0, z0], [x1, y0 + t, z1], south_arc_sagitta).await;
    add_box(addr, tok, "Wall", level_id, [x0, y1 - t, z0], [x1, y1, z1], None).await;
    add_box(addr, tok, "Wall", level_id, [x0, y0, z0], [x0 + t, y1, z1], None).await;
    add_box(addr, tok, "Wall", level_id, [x1 - t, y0, z0], [x1, y1, z1], None).await;
    let (st, body) = http_call(
        addr,
        Method::POST,
        "/api/studio/rooms/detect",
        Some(tok),
        Some(&json!({"level_id": level_id, "apply": true, "auto_tag": false, "name_prefix": prefix}).to_string()),
    )
    .await;
    assert!(st == StatusCode::OK || st == StatusCode::CREATED, "rooms/detect({prefix}) failed ({st}): {body}");
}

#[tokio::test]
async fn tdd_issue_8_gbxml_exports_spaces_and_surfaces_from_rooms_and_envelope() {
    let (addr, tok, _dir) = setup_app().await;
    let lvl1 = reset_new_project(addr, &tok).await;

    add_enclosing_room(addr, &tok, lvl1, 0.0, 0.0, 10.0, 8.0, 0.0, 3.6, "EastRoom", None).await;
    add_box(addr, &tok, "Floor", lvl1, [0.0, 0.0, -0.3], [10.0, 8.0, 0.0], None).await;
    add_box(addr, &tok, "Roof", lvl1, [0.0, 0.0, 3.6], [10.0, 8.0, 4.0], None).await;

    let (st, gbxml) = http_call(addr, Method::GET, "/api/studio/export/gbxml", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "export/gbxml failed: {gbxml}");
    assert!(gbxml.contains("<Space id="), "gbXML must emit <Space> elements for committed rooms; got:\n{gbxml}");
    assert!(gbxml.contains("EastRoom"), "gbXML must include room name; got:\n{gbxml}");
    assert!(gbxml.contains("<Area>"), "gbXML must emit <Area>");
    assert!(gbxml.contains("<Volume>"), "gbXML must emit <Volume>");
    assert!(gbxml.contains("<Surface id="), "gbXML must emit envelope <Surface> elements; got:\n{gbxml}");
    assert!(gbxml.contains("surfaceType=\"ExteriorWall\""), "gbXML must emit ExteriorWall surface");
    assert!(gbxml.contains("surfaceType=\"Roof\""), "gbXML must emit Roof surface");
    assert!(gbxml.contains("surfaceType=\"SlabOnGrade\""), "gbXML must emit SlabOnGrade surface");
}

#[tokio::test]
async fn tdd_issue_14_model_health_audit_no_false_positive_unplaced_for_stair_and_railing_symbols() {
    let (addr, tok, _dir) = setup_app().await;
    let lvl1 = reset_new_project(addr, &tok).await;

    let (st_stair, body_stair) = http_call(
        addr,
        Method::POST,
        "/api/studio/stairs",
        Some(&tok),
        Some(
            &json!({
                "base_level_id": lvl1,
                "origin_m": [2.0, 2.0],
                "story_count": 1,
                "story_height_m": 3.6,
                "include_railings": true,
                "name": "Grand Stair"
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st_stair, StatusCode::CREATED, "create stair failed: {body_stair}");

    let (st, body) = http_call(addr, Method::GET, "/api/studio/audit/model-health", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "audit/model-health failed: {body}");
    let v: Value = serde_json::from_str(&body).expect("json");
    let unplaced = v["statistics"]["unplaced_elements"].as_u64().expect("unplaced_elements");
    assert_eq!(
        unplaced, 0,
        "shared Stair/Railing family symbols referenced by placed elements must NOT be flagged as unplaced_elements; got: {body}"
    );
    let findings = v["findings"].as_array().expect("findings");
    assert!(
        !findings.iter().any(|f| f["check"].as_str() == Some("unplaced_elements")),
        "unplaced_elements finding must not fire for valid Stair/Railing assemblies: {body}"
    );
}

#[tokio::test]
async fn tdd_issue_15_ribbon_project_badge_truncates_long_filename_without_overflow() {
    let (addr, _tok, _dir) = setup_app().await;
    let (st, html) = http_call(addr, Method::GET, "/", None, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st_js, js) = http_call(addr, Method::GET, "/app.js", None, None).await;
    assert_eq!(st_js, StatusCode::OK);

    assert!(
        html.contains("#project-badge") && html.contains("text-overflow: ellipsis"),
        "#project-badge CSS must truncate long filenames with text-overflow: ellipsis"
    );
    assert!(
        html.contains(".brand { display: flex; align-items: center; gap: 8px; font-weight: 600; letter-spacing: 0.2px; flex: 1 1 auto; min-width: 0; overflow: hidden; }"),
        ".brand must allow shrinking with min-width: 0 and overflow: hidden"
    );
    assert!(
        html.contains(".toolbar-core { display: flex; align-items: center; gap: 4px; flex-wrap: nowrap; overflow-x: auto; scrollbar-width: thin; flex-shrink: 0; }"),
        ".toolbar-core must have flex-shrink: 0 so project-badge cannot push Auth Token off-screen"
    );
    assert!(
        js.contains("projectBadgeEl.title =") || js.contains("getElementById('project-badge').title"),
        "studio_app.js must set title tooltip on #project-badge for full filename hover"
    );
}

#[tokio::test]
async fn tdd_issue_11_hlr_svg_per_level_filtering_and_curved_wall_arc_path() {
    let (addr, tok, _dir) = setup_app().await;
    let lvl1 = reset_new_project(addr, &tok).await;

    let (st_l, body_l) = http_call(
        addr,
        Method::POST,
        "/api/studio/levels",
        Some(&tok),
        Some(&json!({"name": "State Floor", "elevation_m": 3.80}).to_string()),
    )
    .await;
    assert_eq!(st_l, StatusCode::CREATED, "add level failed: {body_l}");
    let lvl2_id = serde_json::from_str::<Value>(&body_l).expect("json")["level"]["id"].as_u64().expect("level id") as u32;

    // Ground Floor room with curved South Oval wall (arc_sagitta_m = -2.40 m)
    add_enclosing_room(addr, &tok, lvl1, 10.0, 0.0, 20.0, 8.0, 0.0, 3.8, "Diplomatic", Some(-2.40)).await;
    // State Floor room on Level 2
    add_enclosing_room(addr, &tok, lvl2_id, 0.0, 12.0, 8.0, 19.0, 3.8, 7.6, "BlueRoom", None).await;

    // 1. Ground Floor HLR SVG must render the curved wall as an SVG <path> arc and exclude State Floor room
    let (st_s1, svg1) = http_call(addr, Method::GET, "/api/studio/sheets/hlr-svg?view=plan&level=Ground%20Floor", Some(&tok), None).await;
    assert_eq!(st_s1, StatusCode::OK, "hlr-svg Ground Floor failed: {svg1}");
    assert!(
        svg1.contains("data-wall-curve=\"arc\"") && svg1.contains("<path "),
        "curved wall (arc_sagitta_m = -2.40) must project as an SVG <path> arc; got:\n{svg1}"
    );
    assert!(svg1.contains("Diplomatic"), "Ground Floor plan must include Diplomatic room");
    assert!(!svg1.contains("BlueRoom"), "Ground Floor plan must NOT flatten State Floor's BlueRoom into Ground Floor");

    // 2. State Floor HLR SVG must include BlueRoom and exclude Ground Floor curved wall
    let (st_s2, svg2) = http_call(addr, Method::GET, "/api/studio/sheets/hlr-svg?view=plan&level=State%20Floor", Some(&tok), None).await;
    assert_eq!(st_s2, StatusCode::OK, "hlr-svg State Floor failed: {svg2}");
    assert!(svg2.contains("BlueRoom"), "State Floor plan must include BlueRoom");
    assert!(!svg2.contains("Diplomatic"), "State Floor plan must exclude Ground Floor room");
    assert!(!svg2.contains("data-wall-curve=\"arc\""), "State Floor plan must exclude Ground Floor curved wall");

    // 3. /api/studio/export/svg?level=Ground%20Floor must also support per-level filtering and curved wall <path>
    let (st_es, svg_exp) = http_call(addr, Method::GET, "/api/studio/export/svg?level=Ground%20Floor", Some(&tok), None).await;
    assert_eq!(st_es, StatusCode::OK, "export/svg?level=Ground Floor failed: {svg_exp}");
    assert!(svg_exp.contains("data-wall-curve=\"arc\""), "/api/studio/export/svg?level=... must project curved wall as <path> arc");
    assert!(!svg_exp.contains("BlueRoom"), "/api/studio/export/svg?level=Ground Floor must exclude State Floor");
}

#[tokio::test]
async fn tdd_issue_16_dxf_exports_all_levels_curved_walls_and_filtered_level() {
    let (addr, tok, _dir) = setup_app().await;
    let lvl1 = reset_new_project(addr, &tok).await;

    let (st_l, body_l) = http_call(
        addr,
        Method::POST,
        "/api/studio/levels",
        Some(&tok),
        Some(&json!({"name": "State Floor", "elevation_m": 3.80}).to_string()),
    )
    .await;
    assert_eq!(st_l, StatusCode::CREATED);
    let lvl2_id = serde_json::from_str::<Value>(&body_l).expect("json")["level"]["id"].as_u64().expect("level id") as u32;

    // Level 1: curved-wall room, window, stair, pipe
    add_enclosing_room(addr, &tok, lvl1, 0.0, 0.0, 10.0, 6.0, 0.0, 3.8, "MapRoom", Some(-2.0)).await;
    add_box(addr, &tok, "Window", lvl1, [2.0, 0.0, 1.0], [3.5, 0.3, 2.5], None).await;
    let (st_stair, _) = http_call(
        addr,
        Method::POST,
        "/api/studio/stairs",
        Some(&tok),
        Some(
            &json!({"base_level_id": lvl1, "origin_m": [4.0, 2.0], "story_count": 1, "story_height_m": 3.8, "include_railings": true})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st_stair, StatusCode::CREATED);
    add_box(addr, &tok, "Pipe", lvl1, [1.0, 4.0, 3.2], [9.0, 4.1, 3.3], None).await;

    // Level 2: room + duct
    add_enclosing_room(addr, &tok, lvl2_id, 0.0, 0.0, 10.0, 6.0, 3.8, 7.6, "StateDining", None).await;
    add_box(addr, &tok, "Duct", lvl2_id, [1.0, 3.0, 7.0], [9.0, 3.4, 7.3], None).await;

    // Unfiltered DXF must export BOTH levels with level-prefixed AIA layers, rooms, MEP, stairs, and curved wall vertices
    let (st_all, dxf_all) = http_call(addr, Method::GET, "/api/studio/export/dxf", Some(&tok), None).await;
    assert_eq!(st_all, StatusCode::OK, "export/dxf failed: {dxf_all}");
    assert!(dxf_all.contains("AC1009"), "must remain strict R12 AC1009 DXF");
    for base_layer in ["S-GRID", "A-WALL", "A-DOOR", "S-COLS", "A-DETL", "A-REVN"] {
        assert!(dxf_all.contains(&format!("2\n{base_layer}\n")), "base AIA layer {base_layer} must remain declared");
    }
    assert!(dxf_all.contains("L01-A-WALL"), "unfiltered DXF must include L01-A-WALL");
    assert!(dxf_all.contains("L02-A-WALL"), "unfiltered DXF must include L02-A-WALL (multi-level export!)");
    assert!(dxf_all.contains("L01-A-GLAZ"), "DXF must include window layer L01-A-GLAZ");
    assert!(dxf_all.contains("L01-A-FLOR-STRS"), "DXF must include stair layer L01-A-FLOR-STRS");
    assert!(dxf_all.contains("L01-P-PIPE"), "DXF must include pipe layer L01-P-PIPE");
    assert!(dxf_all.contains("L02-M-DUCT"), "DXF must include duct layer L02-M-DUCT");
    assert!(dxf_all.contains("L01-A-AREA-IDEN") && dxf_all.contains("L02-A-AREA-IDEN"), "DXF must emit room label layers for both levels");
    let vertex_count = dxf_all.matches("\n0\nVERTEX\n").count();
    assert!(vertex_count >= 50, "curved wall + multi-level elements should emit >= 50 VERTEXes, got {vertex_count}");

    // Filtered DXF (?level_id=<lvl2_id>) must include Level 2 and exclude Level 1 walls/rooms
    let (st_l2, dxf_l2) = http_call(addr, Method::GET, &format!("/api/studio/export/dxf?level_id={lvl2_id}"), Some(&tok), None).await;
    assert_eq!(st_l2, StatusCode::OK, "export/dxf?level_id failed: {dxf_l2}");
    assert!(dxf_l2.contains("L02-A-WALL") && dxf_l2.contains("L02-M-DUCT"), "L2 filtered DXF must contain Level 2 elements");
    assert!(!dxf_l2.contains("L01-A-WALL"), "L2 filtered DXF must exclude Level 1 walls");
}
