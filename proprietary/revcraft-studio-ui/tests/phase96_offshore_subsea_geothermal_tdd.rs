//! Phase 96 TDD: Offshore Wind, Subsea Pipelines & Geothermal Energy Suite (288 -> 291 MCP tools).
//! - OW #289: `revcraft_manage_offshore_monopile` (`/api/studio/offshore-geo/monopiles`)
//! - SP #290: `revcraft_manage_subsea_pipeline` (`/api/studio/offshore-geo/subsea-pipelines`)
//! - GT #291: `revcraft_manage_geothermal_plant` (`/api/studio/offshore-geo/geothermal-plants`)

use std::time::{SystemTime, UNIX_EPOCH};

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

async fn spawn_server() -> (String, String, String, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase96.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase96-offshore-subsea-geo-secret32!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("offshore-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("offshore-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("offshore-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "offshore-eng", Role::Editor, now)
        .expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "offshore-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "offshore-viewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), viewer, reviewer, editor, admin, dir)
}

async fn send_json(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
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
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed = serde_json::from_slice::<Value>(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }));
    (status, parsed)
}

async fn send_unauth(base: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = hyper::Request::builder().method(method).uri(path).header("host", addr);
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(b.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed = serde_json::from_slice::<Value>(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }));
    (status, parsed)
}

async fn send_text(base: &str, path: &str, token: &str) -> (u16, String) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = hyper::Request::builder()
        .method("GET")
        .uri(path)
        .header("host", addr)
        .header("authorization", format!("Bearer {token}"))
        .body(Full::new(Bytes::new()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&raw).to_string())
}

async fn mcp_call(base: &str, token: &str, id: u64, method: &str, params: Value) -> (u16, Value) {
    send_json(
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

fn ow_valid_payload() -> Value {
    json!({
        "name": "NorthSea-15MW-MP01",
        "foundation_class": "monopile_fixed",
        "water_depth_m": 35.0,
        "hub_height_m": 115.0,
        "pile_diameter_m": 9.0,
        "wall_thickness_mm": 95.0,
        "embedment_depth_m": 42.0,
        "sig_wave_height_m": 8.5,
        "wave_period_s": 11.0,
        "rotor_thrust_kn": 2200.0,
        "steel_yield_mpa": 355.0,
        "soil_undrained_su_kpa": 110.0
    })
}

fn sp_valid_payload() -> Value {
    json!({
        "name": "Dogger-Export-36in",
        "service_class": "export_gas_trunkline",
        "outer_diameter_mm": 914.4,
        "wall_thickness_mm": 28.0,
        "water_depth_m": 180.0,
        "internal_pressure_mpa": 14.5,
        "steel_smys_mpa": 450.0,
        "concrete_coating_mm": 75.0,
        "seabed_current_ms": 0.85,
        "soil_friction_mu": 0.60
    })
}

fn gt_valid_payload() -> Value {
    json!({
        "name": "Hellisheidi-Binary-U1",
        "cycle_type": "binary_orc",
        "well_depth_m": 2400.0,
        "reservoir_temp_c": 210.0,
        "reinjection_temp_c": 85.0,
        "mass_flow_kg_s": 140.0,
        "wellhead_pressure_mpa": 3.5,
        "casing_od_mm": 244.5,
        "casing_thickness_mm": 12.0,
        "casing_yield_mpa": 552.0,
        "ambient_temp_c": 15.0
    })
}

#[tokio::test]
async fn phase96_offshore_monopile_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    assert_eq!(send_unauth(&base, "GET", "/api/studio/offshore-geo/monopiles", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/offshore-geo/monopiles", Some(ow_valid_payload())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/offshore-geo/monopiles/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &viewer, Some(ow_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &reviewer, Some(ow_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/monopiles/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/monopiles/1", &reviewer, None).await.0, 403);

    let (st, created) = send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(ow_valid_payload())).await;
    assert_eq!(st, 201, "created: {created}");
    assert_eq!(created["id"], 1);
    assert!(created["morison_wave_force_kn"].as_f64().unwrap() > 1000.0);
    assert!(created["mudline_moment_knm"].as_f64().unwrap() > 300_000.0);
    assert!(created["mudline_dc_ratio"].as_f64().unwrap() < 0.85);
    assert!(created["geotech_overturning_fs"].as_f64().unwrap() >= 1.50);
    assert!(created["natural_freq_hz"].as_f64().unwrap() >= 0.22);
    assert_eq!(created["dnv_compliant"], true);

    // Undo / redo on CREATE
    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/monopiles", &viewer, None).await.1["count"], 0);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/monopiles", &viewer, None).await.1["count"], 1);

    // Non-compliant slender monopile in soft clay
    let mut bad = ow_valid_payload();
    bad["name"] = json!("Slender-SoftClay-MP");
    bad["pile_diameter_m"] = json!(5.0);
    bad["wall_thickness_mm"] = json!(40.0);
    bad["embedment_depth_m"] = json!(18.0);
    bad["soil_undrained_su_kpa"] = json!(25.0);
    let (st2, nc) = send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(nc["dnv_compliant"], false);

    // Category compliance flip: natural_freq ~ 0.23 Hz passes monopile_fixed (>= 0.22) but fails jacket_suction_bucket (>= 0.25)
    let mut flip = ow_valid_payload();
    flip["name"] = json!("OW-Flip-Monopile-OK");
    flip["hub_height_m"] = json!(170.0);
    let (_, m_ok) = send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(flip.clone())).await;
    assert_eq!(m_ok["dnv_compliant"], true, "monopile_fixed should pass: {m_ok}");
    flip["name"] = json!("OW-Flip-Jacket-Fail");
    flip["foundation_class"] = json!("jacket_suction_bucket");
    let (_, j_fail) = send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(flip)).await;
    assert_eq!(j_fail["dnv_compliant"], false, "jacket_suction_bucket should fail: {j_fail}");

    for fc in ["gravity_base_offshore", "floating_spar_anchor"] {
        let mut p = ow_valid_payload();
        p["name"] = json!(format!("OW-{fc}"));
        p["foundation_class"] = json!(fc);
        assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(p)).await.0, 201);
    }

    let mut lk = ow_valid_payload();
    lk["name"] = json!("Locked-Monopile");
    lk["locked"] = json!(true);
    let (_, lk_item) = send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(lk)).await;
    let lk_id = lk_item["id"].as_u64().unwrap();
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/offshore-geo/monopiles/{lk_id}"), &editor, None).await.0, 409);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/offshore-geo/monopiles/{lk_id}"), &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/monopiles/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/monopiles/9999", &editor, None).await.0, 404);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/monopiles", &viewer, None).await.1["count"], 7);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/monopiles", &viewer, None).await.1["count"], 6);
}

#[tokio::test]
async fn phase96_subsea_pipeline_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    assert_eq!(send_unauth(&base, "GET", "/api/studio/offshore-geo/subsea-pipelines", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", Some(sp_valid_payload())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/offshore-geo/subsea-pipelines/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &viewer, Some(sp_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &reviewer, Some(sp_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/subsea-pipelines/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/subsea-pipelines/1", &reviewer, None).await.0, 403);

    let (st, created) = send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(sp_valid_payload())).await;
    assert_eq!(st, 201, "created: {created}");
    assert!(created["external_pressure_mpa"].as_f64().unwrap() > 1.8);
    assert!(created["burst_dc_ratio"].as_f64().unwrap() <= 1.0);
    assert!(created["collapse_dc_ratio"].as_f64().unwrap() <= 1.0);
    assert!(created["on_bottom_stability_fs"].as_f64().unwrap() >= 1.20);
    assert_eq!(created["dnv_f101_compliant"], true);

    // Deepwater collapse failure
    let mut bad = sp_valid_payload();
    bad["name"] = json!("Deepwater-Collapse-Fail");
    bad["water_depth_m"] = json!(2200.0);
    bad["wall_thickness_mm"] = json!(14.0);
    let (st2, nc) = send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(bad)).await;
    assert_eq!(st2, 201);
    assert!(nc["collapse_dc_ratio"].as_f64().unwrap() > 1.0);
    assert_eq!(nc["dnv_f101_compliant"], false);

    // Category compliance flip: hoop D/C passes water_injection_line (0.80*SMYS) but fails export_gas_trunkline (0.72*SMYS)
    let mut flip = sp_valid_payload();
    flip["name"] = json!("SP-Flip-Injection-OK");
    flip["service_class"] = json!("water_injection_line");
    flip["internal_pressure_mpa"] = json!(22.5);
    let (_, inj_ok) = send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(flip.clone())).await;
    assert_eq!(inj_ok["dnv_f101_compliant"], true, "water_injection_line should pass: {inj_ok}");
    flip["name"] = json!("SP-Flip-Gas-Fail");
    flip["service_class"] = json!("export_gas_trunkline");
    let (_, gas_fail) = send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(flip)).await;
    assert_eq!(gas_fail["dnv_f101_compliant"], false, "export_gas_trunkline should fail: {gas_fail}");

    for sc in ["oil_flowline_infield", "co2_sequestration_subsea"] {
        let mut p = sp_valid_payload();
        p["name"] = json!(format!("SP-{sc}"));
        p["service_class"] = json!(sc);
        assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(p)).await.0, 201);
    }

    let mut lk = sp_valid_payload();
    lk["name"] = json!("Locked-Pipeline");
    lk["locked"] = json!(true);
    let (_, lk_item) = send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(lk)).await;
    let lk_id = lk_item["id"].as_u64().unwrap();
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/offshore-geo/subsea-pipelines/{lk_id}"), &editor, None).await.0, 409);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/offshore-geo/subsea-pipelines/{lk_id}"), &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/subsea-pipelines/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/subsea-pipelines/9999", &editor, None).await.0, 404);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/subsea-pipelines", &viewer, None).await.1["count"], 7);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/subsea-pipelines", &viewer, None).await.1["count"], 6);
}

#[tokio::test]
async fn phase96_geothermal_plant_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    assert_eq!(send_unauth(&base, "GET", "/api/studio/offshore-geo/geothermal-plants", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", Some(gt_valid_payload())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/offshore-geo/geothermal-plants/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &viewer, Some(gt_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &reviewer, Some(gt_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/geothermal-plants/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/geothermal-plants/1", &reviewer, None).await.0, 403);

    let (st, created) = send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(gt_valid_payload())).await;
    assert_eq!(st, 201, "created: {created}");
    assert!((created["brine_thermal_mw"].as_f64().unwrap() - 73.15).abs() < 0.1);
    assert!(created["net_thermal_efficiency_pct"].as_f64().unwrap() >= 10.0);
    assert!(created["net_electrical_mw"].as_f64().unwrap() > 10.0);
    assert!(created["casing_dc_ratio"].as_f64().unwrap() <= 0.80);
    assert_eq!(created["geothermal_compliant"], true);

    // Non-compliant low-temp / high-pressure casing failure
    let mut bad = gt_valid_payload();
    bad["name"] = json!("Cold-Silica-Geo");
    bad["reinjection_temp_c"] = json!(50.0);
    let (st2, nc) = send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(nc["geothermal_compliant"], false);

    // Category compliance flip: reinjection 85 C passes binary_orc (>= 65 C) but fails single_flash_steam (>= 90 C)
    let mut flip = gt_valid_payload();
    flip["name"] = json!("GT-Flip-Flash-Fail");
    flip["cycle_type"] = json!("single_flash_steam");
    let (_, sf_fail) = send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(flip)).await;
    assert_eq!(sf_fail["geothermal_compliant"], false, "single_flash_steam should fail at T_inj=85C: {sf_fail}");

    for ct in ["double_flash_steam", "egs_closed_loop"] {
        let mut p = gt_valid_payload();
        p["name"] = json!(format!("GT-{ct}"));
        p["cycle_type"] = json!(ct);
        p["reservoir_temp_c"] = json!(260.0);
        p["reinjection_temp_c"] = json!(95.0);
        assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(p)).await.0, 201);
    }

    let mut lk = gt_valid_payload();
    lk["name"] = json!("Locked-Geothermal");
    lk["locked"] = json!(true);
    let (_, lk_item) = send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(lk)).await;
    let lk_id = lk_item["id"].as_u64().unwrap();
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/offshore-geo/geothermal-plants/{lk_id}"), &editor, None).await.0, 409);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/offshore-geo/geothermal-plants/{lk_id}"), &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/geothermal-plants/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/offshore-geo/geothermal-plants/9999", &editor, None).await.0, 404);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/geothermal-plants", &viewer, None).await.1["count"], 6);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/offshore-geo/geothermal-plants", &viewer, None).await.1["count"], 5);
}

#[tokio::test]
async fn phase96_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    let mut ok120 = ow_valid_payload();
    ok120["name"] = json!("A".repeat(120));
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(ok120)).await.0, 201);
    let mut bad121 = ow_valid_payload();
    bad121["name"] = json!("A".repeat(121));
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(bad121)).await.0, 400);
    let mut bad_ctrl = ow_valid_payload();
    bad_ctrl["name"] = json!("MP\x07Bell");
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(bad_ctrl)).await.0, 400);

    for (path, mut payload) in [
        ("/api/studio/offshore-geo/monopiles", ow_valid_payload()),
        ("/api/studio/offshore-geo/subsea-pipelines", sp_valid_payload()),
        ("/api/studio/offshore-geo/geothermal-plants", gt_valid_payload()),
    ] {
        payload["name"] = json!("   \t  ");
        assert_eq!(send_json(&base, "POST", path, &editor, Some(payload)).await.0, 400);
    }

    let mut ow_bad_enum = ow_valid_payload();
    ow_bad_enum["foundation_class"] = json!("tripod_ice");
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(ow_bad_enum)).await.0, 400);
    let mut ow_lo = ow_valid_payload();
    ow_lo["water_depth_m"] = json!(2.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(ow_lo)).await.0, 400);
    let mut ow_hi = ow_valid_payload();
    ow_hi["water_depth_m"] = json!(250.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(ow_hi)).await.0, 400);
    let mut ow_unk = ow_valid_payload();
    ow_unk["extra"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/monopiles", &editor, Some(ow_unk)).await.0, 422);

    let mut sp_bad_enum = sp_valid_payload();
    sp_bad_enum["service_class"] = json!("slurry_line");
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(sp_bad_enum)).await.0, 400);
    let mut sp_lo = sp_valid_payload();
    sp_lo["water_depth_m"] = json!(2.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(sp_lo)).await.0, 400);
    let mut sp_hi = sp_valid_payload();
    sp_hi["water_depth_m"] = json!(5000.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(sp_hi)).await.0, 400);
    let mut sp_unk = sp_valid_payload();
    sp_unk["extra"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/subsea-pipelines", &editor, Some(sp_unk)).await.0, 422);

    let mut gt_bad_enum = gt_valid_payload();
    gt_bad_enum["cycle_type"] = json!("kalina_cycle");
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(gt_bad_enum)).await.0, 400);
    let mut gt_lo = gt_valid_payload();
    gt_lo["reservoir_temp_c"] = json!(50.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(gt_lo)).await.0, 400);
    let mut gt_hi = gt_valid_payload();
    gt_hi["reservoir_temp_c"] = json!(400.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(gt_hi)).await.0, 400);
    // In-range cross-field check: reinjection_temp_c >= reservoir_temp_c (both within [90,350] and [40,180])
    for t_inj in [120.0, 130.0] {
        let mut gt_temp_inv = gt_valid_payload();
        gt_temp_inv["reservoir_temp_c"] = json!(120.0);
        gt_temp_inv["reinjection_temp_c"] = json!(t_inj);
        let (st_inv, body_inv) = send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(gt_temp_inv)).await;
        assert_eq!(st_inv, 400);
        assert!(
            body_inv.to_string().contains("reinjection_temp_c must be < reservoir_temp_c"),
            "expected cross-field error for t_inj={t_inj}, got: {body_inv}"
        );
    }
    let mut gt_unk = gt_valid_payload();
    gt_unk["extra"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/offshore-geo/geothermal-plants", &editor, Some(gt_unk)).await.0, 422);
}

#[tokio::test]
async fn phase96_mcp_dispatch_291_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st_list, list_resp) = mcp_call(&base, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_list, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 354, "expected 303 MCP tools, got {}", tools.len());
    for tool_name in ["revcraft_manage_offshore_monopile", "revcraft_manage_subsea_pipeline", "revcraft_manage_geothermal_plant"] {
        assert!(tools.iter().any(|t| t["name"] == tool_name), "missing MCP tool {tool_name}");
    }

    let cases = [
        ("revcraft_manage_offshore_monopile", ow_valid_payload()),
        ("revcraft_manage_subsea_pipeline", sp_valid_payload()),
        ("revcraft_manage_geothermal_plant", gt_valid_payload()),
    ];
    for (idx, (tool, payload)) in cases.iter().enumerate() {
        let base_id = (idx as u64 + 1) * 100;
        let mut create_args = payload.clone();
        create_args["action"] = json!("create");

        let (_, v_err) = mcp_call(&base, &viewer, base_id + 1, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        let v_txt = v_err.to_string();
        assert!(v_txt.contains("requires") || v_txt.contains("Forbidden") || v_txt.contains("cannot"), "viewer err: {v_txt}");
        let (_, r_err) = mcp_call(&base, &reviewer, base_id + 2, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        let r_txt = r_err.to_string();
        assert!(r_txt.contains("requires") || r_txt.contains("Forbidden") || r_txt.contains("cannot"), "reviewer err: {r_txt}");

        let (st_c, c_resp) = mcp_call(&base, &editor, base_id + 3, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert_eq!(st_c, 200);
        assert!(c_resp["error"].is_null(), "create err: {c_resp}");

        let (st_l, l_resp) =
            mcp_call(&base, &viewer, base_id + 4, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
        assert_eq!(st_l, 200);
        assert_eq!(l_resp["result"]["structuredContent"]["count"], 1);

        let mut unk_create = create_args.clone();
        unk_create["extra"] = json!(1);
        let (_, unk_c) = mcp_call(&base, &editor, base_id + 5, "tools/call", json!({"name": tool, "arguments": unk_create})).await;
        assert!(unk_c.to_string().contains("unknown field"), "expected unknown field err on create: {unk_c}");
        let (_, unk_l) =
            mcp_call(&base, &viewer, base_id + 6, "tools/call", json!({"name": tool, "arguments": {"action": "list", "extra": 1}})).await;
        assert!(unk_l.to_string().contains("unknown field"), "expected unknown field err on list: {unk_l}");
        let (_, unk_d) = mcp_call(
            &base,
            &editor,
            base_id + 7,
            "tools/call",
            json!({"name": tool, "arguments": {"action": "delete", "id": 1, "extra": 1}}),
        )
        .await;
        assert!(unk_d.to_string().contains("unknown field"), "expected unknown field err on delete: {unk_d}");

        let (_, z_resp) =
            mcp_call(&base, &editor, base_id + 8, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": 0}})).await;
        assert!(z_resp.to_string().contains("id must be >= 1"));
        let (_, nf_resp) =
            mcp_call(&base, &editor, base_id + 9, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": 9999}})).await;
        assert!(nf_resp.to_string().contains("not found"));

        let mut lk_args = create_args.clone();
        lk_args["name"] = json!(format!("Locked-MCP-{idx}"));
        lk_args["locked"] = json!(true);
        let (_, lk_c) = mcp_call(&base, &editor, base_id + 10, "tools/call", json!({"name": tool, "arguments": lk_args})).await;
        let lk_id = lk_c["result"]["structuredContent"]["id"].as_u64().expect("lk id");
        let (_, lk_ed) =
            mcp_call(&base, &editor, base_id + 11, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": lk_id}}))
                .await;
        assert!(lk_ed.to_string().contains("is locked"));
        let (_, lk_adm) =
            mcp_call(&base, &admin, base_id + 12, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": lk_id}}))
                .await;
        assert!(lk_adm["error"].is_null() && lk_adm["result"]["isError"] != true);
    }

    let (st_rst, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await;
    assert_eq!(st_rst, 200);
    for path in
        ["/api/studio/offshore-geo/monopiles", "/api/studio/offshore-geo/subsea-pipelines", "/api/studio/offshore-geo/geothermal-plants"]
    {
        let (_, r) = send_json(&base, "GET", path, &viewer, None).await;
        assert_eq!(r["count"], 0);
    }
}

#[tokio::test]
async fn phase96_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (path, payload) in [
        ("/api/studio/offshore-geo/monopiles", ow_valid_payload()),
        ("/api/studio/offshore-geo/subsea-pipelines", sp_valid_payload()),
        ("/api/studio/offshore-geo/geothermal-plants", gt_valid_payload()),
    ] {
        for i in 0..512 {
            let mut p = payload.clone();
            p["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, 201, "failed at {path} #{i}");
        }
        let mut over = payload.clone();
        over["name"] = json!("Cap-512-Overflow");
        let (st_over, body_over) = send_json(&base, "POST", path, &editor, Some(over)).await;
        assert_eq!(st_over, 400);
        assert!(body_over.to_string().contains("cap (512)"));
    }

    let (st_h, html) = send_text(&base, "/", &viewer).await;
    assert_eq!(st_h, 200);
    for id in ["btn-offshore-geo-tools", "offshore-geo-tools-modal", "btn-offshore-geo-close", "offshore-geo-form-err"] {
        assert!(html.contains(id), "missing HTML id {id}");
    }
    assert!(!html.contains("onclick="));

    let (st_j, js) = send_text(&base, "/app.js", &viewer).await;
    assert_eq!(st_j, 200);
    for sink in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "new Function"] {
        assert!(!js.contains(sink), "forbidden CSP sink {sink}");
    }
}
