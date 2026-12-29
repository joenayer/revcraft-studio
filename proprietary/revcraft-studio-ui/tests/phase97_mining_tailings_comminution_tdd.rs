//! Phase 97 TDD: Mining, Tailings & Ore Processing Infrastructure Suite (291 -> 300 MCP tools).
//! - TS #292: `revcraft_manage_tailings_embankment` (`/api/studio/mining-processing/tailings-embankments`)
//! - MV #293: `revcraft_manage_mine_ventilation` (`/api/studio/mining-processing/mine-ventilations`)
//! - MC #300: `revcraft_manage_ore_comminution` (`/api/studio/mining-processing/ore-comminutions`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase97.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase97-mining-tailings-mill-secret32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("mining-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("mining-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("mining-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "mining-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "mining-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "mining-viewer", Role::Viewer, now)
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

async fn send_text(base: &str, path: &str, token: &str) -> (u16, String) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = hyper::Request::builder()
        .method("GET")
        .uri(path)
        .header("host", addr)
        .header("authorization", format!("Bearer {token}"))
        .body(Full::new(Bytes::new()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&raw).into_owned())
}

async fn mcp_call(base: &str, token: &str, id: u64, method: &str, params: Value) -> (u16, Value) {
    send_json(base, "POST", "/api/studio/mcp", token, Some(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))).await
}

fn ts_valid_payload() -> Value {
    json!({
        "name": "Escondida-TSF-North",
        "raise_method": "downstream",
        "embankment_height_m": 40.0,
        "downstream_slope_h_to_v": 3.0,
        "crest_width_m": 12.0,
        "friction_angle_deg": 32.0,
        "cohesion_kpa": 10.0,
        "unit_weight_kn_m3": 19.0,
        "pore_pressure_ratio_ru": 0.20,
        "seismic_coeff_kh": 0.10,
        "beach_width_m": 120.0,
        "hydraulic_conductivity_m_s": 1e-6,
        "locked": false
    })
}

fn mv_valid_payload() -> Value {
    json!({
        "name": "Level-1200-Main-Drift",
        "airway_type": "shotcrete_main_drift",
        "airflow_m3_s": 120.0,
        "airway_length_m": 800.0,
        "cross_section_area_m2": 24.0,
        "perimeter_m": 20.0,
        "atkinson_k_kg_m3": 0.008,
        "air_density_kg_m3": 1.25,
        "shock_loss_factor_x": 1.5,
        "fan_total_efficiency": 0.78,
        "diesel_fleet_kw": 1200.0,
        "locked": false
    })
}

fn mc_valid_payload() -> Value {
    json!({
        "name": "Line-1-Ball-Mill-7m",
        "circuit_type": "ball_mill_closed",
        "throughput_tph": 850.0,
        "bond_work_index_kwh_t": 14.5,
        "feed_f80_um": 2500.0,
        "product_p80_um": 106.0,
        "mill_diameter_m": 7.0,
        "mill_speed_rpm": 12.0,
        "installed_motor_kw": 12000.0,
        "drivetrain_efficiency": 0.94,
        "circulating_load_pct": 250.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase97_tailings_embankment_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    // 401 unauthenticated checks
    let (st_u_g, _) = send_unauth(&base, "GET", "/api/studio/mining-processing/tailings-embankments", None).await;
    assert_eq!(st_u_g, 401);
    let (st_u_p, _) = send_unauth(&base, "POST", "/api/studio/mining-processing/tailings-embankments", Some(ts_valid_payload())).await;
    assert_eq!(st_u_p, 401);
    let (st_u_d, _) = send_unauth(&base, "DELETE", "/api/studio/mining-processing/tailings-embankments/1", None).await;
    assert_eq!(st_u_d, 401);

    // 403 viewer/reviewer POST checks
    let (st_v, _) = send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &viewer, Some(ts_valid_payload())).await;
    assert_eq!(st_v, 403);
    let (st_r, _) =
        send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &reviewer, Some(ts_valid_payload())).await;
    assert_eq!(st_r, 403);

    // Create valid downstream TSF embankment
    let (st, created) =
        send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &editor, Some(ts_valid_payload())).await;
    assert_eq!(st, 201, "create failed: {created}");
    let id = created["id"].as_u64().expect("id");
    assert_eq!(id, 1);
    let fs_static = created["fs_static"].as_f64().expect("fs_static");
    let fs_seismic = created["fs_seismic"].as_f64().expect("fs_seismic");
    let seepage = created["seepage_m3_day_m"].as_f64().expect("seepage");
    assert!((fs_static - 1.5457).abs() < 0.01, "unexpected fs_static {fs_static}");
    assert!((fs_seismic - 1.1410).abs() < 0.01, "unexpected fs_seismic {fs_seismic}");
    assert!(seepage > 0.0 && seepage < 5.0, "unexpected seepage {seepage}");
    assert_eq!(created["compliant"], true);

    // Category compliance flip: Upstream requires beach >= 150m & fs_seismic >= 1.15
    let mut up_fail = ts_valid_payload();
    up_fail["name"] = json!("Upstream-Short-Beach");
    up_fail["raise_method"] = json!("upstream");
    up_fail["beach_width_m"] = json!(120.0);
    let (st_uf, uf_rec) = send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &editor, Some(up_fail)).await;
    assert_eq!(st_uf, 201);
    assert_eq!(uf_rec["compliant"], false);

    // Filtered dry stack with 0m beach width is compliant when FS passes
    let mut dry = ts_valid_payload();
    dry["name"] = json!("Filtered-Dry-Stack-1");
    dry["raise_method"] = json!("filtered_dry_stack");
    dry["beach_width_m"] = json!(0.0);
    let (st_dry, dry_rec) = send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &editor, Some(dry)).await;
    assert_eq!(st_dry, 201);
    assert_eq!(dry_rec["compliant"], true);

    // Viewer & Reviewer DELETE -> 403
    let (st_dv, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/tailings-embankments/{id}"), &viewer, None).await;
    assert_eq!(st_dv, 403);
    let (st_dr, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/tailings-embankments/{id}"), &reviewer, None).await;
    assert_eq!(st_dr, 403);

    // Undo / Redo on CREATE
    let (st_u, _) = send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(st_u, 200);
    let (_, list_after_undo) = send_json(&base, "GET", "/api/studio/mining-processing/tailings-embankments", &viewer, None).await;
    assert_eq!(list_after_undo["count"], 2);
    let (st_rd, _) = send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(st_rd, 200);
    let (_, list_after_redo) = send_json(&base, "GET", "/api/studio/mining-processing/tailings-embankments", &viewer, None).await;
    assert_eq!(list_after_redo["count"], 3);

    // DELETE + Undo / Redo on DELETE (verify { "deleted": record } envelope parity)
    let (st_del, del_body) =
        send_json(&base, "DELETE", &format!("/api/studio/mining-processing/tailings-embankments/{id}"), &editor, None).await;
    assert_eq!(st_del, 200);
    assert_eq!(del_body["deleted"]["id"], id);
    let (_, after_del) = send_json(&base, "GET", "/api/studio/mining-processing/tailings-embankments", &viewer, None).await;
    assert_eq!(after_del["count"], 2);
    let (st_ud, _) = send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(st_ud, 200);
    let (_, after_ud) = send_json(&base, "GET", "/api/studio/mining-processing/tailings-embankments", &viewer, None).await;
    assert_eq!(after_ud["count"], 3);
    let (st_rdd, _) = send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(st_rdd, 200);
    let (_, after_rdd) = send_json(&base, "GET", "/api/studio/mining-processing/tailings-embankments", &viewer, None).await;
    assert_eq!(after_rdd["count"], 2);

    // Locked 409 guard: Editor blocked, Admin succeeds
    let mut locked_p = ts_valid_payload();
    locked_p["name"] = json!("Locked-TSF");
    locked_p["locked"] = json!(true);
    let (st_l, locked_rec) = send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &editor, Some(locked_p)).await;
    assert_eq!(st_l, 201);
    let lid = locked_rec["id"].as_u64().expect("lid");
    let (st_le, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/tailings-embankments/{lid}"), &editor, None).await;
    assert_eq!(st_le, 409);
    let (st_la, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/tailings-embankments/{lid}"), &admin, None).await;
    assert_eq!(st_la, 200);

    // id == 0 -> 400, missing -> 404
    let (st_z, _) = send_json(&base, "DELETE", "/api/studio/mining-processing/tailings-embankments/0", &editor, None).await;
    assert_eq!(st_z, 400);
    let (st_nf, _) = send_json(&base, "DELETE", "/api/studio/mining-processing/tailings-embankments/99999", &editor, None).await;
    assert_eq!(st_nf, 404);
}

#[tokio::test]
async fn phase97_mine_ventilation_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    // 401 unauthenticated checks
    let (st_u_g, _) = send_unauth(&base, "GET", "/api/studio/mining-processing/mine-ventilations", None).await;
    assert_eq!(st_u_g, 401);
    let (st_u_p, _) = send_unauth(&base, "POST", "/api/studio/mining-processing/mine-ventilations", Some(mv_valid_payload())).await;
    assert_eq!(st_u_p, 401);
    let (st_u_d, _) = send_unauth(&base, "DELETE", "/api/studio/mining-processing/mine-ventilations/1", None).await;
    assert_eq!(st_u_d, 401);

    // 403 checks
    let (st_v, _) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &viewer, Some(mv_valid_payload())).await;
    assert_eq!(st_v, 403);
    let (st_r, _) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &reviewer, Some(mv_valid_payload())).await;
    assert_eq!(st_r, 403);

    // Valid main drift
    let (st, rec) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(mv_valid_payload())).await;
    assert_eq!(st, 201, "create failed: {rec}");
    let id = rec["id"].as_u64().expect("id");
    assert!((rec["air_velocity_m_s"].as_f64().expect("v") - 5.0).abs() < 1e-4);
    // R_friction = (0.008 * 800 * 20 / 24^3) * (1.25 / 1.2) = 0.0096450617
    // dP_friction = R * 120^2 = 138.8889 Pa; dP_shock = 1.5 * 0.5 * 1.25 * 25 = 23.4375 Pa; total = 162.3264 Pa
    let dp_tot = rec["total_pressure_pa"].as_f64().expect("dp");
    assert!((dp_tot - 162.3264).abs() < 0.05, "unexpected dp_tot {dp_tot}");
    let fan_kw = rec["fan_shaft_power_kw"].as_f64().expect("fan_kw");
    assert!((fan_kw - (162.3264 * 120.0 / 1000.0 / 0.78)).abs() < 0.1, "unexpected fan_kw {fan_kw}");
    assert!((rec["required_diesel_airflow_m3_s"].as_f64().expect("diesel") - 72.0).abs() < 1e-4);
    assert_eq!(rec["compliant"], true);

    // Category compliance flip: ProductionStope max velocity is 4.0 m/s (v=5.0 fails)
    let mut stope = mv_valid_payload();
    stope["name"] = json!("Stope-Overspeed");
    stope["airway_type"] = json!("production_stope");
    let (st_s, s_rec) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(stope)).await;
    assert_eq!(st_s, 201);
    assert_eq!(s_rec["compliant"], false);

    // Compliance flip: diesel dilution failure (3000 kW * 0.06 = 180 m^3/s > 120 m^3/s)
    let mut diesel_fail = mv_valid_payload();
    diesel_fail["name"] = json!("Diesel-Underflow");
    diesel_fail["diesel_fleet_kw"] = json!(3000.0);
    let (st_df, df_rec) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(diesel_fail)).await;
    assert_eq!(st_df, 201);
    assert_eq!(df_rec["compliant"], false);

    // Compliance flip: total pressure drop > 6000 Pa failure
    let mut dp_fail = mv_valid_payload();
    dp_fail["name"] = json!("High-Pressure-Drift");
    dp_fail["airway_length_m"] = json!(12000.0);
    dp_fail["atkinson_k_kg_m3"] = json!(0.028);
    let (st_dp, dp_rec) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(dp_fail)).await;
    assert_eq!(st_dp, 201);
    assert!(dp_rec["total_pressure_pa"].as_f64().expect("dp") > 6000.0);
    assert_eq!(dp_rec["compliant"], false);

    // CREATE Undo / Redo on MV
    let (st_uc, _) = send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(st_uc, 200);
    let (_, list_uc) = send_json(&base, "GET", "/api/studio/mining-processing/mine-ventilations", &viewer, None).await;
    assert_eq!(list_uc["count"], 3);
    let (st_rc, _) = send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(st_rc, 200);
    let (_, list_rc) = send_json(&base, "GET", "/api/studio/mining-processing/mine-ventilations", &viewer, None).await;
    assert_eq!(list_rc["count"], 4);

    // Cross-field isoperimetric check: perimeter too small for area (in-range individually: area=80, perim=20 < sqrt(4*pi*80)=31.7)
    let mut bad_iso = mv_valid_payload();
    bad_iso["name"] = json!("Bad-Isoperimetric");
    bad_iso["cross_section_area_m2"] = json!(80.0);
    bad_iso["perimeter_m"] = json!(20.0);
    let (st_iso, iso_err) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(bad_iso)).await;
    assert_eq!(st_iso, 400);
    assert!(iso_err.to_string().contains("isoperimetric"), "expected isoperimetric error, got: {iso_err}");

    // Viewer & Reviewer DELETE -> 403
    let (st_dv, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/mine-ventilations/{id}"), &viewer, None).await;
    assert_eq!(st_dv, 403);
    let (st_dr, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/mine-ventilations/{id}"), &reviewer, None).await;
    assert_eq!(st_dr, 403);

    // DELETE + Undo / Redo (verify { "deleted": record } envelope parity)
    let (st_d, del_mv) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/mine-ventilations/{id}"), &editor, None).await;
    assert_eq!(st_d, 200);
    assert_eq!(del_mv["deleted"]["id"], id);
    let (st_u, _) = send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(st_u, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/mining-processing/mine-ventilations", &viewer, None).await;
    assert_eq!(list_u["count"], 4);
    let (st_rd, _) = send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(st_rd, 200);
    let (_, list_rd) = send_json(&base, "GET", "/api/studio/mining-processing/mine-ventilations", &viewer, None).await;
    assert_eq!(list_rd["count"], 3);

    // Locked 409 guard
    let mut lk = mv_valid_payload();
    lk["name"] = json!("Locked-Vent");
    lk["locked"] = json!(true);
    let (st_l, lrec) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(lk)).await;
    assert_eq!(st_l, 201);
    let lid = lrec["id"].as_u64().expect("lid");
    let (st_le, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/mine-ventilations/{lid}"), &editor, None).await;
    assert_eq!(st_le, 409);
    let (st_la, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/mine-ventilations/{lid}"), &admin, None).await;
    assert_eq!(st_la, 200);

    let (st_z, _) = send_json(&base, "DELETE", "/api/studio/mining-processing/mine-ventilations/0", &editor, None).await;
    assert_eq!(st_z, 400);
    let (st_nf, _) = send_json(&base, "DELETE", "/api/studio/mining-processing/mine-ventilations/99999", &editor, None).await;
    assert_eq!(st_nf, 404);
}

#[tokio::test]
async fn phase97_ore_comminution_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    // 401 unauthenticated checks
    let (st_u_g, _) = send_unauth(&base, "GET", "/api/studio/mining-processing/ore-comminutions", None).await;
    assert_eq!(st_u_g, 401);
    let (st_u_p, _) = send_unauth(&base, "POST", "/api/studio/mining-processing/ore-comminutions", Some(mc_valid_payload())).await;
    assert_eq!(st_u_p, 401);
    let (st_u_d, _) = send_unauth(&base, "DELETE", "/api/studio/mining-processing/ore-comminutions/1", None).await;
    assert_eq!(st_u_d, 401);

    // 403 checks
    let (st_v, _) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &viewer, Some(mc_valid_payload())).await;
    assert_eq!(st_v, 403);
    let (st_r, _) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &reviewer, Some(mc_valid_payload())).await;
    assert_eq!(st_r, 403);

    // Valid closed-circuit ball mill
    let (st, rec) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(mc_valid_payload())).await;
    assert_eq!(st, 201, "create failed: {rec}");
    let id = rec["id"].as_u64().expect("id");
    // Bond W = 10 * 14.5 * (1/sqrt(106) - 1/sqrt(2500)) = 145 * (0.097128586 - 0.02) = 11.1836 kWh/t
    let w_spec = rec["specific_energy_kwh_t"].as_f64().expect("w_spec");
    assert!((w_spec - 11.1836).abs() < 0.02, "unexpected w_spec {w_spec}");
    let p_motor = rec["required_motor_kw"].as_f64().expect("p_motor");
    assert!((p_motor - (11.1836 * 850.0 / 0.94)).abs() < 5.0, "unexpected p_motor {p_motor}");
    let nc = rec["critical_speed_rpm"].as_f64().expect("nc");
    assert!((nc - (42.2996 / 7.0_f64.sqrt())).abs() < 0.05, "unexpected nc {nc}");
    assert_eq!(rec["compliant"], true);

    // Cross-field checks: product_p80_um == feed_f80_um AND product_p80_um > feed_f80_um (both in-range individually)
    for (label, f80, p80) in [("Bad-P80-Eq", 500.0, 500.0), ("Bad-P80-Gt", 500.0, 600.0)] {
        let mut bad_p80 = mc_valid_payload();
        bad_p80["name"] = json!(label);
        bad_p80["feed_f80_um"] = json!(f80);
        bad_p80["product_p80_um"] = json!(p80);
        let (st_bp, bp_err) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(bad_p80)).await;
        assert_eq!(st_bp, 400);
        assert!(bp_err.to_string().contains("product_p80_um"), "expected product_p80_um error, got: {bp_err}");
    }

    // Category compliance flip: RodMillOpen (Ef=1.20) pushes motor utilization over 0.95
    let mut rod = mc_valid_payload();
    rod["name"] = json!("RodMill-Overload");
    rod["circuit_type"] = json!("rod_mill_open");
    let (st_rod, rod_rec) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(rod)).await;
    assert_eq!(st_rod, 201);
    assert_eq!(rod_rec["compliant"], false);

    // Compliance flips: tumbling-mill critical speed too low (< 0.55 Nc) and too high (> 0.82 Nc)
    let mut slow_mill = mc_valid_payload();
    slow_mill["name"] = json!("BallMill-TooSlow");
    slow_mill["mill_speed_rpm"] = json!(6.0);
    let (st_sl, sl_rec) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(slow_mill)).await;
    assert_eq!(st_sl, 201);
    assert_eq!(sl_rec["compliant"], false);

    let mut fast_mill = mc_valid_payload();
    fast_mill["name"] = json!("BallMill-TooFast");
    fast_mill["mill_speed_rpm"] = json!(15.0);
    let (st_fa, fa_rec) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(fast_mill)).await;
    assert_eq!(st_fa, 201);
    assert_eq!(fa_rec["compliant"], false);

    // CREATE Undo / Redo on MC
    let (st_uc, _) = send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(st_uc, 200);
    let (_, list_uc) = send_json(&base, "GET", "/api/studio/mining-processing/ore-comminutions", &viewer, None).await;
    assert_eq!(list_uc["count"], 3);
    let (st_rc, _) = send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(st_rc, 200);
    let (_, list_rc) = send_json(&base, "GET", "/api/studio/mining-processing/ore-comminutions", &viewer, None).await;
    assert_eq!(list_rc["count"], 4);

    // Viewer & Reviewer DELETE -> 403
    let (st_dv, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/ore-comminutions/{id}"), &viewer, None).await;
    assert_eq!(st_dv, 403);
    let (st_dr, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/ore-comminutions/{id}"), &reviewer, None).await;
    assert_eq!(st_dr, 403);

    // DELETE + Undo / Redo (verify { "deleted": record } envelope parity)
    let (st_d, del_mc) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/ore-comminutions/{id}"), &editor, None).await;
    assert_eq!(st_d, 200);
    assert_eq!(del_mc["deleted"]["id"], id);
    let (st_u, _) = send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await;
    assert_eq!(st_u, 200);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/mining-processing/ore-comminutions", &viewer, None).await;
    assert_eq!(list_u["count"], 4);
    let (st_rd, _) = send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await;
    assert_eq!(st_rd, 200);
    let (_, list_rd) = send_json(&base, "GET", "/api/studio/mining-processing/ore-comminutions", &viewer, None).await;
    assert_eq!(list_rd["count"], 3);

    // Locked 409 guard
    let mut lk = mc_valid_payload();
    lk["name"] = json!("Locked-Mill");
    lk["locked"] = json!(true);
    let (st_l, lrec) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(lk)).await;
    assert_eq!(st_l, 201);
    let lid = lrec["id"].as_u64().expect("lid");
    let (st_le, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/ore-comminutions/{lid}"), &editor, None).await;
    assert_eq!(st_le, 409);
    let (st_la, _) = send_json(&base, "DELETE", &format!("/api/studio/mining-processing/ore-comminutions/{lid}"), &admin, None).await;
    assert_eq!(st_la, 200);

    let (st_z, _) = send_json(&base, "DELETE", "/api/studio/mining-processing/ore-comminutions/0", &editor, None).await;
    assert_eq!(st_z, 400);
    let (st_nf, _) = send_json(&base, "DELETE", "/api/studio/mining-processing/ore-comminutions/99999", &editor, None).await;
    assert_eq!(st_nf, 404);
}

#[tokio::test]
async fn phase97_validation_bounds_names_and_unknown_fields() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    // Name validation (empty, whitespace, >120 chars, control chars; exact 120-char accepted) + unknown field across all 3 endpoints
    let long_name = "M".repeat(121);
    let exact_120 = "N".repeat(120);
    for (path, payload) in [
        ("/api/studio/mining-processing/tailings-embankments", ts_valid_payload()),
        ("/api/studio/mining-processing/mine-ventilations", mv_valid_payload()),
        ("/api/studio/mining-processing/ore-comminutions", mc_valid_payload()),
    ] {
        for bad_name in ["", "   ", long_name.as_str(), "Bad\nName", "Bad\x07Name"] {
            let mut p = payload.clone();
            p["name"] = json!(bad_name);
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, 400, "expected 400 for bad name on {path}");
        }
        let mut ok_120 = payload.clone();
        ok_120["name"] = json!(exact_120.as_str());
        let (st_ok, _) = send_json(&base, "POST", path, &editor, Some(ok_120)).await;
        assert_eq!(st_ok, 201, "expected 201 for exact 120-char name on {path}");
        let mut unk = payload.clone();
        unk["unexpected_extra_field"] = json!(true);
        let (st_u, body_u) = send_json(&base, "POST", path, &editor, Some(unk)).await;
        assert!(st_u == 400 || st_u == 422, "expected 400/422 for unknown field on {path}, got {st_u}: {body_u}");
    }

    // Inclusive boundary acceptance spot-checks on TS, MV, MC
    let mut ts_edge = ts_valid_payload();
    ts_edge["name"] = json!("TS-MinMax-Edge");
    ts_edge["embankment_height_m"] = json!(5.0);
    ts_edge["cohesion_kpa"] = json!(0.0);
    ts_edge["seismic_coeff_kh"] = json!(0.0);
    ts_edge["beach_width_m"] = json!(2000.0);
    let (st_te, _) = send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &editor, Some(ts_edge)).await;
    assert_eq!(st_te, 201);

    let mut mv_edge = mv_valid_payload();
    mv_edge["name"] = json!("MV-MinMax-Edge");
    mv_edge["airflow_m3_s"] = json!(5.0);
    mv_edge["shock_loss_factor_x"] = json!(0.0);
    mv_edge["diesel_fleet_kw"] = json!(0.0);
    let (st_me, _) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(mv_edge)).await;
    assert_eq!(st_me, 201);

    let mut mc_edge = mc_valid_payload();
    mc_edge["name"] = json!("MC-MinMax-Edge");
    mc_edge["throughput_tph"] = json!(10.0);
    mc_edge["circulating_load_pct"] = json!(0.0);
    let (st_ce, _) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(mc_edge)).await;
    assert_eq!(st_ce, 201);

    // Symmetric lower & upper bounds on TS
    for (field, low, high) in [
        ("embankment_height_m", 4.9, 300.1),
        ("downstream_slope_h_to_v", 1.1, 8.1),
        ("crest_width_m", 3.9, 50.1),
        ("friction_angle_deg", 14.9, 45.1),
        ("cohesion_kpa", -0.1, 150.1),
        ("unit_weight_kn_m3", 13.9, 26.1),
        ("pore_pressure_ratio_ru", -0.01, 0.66),
        ("seismic_coeff_kh", -0.01, 0.41),
        ("beach_width_m", -0.1, 2000.1),
        ("hydraulic_conductivity_m_s", 1e-10, 0.02),
    ] {
        for bad in [low, high] {
            let mut p = ts_valid_payload();
            p[field] = json!(bad);
            let (st, _) = send_json(&base, "POST", "/api/studio/mining-processing/tailings-embankments", &editor, Some(p)).await;
            assert_eq!(st, 400, "TS {field}={bad} should be 400");
        }
    }

    // Symmetric lower & upper bounds on MV
    for (field, low, high) in [
        ("airflow_m3_s", 4.9, 1000.1),
        ("airway_length_m", 9.9, 15000.1),
        ("cross_section_area_m2", 1.9, 120.1),
        ("perimeter_m", 4.9, 50.1),
        ("atkinson_k_kg_m3", 0.0019, 0.0301),
        ("air_density_kg_m3", 0.79, 1.51),
        ("shock_loss_factor_x", -0.1, 20.1),
        ("fan_total_efficiency", 0.44, 0.91),
        ("diesel_fleet_kw", -0.1, 5000.1),
    ] {
        for bad in [low, high] {
            let mut p = mv_valid_payload();
            p[field] = json!(bad);
            let (st, _) = send_json(&base, "POST", "/api/studio/mining-processing/mine-ventilations", &editor, Some(p)).await;
            assert_eq!(st, 400, "MV {field}={bad} should be 400");
        }
    }

    // Symmetric lower & upper bounds on MC
    for (field, low, high) in [
        ("throughput_tph", 9.9, 10000.1),
        ("bond_work_index_kwh_t", 4.9, 35.1),
        ("feed_f80_um", 99.9, 250000.1),
        ("product_p80_um", 14.9, 25000.1),
        ("mill_diameter_m", 1.4, 14.1),
        ("mill_speed_rpm", 4.9, 40.1),
        ("installed_motor_kw", 99.9, 40000.1),
        ("drivetrain_efficiency", 0.84, 0.99),
        ("circulating_load_pct", -0.1, 500.1),
    ] {
        for bad in [low, high] {
            let mut p = mc_valid_payload();
            p[field] = json!(bad);
            let (st, _) = send_json(&base, "POST", "/api/studio/mining-processing/ore-comminutions", &editor, Some(p)).await;
            assert_eq!(st, 400, "MC {field}={bad} should be 400");
        }
    }
}

#[tokio::test]
async fn phase97_mcp_dispatch_294_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st_l, list_resp) = mcp_call(&base, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_l, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 336, "expected 303 MCP tools, got {}", tools.len());
    for expected in ["revcraft_manage_tailings_embankment", "revcraft_manage_mine_ventilation", "revcraft_manage_ore_comminution"] {
        assert!(tools.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
    }

    let cases: [(&str, Value); 3] = [
        ("revcraft_manage_tailings_embankment", {
            let mut v = ts_valid_payload();
            v["action"] = json!("create");
            v
        }),
        ("revcraft_manage_mine_ventilation", {
            let mut v = mv_valid_payload();
            v["action"] = json!("create");
            v
        }),
        ("revcraft_manage_ore_comminution", {
            let mut v = mc_valid_payload();
            v["action"] = json!("create");
            v
        }),
    ];

    for (idx, (tool, create_args)) in cases.iter().enumerate() {
        let base_id = (idx as u64 + 1) * 100;

        // Viewer & Reviewer can list
        let (_, l0) = mcp_call(&base, &viewer, base_id, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
        assert_eq!(l0["result"]["structuredContent"]["count"], 0);
        let (_, rl0) = mcp_call(&base, &reviewer, base_id + 20, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
        assert_eq!(rl0["result"]["structuredContent"]["count"], 0);

        // Viewer & Reviewer cannot create
        let (_, vc) = mcp_call(&base, &viewer, base_id + 1, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert!(vc["error"].is_object() || vc["result"]["isError"] == true);
        let (_, rc) = mcp_call(&base, &reviewer, base_id + 21, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert!(rc["error"].is_object() || rc["result"]["isError"] == true);

        // Unknown field rejected
        let mut unk = create_args.clone();
        unk["bogus_mcp_field"] = json!(123);
        let (_, u_resp) = mcp_call(&base, &editor, base_id + 2, "tools/call", json!({"name": tool, "arguments": unk})).await;
        assert!(u_resp.to_string().contains("unknown field"), "expected unknown field error for {tool}: {u_resp}");

        // Editor creates
        let (_, c_resp) = mcp_call(&base, &editor, base_id + 3, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        let created_id = c_resp["result"]["structuredContent"]["id"].as_u64().expect("created id");
        assert_eq!(created_id, 1);

        // Viewer sees 1 item
        let (_, l1) = mcp_call(&base, &viewer, base_id + 4, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
        assert_eq!(l1["result"]["structuredContent"]["count"], 1);

        // Unknown action rejected
        let (_, bad_act) =
            mcp_call(&base, &editor, base_id + 5, "tools/call", json!({"name": tool, "arguments": {"action": "explode"}})).await;
        assert!(bad_act["error"].is_object() || bad_act["result"]["isError"] == true);

        // Delete missing id / id == 0 / not found
        let (_, miss_id) =
            mcp_call(&base, &editor, base_id + 6, "tools/call", json!({"name": tool, "arguments": {"action": "delete"}})).await;
        assert!(miss_id["error"].is_object() || miss_id["result"]["isError"] == true);
        let (_, zero_id) =
            mcp_call(&base, &editor, base_id + 7, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": 0}})).await;
        assert!(zero_id["error"].is_object() || zero_id["result"]["isError"] == true);
        let (_, nf_resp) =
            mcp_call(&base, &editor, base_id + 8, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": 999}})).await;
        assert!(nf_resp.to_string().contains("not found"));

        // Viewer & Reviewer cannot delete
        let (_, vd) = mcp_call(
            &base,
            &viewer,
            base_id + 22,
            "tools/call",
            json!({"name": tool, "arguments": {"action": "delete", "id": created_id}}),
        )
        .await;
        assert!(vd["error"].is_object() || vd["result"]["isError"] == true);
        let (_, rd) = mcp_call(
            &base,
            &reviewer,
            base_id + 23,
            "tools/call",
            json!({"name": tool, "arguments": {"action": "delete", "id": created_id}}),
        )
        .await;
        assert!(rd["error"].is_object() || rd["result"]["isError"] == true);

        // Locked record: Editor blocked, Admin succeeds (verify { "deleted": record } envelope parity)
        let mut lk_args = create_args.clone();
        lk_args["name"] = json!(format!("Locked-MCP-{idx}"));
        lk_args["locked"] = json!(true);
        let (_, lk_c) = mcp_call(&base, &editor, base_id + 10, "tools/call", json!({"name": tool, "arguments": lk_args})).await;
        let lk_id = lk_c["result"]["structuredContent"]["id"].as_u64().expect("lk id");
        let (_, lk_ed) =
            mcp_call(&base, &editor, base_id + 11, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": lk_id}}))
                .await;
        assert!(lk_ed.to_string().contains("is locked"));
        let (_, lk_adm) =
            mcp_call(&base, &admin, base_id + 12, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": lk_id}}))
                .await;
        assert!(lk_adm["error"].is_null() && lk_adm["result"]["isError"] != true);
        assert_eq!(lk_adm["result"]["structuredContent"]["deleted"]["id"], lk_id);
    }

    // Scene reset clears all 3 collections
    let (st_rst, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await;
    assert_eq!(st_rst, 200);
    for path in [
        "/api/studio/mining-processing/tailings-embankments",
        "/api/studio/mining-processing/mine-ventilations",
        "/api/studio/mining-processing/ore-comminutions",
    ] {
        let (_, r) = send_json(&base, "GET", path, &viewer, None).await;
        assert_eq!(r["count"], 0);
    }
}

#[tokio::test]
async fn phase97_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (path, payload) in [
        ("/api/studio/mining-processing/tailings-embankments", ts_valid_payload()),
        ("/api/studio/mining-processing/mine-ventilations", mv_valid_payload()),
        ("/api/studio/mining-processing/ore-comminutions", mc_valid_payload()),
    ] {
        for i in 0..512 {
            let mut p = payload.clone();
            p["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, 201, "failed at {path} #{i}");
        }
        let mut over = payload.clone();
        over["name"] = json!("Cap-512-Overflow");
        let (st_over, body_over) = send_json(&base, "POST", path, &editor, Some(over)).await;
        assert_eq!(st_over, 400);
        assert!(body_over.to_string().contains("cap (512)"));

        // Post-delete 512-cap recovery: deleting 1 item frees slot for a replacement create
        let (st_del1, _) = send_json(&base, "DELETE", &format!("{path}/1"), &editor, None).await;
        assert_eq!(st_del1, 200);
        let mut repl = payload.clone();
        repl["name"] = json!("Cap-512-Replacement");
        let (st_repl, _) = send_json(&base, "POST", path, &editor, Some(repl)).await;
        assert_eq!(st_repl, 201, "post-delete 512-cap replacement failed on {path}");
    }

    let (st_h, html) = send_text(&base, "/", &viewer).await;
    assert_eq!(st_h, 200);
    for id in ["btn-mining-processing-tools", "mining-processing-tools-modal", "btn-mining-processing-close", "mining-processing-form-err"]
    {
        assert!(html.contains(id), "missing HTML id {id}");
    }
    assert!(!html.contains("onclick="));

    let (st_j, js) = send_text(&base, "/app.js", &viewer).await;
    assert_eq!(st_j, 200);
    for sink in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "new Function"] {
        assert!(!js.contains(sink), "forbidden CSP sink {sink}");
    }
}
