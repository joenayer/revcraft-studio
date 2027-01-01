//! Phase 122 (366 -> 369) TDD: Multi-Category Sheet Annotations — Auto-Tag-All-Not-Tagged,
//! CSI MasterFormat Keynote Legend & Cross-Sheet Callout/Section Reference Sync (+ SVG/PDF/DXF
//! rendering, Undo/Redo, Workset Lease 409, MCP 367-369, and CSP UI guardrails).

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

async fn spawn_studio() -> (SocketAddr, String, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase122.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase122-cd-sheets-tags-keynotes").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");
    let other_editor = auth.issue_jwt("carol-editor", 3600, now, None).expect("other editor jwt");
    let viewer = auth.issue_jwt("bob-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "carol-editor", Role::Editor, now)
        .expect("other editor role");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "bob-viewer", Role::Viewer, now).expect("viewer role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, other_editor, viewer, dir)
}

async fn send_raw(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let b = Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
    let req = if let Some(v) = body {
        b.header("content-type", "application/json").body(Body::from(v.to_string())).expect("req")
    } else {
        b.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, bytes)
}

async fn send_json(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (st, bytes) = send_raw(addr, method, path, token, body).await;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }));
    (st, val)
}

async fn mcp_call(addr: SocketAddr, token: &str, id: u64, method: &str, params: Value) -> (StatusCode, Value) {
    send_json(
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
    .await
}

async fn create_plan_sheet(addr: SocketAddr, editor: &str) -> (u32, u32) {
    let (st, sheet) = send_json(
        addr,
        Method::POST,
        "/api/studio/sheets",
        editor,
        Some(json!({
            "sheet_number": "A101",
            "sheet_name": "LEVEL 1 FLOOR PLAN",
            "paper_size": "iso_a1",
            "discipline": "architectural",
            "viewports": [{
                "view_name": "Level 1 Plan",
                "kind": "floor_plan",
                "scale": 100,
                "detail_number": "1",
                "title_on_sheet": "LEVEL 1 FLOOR PLAN",
                "box_mm": [30.0, 30.0, 320.0, 220.0]
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "sheet failed: {sheet}");
    let sheet_id = sheet["sheet"]["id"].as_u64().expect("sheet id") as u32;
    let vp_id = sheet["sheet"]["viewports"][0]["viewport_id"].as_u64().expect("vp id") as u32;
    (sheet_id, vp_id)
}

#[tokio::test]
async fn phase122_auto_tag_all_not_tagged_live_svg_pdf_dxf_and_undo_redo() {
    let (addr, editor, other_editor, _viewer, _dir) = spawn_studio().await;
    // Seed a Door and Window into the showcase scene so all 4 tag shapes (pill, circle, hexagon, diamond) are verified
    let (st_d, door_resp) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Door",
            "name": "Entry Door D-101",
            "x_m": 2.5,
            "y_m": 0.0,
            "z_m": 0.0,
            "length_x_m": 0.9,
            "width_y_m": 0.15,
            "height_z_m": 2.1
        })),
    )
    .await;
    assert_eq!(st_d, StatusCode::CREATED, "seed door failed: {door_resp}");
    let (st_w, win_resp) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Window",
            "name": "Curtain Window W-101",
            "x_m": 5.5,
            "y_m": 0.0,
            "z_m": 0.9,
            "length_x_m": 1.5,
            "width_y_m": 0.15,
            "height_z_m": 1.4
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED, "seed window failed: {win_resp}");
    // Seed an element far outside the viewport crop box so HLR visibility filtering excludes it
    let (st_far, far_resp) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Door",
            "name": "Out-Of-Crop Door D-999",
            "x_m": 85.0,
            "y_m": 85.0,
            "z_m": 0.0,
            "length_x_m": 0.9,
            "width_y_m": 0.15,
            "height_z_m": 2.1
        })),
    )
    .await;
    assert_eq!(st_far, StatusCode::CREATED, "seed out-of-crop door failed: {far_resp}");
    let far_door_id = far_resp["id"]
        .as_u64()
        .or_else(|| far_resp["element_id"].as_u64())
        .or_else(|| far_resp["element"]["id"].as_u64())
        .unwrap_or_else(|| panic!("far door id missing in {far_resp}")) as u32;
    let (sheet_id, vp_id) = create_plan_sheet(addr, &editor).await;

    // Activate viewport crop box [-2..20, -2..20] so far_door_id (85, 85) is cropped out of HLR
    let (st_crop, crop_resp) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/viewports/layout"),
        &editor,
        Some(json!({
            "action": "set_crop",
            "viewport_id": vp_id,
            "crop_active": true,
            "crop_min_m": [-2.0, -2.0],
            "crop_max_m": [20.0, 20.0]
        })),
    )
    .await;
    assert_eq!(st_crop, StatusCode::OK, "set_crop failed: {crop_resp}");

    // 1. Auto-tag all untagged elements across Wall, Door, Window, Column
    let (st, tag_resp) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/tags/auto"),
        &editor,
        Some(json!({
            "viewport_id": vp_id,
            "categories": ["Wall", "Door", "Window", "Column"],
            "with_leaders": true,
            "leader_offset_mm": 8.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "auto tag failed: {tag_resp}");
    assert_eq!(tag_resp["did_change"].as_bool(), Some(true));
    let tagged_count = tag_resp["tagged_count"].as_u64().unwrap_or(0);
    assert!(tagged_count >= 4, "expected >=4 tagged elements, got {tag_resp}");
    assert_eq!(tag_resp["already_tagged_count"].as_u64(), Some(0));

    let tags = tag_resp["tags"].as_array().expect("tags array");
    let tagged_elem_ids: Vec<u32> = tags.iter().filter_map(|t| t["element_id"].as_u64().map(|v| v as u32)).collect();
    assert!(
        !tagged_elem_ids.contains(&far_door_id),
        "HLR visibility filter must exclude out-of-crop element {far_door_id}: {tagged_elem_ids:?}"
    );
    let shapes: Vec<&str> = tags.iter().filter_map(|t| t["shape"].as_str()).collect();
    assert!(shapes.contains(&"circle"), "Door should use circle tag: {shapes:?}");
    assert!(shapes.contains(&"hexagon"), "Window should use hexagon tag: {shapes:?}");
    assert!(shapes.contains(&"pill"), "Wall should use pill tag: {shapes:?}");
    assert!(shapes.contains(&"diamond"), "Column should use diamond tag: {shapes:?}");

    // 2. Idempotent second run: zero new tags added
    let undo_before = tag_resp["undo_depth"].as_u64().unwrap_or(0);
    let (st2, tag_resp2) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/tags/auto"),
        &editor,
        Some(json!({
            "viewport_id": vp_id,
            "categories": ["Wall", "Door", "Window", "Column"]
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(tag_resp2["did_change"].as_bool(), Some(false));
    assert_eq!(tag_resp2["tagged_count"].as_u64(), Some(0));
    assert!(tag_resp2["already_tagged_count"].as_u64().unwrap_or(0) >= 4);
    assert_eq!(tag_resp2["undo_depth"].as_u64(), Some(undo_before));

    // 3. SVG renders <g class="element-tags"> with live element tags
    let (st_svg, svg_bytes) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), &editor, None).await;
    assert_eq!(st_svg, StatusCode::OK);
    let svg = String::from_utf8(svg_bytes).expect("utf8 svg");
    assert!(svg.contains("class=\"element-tags\""), "SVG missing element-tags group");
    let first_tag_text = tags[0]["tag_text"].as_str().expect("tag_text");
    assert!(svg.contains(first_tag_text), "SVG missing first tag label {first_tag_text}");

    // 4. PDF 1.7 monochrome plot renders element tags with zero RGB leakage
    let (st_pdf, pdf_bytes) = send_raw(
        addr,
        Method::POST,
        "/api/studio/sheets/plot/pdf",
        &editor,
        Some(json!({
            "sheet_ids": [sheet_id],
            "monochrome": true,
            "include_annotations": true
        })),
    )
    .await;
    assert_eq!(st_pdf, StatusCode::OK);
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_str.starts_with("%PDF-1.7"));
    assert!(pdf_str.contains("0.08 G"), "monochrome PDF missing grayscale stroke");
    assert!(!pdf_str.contains(" RG "), "monochrome PDF leaked RGB stroke");
    assert!(pdf_str.contains(first_tag_text), "PDF missing element tag label {first_tag_text}");

    // 5. DXF R12 plot renders element tags on A-ANNO-SYMB
    let (st_dxf, dxf_bytes) = send_raw(
        addr,
        Method::POST,
        "/api/studio/sheets/plot/dxf",
        &editor,
        Some(json!({
            "sheet_ids": [sheet_id],
            "include_annotations": true
        })),
    )
    .await;
    assert_eq!(st_dxf, StatusCode::OK);
    let dxf = String::from_utf8(dxf_bytes).expect("utf8 dxf");
    assert!(dxf.contains("AC1009"));
    assert!(!dxf.contains("$INSUNITS"));
    assert!(dxf.contains("A-ANNO-SYMB"));
    assert!(dxf.contains(first_tag_text), "DXF missing element tag label {first_tag_text}");

    // 6. Undo removes element tags from SVG; Redo restores them
    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, svg_after_undo) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), &editor, None).await;
    assert!(!String::from_utf8_lossy(&svg_after_undo).contains("class=\"element-tags\""), "Undo must remove element-tags from SVG");
    let (st_r, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, svg_after_redo) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), &editor, None).await;
    assert!(String::from_utf8_lossy(&svg_after_redo).contains("class=\"element-tags\""), "Redo must restore element-tags to SVG");

    // 7. Error checks: 404 missing sheet, 400 invalid category, 409 workset lease
    let (st_404, _) =
        send_json(addr, Method::POST, "/api/studio/sheets/99999/tags/auto", &editor, Some(json!({ "viewport_id": vp_id }))).await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    let (st_400, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/tags/auto"),
        &editor,
        Some(json!({ "viewport_id": vp_id, "categories": ["NotARealCategory"] })),
    )
    .await;
    assert_eq!(st_400, StatusCode::BAD_REQUEST);

    let (st_ws, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &other_editor,
        Some(json!({ "ttl_seconds": 300 })),
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);
    let (st_409, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_id}/tags/auto"),
        &editor,
        Some(json!({ "viewport_id": vp_id, "categories": ["Wall"] })),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT);
    let (st_rel, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/release"),
        &other_editor,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_rel, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn phase122_csi_keynote_legend_and_cross_sheet_reference_sync() {
    let (addr, editor, _other, _viewer, _dir) = spawn_studio().await;
    let (sheet_a101, _vp_plan) = create_plan_sheet(addr, &editor).await;

    // Create second sheet A501 with Detail Viewport #3
    let (st, s2) = send_json(
        addr,
        Method::POST,
        "/api/studio/sheets",
        &editor,
        Some(json!({
            "sheet_number": "A501",
            "sheet_name": "EXTERIOR WALL DETAILS",
            "paper_size": "iso_a1",
            "discipline": "architectural",
            "viewports": [{
                "view_name": "Sill Detail",
                "kind": "section",
                "scale": 10,
                "detail_number": "3",
                "title_on_sheet": "EXTERIOR SILL DETAIL",
                "box_mm": [40.0, 40.0, 220.0, 180.0]
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "sheet A501 failed: {s2}");
    let sheet_a501 = s2["sheet"]["id"].as_u64().expect("a501 id") as u32;
    let vp_detail = s2["sheet"]["viewports"][0]["viewport_id"].as_u64().expect("detail vp id") as u32;

    // Place 5 CSI MasterFormat keynote tags on A101 (unsorted + format variants "03-30-00" / "033000" that must normalize & dedup to "03 30 00")
    for (idx, (label, x)) in
        [("09 29 00 - GYPSUM BOARD", 100.0), ("03-30-00 - CAST-IN-PLACE CONCRETE", 140.0), ("08 11 13", 180.0), ("033000", 220.0)]
            .iter()
            .enumerate()
    {
        let (st_a, ann) = send_json(
            addr,
            Method::POST,
            &format!("/api/studio/sheets/{sheet_a101}/annotations"),
            &editor,
            Some(json!({
                "kind": "keynote_tag",
                "label": label,
                "anchor_mm": [*x, 120.0 + (idx as f64) * 15.0]
            })),
        )
        .await;
        assert_eq!(st_a, StatusCode::CREATED, "keynote failed: {ann}");
    }

    // Control characters in keynote legend title must be rejected with 400
    let (st_ctrl, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/keynotes/legend"),
        &editor,
        Some(json!({ "scope": "sheet", "title": "KEYNOTE\nLEGEND" })),
    )
    .await;
    assert_eq!(st_ctrl, StatusCode::BAD_REQUEST, "control chars in legend title must return 400");

    // Generate & place CSI MasterFormat Keynote Legend on A101
    let (st_kl, kl) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/keynotes/legend"),
        &editor,
        Some(json!({
            "scope": "sheet",
            "title": "KEYNOTE LEGEND",
            "box_mm": [480.0, 30.0, 210.0, 120.0]
        })),
    )
    .await;
    assert_eq!(st_kl, StatusCode::OK, "keynote legend failed: {kl}");
    let entries = kl["legend"]["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 3, "expected 3 deduplicated CSI codes: {kl}");
    assert_eq!(entries[0]["code"].as_str(), Some("03 30 00"));
    assert_eq!(entries[0]["count"].as_u64(), Some(2));
    assert_eq!(entries[1]["code"].as_str(), Some("08 11 13"));
    assert_eq!(entries[2]["code"].as_str(), Some("09 29 00"));

    // Idempotent second call must not push Undo; Undo/Redo symmetry on keynote legend
    let kl_undo_depth = kl["undo_depth"].as_u64().unwrap_or(0);
    let (st_kl2, kl2) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/keynotes/legend"),
        &editor,
        Some(json!({
            "scope": "sheet",
            "title": "KEYNOTE LEGEND",
            "box_mm": [480.0, 30.0, 210.0, 120.0]
        })),
    )
    .await;
    assert_eq!(st_kl2, StatusCode::OK);
    assert_eq!(kl2["did_change"].as_bool(), Some(false));
    assert_eq!(kl2["undo_depth"].as_u64(), Some(kl_undo_depth));
    let (st_ku, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_ku, StatusCode::OK);
    let (_, svg_no_kl) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_a101}/svg"), &editor, None).await;
    assert!(!String::from_utf8_lossy(&svg_no_kl).contains("class=\"keynote-legend\""), "Undo must remove keynote-legend");
    let (st_kr, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_kr, StatusCode::OK);

    // Verify SVG, PDF 1.7, and DXF R12 all render the Keynote Legend
    let (_, svg_bytes) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_a101}/svg"), &editor, None).await;
    let svg = String::from_utf8(svg_bytes).expect("svg utf8");
    assert!(svg.contains("class=\"keynote-legend\""), "SVG missing keynote-legend");
    assert!(svg.contains("03 30 00") && svg.contains("08 11 13"), "SVG missing CSI codes");

    let (st_pdf, pdf_bytes) = send_raw(
        addr,
        Method::POST,
        "/api/studio/sheets/plot/pdf",
        &editor,
        Some(json!({ "sheet_ids": [sheet_a101], "monochrome": true })),
    )
    .await;
    assert_eq!(st_pdf, StatusCode::OK);
    let pdf_str = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_str.contains("KEYNOTE LEGEND") && pdf_str.contains("03 30 00"));

    let (st_dxf, dxf_bytes) =
        send_raw(addr, Method::POST, "/api/studio/sheets/plot/dxf", &editor, Some(json!({ "sheet_ids": [sheet_a101] }))).await;
    assert_eq!(st_dxf, StatusCode::OK);
    let dxf = String::from_utf8(dxf_bytes).expect("dxf utf8");
    assert!(dxf.contains("KEYNOTE LEGEND") && dxf.contains("03 30 00"));

    // Place a detail_callout on A101 with stale reference "99 / X999"
    let (st_c, callout) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/annotations"),
        &editor,
        Some(json!({
            "kind": "detail_callout",
            "label": "Sill Detail Callout",
            "reference_detail": "99",
            "reference_sheet": "X999",
            "anchor_mm": [200.0, 150.0],
            "box_mm": [160.0, 130.0, 60.0, 45.0]
        })),
    )
    .await;
    assert_eq!(st_c, StatusCode::CREATED, "callout failed: {callout}");
    let callout_id = callout["annotation"]["id"].as_u64().expect("callout id") as u32;

    // Atomic binding validation: valid binding #1 + nonexistent annotation #2 must return 404 with ZERO partial mutation
    let (st_atomic, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/references/sync"),
        &editor,
        Some(json!({
            "bindings": [
                { "annotation_id": callout_id, "target_sheet_id": sheet_a501, "target_viewport_id": vp_detail },
                { "annotation_id": 999999, "target_sheet_id": sheet_a501, "target_viewport_id": vp_detail }
            ]
        })),
    )
    .await;
    assert_eq!(st_atomic, StatusCode::NOT_FOUND, "failed second binding must abort atomically");
    let (_, svg_unmut) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_a101}/svg"), &editor, None).await;
    assert!(String::from_utf8_lossy(&svg_unmut).contains(">X999<"), "atomic failure must not have partially mutated callout #1");

    // Unbound section_marker with fallback reference_sheet="A501" + reference_detail="3" auto-binds on sync;
    // unbound callout with nonexistent reference_sheet="Z999" reports in broken_references
    let (st_fb, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/annotations"),
        &editor,
        Some(json!({
            "kind": "section_marker",
            "label": "Fallback Section",
            "reference_detail": "3",
            "reference_sheet": "A501",
            "anchor_mm": [260.0, 150.0],
            "end_mm": [300.0, 150.0]
        })),
    )
    .await;
    assert_eq!(st_fb, StatusCode::CREATED);
    let (st_br, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/annotations"),
        &editor,
        Some(json!({
            "kind": "detail_callout",
            "label": "Orphan Callout",
            "reference_detail": "1",
            "reference_sheet": "Z999",
            "anchor_mm": [320.0, 150.0],
            "box_mm": [310.0, 130.0, 40.0, 35.0]
        })),
    )
    .await;
    assert_eq!(st_br, StatusCode::CREATED);

    // Bind & sync callout to A501 Detail Viewport #3 (plus fallback section_marker auto-binds -> synced_count == 2, broken == 1)
    let (st_sync, sync_resp) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a101}/references/sync"),
        &editor,
        Some(json!({
            "bindings": [{
                "annotation_id": callout_id,
                "target_sheet_id": sheet_a501,
                "target_viewport_id": vp_detail
            }]
        })),
    )
    .await;
    assert_eq!(st_sync, StatusCode::OK, "ref sync failed: {sync_resp}");
    assert_eq!(sync_resp["synced_count"].as_u64(), Some(2));
    assert_eq!(sync_resp["broken_references"].as_array().map(|a| a.len()), Some(1));

    // Check back-references on A501 (both bound callout and fallback-bound section_marker)
    let (st_back, back_resp) =
        send_json(addr, Method::POST, &format!("/api/studio/sheets/{sheet_a501}/references/sync"), &editor, Some(json!({}))).await;
    assert_eq!(st_back, StatusCode::OK, "back-ref check failed: {back_resp}");
    assert_eq!(back_resp["back_references"].as_array().map(|a| a.len()), Some(2));
    assert_eq!(back_resp["back_references"][0]["source_sheet_number"].as_str(), Some("A101"));

    // Renumber detail viewport on A501 from "3" -> "7", re-sync A101 -> callout updates to "7" / "A501"
    let (st_renum, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/sheets/{sheet_a501}/viewports/layout"),
        &editor,
        Some(json!({
            "action": "move_resize",
            "viewport_id": vp_detail,
            "detail_number": "7"
        })),
    )
    .await;
    assert_eq!(st_renum, StatusCode::OK);

    let (st_sync2, sync2) =
        send_json(addr, Method::POST, &format!("/api/studio/sheets/{sheet_a101}/references/sync"), &editor, Some(json!({}))).await;
    assert_eq!(st_sync2, StatusCode::OK);
    assert_eq!(sync2["synced_count"].as_u64(), Some(2));
    let (_, svg2_bytes) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_a101}/svg"), &editor, None).await;
    let svg2 = String::from_utf8(svg2_bytes).expect("svg2");
    assert!(svg2.contains(">7<") && svg2.contains(">A501<"), "SVG callout bubble did not update to 7/A501");

    // Undo reverts callout back to "3"
    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, svg3_bytes) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_a101}/svg"), &editor, None).await;
    let svg3 = String::from_utf8(svg3_bytes).expect("svg3");
    assert!(svg3.contains(">3<"), "Undo must revert callout detail_number to 3");
}

#[tokio::test]
async fn phase122_mcp_369_tools_round2_p2_polish_and_csp_ui_guardrails() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    let (st, list) = mcp_call(addr, &editor, 1, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 390, "expected 369 MCP tools, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_sheet_tag_all_not_tagged", "revcraft_sheet_keynote_legend", "revcraft_sheet_reference_sync"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    let (sheet_id, vp_id) = create_plan_sheet(addr, &editor).await;

    // Viewer RBAC rejected on mutating MCP tool
    let (_, v_res) = mcp_call(
        addr,
        &viewer,
        2,
        "tools/call",
        json!({
            "name": "revcraft_sheet_tag_all_not_tagged",
            "arguments": { "sheet_id": sheet_id, "viewport_id": vp_id }
        }),
    )
    .await;
    assert_eq!(v_res["result"]["isError"].as_bool(), Some(true));
    assert_eq!(v_res["result"]["structuredContent"]["error"]["code"].as_str(), Some("FORBIDDEN_ROLE"));

    // Editor succeeds on all 3 new MCP tools
    let (_, r1) = mcp_call(
        addr,
        &editor,
        3,
        "tools/call",
        json!({
            "name": "revcraft_sheet_tag_all_not_tagged",
            "arguments": { "sheet_id": sheet_id, "viewport_id": vp_id, "with_leaders": true }
        }),
    )
    .await;
    assert_eq!(r1["result"]["isError"].as_bool(), Some(false), "mcp tag_all failed: {r1}");

    let (_, r2) = mcp_call(
        addr,
        &editor,
        4,
        "tools/call",
        json!({
            "name": "revcraft_sheet_keynote_legend",
            "arguments": { "sheet_id": sheet_id, "scope": "sheet" }
        }),
    )
    .await;
    assert_eq!(r2["result"]["isError"].as_bool(), Some(false), "mcp keynote_legend failed: {r2}");

    let (_, r3) = mcp_call(
        addr,
        &editor,
        5,
        "tools/call",
        json!({
            "name": "revcraft_sheet_reference_sync",
            "arguments": { "sheet_id": sheet_id }
        }),
    )
    .await;
    assert_eq!(r3["result"]["isError"].as_bool(), Some(false), "mcp ref_sync failed: {r3}");

    // Strict CSP & UI guardrails for Phase 122 controls
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");
    for id in [
        "p122-tag-cats",
        "p122-tag-leaders",
        "p122-tag-all-btn",
        "p122-legend-scope",
        "p122-keynote-legend-btn",
        "p122-sync-refs-btn",
        "p122-status",
    ] {
        assert!(html.contains(id), "studio_app.html missing {id}");
        assert!(js.contains(id), "studio_app.js missing {id}");
    }
    assert!(!html.contains("onclick="), "studio_app.html must not contain inline onclick=");
    assert!(!js.contains("innerHTML"), "studio_app.js must not use innerHTML");
    assert!(!js.contains("outerHTML"), "studio_app.js must not use outerHTML");
    assert!(!js.contains("insertAdjacentHTML"), "studio_app.js must not use insertAdjacentHTML");
    assert!(js.contains("clampP120Err(msg)"), "setP122Status must clamp error messages");
    assert!(html.contains(".p122-err"), "studio_app.html must define visible .p122-err class");
    assert!(js.contains("'p122-err'"), "setP122Status must toggle visible .p122-err class");
    assert!(js.contains("Math.max(6, Math.min(14, shW * 0.012))"), "live drag must use dynamic hSize");
}
