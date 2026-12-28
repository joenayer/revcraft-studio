//! Phase 83 TDD Suite — Revit Commissioning, Handover & Facilities FM (`249 -> 252` MCP tools).
//!
//! Covers:
//! 1. Functional Performance Testing & Cx (`CX`, `/api/studio/fm/commissioning`, MCP `#250 revcraft_manage_commissioning_tests`)
//! 2. COBie Asset Handover & O&M Schedules (`OM`, `/api/studio/fm/cobie-handover`, MCP `#251 revcraft_manage_cobie_handover`)
//! 3. Preventive Maintenance & Lifecycle Replacement (`PM`, `/api/studio/fm/preventive-maintenance`, MCP `#252 revcraft_manage_preventive_maintenance`)
//! 4. MCP 252-tool parity, RBAC (Viewer read-only / Editor mutate), strict JSON error contracts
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
    let store = SqliteWorkshareStore::open(dir.path().join("phase83.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase83-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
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
            "id": 83,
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
async fn phase83_commissioning_fpt_ashrae_deficiencies_and_undo_redo() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. Compliant ASHRAE Guideline 0 / 1.1 FPT: AHU-01 Supply Air Temp 13.0 C +/- 0.5 C,
    // measured 13.3 C (deviation 0.3 C <= 0.5 C), 20 min stabilization >= 15 min, 0 deficiencies, CxA witnessed.
    let (status, created) = http_req(
        &base,
        "POST",
        "/api/studio/fm/commissioning",
        &editor,
        Some(json!({
            "name": "CX-AHU01-SAT-FPT",
            "system_discipline": "hvac",
            "test_stage": "functional_performance",
            "equipment_tag": "AHU-01",
            "test_parameter": "Supply Air Temp (C)",
            "setpoint_value": 13.0,
            "measured_value": 13.3,
            "tolerance_abs": 0.5,
            "stabilization_min": 20.0,
            "min_stabilization_min": 15.0,
            "open_deficiencies": 0,
            "critical_deficiencies": 0,
            "witnessed_by_cxa": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create cx failed: {created}");
    let cx = &created["commissioning_test"];
    assert_eq!(cx["id"], 1);
    assert!((cx["deviation_abs"].as_f64().unwrap() - 0.3).abs() < 1e-4);
    assert_eq!(cx["tolerance_ok"], true);
    assert_eq!(cx["stabilization_ok"], true);
    assert_eq!(cx["deficiency_ok"], true);
    assert_eq!(cx["witness_ok"], true);
    assert_eq!(cx["test_status"], "passed");
    assert_eq!(cx["code_compliant"], true);

    // 2. Non-compliant FPT failing setpoint tolerance, stabilization, deficiencies, and CxA witness
    let (status2, fail_resp) = http_req(
        &base,
        "POST",
        "/api/studio/fm/commissioning",
        &editor,
        Some(json!({
            "name": "CX-CH01-DeltaT-Fail",
            "system_discipline": "hvac",
            "test_stage": "integrated_systems",
            "equipment_tag": "CH-01",
            "test_parameter": "Chilled Water Delta-T (K)",
            "setpoint_value": 6.0,
            "measured_value": 4.2,
            "tolerance_abs": 0.5,
            "stabilization_min": 5.0,
            "min_stabilization_min": 15.0,
            "open_deficiencies": 2,
            "critical_deficiencies": 1,
            "witnessed_by_cxa": false,
            "locked": true
        })),
    )
    .await;
    assert_eq!(status2, StatusCode::CREATED);
    let cx2 = &fail_resp["commissioning_test"];
    assert_eq!(cx2["tolerance_ok"], false);
    assert_eq!(cx2["stabilization_ok"], false);
    assert_eq!(cx2["deficiency_ok"], false);
    assert_eq!(cx2["witness_ok"], false);
    assert_eq!(cx2["test_status"], "failed");
    assert_eq!(cx2["code_compliant"], false);
    assert!(cx2["warnings"].as_array().unwrap().len() >= 4);

    // 3. Conditional pass: in-tolerance & stabilized, 0 critical deficiencies, 1 minor open deficiency
    let (status3, cond_resp) = http_req(
        &base,
        "POST",
        "/api/studio/fm/commissioning",
        &editor,
        Some(json!({
            "name": "CX-ATS01-Minor",
            "system_discipline": "electrical",
            "test_stage": "functional_performance",
            "equipment_tag": "ATS-01",
            "test_parameter": "Transfer Time (s)",
            "setpoint_value": 8.0,
            "measured_value": 8.4,
            "tolerance_abs": 1.0,
            "stabilization_min": 15.0,
            "min_stabilization_min": 15.0,
            "open_deficiencies": 1,
            "critical_deficiencies": 0,
            "witnessed_by_cxa": true
        })),
    )
    .await;
    assert_eq!(status3, StatusCode::CREATED);
    assert_eq!(cond_resp["commissioning_test"]["test_status"], "conditional");
    assert_eq!(cond_resp["commissioning_test"]["code_compliant"], false);

    // 4. Reject invalid critical_deficiencies > open_deficiencies
    let (bad_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/commissioning",
        &editor,
        Some(json!({
            "name": "CX-Bad-Def",
            "system_discipline": "hvac",
            "equipment_tag": "AHU-02",
            "test_parameter": "Static Pressure (Pa)",
            "setpoint_value": 250.0,
            "measured_value": 250.0,
            "tolerance_abs": 10.0,
            "open_deficiencies": 1,
            "critical_deficiencies": 2
        })),
    )
    .await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);

    // 5. Locked delete returns 409 CONFLICT
    let (del_locked, _) = http_req(&base, "DELETE", "/api/studio/fm/commissioning/2", &editor, None).await;
    assert_eq!(del_locked, StatusCode::CONFLICT);

    // 6. Viewer can list (200) but cannot create (403)
    let (list_st, list_body) = http_req(&base, "GET", "/api/studio/fm/commissioning", &viewer, None).await;
    assert_eq!(list_st, StatusCode::OK);
    assert_eq!(list_body["count"], 3);
    let (v_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/commissioning",
        &viewer,
        Some(json!({
            "name": "CX-Denied",
            "system_discipline": "hvac",
            "equipment_tag": "AHU-03",
            "test_parameter": "Flow (L/s)",
            "setpoint_value": 1000.0,
            "measured_value": 1000.0,
            "tolerance_abs": 50.0
        })),
    )
    .await;
    assert_eq!(v_post, StatusCode::FORBIDDEN);

    // 7. Undo/Redo round-trip
    let (undo_st, _) = http_req(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(undo_st, StatusCode::OK);
    let (_, after_undo) = http_req(&base, "GET", "/api/studio/fm/commissioning", &editor, None).await;
    assert_eq!(after_undo["count"], 2);
    let (redo_st, _) = http_req(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(redo_st, StatusCode::OK);
    let (_, after_redo) = http_req(&base, "GET", "/api/studio/fm/commissioning", &editor, None).await;
    assert_eq!(after_redo["count"], 3);
}

#[tokio::test]
async fn phase83_cobie_asset_handover_and_om_completeness() {
    let (_dir, base, _admin, editor, _viewer) = spawn_test_server().await;

    // 1. Fully ready COBie 2.4 handover record
    let (st1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/fm/cobie-handover",
        &editor,
        Some(json!({
            "name": "OM-HVAC-AHU-Package",
            "asset_category": "hvac_equipment",
            "cobie_space": "MER-Roof-01",
            "cobie_type_name": "AHU-25000CFM-VAV",
            "component_count": 8,
            "serial_tagged_count": 8,
            "barcode_tagged_count": 8,
            "warranty_parts_months": 24,
            "warranty_labor_months": 12,
            "spare_parts_listed": 4,
            "min_spare_parts_required": 2,
            "om_manual_attached": true,
            "training_completed": true,
            "cobie_sheets_populated": 10
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "create cobie failed: {r1}");
    let rec1 = &r1["cobie_handover"];
    assert!((rec1["overall_completeness_pct"].as_f64().unwrap() - 100.0).abs() < 1e-4);
    assert_eq!(rec1["asset_tagging_ok"], true);
    assert_eq!(rec1["warranty_ok"], true);
    assert_eq!(rec1["spares_ok"], true);
    assert_eq!(rec1["om_docs_ok"], true);
    assert_eq!(rec1["cobie_schema_ok"], true);
    assert_eq!(rec1["handover_ready"], true);
    assert_eq!(rec1["code_compliant"], true);

    // 2. Incomplete COBie package failing all 5 handover gates
    let (st2, r2) = http_req(
        &base,
        "POST",
        "/api/studio/fm/cobie-handover",
        &editor,
        Some(json!({
            "name": "OM-Switchgear-Incomplete",
            "asset_category": "electrical_switchgear",
            "cobie_space": "ELEC-B1-02",
            "cobie_type_name": "MV-SWGR-15kV",
            "component_count": 10,
            "serial_tagged_count": 6,
            "barcode_tagged_count": 5,
            "warranty_parts_months": 6,
            "warranty_labor_months": 6,
            "spare_parts_listed": 0,
            "min_spare_parts_required": 3,
            "om_manual_attached": false,
            "training_completed": false,
            "cobie_sheets_populated": 7
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let rec2 = &r2["cobie_handover"];
    assert_eq!(rec2["asset_tagging_ok"], false);
    assert_eq!(rec2["warranty_ok"], false);
    assert_eq!(rec2["spares_ok"], false);
    assert_eq!(rec2["om_docs_ok"], false);
    assert_eq!(rec2["cobie_schema_ok"], false);
    assert_eq!(rec2["handover_ready"], false);
    assert_eq!(rec2["code_compliant"], false);
    assert!(rec2["overall_completeness_pct"].as_f64().unwrap() < 40.0);
    assert!(rec2["warnings"].as_array().unwrap().len() >= 5);

    // 3. Reject serial_tagged_count > component_count
    let (bad_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/cobie-handover",
        &editor,
        Some(json!({
            "name": "OM-Bad-Count",
            "asset_category": "plumbing_pumps",
            "cobie_space": "PUMP-B1",
            "cobie_type_name": "Domestic-Booster",
            "component_count": 4,
            "serial_tagged_count": 5,
            "barcode_tagged_count": 4
        })),
    )
    .await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);

    // 4. Reject unknown field (deny_unknown_fields)
    let (unk_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/cobie-handover",
        &editor,
        Some(json!({
            "name": "OM-Unk",
            "asset_category": "plumbing_pumps",
            "cobie_space": "PUMP-B1",
            "cobie_type_name": "Domestic-Booster",
            "component_count": 4,
            "serial_tagged_count": 4,
            "barcode_tagged_count": 4,
            "unexpected_field": 123
        })),
    )
    .await;
    assert!(unk_st == StatusCode::BAD_REQUEST || unk_st == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase83_preventive_maintenance_ashrae_rul_and_reserve() {
    let (_dir, base, _admin, editor, _viewer) = spawn_test_server().await;

    // 1. Compliant centrifugal chiller (ASHRAE default service life = 23 yr), age 8 yr -> RUL = 15 yr,
    // replacement $300,000 -> required annual reserve = $20,000/yr, funded $22,000/yr, PM 90 d <= 90 d, 96% >= 90%, CI 85 >= 50.
    let (st1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/fm/preventive-maintenance",
        &editor,
        Some(json!({
            "name": "PM-CH01-Centrifugal",
            "equipment_class": "chiller_centrifugal",
            "criticality": "mission_critical",
            "current_age_yr": 8.0,
            "pm_interval_days": 90,
            "pm_compliance_pct": 96.0,
            "replacement_cost_usd": 300_000.0,
            "annual_reserve_funded_usd": 22_000.0,
            "condition_index": 85.0
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "create pm failed: {r1}");
    let pm1 = &r1["preventive_maintenance"];
    assert!((pm1["expected_service_life_yr"].as_f64().unwrap() - 23.0).abs() < 1e-4);
    assert!((pm1["remaining_useful_life_yr"].as_f64().unwrap() - 15.0).abs() < 1e-4);
    assert!((pm1["required_annual_reserve_usd"].as_f64().unwrap() - 20_000.0).abs() < 1.0);
    assert_eq!(pm1["pm_interval_ok"], true);
    assert_eq!(pm1["pm_compliance_ok"], true);
    assert_eq!(pm1["rul_ok"], true);
    assert_eq!(pm1["condition_ok"], true);
    assert_eq!(pm1["reserve_funded_ok"], true);
    assert_eq!(pm1["code_compliant"], true);

    // 2. End-of-life rooftop AHU (default 15 yr, age 14.5 yr -> RUL 0.5 yr < 2.0 yr),
    // overdue PM interval 240 d > 180 d, low compliance 72% < 90%, poor condition 38 < 50, underfunded reserve.
    let (st2, r2) = http_req(
        &base,
        "POST",
        "/api/studio/fm/preventive-maintenance",
        &editor,
        Some(json!({
            "name": "PM-RTU04-EndOfLife",
            "equipment_class": "ahu_rooftop",
            "criticality": "essential",
            "current_age_yr": 14.5,
            "pm_interval_days": 240,
            "pm_compliance_pct": 72.0,
            "replacement_cost_usd": 120_000.0,
            "annual_reserve_funded_usd": 15_000.0,
            "condition_index": 38.0
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let pm2 = &r2["preventive_maintenance"];
    assert!((pm2["remaining_useful_life_yr"].as_f64().unwrap() - 0.5).abs() < 1e-4);
    assert!((pm2["required_annual_reserve_usd"].as_f64().unwrap() - 120_000.0).abs() < 1.0);
    assert_eq!(pm2["pm_interval_ok"], false);
    assert_eq!(pm2["pm_compliance_ok"], false);
    assert_eq!(pm2["rul_ok"], false);
    assert_eq!(pm2["condition_ok"], false);
    assert_eq!(pm2["reserve_funded_ok"], false);
    assert_eq!(pm2["code_compliant"], false);
    assert!(pm2["warnings"].as_array().unwrap().len() >= 5);

    // 3. Delete unlocked PM plan & verify accumulated reserve + NFPA 110 30-day emergency_generator interval
    let (st_gen, r_gen) = http_req(
        &base,
        "POST",
        "/api/studio/fm/preventive-maintenance",
        &editor,
        Some(json!({
            "name": "PM-GEN01-NFPA110",
            "equipment_class": "emergency_generator",
            "criticality": "mission_critical",
            "current_age_yr": 20.0,
            "pm_interval_days": 60,
            "pm_compliance_pct": 95.0,
            "replacement_cost_usd": 200_000.0,
            "accumulated_reserve_usd": 200_000.0,
            "annual_reserve_funded_usd": 0.0,
            "condition_index": 80.0
        })),
    )
    .await;
    assert_eq!(st_gen, StatusCode::CREATED);
    let gen_pm = &r_gen["preventive_maintenance"];
    assert_eq!(gen_pm["max_recommended_pm_interval_days"], 30, "NFPA 110 generator max interval must be 30 d");
    assert_eq!(gen_pm["pm_interval_ok"], false);
    assert!((gen_pm["unfunded_replacement_usd"].as_f64().unwrap() - 0.0).abs() < 1e-4);
    assert!((gen_pm["required_annual_reserve_usd"].as_f64().unwrap() - 0.0).abs() < 1e-4);
    assert!((gen_pm["reserve_funding_ratio_pct"].as_f64().unwrap() - 100.0).abs() < 1e-4);
    assert_eq!(gen_pm["reserve_funded_ok"], true);

    let (del_st, _) = http_req(&base, "DELETE", "/api/studio/fm/preventive-maintenance/1", &editor, None).await;
    assert_eq!(del_st, StatusCode::OK);
    let (del_404, _) = http_req(&base, "DELETE", "/api/studio/fm/preventive-maintenance/9999", &editor, None).await;
    assert_eq!(del_404, StatusCode::NOT_FOUND);
    let (_, list_after) = http_req(&base, "GET", "/api/studio/fm/preventive-maintenance", &editor, None).await;
    assert_eq!(list_after["count"], 2);
}

#[tokio::test]
async fn phase83_mcp_252_tool_parity_and_rbac_contracts() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. tools/list returns exact 252 MCP tools including all 3 Phase 83 tools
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
    assert_eq!(tools.len(), 276, "expected 276 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_commissioning_tests", "revcraft_manage_cobie_handover", "revcraft_manage_preventive_maintenance"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // 2. Editor creates via all 3 MCP tools
    let (st_cx, r_cx) = call_mcp(
        &base,
        &editor,
        "revcraft_manage_commissioning_tests",
        json!({
            "action": "create",
            "name": "CX-MCP-01",
            "system_discipline": "hvac",
            "equipment_tag": "VAV-101",
            "test_parameter": "Airflow (L/s)",
            "setpoint_value": 400.0,
            "measured_value": 410.0,
            "tolerance_abs": 20.0
        }),
    )
    .await;
    assert_eq!(st_cx, StatusCode::OK);
    assert_eq!(r_cx["result"]["isError"], Value::Bool(false), "cx mcp err: {r_cx}");

    let (st_om, r_om) = call_mcp(
        &base,
        &editor,
        "revcraft_manage_cobie_handover",
        json!({
            "action": "create",
            "name": "OM-MCP-01",
            "asset_category": "fire_protection",
            "cobie_space": "RISER-01",
            "cobie_type_name": "FirePump-1500GPM",
            "component_count": 2,
            "serial_tagged_count": 2,
            "barcode_tagged_count": 2,
            "spare_parts_listed": 2
        }),
    )
    .await;
    assert_eq!(st_om, StatusCode::OK);
    assert_eq!(r_om["result"]["isError"], Value::Bool(false), "om mcp err: {r_om}");

    let (st_pm, r_pm) = call_mcp(
        &base,
        &editor,
        "revcraft_manage_preventive_maintenance",
        json!({
            "action": "create",
            "name": "PM-MCP-01",
            "equipment_class": "emergency_generator",
            "criticality": "mission_critical",
            "current_age_yr": 5.0,
            "pm_interval_days": 30,
            "replacement_cost_usd": 200_000.0,
            "annual_reserve_funded_usd": 12_000.0
        }),
    )
    .await;
    assert_eq!(st_pm, StatusCode::OK);
    assert_eq!(r_pm["result"]["isError"], Value::Bool(false), "pm mcp err: {r_pm}");

    // 3. Viewer can list via MCP (allowed), cannot create or delete via MCP (isError: true)
    for (tool, create_args, del_args) in [
        (
            "revcraft_manage_commissioning_tests",
            json!({
                "action": "create", "name": "CX-V", "system_discipline": "hvac",
                "equipment_tag": "VAV-1", "test_parameter": "T", "setpoint_value": 20.0, "measured_value": 20.0, "tolerance_abs": 1.0
            }),
            json!({ "action": "delete", "test_id": 1 }),
        ),
        (
            "revcraft_manage_cobie_handover",
            json!({
                "action": "create", "name": "OM-V", "asset_category": "hvac_equipment",
                "cobie_space": "MER-1", "cobie_type_name": "AHU-1", "component_count": 1
            }),
            json!({ "action": "delete", "handover_id": 1 }),
        ),
        (
            "revcraft_manage_preventive_maintenance",
            json!({
                "action": "create", "name": "PM-V", "equipment_class": "boiler_steel",
                "current_age_yr": 5.0, "pm_interval_days": 90, "replacement_cost_usd": 50_000.0, "annual_reserve_funded_usd": 3_000.0
            }),
            json!({ "action": "delete", "pm_id": 1 }),
        ),
    ] {
        let (_, list_r) = call_mcp(&base, &viewer, tool, json!({ "action": "list" })).await;
        assert_eq!(list_r["result"]["isError"], Value::Bool(false), "viewer list failed on {tool}: {list_r}");
        let (_, deny_create) = call_mcp(&base, &viewer, tool, create_args).await;
        assert_eq!(deny_create["result"]["isError"], Value::Bool(true), "viewer create should fail on {tool}");
        let (_, deny_del) = call_mcp(&base, &viewer, tool, del_args.clone()).await;
        assert_eq!(deny_del["result"]["isError"], Value::Bool(true), "viewer delete should fail on {tool}");
        // Editor delete succeeds via MCP
        let (_, ed_del) = call_mcp(&base, &editor, tool, del_args).await;
        assert_eq!(ed_del["result"]["isError"], Value::Bool(false), "editor delete failed on {tool}: {ed_del}");
        // Missing ID on delete returns isError: true
        let (_, miss_del) = call_mcp(&base, &editor, tool, json!({ "action": "delete" })).await;
        assert_eq!(miss_del["result"]["isError"], Value::Bool(true), "missing id delete should fail on {tool}");
    }

    // 4. HTTP Viewer RBAC on OM and PM (403 on POST and DELETE)
    let (v_om_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/cobie-handover",
        &viewer,
        Some(json!({
            "name": "OM-Denied", "asset_category": "hvac_equipment", "cobie_space": "MER-1",
            "cobie_type_name": "AHU-1", "component_count": 1, "serial_tagged_count": 1, "barcode_tagged_count": 1
        })),
    )
    .await;
    assert_eq!(v_om_post, StatusCode::FORBIDDEN);
    let (v_om_del, _) = http_req(&base, "DELETE", "/api/studio/fm/cobie-handover/1", &viewer, None).await;
    assert_eq!(v_om_del, StatusCode::FORBIDDEN);

    let (v_pm_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/preventive-maintenance",
        &viewer,
        Some(json!({
            "name": "PM-Denied", "equipment_class": "boiler_steel", "current_age_yr": 5.0,
            "pm_interval_days": 90, "replacement_cost_usd": 50_000.0, "annual_reserve_funded_usd": 3_000.0
        })),
    )
    .await;
    assert_eq!(v_pm_post, StatusCode::FORBIDDEN);
    let (v_pm_del, _) = http_req(&base, "DELETE", "/api/studio/fm/preventive-maintenance/1", &viewer, None).await;
    assert_eq!(v_pm_del, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn phase83_dos_caps_and_scene_reset() {
    let (_dir, base, admin, editor, _viewer) = spawn_test_server().await;

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/fm/commissioning",
            &editor,
            Some(json!({
                "name": format!("CX-Cap-{i}"),
                "system_discipline": "hvac",
                "equipment_tag": format!("VAV-{i}"),
                "test_parameter": "Temp (C)",
                "setpoint_value": 21.0,
                "measured_value": 21.0,
                "tolerance_abs": 0.5
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "failed at index {i}");
    }
    let (cap_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/fm/commissioning",
        &editor,
        Some(json!({
            "name": "CX-Cap-Overflow",
            "system_discipline": "hvac",
            "equipment_tag": "VAV-513",
            "test_parameter": "Temp (C)",
            "setpoint_value": 21.0,
            "measured_value": 21.0,
            "tolerance_abs": 0.5
        })),
    )
    .await;
    assert_eq!(cap_st, StatusCode::BAD_REQUEST, "513th commissioning test must hit 512 DoS cap");

    // Scene reset clears all Phase 83 catalogs
    let (reset_st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &admin, None).await;
    assert_eq!(reset_st, StatusCode::OK);
    let (_, after_reset) = http_req(&base, "GET", "/api/studio/fm/commissioning", &editor, None).await;
    assert_eq!(after_reset["count"], 0);
}
