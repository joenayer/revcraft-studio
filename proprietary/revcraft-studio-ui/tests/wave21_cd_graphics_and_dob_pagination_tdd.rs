//! Wave 21 TRUE RED->GREEN TDD suite for QA Round 5 P0 #17 and P0 #19:
//!
//! - #17 (P0): Architectural CD Graphics Engine (AIA lineweights 0.50/0.25/0.13mm,
//!   double-line cut wall & slab poche, 90-deg door swings, window sills/mullions,
//!   stair UP/DN arrows & treads, elevation/section grade lines & earth hatch)
//! - #19 (P0): DOB PDF Sheet Layout & Pagination (0 dropped rooms on 68-room schedule,
//!   multi-column & multi-page bordered tables A-601.00 / A-601.01+,
//!   title-block wrapping/clipping, strict PDF viewport clip boxes `W n`)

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
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, String, StudioState, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave21.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave21-cd-graphics-pagination-secret-key-0123456789").expect("auth");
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

async fn add_box(addr: SocketAddr, tok: &str, category: &str, level_id: u32, min: [f64; 3], max: [f64; 3], comments: Option<&str>) -> u32 {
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
    if let Some(c) = comments {
        payload["material_name"] = json!(c);
    }
    let (st, _, body) = http_call(addr, Method::POST, "/api/studio/elements", Some(tok), Some(&payload.to_string())).await;
    assert!(st == StatusCode::OK || st == StatusCode::CREATED, "add_box {category} failed ({st}): {}", String::from_utf8_lossy(&body));
    let v: Value = serde_json::from_slice(&body).expect("json");
    v["element"]["id"].as_u64().or_else(|| v["element_id"].as_u64()).or_else(|| v["id"].as_u64()).expect("element_id") as u32
}

#[tokio::test]
async fn wave21_p0_17_architectural_cd_graphics_pdf_and_svg() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Reset to a clean architectural building with Level 1 + Walls + Floor + Roof + Door + Window + Stair
    let (st_reset, _, reset_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(&tok),
        Some(
            &json!({"project_name": "Wave 21 Architectural CD Parity Test", "base_level_name": "Level 1", "base_level_elevation_m": 0.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st_reset, StatusCode::OK, "scene/reset failed");
    let lvl1 = serde_json::from_slice::<Value>(&reset_bytes).unwrap()["base_level_id"].as_u64().unwrap() as u32;

    // Enclosing walls + floor + roof
    let _w_south = add_box(addr, &tok, "Wall", lvl1, [0.0, 0.0, 0.0], [10.0, 0.3, 3.5], Some("South Wall")).await;
    let _w_north = add_box(addr, &tok, "Wall", lvl1, [0.0, 7.7, 0.0], [10.0, 8.0, 3.5], Some("North Wall")).await;
    let _w_west = add_box(addr, &tok, "Wall", lvl1, [0.0, 0.0, 0.0], [0.3, 8.0, 3.5], Some("West Wall")).await;
    let _w_east = add_box(addr, &tok, "Wall", lvl1, [9.7, 0.0, 0.0], [10.0, 8.0, 3.5], Some("East Wall")).await;
    let _floor = add_box(addr, &tok, "Floor", lvl1, [0.0, 0.0, -0.25], [10.0, 8.0, 0.0], Some("Ground Slab")).await;
    let _roof = add_box(addr, &tok, "Roof", lvl1, [0.0, 0.0, 3.5], [10.0, 8.0, 3.8], Some("Flat Roof")).await;

    // Add a Door, a Window (>= 1.5m wide for mullions), and a Stair on Level 1
    let _door_id = add_box(addr, &tok, "Door", lvl1, [2.0, 0.0, 0.0], [3.0, 0.3, 2.2], Some("Main Entry Door")).await;
    let _win_id = add_box(addr, &tok, "Window", lvl1, [5.0, 0.0, 0.9], [6.8, 0.3, 2.3], Some("South Window")).await;
    {
        let mut w = state.writer.write().expect("writer lock");
        w.add_element(ElementSpec {
            id: 4999,
            category: CategoryId::Stair,
            placed: true,
            bbox: FeetBox::from_meters([1.5, 2.0, 0.0], [5.5, 3.4, 3.5]).expect("stair bbox"),
            refs: vec![u64::from(lvl1)],
        });
    }

    // 1. DOB PDF Set (ARCH D) — verify AIA lineweights, cut poche, 90-deg door swing arc, stair UP, grade line, viewport clip
    let (st, _, pdf_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(r#"{"sheet_size":"arch-d","include_elevations":true,"include_sections":true,"include_life_safety":true}"#),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dob-set pdf failed: {}", String::from_utf8_lossy(&pdf_bytes));
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_str.starts_with("%PDF-1.7"), "expected PDF 1.7 header");

    // AIA lineweights: 0.50mm (1.42 pt), 0.25mm (0.71 pt), 0.13mm (0.37 pt)
    assert!(pdf_str.contains("1.42 w"), "P0 #17: PDF must emit AIA heavy cut lineweight 1.42 w (0.50mm)");
    assert!(pdf_str.contains("0.71 w"), "P0 #17: PDF must emit AIA medium projection lineweight 0.71 w (0.25mm)");
    assert!(pdf_str.contains("0.37 w"), "P0 #17: PDF must emit AIA thin hatch/annotation lineweight 0.37 w (0.13mm)");

    // Cut wall & slab poche (filled rectangles/paths)
    let filled_rects = pdf_str.matches("re f").count();
    assert!(filled_rects >= 4, "P0 #17: PDF must emit filled poche rects (`re f`), got {filled_rects}");

    // 90-deg door swing Bezier curve (`c`)
    assert!(pdf_str.contains(" c\n") || pdf_str.contains(" c "), "P0 #17: PDF must emit cubic-Bezier door swing arc (`c`)");

    // Stair UP arrow text
    assert!(pdf_str.contains("(UP) Tj"), "P0 #17: PDF floor plan must render stair UP directional label");

    // Heavy grade line in elevations/sections
    assert!(pdf_str.contains("2.10 w"), "P0 #17: PDF elevations/sections must render heavy ground/grade line (2.10 w)");

    // Strict PDF viewport clipping (`re W n`)
    let clip_boxes = pdf_str.matches("re W n").count();
    assert!(clip_boxes >= 3, "P0 #19: PDF must enforce strict viewport & titleblock clip boxes (`re W n`), got {clip_boxes}");

    // 2. Floor Plan SVG — verify wall poche, door swing arc, window mullions, stair UP
    let (st_svg, _, svg_bytes) = http_call(addr, Method::GET, "/api/studio/export/svg?level=Level%201", Some(&tok), None).await;
    assert_eq!(st_svg, StatusCode::OK, "export svg failed");
    let svg = String::from_utf8_lossy(&svg_bytes);
    assert!(svg.contains("data-poche=\"wall\""), "P0 #17: SVG floor plan must render cut wall poche");
    assert!(svg.contains("data-symbol=\"door-leaf\""), "P0 #17: SVG floor plan must render door leaf line");
    assert!(svg.contains("data-symbol=\"door-swing\""), "P0 #17: SVG floor plan must render 90-deg door swing arc");
    assert!(
        svg.split("data-symbol=\"door-swing\"")
            .nth(1)
            .is_some_and(|rest| rest.split('>').next().unwrap_or("").contains(" A ")
                || svg.contains("A ") && svg.contains("data-symbol=\"door-swing\"")),
        "P0 #17: SVG door-swing path must use SVG elliptical arc command (`A `)"
    );
    assert!(svg.contains("data-symbol=\"window-mullion\""), "P0 #17: SVG floor plan must render window mullions/sills");
    assert!(svg.contains("data-symbol=\"stair-up\""), "P0 #17: SVG floor plan must render stair UP directional arrow");

    // 3. Elevation & Section SVG — verify grade line, earth hatch, and section cut slab/roof poche
    let (st_elev, _, elev_bytes) = http_call(addr, Method::GET, "/api/studio/export/elevation?direction=south", Some(&tok), None).await;
    assert_eq!(st_elev, StatusCode::OK);
    let elev_svg = String::from_utf8_lossy(&elev_bytes);
    assert!(elev_svg.contains("data-symbol=\"grade-line\""), "P0 #17: Elevation SVG must render heavy grade line");
    assert!(elev_svg.contains("data-symbol=\"earth-hatch\""), "P0 #17: Elevation SVG must render earth hatch below grade");

    let (st_sec, _, sec_bytes) = http_call(addr, Method::GET, "/api/studio/export/section?axis=y", Some(&tok), None).await;
    assert_eq!(st_sec, StatusCode::OK);
    let sec_svg = String::from_utf8_lossy(&sec_bytes);
    assert!(sec_svg.contains("data-symbol=\"grade-line\""), "P0 #17: Section SVG must render heavy grade line");
    assert!(sec_svg.contains("data-poche=\"slab\""), "P0 #17: Section SVG must render cut floor slab poche");
    assert!(sec_svg.contains("data-poche=\"roof\""), "P0 #17: Section SVG must render cut roof slab poche");
}

#[tokio::test]
async fn wave21_p0_19_dob_pdf_68_rooms_zero_truncation_and_titleblock_wrapping() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Set the exact long filename from QA Round 5 that overflowed the titleblock right border
    let long_project = "the_white_house_full_complex___end_to_end_nyc_dob_nb_qa.rvt";
    let (st_reset, _, reset_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(&tok),
        Some(&json!({"project_name": long_project, "base_level_name": "Level 1", "base_level_elevation_m": 0.0}).to_string()),
    )
    .await;
    assert_eq!(st_reset, StatusCode::OK, "scene/reset failed");
    let lvl1 = serde_json::from_slice::<Value>(&reset_bytes).unwrap()["base_level_id"].as_u64().unwrap() as u32;

    // Populate 68 rooms on Level 1 via RvtWriter and assign unique room names via PATCH /api/studio/elements/{id}/meta
    for i in 1..=68usize {
        let x0 = ((i - 1) % 10) as f64 * 4.0;
        let y0 = ((i - 1) / 10) as f64 * 4.0;
        let name = format!("CHAMBER_{i:02}");
        let rid = 5000 + i as u32;
        {
            let mut w = state.writer.write().expect("writer lock");
            w.add_element(ElementSpec {
                id: rid,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_meters([x0, y0, 0.0], [x0 + 3.8, y0 + 3.8, 3.2]).expect("bbox"),
                refs: vec![u64::from(lvl1)],
            });
        }
        let (st_m, _, m_bytes) = http_call(
            addr,
            Method::PATCH,
            &format!("/api/studio/elements/{rid}/meta"),
            Some(&tok),
            Some(&json!({"comments": name, "mark": format!("RM-{i:02}")}).to_string()),
        )
        .await;
        assert_eq!(st_m, StatusCode::OK, "patch meta failed: {}", String::from_utf8_lossy(&m_bytes));
    }

    // 1. ARCH D DOB PDF — ALL 68 rooms must render (0 dropped!), with bordered table & wrapped title block
    let (st, _hdrs, pdf_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(r#"{"sheet_size":"arch-d","include_elevations":false,"include_sections":false,"include_zoning":false,"include_life_safety":true}"#),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dob-set arch-d failed: {}", String::from_utf8_lossy(&pdf_bytes));
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);

    // Extract only A-601.xx schedule page streams (so A-101.00 floor plan room labels don't mask schedule truncation!)
    let a601_streams: String = pdf_str
        .split("stream\n")
        .skip(1)
        .filter_map(|part| part.split("\nendstream").next())
        .filter(|stream| stream.contains("(A-601."))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!a601_streams.is_empty(), "P0 #19: expected at least one A-601.xx schedule page stream");

    for i in 1..=68usize {
        let needle = format!("CHAMBER_{i:02}");
        assert!(a601_streams.contains(&needle), "P0 #19: room {needle} was truncated from A-601 schedule!");
    }
    assert!(a601_streams.contains("TOTAL"), "P0 #19: schedule must include a TOTAL summary footer row");
    assert!(a601_streams.contains("0.90 g"), "P0 #19: TOTAL summary footer row must have 0.90 g shading");
    assert!(a601_streams.contains("0.88 g"), "P0 #19: schedule must include shaded header bar");
    assert!(a601_streams.contains("0.96 g"), "P0 #19: schedule must include alternating row shading");
    assert!(a601_streams.contains("re W n"), "P0 #19: A-601.xx schedule stream must enforce viewport clip box (`re W n`)");

    // Title-block wrapping check: the 59-char unbroken filename must NOT be emitted verbatim in a single title-block Tj
    let unclipped_tb = format!("({long_project}) Tj");
    assert!(
        !pdf_str.contains(&unclipped_tb),
        "P0 #19: long project name must be wrapped/ellipsized inside title-block cell bounds, not emitted raw"
    );

    // 2. US Letter DOB PDF with 68 rooms — must automatically paginate into continuation sheets A-601.00, A-601.01+
    let (st_l, hdrs_l, pdf_letter) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(r#"{"sheet_size":"letter","include_elevations":false,"include_sections":false,"include_zoning":false,"include_life_safety":true}"#),
    )
    .await;
    assert_eq!(st_l, StatusCode::OK, "dob-set letter failed");
    let sheet_count: usize =
        hdrs_l.iter().find(|(k, _)| k == "x-revcraft-sheet-count").and_then(|(_, v)| v.parse::<usize>().ok()).unwrap_or(0);
    assert!(
        sheet_count >= 5,
        "P0 #19: 68 rooms on Letter sheet must auto-paginate into multiple sheets (>=5), got x-revcraft-sheet-count={sheet_count}"
    );
    let letter_str = String::from_utf8_lossy(&pdf_letter);
    assert!(
        letter_str.contains("(A-601.00)") && letter_str.contains("(A-601.01)"),
        "P0 #19: 68 rooms on Letter sheet must auto-paginate into A-601.00 + A-601.01+ in PDF streams"
    );
    let letter_t001: String = letter_str
        .split("stream\n")
        .skip(1)
        .filter_map(|part| part.split("\nendstream").next())
        .filter(|stream| stream.contains("(T-001.00)"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        letter_t001.contains("A-601.00") && letter_t001.contains("A-601.01"),
        "P0 #19: T-001.00 Drawing Index must list verbatim paginated A-601.00 and A-601.01 sheets"
    );
    let letter_a601: String = letter_str
        .split("stream\n")
        .skip(1)
        .filter_map(|part| part.split("\nendstream").next())
        .filter(|stream| stream.contains("(A-601."))
        .collect::<Vec<_>>()
        .join("\n");
    for i in 1..=68usize {
        let needle = format!("CHAMBER_{i:02}");
        assert!(letter_a601.contains(&needle), "P0 #19: room {needle} missing from paginated Letter A-601.xx sheets!");
    }
}
