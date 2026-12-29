//! Phase 81 TDD Suite — Revit Site, Civil & Landscape Engineering (`243 -> 246` MCP tools).
//!
//! Covers:
//! 1. Site Grading & Cut/Fill Earthworks (`SG`, `/api/studio/site/grading`, MCP `#244 revcraft_manage_site_grading`)
//! 2. Stormwater Drainage & Detention (`SW`, `/api/studio/site/stormwater`, MCP `#245 revcraft_manage_stormwater`)
//! 3. Parking, Roadways & ADA Accessibility (`PK`, `/api/studio/site/parking`, MCP `#246 revcraft_manage_parking_ada`)
//! 4. MCP 246-tool parity, RBAC (Viewer read-only / Editor mutate), strict JSON error contracts
//! 5. 512 DoS caps, locked delete 409 guards, Undo/Redo, and scene reset

#![forbid(unsafe_code)]

use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn spawn_test_server() -> (TempDir, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase81.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase81-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("alice", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("viewer-user", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).expect("set alice");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-user", Role::Viewer, now).expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, format!("http://{addr}"), editor_tok, viewer_tok)
}

async fn http_req(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        hyper::Request::builder().method(method).uri(path).header("host", addr).header("authorization", format!("Bearer {token}"));
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(b.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let res = sender.send_request(req).await.expect("send");
    let status = StatusCode::from_u16(res.status().as_u16()).expect("status");
    let raw = res.into_body().collect().await.expect("collect").to_bytes();
    let val = serde_json::from_slice(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw).to_string() }));
    (status, val)
}

async fn mcp_call(base: &str, token: &str, id: u64, method: &str, params: Value) -> (StatusCode, Value) {
    http_req(
        base,
        "POST",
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

#[tokio::test]
async fn phase81_site_grading_earthworks_and_slope_checks() {
    let (_dir, base, editor, _viewer) = spawn_test_server().await;

    // 1. Balanced compliant building pad (cut 1200, fill 1000, shrinkage 1.15 -> adj fill 1150, net +50, ratio 2.13% <= 15%, slope 2.5% in [2.0, 5.0])
    let (st, created) = http_req(
        &base,
        "POST",
        "/api/studio/site/grading",
        &editor,
        Some(json!({
            "name": "SG-Main-Pad-01",
            "grading_kind": "building_pad",
            "area_m2": 2400.0,
            "existing_elev_m": 100.0,
            "proposed_elev_m": 100.6,
            "cut_volume_m3": 1200.0,
            "fill_volume_m3": 1000.0,
            "shrinkage_factor": 1.15,
            "slope_pct": 2.5,
            "soil_class": "stiff_clay",
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create grading failed: {created}");
    let g = &created["grading"];
    assert_eq!(g["id"], 1);
    assert_eq!(g["code_compliant"], true);
    assert_eq!(g["slope_ok"], true);
    assert_eq!(g["earthwork_balanced"], true);
    let adj_fill = g["adjusted_fill_m3"].as_f64().expect("adj_fill");
    assert!((adj_fill - 1150.0).abs() < 1e-6);
    let net = g["net_earthwork_m3"].as_f64().expect("net");
    assert!((net - 50.0).abs() < 1e-6);
    let delta = g["elev_delta_m"].as_f64().expect("delta");
    assert!((delta - 0.6).abs() < 1e-6);

    // 2. Non-compliant steep soft-clay embankment + unbalanced cut/fill (locked=true)
    let (st, bad) = http_req(
        &base,
        "POST",
        "/api/studio/site/grading",
        &editor,
        Some(json!({
            "name": "SG-North-Slope-Fail",
            "grading_kind": "embankment_slope",
            "area_m2": 800.0,
            "existing_elev_m": 100.0,
            "proposed_elev_m": 96.5,
            "cut_volume_m3": 3000.0,
            "fill_volume_m3": 500.0,
            "shrinkage_factor": 1.20,
            "slope_pct": 40.0,
            "soil_class": "soft_clay",
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let gb = &bad["grading"];
    assert_eq!(gb["code_compliant"], false);
    assert_eq!(gb["slope_ok"], false, "40% exceeds 25% soft_clay max");
    assert_eq!(gb["earthwork_balanced"], false);
    assert!(!gb["warnings"].as_array().expect("warnings").is_empty());

    // 3. Locked delete guard returns 409 CONFLICT
    let (st_lock, _) = http_req(&base, "DELETE", "/api/studio/site/grading/2", &editor, None).await;
    assert_eq!(st_lock, StatusCode::CONFLICT);

    // 4. Undo removes item #2, Redo restores it, Delete #1 succeeds
    let (st_u, _) = http_req(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (st_l, list) = http_req(&base, "GET", "/api/studio/site/grading", &editor, None).await;
    assert_eq!(st_l, StatusCode::OK);
    assert_eq!(list["count"], 1);

    let (st_r, _) = http_req(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (st_d, _) = http_req(&base, "DELETE", "/api/studio/site/grading/1", &editor, None).await;
    assert_eq!(st_d, StatusCode::OK);
    let (_, list2) = http_req(&base, "GET", "/api/studio/site/grading", &editor, None).await;
    assert_eq!(list2["count"], 1);
    assert_eq!(list2["gradings"][0]["id"], 2);

    // 5. IBC §1804.4 regression: swale at 1.5% fails (< 2.0% min), building_pad at 6.0% passes (2.0..=10.0%)
    let (st_sw, sw_low) = http_req(
        &base,
        "POST",
        "/api/studio/site/grading",
        &editor,
        Some(json!({
            "name": "SG-Swale-Flat-Fail",
            "grading_kind": "drainage_swale",
            "area_m2": 400.0,
            "existing_elev_m": 100.0,
            "proposed_elev_m": 99.8,
            "cut_volume_m3": 115.0,
            "fill_volume_m3": 100.0,
            "shrinkage_factor": 1.15,
            "slope_pct": 1.5,
            "soil_class": "stiff_clay"
        })),
    )
    .await;
    assert_eq!(st_sw, StatusCode::CREATED);
    assert_eq!(sw_low["grading"]["slope_ok"], false);

    let (st_pad, pad6) = http_req(
        &base,
        "POST",
        "/api/studio/site/grading",
        &editor,
        Some(json!({
            "name": "SG-Pad-6Pct-Pass",
            "grading_kind": "building_pad",
            "area_m2": 1000.0,
            "existing_elev_m": 100.0,
            "proposed_elev_m": 100.5,
            "cut_volume_m3": 1150.0,
            "fill_volume_m3": 1000.0,
            "shrinkage_factor": 1.15,
            "slope_pct": 6.0,
            "soil_class": "stiff_clay"
        })),
    )
    .await;
    assert_eq!(st_pad, StatusCode::CREATED);
    assert_eq!(pad6["grading"]["slope_ok"], true);
    assert_eq!(pad6["grading"]["code_compliant"], true);
}

#[tokio::test]
async fn phase81_stormwater_rational_manning_and_detention() {
    let (_dir, base, editor, _viewer) = spawn_test_server().await;

    // 1. Compliant circular RCP pipe: A = 2.0 ha, C = 0.75, I = 72 mm/hr -> Q_peak = 0.75*72*2/360 = 0.30 m3/s
    // D = 600 mm (0.6 m), n = 0.013, S = 0.01 -> A_x = 0.28274 m2, R_h = 0.15 m, Q_cap ~= 0.613 m3/s, V ~= 2.17 m/s
    let (st, created) = http_req(
        &base,
        "POST",
        "/api/studio/site/stormwater",
        &editor,
        Some(json!({
            "name": "SW-Trunk-RCP600",
            "conveyance_kind": "circular_pipe",
            "catchment_area_ha": 2.0,
            "runoff_coeff_c": 0.75,
            "rainfall_intensity_mm_hr": 72.0,
            "manning_n": 0.013,
            "channel_slope_m_m": 0.01,
            "pipe_diameter_mm": 600.0,
            "channel_bottom_width_m": 0.0,
            "channel_depth_m": 0.0,
            "channel_side_slope_z": 0.0,
            "storm_duration_min": 30.0,
            "detention_provided_m3": 0.0,
            "pre_dev_runoff_m3_s": 0.10,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create stormwater failed: {created}");
    let sw = &created["stormwater"];
    assert_eq!(sw["code_compliant"], true);
    assert_eq!(sw["capacity_ok"], true);
    assert_eq!(sw["velocity_ok"], true);
    let q_peak = sw["peak_runoff_m3_s"].as_f64().expect("q_peak");
    assert!((q_peak - 0.30).abs() < 1e-6, "expected 0.30, got {q_peak}");
    let q_cap = sw["capacity_m3_s"].as_f64().expect("q_cap");
    assert!(q_cap > 0.58 && q_cap < 0.65, "expected ~0.613, got {q_cap}");
    let vel = sw["velocity_m_s"].as_f64().expect("vel");
    assert!(vel > 2.0 && vel < 2.3, "expected ~2.17, got {vel}");
    // V_req = (0.30 - 0.10) * 1800 = 360 m3
    let v_req = sw["detention_required_m3"].as_f64().expect("v_req");
    assert!((v_req - 360.0).abs() < 1e-4, "expected 360.0, got {v_req}");

    // 2. Under-sized detention basin (requires 360 m3, provides 200 m3 -> detention_ok = false)
    let (st2, basin) = http_req(
        &base,
        "POST",
        "/api/studio/site/stormwater",
        &editor,
        Some(json!({
            "name": "SW-Basin-Undersized",
            "conveyance_kind": "detention_basin",
            "catchment_area_ha": 2.0,
            "runoff_coeff_c": 0.75,
            "rainfall_intensity_mm_hr": 72.0,
            "manning_n": 0.013,
            "channel_slope_m_m": 0.005,
            "pipe_diameter_mm": 0.0,
            "channel_bottom_width_m": 0.0,
            "channel_depth_m": 0.0,
            "channel_side_slope_z": 0.0,
            "storm_duration_min": 30.0,
            "detention_provided_m3": 200.0,
            "pre_dev_runoff_m3_s": 0.10
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    assert_eq!(basin["stormwater"]["detention_ok"], false);
    assert_eq!(basin["stormwater"]["code_compliant"], false);

    // 3. Trapezoidal grass swale compliant
    let (st3, ch) = http_req(
        &base,
        "POST",
        "/api/studio/site/stormwater",
        &editor,
        Some(json!({
            "name": "SW-East-Swale",
            "conveyance_kind": "trapezoidal_channel",
            "catchment_area_ha": 1.5,
            "runoff_coeff_c": 0.60,
            "rainfall_intensity_mm_hr": 60.0,
            "manning_n": 0.030,
            "channel_slope_m_m": 0.005,
            "pipe_diameter_mm": 0.0,
            "channel_bottom_width_m": 1.2,
            "channel_depth_m": 0.5,
            "channel_side_slope_z": 3.0,
            "storm_duration_min": 20.0,
            "detention_provided_m3": 0.0,
            "pre_dev_runoff_m3_s": 0.05
        })),
    )
    .await;
    assert_eq!(st3, StatusCode::CREATED, "swale failed: {ch}");
    assert_eq!(ch["stormwater"]["capacity_ok"], true);
    assert_eq!(ch["stormwater"]["velocity_ok"], true);
    assert_eq!(ch["stormwater"]["code_compliant"], true);

    // 4. Delete + Undo
    let (st_d, _) = http_req(&base, "DELETE", "/api/studio/site/stormwater/1", &editor, None).await;
    assert_eq!(st_d, StatusCode::OK);
    let (st_u, _) = http_req(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, list) = http_req(&base, "GET", "/api/studio/site/stormwater", &editor, None).await;
    assert_eq!(list["count"], 3);

    // 5. Detention basin with undersized 150 mm outlet pipe fails outlet capacity check
    let (st_out, basin_out) = http_req(
        &base,
        "POST",
        "/api/studio/site/stormwater",
        &editor,
        Some(json!({
            "name": "SW-Basin-Small-Outlet",
            "conveyance_kind": "detention_basin",
            "catchment_area_ha": 2.0,
            "runoff_coeff_c": 0.75,
            "rainfall_intensity_mm_hr": 72.0,
            "manning_n": 0.013,
            "channel_slope_m_m": 0.005,
            "pipe_diameter_mm": 150.0,
            "channel_bottom_width_m": 0.0,
            "channel_depth_m": 0.0,
            "channel_side_slope_z": 0.0,
            "storm_duration_min": 30.0,
            "detention_provided_m3": 400.0,
            "pre_dev_runoff_m3_s": 0.10
        })),
    )
    .await;
    assert_eq!(st_out, StatusCode::CREATED);
    assert_eq!(basin_out["stormwater"]["capacity_ok"], false);
    assert_eq!(basin_out["stormwater"]["code_compliant"], false);
}

#[tokio::test]
async fn phase81_parking_roadways_and_ada_2010_table_208_2() {
    let (_dir, base, editor, _viewer) = spawn_test_server().await;

    // 1. Compliant 250-space surface lot (ADA 2010 Table 208.2: 201..=300 -> min 7 accessible, ceil(7/6) = 2 van)
    let (st, lot) = http_req(
        &base,
        "POST",
        "/api/studio/site/parking",
        &editor,
        Some(json!({
            "name": "PK-Main-Lot-250",
            "facility_kind": "surface_lot",
            "total_spaces": 250,
            "accessible_spaces_provided": 8,
            "van_accessible_spaces_provided": 2,
            "stall_width_m": 2.75,
            "drive_aisle_width_m": 7.35,
            "parking_angle_deg": 90.0,
            "accessible_route_slope_pct": 4.2,
            "cross_slope_pct": 1.8,
            "is_ramp": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create parking failed: {lot}");
    let p = &lot["parking"];
    assert_eq!(p["min_accessible_spaces"], 7);
    assert_eq!(p["min_van_spaces"], 2);
    assert_eq!(p["code_compliant"], true);
    assert_eq!(p["accessible_count_ok"], true);
    assert_eq!(p["van_count_ok"], true);
    assert_eq!(p["aisle_ok"], true);
    assert_eq!(p["running_slope_ok"], true);
    assert_eq!(p["cross_slope_ok"], true);

    // 2. Hospital outpatient 120 spaces -> ADA 208.2.1 requires 10% = 12 accessible, 2 van; provide only 6 accessible & steep 9.5% ramp
    let (st2, hosp) = http_req(
        &base,
        "POST",
        "/api/studio/site/parking",
        &editor,
        Some(json!({
            "name": "PK-Clinic-Fail",
            "facility_kind": "hospital_outpatient",
            "total_spaces": 120,
            "accessible_spaces_provided": 6,
            "van_accessible_spaces_provided": 1,
            "stall_width_m": 2.70,
            "drive_aisle_width_m": 7.30,
            "parking_angle_deg": 90.0,
            "accessible_route_slope_pct": 9.5,
            "cross_slope_pct": 2.5,
            "is_ramp": true,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let ph = &hosp["parking"];
    assert_eq!(ph["min_accessible_spaces"], 12);
    assert_eq!(ph["min_van_spaces"], 2);
    assert_eq!(ph["accessible_count_ok"], false);
    assert_eq!(ph["van_count_ok"], false);
    assert_eq!(ph["running_slope_ok"], false, "9.5% exceeds 8.33% ADA 405.2 ramp max");
    assert_eq!(ph["cross_slope_ok"], false, "2.5% exceeds 2.08% ADA 403.3 cross slope max");
    assert_eq!(ph["code_compliant"], false);

    // 3. Large garage 1250 spaces -> Table 208.2: 20 + ceil(250/100) = 23 accessible, ceil(23/6) = 4 van
    let (st3, garage) = http_req(
        &base,
        "POST",
        "/api/studio/site/parking",
        &editor,
        Some(json!({
            "name": "PK-Garage-1250",
            "facility_kind": "parking_garage",
            "total_spaces": 1250,
            "accessible_spaces_provided": 24,
            "van_accessible_spaces_provided": 4,
            "stall_width_m": 2.75,
            "drive_aisle_width_m": 5.60,
            "parking_angle_deg": 60.0,
            "accessible_route_slope_pct": 8.0,
            "cross_slope_pct": 2.0,
            "is_ramp": true
        })),
    )
    .await;
    assert_eq!(st3, StatusCode::CREATED);
    assert_eq!(garage["parking"]["min_accessible_spaces"], 23);
    assert_eq!(garage["parking"]["min_van_spaces"], 4);
    assert_eq!(garage["parking"]["code_compliant"], true);

    // 4. Locked delete guard returns 409
    let (st_l, _) = http_req(&base, "DELETE", "/api/studio/site/parking/2", &editor, None).await;
    assert_eq!(st_l, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase81_mcp_246_tools_rbac_and_strict_contracts() {
    let (_dir, base, editor, viewer) = spawn_test_server().await;

    // 1. MCP tools/list returns 246 tools including #244-#246
    let (st, list_res) = mcp_call(&base, &editor, 1, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 345, "expected 303 MCP tools, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_site_grading"));
    assert!(names.contains(&"revcraft_manage_stormwater"));
    assert!(names.contains(&"revcraft_manage_parking_ada"));

    // 2. Viewer RBAC: GET + MCP list allowed, POST/DELETE + MCP create denied
    let (st_v_get, _) = http_req(&base, "GET", "/api/studio/site/grading", &viewer, None).await;
    assert_eq!(st_v_get, StatusCode::OK);
    let (st_v_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/site/grading",
        &viewer,
        Some(json!({
            "name": "SG-Viewer",
            "grading_kind": "building_pad",
            "area_m2": 500.0,
            "existing_elev_m": 10.0,
            "proposed_elev_m": 10.2,
            "cut_volume_m3": 100.0,
            "fill_volume_m3": 90.0,
            "shrinkage_factor": 1.1,
            "slope_pct": 2.5,
            "soil_class": "stiff_clay"
        })),
    )
    .await;
    assert_eq!(st_v_post, StatusCode::FORBIDDEN);

    let (st_vl, v_mcp_list) =
        mcp_call(&base, &viewer, 2, "tools/call", json!({ "name": "revcraft_manage_site_grading", "arguments": { "action": "list" } }))
            .await;
    assert_eq!(st_vl, StatusCode::OK);
    assert!(v_mcp_list["error"].is_null(), "viewer list should succeed: {v_mcp_list}");

    let (_, v_mcp_create) = mcp_call(
        &base,
        &viewer,
        3,
        "tools/call",
        json!({
            "name": "revcraft_manage_parking_ada",
            "arguments": {
                "action": "create",
                "name": "PK-Viewer",
                "facility_kind": "surface_lot",
                "total_spaces": 50,
                "accessible_spaces_provided": 2,
                "van_accessible_spaces_provided": 1,
                "stall_width_m": 2.75,
                "drive_aisle_width_m": 7.3,
                "parking_angle_deg": 90.0,
                "accessible_route_slope_pct": 3.0,
                "cross_slope_pct": 1.5,
                "is_ramp": false
            }
        }),
    )
    .await;
    assert!(v_mcp_create["result"]["isError"] == true || !v_mcp_create["error"].is_null(), "viewer create must fail");

    // 3. Editor MCP create -> list -> delete round-trip for all 3 tools
    let (_, c1) = mcp_call(
        &base,
        &editor,
        4,
        "tools/call",
        json!({
            "name": "revcraft_manage_site_grading",
            "arguments": {
                "action": "create",
                "name": "SG-MCP-01",
                "grading_kind": "drainage_swale",
                "area_m2": 600.0,
                "existing_elev_m": 50.0,
                "proposed_elev_m": 49.5,
                "cut_volume_m3": 300.0,
                "fill_volume_m3": 260.0,
                "shrinkage_factor": 1.15,
                "slope_pct": 2.0,
                "soil_class": "sandy_loam"
            }
        }),
    )
    .await;
    assert_eq!(c1["result"]["structuredContent"]["grading"]["id"], 1);

    let (_, c2) = mcp_call(
        &base,
        &editor,
        5,
        "tools/call",
        json!({
            "name": "revcraft_manage_stormwater",
            "arguments": {
                "action": "create",
                "name": "SW-MCP-01",
                "conveyance_kind": "circular_pipe",
                "catchment_area_ha": 1.0,
                "runoff_coeff_c": 0.70,
                "rainfall_intensity_mm_hr": 65.0,
                "manning_n": 0.013,
                "channel_slope_m_m": 0.01,
                "pipe_diameter_mm": 450.0,
                "channel_bottom_width_m": 0.0,
                "channel_depth_m": 0.0,
                "channel_side_slope_z": 0.0,
                "storm_duration_min": 20.0,
                "detention_provided_m3": 0.0,
                "pre_dev_runoff_m3_s": 0.05
            }
        }),
    )
    .await;
    assert_eq!(c2["result"]["structuredContent"]["stormwater"]["id"], 1);

    let (_, c3) = mcp_call(
        &base,
        &editor,
        6,
        "tools/call",
        json!({
            "name": "revcraft_manage_parking_ada",
            "arguments": {
                "action": "create",
                "name": "PK-MCP-01",
                "facility_kind": "surface_lot",
                "total_spaces": 50,
                "accessible_spaces_provided": 2,
                "van_accessible_spaces_provided": 1,
                "stall_width_m": 2.75,
                "drive_aisle_width_m": 7.3,
                "parking_angle_deg": 90.0,
                "accessible_route_slope_pct": 3.0,
                "cross_slope_pct": 1.5,
                "is_ramp": false
            }
        }),
    )
    .await;
    assert_eq!(c3["result"]["structuredContent"]["parking"]["id"], 1);

    // 4. Unknown field rejected (deny_unknown_fields)
    let (st_unk, _) = http_req(
        &base,
        "POST",
        "/api/studio/site/parking",
        &editor,
        Some(json!({
            "name": "PK-Unknown",
            "facility_kind": "surface_lot",
            "total_spaces": 50,
            "accessible_spaces_provided": 2,
            "van_accessible_spaces_provided": 1,
            "stall_width_m": 2.75,
            "drive_aisle_width_m": 7.3,
            "parking_angle_deg": 90.0,
            "accessible_route_slope_pct": 3.0,
            "cross_slope_pct": 1.5,
            "is_ramp": false,
            "rogue_field": 123
        })),
    )
    .await;
    assert_eq!(st_unk, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase81_dos_512_caps_and_scene_reset() {
    let (_dir, base, editor, _viewer) = spawn_test_server().await;

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/site/parking",
            &editor,
            Some(json!({
                "name": format!("PK-{i}"),
                "facility_kind": "surface_lot",
                "total_spaces": 25,
                "accessible_spaces_provided": 1,
                "van_accessible_spaces_provided": 1,
                "stall_width_m": 2.75,
                "drive_aisle_width_m": 7.3,
                "parking_angle_deg": 90.0,
                "accessible_route_slope_pct": 3.0,
                "cross_slope_pct": 1.5,
                "is_ramp": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "failed at {i}");
    }
    let (st_cap, _) = http_req(
        &base,
        "POST",
        "/api/studio/site/parking",
        &editor,
        Some(json!({
            "name": "PK-513-Cap",
            "facility_kind": "surface_lot",
            "total_spaces": 25,
            "accessible_spaces_provided": 1,
            "van_accessible_spaces_provided": 1,
            "stall_width_m": 2.75,
            "drive_aisle_width_m": 7.3,
            "parking_angle_deg": 90.0,
            "accessible_route_slope_pct": 3.0,
            "cross_slope_pct": 1.5,
            "is_ramp": false
        })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST);

    // Scene reset clears site collections
    let (st_reset, _) = http_req(&base, "POST", "/api/studio/scene/reset", &editor, None).await;
    assert_eq!(st_reset, StatusCode::OK);
    let (_, list) = http_req(&base, "GET", "/api/studio/site/parking", &editor, None).await;
    assert_eq!(list["count"], 0);
}
