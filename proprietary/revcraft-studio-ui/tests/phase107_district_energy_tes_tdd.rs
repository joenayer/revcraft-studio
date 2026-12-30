//! Phase 107 TDD: District Energy Plant, Stratified Thermal Energy Storage (TES) & EN 13941 Piping Suite
//! (321 -> 324 MCP tools):
//! - DE #322: `revcraft_manage_district_energy_plant` (`/api/studio/district-energy/central-plants`)
//! - TS #323: `revcraft_manage_thermal_energy_storage` (`/api/studio/district-energy/tes-tanks`)
//! - DP #324: `revcraft_manage_district_piping_run` (`/api/studio/district-energy/piping-runs`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase107.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase107-district-energy-key-32b".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("de-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("de-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "de-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "de-viewer", Role::Viewer, now).expect("viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), viewer, editor, admin, dir)
}

async fn send_req(base: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, String, Value) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b = hyper::Request::builder().method(method).uri(path).header("host", addr);
    if let Some(tok) = token {
        b = b.header("authorization", format!("Bearer {tok}"));
    }
    let req_body = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        Full::new(Bytes::from(v.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let resp = sender.send_request(b.body(req_body).expect("req")).await.expect("resp");
    let st = resp.status().as_u16();
    let csp = resp.headers().get("content-security-policy").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (st, csp, parsed)
}

async fn send_json(base: &str, method: &str, path: &str, tok: &str, body: Option<Value>) -> (u16, Value) {
    let (s, _, v) = send_req(base, method, path, Some(tok), body).await;
    (s, v)
}

async fn mcp_call(base: &str, tok: Option<&str>, method: &str, params: Value) -> (u16, Value) {
    let payload = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let (s, _, v) = send_req(base, "POST", "/api/studio/mcp", tok, Some(payload)).await;
    (s, v)
}

fn base_de() -> Value {
    json!({
        "name": "Campus-CHP-Plant-01",
        "plant_type": "chp_gas_turbine",
        "thermal_capacity_mw": 45.0,
        "electrical_output_mw": 35.0,
        "fuel_or_elec_input_mw": 96.0,
        "supply_temp_c": 95.0,
        "return_temp_c": 55.0,
        "annual_load_factor_pct": 65.0,
        "distribution_loss_pct": 7.5
    })
}

fn base_ts() -> Value {
    json!({
        "name": "Chilled-TES-Tank-01",
        "tes_mode": "chilled_water_stratified",
        "tank_diameter_m": 20.0,
        "water_height_m": 16.0,
        "hot_temp_c": 14.0,
        "cold_temp_c": 5.0,
        "figure_of_merit": 0.92,
        "charge_discharge_hours": 6.0,
        "diffuser_inlet_velocity_m_s": 0.06,
        "diffuser_slot_height_m": 0.15,
        "standby_loss_pct_day": 0.50
    })
}

fn base_dp() -> Value {
    json!({
        "name": "North-Loop-DN300",
        "insulation_series": "series_2_reinforced",
        "mass_flow_kg_s": 120.0,
        "pipe_id_mm": 300.0,
        "pipe_length_m": 1500.0,
        "roughness_mm": 0.05,
        "fluid_temp_c": 90.0,
        "ground_temp_c": 10.0,
        "insulation_thickness_mm": 75.0,
        "pu_foam_k_w_mk": 0.025,
        "steel_smys_mpa": 265.0,
        "operating_pressure_bar": 16.0
    })
}

#[tokio::test]
async fn phase107_district_energy_plant_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/district-energy/central-plants";

    // Baseline CHP: (45+35)/96 = 83.33% >= 75%, dT = 40 K >= 25 K, loss = 7.5% <= 12%
    let (s, rec) = send_json(&base, "POST", url, &editor, Some(base_de())).await;
    assert_eq!(s, 201, "de create: {rec}");
    assert_eq!(rec["ashrae_idea_compliant"], json!(true));
    assert!((rec["delta_t_k"].as_f64().unwrap() - 40.0).abs() < 0.01);
    assert!((rec["overall_efficiency_or_cop"].as_f64().unwrap() - 83.33).abs() < 0.05);
    assert!((rec["mass_flow_kg_s"].as_f64().unwrap() - 268.75).abs() < 0.5);
    assert!((rec["net_delivered_thermal_mw"].as_f64().unwrap() - 41.63).abs() < 0.05);
    assert!(rec["annual_delivered_gwh"].as_f64().unwrap() > 230.0);

    // Exact == vs ±eps flips for CHP efficiency (75.0% vs 74.99%), dT (25.0 vs 24.99), dist loss (12.0 vs 12.01)
    let mut eff_ok = base_de();
    eff_ok["name"] = json!("CHP-Eff-Eq");
    eff_ok["thermal_capacity_mw"] = json!(40.0);
    eff_ok["electrical_output_mw"] = json!(35.0);
    eff_ok["fuel_or_elec_input_mw"] = json!(100.0); // exactly 75.0%
    eff_ok["supply_temp_c"] = json!(80.0);
    eff_ok["return_temp_c"] = json!(55.0); // exactly 25.0 K
    eff_ok["distribution_loss_pct"] = json!(12.0); // exactly 12.0%
    let (s, r) = send_json(&base, "POST", url, &editor, Some(eff_ok.clone())).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae_idea_compliant"], json!(true));

    let mut eff_bad = eff_ok.clone();
    eff_bad["name"] = json!("CHP-Eff-Low");
    eff_bad["thermal_capacity_mw"] = json!(39.99);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(eff_bad)).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae_idea_compliant"], json!(false));

    let mut dt_bad = eff_ok.clone();
    dt_bad["name"] = json!("CHP-Dt-Low");
    dt_bad["supply_temp_c"] = json!(79.99);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(dt_bad)).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae_idea_compliant"], json!(false));

    let mut loss_bad = eff_ok.clone();
    loss_bad["name"] = json!("CHP-Loss-High");
    loss_bad["distribution_loss_pct"] = json!(12.01);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(loss_bad)).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae_idea_compliant"], json!(false));

    // District chiller plant: return > supply, COP >= 5.5, dT >= 6.0 K
    let mut chiller_ok = base_de();
    chiller_ok["name"] = json!("Chiller-Exact");
    chiller_ok["plant_type"] = json!("district_chiller_plant");
    chiller_ok["thermal_capacity_mw"] = json!(22.0);
    chiller_ok["electrical_output_mw"] = json!(0.0);
    chiller_ok["fuel_or_elec_input_mw"] = json!(4.0); // COP = 5.5
    chiller_ok["supply_temp_c"] = json!(6.0);
    chiller_ok["return_temp_c"] = json!(12.0); // dT = 6.0 K
    let (s, r) = send_json(&base, "POST", url, &editor, Some(chiller_ok.clone())).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae_idea_compliant"], json!(true));

    let mut chiller_bad_cop = chiller_ok.clone();
    chiller_bad_cop["name"] = json!("Chiller-LowCop");
    chiller_bad_cop["thermal_capacity_mw"] = json!(21.99);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(chiller_bad_cop)).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae_idea_compliant"], json!(false));

    // Exact == vs +eps upper COP bounds (Chiller <= 12.0, Heat Pump <= 10.0)
    let mut chiller_max = chiller_ok.clone();
    chiller_max["name"] = json!("Chiller-MaxCop");
    chiller_max["thermal_capacity_mw"] = json!(48.0);
    chiller_max["fuel_or_elec_input_mw"] = json!(4.0); // COP = 12.0
    assert_eq!(send_json(&base, "POST", url, &editor, Some(chiller_max.clone())).await.1["ashrae_idea_compliant"], json!(true));
    chiller_max["name"] = json!("Chiller-OverCop");
    chiller_max["thermal_capacity_mw"] = json!(48.04); // COP = 12.01
    assert_eq!(send_json(&base, "POST", url, &editor, Some(chiller_max)).await.1["ashrae_idea_compliant"], json!(false));

    let mut hp_max = base_de();
    hp_max["name"] = json!("HP-MaxCop");
    hp_max["plant_type"] = json!("central_heat_pump");
    hp_max["thermal_capacity_mw"] = json!(40.0);
    hp_max["electrical_output_mw"] = json!(0.0);
    hp_max["fuel_or_elec_input_mw"] = json!(4.0); // COP = 10.0
    hp_max["supply_temp_c"] = json!(75.0);
    hp_max["return_temp_c"] = json!(55.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(hp_max.clone())).await.1["ashrae_idea_compliant"], json!(true));
    hp_max["name"] = json!("HP-OverCop");
    hp_max["thermal_capacity_mw"] = json!(40.04); // COP = 10.01
    assert_eq!(send_json(&base, "POST", url, &editor, Some(hp_max)).await.1["ashrae_idea_compliant"], json!(false));

    // Non-CHP electrical_output_mw > 0 -> 400
    let mut non_chp_elec = chiller_ok.clone();
    non_chp_elec["electrical_output_mw"] = json!(1.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(non_chp_elec)).await.0, 400);

    // Cross-field temperature direction rejection (heating supply <= return; chiller return <= supply)
    let mut bad_heat_dir = base_de();
    bad_heat_dir["supply_temp_c"] = json!(50.0);
    bad_heat_dir["return_temp_c"] = json!(60.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_heat_dir)).await.0, 400);

    let mut bad_chill_dir = chiller_ok.clone();
    bad_chill_dir["supply_temp_c"] = json!(14.0);
    bad_chill_dir["return_temp_c"] = json!(6.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_chill_dir)).await.0, 400);

    // Invalid enum, out-of-range, unknown field
    let mut bad_enum = base_de();
    bad_enum["plant_type"] = json!("fusion_boiler");
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_enum)).await.0, 400);

    let mut bad_cap = base_de();
    bad_cap["thermal_capacity_mw"] = json!(0.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_cap)).await.0, 400);

    let mut extra = base_de();
    extra["extra_de"] = json!(1);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(extra)).await.0, 422);
}

#[tokio::test]
async fn phase107_thermal_energy_storage_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/district-energy/tes-tanks";

    let (s, rec) = send_json(&base, "POST", url, &editor, Some(base_ts())).await;
    assert_eq!(s, 201, "ts create: {rec}");
    assert_eq!(rec["ashrae150_compliant"], json!(true));
    assert!((rec["tank_volume_m3"].as_f64().unwrap() - 5026.55).abs() < 1.0);
    assert!((rec["usable_thermal_mwh"].as_f64().unwrap() - 48.29).abs() < 0.5);
    assert!(rec["diffuser_froude_number"].as_f64().unwrap() <= 2.0);
    assert!((rec["aspect_ratio_h_d"].as_f64().unwrap() - 0.80).abs() < 0.01);

    // Exact == vs ±eps flips: FOM (0.85 vs 0.849), standby (1.5 vs 1.51), dT (6.0 vs 5.99), aspect ratio (0.40 vs 0.39)
    let mut eq_ok = base_ts();
    eq_ok["name"] = json!("TES-Exact");
    eq_ok["hot_temp_c"] = json!(11.0);
    eq_ok["cold_temp_c"] = json!(5.0); // dT = 6.0 K
    eq_ok["figure_of_merit"] = json!(0.85);
    eq_ok["standby_loss_pct_day"] = json!(1.5);
    eq_ok["tank_diameter_m"] = json!(20.0);
    eq_ok["water_height_m"] = json!(8.0); // H/D = 0.40
    eq_ok["diffuser_inlet_velocity_m_s"] = json!(0.04);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(eq_ok.clone())).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae150_compliant"], json!(true));

    let mut bad_fom = eq_ok.clone();
    bad_fom["name"] = json!("TES-BadFom");
    bad_fom["figure_of_merit"] = json!(0.849);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_fom)).await.1["ashrae150_compliant"], json!(false));

    let mut bad_standby = eq_ok.clone();
    bad_standby["name"] = json!("TES-BadStandby");
    bad_standby["standby_loss_pct_day"] = json!(1.51);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_standby)).await.1["ashrae150_compliant"], json!(false));

    let mut bad_dt = eq_ok.clone();
    bad_dt["name"] = json!("TES-BadDt");
    bad_dt["hot_temp_c"] = json!(10.99);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_dt)).await.1["ashrae150_compliant"], json!(false));

    let mut bad_ar = eq_ok.clone();
    bad_ar["name"] = json!("TES-BadAR");
    bad_ar["water_height_m"] = json!(7.9);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_ar)).await.1["ashrae150_compliant"], json!(false));

    // Exact == vs +eps diffuser Froude flip (Fr <= 2.0 vs Fr > 2.0) using Tanaka water density at 5..14 C
    let rho_5 = 999.974950 * (1.0 - (5.0_f64 - 3.983035).powi(2) * (5.0 + 301.797) / (522_528.9 * (5.0 + 69.34881)));
    let rho_14 = 999.974950 * (1.0 - (14.0_f64 - 3.983035).powi(2) * (14.0 + 301.797) / (522_528.9 * (14.0 + 69.34881)));
    let drho_over_rho = (rho_5 - rho_14).abs() / (0.5 * (rho_5 + rho_14));
    let v_crit = 2.0 * (9.80665 * 0.15 * drho_over_rho).sqrt();
    let mut froude_eq = base_ts();
    froude_eq["name"] = json!("TES-FroudeEq");
    froude_eq["diffuser_inlet_velocity_m_s"] = json!(v_crit - 1e-6);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(froude_eq.clone())).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae150_compliant"], json!(true), "Fr eq: {r}");
    froude_eq["name"] = json!("TES-FroudeOver");
    froude_eq["diffuser_inlet_velocity_m_s"] = json!(v_crit + 1e-4);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(froude_eq)).await;
    assert_eq!(s, 201);
    assert!(r["diffuser_froude_number"].as_f64().unwrap() > 2.0);
    assert_eq!(r["ashrae150_compliant"], json!(false));

    // Ice-slurry latent heat of fusion must substantially exceed sensible-only storage
    let mut ice = base_ts();
    ice["name"] = json!("TES-IceSlurry");
    ice["tes_mode"] = json!("ice_slurry_latent");
    ice["tank_diameter_m"] = json!(10.0);
    ice["water_height_m"] = json!(12.0);
    ice["hot_temp_c"] = json!(10.0);
    ice["cold_temp_c"] = json!(2.0);
    ice["diffuser_inlet_velocity_m_s"] = json!(0.04);
    ice["diffuser_slot_height_m"] = json!(0.25);
    let (s, r) = send_json(&base, "POST", url, &editor, Some(ice)).await;
    assert_eq!(s, 201);
    assert_eq!(r["ashrae150_compliant"], json!(true), "ice: {r}");
    assert!(r["usable_thermal_mwh"].as_f64().unwrap() > 20.0, "expected latent MWh > 20, got {r}");

    // Cross-field hot <= cold -> 400, out-of-range -> 400, invalid enum -> 400, unknown field -> 422
    let mut bad_diam = base_ts();
    bad_diam["tank_diameter_m"] = json!(0.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_diam)).await.0, 400);
    let mut bad_temps = base_ts();
    bad_temps["hot_temp_c"] = json!(10.0);
    bad_temps["cold_temp_c"] = json!(10.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_temps)).await.0, 400);

    let mut bad_enum = base_ts();
    bad_enum["tes_mode"] = json!("molten_lava");
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_enum)).await.0, 400);

    let mut extra = base_ts();
    extra["extra_ts"] = json!(1);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(extra)).await.0, 422);
}

#[tokio::test]
async fn phase107_district_piping_run_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/district-energy/piping-runs";

    let (s, rec) = send_json(&base, "POST", url, &editor, Some(base_dp())).await;
    assert_eq!(s, 201, "dp create: {rec}");
    assert_eq!(rec["en13941_compliant"], json!(true));
    assert!((rec["velocity_m_s"].as_f64().unwrap() - 1.759).abs() < 0.05);
    assert!(rec["pressure_drop_pa_m"].as_f64().unwrap() > 40.0 && rec["pressure_drop_pa_m"].as_f64().unwrap() <= 250.0);
    // Un-multiplied cylindrical PUR heat loss: 80 * 2*pi*0.025 / ln(225/150) = 30.99 W/m
    assert!((rec["heat_loss_w_m"].as_f64().unwrap() - 30.99).abs() < 0.25, "got {rec}");
    assert!((rec["thermal_stress_utilization"].as_f64().unwrap() - 0.8737).abs() < 0.01);

    // Exact == vs +eps velocity flip (v <= 3.0 m/s) on DN400 so pressure_drop_pa_m stays <= 250
    let rho_90 = 999.974950 * (1.0 - (90.0_f64 - 3.983035).powi(2) * (90.0 + 301.797) / (522_528.9 * (90.0 + 69.34881)));
    let area_400 = std::f64::consts::FRAC_PI_4 * 0.4 * 0.4;
    let m_dot_v3 = 3.0 * rho_90 * area_400;
    let mut v_eq = base_dp();
    v_eq["name"] = json!("DP-VelEq");
    v_eq["pipe_id_mm"] = json!(400.0);
    v_eq["insulation_thickness_mm"] = json!(100.0);
    v_eq["mass_flow_kg_s"] = json!(m_dot_v3 - 0.01);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(v_eq.clone())).await.1["en13941_compliant"], json!(true));
    v_eq["name"] = json!("DP-VelOver");
    v_eq["mass_flow_kg_s"] = json!(m_dot_v3 + 0.2);
    let (_, r) = send_json(&base, "POST", url, &editor, Some(v_eq)).await;
    assert!(r["velocity_m_s"].as_f64().unwrap() > 3.0);
    assert_eq!(r["en13941_compliant"], json!(false));

    // Exact == vs +eps pressure_drop_pa_m flip (dp <= 250 Pa/m while v <= 3.0 m/s) on DN100
    let mut dp_ok = base_dp();
    dp_ok["name"] = json!("DP-DpOk");
    dp_ok["pipe_id_mm"] = json!(100.0);
    dp_ok["insulation_thickness_mm"] = json!(50.0);
    dp_ok["mass_flow_kg_s"] = json!(12.95); // v ~ 1.71 <= 3.0, dp ~ 249.5 <= 250
    let (_, r_ok) = send_json(&base, "POST", url, &editor, Some(dp_ok.clone())).await;
    assert!(r_ok["pressure_drop_pa_m"].as_f64().unwrap() <= 250.0, "dp ok: {r_ok}");
    assert_eq!(r_ok["en13941_compliant"], json!(true));
    dp_ok["name"] = json!("DP-DpOver");
    dp_ok["mass_flow_kg_s"] = json!(13.00); // v ~ 1.72 <= 3.0, dp ~ 251.4 > 250
    let (_, r_bad) = send_json(&base, "POST", url, &editor, Some(dp_ok)).await;
    assert!(r_bad["velocity_m_s"].as_f64().unwrap() <= 3.0);
    assert!(r_bad["pressure_drop_pa_m"].as_f64().unwrap() > 250.0, "dp over: {r_bad}");
    assert_eq!(r_bad["en13941_compliant"], json!(false));

    // Exact == vs +eps heat_loss_w_m flip (q <= 35.0 W/m for series_2_reinforced)
    let mut q_eq = base_dp();
    q_eq["name"] = json!("DP-HeatEq");
    q_eq["fluid_temp_c"] = json!(90.0);
    q_eq["ground_temp_c"] = json!(10.0);
    // Solve 80 * 2*pi*0.025 / ln((150 + t)/150) = 35.0 => t = 150*(exp(80*2*pi*0.025/35) - 1) = 64.948 mm
    let t_crit = 150.0 * ((80.0 * 2.0 * std::f64::consts::PI * 0.025 / 35.0).exp() - 1.0);
    q_eq["insulation_thickness_mm"] = json!(t_crit + 0.02);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(q_eq.clone())).await.1["en13941_compliant"], json!(true));
    q_eq["name"] = json!("DP-HeatOver");
    q_eq["insulation_thickness_mm"] = json!(t_crit - 0.05);
    let (_, r) = send_json(&base, "POST", url, &editor, Some(q_eq)).await;
    assert!(r["heat_loss_w_m"].as_f64().unwrap() > 35.0);
    assert_eq!(r["en13941_compliant"], json!(false));

    // Exact == vs +eps thermal_stress_utilization flip (util <= 1.0)
    // 205000 * 1.2e-5 * (T - 10) = 0.85 * 265 => T = 10 + 225.25 / 2.46 = 101.56504 C
    let mut stress_eq = base_dp();
    stress_eq["name"] = json!("DP-StressEq");
    stress_eq["insulation_thickness_mm"] = json!(100.0);
    stress_eq["fluid_temp_c"] = json!(101.56);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(stress_eq.clone())).await.1["en13941_compliant"], json!(true));
    stress_eq["name"] = json!("DP-StressOver");
    stress_eq["fluid_temp_c"] = json!(101.58);
    let (_, r) = send_json(&base, "POST", url, &editor, Some(stress_eq)).await;
    assert!(r["thermal_stress_utilization"].as_f64().unwrap() > 1.0);
    assert_eq!(r["en13941_compliant"], json!(false));

    // Invalid enum, out-of-range, unknown field
    let mut bad_enum = base_dp();
    bad_enum["insulation_series"] = json!("series_9_foil");
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_enum)).await.0, 400);

    let mut bad_flow = base_dp();
    bad_flow["mass_flow_kg_s"] = json!(0.0);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(bad_flow)).await.0, 400);

    let mut extra = base_dp();
    extra["extra_dp"] = json!(1);
    assert_eq!(send_json(&base, "POST", url, &editor, Some(extra)).await.0, 422);
}

#[tokio::test]
async fn phase107_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let endpoints = [
        ("/api/studio/district-energy/central-plants", "central_plants", base_de()),
        ("/api/studio/district-energy/tes-tanks", "tes_tanks", base_ts()),
        ("/api/studio/district-energy/piping-runs", "piping_runs", base_dp()),
    ];

    for (url, key, payload) in endpoints {
        // 401 unauth
        assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
        assert_eq!(send_req(&base, "POST", url, None, Some(payload.clone())).await.0, 401);
        assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

        // Viewer: GET 200, POST 403, DELETE 403
        assert_eq!(send_json(&base, "GET", url, &viewer, None).await.0, 200);
        assert_eq!(send_json(&base, "POST", url, &viewer, Some(payload.clone())).await.0, 403);
        assert_eq!(send_json(&base, "DELETE", &format!("{url}/1"), &viewer, None).await.0, 403);

        // DELETE /0 -> 400, /999 -> 404
        assert_eq!(send_json(&base, "DELETE", &format!("{url}/0"), &editor, None).await.0, 400);
        assert_eq!(send_json(&base, "DELETE", &format!("{url}/999"), &editor, None).await.0, 404);

        // Create -> Undo -> Redo -> Delete -> Repeat Delete 404 -> Undo -> Redo
        let (s, c) = send_json(&base, "POST", url, &editor, Some(payload.clone())).await;
        assert_eq!(s, 201);
        let id = c["id"].as_u64().unwrap();
        assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await.0, 200);
        assert_eq!(send_json(&base, "GET", url, &viewer, None).await.1[key].as_array().unwrap().len(), 0);
        assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await.0, 200);
        assert_eq!(send_json(&base, "GET", url, &viewer, None).await.1[key].as_array().unwrap().len(), 1);

        let (s, d) = send_json(&base, "DELETE", &format!("{url}/{id}"), &editor, None).await;
        assert_eq!(s, 200);
        assert_eq!(d["deleted"]["id"], json!(id));
        assert_eq!(send_json(&base, "DELETE", &format!("{url}/{id}"), &editor, None).await.0, 404);
        assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, Some(json!({}))).await.0, 200);
        assert_eq!(send_json(&base, "GET", url, &viewer, None).await.1[key].as_array().unwrap().len(), 1);
        assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, Some(json!({}))).await.0, 200);
        assert_eq!(send_json(&base, "GET", url, &viewer, None).await.1[key].as_array().unwrap().len(), 0);

        // Locked record -> DELETE returns 409 CONFLICT
        let mut locked = payload.clone();
        locked["name"] = json!("Locked-Item");
        locked["locked"] = json!(true);
        let (s, lc) = send_json(&base, "POST", url, &editor, Some(locked)).await;
        assert_eq!(s, 201);
        let lid = lc["id"].as_u64().unwrap();
        assert_eq!(send_json(&base, "DELETE", &format!("{url}/{lid}"), &editor, None).await.0, 409);

        // 512 DoS cap (1 locked already exists -> create 511 more, 513th returns 400 containing "512")
        for i in 0..511 {
            let mut p = payload.clone();
            p["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", url, &editor, Some(p)).await;
            assert_eq!(st, 201, "failed at {i} for {url}");
        }
        let mut overflow = payload.clone();
        overflow["name"] = json!("Cap-513");
        let (st, body) = send_json(&base, "POST", url, &editor, Some(overflow)).await;
        assert_eq!(st, 400);
        assert!(body.to_string().contains("512"), "expected 512 cap msg, got {body}");
    }
}

#[tokio::test]
async fn phase107_mcp_tools_list_count_324_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    assert_eq!(mcp_call(&base, None, "tools/list", json!({})).await.0, 401);
    assert_eq!(
        mcp_call(&base, None, "tools/call", json!({ "name": "revcraft_manage_district_energy_plant", "arguments": { "action": "list" } }))
            .await
            .0,
        401
    );
    let (s, resp) = mcp_call(&base, Some(&viewer), "tools/list", json!({})).await;
    assert_eq!(s, 200);
    let tools = resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 351, "expected 324 MCP tools, got {}", tools.len());

    let cases = [
        ("revcraft_manage_district_energy_plant", base_de()),
        ("revcraft_manage_thermal_energy_storage", base_ts()),
        ("revcraft_manage_district_piping_run", base_dp()),
    ];

    for (tool, base_payload) in cases {
        let spec = tools.iter().find(|t| t["name"] == tool).unwrap_or_else(|| panic!("missing {tool}"));
        assert_eq!(spec["inputSchema"]["additionalProperties"], json!(false));

        // Viewer list OK, Viewer create/delete isError
        let (_, r) = mcp_call(&base, Some(&viewer), "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert_ne!(r["result"]["isError"], json!(true));
        let mut vc = base_payload.clone();
        vc["action"] = json!("create");
        let (_, r) = mcp_call(&base, Some(&viewer), "tools/call", json!({ "name": tool, "arguments": vc })).await;
        assert_eq!(r["result"]["isError"], json!(true));
        let (_, r) =
            mcp_call(&base, Some(&viewer), "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 1 } })).await;
        assert_eq!(r["result"]["isError"], json!(true));

        // Editor create, unknown field, delete id 0/999, delete OK, locked delete blocked, invalid action
        let mut bad_extra = base_payload.clone();
        bad_extra["action"] = json!("create");
        bad_extra["unknown_mcp_key"] = json!(true);
        let (_, r) = mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": bad_extra })).await;
        assert_eq!(r["result"]["isError"], json!(true));

        let mut ec = base_payload.clone();
        ec["action"] = json!("create");
        let (_, cr) = mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": ec })).await;
        assert_ne!(cr["result"]["isError"], json!(true), "create failed: {cr}");
        let id = cr["result"]["structuredContent"]["id"].as_u64().expect("id");

        let (_, r0) =
            mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 0 } })).await;
        assert_eq!(r0["result"]["isError"], json!(true));
        let (_, r999) =
            mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 999 } })).await;
        assert_eq!(r999["result"]["isError"], json!(true));
        let (_, r_extra) = mcp_call(
            &base,
            Some(&editor),
            "tools/call",
            json!({ "name": tool, "arguments": { "action": "delete", "id": id, "extra": 1 } }),
        )
        .await;
        assert_eq!(r_extra["result"]["isError"], json!(true));

        let (_, dr) =
            mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": id } })).await;
        assert_ne!(dr["result"]["isError"], json!(true));
        assert_eq!(dr["result"]["structuredContent"]["deleted"]["id"], json!(id));

        let mut lc = base_payload.clone();
        lc["action"] = json!("create");
        lc["locked"] = json!(true);
        let (_, lcr) = mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": lc })).await;
        let lid = lcr["result"]["structuredContent"]["id"].as_u64().expect("lid");
        let (_, ldr) =
            mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": lid } })).await;
        assert_eq!(ldr["result"]["isError"], json!(true));

        let (_, bad_act) = mcp_call(&base, Some(&editor), "tools/call", json!({ "name": tool, "arguments": { "action": "purge" } })).await;
        assert_eq!(bad_act["result"]["isError"], json!(true));
    }
}

#[tokio::test]
async fn phase107_strict_csp_and_ui_shell_markers() {
    let (base, viewer, _editor, _admin, _dir) = spawn_server().await;
    let (s, csp, html) = send_req(&base, "GET", "/", Some(&viewer), None).await;
    assert_eq!(s, 200);
    assert!(csp.contains("script-src 'self'"), "csp={csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "csp={csp}");
    assert!(!csp.contains("'unsafe-eval'") && !csp.contains("script-src 'unsafe-inline'") && !csp.contains("script-src *"));
    let h = html["raw"].as_str().unwrap_or("");
    for marker in [
        "btn-p107-open",
        "modal-p107",
        "p107-de-name",
        "p107-de-create",
        "p107-ts-name",
        "p107-ts-create",
        "p107-dp-name",
        "p107-dp-create",
        "p107-form-status",
        "p107-form-err",
    ] {
        assert!(h.contains(marker), "missing html marker {marker}");
    }

    let (s, _, js) = send_req(&base, "GET", "/app.js", Some(&viewer), None).await;
    assert_eq!(s, 200);
    let j = js["raw"].as_str().unwrap_or("");
    for marker in [
        "openDistrictEnergyToolsModal",
        "handleP107FocusTrap",
        "/api/studio/district-energy/central-plants",
        "/api/studio/district-energy/tes-tanks",
        "/api/studio/district-energy/piping-runs",
    ] {
        assert!(j.contains(marker), "missing js marker {marker}");
    }
}
