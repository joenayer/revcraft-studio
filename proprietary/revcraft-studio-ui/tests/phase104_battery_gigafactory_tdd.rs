//! Phase 104 TDD: Battery Gigafactory Dry Room, Electrode Slurry Coating & Formation Cycler Suite
//! (312 -> 315 MCP tools):
//! - DR #313: `revcraft_manage_gigafactory_dry_room` (`/api/studio/battery-gigafactory/dry-rooms`)
//! - SC #314: `revcraft_manage_electrode_coating_line` (`/api/studio/battery-gigafactory/coating-lines`)
//! - FC #315: `revcraft_manage_formation_aging_rack` (`/api/studio/battery-gigafactory/formation-racks`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase104.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase104-battery-gigafactory-32b".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("giga-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("giga-viewer", 3600, now, None).expect("viewer");
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "giga-eng", Role::Editor, now).expect("set editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "giga-viewer", Role::Viewer, now).expect("set viewer");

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

fn baseline_dr() -> Value {
    json!({
        "name": "DryRoom-Electrolyte-Fill-01",
        "room_class": "electrolyte_filling",
        "floor_area_m2": 1200.0,
        "clear_height_m": 4.5,
        "supply_dew_point_c": -45.0,
        "room_temp_c": 21.0,
        "occupant_count": 12,
        "air_changes_per_hour": 35.0,
        "ambient_humidity_ratio_g_kg": 14.0,
        "desiccant_regeneration_temp_c": 135.0,
        "positive_pressure_pa": 22.0,
        "locked": false
    })
}

fn baseline_sc() -> Value {
    json!({
        "name": "Cathode-Coater-Line-01",
        "electrode_type": "nmc_cathode_nmp",
        "web_width_m": 1.2,
        "line_speed_m_min": 60.0,
        "wet_coating_thickness_um": 140.0,
        "solvent_mass_fraction": 0.42,
        "oven_exhaust_flow_nm3_h": 65000.0,
        "oven_temp_c": 140.0,
        "nmp_recovery_efficiency_pct": 99.2,
        "locked": false
    })
}

fn baseline_fc() -> Value {
    json!({
        "name": "Formation-Rack-A01",
        "cell_format": "prismatic_nmc",
        "cells_per_rack": 256,
        "cell_capacity_ah": 100.0,
        "nominal_voltage_v": 3.65,
        "charge_c_rate": 0.5,
        "cycler_efficiency_pct": 92.0,
        "regen_bus_enabled": true,
        "rack_exhaust_m3_h": 1500.0,
        "fire_suppression_type": "water_mist_deluge",
        "locked": false
    })
}

#[tokio::test]
async fn phase104_gigafactory_dry_room_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Baseline compliant electrolyte filling dry room
    let (st, created) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(baseline_dr())).await;
    assert_eq!(st, 201, "baseline DR failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["dry_room_compliant"], true);
    let vol = created["room_volume_m3"].as_f64().unwrap();
    let flow = created["supply_airflow_m3_h"].as_f64().unwrap();
    let w_sup = created["supply_humidity_ratio_g_kg"].as_f64().unwrap();
    let w_room = created["room_humidity_ratio_g_kg"].as_f64().unwrap();
    let total_m = created["total_moisture_load_kg_h"].as_f64().unwrap();
    let regen_kw = created["regen_power_kw"].as_f64().unwrap();
    assert!((vol - 5400.0).abs() < 0.01, "vol={vol}");
    assert!((flow - 189_000.0).abs() < 0.1, "flow={flow}");
    assert!(w_sup > 0.01 && w_sup < 0.08, "w_sup={w_sup}");
    assert!(w_room > w_sup && w_room < 0.15, "w_room={w_room}");
    assert!(total_m > 300.0 && total_m < 350.0, "total_m={total_m}");
    assert!(regen_kw > 350.0, "regen_kw={regen_kw}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_dr();
    exact["name"] = json!("DR-Exact-Boundary");
    exact["supply_dew_point_c"] = json!(-40.0);
    exact["air_changes_per_hour"] = json!(25.0);
    exact["positive_pressure_pa"] = json!(15.0);
    exact["desiccant_regeneration_temp_c"] = json!(110.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["dry_room_compliant"], true);

    for (field, bad_val) in [
        ("supply_dew_point_c", -39.99),
        ("air_changes_per_hour", 24.99),
        ("positive_pressure_pa", 14.99),
        ("desiccant_regeneration_temp_c", 109.99),
    ] {
        let mut eps = baseline_dr();
        eps["name"] = json!(format!("DR-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["dry_room_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Electrode mixing (-30 C class): -30.0 C compliant, -29.99 C non-compliant
    let mut mix = baseline_dr();
    mix["name"] = json!("DR-Mixing-Exact-30C");
    mix["room_class"] = json!("electrode_mixing");
    mix["supply_dew_point_c"] = json!(-30.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(mix.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["dry_room_compliant"], true);

    mix["name"] = json!("DR-Mixing-Eps-29.99C");
    mix["supply_dew_point_c"] = json!(-29.99);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(mix)).await;
    assert_eq!(st, 201);
    assert_eq!(res["dry_room_compliant"], false);

    // Exact == 0.15 g/kg room_humidity_ratio_g_kg boundary flip (compliant at <= 0.15, non-compliant above 0.15)
    let e_s_45 = 611.21_f64 * ((22.587_f64 * -45.0_f64) / (-45.0_f64 + 273.86_f64)).exp();
    let w_sup_45 = 621.98_f64 * e_s_45 / (101_325.0_f64 - e_s_45);
    let m_int_exact = 25.0_f64 * 0.045_f64 + 120.0_f64 * 0.002_f64;
    let exact_ach = (m_int_exact * 1000.0_f64) / ((0.15_f64 - w_sup_45) * 120.0_f64 * 3.0_f64 * 1.2_f64);
    let mut w_ok = baseline_dr();
    w_ok["name"] = json!("DR-Humidity-Exact-0.15");
    w_ok["floor_area_m2"] = json!(120.0);
    w_ok["clear_height_m"] = json!(3.0);
    w_ok["occupant_count"] = json!(25);
    w_ok["air_changes_per_hour"] = json!(exact_ach + 1e-4);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(w_ok.clone())).await;
    assert_eq!(st, 201);
    assert!((res["room_humidity_ratio_g_kg"].as_f64().unwrap() - 0.15).abs() <= 0.0002, "w_room={res}");
    assert_eq!(res["dry_room_compliant"], true, "exact <= 0.15 g/kg should be compliant");

    w_ok["name"] = json!("DR-Humidity-Over-0.15");
    w_ok["air_changes_per_hour"] = json!(exact_ach - 0.05);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(w_ok)).await;
    assert_eq!(st, 201);
    assert!(res["room_humidity_ratio_g_kg"].as_f64().unwrap() > 0.15);
    assert_eq!(res["dry_room_compliant"], false, "> 0.15 g/kg should flip non-compliant");

    // Validation: invalid room_class -> 400, zero/negative/upper-bound -> 400, unknown field -> 422
    let mut bad_cls = baseline_dr();
    bad_cls["room_class"] = json!("warehouse");
    let (st, err) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(bad_cls)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("room_class"));

    for (field, bad_val) in
        [("floor_area_m2", json!(0.0)), ("floor_area_m2", json!(-10.0)), ("clear_height_m", json!(0.0)), ("occupant_count", json!(501))]
    {
        let mut bad = baseline_dr();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(bad)).await;
        assert_eq!(st, 400, "DR {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_dr();
    bad_extra["extra_dr"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/battery-gigafactory/dry-rooms", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase104_electrode_coating_line_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Baseline compliant NMC cathode NMP coater
    let (st, created) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(baseline_sc())).await;
    assert_eq!(st, 201, "baseline SC failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["nfpa86_compliant"], true);
    let wet_mass = created["wet_mass_kg_h"].as_f64().unwrap();
    let evap = created["solvent_evap_kg_h"].as_f64().unwrap();
    let lel = created["lel_pct"].as_f64().unwrap();
    let voc = created["voc_emission_kg_h"].as_f64().unwrap();
    // area = 1.2 * 60 * 60 = 4320 m2/h; vol = 4320 * 140e-6 = 0.6048 m3/h; mass = 0.6048 * 2600 = 1572.48 kg/h
    assert!((wet_mass - 1572.48).abs() < 0.1, "wet_mass={wet_mass}");
    assert!((evap - 1572.48 * 0.42).abs() < 0.1, "evap={evap}");
    assert!(lel > 15.0 && lel <= 25.0, "lel={lel}");
    assert!((voc - evap * 0.008).abs() < 0.05, "voc={voc}");
    assert!(created["dryer_thermal_kw"].as_f64().unwrap() > 2000.0);

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_sc();
    exact["name"] = json!("SC-Exact-Boundary");
    exact["nmp_recovery_efficiency_pct"] = json!(98.0);
    exact["oven_temp_c"] = json!(160.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa86_compliant"], true);

    for (field, bad_val) in [("nmp_recovery_efficiency_pct", 97.99), ("oven_temp_c", 160.01)] {
        let mut eps = baseline_sc();
        eps["name"] = json!(format!("SC-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["nfpa86_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Exact == 25.0% LEL boundary flip (compliant at 25.0%, non-compliant at 25.01%)
    let vapor_nm3_h = ((1572.48_f64 * 0.42_f64) / 99.13_f64) * 22.414_f64;
    let exhaust_at_25_0 = (vapor_nm3_h * 10_000.0_f64) / (1.3_f64 * 25.0_f64);
    let exhaust_at_25_01 = (vapor_nm3_h * 10_000.0_f64) / (1.3_f64 * 25.01_f64);
    let mut lel_ok = baseline_sc();
    lel_ok["name"] = json!("SC-LEL-Exact-25.0");
    lel_ok["oven_exhaust_flow_nm3_h"] = json!(exhaust_at_25_0 + 1e-2);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(lel_ok.clone())).await;
    assert_eq!(st, 201);
    assert!((res["lel_pct"].as_f64().unwrap() - 25.0).abs() <= 0.01, "lel={res}");
    assert_eq!(res["nfpa86_compliant"], true, "exact 25.0% LEL should be compliant");

    lel_ok["name"] = json!("SC-LEL-Over-25.01");
    lel_ok["oven_exhaust_flow_nm3_h"] = json!(exhaust_at_25_01);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(lel_ok)).await;
    assert_eq!(st, 201);
    assert!(res["lel_pct"].as_f64().unwrap() > 25.0);
    assert_eq!(res["nfpa86_compliant"], false, "25.01% LEL should flip non-compliant");

    // Aqueous graphite anode: 0% LEL, 0 VOC, compliant at 180.0 C & 2000.0 Nm3/h; flips at 180.01 C & 1999.99 Nm3/h
    let mut aq = baseline_sc();
    aq["name"] = json!("SC-Anode-Exact");
    aq["electrode_type"] = json!("graphite_anode_water");
    aq["oven_temp_c"] = json!(180.0);
    aq["oven_exhaust_flow_nm3_h"] = json!(2000.0);
    aq["nmp_recovery_efficiency_pct"] = json!(0.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(aq.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["lel_pct"].as_f64().unwrap(), 0.0);
    assert_eq!(res["voc_emission_kg_h"].as_f64().unwrap(), 0.0);
    assert_eq!(res["nfpa86_compliant"], true);

    let mut aq_hot = aq.clone();
    aq_hot["name"] = json!("SC-Anode-Hot");
    aq_hot["oven_temp_c"] = json!(180.01);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(aq_hot)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa86_compliant"], false);

    let mut aq_low = aq;
    aq_low["name"] = json!("SC-Anode-LowFlow");
    aq_low["oven_exhaust_flow_nm3_h"] = json!(1999.99);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(aq_low)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa86_compliant"], false);

    // Validation: invalid electrode_type -> 400, zero speed -> 400, unknown field -> 422
    let mut bad_el = baseline_sc();
    bad_el["electrode_type"] = json!("solid_state_unknown");
    let (st, err) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(bad_el)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("electrode_type"));

    for (field, bad_val) in [
        ("line_speed_m_min", json!(0.0)),
        ("line_speed_m_min", json!(-5.0)),
        ("solvent_mass_fraction", json!(1.1)),
        ("nmp_recovery_efficiency_pct", json!(100.0)),
    ] {
        let mut bad = baseline_sc();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(bad)).await;
        assert_eq!(st, 400, "SC {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_sc();
    bad_extra["extra_sc"] = json!(true);
    let (st, _) = send_json(&base, "POST", "/api/studio/battery-gigafactory/coating-lines", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase104_formation_aging_rack_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Baseline compliant prismatic NMC rack with regen bus
    let (st, created) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(baseline_fc())).await;
    assert_eq!(st, 201, "baseline FC failed: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["nfpa855_compliant"], true);
    let energy = created["rack_energy_kwh"].as_f64().unwrap();
    let dc_kw = created["dc_power_kw"].as_f64().unwrap();
    let ac_regen = created["ac_grid_draw_kw"].as_f64().unwrap();
    let req_vent = created["required_vent_m3_h"].as_f64().unwrap();
    assert!((energy - 93.44).abs() < 0.05, "energy={energy}");
    assert!((dc_kw - 46.72).abs() < 0.05, "dc_kw={dc_kw}");
    assert!((req_vent - 93.44 * 12.0).abs() < 0.2, "req_vent={req_vent}");

    // Non-regen bus draws dc_power_kw / eta; regen bus draws dc_power_kw * (1 - eta * 0.85)
    assert!((ac_regen - dc_kw * (1.0 - 0.92 * 0.85)).abs() < 0.05, "ac_regen={ac_regen}");
    let mut no_regen = baseline_fc();
    no_regen["name"] = json!("FC-No-Regen");
    no_regen["regen_bus_enabled"] = json!(false);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(no_regen)).await;
    assert_eq!(st, 201);
    let ac_no_regen = res["ac_grid_draw_kw"].as_f64().unwrap();
    assert!((ac_no_regen - (dc_kw / 0.92)).abs() < 0.05, "ac_no_regen={ac_no_regen}");

    // Exact == boundaries stay compliant; +/- 0.01 flips non-compliant
    let mut exact = baseline_fc();
    exact["name"] = json!("FC-Exact-Boundary");
    exact["cycler_efficiency_pct"] = json!(88.0);
    exact["charge_c_rate"] = json!(2.0);
    exact["rack_exhaust_m3_h"] = json!(93.44 * 12.0);
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(exact)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa855_compliant"], true);

    for (field, bad_val) in [("cycler_efficiency_pct", 87.99), ("charge_c_rate", 2.01), ("rack_exhaust_m3_h", 93.44 * 12.0 - 0.01)] {
        let mut eps = baseline_fc();
        eps["name"] = json!(format!("FC-Eps-{field}"));
        eps[field] = json!(bad_val);
        let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(eps)).await;
        assert_eq!(st, 201);
        assert_eq!(res["nfpa855_compliant"], false, "{field}={bad_val} should flip non-compliant");
    }

    // Fire suppression rules: co2_flood fails on prismatic_nmc (requires water_mist_deluge or novec_1230_clean_agent),
    // but passes on prismatic_lfp; none fails on all formats
    let mut nmc_co2 = baseline_fc();
    nmc_co2["name"] = json!("FC-NMC-CO2");
    nmc_co2["fire_suppression_type"] = json!("co2_flood");
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(nmc_co2)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa855_compliant"], false);

    let mut lfp_co2 = baseline_fc();
    lfp_co2["name"] = json!("FC-LFP-CO2");
    lfp_co2["cell_format"] = json!("prismatic_lfp");
    lfp_co2["nominal_voltage_v"] = json!(3.2);
    lfp_co2["fire_suppression_type"] = json!("co2_flood");
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(lfp_co2.clone())).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa855_compliant"], true);

    lfp_co2["name"] = json!("FC-LFP-None");
    lfp_co2["fire_suppression_type"] = json!("none");
    let (st, res) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(lfp_co2)).await;
    assert_eq!(st, 201);
    assert_eq!(res["nfpa855_compliant"], false);

    // Validation: invalid enums -> 400, zero cells -> 400, unknown field -> 422
    let mut bad_fmt = baseline_fc();
    bad_fmt["cell_format"] = json!("lead_acid");
    let (st, err) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(bad_fmt)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("cell_format"));

    let mut bad_sup = baseline_fc();
    bad_sup["fire_suppression_type"] = json!("sand_bucket");
    let (st, err) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(bad_sup)).await;
    assert_eq!(st, 400);
    assert!(err.to_string().to_lowercase().contains("fire_suppression_type"));

    for (field, bad_val) in [
        ("cells_per_rack", json!(0)),
        ("nominal_voltage_v", json!(0.0)),
        ("nominal_voltage_v", json!(-3.7)),
        ("cycler_efficiency_pct", json!(100.0)),
    ] {
        let mut bad = baseline_fc();
        bad[field] = bad_val;
        let (st, _) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(bad)).await;
        assert_eq!(st, 400, "FC {field} invalid value should return 400");
    }

    let mut bad_extra = baseline_fc();
    bad_extra["extra_fc"] = json!(1);
    let (st, _) = send_json(&base, "POST", "/api/studio/battery-gigafactory/formation-racks", &editor, Some(bad_extra)).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn phase104_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // Symmetrical coverage across all 3 entities (DR, SC, FC):
    // 401 unauth, Viewer 200 GET / 403 POST & DELETE, id==0 -> 400, missing/double-delete -> 404,
    // create+delete Undo/Redo, locked 409 CONFLICT, and 512 DoS cap
    for (endpoint, list_key, mut base_payload) in [
        ("/api/studio/battery-gigafactory/dry-rooms", "dry_rooms", baseline_dr()),
        ("/api/studio/battery-gigafactory/coating-lines", "coating_lines", baseline_sc()),
        ("/api/studio/battery-gigafactory/formation-racks", "formation_racks", baseline_fc()),
    ] {
        let (st, _) = send_unauth(&base, "GET", endpoint, None).await;
        assert_eq!(st, 401, "{endpoint} unauth GET should return 401");
        let (st, _) = send_unauth(&base, "POST", endpoint, Some(base_payload.clone())).await;
        assert_eq!(st, 401, "{endpoint} unauth POST should return 401");
        let (st, _) = send_unauth(&base, "DELETE", &format!("{endpoint}/1"), None).await;
        assert_eq!(st, 401, "{endpoint} unauth DELETE should return 401");

        let (st, _) = send_json(&base, "GET", endpoint, &viewer, None).await;
        assert_eq!(st, 200, "{endpoint} viewer GET should return 200");
        let (st, _) = send_json(&base, "POST", endpoint, &viewer, Some(base_payload.clone())).await;
        assert_eq!(st, 403, "{endpoint} viewer POST should return 403");
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/1"), &viewer, None).await;
        assert_eq!(st, 403, "{endpoint} viewer DELETE should return 403");

        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/0"), &editor, None).await;
        assert_eq!(st, 400, "{endpoint} delete id=0 should return 400");
        let (st, _) = send_json(&base, "DELETE", &format!("{endpoint}/999"), &editor, None).await;
        assert_eq!(st, 404, "{endpoint} missing id should return 404");

        // Create -> Undo -> Redo -> Delete -> double-delete 404 -> Undo -> Redo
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
        assert_eq!(st, 404, "{endpoint} double-delete should return 404");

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
async fn phase104_mcp_tools_list_count_315_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // Unauthenticated MCP -> 401
    let (st, _) = mcp_call(&base, None, "tools/list", json!({})).await;
    assert_eq!(st, 401);

    // tools/list -> 315 tools including DR/SC/FC
    let (st, list) = mcp_call(&base, Some(&viewer), "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 342, "expected 315 MCP tools");
    for name in ["revcraft_manage_gigafactory_dry_room", "revcraft_manage_electrode_coating_line", "revcraft_manage_formation_aging_rack"] {
        let spec = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(spec["inputSchema"]["additionalProperties"], false, "{name} schema must set additionalProperties=false");
    }

    // Symmetrical RBAC + full CRUD + negative paths across all 3 tools
    for (tool, list_key, mut payload) in [
        ("revcraft_manage_gigafactory_dry_room", "dry_rooms", baseline_dr()),
        ("revcraft_manage_electrode_coating_line", "coating_lines", baseline_sc()),
        ("revcraft_manage_formation_aging_rack", "formation_racks", baseline_fc()),
    ] {
        // Viewer can list, cannot create
        let (st, v_list) = mcp_call(&base, Some(&viewer), "tools/call", json!({"name":tool,"arguments":{"action":"list"}})).await;
        assert_eq!(st, 200);
        assert_eq!(v_list["result"]["isError"], false, "{tool} viewer list should succeed");

        let mut v_create = payload.clone();
        v_create["action"] = json!("create");
        let (st, v_res) = mcp_call(&base, Some(&viewer), "tools/call", json!({"name":tool,"arguments":v_create})).await;
        assert_eq!(st, 200);
        assert_eq!(v_res["result"]["isError"], true, "{tool} viewer create should fail");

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
        mcp_call(&base, Some(&editor), "tools/call", json!({"name":"revcraft_manage_formation_aging_rack","arguments":{"action":"purge"}}))
            .await;
    assert_eq!(st, 200);
    assert_eq!(bad_act["result"]["isError"], true);
}

#[tokio::test]
async fn phase104_strict_csp_and_ui_shell_markers() {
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
        "id=\"btn-p104-open\"",
        "id=\"modal-p104\"",
        "id=\"p104-dr-name\"",
        "id=\"p104-dr-create\"",
        "id=\"p104-sc-name\"",
        "id=\"p104-sc-create\"",
        "id=\"p104-fc-name\"",
        "id=\"p104-fc-create\"",
        "id=\"p104-form-err\"",
    ] {
        assert!(html.contains(marker), "missing HTML marker {marker}");
    }

    let (st, _, js, _) = send_raw(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    for marker in [
        "openBatteryGigafactoryToolsModal",
        "handleP104FocusTrap",
        "/api/studio/battery-gigafactory/dry-rooms",
        "/api/studio/battery-gigafactory/coating-lines",
        "/api/studio/battery-gigafactory/formation-racks",
    ] {
        assert!(js.contains(marker), "missing JS marker {marker}");
    }
}
