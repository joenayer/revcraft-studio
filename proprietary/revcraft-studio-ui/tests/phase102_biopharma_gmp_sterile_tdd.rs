//! Phase 102 TDD: Biopharmaceutical cGMP Sterile Manufacturing & Process Facilities Suite (306 -> 309 MCP tools).
//! - BG #307: `revcraft_manage_bioreactor_vessel` (`/api/studio/biopharma-gmp/bioreactor-vessels`)
//! - WF #308: `revcraft_manage_wfi_still_loop` (`/api/studio/biopharma-gmp/wfi-still-loops`)
//! - SI #309: `revcraft_manage_sterile_isolator` (`/api/studio/biopharma-gmp/sterile-isolators`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase102.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase102-biopharma-gmp-key-32byt".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("gmp-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("gmp-qa", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("gmp-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "gmp-eng", Role::Editor, now).expect("set editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "gmp-qa", Role::Reviewer, now).expect("set reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "gmp-viewer", Role::Viewer, now).expect("set viewer");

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

fn mcp_err_text(resp: &Value) -> String {
    resp["result"]["content"].as_array().and_then(|arr| arr.first()).and_then(|c| c["text"].as_str()).unwrap_or("").to_string()
}

fn base_bg() -> Value {
    json!({
        "name": "mAb-Suite-2000L-CHO-BR01",
        "culture_type": "mammalian_cho",
        "working_volume_m3": 2.0,
        "vessel_diameter_m": 1.15,
        "impeller_diameter_m": 0.46,
        "agitation_rpm": 120.0,
        "power_number_np": 1.7,
        "sparge_rate_vvm": 0.15,
        "cooling_capacity_kw": 25.0
    })
}

fn base_wf() -> Value {
    json!({
        "name": "WFI-Hot-Loop-82C-A",
        "sanitization_mode": "hot_self_sanitizing",
        "still_capacity_l_h": 4000.0,
        "med_effects": 6,
        "loop_flow_m3_h": 12.0,
        "pipe_inner_diameter_mm": 50.0,
        "loop_length_m": 250.0,
        "loop_temp_c": 82.0,
        "max_dead_leg_mm": 15.0,
        "branch_diameter_mm": 20.0,
        "conductivity_us_cm": 0.85,
        "toc_ppb": 120.0,
        "endotoxin_eu_ml": 0.05
    })
}

fn base_si() -> Value {
    json!({
        "name": "Vial-Fill-GradeA-Isolator-01",
        "isolator_mode": "positive_aseptic",
        "chamber_volume_m3": 12.0,
        "hepa_face_area_m2": 6.0,
        "supply_airflow_m3_h": 9720.0,
        "diff_pressure_pa": 25.0,
        "hourly_leak_rate_pct": 0.18,
        "vhp_conc_ppm": 380.0,
        "vhp_dwell_min": 30.0,
        "chamber_temp_c": 24.0
    })
}

#[tokio::test]
async fn phase102_bioreactor_vessel_physics_rbac_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;
    let valid_bg = base_bg();

    assert_eq!(send_unauth(&base, "GET", "/api/studio/biopharma-gmp/bioreactor-vessels", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", Some(valid_bg.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/biopharma-gmp/bioreactor-vessels/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &viewer, Some(valid_bg.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &reviewer, Some(valid_bg.clone())).await.0, 403);

    let (s, rec) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(valid_bg.clone())).await;
    assert_eq!(s, 201, "create failed: {rec}");
    assert_eq!(rec["id"], json!(1));
    let tip = rec["impeller_tip_speed_m_s"].as_f64().expect("tip");
    assert!((tip - 2.8903).abs() < 0.01, "expected tip speed ~2.8903 m/s, got {tip}");
    let hd = rec["aspect_ratio_hd"].as_f64().expect("hd");
    assert!((hd - 1.674).abs() < 0.02, "expected H/D ~1.674, got {hd}");
    let kla = rec["kla_h_inv"].as_f64().expect("kla");
    assert!(kla >= 15.0, "expected CHO kLa >= 15 h^-1, got {kla}");
    assert_eq!(rec["gmp_compliant"], json!(true));

    // Verify Viewer/Reviewer cannot delete a live record
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/bioreactor-vessels/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/bioreactor-vessels/1", &reviewer, None).await.0, 403);

    // Flip 1 (Isolated): Excessive tip speed for CHO (> 4.5 m/s) with ample cooling so cooling is NOT confounded
    let mut high_shear = valid_bg.clone();
    high_shear["name"] = json!("BR-HighShear");
    high_shear["agitation_rpm"] = json!(220.0);
    high_shear["cooling_capacity_kw"] = json!(500.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(high_shear)).await;
    assert_eq!(s, 201);
    assert!(r["impeller_tip_speed_m_s"].as_f64().expect("tip") > 4.5);
    assert!(r["total_heat_load_kw"].as_f64().expect("q") <= 500.0, "cooling must not be confounded in Flip 1");
    assert!(r["kla_h_inv"].as_f64().expect("kla") >= 15.0);
    assert_eq!(r["gmp_compliant"], json!(false));

    // Flip 2 (Isolated): Insufficient cooling capacity (< Q_met + P_agit)
    let mut under_cooled = valid_bg.clone();
    under_cooled["name"] = json!("BR-UnderCooled");
    under_cooled["cooling_capacity_kw"] = json!(0.5);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(under_cooled)).await;
    assert_eq!(s, 201);
    assert!(r["total_heat_load_kw"].as_f64().expect("q") > 0.5);
    assert!(r["impeller_tip_speed_m_s"].as_f64().expect("tip") <= 4.5);
    assert_eq!(r["gmp_compliant"], json!(false));

    // Flip 3 (Isolated): Squat aspect ratio (H/D < 1.2)
    let mut squat = valid_bg.clone();
    squat["name"] = json!("BR-Squat");
    squat["working_volume_m3"] = json!(0.8);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(squat)).await;
    assert_eq!(s, 201);
    assert!(r["aspect_ratio_hd"].as_f64().expect("hd") < 1.2);
    assert_eq!(r["gmp_compliant"], json!(false));

    // Flip 4 (Isolated): Slender aspect ratio (H/D > 4.0) with ample cooling
    let mut tall = valid_bg.clone();
    tall["name"] = json!("BR-Tall");
    tall["working_volume_m3"] = json!(5.5);
    tall["cooling_capacity_kw"] = json!(100.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(tall)).await;
    assert_eq!(s, 201);
    assert!(r["aspect_ratio_hd"].as_f64().expect("hd") > 4.0);
    assert!(r["impeller_tip_speed_m_s"].as_f64().expect("tip") <= 4.5);
    assert!(r["kla_h_inv"].as_f64().expect("kla") >= 15.0);
    assert!(r["total_heat_load_kw"].as_f64().expect("q") <= 100.0);
    assert_eq!(r["gmp_compliant"], json!(false));

    // Flip 5 (Isolated): Low kLa (< 15 h^-1 for CHO)
    let mut low_kla = valid_bg.clone();
    low_kla["name"] = json!("BR-LowKla");
    low_kla["agitation_rpm"] = json!(25.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(low_kla)).await;
    assert_eq!(s, 201);
    assert!(r["kla_h_inv"].as_f64().expect("kla") < 15.0);
    assert_eq!(r["gmp_compliant"], json!(false));

    // Non-CHO culture coverage: Microbial E. coli compliant + isolated high-shear flip (> 8.0 m/s)
    let mut ecoli_ok = json!({
        "name": "Ecoli-1000L-OK",
        "culture_type": "microbial_ecoli",
        "working_volume_m3": 1.0,
        "vessel_diameter_m": 0.95,
        "impeller_diameter_m": 0.35,
        "agitation_rpm": 300.0,
        "power_number_np": 5.0,
        "sparge_rate_vvm": 1.0,
        "cooling_capacity_kw": 200.0
    });
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(ecoli_ok.clone())).await;
    assert_eq!(s, 201, "ecoli ok failed: {r}");
    assert!(r["impeller_tip_speed_m_s"].as_f64().expect("tip") <= 8.0);
    assert!(r["kla_h_inv"].as_f64().expect("kla") >= 100.0);
    assert_eq!(r["gmp_compliant"], json!(true));

    ecoli_ok["name"] = json!("Ecoli-1000L-HighShear");
    ecoli_ok["agitation_rpm"] = json!(460.0); // tip speed ~8.43 m/s > 8.0 m/s
    ecoli_ok["cooling_capacity_kw"] = json!(1000.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(ecoli_ok)).await;
    assert_eq!(s, 201);
    assert!(r["impeller_tip_speed_m_s"].as_f64().expect("tip") > 8.0);
    assert!(r["total_heat_load_kw"].as_f64().expect("q") <= 1000.0);
    assert_eq!(r["gmp_compliant"], json!(false));

    let mut with_extra = valid_bg.clone();
    with_extra["unknown_field"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(with_extra)).await.0, 400);

    let mut bad_imp = valid_bg.clone();
    bad_imp["impeller_diameter_m"] = json!(0.90);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(bad_imp)).await.0, 400);

    let mut bad_vol = valid_bg.clone();
    bad_vol["working_volume_m3"] = json!(0.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(bad_vol)).await.0, 400);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/bioreactor-vessels/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/bioreactor-vessels/9999", &editor, None).await.0, 404);

    let mut locked_bg = valid_bg;
    locked_bg["name"] = json!("BR-Locked");
    locked_bg["locked"] = json!(true);
    let (s, lk) = send_json(&base, "POST", "/api/studio/biopharma-gmp/bioreactor-vessels", &editor, Some(locked_bg)).await;
    assert_eq!(s, 201);
    let lk_id = lk["id"].as_u64().expect("lk_id");
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/biopharma-gmp/bioreactor-vessels/{lk_id}"), &editor, None).await.0, 409);
    let (s, del) = send_json(&base, "DELETE", &format!("/api/studio/biopharma-gmp/bioreactor-vessels/{lk_id}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_eq!(del["deleted"]["id"], json!(lk_id));

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, Some(json!({}))).await.0, 200);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/biopharma-gmp/bioreactor-vessels", &viewer, None).await;
    let undo_arr = after_undo.as_array().expect("arr");
    assert_eq!(undo_arr.len(), 9);
    let restored = undo_arr.iter().find(|x| x["id"] == json!(lk_id)).expect("restored locked record");
    assert_eq!(restored["name"], json!("BR-Locked"));
    assert_eq!(restored["locked"], json!(true));

    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, Some(json!({}))).await.0, 200);
    let (_, after_redo) = send_json(&base, "GET", "/api/studio/biopharma-gmp/bioreactor-vessels", &viewer, None).await;
    let redo_arr = after_redo.as_array().expect("arr");
    assert_eq!(redo_arr.len(), 8);
    assert!(!redo_arr.iter().any(|x| x["id"] == json!(lk_id)));
}

#[tokio::test]
async fn phase102_wfi_still_loop_usp1231_rbac_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;
    let valid_wf = base_wf();

    assert_eq!(send_unauth(&base, "GET", "/api/studio/biopharma-gmp/wfi-still-loops", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", Some(valid_wf.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/biopharma-gmp/wfi-still-loops/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &viewer, Some(valid_wf.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &reviewer, Some(valid_wf.clone())).await.0, 403);

    let (s, rec) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(valid_wf.clone())).await;
    assert_eq!(s, 201, "create failed: {rec}");
    let vel = rec["velocity_m_s"].as_f64().expect("vel");
    assert!((vel - 1.6977).abs() < 0.005, "expected ~1.6977 m/s, got {vel}");
    let steam = rec["plant_steam_kg_h"].as_f64().expect("steam");
    assert!((steam - 784.31).abs() < 1.0, "expected ~784.31 kg/h steam, got {steam}");
    assert!(rec["heat_loss_kw"].as_f64().expect("hl") > 1.0);
    assert_eq!(rec["wfi_compliant"], json!(true));

    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/wfi-still-loops/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/wfi-still-loops/1", &reviewer, None).await.0, 403);

    // Flip 1: Cold hot-loop (72 C < 80 C)
    let mut cold_hot = valid_wf.clone();
    cold_hot["name"] = json!("WFI-ColdHot");
    cold_hot["loop_temp_c"] = json!(72.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(cold_hot)).await;
    assert_eq!(s, 201);
    assert_eq!(r["temp_compliant"], json!(false));
    assert_eq!(r["wfi_compliant"], json!(false));

    // Flip 2: High conductivity (> 1.3 uS/cm)
    let mut high_cond = valid_wf.clone();
    high_cond["name"] = json!("WFI-HighCond");
    high_cond["conductivity_us_cm"] = json!(1.8);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(high_cond)).await;
    assert_eq!(s, 201);
    assert_eq!(r["temp_compliant"], json!(true));
    assert_eq!(r["wfi_compliant"], json!(false));

    // Flip 3: High TOC (> 500 ppb)
    let mut high_toc = valid_wf.clone();
    high_toc["name"] = json!("WFI-HighTOC");
    high_toc["toc_ppb"] = json!(550.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(high_toc)).await;
    assert_eq!(s, 201);
    assert_eq!(r["wfi_compliant"], json!(false));

    // Flip 4: High endotoxin (> 0.25 EU/mL)
    let mut high_endo = valid_wf.clone();
    high_endo["name"] = json!("WFI-HighEndo");
    high_endo["endotoxin_eu_ml"] = json!(0.40);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(high_endo)).await;
    assert_eq!(s, 201);
    assert_eq!(r["wfi_compliant"], json!(false));

    // Flip 5: Excessive dead-leg (L/D = 3.0 > 2.0)
    let mut bad_dl = valid_wf.clone();
    bad_dl["name"] = json!("WFI-DeadLeg");
    bad_dl["max_dead_leg_mm"] = json!(60.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(bad_dl)).await;
    assert_eq!(s, 201);
    assert!(r["dead_leg_ratio"].as_f64().expect("dl") > 2.0);
    assert_eq!(r["wfi_compliant"], json!(false));

    // Flip 6: Low velocity / laminar Re (< 1.0 m/s, Re < 4000)
    let mut laminar = valid_wf.clone();
    laminar["name"] = json!("WFI-Laminar");
    laminar["sanitization_mode"] = json!("ambient_ozonated");
    laminar["loop_temp_c"] = json!(20.0);
    laminar["loop_flow_m3_h"] = json!(0.5);
    laminar["pipe_inner_diameter_mm"] = json!(100.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(laminar)).await;
    assert_eq!(s, 201);
    assert!(r["velocity_m_s"].as_f64().expect("vel") < 1.0);
    assert!(r["reynolds_number"].as_f64().expect("re") < 4000.0);
    assert_eq!(r["wfi_compliant"], json!(false));

    // Flip 7: Ambient ozonated over-temperature (> 25 C)
    let mut warm_oz = valid_wf.clone();
    warm_oz["name"] = json!("WFI-WarmOzone");
    warm_oz["sanitization_mode"] = json!("ambient_ozonated");
    warm_oz["loop_temp_c"] = json!(28.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(warm_oz)).await;
    assert_eq!(s, 201);
    assert_eq!(r["temp_compliant"], json!(false));
    assert_eq!(r["wfi_compliant"], json!(false));

    // Compliant ambient ozonated (20 C, locked)
    let mut oz_ok = valid_wf.clone();
    oz_ok["name"] = json!("WFI-Ozone-20C");
    oz_ok["sanitization_mode"] = json!("ambient_ozonated");
    oz_ok["loop_temp_c"] = json!(20.0);
    oz_ok["locked"] = json!(true);
    let (s, oz) = send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(oz_ok)).await;
    assert_eq!(s, 201);
    assert_eq!(oz["wfi_compliant"], json!(true));
    let oz_id = oz["id"].as_u64().expect("oz_id");

    let mut with_extra = valid_wf.clone();
    with_extra["unknown_field"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(with_extra)).await.0, 400);
    let mut bad_branch = valid_wf.clone();
    bad_branch["branch_diameter_mm"] = json!(80.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(bad_branch)).await.0, 400);
    let mut bad_eff = valid_wf;
    bad_eff["med_effects"] = json!(2);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/wfi-still-loops", &editor, Some(bad_eff)).await.0, 400);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/wfi-still-loops/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/wfi-still-loops/9999", &editor, None).await.0, 404);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/biopharma-gmp/wfi-still-loops/{oz_id}"), &editor, None).await.0, 409);
    let (s, del) = send_json(&base, "DELETE", &format!("/api/studio/biopharma-gmp/wfi-still-loops/{oz_id}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_eq!(del["deleted"]["id"], json!(oz_id));

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, Some(json!({}))).await.0, 200);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/biopharma-gmp/wfi-still-loops", &viewer, None).await;
    let undo_arr = after_undo.as_array().expect("arr");
    assert_eq!(undo_arr.len(), 9);
    let restored = undo_arr.iter().find(|x| x["id"] == json!(oz_id)).expect("restored locked WFI");
    assert_eq!(restored["name"], json!("WFI-Ozone-20C"));
    assert_eq!(restored["locked"], json!(true));

    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, Some(json!({}))).await.0, 200);
    assert_eq!(
        send_json(&base, "GET", "/api/studio/biopharma-gmp/wfi-still-loops", &viewer, None).await.1.as_array().expect("arr").len(),
        8
    );
}

#[tokio::test]
async fn phase102_sterile_isolator_annex1_vhp_rbac_and_undo_redo() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;
    let valid_si = base_si();

    assert_eq!(send_unauth(&base, "GET", "/api/studio/biopharma-gmp/sterile-isolators", None).await.0, 401);
    assert_eq!(send_unauth(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", Some(valid_si.clone())).await.0, 401);
    assert_eq!(send_unauth(&base, "DELETE", "/api/studio/biopharma-gmp/sterile-isolators/1", None).await.0, 401);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &viewer, Some(valid_si.clone())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &reviewer, Some(valid_si.clone())).await.0, 403);

    let (s, rec) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(valid_si.clone())).await;
    assert_eq!(s, 201, "create failed: {rec}");
    let v_udaf = rec["udaf_velocity_m_s"].as_f64().expect("udaf");
    assert!((v_udaf - 0.45).abs() < 0.001);
    let ach = rec["air_changes_per_hour"].as_f64().expect("ach");
    assert!((ach - 810.0).abs() < 0.1);
    let log_red = rec["vhp_log_reduction"].as_f64().expect("log_red");
    assert!((log_red - 7.6).abs() < 0.01);
    assert_eq!(rec["condensation_risk"], json!(false));
    assert_eq!(rec["isolator_compliant"], json!(true));

    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/sterile-isolators/1", &viewer, None).await.0, 403);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/sterile-isolators/1", &reviewer, None).await.0, 403);

    // Flip 1: Low UDAF (< 0.36 m/s)
    let mut low_udaf = valid_si.clone();
    low_udaf["name"] = json!("SI-LowUDAF");
    low_udaf["supply_airflow_m3_h"] = json!(6000.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(low_udaf)).await;
    assert_eq!(s, 201);
    assert!(r["udaf_velocity_m_s"].as_f64().expect("v") < 0.36);
    assert_eq!(r["isolator_compliant"], json!(false));

    // Flip 2: High UDAF (> 0.54 m/s)
    let mut high_udaf = valid_si.clone();
    high_udaf["name"] = json!("SI-HighUDAF");
    high_udaf["supply_airflow_m3_h"] = json!(13000.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(high_udaf)).await;
    assert_eq!(s, 201);
    assert!(r["udaf_velocity_m_s"].as_f64().expect("v") > 0.54);
    assert_eq!(r["isolator_compliant"], json!(false));

    // Flip 3: Low positive ΔP (< +15 Pa)
    let mut low_dp = valid_si.clone();
    low_dp["name"] = json!("SI-LowDP");
    low_dp["diff_pressure_pa"] = json!(8.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(low_dp)).await;
    assert_eq!(s, 201);
    assert_eq!(r["pressure_compliant"], json!(false));
    assert_eq!(r["isolator_compliant"], json!(false));

    // Flip 4: ISO 14644-7 Class 2 leak rate breach (0.30 %/h > 0.25 %/h)
    let mut leaky = valid_si.clone();
    leaky["name"] = json!("SI-Leaky-Class2");
    leaky["hourly_leak_rate_pct"] = json!(0.30);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(leaky)).await;
    assert_eq!(s, 201);
    assert_eq!(r["isolator_compliant"], json!(false));

    // Flip 5: Short VHP dwell (< 6-log spore kill)
    let mut short_vhp = valid_si.clone();
    short_vhp["name"] = json!("SI-ShortVHP");
    short_vhp["vhp_dwell_min"] = json!(10.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(short_vhp)).await;
    assert_eq!(s, 201);
    assert!(r["vhp_log_reduction"].as_f64().expect("lr") < 6.0);
    assert_eq!(r["isolator_compliant"], json!(false));

    // Flip 6: Ambient VHP condensation risk (460 ppm at 24 C >= 85% saturation margin)
    let mut cond_vhp = valid_si.clone();
    cond_vhp["name"] = json!("SI-Condense-24C");
    cond_vhp["vhp_conc_ppm"] = json!(460.0);
    cond_vhp["chamber_temp_c"] = json!(24.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(cond_vhp)).await;
    assert_eq!(s, 201);
    assert_eq!(r["condensation_risk"], json!(true));
    assert_eq!(r["isolator_compliant"], json!(false));

    // Flip 7: Negative containment insufficient ΔP (-10 Pa > -15 Pa)
    let mut neg_fail = valid_si.clone();
    neg_fail["name"] = json!("SI-OEB5-WeakNeg");
    neg_fail["isolator_mode"] = json!("negative_containment");
    neg_fail["diff_pressure_pa"] = json!(-10.0);
    let (s, r) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(neg_fail)).await;
    assert_eq!(s, 201);
    assert_eq!(r["pressure_compliant"], json!(false));
    assert_eq!(r["isolator_compliant"], json!(false));

    // Compliant negative containment (-25 Pa, locked)
    let mut neg_ok = valid_si.clone();
    neg_ok["name"] = json!("SI-OEB5-Neg");
    neg_ok["isolator_mode"] = json!("negative_containment");
    neg_ok["diff_pressure_pa"] = json!(-25.0);
    neg_ok["locked"] = json!(true);
    let (s, neg) = send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(neg_ok)).await;
    assert_eq!(s, 201);
    assert_eq!(neg["pressure_compliant"], json!(true));
    assert_eq!(neg["isolator_compliant"], json!(true));
    let neg_id = neg["id"].as_u64().expect("neg_id");

    let mut with_extra = valid_si.clone();
    with_extra["unknown_field"] = json!(true);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(with_extra)).await.0, 400);
    let mut bad_vol = valid_si;
    bad_vol["chamber_volume_m3"] = json!(0.1);
    assert_eq!(send_json(&base, "POST", "/api/studio/biopharma-gmp/sterile-isolators", &editor, Some(bad_vol)).await.0, 400);

    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/sterile-isolators/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/biopharma-gmp/sterile-isolators/9999", &editor, None).await.0, 404);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/biopharma-gmp/sterile-isolators/{neg_id}"), &editor, None).await.0, 409);
    let (s, del) = send_json(&base, "DELETE", &format!("/api/studio/biopharma-gmp/sterile-isolators/{neg_id}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_eq!(del["deleted"]["id"], json!(neg_id));

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &admin, Some(json!({}))).await.0, 200);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/biopharma-gmp/sterile-isolators", &viewer, None).await;
    let undo_arr = after_undo.as_array().expect("arr");
    assert_eq!(undo_arr.len(), 9);
    let restored = undo_arr.iter().find(|x| x["id"] == json!(neg_id)).expect("restored locked SI");
    assert_eq!(restored["name"], json!("SI-OEB5-Neg"));
    assert_eq!(restored["locked"], json!(true));

    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &admin, Some(json!({}))).await.0, 200);
    assert_eq!(
        send_json(&base, "GET", "/api/studio/biopharma-gmp/sterile-isolators", &viewer, None).await.1.as_array().expect("arr").len(),
        8
    );
}

#[tokio::test]
async fn phase102_mcp_tools_list_309_and_crud_roundtrip() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    // Unauthenticated MCP call rejected with 401
    let (unauth_s, _) =
        send_unauth(&base, "POST", "/api/studio/mcp", Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })))
            .await;
    assert_eq!(unauth_s, 401);

    let (s, resp) = mcp_call(&base, &viewer, "tools/list", json!({})).await;
    assert_eq!(s, 200);
    let tools = resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 348, "expected 309 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_bioreactor_vessel", "revcraft_manage_wfi_still_loop", "revcraft_manage_sterile_isolator"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }
    for (tool, list_key, template) in [
        ("revcraft_manage_bioreactor_vessel", "bioreactor_vessels", base_bg()),
        ("revcraft_manage_wfi_still_loop", "wfi_still_loops", base_wf()),
        ("revcraft_manage_sterile_isolator", "sterile_isolators", base_si()),
    ] {
        let mut create_args = template;
        create_args["action"] = json!("create");
        create_args["locked"] = json!(true);

        // RBAC blocks Viewer and Reviewer with explicit role message
        let (_, err_v) = mcp_call(&base, &viewer, "tools/call", json!({ "name": tool, "arguments": create_args })).await;
        assert_eq!(err_v["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_v).contains("Editor role required"), "unexpected viewer err: {err_v}");

        let (_, err_r) = mcp_call(&base, &reviewer, "tools/call", json!({ "name": tool, "arguments": create_args })).await;
        assert_eq!(err_r["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_r).contains("Editor role required"), "unexpected reviewer err: {err_r}");

        // Missing & unsupported action
        let (_, err_no_act) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": {} })).await;
        assert_eq!(err_no_act["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_no_act).contains("action"), "unexpected missing-action err: {err_no_act}");

        let (_, err_bad_act) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": { "action": "bogus" } })).await;
        assert_eq!(err_bad_act["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_bad_act).contains("unsupported action"), "unexpected bad-action err: {err_bad_act}");

        // Unknown fields rejected on create, list, and delete
        let mut extra = create_args.clone();
        extra["extra_key"] = json!(1);
        let (_, err_ex) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": extra })).await;
        assert_eq!(err_ex["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_ex).contains("unknown field"), "unexpected extra-key err: {err_ex}");

        let (_, err_lst) =
            mcp_call(&base, &viewer, "tools/call", json!({ "name": tool, "arguments": { "action": "list", "unexpected": 1 } })).await;
        assert_eq!(err_lst["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_lst).contains("unexpected extra"), "unexpected list-extra err: {err_lst}");

        let (_, err_del_ex) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 1, "extra": 1 } })).await;
        assert_eq!(err_del_ex["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_del_ex).contains("unknown field"), "unexpected delete-extra err: {err_del_ex}");

        let (_, err_0) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 0 } })).await;
        assert_eq!(err_0["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_0).contains("id must be >= 1"), "unexpected id==0 err: {err_0}");

        let (_, err_404) =
            mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 9999 } })).await;
        assert_eq!(err_404["result"]["isError"], json!(true));
        assert!(mcp_err_text(&err_404).contains("not found"), "unexpected 404 err: {err_404}");

        // Create, verify listed by exact id, verify locked RBAC, and Admin delete
        let (_, created) = mcp_call(&base, &editor, "tools/call", json!({ "name": tool, "arguments": create_args })).await;
        let id = created["result"]["structuredContent"]["id"].as_u64().expect("id");

        let (_, lst) = mcp_call(&base, &viewer, "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert_ne!(lst["result"]["isError"], json!(true));
        let listed = lst["result"]["structuredContent"][list_key].as_array().expect("listed array");
        assert!(listed.iter().any(|x| x["id"] == json!(id)), "{tool} list missing created id {id}");

        for (role_tok, expected_msg) in [(&viewer, "Editor role required"), (&reviewer, "Editor role required"), (&editor, "locked")] {
            let (_, blk) =
                mcp_call(&base, role_tok, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": id } })).await;
            assert_eq!(blk["result"]["isError"], json!(true));
            assert!(mcp_err_text(&blk).contains(expected_msg), "unexpected locked-del err: {blk}");
        }
        let (_, del) = mcp_call(&base, &admin, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": id } })).await;
        assert_eq!(del["result"]["structuredContent"]["deleted"]["id"], json!(id));
    }
}

#[tokio::test]
async fn phase102_dos_cap_512_enforced_with_recovery_all_three() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;
    for (path, template) in [
        ("/api/studio/biopharma-gmp/bioreactor-vessels", base_bg()),
        ("/api/studio/biopharma-gmp/wfi-still-loops", base_wf()),
        ("/api/studio/biopharma-gmp/sterile-isolators", base_si()),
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
        assert!(err_body.to_string().contains("512"));
        assert_eq!(send_json(&base, "DELETE", &format!("{path}/1"), &editor, None).await.0, 200);
        let mut recovered = template;
        recovered["name"] = json!("Cap-Recovered");
        assert_eq!(send_json(&base, "POST", path, &editor, Some(recovered)).await.0, 201);
    }
}

#[tokio::test]
async fn phase102_ui_assets_csp_and_modal_markers() {
    let (base, viewer, _reviewer, _editor, _admin, _dir) = spawn_server().await;
    let (s, csp, html) = send_json_with_headers(&base, "GET", "/", Some(&viewer), None).await;
    assert_eq!(s, 200);
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(!csp.contains("'unsafe-eval'"), "CSP must forbid unsafe-eval: {csp}");
    assert!(!csp.contains('*'), "CSP must forbid wildcard *: {csp}");
    let script_src = csp.split(';').map(str::trim).find(|d| d.starts_with("script-src")).expect("script-src directive");
    assert_eq!(script_src, "script-src 'self'", "script-src must be strictly 'self': {script_src}");
    let html_str = html["raw"].as_str().unwrap_or("");
    assert!(html_str.contains("btn-p102-open"));
    assert!(html_str.contains("modal-p102"));
    assert!(html_str.contains("<fieldset class=\"full\">"));
    assert!(html_str.contains("<legend>"));
    let lower_html = html_str.to_ascii_lowercase();
    assert!(!lower_html.contains("onclick"));
    assert!(!lower_html.contains("onerror="));
    assert!(!lower_html.contains("onload="));
    let (s, _, js) = send_json_with_headers(&base, "GET", "/app.js", Some(&viewer), None).await;
    assert_eq!(s, 200);
    let lower_js = js["raw"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(lower_js.contains("p102-bg-create"));
    assert!(lower_js.contains("p102-wf-create"));
    assert!(lower_js.contains("p102-si-create"));
    assert!(!lower_js.contains("innerhtml"));
    assert!(!lower_js.contains("outerhtml"));
    assert!(!lower_js.contains("insertadjacenthtml"));
    assert!(!lower_js.contains("eval("));
    assert!(!lower_js.contains("new function("));
    assert!(!lower_js.contains("javascript:"));
}
