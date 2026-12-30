//! Phase 103 TDD: Cold-Chain, Industrial Refrigeration & Sanitary Food/Beverage Process Suite
//! (309 -> 312 MCP tools):
//! - AM #310: `revcraft_manage_ammonia_refrigeration_plant` (`/api/studio/cold-chain-food/ammonia-plants`)
//! - BF #311: `revcraft_manage_blast_freezer_envelope` (`/api/studio/cold-chain-food/blast-freezers`)
//! - CP #312: `revcraft_manage_cip_sanitary_skid` (`/api/studio/cold-chain-food/cip-skids`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase103.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase103-cold-chain-food-32bytes".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("cold-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("cold-viewer", 3600, now, None).expect("viewer");
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "cold-eng", Role::Editor, now).expect("set editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "cold-viewer", Role::Viewer, now).expect("set viewer");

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

fn baseline_am() -> Value {
    json!({
        "name": "NH3-Engine-Room-01",
        "refrigerant_type": "ammonia_r717",
        "cooling_capacity_kw": 1200.0,
        "evaporating_temp_c": -25.0,
        "condensing_temp_c": 35.0,
        "charge_kg": 1800.0,
        "machine_room_volume_m3": 600.0,
        "emergency_ventilation_ach": 35.0,
        "nh3_detector_setpoint_ppm": 25.0,
        "relief_discharge_height_m": 5.0,
        "locked": false
    })
}

fn baseline_bf() -> Value {
    json!({
        "name": "Blast-Freezer-Line-A",
        "insulation_type": "pir_panel",
        "floor_area_m2": 400.0,
        "clear_height_m": 8.0,
        "interior_temp_c": -28.0,
        "ambient_temp_c": 30.0,
        "panel_thickness_mm": 180.0,
        "product_throughput_kg_h": 2500.0,
        "product_inlet_temp_c": 8.0,
        "product_freezing_point_c": -1.5,
        "infiltration_ach": 0.6,
        "underfloor_heating_w_m2": 20.0,
        "locked": false
    })
}

fn baseline_cp() -> Value {
    json!({
        "name": "Dairy-CIP-Skid-01",
        "circuit_type": "dairy_pasteurizer",
        "largest_pipe_id_mm": 60.0,
        "supply_flow_m3_h": 22.0,
        "caustic_temp_c": 75.0,
        "caustic_conc_pct": 2.0,
        "acid_conc_pct": 1.0,
        "spray_ball_pressure_bar": 2.4,
        "surface_roughness_ra_um": 0.5,
        "return_pump_head_m": 32.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase103_ammonia_refrigeration_plant_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Baseline compliant R-717 plant
    let (st, created) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(baseline_am())).await;
    assert_eq!(st, 201, "baseline AM failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["iiar_compliant"], true);
    let carnot = created["carnot_cop"].as_f64().unwrap();
    let actual = created["actual_cop"].as_f64().unwrap();
    assert!((carnot - (248.15 / 60.0)).abs() < 0.01, "carnot={carnot}");
    assert!((actual - carnot * 0.62).abs() < 0.01, "actual={actual}");
    let comp_kw = created["compressor_power_kw"].as_f64().unwrap();
    let cond_kw = created["condenser_rejection_kw"].as_f64().unwrap();
    let expected_actual = (248.15 / 60.0) * 0.62;
    assert!((comp_kw - (1200.0 / expected_actual)).abs() < 0.05, "comp_kw={comp_kw}");
    assert!((cond_kw - (1200.0 + comp_kw)).abs() < 0.05, "energy balance mismatch: cond={cond_kw} comp={comp_kw}");
    assert!((created["emergency_exhaust_m3_s"].as_f64().unwrap() - (600.0 * 35.0 / 3600.0)).abs() < 0.01);

    // Exact boundary thresholds (==) remain compliant, and just-outside (+/- epsilon) flip to false
    let mut exact_am = baseline_am();
    exact_am["name"] = json!("NH3-Exact-Boundary");
    exact_am["emergency_ventilation_ach"] = json!(30.0);
    exact_am["nh3_detector_setpoint_ppm"] = json!(25.0);
    exact_am["relief_discharge_height_m"] = json!(4.57);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(exact_am)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], true);

    for (field, bad_val) in
        [("emergency_ventilation_ach", 29.99), ("nh3_detector_setpoint_ppm", 25.01), ("relief_discharge_height_m", 4.56)]
    {
        let mut eps = baseline_am();
        eps["name"] = json!(format!("NH3-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["iiar_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    let mut exact_co2 = baseline_am();
    exact_co2["name"] = json!("CO2-Exact-5000ppm");
    exact_co2["refrigerant_type"] = json!("co2_r744_transcritical");
    exact_co2["evaporating_temp_c"] = json!(-10.0);
    exact_co2["condensing_temp_c"] = json!(35.0);
    exact_co2["nh3_detector_setpoint_ppm"] = json!(5000.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(exact_co2.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], true);

    exact_co2["name"] = json!("CO2-Eps-5000.01ppm");
    exact_co2["nh3_detector_setpoint_ppm"] = json!(5000.01);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(exact_co2)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], false);

    // Flip 1 (isolated): emergency_ventilation_ach < 30.0
    let mut low_vent = baseline_am();
    low_vent["name"] = json!("NH3-Low-Vent");
    low_vent["emergency_ventilation_ach"] = json!(20.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(low_vent)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], false);

    // Flip 2 (isolated): NH3 detector setpoint > 25 ppm
    let mut high_det = baseline_am();
    high_det["name"] = json!("NH3-High-Detector");
    high_det["nh3_detector_setpoint_ppm"] = json!(35.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(high_det)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], false);

    // Flip 3 (isolated): relief discharge height < 4.57 m
    let mut low_relief = baseline_am();
    low_relief["name"] = json!("NH3-Low-Relief");
    low_relief["relief_discharge_height_m"] = json!(3.5);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(low_relief)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], false);

    // Flip 4 (isolated): low actual COP (< 1.5) via extreme lift (-50 C to 55 C -> carnot=2.125, actual=1.318)
    let mut low_cop = baseline_am();
    low_cop["name"] = json!("NH3-Low-COP");
    low_cop["evaporating_temp_c"] = json!(-50.0);
    low_cop["condensing_temp_c"] = json!(55.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(low_cop)).await;
    assert_eq!(st, 201);
    assert!(res["actual_cop"].as_f64().unwrap() < 1.5);
    assert_eq!(res["iiar_compliant"], false);

    // CO2 transcritical compliant with 4500 ppm detector setpoint
    let mut co2_ok = baseline_am();
    co2_ok["name"] = json!("CO2-Transcritical-OK");
    co2_ok["refrigerant_type"] = json!("co2_r744_transcritical");
    co2_ok["evaporating_temp_c"] = json!(-10.0);
    co2_ok["condensing_temp_c"] = json!(35.0);
    co2_ok["nh3_detector_setpoint_ppm"] = json!(4500.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(co2_ok)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], true);

    // Flip 5 (isolated): CO2 detector setpoint > 5000 ppm
    let mut co2_bad = baseline_am();
    co2_bad["name"] = json!("CO2-High-Detector");
    co2_bad["refrigerant_type"] = json!("co2_r744_transcritical");
    co2_bad["evaporating_temp_c"] = json!(-10.0);
    co2_bad["condensing_temp_c"] = json!(35.0);
    co2_bad["nh3_detector_setpoint_ppm"] = json!(6000.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(co2_bad)).await;
    assert_eq!(st, 201);
    assert_eq!(res["iiar_compliant"], false);

    // Validation: condensing <= evaporating + 5 C -> 400
    let mut bad_lift = baseline_am();
    bad_lift["evaporating_temp_c"] = json!(14.0);
    bad_lift["condensing_temp_c"] = json!(16.0);
    let (st, err) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(bad_lift)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("condensing"));

    // Validation: invalid refrigerant_type -> 400
    let mut bad_ref = baseline_am();
    bad_ref["refrigerant_type"] = json!("r22_legacy");
    let (st, err) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(bad_ref)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("refrigerant_type"));

    // Validation: zero/negative physical inputs -> 400
    let mut zero_cap = baseline_am();
    zero_cap["cooling_capacity_kw"] = json!(0.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(zero_cap)).await;
    assert_eq!(st, 400);

    let mut neg_vol = baseline_am();
    neg_vol["machine_room_volume_m3"] = json!(-10.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(neg_vol)).await;
    assert_eq!(st, 400);

    // Validation: unknown field rejected via deny_unknown_fields -> 422
    let mut bad_extra = baseline_am();
    bad_extra["bogus_field"] = json!(123);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase103_blast_freezer_envelope_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Baseline compliant deep-freeze (-28 C)
    let (st, created) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(baseline_bf())).await;
    assert_eq!(st, 201, "baseline BF failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["envelope_compliant"], true);
    let u = created["u_value_w_m2k"].as_f64().unwrap();
    assert!(u < 0.13 && u > 0.10, "u={u}");
    assert!(created["transmission_load_kw"].as_f64().unwrap() > 8.0);
    assert!(created["product_load_kw"].as_f64().unwrap() > 200.0);
    assert!(created["infiltration_load_kw"].as_f64().unwrap() > 15.0);
    let total = created["total_refrigeration_load_kw"].as_f64().unwrap();
    let sum = created["transmission_load_kw"].as_f64().unwrap()
        + created["product_load_kw"].as_f64().unwrap()
        + created["infiltration_load_kw"].as_f64().unwrap();
    assert!((total - sum).abs() < 0.05);

    // Flip 1 (isolated): panel too thin (< 150 mm) for deep-freeze
    let mut thin_panel = baseline_bf();
    thin_panel["name"] = json!("BF-Thin-Panel");
    thin_panel["panel_thickness_mm"] = json!(100.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(thin_panel)).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], false);

    // Flip 2 (isolated): XPS foam @ 150 mm has U > 0.15 W/m2K even though thickness >= 150 mm
    let mut high_u = baseline_bf();
    high_u["name"] = json!("BF-High-U");
    high_u["insulation_type"] = json!("xps_foam");
    high_u["panel_thickness_mm"] = json!(150.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(high_u)).await;
    assert_eq!(st, 201);
    assert!(res["u_value_w_m2k"].as_f64().unwrap() > 0.15);
    assert_eq!(res["envelope_compliant"], false);

    // Flip 3 (isolated): insufficient underfloor frost-heave heating (< 15 W/m2)
    let mut no_heat = baseline_bf();
    no_heat["name"] = json!("BF-No-Subslab-Heat");
    no_heat["underfloor_heating_w_m2"] = json!(5.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(no_heat)).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], false);

    // Flip 4 (isolated): excessive infiltration (> 1.5 ACH)
    let mut high_inf = baseline_bf();
    high_inf["name"] = json!("BF-High-Infiltration");
    high_inf["infiltration_ach"] = json!(2.2);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(high_inf)).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], false);

    // Chilled room (+4 C) compliant without underfloor heating and with 120 mm PIR panel
    let mut chilled_ok = baseline_bf();
    chilled_ok["name"] = json!("Chilled-Room-4C");
    chilled_ok["interior_temp_c"] = json!(4.0);
    chilled_ok["panel_thickness_mm"] = json!(120.0);
    chilled_ok["underfloor_heating_w_m2"] = json!(0.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(chilled_ok)).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], true);

    // Exact deep-freeze boundary thresholds (==) remain compliant, and chilled transition (-17.9 vs -18.0 C) flips cleanly
    let mut exact_bf = baseline_bf();
    exact_bf["name"] = json!("BF-Exact-Boundary");
    exact_bf["interior_temp_c"] = json!(-18.0);
    exact_bf["panel_thickness_mm"] = json!(150.0);
    exact_bf["underfloor_heating_w_m2"] = json!(15.0);
    exact_bf["infiltration_ach"] = json!(1.5);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(exact_bf.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], true);

    exact_bf["name"] = json!("BF-DeepFreeze-149mm");
    exact_bf["panel_thickness_mm"] = json!(149.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(exact_bf)).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], false);

    let mut chilled_edge = baseline_bf();
    chilled_edge["name"] = json!("BF-Chilled-Minus17.9-100mm");
    chilled_edge["interior_temp_c"] = json!(-17.9);
    chilled_edge["panel_thickness_mm"] = json!(100.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(chilled_edge.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], true);

    chilled_edge["name"] = json!("BF-Chilled-99mm");
    chilled_edge["panel_thickness_mm"] = json!(99.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(chilled_edge)).await;
    assert_eq!(st, 201);
    assert_eq!(res["envelope_compliant"], false);

    // Validation: ambient <= interior -> 400
    let mut bad_temp = baseline_bf();
    bad_temp["interior_temp_c"] = json!(10.0);
    bad_temp["ambient_temp_c"] = json!(8.0);
    let (st, err) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(bad_temp)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("ambient"));

    // Validation: invalid insulation_type -> 400, zero/negative input -> 400, unknown field -> 400/422
    let mut bad_ins = baseline_bf();
    bad_ins["insulation_type"] = json!("fiberglass");
    let (st, err) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(bad_ins)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("insulation_type"));

    let mut zero_area = baseline_bf();
    zero_area["floor_area_m2"] = json!(0.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(zero_area)).await;
    assert_eq!(st, 400);

    let mut bad_extra = baseline_bf();
    bad_extra["extra_bf"] = json!(true);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/blast-freezers", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase103_cip_sanitary_skid_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Baseline compliant 3-A / EHEDG CIP skid
    let (st, created) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(baseline_cp())).await;
    assert_eq!(st, 201, "baseline CP failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["sanitary_compliant"], true);
    let v = created["velocity_m_s"].as_f64().unwrap();
    assert!(v > 2.0 && v < 2.3, "v={v}");
    assert!(created["reynolds_number"].as_f64().unwrap() > 100_000.0);
    assert!(created["wall_shear_pa"].as_f64().unwrap() > 5.0);
    assert!(created["heating_duty_kw"].as_f64().unwrap() > 350.0);

    // Flip 1 (isolated): low pipe velocity (< 1.5 m/s)
    let mut low_v = baseline_cp();
    low_v["name"] = json!("CIP-Low-Vel");
    low_v["supply_flow_m3_h"] = json!(12.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(low_v)).await;
    assert_eq!(st, 201);
    assert!(res["velocity_m_s"].as_f64().unwrap() < 1.5);
    assert_eq!(res["sanitary_compliant"], false);

    // Flip 2 (isolated): caustic temp below 65 C
    let mut cold_wash = baseline_cp();
    cold_wash["name"] = json!("CIP-Cold-Caustic");
    cold_wash["caustic_temp_c"] = json!(55.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(cold_wash)).await;
    assert_eq!(st, 201);
    assert_eq!(res["sanitary_compliant"], false);

    // Flip 3 (isolated): caustic concentration outside 1.0..=3.0 %
    let mut weak_caustic = baseline_cp();
    weak_caustic["name"] = json!("CIP-Weak-Caustic");
    weak_caustic["caustic_conc_pct"] = json!(0.5);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(weak_caustic)).await;
    assert_eq!(st, 201);
    assert_eq!(res["sanitary_compliant"], false);

    // Flip 4 (isolated): surface roughness Ra > 0.8 um
    let mut rough = baseline_cp();
    rough["name"] = json!("CIP-Rough-Surface");
    rough["surface_roughness_ra_um"] = json!(1.2);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(rough)).await;
    assert_eq!(st, 201);
    assert_eq!(res["sanitary_compliant"], false);

    // Flip 5 (isolated): spray ball pressure outside 1.5..=3.5 bar
    let mut low_spray = baseline_cp();
    low_spray["name"] = json!("CIP-Low-Spray");
    low_spray["spray_ball_pressure_bar"] = json!(1.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(low_spray)).await;
    assert_eq!(st, 201);
    assert_eq!(res["sanitary_compliant"], false);

    // Exact CIP compliance boundary thresholds (==) remain compliant
    let mut exact_cp_lo = baseline_cp();
    exact_cp_lo["name"] = json!("CIP-Exact-Lower");
    exact_cp_lo["caustic_temp_c"] = json!(65.0);
    exact_cp_lo["caustic_conc_pct"] = json!(1.0);
    exact_cp_lo["surface_roughness_ra_um"] = json!(0.8);
    exact_cp_lo["spray_ball_pressure_bar"] = json!(1.5);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(exact_cp_lo)).await;
    assert_eq!(st, 201);
    assert_eq!(res["sanitary_compliant"], true);

    let mut exact_cp_hi = baseline_cp();
    exact_cp_hi["name"] = json!("CIP-Exact-Upper");
    exact_cp_hi["caustic_temp_c"] = json!(85.0);
    exact_cp_hi["caustic_conc_pct"] = json!(3.0);
    exact_cp_hi["spray_ball_pressure_bar"] = json!(3.5);
    let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(exact_cp_hi)).await;
    assert_eq!(st, 201);
    assert_eq!(res["sanitary_compliant"], true);

    // Just-above upper-bound flips (+epsilon) -> non-compliant
    for (field, bad_val) in [("caustic_temp_c", 85.01), ("caustic_conc_pct", 3.01), ("spray_ball_pressure_bar", 3.51)] {
        let mut eps = baseline_cp();
        eps["name"] = json!(format!("CIP-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["sanitary_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Validation: invalid circuit_type -> 400, zero/negative flow -> 400, unknown field -> 422
    let mut bad_enum = baseline_cp();
    bad_enum["circuit_type"] = json!("unknown_circuit");
    let (st, err) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(bad_enum)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("circuit_type"));

    let mut zero_flow = baseline_cp();
    zero_flow["supply_flow_m3_h"] = json!(0.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(zero_flow)).await;
    assert_eq!(st, 400);

    let mut bad_extra = baseline_cp();
    bad_extra["extra_cp"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/cip-skids", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase103_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // Unauthenticated REST -> 401
    let (st, _) = send_unauth(&base, "GET", "/api/studio/cold-chain-food/ammonia-plants", None).await;
    assert_eq!(st, 401);

    // Viewer RBAC -> GET 200, POST/DELETE 403
    let (st, _) = send_json(&base, "GET", "/api/studio/cold-chain-food/ammonia-plants", &viewer, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(&base, "POST", "/api/studio/cold-chain-food/ammonia-plants", &viewer, Some(baseline_am())).await;
    assert_eq!(st, 403);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cold-chain-food/ammonia-plants/1", &viewer, None).await;
    assert_eq!(st, 403);

    // Delete id == 0 -> 400
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cold-chain-food/ammonia-plants/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cold-chain-food/blast-freezers/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/cold-chain-food/cip-skids/0", &editor, None).await;
    assert_eq!(st, 400);

    // Symmetrical coverage across all 3 entities (AM, BF, CP):
    // locked 409 CONFLICT, non-existent & double-delete 404, create+delete Undo/Redo, and 512 DoS cap
    for (endpoint, list_key, mut base_payload) in [
        ("/api/studio/cold-chain-food/ammonia-plants", "ammonia_plants", baseline_am()),
        ("/api/studio/cold-chain-food/blast-freezers", "blast_freezers", baseline_bf()),
        ("/api/studio/cold-chain-food/cip-skids", "cip_skids", baseline_cp()),
    ] {
        // Non-existent ID -> 404
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/999"), &editor, None).await;
        assert_eq!(st, 404, "{endpoint} missing id should return 404");

        // Create -> Undo (removes created) -> Redo (restores created) -> Delete -> double-delete 404 -> Undo -> Redo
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

        // Double-delete -> 404
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/{id}"), &editor, None).await;
        assert_eq!(st, 404, "{endpoint} double-delete should return 404");

        // Undo delete -> restores, Redo delete -> removes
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

        // Locked record -> 409 CONFLICT on DELETE
        let mut locked_rec = base_payload.clone();
        locked_rec["locked"] = json!(true);
        locked_rec["name"] = json!("Locked-Item");
        let (st, locked_created) = send_json(&base, "POST", endpoint, &editor, Some(locked_rec)).await;
        assert_eq!(st, 201);
        let locked_id = locked_created["id"].as_u64().unwrap();
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/{locked_id}"), &editor, None).await;
        assert_eq!(st, 409, "{endpoint} locked delete should return 409");

        // Fill remaining 511 slots (512 total with locked_rec) -> 513th returns 400 containing "512"
        for i in 1..512 {
            base_payload["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", endpoint, &editor, Some(base_payload.clone())).await;
            assert_eq!(st, 201);
        }
        base_payload["name"] = json!("Over-Cap");
        let (st, err) = send_json(&base, "POST", endpoint, &editor, Some(base_payload)).await;
        assert_eq!(st, 400, "{endpoint} 513th record should return 400");
        assert!(err.to_string().contains("512"), "{endpoint} error should mention 512: {err}");
    }
}

#[tokio::test]
async fn phase103_mcp_tools_list_count_312_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // Unauthenticated MCP -> 401
    let (st, _) = mcp_call(&base, None, "tools/list", json!({})).await;
    assert_eq!(st, 401);

    // tools/list -> 312 tools including AM/BF/CP
    let (st, list) = mcp_call(&base, Some(&viewer), "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 351, "expected 315 MCP tools");
    for name in
        ["revcraft_manage_ammonia_refrigeration_plant", "revcraft_manage_blast_freezer_envelope", "revcraft_manage_cip_sanitary_skid"]
    {
        let spec = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(spec["inputSchema"]["additionalProperties"], false, "{name} schema must set additionalProperties=false");
    }

    // Viewer can list, cannot create
    let (st, res) = mcp_call(
        &base,
        Some(&viewer),
        "tools/call",
        json!({"name":"revcraft_manage_ammonia_refrigeration_plant","arguments":{"action":"list"}}),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(res["result"]["isError"], false);

    let mut am_args = baseline_am();
    am_args["action"] = json!("create");
    let (st, res) =
        mcp_call(&base, Some(&viewer), "tools/call", json!({"name":"revcraft_manage_ammonia_refrigeration_plant","arguments":am_args}))
            .await;
    assert_eq!(st, 200);
    assert_eq!(res["result"]["isError"], true);

    // Editor create + list + negative paths + delete lifecycle for all 3 tools
    for (tool, list_key, mut payload) in [
        ("revcraft_manage_ammonia_refrigeration_plant", "ammonia_plants", baseline_am()),
        ("revcraft_manage_blast_freezer_envelope", "blast_freezers", baseline_bf()),
        ("revcraft_manage_cip_sanitary_skid", "cip_skids", baseline_cp()),
    ] {
        // Missing required fields on create -> isError=true
        let (st, missing_res) =
            mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"create","name":"Incomplete"}})).await;
        assert_eq!(st, 200);
        assert_eq!(missing_res["result"]["isError"], true, "{tool} create should reject missing fields");

        payload["action"] = json!("create");

        // Create with unknown field rejected
        let mut bad_create = payload.clone();
        bad_create["unknown_param"] = json!(true);
        let (st, bad_res) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":bad_create})).await;
        assert_eq!(st, 200);
        assert_eq!(bad_res["result"]["isError"], true, "{tool} create should reject unknown field");

        let (st, created) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":payload.clone()})).await;
        assert_eq!(st, 200);
        assert_eq!(created["result"]["isError"], false, "{tool} create err: {created}");
        let id = created["result"]["structuredContent"]["id"].as_u64().unwrap();
        assert_eq!(id, 1);

        // List shows created record
        let (st, listed) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"list"}})).await;
        assert_eq!(st, 200);
        assert_eq!(listed["result"]["isError"], false);
        assert!(listed["result"]["structuredContent"][list_key].as_array().unwrap().iter().any(|r| r["id"] == id));

        // Delete id=0 and id=999 rejected
        for bad_id in [0u64, 999u64] {
            let (st, bad_del) =
                mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":bad_id}})).await;
            assert_eq!(st, 200);
            assert_eq!(bad_del["result"]["isError"], true, "{tool} delete id={bad_id} should fail");
        }

        // Delete with unknown field rejected
        let (st, bad_del) =
            mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":id,"extra":1}})).await;
        assert_eq!(st, 200);
        assert_eq!(bad_del["result"]["isError"], true);

        // Valid delete returns { deleted } and removes record from list
        let (st, del) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"delete","id":id}})).await;
        assert_eq!(st, 200);
        assert_eq!(del["result"]["isError"], false);
        assert_eq!(del["result"]["structuredContent"]["deleted"]["id"], id);

        let (st, listed_after) = mcp_call(&base, Some(&editor), "tools/call", json!({"name":tool,"arguments":{"action":"list"}})).await;
        assert_eq!(st, 200);
        assert!(listed_after["result"]["structuredContent"][list_key].as_array().unwrap().is_empty());

        // Locked record cannot be deleted via MCP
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
        assert_eq!(l_del["result"]["isError"], true, "{tool} locked delete should fail via MCP");
    }

    // Bad action rejected
    let (st, bad_act) =
        mcp_call(&base, Some(&editor), "tools/call", json!({"name":"revcraft_manage_cip_sanitary_skid","arguments":{"action":"purge"}}))
            .await;
    assert_eq!(st, 200);
    assert_eq!(bad_act["result"]["isError"], true);
}

#[tokio::test]
async fn phase103_strict_csp_and_ui_shell_markers() {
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
        "id=\"btn-p103-open\"",
        "id=\"modal-p103\"",
        "id=\"p103-am-name\"",
        "id=\"p103-am-create\"",
        "id=\"p103-bf-name\"",
        "id=\"p103-bf-create\"",
        "id=\"p103-cp-name\"",
        "id=\"p103-cp-create\"",
        "id=\"p103-form-err\"",
    ] {
        assert!(html.contains(marker), "missing HTML marker {marker}");
    }

    let (st, _, js, _) = send_raw(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    for marker in [
        "openColdChainFoodToolsModal",
        "handleP103FocusTrap",
        "/api/studio/cold-chain-food/ammonia-plants",
        "/api/studio/cold-chain-food/blast-freezers",
        "/api/studio/cold-chain-food/cip-skids",
    ] {
        assert!(js.contains(marker), "missing JS marker {marker}");
    }
}
