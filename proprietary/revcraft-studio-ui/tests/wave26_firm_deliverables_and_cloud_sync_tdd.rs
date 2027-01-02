//! Wave 26 TRUE RED->GREEN TDD suite:
//! - QA R12 Cloud-Sync Clash Parity: POST /api/studio/cloud/sync clash_count == GET /api/studio/clashes total_clashes
//! - P1 #22 Part 1: Pure-Rust CSI MasterFormat Project Manual (GET/POST /api/studio/export/spec-manual, Markdown & PDF)
//! - P1 #22 Part 2: EN-001.00 NYCECC Energy Envelope Compliance Sheet (in dob-set/pdf + standalone GET /api/studio/export/en001)
//! - P1 #22 Part 3: Deterministic Pure-Rust Headless 3D Shaded Perspective Renderer (POST /api/studio/export/render, PNG & PDF)

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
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
    let store = SqliteWorkshareStore::open(dir.path().join("wave26.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave26-firm-deliverables-cloud-sync-key-0123456789abcdef").expect("auth");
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

async fn send_req(addr: SocketAddr, method: Method, uri: &str, tok: &str, body: Option<String>) -> (StatusCode, String, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b =
        Request::builder().method(method).uri(uri).header("host", "localhost").header(header::AUTHORIZATION, format!("Bearer {tok}"));
    let req = if let Some(payload) = body {
        b = b.header(header::CONTENT_TYPE, "application/json");
        b.body(Body::from(payload)).expect("req")
    } else {
        b.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send_request");
    let status = resp.status();
    let ct = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, ct, bytes)
}

#[tokio::test]
async fn wave26_cloud_sync_clash_count_matches_studio_clashes() {
    let (addr, tok, _dir) = setup_app().await;

    let (st_c, _, bytes_c) = send_req(addr, Method::GET, "/api/studio/clashes", &tok, None).await;
    assert_eq!(st_c, StatusCode::OK, "GET /api/studio/clashes failed: {}", String::from_utf8_lossy(&bytes_c));
    let clashes_json: Value = serde_json::from_slice(&bytes_c).expect("clashes json");
    let expected_clashes = clashes_json["total_clashes"].as_u64().expect("total_clashes u64");

    let (st_s, _, bytes_s) = send_req(addr, Method::POST, "/api/studio/cloud/sync", &tok, None).await;
    assert_eq!(st_s, StatusCode::OK, "POST /api/studio/cloud/sync failed: {}", String::from_utf8_lossy(&bytes_s));
    let sync_json: Value = serde_json::from_slice(&bytes_s).expect("sync json");
    let synced_clashes = sync_json["clash_count"].as_u64().expect("clash_count u64");

    assert_eq!(
        synced_clashes, expected_clashes,
        "POST /api/studio/cloud/sync clash_count ({synced_clashes}) must match GET /api/studio/clashes total_clashes ({expected_clashes})"
    );

    // Multi-element regression: add intersecting Beams & Pipes so clash count grows beyond default
    for idx in 0..4 {
        let off = (idx as f64) * 0.5;
        let beam_req = json!({
            "category": "Beam",
            "x_m": 2.0 + off,
            "y_m": 2.0,
            "z_m": 2.0,
            "length_x_m": 4.0,
            "width_y_m": 0.3,
            "height_z_m": 0.4
        });
        let (sb, _, bb) = send_req(addr, Method::POST, "/api/studio/elements", &tok, Some(beam_req.to_string())).await;
        assert_eq!(sb, StatusCode::CREATED, "add beam failed: {}", String::from_utf8_lossy(&bb));

        let pipe_req = json!({
            "category": "Pipe",
            "x_m": 3.0 + off,
            "y_m": 1.0,
            "z_m": 2.1,
            "length_x_m": 0.2,
            "width_y_m": 2.5,
            "height_z_m": 0.2
        });
        let (sp, _, bp) = send_req(addr, Method::POST, "/api/studio/elements", &tok, Some(pipe_req.to_string())).await;
        assert_eq!(sp, StatusCode::CREATED, "add pipe failed: {}", String::from_utf8_lossy(&bp));
    }

    let (st_c2, _, bytes_c2) = send_req(addr, Method::GET, "/api/studio/clashes", &tok, None).await;
    assert_eq!(st_c2, StatusCode::OK);
    let clashes_json2: Value = serde_json::from_slice(&bytes_c2).expect("clashes json 2");
    let expected_clashes2 = clashes_json2["total_clashes"].as_u64().expect("total_clashes u64 2");
    assert!(expected_clashes2 > expected_clashes, "expected added intersecting walls to increase clash count");

    let (st_s2, _, bytes_s2) = send_req(addr, Method::POST, "/api/studio/cloud/sync", &tok, None).await;
    assert_eq!(st_s2, StatusCode::OK);
    let sync_json2: Value = serde_json::from_slice(&bytes_s2).expect("sync json 2");
    let synced_clashes2 = sync_json2["clash_count"].as_u64().expect("clash_count u64 2");
    assert_eq!(
        synced_clashes2, expected_clashes2,
        "multi-element cloud/sync clash_count ({synced_clashes2}) must match /clashes total_clashes ({expected_clashes2})"
    );
}

#[tokio::test]
async fn wave26_csi_masterformat_spec_manual_markdown_and_pdf() {
    let (addr, tok, _dir) = setup_app().await;

    // 1. GET Markdown Project Manual
    let (st_md, ct_md, bytes_md) = send_req(addr, Method::GET, "/api/studio/export/spec-manual", &tok, None).await;
    assert_eq!(st_md, StatusCode::OK, "GET spec-manual failed: {}", String::from_utf8_lossy(&bytes_md));
    assert!(ct_md.contains("text/markdown"), "expected text/markdown, got {ct_md}");
    let md = String::from_utf8(bytes_md).expect("utf8 markdown");
    for div in [
        "DIVISION 01",
        "DIVISION 03",
        "DIVISION 04",
        "DIVISION 05",
        "DIVISION 07",
        "DIVISION 08",
        "DIVISION 09",
        "DIVISION 22",
        "DIVISION 23",
        "DIVISION 26",
        "PART 1 - GENERAL",
        "PART 2 - PRODUCTS",
        "PART 3 - EXECUTION",
    ] {
        assert!(md.contains(div), "CSI Project Manual markdown missing '{div}'");
    }

    // BIM-grounding: active material schedule and modeled element counts
    assert!(md.contains("APPENDIX A - ACTIVE BIM MATERIAL SCHEDULE"), "missing material schedule appendix");
    assert!(md.contains("APPENDIX B - MODELED ELEMENT COUNTS") && md.contains("- Wall:"), "missing modeled element counts");

    // 2. POST PDF Project Manual with custom metadata (including non-ASCII sanitized by pdf_escape)
    let payload = json!({
        "format": "pdf",
        "project_title": "Wave 26 Tower Spec Manual",
        "architect": "RevCraft Architects — Renée 45°",
        "issue_date": "2027-01-01"
    });
    let (st_pdf, ct_pdf, bytes_pdf) = send_req(addr, Method::POST, "/api/studio/export/spec-manual", &tok, Some(payload.to_string())).await;
    assert_eq!(st_pdf, StatusCode::OK, "POST spec-manual pdf failed: {}", String::from_utf8_lossy(&bytes_pdf));
    assert!(ct_pdf.contains("application/pdf"), "expected application/pdf, got {ct_pdf}");
    assert!(bytes_pdf.starts_with(b"%PDF-1.7"), "spec manual PDF must start with %PDF-1.7");
    let pdf_txt = String::from_utf8_lossy(&bytes_pdf);
    assert!(pdf_txt.contains("Wave 26 Tower Spec Manual"), "PDF missing custom project_title");
    assert!(pdf_txt.contains("DIVISION 01") && pdf_txt.contains("DIVISION 26"), "PDF missing CSI divisions");

    // 2b. GET ?format=pdf also works
    let (st_gpdf, ct_gpdf, bytes_gpdf) = send_req(addr, Method::GET, "/api/studio/export/spec-manual?format=pdf", &tok, None).await;
    assert_eq!(st_gpdf, StatusCode::OK);
    assert!(ct_gpdf.contains("application/pdf") && bytes_gpdf.starts_with(b"%PDF-1.7"));

    // 3. Invalid format rejected with 400
    let (st_bad, _, _) = send_req(addr, Method::GET, "/api/studio/export/spec-manual?format=docx", &tok, None).await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wave26_en001_nycecc_energy_envelope_in_dob_set_and_standalone() {
    let (addr, tok, _dir) = setup_app().await;

    // 1. DOB CD PDF includes EN-001.00 by default
    let payload = json!({ "sheet_size": "arch-d" });
    let (st, ct, bytes) = send_req(addr, Method::POST, "/api/studio/sheets/dob-set/pdf", &tok, Some(payload.to_string())).await;
    assert_eq!(st, StatusCode::OK, "POST dob-set/pdf failed: {}", String::from_utf8_lossy(&bytes));
    assert!(ct.contains("application/pdf"));
    let pdf_txt = String::from_utf8_lossy(&bytes);
    assert!(pdf_txt.contains("EN-001.00"), "dob-set/pdf must include EN-001.00 sheet");
    assert!(pdf_txt.contains("/Count 24"), "default dob-set/pdf must contain 24 sheets including EN-001.00");
    assert!(pdf_txt.contains("NYCECC"), "EN-001.00 sheet must reference NYCECC");
    assert!(pdf_txt.contains("SHGC") && pdf_txt.contains("WWR"), "EN-001.00 must include SHGC and WWR compliance metrics");

    // 2. Opt-out omits EN-001.00 from both T-001.00 Drawing Index and pages (/Count 23)
    let opt_out = json!({ "sheet_size": "arch-d", "include_energy_envelope": false });
    let (st_o, _, bytes_o) = send_req(addr, Method::POST, "/api/studio/sheets/dob-set/pdf", &tok, Some(opt_out.to_string())).await;
    assert_eq!(st_o, StatusCode::OK);
    let pdf_o = String::from_utf8_lossy(&bytes_o);
    assert!(!pdf_o.contains("EN-001.00"), "opt-out must omit EN-001.00");
    assert!(pdf_o.contains("/Count 23"), "opt-out dob-set/pdf must contain /Count 23");

    // 3. Standalone EN-001.00 PDF & JSON endpoints
    let (st_e, ct_e, bytes_e) = send_req(addr, Method::GET, "/api/studio/export/en001", &tok, None).await;
    assert_eq!(st_e, StatusCode::OK, "GET /api/studio/export/en001 failed: {}", String::from_utf8_lossy(&bytes_e));
    assert!(ct_e.contains("application/pdf"));
    assert!(bytes_e.starts_with(b"%PDF-1.7"));
    let en_txt = String::from_utf8_lossy(&bytes_e);
    assert!(en_txt.contains("EN-001.00") && en_txt.contains("NYCECC"));

    let (st_j, ct_j, bytes_j) = send_req(addr, Method::GET, "/api/studio/export/en001?format=json", &tok, None).await;
    assert_eq!(st_j, StatusCode::OK, "GET /api/studio/export/en001?format=json failed");
    assert!(ct_j.contains("application/json"));
    let j: Value = serde_json::from_slice(&bytes_j).expect("en001 json");
    assert_eq!(j["sheet_number"], "EN-001.00");
    assert!(j["code_standard"].as_str().unwrap_or("").contains("NYCECC"));
    let rows = j["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r["area_m2"].as_f64().is_some_and(|v| v.is_finite() && v >= 0.0)));
    assert!(j["overall_pass"].is_boolean());
}

#[tokio::test]
async fn wave26_headless_3d_shaded_renderer_png_and_pdf() {
    let (addr, tok, _dir) = setup_app().await;

    // 1. Exterior hero PNG
    let req_ext = json!({
        "camera": "exterior_hero",
        "width": 320,
        "height": 200,
        "format": "png"
    });
    let (st_p, ct_p, png_bytes) = send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(req_ext.to_string())).await;
    assert_eq!(st_p, StatusCode::OK, "POST /api/studio/export/render png failed: {}", String::from_utf8_lossy(&png_bytes));
    assert!(ct_p.contains("image/png"), "expected image/png, got {ct_p}");
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "invalid PNG signature");
    let w = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let h = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
    assert_eq!((w, h), (320, 200), "PNG IHDR dimensions mismatch");
    assert!(png_bytes.len() > 20_000, "PNG unexpectedly tiny: {} bytes", png_bytes.len());

    // Determinism check: identical request produces byte-identical PNG
    let (st_p2, _, png_bytes_2) = send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(req_ext.to_string())).await;
    assert_eq!(st_p2, StatusCode::OK);
    assert_eq!(png_bytes, png_bytes_2, "3D shaded renderer must be byte-for-byte deterministic");

    // 2. Interior room camera PNG
    let req_int = json!({
        "camera": "interior_room",
        "width": 256,
        "height": 160,
        "format": "png"
    });
    let (st_i, ct_i, int_bytes) = send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(req_int.to_string())).await;
    assert_eq!(st_i, StatusCode::OK, "interior_room render failed: {}", String::from_utf8_lossy(&int_bytes));
    assert!(ct_i.contains("image/png"));
    assert!(int_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_ne!(png_bytes, int_bytes, "exterior_hero and interior_room must render distinct views");

    // 3. Presentation plate PDF
    let req_pdf = json!({
        "camera": "exterior_se",
        "width": 320,
        "height": 200,
        "format": "pdf"
    });
    let (st_f, ct_f, pdf_bytes) = send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(req_pdf.to_string())).await;
    assert_eq!(st_f, StatusCode::OK, "render pdf failed: {}", String::from_utf8_lossy(&pdf_bytes));
    assert!(ct_f.contains("application/pdf"));
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));
    let pdf_txt = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_txt.contains("/Subtype /Image") && pdf_txt.contains("/ColorSpace /DeviceRGB"));

    // 4. Negative validation: out-of-bounds width, zero width, invalid camera, invalid format
    let (st_bad_w, _, _) =
        send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(json!({"width": 9999, "height": 200}).to_string())).await;
    assert_eq!(st_bad_w, StatusCode::BAD_REQUEST);

    let (st_zero_w, _, _) =
        send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(json!({"width": 0, "height": 200}).to_string())).await;
    assert_eq!(st_zero_w, StatusCode::BAD_REQUEST);

    let (st_bad_c, _, _) =
        send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(json!({"camera": "orbit_saturn"}).to_string())).await;
    assert_eq!(st_bad_c, StatusCode::BAD_REQUEST);

    let (st_bad_f, _, _) =
        send_req(addr, Method::POST, "/api/studio/export/render", &tok, Some(json!({"format": "bmp"}).to_string())).await;
    assert_eq!(st_bad_f, StatusCode::BAD_REQUEST);
}
