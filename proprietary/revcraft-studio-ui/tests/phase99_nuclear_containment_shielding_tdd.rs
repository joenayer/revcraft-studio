//! Phase 99 TDD: Nuclear Containment, Spent Fuel Pool & Radiation Shielding Infrastructure Suite (297 -> 300 MCP tools).
//! - NC #298: `revcraft_manage_nuclear_containment` (`/api/studio/nuclear-shielding/containments`)
//! - SF #299: `revcraft_manage_spent_fuel_pool` (`/api/studio/nuclear-shielding/spent-fuel-pools`)
//! - RS #300: `revcraft_manage_radiation_shield` (`/api/studio/nuclear-shielding/radiation-shields`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase99.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase99-nuclear-containment-key32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("nuclear-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("nuclear-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("nuclear-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "nuclear-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "nuclear-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "nuclear-viewer", Role::Viewer, now)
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
async fn phase99_nuclear_containment_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_nc = json!({
        "name": "Vogtle-Unit3-Containment",
        "containment_type": "prestressed_concrete_dry",
        "inside_diameter_m": 42.0,
        "cylinder_height_m": 45.0,
        "wall_thickness_m": 1.2,
        "design_pressure_kpa": 415.0,
        "prestress_compression_mpa": 9.0,
        "liner_leak_rate_pct_day": 0.08,
        "seismic_pga_g": 0.30
    });

    // 401 unauthenticated checks
    let (st, _) = send_unauth(&base, "GET", "/api/studio/nuclear-shielding/containments", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "POST", "/api/studio/nuclear-shielding/containments", Some(valid_nc.clone())).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "DELETE", "/api/studio/nuclear-shielding/containments/1", None).await;
    assert_eq!(st, 401);

    // Viewer & Reviewer cannot create
    let (st, _) = send_json(&base, "POST", "/api/studio/nuclear-shielding/containments", &viewer, Some(valid_nc.clone())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "POST", "/api/studio/nuclear-shielding/containments", &reviewer, Some(valid_nc.clone())).await;
    assert_eq!(st, 403);

    // Editor creates compliant prestressed concrete containment
    let (st, body) = send_json(&base, "POST", "/api/studio/nuclear-shielding/containments", &editor, Some(valid_nc)).await;
    assert_eq!(st, 201, "nc create: {body}");
    assert_eq!(body["id"], 1);
    assert_eq!(body["compliant"], true);
    let gross_vol = std::f64::consts::FRAC_PI_4 * 42.0 * 42.0 * 45.0 + (std::f64::consts::PI / 12.0) * 42.0_f64.powi(3);
    let expected_vol = 0.80 * gross_vol;
    assert!((body["free_volume_m3"].as_f64().unwrap() - expected_vol).abs() < 2.0);

    // Lamé thick-wall inner hoop stress when R/t < 10 (d=15, t=2.5 -> Ri=7.5, Ro=10, P=0.600 MPa -> 2.1429 MPa vs thin-shell 1.800)
    let (st, thick) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "Thick-Wall-Lame-NC",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": 15.0,
            "cylinder_height_m": 20.0,
            "wall_thickness_m": 2.5,
            "design_pressure_kpa": 600.0,
            "prestress_compression_mpa": 5.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert!((thick["hoop_stress_mpa"].as_f64().unwrap() - 2.1429).abs() < 0.01);

    // IceCondenserConcrete & BoilingWaterMarkIii do NOT subtract tendon prestress (uses_prestress = false)
    let (st, ice_no_ps) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "Ice-NoPrestress-NC",
            "containment_type": "ice_condenser_concrete",
            "inside_diameter_m": 36.0,
            "cylinder_height_m": 40.0,
            "wall_thickness_m": 1.0,
            "design_pressure_kpa": 120.0,
            "prestress_compression_mpa": 10.0,
            "liner_leak_rate_pct_day": 0.20,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert!((ice_no_ps["net_hoop_stress_mpa"].as_f64().unwrap() - ice_no_ps["hoop_stress_mpa"].as_f64().unwrap()).abs() < 1e-4);
    assert_eq!(ice_no_ps["compliant"], false);
    // hoop = 0.415 * 21.0 / 1.2 = 7.2625 MPa; net = 7.2625 - 9.0 = -1.7375 MPa <= 0.0
    assert!((body["hoop_stress_mpa"].as_f64().unwrap() - 7.2625).abs() < 0.01);
    assert!((body["net_hoop_stress_mpa"].as_f64().unwrap() - (-1.7375)).abs() < 0.01);

    // Compliance flip 1: insufficient prestress -> net tension > 0.0 MPa on prestressed_concrete_dry
    let (st, bad_stress) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "Under-Prestressed-NC",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": 42.0,
            "cylinder_height_m": 45.0,
            "wall_thickness_m": 1.2,
            "design_pressure_kpa": 415.0,
            "prestress_compression_mpa": 5.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_stress["compliant"], false);
    assert!(bad_stress["net_hoop_stress_mpa"].as_f64().unwrap() > 0.0);

    // Compliance flip 2: 10 CFR 50 App. J Type A leak rate exceeded (> 0.10%/day)
    let (st, bad_leak) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "High-Leak-Steel-NC",
            "containment_type": "free_standing_steel",
            "inside_diameter_m": 40.0,
            "cylinder_height_m": 45.0,
            "wall_thickness_m": 0.050,
            "design_pressure_kpa": 300.0,
            "prestress_compression_mpa": 0.0,
            "liner_leak_rate_pct_day": 0.15,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_leak["compliant"], false);

    // Compliance flip 3: seismic PGA > 0.50 g SSE screening envelope
    let (st, bad_pga) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "High-PGA-IceCondenser",
            "containment_type": "ice_condenser_concrete",
            "inside_diameter_m": 36.0,
            "cylinder_height_m": 40.0,
            "wall_thickness_m": 1.0,
            "design_pressure_kpa": 120.0,
            "prestress_compression_mpa": 2.0,
            "liner_leak_rate_pct_day": 0.20,
            "seismic_pga_g": 0.65
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_pga["compliant"], false);

    // Locked free_standing_steel containment (compliant) + CREATE undo/redo + full DELETE RBAC matrix + DELETE undo/redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "Locked-AP1000-Steel-Shell",
            "containment_type": "free_standing_steel",
            "inside_diameter_m": 40.0,
            "cylinder_height_m": 45.0,
            "wall_thickness_m": 0.045,
            "design_pressure_kpa": 280.0,
            "prestress_compression_mpa": 10.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(lk["compliant"], true);
    // Steel containment ignores tendon prestress -> net_hoop == hoop = 0.280 * 20.0 / 0.045 = 124.444 MPa <= 138 MPa
    assert!((lk["net_hoop_stress_mpa"].as_f64().unwrap() - lk["hoop_stress_mpa"].as_f64().unwrap()).abs() < 1e-4);
    let lk_id = lk["id"].as_u64().unwrap();

    // CREATE Undo -> Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/nuclear-shielding/containments", &viewer, None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/nuclear-shielding/containments", &viewer, None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 7);

    // Locked DELETE RBAC matrix (Viewer 403, Reviewer 403, Editor 409, Admin 200)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/containments/{lk_id}"), &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/containments/{lk_id}"), &reviewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/containments/{lk_id}"), &editor, None).await;
    assert_eq!(st, 409);
    let (st, del_body) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/containments/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_body["deleted"]["id"], lk_id);

    // DELETE Undo -> Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_du) = send_json(&base, "GET", "/api/studio/nuclear-shielding/containments", &viewer, None).await;
    assert_eq!(list_du.as_array().unwrap().len(), 7);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_dr) = send_json(&base, "GET", "/api/studio/nuclear-shielding/containments", &viewer, None).await;
    assert_eq!(list_dr.as_array().unwrap().len(), 6);

    // Viewer & Reviewer unlocked DELETE -> 403
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/containments/1", &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/containments/1", &reviewer, None).await;
    assert_eq!(st, 403);
    // Editor unlocked DELETE -> 200
    let (st, del_unlk) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/containments/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_unlk["deleted"]["id"], 1);

    // Symmetric validation & boundary checks on NC
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/containments/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/containments/9999", &editor, None).await;
    assert_eq!(st, 404);
    for bad_name in [
        "".to_string(),
        "   ".to_string(),
        "N".repeat(121),
        "Bad\nName".to_string(),
        "Bad\u{202E}Bidi".to_string(),
        "Bad\u{200B}Zwsp".to_string(),
    ] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/containments",
            &editor,
            Some(json!({
                "name": bad_name,
                "containment_type": "boiling_water_mark_iii",
                "inside_diameter_m": 38.0,
                "cylinder_height_m": 42.0,
                "wall_thickness_m": 1.0,
                "design_pressure_kpa": 110.0,
                "prestress_compression_mpa": 2.0,
                "liner_leak_rate_pct_day": 0.20,
                "seismic_pga_g": 0.25
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // 120-char name + inclusive lower bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "N".repeat(120),
            "containment_type": "boiling_water_mark_iii",
            "inside_diameter_m": 15.0,
            "cylinder_height_m": 20.0,
            "wall_thickness_m": 0.025,
            "design_pressure_kpa": 50.0,
            "prestress_compression_mpa": 0.0,
            "liner_leak_rate_pct_day": 0.01,
            "seismic_pga_g": 0.05
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Inclusive upper bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "NC-Upper-Bounds",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": 65.0,
            "cylinder_height_m": 75.0,
            "wall_thickness_m": 2.5,
            "design_pressure_kpa": 600.0,
            "prestress_compression_mpa": 25.0,
            "liner_leak_rate_pct_day": 1.0,
            "seismic_pga_g": 1.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Out-of-range finite domain & unknown field -> 400/422
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "Bad-Bounds-NC",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": -5.0,
            "cylinder_height_m": 45.0,
            "wall_thickness_m": 0.0,
            "design_pressure_kpa": 415.0,
            "prestress_compression_mpa": 9.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "Extra-Field-NC",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": 42.0,
            "cylinder_height_m": 45.0,
            "wall_thickness_m": 1.2,
            "design_pressure_kpa": 415.0,
            "prestress_compression_mpa": 9.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30,
            "unknown_extra": true
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase99_spent_fuel_pool_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_sf = json!({
        "name": "Unit3-Spent-Fuel-Pool",
        "pool_type": "pwr_borated_pool",
        "pool_length_m": 14.0,
        "pool_width_m": 10.0,
        "water_depth_m": 12.5,
        "decay_heat_mw": 6.5,
        "cooling_capacity_mw": 10.0,
        "bulk_water_temp_c": 38.0,
        "submergence_above_fuel_m": 7.2
    });

    // 401 unauthenticated checks
    let (st, _) = send_unauth(&base, "GET", "/api/studio/nuclear-shielding/spent-fuel-pools", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "POST", "/api/studio/nuclear-shielding/spent-fuel-pools", Some(valid_sf.clone())).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/1", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_json(&base, "POST", "/api/studio/nuclear-shielding/spent-fuel-pools", &viewer, Some(valid_sf.clone())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "POST", "/api/studio/nuclear-shielding/spent-fuel-pools", &reviewer, Some(valid_sf.clone())).await;
    assert_eq!(st, 403);

    // Compliant pool
    let (st, body) = send_json(&base, "POST", "/api/studio/nuclear-shielding/spent-fuel-pools", &editor, Some(valid_sf)).await;
    assert_eq!(st, 201, "sf create: {body}");
    assert_eq!(body["compliant"], true);
    // PWR borated pool net water fraction = 0.78 -> 1750 * 0.78 = 1365.0 m3; rho(38 C) ~ 992.98 kg/m3
    assert!((body["water_volume_m3"].as_f64().unwrap() - 1365.0).abs() < 0.1);
    assert!((body["cooling_margin_mw"].as_f64().unwrap() - 3.5).abs() < 1e-4);
    assert!((body["time_to_boil_hr"].as_f64().unwrap() - 15.025).abs() < 0.10);
    assert!((body["boil_off_makeup_m3_hr"].as_f64().unwrap() - 10.818).abs() < 0.05);

    // Compliance flip 1: cooling deficit (cooling_capacity_mw < decay_heat_mw)
    let (st, bad_cool) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Under-Cooled-SFP",
            "pool_type": "pwr_borated_pool",
            "pool_length_m": 14.0,
            "pool_width_m": 10.0,
            "water_depth_m": 12.5,
            "decay_heat_mw": 12.0,
            "cooling_capacity_mw": 10.0,
            "bulk_water_temp_c": 45.0,
            "submergence_above_fuel_m": 7.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_cool["compliant"], false);
    assert!(bad_cool["cooling_margin_mw"].as_f64().unwrap() < 0.0);

    // Compliance flip 2: bulk water temp > 60.0 C
    let (st, bad_temp) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Hot-Bulk-SFP",
            "pool_type": "bwr_demineralized_pool",
            "pool_length_m": 14.0,
            "pool_width_m": 10.0,
            "water_depth_m": 12.5,
            "decay_heat_mw": 5.0,
            "cooling_capacity_mw": 10.0,
            "bulk_water_temp_c": 65.0,
            "submergence_above_fuel_m": 7.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_temp["compliant"], false);

    // Compliance flip 3: insufficient submergence (< 6.0 m)
    let (st, bad_sub) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Low-Submergence-SFP",
            "pool_type": "dry_cask_transfer_bay",
            "pool_length_m": 10.0,
            "pool_width_m": 8.0,
            "water_depth_m": 10.0,
            "decay_heat_mw": 2.0,
            "cooling_capacity_mw": 5.0,
            "bulk_water_temp_c": 35.0,
            "submergence_above_fuel_m": 5.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_sub["compliant"], false);

    // Compliance flip 4: time_to_boil_hr < 4.0 hr
    let (st, bad_ttb) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Fast-Boil-SFP",
            "pool_type": "pwr_borated_pool",
            "pool_length_m": 6.0,
            "pool_width_m": 4.0,
            "water_depth_m": 8.0,
            "decay_heat_mw": 20.0,
            "cooling_capacity_mw": 25.0,
            "bulk_water_temp_c": 58.0,
            "submergence_above_fuel_m": 6.5
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_ttb["compliant"], false);
    assert!(bad_ttb["time_to_boil_hr"].as_f64().unwrap() < 4.0);

    // Locked pool + CREATE undo/redo + full DELETE RBAC + DELETE undo/redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Locked-BWR-Pool",
            "pool_type": "bwr_demineralized_pool",
            "pool_length_m": 15.0,
            "pool_width_m": 11.0,
            "water_depth_m": 12.0,
            "decay_heat_mw": 5.0,
            "cooling_capacity_mw": 9.0,
            "bulk_water_temp_c": 35.0,
            "submergence_above_fuel_m": 7.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    let lk_id = lk["id"].as_u64().unwrap();

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/nuclear-shielding/spent-fuel-pools", &viewer, None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 5);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/nuclear-shielding/spent-fuel-pools", &viewer, None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 6);

    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/spent-fuel-pools/{lk_id}"), &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/spent-fuel-pools/{lk_id}"), &reviewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/spent-fuel-pools/{lk_id}"), &editor, None).await;
    assert_eq!(st, 409);
    let (st, del_body) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/spent-fuel-pools/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_body["deleted"]["id"], lk_id);

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_du) = send_json(&base, "GET", "/api/studio/nuclear-shielding/spent-fuel-pools", &viewer, None).await;
    assert_eq!(list_du.as_array().unwrap().len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_dr) = send_json(&base, "GET", "/api/studio/nuclear-shielding/spent-fuel-pools", &viewer, None).await;
    assert_eq!(list_dr.as_array().unwrap().len(), 5);

    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/1", &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/1", &reviewer, None).await;
    assert_eq!(st, 403);
    // Editor unlocked DELETE -> 200
    let (st, del_unlk) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_unlk["deleted"]["id"], 1);

    // Symmetric validation & boundary checks on SF
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/9999", &editor, None).await;
    assert_eq!(st, 404);
    for bad_name in [
        "".to_string(),
        "   ".to_string(),
        "S".repeat(121),
        "Bad\rName".to_string(),
        "Bad\u{061C}Alm".to_string(),
        "Bad\u{2028}Ls".to_string(),
    ] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/spent-fuel-pools",
            &editor,
            Some(json!({
                "name": bad_name,
                "pool_type": "pwr_borated_pool",
                "pool_length_m": 12.0,
                "pool_width_m": 8.0,
                "water_depth_m": 12.0,
                "decay_heat_mw": 5.0,
                "cooling_capacity_mw": 8.0,
                "bulk_water_temp_c": 35.0,
                "submergence_above_fuel_m": 7.0
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // 120-char name + inclusive lower bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "S".repeat(120),
            "pool_type": "dry_cask_transfer_bay",
            "pool_length_m": 6.0,
            "pool_width_m": 4.0,
            "water_depth_m": 8.0,
            "decay_heat_mw": 0.5,
            "cooling_capacity_mw": 0.5,
            "bulk_water_temp_c": 20.0,
            "submergence_above_fuel_m": 3.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Inclusive upper bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "SF-Upper-Bounds",
            "pool_type": "dry_cask_transfer_bay",
            "pool_length_m": 30.0,
            "pool_width_m": 20.0,
            "water_depth_m": 16.0,
            "decay_heat_mw": 25.0,
            "cooling_capacity_mw": 35.0,
            "bulk_water_temp_c": 95.0,
            "submergence_above_fuel_m": 10.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Physical cross-check: submergence_above_fuel_m >= water_depth_m (both > and exact ==) -> 400
    for bad_sub in [8.0_f64, 8.5_f64] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/spent-fuel-pools",
            &editor,
            Some(json!({
                "name": "Impossible-Submergence",
                "pool_type": "pwr_borated_pool",
                "pool_length_m": 12.0,
                "pool_width_m": 8.0,
                "water_depth_m": 8.0,
                "decay_heat_mw": 5.0,
                "cooling_capacity_mw": 8.0,
                "bulk_water_temp_c": 35.0,
                "submergence_above_fuel_m": bad_sub
            })),
        )
        .await;
        assert_eq!(st, 400, "submergence={bad_sub} should fail against depth=8.0");
    }
    // Standalone single-field finite out-of-range check on SF
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Out-Of-Range-SF",
            "pool_type": "pwr_borated_pool",
            "pool_length_m": -5.0,
            "pool_width_m": 8.0,
            "water_depth_m": 12.0,
            "decay_heat_mw": 0.0,
            "cooling_capacity_mw": 8.0,
            "bulk_water_temp_c": 35.0,
            "submergence_above_fuel_m": 7.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "Extra-Field-SF",
            "pool_type": "pwr_borated_pool",
            "pool_length_m": 12.0,
            "pool_width_m": 8.0,
            "water_depth_m": 12.0,
            "decay_heat_mw": 5.0,
            "cooling_capacity_mw": 8.0,
            "bulk_water_temp_c": 35.0,
            "submergence_above_fuel_m": 7.0,
            "unknown_extra": 99
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase99_radiation_shield_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_rs = json!({
        "name": "Hot-Cell-BioShield-W1",
        "shield_material": "ordinary_concrete",
        "source_activity_tbq": 50.0,
        "gamma_energy_mev": 1.25,
        "shield_thickness_cm": 165.0,
        "standoff_distance_m": 4.0,
        "occupancy_factor": 1.0,
        "dose_limit_usv_hr": 2.5
    });

    // 401 unauthenticated checks
    let (st, _) = send_unauth(&base, "GET", "/api/studio/nuclear-shielding/radiation-shields", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "POST", "/api/studio/nuclear-shielding/radiation-shields", Some(valid_rs.clone())).await;
    assert_eq!(st, 401);
    let (st, _) = send_unauth(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/1", None).await;
    assert_eq!(st, 401);
    let (st, _) = send_json(&base, "POST", "/api/studio/nuclear-shielding/radiation-shields", &viewer, Some(valid_rs.clone())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "POST", "/api/studio/nuclear-shielding/radiation-shields", &reviewer, Some(valid_rs.clone())).await;
    assert_eq!(st, 403);

    // Compliant biological shield
    let (st, body) = send_json(&base, "POST", "/api/studio/nuclear-shielding/radiation-shields", &editor, Some(valid_rs)).await;
    assert_eq!(st, 201, "rs create: {body}");
    assert_eq!(body["compliant"], true);
    assert!(body["shielded_dose_usv_hr"].as_f64().unwrap() <= 2.5);
    assert!(body["tvl_cm"].as_f64().unwrap() > 15.0 && body["tvl_cm"].as_f64().unwrap() < 20.0);

    // Compliance flip 1: thin shield -> shielded dose exceeds dose limit
    let (st, bad_dose) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "Thin-Concrete-Shield",
            "shield_material": "ordinary_concrete",
            "source_activity_tbq": 50.0,
            "gamma_energy_mev": 1.25,
            "shield_thickness_cm": 50.0,
            "standoff_distance_m": 4.0,
            "occupancy_factor": 1.0,
            "dose_limit_usv_hr": 2.5
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_dose["compliant"], false);
    assert!(bad_dose["shielded_dose_usv_hr"].as_f64().unwrap() > 2.5);

    // 10 CFR 20 compliance governed by occupancy-weighted effective_dose_usv_hr <= dose_limit (NO arbitrary >= 1 TVL gate)
    let (st, tiny_ok) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "Low-Source-Poly-Shield",
            "shield_material": "borated_polyethylene",
            "source_activity_tbq": 0.01,
            "gamma_energy_mev": 1.0,
            "shield_thickness_cm": 5.0,
            "standoff_distance_m": 50.0,
            "occupancy_factor": 0.25,
            "dose_limit_usv_hr": 25.0,
            "photon_yield_per_decay": 2.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(tiny_ok["compliant"], true);
    let phys_dose = tiny_ok["shielded_dose_usv_hr"].as_f64().unwrap();
    let eff_dose = tiny_ok["effective_dose_usv_hr"].as_f64().unwrap();
    assert!((eff_dose - phys_dose * 0.25).abs() < 1e-3, "effective_dose must equal shielded_dose * occupancy");

    // Locked lead_plate shield + CREATE undo/redo + full DELETE RBAC + DELETE undo/redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "Locked-Lead-Cask-Wall",
            "shield_material": "lead_plate",
            "source_activity_tbq": 100.0,
            "gamma_energy_mev": 1.0,
            "shield_thickness_cm": 28.0,
            "standoff_distance_m": 3.0,
            "occupancy_factor": 0.5,
            "dose_limit_usv_hr": 2.5,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(lk["shield_material"], "lead_plate");
    assert_eq!(lk["compliant"], true);
    let lk_id = lk["id"].as_u64().unwrap();

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/nuclear-shielding/radiation-shields", &viewer, None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 3);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/nuclear-shielding/radiation-shields", &viewer, None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 4);

    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/radiation-shields/{lk_id}"), &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/radiation-shields/{lk_id}"), &reviewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/radiation-shields/{lk_id}"), &editor, None).await;
    assert_eq!(st, 409);
    let (st, del_body) =
        send_json(&base, "DELETE", &format!("/api/studio/nuclear-shielding/radiation-shields/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_body["deleted"]["id"], lk_id);

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_du) = send_json(&base, "GET", "/api/studio/nuclear-shielding/radiation-shields", &viewer, None).await;
    assert_eq!(list_du.as_array().unwrap().len(), 4);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin, None).await;
    assert_eq!(st, 200);
    let (_, list_dr) = send_json(&base, "GET", "/api/studio/nuclear-shielding/radiation-shields", &viewer, None).await;
    assert_eq!(list_dr.as_array().unwrap().len(), 3);

    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/1", &viewer, None).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/1", &reviewer, None).await;
    assert_eq!(st, 403);
    // Editor unlocked DELETE -> 200
    let (st, del_unlk) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del_unlk["deleted"]["id"], 1);

    // Symmetric validation & boundary checks on RS
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/9999", &editor, None).await;
    assert_eq!(st, 404);
    for bad_name in [
        "".to_string(),
        "   ".to_string(),
        "R".repeat(121),
        "Bad\0Name".to_string(),
        "Bad\u{2066}Lri".to_string(),
        "Bad\u{2029}Ps".to_string(),
    ] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/radiation-shields",
            &editor,
            Some(json!({
                "name": bad_name,
                "shield_material": "carbon_steel",
                "source_activity_tbq": 10.0,
                "gamma_energy_mev": 1.0,
                "shield_thickness_cm": 30.0,
                "standoff_distance_m": 2.0,
                "occupancy_factor": 1.0,
                "dose_limit_usv_hr": 2.5
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // 120-char name + inclusive lower bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "R".repeat(120),
            "shield_material": "barite_heavy_concrete",
            "source_activity_tbq": 0.01,
            "gamma_energy_mev": 0.1,
            "shield_thickness_cm": 1.0,
            "standoff_distance_m": 0.5,
            "occupancy_factor": 0.05,
            "dose_limit_usv_hr": 0.5
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "RS-Upper-Bounds",
            "shield_material": "carbon_steel",
            "source_activity_tbq": 10000.0,
            "gamma_energy_mev": 10.0,
            "shield_thickness_cm": 300.0,
            "standoff_distance_m": 50.0,
            "occupancy_factor": 1.0,
            "dose_limit_usv_hr": 25.0,
            "photon_yield_per_decay": 10.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "Zero-Standoff-RS",
            "shield_material": "lead_plate",
            "source_activity_tbq": -1.0,
            "gamma_energy_mev": 1.0,
            "shield_thickness_cm": 20.0,
            "standoff_distance_m": 0.0,
            "occupancy_factor": 1.0,
            "dose_limit_usv_hr": 2.5
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "Extra-Field-RS",
            "shield_material": "lead_plate",
            "source_activity_tbq": 10.0,
            "gamma_energy_mev": 1.0,
            "shield_thickness_cm": 20.0,
            "standoff_distance_m": 2.0,
            "occupancy_factor": 1.0,
            "dose_limit_usv_hr": 2.5,
            "unknown_extra": 1
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase99_dos_512_cap_and_recovery_across_all_three_endpoints() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/containments",
            &editor,
            Some(json!({
                "name": format!("NC-{i}"),
                "containment_type": "prestressed_concrete_dry",
                "inside_diameter_m": 40.0,
                "cylinder_height_m": 42.0,
                "wall_thickness_m": 1.2,
                "design_pressure_kpa": 400.0,
                "prestress_compression_mpa": 9.0,
                "liner_leak_rate_pct_day": 0.08,
                "seismic_pga_g": 0.30
            })),
        )
        .await;
        assert_eq!(st, 201, "nc {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "NC-513",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": 40.0,
            "cylinder_height_m": 42.0,
            "wall_thickness_m": 1.2,
            "design_pressure_kpa": 400.0,
            "prestress_compression_mpa": 9.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/containments/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/containments",
        &editor,
        Some(json!({
            "name": "NC-513-Recovered",
            "containment_type": "prestressed_concrete_dry",
            "inside_diameter_m": 40.0,
            "cylinder_height_m": 42.0,
            "wall_thickness_m": 1.2,
            "design_pressure_kpa": 400.0,
            "prestress_compression_mpa": 9.0,
            "liner_leak_rate_pct_day": 0.08,
            "seismic_pga_g": 0.30
        })),
    )
    .await;
    assert_eq!(st, 201);

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/spent-fuel-pools",
            &editor,
            Some(json!({
                "name": format!("SF-{i}"),
                "pool_type": "pwr_borated_pool",
                "pool_length_m": 14.0,
                "pool_width_m": 10.0,
                "water_depth_m": 12.0,
                "decay_heat_mw": 6.0,
                "cooling_capacity_mw": 10.0,
                "bulk_water_temp_c": 38.0,
                "submergence_above_fuel_m": 7.0
            })),
        )
        .await;
        assert_eq!(st, 201, "sf {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "SF-513",
            "pool_type": "pwr_borated_pool",
            "pool_length_m": 14.0,
            "pool_width_m": 10.0,
            "water_depth_m": 12.0,
            "decay_heat_mw": 6.0,
            "cooling_capacity_mw": 10.0,
            "bulk_water_temp_c": 38.0,
            "submergence_above_fuel_m": 7.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/spent-fuel-pools/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        &editor,
        Some(json!({
            "name": "SF-513-Recovered",
            "pool_type": "pwr_borated_pool",
            "pool_length_m": 14.0,
            "pool_width_m": 10.0,
            "water_depth_m": 12.0,
            "decay_heat_mw": 6.0,
            "cooling_capacity_mw": 10.0,
            "bulk_water_temp_c": 38.0,
            "submergence_above_fuel_m": 7.0
        })),
    )
    .await;
    assert_eq!(st, 201);

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/nuclear-shielding/radiation-shields",
            &editor,
            Some(json!({
                "name": format!("RS-{i}"),
                "shield_material": "ordinary_concrete",
                "source_activity_tbq": 50.0,
                "gamma_energy_mev": 1.25,
                "shield_thickness_cm": 165.0,
                "standoff_distance_m": 4.0,
                "occupancy_factor": 1.0,
                "dose_limit_usv_hr": 2.5
            })),
        )
        .await;
        assert_eq!(st, 201, "rs {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "RS-513",
            "shield_material": "ordinary_concrete",
            "source_activity_tbq": 50.0,
            "gamma_energy_mev": 1.25,
            "shield_thickness_cm": 165.0,
            "standoff_distance_m": 4.0,
            "occupancy_factor": 1.0,
            "dose_limit_usv_hr": 2.5
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/nuclear-shielding/radiation-shields/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/nuclear-shielding/radiation-shields",
        &editor,
        Some(json!({
            "name": "RS-513-Recovered",
            "shield_material": "ordinary_concrete",
            "source_activity_tbq": 50.0,
            "gamma_energy_mev": 1.25,
            "shield_thickness_cm": 165.0,
            "standoff_distance_m": 4.0,
            "occupancy_factor": 1.0,
            "dose_limit_usv_hr": 2.5
        })),
    )
    .await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn phase99_mcp_dispatch_300_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list_resp) = mcp_call(&base, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 388, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_nuclear_containment"));
    assert!(names.contains(&"revcraft_manage_spent_fuel_pool"));
    assert!(names.contains(&"revcraft_manage_radiation_shield"));

    let cases = [
        (
            "revcraft_manage_nuclear_containment",
            json!({
                "action": "create",
                "name": "MCP-NC-1",
                "containment_type": "prestressed_concrete_dry",
                "inside_diameter_m": 42.0,
                "cylinder_height_m": 45.0,
                "wall_thickness_m": 1.2,
                "design_pressure_kpa": 415.0,
                "prestress_compression_mpa": 9.0,
                "liner_leak_rate_pct_day": 0.08,
                "seismic_pga_g": 0.30,
                "locked": true
            }),
        ),
        (
            "revcraft_manage_spent_fuel_pool",
            json!({
                "action": "create",
                "name": "MCP-SF-1",
                "pool_type": "pwr_borated_pool",
                "pool_length_m": 14.0,
                "pool_width_m": 10.0,
                "water_depth_m": 12.5,
                "decay_heat_mw": 6.5,
                "cooling_capacity_mw": 10.0,
                "bulk_water_temp_c": 38.0,
                "submergence_above_fuel_m": 7.2,
                "locked": true
            }),
        ),
        (
            "revcraft_manage_radiation_shield",
            json!({
                "action": "create",
                "name": "MCP-RS-1",
                "shield_material": "ordinary_concrete",
                "source_activity_tbq": 50.0,
                "gamma_energy_mev": 1.25,
                "shield_thickness_cm": 165.0,
                "standoff_distance_m": 4.0,
                "occupancy_factor": 1.0,
                "dose_limit_usv_hr": 2.5,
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

        let (st, dr_unlk) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": unlk_id } })).await;
        assert_eq!(st, 200);
        assert_ne!(dr_unlk["result"]["isError"], true, "{tool_name} editor unlocked delete: {dr_unlk}");
        assert_eq!(dr_unlk["result"]["structuredContent"]["deleted"]["id"], unlk_id);

        for bad_id in [0_u64, 9999_u64] {
            let (st, r_err) =
                mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": bad_id } }))
                    .await;
            assert_eq!(st, 200);
            assert_eq!(r_err["result"]["isError"], true, "{tool_name} delete id={bad_id} should error");
        }
        // Negative-path MCP strictness: list extra arg, delete extra arg, unsupported action
        for bad_args in [
            json!({ "action": "list", "extra": 1 }),
            json!({ "action": "delete", "id": 1, "extra": 1 }),
            json!({ "action": "update", "id": 1 }),
        ] {
            let (st, r_err) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": bad_args })).await;
            assert_eq!(st, 200);
            assert_eq!(r_err["result"]["isError"], true, "{tool_name} bad args should error");
        }

        let (st, cr3) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": unlocked_args })).await;
        assert_eq!(st, 200);
        assert_ne!(cr3["result"]["isError"], true);
    }

    // Scene reset clears all 3 collections
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await;
    assert_eq!(st, 200);
    for uri in [
        "/api/studio/nuclear-shielding/containments",
        "/api/studio/nuclear-shielding/spent-fuel-pools",
        "/api/studio/nuclear-shielding/radiation-shields",
    ] {
        let (st, list) = send_json(&base, "GET", uri, &viewer, None).await;
        assert_eq!(st, 200);
        assert_eq!(list.as_array().unwrap().len(), 0, "{uri} not cleared on reset");
    }
}

#[tokio::test]
async fn phase99_studio_ui_csp_and_modal_dom_checks() {
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");

    assert!(html.contains("id=\"nuclear-shielding-tools-modal\""));
    assert!(html.contains("id=\"ns-nc-create-btn\""));
    assert!(html.contains("id=\"ns-sf-create-btn\""));
    assert!(html.contains("id=\"ns-rs-create-btn\""));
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
    assert!(js.contains("/api/studio/nuclear-shielding/containments"));
    assert!(js.contains("/api/studio/nuclear-shielding/spent-fuel-pools"));
    assert!(js.contains("/api/studio/nuclear-shielding/radiation-shields"));
}
