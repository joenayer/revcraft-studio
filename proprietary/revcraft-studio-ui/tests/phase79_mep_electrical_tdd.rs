//! Phase 79: Revit MEP Electrical Systems Suite (EP/LT/CT) — Strict RED->GREEN TDD.
//!
//! Covers:
//! 1. Panelboards & Distribution (`EP`, `/api/studio/mep/panels`, MCP `#238 revcraft_manage_panels`)
//! 2. Lighting Fixtures & Circuits (`LT`, `/api/studio/mep/lighting`, MCP `#239 revcraft_manage_lighting`)
//! 3. Conduits & Cable Trays (`CT`, `/api/studio/mep/conduits`, MCP `#240 revcraft_manage_conduits`)
//! 4. NEC 220 demand factors & 3-phase load balancing, IES lumen-method & ASHRAE 90.1 LPD checks,
//!    NEC Chapter 9 fill ratios & voltage drop <= 3%/5% checks, locked-host cascade guards (409),
//!    atomic Undo/Redo, RBAC, 512 DoS caps, scene reset, and MCP 240-tool parity.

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

async fn spawn_test_server() -> (TempDir, String, String, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase79.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase79-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("alice", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("viewer-user", 3600, now, None).expect("viewer");
    let reviewer_tok = auth.issue_jwt("reviewer-user", 3600, now, None).expect("reviewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).expect("set alice");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-user", Role::Viewer, now).expect("set viewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "reviewer-user", Role::Reviewer, now)
        .expect("set reviewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, format!("http://{addr}"), editor_tok, viewer_tok, reviewer_tok, admin_tok)
}

async fn http_req(base: &str, method: &str, path: &str, token: &str, body: Option<String>) -> (StatusCode, Value) {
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
        Full::new(Bytes::from(b))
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

async fn mcp_call(base: &str, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    http_req(base, "POST", "/api/studio/mcp", token, Some(payload.to_string())).await
}

#[tokio::test]
async fn phase79_panels_crud_nec220_balance_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, admin_tok) = spawn_test_server().await;

    let (st, body) = http_req(&base, "GET", "/api/studio/mep/panels", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["total_panels"], 0);

    // 1. Compliant 3-phase 208V office panelboard (balanced loads, NEC 220 demand)
    let valid_office = json!({
        "name": "LP-1A",
        "system_voltage_v": 208.0,
        "phases": 3,
        "main_breaker_a": 225.0,
        "aic_rating_ka": 22.0,
        "available_fault_ka": 14.5,
        "phase_a_kva": 18.0,
        "phase_b_kva": 17.0,
        "phase_c_kva": 19.0,
        "occupancy_kind": "office",
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/panels", &viewer_tok, Some(valid_office.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/panels", &reviewer_tok, Some(valid_office.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(valid_office.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create panel failed: {created}");
    let p1 = &created["panel"];
    let p1_id = p1["id"].as_u64().unwrap();
    // Connected = 54 kVA; office demand = 10 + (54 - 10) * 0.5 = 32.0 kVA
    assert!((p1["connected_load_kva"].as_f64().unwrap() - 54.0).abs() < 1e-6);
    assert!((p1["demand_load_kva"].as_f64().unwrap() - 32.0).abs() < 1e-6);
    assert!(p1["demand_current_a"].as_f64().unwrap() > 80.0 && p1["demand_current_a"].as_f64().unwrap() < 95.0);
    assert!(p1["breaker_utilization"].as_f64().unwrap() < 0.80);
    assert!(p1["phase_imbalance_pct"].as_f64().unwrap() < 10.0);
    assert_eq!(p1["aic_compliant"], true);
    assert_eq!(p1["panel_compliant"], true);

    // 2. Single-phase residential panel (NEC Table 220.42: first 3kVA @ 100%, next 117 @ 35%)
    let res_panel = json!({
        "name": "RP-101",
        "system_voltage_v": 240.0,
        "phases": 1,
        "main_breaker_a": 200.0,
        "aic_rating_ka": 10.0,
        "available_fault_ka": 6.5,
        "phase_a_kva": 12.0,
        "phase_b_kva": 11.0,
        "phase_c_kva": 0.0,
        "occupancy_kind": "residential",
        "locked": false
    });
    let (st, created_res) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(res_panel.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create residential panel failed: {created_res}");
    // Connected = 23 kVA; residential demand = 3 + (23 - 3) * 0.35 = 10.0 kVA
    assert!((created_res["panel"]["demand_load_kva"].as_f64().unwrap() - 10.0).abs() < 1e-6);
    assert_eq!(created_res["panel"]["panel_compliant"], true);

    // 3. Non-compliant panel: severe phase imbalance (>20%) + AIC failure
    let bad_panel = json!({
        "name": "LP-BAD",
        "system_voltage_v": 208.0,
        "phases": 3,
        "main_breaker_a": 100.0,
        "aic_rating_ka": 10.0,
        "available_fault_ka": 18.0,
        "phase_a_kva": 24.0,
        "phase_b_kva": 4.0,
        "phase_c_kva": 2.0,
        "occupancy_kind": "industrial",
        "locked": true
    });
    let (st, created_bad) = http_req(&base, "POST", "/api/studio/mep/panels", &admin_tok, Some(bad_panel.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let bad_id = created_bad["panel"]["id"].as_u64().unwrap();
    assert!(created_bad["panel"]["phase_imbalance_pct"].as_f64().unwrap() > 20.0);
    assert_eq!(created_bad["panel"]["aic_compliant"], false);
    assert_eq!(created_bad["panel"]["panel_compliant"], false);

    // 4. Validation rejections: 1-phase with phase_c_kva > 0, invalid phases, unknown field
    let bad_1ph = json!({
        "name": "Bad-1Ph",
        "system_voltage_v": 240.0,
        "phases": 1,
        "main_breaker_a": 100.0,
        "aic_rating_ka": 10.0,
        "available_fault_ka": 5.0,
        "phase_a_kva": 5.0,
        "phase_b_kva": 5.0,
        "phase_c_kva": 2.0,
        "occupancy_kind": "office"
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(bad_1ph.to_string())).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let bad_field = json!({
        "name": "Bad-Field",
        "system_voltage_v": 208.0,
        "phases": 3,
        "main_breaker_a": 100.0,
        "aic_rating_ka": 10.0,
        "available_fault_ka": 5.0,
        "phase_a_kva": 5.0,
        "phase_b_kva": 5.0,
        "phase_c_kva": 5.0,
        "occupancy_kind": "office",
        "unexpected": true
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(bad_field.to_string())).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 5. Locked panel delete blocked with 409; unlocked delete + Undo/Redo works
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/panels/{bad_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/panels/{p1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list_after) = http_req(&base, "GET", "/api/studio/mep/panels", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_after["total_panels"], 2);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list_undo) = http_req(&base, "GET", "/api/studio/mep/panels", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_undo["total_panels"], 3);

    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list_redo) = http_req(&base, "GET", "/api/studio/mep/panels", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_redo["total_panels"], 2);
}

#[tokio::test]
async fn phase79_lighting_cascade_locked_guard_ies_lpd_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, _admin_tok) = spawn_test_server().await;

    // Create host panel
    let panel_req = json!({
        "name": "LP-HOST",
        "system_voltage_v": 277.0,
        "phases": 3,
        "main_breaker_a": 225.0,
        "aic_rating_ka": 22.0,
        "available_fault_ka": 12.0,
        "phase_a_kva": 10.0,
        "phase_b_kva": 10.0,
        "phase_c_kva": 10.0,
        "occupancy_kind": "office",
        "locked": false
    });
    let (st, p_res) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(panel_req.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let host_panel_id = p_res["panel"]["id"].as_u64().unwrap();

    // 1. Compliant office lighting circuit hosted on LP-HOST
    // 16 fixtures * 4200 lm * 0.72 CU * 0.80 LLF / 100 m2 = 387.072 lux (>= 300)
    // 16 * 32 W / 100 m2 = 5.12 W/m2 (<= 7.97 ASHRAE 90.1-2022)
    // 512 W / 277 V = 1.848 A / 20 A = 0.0924 (<= 0.80)
    let valid_lt = json!({
        "name": "LT-Office-101",
        "space_type": "office",
        "host_panel_id": host_panel_id,
        "fixture_count": 16,
        "lumens_per_fixture": 4200.0,
        "watts_per_fixture": 32.0,
        "room_area_m2": 100.0,
        "coefficient_of_utilization": 0.72,
        "light_loss_factor": 0.80,
        "circuit_voltage_v": 277.0,
        "circuit_breaker_a": 20.0,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/lighting", &viewer_tok, Some(valid_lt.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/lighting", &reviewer_tok, Some(valid_lt.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created_lt) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(valid_lt.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create lighting failed: {created_lt}");
    let lt1 = &created_lt["lighting_circuit"];
    assert!((lt1["average_illuminance_lux"].as_f64().unwrap() - 387.072).abs() < 1e-2);
    assert!((lt1["lpd_w_m2"].as_f64().unwrap() - 5.12).abs() < 1e-4);
    assert_eq!(lt1["illuminance_compliant"], true);
    assert_eq!(lt1["lpd_compliant"], true);
    assert_eq!(lt1["lighting_compliant"], true);

    // 2b. Compliant retail lighting at 10.5 W/m2 (<= 11.30 W/m2 ASHRAE 90.1-2022 Table 9.6.1 Retail Sales Area)
    let ok_retail = json!({
        "name": "LT-Retail-Compliant",
        "space_type": "retail",
        "host_panel_id": null,
        "fixture_count": 21,
        "lumens_per_fixture": 4500.0,
        "watts_per_fixture": 50.0,
        "room_area_m2": 100.0,
        "coefficient_of_utilization": 0.72,
        "light_loss_factor": 0.80,
        "circuit_voltage_v": 277.0,
        "circuit_breaker_a": 20.0,
        "locked": false
    });
    let (st, res_ok_retail) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(ok_retail.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert!((res_ok_retail["lighting_circuit"]["max_lpd_w_m2"].as_f64().unwrap() - 11.30).abs() < 1e-4);
    assert_eq!(res_ok_retail["lighting_circuit"]["lpd_compliant"], true);
    assert_eq!(res_ok_retail["lighting_circuit"]["lighting_compliant"], true);

    // 2. Non-compliant high-LPD retail circuit (missing host_panel_id = None is allowed)
    let bad_lpd = json!({
        "name": "LT-Retail-Hot",
        "space_type": "retail",
        "host_panel_id": null,
        "fixture_count": 30,
        "lumens_per_fixture": 3500.0,
        "watts_per_fixture": 60.0,
        "room_area_m2": 100.0,
        "coefficient_of_utilization": 0.70,
        "light_loss_factor": 0.80,
        "circuit_voltage_v": 120.0,
        "circuit_breaker_a": 20.0,
        "locked": false
    });
    let (st, res_bad) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(bad_lpd.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(res_bad["lighting_circuit"]["lpd_compliant"], false);
    assert_eq!(res_bad["lighting_circuit"]["lighting_compliant"], false);

    // 3. Missing host_panel_id returns 404 NOT_FOUND
    let orphan_lt = json!({
        "name": "LT-Orphan",
        "space_type": "corridor",
        "host_panel_id": 99999,
        "fixture_count": 6,
        "lumens_per_fixture": 2000.0,
        "watts_per_fixture": 18.0,
        "room_area_m2": 50.0,
        "coefficient_of_utilization": 0.70,
        "light_loss_factor": 0.80,
        "circuit_voltage_v": 277.0,
        "circuit_breaker_a": 20.0,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(orphan_lt.to_string())).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 4. Add a locked lighting circuit on LP-HOST -> deleting LP-HOST must return 409 CONFLICT
    let locked_lt = json!({
        "name": "LT-Emergency-Locked",
        "space_type": "corridor",
        "host_panel_id": host_panel_id,
        "fixture_count": 8,
        "lumens_per_fixture": 2200.0,
        "watts_per_fixture": 15.0,
        "room_area_m2": 60.0,
        "coefficient_of_utilization": 0.70,
        "light_loss_factor": 0.80,
        "circuit_voltage_v": 277.0,
        "circuit_breaker_a": 20.0,
        "locked": true
    });
    let (st, locked_res) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(locked_lt.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_lt_id = locked_res["lighting_circuit"]["id"].as_u64().unwrap();

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/lighting/{locked_lt_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/panels/{host_panel_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 5. Create a second panel with an unlocked hosted lighting circuit -> cascade delete + atomic Undo/Redo
    let (st, p2_res) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(panel_req.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let p2_id = p2_res["panel"]["id"].as_u64().unwrap();

    let mut hosted_p2 = valid_lt.clone();
    hosted_p2["name"] = json!("LT-Cascade-Target");
    hosted_p2["host_panel_id"] = json!(p2_id);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(hosted_p2.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, del_p2) = http_req(&base, "DELETE", &format!("/api/studio/mep/panels/{p2_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK, "cascade delete panel failed: {del_p2}");
    assert_eq!(del_p2["pruned_lighting_circuits"], 1);

    // Undo restores both panel and its cascaded lighting circuit
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, lt_after_undo) = http_req(&base, "GET", "/api/studio/mep/lighting", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lt_after_undo["total_lighting_circuits"], 5);

    // Redo re-deletes both atomically
    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, lt_after_redo) = http_req(&base, "GET", "/api/studio/mep/lighting", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lt_after_redo["total_lighting_circuits"], 4);
}

#[tokio::test]
async fn phase79_conduits_crud_nec_ch9_fill_vdrop_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, _admin_tok) = spawn_test_server().await;

    // 1. Compliant 3-phase copper feeder in EMT (4 conductors -> 40% NEC Ch. 9 fill cap, <= 3% vdrop)
    let valid_emt = json!({
        "name": "CT-Feeder-01",
        "raceway_kind": "emt",
        "circuit_role": "feeder",
        "conductor_material": "copper",
        "phases": 3,
        "system_voltage_v": 480.0,
        "load_current_a": 120.0,
        "conductor_ampacity_a": 150.0,
        "length_m": 45.0,
        "conductor_count": 4,
        "conductor_area_mm2": 53.5,
        "conductor_outer_area_mm2": 85.0,
        "raceway_inner_area_mm2": 1316.0,
        "power_factor": 0.90,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/conduits", &viewer_tok, Some(valid_emt.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/conduits", &reviewer_tok, Some(valid_emt.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(valid_emt.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create conduit failed: {created}");
    let c1 = &created["conduit"];
    let c1_id = c1["id"].as_u64().unwrap();
    assert!((c1["max_fill_ratio_pct"].as_f64().unwrap() - 40.0).abs() < 1e-6);
    assert!((c1["max_voltage_drop_pct"].as_f64().unwrap() - 3.0).abs() < 1e-6);
    assert_eq!(c1["fill_compliant"], true);
    assert_eq!(c1["voltage_drop_compliant"], true);
    assert_eq!(c1["ampacity_compliant"], true);
    assert_eq!(c1["conduit_compliant"], true);

    // 2. NEC Ch. 9 Table 1: 2 conductors -> 31% max fill; 1 conductor -> 53%; cable_tray -> 50%
    let two_cond_overfill = json!({
        "name": "CT-2Cond-Overfill",
        "raceway_kind": "pvc_sch40",
        "circuit_role": "branch",
        "conductor_material": "copper",
        "phases": 1,
        "system_voltage_v": 120.0,
        "load_current_a": 15.0,
        "conductor_ampacity_a": 20.0,
        "length_m": 20.0,
        "conductor_count": 2,
        "conductor_area_mm2": 3.31,
        "conductor_outer_area_mm2": 100.0,
        "raceway_inner_area_mm2": 500.0,
        "power_factor": 0.95,
        "locked": false
    });
    let (st, res_2c) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(two_cond_overfill.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    // 2 * 100 / 500 = 40% > 31% NEC Ch. 9 Table 1 limit for 2 conductors
    assert!((res_2c["conduit"]["max_fill_ratio_pct"].as_f64().unwrap() - 31.0).abs() < 1e-6);
    assert_eq!(res_2c["conduit"]["fill_compliant"], false);
    assert_eq!(res_2c["conduit"]["conduit_compliant"], false);

    // 3. Combined circuit aluminum run in cable_tray (50% fill cap, 5% combined voltage-drop cap)
    let tray_combined = json!({
        "name": "CT-Tray-Al",
        "raceway_kind": "cable_tray",
        "circuit_role": "combined",
        "conductor_material": "aluminum",
        "phases": 3,
        "system_voltage_v": 208.0,
        "load_current_a": 100.0,
        "conductor_ampacity_a": 150.0,
        "length_m": 60.0,
        "conductor_count": 6,
        "conductor_area_mm2": 53.5,
        "conductor_outer_area_mm2": 90.0,
        "raceway_inner_area_mm2": 1200.0,
        "power_factor": 0.90,
        "locked": true
    });
    let (st, res_tray) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(tray_combined.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let tray_id = res_tray["conduit"]["id"].as_u64().unwrap();
    assert!((res_tray["conduit"]["max_fill_ratio_pct"].as_f64().unwrap() - 50.0).abs() < 1e-6);
    assert!((res_tray["conduit"]["max_voltage_drop_pct"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    assert_eq!(res_tray["conduit"]["fill_compliant"], true);
    assert_eq!(res_tray["conduit"]["voltage_drop_compliant"], true);
    assert_eq!(res_tray["conduit"]["conduit_compliant"], true);

    // 3b. NEC 310.15(C)(1) bundling derate: 10 conductors -> 50% adjustment factor -> 150A * 0.50 = 75A < 90A load -> fails ampacity_compliant
    let bundled_derate = json!({
        "name": "CT-Bundled-Derate",
        "raceway_kind": "emt",
        "circuit_role": "feeder",
        "conductor_material": "copper",
        "phases": 3,
        "system_voltage_v": 480.0,
        "load_current_a": 90.0,
        "conductor_ampacity_a": 150.0,
        "length_m": 30.0,
        "conductor_count": 10,
        "conductor_area_mm2": 53.5,
        "conductor_outer_area_mm2": 85.0,
        "raceway_inner_area_mm2": 3000.0,
        "power_factor": 0.85,
        "locked": false
    });
    let (st, res_bundle) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(bundled_derate.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert!((res_bundle["conduit"]["ampacity_adjustment_factor"].as_f64().unwrap() - 0.50).abs() < 1e-6);
    assert!((res_bundle["conduit"]["adjusted_ampacity_a"].as_f64().unwrap() - 75.0).abs() < 1e-6);
    assert!(res_bundle["conduit"]["reactance_ohm"].as_f64().unwrap() > 0.0);
    assert_eq!(res_bundle["conduit"]["ampacity_compliant"], false);
    assert_eq!(res_bundle["conduit"]["conduit_compliant"], false);

    // 4. Validation: conductor_outer_area_mm2 < conductor_area_mm2 rejected with 400
    let mut bad_area = valid_emt.clone();
    bad_area["conductor_outer_area_mm2"] = json!(20.0);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(bad_area.to_string())).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Locked conduit blocked 409; unlocked delete + Undo/Redo works
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/conduits/{tray_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/conduits/{c1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list_undo) = http_req(&base, "GET", "/api/studio/mep/conduits", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_undo["total_conduits"], 4);
}

#[tokio::test]
async fn phase79_mcp_240_tools_parity_rbac_and_error_contracts() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    let (st, tools_resp) = mcp_call(&base, &viewer_tok, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = tools_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 351, "expected 303 MCP tools in Phase 79, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_panels"));
    assert!(names.contains(&"revcraft_manage_lighting"));
    assert!(names.contains(&"revcraft_manage_conduits"));

    // MCP create panel
    let (st, p_mcp) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_panels",
            "arguments": {
                "action": "create",
                "name": "MCP-LP-1",
                "system_voltage_v": 208.0,
                "phases": 3,
                "main_breaker_a": 225.0,
                "aic_rating_ka": 22.0,
                "available_fault_ka": 10.0,
                "phase_a_kva": 12.0,
                "phase_b_kva": 12.0,
                "phase_c_kva": 12.0,
                "occupancy_kind": "office"
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(p_mcp["result"]["isError"], json!(true), "mcp create panel failed: {p_mcp}");
    let panel_id = p_mcp["result"]["structuredContent"]["panel"]["id"].as_u64().unwrap();

    // MCP create lighting hosted on panel
    let (st, lt_mcp) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_lighting",
            "arguments": {
                "action": "create",
                "name": "MCP-LT-1",
                "space_type": "office",
                "host_panel_id": panel_id,
                "fixture_count": 14,
                "lumens_per_fixture": 4000.0,
                "watts_per_fixture": 30.0,
                "room_area_m2": 90.0
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(lt_mcp["result"]["isError"], json!(true), "mcp create lighting failed: {lt_mcp}");
    let lighting_id = lt_mcp["result"]["structuredContent"]["lighting_circuit"]["id"].as_u64().unwrap();

    // MCP create conduit
    let (st, ct_mcp) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_conduits",
            "arguments": {
                "action": "create",
                "name": "MCP-CT-1",
                "raceway_kind": "emt",
                "circuit_role": "branch",
                "conductor_material": "copper",
                "phases": 1,
                "system_voltage_v": 120.0,
                "load_current_a": 12.0,
                "conductor_ampacity_a": 20.0,
                "length_m": 18.0,
                "conductor_count": 3,
                "conductor_area_mm2": 3.31,
                "conductor_outer_area_mm2": 8.6,
                "raceway_inner_area_mm2": 196.0
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(ct_mcp["result"]["isError"], json!(true), "mcp create conduit failed: {ct_mcp}");
    let conduit_id = ct_mcp["result"]["structuredContent"]["conduit"]["id"].as_u64().unwrap();

    // Viewer RBAC error on MCP write
    let (st, v_err) = mcp_call(
        &base,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_panels",
            "arguments": { "action": "delete", "panel_id": panel_id }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_err["result"]["isError"], json!(true));

    // Invalid action error
    let (st, bad_act) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_conduits",
            "arguments": { "action": "explode" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_act["result"]["isError"], json!(true));

    // Delete via MCP
    let (st, del_lt) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_lighting", "arguments": { "action": "delete", "lighting_id": lighting_id } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(del_lt["result"]["isError"], json!(true));

    let (st, del_p) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_panels", "arguments": { "action": "delete", "panel_id": panel_id } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(del_p["result"]["isError"], json!(true));

    let (st, del_ct) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_conduits", "arguments": { "action": "delete", "conduit_id": conduit_id } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(del_ct["result"]["isError"], json!(true));
}

#[tokio::test]
async fn phase79_dos_caps_and_scene_reset() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    let panel_body = json!({
        "name": "Cap-Panel",
        "system_voltage_v": 208.0,
        "phases": 3,
        "main_breaker_a": 225.0,
        "aic_rating_ka": 22.0,
        "available_fault_ka": 10.0,
        "phase_a_kva": 10.0,
        "phase_b_kva": 10.0,
        "phase_c_kva": 10.0,
        "occupancy_kind": "office"
    })
    .to_string();
    for _ in 0..512 {
        let (st, _) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(panel_body.clone())).await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/panels", &editor_tok, Some(panel_body)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let lt_body = json!({
        "name": "Cap-LT",
        "space_type": "office",
        "fixture_count": 10,
        "lumens_per_fixture": 4000.0,
        "watts_per_fixture": 30.0,
        "room_area_m2": 80.0
    })
    .to_string();
    for _ in 0..512 {
        let (st, _) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(lt_body.clone())).await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/lighting", &editor_tok, Some(lt_body)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let ct_body = json!({
        "name": "Cap-CT",
        "raceway_kind": "emt",
        "circuit_role": "branch",
        "conductor_material": "copper",
        "phases": 1,
        "system_voltage_v": 120.0,
        "load_current_a": 12.0,
        "conductor_ampacity_a": 20.0,
        "length_m": 15.0,
        "conductor_count": 3,
        "conductor_area_mm2": 3.31,
        "conductor_outer_area_mm2": 8.6,
        "raceway_inner_area_mm2": 196.0
    })
    .to_string();
    for _ in 0..512 {
        let (st, _) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(ct_body.clone())).await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/conduits", &editor_tok, Some(ct_body)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Scene reset clears all Phase 79 collections
    let (st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);

    let (st, p) = http_req(&base, "GET", "/api/studio/mep/panels", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["total_panels"], 0);
    let (st, l) = http_req(&base, "GET", "/api/studio/mep/lighting", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(l["total_lighting_circuits"], 0);
    let (st, c) = http_req(&base, "GET", "/api/studio/mep/conduits", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c["total_conduits"], 0);
}
