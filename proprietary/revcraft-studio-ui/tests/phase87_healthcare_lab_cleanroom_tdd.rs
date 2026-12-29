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
    let store = SqliteWorkshareStore::open(dir.path().join("phase87.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase87-healthcare-lab-cleanroom-jwt-secret32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("mep-healthcare", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("peer-reviewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "mep-healthcare", Role::Editor, now)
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
async fn phase87_medical_gas_nfpa99_sizing_rbac_undo_redo_and_validation() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Compliant Category 1 Oxygen riser
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/medical-gas",
        Some(&editor),
        Some(json!({
            "name": "MG-ICU-O2-Riser",
            "gas_service": "oxygen",
            "risk_category": "category_1",
            "outlet_count": 24,
            "per_outlet_flow_lpm": 20.0,
            "pipe_nominal_diameter_mm": 25.4,
            "equivalent_pipe_length_m": 60.0,
            "source_pressure_kpa": 350.0,
            "zone_valve_box_installed": true,
            "master_area_alarms_installed": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["medical_gas"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["gas_service"], "oxygen");
    assert_eq!(rec["risk_category"], "category_1");
    assert_eq!(rec["code_compliant"], true);
    assert!(rec["design_flow_slpm"].as_f64().unwrap() > 100.0);
    assert!(rec["gas_velocity_m_s"].as_f64().unwrap() > 0.0 && rec["gas_velocity_m_s"].as_f64().unwrap() <= 20.0);
    assert!(rec["pressure_drop_kpa"].as_f64().unwrap() < 34.5);

    // Fail-closed Category 1 missing zone valve / alarms & undersized medical vacuum
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/medical-gas",
        Some(&editor),
        Some(json!({
            "name": "MG-OR-Vac-Undersized",
            "gas_service": "medical_vacuum",
            "risk_category": "category_1",
            "outlet_count": 20,
            "per_outlet_flow_lpm": 30.0,
            "pipe_nominal_diameter_mm": 12.7,
            "equivalent_pipe_length_m": 120.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(fail_rec["medical_gas"]["safety_controls_ok"], false);
    assert_eq!(fail_rec["medical_gas"]["code_compliant"], false);

    // Locked delete -> 409 CONFLICT
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/medical-gas/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Viewer RBAC: GET ok, POST/DELETE 403
    let (st, list) = send_json(&base, "GET", "/api/studio/healthcare/medical-gas", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["count"], 2);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/medical-gas",
        Some(&viewer),
        Some(json!({ "name": "Deny", "outlet_count": 4, "pipe_nominal_diameter_mm": 19.05 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/medical-gas/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Validation: invalid gas service & unknown field
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/medical-gas",
        Some(&editor),
        Some(json!({ "name": "BadGas", "gas_service": "helium", "outlet_count": 4, "pipe_nominal_diameter_mm": 19.05 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/medical-gas",
        Some(&editor),
        Some(json!({ "name": "Extra", "outlet_count": 4, "pipe_nominal_diameter_mm": 19.05, "bogus": 1 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Delete unlocked + undo + redo
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/medical-gas/1", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = send_json(&base, "GET", "/api/studio/healthcare/medical-gas", Some(&viewer), None).await;
    assert_eq!(list["count"], 2);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = send_json(&base, "GET", "/api/studio/healthcare/medical-gas", Some(&viewer), None).await;
    assert_eq!(list["count"], 1);
}

#[tokio::test]
async fn phase87_cleanroom_iso14644_ach_filtration_pressurization_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Compliant ISO Class 7 Positive-Pressure Cleanroom
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/cleanroom",
        Some(&editor),
        Some(json!({
            "name": "CR-ISO7-Compounding",
            "iso_class": 7,
            "room_area_m2": 60.0,
            "ceiling_height_m": 3.0,
            "supply_airflow_m3_h": 7200.0,
            "exhaust_return_airflow_m3_h": 6500.0,
            "filter_grade": "H14",
            "ceiling_filter_coverage_pct": 25.0,
            "design_diff_pressure_pa": 15.0,
            "pressurization_mode": "positive"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["cleanroom"];
    assert_eq!(rec["iso_class"], 7);
    assert_eq!(rec["achieved_ach"], 40.0);
    assert_eq!(rec["max_particles_05um_per_m3"], 352_000);
    assert_eq!(rec["ach_ok"], true);
    assert_eq!(rec["filtration_ok"], true);
    assert_eq!(rec["pressurization_ok"], true);
    assert_eq!(rec["code_compliant"], true);

    // Non-compliant ISO Class 5 with H13 filter and mismatched negative pressure
    let (st, bad) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/cleanroom",
        Some(&editor),
        Some(json!({
            "name": "CR-ISO5-Underfiltered",
            "iso_class": 5,
            "room_area_m2": 40.0,
            "ceiling_height_m": 3.0,
            "supply_airflow_m3_h": 12000.0,
            "exhaust_return_airflow_m3_h": 11000.0,
            "filter_grade": "H13",
            "ceiling_filter_coverage_pct": 40.0,
            "design_diff_pressure_pa": 15.0,
            "pressurization_mode": "negative",
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(bad["cleanroom"]["ach_ok"], false);
    assert_eq!(bad["cleanroom"]["filtration_ok"], false);
    assert_eq!(bad["cleanroom"]["pressurization_ok"], false);
    assert_eq!(bad["cleanroom"]["code_compliant"], false);

    // Locked delete -> 409; invalid ISO class -> 400
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/cleanroom/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/cleanroom",
        Some(&editor),
        Some(json!({ "name": "BadClass", "iso_class": 2, "room_area_m2": 30.0, "supply_airflow_m3_h": 5000.0, "exhaust_return_airflow_m3_h": 4500.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Viewer RBAC + undo/redo
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/cleanroom/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/cleanroom/1", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = send_json(&base, "GET", "/api/studio/healthcare/cleanroom", Some(&viewer), None).await;
    assert_eq!(list["count"], 2);
}

#[tokio::test]
async fn phase87_fume_hood_ansi_z95_face_velocity_vav_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Compliant VAV Bench Fume Hood (1.5m x 0.45m = 0.675 m2; 1215 m3/h = 0.3375 m3/s -> 0.50 m/s = 100 fpm)
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/fume-hood",
        Some(&editor),
        Some(json!({
            "name": "FH-ChemLab-01",
            "hood_type": "vav_bench",
            "sash_width_m": 1.5,
            "operating_sash_height_m": 0.45,
            "exhaust_airflow_m3_h": 1215.0,
            "vav_turndown_ratio": 0.40,
            "exhaust_duct_diameter_mm": 250.0,
            "stack_discharge_velocity_m_s": 16.5,
            "lab_volume_m3": 100.0,
            "face_velocity_alarm_installed": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["fume_hood"];
    assert_eq!(rec["face_velocity_m_s"], 0.5);
    assert_eq!(rec["face_velocity_ok"], true);
    assert_eq!(rec["vav_dilution_ok"], true);
    assert_eq!(rec["duct_and_stack_ok"], true);
    assert_eq!(rec["alarm_ok"], true);
    assert_eq!(rec["code_compliant"], true);

    // Fail-closed: missing alarm, low stack velocity, over-velocity wake turbulence, perchloric VAV turndown violation
    let (st, bad) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/fume-hood",
        Some(&editor),
        Some(json!({
            "name": "FH-Perchloric-Bad",
            "hood_type": "perchloric",
            "sash_width_m": 1.5,
            "operating_sash_height_m": 0.45,
            "exhaust_airflow_m3_h": 2400.0,
            "vav_turndown_ratio": 0.5,
            "exhaust_duct_diameter_mm": 200.0,
            "stack_discharge_velocity_m_s": 10.0,
            "lab_volume_m3": 120.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(bad["fume_hood"]["face_velocity_ok"], false);
    assert_eq!(bad["fume_hood"]["vav_dilution_ok"], false);
    assert_eq!(bad["fume_hood"]["duct_and_stack_ok"], false);
    assert_eq!(bad["fume_hood"]["alarm_ok"], false);
    assert_eq!(bad["fume_hood"]["code_compliant"], false);

    // Locked delete -> 409; Viewer forbidden -> 403; delete + undo ok
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/fume-hood/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/fume-hood/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/healthcare/fume-hood/1", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = send_json(&base, "GET", "/api/studio/healthcare/fume-hood", Some(&viewer), None).await;
    assert_eq!(list["count"], 2);
}

#[tokio::test]
async fn phase87_mcp_264_tools_parity_rbac_and_error_contracts() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    let (st, list_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 288, "expected 288 MCP tools");

    for name in ["revcraft_manage_medical_gas", "revcraft_manage_cleanroom", "revcraft_manage_fume_hood"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    // Viewer can call list, blocked from create
    let (st, v_list) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "revcraft_manage_medical_gas", "arguments": { "action": "list" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v_list["error"].is_null());

    let (st, v_deny) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "revcraft_manage_cleanroom", "arguments": { "action": "create", "name": "Deny", "room_area_m2": 30.0, "supply_airflow_m3_h": 3000.0, "exhaust_return_airflow_m3_h": 2700.0 } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_deny["result"]["isError"], true, "expected isError=true for viewer create: {v_deny}");
    assert!(v_deny.to_string().contains("FORBIDDEN"), "expected FORBIDDEN in viewer create: {v_deny}");

    // Editor create via MCP for all 3 tools
    let (st, mg_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "revcraft_manage_medical_gas", "arguments": {
                "action": "create", "name": "MCP-MG", "outlet_count": 12,
                "pipe_nominal_diameter_mm": 25.4, "zone_valve_box_installed": true, "master_area_alarms_installed": true
            } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(mg_res["error"].is_null(), "mg_res: {mg_res}");

    let (st, cr_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "revcraft_manage_cleanroom", "arguments": {
                "action": "create", "name": "MCP-CR", "iso_class": 7, "room_area_m2": 50.0,
                "supply_airflow_m3_h": 6000.0, "exhaust_return_airflow_m3_h": 5400.0,
                "filter_grade": "H13", "ceiling_filter_coverage_pct": 20.0, "design_diff_pressure_pa": 15.0
            } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cr_res["error"].is_null(), "cr_res: {cr_res}");

    let (st, fh_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "revcraft_manage_fume_hood", "arguments": {
                "action": "create", "name": "MCP-FH", "exhaust_airflow_m3_h": 1215.0,
                "stack_discharge_velocity_m_s": 16.0, "face_velocity_alarm_installed": true
            } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fh_res["error"].is_null(), "fh_res: {fh_res}");
}

#[tokio::test]
async fn phase87_dos_caps_and_scene_reset() {
    let (base, _dir, editor, _) = make_test_app().await;

    for i in 0..512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/healthcare/fume-hood",
            Some(&editor),
            Some(json!({
                "name": format!("FH-{i}"),
                "exhaust_airflow_m3_h": 1215.0,
                "stack_discharge_velocity_m_s": 16.0,
                "face_velocity_alarm_installed": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/healthcare/fume-hood",
        Some(&editor),
        Some(json!({ "name": "FH-Overflow", "exhaust_airflow_m3_h": 1215.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = send_json(&base, "GET", "/api/studio/healthcare/fume-hood", Some(&editor), None).await;
    assert_eq!(list["count"], 0);
}
