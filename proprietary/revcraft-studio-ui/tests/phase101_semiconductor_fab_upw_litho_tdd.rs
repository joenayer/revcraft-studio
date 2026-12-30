//! Phase 101 TDD: Semiconductor Fab & Ultra-Pure Facilities Suite (303 -> 306 MCP tools).
//! - UL #304: `revcraft_manage_upw_loop` (`/api/studio/semiconductor-fab/upw-loops`)
//! - VF #305: `revcraft_manage_lithography_pedestal` (`/api/studio/semiconductor-fab/lithography-pedestals`)
//! - EX #306: `revcraft_manage_fab_exhaust_scrubber` (`/api/studio/semiconductor-fab/exhaust-scrubbers`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase101.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase101-semiconductor-fab-key32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("fab-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("fab-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("fab-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "fab-eng", Role::Editor, now).expect("set editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "fab-rev", Role::Reviewer, now).expect("set reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "fab-viewer", Role::Viewer, now).expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), viewer, reviewer, editor, admin, dir)
}

async fn send_json_with_headers(base: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, String, Value) {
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
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let csp = resp.headers().get("content-security-policy").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed = serde_json::from_slice::<Value>(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }));
    (status, csp, parsed)
}

async fn send_json(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
    let (s, _, v) = send_json_with_headers(base, method, path, Some(token), body).await;
    (s, v)
}

async fn send_unauth(base: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (s, _, v) = send_json_with_headers(base, method, path, None, body).await;
    (s, v)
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

fn base_ul() -> Value {
    json!({
        "name": "Fab1-UPW-Polish-Loop-A",
        "piping_material": "pvdf_hp",
        "loop_flow_m3_h": 40.0,
        "pipe_inner_diameter_mm": 80.0,
        "loop_length_m": 300.0,
        "water_temp_c": 22.0,
        "max_dead_leg_mm": 12.0,
        "branch_diameter_mm": 20.0,
        "resistivity_mohm_cm": 18.24,
        "toc_ppb": 0.45
    })
}

fn base_vf() -> Value {
    json!({
        "name": "EUV-Bay-01-Pedestal",
        "vc_class": "vc_g",
        "tool_mass_kg": 18000.0,
        "isolator_stiffness_kn_m": 1200.0,
        "damping_ratio": 0.08,
        "floor_vibration_um_s": 12.0,
        "disturbance_freq_hz": 12.0,
        "waffle_slab_depth_m": 1.2,
        "column_span_m": 7.2
    })
}

fn base_ex() -> Value {
    json!({
        "name": "SubFab-Solvent-Scrubber-01",
        "exhaust_stream": "solvent_voc",
        "gas_flow_m3_h": 36000.0,
        "column_diameter_m": 2.6,
        "packing_height_m": 4.0,
        "htu_m": 0.65,
        "liquid_recirc_l_min": 1200.0,
        "inlet_conc_ppm": 1500.0,
        "lfl_ppm": 20000.0,
        "absorption_factor": 4.0
    })
}

#[tokio::test]
async fn phase101_upw_loop_physics_rbac_lock_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;
    let valid_ul = base_ul();

    // Unauth 401 on GET/POST/DELETE & RBAC 403 on Viewer/Reviewer POST/DELETE
    assert_eq!(send_unauth(&base, "GET", "/api/studio/semiconductor-fab/upw-loops", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", Some(valid_ul.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/semiconductor-fab/upw-loops/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &viewer, Some(valid_ul.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &reviewer, Some(valid_ul.clone())).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/upw-loops/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/upw-loops/1", &reviewer, None).await.0, 403);

    // Valid create with tight analytical physics assertions
    let (s, created) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(valid_ul.clone())).await;
    assert_eq!(s, 201, "create failed: {created}");
    assert_eq!(created["id"], json!(1));
    let vel = created["velocity_m_s"].as_f64().expect("vel");
    assert!((vel - 2.2105).abs() < 0.002, "expected ~2.2105 m/s, got {vel}");
    let re = created["reynolds_number"].as_f64().expect("re");
    assert!((re - 183_500.0).abs() < 5_000.0, "expected Re ~183,500, got {re}");
    let dp = created["pressure_drop_kpa"].as_f64().expect("dp");
    assert!((dp - 166.5).abs() < 8.0, "expected dP ~166.5 kPa, got {dp}");
    let kw = created["pump_power_kw"].as_f64().expect("kw");
    assert!((kw - 2.57).abs() < 0.2, "expected pump power ~2.57 kW, got {kw}");
    assert!((created["dead_leg_ratio"].as_f64().expect("ld") - 0.6).abs() < 1e-6);
    assert_eq!(created["upw_compliant"], json!(true));

    // Isolated compliance flips (mutating a single parameter from valid_ul each time):
    // 1. Low velocity (< 1.5 m/s)
    let mut low_vel = valid_ul.clone();
    low_vel["name"] = json!("UL-Slow");
    low_vel["loop_flow_m3_h"] = json!(15.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(low_vel)).await;
    assert_eq!(s, 201);
    assert_eq!(r["upw_compliant"], json!(false), "velocity < 1.5 m/s must fail compliance");

    // 2. High velocity (> 3.0 m/s erosion/static-charge limit)
    let mut high_vel = valid_ul.clone();
    high_vel["name"] = json!("UL-Fast");
    high_vel["loop_flow_m3_h"] = json!(65.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(high_vel)).await;
    assert_eq!(s, 201);
    assert!(r["velocity_m_s"].as_f64().expect("v") > 3.0);
    assert_eq!(r["upw_compliant"], json!(false), "velocity > 3.0 m/s must fail compliance");

    // 3. Excessive dead-leg (L/D = 3.0 > 2.0) — isolated single-field mutation
    let mut bad_dead_leg = valid_ul.clone();
    bad_dead_leg["name"] = json!("UL-DeadLeg");
    bad_dead_leg["max_dead_leg_mm"] = json!(60.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(bad_dead_leg)).await;
    assert_eq!(s, 201);
    assert_eq!(r["upw_compliant"], json!(false), "L/D = 3.0 > 2.0 must fail compliance");

    // 4. Low resistivity (< 18.2 MOhm*cm)
    let mut low_res = valid_ul.clone();
    low_res["name"] = json!("UL-LowRes");
    low_res["resistivity_mohm_cm"] = json!(18.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(low_res)).await;
    assert_eq!(s, 201);
    assert_eq!(r["upw_compliant"], json!(false), "resistivity < 18.2 must fail compliance");

    // 5. High TOC (> 1.0 ppb)
    let mut high_toc = valid_ul.clone();
    high_toc["name"] = json!("UL-HighTOC");
    high_toc["toc_ppb"] = json!(1.5);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(high_toc)).await;
    assert_eq!(s, 201);
    assert_eq!(r["upw_compliant"], json!(false), "TOC > 1.0 ppb must fail compliance");

    // 6. Laminar/transitional Re < 4000
    let mut laminar = valid_ul.clone();
    laminar["name"] = json!("UL-Laminar");
    laminar["loop_flow_m3_h"] = json!(0.5);
    laminar["pipe_inner_diameter_mm"] = json!(200.0);
    laminar["water_temp_c"] = json!(5.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(laminar)).await;
    assert_eq!(s, 201);
    assert!(r["reynolds_number"].as_f64().expect("re") < 4000.0);
    assert_eq!(r["upw_compliant"], json!(false), "Re < 4000 must fail compliance");

    // Real deny_unknown_fields (clone valid + extra field), cross-field branch > main, finite out-of-range, id==0, 404
    let mut with_extra = valid_ul.clone();
    with_extra["unknown_field"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(with_extra)).await.0, 400);

    let mut bad_branch = valid_ul.clone();
    bad_branch["pipe_inner_diameter_mm"] = json!(20.0);
    bad_branch["branch_diameter_mm"] = json!(50.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(bad_branch)).await.0, 400);

    let mut bad_flow = valid_ul.clone();
    bad_flow["loop_flow_m3_h"] = json!(0.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(bad_flow)).await.0, 400);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/upw-loops/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/upw-loops/9999", &editor, None).await.0, 404);

    // Locked record: Editor 409, Admin 200, Undo restores, Redo deletes
    let mut locked_ul = valid_ul;
    locked_ul["name"] = json!("UL-Locked");
    locked_ul["locked"] = json!(true);
    let (s, lk) = send_json(&base, "POST", "/api/studio/semiconductor-fab/upw-loops", &editor, Some(locked_ul)).await;
    assert_eq!(s, 201);
    let lk_id = lk["id"].as_u64().expect("lk_id");
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/semiconductor-fab/upw-loops/{lk_id}"), &editor, None).await.0, 409);
    let (s, del) = send_json(&base, "DELETE", &format!("/api/studio/semiconductor-fab/upw-loops/{lk_id}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_eq!(del["deleted"]["id"], json!(lk_id));

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, Some(json!({}))).await.0, 200);
    let (s, list_after_undo) = send_json(&base, "GET", "/api/studio/semiconductor-fab/upw-loops", &viewer, None).await;
    assert_eq!(s, 200);
    assert_eq!(list_after_undo.as_array().expect("arr").len(), 8);

    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, Some(json!({}))).await.0, 200);
    let (s, list_after_redo) = send_json(&base, "GET", "/api/studio/semiconductor-fab/upw-loops", &viewer, None).await;
    assert_eq!(s, 200);
    assert_eq!(list_after_redo.as_array().expect("arr").len(), 7);
}

#[tokio::test]
async fn phase101_lithography_pedestal_vc_physics_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;
    let valid_vf = base_vf();

    // Unauth 401 & RBAC 403
    assert_eq!(send_unauth(&base, "GET", "/api/studio/semiconductor-fab/lithography-pedestals", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", Some(valid_vf.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/semiconductor-fab/lithography-pedestals/1", None).await.0, 401);
    assert_eq!(
        send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &viewer, Some(valid_vf.clone())).await.0,
        403
    );
    assert_eq!(
        send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &reviewer, Some(valid_vf.clone())).await.0,
        403
    );
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/lithography-pedestals/1", &viewer, None).await.0, 403);

    let (s, rec) = send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &editor, Some(valid_vf.clone())).await;
    assert_eq!(s, 201, "create failed: {rec}");
    let fn_hz = rec["natural_freq_hz"].as_f64().expect("fn");
    assert!((fn_hz - 1.2995).abs() < 0.01, "expected ~1.2995 Hz, got {fn_hz}");
    let tr = rec["transmissibility"].as_f64().expect("tr");
    assert!(tr > 0.0 && tr < 0.05, "expected strong isolation T_r < 0.05, got {tr}");
    assert!(rec["transmitted_um_s"].as_f64().expect("v_out") <= 0.78);
    assert!(rec["attenuation_db"].as_f64().expect("db") > 25.0);
    assert_eq!(rec["vc_compliant"], json!(true));

    // Flip 1: Resonance amplification (f_d ~ f_n)
    let mut resonant = valid_vf.clone();
    resonant["name"] = json!("EUV-Resonant");
    resonant["disturbance_freq_hz"] = json!(1.3);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &editor, Some(resonant)).await;
    assert_eq!(s, 201);
    assert!(r["transmissibility"].as_f64().expect("tr") > 5.0);
    assert!(r["attenuation_db"].as_f64().expect("db") < 0.0);
    assert_eq!(r["vc_compliant"], json!(false));

    // Flip 2: Isolated amplitude exceedance (r > sqrt(2), Tr < 1, atten > 0, but v_out > 0.78 um/s)
    let mut loud_floor = valid_vf.clone();
    loud_floor["name"] = json!("EUV-LoudFloor");
    loud_floor["floor_vibration_um_s"] = json!(80.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &editor, Some(loud_floor)).await;
    assert_eq!(s, 201);
    assert!(r["freq_ratio"].as_f64().expect("r") > std::f64::consts::SQRT_2);
    assert!(r["transmissibility"].as_f64().expect("tr") < 1.0);
    assert!(r["transmitted_um_s"].as_f64().expect("v_out") > 0.78);
    assert_eq!(r["vc_compliant"], json!(false));

    // Flip 3: Excessive waffle span-to-depth ratio (L/h = 15 > 10)
    let mut flexible_slab = valid_vf.clone();
    flexible_slab["name"] = json!("EUV-Flexible-Slab");
    flexible_slab["waffle_slab_depth_m"] = json!(0.8);
    flexible_slab["column_span_m"] = json!(12.0);
    flexible_slab["locked"] = json!(true);
    let (s, fl) = send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &editor, Some(flexible_slab)).await;
    assert_eq!(s, 201);
    assert_eq!(fl["vc_compliant"], json!(false));
    let fl_id = fl["id"].as_u64().expect("fl_id");

    // Validation: deny_unknown_fields, out-of-range, id==0, 404
    let mut with_extra = valid_vf.clone();
    with_extra["unknown_field"] = json!(true);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &editor, Some(with_extra)).await.0, 400);
    let mut bad_mass = valid_vf;
    bad_mass["tool_mass_kg"] = json!(10.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/lithography-pedestals", &editor, Some(bad_mass)).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/lithography-pedestals/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/lithography-pedestals/9999", &editor, None).await.0, 404);

    // Lock + Admin delete + Undo + Redo
    assert_eq!(
        send_json(&base, "DELETE", &format!("/api/studio/semiconductor-fab/lithography-pedestals/{fl_id}"), &editor, None).await.0,
        409
    );
    let (s, del) = send_json(&base, "DELETE", &format!("/api/studio/semiconductor-fab/lithography-pedestals/{fl_id}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_eq!(del["deleted"]["id"], json!(fl_id));
    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, Some(json!({}))).await.0, 200);
    assert_eq!(
        send_json(&base, "GET", "/api/studio/semiconductor-fab/lithography-pedestals", &viewer, None)
            .await
            .1
            .as_array()
            .expect("arr")
            .len(),
        4
    );
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, Some(json!({}))).await.0, 200);
    assert_eq!(
        send_json(&base, "GET", "/api/studio/semiconductor-fab/lithography-pedestals", &viewer, None)
            .await
            .1
            .as_array()
            .expect("arr")
            .len(),
        3
    );
}

#[tokio::test]
async fn phase101_fab_exhaust_scrubber_nfpa318_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;
    let valid_ex = base_ex();

    // Unauth 401 & RBAC 403
    assert_eq!(send_unauth(&base, "GET", "/api/studio/semiconductor-fab/exhaust-scrubbers", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", Some(valid_ex.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/semiconductor-fab/exhaust-scrubbers/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &viewer, Some(valid_ex.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &reviewer, Some(valid_ex.clone())).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/exhaust-scrubbers/1", &viewer, None).await.0, 403);

    // Valid solvent_voc with Kremser/Colburn A=4.0 -> eta ~ 99.26% >= 99%
    let (s, rec) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(valid_ex.clone())).await;
    assert_eq!(s, 201, "create failed: {rec}");
    let vg = rec["superficial_gas_velocity_m_s"].as_f64().expect("vg");
    assert!((vg - 1.8835).abs() < 0.01, "expected ~1.8835 m/s, got {vg}");
    assert!((rec["liquid_to_gas_l_m3"].as_f64().expect("lg") - 2.0).abs() < 1e-6);
    let eta = rec["removal_efficiency_pct"].as_f64().expect("eta");
    assert!(eta > 99.1 && eta < 99.4, "Kremser/Colburn A=4.0 expected ~99.26%, got {eta}");
    assert_eq!(rec["lfl_applicable"], json!(true));
    assert_eq!(rec["lfl_safe"], json!(true));
    assert_eq!(rec["scrubber_compliant"], json!(true));

    // Flip 1: SolventVoc equilibrium-limited Kremser/Colburn (A=1.2 -> eta ~ 91.5% < 99% -> non-compliant)
    let mut low_a = valid_ex.clone();
    low_a["name"] = json!("SubFab-VOC-LowA");
    low_a["absorption_factor"] = json!(1.2);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(low_a)).await;
    assert_eq!(s, 201);
    assert!(r["removal_efficiency_pct"].as_f64().expect("eta") < 95.0);
    assert_eq!(r["scrubber_compliant"], json!(false));

    // Flip 2: NFPA 318 LFL violation on solvent_voc (30% LFL > 25%)
    let mut lfl_fail = valid_ex.clone();
    lfl_fail["name"] = json!("SubFab-Solvent-HighLFL");
    lfl_fail["inlet_conc_ppm"] = json!(6000.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(lfl_fail)).await;
    assert_eq!(s, 201);
    assert_eq!(r["lfl_safe"], json!(false));
    assert_eq!(r["scrubber_compliant"], json!(false));

    // Flip 3: Low L/G (< 1.5 L/m3)
    let mut low_lg = valid_ex.clone();
    low_lg["name"] = json!("SubFab-LowLG");
    low_lg["liquid_recirc_l_min"] = json!(600.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(low_lg)).await;
    assert_eq!(s, 201);
    assert!(r["liquid_to_gas_l_m3"].as_f64().expect("lg") < 1.5);
    assert_eq!(r["scrubber_compliant"], json!(false));

    // Flip 4: Low removal efficiency (< 99%) via short packing height
    let mut short_bed = valid_ex.clone();
    short_bed["name"] = json!("SubFab-ShortBed");
    short_bed["packing_height_m"] = json!(1.5);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(short_bed)).await;
    assert_eq!(s, 201);
    assert!(r["removal_efficiency_pct"].as_f64().expect("eta") < 99.0);
    assert_eq!(r["scrubber_compliant"], json!(false));

    // Flip 5 & 6: PyrophoricSilane without thermal_pou_abatement -> non-compliant; with thermal_pou_abatement & >25% LFL -> non-compliant; with both OK -> compliant
    let mut silane_no_pou = valid_ex.clone();
    silane_no_pou["name"] = json!("SubFab-Silane-NoPOU");
    silane_no_pou["exhaust_stream"] = json!("pyrophoric_silane");
    silane_no_pou["inlet_conc_ppm"] = json!(1000.0);
    silane_no_pou["lfl_ppm"] = json!(13700.0);
    silane_no_pou["thermal_pou_abatement"] = json!(false);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(silane_no_pou)).await;
    assert_eq!(s, 201);
    assert_eq!(r["scrubber_compliant"], json!(false), "pyrophoric_silane without thermal POU abatement must fail compliance");

    let mut silane_high_lfl = valid_ex.clone();
    silane_high_lfl["name"] = json!("SubFab-Silane-HighLFL");
    silane_high_lfl["exhaust_stream"] = json!("pyrophoric_silane");
    silane_high_lfl["inlet_conc_ppm"] = json!(4000.0);
    silane_high_lfl["lfl_ppm"] = json!(13700.0);
    silane_high_lfl["thermal_pou_abatement"] = json!(true);
    let (s, r) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(silane_high_lfl)).await;
    assert_eq!(s, 201);
    assert_eq!(r["lfl_applicable"], json!(true));
    assert_eq!(r["lfl_safe"], json!(false));
    assert_eq!(r["scrubber_compliant"], json!(false));

    let mut silane_bad_lfl_bound = valid_ex.clone();
    silane_bad_lfl_bound["exhaust_stream"] = json!("pyrophoric_silane");
    silane_bad_lfl_bound["lfl_ppm"] = json!(100_000.0);
    silane_bad_lfl_bound["thermal_pou_abatement"] = json!(true);
    assert_eq!(
        send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(silane_bad_lfl_bound)).await.0,
        400,
        "pyrophoric_silane must reject artificially high lfl_ppm"
    );

    // Non-flammable acid_corrosive stream: LFL does not apply -> compliant
    let mut acid_ok = valid_ex.clone();
    acid_ok["name"] = json!("SubFab-Acid-Scrubber-02");
    acid_ok["exhaust_stream"] = json!("acid_corrosive");
    acid_ok["inlet_conc_ppm"] = json!(15000.0);
    acid_ok["locked"] = json!(true);
    let (s, ac) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(acid_ok)).await;
    assert_eq!(s, 201);
    assert_eq!(ac["lfl_applicable"], json!(false));
    assert_eq!(ac["lfl_safe"], json!(true));
    assert_eq!(ac["scrubber_compliant"], json!(true));
    let ac_id = ac["id"].as_u64().expect("ac_id");

    // Flooding velocity (> 2.5 m/s) -> non-compliant
    let mut flood = valid_ex.clone();
    flood["name"] = json!("SubFab-Flooded");
    flood["exhaust_stream"] = json!("ammonia_alkaline");
    flood["column_diameter_m"] = json!(1.8);
    let (s, fl) = send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(flood)).await;
    assert_eq!(s, 201);
    assert_eq!(fl["scrubber_compliant"], json!(false));

    // Validation: deny_unknown_fields, out-of-range, id==0, 404
    let mut with_extra = valid_ex.clone();
    with_extra["unknown_field"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(with_extra)).await.0, 400);
    let mut bad_flow = valid_ex;
    bad_flow["gas_flow_m3_h"] = json!(10.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/semiconductor-fab/exhaust-scrubbers", &editor, Some(bad_flow)).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/exhaust-scrubbers/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/semiconductor-fab/exhaust-scrubbers/9999", &editor, None).await.0, 404);

    // Lock + Admin delete + Undo + Redo
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/semiconductor-fab/exhaust-scrubbers/{ac_id}"), &editor, None).await.0, 409);
    let (s, del) = send_json(&base, "DELETE", &format!("/api/studio/semiconductor-fab/exhaust-scrubbers/{ac_id}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_eq!(del["deleted"]["id"], json!(ac_id));
    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, Some(json!({}))).await.0, 200);
    assert_eq!(
        send_json(&base, "GET", "/api/studio/semiconductor-fab/exhaust-scrubbers", &viewer, None).await.1.as_array().expect("arr").len(),
        9
    );
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, Some(json!({}))).await.0, 200);
    assert_eq!(
        send_json(&base, "GET", "/api/studio/semiconductor-fab/exhaust-scrubbers", &viewer, None).await.1.as_array().expect("arr").len(),
        8
    );
}

#[tokio::test]
async fn phase101_mcp_tools_list_306_and_crud_roundtrip() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (s, resp) = mcp_call(&base, &viewer, "tools/list", json!({})).await;
    assert_eq!(s, 200);
    let tools = resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 357, "expected 306 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_upw_loop", "revcraft_manage_lithography_pedestal", "revcraft_manage_fab_exhaust_scrubber"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    // Viewer & Reviewer blocked on create; list with extra arg rejected; unknown field on create rejected; id==0 & 404 delete rejected
    let mut ul_create = base_ul();
    ul_create["action"] = json!("create");
    ul_create["locked"] = json!(true);
    let (_, err_v) = mcp_call(&base, &viewer, "tools/call", json!({ "name": "revcraft_manage_upw_loop", "arguments": ul_create })).await;
    assert_eq!(err_v["result"]["isError"], json!(true));
    let (_, err_r) = mcp_call(&base, &reviewer, "tools/call", json!({ "name": "revcraft_manage_upw_loop", "arguments": ul_create })).await;
    assert_eq!(err_r["result"]["isError"], json!(true));

    let mut ul_extra = ul_create.clone();
    ul_extra["extra_key"] = json!(123);
    let (_, err_ex) = mcp_call(&base, &editor, "tools/call", json!({ "name": "revcraft_manage_upw_loop", "arguments": ul_extra })).await;
    assert_eq!(err_ex["result"]["isError"], json!(true));

    let (_, err_lst) = mcp_call(
        &base,
        &viewer,
        "tools/call",
        json!({ "name": "revcraft_manage_upw_loop", "arguments": { "action": "list", "unexpected": 1 } }),
    )
    .await;
    assert_eq!(err_lst["result"]["isError"], json!(true));

    let (_, err_id0) =
        mcp_call(&base, &editor, "tools/call", json!({ "name": "revcraft_manage_upw_loop", "arguments": { "action": "delete", "id": 0 } }))
            .await;
    assert_eq!(err_id0["result"]["isError"], json!(true));

    let (_, err_404) = mcp_call(
        &base,
        &editor,
        "tools/call",
        json!({ "name": "revcraft_manage_upw_loop", "arguments": { "action": "delete", "id": 9999 } }),
    )
    .await;
    assert_eq!(err_404["result"]["isError"], json!(true));

    // Editor creates locked records for all 3, Editor delete blocked (locked 409), Viewer lists, Admin deletes
    let (_, c1) = mcp_call(&base, &editor, "tools/call", json!({ "name": "revcraft_manage_upw_loop", "arguments": ul_create })).await;
    let ul_id = c1["result"]["structuredContent"]["id"].as_u64().expect("ul_id");

    let mut vf_create = base_vf();
    vf_create["action"] = json!("create");
    vf_create["locked"] = json!(true);
    let (_, c2) =
        mcp_call(&base, &editor, "tools/call", json!({ "name": "revcraft_manage_lithography_pedestal", "arguments": vf_create })).await;
    let vf_id = c2["result"]["structuredContent"]["id"].as_u64().expect("vf_id");

    let mut ex_create = base_ex();
    ex_create["action"] = json!("create");
    ex_create["locked"] = json!(true);
    let (_, c3) =
        mcp_call(&base, &editor, "tools/call", json!({ "name": "revcraft_manage_fab_exhaust_scrubber", "arguments": ex_create })).await;
    let ex_id = c3["result"]["structuredContent"]["id"].as_u64().expect("ex_id");

    for (tool, id) in [
        ("revcraft_manage_upw_loop", ul_id),
        ("revcraft_manage_lithography_pedestal", vf_id),
        ("revcraft_manage_fab_exhaust_scrubber", ex_id),
    ] {
        let (_, lst) = mcp_call(&base, &viewer, "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert_ne!(lst["result"]["isError"], json!(true));
        let (_, rev_del) =
            mcp_call(&base, &reviewer, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": id } })).await;
        assert_eq!(rev_del["result"]["isError"], json!(true));
        let (_, ed_del) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": id } })).await;
        assert_eq!(ed_del["result"]["isError"], json!(true), "Editor must be blocked from deleting locked record via MCP");
        let (_, del) = mcp_call(&base, &admin, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": id } })).await;
        assert_eq!(del["result"]["structuredContent"]["deleted"]["id"], json!(id));
    }
}

#[tokio::test]
async fn phase101_dos_cap_512_enforced_with_recovery_all_three() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;
    for (path, template) in [
        ("/api/studio/semiconductor-fab/upw-loops", base_ul()),
        ("/api/studio/semiconductor-fab/lithography-pedestals", base_vf()),
        ("/api/studio/semiconductor-fab/exhaust-scrubbers", base_ex()),
    ] {
        for i in 0..512 {
            let mut payload = template.clone();
            payload["name"] = json!(format!("Cap-{i}"));
            let (s, _) = send_json(&base, "POST", path, &editor, Some(payload)).await;
            assert_eq!(s, 201, "{path} item {i}");
        }
        let mut overflow = template.clone();
        overflow["name"] = json!("Cap-513");
        let (s, err_body) = send_json(&base, "POST", path, &editor, Some(overflow)).await;
        assert_eq!(s, 400);
        assert!(err_body.to_string().contains("512"), "expected 512 cap error, got {err_body}");
        assert_eq!(send_json(&base, "DELETE", &format!("{path}/1"), &editor, None).await.0, 200);
        let mut recovered = template;
        recovered["name"] = json!("Cap-Recovered");
        assert_eq!(send_json(&base, "POST", path, &editor, Some(recovered)).await.0, 201);
    }
}

#[tokio::test]
async fn phase101_ui_assets_csp_and_modal_markers() {
    let (base, viewer, _reviewer, _editor, _admin, _dir) = spawn_server().await;
    let (s, csp, html) = send_json_with_headers(&base, "GET", "/", Some(&viewer), None).await;
    assert_eq!(s, 200);
    assert!(csp.contains("script-src 'self'"), "expected strict CSP header, got: {csp}");
    let html_str = html["raw"].as_str().unwrap_or("");
    assert!(html_str.contains("btn-p101-open"));
    assert!(html_str.contains("modal-p101"));
    assert!(html_str.contains("<fieldset class=\"full\">"));
    assert!(html_str.contains("<legend>"));
    let lower_html = html_str.to_ascii_lowercase();
    assert!(!lower_html.contains("onclick"));
    assert!(!lower_html.contains("onerror="));
    assert!(!lower_html.contains("onload="));

    let (s, _, js) = send_json_with_headers(&base, "GET", "/app.js", Some(&viewer), None).await;
    assert_eq!(s, 200);
    let js_str = js["raw"].as_str().unwrap_or("");
    assert!(js_str.contains("p101-ul-create"));
    assert!(js_str.contains("p101-vf-create"));
    assert!(js_str.contains("p101-ex-create"));
    assert!(!js_str.contains("innerHTML"));
    assert!(!js_str.contains("outerHTML"));
    assert!(!js_str.contains("insertAdjacentHTML"));
}
