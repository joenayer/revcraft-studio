//! Wave 17 TDD: Agent-Native MCP Parity for NYC DOB CD Package, Orthographic
//! Elevations/Sections, NYC BC Ch. 10 Life-Safety, and Zoning ZD1 (Tools 385-388,
//! 384 -> 388) + Round 3 Axis 2 P2 Hardenings (>99 level sheet-number collision
//! guard & NYC BC §1017 straight-line travel-distance disclosure).

use std::collections::HashSet;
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

async fn spawn_studio() -> (SocketAddr, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave17.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave17-dob-cd-mcp-parity-secret-key-32b").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");
    let viewer = auth.issue_jwt("bob-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "bob-viewer", Role::Viewer, now).expect("viewer role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, viewer, dir)
}

async fn send_raw(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder =
        Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
    let req_body = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&v).expect("serialize body"))
        }
        None => Body::empty(),
    };
    let req = builder.body(req_body).expect("request");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, bytes)
}

async fn mcp_call(addr: SocketAddr, token: &str, id: u64, method: &str, params: Value) -> (StatusCode, Value) {
    let (status, bytes) = send_raw(
        addr,
        Method::POST,
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })),
    )
    .await;
    let val: Value = serde_json::from_slice(&bytes).expect("mcp json");
    (status, val)
}

#[tokio::test]
async fn wave17_mcp_385_388_dob_cd_orthographic_life_safety_zoning_parity() {
    let (addr, _editor, viewer, _dir) = spawn_studio().await;

    // 1. tools/list must advertise 388 tools including all 4 new read-only Viewer+ tools.
    let (st_l, list_res) = mcp_call(addr, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_l, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 394, "Wave 17 must expose exactly 388 MCP tools (384 -> 388)");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "revcraft_export_dob_sheet_set",
        "revcraft_export_orthographic_view",
        "revcraft_analyze_nyc_life_safety",
        "revcraft_analyze_zoning_zd1",
    ] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // 2. revcraft_export_dob_sheet_set (Viewer+ read-only)
    let (st_pdf, pdf_res) = mcp_call(
        addr,
        &viewer,
        2,
        "tools/call",
        json!({
            "name": "revcraft_export_dob_sheet_set",
            "arguments": {
                "job_number": "M01234567-I1",
                "borough": "MANHATTAN",
                "sheet_size": "ARCH_D"
            }
        }),
    )
    .await;
    assert_eq!(st_pdf, StatusCode::OK);
    assert_eq!(pdf_res["result"]["isError"], false, "DOB sheet set MCP failed: {pdf_res}");
    let sc_pdf = &pdf_res["result"]["structuredContent"];
    assert_eq!(sc_pdf["pdf_version"], "1.7");
    assert_eq!(sc_pdf["job_number"], "M01234567-I1");
    assert!(sc_pdf["byte_length"].as_u64().unwrap() > 4000);
    let sheet_numbers: Vec<&str> = sc_pdf["sheet_numbers"].as_array().expect("sheet_numbers").iter().map(|s| s.as_str().unwrap()).collect();
    assert!(sheet_numbers.contains(&"T-001.00"));
    assert!(sheet_numbers.contains(&"Z-001.00"));
    assert!(sheet_numbers.contains(&"A-101.00"));
    assert!(sheet_numbers.contains(&"A-201.00"));
    assert!(sheet_numbers.contains(&"A-301.00"));
    assert!(sheet_numbers.contains(&"A-601.00"));
    assert!(sc_pdf["pdf_base64"].as_str().unwrap().starts_with("JVBERi0xLjc"));

    // Reject unknown field via strict schema / deny_unknown_fields
    let (st_bad, bad_res) = mcp_call(
        addr,
        &viewer,
        3,
        "tools/call",
        json!({
            "name": "revcraft_export_dob_sheet_set",
            "arguments": { "bogus_field": 123 }
        }),
    )
    .await;
    assert_eq!(st_bad, StatusCode::OK);
    assert_eq!(bad_res["result"]["isError"], true);

    // 3. revcraft_export_orthographic_view — elevation & angled section
    let (st_el, el_res) = mcp_call(
        addr,
        &viewer,
        4,
        "tools/call",
        json!({
            "name": "revcraft_export_orthographic_view",
            "arguments": { "view_type": "elevation", "direction": "north", "show_hidden": false }
        }),
    )
    .await;
    assert_eq!(st_el, StatusCode::OK);
    assert_eq!(el_res["result"]["isError"], false, "elevation MCP failed: {el_res}");
    assert_eq!(el_res["result"]["structuredContent"]["view_type"], "elevation");
    assert!(el_res["result"]["structuredContent"]["svg_preview"].as_str().unwrap().contains("<svg"));

    let (st_sec, sec_res) = mcp_call(
        addr,
        &viewer,
        5,
        "tools/call",
        json!({
            "name": "revcraft_export_orthographic_view",
            "arguments": { "view_type": "section", "axis": "x", "angle_deg": 15.0, "label": "B-B" }
        }),
    )
    .await;
    assert_eq!(st_sec, StatusCode::OK);
    assert_eq!(sec_res["result"]["isError"], false, "section MCP failed: {sec_res}");
    assert_eq!(sec_res["result"]["structuredContent"]["view_type"], "section");
    assert!(sec_res["result"]["structuredContent"]["svg_preview"].as_str().unwrap().contains("<svg"));

    // 4. revcraft_analyze_nyc_life_safety — includes NYC BC §1017 straight-line travel-distance note
    let (st_ls, ls_res) = mcp_call(
        addr,
        &viewer,
        6,
        "tools/call",
        json!({
            "name": "revcraft_analyze_nyc_life_safety",
            "arguments": { "sprinklered": true, "include_svg": true }
        }),
    )
    .await;
    assert_eq!(st_ls, StatusCode::OK);
    assert_eq!(ls_res["result"]["isError"], false, "life-safety MCP failed: {ls_res}");
    let sc_ls = &ls_res["result"]["structuredContent"];
    let method_note = sc_ls["report"]["travel_distance_method"].as_str().expect("travel_distance_method string");
    assert!(method_note.contains("NYC BC §1017"), "expected NYC BC §1017 interior-partition travel-distance note, got: {method_note}");
    assert!(sc_ls["svg_preview"].as_str().unwrap().contains("<svg"));

    // 5. revcraft_analyze_zoning_zd1 — includes DEP SCP takeoff & optional SVG
    let (st_zd, zd_res) = mcp_call(
        addr,
        &viewer,
        7,
        "tools/call",
        json!({
            "name": "revcraft_analyze_zoning_zd1",
            "arguments": { "zoning_district": "R8", "lot_width_m": 30.0, "lot_depth_m": 40.0, "include_svg": true }
        }),
    )
    .await;
    assert_eq!(st_zd, StatusCode::OK);
    assert_eq!(zd_res["result"]["isError"], false, "zoning ZD1 MCP failed: {zd_res}");
    let sc_zd = &zd_res["result"]["structuredContent"];
    assert_eq!(sc_zd["report"]["zoning_district"], "R8");
    assert!(sc_zd["report"]["dep_scp_takeoff"]["weighted_runoff_c"].as_f64().unwrap() > 0.0);
    assert!(sc_zd["svg_preview"].as_str().unwrap().contains("<svg"));
}

#[tokio::test]
async fn wave17_dob_sheet_numbering_never_collides_above_99_levels() {
    let (addr, editor, viewer, _dir) = spawn_studio().await;

    // Add 102 extra levels (total > 100 levels) to verify A-1xx floor plans never collide with A-201.00+.
    for i in 1..=102 {
        let (st, _) = send_raw(
            addr,
            Method::POST,
            "/api/studio/levels",
            &editor,
            Some(json!({
                "name": format!("Story {:03}", i + 10),
                "elevation_m": 3.5 * (i as f64 + 2.0)
            })),
        )
        .await;
        assert!(st.is_success(), "create level {i} failed: {st}");
    }

    let (st, res) = mcp_call(
        addr,
        &viewer,
        10,
        "tools/call",
        json!({
            "name": "revcraft_export_dob_sheet_set",
            "arguments": { "include_zoning": true, "include_elevations": true, "include_sections": true, "include_life_safety": true }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["result"]["isError"], false, "100+ level DOB export failed: {res}");
    let sheet_numbers: Vec<String> = res["result"]["structuredContent"]["sheet_numbers"]
        .as_array()
        .expect("sheet_numbers")
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let unique: HashSet<&String> = sheet_numbers.iter().collect();
    assert_eq!(unique.len(), sheet_numbers.len(), "sheet numbers collided above 99 levels: {sheet_numbers:?}");
    assert!(sheet_numbers.iter().any(|s| s == "A-199.01"), "expected overflow sheet A-199.01");
    assert!(sheet_numbers.iter().any(|s| s == "A-201.00"), "expected elevation sheet A-201.00");
}
