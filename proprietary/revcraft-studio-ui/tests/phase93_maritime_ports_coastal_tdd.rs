//! Phase 93 TDD: Maritime, Ports, Coastal & Offshore Infrastructure Suite (279 -> 282 MCP tools).
//! - BW #280: `revcraft_manage_breakwater_revetment` (`/api/studio/maritime-coastal/breakwaters`)
//! - QW #281: `revcraft_manage_quay_wall_berth` (`/api/studio/maritime-coastal/quay-walls`)
//! - DD #282: `revcraft_manage_drydock_graving_pump` (`/api/studio/maritime-coastal/drydocks`)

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

async fn make_test_app() -> (String, TempDir, String, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase93.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase93-maritime-coastal-tdd-secret-32b!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("marine-eng", 3600, now, None).expect("editor");
    let reviewer_tok = auth.issue_jwt("marine-rev", 3600, now, None).expect("reviewer");
    let viewer_tok = auth.issue_jwt("marine-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "marine-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "marine-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "marine-viewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), dir, admin_tok, editor_tok, reviewer_tok, viewer_tok)
}

async fn send_json(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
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
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

async fn mcp_call(base: &str, token: &str, id: u64, tool: &str, args: Value) -> (StatusCode, Value) {
    send_json(
        base,
        "POST",
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": args
            }
        })),
    )
    .await
}

fn bw_valid_payload(name: &str, category: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "category": category,
        "sig_wave_height_m": 4.0,
        "peak_wave_period_s": 10.0,
        "water_depth_m": 14.0,
        "armor_density_kg_m3": 2650.0,
        "seawater_density_kg_m3": 1025.0,
        "slope_cot_alpha": 2.0,
        "kd_stability_coeff": 4.0,
        "crest_freeboard_m": 6.5,
        "armor_layers": 2,
        "layer_coeff_k_delta": 1.15,
        "design_unit_mass_t": 10.0,
        "roughness_gamma_f": 0.55,
        "locked": locked
    })
}

fn qw_valid_payload(name: &str, category: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "category": category,
        "vessel_displacement_t": 120_000.0,
        "berthing_velocity_m_s": 0.12,
        "eccentricity_ce": 0.65,
        "virtual_mass_cm": 1.60,
        "softness_cs": 0.95,
        "berth_config_cc": 0.95,
        "abnormal_factor_cab": 1.50,
        "fender_rated_energy_kj": 2000.0,
        "chart_depth_m": 18.0,
        "vessel_draft_m": 14.5,
        "block_coeff_cb": 0.72,
        "approach_speed_knots": 5.0,
        "wind_lateral_area_m2": 5500.0,
        "design_wind_m_s": 22.0,
        "bollard_swl_kn": 1500.0,
        "active_mooring_lines": 8,
        "locked": locked
    })
}

fn dd_valid_payload(name: &str, category: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "category": category,
        "basin_length_m": 260.0,
        "basin_width_m": 44.0,
        "water_depth_over_sill_m": 11.0,
        "vessel_displacement_t": 45_000.0,
        "seawater_density_kg_m3": 1025.0,
        "pump_flow_m3_h": 28_000.0,
        "pump_tdh_m": 14.0,
        "pump_efficiency": 0.82,
        "keel_block_count": 160,
        "keel_block_area_m2": 1.5,
        "floor_slab_thickness_m": 3.5,
        "concrete_density_kg_m3": 2400.0,
        "anchor_uplift_capacity_kn": 1_200_000.0,
        "max_dewater_time_h": 4.0,
        "locked": locked
    })
}

#[tokio::test]
async fn phase93_breakwater_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/maritime-coastal/breakwaters", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    // Full RBAC POST 403
    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/maritime-coastal/breakwaters",
            tok,
            Some(bw_valid_payload("BW-Deny", "rubble_mound_rock", false)),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Create compliant rubble-mound breakwater
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/breakwaters",
        &editor,
        Some(bw_valid_payload("North-Breakwater", "rubble_mound_rock", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["compliant"], true);
    // L0 = 9.80665 * 100 / (2*pi) = 156.08 m
    assert!((item["deep_wavelength_m"].as_f64().expect("l0") - 156.08).abs() < 0.2);
    // xi_m = 0.5 / sqrt(4.0 / 156.08) = 3.123
    assert!((item["iribarren_number"].as_f64().expect("xi") - 3.123).abs() < 0.02);
    // Delta = (2650 - 1025) / 1025 = 1.5854
    assert!((item["rel_buoyant_density"].as_f64().expect("delta") - 1.585).abs() < 0.01);
    // W50 = (2650 * 64) / (4.0 * 1.585366^3 * 2.0) / 1000 = 5.320 t <= 10.0 t
    assert!((item["req_hudson_mass_t"].as_f64().expect("w50") - 5.32).abs() < 0.05);
    assert!((item["nominal_dia_dn50_m"].as_f64().expect("dn50") - 1.557).abs() < 0.02);
    assert!((item["armor_thickness_m"].as_f64().expect("ta") - 3.58).abs() < 0.05);
    // EurOtop (2018) Design/Assessment (+1 sigma): Ru2% = 7.42 m, q = 6.197 L/s/m <= 10.0 L/s/m
    assert!((item["wave_runup_ru2_m"].as_f64().expect("ru2") - 7.42).abs() < 0.05);
    assert!((item["overtopping_q_l_s_m"].as_f64().expect("q") - 6.197).abs() < 0.05);

    // Category-threshold discrimination: identical payload with coastal_revetment_riprap (max_q=2.0 < 3.366) -> non-compliant
    let (st, riprap_nc) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/breakwaters",
        &admin,
        Some(bw_valid_payload("BW-Riprap-Overtop", "coastal_revetment_riprap", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(riprap_nc["item"]["compliant"], false);

    // Caisson vertical wall (EurOtop Ch. 7): req_hudson_mass_t == 0.0; rc=7.0 -> q=5.556 > 5.0 (non-compliant), rc=7.5 -> q=3.32 <= 5.0 (compliant)
    let (st, c_fail) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/breakwaters",
        &editor,
        Some(bw_valid_payload("BW-Caisson-LowRc", "caisson_vertical_wall", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(c_fail["item"]["req_hudson_mass_t"], 0.0);
    assert_eq!(c_fail["item"]["compliant"], false);
    let mut c_ok_payload = bw_valid_payload("BW-Caisson-OK", "caisson_vertical_wall", false);
    c_ok_payload["crest_freeboard_m"] = json!(7.5);
    c_ok_payload["design_unit_mass_t"] = json!(1.0); // Hudson does not fail vertical caisson
    let (st, c_ok) = send_json(&base, "POST", "/api/studio/maritime-coastal/breakwaters", &editor, Some(c_ok_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(c_ok["item"]["compliant"], true);

    // Remaining 3 categories smoke
    for cat in ["dolos_armor_unit", "accropode_single_layer", "tetrapod_armor"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/maritime-coastal/breakwaters",
            &editor,
            Some(bw_valid_payload(&format!("BW-{cat}"), cat, false)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Undo / Redo on CREATE (7 items -> 6 -> 7)
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/maritime-coastal/breakwaters", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/maritime-coastal/breakwaters", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 7);

    // Locked 409, RBAC DELETE 403, id==0 400, 9999 404, DELETE + UNDO + REDO
    let (st, locked) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/breakwaters",
        &editor,
        Some(bw_valid_payload("BW-Locked", "rubble_mound_rock", true)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let lid = locked["item"]["id"].as_u64().expect("id");
    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/maritime-coastal/breakwaters/{lid}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/maritime-coastal/breakwaters/{lid}"), &admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/breakwaters/0", &editor, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/breakwaters/9999", &editor, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/breakwaters/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, restored) = send_json(&base, "GET", "/api/studio/maritime-coastal/breakwaters", &viewer, None).await;
    let restored_arr = restored["items"].as_array().expect("items");
    assert_eq!(restored_arr.len(), 8);
    assert!(restored_arr.iter().any(|x| x["id"] == 1), "id 1 must be restored on undo");
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/maritime-coastal/breakwaters", &viewer, None).await;
    let redeleted_arr = redeleted["items"].as_array().expect("items");
    assert_eq!(redeleted_arr.len(), 7);
    assert!(!redeleted_arr.iter().any(|x| x["id"] == 1), "id 1 must be removed again on redo");
}

#[tokio::test]
async fn phase93_quay_wall_berth_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/maritime-coastal/quay-walls", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/maritime-coastal/quay-walls",
            tok,
            Some(qw_valid_payload("QW-Deny", "container_post_panamax", false)),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/quay-walls",
        &editor,
        Some(qw_valid_payload("Berth-1-Container", "container_post_panamax", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["compliant"], true);
    // E_n = 0.5 * 120000 * 0.0144 * 0.65 * 1.60 * 0.95 * 0.95 = 810.97 kJ
    assert!((item["normal_berthing_energy_kj"].as_f64().expect("en") - 810.97).abs() < 1.0);
    // E_a = 1.50 * 810.97 = 1216.46 kJ -> 60.82% of 2000 kJ fender
    assert!((item["abnormal_berthing_energy_kj"].as_f64().expect("ea") - 1216.46).abs() < 1.5);
    assert!((item["fender_utilization_pct"].as_f64().expect("futil") - 60.82).abs() < 0.2);
    // Barrass squat = 0.72 * 25 / 100 = 0.18 m; UKC = 18.0 - 14.5 - 0.18 = 3.32 m >= 2.175 m
    assert!((item["barrass_squat_m"].as_f64().expect("squat") - 0.18).abs() < 0.01);
    assert!((item["under_keel_clearance_m"].as_f64().expect("ukc") - 3.32).abs() < 0.02);
    assert!((item["min_ukc_m"].as_f64().expect("min_ukc") - 2.18).abs() < 0.02);
    // F_wind = 0.5 * 1.225 * 1.1 * 5500 * 484 / 1000 = 1793.53 kN; per bollard (8/2=4) = 448.38 kN -> 29.89%
    assert!((item["wind_mooring_load_kn"].as_f64().expect("fwind") - 1793.53).abs() < 2.0);
    assert!((item["load_per_bollard_kn"].as_f64().expect("lpb") - 448.38).abs() < 0.5);
    assert!((item["bollard_utilization_pct"].as_f64().expect("butil") - 29.89).abs() < 0.2);

    // Category-threshold discrimination: chart_depth=17.0 -> UKC=2.32 m (>= 2.175 m for container, < 2.90 m for LNG 20%)
    let mut mid_container = qw_valid_payload("QW-MidDepth-Container", "container_post_panamax", false);
    mid_container["chart_depth_m"] = json!(17.0);
    let (st, mc_ok) = send_json(&base, "POST", "/api/studio/maritime-coastal/quay-walls", &admin, Some(mid_container)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(mc_ok["item"]["compliant"], true);

    let mut bad_qw = qw_valid_payload("QW-Shallow-LNG", "lng_cryogenic_jetty", false);
    bad_qw["chart_depth_m"] = json!(17.0);
    let (st, nc) = send_json(&base, "POST", "/api/studio/maritime-coastal/quay-walls", &editor, Some(bad_qw)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert!((nc["item"]["min_ukc_m"].as_f64().expect("lng_min_ukc") - 2.90).abs() < 0.02);
    assert_eq!(nc["item"]["compliant"], false);

    for cat in ["bulk_carrier_capesize", "cruise_passenger_terminal", "ro_ro_ferry_berth", "general_cargo_wharf"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/maritime-coastal/quay-walls",
            &editor,
            Some(qw_valid_payload(&format!("QW-{cat}"), cat, false)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Undo/Redo CREATE (7 -> 6 -> 7)
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/maritime-coastal/quay-walls", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/maritime-coastal/quay-walls", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 7);

    // Locked 409, RBAC DELETE 403, id==0 400, 9999 404, DELETE + UNDO + REDO
    let (st, locked) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/quay-walls",
        &editor,
        Some(qw_valid_payload("QW-Locked", "container_post_panamax", true)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let lid = locked["item"]["id"].as_u64().expect("id");
    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/maritime-coastal/quay-walls/{lid}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/maritime-coastal/quay-walls/{lid}"), &admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/quay-walls/0", &editor, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/quay-walls/9999", &editor, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/quay-walls/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, restored) = send_json(&base, "GET", "/api/studio/maritime-coastal/quay-walls", &viewer, None).await;
    let restored_arr = restored["items"].as_array().expect("items");
    assert_eq!(restored_arr.len(), 8);
    assert!(restored_arr.iter().any(|x| x["id"] == 1), "id 1 must be restored on undo");
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/maritime-coastal/quay-walls", &viewer, None).await;
    let redeleted_arr = redeleted["items"].as_array().expect("items");
    assert_eq!(redeleted_arr.len(), 7);
    assert!(!redeleted_arr.iter().any(|x| x["id"] == 1), "id 1 must be removed again on redo");
}

#[tokio::test]
async fn phase93_drydock_graving_pump_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/maritime-coastal/drydocks", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/maritime-coastal/drydocks",
            tok,
            Some(dd_valid_payload("DD-Deny", "graving_drydock_concrete", false)),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/drydocks",
        &editor,
        Some(dd_valid_payload("Graving-Dock-3", "graving_drydock_concrete", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["compliant"], true);
    // V_gross = 260 * 44 * 11 = 125840 m3; V_hull = 45000*1000/1025 = 43902.44 m3; V_net = 81937.56 m3
    // t_dewater = 81937.56 / 28000 = 2.93 h <= 4.0 h
    assert!((item["gross_basin_volume_m3"].as_f64().expect("vgross") - 125840.0).abs() < 1.0);
    assert!((item["displaced_hull_volume_m3"].as_f64().expect("vhull") - 43902.44).abs() < 1.0);
    assert!((item["net_dewater_volume_m3"].as_f64().expect("vnet") - 81937.56).abs() < 2.0);
    assert!((item["dewater_time_h"].as_f64().expect("tdw") - 2.93).abs() < 0.02);
    // P_shaft = 1025 * 9.80665 * (28000/3600) * 14 / (1000 * 0.82) = 1335.51 kW
    assert!((item["pump_shaft_power_kw"].as_f64().expect("pkw") - 1335.51).abs() < 2.0);
    // sigma_kb = 45000 * 9.80665 / (160 * 1.5) = 1838.75 kPa <= 2500 kPa
    assert!((item["keel_block_stress_kpa"].as_f64().expect("kb") - 1838.75).abs() < 2.0);
    // F_uplift = 1025 * 9.80665 * 14.5 * 11440 / 1000 = 1,667,395.28 kN
    // W_slab = 2400 * 9.80665 * 3.5 * 11440 / 1000 = 942,380.2 kN; FS = (942380.2 + 1200000) / 1667395.28 = 1.285 >= 1.25
    assert!((item["hydrostatic_uplift_kn"].as_f64().expect("fuplift") - 1667395.28).abs() < 10.0);
    assert!((item["slab_dead_weight_kn"].as_f64().expect("wslab") - 942380.2).abs() < 10.0);
    assert!((item["uplift_safety_factor"].as_f64().expect("fs") - 1.285).abs() < 0.01);

    // Category-threshold discrimination: identical payload (FS=1.285) passes graving_drydock_concrete (>=1.25)
    // but fails naval_repair_basin (>=1.30)
    let (st, nc) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/drydocks",
        &admin,
        Some(dd_valid_payload("DD-Naval-Uplift-Threshold", "naval_repair_basin", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(nc["item"]["compliant"], false);

    for cat in ["floating_drydock_steel", "synchrolift_shiplift", "slipway_marine_railway", "submersible_barge_dock"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/maritime-coastal/drydocks",
            &editor,
            Some(dd_valid_payload(&format!("DD-{cat}"), cat, false)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Undo/Redo CREATE
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/maritime-coastal/drydocks", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 5);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/maritime-coastal/drydocks", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 6);

    // Locked 409, RBAC DELETE 403, id==0 400, 9999 404, DELETE + UNDO + REDO
    let (st, locked) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/drydocks",
        &editor,
        Some(dd_valid_payload("DD-Locked", "graving_drydock_concrete", true)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let lid = locked["item"]["id"].as_u64().expect("id");
    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/maritime-coastal/drydocks/{lid}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/maritime-coastal/drydocks/{lid}"), &admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/drydocks/0", &editor, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/drydocks/9999", &editor, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/maritime-coastal/drydocks/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, restored) = send_json(&base, "GET", "/api/studio/maritime-coastal/drydocks", &viewer, None).await;
    let restored_arr = restored["items"].as_array().expect("items");
    assert_eq!(restored_arr.len(), 7);
    assert!(restored_arr.iter().any(|x| x["id"] == 1), "id 1 must be restored on undo");
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/maritime-coastal/drydocks", &viewer, None).await;
    let redeleted_arr = redeleted["items"].as_array().expect("items");
    assert_eq!(redeleted_arr.len(), 6);
    assert!(!redeleted_arr.iter().any(|x| x["id"] == 1), "id 1 must be removed again on redo");
}

#[tokio::test]
async fn phase93_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _dir, _admin, editor, _reviewer, _viewer) = make_test_app().await;

    // Unknown field -> 422 across all 3 endpoints
    let mut uf_bw = bw_valid_payload("BW-UF", "rubble_mound_rock", false);
    uf_bw["bogus"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/breakwaters", &editor, Some(uf_bw)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let mut uf_qw = qw_valid_payload("QW-UF", "container_post_panamax", false);
    uf_qw["bogus"] = json!(true);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/quay-walls", &editor, Some(uf_qw)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let mut uf_dd = dd_valid_payload("DD-UF", "graving_drydock_concrete", false);
    uf_dd["bogus"] = json!("x");
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/drydocks", &editor, Some(uf_dd)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Invalid categories -> 400 across all 3 endpoints
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/breakwaters",
        &editor,
        Some(bw_valid_payload("BW-BadCat", "iceberg_wall", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/quay-walls",
        &editor,
        Some(qw_valid_payload("QW-BadCat", "spaceport_pad", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/drydocks",
        &editor,
        Some(dd_valid_payload("DD-BadCat", "hover_dock", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Cross-field physical invariants -> 400
    let mut bad_draft = qw_valid_payload("QW-BadDraft", "container_post_panamax", false);
    bad_draft["vessel_draft_m"] = json!(18.5);
    bad_draft["chart_depth_m"] = json!(18.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/quay-walls", &editor, Some(bad_draft)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut huge_hull = dd_valid_payload("DD-HugeHull", "graving_drydock_concrete", false);
    huge_hull["vessel_displacement_t"] = json!(200_000.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/drydocks", &editor, Some(huge_hull)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Out-of-range numeric & integer bounds -> 400
    let mut bad_hs = bw_valid_payload("BW-LowHs", "rubble_mound_rock", false);
    bad_hs["sig_wave_height_m"] = json!(0.1);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/breakwaters", &editor, Some(bad_hs)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut bad_layers = bw_valid_payload("BW-BadLayers", "rubble_mound_rock", false);
    bad_layers["armor_layers"] = json!(4);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/breakwaters", &editor, Some(bad_layers)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut breaking_bw = bw_valid_payload("BW-Breaking", "rubble_mound_rock", false);
    breaking_bw["sig_wave_height_m"] = json!(10.0);
    breaking_bw["water_depth_m"] = json!(10.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/breakwaters", &editor, Some(breaking_bw)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut bad_lines = qw_valid_payload("QW-BadLines", "container_post_panamax", false);
    bad_lines["active_mooring_lines"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/quay-walls", &editor, Some(bad_lines)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut bad_kb = dd_valid_payload("DD-BadKB", "graving_drydock_concrete", false);
    bad_kb["keel_block_count"] = json!(5);
    let (st, _) = send_json(&base, "POST", "/api/studio/maritime-coastal/drydocks", &editor, Some(bad_kb)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Empty & control-char names -> 400
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/breakwaters",
        &editor,
        Some(bw_valid_payload("   ", "rubble_mound_rock", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/maritime-coastal/drydocks",
        &editor,
        Some(dd_valid_payload("Bad\nName", "graving_drydock_concrete", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase93_mcp_dispatch_282_tools_full_crud_rbac_and_scene_reset() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    let (st, list_resp) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        &viewer,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 300, "expected 300 MCP tools");
    for expected in ["revcraft_manage_breakwater_revetment", "revcraft_manage_quay_wall_berth", "revcraft_manage_drydock_graving_pump"] {
        assert!(tools.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
    }

    let cases = [
        (
            "revcraft_manage_breakwater_revetment",
            bw_valid_payload("MCP-BW-1", "rubble_mound_rock", false),
            bw_valid_payload("MCP-BW-L", "rubble_mound_rock", true),
        ),
        (
            "revcraft_manage_quay_wall_berth",
            qw_valid_payload("MCP-QW-1", "container_post_panamax", false),
            qw_valid_payload("MCP-QW-L", "container_post_panamax", true),
        ),
        (
            "revcraft_manage_drydock_graving_pump",
            dd_valid_payload("MCP-DD-1", "graving_drydock_concrete", false),
            dd_valid_payload("MCP-DD-L", "graving_drydock_concrete", true),
        ),
    ];

    let mut req_id = 10_u64;
    for (tool, mut create_args, mut locked_args) in cases {
        let (st, r) = mcp_call(&base, &viewer, req_id, tool, json!({ "action": "list" })).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(false), "{tool} list failed: {r}");

        create_args["action"] = json!("create");
        for tok in [&viewer, &reviewer] {
            let (st, r) = mcp_call(&base, tok, req_id, tool, create_args.clone()).await;
            req_id += 1;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], Value::Bool(true));
            let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(err_txt.contains("requires") || err_txt.contains("Editor"), "unexpected RBAC err: {err_txt}");
        }

        // Invalid action & unknown fields on list/create/delete -> isError: true with descriptive error text
        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "explode" })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("unsupported action"), "unexpected invalid-action err: {err_txt}");

        let (_, r) = mcp_call(&base, &viewer, req_id, tool, json!({ "action": "list", "bogus": 1 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("unknown field"), "unexpected list unknown-field err: {err_txt}");

        let mut bad_create = create_args.clone();
        bad_create["bogus"] = json!(1);
        let (_, r) = mcp_call(&base, &editor, req_id, tool, bad_create).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("unknown field"), "unexpected create unknown-field err: {err_txt}");

        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": 1, "bogus": 1 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("unknown field"), "unexpected delete unknown-field err: {err_txt}");

        let (st, r) = mcp_call(&base, &editor, req_id, tool, create_args).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(false), "{tool} create failed: {r}");
        let id1 = r["result"]["structuredContent"]["item"]["id"].as_u64().expect("id1");

        locked_args["action"] = json!("create");
        let (st, r) = mcp_call(&base, &editor, req_id, tool, locked_args).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(false));
        let id_locked = r["result"]["structuredContent"]["item"]["id"].as_u64().expect("id_locked");

        // MCP delete RBAC denial for Viewer & Reviewer
        for tok in [&viewer, &reviewer] {
            let (st, r) = mcp_call(&base, tok, req_id, tool, json!({ "action": "delete", "id": id1 })).await;
            req_id += 1;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], Value::Bool(true));
            let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(err_txt.contains("requires") || err_txt.contains("Editor"), "unexpected delete RBAC err: {err_txt}");
        }

        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": 0 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        assert!(r["result"]["content"][0]["text"].as_str().unwrap_or("").contains(">= 1"));

        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": 9999 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        assert!(r["result"]["content"][0]["text"].as_str().unwrap_or("").contains("not found"));

        let (_, r) = mcp_call(&base, &admin, req_id, tool, json!({ "action": "delete", "id": id_locked })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        assert!(r["result"]["content"][0]["text"].as_str().unwrap_or("").contains("locked"));

        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": id1 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(false), "{tool} delete failed: {r}");
    }

    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    for path in
        ["/api/studio/maritime-coastal/breakwaters", "/api/studio/maritime-coastal/quay-walls", "/api/studio/maritime-coastal/drydocks"]
    {
        let (_, r) = send_json(&base, "GET", path, &viewer, None).await;
        assert_eq!(r["items"].as_array().expect("items").len(), 0, "{path} not cleared on reset");
    }
}

#[tokio::test]
async fn phase93_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, _dir, _admin, editor, _reviewer, _viewer) = make_test_app().await;

    let endpoints = [
        (
            "/api/studio/maritime-coastal/breakwaters",
            "revcraft_manage_breakwater_revetment",
            bw_valid_payload("BW-Cap", "rubble_mound_rock", false),
        ),
        (
            "/api/studio/maritime-coastal/quay-walls",
            "revcraft_manage_quay_wall_berth",
            qw_valid_payload("QW-Cap", "container_post_panamax", false),
        ),
        (
            "/api/studio/maritime-coastal/drydocks",
            "revcraft_manage_drydock_graving_pump",
            dd_valid_payload("DD-Cap", "graving_drydock_concrete", false),
        ),
    ];

    for (path, tool, payload) in endpoints {
        for i in 0..512 {
            let mut p = payload.clone();
            p["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, StatusCode::CREATED, "failed at {path} #{i}");
        }
        let (st, _) = send_json(&base, "POST", path, &editor, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "513th REST create must fail on {path}");
        let mut mcp_p = payload.clone();
        mcp_p["action"] = json!("create");
        let (_, r) = mcp_call(&base, &editor, 900, tool, mcp_p).await;
        assert_eq!(r["result"]["isError"], Value::Bool(true), "513th MCP create must fail on {tool}");
        assert!(r["result"]["content"][0]["text"].as_str().unwrap_or("").contains("cap"));
    }

    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");
    assert!(html.contains("btn-maritime-coastal-tools"));
    assert!(html.contains("maritime-coastal-tools-modal"));
    assert!(!html.contains("onclick="));
    assert!(js.contains("maritime-coastal-tools-modal"));
    assert!(js.contains("/api/studio/maritime-coastal/breakwaters"));
    assert!(js.contains("/api/studio/maritime-coastal/quay-walls"));
    assert!(js.contains("/api/studio/maritime-coastal/drydocks"));
    assert!(!js.contains("innerHTML"));
}
