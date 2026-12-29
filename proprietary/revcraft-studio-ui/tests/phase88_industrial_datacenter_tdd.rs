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

async fn make_test_app() -> (String, TempDir, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase88.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase88-industrial-datacenter-jwt-secret-32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("mep-critical", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("peer-reviewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "mep-critical", Role::Editor, now)
        .expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "peer-reviewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), dir, editor_tok, viewer_tok)
}

async fn send_json(base: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = hyper::Request::builder().method(method).uri(path).header("host", addr);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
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
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

#[tokio::test]
async fn phase88_data_center_cooling_ashrae_tc99_pue_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Compliant ASHRAE A1 Hot-Aisle Containment N+1 Data Hall
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/data-center-cooling",
        Some(&editor),
        Some(json!({
            "name": "DC-Hall-A-HAC",
            "ashrae_class": "a1",
            "containment_type": "hot_aisle_containment",
            "redundancy_topology": "n_plus_1",
            "rack_count": 40,
            "kw_per_rack": 15.0,
            "supply_air_temp_c": 22.0,
            "delta_t_c": 12.0,
            "cooling_unit_capacity_kw": 250.0,
            "cooling_unit_count": 4,
            "cooling_cop": 4.5,
            "ups_and_pd_loss_pct": 6.0,
            "lighting_and_misc_kw": 12.0,
            "target_pue": 1.35
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["data_center_cooling"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["total_it_load_kw"].as_f64().unwrap(), 600.0);
    assert_eq!(rec["firm_cooling_kw"].as_f64().unwrap(), 750.0);
    assert_eq!(rec["ashrae_recommended_ok"], true);
    assert_eq!(rec["code_compliant"], true);
    let pue = rec["pue"].as_f64().unwrap();
    assert!(pue > 1.25 && pue < 1.35, "expected PUE ~1.32, got {pue}");

    // Non-compliant: open aisle, high PUE, insufficient N+1 firm cooling
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/data-center-cooling",
        Some(&editor),
        Some(json!({
            "name": "DC-Hall-B-Undersized",
            "ashrae_class": "a1",
            "containment_type": "open_aisle",
            "redundancy_topology": "n_plus_1",
            "rack_count": 50,
            "kw_per_rack": 20.0,
            "supply_air_temp_c": 34.0,
            "delta_t_c": 6.0,
            "cooling_unit_capacity_kw": 300.0,
            "cooling_unit_count": 4,
            "cooling_cop": 2.2,
            "ups_and_pd_loss_pct": 12.0,
            "lighting_and_misc_kw": 40.0,
            "target_pue": 1.35,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {fail_rec}");
    assert_eq!(fail_rec["data_center_cooling"]["code_compliant"], false);
    assert_eq!(fail_rec["data_center_cooling"]["ashrae_allowable_ok"], false);
    assert_eq!(fail_rec["data_center_cooling"]["firm_cooling_ok"], false);
    assert_eq!(fail_rec["data_center_cooling"]["pue_ok"], false);

    // Locked delete returns 409 CONFLICT
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/data-center-cooling/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Viewer can list (200), cannot mutate (403)
    let (st, list_v) = send_json(&base, "GET", "/api/studio/mission-critical/data-center-cooling", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_v["count"], 2);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/data-center-cooling/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Unknown field rejected (400/422)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/data-center-cooling",
        Some(&editor),
        Some(json!({
            "name": "Bad-Field",
            "ashrae_class": "a1",
            "containment_type": "hot_aisle_containment",
            "redundancy_topology": "n_plus_1",
            "rack_count": 10,
            "kw_per_rack": 10.0,
            "supply_air_temp_c": 22.0,
            "delta_t_c": 10.0,
            "cooling_unit_capacity_kw": 100.0,
            "cooling_unit_count": 2,
            "cooling_cop": 4.0,
            "ups_and_pd_loss_pct": 5.0,
            "lighting_and_misc_kw": 2.0,
            "target_pue": 1.4,
            "rogue_field": 1
        })),
    )
    .await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);

    // Delete unlocked #1 + Undo/Redo round-trip
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/data-center-cooling/1", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del) = send_json(&base, "GET", "/api/studio/mission-critical/data-center-cooling", Some(&editor), None).await;
    assert_eq!(after_del["count"], 1);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/mission-critical/data-center-cooling", Some(&editor), None).await;
    assert_eq!(after_undo["count"], 2);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_redo) = send_json(&base, "GET", "/api/studio/mission-critical/data-center-cooling", Some(&editor), None).await;
    assert_eq!(after_redo["count"], 1);
}

#[tokio::test]
async fn phase88_compressed_air_and_vacuum_plant_cagi_darcy_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Compliant Instrument Air N+1 Plant
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/compressed-air",
        Some(&editor),
        Some(json!({
            "name": "CA-Instrument-Main",
            "service_type": "instrument_air",
            "pipe_material": "stainless_steel",
            "peak_demand_fad_m3_min": 20.0,
            "diversity_factor": 0.80,
            "working_pressure_kpa_abs": 800.0,
            "compressor_unit_capacity_m3_min": 10.0,
            "compressor_unit_count": 3,
            "receiver_volume_m3": 14.0,
            "header_diameter_mm": 80.0,
            "equivalent_header_length_m": 120.0,
            "pressure_dew_point_c": -40.0,
            "oil_free_certified": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["compressed_air"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["code_compliant"], true);
    assert!((rec["design_fad_m3_min"].as_f64().unwrap() - 16.0).abs() < 1e-6);
    assert!((rec["firm_capacity_m3_min"].as_f64().unwrap() - 20.0).abs() < 1e-6);
    assert!(rec["header_velocity_m_s"].as_f64().unwrap() <= 15.0);
    assert!(rec["pressure_drop_kpa"].as_f64().unwrap() > 0.0);

    // Non-compliant Industrial Vacuum (undersized pipe + no N+1 redundancy)
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/compressed-air",
        Some(&editor),
        Some(json!({
            "name": "VAC-Process-Undersized",
            "service_type": "industrial_vacuum",
            "pipe_material": "carbon_steel",
            "peak_demand_fad_m3_min": 25.0,
            "diversity_factor": 1.0,
            "working_pressure_kpa_abs": 35.0,
            "compressor_unit_capacity_m3_min": 30.0,
            "compressor_unit_count": 1,
            "receiver_volume_m3": 1.0,
            "header_diameter_mm": 40.0,
            "equivalent_header_length_m": 150.0,
            "pressure_dew_point_c": 10.0,
            "oil_free_certified": false,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {fail_rec}");
    assert_eq!(fail_rec["compressed_air"]["code_compliant"], false);
    assert_eq!(fail_rec["compressed_air"]["firm_capacity_ok"], false);
    assert_eq!(fail_rec["compressed_air"]["velocity_ok"], false);
    assert_eq!(fail_rec["compressed_air"]["receiver_ok"], false);

    // Locked delete 409, viewer 403, delete + undo/redo
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/compressed-air/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/compressed-air/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/compressed-air/1", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/mission-critical/compressed-air", Some(&editor), None).await;
    assert_eq!(after_undo["count"], 2);
}

#[tokio::test]
async fn phase88_ups_generator_redundancy_tier_nfpa110_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Compliant Tier IV 2N UPS + Standby Generator Plant
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/ups-generator",
        Some(&editor),
        Some(json!({
            "name": "PWR-Tier4-2N-Main",
            "tier_level": "tier_4",
            "redundancy_topology": "2n",
            "critical_it_load_kw": 1000.0,
            "mechanical_aux_load_kw": 350.0,
            "power_factor": 0.95,
            "ups_module_kva": 600.0,
            "ups_module_count": 4,
            "ups_efficiency": 0.96,
            "battery_runtime_min": 15.0,
            "battery_bank_kwh": 550.0,
            "generator_unit_kw": 2000.0,
            "generator_unit_count": 2,
            "fuel_storage_hours": 72.0,
            "ats_transfer_time_s": 8.0,
            "dual_bus_sts_installed": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["ups_generator"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["code_compliant"], true);
    assert_eq!(rec["tier_topology_ok"], true);
    assert_eq!(rec["ups_capacity_ok"], true);
    assert_eq!(rec["battery_ok"], true);
    assert_eq!(rec["generator_capacity_ok"], true);
    assert_eq!(rec["fuel_autonomy_ok"], true);
    assert_eq!(rec["ats_transfer_ok"], true);

    // Non-compliant Tier IV claiming N+1 without STS, low fuel, slow ATS
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/ups-generator",
        Some(&editor),
        Some(json!({
            "name": "PWR-Tier4-Fail",
            "tier_level": "tier_4",
            "redundancy_topology": "n_plus_1",
            "critical_it_load_kw": 1000.0,
            "mechanical_aux_load_kw": 400.0,
            "power_factor": 0.90,
            "ups_module_kva": 500.0,
            "ups_module_count": 3,
            "ups_efficiency": 0.94,
            "battery_runtime_min": 15.0,
            "battery_bank_kwh": 100.0,
            "generator_unit_kw": 1000.0,
            "generator_unit_count": 2,
            "fuel_storage_hours": 24.0,
            "ats_transfer_time_s": 15.0,
            "dual_bus_sts_installed": false,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {fail_rec}");
    assert_eq!(fail_rec["ups_generator"]["code_compliant"], false);
    assert_eq!(fail_rec["ups_generator"]["tier_topology_ok"], false);
    assert_eq!(fail_rec["ups_generator"]["battery_ok"], false);
    assert_eq!(fail_rec["ups_generator"]["generator_capacity_ok"], false);
    assert_eq!(fail_rec["ups_generator"]["fuel_autonomy_ok"], false);
    assert_eq!(fail_rec["ups_generator"]["ats_transfer_ok"], false);

    // Locked 409, viewer 403, delete + undo/redo
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/ups-generator/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/ups-generator/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/mission-critical/ups-generator/1", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/mission-critical/ups-generator", Some(&editor), None).await;
    assert_eq!(after_undo["count"], 2);
}

#[tokio::test]
async fn phase88_mcp_267_tools_parity_rbac_and_error_contracts() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Initialize MCP session
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "phase88-tdd", "version": "1.0" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Verify 267 tools registered including #265, #266, #267
    let (st, list_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 336, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_data_center_cooling"));
    assert!(names.contains(&"revcraft_manage_compressed_air"));
    assert!(names.contains(&"revcraft_manage_ups_generator"));

    // Create + list via MCP for all 3 tools
    let (st, dc_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_data_center_cooling",
                "arguments": {
                    "action": "create",
                    "name": "MCP-DC-01",
                    "ashrae_class": "a1",
                    "containment_type": "hot_aisle_containment",
                    "redundancy_topology": "n_plus_1",
                    "rack_count": 20,
                    "kw_per_rack": 12.0,
                    "supply_air_temp_c": 22.0,
                    "delta_t_c": 12.0,
                    "cooling_unit_capacity_kw": 150.0,
                    "cooling_unit_count": 3,
                    "cooling_cop": 4.5,
                    "ups_and_pd_loss_pct": 6.0,
                    "lighting_and_misc_kw": 5.0,
                    "target_pue": 1.35
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dc_res["result"]["isError"], false);

    let (st, ca_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_compressed_air",
                "arguments": {
                    "action": "create",
                    "name": "MCP-CA-01",
                    "service_type": "plant_air",
                    "pipe_material": "aluminum_extruded",
                    "peak_demand_fad_m3_min": 15.0,
                    "diversity_factor": 0.8,
                    "working_pressure_kpa_abs": 800.0,
                    "compressor_unit_capacity_m3_min": 15.0,
                    "compressor_unit_count": 2,
                    "receiver_volume_m3": 10.0,
                    "header_diameter_mm": 65.0,
                    "equivalent_header_length_m": 80.0,
                    "pressure_dew_point_c": 2.0,
                    "oil_free_certified": false
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ca_res["result"]["isError"], false);

    let (st, up_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_ups_generator",
                "arguments": {
                    "action": "create",
                    "name": "MCP-UP-01",
                    "tier_level": "tier_3",
                    "redundancy_topology": "n_plus_1",
                    "critical_it_load_kw": 500.0,
                    "mechanical_aux_load_kw": 200.0,
                    "power_factor": 0.95,
                    "ups_module_kva": 300.0,
                    "ups_module_count": 3,
                    "ups_efficiency": 0.96,
                    "battery_runtime_min": 15.0,
                    "battery_bank_kwh": 200.0,
                    "generator_unit_kw": 1000.0,
                    "generator_unit_count": 2,
                    "fuel_storage_hours": 36.0,
                    "ats_transfer_time_s": 8.0,
                    "dual_bus_sts_installed": true
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(up_res["result"]["isError"], false);

    // Viewer can call read-only "list" via MCP for all 3 tools
    for (req_id, tool_name) in
        [(6, "revcraft_manage_data_center_cooling"), (7, "revcraft_manage_compressed_air"), (8, "revcraft_manage_ups_generator")]
    {
        let (st, v_list) = send_json(
            &base,
            "POST",
            "/api/studio/mcp",
            Some(&viewer),
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": { "action": "list" } }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(v_list["error"].is_null());
        assert_eq!(v_list["result"]["isError"], false);
    }

    // Viewer blocked from "create" and "delete" via MCP with exact FORBIDDEN_ROLE contract
    let (st, v_create) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_data_center_cooling",
                "arguments": {
                    "action": "create",
                    "name": "Viewer-Denied-DC",
                    "ashrae_class": "a1",
                    "containment_type": "hot_aisle_containment",
                    "redundancy_topology": "n_plus_1",
                    "rack_count": 10,
                    "kw_per_rack": 10.0,
                    "supply_air_temp_c": 22.0,
                    "delta_t_c": 10.0,
                    "cooling_unit_capacity_kw": 150.0,
                    "cooling_unit_count": 2,
                    "cooling_cop": 4.0,
                    "ups_and_pd_loss_pct": 5.0,
                    "lighting_and_misc_kw": 2.0,
                    "target_pue": 1.4
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_create["result"]["isError"], true);
    let v_create_text = v_create["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(v_create_text.contains("FORBIDDEN_ROLE"), "expected FORBIDDEN_ROLE, got: {v_create_text}");

    let (st, v_delete) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_ups_generator", "arguments": { "action": "delete", "id": 1 } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_delete["result"]["isError"], true);
    let v_delete_text = v_delete["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(v_delete_text.contains("FORBIDDEN_ROLE"), "expected FORBIDDEN_ROLE, got: {v_delete_text}");

    // Editor can delete all 3 created records via MCP
    for (req_id, tool_name) in
        [(11, "revcraft_manage_data_center_cooling"), (12, "revcraft_manage_compressed_air"), (13, "revcraft_manage_ups_generator")]
    {
        let (st, del_res) = send_json(
            &base,
            "POST",
            "/api/studio/mcp",
            Some(&editor),
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": { "action": "delete", "id": 1 } }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(del_res["result"]["isError"], false, "delete failed for {tool_name}: {del_res}");
    }

    // MCP error contracts: unknown field, unknown tool, unknown JSON-RPC method (-32601)
    let (st, bad_field) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_compressed_air", "arguments": { "action": "list", "bogus_key": 123 } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_field["result"]["isError"], true);
    let bad_field_text = bad_field["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        bad_field_text.contains("UNKNOWN_FIELD") || bad_field_text.contains("INVALID_PARAMS"),
        "expected UNKNOWN_FIELD/INVALID_PARAMS, got: {bad_field_text}"
    );

    let (st, unk_tool) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": { "name": "revcraft_nonexistent_phase88_tool", "arguments": {} }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unk_tool["result"]["isError"], true);
    let unk_tool_text = unk_tool["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(unk_tool_text.contains("UNKNOWN_TOOL"), "expected UNKNOWN_TOOL, got: {unk_tool_text}");

    let (st, unk_method) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/nonexistent",
            "params": {}
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unk_method["error"]["code"], -32601);
}

#[tokio::test]
async fn phase88_dos_caps_and_scene_reset() {
    let (base, _dir, editor, _viewer) = make_test_app().await;

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/mission-critical/data-center-cooling",
            Some(&editor),
            Some(json!({
                "name": format!("DC-{i}"),
                "ashrae_class": "a1",
                "containment_type": "hot_aisle_containment",
                "redundancy_topology": "n_plus_1",
                "rack_count": 10,
                "kw_per_rack": 10.0,
                "supply_air_temp_c": 22.0,
                "delta_t_c": 10.0,
                "cooling_unit_capacity_kw": 100.0,
                "cooling_unit_count": 2,
                "cooling_cop": 4.0,
                "ups_and_pd_loss_pct": 5.0,
                "lighting_and_misc_kw": 2.0,
                "target_pue": 1.4
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/mission-critical/data-center-cooling",
        Some(&editor),
        Some(json!({
            "name": "DC-513",
            "ashrae_class": "a1",
            "containment_type": "hot_aisle_containment",
            "redundancy_topology": "n_plus_1",
            "rack_count": 10,
            "kw_per_rack": 10.0,
            "supply_air_temp_c": 22.0,
            "delta_t_c": 10.0,
            "cooling_unit_capacity_kw": 100.0,
            "cooling_unit_count": 2,
            "cooling_cop": 4.0,
            "ups_and_pd_loss_pct": 5.0,
            "lighting_and_misc_kw": 2.0,
            "target_pue": 1.4
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "513th record must hit 512 cap");

    // Reset scene clears Phase 88 collections
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after) = send_json(&base, "GET", "/api/studio/mission-critical/data-center-cooling", Some(&editor), None).await;
    assert_eq!(list_after["count"], 0);
}
