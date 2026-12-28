//! Phase 80 TDD Suite — Revit MEP Coordination, Systems & Controls (`240 -> 243` MCP tools).
//!
//! Covers:
//! 1. MEP Hangers & Seismic Supports (`HS`, `/api/studio/mep/supports`, MCP `#241 revcraft_manage_mep_supports`)
//! 2. MEP Insulation & Acoustic Liners (`IN`, `/api/studio/mep/insulation`, MCP `#242 revcraft_manage_mep_insulation`)
//! 3. BMS / Controls Points & Sequences (`BM`, `/api/studio/mep/bms`, MCP `#243 revcraft_manage_bms_controls`)
//! 4. MCP 243-tool parity, RBAC (Viewer read-only / Editor mutate), strict JSON error contracts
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
    let store = SqliteWorkshareStore::open(dir.path().join("phase80.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase80-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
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
async fn phase80_mep_supports_crud_nfpa13_asce7_rbac_undo_redo_and_validation() {
    let (_dir, base, editor, viewer) = spawn_test_server().await;

    // Compliant fire sprinkler seismic support in SDC D
    let (st, created) = http_req(
        &base,
        "POST",
        "/api/studio/mep/supports",
        &editor,
        Some(json!({
            "name": "HS-FP-Main-01",
            "service_kind": "fire_sprinkler",
            "nominal_size_mm": 100.0,
            "hanger_spacing_m": 4.0,
            "seismic_design_category": "D",
            "lateral_brace_spacing_m": 10.0,
            "longitudinal_brace_spacing_m": 20.0,
            "operating_weight_kg_per_m": 25.0,
            "rod_diameter_mm": 12.0,
            "sds_g": 0.9,
            "importance_factor_ip": 1.5,
            "height_ratio_z_over_h": 0.5,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["hanger_spacing_compliant"], true);
    assert_eq!(created["seismic_bracing_required"], true);
    assert_eq!(created["seismic_brace_compliant"], true);
    assert_eq!(created["rod_load_compliant"], true);
    assert_eq!(created["support_compliant"], true);
    assert!(created["seismic_force_fp_kn"].as_f64().unwrap_or(0.0) > 0.0);

    // Non-compliant support: SDC D with 0.0 lateral brace spacing + undersized rod
    let (st, bad) = http_req(
        &base,
        "POST",
        "/api/studio/mep/supports",
        &editor,
        Some(json!({
            "name": "HS-Fail-SDC-D",
            "service_kind": "piping",
            "nominal_size_mm": 150.0,
            "hanger_spacing_m": 6.0,
            "seismic_design_category": "D",
            "lateral_brace_spacing_m": 0.0,
            "longitudinal_brace_spacing_m": 30.0,
            "operating_weight_kg_per_m": 120.0,
            "rod_diameter_mm": 6.0,
            "sds_g": 1.2,
            "importance_factor_ip": 1.0,
            "height_ratio_z_over_h": 0.8,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {bad}");
    assert_eq!(bad["hanger_spacing_compliant"], false);
    assert_eq!(bad["seismic_brace_compliant"], false);
    assert_eq!(bad["rod_load_compliant"], false);
    assert_eq!(bad["support_compliant"], false);

    // Viewer can list, cannot create or delete
    let (st, list) = http_req(&base, "GET", "/api/studio/mep/supports", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["count"], 2);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/supports",
        &viewer,
        Some(json!({
            "name": "HS-Denied",
            "service_kind": "ductwork",
            "nominal_size_mm": 600.0,
            "hanger_spacing_m": 2.5,
            "seismic_design_category": "B",
            "lateral_brace_spacing_m": 0.0,
            "longitudinal_brace_spacing_m": 0.0,
            "operating_weight_kg_per_m": 15.0,
            "rod_diameter_mm": 10.0,
            "sds_g": 0.2,
            "importance_factor_ip": 1.0,
            "height_ratio_z_over_h": 0.5
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Locked support cannot be deleted (409 CONFLICT)
    let (st, _) = http_req(&base, "DELETE", "/api/studio/mep/supports/2", &editor, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Unlocked support deletes cleanly, and Undo/Redo restores/removes it
    let (st, del) = http_req(&base, "DELETE", "/api/studio/mep/supports/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK, "del: {del}");

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_undo) = http_req(&base, "GET", "/api/studio/mep/supports", &editor, None).await;
    assert_eq!(list_after_undo["count"], 2);

    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_redo) = http_req(&base, "GET", "/api/studio/mep/supports", &editor, None).await;
    assert_eq!(list_after_redo["count"], 1);

    // Unknown field rejected
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/supports", &editor, Some(json!({ "name": "Bad", "unknown_field": 1 }))).await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase80_mep_insulation_crud_ashrae901_dewpoint_acoustic_undo_redo_and_validation() {
    let (_dir, base, editor, viewer) = spawn_test_server().await;

    // Compliant chilled water pipe insulation (40 mm elastomeric foam, k=0.036 -> R=1.11 >= 0.70, safe above dew point)
    let (st, created) = http_req(
        &base,
        "POST",
        "/api/studio/mep/insulation",
        &editor,
        Some(json!({
            "name": "IN-CHW-Supply-01",
            "application_kind": "chilled_water_pipe",
            "material_kind": "elastomeric_foam",
            "thickness_mm": 40.0,
            "thermal_conductivity_w_mk": 0.036,
            "fluid_temp_c": 6.0,
            "ambient_temp_c": 26.0,
            "ambient_rh_pct": 60.0,
            "surface_film_r_m2k_w": 0.12,
            "acoustic_liner_length_m": 0.0,
            "acoustic_nrc": 0.0,
            "duct_perimeter_over_area_m_inv": 10.0,
            "target_insertion_loss_db": 0.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {created}");
    assert_eq!(created["r_value_compliant"], true);
    assert_eq!(created["condensation_safe"], true);
    assert_eq!(created["acoustic_compliant"], true);
    assert_eq!(created["insulation_compliant"], true);
    let surf_t = created["surface_temp_c"].as_f64().unwrap();
    let dp_t = created["dew_point_c"].as_f64().unwrap();
    assert!(surf_t > dp_t + 0.5, "surf={surf_t}, dp={dp_t}");

    // Non-compliant chilled water pipe: thin 6 mm insulation in humid 85% RH -> fails R-value AND condensation
    let (st, sweaty) = http_req(
        &base,
        "POST",
        "/api/studio/mep/insulation",
        &editor,
        Some(json!({
            "name": "IN-CHW-Sweat",
            "application_kind": "chilled_water_pipe",
            "material_kind": "fiberglass",
            "thickness_mm": 6.0,
            "thermal_conductivity_w_mk": 0.040,
            "fluid_temp_c": 5.0,
            "ambient_temp_c": 28.0,
            "ambient_rh_pct": 85.0,
            "surface_film_r_m2k_w": 0.12,
            "acoustic_liner_length_m": 2.0,
            "acoustic_nrc": 0.30,
            "duct_perimeter_over_area_m_inv": 8.0,
            "target_insertion_loss_db": 15.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {sweaty}");
    assert_eq!(sweaty["r_value_compliant"], false);
    assert_eq!(sweaty["condensation_safe"], false);
    assert_eq!(sweaty["acoustic_compliant"], false);
    assert_eq!(sweaty["insulation_compliant"], false);

    // Compliant lined supply duct meeting acoustic insertion loss target
    let (st, duct_lined) = http_req(
        &base,
        "POST",
        "/api/studio/mep/insulation",
        &editor,
        Some(json!({
            "name": "IN-Duct-Acoustic-01",
            "application_kind": "supply_duct_unconditioned",
            "material_kind": "fiberglass",
            "thickness_mm": 50.0,
            "thermal_conductivity_w_mk": 0.036,
            "fluid_temp_c": 13.0,
            "ambient_temp_c": 25.0,
            "ambient_rh_pct": 55.0,
            "surface_film_r_m2k_w": 0.12,
            "acoustic_liner_length_m": 3.0,
            "acoustic_nrc": 0.75,
            "duct_perimeter_over_area_m_inv": 10.0,
            "target_insertion_loss_db": 12.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {duct_lined}");
    assert_eq!(duct_lined["insulation_compliant"], true);
    assert!(duct_lined["insertion_loss_db"].as_f64().unwrap() >= 12.0);

    // Locked delete blocked (409), Viewer read allowed
    let (st, _) = http_req(&base, "DELETE", "/api/studio/mep/insulation/2", &editor, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, list) = http_req(&base, "GET", "/api/studio/mep/insulation", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["count"], 3);

    // Delete unlocked + Undo/Redo
    let (st, _) = http_req(&base, "DELETE", "/api/studio/mep/insulation/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_undo) = http_req(&base, "GET", "/api/studio/mep/insulation", &editor, None).await;
    assert_eq!(list_undo["count"], 3);
}

#[tokio::test]
async fn phase80_bms_controls_crud_bacnet_g36_interlocks_rbac_undo_redo_and_validation() {
    let (_dir, base, editor, viewer) = spawn_test_server().await;

    // Compliant AHU SAT Reset sequence (Guideline 36 + all safety interlocks + >=2.8C deadband)
    let (st, created) = http_req(
        &base,
        "POST",
        "/api/studio/mep/bms",
        &editor,
        Some(json!({
            "name": "BM-AHU-01-SAT",
            "sequence_kind": "ahu_sat_reset",
            "bacnet_device_instance": 10101,
            "bacnet_object_type": "AV",
            "point_count": 32,
            "controller_point_capacity": 64,
            "polling_interval_sec": 5.0,
            "cooling_setpoint_c": 24.0,
            "heating_setpoint_c": 20.5,
            "trim_respond_max_requests": 4,
            "has_freeze_stat_interlock": true,
            "has_smoke_shutdown_interlock": true,
            "has_high_static_interlock": true,
            "has_flow_proving_interlock": false,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {created}");
    assert_eq!(created["deadband_compliant"], true);
    assert_eq!(created["capacity_compliant"], true);
    assert_eq!(created["polling_compliant"], true);
    assert_eq!(created["interlocks_compliant"], true);
    assert_eq!(created["bms_compliant"], true);

    // Non-compliant AHU: tight deadband (1.0C < 2.8C), overloaded controller (60/64 = 93.75% > 85%), slow polling (30s > 15s), missing freeze stat
    let (st, bad) = http_req(
        &base,
        "POST",
        "/api/studio/mep/bms",
        &editor,
        Some(json!({
            "name": "BM-AHU-Bad",
            "sequence_kind": "ahu_sat_reset",
            "bacnet_device_instance": 10102,
            "bacnet_object_type": "AO",
            "point_count": 60,
            "controller_point_capacity": 64,
            "polling_interval_sec": 30.0,
            "cooling_setpoint_c": 22.0,
            "heating_setpoint_c": 21.0,
            "trim_respond_max_requests": 0,
            "has_freeze_stat_interlock": false,
            "has_smoke_shutdown_interlock": true,
            "has_high_static_interlock": true,
            "has_flow_proving_interlock": false,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp: {bad}");
    assert_eq!(bad["deadband_compliant"], false);
    assert_eq!(bad["capacity_compliant"], false);
    assert_eq!(bad["polling_compliant"], false);
    assert_eq!(bad["interlocks_compliant"], false);
    assert_eq!(bad["bms_compliant"], false);

    // Valid BACnet device instance 0 (ANSI/ASHRAE 135 allows 0..=4_194_302) accepted
    let (st, dev0) = http_req(
        &base,
        "POST",
        "/api/studio/mep/bms",
        &editor,
        Some(json!({
            "name": "BM-Dev0-Valid",
            "sequence_kind": "exhaust_demand_control",
            "bacnet_device_instance": 0,
            "bacnet_object_type": "BO",
            "point_count": 4,
            "controller_point_capacity": 16,
            "polling_interval_sec": 5.0,
            "cooling_setpoint_c": 24.0,
            "heating_setpoint_c": 20.0,
            "trim_respond_max_requests": 0,
            "has_freeze_stat_interlock": false,
            "has_smoke_shutdown_interlock": true,
            "has_high_static_interlock": false,
            "has_flow_proving_interlock": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "dev0 resp: {dev0}");
    assert_eq!(dev0["bacnet_device_instance"], 0);
    assert_eq!(dev0["bms_compliant"], true);

    // Invalid BACnet device instance (> 4_194_302) rejected
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/bms",
        &editor,
        Some(json!({
            "name": "BM-Invalid-ID",
            "sequence_kind": "exhaust_demand_control",
            "bacnet_device_instance": 4_194_303,
            "bacnet_object_type": "BO",
            "point_count": 4,
            "controller_point_capacity": 16,
            "polling_interval_sec": 5.0,
            "cooling_setpoint_c": 24.0,
            "heating_setpoint_c": 20.0,
            "trim_respond_max_requests": 0,
            "has_freeze_stat_interlock": false,
            "has_smoke_shutdown_interlock": true,
            "has_high_static_interlock": false,
            "has_flow_proving_interlock": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Locked delete -> 409, Viewer delete -> 403
    let (st, _) = http_req(&base, "DELETE", "/api/studio/mep/bms/2", &editor, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = http_req(&base, "DELETE", "/api/studio/mep/bms/1", &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn phase80_mcp_243_tools_parity_rbac_and_error_contracts() {
    let (_dir, base, editor, viewer) = spawn_test_server().await;

    let (st, list_resp) = mcp_call(&base, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 249, "expected 249 MCP tools");
    for name in ["revcraft_manage_mep_supports", "revcraft_manage_mep_insulation", "revcraft_manage_bms_controls"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Viewer can call read-only "list" on all 3 tools
    for (idx, tool_name) in
        [(2, "revcraft_manage_mep_supports"), (3, "revcraft_manage_mep_insulation"), (4, "revcraft_manage_bms_controls")]
    {
        let (st, resp) = mcp_call(&base, &viewer, idx, "tools/call", json!({ "name": tool_name, "arguments": { "action": "list" } })).await;
        assert_eq!(st, StatusCode::OK);
        assert!(resp.get("error").is_none(), "{tool_name} viewer list err: {resp}");
    }

    // Viewer cannot create via MCP
    let (st, resp) = mcp_call(
        &base,
        &viewer,
        5,
        "tools/call",
        json!({
            "name": "revcraft_manage_mep_supports",
            "arguments": {
                "action": "create",
                "name": "Denied-MCP",
                "service_kind": "piping",
                "nominal_size_mm": 50.0,
                "hanger_spacing_m": 2.5,
                "seismic_design_category": "C",
                "lateral_brace_spacing_m": 10.0,
                "longitudinal_brace_spacing_m": 20.0,
                "operating_weight_kg_per_m": 12.0,
                "rod_diameter_mm": 10.0,
                "sds_g": 0.5,
                "importance_factor_ip": 1.0,
                "height_ratio_z_over_h": 0.5
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(resp.get("error").is_some() || resp["result"]["isError"] == true);

    // Editor round-trip create -> list -> delete across all 3 MCP tools
    let (_, r1) = mcp_call(
        &base,
        &editor,
        10,
        "tools/call",
        json!({
            "name": "revcraft_manage_mep_supports",
            "arguments": {
                "action": "create",
                "name": "MCP-HS-1",
                "service_kind": "ductwork",
                "nominal_size_mm": 600.0,
                "hanger_spacing_m": 2.5,
                "seismic_design_category": "C",
                "lateral_brace_spacing_m": 10.0,
                "longitudinal_brace_spacing_m": 20.0,
                "operating_weight_kg_per_m": 18.0,
                "rod_diameter_mm": 10.0,
                "sds_g": 0.6,
                "importance_factor_ip": 1.0,
                "height_ratio_z_over_h": 0.5
            }
        }),
    )
    .await;
    assert_eq!(r1["result"]["structuredContent"]["support_compliant"], true);

    let (_, r2) = mcp_call(
        &base,
        &editor,
        11,
        "tools/call",
        json!({
            "name": "revcraft_manage_mep_insulation",
            "arguments": {
                "action": "create",
                "name": "MCP-IN-1",
                "application_kind": "hot_water_pipe",
                "material_kind": "fiberglass",
                "thickness_mm": 50.0,
                "thermal_conductivity_w_mk": 0.036,
                "fluid_temp_c": 70.0,
                "ambient_temp_c": 22.0,
                "ambient_rh_pct": 50.0
            }
        }),
    )
    .await;
    assert_eq!(r2["result"]["structuredContent"]["insulation_compliant"], true);

    let (_, r3) = mcp_call(
        &base,
        &editor,
        12,
        "tools/call",
        json!({
            "name": "revcraft_manage_bms_controls",
            "arguments": {
                "action": "create",
                "name": "MCP-BM-1",
                "sequence_kind": "vav_cooling_reheat",
                "bacnet_device_instance": 20001,
                "bacnet_object_type": "AV",
                "point_count": 12,
                "controller_point_capacity": 32,
                "polling_interval_sec": 5.0,
                "cooling_setpoint_c": 24.0,
                "heating_setpoint_c": 20.0,
                "trim_respond_max_requests": 3,
                "has_smoke_shutdown_interlock": true
            }
        }),
    )
    .await;
    assert_eq!(r3["result"]["structuredContent"]["bms_compliant"], true);

    // Delete all 3 via MCP
    for (idx, tool, key) in [
        (13, "revcraft_manage_mep_supports", "support_id"),
        (14, "revcraft_manage_mep_insulation", "insulation_id"),
        (15, "revcraft_manage_bms_controls", "control_id"),
    ] {
        let (_, rdel) =
            mcp_call(&base, &editor, idx, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", key: 1 } })).await;
        assert!(rdel.get("error").is_none(), "delete {tool}: {rdel}");
    }
}

#[tokio::test]
async fn phase80_dos_caps_and_scene_reset() {
    let (_dir, base, editor, _viewer) = spawn_test_server().await;

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/bms",
            &editor,
            Some(json!({
                "name": format!("BM-{i}"),
                "sequence_kind": "exhaust_demand_control",
                "bacnet_device_instance": 1000 + i,
                "bacnet_object_type": "BO",
                "point_count": 4,
                "controller_point_capacity": 16,
                "polling_interval_sec": 5.0,
                "cooling_setpoint_c": 24.0,
                "heating_setpoint_c": 20.0,
                "trim_respond_max_requests": 0,
                "has_smoke_shutdown_interlock": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "failed at {i}");
    }
    // 513th must fail with 400 BAD_REQUEST
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/bms",
        &editor,
        Some(json!({
            "name": "BM-513",
            "sequence_kind": "exhaust_demand_control",
            "bacnet_device_instance": 9999,
            "bacnet_object_type": "BO",
            "point_count": 4,
            "controller_point_capacity": 16,
            "polling_interval_sec": 5.0,
            "cooling_setpoint_c": 24.0,
            "heating_setpoint_c": 20.0,
            "trim_respond_max_requests": 0,
            "has_smoke_shutdown_interlock": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Scene reset clears Phase 80 state
    let (st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = http_req(&base, "GET", "/api/studio/mep/bms", &editor, None).await;
    assert_eq!(list["count"], 0);
}
