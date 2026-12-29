//! Phase 77: Revit MEP Mechanical / HVAC Systems Suite (DT/AT/ME) — Strict RED->GREEN TDD.
//!
//! Covers:
//! 1. Duct Runs (`DT`, `/api/studio/mep/ducts`, MCP `#232 revcraft_manage_ducts`)
//! 2. Air Terminals & Diffusers (`AT`, `/api/studio/mep/air-terminals`, MCP `#233 revcraft_manage_air_terminals`)
//! 3. Mechanical Equipment & AHUs (`ME`, `/api/studio/mep/equipment`, MCP `#234 revcraft_manage_mechanical_equipment`)
//! 4. ASHRAE Ch. 21 Altshul-Tsal duct sizing, ADPI air terminal throw/NC/face-velocity, ASHRAE 90.1 COP/EER & airflow/SP balance,
//!    locked-host cascade guards (409), atomic Undo/Redo, RBAC (Viewer/Reviewer/Editor/Admin), 512 DoS caps, scene reset, and MCP 234-tool parity.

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase77.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase77-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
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
async fn phase77_ducts_crud_ashrae_metrics_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, admin_tok) = spawn_test_server().await;

    let (st, body) = http_req(&base, "GET", "/api/studio/mep/ducts", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["total_ducts"], 0);

    let valid_duct = json!({
        "name": "SA-Main-01",
        "duct_kind": "supply_main",
        "width_mm": 600.0,
        "height_mm": 400.0,
        "length_m": 18.0,
        "airflow_l_s": 1200.0,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/ducts", &viewer_tok, Some(valid_duct.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/ducts", &reviewer_tok, Some(valid_duct.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = http_req(&base, "POST", "/api/studio/mep/ducts", &editor_tok, Some(valid_duct.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create duct failed: {created}");
    let d1 = &created["duct"];
    let d1_id = d1["id"].as_u64().unwrap();
    assert!((d1["hydraulic_diameter_mm"].as_f64().unwrap() - 480.0).abs() < 1e-6);
    assert!((d1["velocity_m_s"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    assert!((d1["aspect_ratio"].as_f64().unwrap() - 1.5).abs() < 1e-6);
    assert!(d1["friction_loss_pa_m"].as_f64().unwrap() > 0.2);
    assert!(d1["friction_loss_pa_m"].as_f64().unwrap() < 0.8);
    assert_eq!(d1["ashrae_duct_compliant"], true);

    let (st, created2) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &admin_tok,
        Some(
            json!({
                "name": "SA-Branch-Fast",
                "duct_kind": "branch_run",
                "width_mm": 300.0,
                "height_mm": 300.0,
                "length_m": 8.0,
                "airflow_l_s": 600.0,
                "locked": true
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let d2_id = created2["duct"]["id"].as_u64().unwrap();
    assert_eq!(created2["duct"]["ashrae_duct_compliant"], false);

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/ducts/{d2_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/ducts/{d1_id}"), &viewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, del) = http_req(&base, "DELETE", &format!("/api/studio/mep/ducts/{d1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del["deleted_duct_id"], d1_id);
    assert_eq!(del["total_ducts"], 1);

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/ducts/{d1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = http_req(&base, "GET", "/api/studio/mep/ducts", &viewer_tok, None).await;
    assert_eq!(list["total_ducts"], 2);

    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = http_req(&base, "GET", "/api/studio/mep/ducts", &viewer_tok, None).await;
    assert_eq!(list["total_ducts"], 1);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(
            json!({"name":"   ","duct_kind":"supply_main","width_mm":400.0,"height_mm":300.0,"length_m":10.0,"airflow_l_s":500.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(
            json!({"name":"Duct\nBad","duct_kind":"supply_main","width_mm":400.0,"height_mm":300.0,"length_m":10.0,"airflow_l_s":500.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(
            json!({"name":"BadKind","duct_kind":"pneumatic_tube","width_mm":400.0,"height_mm":300.0,"length_m":10.0,"airflow_l_s":500.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(json!({"name":"ExtraField","duct_kind":"supply_main","width_mm":400.0,"height_mm":300.0,"length_m":10.0,"airflow_l_s":500.0,"sneaky":1}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(
            r#"{"name":"Inf","duct_kind":"supply_main","width_mm":1e309,"height_mm":300.0,"length_m":10.0,"airflow_l_s":500.0}"#
                .to_string(),
        ),
    )
    .await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase77_air_terminals_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(
            json!({
                "name": "SD-Orphan",
                "terminal_kind": "supply_diffuser",
                "host_duct_id": 999,
                "airflow_cfm": 250.0,
                "face_area_ft2": 1.0,
                "throw_m": 3.2,
                "characteristic_length_m": 4.0,
                "nc_rating": 28.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, d_resp) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(
            json!({
                "name": "SA-Host-01",
                "duct_kind": "supply_main",
                "width_mm": 500.0,
                "height_mm": 400.0,
                "length_m": 12.0,
                "airflow_l_s": 900.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let duct_id = d_resp["duct"]["id"].as_u64().unwrap();

    let (st, t_resp) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(
            json!({
                "name": "SD-Office-01",
                "terminal_kind": "supply_diffuser",
                "host_duct_id": duct_id,
                "airflow_cfm": 300.0,
                "face_area_ft2": 1.0,
                "throw_m": 3.0,
                "characteristic_length_m": 4.0,
                "nc_rating": 26.0,
                "locked": false
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "terminal create failed: {t_resp}");
    let t1 = &t_resp["air_terminal"];
    assert!((t1["face_velocity_fpm"].as_f64().unwrap() - 300.0).abs() < 1e-6);
    assert!((t1["throw_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(t1["terminal_compliant"], true);

    let (st, t_bad) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(
            json!({
                "name": "RG-Loud",
                "terminal_kind": "return_grille",
                "airflow_cfm": 650.0,
                "face_area_ft2": 1.0,
                "throw_m": 2.5,
                "characteristic_length_m": 4.0,
                "nc_rating": 42.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(t_bad["air_terminal"]["terminal_compliant"], false);

    let (st, del_d) = http_req(&base, "DELETE", &format!("/api/studio/mep/ducts/{duct_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_d["pruned_air_terminals"], 1);
    let (_, list_t) = http_req(&base, "GET", "/api/studio/mep/air-terminals", &viewer_tok, None).await;
    assert_eq!(list_t["total_air_terminals"], 1);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_d) = http_req(&base, "GET", "/api/studio/mep/ducts", &viewer_tok, None).await;
    let (_, list_t) = http_req(&base, "GET", "/api/studio/mep/air-terminals", &viewer_tok, None).await;
    assert_eq!(list_d["total_ducts"], 1);
    assert_eq!(list_t["total_air_terminals"], 2);

    let (st, t_locked) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(
            json!({
                "name": "SD-Locked",
                "terminal_kind": "linear_slot",
                "host_duct_id": duct_id,
                "airflow_cfm": 200.0,
                "face_area_ft2": 0.8,
                "throw_m": 3.0,
                "characteristic_length_m": 4.0,
                "nc_rating": 24.0,
                "locked": true
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_tid = t_locked["air_terminal"]["id"].as_u64().unwrap();

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/ducts/{duct_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/air-terminals/{locked_tid}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(json!({"name":"BadKind","terminal_kind":"chimney","airflow_cfm":200.0,"face_area_ft2":1.0,"throw_m":3.0,"characteristic_length_m":4.0,"nc_rating":25.0}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(json!({"name":"Extra","terminal_kind":"supply_diffuser","airflow_cfm":200.0,"face_area_ft2":1.0,"throw_m":3.0,"characteristic_length_m":4.0,"nc_rating":25.0,"unknown_prop":true}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase77_mechanical_equipment_crud_metrics_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/equipment",
        &viewer_tok,
        Some(
            json!({
                "name": "AHU-01",
                "equipment_kind": "ahu",
                "cooling_capacity_kw": 120.0,
                "heating_capacity_kw": 80.0,
                "electrical_input_kw": 30.0,
                "design_airflow_l_s": 4000.0,
                "connected_airflow_l_s": 3900.0,
                "external_static_pressure_pa": 500.0,
                "system_pressure_drop_pa": 420.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, resp) = http_req(
        &base,
        "POST",
        "/api/studio/mep/equipment",
        &editor_tok,
        Some(
            json!({
                "name": "AHU-01",
                "equipment_kind": "ahu",
                "cooling_capacity_kw": 120.0,
                "heating_capacity_kw": 80.0,
                "electrical_input_kw": 30.0,
                "design_airflow_l_s": 4000.0,
                "connected_airflow_l_s": 3900.0,
                "external_static_pressure_pa": 500.0,
                "system_pressure_drop_pa": 420.0,
                "locked": false
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "equipment create failed: {resp}");
    let eq = &resp["equipment_item"];
    let eq1_id = eq["id"].as_u64().unwrap();
    assert!((eq["cop"].as_f64().unwrap() - 4.0).abs() < 1e-6);
    assert!((eq["eer"].as_f64().unwrap() - 4.0 * 3.412141633).abs() < 1e-4);
    assert!((eq["airflow_balance_ratio"].as_f64().unwrap() - 0.975).abs() < 1e-6);
    assert!((eq["static_pressure_utilization"].as_f64().unwrap() - 0.84).abs() < 1e-6);
    assert_eq!(eq["equipment_compliant"], true);

    let (st, resp2) = http_req(
        &base,
        "POST",
        "/api/studio/mep/equipment",
        &editor_tok,
        Some(
            json!({
                "name": "CH-01-Overloaded",
                "equipment_kind": "chiller",
                "cooling_capacity_kw": 100.0,
                "heating_capacity_kw": 0.0,
                "electrical_input_kw": 50.0,
                "design_airflow_l_s": 2000.0,
                "connected_airflow_l_s": 2000.0,
                "external_static_pressure_pa": 400.0,
                "system_pressure_drop_pa": 480.0,
                "locked": true
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let eq2_id = resp2["equipment_item"]["id"].as_u64().unwrap();
    assert_eq!(resp2["equipment_item"]["equipment_compliant"], false);

    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/equipment/{eq2_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, del) = http_req(&base, "DELETE", &format!("/api/studio/mep/equipment/{eq1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del["deleted_equipment_id"], eq1_id);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list) = http_req(&base, "GET", "/api/studio/mep/equipment", &viewer_tok, None).await;
    assert_eq!(list["total_equipment"], 2);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/equipment",
        &editor_tok,
        Some(json!({"name":"BadEq","equipment_kind":"reactor","cooling_capacity_kw":100.0,"heating_capacity_kw":50.0,"electrical_input_kw":25.0,"design_airflow_l_s":2000.0,"connected_airflow_l_s":2000.0,"external_static_pressure_pa":400.0,"system_pressure_drop_pa":300.0}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/equipment",
        &editor_tok,
        Some(json!({"name":"ExtraEq","equipment_kind":"rtu","cooling_capacity_kw":100.0,"heating_capacity_kw":50.0,"electrical_input_kw":25.0,"design_airflow_l_s":2000.0,"connected_airflow_l_s":2000.0,"external_static_pressure_pa":400.0,"system_pressure_drop_pa":300.0,"bogus":42}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase77_dos_caps_and_scene_reset() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/ducts",
            &editor_tok,
            Some(json!({"name":format!("D-{i}"),"duct_kind":"supply_main","width_mm":500.0,"height_mm":400.0,"length_m":10.0,"airflow_l_s":800.0}).to_string()),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/ducts",
        &editor_tok,
        Some(
            json!({"name":"D-513","duct_kind":"supply_main","width_mm":500.0,"height_mm":400.0,"length_m":10.0,"airflow_l_s":800.0})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/air-terminals",
            &editor_tok,
            Some(json!({"name":format!("AT-{i}"),"terminal_kind":"supply_diffuser","airflow_cfm":250.0,"face_area_ft2":1.0,"throw_m":3.0,"characteristic_length_m":4.0,"nc_rating":25.0}).to_string()),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/air-terminals",
        &editor_tok,
        Some(json!({"name":"AT-513","terminal_kind":"supply_diffuser","airflow_cfm":250.0,"face_area_ft2":1.0,"throw_m":3.0,"characteristic_length_m":4.0,"nc_rating":25.0}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/equipment",
            &editor_tok,
            Some(json!({"name":format!("EQ-{i}"),"equipment_kind":"ahu","cooling_capacity_kw":100.0,"heating_capacity_kw":60.0,"electrical_input_kw":25.0,"design_airflow_l_s":3000.0,"connected_airflow_l_s":2900.0,"external_static_pressure_pa":500.0,"system_pressure_drop_pa":400.0}).to_string()),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/equipment",
        &editor_tok,
        Some(json!({"name":"EQ-513","equipment_kind":"ahu","cooling_capacity_kw":100.0,"heating_capacity_kw":60.0,"electrical_input_kw":25.0,"design_airflow_l_s":3000.0,"connected_airflow_l_s":2900.0,"external_static_pressure_pa":500.0,"system_pressure_drop_pa":400.0}).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, d) = http_req(&base, "GET", "/api/studio/mep/ducts", &viewer_tok, None).await;
    let (_, t) = http_req(&base, "GET", "/api/studio/mep/air-terminals", &viewer_tok, None).await;
    let (_, e) = http_req(&base, "GET", "/api/studio/mep/equipment", &viewer_tok, None).await;
    assert_eq!(d["total_ducts"], 0);
    assert_eq!(t["total_air_terminals"], 0);
    assert_eq!(e["total_equipment"], 0);
}

#[tokio::test]
async fn phase77_mcp_234_tools_parity_rbac_and_error_contracts() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    let (st, list_resp) = mcp_call(&base, &viewer_tok, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 303, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_ducts"));
    assert!(names.contains(&"revcraft_manage_air_terminals"));
    assert!(names.contains(&"revcraft_manage_mechanical_equipment"));

    let (_, v_list) =
        mcp_call(&base, &viewer_tok, "tools/call", json!({ "name": "revcraft_manage_ducts", "arguments": { "action": "list" } })).await;
    assert_eq!(v_list["result"]["isError"], false);

    let (_, v_create) = mcp_call(
        &base,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_ducts",
            "arguments": {
                "action": "create",
                "name": "Blocked",
                "duct_kind": "supply_main",
                "width_mm": 500.0,
                "height_mm": 400.0,
                "length_m": 10.0,
                "airflow_l_s": 800.0
            }
        }),
    )
    .await;
    assert_eq!(v_create["result"]["isError"], true);

    let (_, v_del) = mcp_call(
        &base,
        &viewer_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_ducts", "arguments": { "action": "delete", "duct_id": 1 } }),
    )
    .await;
    assert_eq!(v_del["result"]["isError"], true);

    let (_, c_duct) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_ducts",
            "arguments": {
                "action": "create",
                "name": "MCP-Duct-1",
                "duct_kind": "supply_main",
                "width_mm": 600.0,
                "height_mm": 400.0,
                "length_m": 15.0,
                "airflow_l_s": 1100.0
            }
        }),
    )
    .await;
    assert_eq!(c_duct["result"]["isError"], false, "mcp duct create: {c_duct}");
    let did = c_duct["result"]["structuredContent"]["duct"]["id"].as_u64().unwrap();

    let (_, c_term) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_air_terminals",
            "arguments": {
                "action": "create",
                "name": "MCP-SD-1",
                "terminal_kind": "supply_diffuser",
                "host_duct_id": did,
                "airflow_cfm": 280.0,
                "face_area_ft2": 1.0,
                "throw_m": 3.0,
                "characteristic_length_m": 4.0,
                "nc_rating": 25.0
            }
        }),
    )
    .await;
    assert_eq!(c_term["result"]["isError"], false, "mcp terminal create: {c_term}");
    let tid = c_term["result"]["structuredContent"]["air_terminal"]["id"].as_u64().unwrap();

    let (_, c_eq) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_mechanical_equipment",
            "arguments": {
                "action": "create",
                "name": "MCP-AHU-1",
                "equipment_kind": "ahu",
                "cooling_capacity_kw": 120.0,
                "heating_capacity_kw": 70.0,
                "electrical_input_kw": 30.0,
                "design_airflow_l_s": 4000.0,
                "connected_airflow_l_s": 3950.0,
                "external_static_pressure_pa": 500.0,
                "system_pressure_drop_pa": 400.0
            }
        }),
    )
    .await;
    assert_eq!(c_eq["result"]["isError"], false, "mcp equipment create: {c_eq}");
    let eid = c_eq["result"]["structuredContent"]["equipment_item"]["id"].as_u64().unwrap();

    let (_, d_term) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_air_terminals", "arguments": { "action": "delete", "terminal_id": tid } }),
    )
    .await;
    assert_eq!(d_term["result"]["isError"], false);

    let (_, d_duct) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_ducts", "arguments": { "action": "delete", "duct_id": did } }),
    )
    .await;
    assert_eq!(d_duct["result"]["isError"], false);

    let (_, d_eq) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_mechanical_equipment", "arguments": { "action": "delete", "equipment_id": eid } }),
    )
    .await;
    assert_eq!(d_eq["result"]["isError"], false);

    let (_, bad_act) =
        mcp_call(&base, &editor_tok, "tools/call", json!({ "name": "revcraft_manage_ducts", "arguments": { "action": "teleport" } })).await;
    assert_eq!(bad_act["result"]["isError"], true);

    let (_, ctrl_act) =
        mcp_call(&base, &editor_tok, "tools/call", json!({ "name": "revcraft_manage_ducts", "arguments": { "action": "list\n" } })).await;
    assert_eq!(ctrl_act["result"]["isError"], true);

    let (_, bad_field) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_ducts", "arguments": { "action": "list", "extra_bad": 1 } }),
    )
    .await;
    assert_eq!(bad_field["result"]["isError"], true);
}
