//! Wave 27 TRUE RED -> GREEN TDD suite:
//! - Issue #33 (P2): Reject physically impossible outdoor temperatures (`winter_c` / `summer_c` outside [-80, 70] °C or non-finite)
//!   on `GET /api/studio/schedules/energy` with HTTP 400 Bad Request.
//! - Issue #23 (P1): Paper-Space CAD Handoff Parity — emit strict DXF R12 (`AC1009`) with
//!   `BLOCKS`/`BLOCK`/`ENDBLK`, `INSERT`, `ARC` (door swings + curved walls), `HATCH` (solid cut-wall/column poché),
//!   `DIMENSION` (grid-to-grid + overall chains), and optional `?paper_space=true` sheet layouts
//!   (`T-001.00`, `A-101.00+`, `A-201.00`, `A-301.00`, `A-601.00`) with title blocks and `VIEWPORT` entities.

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave27.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave27-cad-dxf-energy-bounds-secret-key-0123456789").expect("auth");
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
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn qa33_energy_schedule_rejects_impossible_outdoor_temperatures() {
    let (addr, tok, _dir) = setup_app().await;

    // Physically impossible winter_c = -9999 (QA Round 14 repro) -> 400
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?winter_c=-9999", Some(&tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for winter_c=-9999, got {st}: {body}");

    // Physically impossible summer_c = 9999 -> 400
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?summer_c=9999", Some(&tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for summer_c=9999, got {st}: {body}");

    // Just outside inclusive [-80, 70] bounds -> 400
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?winter_c=-80.1", Some(&tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for winter_c=-80.1, got {st}: {body}");

    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?summer_c=70.1", Some(&tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for summer_c=70.1, got {st}: {body}");

    // Exact inclusive bounds [-80.0, 70.0] -> 200 OK
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?winter_c=-80.0&summer_c=70.0", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "expected 200 for inclusive bounds [-80, 70], got {st}: {body}");
    let v: Value = serde_json::from_str(&body).expect("valid json");
    assert_eq!(v["winter_outdoor_c"].as_f64(), Some(-80.0));
    assert_eq!(v["summer_outdoor_c"].as_f64(), Some(70.0));

    // Normal realistic NYC temperatures -> 200 OK
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?winter_c=-10.0&summer_c=35.0", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "expected 200 for realistic temperatures, got {st}: {body}");

    // Inverted temperatures (winter_c > summer_c) -> 400 Bad Request
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?winter_c=40.0&summer_c=10.0", Some(&tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 when winter_c > summer_c, got {st}: {body}");

    // Physically unrealistic lpd_limit_w_m2 (> 500 W/m2) -> 400 Bad Request
    let (st, body) = http_call(addr, Method::GET, "/api/studio/schedules/energy?lpd_limit_w_m2=501.0", Some(&tok), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for lpd_limit_w_m2=501, got {st}: {body}");
}

#[tokio::test]
async fn issue23_dxf_emits_blocks_insert_arc_hatch_dimension_strict_ac1009() {
    let (addr, tok, _dir) = setup_app().await;

    // Seed a door, window, and curved wall via /api/studio/elements so every CAD entity class is exercised.
    let (st_lvl, body_lvl) = http_call(
        addr,
        Method::POST,
        "/api/studio/levels",
        Some(&tok),
        Some(&json!({ "name": "Level W27", "elevation_m": 0.5 }).to_string()),
    )
    .await;
    assert_eq!(st_lvl, StatusCode::CREATED, "create level failed: {body_lvl}");
    let lvl1_id = serde_json::from_str::<Value>(&body_lvl).expect("level json")["level"]["id"].as_u64().expect("level id") as u32;

    let (st, body) = http_call(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&tok),
        Some(
            &json!({
                "category": "Wall",
                "level_id": lvl1_id,
                "x_m": 2.0,
                "y_m": 8.0,
                "z_m": 0.0,
                "length_x_m": 6.0,
                "width_y_m": 0.25,
                "height_z_m": 3.0,
                "arc_sagitta_m": 0.65
            })
            .to_string(),
        ),
    )
    .await;
    assert!(st.is_success(), "curved wall create failed ({st}): {body}");

    let (st, body) = http_call(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&tok),
        Some(
            &json!({
                "category": "Door",
                "level_id": lvl1_id,
                "x_m": 3.0,
                "y_m": 0.0,
                "z_m": 0.0,
                "length_x_m": 0.9144,
                "width_y_m": 0.2,
                "height_z_m": 2.1336
            })
            .to_string(),
        ),
    )
    .await;
    assert!(st.is_success(), "door create failed ({st}): {body}");

    let (st, body) = http_call(
        addr,
        Method::POST,
        "/api/studio/elements",
        Some(&tok),
        Some(
            &json!({
                "category": "Window",
                "level_id": lvl1_id,
                "x_m": 6.0,
                "y_m": 0.0,
                "z_m": 0.9,
                "length_x_m": 1.5,
                "width_y_m": 0.2,
                "height_z_m": 1.2
            })
            .to_string(),
        ),
    )
    .await;
    assert!(st.is_success(), "window create failed ({st}): {body}");

    let (st, dxf) = http_call(addr, Method::GET, "/api/studio/export/dxf", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "export/dxf failed: {dxf}");

    // Strict DXF R12 AC1009 invariants
    assert!(dxf.contains("$ACADVER\n1\nAC1009\n"), "must keep strict R12 AC1009 header");
    assert!(dxf.contains("$MEASUREMENT\n70\n1\n"), "must keep metric $MEASUREMENT=1");
    assert!(!dxf.contains("$INSUNITS"), "must NOT emit R2000+ $INSUNITS in AC1009 DXF");

    // BLOCKS section with reusable architectural symbol definitions
    assert!(dxf.contains("0\nSECTION\n2\nBLOCKS\n"), "must emit BLOCKS section");
    for blk in ["RC_DOOR_SWING", "RC_WINDOW_SYM", "RC_GRID_BUBBLE", "RC_NORTH_ARROW", "RC_TITLE_BLOCK"] {
        assert!(dxf.contains(&format!("0\nBLOCK\n8\n0\n2\n{blk}\n")), "missing BLOCK definition for {blk}");
    }
    assert!(dxf.contains("0\nENDBLK\n"), "must close BLOCK definitions with ENDBLK");

    // Rich CAD entities: ARC (door swing + curved wall), HATCH (cut wall/column poche), DIMENSION (grid chains), INSERT
    assert!(dxf.contains("0\nARC\n"), "must emit true DXF ARC entities for door swings and curved walls");
    assert!(dxf.contains("0\nHATCH\n"), "must emit HATCH solid poche for cut walls/columns");
    assert!(dxf.contains("0\nDIMENSION\n"), "must emit DIMENSION entities for grid-to-grid and overall chains");
    assert!(dxf.contains("0\nINSERT\n"), "must emit INSERT entities for reusable block symbols");
    assert!(dxf.contains("2\nRC_DOOR_SWING\n"), "must INSERT RC_DOOR_SWING");
    assert!(dxf.contains("2\nRC_WINDOW_SYM\n"), "must INSERT RC_WINDOW_SYM");
    assert!(dxf.contains("2\nRC_GRID_BUBBLE\n"), "must INSERT RC_GRID_BUBBLE");
    assert!(dxf.contains("2\nRC_NORTH_ARROW\n"), "must INSERT RC_NORTH_ARROW");

    // Default (without ?paper_space=true) must NOT emit PAPER_SPACE entities
    assert!(!dxf.contains("0\nVIEWPORT\n"), "model-space default export should not emit PAPER_SPACE VIEWPORT");
    assert!(!dxf.contains("\n67\n1\n"), "model-space default export should not emit 67=1 paper-space flag");
}

#[tokio::test]
async fn issue23_dxf_paper_space_emits_sheet_layouts_title_blocks_and_viewports() {
    let (addr, tok, _dir) = setup_app().await;

    // Showcase already has Level 1 and Level 2, so A-101.00 and A-102.00 both appear in the sheet layout set.
    let (st1, dxf1) = http_call(addr, Method::GET, "/api/studio/export/dxf?paper_space=true", Some(&tok), None).await;
    assert_eq!(st1, StatusCode::OK, "export/dxf?paper_space=true failed: {dxf1}");

    // Strict R12 + PAPER_SPACE entities
    assert!(dxf1.contains("$ACADVER\n1\nAC1009\n"));
    assert!(dxf1.contains("$TILEMODE\n70\n0\n"), "paper_space=true must set $TILEMODE=0");
    assert!(dxf1.contains("\n67\n1\n"), "paper_space=true must emit PAPER_SPACE (group code 67=1) entities");
    assert!(dxf1.contains("0\nVIEWPORT\n"), "paper_space=true must emit PAPER_SPACE VIEWPORT entities");
    assert!(dxf1.contains("\n69\n1\n"), "paper_space=true must emit overall paper-space VIEWPORT (id=1)");

    // Required sheet layouts: T-001.00, A-101.00+, A-201.00, A-301.00, A-601.00
    for sheet_no in ["T-001.00", "A-101.00", "A-102.00", "A-201.00", "A-301.00", "A-601.00"] {
        assert!(dxf1.contains(sheet_no), "paper_space=true DXF missing sheet layout {sheet_no}");
    }

    // Title block INSERT inside Paper Space
    assert!(
        dxf1.contains("0\nINSERT\n67\n1\n8\nG-ANNO-TTLB\n2\nRC_TITLE_BLOCK\n"),
        "paper_space=true must INSERT RC_TITLE_BLOCK in Paper Space (67=1)"
    );

    // Deterministic output across repeated calls
    let (st2, dxf2) = http_call(addr, Method::GET, "/api/studio/export/dxf?paper_space=true", Some(&tok), None).await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(dxf1, dxf2, "paper_space DXF export must be byte-for-byte deterministic");
}

#[tokio::test]
async fn issue23_dxf_level_filter_with_paper_space_and_unknown_level_400() {
    let (addr, tok, _dir) = setup_app().await;

    let (st_bad, body_bad) =
        http_call(addr, Method::GET, "/api/studio/export/dxf?level_id=999999&paper_space=true", Some(&tok), None).await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST, "expected 400 for unknown level_id, got {st_bad}: {body_bad}");
}

#[tokio::test]
async fn issue23_cadcraft_cli_lossless_dxf_and_dwg_roundtrip_if_installed() {
    let cli = std::path::Path::new("/home/joelmayer/apps/cadcraft/cadcraft-0.22.1-linux-x86_64/bin/cadcraft-cli");
    if !cli.exists() {
        return;
    }

    let (addr, tok, dir) = setup_app().await;
    let (st_lvl, body_lvl) = http_call(
        addr,
        Method::POST,
        "/api/studio/levels",
        Some(&tok),
        Some(&json!({ "name": "Level CadCraft", "elevation_m": 0.5 }).to_string()),
    )
    .await;
    assert_eq!(st_lvl, StatusCode::CREATED, "create level failed: {body_lvl}");
    let lvl_id = serde_json::from_str::<Value>(&body_lvl).expect("level json")["level"]["id"].as_u64().expect("level id") as u32;

    for payload in [
        json!({"category": "Wall", "level_id": lvl_id, "x_m": 2.0, "y_m": 8.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.25, "height_z_m": 3.0, "arc_sagitta_m": 0.65}),
        json!({"category": "Door", "level_id": lvl_id, "x_m": 3.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.9144, "width_y_m": 0.2, "height_z_m": 2.1336}),
        json!({"category": "Window", "level_id": lvl_id, "x_m": 6.0, "y_m": 0.0, "z_m": 0.9, "length_x_m": 1.5, "width_y_m": 0.2, "height_z_m": 1.2}),
    ] {
        let (st, b) = http_call(addr, Method::POST, "/api/studio/elements", Some(&tok), Some(&payload.to_string())).await;
        assert!(st.is_success(), "seed element failed ({st}): {b}");
    }

    for (tag, uri) in [("model", "/api/studio/export/dxf"), ("paper", "/api/studio/export/dxf?paper_space=true")] {
        let (st, dxf) = http_call(addr, Method::GET, uri, Some(&tok), None).await;
        assert_eq!(st, StatusCode::OK, "export {tag} failed: {dxf}");
        let dxf_path = dir.path().join(format!("wave27_{tag}.dxf"));
        let dwg_path = dir.path().join(format!("wave27_{tag}.dwg"));
        std::fs::write(&dxf_path, dxf.as_bytes()).expect("write dxf");

        let info_out = std::process::Command::new(cli).arg("info").arg(&dxf_path).output().expect("cadcraft info");
        assert!(info_out.status.success(), "cadcraft info {tag} failed: {}", String::from_utf8_lossy(&info_out.stderr));
        let info: Value = serde_json::from_slice(&info_out.stdout).expect("cadcraft info json");
        assert_eq!(info["skipped"]["count"].as_u64(), Some(0), "cadcraft skipped entities on {tag}: {info}");
        assert!(info["counts"]["Arc"].as_u64().unwrap_or(0) >= 2, "expected >=2 Arcs in {tag}: {info}");
        assert!(info["counts"]["Hatch"].as_u64().unwrap_or(0) >= 1, "expected >=1 Hatch in {tag}: {info}");
        assert!(info["counts"]["Dimension"].as_u64().unwrap_or(0) >= 2, "expected >=2 Dimensions in {tag}: {info}");
        assert!(info["counts"]["Block Reference"].as_u64().unwrap_or(0) >= 1, "expected >=1 Block Reference in {tag}: {info}");

        let conv_out = std::process::Command::new(cli).arg("convert").arg(&dxf_path).arg(&dwg_path).output().expect("cadcraft convert");
        assert!(conv_out.status.success(), "cadcraft convert {tag} to dwg failed: {}", String::from_utf8_lossy(&conv_out.stderr));

        let dwg_info_out = std::process::Command::new(cli).arg("info").arg(&dwg_path).output().expect("cadcraft dwg info");
        assert!(dwg_info_out.status.success(), "cadcraft dwg info {tag} failed: {}", String::from_utf8_lossy(&dwg_info_out.stderr));
        let dwg_info: Value = serde_json::from_slice(&dwg_info_out.stdout).expect("cadcraft dwg info json");
        assert_eq!(dwg_info["skipped"]["count"].as_u64(), Some(0), "cadcraft skipped entities on DWG {tag}: {dwg_info}");
    }
}
