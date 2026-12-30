//! Phase 84 TDD Suite — Revit Sustainability, Embodied Carbon & Whole-Building Energy/LCA (`252 -> 255` MCP tools).
//!
//! Covers:
//! 1. Embodied Carbon & LCA (`EC`, `/api/studio/sustainability/embodied-carbon`, MCP `#253 revcraft_manage_embodied_carbon`)
//! 2. Building Energy & ASHRAE 90.1 / EUI Benchmarking (`BE`, `/api/studio/sustainability/energy-eui`, MCP `#254 revcraft_manage_energy_benchmark`)
//! 3. Water, Waste & Circularity (`WD`, `/api/studio/sustainability/water-circularity`, MCP `#255 revcraft_manage_water_circularity`)
//! 4. MCP 255-tool parity, full HTTP & MCP RBAC across all 3 tools, CRUD delete & 404/409/400 contracts
//! 5. 512 DoS caps, Undo/Redo, and scene reset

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

async fn spawn_test_server() -> (TempDir, String, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase84.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase84-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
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
    (dir, format!("http://{addr}"), admin_tok, editor_tok, viewer_tok)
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
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("collect").to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, json)
}

async fn call_mcp(base: &str, token: &str, tool_name: &str, arguments: Value) -> (StatusCode, Value) {
    http_req(
        base,
        "POST",
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 84,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments
            }
        })),
    )
    .await
}

#[tokio::test]
async fn phase84_embodied_carbon_en15978_ec3_and_undo_redo() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. Compliant mass-timber office (10,000 m2): A1-A3 2,800 t + A4-A5 400 t = 3,200 t (320 kgCO2e/m2 <= 500 target),
    // B4 600 t + C1-C4 200 t -> whole-life 4,000 t (400 kgCO2e/m2 <= 750 target), EPD 85% >= 75%.
    let (st1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/embodied-carbon",
        &editor,
        Some(json!({
            "name": "EC-Tower-MassTimber-01",
            "building_type": "office",
            "structural_system": "mass_timber",
            "gross_floor_area_m2": 10_000.0,
            "a1_a3_product_tco2e": 2_800.0,
            "a4_a5_construction_tco2e": 400.0,
            "b4_replacement_tco2e": 600.0,
            "c1_c4_eol_tco2e": 200.0,
            "biogenic_sequestration_tco2e": 900.0,
            "epd_verified_mass_pct": 85.0
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "create ec failed: {r1}");
    let ec1 = &r1["embodied_carbon"];
    assert!((ec1["upfront_intensity_kgco2e_m2"].as_f64().unwrap() - 320.0).abs() < 1e-3);
    assert!((ec1["whole_life_intensity_kgco2e_m2"].as_f64().unwrap() - 400.0).abs() < 1e-3);
    assert!((ec1["upfront_reduction_vs_target_pct"].as_f64().unwrap() - 36.0).abs() < 1e-3);
    assert_eq!(ec1["upfront_target_ok"], true);
    assert_eq!(ec1["whole_life_target_ok"], true);
    assert_eq!(ec1["epd_coverage_ok"], true);
    assert_eq!(ec1["code_compliant"], true);

    // 2. Non-compliant high-carbon concrete office (biogenic sequestration must NOT offset upfront A1-A5 failure!)
    let (st2, r2) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/embodied-carbon",
        &editor,
        Some(json!({
            "name": "EC-Concrete-HighCarbon-02",
            "building_type": "office",
            "structural_system": "concrete_cast_in_place",
            "gross_floor_area_m2": 5_000.0,
            "a1_a3_product_tco2e": 2_600.0,
            "a4_a5_construction_tco2e": 400.0,
            "b4_replacement_tco2e": 900.0,
            "c1_c4_eol_tco2e": 200.0,
            "biogenic_sequestration_tco2e": 1_500.0,
            "epd_verified_mass_pct": 55.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let ec2 = &r2["embodied_carbon"];
    assert!((ec2["upfront_intensity_kgco2e_m2"].as_f64().unwrap() - 600.0).abs() < 1e-3);
    assert_eq!(ec2["upfront_target_ok"], false);
    assert_eq!(ec2["whole_life_target_ok"], false);
    assert_eq!(ec2["epd_coverage_ok"], false);
    assert_eq!(ec2["code_compliant"], false);
    assert!(ec2["warnings"].as_array().unwrap().len() >= 3);

    // 2b. Zero-carbon ghost entry and inverted targets rejected (400), omitted EPD & B4/C1-C4 fail closed
    let (ghost_ec, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/embodied-carbon",
        &editor,
        Some(json!({
            "name": "EC-Ghost",
            "building_type": "office",
            "structural_system": "mass_timber",
            "gross_floor_area_m2": 5000.0,
            "a1_a3_product_tco2e": 0.0,
            "a4_a5_construction_tco2e": 0.0
        })),
    )
    .await;
    assert_eq!(ghost_ec, StatusCode::BAD_REQUEST);
    let (inv_ec, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/embodied-carbon",
        &editor,
        Some(json!({
            "name": "EC-Inverted",
            "building_type": "office",
            "structural_system": "mass_timber",
            "gross_floor_area_m2": 5000.0,
            "a1_a3_product_tco2e": 1000.0,
            "a4_a5_construction_tco2e": 100.0,
            "target_upfront_kgco2e_m2": 500.0,
            "target_whole_life_kgco2e_m2": 400.0
        })),
    )
    .await;
    assert_eq!(inv_ec, StatusCode::BAD_REQUEST);

    // 3. Locked delete returns 409 CONFLICT; nonexistent returns 404
    let (del_locked, _) = http_req(&base, "DELETE", "/api/studio/sustainability/embodied-carbon/2", &editor, None).await;
    assert_eq!(del_locked, StatusCode::CONFLICT);
    let (del_404, _) = http_req(&base, "DELETE", "/api/studio/sustainability/embodied-carbon/999", &editor, None).await;
    assert_eq!(del_404, StatusCode::NOT_FOUND);

    // 4. Viewer GET 200, POST 403, DELETE 403
    let (v_get, list_j) = http_req(&base, "GET", "/api/studio/sustainability/embodied-carbon", &viewer, None).await;
    assert_eq!(v_get, StatusCode::OK);
    assert_eq!(list_j["count"], 2);
    let (v_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/embodied-carbon",
        &viewer,
        Some(json!({
            "name": "EC-Denied",
            "building_type": "office",
            "structural_system": "steel_frame",
            "gross_floor_area_m2": 1000.0,
            "a1_a3_product_tco2e": 300.0,
            "a4_a5_construction_tco2e": 50.0
        })),
    )
    .await;
    assert_eq!(v_post, StatusCode::FORBIDDEN);
    let (v_del, _) = http_req(&base, "DELETE", "/api/studio/sustainability/embodied-carbon/1", &viewer, None).await;
    assert_eq!(v_del, StatusCode::FORBIDDEN);

    // 5. Undo/Redo round-trip
    let (undo_st, _) = http_req(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(undo_st, StatusCode::OK);
    let (_, after_undo) = http_req(&base, "GET", "/api/studio/sustainability/embodied-carbon", &editor, None).await;
    assert_eq!(after_undo["count"], 1);
    let (redo_st, _) = http_req(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(redo_st, StatusCode::OK);
    let (_, after_redo) = http_req(&base, "GET", "/api/studio/sustainability/embodied-carbon", &editor, None).await;
    assert_eq!(after_redo["count"], 2);
}

#[tokio::test]
async fn phase84_building_energy_ashrae901_eui_and_carbon() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. High-performance Zone 4A office (10,000 m2): 900,000 kWh elec + 100,000 kWh gas - 200,000 kWh PV = 800,000 kWh net -> 80 kWh/m2/yr
    // Baseline office = 160 kWh/m2/yr -> 50% EUI reduction >= 30%; WWR 34% <= 40%;
    // Net elec = 700,000 * 0.386 = 270,200 kg + gas 100,000 * 0.181 = 18,100 kg -> 28.83 kgCO2e/m2 <= 45.0.
    let (st1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &editor,
        Some(json!({
            "name": "BE-Office-Zone4A-HP",
            "building_type": "office",
            "climate_zone": "4A",
            "gross_floor_area_m2": 10_000.0,
            "annual_electricity_kwh": 900_000.0,
            "annual_fossil_fuel_kwh": 100_000.0,
            "onsite_renewable_kwh": 200_000.0,
            "grid_emission_factor_kg_per_kwh": 0.386,
            "wwr_pct": 34.0,
            "target_eui_reduction_pct": 30.0
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "create be failed: {r1}");
    let be1 = &r1["energy_benchmark"];
    assert!((be1["net_site_eui_kwh_m2"].as_f64().unwrap() - 80.0).abs() < 1e-3);
    assert!((be1["net_site_eui_kbtu_ft2"].as_f64().unwrap() - 80.0 * 0.316998).abs() < 1e-2);
    assert!((be1["eui_reduction_pct"].as_f64().unwrap() - 50.0).abs() < 1e-3);
    assert!((be1["operational_carbon_kgco2e_m2"].as_f64().unwrap() - 28.83).abs() < 0.05);
    assert_eq!(be1["eui_target_ok"], true);
    assert_eq!(be1["wwr_ok"], true);
    assert_eq!(be1["carbon_intensity_ok"], true);
    assert_eq!(be1["net_zero_energy"], false);
    assert_eq!(be1["code_compliant"], true);

    // 2. Non-compliant high-WWR / high-EUI office failing all 3 checks
    let (st2, r2) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &editor,
        Some(json!({
            "name": "BE-GlassBox-Fail",
            "building_type": "office",
            "climate_zone": "4A",
            "gross_floor_area_m2": 5_000.0,
            "annual_electricity_kwh": 800_000.0,
            "annual_fossil_fuel_kwh": 200_000.0,
            "onsite_renewable_kwh": 0.0,
            "wwr_pct": 62.0
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let be2 = &r2["energy_benchmark"];
    assert_eq!(be2["eui_target_ok"], false);
    assert_eq!(be2["wwr_ok"], false);
    assert_eq!(be2["carbon_intensity_ok"], false);
    assert_eq!(be2["code_compliant"], false);

    // 2b. On-site renewable electricity must NOT offset fossil fuel 1:1 in net_site_eui or net_zero_energy,
    // climate_zone 7 must adjust baseline_site_eui (160 * 1.24 = 198.4), and zero-energy ghost entry -> 400
    let (st_pv, r_pv) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &editor,
        Some(json!({
            "name": "BE-PV-Fossil-Zone7",
            "building_type": "office",
            "climate_zone": "7",
            "fossil_fuel_type": "fuel_oil",
            "gross_floor_area_m2": 10_000.0,
            "annual_electricity_kwh": 100_000.0,
            "annual_fossil_fuel_kwh": 500_000.0,
            "onsite_renewable_kwh": 600_000.0,
            "wwr_pct": 30.0
        })),
    )
    .await;
    assert_eq!(st_pv, StatusCode::CREATED);
    let be_pv = &r_pv["energy_benchmark"];
    assert!((be_pv["net_site_eui_kwh_m2"].as_f64().unwrap() - 50.0).abs() < 1e-3, "PV must not cancel fossil kWh");
    assert_eq!(be_pv["net_zero_energy"], false, "fossil-burning building cannot claim net-zero site energy");
    assert!((be_pv["baseline_site_eui_kwh_m2"].as_f64().unwrap() - 198.4).abs() < 1e-2, "Zone 7 baseline should scale by 1.24");
    assert!((be_pv["exported_renewable_kwh"].as_f64().unwrap() - 500_000.0).abs() < 1e-3);

    let (ghost_be, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &editor,
        Some(json!({
            "name": "BE-Ghost",
            "building_type": "office",
            "gross_floor_area_m2": 5000.0,
            "annual_electricity_kwh": 0.0,
            "annual_fossil_fuel_kwh": 0.0
        })),
    )
    .await;
    assert_eq!(ghost_be, StatusCode::BAD_REQUEST);

    // 3. Reject unknown field (deny_unknown_fields) and Viewer RBAC 403
    let (unk_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &editor,
        Some(json!({
            "name": "BE-Unk",
            "building_type": "office",
            "gross_floor_area_m2": 1000.0,
            "annual_electricity_kwh": 80_000.0,
            "extra_bad_key": true
        })),
    )
    .await;
    assert!(unk_st == StatusCode::BAD_REQUEST || unk_st == StatusCode::UNPROCESSABLE_ENTITY);
    let (v_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &viewer,
        Some(json!({
            "name": "BE-Denied",
            "building_type": "office",
            "gross_floor_area_m2": 1000.0,
            "annual_electricity_kwh": 80_000.0
        })),
    )
    .await;
    assert_eq!(v_post, StatusCode::FORBIDDEN);
    let (v_del, _) = http_req(&base, "DELETE", "/api/studio/sustainability/energy-eui/1", &viewer, None).await;
    assert_eq!(v_del, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn phase84_water_waste_circularity_leed_breeam_and_bounds() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. Compliant LEED v5 package: baseline 10,000 m3, design 7,000 m3 - 1,000 m3 greywater = 6,000 m3 (40% reduction >= 35%),
    // C&D diversion 85/100 t = 85% >= 75%, recycled 28% >= 20%, disassembly 35% >= 20%.
    let (st1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &editor,
        Some(json!({
            "name": "WD-LEEDv5-Gold-01",
            "rating_system": "leed_v5",
            "baseline_potable_water_m3_yr": 10_000.0,
            "design_potable_water_m3_yr": 7_000.0,
            "non_potable_reuse_m3_yr": 1_000.0,
            "cd_waste_total_tonnes": 100.0,
            "cd_waste_diverted_tonnes": 85.0,
            "recycled_content_mass_pct": 28.0,
            "reusable_disassembly_mass_pct": 35.0
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "create wd failed: {r1}");
    let wd1 = &r1["water_circularity"];
    assert!((wd1["potable_water_reduction_pct"].as_f64().unwrap() - 40.0).abs() < 1e-3);
    assert!((wd1["cd_diversion_pct"].as_f64().unwrap() - 85.0).abs() < 1e-3);
    assert_eq!(wd1["water_reduction_ok"], true);
    assert_eq!(wd1["cd_diversion_ok"], true);
    assert_eq!(wd1["recycled_content_ok"], true);
    assert_eq!(wd1["circularity_ok"], true);
    assert_eq!(wd1["code_compliant"], true);

    // 2. Zero-waste edge case: unattested fails closed (0% diversion); attested passes cleanly (100% without div-by-zero)
    let (st_unatt, r_unatt) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &editor,
        Some(json!({
            "name": "WD-ZeroWaste-Unattested",
            "rating_system": "living_building",
            "baseline_potable_water_m3_yr": 5_000.0,
            "design_potable_water_m3_yr": 2_000.0,
            "non_potable_reuse_m3_yr": 500.0,
            "cd_waste_total_tonnes": 0.0,
            "cd_waste_diverted_tonnes": 0.0,
            "recycled_content_mass_pct": 35.0,
            "reusable_disassembly_mass_pct": 45.0
        })),
    )
    .await;
    assert_eq!(st_unatt, StatusCode::CREATED);
    assert_eq!(r_unatt["water_circularity"]["cd_diversion_ok"], false);
    assert_eq!(r_unatt["water_circularity"]["code_compliant"], false);

    let (st_zero, r_zero) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &editor,
        Some(json!({
            "name": "WD-ZeroWaste-LBC",
            "rating_system": "living_building",
            "baseline_potable_water_m3_yr": 5_000.0,
            "design_potable_water_m3_yr": 2_000.0,
            "non_potable_reuse_m3_yr": 500.0,
            "cd_waste_total_tonnes": 0.0,
            "cd_waste_diverted_tonnes": 0.0,
            "zero_waste_attested": true,
            "recycled_content_mass_pct": 35.0,
            "reusable_disassembly_mass_pct": 45.0
        })),
    )
    .await;
    assert_eq!(st_zero, StatusCode::CREATED);
    assert!((r_zero["water_circularity"]["cd_diversion_pct"].as_f64().unwrap() - 100.0).abs() < 1e-3);
    assert_eq!(r_zero["water_circularity"]["code_compliant"], true);

    // 2b. Non-potable reuse capped at non_potable_demand_share_pct (50% of 6,000 = 3,000, not 5,500)
    let (st_cap, r_cap) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &editor,
        Some(json!({
            "name": "WD-NonPotableCap",
            "rating_system": "leed_v5",
            "baseline_potable_water_m3_yr": 10_000.0,
            "design_potable_water_m3_yr": 6_000.0,
            "non_potable_reuse_m3_yr": 5_500.0,
            "non_potable_demand_share_pct": 50.0,
            "cd_waste_total_tonnes": 100.0,
            "cd_waste_diverted_tonnes": 85.0
        })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::CREATED);
    let wd_cap = &r_cap["water_circularity"];
    assert!((wd_cap["effective_non_potable_reuse_m3_yr"].as_f64().unwrap() - 3_000.0).abs() < 1e-3);
    assert!((wd_cap["net_potable_water_m3_yr"].as_f64().unwrap() - 3_000.0).abs() < 1e-3);
    // Omitted recycled_content & disassembly default to 0% (fail closed!)
    assert_eq!(wd_cap["recycled_content_ok"], false);
    assert_eq!(wd_cap["circularity_ok"], false);

    // 3. Reject diverted > total (400 BAD_REQUEST)
    let (bad_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &editor,
        Some(json!({
            "name": "WD-BadDivert",
            "rating_system": "breeam_v6",
            "baseline_potable_water_m3_yr": 1_000.0,
            "design_potable_water_m3_yr": 500.0,
            "cd_waste_total_tonnes": 50.0,
            "cd_waste_diverted_tonnes": 60.0
        })),
    )
    .await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);

    // 4. Viewer RBAC 403 on POST and DELETE
    let (v_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &viewer,
        Some(json!({
            "name": "WD-Denied",
            "baseline_potable_water_m3_yr": 1_000.0,
            "design_potable_water_m3_yr": 500.0,
            "cd_waste_total_tonnes": 10.0,
            "cd_waste_diverted_tonnes": 9.0
        })),
    )
    .await;
    assert_eq!(v_post, StatusCode::FORBIDDEN);
    let (v_del, _) = http_req(&base, "DELETE", "/api/studio/sustainability/water-circularity/1", &viewer, None).await;
    assert_eq!(v_del, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn phase84_mcp_255_tool_parity_and_full_rbac_contracts() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. tools/list returns exact 258 MCP tools including all 3 Phase 84 tools
    let (list_st, list_resp) = http_req(
        &base,
        "POST",
        "/api/studio/mcp",
        &viewer,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(list_st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 369, "expected 303 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_embodied_carbon", "revcraft_manage_energy_benchmark", "revcraft_manage_water_circularity"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // 2. Full MCP lifecycle & RBAC across all 3 Phase 84 tools
    for (tool, create_args, del_args) in [
        (
            "revcraft_manage_embodied_carbon",
            json!({
                "action": "create", "name": "EC-MCP-01", "building_type": "office",
                "structural_system": "mass_timber", "gross_floor_area_m2": 5000.0,
                "a1_a3_product_tco2e": 1400.0, "a4_a5_construction_tco2e": 200.0
            }),
            json!({ "action": "delete", "lca_id": 1 }),
        ),
        (
            "revcraft_manage_energy_benchmark",
            json!({
                "action": "create", "name": "BE-MCP-01", "building_type": "office",
                "gross_floor_area_m2": 5000.0, "annual_electricity_kwh": 400_000.0
            }),
            json!({ "action": "delete", "energy_id": 1 }),
        ),
        (
            "revcraft_manage_water_circularity",
            json!({
                "action": "create", "name": "WD-MCP-01", "rating_system": "leed_v5",
                "baseline_potable_water_m3_yr": 5000.0, "design_potable_water_m3_yr": 3000.0,
                "cd_waste_total_tonnes": 100.0, "cd_waste_diverted_tonnes": 85.0
            }),
            json!({ "action": "delete", "circularity_id": 1 }),
        ),
    ] {
        let (_, ed_cr) = call_mcp(&base, &editor, tool, create_args.clone()).await;
        assert_eq!(ed_cr["result"]["isError"], Value::Bool(false), "editor create failed on {tool}: {ed_cr}");
        let (_, v_list) = call_mcp(&base, &viewer, tool, json!({ "action": "list" })).await;
        assert_eq!(v_list["result"]["isError"], Value::Bool(false), "viewer list failed on {tool}");
        let (_, v_cr) = call_mcp(&base, &viewer, tool, create_args).await;
        assert_eq!(v_cr["result"]["isError"], Value::Bool(true), "viewer create should fail on {tool}");
        let (_, v_del) = call_mcp(&base, &viewer, tool, del_args.clone()).await;
        assert_eq!(v_del["result"]["isError"], Value::Bool(true), "viewer delete should fail on {tool}");
        let (_, ed_del) = call_mcp(&base, &editor, tool, del_args).await;
        assert_eq!(ed_del["result"]["isError"], Value::Bool(false), "editor delete failed on {tool}: {ed_del}");
        let (_, miss_del) = call_mcp(&base, &editor, tool, json!({ "action": "delete" })).await;
        assert_eq!(miss_del["result"]["isError"], Value::Bool(true), "missing id delete should fail on {tool}");
    }
}

#[tokio::test]
async fn phase84_dos_caps_and_scene_reset() {
    let (_dir, base, admin, editor, _viewer) = spawn_test_server().await;

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/sustainability/embodied-carbon",
            &editor,
            Some(json!({
                "name": format!("EC-Cap-{i}"),
                "building_type": "office",
                "structural_system": "mass_timber",
                "gross_floor_area_m2": 1000.0,
                "a1_a3_product_tco2e": 250.0,
                "a4_a5_construction_tco2e": 50.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "failed at index {i}");
    }
    let (cap_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/embodied-carbon",
        &editor,
        Some(json!({
            "name": "EC-Cap-Overflow",
            "building_type": "office",
            "structural_system": "mass_timber",
            "gross_floor_area_m2": 1000.0,
            "a1_a3_product_tco2e": 250.0,
            "a4_a5_construction_tco2e": 50.0
        })),
    )
    .await;
    assert_eq!(cap_st, StatusCode::BAD_REQUEST, "513th embodied carbon record must hit 512 DoS cap");

    // Seed BE and WD too, then verify scene reset clears all 3 Phase 84 catalogs
    let (st_be, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/energy-eui",
        &editor,
        Some(json!({
            "name": "BE-Reset", "building_type": "office", "gross_floor_area_m2": 1000.0, "annual_electricity_kwh": 80_000.0
        })),
    )
    .await;
    assert_eq!(st_be, StatusCode::CREATED);
    let (st_wd, _) = http_req(
        &base,
        "POST",
        "/api/studio/sustainability/water-circularity",
        &editor,
        Some(json!({
            "name": "WD-Reset", "baseline_potable_water_m3_yr": 1000.0, "design_potable_water_m3_yr": 500.0,
            "cd_waste_total_tonnes": 10.0, "cd_waste_diverted_tonnes": 9.0
        })),
    )
    .await;
    assert_eq!(st_wd, StatusCode::CREATED);

    let (reset_st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &admin, None).await;
    assert_eq!(reset_st, StatusCode::OK);
    for path in [
        "/api/studio/sustainability/embodied-carbon",
        "/api/studio/sustainability/energy-eui",
        "/api/studio/sustainability/water-circularity",
    ] {
        let (_, r) = http_req(&base, "GET", path, &editor, None).await;
        assert_eq!(r["count"], 0, "scene reset did not clear {path}");
    }
}
