//! Wave 22 TRUE RED->GREEN TDD suite for QA Round 5 P0 #18 and P0 #20:
//!
//! - #18 (P0): Automated Architectural Annotations (dimension chains in imperial feet-inches,
//!   committed project gridlines & circular grid bubbles, level datum target markers,
//!   north arrow, graphic scale bar, readable room tags, section/elevation callout bubbles)
//! - #20 (P0): Core CD Schedules & Graphic Egress Plans (paginated Door Schedule A-602.00,
//!   Window Schedule A-603.00, Room Finish Schedule A-604.00, Wall/Floor Assembly Type Legend
//!   A-605.00, and Graphic Life-Safety Egress Plans LS-101.00+, all indexed on T-001.00)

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave22.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave22-annotations-schedules-egress-secret-key-0123456789").expect("auth");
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
async fn wave22_p0_18_automated_architectural_annotations_svg_and_pdf() {
    let (addr, tok, state, _dir) = setup_app().await;

    let (st_reset, _, reset_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(&tok),
        Some(
            &json!({"project_name": "Wave 22 Annotations Parity", "base_level_name": "Level 1", "base_level_elevation_m": 0.0}).to_string(),
        ),
    )
    .await;
    assert_eq!(st_reset, StatusCode::OK);
    let lvl1 = serde_json::from_slice::<Value>(&reset_bytes).unwrap()["base_level_id"].as_u64().unwrap() as u32;

    // Add Level 2 so elevations/sections have multiple level datums & floor-to-floor dimensions
    let (st_l2, _, _) = http_call(
        addr,
        Method::POST,
        "/api/studio/levels",
        Some(&tok),
        Some(&json!({"name": "Level 2", "elevation_m": 4.2672}).to_string()),
    )
    .await;
    assert!(st_l2 == StatusCode::OK || st_l2 == StatusCode::CREATED);

    // Enclosing walls + floor + roof + door + window + room
    let _w_s = add_box(addr, &tok, "Wall", lvl1, [0.0, 0.0, 0.0], [12.0, 0.3, 4.2672], Some("2-HR FIRE BARRIER")).await;
    let _w_n = add_box(addr, &tok, "Wall", lvl1, [0.0, 7.7, 0.0], [12.0, 8.0, 4.2672], Some("Ext Brick 300")).await;
    let _w_w = add_box(addr, &tok, "Wall", lvl1, [0.0, 0.0, 0.0], [0.3, 8.0, 4.2672], Some("Ext Brick 300")).await;
    let _w_e = add_box(addr, &tok, "Wall", lvl1, [11.7, 0.0, 0.0], [12.0, 8.0, 4.2672], Some("Ext Brick 300")).await;
    let _fl = add_box(addr, &tok, "Floor", lvl1, [0.0, 0.0, -0.25], [12.0, 8.0, 0.0], Some("Concrete Slab")).await;
    let _rf = add_box(addr, &tok, "Roof", lvl1, [0.0, 0.0, 4.2672], [12.0, 8.0, 4.5672], Some("Flat Roof")).await;
    let _d1 = add_box(addr, &tok, "Door", lvl1, [2.0, 0.0, 0.0], [3.0, 0.3, 2.2], Some("Main Entry")).await;
    let _win1 = add_box(addr, &tok, "Window", lvl1, [6.0, 0.0, 0.9], [7.8, 0.3, 2.3], Some("South Window")).await;

    // Commit structural grids (A, B, 1, 2) + 1 Room directly onto writer
    {
        let mut w = state.writer.write().expect("writer lock");
        w.add_grid(GridSpec {
            id: 6001,
            label: "A".to_string(),
            curve: GridCurve::Straight { start_m: [0.0, -1.0], end_m: [0.0, 9.0] },
            bottom_m: -1.0,
            top_m: 6.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid A");
        w.add_grid(GridSpec {
            id: 6002,
            label: "B".to_string(),
            curve: GridCurve::Straight { start_m: [12.0, -1.0], end_m: [12.0, 9.0] },
            bottom_m: -1.0,
            top_m: 6.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid B");
        w.add_grid(GridSpec {
            id: 6003,
            label: "1".to_string(),
            curve: GridCurve::Straight { start_m: [-1.0, 0.0], end_m: [13.0, 0.0] },
            bottom_m: -1.0,
            top_m: 6.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid 1");
        w.add_grid(GridSpec {
            id: 6004,
            label: "2".to_string(),
            curve: GridCurve::Straight { start_m: [-1.0, 8.0], end_m: [13.0, 8.0] },
            bottom_m: -1.0,
            top_m: 6.0,
            start_bubble: true,
            end_bubble: true,
            partition_id: None,
        })
        .expect("grid 2");
        w.add_element(ElementSpec {
            id: 6010,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox::from_meters([0.3, 0.3, 0.0], [11.7, 7.7, 4.2]).expect("room bbox"),
            refs: vec![u64::from(lvl1)],
        });
    }

    // 1. Floor plan SVG: grids, bubbles, dimension chains, north arrow, scale bar, room tag, callout bubble
    let (st_svg, _, svg_bytes) = http_call(addr, Method::GET, "/api/studio/export/svg?level=Level%201", Some(&tok), None).await;
    assert_eq!(st_svg, StatusCode::OK);
    let svg = String::from_utf8_lossy(&svg_bytes);
    assert!(svg.contains("data-symbol=\"grid-bubble\""), "P0 #18: Floor plan SVG must render committed grid bubbles");
    assert!(svg.contains("data-symbol=\"dim-chain\""), "P0 #18: Floor plan SVG must render automated dimension chains");
    assert!(svg.contains("data-symbol=\"north-arrow\""), "P0 #18: Floor plan SVG must render north arrow");
    assert!(svg.contains("data-symbol=\"scale-bar\""), "P0 #18: Floor plan SVG must render graphic scale bar");
    assert!(svg.contains("data-symbol=\"room-tag\""), "P0 #18: Floor plan SVG must render readable room tags");
    assert!(svg.contains("data-symbol=\"callout-bubble\""), "P0 #18: Floor plan SVG must render section/elevation callout bubbles");

    // 2. Elevation & Section SVG: level datum markers + vertical dimension chains + grid bubbles
    let (st_elev, _, elev_bytes) = http_call(addr, Method::GET, "/api/studio/export/elevation?direction=south", Some(&tok), None).await;
    assert_eq!(st_elev, StatusCode::OK);
    let elev_svg = String::from_utf8_lossy(&elev_bytes);
    assert!(elev_svg.contains("data-symbol=\"level-datum\""), "P0 #18: Elevation SVG must render level datum markers");
    assert!(
        elev_svg.contains("EL. +0'-0\"") || elev_svg.contains("EL. +0&apos;-0&quot;"),
        "P0 #18: Elevation SVG must render imperial datum elevation (EL. +0'-0\")"
    );
    assert!(elev_svg.contains("data-symbol=\"dim-chain\""), "P0 #18: Elevation SVG must render vertical height dimension chains");

    let (st_sec, _, sec_bytes) = http_call(addr, Method::GET, "/api/studio/export/section?axis=y", Some(&tok), None).await;
    assert_eq!(st_sec, StatusCode::OK);
    let sec_svg = String::from_utf8_lossy(&sec_bytes);
    assert!(sec_svg.contains("data-symbol=\"level-datum\""), "P0 #18: Section SVG must render level datum markers");
    assert!(sec_svg.contains("data-symbol=\"dim-chain\""), "P0 #18: Section SVG must render floor-to-floor dimension chains");

    // 3. DOB PDF Set: verify annotations appear on A-101.00, A-201.00, A-301.00
    let (st_pdf, _, pdf_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(r#"{"sheet_size":"arch-d","include_elevations":true,"include_sections":true,"include_life_safety":true}"#),
    )
    .await;
    assert_eq!(st_pdf, StatusCode::OK);
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);

    let a101 = extract_sheet_streams(&pdf_str, "(A-101.00)");
    assert!(a101.contains("(N) Tj") || a101.contains("NORTH"), "P0 #18: A-101.00 PDF must include North arrow");
    assert!(
        a101.contains("SCALE BAR") || a101.contains("0'") && a101.contains("16'"),
        "P0 #18: A-101.00 PDF must include graphic scale bar"
    );
    assert!(a101.contains("(A-301.00)") || a101.contains("A-301.00"), "P0 #18: A-101.00 PDF must cross-reference section callout A-301.00");
    assert!(a101.contains("39'-4\"") || a101.contains("26'-3\""), "P0 #18: A-101.00 PDF must render imperial overall dimensions");

    let a201 = extract_sheet_streams(&pdf_str, "(A-201.00)");
    assert!(a201.contains("EL. +0'-0\""), "P0 #18: A-201.00 PDF elevation must render imperial level datum EL. +0'-0\"");
    assert!(a201.contains("14'-0\""), "P0 #18: A-201.00 PDF elevation must render floor-to-floor height dimension (14'-0\")");
}

#[tokio::test]
async fn wave22_p0_20_core_cd_schedules_and_graphic_egress_plans() {
    let (addr, tok, state, _dir) = setup_app().await;

    let (st_reset, _, reset_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/scene/reset",
        Some(&tok),
        Some(
            &json!({"project_name": "Wave 22 CD Schedules & Egress", "base_level_name": "Level 1", "base_level_elevation_m": 0.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st_reset, StatusCode::OK);
    let lvl1 = serde_json::from_slice::<Value>(&reset_bytes).unwrap()["base_level_id"].as_u64().unwrap() as u32;

    // Walls (including 2-HR fire rated corridor wall) + Floor
    let _w_s = add_box(addr, &tok, "Wall", lvl1, [0.0, 0.0, 0.0], [16.0, 0.3, 3.5], Some("2-HR FIRE BARRIER")).await;
    let _w_n = add_box(addr, &tok, "Wall", lvl1, [0.0, 9.7, 0.0], [16.0, 10.0, 3.5], Some("Ext Brick 300")).await;
    let _w_w = add_box(addr, &tok, "Wall", lvl1, [0.0, 0.0, 0.0], [0.3, 10.0, 3.5], Some("Ext Brick 300")).await;
    let _w_e = add_box(addr, &tok, "Wall", lvl1, [15.7, 0.0, 0.0], [16.0, 10.0, 3.5], Some("Ext Brick 300")).await;
    let _fl = add_box(addr, &tok, "Floor", lvl1, [0.0, 0.0, -0.25], [16.0, 10.0, 0.0], Some("Concrete Slab")).await;

    // 4 Doors + 6 Windows + 1 Stair + 5 Rooms
    let mut door_ids = Vec::new();
    for i in 0..4usize {
        let x0 = 1.5 + (i as f64) * 3.0;
        let did = add_box(addr, &tok, "Door", lvl1, [x0, 0.0, 0.0], [x0 + 1.0, 0.3, 2.2], Some("Fire Door")).await;
        door_ids.push(did);
    }
    let mut win_ids = Vec::new();
    for i in 0..6usize {
        let x0 = 1.0 + (i as f64) * 2.2;
        let wid = add_box(addr, &tok, "Window", lvl1, [x0, 9.7, 0.9], [x0 + 1.5, 10.0, 2.3], Some("IGU Low-E")).await;
        win_ids.push(wid);
    }
    {
        let mut w = state.writer.write().expect("writer lock");
        w.add_element(ElementSpec {
            id: 7050,
            category: CategoryId::Stair,
            placed: true,
            bbox: FeetBox::from_meters([12.5, 2.0, 0.0], [15.2, 3.6, 3.5]).expect("stair"),
            refs: vec![u64::from(lvl1)],
        });
        for i in 1..=5usize {
            let x0 = 0.5 + ((i - 1) as f64) * 2.3;
            w.add_element(ElementSpec {
                id: 7100 + i as u32,
                category: CategoryId::Room,
                placed: true,
                bbox: FeetBox::from_meters([x0, 1.0, 0.0], [x0 + 2.1, 8.5, 3.4]).expect("room"),
                refs: vec![u64::from(lvl1)],
            });
        }
    }
    for i in 1..=5usize {
        let rid = 7100 + i as u32;
        let (st_m, _, _) = http_call(
            addr,
            Method::PATCH,
            &format!("/api/studio/elements/{rid}/meta"),
            Some(&tok),
            Some(&json!({"comments": format!("OFFICE_{i:02}"), "mark": format!("10{i}")}).to_string()),
        )
        .await;
        assert_eq!(st_m, StatusCode::OK);
    }

    let (st_pdf, _, pdf_bytes) = http_call(
        addr,
        Method::POST,
        "/api/studio/sheets/dob-set/pdf",
        Some(&tok),
        Some(r#"{"sheet_size":"arch-d","include_elevations":false,"include_sections":false,"include_zoning":false,"include_life_safety":true}"#),
    )
    .await;
    assert_eq!(st_pdf, StatusCode::OK, "dob-set failed: {}", String::from_utf8_lossy(&pdf_bytes));
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);

    // 1. T-001.00 Drawing Index must list A-602.00, A-603.00, A-604.00, A-605.00, and LS-101.00
    let t001 = extract_sheet_streams(&pdf_str, "(T-001.00)");
    for sheet in ["A-602.00", "A-603.00", "A-604.00", "A-605.00", "LS-101.00"] {
        assert!(t001.contains(sheet), "P0 #20: T-001.00 Drawing Index must list {sheet}");
    }

    // 2. Door Schedule (A-602.00) — every committed door present, 0 dropped
    let a602 = extract_sheet_streams(&pdf_str, "(A-602.");
    assert!(!a602.is_empty(), "P0 #20: Door Schedule A-602.00 missing");
    assert!(a602.contains("DOOR SCHEDULE"), "P0 #20: A-602.00 must carry DOOR SCHEDULE heading");
    for did in &door_ids {
        let mark = format!("D-{did}");
        assert!(a602.contains(&mark), "P0 #20: Door {mark} dropped from Door Schedule A-602.00");
    }

    // 3. Window Schedule (A-603.00) — every committed window present, 0 dropped
    let a603 = extract_sheet_streams(&pdf_str, "(A-603.");
    assert!(!a603.is_empty(), "P0 #20: Window Schedule A-603.00 missing");
    assert!(a603.contains("WINDOW SCHEDULE"), "P0 #20: A-603.00 must carry WINDOW SCHEDULE heading");
    for wid in &win_ids {
        let mark = format!("WN-{wid}");
        assert!(a603.contains(&mark), "P0 #20: Window {mark} dropped from Window Schedule A-603.00");
    }

    // 4. Room Finish Schedule (A-604.00) — every committed room present, 0 dropped
    let a604 = extract_sheet_streams(&pdf_str, "(A-604.");
    assert!(!a604.is_empty(), "P0 #20: Room Finish Schedule A-604.00 missing");
    assert!(a604.contains("ROOM FINISH SCHEDULE"), "P0 #20: A-604.00 must carry ROOM FINISH SCHEDULE heading");
    for i in 1..=5usize {
        let rname = format!("OFFICE_{i:02}");
        assert!(a604.contains(&rname), "P0 #20: Room {rname} dropped from Room Finish Schedule A-604.00");
    }

    // 5. Wall & Floor Assembly Type Legend (A-605.00) — graphic cut detail + UL/STC/R-value
    let a605 = extract_sheet_streams(&pdf_str, "(A-605.");
    assert!(!a605.is_empty(), "P0 #20: Wall & Floor Assembly Legend A-605.00 missing");
    assert!(a605.contains("ASSEMBLY") || a605.contains("WALL TYPE"), "P0 #20: A-605.00 must carry Assembly Legend heading");
    assert!(a605.contains("STC") && a605.contains("R-"), "P0 #20: A-605.00 must list STC and R-value ratings");

    // 6. Graphic Life-Safety Egress Plan (LS-101.00) — exit travel-path arrows, CPT distances, stair cap, fire-rated legend
    let ls101 = extract_sheet_streams(&pdf_str, "(LS-101.");
    assert!(!ls101.is_empty(), "P0 #20: Graphic Life-Safety Egress Plan LS-101.00 missing");
    assert!(ls101.contains("EGRESS") || ls101.contains("LIFE SAFETY"), "P0 #20: LS-101.00 must carry Life Safety / Egress title");
    assert!(
        ls101.contains("EXIT") && ls101.contains("FIRE BARRIER"),
        "P0 #20: LS-101.00 must include EXIT callouts and FIRE BARRIER legend"
    );
    assert!(ls101.contains("CPT") || ls101.contains("TRAVEL"), "P0 #20: LS-101.00 must include travel distance callouts");
}
