//! Phase 105 TDD: Green Hydrogen Electrolysis, Compression Storage & SAE J2601 / ASME B31.12 Pipeline Suite
//! (315 -> 318 MCP tools):
//! - EL #316: `revcraft_manage_hydrogen_electrolyzer_bay` (`/api/studio/green-hydrogen/electrolyzer-bays`)
//! - HC #317: `revcraft_manage_hydrogen_compression_storage` (`/api/studio/green-hydrogen/compression-storage`)
//! - HD #318: `revcraft_manage_hydrogen_dispenser_pipeline` (`/api/studio/green-hydrogen/dispenser-pipelines`)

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

async fn spawn_server() -> (String, String, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase105.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase105-green-hydrogen-suite32b".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("h2-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("h2-viewer", 3600, now, None).expect("viewer");
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "h2-eng", Role::Editor, now).expect("set editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "h2-viewer", Role::Viewer, now).expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), viewer, editor, admin, dir)
}

async fn send_raw(base: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, String, String, Value) {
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
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|_| json!({ "raw": text }));
    (status, csp, text, parsed)
}

async fn send_json(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
    let (s, _, _, v) = send_raw(base, method, path, Some(token), body).await;
    (s, v)
}

async fn send_unauth(base: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (s, _, _, v) = send_raw(base, method, path, None, body).await;
    (s, v)
}

async fn mcp_call(base: &str, token: Option<&str>, method: &str, params: Value) -> (u16, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    });
    let (s, _, _, v) = send_raw(base, "POST", "/api/studio/mcp", token, Some(payload)).await;
    (s, v)
}

fn baseline_el() -> Value {
    json!({
        "name": "PEM-Electrolyzer-Bay-01",
        "electrolyzer_type": "pem",
        "stack_power_mw": 20.0,
        "specific_energy_kwh_kg": 52.0,
        "operating_pressure_bar": 30.0,
        "bay_volume_m3": 2400.0,
        "ventilation_ach": 15.0,
        "credible_leak_nm3_h": 250.0,
        "locked": false
    })
}

fn baseline_hc() -> Value {
    json!({
        "name": "H2-Cascade-Compressor-01",
        "compressor_type": "diaphragm_oil_free",
        "mass_flow_kg_h": 400.0,
        "suction_pressure_bar": 30.0,
        "discharge_pressure_bar": 900.0,
        "stages": 4,
        "suction_temp_c": 25.0,
        "isentropic_efficiency_pct": 78.0,
        "storage_volume_m3": 45.0,
        "setback_distance_m": 18.0,
        "locked": false
    })
}

fn baseline_hd() -> Value {
    json!({
        "name": "H70-HeavyDuty-Dispenser-01",
        "fueling_protocol": "sae_j2601_h70_t40",
        "dispense_rate_kg_min": 3.6,
        "precooling_temp_c": -40.0,
        "pipe_od_mm": 60.3,
        "pipe_wall_mm": 11.09,
        "design_pressure_bar": 875.0,
        "smys_mpa": 450.0,
        "material_performance_factor": 0.9,
        "gas_velocity_m_s": 14.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase105_electrolyzer_bay_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, created) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(baseline_el())).await;
    assert_eq!(st, 201, "baseline EL failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["iso22734_compliant"], true);
    let h2_kg_h = created["h2_production_kg_h"].as_f64().unwrap();
    let h2_nm3_h = created["h2_production_nm3_h"].as_f64().unwrap();
    let di_m3_h = created["di_water_feed_m3_h"].as_f64().unwrap();
    let cool_kw = created["cooling_rejection_kw"].as_f64().unwrap();
    let lfl_pct = created["leak_lfl_pct"].as_f64().unwrap();
    // 20 MW = 20,000 kW / 52.0 kWh/kg = 384.62 kg/h
    assert!((h2_kg_h - (20_000.0 / 52.0)).abs() < 0.05, "h2_kg_h={h2_kg_h}");
    assert!((h2_nm3_h - h2_kg_h * 11.126).abs() < 1.0, "h2_nm3_h={h2_nm3_h}");
    assert!((di_m3_h - h2_kg_h * 0.010).abs() < 0.05, "di_m3_h={di_m3_h}");
    assert!(cool_kw > 4500.0 && cool_kw < 5500.0, "cool_kw={cool_kw}");
    assert!(lfl_pct > 10.0 && lfl_pct <= 25.0, "lfl_pct={lfl_pct}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    // For bay_volume_m3=2400, ach=12.0 -> vent_m3_h=28800; 25% LFL (=1.0% vol) -> leak = 288.0 Nm3/h
    let mut exact = baseline_el();
    exact["name"] = json!("EL-Exact-Boundary");
    exact["ventilation_ach"] = json!(12.0);
    exact["credible_leak_nm3_h"] = json!(288.0);
    exact["specific_energy_kwh_kg"] = json!(58.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert!((res["leak_lfl_pct"].as_f64().unwrap() - 25.0).abs() <= 0.01);
    assert_eq!(res["iso22734_compliant"], true);

    for (field, bad_val) in [
        ("ventilation_ach", 11.99),
        ("specific_energy_kwh_kg", 58.01),
        ("credible_leak_nm3_h", 360.15), // baseline ach=15 -> vent=36000 -> 25.01% LFL at 360.15
    ] {
        let mut eps = baseline_el();
        eps["name"] = json!(format!("EL-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        if field == "credible_leak_nm3_h" {
            assert!(res["leak_lfl_pct"].as_f64().unwrap() > 25.0, "expected leak_lfl_pct > 25.0, got {}", res["leak_lfl_pct"]);
        }
        assert_eq!(res["iso22734_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // PEM/Alkaline cannot beat HHV (39.4 kWh/kg), whereas SOEC allows down to 33.33 kWh/kg
    let mut pem_sub_hhv = baseline_el();
    pem_sub_hhv["specific_energy_kwh_kg"] = json!(39.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(pem_sub_hhv)).await.0, 400);
    let mut soec_low = baseline_el();
    soec_low["name"] = json!("EL-SOEC-35");
    soec_low["electrolyzer_type"] = json!("soec");
    soec_low["specific_energy_kwh_kg"] = json!(35.0);
    let (st, soec_low_res) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(soec_low)).await;
    assert_eq!(st, 201);
    assert_eq!(soec_low_res["iso22734_compliant"], true);

    // SOEC high-efficiency class allows specific_energy_kwh_kg <= 45.0; 45.01 flips non-compliant
    let mut soec = baseline_el();
    soec["name"] = json!("EL-SOEC-Exact");
    soec["electrolyzer_type"] = json!("soec");
    soec["specific_energy_kwh_kg"] = json!(45.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(soec.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["iso22734_compliant"], true);

    soec["name"] = json!("EL-SOEC-Eps");
    soec["specific_energy_kwh_kg"] = json!(45.01);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(soec)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iso22734_compliant"], false);

    // Validation: invalid enum -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_type = baseline_el();
    bad_type["electrolyzer_type"] = json!("nuclear_magic");
    let (st, err) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(bad_type)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("electrolyzer_type"));

    for (field, bad_val) in [
        ("stack_power_mw", json!(0.0)),
        ("stack_power_mw", json!(-5.0)),
        ("specific_energy_kwh_kg", json!(10.0)),
        ("ventilation_ach", json!(250.0)),
    ] {
        let mut bad = baseline_el();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(bad)).await;
        assert_eq!(st, 400, "EL {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_el();
    bad_extra["extra_el"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/electrolyzer-bays", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase105_compression_storage_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, created) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(baseline_hc())).await;
    assert_eq!(st, 201, "baseline HC failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["nfpa2_compliant"], true);
    let stage_r = created["stage_pressure_ratio"].as_f64().unwrap();
    let t_out = created["stage_discharge_temp_c"].as_f64().unwrap();
    let p_kw = created["compression_power_kw"].as_f64().unwrap();
    let stored_kg = created["stored_h2_mass_kg"].as_f64().unwrap();
    // (900/30)^(1/4) = 30^(1/4) = 2.3403
    assert!((stage_r - 30.0_f64.powf(1.0 / 4.0)).abs() < 0.01, "stage_r={stage_r}");
    assert!(t_out > 100.0 && t_out <= 135.0, "t_out={t_out}");
    assert!(p_kw > 500.0 && p_kw < 1200.0, "p_kw={p_kw}");
    assert!(stored_kg > 1500.0 && stored_kg < 2500.0, "stored_kg={stored_kg}");

    // Exact == boundaries stay compliant (with 5 stages so T_out <= 135 C at 70% eff); +/- 0.01 flips non-compliant
    let mut exact = baseline_hc();
    exact["name"] = json!("HC-Exact-Boundary");
    exact["stages"] = json!(5);
    exact["setback_distance_m"] = json!(15.0);
    exact["isentropic_efficiency_pct"] = json!(70.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa2_compliant"], true);

    for (field, bad_val) in [("setback_distance_m", 14.99), ("isentropic_efficiency_pct", 69.99)] {
        let mut eps = baseline_hc();
        eps["name"] = json!(format!("HC-Eps-{field}"));
        eps["stages"] = json!(5);
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["nfpa2_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Exact == vs +0.01 boundary flip on derived stage_discharge_temp_c <= 135.0 C
    let stage_r_4 = (900.0_f64 / 30.0).powf(0.25);
    let k_exp = (1.405_f64 - 1.0) / 1.405;
    let factor = (stage_r_4.powf(k_exp) - 1.0) / 0.80;
    let t_suction_exact = (135.0 - 273.15 * factor) / (1.0 + factor);

    let mut t_ok = baseline_hc();
    t_ok["name"] = json!("HC-TOut-Exact-135");
    t_ok["isentropic_efficiency_pct"] = json!(80.0);
    t_ok["suction_temp_c"] = json!(t_suction_exact - 1e-4);
    let (st, res_ok) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(t_ok)).await;
    assert_eq!(st, 201);
    assert!((res_ok["stage_discharge_temp_c"].as_f64().unwrap() - 135.0).abs() <= 0.01);
    assert_eq!(res_ok["nfpa2_compliant"], true, "T_out == 135.0 C must stay compliant");

    let mut t_over = baseline_hc();
    t_over["name"] = json!("HC-TOut-Eps-135.01");
    t_over["isentropic_efficiency_pct"] = json!(80.0);
    t_over["suction_temp_c"] = json!(t_suction_exact + 0.01);
    let (st, res_over) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(t_over)).await;
    assert_eq!(st, 201);
    assert!(res_over["stage_discharge_temp_c"].as_f64().unwrap() > 135.0);
    assert_eq!(res_over["nfpa2_compliant"], false, "T_out > 135.0 C must flip non-compliant");

    // Fewer stages (3 stages for 30 -> 900 bar) drives discharge temp > 135 C -> non-compliant
    let mut hot = baseline_hc();
    hot["name"] = json!("HC-ThreeStage-Hot");
    hot["stages"] = json!(3);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(hot)).await;
    assert_eq!(st, 201);
    assert!(res["stage_discharge_temp_c"].as_f64().unwrap() > 135.0);
    assert_eq!(res["nfpa2_compliant"], false);

    // Validation: discharge <= suction -> 400, invalid enum -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_p = baseline_hc();
    bad_p["discharge_pressure_bar"] = json!(30.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(bad_p)).await;
    assert_eq!(st, 400);

    let mut bad_cmp = baseline_hc();
    bad_cmp["compressor_type"] = json!("scroll_unknown");
    let (st, err) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(bad_cmp)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("compressor_type"));

    for (field, bad_val) in [
        ("mass_flow_kg_h", json!(0.0)),
        ("mass_flow_kg_h", json!(-10.0)),
        ("stages", json!(0)),
        ("isentropic_efficiency_pct", json!(100.0)),
    ] {
        let mut bad = baseline_hc();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(bad)).await;
        assert_eq!(st, 400, "HC {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_hc();
    bad_extra["extra_hc"] = json!(true);
    let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/compression-storage", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase105_dispenser_pipeline_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, created) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(baseline_hd())).await;
    assert_eq!(st, 201, "baseline HD failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["asme_b31_12_compliant"], true);
    let hoop = created["hoop_stress_mpa"].as_f64().unwrap();
    let allow = created["allowable_stress_mpa"].as_f64().unwrap();
    let util = created["stress_utilization_ratio"].as_f64().unwrap();
    let precool_kw = created["precooling_duty_kw"].as_f64().unwrap();
    // Barlow: P_mpa * D / (2 * t) = 87.5 * 60.3 / (2 * 11.09) = 237.88 MPa
    assert!((hoop - (87.5 * 60.3 / (2.0 * 11.09))).abs() < 0.05, "hoop={hoop}");
    // ASME B31.12 Option B Location Class 1 cap: 0.72 * 450 * 0.9 = 291.60 MPa
    assert!((allow - 291.6).abs() < 0.01, "allow={allow}");
    assert!(util > 0.5 && util <= 1.0, "util={util}");
    assert!(precool_kw > 30.0 && precool_kw < 90.0, "precool_kw={precool_kw}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_hd();
    exact["name"] = json!("HD-Exact-Boundary");
    exact["precooling_temp_c"] = json!(-33.0); // T40 max allowable dispenser temp = -33 C
    exact["gas_velocity_m_s"] = json!(20.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["asme_b31_12_compliant"], true);

    for (field, bad_val) in [("precooling_temp_c", -32.99), ("precooling_temp_c", -40.01), ("gas_velocity_m_s", 20.01)] {
        let mut eps = baseline_hd();
        eps["name"] = json!(format!("HD-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["asme_b31_12_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Exact == 1.0 vs 1.0001 boundary flip on derived stress_utilization_ratio
    // OD=60, t=10, SMYS=400, Mf=0.9 -> allow=259.2 MPa; hoop = 0.3 * P_bar -> P_bar=864.0 gives exact util=1.0
    let mut util_ok = baseline_hd();
    util_ok["name"] = json!("HD-Util-Exact-1.0");
    util_ok["pipe_od_mm"] = json!(60.0);
    util_ok["pipe_wall_mm"] = json!(10.0);
    util_ok["smys_mpa"] = json!(400.0);
    util_ok["material_performance_factor"] = json!(0.9);
    util_ok["design_pressure_bar"] = json!(864.0);
    let (st, res_u_ok) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(util_ok.clone())).await;
    assert_eq!(st, 201);
    assert!((res_u_ok["stress_utilization_ratio"].as_f64().unwrap() - 1.0).abs() <= 1e-4);
    assert_eq!(res_u_ok["asme_b31_12_compliant"], true, "stress_utilization_ratio == 1.0 must stay compliant");

    let mut util_over = util_ok;
    util_over["name"] = json!("HD-Util-Eps-1.0001");
    util_over["design_pressure_bar"] = json!(864.1);
    let (st, res_u_over) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(util_over)).await;
    assert_eq!(st, 201);
    assert!(res_u_over["stress_utilization_ratio"].as_f64().unwrap() > 1.0);
    assert_eq!(res_u_over["asme_b31_12_compliant"], false, "stress_utilization_ratio > 1.0 must flip non-compliant");

    // Thin pipe wall pushes hoop stress utilization > 1.0 -> non-compliant
    let mut thin = baseline_hd();
    thin["name"] = json!("HD-ThinWall");
    thin["pipe_wall_mm"] = json!(5.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(thin)).await;
    assert_eq!(st, 201);
    assert!(res["stress_utilization_ratio"].as_f64().unwrap() > 1.0);
    assert_eq!(res["asme_b31_12_compliant"], false);

    // Validation: invalid enum -> 400, wall >= od/2 -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_proto = baseline_hd();
    bad_proto["fueling_protocol"] = json!("diesel_pump");
    let (st, err) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(bad_proto)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("fueling_protocol"));

    for (field, bad_val) in [
        ("dispense_rate_kg_min", json!(0.0)),
        ("dispense_rate_kg_min", json!(-1.0)),
        ("pipe_wall_mm", json!(35.0)),
        ("material_performance_factor", json!(1.2)),
    ] {
        let mut bad = baseline_hd();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(bad)).await;
        assert_eq!(st, 400, "HD {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_hd();
    bad_extra["extra_hd"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/green-hydrogen/dispenser-pipelines", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase105_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    for (endpoint, list_key, mut base_payload) in [
        ("/api/studio/green-hydrogen/electrolyzer-bays", "electrolyzer_bays", baseline_el()),
        ("/api/studio/green-hydrogen/compression-storage", "compression_storage", baseline_hc()),
        ("/api/studio/green-hydrogen/dispenser-pipelines", "dispenser_pipelines", baseline_hd()),
    ] {
        let (st, _) = send_unauth(&base, "GET", endpoint, None).await;
        assert_eq!(st, 401, "{endpoint} unauth GET should return 401");
        let (st, _) = send_unauth(&base, "POST", endpoint, Some(base_payload.clone())).await;
        assert_eq!(st, 401, "{endpoint} unauth POST should return 401");
        let (st, _) = send_unauth(&base, "DELETE", &format!("{endpoint}/1"), None).await;
        assert_eq!(st, 401, "{endpoint} unauth DELETE should return 401");

        let (st, _) = send_json(&base, "GET", endpoint, &viewer, None).await;
        assert_eq!(st, 200);
        let (st, _) = send_json(&base, "POST", endpoint, &viewer, Some(base_payload.clone())).await;
        assert_eq!(st, 403);
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/1"), &viewer, None).await;
        assert_eq!(st, 403);

        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/0"), &editor, None).await;
        assert_eq!(st, 400);
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/999"), &editor, None).await;
        assert_eq!(st, 404);

        let (st, created) = send_json(&base, "POST", endpoint, &editor, Some(base_payload.clone())).await;
        assert_eq!(st, 201);
        let id = created["id"].as_u64().unwrap();

        let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
        assert_eq!(st, 200);
        let (st, list) = send_json(&base, "GET", endpoint, &editor, None).await;
        assert_eq!(st, 200);
        assert_eq!(list[list_key].as_array().unwrap().len(), 0);

        let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
        assert_eq!(st, 200);
        let (st, list) = send_json(&base, "GET", endpoint, &editor, None).await;
        assert_eq!(st, 200);
        assert_eq!(list[list_key].as_array().unwrap().len(), 1);

        let (st, del) = send_json(&base, "DELETE", &format!("{endpoint}/{id}"), &editor, None).await;
        assert_eq!(st, 200);
        assert_eq!(del["deleted"]["id"], id);

        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/{id}"), &editor, None).await;
        assert_eq!(st, 404);

        let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
        assert_eq!(st, 200);
        let (st, list) = send_json(&base, "GET", endpoint, &editor, None).await;
        assert_eq!(st, 200);
        assert_eq!(list[list_key].as_array().unwrap().len(), 1);
        let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
        assert_eq!(st, 200);
        let (st, list) = send_json(&base, "GET", endpoint, &editor, None).await;
        assert_eq!(st, 200);
        assert_eq!(list[list_key].as_array().unwrap().len(), 0);

        let mut locked_rec = base_payload.clone();
        locked_rec["locked"] = json!(true);
        locked_rec["name"] = json!("Locked-Item");
        let (st, locked_created) = send_json(&base, "POST", endpoint, &editor, Some(locked_rec)).await;
        assert_eq!(st, 201);
        let locked_id = locked_created["id"].as_u64().unwrap();
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/{locked_id}"), &editor, None).await;
        assert_eq!(st, 409);

        for i in 1..512 {
            base_payload["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", endpoint, &editor, Some(base_payload.clone())).await;
            assert_eq!(st, 201);
        }
        base_payload["name"] = json!("Over-Cap");
        let (st, err) = send_json(&base, "POST", endpoint, &editor, Some(base_payload)).await;
        assert_eq!(st, 400);
        assert!(err.to_string().contains("512"));
    }
}

#[tokio::test]
async fn phase105_mcp_tools_list_count_318_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, _) = mcp_call(&base, None, "tools/list", json!({})).await;
    assert_eq!(st, 401);

    let (st, list) = mcp_call(&base, Some(&viewer), "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 360, "expected 318 MCP tools");
    for name in [
        "revcraft_manage_hydrogen_electrolyzer_bay",
        "revcraft_manage_hydrogen_compression_storage",
        "revcraft_manage_hydrogen_dispenser_pipeline",
    ] {
        let spec = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(spec["inputSchema"]["additionalProperties"], false, "{name} schema must set additionalProperties=false");
    }

    for (tool, list_key, mut payload) in [
        ("revcraft_manage_hydrogen_electrolyzer_bay", "electrolyzer_bays", baseline_el()),
        ("revcraft_manage_hydrogen_compression_storage", "compression_storage", baseline_hc()),
        ("revcraft_manage_hydrogen_dispenser_pipeline", "dispenser_pipelines", baseline_hd()),
    ] {
        let (st, v_list) = mcp_call(&base, Some(&viewer), "tools/call", json!({"name":tool,"arguments":{"action":"list"}})).await;
        assert_eq!(st, 200);
        assert_eq!(v_list["result"]["isError"], false);

        let mut v_create = payload.clone();
        v_create["action"] = json!("create");
        let (st, v_res) = mcp_call(&base, Some(&viewer), "tools/call", json!({"name":tool,"arguments":v_create})).await;
        assert_eq!(st, 200);
        assert_eq!(v_res["result"]["isError"], true);

        let (st, v_del) = mcp_call(&base, Some(&viewer), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":1}})).await;
        assert_eq!(st, 200);
        assert_eq!(v_del["result"]["isError"], true);

        let (st, missing_res) =
            mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"create","name":"Incomplete"}})).await;
        assert_eq!(st, 200);
        assert_eq!(missing_res["result"]["isError"], true);

        payload["action"] = json!("create");
        let mut bad_create = payload.clone();
        bad_create["unknown_param"] = json!(true);
        let (st, bad_res) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":bad_create})).await;
        assert_eq!(st, 200);
        assert_eq!(bad_res["result"]["isError"], true);

        let (st, created) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":payload.clone()})).await;
        assert_eq!(st, 200);
        assert_eq!(created["result"]["isError"], false, "{tool} create err: {created}");
        let id = created["result"]["structuredContent"]["id"].as_u64().unwrap();
        assert_eq!(id, 1);

        let (st, listed) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"list"}})).await;
        assert_eq!(st, 200);
        assert_eq!(listed["result"]["isError"], false);
        assert!(listed["result"]["structuredContent"][list_key].as_array().unwrap().iter().any(|r| r["id"] == id));

        for bad_id in [0u64, 999u64] {
            let (st, bad_del) =
                mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":bad_id}})).await;
            assert_eq!(st, 200);
            assert_eq!(bad_del["result"]["isError"], true);
        }

        let (st, bad_del) =
            mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":id,"extra":1}})).await;
        assert_eq!(st, 200);
        assert_eq!(bad_del["result"]["isError"], true);

        let (st, del) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":id}})).await;
        assert_eq!(st, 200);
        assert_eq!(del["result"]["isError"], false);
        assert_eq!(del["result"]["structuredContent"]["deleted"]["id"], id);

        let (st, listed_after) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"list"}})).await;
        assert_eq!(st, 200);
        assert!(listed_after["result"]["structuredContent"][list_key].as_array().unwrap().is_empty());

        let mut locked_payload = payload;
        locked_payload["name"] = json!("MCP-Locked");
        locked_payload["locked"] = json!(true);
        let (st, l_created) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":locked_payload})).await;
        assert_eq!(st, 200);
        assert_eq!(l_created["result"]["isError"], false);
        let l_id = l_created["result"]["structuredContent"]["id"].as_u64().unwrap();
        let (st, l_del) =
            mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":l_id}})).await;
        assert_eq!(st, 200);
        assert_eq!(l_del["result"]["isError"], true);
    }

    let (st, bad_act) = mcp_call(
        &base,
        Some(&editor),
        "tools/call",
        json!({"name":"revcraft_manage_hydrogen_dispenser_pipeline","arguments":{"action":"purge"}}),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(bad_act["result"]["isError"], true);
}

#[tokio::test]
async fn phase105_strict_csp_and_ui_shell_markers() {
    let (base, _viewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html, _) = send_raw(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    let directives: Vec<&str> = csp.split(';').map(str::trim).collect();
    assert!(directives.contains(&"script-src 'self'"), "CSP script-src mismatch: {csp}");
    assert!(directives.contains(&"frame-ancestors 'none'"), "CSP frame-ancestors missing: {csp}");
    assert!(!csp.contains("'unsafe-eval'"), "CSP must forbid unsafe-eval: {csp}");
    assert!(!csp.contains('*'), "CSP must forbid wildcard *: {csp}");
    for dir in &directives {
        if dir.starts_with("script-src ") {
            assert!(!dir.contains("'unsafe-inline'"));
            assert!(!dir.contains("data:"));
        }
    }

    for marker in [
        "id=\"btn-p105-open\"",
        "id=\"modal-p105\"",
        "id=\"p105-el-name\"",
        "id=\"p105-el-create\"",
        "id=\"p105-hc-name\"",
        "id=\"p105-hc-create\"",
        "id=\"p105-hd-name\"",
        "id=\"p105-hd-create\"",
        "id=\"p105-form-err\"",
        "id=\"p105-form-status\"",
    ] {
        assert!(html.contains(marker), "missing HTML marker {marker}");
    }

    let (st, _, js, _) = send_raw(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    for marker in [
        "openGreenHydrogenToolsModal",
        "handleP105FocusTrap",
        "/api/studio/green-hydrogen/electrolyzer-bays",
        "/api/studio/green-hydrogen/compression-storage",
        "/api/studio/green-hydrogen/dispenser-pipelines",
    ] {
        assert!(js.contains(marker), "missing JS marker {marker}");
    }
}
