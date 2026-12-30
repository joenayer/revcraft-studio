//! Phase 100 TDD: Aerospace Launch Complex, Wind Tunnel & Spacecraft TVAC Chamber Suite (300 -> 303 MCP tools).
//! - LP #301: `revcraft_manage_launch_pad` (`/api/studio/aerospace-launch/launch-pads`)
//! - WT #302: `revcraft_manage_wind_tunnel` (`/api/studio/aerospace-launch/wind-tunnels`)
//! - TV #303: `revcraft_manage_thermal_vacuum_chamber` (`/api/studio/aerospace-launch/tvac-chambers`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase100.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase100-aerospace-launch-key32!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("aero-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("aero-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("aero-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "aero-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "aero-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "aero-viewer", Role::Viewer, now).expect("set viewer");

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
async fn phase100_launch_pad_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_lp = json!({
        "name": "LC-39A-Heavy-Mount",
        "pad_type": "orbital_heavy_lift",
        "engine_thrust_mn": 35.0,
        "exhaust_velocity_m_s": 3100.0,
        "nozzle_exit_area_m2": 22.0,
        "trench_area_m2": 260.0,
        "deluge_flow_m3_s": 22.0,
        "standoff_distance_m": 1500.0,
        "tnt_equiv_tonnes": 200.0
    });

    // 401 unauth checks
    assert_eq!(send_unauth(&base, "GET", "/api/studio/aerospace-launch/launch-pads", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/aerospace-launch/launch-pads", Some(valid_lp.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/1", None).await.0, 401);
    // 403 Viewer/Reviewer POST
    assert_eq!(send_json(&base, "POST", "/api/studio/aerospace-launch/launch-pads", &viewer, Some(valid_lp.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/aerospace-launch/launch-pads", &reviewer, Some(valid_lp.clone())).await.0, 403);

    // Compliant heavy-lift pad
    let (st, body) = send_json(&base, "POST", "/api/studio/aerospace-launch/launch-pads", &editor, Some(valid_lp)).await;
    assert_eq!(st, 201, "lp create: {body}");
    assert_eq!(body["id"], 1);
    assert_eq!(body["compliant"], true);
    // m_dot = 35e6 / 3100 = 11290.32 kg/s; trench ratio = 260/22 = 11.818 >= 10; deluge ratio = 22000/11290.32 = 1.9486 >= 1.5
    assert!((body["exhaust_mass_flow_kg_s"].as_f64().unwrap() - 11290.3226).abs() < 0.5);
    assert!((body["trench_area_ratio"].as_f64().unwrap() - 11.8182).abs() < 0.01);
    assert!((body["deluge_mass_ratio"].as_f64().unwrap() - 1.9486).abs() < 0.01);
    assert!(body["scaled_distance_m_kg13"].as_f64().unwrap() > 25.0);
    assert!(body["oaspl_db"].as_f64().unwrap() < 135.0);

    // Compliance flip 1: undersized flame trench (< 10x nozzle area)
    let (st, bad_tr) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "Choked-Trench-Pad",
            "pad_type": "orbital_heavy_lift",
            "engine_thrust_mn": 35.0,
            "exhaust_velocity_m_s": 3100.0,
            "nozzle_exit_area_m2": 22.0,
            "trench_area_m2": 100.0,
            "deluge_flow_m3_s": 22.0,
            "standoff_distance_m": 1500.0,
            "tnt_equiv_tonnes": 200.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_tr["compliant"], false);

    // Compliance flip 2: insufficient deluge flow ratio (< 1.5 on heavy lift)
    let (st, bad_deluge) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "Dry-Heavy-Pad",
            "pad_type": "orbital_heavy_lift",
            "engine_thrust_mn": 35.0,
            "exhaust_velocity_m_s": 3100.0,
            "nozzle_exit_area_m2": 22.0,
            "trench_area_m2": 260.0,
            "deluge_flow_m3_s": 5.0,
            "standoff_distance_m": 1500.0,
            "tnt_equiv_tonnes": 200.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_deluge["compliant"], false);

    // Compliance flip 3: IBD blast standoff violation (Z < 15.8 m/kg^(1/3))
    let (st, bad_ibd) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "Close-Standoff-Pad",
            "pad_type": "medium_lift_pad",
            "engine_thrust_mn": 8.0,
            "exhaust_velocity_m_s": 3000.0,
            "nozzle_exit_area_m2": 6.0,
            "trench_area_m2": 60.0,
            "deluge_flow_m3_s": 5.0,
            "standoff_distance_m": 400.0,
            "tnt_equiv_tonnes": 100.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_ibd["compliant"], false);
    assert!(bad_ibd["scaled_distance_m_kg13"].as_f64().unwrap() < 15.8);

    // Compliance flip 4: isolated OASPL > max_oaspl_db (155 dB on small_sat_pad) while trench, deluge, and IBD all pass
    let (st, bad_oaspl) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "Loud-OASPL-Pad",
            "pad_type": "small_sat_pad",
            "engine_thrust_mn": 100.0,
            "exhaust_velocity_m_s": 4500.0,
            "nozzle_exit_area_m2": 100.0,
            "trench_area_m2": 1000.0,
            "deluge_flow_m3_s": 12.0,
            "standoff_distance_m": 130.0,
            "tnt_equiv_tonnes": 0.5
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert!(bad_oaspl["trench_area_ratio"].as_f64().unwrap() >= 6.0);
    assert!(bad_oaspl["deluge_mass_ratio"].as_f64().unwrap() >= 0.5);
    assert!(bad_oaspl["scaled_distance_m_kg13"].as_f64().unwrap() >= 15.87);
    assert!(bad_oaspl["oaspl_db"].as_f64().unwrap() > 155.0);
    assert_eq!(bad_oaspl["compliant"], false);

    // Vertical landing pad allows dry apron (deluge_flow = 0.0) & locked RBAC + Undo/Redo
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "LZ-1-Dry-Landing-Pad",
            "pad_type": "vertical_landing_pad",
            "engine_thrust_mn": 2.5,
            "exhaust_velocity_m_s": 2800.0,
            "nozzle_exit_area_m2": 1.5,
            "trench_area_m2": 10.0,
            "deluge_flow_m3_s": 0.0,
            "standoff_distance_m": 600.0,
            "tnt_equiv_tonnes": 15.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(lk["compliant"], true);
    let lk_id = lk["id"].as_u64().unwrap();

    // CREATE Undo -> Redo
    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/launch-pads", &viewer, None).await.1.as_array().unwrap().len(), 5);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/launch-pads", &viewer, None).await.1.as_array().unwrap().len(), 6);

    // Locked DELETE RBAC matrix + DELETE Undo -> Redo + Unlocked DELETE RBAC
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/launch-pads/{lk_id}"), &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/launch-pads/{lk_id}"), &reviewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/launch-pads/{lk_id}"), &editor, None).await.0, 409);
    let (st, del) = send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/launch-pads/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], lk_id);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/launch-pads", &viewer, None).await.1.as_array().unwrap().len(), 6);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/launch-pads", &viewer, None).await.1.as_array().unwrap().len(), 5);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/1", &reviewer, None).await.0, 403);
    let (st, del1) = send_json(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del1["deleted"]["id"], 1);

    // Validation & bounds
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/9999", &editor, None).await.0, 404);
    for bad_name in [
        "".to_string(),
        "   ".to_string(),
        "L".repeat(121),
        "Bad\nLP".to_string(),
        "Bad\u{202E}LP".to_string(),
        "Bad\u{200B}LP".to_string(),
    ] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/launch-pads",
            &editor,
            Some(json!({
                "name": bad_name,
                "pad_type": "small_sat_pad",
                "engine_thrust_mn": 1.0,
                "exhaust_velocity_m_s": 3000.0,
                "nozzle_exit_area_m2": 1.0,
                "trench_area_m2": 10.0,
                "deluge_flow_m3_s": 1.0,
                "standoff_distance_m": 500.0,
                "tnt_equiv_tonnes": 10.0
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // Inclusive lower & upper bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "L".repeat(120),
            "pad_type": "small_sat_pad",
            "engine_thrust_mn": 0.5,
            "exhaust_velocity_m_s": 2000.0,
            "nozzle_exit_area_m2": 0.2,
            "trench_area_m2": 1.0,
            "deluge_flow_m3_s": 0.0,
            "standoff_distance_m": 50.0,
            "tnt_equiv_tonnes": 0.5
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "LP-Upper-Bounds",
            "pad_type": "orbital_heavy_lift",
            "engine_thrust_mn": 100.0,
            "exhaust_velocity_m_s": 4600.0,
            "nozzle_exit_area_m2": 120.0,
            "trench_area_m2": 2000.0,
            "deluge_flow_m3_s": 60.0,
            "standoff_distance_m": 10000.0,
            "tnt_equiv_tonnes": 2500.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    // Out-of-range & unknown field
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "Bad-LP-Bounds",
            "pad_type": "small_sat_pad",
            "engine_thrust_mn": 0.0,
            "exhaust_velocity_m_s": 3000.0,
            "nozzle_exit_area_m2": 1.0,
            "trench_area_m2": 10.0,
            "deluge_flow_m3_s": 1.0,
            "standoff_distance_m": 500.0,
            "tnt_equiv_tonnes": 10.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "Extra-LP",
            "pad_type": "small_sat_pad",
            "engine_thrust_mn": 1.0,
            "exhaust_velocity_m_s": 3000.0,
            "nozzle_exit_area_m2": 1.0,
            "trench_area_m2": 10.0,
            "deluge_flow_m3_s": 1.0,
            "standoff_distance_m": 500.0,
            "tnt_equiv_tonnes": 10.0,
            "unknown_extra": 1
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase100_wind_tunnel_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_wt = json!({
        "name": "Ames-Subsonic-Tunnel-1",
        "tunnel_type": "subsonic_closed_return",
        "test_width_m": 3.0,
        "test_height_m": 2.5,
        "mach_number": 0.30,
        "stagnation_pressure_kpa": 101.325,
        "stagnation_temp_k": 300.0,
        "contraction_ratio": 9.0,
        "diffuser_recovery": 0.80,
        "model_frontal_area_m2": 0.25
    });

    assert_eq!(send_unauth(&base, "GET", "/api/studio/aerospace-launch/wind-tunnels", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/aerospace-launch/wind-tunnels", Some(valid_wt.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/aerospace-launch/wind-tunnels", &viewer, Some(valid_wt.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/aerospace-launch/wind-tunnels", &reviewer, Some(valid_wt.clone())).await.0, 403);

    // Compliant subsonic wind tunnel (M=0.30, T0=300K, P0=101.325 kPa -> T=294.695K, P=95.197kPa, q=6.00 kPa, blockage=0.0333 <= 0.05)
    let (st, body) = send_json(&base, "POST", "/api/studio/aerospace-launch/wind-tunnels", &editor, Some(valid_wt)).await;
    assert_eq!(st, 201, "wt create: {body}");
    assert_eq!(body["compliant"], true);
    assert!((body["static_temp_k"].as_f64().unwrap() - 294.6955).abs() < 0.05);
    assert!((body["static_pressure_kpa"].as_f64().unwrap() - 95.1965).abs() < 0.1);
    assert!((body["dynamic_pressure_kpa"].as_f64().unwrap() - 5.9974).abs() < 0.05);
    assert!((body["blockage_ratio"].as_f64().unwrap() - (0.25 / 7.5)).abs() < 1e-3);
    assert!(body["unit_reynolds_1e6_m"].as_f64().unwrap() > 6.0 && body["unit_reynolds_1e6_m"].as_f64().unwrap() < 7.5);

    // Compliance flip 1: Mach out of regime for subsonic_closed_return (M=1.10 > 0.80)
    let (st, bad_mach) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "Over-Mach-Subsonic",
            "tunnel_type": "subsonic_closed_return",
            "test_width_m": 3.0,
            "test_height_m": 2.5,
            "mach_number": 1.10,
            "stagnation_pressure_kpa": 101.325,
            "stagnation_temp_k": 300.0,
            "contraction_ratio": 9.0,
            "diffuser_recovery": 0.80,
            "model_frontal_area_m2": 0.20
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_mach["compliant"], false);

    // Compliance flip 2: Solid blockage > 5% on transonic_slotted_wall
    let (st, bad_blk) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "High-Blockage-Transonic",
            "tunnel_type": "transonic_slotted_wall",
            "test_width_m": 2.0,
            "test_height_m": 2.0,
            "mach_number": 0.95,
            "stagnation_pressure_kpa": 150.0,
            "stagnation_temp_k": 310.0,
            "contraction_ratio": 8.0,
            "diffuser_recovery": 0.75,
            "model_frontal_area_m2": 0.40
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_blk["compliant"], false);

    // Compliance flip 3: Pressure-dependent Clausius-Clapeyron liquefaction catches moderate-pressure condensation (M=3.5, P0=5000 kPa, T0=250 K -> T=72.46 K < T_sat(65.5 kPa)=77.9 K)
    let (st, bad_liq) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "Liquefying-Supersonic",
            "tunnel_type": "supersonic_blowdown",
            "test_width_m": 1.2,
            "test_height_m": 1.2,
            "mach_number": 3.5,
            "stagnation_pressure_kpa": 5000.0,
            "stagnation_temp_k": 250.0,
            "contraction_ratio": 6.0,
            "diffuser_recovery": 0.45,
            "model_frontal_area_m2": 0.05
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_liq["compliant"], false);
    assert!(bad_liq["static_temp_k"].as_f64().unwrap() > 55.0 && bad_liq["static_temp_k"].as_f64().unwrap() < 75.0);

    // Compliance flip 4: isolated contraction_ratio < min_cr (3.0 < 6.0 on subsonic_closed_return)
    let (st, bad_cr) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "Low-CR-Subsonic",
            "tunnel_type": "subsonic_closed_return",
            "test_width_m": 3.0,
            "test_height_m": 2.5,
            "mach_number": 0.30,
            "stagnation_pressure_kpa": 101.325,
            "stagnation_temp_k": 300.0,
            "contraction_ratio": 3.0,
            "diffuser_recovery": 0.80,
            "model_frontal_area_m2": 0.20
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_cr["compliant"], false);

    // Locked hypersonic_arc_jet (compliant: M=6.0, T0=1200K -> T=146.3K >> T_sat, compressible + heater drive_power_mw > 50 MW) + Undo/Redo + RBAC
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "Locked-Hypersonic-ArcJet",
            "tunnel_type": "hypersonic_arc_jet",
            "test_width_m": 1.0,
            "test_height_m": 1.0,
            "mach_number": 6.0,
            "stagnation_pressure_kpa": 2500.0,
            "stagnation_temp_k": 1200.0,
            "contraction_ratio": 8.0,
            "diffuser_recovery": 0.50,
            "model_frontal_area_m2": 0.05,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(lk["compliant"], true);
    assert!(lk["drive_power_mw"].as_f64().unwrap() > 50.0, "compressible+heater drive power should exceed 50 MW: {lk}");
    let lk_id = lk["id"].as_u64().unwrap();

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/wind-tunnels", &viewer, None).await.1.as_array().unwrap().len(), 5);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/wind-tunnels", &viewer, None).await.1.as_array().unwrap().len(), 6);

    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/wind-tunnels/{lk_id}"), &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/wind-tunnels/{lk_id}"), &reviewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/wind-tunnels/{lk_id}"), &editor, None).await.0, 409);
    let (st, del) = send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/wind-tunnels/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], lk_id);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/wind-tunnels", &viewer, None).await.1.as_array().unwrap().len(), 6);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/wind-tunnels", &viewer, None).await.1.as_array().unwrap().len(), 5);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/1", &reviewer, None).await.0, 403);
    let (st, del1) = send_json(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del1["deleted"]["id"], 1);

    // Cross-field physical check: model_frontal_area_m2 >= test_width * test_height (both == and >) -> 400
    for bad_area in [1.0_f64, 1.5_f64] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/wind-tunnels",
            &editor,
            Some(json!({
                "name": "Too-Big-Model",
                "tunnel_type": "subsonic_closed_return",
                "test_width_m": 1.0,
                "test_height_m": 1.0,
                "mach_number": 0.3,
                "stagnation_pressure_kpa": 101.325,
                "stagnation_temp_k": 300.0,
                "contraction_ratio": 8.0,
                "diffuser_recovery": 0.80,
                "model_frontal_area_m2": bad_area
            })),
        )
        .await;
        assert_eq!(st, 400);
    }

    // Out-of-range numeric field -> 400 (symmetry check)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "Bad-Mach-WT",
            "tunnel_type": "hypersonic_arc_jet",
            "test_width_m": 1.0,
            "test_height_m": 1.0,
            "mach_number": 15.0,
            "stagnation_pressure_kpa": 2500.0,
            "stagnation_temp_k": 1200.0,
            "contraction_ratio": 8.0,
            "diffuser_recovery": 0.30,
            "model_frontal_area_m2": 0.05
        })),
    )
    .await;
    assert_eq!(st, 400);

    // Symmetric validation & bounds
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/9999", &editor, None).await.0, 404);
    for bad_name in [
        "".to_string(),
        "   ".to_string(),
        "W".repeat(121),
        "Bad\rWT".to_string(),
        "Bad\u{061C}WT".to_string(),
        "Bad\u{2028}WT".to_string(),
    ] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/wind-tunnels",
            &editor,
            Some(json!({
                "name": bad_name,
                "tunnel_type": "subsonic_closed_return",
                "test_width_m": 2.0,
                "test_height_m": 2.0,
                "mach_number": 0.3,
                "stagnation_pressure_kpa": 101.325,
                "stagnation_temp_k": 300.0,
                "contraction_ratio": 8.0,
                "diffuser_recovery": 0.80,
                "model_frontal_area_m2": 0.1
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // Inclusive lower & upper bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "W".repeat(120),
            "tunnel_type": "subsonic_closed_return",
            "test_width_m": 0.3,
            "test_height_m": 0.3,
            "mach_number": 0.05,
            "stagnation_pressure_kpa": 50.0,
            "stagnation_temp_k": 250.0,
            "contraction_ratio": 2.0,
            "diffuser_recovery": 0.30,
            "model_frontal_area_m2": 0.001
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "WT-Upper-Bounds",
            "tunnel_type": "hypersonic_arc_jet",
            "test_width_m": 25.0,
            "test_height_m": 15.0,
            "mach_number": 12.0,
            "stagnation_pressure_kpa": 5000.0,
            "stagnation_temp_k": 2500.0,
            "contraction_ratio": 25.0,
            "diffuser_recovery": 0.95,
            "model_frontal_area_m2": 50.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "Extra-WT",
            "tunnel_type": "subsonic_closed_return",
            "test_width_m": 2.0,
            "test_height_m": 2.0,
            "mach_number": 0.3,
            "stagnation_pressure_kpa": 101.325,
            "stagnation_temp_k": 300.0,
            "contraction_ratio": 8.0,
            "diffuser_recovery": 0.80,
            "model_frontal_area_m2": 0.1,
            "unknown_extra": true
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase100_tvac_chamber_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let valid_tv = json!({
        "name": "JSC-Chamber-A-TVAC",
        "chamber_type": "large_spacecraft_tvac",
        "inside_diameter_m": 4.0,
        "cylinder_length_m": 6.0,
        "target_pressure_pa": 1.0e-4,
        "shroud_temp_k": 80.0,
        "wall_emissivity": 0.85,
        "pumping_speed_l_s": 100000.0,
        "outgassing_flux_pa_m3_s_m2": 1.0e-6,
        "shell_thickness_mm": 16.0,
        "stiffener_spacing_m": 1.5
    });

    assert_eq!(send_unauth(&base, "GET", "/api/studio/aerospace-launch/tvac-chambers", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/aerospace-launch/tvac-chambers", Some(valid_tv.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/aerospace-launch/tvac-chambers", &viewer, Some(valid_tv.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/aerospace-launch/tvac-chambers", &reviewer, Some(valid_tv.clone())).await.0, 403);

    // Compliant TVAC chamber (two-surface grey-body radiative_load_kw > 0 for 80 K cryoshroud cooling)
    let (st, body) = send_json(&base, "POST", "/api/studio/aerospace-launch/tvac-chambers", &editor, Some(valid_tv)).await;
    assert_eq!(st, 201, "tv create: {body}");
    assert_eq!(body["compliant"], true);
    assert!((body["volume_m3"].as_f64().unwrap() - 75.3982).abs() < 0.1);
    assert!((body["surface_area_m2"].as_f64().unwrap() - 100.531).abs() < 0.1);
    assert!(body["equilibrium_pressure_pa"].as_f64().unwrap() <= 1.0e-4);
    assert!(body["radiative_load_kw"].as_f64().unwrap() > 30.0 && body["radiative_load_kw"].as_f64().unwrap() < 36.0);
    assert!(body["buckling_sf"].as_f64().unwrap() > 12.0);

    // Compliance flip 1: outgassing exceeds pumping speed -> equilibrium_pressure_pa > target_pressure_pa
    let (st, bad_vac) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Under-Pumped-TVAC",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 4.0,
            "cylinder_length_m": 6.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 1000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-5,
            "shell_thickness_mm": 16.0,
            "stiffener_spacing_m": 1.5
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_vac["compliant"], false);

    // Compliance flip 2: thin shell vacuum buckling SF < 4.0
    let (st, bad_buck) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Thin-Shell-TVAC",
            "chamber_type": "large_spacecraft_tvac",
            "inside_diameter_m": 4.0,
            "cylinder_length_m": 6.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 100000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 6.0,
            "stiffener_spacing_m": 2.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_buck["compliant"], false);
    assert!(bad_buck["buckling_sf"].as_f64().unwrap() < 4.0);

    // Compliance flip 3: target_pressure_pa > max_target_pa on solar_simulator_tvac (5e-4 > 1.33e-4) while P_eq & buckling pass
    let (st, bad_target) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Lax-Target-SolarSim",
            "chamber_type": "solar_simulator_tvac",
            "inside_diameter_m": 3.0,
            "cylinder_length_m": 4.5,
            "target_pressure_pa": 5.0e-4,
            "shroud_temp_k": 400.0,
            "wall_emissivity": 0.90,
            "pumping_speed_l_s": 120000.0,
            "outgassing_flux_pa_m3_s_m2": 5.0e-7,
            "shell_thickness_mm": 14.0,
            "stiffener_spacing_m": 1.2
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(bad_target["compliant"], false);
    assert!(bad_target["radiative_load_kw"].as_f64().unwrap() < 0.0, "hot-soak 400 K shroud must produce negative radiative_load_kw");

    // Locked solar_simulator_tvac (compliant: <= 1.33e-4 Pa) + Undo/Redo + RBAC
    let (st, lk) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Locked-SolarSim-TVAC",
            "chamber_type": "solar_simulator_tvac",
            "inside_diameter_m": 3.0,
            "cylinder_length_m": 4.5,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 77.0,
            "wall_emissivity": 0.90,
            "pumping_speed_l_s": 120000.0,
            "outgassing_flux_pa_m3_s_m2": 5.0e-7,
            "shell_thickness_mm": 14.0,
            "stiffener_spacing_m": 1.2,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(lk["compliant"], true);
    let lk_id = lk["id"].as_u64().unwrap();

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/tvac-chambers", &viewer, None).await.1.as_array().unwrap().len(), 4);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/tvac-chambers", &viewer, None).await.1.as_array().unwrap().len(), 5);

    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/tvac-chambers/{lk_id}"), &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/tvac-chambers/{lk_id}"), &reviewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/tvac-chambers/{lk_id}"), &editor, None).await.0, 409);
    let (st, del) = send_json(&base, "DELETE", &format!("/api/studio/aerospace-launch/tvac-chambers/{lk_id}"), &admin, None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], lk_id);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/tvac-chambers", &viewer, None).await.1.as_array().unwrap().len(), 5);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/aerospace-launch/tvac-chambers", &viewer, None).await.1.as_array().unwrap().len(), 4);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/1", &reviewer, None).await.0, 403);
    let (st, del1) = send_json(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/1", &editor, None).await;
    assert_eq!(st, 200);
    assert_eq!(del1["deleted"]["id"], 1);

    // Cross-field physical check 1: stiffener_spacing_m > cylinder_length_m -> 400; equality -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Bad-Stiffener-Spacing",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 2.0,
            "cylinder_length_m": 2.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 50000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 12.0,
            "stiffener_spacing_m": 3.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Equal-Stiffener-Length",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 2.0,
            "cylinder_length_m": 2.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 50000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 12.0,
            "stiffener_spacing_m": 2.0
        })),
    )
    .await;
    assert_eq!(st, 201);

    // Cross-field physical check 2: wt_geom_term <= 0.05 -> 400 (d=10, t=16mm -> 0.45*sqrt(0.0016)=0.018, l_s/d=0.05 -> 0.032 <= 0.05)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Invalid-WT-Geom",
            "chamber_type": "large_spacecraft_tvac",
            "inside_diameter_m": 10.0,
            "cylinder_length_m": 10.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 100000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 16.0,
            "stiffener_spacing_m": 0.5
        })),
    )
    .await;
    assert_eq!(st, 400);

    // 304L hoop-yield buckling cap: short/thick shell (d=1.0, t=80mm, l_s=0.3) must be capped at P_y = 2*205000*0.08 = 32800 kPa
    let (st, thick_cap) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Thick-Yield-Capped-TVAC",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 1.0,
            "cylinder_length_m": 2.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 50000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 80.0,
            "stiffener_spacing_m": 0.3
        })),
    )
    .await;
    assert_eq!(st, 201);
    assert!(thick_cap["critical_buckling_kpa"].as_f64().unwrap() <= 32_801.0);

    // Out-of-range numeric symmetry check on TV -> 400
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Out-Of-Range-TV",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 0.5,
            "cylinder_length_m": 2.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 50000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 12.0,
            "stiffener_spacing_m": 1.0
        })),
    )
    .await;
    assert_eq!(st, 400);

    // Symmetric validation & bounds
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/9999", &editor, None).await.0, 404);
    for bad_name in [
        "".to_string(),
        "   ".to_string(),
        "T".repeat(121),
        "Bad\0TV".to_string(),
        "Bad\u{2066}TV".to_string(),
        "Bad\u{2029}TV".to_string(),
    ] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/tvac-chambers",
            &editor,
            Some(json!({
                "name": bad_name,
                "chamber_type": "small_sat_tvac",
                "inside_diameter_m": 2.0,
                "cylinder_length_m": 3.0,
                "target_pressure_pa": 1.0e-4,
                "shroud_temp_k": 80.0,
                "wall_emissivity": 0.85,
                "pumping_speed_l_s": 50000.0,
                "outgassing_flux_pa_m3_s_m2": 1.0e-6,
                "shell_thickness_mm": 12.0,
                "stiffener_spacing_m": 1.0
            })),
        )
        .await;
        assert_eq!(st, 400);
    }
    // Inclusive lower & upper bounds -> 201
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "T".repeat(120),
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 1.0,
            "cylinder_length_m": 1.0,
            "target_pressure_pa": 1.0e-6,
            "shroud_temp_k": 77.0,
            "wall_emissivity": 0.05,
            "pumping_speed_l_s": 500.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-9,
            "shell_thickness_mm": 4.0,
            "stiffener_spacing_m": 0.3
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "TV-Upper-Bounds",
            "chamber_type": "large_spacecraft_tvac",
            "inside_diameter_m": 20.0,
            "cylinder_length_m": 30.0,
            "target_pressure_pa": 1.0,
            "shroud_temp_k": 400.0,
            "wall_emissivity": 0.98,
            "pumping_speed_l_s": 500000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-3,
            "shell_thickness_mm": 80.0,
            "stiffener_spacing_m": 10.0
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "Extra-TV",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 2.0,
            "cylinder_length_m": 3.0,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 50000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 12.0,
            "stiffener_spacing_m": 1.0,
            "unknown_extra": 1
        })),
    )
    .await;
    assert!(st == 400 || st == 422);
}

#[tokio::test]
async fn phase100_dos_512_cap_and_recovery_across_all_three_endpoints() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/launch-pads",
            &editor,
            Some(json!({
                "name": format!("LP-{i}"),
                "pad_type": "medium_lift_pad",
                "engine_thrust_mn": 8.0,
                "exhaust_velocity_m_s": 3000.0,
                "nozzle_exit_area_m2": 6.0,
                "trench_area_m2": 60.0,
                "deluge_flow_m3_s": 5.0,
                "standoff_distance_m": 1000.0,
                "tnt_equiv_tonnes": 80.0
            })),
        )
        .await;
        assert_eq!(st, 201, "lp {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/launch-pads",
        &editor,
        Some(json!({
            "name": "LP-513",
            "pad_type": "medium_lift_pad",
            "engine_thrust_mn": 8.0,
            "exhaust_velocity_m_s": 3000.0,
            "nozzle_exit_area_m2": 6.0,
            "trench_area_m2": 60.0,
            "deluge_flow_m3_s": 5.0,
            "standoff_distance_m": 1000.0,
            "tnt_equiv_tonnes": 80.0
        })),
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/launch-pads/1", &editor, None).await.0, 200);
    assert_eq!(
        send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/launch-pads",
            &editor,
            Some(json!({
                "name": "LP-513-Rec",
                "pad_type": "medium_lift_pad",
                "engine_thrust_mn": 8.0,
                "exhaust_velocity_m_s": 3000.0,
                "nozzle_exit_area_m2": 6.0,
                "trench_area_m2": 60.0,
                "deluge_flow_m3_s": 5.0,
                "standoff_distance_m": 1000.0,
                "tnt_equiv_tonnes": 80.0
            })),
        )
        .await
        .0,
        201
    );

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/wind-tunnels",
            &editor,
            Some(json!({
                "name": format!("WT-{i}"),
                "tunnel_type": "subsonic_closed_return",
                "test_width_m": 3.0,
                "test_height_m": 2.5,
                "mach_number": 0.3,
                "stagnation_pressure_kpa": 101.325,
                "stagnation_temp_k": 300.0,
                "contraction_ratio": 9.0,
                "diffuser_recovery": 0.80,
                "model_frontal_area_m2": 0.25
            })),
        )
        .await;
        assert_eq!(st, 201, "wt {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/wind-tunnels",
        &editor,
        Some(json!({
            "name": "WT-513",
            "tunnel_type": "subsonic_closed_return",
            "test_width_m": 3.0,
            "test_height_m": 2.5,
            "mach_number": 0.3,
            "stagnation_pressure_kpa": 101.325,
            "stagnation_temp_k": 300.0,
            "contraction_ratio": 9.0,
            "diffuser_recovery": 0.80,
            "model_frontal_area_m2": 0.25
        })),
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/wind-tunnels/1", &editor, None).await.0, 200);
    assert_eq!(
        send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/wind-tunnels",
            &editor,
            Some(json!({
                "name": "WT-513-Rec",
                "tunnel_type": "subsonic_closed_return",
                "test_width_m": 3.0,
                "test_height_m": 2.5,
                "mach_number": 0.3,
                "stagnation_pressure_kpa": 101.325,
                "stagnation_temp_k": 300.0,
                "contraction_ratio": 9.0,
                "diffuser_recovery": 0.80,
                "model_frontal_area_m2": 0.25
            })),
        )
        .await
        .0,
        201
    );

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/tvac-chambers",
            &editor,
            Some(json!({
                "name": format!("TV-{i}"),
                "chamber_type": "small_sat_tvac",
                "inside_diameter_m": 3.0,
                "cylinder_length_m": 4.5,
                "target_pressure_pa": 1.0e-4,
                "shroud_temp_k": 80.0,
                "wall_emissivity": 0.85,
                "pumping_speed_l_s": 80000.0,
                "outgassing_flux_pa_m3_s_m2": 1.0e-6,
                "shell_thickness_mm": 14.0,
                "stiffener_spacing_m": 1.2
            })),
        )
        .await;
        assert_eq!(st, 201, "tv {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/aerospace-launch/tvac-chambers",
        &editor,
        Some(json!({
            "name": "TV-513",
            "chamber_type": "small_sat_tvac",
            "inside_diameter_m": 3.0,
            "cylinder_length_m": 4.5,
            "target_pressure_pa": 1.0e-4,
            "shroud_temp_k": 80.0,
            "wall_emissivity": 0.85,
            "pumping_speed_l_s": 80000.0,
            "outgassing_flux_pa_m3_s_m2": 1.0e-6,
            "shell_thickness_mm": 14.0,
            "stiffener_spacing_m": 1.2
        })),
    )
    .await;
    assert_eq!(st, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/aerospace-launch/tvac-chambers/1", &editor, None).await.0, 200);
    assert_eq!(
        send_json(
            &base,
            "POST",
            "/api/studio/aerospace-launch/tvac-chambers",
            &editor,
            Some(json!({
                "name": "TV-513-Rec",
                "chamber_type": "small_sat_tvac",
                "inside_diameter_m": 3.0,
                "cylinder_length_m": 4.5,
                "target_pressure_pa": 1.0e-4,
                "shroud_temp_k": 80.0,
                "wall_emissivity": 0.85,
                "pumping_speed_l_s": 80000.0,
                "outgassing_flux_pa_m3_s_m2": 1.0e-6,
                "shell_thickness_mm": 14.0,
                "stiffener_spacing_m": 1.2
            })),
        )
        .await
        .0,
        201
    );
}

#[tokio::test]
async fn phase100_mcp_dispatch_303_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list_resp) = mcp_call(&base, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 351, "expected 303 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_launch_pad"));
    assert!(names.contains(&"revcraft_manage_wind_tunnel"));
    assert!(names.contains(&"revcraft_manage_thermal_vacuum_chamber"));

    let cases = [
        (
            "revcraft_manage_launch_pad",
            json!({
                "action": "create",
                "name": "MCP-LP-1",
                "pad_type": "orbital_heavy_lift",
                "engine_thrust_mn": 35.0,
                "exhaust_velocity_m_s": 3100.0,
                "nozzle_exit_area_m2": 22.0,
                "trench_area_m2": 260.0,
                "deluge_flow_m3_s": 22.0,
                "standoff_distance_m": 1500.0,
                "tnt_equiv_tonnes": 200.0,
                "locked": true
            }),
        ),
        (
            "revcraft_manage_wind_tunnel",
            json!({
                "action": "create",
                "name": "MCP-WT-1",
                "tunnel_type": "subsonic_closed_return",
                "test_width_m": 3.0,
                "test_height_m": 2.5,
                "mach_number": 0.30,
                "stagnation_pressure_kpa": 101.325,
                "stagnation_temp_k": 300.0,
                "contraction_ratio": 9.0,
                "diffuser_recovery": 0.80,
                "model_frontal_area_m2": 0.25,
                "locked": true
            }),
        ),
        (
            "revcraft_manage_thermal_vacuum_chamber",
            json!({
                "action": "create",
                "name": "MCP-TV-1",
                "chamber_type": "large_spacecraft_tvac",
                "inside_diameter_m": 4.0,
                "cylinder_length_m": 6.0,
                "target_pressure_pa": 1.0e-4,
                "shroud_temp_k": 80.0,
                "wall_emissivity": 0.85,
                "pumping_speed_l_s": 100000.0,
                "outgassing_flux_pa_m3_s_m2": 1.0e-6,
                "shell_thickness_mm": 16.0,
                "stiffener_spacing_m": 1.5,
                "locked": true
            }),
        ),
    ];

    for (tool_name, create_args) in &cases {
        for ro_tok in [&viewer, &reviewer] {
            let (st, r) = mcp_call(&base, ro_tok, "tools/call", json!({ "name": tool_name, "arguments": { "action": "list" } })).await;
            assert_eq!(st, 200);
            assert_ne!(r["result"]["isError"], true);
            let (st, r) = mcp_call(&base, ro_tok, "tools/call", json!({ "name": tool_name, "arguments": create_args })).await;
            assert_eq!(st, 200);
            assert_eq!(r["result"]["isError"], true);
            let (st, r) =
                mcp_call(&base, ro_tok, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": 1 } })).await;
            assert_eq!(st, 200);
            assert_eq!(r["result"]["isError"], true);
        }

        let (st, cr) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": create_args })).await;
        assert_eq!(st, 200);
        assert_ne!(cr["result"]["isError"], true, "{tool_name} editor create: {cr}");
        let lk_id = cr["result"]["structuredContent"]["id"].as_u64().expect("id");

        let (st, dr_ed) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": lk_id } })).await;
        assert_eq!(st, 200);
        assert_eq!(dr_ed["result"]["isError"], true);

        let (st, dr_adm) =
            mcp_call(&base, &admin, "tools/call", json!({ "name": tool_name, "arguments": { "action": "delete", "id": lk_id } })).await;
        assert_eq!(st, 200);
        assert_ne!(dr_adm["result"]["isError"], true);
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
        assert_ne!(dr_unlk["result"]["isError"], true);
        assert_eq!(dr_unlk["result"]["structuredContent"]["deleted"]["id"], unlk_id);

        let mut extra_create = unlocked_args.clone();
        extra_create["unknown_extra"] = json!(1);
        for bad_args in [
            json!({ "action": "delete", "id": 0 }),
            json!({ "action": "delete", "id": 9999 }),
            json!({ "action": "delete", "id": "bad" }),
            json!({ "action": "list", "extra": 1 }),
            json!({ "action": "delete", "id": 1, "extra": 1 }),
            json!({ "action": "update", "id": 1 }),
            extra_create,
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
    assert_eq!(send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await.0, 200);
    for uri in [
        "/api/studio/aerospace-launch/launch-pads",
        "/api/studio/aerospace-launch/wind-tunnels",
        "/api/studio/aerospace-launch/tvac-chambers",
    ] {
        let (st, list) = send_json(&base, "GET", uri, &viewer, None).await;
        assert_eq!(st, 200);
        assert_eq!(list.as_array().unwrap().len(), 0, "{uri} not cleared on reset");
    }
}

#[tokio::test]
async fn phase100_studio_ui_csp_and_modal_dom_checks() {
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");

    assert!(html.contains("id=\"aerospace-launch-tools-modal\""));
    assert!(html.contains("id=\"al-lp-create-btn\""));
    assert!(html.contains("id=\"al-wt-create-btn\""));
    assert!(html.contains("id=\"al-tv-create-btn\""));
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
    assert!(js.contains("/api/studio/aerospace-launch/launch-pads"));
    assert!(js.contains("/api/studio/aerospace-launch/wind-tunnels"));
    assert!(js.contains("/api/studio/aerospace-launch/tvac-chambers"));
}
