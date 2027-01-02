//! Round 3 QA RED-GREEN TDD suite for issues #9, #10, #12, and #13.
//!
//! - #9  (P0): Multi-Sheet CD Layout & NYC DOB Title Block Engine (T-001.00..A-601.00, Vector PDF 1.7)
//! - #10 (P0): 2D Orthographic Elevation (N/S/E/W) & Arbitrary Vertical Section Cut Generator
//! - #12 (P1): Life-Safety Occupancy Load, Egress Travel Distance & Fire-Rating Wall Symbology (NYC BC Ch. 10 / PA)
//! - #13 (P1): Zoning Envelope (ZD1) Prism & Site Impervious Surface Takeoff (NYC DEP SCP)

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
    let store = SqliteWorkshareStore::open(dir.path().join("qa_r3_s2.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"qa-r3-slice2-regression-secret-key-0123456789abcdef").expect("auth");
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

async fn http_call(addr: SocketAddr, method: Method, uri: &str, token: Option<&str>, body: Option<&str>) -> (StatusCode, String, Vec<u8>) {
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
    let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, ct, bytes)
}

async fn add_box(addr: SocketAddr, tok: &str, category: &str, level_id: u32, min: [f64; 3], max: [f64; 3], comments: Option<&str>) -> u32 {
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
    if let Some(c) = comments {
        payload["material_name"] = json!(c);
    }
    let (st, _, bytes) = http_call(addr, Method::POST, "/api/studio/elements", Some(tok), Some(&payload.to_string())).await;
    let body = String::from_utf8_lossy(&bytes);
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
    east_wall_comments: Option<&str>,
) {
    let t = 0.3;
    add_box(addr, tok, "Wall", level_id, [x0, y0, z0], [x1, y0 + t, z1], None).await;
    add_box(addr, tok, "Wall", level_id, [x0, y1 - t, z0], [x1, y1, z1], None).await;
    add_box(addr, tok, "Wall", level_id, [x0, y0, z0], [x0 + t, y1, z1], None).await;
    add_box(addr, tok, "Wall", level_id, [x1 - t, y0, z0], [x1, y1, z1], east_wall_comments).await;
    let (st, _, bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/rooms/detect",
        Some(tok),
        Some(&json!({"level_id": level_id, "apply": true, "auto_tag": false, "name_prefix": prefix}).to_string()),
    )
    .await;
    let body = String::from_utf8_lossy(&bytes);
    assert!(st == StatusCode::OK || st == StatusCode::CREATED, "rooms/detect({prefix}) failed ({st}): {body}");
}

async fn seed_nyc_building(addr: SocketAddr, tok: &str) {
    let (st, _, bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(tok),
        Some(
            &json!({"project_name": "NYC DOB White House Complex", "base_level_name": "Level 1", "base_level_elevation_m": 0.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scene/reset failed");
    let lvl1 = serde_json::from_slice::<Value>(&bytes).unwrap()["base_level_id"].as_u64().unwrap() as u32;

    let (st2, _, bytes2) =
        http_call(addr, Method::POST, "/api/studio/levels", Some(tok), Some(&json!({"name": "Level 2", "elevation_m": 4.0}).to_string()))
            .await;
    assert!(st2.is_success(), "add Level 2 failed");
    let v2: Value = serde_json::from_slice(&bytes2).unwrap();
    let lvl2 = v2["level"]["id"].as_u64().or_else(|| v2["id"].as_u64()).expect("lvl2 id") as u32;

    // Level 1: Grand Assembly Hall (14m x 12m = 168 m2 ~ 1,808 sq ft -> > 120 occ -> PA required!)
    // East wall is 2-HR Fire Rated Stair Core Wall.
    add_enclosing_room(addr, tok, lvl1, 0.0, 0.0, 14.0, 12.0, 0.0, 4.0, "Grand Assembly Hall", Some("2-HR Fire Rated Stair Core")).await;
    // Level 1: Executive Office Suite (6m x 12m)
    add_enclosing_room(addr, tok, lvl1, 14.0, 0.0, 20.0, 12.0, 0.0, 4.0, "Executive Office", None).await;
    // Level 1 Exterior Exit Door
    add_box(addr, tok, "Door", lvl1, [6.5, 0.0, 0.0], [7.7, 0.35, 2.2], Some("Main Exit Door")).await;

    // Level 2: Upper Residence Suite (20m x 12m)
    add_enclosing_room(addr, tok, lvl2, 0.0, 0.0, 20.0, 12.0, 4.0, 7.8, "Residence Suite", None).await;

    // Floor slabs + Roof
    add_box(addr, tok, "Floor", lvl1, [0.0, 0.0, -0.25], [20.0, 12.0, 0.0], None).await;
    add_box(addr, tok, "Floor", lvl2, [0.0, 0.0, 3.75], [20.0, 12.0, 4.0], None).await;
    add_box(addr, tok, "Roof", lvl2, [0.0, 0.0, 7.8], [20.0, 12.0, 8.2], None).await;
}

#[tokio::test]
async fn issue_10_orthographic_elevations_and_arbitrary_vertical_section_cuts() {
    let (addr, tok, _dir) = setup_app().await;
    seed_nyc_building(addr, &tok).await;

    for dir in ["north", "south", "east", "west"] {
        let uri = format!("/api/studio/export/elevation?direction={dir}&show_hidden=false");
        let (st, ct, bytes) = http_call(addr, Method::GET, &uri, Some(&tok), None).await;
        assert_eq!(st, StatusCode::OK, "elevation {dir} failed");
        assert!(ct.contains("image/svg+xml"), "expected SVG content-type for {dir}, got {ct}");
        let svg = String::from_utf8(bytes).expect("utf8 svg");
        assert!(svg.contains("<svg"), "{dir} missing <svg>");
        assert!(svg.contains("ELEVATION"), "{dir} missing ELEVATION title");
        assert!(svg.contains("Level 1") && svg.contains("Level 2"), "{dir} missing level datum labels");
        assert!(svg.contains("<line "), "{dir} missing projected HLR vector linework");
    }

    let (st_bad, _, _) = http_call(addr, Method::GET, "/api/studio/export/elevation?direction=northwest", Some(&tok), None).await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST, "invalid elevation direction must return 400");

    let (st_sy, ct_sy, bytes_sy) =
        http_call(addr, Method::GET, "/api/studio/export/section?axis=y&coord=6.0&label=SECTION%20A-A", Some(&tok), None).await;
    assert_eq!(st_sy, StatusCode::OK, "section Y failed");
    assert!(ct_sy.contains("image/svg+xml"));
    let svg_sy = String::from_utf8(bytes_sy).expect("utf8 section Y");
    assert!(svg_sy.contains("SECTION A-A"), "missing SECTION A-A label");
    assert!(svg_sy.contains("Level 1") && svg_sy.contains("Level 2"), "section Y missing level datums");
    assert!(svg_sy.contains("<line ") || svg_sy.contains("<polygon "), "section Y missing vector geometry");

    let (st_sx, _, bytes_sx) =
        http_call(addr, Method::GET, "/api/studio/export/section?axis=x&coord=10.0&label=SECTION%20B-B", Some(&tok), None).await;
    assert_eq!(st_sx, StatusCode::OK, "section X failed");
    let svg_sx = String::from_utf8(bytes_sx).expect("utf8 section X");
    assert!(svg_sx.contains("SECTION B-B"), "missing SECTION B-B label");
    assert_ne!(svg_sy, svg_sx, "X-axis and Y-axis section cuts must produce distinct projections");

    let (st_bad_axis, _, _) = http_call(addr, Method::GET, "/api/studio/export/section?axis=z", Some(&tok), None).await;
    assert_eq!(st_bad_axis, StatusCode::BAD_REQUEST, "invalid section axis must return 400");
}

#[tokio::test]
async fn issue_9_multi_sheet_cd_layout_and_nyc_dob_title_block_pdf_engine() {
    let (addr, tok, _dir) = setup_app().await;
    seed_nyc_building(addr, &tok).await;

    let payload = json!({
        "sheet_size": "arch-d",
        "job_number": "M00987654-I1",
        "filing_type": "NB - New Building",
        "address": "1600 Pennsylvania Ave, New York, NY",
        "borough": "MANHATTAN",
        "block": "01234",
        "lot": "0056",
        "applicant_name": "Jane Doe, RA",
        "license_number": "NY RA-042199",
        "scale": "1/8\" = 1'-0\"",
        "revisions": [
            { "number": "0", "date": "2026-12-31", "description": "DOB NB INITIAL FILING (-I1)" }
        ]
    });

    let (st, ct, bytes) = http_call(addr, Method::POST, "/api/studio/sheets/dob-set/pdf", Some(&tok), Some(&payload.to_string())).await;
    assert_eq!(st, StatusCode::OK, "POST dob-set PDF failed");
    assert!(ct.contains("application/pdf"), "expected application/pdf, got {ct}");
    assert!(bytes.starts_with(b"%PDF-1.7"), "must emit PDF 1.7 header");
    assert!(bytes.len() > 8_000, "multi-sheet DOB CD PDF must be substantial vector output, got {} bytes", bytes.len());

    let pdf_text = String::from_utf8_lossy(&bytes);
    assert!(pdf_text.contains("/Type /Pages"), "missing /Type /Pages");
    assert!(
        pdf_text.contains("/Count 24"),
        "expected 24-sheet DOB CD set (/Count 24 with P0 #20 schedules + LS egress + P0 #21 disciplines + P1 #22 EN-001.00)"
    );
    for needle in [
        "T-001.00",
        "Z-001.00",
        "A-001.00",
        "A-101.00",
        "A-102.00",
        "A-111.00",
        "A-112.00",
        "A-201.00",
        "A-202.00",
        "A-301.00",
        "A-401.00",
        "A-501.00",
        "A-601.00",
        "A-602.00",
        "A-603.00",
        "A-604.00",
        "A-605.00",
        "LS-101.00",
        "LS-102.00",
        "S-101.00",
        "M-101.00",
        "P-101.00",
        "E-101.00",
        "EN-001.00",
        "M00987654-I1",
        "DRAWING INDEX",
        "RDP SEAL",
        "DOB APPROVAL",
        "Jane Doe, RA",
    ] {
        assert!(pdf_text.contains(needle), "DOB CD PDF missing required token: {needle}");
    }

    let (st_get, ct_get, bytes_get) =
        http_call(addr, Method::GET, "/api/studio/sheets/dob-set/pdf?sheet_size=letter&job_number=B00112233-S1", Some(&tok), None).await;
    assert_eq!(st_get, StatusCode::OK, "GET dob-set PDF failed");
    assert!(ct_get.contains("application/pdf"));
    let get_txt = String::from_utf8_lossy(&bytes_get);
    assert!(get_txt.contains("B00112233-S1"), "GET dob-set PDF missing job_number");
    assert!(get_txt.contains("/MediaBox [0 0 792.00 612.00]"), "Letter landscape MediaBox expected");
}

#[tokio::test]
async fn issue_12_nyc_bc_life_safety_occupancy_egress_and_fire_rating_svg() {
    let (addr, tok, _dir) = setup_app().await;
    seed_nyc_building(addr, &tok).await;

    let (st, _, bytes) = http_call(addr, Method::GET, "/api/studio/life-safety/nyc-bc?sprinklered=true", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "GET life-safety nyc-bc failed");
    let report: Value = serde_json::from_slice(&bytes).expect("valid json");
    let total_occ = report["total_occupants"].as_u64().unwrap_or(0);
    assert!(total_occ >= 100, "expected >=100 total occupants, got {total_occ}");
    assert_eq!(report["place_of_assembly_required"].as_bool(), Some(true), "Assembly Hall >=75 occ must flag Place of Assembly (PA)");
    assert_eq!(report["travel_distance_limit_ft"].as_f64(), Some(250.0), "sprinklered travel limit must be 250 ft");
    assert!(
        report["rated_walls"].as_array().map(|a| !a.is_empty()).unwrap_or(false),
        "2-HR Fire Rated Stair Core wall must be detected in rated_walls"
    );

    let (st_u, _, bytes_u) = http_call(addr, Method::GET, "/api/studio/life-safety/nyc-bc?sprinklered=false", Some(&tok), None).await;
    assert_eq!(st_u, StatusCode::OK);
    let rep_u: Value = serde_json::from_slice(&bytes_u).expect("valid json");
    assert_eq!(rep_u["travel_distance_limit_ft"].as_f64(), Some(200.0), "unsprinklered travel limit must be 200 ft");

    let (st_svg, ct_svg, bytes_svg) =
        http_call(addr, Method::GET, "/api/studio/life-safety/svg?level=Level%201&sprinklered=true", Some(&tok), None).await;
    assert_eq!(st_svg, StatusCode::OK, "GET life-safety SVG failed");
    assert!(ct_svg.contains("image/svg+xml"));
    let svg = String::from_utf8(bytes_svg).expect("utf8 svg");
    assert!(svg.contains("LIFE SAFETY"), "missing LIFE SAFETY title");
    assert!(svg.contains("data-fire-rating=\"2-hr\""), "missing 2-hr fire-rating wall symbology");
    assert!(svg.contains("PA"), "missing Place of Assembly (PA) tag on Assembly Hall");
    assert!(svg.contains("data-egress-path=\"true\""), "missing egress travel path overlay");
}

#[tokio::test]
async fn issue_13_zoning_envelope_zd1_prism_and_nyc_dep_scp_impervious_takeoff() {
    let (addr, tok, _dir) = setup_app().await;
    seed_nyc_building(addr, &tok).await;

    let payload = json!({
        "zoning_district": "R10",
        "lot_width_m": 40.0,
        "lot_depth_m": 30.0,
        "front_yard_m": 4.5,
        "rear_yard_m": 9.0,
        "side_yard_m": 2.5,
        "max_far": 10.0,
        "max_lot_coverage_pct": 70.0,
        "paved_area_m2": 120.0
    });
    let (st, _, bytes) = http_call(addr, Method::POST, "/api/studio/zoning/zd1", Some(&tok), Some(&payload.to_string())).await;
    assert_eq!(st, StatusCode::OK, "POST zoning zd1 failed");
    let rep: Value = serde_json::from_slice(&bytes).expect("valid json");
    assert_eq!(rep["lot_area_m2"].as_f64(), Some(1200.0), "lot area must be 40*30 = 1200 m2");
    assert!(rep["zoning_floor_area_m2"].as_f64().unwrap_or(0.0) > 400.0, "ZFA must sum committed rooms across levels");
    assert!(rep["proposed_far"].as_f64().unwrap_or(0.0) > 0.3, "proposed FAR must be computed");
    assert_eq!(rep["far_compliant"].as_bool(), Some(true));
    let scp = &rep["dep_scp_takeoff"];
    assert!(scp["roof_impervious_m2"].as_f64().unwrap_or(0.0) > 200.0, "roof impervious area must be >200 m2");
    assert_eq!(scp["paved_impervious_m2"].as_f64(), Some(120.0));
    assert!(scp["pervious_area_m2"].as_f64().unwrap_or(0.0) > 500.0, "pervious lawn area must be computed");

    let (st_svg, ct_svg, bytes_svg) = http_call(addr, Method::GET, "/api/studio/zoning/zd1/svg", Some(&tok), None).await;
    assert_eq!(st_svg, StatusCode::OK, "GET zoning zd1 SVG failed");
    assert!(ct_svg.contains("image/svg+xml"));
    let svg = String::from_utf8(bytes_svg).expect("utf8 zd1 svg");
    assert!(svg.contains("data-diagram=\"zd1-axonometric\""), "missing ZD1 axonometric marker");
    assert!(svg.contains("ZD1"), "missing ZD1 title");
    assert!(svg.contains("DEP SCP"), "missing NYC DEP SCP impervious takeoff block");
    assert!(svg.contains("<polygon "), "missing 3D axonometric zoning envelope prism polygons");
}
