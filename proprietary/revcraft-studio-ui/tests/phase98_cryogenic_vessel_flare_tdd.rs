//! Phase 98 TDD: Cryogenic LNG Storage, Process Pressure Vessel & Industrial Flare Systems Suite (294 -> 300 MCP tools).
//! - CT #295: `revcraft_manage_cryogenic_tank` (`/api/studio/cryo-vessel-flare/cryogenic-tanks`)
//! - PV #296: `revcraft_manage_pressure_vessel` (`/api/studio/cryo-vessel-flare/pressure-vessels`)
//! - FS #300: `revcraft_manage_flare_stack` (`/api/studio/cryo-vessel-flare/flare-stacks`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase98.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase98-cryogenic-vessel-flare-key32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("process-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("process-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("process-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "process-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "process-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "process-viewer", Role::Viewer, now)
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

async fn mcp_call(base: &str, token: &str, method: &str, params: Value) -> (u16, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    send_json(base, "POST", "/api/studio/mcp", token, Some(payload)).await
}

#[tokio::test]
async fn phase98_cryogenic_tank_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_ct = json!({
        "name": "Sabine-LNG-Tank-T101",
        "tank_type": "full_containment_lng",
        "inner_diameter_m": 80.0,
        "liquid_height_m": 38.0,
        "insulation_thickness_m": 1.0,
        "insulation_k_w_mk": 0.032,
        "ambient_temp_c": 25.0,
        "design_pressure_kpa": 25.0
    });

    // 401 unauthenticated checks
    let (st, _) = send_unauth(&base, "GET", "/api/studio/cryo-vessel-flare/cryogenic-tanks", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "POST", "/api/studio/cryo-vessel-flare/cryogenic-tanks", Some(valid_ct.clone())).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "DELETE", "/api/studio/cryo-vessel-flare/cryogenic-tanks/1", None).await;
    assert_eq!(st, 401);

    // Viewer & Reviewer cannot create
    let (st, _) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &viewer, Some(valid_ct.clone())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &reviewer, Some(valid_ct.clone())).await;
    assert_eq!(st, 403);

    // Editor creates compliant tank
    let (st, body) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &editor, Some(valid_ct)).await;
    assert_eq!(st, 201, "ct create: {body}");
    assert_eq!(body["id"], 1);
    assert_eq!(body["compliant"], true);
    let vol = body["liquid_volume_m3"].as_f64().unwrap();
    assert!((vol - (std::f64::consts::FRAC_PI_4 * 80.0 * 80.0 * 38.0)).abs() < 1.0);
    let bor = body["boil_off_rate_pct_day"].as_f64().unwrap();
    assert!(bor > 0.01 && bor <= 0.05, "bor={bor}");
    let p_tot = body["total_bottom_pressure_kpa"].as_f64().unwrap();
    assert!(p_tot > 180.0 && p_tot <= 650.0, "p_tot={p_tot}");

    // Compliance flip 1: thin insulation -> BOR > 0.05%/day
    let (st, bad_bor) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Thin-Ins-LNG",
            "tank_type": "full_containment_lng",
            "inner_diameter_m": 80.0,
            "liquid_height_m": 38.0,
            "insulation_thickness_m": 0.15,
            "insulation_k_w_mk": 0.060,
            "ambient_temp_c": 45.0,
            "design_pressure_kpa": 25.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_bor["compliant"], false);
    assert!(bad_bor["boil_off_rate_pct_day"].as_f64().unwrap() > 0.05);

    // Compliance flip 2: excessive aspect ratio H/D > 1.5
    let (st, bad_ar) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Tall-Slender-LIN",
            "tank_type": "liquid_nitrogen_cylindrical",
            "inner_diameter_m": 10.0,
            "liquid_height_m": 20.0,
            "insulation_thickness_m": 1.0,
            "insulation_k_w_mk": 0.020,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_ar["compliant"], false);
    assert!(bad_ar["aspect_ratio_h_to_d"].as_f64().unwrap() > 1.5);

    // Compliance flip 3: excessive bottom pressure (> 650 kPa)
    let (st, bad_p) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "High-Head-LIN",
            "tank_type": "liquid_nitrogen_cylindrical",
            "inner_diameter_m": 40.0,
            "liquid_height_m": 40.0,
            "insulation_thickness_m": 1.0,
            "insulation_k_w_mk": 0.020,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 400.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_p["compliant"], false);
    assert!(bad_p["total_bottom_pressure_kpa"].as_f64().unwrap() > 650.0);

    // Compliance flip 4 (Axis 1 P1): API 620 App. Q vapor-pressure scope (> 103.4 kPa) fails even when p_total <= 650 kPa
    let (st, bad_vap) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Over-API620-Vapor-LNG",
            "tank_type": "full_containment_lng",
            "inner_diameter_m": 80.0,
            "liquid_height_m": 38.0,
            "insulation_thickness_m": 1.0,
            "insulation_k_w_mk": 0.032,
            "ambient_temp_c": 25.0,
            "design_pressure_kpa": 150.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert!(bad_vap["total_bottom_pressure_kpa"].as_f64().unwrap() <= 650.0);
    assert_eq!(bad_vap["compliant"], false, "p_des > 103.4 kPa must fail API 620 App. Q scope");

    // Locked tank + CREATE undo/redo + locked delete RBAC + DELETE undo/redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Locked-LH2-Tank",
            "tank_type": "double_wall_liquid_hydrogen",
            "inner_diameter_m": 25.0,
            "liquid_height_m": 20.0,
            "insulation_thickness_m": 1.2,
            "insulation_k_w_mk": 0.003,
            "ambient_temp_c": 25.0,
            "design_pressure_kpa": 50.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    let lk_id = lk["id"].as_u64().unwrap();

    // CREATE Undo -> Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &viewer, None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 5);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &viewer, None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 6);

    // Locked delete RBAC (full matrix: Viewer 403, Reviewer 403, Editor 409, Admin 200)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/cryogenic-tanks/{lk_id}"), &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/cryogenic-tanks/{lk_id}"), &reviewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/cryogenic-tanks/{lk_id}"), &editor, None).await;
    assert_eq!(st, 409);
    let (st, del_body) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/cryogenic-tanks/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_body["deleted"]["id"], lk_id);

    // DELETE Undo -> Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_du) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &viewer, None).await;
    assert_eq!(list_du.as_array().unwrap().len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_dr) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/cryogenic-tanks", &viewer, None).await;
    assert_eq!(list_dr.as_array().unwrap().len(), 5);

    // Editor unlocked DELETE -> 200
    let (st, del_unlk) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/cryogenic-tanks/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_unlk["deleted"]["id"], 1);

    // Validation & boundary checks
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/cryogenic-tanks/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/cryogenic-tanks/9999", &editor, None).await;
    assert_eq!(st, 404);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "",
            "tank_type": "membrane_lng",
            "inner_diameter_m": 50.0,
            "liquid_height_m": 25.0,
            "insulation_thickness_m": 0.8,
            "insulation_k_w_mk": 0.03,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let name_121 = "A".repeat(121);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": name_121,
            "tank_type": "membrane_lng",
            "inner_diameter_m": 50.0,
            "liquid_height_m": 25.0,
            "insulation_thickness_m": 0.8,
            "insulation_k_w_mk": 0.03,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let name_120 = "B".repeat(120);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": name_120,
            "tank_type": "membrane_lng",
            "inner_diameter_m": 5.0,
            "liquid_height_m": 3.0,
            "insulation_thickness_m": 0.10,
            "insulation_k_w_mk": 0.002,
            "ambient_temp_c": -40.0,
            "design_pressure_kpa": 5.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Unknown field, control-char name, and negative finite domain bounds on CT
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Extra-CT",
            "tank_type": "membrane_lng",
            "inner_diameter_m": 50.0,
            "liquid_height_m": 25.0,
            "insulation_thickness_m": 0.8,
            "insulation_k_w_mk": 0.03,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 20.0,
            "unknown_extra": true
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Bad\nName",
            "tank_type": "membrane_lng",
            "inner_diameter_m": 50.0,
            "liquid_height_m": 25.0,
            "insulation_thickness_m": 0.8,
            "insulation_k_w_mk": 0.03,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "Neg-Ins-CT",
            "tank_type": "membrane_lng",
            "inner_diameter_m": -10.0,
            "liquid_height_m": 25.0,
            "insulation_thickness_m": 0.0,
            "insulation_k_w_mk": 0.03,
            "ambient_temp_c": 20.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn phase98_pressure_vessel_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_pv = json!({
        "name": "HP-Separator-V201",
        "head_type": "ellipsoidal_2to1",
        "inside_diameter_m": 2.4,
        "tangent_length_m": 8.0,
        "design_pressure_mpa": 2.5,
        "allowable_stress_mpa": 138.0,
        "joint_efficiency": 1.0,
        "corrosion_allowance_mm": 3.0,
        "nominal_wall_mm": 30.0
    });

    // 401 unauthenticated checks
    let (st, _) = send_unauth(&base, "GET", "/api/studio/cryo-vessel-flare/pressure-vessels", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "POST", "/api/studio/cryo-vessel-flare/pressure-vessels", Some(valid_pv.clone())).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "DELETE", "/api/studio/cryo-vessel-flare/pressure-vessels/1", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/pressure-vessels", &viewer, Some(valid_pv.clone())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/pressure-vessels", &reviewer, Some(valid_pv.clone())).await;
    assert_eq!(st, 403);

    let (st, body) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/pressure-vessels", &editor, Some(valid_pv)).await;
    assert_eq!(st, 201, "pv create: {body}");
    assert_eq!(body["compliant"], true);
    // ASME VIII-1 UG-27(c)(1) corroded inside radius: r_corr = 1200 + 3 = 1203 mm -> t_shell = (2.5 * 1203) / (138 - 1.5) = 22.033 mm
    let t_shell = body["required_shell_mm"].as_f64().unwrap();
    assert!((t_shell - 22.033).abs() < 0.01, "corroded t_shell={t_shell}");
    let mawp = body["mawp_mpa"].as_f64().unwrap();
    assert!(mawp > 2.5, "mawp={mawp}");
    let hydro = body["hydrotest_pressure_mpa"].as_f64().unwrap();
    assert!((hydro - 1.3 * mawp).abs() < 0.05, "hydro={hydro}");

    // Compliance flip 1: under-thick wall
    let (st, bad_t) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "Thin-Torispherical-V202",
            "head_type": "torispherical_asme",
            "inside_diameter_m": 2.4,
            "tangent_length_m": 6.0,
            "design_pressure_mpa": 2.5,
            "allowable_stress_mpa": 138.0,
            "joint_efficiency": 0.85,
            "corrosion_allowance_mm": 3.0,
            "nominal_wall_mm": 25.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_t["compliant"], false);

    // Compliance flip 2: UG-27 thin-wall regime exceeded (P > 0.385 * S * E)
    let (st, bad_regime) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "Thick-Wall-Regime-V203",
            "head_type": "hemispherical",
            "inside_diameter_m": 1.0,
            "tangent_length_m": 4.0,
            "design_pressure_mpa": 20.0,
            "allowable_stress_mpa": 50.0,
            "joint_efficiency": 0.80,
            "corrosion_allowance_mm": 0.0,
            "nominal_wall_mm": 250.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_regime["compliant"], false);

    // Compliance flip 3: UG-16(b) corroded wall < 1.5 mm
    let (st, bad_ug16) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "Low-Corroded-Wall-V204",
            "head_type": "hemispherical",
            "inside_diameter_m": 0.30,
            "tangent_length_m": 0.50,
            "design_pressure_mpa": 0.10,
            "allowable_stress_mpa": 138.0,
            "joint_efficiency": 1.0,
            "corrosion_allowance_mm": 2.0,
            "nominal_wall_mm": 3.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_ug16["compliant"], false);

    // Locked vessel + CREATE undo/redo + locked delete + DELETE undo/redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "Locked-Reactor-R301",
            "head_type": "hemispherical",
            "inside_diameter_m": 3.0,
            "tangent_length_m": 12.0,
            "design_pressure_mpa": 4.0,
            "allowable_stress_mpa": 150.0,
            "joint_efficiency": 1.0,
            "corrosion_allowance_mm": 3.0,
            "nominal_wall_mm": 50.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    let lk_id = lk["id"].as_u64().unwrap();

    // CREATE undo/redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/pressure-vessels", &viewer, None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 4);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/pressure-vessels", &viewer, None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 5);

    // Locked delete (full RBAC matrix: Viewer 403, Reviewer 403, Editor 409, Admin 200)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/pressure-vessels/{lk_id}"), &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/pressure-vessels/{lk_id}"), &reviewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/pressure-vessels/{lk_id}"), &editor, None).await;
    assert_eq!(st, 409);
    let (st, del_body) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/pressure-vessels/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_body["deleted"]["id"], lk_id);

    // DELETE undo/redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_du) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/pressure-vessels", &viewer, None).await;
    assert_eq!(list_du.as_array().unwrap().len(), 5);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_dr) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/pressure-vessels", &viewer, None).await;
    assert_eq!(list_dr.as_array().unwrap().len(), 4);

    // Editor unlocked DELETE -> 200
    let (st, del_unlk) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/pressure-vessels/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_unlk["deleted"]["id"], 1);

    // Symmetric validation & boundary checks on PV
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/pressure-vessels/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/pressure-vessels/9999", &editor, None).await;
    assert_eq!(st, 404);
    for bad_name in ["".to_string(), "P".repeat(121), "Bad\rName".to_string()] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/cryo-vessel-flare/pressure-vessels",
            &editor,
            Some(json!({
                "name": bad_name,
                "head_type": "ellipsoidal_2to1",
                "inside_diameter_m": 2.0,
                "tangent_length_m": 5.0,
                "design_pressure_mpa": 1.0,
                "allowable_stress_mpa": 138.0,
                "joint_efficiency": 1.0,
                "corrosion_allowance_mm": 3.0,
                "nominal_wall_mm": 20.0
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // 120-char name + inclusive lower bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "P".repeat(120),
            "head_type": "hemispherical",
            "inside_diameter_m": 0.30,
            "tangent_length_m": 0.50,
            "design_pressure_mpa": 0.10,
            "allowable_stress_mpa": 50.0,
            "joint_efficiency": 0.70,
            "corrosion_allowance_mm": 0.0,
            "nominal_wall_mm": 3.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Out-of-range finite domain bounds (E > 1.0 and E <= 0.0) -> 400
    for bad_e in [0.0, 1.05] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/cryo-vessel-flare/pressure-vessels",
            &editor,
            Some(json!({
                "name": "Bad-E",
                "head_type": "ellipsoidal_2to1",
                "inside_diameter_m": 2.0,
                "tangent_length_m": 5.0,
                "design_pressure_mpa": 1.0,
                "allowable_stress_mpa": 138.0,
                "joint_efficiency": bad_e,
                "corrosion_allowance_mm": 3.0,
                "nominal_wall_mm": 20.0
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "Extra-Field",
            "head_type": "ellipsoidal_2to1",
            "inside_diameter_m": 2.0,
            "tangent_length_m": 5.0,
            "design_pressure_mpa": 1.0,
            "allowable_stress_mpa": 138.0,
            "joint_efficiency": 1.0,
            "corrosion_allowance_mm": 3.0,
            "nominal_wall_mm": 20.0,
            "unknown_extra": 42
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase98_flare_stack_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_fs = json!({
        "name": "HP-Refinery-Flare-FL101",
        "tip_type": "pipe_flare",
        "mass_flow_kg_s": 25.0,
        "molecular_weight_kg_kmol": 28.0,
        "lower_heating_value_mj_kg": 46.0,
        "gas_temp_k": 350.0,
        "tip_diameter_m": 1.2,
        "stack_height_m": 85.0,
        "sterile_radius_m": 120.0,
        "max_radiation_kw_m2": 4.73
    });

    // 401 unauthenticated checks
    let (st, _) = send_unauth(&base, "GET", "/api/studio/cryo-vessel-flare/flare-stacks", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "POST", "/api/studio/cryo-vessel-flare/flare-stacks", Some(valid_fs.clone())).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "DELETE", "/api/studio/cryo-vessel-flare/flare-stacks/1", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/flare-stacks", &viewer, Some(valid_fs.clone())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/flare-stacks", &reviewer, Some(valid_fs.clone())).await;
    assert_eq!(st, 403);

    let (st, body) = send_json(&base, "POST", "/api/studio/cryo-vessel-flare/flare-stacks", &editor, Some(valid_fs)).await;
    assert_eq!(st, 201, "fs create: {body}");
    assert_eq!(body["compliant"], true);
    assert!((body["heat_release_kw"].as_f64().unwrap() - 1_150_000.0).abs() < 1.0);
    assert!(body["radiation_kw_m2"].as_f64().unwrap() <= 4.73);
    assert!(body["exit_mach"].as_f64().unwrap() <= 0.50);

    // Compliance flip 1: radiation exceeds Kmax
    let (st, bad_rad) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Too-Close-Flare",
            "tip_type": "steam_assisted",
            "mass_flow_kg_s": 60.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 1.6,
            "stack_height_m": 25.0,
            "sterile_radius_m": 30.0,
            "max_radiation_kw_m2": 1.58
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_rad["compliant"], false);
    assert!(bad_rad["radiation_kw_m2"].as_f64().unwrap() > 1.58);

    // Compliance flip 2: PipeFlare Mach > 0.50 fails, SonicMultiPoint with same flow/tip passes
    let (st, bad_mach_pipe) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "High-Mach-Pipe-Flare",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 40.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 0.45,
            "stack_height_m": 100.0,
            "sterile_radius_m": 150.0,
            "max_radiation_kw_m2": 6.31
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_mach_pipe["compliant"], false);
    let m_val = bad_mach_pipe["exit_mach"].as_f64().unwrap();
    assert!(m_val > 0.50 && m_val <= 1.0, "m_val={m_val}");

    let (st, ok_sonic) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Sonic-Multi-Point-OK",
            "tip_type": "sonic_multi_point",
            "mass_flow_kg_s": 40.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 0.45,
            "stack_height_m": 100.0,
            "sterile_radius_m": 150.0,
            "max_radiation_kw_m2": 6.31
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(ok_sonic["compliant"], true);

    // Compliance flip 3 (Axis 3 P1): Supersonic choked Mach > 1.0 fails even on sonic_multi_point
    let (st, bad_mach_sonic) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Over-Sonic-Flare",
            "tip_type": "sonic_multi_point",
            "mass_flow_kg_s": 120.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 0.45,
            "stack_height_m": 120.0,
            "sterile_radius_m": 200.0,
            "max_radiation_kw_m2": 6.31
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_mach_sonic["compliant"], false);
    assert!(bad_mach_sonic["exit_mach"].as_f64().unwrap() > 1.0);

    // Axis 1 P1: Wind tilt increases downwind radiation vs calm air (wind_speed_m_s = 0.0), and heavy MW increases radiative fraction
    let (st, calm_fs) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Calm-Air-Light-Flare",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 25.0,
            "molecular_weight_kg_kmol": 16.0,
            "lower_heating_value_mj_kg": 50.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 1.2,
            "stack_height_m": 85.0,
            "sterile_radius_m": 120.0,
            "max_radiation_kw_m2": 4.73,
            "wind_speed_m_s": 0.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, windy_heavy_fs) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Windy-Heavy-Flare",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 25.0,
            "molecular_weight_kg_kmol": 80.0,
            "lower_heating_value_mj_kg": 50.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 1.2,
            "stack_height_m": 85.0,
            "sterile_radius_m": 120.0,
            "max_radiation_kw_m2": 4.73,
            "wind_speed_m_s": 15.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert!(
        windy_heavy_fs["radiation_kw_m2"].as_f64().unwrap() > calm_fs["radiation_kw_m2"].as_f64().unwrap() * 1.4,
        "wind tilt + heavy MW must significantly raise ground radiation"
    );

    // Locked air_assisted flare + CREATE undo/redo + full locked/unlocked delete RBAC + DELETE undo/redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Locked-Air-Assisted-FL102",
            "tip_type": "air_assisted",
            "mass_flow_kg_s": 10.0,
            "molecular_weight_kg_kmol": 18.0,
            "lower_heating_value_mj_kg": 50.0,
            "gas_temp_k": 320.0,
            "tip_diameter_m": 0.9,
            "stack_height_m": 65.0,
            "sterile_radius_m": 90.0,
            "max_radiation_kw_m2": 4.73,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(lk["tip_type"], "air_assisted");
    assert_eq!(lk["compliant"], true);
    let lk_id = lk["id"].as_u64().unwrap();

    // CREATE undo/redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/flare-stacks", &viewer, None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 7);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/flare-stacks", &viewer, None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 8);

    // Locked delete (full RBAC matrix: Viewer 403, Reviewer 403, Editor 409, Admin 200)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/flare-stacks/{lk_id}"), &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/flare-stacks/{lk_id}"), &reviewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/flare-stacks/{lk_id}"), &editor, None).await;
    assert_eq!(st, 409);
    let (st, del_body) = send_json(&base, "DELETE", &format!("/api/studio/cryo-vessel-flare/flare-stacks/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_body["deleted"]["id"], lk_id);

    // DELETE undo/redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_du) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/flare-stacks", &viewer, None).await;
    assert_eq!(list_du.as_array().unwrap().len(), 8);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_dr) = send_json(&base, "GET", "/api/studio/cryo-vessel-flare/flare-stacks", &viewer, None).await;
    assert_eq!(list_dr.as_array().unwrap().len(), 7);

    // Editor unlocked DELETE -> 200
    let (st, del_unlk) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/flare-stacks/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_unlk["deleted"]["id"], 1);

    // Symmetric validation & boundary checks on FS
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/flare-stacks/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/flare-stacks/9999", &editor, None).await;
    assert_eq!(st, 404);
    for bad_name in ["".to_string(), "F".repeat(121), "Bad\0Name".to_string()] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/cryo-vessel-flare/flare-stacks",
            &editor,
            Some(json!({
                "name": bad_name,
                "tip_type": "pipe_flare",
                "mass_flow_kg_s": 25.0,
                "molecular_weight_kg_kmol": 28.0,
                "lower_heating_value_mj_kg": 46.0,
                "gas_temp_k": 350.0,
                "tip_diameter_m": 1.2,
                "stack_height_m": 85.0,
                "sterile_radius_m": 120.0,
                "max_radiation_kw_m2": 4.73
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // 120-char name + inclusive lower bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "F".repeat(120),
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 0.5,
            "molecular_weight_kg_kmol": 2.0,
            "lower_heating_value_mj_kg": 10.0,
            "gas_temp_k": 200.0,
            "tip_diameter_m": 0.10,
            "stack_height_m": 10.0,
            "sterile_radius_m": 15.0,
            "max_radiation_kw_m2": 1.58,
            "wind_speed_m_s": 0.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Unknown field & negative finite domain bounds -> 400/422
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Extra-FS",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 25.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 1.2,
            "stack_height_m": 85.0,
            "sterile_radius_m": 120.0,
            "max_radiation_kw_m2": 4.73,
            "unknown_extra": 1
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "Zero-Tip-FS",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": -5.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 0.0,
            "stack_height_m": 85.0,
            "sterile_radius_m": 120.0,
            "max_radiation_kw_m2": 4.73
        })),
    )
    .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn phase98_dos_512_cap_and_recovery_across_all_three_endpoints() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/cryo-vessel-flare/cryogenic-tanks",
            &editor,
            Some(json!({
                "name": format!("CT-{i}"),
                "tank_type": "full_containment_lng",
                "inner_diameter_m": 60.0,
                "liquid_height_m": 30.0,
                "insulation_thickness_m": 1.0,
                "insulation_k_w_mk": 0.030,
                "ambient_temp_c": 25.0,
                "design_pressure_kpa": 20.0
            })),
        )
        .await;
        assert_eq!(st, 201, "ct {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "CT-513",
            "tank_type": "full_containment_lng",
            "inner_diameter_m": 60.0,
            "liquid_height_m": 30.0,
            "insulation_thickness_m": 1.0,
            "insulation_k_w_mk": 0.030,
            "ambient_temp_c": 25.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/cryogenic-tanks/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        &editor,
        Some(json!({
            "name": "CT-513-Recovered",
            "tank_type": "full_containment_lng",
            "inner_diameter_m": 60.0,
            "liquid_height_m": 30.0,
            "insulation_thickness_m": 1.0,
            "insulation_k_w_mk": 0.030,
            "ambient_temp_c": 25.0,
            "design_pressure_kpa": 20.0
        })),
    )
    .await;
    assert_eq!(st, 201);

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/cryo-vessel-flare/pressure-vessels",
            &editor,
            Some(json!({
                "name": format!("PV-{i}"),
                "head_type": "ellipsoidal_2to1",
                "inside_diameter_m": 2.0,
                "tangent_length_m": 6.0,
                "design_pressure_mpa": 2.0,
                "allowable_stress_mpa": 138.0,
                "joint_efficiency": 1.0,
                "corrosion_allowance_mm": 3.0,
                "nominal_wall_mm": 25.0
            })),
        )
        .await;
        assert_eq!(st, 201, "pv {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "PV-513",
            "head_type": "ellipsoidal_2to1",
            "inside_diameter_m": 2.0,
            "tangent_length_m": 6.0,
            "design_pressure_mpa": 2.0,
            "allowable_stress_mpa": 138.0,
            "joint_efficiency": 1.0,
            "corrosion_allowance_mm": 3.0,
            "nominal_wall_mm": 25.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/pressure-vessels/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        &editor,
        Some(json!({
            "name": "PV-513-Recovered",
            "head_type": "ellipsoidal_2to1",
            "inside_diameter_m": 2.0,
            "tangent_length_m": 6.0,
            "design_pressure_mpa": 2.0,
            "allowable_stress_mpa": 138.0,
            "joint_efficiency": 1.0,
            "corrosion_allowance_mm": 3.0,
            "nominal_wall_mm": 25.0
        })),
    )
    .await;
    assert_eq!(st, 201);

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/cryo-vessel-flare/flare-stacks",
            &editor,
            Some(json!({
                "name": format!("FS-{i}"),
                "tip_type": "pipe_flare",
                "mass_flow_kg_s": 20.0,
                "molecular_weight_kg_kmol": 28.0,
                "lower_heating_value_mj_kg": 46.0,
                "gas_temp_k": 350.0,
                "tip_diameter_m": 1.0,
                "stack_height_m": 80.0,
                "sterile_radius_m": 120.0,
                "max_radiation_kw_m2": 4.73
            })),
        )
        .await;
        assert_eq!(st, 201, "fs {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "FS-513",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 20.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 1.0,
            "stack_height_m": 80.0,
            "sterile_radius_m": 120.0,
            "max_radiation_kw_m2": 4.73
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cryo-vessel-flare/flare-stacks/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/cryo-vessel-flare/flare-stacks",
        &editor,
        Some(json!({
            "name": "FS-513-Recovered",
            "tip_type": "pipe_flare",
            "mass_flow_kg_s": 20.0,
            "molecular_weight_kg_kmol": 28.0,
            "lower_heating_value_mj_kg": 46.0,
            "gas_temp_k": 350.0,
            "tip_diameter_m": 1.0,
            "stack_height_m": 80.0,
            "sterile_radius_m": 120.0,
            "max_radiation_kw_m2": 4.73
        })),
    )
    .await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn phase98_mcp_dispatch_297_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list_resp) = mcp_call(&base, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 390, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_cryogenic_tank"));
    assert!(names.contains(&"revcraft_manage_pressure_vessel"));
    assert!(names.contains(&"revcraft_manage_flare_stack"));

    let cases = [
        (
            "revcraft_manage_cryogenic_tank",
            json!({
                "action": "create",
                "name": "MCP-CT-1",
                "tank_type": "full_containment_lng",
                "inner_diameter_m": 75.0,
                "liquid_height_m": 36.0,
                "insulation_thickness_m": 1.0,
                "insulation_k_w_mk": 0.030,
                "ambient_temp_c": 25.0,
                "design_pressure_kpa": 25.0,
                "locked": true
            }),
        ),
        (
            "revcraft_manage_pressure_vessel",
            json!({
                "action": "create",
                "name": "MCP-PV-1",
                "head_type": "ellipsoidal_2to1",
                "inside_diameter_m": 2.4,
                "tangent_length_m": 8.0,
                "design_pressure_mpa": 2.5,
                "allowable_stress_mpa": 138.0,
                "joint_efficiency": 1.0,
                "corrosion_allowance_mm": 3.0,
                "nominal_wall_mm": 30.0,
                "locked": true
            }),
        ),
        (
            "revcraft_manage_flare_stack",
            json!({
                "action": "create",
                "name": "MCP-FS-1",
                "tip_type": "pipe_flare",
                "mass_flow_kg_s": 25.0,
                "molecular_weight_kg_kmol": 28.0,
                "lower_heating_value_mj_kg": 46.0,
                "gas_temp_k": 350.0,
                "tip_diameter_m": 1.2,
                "stack_height_m": 85.0,
                "sterile_radius_m": 120.0,
                "max_radiation_kw_m2": 4.73,
                "locked": true
            }),
        ),
    ];

    for (tool_name, create_args) in &cases {
        for ro_tok in [&viewer, &reviewer] {
            let (st, r) = mcp_call(&base, ro_tok, "tools/call", json!({ "name": tool_name, "arguments": { "action": "list" } })).await;
            assert_eq!(st, 200);
            assert_ne!(r["result"]["isError"], true, "{tool_name} list should succeed");

            let (st, r) = mcp_call(&base, ro_tok, "tools/call", json!({ "name": tool_name, "arguments": create_args })).await;
            assert_eq!(st, 200);
            assert_eq!(r["result"]["isError"], true, "{tool_name} create should be blocked");

            let (st, r) =
                mcp_call(&base, ro_tok, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": 1 } })).await;
            assert_eq!(st, 200);
            assert_eq!(r["result"]["isError"], true, "{tool_name} delete should be blocked");
        }

        let (st, cr) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": create_args })).await;
        assert_eq!(st, 200);
        assert_ne!(cr["result"]["isError"], true, "{tool_name} editor create: {cr}");
        let lk_id = cr["result"]["structuredContent"]["id"].as_u64().expect("id");

        let (st, dr_ed) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": lk_id } })).await;
        assert_eq!(st, 200);
        assert_eq!(dr_ed["result"]["isError"], true, "{tool_name} locked delete blocked for editor");

        let (st, dr_adm) =
            mcp_call(&base, &admin, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": lk_id } })).await;
        assert_eq!(st, 200);
        assert_ne!(dr_adm["result"]["isError"], true, "{tool_name} admin delete: {dr_adm}");
        assert_eq!(dr_adm["result"]["structuredContent"]["deleted"]["id"], lk_id);

        let mut unlocked_args = create_args.clone();
        unlocked_args["locked"] = json!(false);
        let (st, cr2) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": unlocked_args })).await;
        assert_eq!(st, 200);
        assert_ne!(cr2["result"]["isError"], true);
        let unlk_id = cr2["result"]["structuredContent"]["id"].as_u64().expect("unlk_id");

        // Axis 3 P1: Editor can delete unlocked item via MCP, then re-create for scene reset check
        let (st, dr_unlk) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": unlk_id } })).await;
        assert_eq!(st, 200);
        assert_ne!(dr_unlk["result"]["isError"], true, "{tool_name} editor unlocked delete: {dr_unlk}");
        assert_eq!(dr_unlk["result"]["structuredContent"]["deleted"]["id"], unlk_id);

        // Axis 3 P2: MCP error paths (id=0, id=9999)
        for bad_id in [0_u64, 9999_u64] {
            let (st, r_err) =
                mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": bad_id } }))
                    .await;
            assert_eq!(st, 200);
            assert_eq!(r_err["result"]["isError"], true, "{tool_name} delete id={bad_id} should error");
        }

        let (st, cr3) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": unlocked_args })).await;
        assert_eq!(st, 200);
        assert_ne!(cr3["result"]["isError"], true);
    }

    // Scene reset clears all 3 collections
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await;
    assert_eq!(st, 200);
    for uri in [
        "/api/studio/cryo-vessel-flare/cryogenic-tanks",
        "/api/studio/cryo-vessel-flare/pressure-vessels",
        "/api/studio/cryo-vessel-flare/flare-stacks",
    ] {
        let (st, list) = send_json(&base, "GET", uri, &viewer, None).await;
        assert_eq!(st, 200);
        assert_eq!(list.as_array().unwrap().len(), 0, "{uri} not cleared on reset");
    }
}

#[tokio::test]
async fn phase98_studio_ui_csp_and_modal_dom_checks() {
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");

    assert!(html.contains("id=\"cryo-vessel-flare-tools-modal\""));
    assert!(html.contains("id=\"cvf-ct-create-btn\""));
    assert!(html.contains("id=\"cvf-pv-create-btn\""));
    assert!(html.contains("id=\"cvf-fs-create-btn\""));
    // Verify zero duplicate DOM id="..." attributes across studio_app.html
    let mut seen_ids = std::collections::HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find("id=\"") {
        let after = &rest[pos + 4..];
        if let Some(end) = after.find('"') {
            let id_val = &after[..end];
            assert!(seen_ids.insert(id_val), "duplicate DOM id found: {id_val}");
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    assert!(!html.contains("onclick="));
    assert!(!html.contains("onchange="));
    assert!(!html.contains("onsubmit="));
    assert!(!html.contains("oninput="));
    assert!(!js.contains("innerHTML"));
    assert!(!js.contains("outerHTML"));
    assert!(!js.contains("insertAdjacentHTML"));
    assert!(js.contains("/api/studio/cryo-vessel-flare/cryogenic-tanks"));
    assert!(js.contains("/api/studio/cryo-vessel-flare/pressure-vessels"));
    assert!(js.contains("/api/studio/cryo-vessel-flare/flare-stacks"));
}
