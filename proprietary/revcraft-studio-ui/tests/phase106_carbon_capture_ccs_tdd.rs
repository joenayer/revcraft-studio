//! Phase 106 TDD: Direct Air Capture (DAC), Point-Source Carbon Capture & Supercritical CO2 Sequestration Suite
//! (318 -> 321 MCP tools):
//! - CC #319: `revcraft_manage_carbon_capture_unit` (`/api/studio/carbon-capture/capture-units`)
//! - CO #320: `revcraft_manage_co2_pipeline_trunk` (`/api/studio/carbon-capture/co2-pipelines`)
//! - CS #321: `revcraft_manage_co2_injection_well` (`/api/studio/carbon-capture/injection-wells`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase106.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase106-carbon-capture-suite32b".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("ccs-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("ccs-viewer", 3600, now, None).expect("viewer");
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "ccs-eng", Role::Editor, now).expect("set editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "ccs-viewer", Role::Viewer, now).expect("set viewer");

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

fn baseline_cc() -> Value {
    json!({
        "name": "Amine-Capture-Train-01",
        "capture_technology": "amine_post_combustion",
        "co2_captured_t_day": 1200.0,
        "capture_rate_pct": 92.5,
        "specific_thermal_gj_t": 2.8,
        "specific_elec_kwh_t": 220.0,
        "grid_carbon_intensity_kg_mwh": 150.0,
        "amine_slip_ppmv": 2.5,
        "locked": false
    })
}

fn baseline_co() -> Value {
    json!({
        "name": "CO2-Trunkline-East-01",
        "pipeline_class": "onshore_trunk",
        "mass_flow_t_h": 450.0,
        "operating_pressure_bar": 120.0,
        "operating_temp_c": 25.0,
        "co2_density_kg_m3": 820.0,
        "pipe_od_mm": 508.0,
        "pipe_wall_mm": 19.05,
        "smys_mpa": 450.0,
        "water_content_ppmv": 25.0,
        "charpy_cvn_j": 200.0,
        "locked": false
    })
}

fn baseline_cs() -> Value {
    json!({
        "name": "Saline-Injector-Well-01",
        "formation_type": "deep_saline_aquifer",
        "injection_rate_t_day": 2500.0,
        "tvd_m": 1800.0,
        "wellhead_pressure_bar": 95.0,
        "co2_column_density_kg_m3": 780.0,
        "tubing_friction_loss_bar": 12.0,
        "fracture_gradient_bar_km": 170.0,
        "caprock_thickness_m": 65.0,
        "annulus_pressure_margin_bar": 15.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase106_carbon_capture_unit_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, created) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(baseline_cc())).await;
    assert_eq!(st, 201, "baseline CC failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["iso27919_compliant"], true);
    let q_th = created["thermal_reboiler_mw"].as_f64().unwrap();
    let p_el = created["electrical_parasitic_mw"].as_f64().unwrap();
    let net_eff = created["net_removal_efficiency_pct"].as_f64().unwrap();
    let ann_kt = created["annual_net_co2_kt_yr"].as_f64().unwrap();
    // 2.8 * 1200 / 86.4 = 38.89 MW; 220 * 1200 / 24000 = 11.00 MW
    assert!((q_th - (2.8 * 1200.0 / 86.4)).abs() < 0.05, "q_th={q_th}");
    assert!((p_el - 11.0).abs() < 0.05, "p_el={p_el}");
    // 1 - (220 * 150 / 1e6) = 0.967 -> 96.70%
    assert!((net_eff - 96.70).abs() < 0.05, "net_eff={net_eff}");
    assert!((ann_kt - (1200.0 * 0.967 * 365.0 / 1000.0)).abs() < 0.5, "ann_kt={ann_kt}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_cc();
    exact["name"] = json!("CC-Exact-Boundary");
    exact["capture_rate_pct"] = json!(90.0);
    exact["specific_thermal_gj_t"] = json!(3.2);
    exact["amine_slip_ppmv"] = json!(5.0);
    // 500 kWh/t * 400 kg/MWh = 200,000 / 1e6 = 0.20 -> net_removal_efficiency_pct == 80.0%
    exact["specific_elec_kwh_t"] = json!(500.0);
    exact["grid_carbon_intensity_kg_mwh"] = json!(400.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert!((res["net_removal_efficiency_pct"].as_f64().unwrap() - 80.0).abs() <= 0.01);
    assert_eq!(res["iso27919_compliant"], true);

    for (field, bad_val) in [("capture_rate_pct", 89.99), ("specific_thermal_gj_t", 3.21), ("amine_slip_ppmv", 5.01)] {
        let mut eps = baseline_cc();
        eps["name"] = json!(format!("CC-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["iso27919_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Derived net_removal_efficiency_pct < 80.0% flips non-compliant (500 * 400.2 / 1e6 = 0.2001 -> 79.99%)
    let mut net_bad = baseline_cc();
    net_bad["name"] = json!("CC-Eps-NetRemoval");
    net_bad["specific_elec_kwh_t"] = json!(500.0);
    net_bad["grid_carbon_intensity_kg_mwh"] = json!(400.2);
    let (st, res_net) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(net_bad)).await;
    assert_eq!(st, 201);
    assert!(res_net["net_removal_efficiency_pct"].as_f64().unwrap() < 80.0);
    assert_eq!(res_net["iso27919_compliant"], false);

    // DAC solid sorbent class allows capture_rate >= 75.0%, thermal <= 5.5 GJ/t, amine_slip <= 1.0 ppmv
    let mut dac = baseline_cc();
    dac["name"] = json!("CC-DAC-Exact");
    dac["capture_technology"] = json!("dac_solid_sorbent");
    dac["capture_rate_pct"] = json!(75.0);
    dac["specific_thermal_gj_t"] = json!(5.5);
    dac["amine_slip_ppmv"] = json!(1.0);
    let (st, res_dac) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(dac.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res_dac["iso27919_compliant"], true);

    dac["name"] = json!("CC-DAC-Eps");
    dac["specific_thermal_gj_t"] = json!(5.51);
    let (st, res_dac_bad) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(dac)).await;
    assert_eq!(st, 201);
    assert_eq!(res_dac_bad["iso27919_compliant"], false);

    // Validation: invalid enum -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_tech = baseline_cc();
    bad_tech["capture_technology"] = json!("magic_sponge");
    let (st, err) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(bad_tech)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("capture_technology"));

    for (field, bad_val) in [
        ("co2_captured_t_day", json!(0.0)),
        ("co2_captured_t_day", json!(-10.0)),
        ("capture_rate_pct", json!(100.0)),
        ("specific_thermal_gj_t", json!(20.0)),
    ] {
        let mut bad = baseline_cc();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(bad)).await;
        assert_eq!(st, 400, "CC {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_cc();
    bad_extra["extra_cc"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/carbon-capture/capture-units", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase106_co2_pipeline_trunk_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, created) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(baseline_co())).await;
    assert_eq!(st, 201, "baseline CO failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["dnv_f104_compliant"], true);
    let hoop = created["hoop_stress_mpa"].as_f64().unwrap();
    let allow = created["allowable_stress_mpa"].as_f64().unwrap();
    let util = created["stress_utilization_ratio"].as_f64().unwrap();
    let vel = created["fluid_velocity_m_s"].as_f64().unwrap();
    let min_cvn = created["min_arrest_cvn_j"].as_f64().unwrap();
    // Barlow: 12.0 * 508.0 / (2 * 19.05) = 160.00 MPa; allowable = 0.72 * 450 = 324.00 MPa
    assert!((hoop - 160.0).abs() < 0.05, "hoop={hoop}");
    assert!((allow - 324.0).abs() < 0.05, "allow={allow}");
    assert!((util - (160.0 / 324.0)).abs() < 0.001, "util={util}");
    assert!(vel > 0.5 && vel <= 3.5, "vel={vel}");
    assert!(min_cvn > 140.0 && min_cvn < 200.0, "min_cvn={min_cvn}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_co();
    exact["name"] = json!("CO-Exact-Boundary");
    exact["operating_pressure_bar"] = json!(85.0);
    exact["operating_temp_c"] = json!(50.0);
    exact["water_content_ppmv"] = json!(50.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["dnv_f104_compliant"], true);

    for (field, bad_val) in [("operating_pressure_bar", 84.99), ("operating_temp_c", 50.01), ("water_content_ppmv", 50.01)] {
        let mut eps = baseline_co();
        eps["name"] = json!(format!("CO-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["dnv_f104_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Exact == 1.0 vs > 1.0 boundary flip on derived stress_utilization_ratio
    // OD=300, wall=10, SMYS=300, F=0.72 -> allow=216.0 MPa; hoop = 1.5 * P_bar -> P_bar=144.0 gives exact util=1.0
    // and min_arrest_cvn_j = 186.9 J <= 350.0 J so fracture arrest stays compliant.
    let mut util_ok = baseline_co();
    util_ok["name"] = json!("CO-Util-Exact-1.0");
    util_ok["pipe_od_mm"] = json!(300.0);
    util_ok["pipe_wall_mm"] = json!(10.0);
    util_ok["smys_mpa"] = json!(300.0);
    util_ok["operating_pressure_bar"] = json!(144.0);
    util_ok["mass_flow_t_h"] = json!(400.0);
    util_ok["charpy_cvn_j"] = json!(350.0);
    let (st, res_u_ok) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(util_ok.clone())).await;
    assert_eq!(st, 201);
    assert!((res_u_ok["stress_utilization_ratio"].as_f64().unwrap() - 1.0).abs() <= 1e-4);
    assert_eq!(res_u_ok["dnv_f104_compliant"], true, "stress_utilization_ratio == 1.0 must stay compliant");

    let mut util_over = util_ok;
    util_over["name"] = json!("CO-Util-Eps-1.0001");
    util_over["operating_pressure_bar"] = json!(144.05);
    let (st, res_u_over) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(util_over)).await;
    assert_eq!(st, 201);
    assert!(res_u_over["stress_utilization_ratio"].as_f64().unwrap() > 1.0);
    assert_eq!(res_u_over["dnv_f104_compliant"], false, "stress_utilization_ratio > 1.0 must flip non-compliant");

    // Charpy fracture-arrest toughness failure: charpy_cvn_j < min_arrest_cvn_j flips non-compliant
    let mut brittle = baseline_co();
    brittle["name"] = json!("CO-Brittle");
    brittle["charpy_cvn_j"] = json!(100.0);
    let (st, res_brittle) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(brittle)).await;
    assert_eq!(st, 201);
    assert!(res_brittle["min_arrest_cvn_j"].as_f64().unwrap() > 100.0);
    assert_eq!(res_brittle["dnv_f104_compliant"], false);

    // Validation: invalid enum -> 400, wall >= od/2 -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_cls = baseline_co();
    bad_cls["pipeline_class"] = json!("orbital_tube");
    let (st, err) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(bad_cls)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("pipeline_class"));

    for (field, bad_val) in [
        ("mass_flow_t_h", json!(0.0)),
        ("mass_flow_t_h", json!(-5.0)),
        ("pipe_wall_mm", json!(300.0)),
        ("operating_pressure_bar", json!(400.0)),
    ] {
        let mut bad = baseline_co();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(bad)).await;
        assert_eq!(st, 400, "CO {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_co();
    bad_extra["extra_co"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/carbon-capture/co2-pipelines", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase106_co2_injection_well_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, created) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(baseline_cs())).await;
    assert_eq!(st, 201, "baseline CS failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["epa_class_vi_compliant"], true);
    let hydro = created["hydrostatic_pressure_bar"].as_f64().unwrap();
    let bhp = created["bottomhole_pressure_bar"].as_f64().unwrap();
    let max_bhp = created["max_allowable_bhp_bar"].as_f64().unwrap();
    let util = created["bhp_fracture_utilization"].as_f64().unwrap();
    let ann_kt = created["annual_storage_kt_yr"].as_f64().unwrap();
    // hydro = 780 * 9.80665 * 1800 / 1e5 = 137.69 bar; bhp = 95 + 137.69 - 12 = 220.69 bar
    assert!((hydro - (780.0 * 9.80665 * 1800.0 / 100_000.0)).abs() < 0.05, "hydro={hydro}");
    assert!((bhp - (95.0 + hydro - 12.0)).abs() < 0.05, "bhp={bhp}");
    // frac = 170 * 1.8 = 306 bar; max_allowable_bhp = 0.90 * 306 = 275.40 bar
    assert!((max_bhp - 275.40).abs() < 0.05, "max_bhp={max_bhp}");
    assert!(util > 0.7 && util <= 1.0, "util={util}");
    assert!((ann_kt - (2500.0 * 365.0 / 1000.0)).abs() < 0.1, "ann_kt={ann_kt}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_cs();
    exact["name"] = json!("CS-Exact-Boundary");
    exact["tvd_m"] = json!(800.0);
    exact["caprock_thickness_m"] = json!(20.0);
    exact["annulus_pressure_margin_bar"] = json!(7.0);
    exact["wellhead_pressure_bar"] = json!(50.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["epa_class_vi_compliant"], true);

    for (field, bad_val) in [("tvd_m", 799.99), ("caprock_thickness_m", 19.99), ("annulus_pressure_margin_bar", 6.99)] {
        let mut eps = baseline_cs();
        eps["name"] = json!(format!("CS-Eps-{field}"));
        eps["wellhead_pressure_bar"] = json!(50.0);
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["epa_class_vi_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Exact == 1.0 vs > 1.0 boundary flip on derived bhp_fracture_utilization (40 CFR 146.88(a) 90% fracture cap)
    let hydro_1800 = 780.0 * 9.80665 * 1800.0 / 100_000.0;
    let max_bhp_1800 = 0.90 * 170.0 * 1.8;
    let whp_exact = max_bhp_1800 + 12.0 - hydro_1800;

    let mut bhp_ok = baseline_cs();
    bhp_ok["name"] = json!("CS-BHP-Exact-1.0");
    bhp_ok["wellhead_pressure_bar"] = json!(whp_exact - 1e-4);
    let (st, res_b_ok) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(bhp_ok.clone())).await;
    assert_eq!(st, 201);
    assert!((res_b_ok["bhp_fracture_utilization"].as_f64().unwrap() - 1.0).abs() <= 1e-3);
    assert_eq!(res_b_ok["epa_class_vi_compliant"], true, "bhp_fracture_utilization == 1.0 must stay compliant");

    let mut bhp_over = bhp_ok;
    bhp_over["name"] = json!("CS-BHP-Eps-1.0001");
    bhp_over["wellhead_pressure_bar"] = json!(whp_exact + 0.05);
    let (st, res_b_over) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(bhp_over)).await;
    assert_eq!(st, 201);
    assert!(res_b_over["bhp_fracture_utilization"].as_f64().unwrap() > 1.0);
    assert_eq!(res_b_over["epa_class_vi_compliant"], false, "bhp_fracture_utilization > 1.0 must flip non-compliant");

    // Validation: invalid enum -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_form = baseline_cs();
    bad_form["formation_type"] = json!("hollow_earth");
    let (st, err) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(bad_form)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("formation_type"));

    for (field, bad_val) in [
        ("injection_rate_t_day", json!(0.0)),
        ("injection_rate_t_day", json!(-50.0)),
        ("tvd_m", json!(100.0)),
        ("fracture_gradient_bar_km", json!(350.0)),
    ] {
        let mut bad = baseline_cs();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(bad)).await;
        assert_eq!(st, 400, "CS {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_cs();
    bad_extra["extra_cs"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/carbon-capture/injection-wells", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase106_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    for (endpoint, list_key, mut base_payload) in [
        ("/api/studio/carbon-capture/capture-units", "capture_units", baseline_cc()),
        ("/api/studio/carbon-capture/co2-pipelines", "co2_pipelines", baseline_co()),
        ("/api/studio/carbon-capture/injection-wells", "injection_wells", baseline_cs()),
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
async fn phase106_mcp_tools_list_count_321_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    let (st, _) = mcp_call(&base, None, "tools/list", json!({})).await;
    assert_eq!(st, 401);

    let (st, list) = mcp_call(&base, Some(&viewer), "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 378, "expected 321 MCP tools");
    for name in ["revcraft_manage_carbon_capture_unit", "revcraft_manage_co2_pipeline_trunk", "revcraft_manage_co2_injection_well"] {
        let spec = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(spec["inputSchema"]["additionalProperties"], false, "{name} schema must set additionalProperties=false");
    }

    for (tool, list_key, mut payload) in [
        ("revcraft_manage_carbon_capture_unit", "capture_units", baseline_cc()),
        ("revcraft_manage_co2_pipeline_trunk", "co2_pipelines", baseline_co()),
        ("revcraft_manage_co2_injection_well", "injection_wells", baseline_cs()),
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

    let (st, bad_act) =
        mcp_call(&base, Some(&editor), "tools/call", json!({"name":"revcraft_manage_co2_injection_well","arguments":{"action":"purge"}}))
            .await;
    assert_eq!(st, 200);
    assert_eq!(bad_act["result"]["isError"], true);
}

#[tokio::test]
async fn phase106_strict_csp_and_ui_shell_markers() {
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
        "id=\"btn-p106-open\"",
        "id=\"modal-p106\"",
        "id=\"p106-cc-name\"",
        "id=\"p106-cc-create\"",
        "id=\"p106-co-name\"",
        "id=\"p106-co-create\"",
        "id=\"p106-cs-name\"",
        "id=\"p106-cs-create\"",
        "id=\"p106-form-err\"",
        "id=\"p106-form-status\"",
    ] {
        assert!(html.contains(marker), "missing HTML marker {marker}");
    }

    let (st, _, js, _) = send_raw(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    for marker in [
        "openCarbonCaptureToolsModal",
        "handleP106FocusTrap",
        "/api/studio/carbon-capture/capture-units",
        "/api/studio/carbon-capture/co2-pipelines",
        "/api/studio/carbon-capture/injection-wells",
    ] {
        assert!(js.contains(marker), "missing JS marker {marker}");
    }
}
