//! Wave 23 TRUE RED->GREEN TDD suite for QA Round 5 P0 #21 (Core CD Drawing Disciplines):
//!
//! - Site Plan (`A-001.00`): lot boundary, setbacks, building footprint + roof outline,
//!   street/sidewalk labels, North arrow, graphic scale bar, zoning lot area callout
//! - Reflected Ceiling Plans (`A-111.00+`): per-level ceiling heights, soffits, ACT grid,
//!   LED troffers, HVAC diffusers, fire sprinklers, and RCP legend
//! - Wall Sections & Enlarged Details (`A-401.00`, `A-501.00`): typical exterior wall section
//!   at 3/4" = 1'-0" (foundation/slab -> window head/sill -> roof parapet with layer callouts)
//!   and enlarged stair section + ADA restroom detail
//! - Multi-Discipline Coordination Sheets (`S-101.00`, `M-101.00`, `P-101.00`, `E-101.00`):
//!   structural columns/beams/foundations, HVAC ducts/equipment, plumbing pipes/fixtures,
//!   and electrical cable trays/panels/lighting over halftone architectural background
//! - All new sheets auto-indexed on `T-001.00` Drawing Index + opt-out toggles honored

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
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, GridCurve, GridSpec};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, String, StudioState, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave23.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave23-core-cd-disciplines-secret-key-0123456789abcdef").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("qa-admin", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", "qa-admin", Role::Admin, now).expect("admin membership");
    let router = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    (addr, tok, state, dir)
}

async fn http_call(
    addr: SocketAddr,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, Vec<(String, String)>, Vec<u8>) {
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
    let headers = resp.headers().iter().map(|(k, v)| (k.as_str().to_ascii_lowercase(), v.to_str().unwrap_or("").to_string())).collect();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, headers, bytes)
}

async fn add_box(addr: SocketAddr, tok: &str, category: &str, level_id: u32, min: [f64; 3], max: [f64; 3], mat: Option<&str>) -> u32 {
    let mut payload = json!({
        "category": category,
        "level_id": level_id,
        "x_m": min[0],
        "y_m": min[1],
        "z_m": min[2],
        "length_x_m": (max[0] - min[0]).max(0.05),
        "width_y_m": (max[1] - min[1]).max(0.05),
        "height_z_m": (max[2] - min[2]).max(0.05),
    });
    if let Some(m) = mat {
        payload["material_name"] = json!(m);
    }
    let (st, _, body) = http_call(addr, Method::POST, "/api/studio/elements", Some(tok), Some(&payload.to_string())).await;
    assert!(st == StatusCode::OK || st == StatusCode::CREATED, "add_box {category} failed ({st}): {}", String::from_utf8_lossy(&body));
    let v: Value = serde_json::from_slice(&body).expect("json");
    v["element"]["id"].as_u64().or_else(|| v["element_id"].as_u64()).or_else(|| v["id"].as_u64()).expect("element_id") as u32
}

fn extract_sheet_streams(pdf_str: &str, sheet_prefix: &str) -> String {
    pdf_str
        .split("stream\n")
        .skip(1)
        .filter_map(|part| part.split("\nendstream").next())
        .filter(|stream| stream.contains(sheet_prefix))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn wave23_p0_21_core_cd_drawing_disciplines_full_set_and_index() {
    let (addr, tok, state, _dir) = setup_app().await;

    let (st_reset, _, reset_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(&tok),
        Some(
            &json!({"project_name": "Wave 23 Core CD Disciplines", "base_level_name": "Level 1", "base_level_elevation_m": 0.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st_reset, StatusCode::OK);
    let lvl1 = serde_json::from_slice::<Value>(&reset_bytes).unwrap()["base_level_id"].as_u64().unwrap() as u32;

    let (st_l2, _, l2_bytes) =
        http_call(addr, Method::POST, "/api/studio/levels", Some(&tok), Some(&json!({"name": "Level 2", "elevation_m": 4.0}).to_string()))
            .await;
    assert!(st_l2 == StatusCode::OK || st_l2 == StatusCode::CREATED);
    let lvl2 = serde_json::from_slice::<Value>(&l2_bytes).unwrap()["level"]["id"].as_u64().unwrap() as u32;

    // 1. Seed enclosing architectural walls + room on Level 1 & Level 2
    for &(lvl, z0, z1, prefix) in &[(lvl1, 0.0, 4.0, "Lobby"), (lvl2, 4.0, 8.0, "Office")] {
        add_box(addr, &tok, "Wall", lvl, [0.0, 0.0, z0], [16.0, 0.3, z1], Some("Exterior Brick 300")).await;
        add_box(addr, &tok, "Wall", lvl, [0.0, 10.0, z0], [16.0, 10.3, z1], Some("Exterior Brick 300")).await;
        add_box(addr, &tok, "Wall", lvl, [0.0, 0.0, z0], [0.3, 10.3, z1], Some("2-HR Fire Rated Wall")).await;
        add_box(addr, &tok, "Wall", lvl, [15.7, 0.0, z0], [16.0, 10.3, z1], Some("Exterior Brick 300")).await;
        let (st_rm, _, _) = http_call(
            addr,
            Method::POST,
            "/api/studio/rooms/detect",
            Some(&tok),
            Some(&json!({"level_id": lvl, "apply": true, "auto_tag": false, "name_prefix": prefix}).to_string()),
        )
        .await;
        assert!(st_rm == StatusCode::OK || st_rm == StatusCode::CREATED);
    }

    // 2. Seed committed structural grids + multi-discipline elements (Columns, Beams, Ducts, Pipes, CableTray, Stair)
    {
        let mut w = state.writer.write().expect("writer lock");
        w.add_grid(GridSpec {
            id: 9201,
            label: "A".to_string(),
            curve: GridCurve::Straight { start_m: [0.0, -1.0], end_m: [0.0, 12.0] },
            bottom_m: -1.0,
            top_m: 10.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid A");
        w.add_grid(GridSpec {
            id: 9202,
            label: "B".to_string(),
            curve: GridCurve::Straight { start_m: [16.0, -1.0], end_m: [16.0, 12.0] },
            bottom_m: -1.0,
            top_m: 10.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid B");
        w.add_grid(GridSpec {
            id: 9203,
            label: "1".to_string(),
            curve: GridCurve::Straight { start_m: [-1.0, 0.0], end_m: [17.0, 0.0] },
            bottom_m: -1.0,
            top_m: 10.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid 1");
        w.add_element(ElementSpec {
            id: 9210,
            category: CategoryId::StructuralColumn,
            placed: true,
            bbox: FeetBox::from_meters([0.2, 0.2, 0.0], [0.7, 0.7, 4.0]).expect("col bbox"),
            refs: vec![u64::from(lvl1)],
        });
        w.add_element(ElementSpec {
            id: 9211,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox::from_meters([0.2, 0.2, 3.6], [15.8, 0.6, 4.0]).expect("beam bbox"),
            refs: vec![u64::from(lvl1)],
        });
        w.add_element(ElementSpec {
            id: 9212,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox::from_meters([1.5, 2.5, 3.0], [14.0, 3.1, 3.4]).expect("duct bbox"),
            refs: vec![u64::from(lvl1)],
        });
        w.add_element(ElementSpec {
            id: 9213,
            category: CategoryId::Pipe,
            placed: true,
            bbox: FeetBox::from_meters([1.5, 5.0, 2.9], [14.0, 5.15, 3.05]).expect("pipe bbox"),
            refs: vec![u64::from(lvl1)],
        });
        w.add_element(ElementSpec {
            id: 9214,
            category: CategoryId::CableTray,
            placed: true,
            bbox: FeetBox::from_meters([1.5, 7.2, 3.2], [14.0, 7.6, 3.3]).expect("tray bbox"),
            refs: vec![u64::from(lvl1)],
        });
        w.add_element(ElementSpec {
            id: 9215,
            category: CategoryId::Stair,
            placed: true,
            bbox: FeetBox::from_meters([3.0, 1.5, 0.0], [7.5, 3.0, 4.0]).expect("stair bbox"),
            refs: vec![u64::from(lvl1)],
        });
    }

    // 3. Export full DOB CD PDF with all Wave 23 disciplines enabled by default
    let (st, headers, bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(&json!({"sheet_size": "arch-d", "job_number": "M00230001-I1"}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "POST dob-set/pdf failed: {}", String::from_utf8_lossy(&bytes));
    let ct = headers.iter().find(|(k, _)| k == "content-type").map(|(_, v)| v.as_str()).unwrap_or("");
    assert!(ct.contains("application/pdf"));
    let pdf_str = String::from_utf8_lossy(&bytes);

    // 24 sheets for 2-level building:
    // T-001.00 (1) + Z-001.00 (1) + A-001.00 (1) + A-101..102 (2) + A-111..112 (2)
    // + A-201..202 (2) + A-301 (1) + A-401 (1) + A-501 (1)
    // + A-601..605 (5) + LS-101..102 (2) + S/M/P/E-101 (4) + EN-001.00 (1) = 24 sheets
    assert!(pdf_str.contains("/Count 24"), "expected 24-sheet DOB CD set with Wave 23 disciplines + EN-001.00");

    // Verify T-001.00 Drawing Index lists every new Wave 23 sheet verbatim
    let t001 = extract_sheet_streams(&pdf_str, "T-001.00");
    for sheet_no in ["A-001.00", "A-111.00", "A-112.00", "A-401.00", "A-501.00", "S-101.00", "M-101.00", "P-101.00", "E-101.00"] {
        assert!(t001.contains(sheet_no), "T-001.00 Drawing Index must list {sheet_no}");
    }

    // 1. Site Plan (A-001.00)
    let a001 = extract_sheet_streams(&pdf_str, "A-001.00");
    assert!(a001.contains("SITE PLAN"), "A-001.00 missing SITE PLAN title");
    assert!(a001.contains("PROPERTY LINE") || a001.contains("LOT AREA"), "A-001.00 missing lot/property callout");
    assert!(a001.contains("SETBACK") || a001.contains("FRONT YARD"), "A-001.00 missing setback callouts");
    assert!(a001.contains("SIDEWALK") && a001.contains("STREET"), "A-001.00 missing street/sidewalk labels");
    assert!(a001.contains("ROOF OUTLINE"), "A-001.00 missing roof outline callout");
    assert!(a001.contains("GRAPHIC SCALE"), "A-001.00 missing graphic scale bar");

    // 2. Reflected Ceiling Plans (A-111.00, A-112.00)
    let a111 = extract_sheet_streams(&pdf_str, "A-111.00");
    assert!(a111.contains("REFLECTED CEILING PLAN"), "A-111.00 missing RCP title");
    assert!(a111.contains("CLG +"), "A-111.00 missing ceiling height callout");
    assert!(a111.contains("SOFFIT"), "A-111.00 missing soffit callout");
    assert!(a111.contains("DIFFUSER") && a111.contains("SPRINKLER"), "A-111.00 missing diffuser/sprinkler legend");

    // 3. Wall Section (A-401.00) & Enlarged Details (A-501.00)
    let a401 = extract_sheet_streams(&pdf_str, "A-401.00");
    assert!(a401.contains("EXTERIOR WALL SECTION"), "A-401.00 missing wall section title");
    assert!(a401.contains("3/4\\\" = 1'-0\\\"") || a401.contains("3/4\" = 1'-0\""), "A-401.00 missing 3/4\" = 1'-0\" scale");
    assert!(a401.contains("PARAPET") && a401.contains("FOOTING"), "A-401.00 missing foundation-to-parapet callouts");
    assert!(a401.contains("WINDOW HEAD") || a401.contains("LINTEL"), "A-401.00 missing window head/sill callouts");

    let a501 = extract_sheet_streams(&pdf_str, "A-501.00");
    assert!(a501.contains("ENLARGED STAIR SECTION"), "A-501.00 missing enlarged stair section detail");
    assert!(a501.contains("ADA") && a501.contains("60"), "A-501.00 missing ADA 60-inch turning circle detail");

    // 4. Multi-Discipline Coordination Sheets (S/M/P/E-101.00)
    let s101 = extract_sheet_streams(&pdf_str, "S-101.00");
    assert!(s101.contains("STRUCTURAL"), "S-101.00 missing STRUCTURAL title");
    assert!(s101.contains("COLUMN") && s101.contains("BEAM"), "S-101.00 missing structural column/beam legend");

    let m101 = extract_sheet_streams(&pdf_str, "M-101.00");
    assert!(m101.contains("MECHANICAL") && m101.contains("HVAC"), "M-101.00 missing HVAC title/legend");

    let p101 = extract_sheet_streams(&pdf_str, "P-101.00");
    assert!(p101.contains("PLUMBING"), "P-101.00 missing PLUMBING title/legend");
    assert!(p101.contains("FIXTURES") && p101.contains("WC-1"), "P-101.00 missing plumbing fixture layout/legend");

    let e101 = extract_sheet_streams(&pdf_str, "E-101.00");
    assert!(e101.contains("ELECTRICAL") && e101.contains("PANEL"), "E-101.00 missing ELECTRICAL/PANEL legend");
    assert!(e101.contains("LIGHTING") && e101.contains("LED-2x4"), "E-101.00 missing electrical lighting fixture layout/legend");

    // 4b. PDF 1.7 string literal integrity: no invalid `\"` escapes or unescaped nested parens in Wave 23 streams
    assert!(!pdf_str.contains("\\\""), "PDF 1.7 content stream must not contain invalid \\\" escapes");
    assert!(a001.contains("PROPERTY LINE \\(PL\\)"), "A-001.00 must escape parentheses in PROPERTY LINE (PL)");
    assert!(a501.contains("\\(1/2\" = 1'-0\"\\)"), "A-501.00 must escape parentheses in scale label");

    // 5. Opt-out toggles must cleanly omit Wave 23 sheets when disabled
    let (st_opt, _, bytes_opt) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(
            &json!({
                "include_site_plan": false,
                "include_rcp": false,
                "include_wall_sections": false,
                "include_disciplines": false,
                "include_energy_envelope": false
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st_opt, StatusCode::OK, "opt-out dob-set/pdf failed: {}", String::from_utf8_lossy(&bytes_opt));
    let pdf_opt = String::from_utf8_lossy(&bytes_opt);
    assert!(pdf_opt.contains("/Count 14"), "opt-out should revert cleanly to 14 sheets");
    for omitted in ["A-001.00", "A-111.00", "A-401.00", "A-501.00", "S-101.00", "M-101.00", "P-101.00", "E-101.00"] {
        assert!(!pdf_opt.contains(&format!("({omitted}")), "opt-out PDF must not contain sheet {omitted}");
    }
}
