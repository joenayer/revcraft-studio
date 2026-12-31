//! Wave 3 TDD: ISO 16739-1 IFC4 Opening/Void/Fill Triad (`IfcOpeningElement`, `IfcRelVoidsElement`,
//! `IfcRelFillsElement`) and Net `Qto_WallBaseQuantities` (`NetSideArea`, `NetVolume`, WR22 >= 0)
//! across MCP `revcraft_export_model(format="ifc4")`, HTTP `/api/studio/export/ifc4`, and
//! `revcraft_validate_ifc4`.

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

async fn spawn_studio() -> (SocketAddr, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave3.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave3-ifc4-opening-triad-net-qto-tdd-32b!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, dir)
}

async fn mcp_ok(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> Value {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/studio/mcp")
        .header("host", addr.to_string())
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(payload.to_string()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK, "HTTP 200 expected for MCP call {name}");
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let v: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(v.get("error").is_none(), "JSON-RPC error on {name}: {v}");
    let res = &v["result"];
    assert!(!res["isError"].as_bool().unwrap_or(false), "MCP error on {name}: {res}");
    if let Some(sc) = res.get("structuredContent").filter(|v| !v.is_null()) {
        sc.clone()
    } else {
        let text = res["content"][0]["text"].as_str().unwrap_or("{}");
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
    }
}

async fn http_get_text(addr: SocketAddr, token: &str, uri: &str) -> String {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK, "HTTP 200 expected for GET {uri}");
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

fn parse_entities(step: &str) -> BTreeMap<u64, (String, String)> {
    let mut map = BTreeMap::new();
    for line in step.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('#')
            && let Some((id_s, rhs)) = rest.split_once('=')
            && let Ok(id) = id_s.trim().parse::<u64>()
            && let Some((etype, _)) = rhs.split_once('(')
        {
            map.insert(id, (etype.trim().to_ascii_uppercase(), rhs.to_string()));
        }
    }
    map
}

fn extract_refs(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(id) = s[start..end].parse::<u64>()
            {
                out.push(id);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

fn find_quantity_value(entities: &BTreeMap<u64, (String, String)>, qto_name: &str, qty_name: &str) -> Option<f64> {
    for (etype, rhs) in entities.values() {
        if etype == "IFCELEMENTQUANTITY" && rhs.contains(&format!("'{qto_name}'")) {
            for r in extract_refs(rhs) {
                if let Some((qtype, qrhs)) = entities.get(&r)
                    && matches!(qtype.as_str(), "IFCQUANTITYAREA" | "IFCQUANTITYVOLUME" | "IFCQUANTITYLENGTH")
                    && qrhs.contains(&format!("'{qty_name}'"))
                {
                    let inner = qrhs.split_once('(')?.1.trim_end_matches(");");
                    let parts: Vec<&str> = inner.split(',').collect();
                    if let Some(val_s) = parts.get(3) {
                        return val_s.trim().parse::<f64>().ok();
                    }
                }
            }
        }
    }
    None
}

#[tokio::test]
async fn wave3_tdd1_hosted_door_and_window_emit_opening_triad_and_net_qto() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "South Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    // Place hosted door (1.0m x 2.1m = 2.1 m2) + hosted window (2.0m x 1.5m = 3.0 m2) => 5.1 m2 deduction => 24.9 m2 net
    mcp_ok(
        addr,
        &token,
        "revcraft_place_hosted_opening",
        json!({
            "host_wall_id": wall_id,
            "category": "Door",
            "offset_along_wall_m": 2.0,
            "width_m": 1.0,
            "height_m": 2.1,
            "sill_height_m": 0.0
        }),
    )
    .await;
    mcp_ok(
        addr,
        &token,
        "revcraft_place_hosted_opening",
        json!({
            "host_wall_id": wall_id,
            "category": "Window",
            "offset_along_wall_m": 6.0,
            "width_m": 2.0,
            "height_m": 1.5,
            "sill_height_m": 0.9
        }),
    )
    .await;

    let mcp_ifc = mcp_ok(addr, &token, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = mcp_ifc["content"].as_str().expect("ifc4 content");
    let http_step = http_get_text(addr, &token, "/api/studio/export/ifc4").await;
    assert_eq!(step, http_step, "MCP and HTTP IFC4 exports must match verbatim");

    let ents = parse_entities(step);
    let openings: Vec<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCOPENINGELEMENT").map(|(&id, _)| id).collect();
    let voids: Vec<(u64, Vec<u64>)> =
        ents.iter().filter(|(_, (t, _))| t == "IFCRELVOIDSELEMENT").map(|(&id, (_, rhs))| (id, extract_refs(rhs))).collect();
    let fills: Vec<(u64, Vec<u64>)> =
        ents.iter().filter(|(_, (t, _))| t == "IFCRELFILLSELEMENT").map(|(&id, (_, rhs))| (id, extract_refs(rhs))).collect();

    assert_eq!(openings.len(), 2, "expected 2 IFCOPENINGELEMENTs (door + window), got {}", openings.len());
    assert_eq!(voids.len(), 2, "expected 2 IFCRELVOIDSELEMENTs, got {}", voids.len());
    assert_eq!(fills.len(), 2, "expected 2 IFCRELFILLSELEMENTs, got {}", fills.len());

    // Verify exact ISO 16739-1 direction:
    // IfcRelVoidsElement(#wall, #opening) and IfcRelFillsElement(#opening, #door_or_window)
    for (_, refs) in &voids {
        assert_eq!(refs.len(), 2, "IFCRELVOIDSELEMENT must reference (host, opening)");
        assert_eq!(ents.get(&refs[0]).map(|(t, _)| t.as_str()), Some("IFCWALL"));
        assert_eq!(ents.get(&refs[1]).map(|(t, _)| t.as_str()), Some("IFCOPENINGELEMENT"));
    }
    for (_, refs) in &fills {
        assert_eq!(refs.len(), 2, "IFCRELFILLSELEMENT must reference (opening, filling)");
        assert_eq!(ents.get(&refs[0]).map(|(t, _)| t.as_str()), Some("IFCOPENINGELEMENT"));
        let fill_type = ents.get(&refs[1]).map(|(t, _)| t.as_str());
        assert!(matches!(fill_type, Some("IFCDOOR" | "IFCWINDOW")), "unexpected fill target: {fill_type:?}");
    }

    // Verify openings carry real 3D placement + shape and are NOT in IFCRELCONTAINEDINSPATIALSTRUCTURE
    for oid in &openings {
        let (_, rhs) = &ents[oid];
        let orefs = extract_refs(rhs);
        assert_eq!(orefs.len(), 2, "IFCOPENINGELEMENT #{oid} must carry (#local_placement, #product_def_shape): {rhs}");
        assert_eq!(ents.get(&orefs[0]).map(|(t, _)| t.as_str()), Some("IFCLOCALPLACEMENT"));
        assert_eq!(ents.get(&orefs[1]).map(|(t, _)| t.as_str()), Some("IFCPRODUCTDEFINITIONSHAPE"));
    }
    for (etype, rhs) in ents.values() {
        if etype == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            for r in extract_refs(rhs) {
                assert!(!openings.contains(&r), "IFCOPENINGELEMENT #{r} must NOT be in IFCRELCONTAINEDINSPATIALSTRUCTURE");
            }
        }
    }

    // Verify NetSideArea = 24.9 m2 and NetVolume = 24.9 * 0.30 = 7.47 m3 in Qto_WallBaseQuantities
    let net_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetSideArea").expect("NetSideArea missing");
    let net_vol = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetVolume").expect("NetVolume missing");
    assert!((net_area - 24.9).abs() < 0.05, "expected NetSideArea ~24.9, got {net_area}");
    assert!((net_vol - 7.47).abs() < 0.05, "expected NetVolume ~7.47, got {net_vol}");

    let val = mcp_ok(addr, &token, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "IFC4 errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}

#[tokio::test]
async fn wave3_tdd2_unlinked_thin_door_and_phase70_unfilled_opening_triad() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "Gallery Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    // 40mm thin unlinked door (0.9m x 0.04m x 2.0m = 1.8 m2)
    mcp_ok(
        addr,
        &token,
        "revcraft_create_element",
        json!({
            "category": "door",
            "x_m": 2.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 0.9, "width_y_m": 0.04, "height_z_m": 2.0
        }),
    )
    .await;

    // Unfilled Phase 70 architectural wall opening (2.0m x 1.5m = 3.0 m2)
    mcp_ok(
        addr,
        &token,
        "revcraft_manage_wall_openings",
        json!({
            "action": "create",
            "name": "Pass-Through Portal",
            "host_element_id": wall_id,
            "opening_kind": "rectangular",
            "width_m": 2.0,
            "height_m": 1.5,
            "sill_height_m": 0.9,
            "offset_along_wall_m": 6.5
        }),
    )
    .await;

    let mcp_ifc = mcp_ok(addr, &token, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = mcp_ifc["content"].as_str().expect("ifc4 content");
    let ents = parse_entities(step);

    let openings = ents.values().filter(|(t, _)| t == "IFCOPENINGELEMENT").count();
    let voids = ents.values().filter(|(t, _)| t == "IFCRELVOIDSELEMENT").count();
    let fills = ents.values().filter(|(t, _)| t == "IFCRELFILLSELEMENT").count();
    assert_eq!(openings, 2, "expected 2 IFCOPENINGELEMENTs (unlinked thin door + Phase 70 opening)");
    assert_eq!(voids, 2, "expected 2 IFCRELVOIDSELEMENTs");
    assert_eq!(fills, 1, "expected 1 IFCRELFILLSELEMENT (door fills; Phase 70 opening stays unfilled)");

    let net_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetSideArea").expect("NetSideArea missing");
    assert!((net_area - 25.2).abs() < 0.05, "expected NetSideArea ~25.2 (30 - 1.8 - 3.0), got {net_area}");

    let val = mcp_ok(addr, &token, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "IFC4 errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}

#[tokio::test]
async fn wave3_tdd3_oversized_opening_clamps_net_qto_non_negative_wr22() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "Cutout Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    mcp_ok(
        addr,
        &token,
        "revcraft_manage_wall_openings",
        json!({
            "action": "create",
            "name": "Oversized Cutout",
            "host_element_id": wall_id,
            "opening_kind": "rectangular",
            "width_m": 10.0,
            "height_m": 4.0,
            "sill_height_m": 0.0,
            "offset_along_wall_m": 5.0
        }),
    )
    .await;

    let mcp_ifc = mcp_ok(addr, &token, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = mcp_ifc["content"].as_str().expect("ifc4 content");
    let ents = parse_entities(step);

    let net_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetSideArea").expect("NetSideArea missing");
    let net_vol = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetVolume").expect("NetVolume missing");
    assert!((net_area - 0.0).abs() < 1e-6, "WR22 NetSideArea must clamp to 0.0, got {net_area}");
    assert!((net_vol - 0.0).abs() < 1e-6, "WR22 NetVolume must clamp to 0.0, got {net_vol}");

    let val = mcp_ok(addr, &token, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "IFC4 errors: {val}");
}

#[tokio::test]
async fn wave3_tdd4_plain_wall_emits_net_equal_to_gross_with_zero_openings() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.25,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [8.0, 0.0], "name": "Solid Wall" }]
        }),
    )
    .await;

    let mcp_ifc = mcp_ok(addr, &token, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = mcp_ifc["content"].as_str().expect("ifc4 content");
    let ents = parse_entities(step);

    assert_eq!(ents.values().filter(|(t, _)| t == "IFCOPENINGELEMENT").count(), 0);
    let gross_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "GrossSideArea").expect("GrossSideArea");
    let net_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetSideArea").expect("NetSideArea");
    let gross_vol = find_quantity_value(&ents, "Qto_WallBaseQuantities", "GrossVolume").expect("GrossVolume");
    let net_vol = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetVolume").expect("NetVolume");
    assert!((gross_area - 24.0).abs() < 0.05);
    assert!((net_area - gross_area).abs() < 1e-4);
    assert!((net_vol - gross_vol).abs() < 1e-4);

    let val = mcp_ok(addr, &token, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "IFC4 errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}

#[tokio::test]
async fn wave3_tdd5_oblique_wall_opening_rotates_and_validates_cleanly() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    // 45-degree diagonal wall of length 10.0m, height 3.0m, thickness 0.30m
    let diag = 10.0_f64 / 2.0_f64.sqrt();
    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [diag, diag], "name": "Diagonal Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    mcp_ok(
        addr,
        &token,
        "revcraft_manage_wall_openings",
        json!({
            "action": "create",
            "name": "Diagonal Portal",
            "host_element_id": wall_id,
            "opening_kind": "rectangular",
            "width_m": 2.0,
            "height_m": 1.5,
            "sill_height_m": 0.9,
            "offset_along_wall_m": 5.0
        }),
    )
    .await;

    let mcp_ifc = mcp_ok(addr, &token, "revcraft_export_model", json!({ "format": "ifc4" })).await;
    let step = mcp_ifc["content"].as_str().expect("ifc4 content");
    let ents = parse_entities(step);

    assert_eq!(ents.values().filter(|(t, _)| t == "IFCOPENINGELEMENT").count(), 1);
    assert_eq!(ents.values().filter(|(t, _)| t == "IFCRELVOIDSELEMENT").count(), 1);
    assert_eq!(ents.values().filter(|(t, _)| t == "IFCRELFILLSELEMENT").count(), 0);
    // Verify the opening's local X-axis direction reflects ~45 deg yaw (~0.7071, 0.7071, 0.0)
    assert!(step.contains("IFCDIRECTION((0.7071"), "expected rotated ~45 deg IFCDIRECTION for oblique wall opening");

    let gross_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "GrossSideArea").expect("GrossSideArea missing");
    let net_area = find_quantity_value(&ents, "Qto_WallBaseQuantities", "NetSideArea").expect("NetSideArea missing");
    assert!(
        (net_area - (gross_area - 3.0)).abs() < 0.05,
        "expected NetSideArea == GrossSideArea - 3.0 ({gross_area} - 3.0), got {net_area}"
    );

    let val = mcp_ok(addr, &token, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "IFC4 errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}
