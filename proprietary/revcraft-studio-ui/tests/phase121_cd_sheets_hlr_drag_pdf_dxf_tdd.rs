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
    let store = SqliteWorkshareStore::open(dir.path().join("phase121.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase121-cd-sheets-hlr-plot-32b!").expect("auth");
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

async fn send_req_bytes(
    addr: SocketAddr,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b = Request::builder().method(method).uri(path).header("host", addr.to_string());
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    let req = if let Some(v) = body {
        b.header("content-type", "application/json").body(Body::from(v.to_string())).expect("req")
    } else {
        b.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, ctype, bytes)
}

async fn send_req(addr: SocketAddr, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, String) {
    let (st, _, bytes) = send_req_bytes(addr, method, path, token, body).await;
    (st, String::from_utf8_lossy(&bytes).to_string())
}

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    let (st, raw) = send_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        Some(token),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 121,
            "method": method,
            "params": params
        })),
    )
    .await;
    let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({"raw": raw}));
    (st, parsed)
}

#[tokio::test]
async fn phase121_viewport_hlr_cut_plane_projection_svg_and_undo_tdd() {
    let (addr, editor, viewer, _dir) = spawn_studio().await;

    // Create 3 elements:
    // 1) Tall Wall A at x=[0..4], y=[0..0.3], z=[0..3.0] -> CUT at plan z=1.2, and occluder in section
    // 2) Low Furniture B at x=[0..2], y=[2..3], z=[0..0.6] -> PROJECTED (below cut z=1.2)
    // 3) Pipe C at x=[0.5..3.5], y=[1.5..1.8], z=[0.5..2.5] -> HIDDEN behind Wall A in section (looking along +Y)
    let mut elem_ids = Vec::new();
    for spec in [
        json!({"category": "Wall", "name": "HLR Cut Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.3, "height_z_m": 3.0}),
        json!({"category": "Floor", "name": "HLR Low Plinth", "x_m": 0.5, "y_m": 2.0, "z_m": 0.0, "length_x_m": 1.5, "width_y_m": 0.8, "height_z_m": 0.6}),
        json!({"category": "Pipe", "name": "HLR Occluded Pipe", "x_m": 0.5, "y_m": 1.5, "z_m": 0.5, "length_x_m": 3.0, "width_y_m": 0.3, "height_z_m": 1.5}),
    ] {
        let (st, raw) = send_req(addr, Method::POST, "/api/studio/elements", Some(&editor), Some(spec)).await;
        assert_eq!(st, StatusCode::CREATED, "create element failed: {raw}");
        let v: Value = serde_json::from_str(&raw).unwrap();
        elem_ids
            .push(v["id"].as_u64().or_else(|| v["element"]["id"].as_u64()).unwrap_or_else(|| panic!("missing element id in {raw}")) as u32);
    }

    // Create sheet with 2 viewports: FloorPlan + Section
    let (st, raw) = send_req(
        addr,
        Method::POST,
        "/api/studio/sheets",
        Some(&editor),
        Some(json!({
            "sheet_number": "A121",
            "sheet_name": "HLR Cut & Section Sheet",
            "paper_size": "iso_a1",
            "discipline": "architectural",
            "viewports": [
                {"view_name": "Level 1 Plan", "kind": "floor_plan", "scale": 100},
                {"view_name": "Section A-A", "kind": "section", "scale": 50}
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create sheet failed: {raw}");
    let sv: Value = serde_json::from_str(&raw).unwrap();
    let sheet_id = sv["sheet"]["id"].as_u64().unwrap() as u32;
    let plan_vp_id = sv["sheet"]["viewports"][0]["viewport_id"].as_u64().unwrap() as u32;
    let sec_vp_id = sv["sheet"]["viewports"][1]["viewport_id"].as_u64().unwrap() as u32;

    // Viewer RBAC rejected (403)
    let (st_rbac, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/{plan_vp_id}/projection"),
        Some(&viewer),
        Some(json!({"cut_plane_m": 1.2, "view_depth_m": 5.0})),
    )
    .await;
    assert_eq!(st_rbac, StatusCode::FORBIDDEN);

    // Invalid view_depth_m <= 0 rejected (400)
    let (st_bad, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/{plan_vp_id}/projection"),
        Some(&editor),
        Some(json!({"cut_plane_m": 1.2, "view_depth_m": 0.0})),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // Configure FloorPlan cut plane at 1.2 m with poché cut fill
    let (st_p1, raw_p1) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/{plan_vp_id}/projection"),
        Some(&editor),
        Some(json!({
            "cut_plane_m": 1.2,
            "view_depth_m": 4.0,
            "show_hidden_lines": true,
            "poche_cut_fill": true,
            "display_style": "shaded_poche"
        })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK, "plan projection failed: {raw_p1}");
    let p1v: Value = serde_json::from_str(&raw_p1).unwrap();
    assert_eq!(p1v["did_change"].as_bool(), Some(true));
    assert!(p1v["projection"]["cut_count"].as_u64().unwrap() >= 1, "expected cut elements: {raw_p1}");
    assert!(p1v["projection"]["projected_count"].as_u64().unwrap() >= 1, "expected projected elements: {raw_p1}");
    let depth_after_p1 = p1v["undo_depth"].as_u64().unwrap();

    // No-op repeat does not push duplicate Undo entry
    let (st_noop, raw_noop) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/{plan_vp_id}/projection"),
        Some(&editor),
        Some(json!({
            "cut_plane_m": 1.2,
            "view_depth_m": 4.0,
            "show_hidden_lines": true,
            "poche_cut_fill": true,
            "display_style": "shaded_poche"
        })),
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK);
    let noop_v: Value = serde_json::from_str(&raw_noop).unwrap();
    assert_eq!(noop_v["did_change"].as_bool(), Some(false));
    assert_eq!(noop_v["undo_depth"].as_u64().unwrap(), depth_after_p1);

    // Configure Section viewport at y = -0.5 looking +Y with show_hidden_lines=true
    let (st_s1, raw_s1) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/{sec_vp_id}/projection"),
        Some(&editor),
        Some(json!({
            "cut_plane_m": -0.5,
            "view_depth_m": 10.0,
            "show_hidden_lines": true,
            "poche_cut_fill": true,
            "display_style": "hidden_line"
        })),
    )
    .await;
    assert_eq!(st_s1, StatusCode::OK, "section projection failed: {raw_s1}");
    let s1v: Value = serde_json::from_str(&raw_s1).unwrap();
    assert!(s1v["projection"]["hidden_count"].as_u64().unwrap() >= 1, "expected occluded hidden element in section: {raw_s1}");

    // Verify live ISO 128 SVG contains hlr-cut (0.50 + poché), hlr-projected (0.25 + shaded_poche fill), and hlr-hidden (0.18 dashed 3,2)
    let (st_svg, svg) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg, StatusCode::OK);
    assert!(svg.contains("class=\"hlr-cut\""), "SVG must emit hlr-cut elements");
    assert!(svg.contains("fill=\"#cbd5e1\""), "SVG must emit poché cut fill");
    assert!(svg.contains("fill=\"#f1f5f9\""), "SVG must emit shaded_poche fill on projected elements");
    assert!(svg.contains("class=\"hlr-projected\""), "SVG must emit hlr-projected elements");
    assert!(svg.contains("class=\"hlr-hidden\""), "SVG must emit hlr-hidden occluded elements");
    assert!(svg.contains("stroke-dasharray=\"3,2\""), "SVG must emit ISO 128 hidden dashed linework");

    // 1-step Undo reverts section viewport projection (cut_plane back to 0.0 -> Pipe no longer occluded behind Wall A)
    let (st_u, _) = send_req(addr, Method::POST, "/api/studio/undo", Some(&editor), Some(json!({}))).await;
    assert_eq!(st_u, StatusCode::OK);
    let (st_svg_u, svg_u) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg_u, StatusCode::OK);
    assert!(!svg_u.contains("class=\"hlr-hidden\""), "Undo must revert section cut plane so hlr-hidden disappears");

    // Redo restores section viewport projection and hlr-hidden returns
    let (st_r, _) = send_req(addr, Method::POST, "/api/studio/redo", Some(&editor), Some(json!({}))).await;
    assert_eq!(st_r, StatusCode::OK);
    let (st_svg_r, svg_r) = send_req(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), Some(&viewer), None).await;
    assert_eq!(st_svg_r, StatusCode::OK);
    assert!(svg_r.contains("class=\"hlr-hidden\""), "Redo must restore section HLR hidden elements");

    // Unknown sheet_id on /projection -> 404
    let (st_404_proj, _) =
        send_req(addr, Method::POST, "/api/studio/sheets/999999/viewports/1/projection", Some(&editor), Some(json!({"cut_plane_m": 1.2})))
            .await;
    assert_eq!(st_404_proj, StatusCode::NOT_FOUND);

    // Workset lease held by another user -> 409 CONFLICT on /projection
    let auth = AuthConfig::new(b"phase121-cd-sheets-hlr-plot-32b!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let other_editor = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin jwt");
    let (st_borrow, raw_borrow) = send_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        Some(&other_editor),
        Some(json!({"ttl_seconds": 300})),
    )
    .await;
    assert_eq!(st_borrow, StatusCode::OK, "borrow Architecture workset failed: {raw_borrow}");
    let (st_409, _) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/{plan_vp_id}/projection"),
        Some(&editor),
        Some(json!({"cut_plane_m": 1.4})),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT, "locked Architecture workset must return 409 on /projection");
    let (st_rel, _) = send_req(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/release"),
        Some(&other_editor),
        Some(json!({})),
    )
    .await;
    assert_eq!(st_rel, StatusCode::NO_CONTENT);
    let _ = elem_ids;
}

#[tokio::test]
async fn phase121_batch_plot_vector_pdf17_and_dxf_r12_multi_sheet_tdd() {
    let (addr, editor, viewer, _dir) = spawn_studio().await;

    // 0-sheet plot before any sheets exist -> 400 BAD_REQUEST
    let (st_empty, _) = send_req(addr, Method::POST, "/api/studio/sheets/plot/pdf", Some(&viewer), Some(json!({}))).await;
    assert_eq!(st_empty, StatusCode::BAD_REQUEST, "empty sheet set must return 400");

    // > 32 sheets in single batch plot request -> 400 BAD_REQUEST on both PDF and DXF
    let too_many: Vec<u32> = (1..=33).collect();
    let (st_cap_pdf, _) =
        send_req(addr, Method::POST, "/api/studio/sheets/plot/pdf", Some(&viewer), Some(json!({"sheet_ids": too_many}))).await;
    assert_eq!(st_cap_pdf, StatusCode::BAD_REQUEST);
    let (st_cap_dxf, _) =
        send_req(addr, Method::POST, "/api/studio/sheets/plot/dxf", Some(&viewer), Some(json!({"sheet_ids": too_many}))).await;
    assert_eq!(st_cap_dxf, StatusCode::BAD_REQUEST);

    // Create 2 walls + 2 sheets (ISO A1 + ISO A3)
    let mut wall_ids = Vec::new();
    for (name, x) in [("Plot Wall 1", 0.0), ("Plot Wall 2", 4.0)] {
        let (st, raw) = send_req(
            addr,
            Method::POST,
            "/api/studio/elements",
            Some(&editor),
            Some(json!({"category": "Wall", "name": name, "x_m": x, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.3, "width_y_m": 4.0, "height_z_m": 3.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let v: Value = serde_json::from_str(&raw).unwrap();
        wall_ids.push(v["id"].as_u64().or_else(|| v["element"]["id"].as_u64()).unwrap() as u32);
    }

    let mut sheet_ids = Vec::new();
    let mut first_vp_id = 0u32;
    for (idx, (num, name, size)) in [("A101", "Ground Floor Plan", "iso_a1"), ("A201", "Building Section", "iso_a3")].iter().enumerate() {
        let (st, raw) = send_req(
            addr,
            Method::POST,
            "/api/studio/sheets",
            Some(&editor),
            Some(json!({
                "sheet_number": num,
                "sheet_name": name,
                "paper_size": size,
                "discipline": "architectural",
                "viewports": [{"view_name": name, "kind": "floor_plan", "scale": 100}]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "sheet create failed: {raw}");
        let v: Value = serde_json::from_str(&raw).unwrap();
        sheet_ids.push(v["sheet"]["id"].as_u64().unwrap() as u32);
        if idx == 0 {
            first_vp_id = v["sheet"]["viewports"][0]["viewport_id"].as_u64().unwrap() as u32;
        }
    }

    // Place a live dimension chain across Plot Wall 1 & Plot Wall 2 on A101
    let (st_dim, raw_dim) = send_req(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{}/dimensions", sheet_ids[0]),
        Some(&editor),
        Some(json!({
            "viewport_id": first_vp_id,
            "element_ids": wall_ids,
            "axis": "horizontal",
            "anchor_mode": "center",
            "unit": "mm",
            "offset_mm": 12.0,
            "eq_mode": false
        })),
    )
    .await;
    assert_eq!(st_dim, StatusCode::CREATED, "dimension chain create failed: {raw_dim}");

    // Multi-sheet Vector PDF 1.7 export (Viewer allowed)
    let (st_pdf, ctype_pdf, pdf_bytes) = send_req_bytes(
        addr,
        Method::POST,
        "/api/studio/sheets/plot/pdf",
        Some(&viewer),
        Some(json!({
            "sheet_ids": sheet_ids,
            "include_hidden_lines": true,
            "include_dimensions": true,
            "include_annotations": true,
            "monochrome": false
        })),
    )
    .await;
    assert_eq!(st_pdf, StatusCode::OK, "pdf plot failed: {}", String::from_utf8_lossy(&pdf_bytes));
    assert!(ctype_pdf.contains("application/pdf"), "unexpected content-type: {ctype_pdf}");
    assert!(pdf_bytes.starts_with(b"%PDF-1.7\n"), "must start with %PDF-1.7");
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_str.contains("/Count 2"), "multi-sheet PDF must have /Count 2 pages");
    assert!(pdf_str.contains("2383.94") && pdf_str.contains("1683.78"), "must include ISO A1 MediaBox in pt");
    assert!(pdf_str.contains("1190.55") && pdf_str.contains("841.89"), "must include ISO A3 MediaBox in pt");
    assert!(pdf_str.contains("A101") && pdf_str.contains("A201"), "must include sheet numbers");
    assert!(pdf_str.contains("W n"), "must include PDF viewport clipping path");
    assert!(pdf_str.contains("(4000 mm) Tj"), "PDF must include live dimension chain label");
    assert!(pdf_str.contains("xref") && pdf_str.contains("%%EOF"), "must emit valid xref + %%EOF");

    // Monochrome PDF mode must emit pure grayscale G/g operators and zero tinted RGB
    let (st_mono, _, mono_bytes) = send_req_bytes(
        addr,
        Method::POST,
        "/api/studio/sheets/plot/pdf",
        Some(&viewer),
        Some(json!({
            "sheet_ids": sheet_ids,
            "monochrome": true
        })),
    )
    .await;
    assert_eq!(st_mono, StatusCode::OK);
    let mono_str = String::from_utf8_lossy(&mono_bytes);
    assert!(mono_str.contains("0.08 G") && mono_str.contains("0.08 g"), "monochrome PDF must emit grayscale G/g operators");
    assert!(!mono_str.contains(" RG ") && !mono_str.contains(" rg "), "monochrome PDF must not emit RGB RG/rg color operators");

    // Unknown sheet_id -> 404 on both PDF and DXF
    let (st_404, _) =
        send_req(addr, Method::POST, "/api/studio/sheets/plot/pdf", Some(&viewer), Some(json!({"sheet_ids": [999999]}))).await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);
    let (st_404_dxf, _) =
        send_req(addr, Method::POST, "/api/studio/sheets/plot/dxf", Some(&viewer), Some(json!({"sheet_ids": [999999]}))).await;
    assert_eq!(st_404_dxf, StatusCode::NOT_FOUND);

    // Multi-sheet AutoCAD DXF R12 (AC1009) export (Viewer allowed)
    let (st_dxf, ctype_dxf, dxf_bytes) = send_req_bytes(
        addr,
        Method::POST,
        "/api/studio/sheets/plot/dxf",
        Some(&viewer),
        Some(json!({
            "sheet_ids": sheet_ids,
            "include_hidden_lines": true,
            "include_dimensions": true,
            "include_annotations": true
        })),
    )
    .await;
    assert_eq!(st_dxf, StatusCode::OK, "dxf plot failed: {}", String::from_utf8_lossy(&dxf_bytes));
    assert!(ctype_dxf.contains("dxf") || ctype_dxf.contains("text/plain"));
    let dxf = String::from_utf8_lossy(&dxf_bytes);
    assert!(dxf.contains("$ACADVER\n1\nAC1009"), "strict DXF R12 AC1009 required");
    assert!(dxf.contains("$MEASUREMENT\n70\n1\n"), "metric $MEASUREMENT=1 required");
    assert!(!dxf.contains("$INSUNITS"), "strict DXF R12 must NOT emit $INSUNITS");
    assert!(dxf.contains("LTYPE\n2\nCONTINUOUS\n"), "must define LTYPE CONTINUOUS");
    assert!(dxf.contains("LTYPE\n2\nDASHED\n"), "must define LTYPE DASHED");
    assert!(dxf.contains("G-ANNO-TTLB") && dxf.contains("A-WALL-CUT") && dxf.contains("A-WALL-PROJ"), "must define AIA layers");
    assert!(dxf.contains("A101") && dxf.contains("A201"), "must include both sheet numbers");
    assert!(dxf.contains("0\nLINE\n8\nA-DIMS\n"), "DXF must emit live A-DIMS dimension/witness/tick LINE entities");
    assert!(dxf.contains("0\nTEXT\n8\nA-DIMS\n") && dxf.contains("4000 mm"), "DXF must emit live A-DIMS TEXT label");
    assert!(dxf.ends_with("0\nEOF\n"), "DXF must end with 0\\nEOF\\n");
}

#[tokio::test]
async fn phase121_mcp_366_tools_and_interactive_drag_crop_ui_tdd() {
    let (addr, editor, viewer, _dir) = spawn_studio().await;

    // 1. MCP tools/list == 366 with #364-#366 schemas
    let (st_list, list_v) = mcp_call(addr, &editor, "tools/list", json!({})).await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = list_v["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 381, "expected 366 MCP tools in Phase 121, got {}", tools.len());
    for name in ["revcraft_sheet_viewport_projection", "revcraft_sheet_batch_plot_pdf", "revcraft_sheet_batch_plot_dxf"] {
        let t = tools.iter().find(|t| t["name"].as_str() == Some(name)).unwrap_or_else(|| panic!("missing tool {name}"));
        assert_eq!(t["inputSchema"]["additionalProperties"].as_bool(), Some(false), "{name} must set additionalProperties: false");
    }

    // 2. Create sheet and invoke all 3 MCP tools
    let (st_s, raw_s) = send_req(
        addr,
        Method::POST,
        "/api/studio/sheets",
        Some(&editor),
        Some(json!({
            "sheet_number": "A366",
            "sheet_name": "MCP Plot Sheet",
            "paper_size": "iso_a1",
            "viewports": [{"view_name": "Plan 1", "kind": "floor_plan", "scale": 100}]
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::CREATED);
    let sv: Value = serde_json::from_str(&raw_s).unwrap();
    let sid = sv["sheet"]["id"].as_u64().unwrap() as u32;
    let vpid = sv["sheet"]["viewports"][0]["viewport_id"].as_u64().unwrap() as u32;

    let (_, proj_res) = mcp_call(
        addr,
        &editor,
        "tools/call",
        json!({
            "name": "revcraft_sheet_viewport_projection",
            "arguments": {
                "sheet_id": sid,
                "viewport_id": vpid,
                "cut_plane_m": 1.2,
                "view_depth_m": 8.0,
                "show_hidden_lines": true,
                "poche_cut_fill": true,
                "display_style": "shaded_poche"
            }
        }),
    )
    .await;
    assert!(proj_res["error"].is_null(), "projection MCP failed: {proj_res}");

    let (_, pdf_res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({
            "name": "revcraft_sheet_batch_plot_pdf",
            "arguments": { "sheet_ids": [sid], "include_base64": true }
        }),
    )
    .await;
    assert!(pdf_res["error"].is_null(), "pdf MCP failed: {pdf_res}");

    let (_, dxf_res) = mcp_call(
        addr,
        &viewer,
        "tools/call",
        json!({
            "name": "revcraft_sheet_batch_plot_dxf",
            "arguments": { "sheet_ids": [sid], "include_dxf_text": true }
        }),
    )
    .await;
    assert!(dxf_res["error"].is_null(), "dxf MCP failed: {dxf_res}");

    // 3. Verify strict-CSP / WCAG HTML + JS markers for interactive on-sheet viewport drag/crop + HLR + batch plot
    let (st_html, html) = send_req(addr, Method::GET, "/", None, None).await;
    assert_eq!(st_html, StatusCode::OK);
    for id in [
        "id=\"p121-sheet-overlay\"",
        "id=\"p121-drag-mode\"",
        "id=\"p121-cut-plane\"",
        "id=\"p121-view-depth\"",
        "id=\"p121-show-hidden\"",
        "id=\"p121-poche-fill\"",
        "id=\"btn-p121-apply-proj\"",
        "id=\"btn-p121-plot-pdf\"",
        "id=\"btn-p121-plot-dxf\"",
    ] {
        assert!(html.contains(id), "studio_app.html missing {id}");
    }
    assert!(!html.contains("onclick="), "strict CSP forbids inline onclick");

    let (st_js, js) = send_req(addr, Method::GET, "/app.js", None, None).await;
    assert_eq!(st_js, StatusCode::OK);
    for marker in [
        "renderP121SheetOverlay",
        "cancelP121Drag",
        "applyP121Projection",
        "downloadP121BatchPlot",
        "/api/studio/sheets/plot/pdf",
        "/api/studio/sheets/plot/dxf",
    ] {
        assert!(js.contains(marker), "studio_app.js missing {marker}");
    }
    let p121_start = js.find("function p121SvgEl").expect("p121 JS section start");
    let p121_slice = &js[p121_start..];
    assert!(!p121_slice.contains("innerHTML"), "P121 JS must not use innerHTML");
    assert!(!p121_slice.contains("insertAdjacentHTML"), "P121 JS must not use insertAdjacentHTML");
    assert!(!p121_slice.contains("http://"), "P121 JS must not embed http:// namespace URLs");
}
