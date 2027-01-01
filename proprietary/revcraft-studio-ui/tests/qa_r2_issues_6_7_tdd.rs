//! Round 2 Real-Building QA regression TDD suite covering:
//! - Issue #6 (P1): IFC4 round-trip import preserves Stairs (Stair/StairRun/StairLanding),
//!   Railings (IfcRailing), Rooms (IfcSpace), and Column vs StructuralColumn fidelity (0 skipped).
//! - Issue #7 (P2): Ribbon Row 1 (.toolbar-core) fits cleanly within 1440px without hiding
//!   Export .RVT, IFC4, Sync to Cloud, or Auth Token behind horizontal overflow.

use std::collections::BTreeMap;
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
    let store = SqliteWorkshareStore::open(dir.path().join("qa_r2.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"qa-r2-issues-6-7-regression-secret-key-0123456789").expect("auth");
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

async fn http_post_raw(addr: SocketAddr, uri: &str, tok: &str, payload: Vec<u8>) -> (StatusCode, Value) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("host", "localhost")
        .header("authorization", format!("Bearer {tok}"))
        .header("content-type", "application/octet-stream")
        .body(Body::from(payload))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send_request");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let raw = String::from_utf8_lossy(&bytes).to_string();
    let val = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
    (status, val)
}

async fn api_json(addr: SocketAddr, tok: &str, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let s = body.map(|b| b.to_string());
    let (st, raw) = http_call(addr, method, uri, Some(tok), s.as_deref()).await;
    let val = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
    (st, val)
}

fn category_counts(scene: &Value) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    if let Some(arr) = scene["elements"].as_array() {
        for el in arr {
            let cat = el["category"].as_str().unwrap_or("Unknown").to_string();
            *counts.entry(cat).or_insert(0) += 1;
        }
    }
    counts
}

#[tokio::test]
async fn issue_6_ifc4_roundtrip_preserves_stairs_railings_rooms_and_column_categories() {
    let (addr, tok, _dir) = setup_app().await;

    // Reset to clean empty project
    let (st_rst, _) = api_json(addr, &tok, Method::POST, "/api/studio/scene/reset", Some(json!({}))).await;
    assert_eq!(st_rst, StatusCode::OK);

    // Add Level 2 at 3.6m
    let (st_l2, l2_body) = api_json(
        addr,
        &tok,
        Method::POST,
        "/api/studio/levels",
        Some(json!({"name": "Level 2", "elevation_m": 3.6, "building_story": true})),
    )
    .await;
    assert_eq!(st_l2, StatusCode::CREATED, "level 2 failed: {l2_body}");

    // Author a closed 4-wall room on Ground Floor
    let walls = [(0.0, 0.0, 6.0, 0.2), (0.0, 5.0, 6.0, 0.2), (0.0, 0.0, 0.2, 5.2), (5.8, 0.0, 0.2, 5.2)];
    for (x, y, lx, wy) in walls {
        let (st, b) = api_json(
            addr,
            &tok,
            Method::POST,
            "/api/studio/elements",
            Some(json!({
                "category": "Wall",
                "x_m": x, "y_m": y, "z_m": 0.0,
                "length_x_m": lx, "width_y_m": wy, "height_z_m": 3.6
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "wall failed: {b}");
    }

    // Detect and commit Room (IfcSpace)
    let (st_rm, rm_body) = api_json(addr, &tok, Method::POST, "/api/studio/rooms/detect", Some(json!({"apply": true}))).await;
    assert_eq!(st_rm, StatusCode::CREATED, "room detect failed: {rm_body}");
    assert!(rm_body["created_room_ids"].as_array().is_some_and(|a| !a.is_empty()), "expected committed room: {rm_body}");

    // Place 2 Architectural Columns (`Column`) and 1 Structural Column (`StructuralColumn`)
    for (cat, x) in [("Column", 1.0), ("Column", 4.0), ("StructuralColumn", 2.5)] {
        let (st, b) = api_json(
            addr,
            &tok,
            Method::POST,
            "/api/studio/elements",
            Some(json!({
                "category": cat,
                "x_m": x, "y_m": 2.0, "z_m": 0.0,
                "length_x_m": 0.4, "width_y_m": 0.4, "height_z_m": 3.6
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{cat} failed: {b}");
    }

    // Place a Switchback Stair (creates Stair, StairRun x2, StairLanding x1, Railing x4)
    let (st_stair, stair_body) = api_json(
        addr,
        &tok,
        Method::POST,
        "/api/studio/stairs",
        Some(json!({
            "name": "Main Switchback",
            "layout": "switchback",
            "origin_m": [8.0, 1.0],
            "story_height_m": 3.6,
            "run_width_m": 1.2,
            "max_riser_m": 0.18,
            "tread_depth_m": 0.28,
            "include_railings": true
        })),
    )
    .await;
    assert_eq!(st_stair, StatusCode::CREATED, "stair failed: {stair_body}");

    // Snapshot scene before IFC4 export
    let (st_s1, scene_before) = api_json(addr, &tok, Method::GET, "/api/studio/scene", None).await;
    assert_eq!(st_s1, StatusCode::OK);
    let counts_before = category_counts(&scene_before);
    let total_before: usize = counts_before.values().sum();
    assert_eq!(counts_before.get("Column").copied().unwrap_or(0), 2, "before counts: {counts_before:?}");
    assert_eq!(counts_before.get("StructuralColumn").copied().unwrap_or(0), 1, "before counts: {counts_before:?}");
    assert_eq!(counts_before.get("Stair").copied().unwrap_or(0), 1, "before counts: {counts_before:?}");
    assert_eq!(counts_before.get("StairRun").copied().unwrap_or(0), 2, "before counts: {counts_before:?}");
    assert_eq!(counts_before.get("StairLanding").copied().unwrap_or(0), 1, "before counts: {counts_before:?}");
    assert_eq!(counts_before.get("Railing").copied().unwrap_or(0), 4, "before counts: {counts_before:?}");
    assert!(counts_before.get("Room").copied().unwrap_or(0) >= 1, "before counts: {counts_before:?}");

    // Export IFC4
    let (st_exp, ifc_text) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st_exp, StatusCode::OK);
    assert!(ifc_text.contains("IFCSTAIR("));
    assert!(ifc_text.contains("IFCSTAIRFLIGHT("));
    assert!(ifc_text.contains("IFCRAILING("));
    assert!(ifc_text.contains("IFCSPACE("));

    // Re-import that exact IFC4 in replace mode
    let (st_imp, imp_body) =
        http_post_raw(addr, "/api/studio/import/ifc?mode=replace&filename=roundtrip_r2.ifc", &tok, ifc_text.into_bytes()).await;
    assert_eq!(st_imp, StatusCode::OK, "IFC import failed: {imp_body}");
    let skipped_notes: Vec<&str> =
        imp_body["skipped_notes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    for note in &skipped_notes {
        assert!(
            !note.contains("category not mapped to studio 3D box") && !note.contains("non-finite or incomplete geometry"),
            "unexpected element drop note during Studio IFC4 round-trip: {note} (all notes: {skipped_notes:?})"
        );
    }
    assert_eq!(
        imp_body["imported_count"].as_u64(),
        Some(total_before as u64),
        "expected all {total_before} elements imported, got: {imp_body}"
    );

    // Snapshot scene after IFC4 round-trip and assert exact per-category fidelity
    let (st_s2, scene_after) = api_json(addr, &tok, Method::GET, "/api/studio/scene", None).await;
    assert_eq!(st_s2, StatusCode::OK);
    let counts_after = category_counts(&scene_after);
    assert_eq!(
        counts_after, counts_before,
        "IFC4 round-trip category counts drifted!\nbefore: {counts_before:?}\nafter:  {counts_after:?}"
    );
}

#[tokio::test]
async fn issue_7_ribbon_row_1_compact_without_1440px_overflow() {
    let (addr, _tok, _dir) = setup_app().await;
    let (st, html) = http_call(addr, Method::GET, "/", None, None).await;
    assert_eq!(st, StatusCode::OK);

    // Extract .toolbar-core block
    let tc_start = html.find("class=\"toolbar-core\"").expect("toolbar-core start");
    let tc_end = html[tc_start..].find("</div>").expect("toolbar-core end") + tc_start;
    let toolbar_core = &html[tc_start..tc_end];

    // Secondary actions must move into Discipline Ribbon drawers so Row 1 fits cleanly at 1440px
    assert!(
        !toolbar_core.contains("id=\"btn-p119-open\""),
        "3D Direct Manip should move from Row 1 toolbar-core into Modify & View drawer"
    );
    assert!(
        !toolbar_core.contains("id=\"btn-p120-open\""),
        "2D CD Sheets should move from Row 1 toolbar-core into Architecture & Docs drawer"
    );
    assert!(
        !toolbar_core.contains("id=\"btn-toggle-section-box\""),
        "Section Box toggle should move from Row 1 toolbar-core into Modify & View drawer"
    );

    // Primary export/sync/auth controls must remain directly in Row 1 toolbar-core
    for required in [
        "data-export-kind=\"rvt\"",
        "data-export-kind=\"ifc4\"",
        "id=\"btn-sync-cloud\"",
        "id=\"btn-open-auth\"",
        "id=\"btn-authoring-core\"",
    ] {
        assert!(toolbar_core.contains(required), "toolbar-core missing required primary control {required}");
    }

    // Moved controls must exist in the discipline ribbon drawers
    let modify_start = html.find("id=\"ribbon-drawer-modify\"").expect("modify drawer");
    let arch_start = html.find("id=\"ribbon-drawer-arch\"").expect("arch drawer");
    let struct_start = html.find("id=\"ribbon-drawer-struct\"").expect("struct drawer");
    assert!(html[modify_start..arch_start].contains("id=\"btn-p119-open\""), "btn-p119-open missing from Modify & View drawer");
    assert!(
        html[modify_start..arch_start].contains("id=\"btn-toggle-section-box\""),
        "btn-toggle-section-box missing from Modify & View drawer"
    );
    assert!(html[arch_start..struct_start].contains("id=\"btn-p120-open\""), "btn-p120-open missing from Architecture & Docs drawer");

    // Strict CSP check
    assert!(!html.contains("onclick="), "strict CSP violation: inline onclick found");
}
