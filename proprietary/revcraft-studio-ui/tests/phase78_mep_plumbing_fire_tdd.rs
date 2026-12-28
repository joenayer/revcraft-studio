//! Phase 78: Revit MEP Plumbing & Fire Protection Suite (PP/PF/FS) — Strict RED->GREEN TDD.
//!
//! Covers:
//! 1. Pipe Runs (`PP`, `/api/studio/mep/pipes`, MCP `#235 revcraft_manage_pipes`)
//! 2. Plumbing Fixtures (`PF`, `/api/studio/mep/plumbing-fixtures`, MCP `#236 revcraft_manage_plumbing_fixtures`)
//! 3. Fire Sprinkler Systems (`FS`, `/api/studio/mep/fire-sprinklers`, MCP `#237 revcraft_manage_fire_sprinklers`)
//! 4. Darcy-Weisbach 3-regime & Hazen-Williams head loss, velocity/slope/pressure checks,
//!    IPC WSFU/DFU & trap/vent compliance, NFPA 13 Q=K*sqrt(P) density/area/residual-pressure checks,
//!    locked-host cascade guards (409), atomic Undo/Redo, RBAC, 512 DoS caps, scene reset, and MCP 237-tool parity.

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase78.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase78-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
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
async fn phase78_pipes_crud_hydraulics_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, admin_tok) = spawn_test_server().await;

    let (st, body) = http_req(&base, "GET", "/api/studio/mep/pipes", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["total_pipes"], 0);

    // 1. Compliant domestic cold water copper pipe (turbulent regime)
    let valid_dcw = json!({
        "name": "DCW-Main-01",
        "pipe_kind": "domestic_cold_water",
        "diameter_mm": 50.0,
        "length_m": 25.0,
        "flow_l_s": 2.5,
        "roughness_mm": 0.0015,
        "hazen_williams_c": 130.0,
        "slope_pct": 0.0,
        "operating_pressure_kpa": 420.0,
        "rated_pressure_kpa": 1000.0,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/pipes", &viewer_tok, Some(valid_dcw.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/pipes", &reviewer_tok, Some(valid_dcw.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = http_req(&base, "POST", "/api/studio/mep/pipes", &editor_tok, Some(valid_dcw.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create pipe failed: {created}");
    let p1 = &created["pipe"];
    let p1_id = p1["id"].as_u64().unwrap();
    // V = 0.0025 / (pi * 0.025^2) = 1.2732395 m/s
    assert!((p1["velocity_m_s"].as_f64().unwrap() - 1.2732395).abs() < 1e-4);
    assert!(p1["reynolds_number"].as_f64().unwrap() > 4000.0);
    assert!(p1["darcy_head_loss_m"].as_f64().unwrap() > 0.5);
    assert!(p1["darcy_head_loss_m"].as_f64().unwrap() < 1.5);
    assert!(p1["hazen_williams_head_loss_m"].as_f64().unwrap() > 0.5);
    assert!(p1["hazen_williams_head_loss_m"].as_f64().unwrap() < 2.0);
    assert!((p1["pressure_utilization"].as_f64().unwrap() - 0.42).abs() < 1e-6);
    assert_eq!(p1["pipe_compliant"], true);

    // 2. Non-compliant sanitary drain (insufficient slope 0.25% < 1.0%)
    let bad_drain = json!({
        "name": "SAN-Flat-01",
        "pipe_kind": "sanitary_drain",
        "diameter_mm": 100.0,
        "length_m": 15.0,
        "flow_l_s": 8.0,
        "roughness_mm": 0.26,
        "hazen_williams_c": 120.0,
        "slope_pct": 0.25,
        "operating_pressure_kpa": 50.0,
        "rated_pressure_kpa": 300.0,
        "locked": false
    });
    let (st, c2) = http_req(&base, "POST", "/api/studio/mep/pipes", &admin_tok, Some(bad_drain.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(c2["pipe"]["pipe_compliant"], false);

    // 2b. IPC Table 704.1: small drain <= 63mm requires >= 2.0% slope (1.5% must fail)
    let small_drain_bad_slope = json!({
        "name": "SAN-50mm-1.5pct",
        "pipe_kind": "sanitary_drain",
        "diameter_mm": 50.0,
        "length_m": 10.0,
        "flow_l_s": 2.0,
        "roughness_mm": 0.26,
        "hazen_williams_c": 120.0,
        "slope_pct": 1.5,
        "operating_pressure_kpa": 50.0,
        "rated_pressure_kpa": 300.0,
        "locked": false
    });
    let (st, c2b) = http_req(&base, "POST", "/api/studio/mep/pipes", &admin_tok, Some(small_drain_bad_slope.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(c2b["pipe"]["pipe_compliant"], false);
    let p2b_id = c2b["pipe"]["id"].as_u64().unwrap();
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/pipes/{p2b_id}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::OK);

    // 3. Non-compliant domestic hot water (over velocity 1.5 m/s & over pressure rating)
    let bad_dhw = json!({
        "name": "DHW-OverP-01",
        "pipe_kind": "domestic_hot_water",
        "diameter_mm": 25.0,
        "length_m": 10.0,
        "flow_l_s": 1.2,
        "roughness_mm": 0.0015,
        "hazen_williams_c": 130.0,
        "slope_pct": 0.0,
        "operating_pressure_kpa": 1200.0,
        "rated_pressure_kpa": 1000.0,
        "locked": true
    });
    let (st, c3) = http_req(&base, "POST", "/api/studio/mep/pipes", &editor_tok, Some(bad_dhw.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let p3_id = c3["pipe"]["id"].as_u64().unwrap();
    assert_eq!(c3["pipe"]["pipe_compliant"], false);
    assert!(c3["pipe"]["pressure_utilization"].as_f64().unwrap() > 1.0);

    // 4. Laminar + transition regime smoke check (finite, positive head loss)
    let laminar_pipe = json!({
        "name": "DCW-Laminar-01",
        "pipe_kind": "domestic_cold_water",
        "diameter_mm": 40.0,
        "length_m": 5.0,
        "flow_l_s": 0.05,
        "roughness_mm": 0.0015,
        "hazen_williams_c": 130.0,
        "slope_pct": 0.0,
        "operating_pressure_kpa": 200.0,
        "rated_pressure_kpa": 1000.0
    });
    let (st, c_lam) = http_req(&base, "POST", "/api/studio/mep/pipes", &editor_tok, Some(laminar_pipe.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(c_lam["pipe"]["reynolds_number"].as_f64().unwrap() < 2300.0);
    assert!(c_lam["pipe"]["darcy_head_loss_m"].as_f64().unwrap() > 0.0);

    let transition_pipe = json!({
        "name": "DCW-Trans-01",
        "pipe_kind": "domestic_cold_water",
        "diameter_mm": 40.0,
        "length_m": 5.0,
        "flow_l_s": 0.10,
        "roughness_mm": 0.0015,
        "hazen_williams_c": 130.0,
        "slope_pct": 0.0,
        "operating_pressure_kpa": 200.0,
        "rated_pressure_kpa": 1000.0
    });
    let (st, c_tr) = http_req(&base, "POST", "/api/studio/mep/pipes", &editor_tok, Some(transition_pipe.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let re_tr = c_tr["pipe"]["reynolds_number"].as_f64().unwrap();
    assert!((2300.0..=4000.0).contains(&re_tr), "expected transition Re, got {re_tr}");
    assert!(c_tr["pipe"]["darcy_head_loss_m"].as_f64().unwrap() > 0.0);

    // 5. Validation errors: bad kind, control char, out-of-range, unknown field
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/pipes",
        &editor_tok,
        Some(
            json!({
                "name": "BadKind",
                "pipe_kind": "steam_high",
                "diameter_mm": 50.0,
                "length_m": 10.0,
                "flow_l_s": 1.0,
                "roughness_mm": 0.045,
                "hazen_williams_c": 120.0,
                "slope_pct": 0.0,
                "operating_pressure_kpa": 200.0,
                "rated_pressure_kpa": 1000.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/pipes",
        &editor_tok,
        Some(
            json!({
                "name": "Ctrl\nName",
                "pipe_kind": "fire_main",
                "diameter_mm": 100.0,
                "length_m": 10.0,
                "flow_l_s": 10.0,
                "roughness_mm": 0.045,
                "hazen_williams_c": 120.0,
                "slope_pct": 0.0,
                "operating_pressure_kpa": 700.0,
                "rated_pressure_kpa": 1200.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/pipes",
        &editor_tok,
        Some(
            json!({
                "name": "ExtraField",
                "pipe_kind": "fire_main",
                "diameter_mm": 100.0,
                "length_m": 10.0,
                "flow_l_s": 10.0,
                "roughness_mm": 0.045,
                "hazen_williams_c": 120.0,
                "slope_pct": 0.0,
                "operating_pressure_kpa": 700.0,
                "rated_pressure_kpa": 1200.0,
                "unknown_extra": 1
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 6. Locked pipe delete -> 409 CONFLICT, Viewer delete -> 403, Missing -> 404
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/pipes/{p3_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/pipes/{p1_id}"), &viewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "DELETE", "/api/studio/mep/pipes/9999", &editor_tok, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 7. Delete unlocked pipe + Undo/Redo
    let (st, del) = http_req(&base, "DELETE", &format!("/api/studio/mep/pipes/{p1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del["deleted_pipe_id"], p1_id);
    assert_eq!(del["total_pipes"], 4);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, listed) = http_req(&base, "GET", "/api/studio/mep/pipes", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed["total_pipes"], 5);

    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, listed) = http_req(&base, "GET", "/api/studio/mep/pipes", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed["total_pipes"], 4);
}

#[tokio::test]
async fn phase78_plumbing_fixtures_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, _admin_tok) = spawn_test_server().await;

    // Create host pipe
    let (st, p_res) = http_req(
        &base,
        "POST",
        "/api/studio/mep/pipes",
        &editor_tok,
        Some(
            json!({
                "name": "SAN-Branch-01",
                "pipe_kind": "sanitary_drain",
                "diameter_mm": 100.0,
                "length_m": 12.0,
                "flow_l_s": 8.0,
                "roughness_mm": 0.26,
                "hazen_williams_c": 120.0,
                "slope_pct": 2.0,
                "operating_pressure_kpa": 50.0,
                "rated_pressure_kpa": 300.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let host_pipe_id = p_res["pipe"]["id"].as_u64().unwrap();

    // Nonexistent host_pipe_id -> 404
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/plumbing-fixtures",
        &editor_tok,
        Some(
            json!({
                "name": "WC-Orphan",
                "fixture_kind": "water_closet",
                "host_pipe_id": 9999,
                "wsfu": 2.5,
                "dfu": 3.0,
                "trap_diameter_mm": 75.0,
                "vent_diameter_mm": 50.0,
                "vent_distance_m": 1.8
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // RBAC check
    let valid_wc = json!({
        "name": "WC-01",
        "fixture_kind": "water_closet",
        "host_pipe_id": host_pipe_id,
        "wsfu": 2.5,
        "dfu": 3.0,
        "trap_diameter_mm": 75.0,
        "vent_diameter_mm": 50.0,
        "vent_distance_m": 1.8,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/plumbing-fixtures", &viewer_tok, Some(valid_wc.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/plumbing-fixtures", &reviewer_tok, Some(valid_wc.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, f1_res) = http_req(&base, "POST", "/api/studio/mep/plumbing-fixtures", &editor_tok, Some(valid_wc.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create fixture failed: {f1_res}");
    assert_eq!(f1_res["plumbing_fixture"]["trap_vent_compliant"], true);
    assert_eq!(f1_res["plumbing_fixture"]["fixture_compliant"], true);
    assert!(f1_res["plumbing_fixture"]["estimated_demand_l_s"].as_f64().unwrap() > 0.1);

    // Non-compliant fixture (trap too small for water_closet + vent distance too long)
    let (st, f_bad) = http_req(
        &base,
        "POST",
        "/api/studio/mep/plumbing-fixtures",
        &editor_tok,
        Some(
            json!({
                "name": "WC-BadTrap",
                "fixture_kind": "water_closet",
                "wsfu": 2.5,
                "dfu": 3.0,
                "trap_diameter_mm": 50.0,
                "vent_diameter_mm": 32.0,
                "vent_distance_m": 5.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(f_bad["plumbing_fixture"]["trap_vent_compliant"], false);
    assert_eq!(f_bad["plumbing_fixture"]["fixture_compliant"], false);

    // Add locked fixture on host_pipe_id -> deleting host pipe must return 409 CONFLICT
    let (st, f_lock_res) = http_req(
        &base,
        "POST",
        "/api/studio/mep/plumbing-fixtures",
        &editor_tok,
        Some(
            json!({
                "name": "LAV-Locked",
                "fixture_kind": "lavatory",
                "host_pipe_id": host_pipe_id,
                "wsfu": 1.0,
                "dfu": 1.0,
                "trap_diameter_mm": 32.0,
                "vent_diameter_mm": 32.0,
                "vent_distance_m": 1.2,
                "locked": true
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_fix_id = f_lock_res["plumbing_fixture"]["id"].as_u64().unwrap();

    // Direct delete of locked fixture -> 409
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/plumbing-fixtures/{locked_fix_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Deleting host pipe while locked fixture is hosted -> 409
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/pipes/{host_pipe_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Undo creation of locked fixture so only unlocked WC-01 is hosted on host_pipe_id
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);

    // Now delete host_pipe_id -> atomically cascade-prunes WC-01 (pruned_plumbing_fixtures == 1)
    let (st, del_pipe) = http_req(&base, "DELETE", &format!("/api/studio/mep/pipes/{host_pipe_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK, "cascade delete failed: {del_pipe}");
    assert_eq!(del_pipe["pruned_plumbing_fixtures"], 1);

    let (st, list_fix) = http_req(&base, "GET", "/api/studio/mep/plumbing-fixtures", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_fix["total_plumbing_fixtures"], 1); // only unhosted WC-BadTrap remains

    // Undo pipe delete -> both pipe and hosted WC-01 atomically restored
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list_fix2) = http_req(&base, "GET", "/api/studio/mep/plumbing-fixtures", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_fix2["total_plumbing_fixtures"], 2);

    // Redo pipe delete -> both removed again
    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list_fix3) = http_req(&base, "GET", "/api/studio/mep/plumbing-fixtures", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_fix3["total_plumbing_fixtures"], 1);
}

#[tokio::test]
async fn phase78_fire_sprinklers_crud_nfpa13_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, admin_tok) = spawn_test_server().await;

    let (st, body) = http_req(&base, "GET", "/api/studio/mep/fire-sprinklers", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["total_fire_sprinklers"], 0);

    // Compliant NFPA 13 Light Hazard sprinkler: K_m = 80.6, P = 1.0 bar -> Q = 80.6 L/min, A_head = 18.0 m2 -> density = 4.478 mm/min >= 4.1
    let valid_fs = json!({
        "name": "FS-Light-01",
        "hazard_class": "light",
        "k_factor_metric": 80.6,
        "residual_pressure_bar": 1.0,
        "coverage_area_m2": 18.0,
        "design_area_m2": 140.0,
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/fire-sprinklers", &viewer_tok, Some(valid_fs.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/mep/fire-sprinklers", &reviewer_tok, Some(valid_fs.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, c1) = http_req(&base, "POST", "/api/studio/mep/fire-sprinklers", &editor_tok, Some(valid_fs.to_string())).await;
    assert_eq!(st, StatusCode::CREATED, "create fire sprinkler failed: {c1}");
    let fs1 = &c1["fire_sprinkler"];
    let fs1_id = fs1["id"].as_u64().unwrap();
    assert!((fs1["discharge_l_min"].as_f64().unwrap() - 80.6).abs() < 1e-4);
    assert!((fs1["delivered_density_mm_min"].as_f64().unwrap() - (80.6 / 18.0)).abs() < 1e-4);
    assert!((fs1["required_density_mm_min"].as_f64().unwrap() - 4.1).abs() < 1e-6);
    assert_eq!(fs1["nfpa13_compliant"], true);

    // Non-compliant Extra Hazard 1 (low residual pressure 0.35 bar < 0.48 and too-large coverage area)
    let bad_fs = json!({
        "name": "FS-Extra1-Bad",
        "hazard_class": "extra_1",
        "k_factor_metric": 115.2,
        "residual_pressure_bar": 0.35,
        "coverage_area_m2": 12.0,
        "design_area_m2": 200.0,
        "locked": true
    });
    let (st, c2) = http_req(&base, "POST", "/api/studio/mep/fire-sprinklers", &admin_tok, Some(bad_fs.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let fs2_id = c2["fire_sprinkler"]["id"].as_u64().unwrap();
    assert_eq!(c2["fire_sprinkler"]["nfpa13_compliant"], false);

    // Locked delete -> 409 CONFLICT
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/mep/fire-sprinklers/{fs2_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Bad hazard class -> 400
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/fire-sprinklers",
        &editor_tok,
        Some(
            json!({
                "name": "FS-Invalid",
                "hazard_class": "nuclear_hazard",
                "k_factor_metric": 80.6,
                "residual_pressure_bar": 1.0,
                "coverage_area_m2": 12.0,
                "design_area_m2": 150.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Delete unlocked + Undo/Redo
    let (st, del) = http_req(&base, "DELETE", &format!("/api/studio/mep/fire-sprinklers/{fs1_id}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del["deleted_sprinkler_id"], fs1_id);
    assert_eq!(del["total_fire_sprinklers"], 1);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, listed) = http_req(&base, "GET", "/api/studio/mep/fire-sprinklers", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed["total_fire_sprinklers"], 2);

    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, listed) = http_req(&base, "GET", "/api/studio/mep/fire-sprinklers", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed["total_fire_sprinklers"], 1);
}

#[tokio::test]
async fn phase78_mcp_237_tools_parity_rbac_and_error_contracts() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    let (st, res) = mcp_call(&base, &viewer_tok, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = res["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 249, "expected 249 MCP tools, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_pipes"));
    assert!(names.contains(&"revcraft_manage_plumbing_fixtures"));
    assert!(names.contains(&"revcraft_manage_fire_sprinklers"));

    // Viewer can list, cannot create
    let (st, r) = mcp_call(
        &base,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_pipes",
            "arguments": { "action": "list" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["error"].is_null());

    let (st, r) = mcp_call(
        &base,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_pipes",
            "arguments": {
                "action": "create",
                "name": "ViewerPipe",
                "pipe_kind": "domestic_cold_water",
                "diameter_mm": 50.0,
                "length_m": 10.0,
                "flow_l_s": 1.5,
                "roughness_mm": 0.0015,
                "hazen_williams_c": 130.0,
                "slope_pct": 0.0,
                "operating_pressure_kpa": 350.0,
                "rated_pressure_kpa": 1000.0
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["result"]["isError"], true, "viewer create should error: {r}");

    // Editor create + list + delete across all 3 tools
    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_pipes",
            "arguments": {
                "action": "create",
                "name": "MCP-Pipe-01",
                "pipe_kind": "domestic_cold_water",
                "diameter_mm": 50.0,
                "length_m": 20.0,
                "flow_l_s": 2.0,
                "roughness_mm": 0.0015,
                "hazen_williams_c": 130.0,
                "slope_pct": 0.0,
                "operating_pressure_kpa": 400.0,
                "rated_pressure_kpa": 1000.0
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["error"].is_null(), "mcp pipe create failed: {r}");
    let pipe_id = r["result"]["structuredContent"]["pipe"]["id"].as_u64().unwrap();

    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_plumbing_fixtures",
            "arguments": {
                "action": "create",
                "name": "MCP-Lav-01",
                "fixture_kind": "lavatory",
                "host_pipe_id": pipe_id,
                "wsfu": 1.0,
                "dfu": 1.0,
                "trap_diameter_mm": 32.0,
                "vent_diameter_mm": 32.0,
                "vent_distance_m": 1.0
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["error"].is_null(), "mcp fixture create failed: {r}");

    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_fire_sprinklers",
            "arguments": {
                "action": "create",
                "name": "MCP-FS-01",
                "hazard_class": "ordinary_1",
                "k_factor_metric": 115.2,
                "residual_pressure_bar": 1.0,
                "coverage_area_m2": 11.5,
                "design_area_m2": 140.0
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["error"].is_null(), "mcp sprinkler create failed: {r}");
    let fs_id = r["result"]["structuredContent"]["fire_sprinkler"]["id"].as_u64().unwrap();

    // Delete pipe via MCP -> cascades fixture
    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_pipes",
            "arguments": { "action": "delete", "pipe_id": pipe_id }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["error"].is_null());

    // Delete sprinkler via MCP
    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_fire_sprinklers",
            "arguments": { "action": "delete", "sprinkler_id": fs_id }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(r["error"].is_null());

    // Error contracts: unknown action, missing ID on delete
    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_pipes",
            "arguments": { "action": "bogus" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["result"]["isError"], true, "expected MCP tool error: {r}");

    let (st, r) = mcp_call(
        &base,
        &editor_tok,
        "tools/call",
        json!({
            "name": "revcraft_manage_fire_sprinklers",
            "arguments": { "action": "delete" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["result"]["isError"], true, "expected MCP tool error: {r}");
}

#[tokio::test]
async fn phase78_dos_caps_and_scene_reset() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, admin_tok) = spawn_test_server().await;

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/pipes",
            &editor_tok,
            Some(
                json!({
                    "name": format!("P-{i}"),
                    "pipe_kind": "domestic_cold_water",
                    "diameter_mm": 50.0,
                    "length_m": 10.0,
                    "flow_l_s": 1.5,
                    "roughness_mm": 0.0015,
                    "hazen_williams_c": 130.0,
                    "slope_pct": 0.0,
                    "operating_pressure_kpa": 300.0,
                    "rated_pressure_kpa": 1000.0
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/pipes",
        &editor_tok,
        Some(
            json!({
                "name": "P-Overflow",
                "pipe_kind": "domestic_cold_water",
                "diameter_mm": 50.0,
                "length_m": 10.0,
                "flow_l_s": 1.5,
                "roughness_mm": 0.0015,
                "hazen_williams_c": 130.0,
                "slope_pct": 0.0,
                "operating_pressure_kpa": 300.0,
                "rated_pressure_kpa": 1000.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/plumbing-fixtures",
            &editor_tok,
            Some(
                json!({
                    "name": format!("PF-{i}"),
                    "fixture_kind": "lavatory",
                    "wsfu": 1.0,
                    "dfu": 1.0,
                    "trap_diameter_mm": 32.0,
                    "vent_diameter_mm": 32.0,
                    "vent_distance_m": 1.0
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/plumbing-fixtures",
        &editor_tok,
        Some(
            json!({
                "name": "PF-Overflow",
                "fixture_kind": "lavatory",
                "wsfu": 1.0,
                "dfu": 1.0,
                "trap_diameter_mm": 32.0,
                "vent_diameter_mm": 32.0,
                "vent_distance_m": 1.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/mep/fire-sprinklers",
            &editor_tok,
            Some(
                json!({
                    "name": format!("FS-{i}"),
                    "hazard_class": "light",
                    "k_factor_metric": 80.6,
                    "residual_pressure_bar": 1.0,
                    "coverage_area_m2": 18.0,
                    "design_area_m2": 140.0
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/mep/fire-sprinklers",
        &editor_tok,
        Some(
            json!({
                "name": "FS-Overflow",
                "hazard_class": "light",
                "k_factor_metric": 80.6,
                "residual_pressure_bar": 1.0,
                "coverage_area_m2": 18.0,
                "design_area_m2": 140.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Scene reset clears all 3 collections
    let (st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &admin_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b1) = http_req(&base, "GET", "/api/studio/mep/pipes", &viewer_tok, None).await;
    let (_, b2) = http_req(&base, "GET", "/api/studio/mep/plumbing-fixtures", &viewer_tok, None).await;
    let (_, b3) = http_req(&base, "GET", "/api/studio/mep/fire-sprinklers", &viewer_tok, None).await;
    assert_eq!(b1["total_pipes"], 0);
    assert_eq!(b2["total_plumbing_fixtures"], 0);
    assert_eq!(b3["total_fire_sprinklers"], 0);
}
