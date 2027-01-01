//! Phase 108 TDD: Vertical Farming, Controlled-Environment Agriculture (CEA) & Greenhouse Systems Suite
//! (324 -> 330 MCP tools):
//! - VF #325: `revcraft_manage_vertical_farm_grow_rack` (`/api/studio/controlled-agriculture/grow-racks`)
//! - GH #326: `revcraft_manage_greenhouse_envelope_hvac` (`/api/studio/controlled-agriculture/greenhouse-envelopes`)
//! - HF #330: `revcraft_manage_hydroponic_fertigation_loop` (`/api/studio/controlled-agriculture/fertigation-loops`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase108.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase108-controlled-ag-key-32byt".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("cea-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("cea-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "cea-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "cea-viewer", Role::Viewer, now).expect("viewer");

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
    let mut builder = hyper::Request::builder().method(method).uri(path).header("host", addr);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = if let Some(val) = body {
        builder.header("content-type", "application/json").body(Full::new(Bytes::from(val.to_string()))).expect("req")
    } else {
        builder.body(Full::new(Bytes::new())).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status().as_u16();
    let csp = resp.headers().get("content-security-policy").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let val = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
    (status, csp, val)
}

async fn mcp_call(base: &str, token: Option<&str>, payload: Value) -> (u16, Value) {
    let (status, _, val) = send_req(base, "POST", "/api/studio/mcp", token, Some(payload)).await;
    (status, val)
}

fn base_vf() -> Value {
    json!({
        "name": "VF-Rack-Leafy-01",
        "crop_profile": "leafy_greens",
        "rack_length_m": 12.0,
        "rack_width_m": 1.2,
        "tier_count": 6,
        "ppfd_umol_m2_s": 280.0,
        "photoperiod_h_day": 16.0,
        "led_efficacy_umol_j": 3.1,
        "air_temp_c": 22.0,
        "air_rh_pct": 65.0,
        "leaf_temp_offset_c": -0.5,
        "transpiration_fraction": 0.45,
        "locked": false
    })
}

fn base_gh() -> Value {
    json!({
        "name": "GH-Venlo-01",
        "glazing_type": "double_venlo_glass",
        "floor_area_m2": 5000.0,
        "glazing_surface_ratio": 1.35,
        "mean_height_m": 5.5,
        "u_value_w_m2_k": 3.1,
        "solar_transmittance": 0.72,
        "winter_indoor_temp_c": 20.0,
        "winter_outdoor_temp_c": -5.0,
        "infiltration_ach": 0.6,
        "summer_outdoor_db_c": 34.0,
        "summer_outdoor_wb_c": 22.0,
        "peak_solar_irradiance_w_m2": 800.0,
        "pad_efficiency": 0.82,
        "ventilation_rate_m3_m2_s": 0.08,
        "installed_heating_w_m2": 160.0,
        "locked": false
    })
}

fn base_hf() -> Value {
    json!({
        "name": "HF-NFT-Loop-01",
        "hydroponic_system": "nft_channel",
        "flow_rate_m3_h": 12.0,
        "sump_volume_m3": 4.0,
        "pipe_dn_mm": 65.0,
        "pipe_length_m": 120.0,
        "water_temp_c": 19.0,
        "nutrient_ec_ms_cm": 1.8,
        "nutrient_ph": 5.9,
        "uv_intensity_mw_cm2": 25.0,
        "uv_residence_time_s": 6.0,
        "delivered_do_mg_l": 8.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase108_vertical_farm_grow_rack_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let (st, _, created) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(base_vf())).await;
    assert_eq!(st, 201, "vf create: {created}");
    assert_eq!(created["canopy_area_m2"].as_f64().unwrap(), 86.4);
    assert!((created["dli_mol_m2_day"].as_f64().unwrap() - 16.13).abs() < 0.02);
    assert!((created["lighting_power_kw"].as_f64().unwrap() - 7.80).abs() < 0.05);
    assert!(created["leaf_vpd_kpa"].as_f64().unwrap() > 0.60);
    assert!(created["leaf_vpd_kpa"].as_f64().unwrap() < 1.20);
    assert!(created["dew_point_margin_c"].as_f64().unwrap() >= 2.0);
    assert_eq!(created["asabe_cea_compliant"], true);

    // Exact == vs -eps boundary flip on LED efficacy (2.60 vs 2.59)
    let mut eq_eff = base_vf();
    eq_eff["name"] = json!("VF-Eff-Eq");
    eq_eff["led_efficacy_umol_j"] = json!(2.60);
    let (s1, _, r1) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(eq_eff)).await;
    assert_eq!(s1, 201);
    assert_eq!(r1["asabe_cea_compliant"], true);

    let mut low_eff = base_vf();
    low_eff["name"] = json!("VF-Eff-Low");
    low_eff["led_efficacy_umol_j"] = json!(2.59);
    let (s2, _, r2) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(low_eff)).await;
    assert_eq!(s2, 201);
    assert_eq!(r2["asabe_cea_compliant"], false);

    // DLI lower boundary flip on leafy_greens (12.0..=20.0)
    let mut dli_lo_ok = base_vf();
    dli_lo_ok["name"] = json!("VF-DLI-Lo-Ok");
    dli_lo_ok["ppfd_umol_m2_s"] = json!(208.35);
    let (_, _, r3) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(dli_lo_ok)).await;
    assert_eq!(r3["asabe_cea_compliant"], true);

    let mut dli_lo_bad = base_vf();
    dli_lo_bad["name"] = json!("VF-DLI-Lo-Bad");
    dli_lo_bad["ppfd_umol_m2_s"] = json!(208.20);
    let (_, _, r4) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(dli_lo_bad)).await;
    assert_eq!(r4["asabe_cea_compliant"], false);

    // Dew-point condensation flip
    let mut high_rh = base_vf();
    high_rh["name"] = json!("VF-HighRH");
    high_rh["air_rh_pct"] = json!(92.0);
    let (_, _, r5) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(high_rh)).await;
    assert_eq!(r5["asabe_cea_compliant"], false);

    // Secondary threshold flips: DLI upper (<= 20.0) and VPD min/max (0.60..=1.20 kPa)
    let mut dli_hi_ok = base_vf();
    dli_hi_ok["name"] = json!("VF-DLI-Hi-Ok");
    dli_hi_ok["ppfd_umol_m2_s"] = json!(347.2);
    let (_, _, r_dhi_ok) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(dli_hi_ok)).await;
    assert_eq!(r_dhi_ok["asabe_cea_compliant"], true);

    let mut dli_hi_bad = base_vf();
    dli_hi_bad["name"] = json!("VF-DLI-Hi-Bad");
    dli_hi_bad["ppfd_umol_m2_s"] = json!(347.4);
    let (_, _, r_dhi_bad) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(dli_hi_bad)).await;
    assert_eq!(r_dhi_bad["asabe_cea_compliant"], false);

    let mut vpd_hi = base_vf();
    vpd_hi["name"] = json!("VF-VPD-Hi");
    vpd_hi["air_rh_pct"] = json!(45.0);
    let (_, _, r_vhi) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(vpd_hi)).await;
    assert_eq!(r_vhi["asabe_cea_compliant"], false);

    let mut vpd_lo = base_vf();
    vpd_lo["name"] = json!("VF-VPD-Lo");
    vpd_lo["air_rh_pct"] = json!(82.0);
    let (_, _, r_vlo) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(vpd_lo)).await;
    assert_eq!(r_vlo["asabe_cea_compliant"], false);

    // fruiting_vine profile
    let mut vine = base_vf();
    vine["name"] = json!("VF-Tomato-Vine");
    vine["crop_profile"] = json!("fruiting_vine");
    vine["ppfd_umol_m2_s"] = json!(480.0);
    vine["photoperiod_h_day"] = json!(16.0);
    vine["air_temp_c"] = json!(24.0);
    vine["air_rh_pct"] = json!(60.0);
    let (sv, _, rv) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(vine)).await;
    assert_eq!(sv, 201);
    assert_eq!(rv["asabe_cea_compliant"], true);

    // Validation 400 + deny_unknown_fields 422
    let mut bad_enum = base_vf();
    bad_enum["crop_profile"] = json!("unknown_crop");
    let (sb, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(bad_enum)).await;
    assert_eq!(sb, 400);

    let mut bad_tier = base_vf();
    bad_tier["tier_count"] = json!(0);
    let (st0, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(bad_tier)).await;
    assert_eq!(st0, 400);

    let mut unk = base_vf();
    unk["extra_field"] = json!(123);
    let (su, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(unk)).await;
    assert_eq!(su, 422);
}

#[tokio::test]
async fn phase108_greenhouse_envelope_hvac_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let (st, _, created) =
        send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(base_gh())).await;
    assert_eq!(st, 201, "gh create: {created}");
    assert!((created["winter_heating_load_kw"].as_f64().unwrap() - 661.45).abs() < 0.2);
    assert!((created["required_heating_w_m2"].as_f64().unwrap() - 132.29).abs() < 0.1);
    assert!((created["pad_discharge_temp_c"].as_f64().unwrap() - 24.16).abs() < 0.05);
    assert!((created["ventilation_temp_rise_c"].as_f64().unwrap() - 2.98).abs() < 0.05);
    assert_eq!(created["asabe_ep406_compliant"], true);

    // Exact U-value boundary flip on double_venlo_glass (3.40 vs 3.41)
    let mut u_eq = base_gh();
    u_eq["name"] = json!("GH-U-Eq");
    u_eq["u_value_w_m2_k"] = json!(3.40);
    let (_, _, ru1) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(u_eq)).await;
    assert_eq!(ru1["asabe_ep406_compliant"], true);

    let mut u_hi = base_gh();
    u_hi["name"] = json!("GH-U-Hi");
    u_hi["u_value_w_m2_k"] = json!(3.41);
    let (_, _, ru2) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(u_hi)).await;
    assert_eq!(ru2["asabe_ep406_compliant"], false);

    // Ventilation dT_vent <= 4.5 C boundary flip
    let mut dt_ok = base_gh();
    dt_ok["name"] = json!("GH-dT-Ok");
    dt_ok["ventilation_rate_m3_m2_s"] = json!(0.0531);
    let (_, _, rd1) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(dt_ok)).await;
    assert_eq!(rd1["asabe_ep406_compliant"], true);

    let mut dt_bad = base_gh();
    dt_bad["name"] = json!("GH-dT-Bad");
    dt_bad["ventilation_rate_m3_m2_s"] = json!(0.0529);
    let (_, _, rd2) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(dt_bad)).await;
    assert_eq!(rd2["asabe_ep406_compliant"], false);

    // Undersized winter heating -> false
    let mut heat_low = base_gh();
    heat_low["name"] = json!("GH-Heat-Low");
    heat_low["installed_heating_w_m2"] = json!(132.0);
    let (_, _, rh) =
        send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(heat_low)).await;
    assert_eq!(rh["asabe_ep406_compliant"], false);

    // Secondary threshold flip: house_exhaust_temp_c <= 32.0 C (even with dT_vent <= 4.5 C)
    let mut exh_hi = base_gh();
    exh_hi["name"] = json!("GH-Exhaust-Hi");
    exh_hi["summer_outdoor_db_c"] = json!(42.0);
    exh_hi["summer_outdoor_wb_c"] = json!(28.0);
    let (_, _, rexh) =
        send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(exh_hi)).await;
    assert!(rexh["house_exhaust_temp_c"].as_f64().unwrap() > 32.0);
    assert_eq!(rexh["asabe_ep406_compliant"], false);

    // Cross-field validation -> 400, unknown -> 422
    let mut bad_wt = base_gh();
    bad_wt["winter_outdoor_temp_c"] = json!(20.0);
    let (sb1, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(bad_wt)).await;
    assert_eq!(sb1, 400);

    let mut bad_wb = base_gh();
    bad_wb["summer_outdoor_wb_c"] = json!(35.0);
    let (sb2, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(bad_wb)).await;
    assert_eq!(sb2, 400);

    let mut unk = base_gh();
    unk["bogus"] = json!(true);
    let (su, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/greenhouse-envelopes", Some(&editor), Some(unk)).await;
    assert_eq!(su, 422);
}

#[tokio::test]
async fn phase108_hydroponic_fertigation_loop_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let (st, _, created) =
        send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(base_hf())).await;
    assert_eq!(st, 201, "hf create: {created}");
    assert!((created["velocity_m_s"].as_f64().unwrap() - 1.0045).abs() < 0.01);
    assert_eq!(created["uv_dose_mj_cm2"].as_f64().unwrap(), 150.0);
    assert!((created["do_saturation_mg_l"].as_f64().unwrap() - 9.27).abs() < 0.05);
    assert!(created["do_saturation_pct"].as_f64().unwrap() > 85.0);
    assert_eq!(created["turnover_rate_per_h"].as_f64().unwrap(), 3.0);
    assert_eq!(created["fertigation_compliant"], true);

    // Exact UV-C dose boundary flip on nft_channel (100.0 vs 99.9)
    let mut uv_eq = base_hf();
    uv_eq["name"] = json!("HF-UV-Eq");
    uv_eq["uv_intensity_mw_cm2"] = json!(20.0);
    uv_eq["uv_residence_time_s"] = json!(5.0);
    let (_, _, r1) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(uv_eq)).await;
    assert_eq!(r1["fertigation_compliant"], true);

    let mut uv_lo = base_hf();
    uv_lo["name"] = json!("HF-UV-Lo");
    uv_lo["uv_intensity_mw_cm2"] = json!(19.98);
    uv_lo["uv_residence_time_s"] = json!(5.0);
    let (_, _, r2) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(uv_lo)).await;
    assert_eq!(r2["fertigation_compliant"], false);

    // DWC requires UV >= 250 mJ/cm2
    let mut dwc_lo = base_hf();
    dwc_lo["name"] = json!("HF-DWC-UV-Lo");
    dwc_lo["hydroponic_system"] = json!("deep_water_culture");
    dwc_lo["uv_intensity_mw_cm2"] = json!(49.9);
    dwc_lo["uv_residence_time_s"] = json!(5.0);
    let (_, _, r3) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(dwc_lo)).await;
    assert_eq!(r3["fertigation_compliant"], false);

    // Water temp boundary flip (22.0 vs 22.01)
    let mut t_eq = base_hf();
    t_eq["name"] = json!("HF-Temp-Eq");
    t_eq["water_temp_c"] = json!(22.0);
    let (_, _, r4) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(t_eq)).await;
    assert_eq!(r4["fertigation_compliant"], true);

    let mut t_hi = base_hf();
    t_hi["name"] = json!("HF-Temp-Hi");
    t_hi["water_temp_c"] = json!(22.01);
    let (_, _, r5) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(t_hi)).await;
    assert_eq!(r5["fertigation_compliant"], false);

    // Velocity > 2.0 m/s -> false
    let mut v_hi = base_hf();
    v_hi["name"] = json!("HF-Vel-Hi");
    v_hi["pipe_dn_mm"] = json!(40.0);
    let (_, _, r6) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(v_hi)).await;
    assert_eq!(r6["fertigation_compliant"], false);

    // Secondary threshold flips: DO mg/L, DO sat %, pH, EC, turnover rate
    let mut do_lo = base_hf();
    do_lo["name"] = json!("HF-DO-Lo");
    do_lo["delivered_do_mg_l"] = json!(5.9);
    let (_, _, r_do) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(do_lo)).await;
    assert_eq!(r_do["fertigation_compliant"], false);

    let mut do_sat_lo = base_hf();
    do_sat_lo["name"] = json!("HF-DOSat-Lo");
    do_sat_lo["water_temp_c"] = json!(10.0);
    do_sat_lo["delivered_do_mg_l"] = json!(8.0);
    let (_, _, r_dos) =
        send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(do_sat_lo)).await;
    assert!(r_dos["do_saturation_pct"].as_f64().unwrap() < 75.0);
    assert_eq!(r_dos["fertigation_compliant"], false);

    let mut ph_bad = base_hf();
    ph_bad["name"] = json!("HF-pH-Bad");
    ph_bad["nutrient_ph"] = json!(6.6);
    let (_, _, r_ph) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(ph_bad)).await;
    assert_eq!(r_ph["fertigation_compliant"], false);

    let mut ec_bad = base_hf();
    ec_bad["name"] = json!("HF-EC-Bad");
    ec_bad["nutrient_ec_ms_cm"] = json!(3.6);
    let (_, _, r_ec) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(ec_bad)).await;
    assert_eq!(r_ec["fertigation_compliant"], false);

    let mut turn_bad = base_hf();
    turn_bad["name"] = json!("HF-Turnover-Bad");
    turn_bad["sump_volume_m3"] = json!(8.0);
    let (_, _, r_tr) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(turn_bad)).await;
    assert_eq!(r_tr["fertigation_compliant"], false);

    // Out-of-range -> 400, unknown -> 422
    let mut bad_q = base_hf();
    bad_q["flow_rate_m3_h"] = json!(0.0);
    let (sb, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(bad_q)).await;
    assert_eq!(sb, 400);

    let mut unk = base_hf();
    unk["extra"] = json!(1);
    let (su, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/fertigation-loops", Some(&editor), Some(unk)).await;
    assert_eq!(su, 422);
}

#[tokio::test]
async fn phase108_mcp_tools_list_count_327_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // Unauthenticated 401 on both tools/list and tools/call
    let (unauth_list, _) = mcp_call(&base, None, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await;
    assert_eq!(unauth_list, 401);
    let (unauth_call, _) = mcp_call(
        &base,
        None,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"revcraft_manage_vertical_farm_grow_rack","arguments":{"action":"list"}}}),
    )
    .await;
    assert_eq!(unauth_call, 401);

    let (st, list_resp) = mcp_call(&base, Some(&viewer), json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 394, "expected 333 MCP tools, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_vertical_farm_grow_rack"));
    assert!(names.contains(&"revcraft_manage_greenhouse_envelope_hvac"));
    assert!(names.contains(&"revcraft_manage_hydroponic_fertigation_loop"));

    for (tool, mut v_create_args) in [
        ("revcraft_manage_vertical_farm_grow_rack", base_vf()),
        ("revcraft_manage_greenhouse_envelope_hvac", base_gh()),
        ("revcraft_manage_hydroponic_fertigation_loop", base_hf()),
    ] {
        let (_, v_list) = mcp_call(
            &base,
            Some(&viewer),
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":tool,"arguments":{"action":"list"}}}),
        )
        .await;
        assert_ne!(v_list["result"]["isError"], json!(true), "viewer list {tool}: {v_list}");

        v_create_args["action"] = json!("create");
        let (_, v_create) = mcp_call(
            &base,
            Some(&viewer),
            json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":tool,"arguments":v_create_args}}),
        )
        .await;
        assert_eq!(v_create["result"]["isError"], json!(true), "viewer create {tool}");

        let (_, v_del) = mcp_call(
            &base,
            Some(&viewer),
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":tool,"arguments":{"action":"delete","id":1}}}),
        )
        .await;
        assert_eq!(v_del["result"]["isError"], json!(true), "viewer delete {tool}");
    }

    let cases = [
        ("revcraft_manage_vertical_farm_grow_rack", base_vf()),
        ("revcraft_manage_greenhouse_envelope_hvac", base_gh()),
        ("revcraft_manage_hydroponic_fertigation_loop", base_hf()),
    ];
    for (tool, mut args) in cases {
        args["action"] = json!("create");
        let (_, c_resp) =
            mcp_call(&base, Some(&editor), json!({"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":tool,"arguments":args}}))
                .await;
        assert_ne!(c_resp["result"]["isError"], json!(true), "create {tool}: {c_resp}");
        let id = c_resp["result"]["structuredContent"]["id"].as_u64().unwrap();
        assert!(id >= 1);

        let (_, z_resp) = mcp_call(
            &base,
            Some(&editor),
            json!({"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":tool,"arguments":{"action":"delete","id":0}}}),
        )
        .await;
        assert_eq!(z_resp["result"]["isError"], json!(true));

        let (_, bad_act) = mcp_call(
            &base,
            Some(&editor),
            json!({"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":tool,"arguments":{"action":"purge"}}}),
        )
        .await;
        assert_eq!(bad_act["result"]["isError"], json!(true));

        let (_, d_resp) = mcp_call(
            &base,
            Some(&editor),
            json!({"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":tool,"arguments":{"action":"delete","id":id}}}),
        )
        .await;
        assert_ne!(d_resp["result"]["isError"], json!(true), "delete {tool}: {d_resp}");
        assert_eq!(d_resp["result"]["structuredContent"]["deleted"]["id"].as_u64().unwrap(), id);
    }
}

#[tokio::test]
async fn phase108_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let endpoints = [
        ("/api/studio/controlled-agriculture/grow-racks", base_vf()),
        ("/api/studio/controlled-agriculture/greenhouse-envelopes", base_gh()),
        ("/api/studio/controlled-agriculture/fertigation-loops", base_hf()),
    ];

    for (ep, payload) in endpoints {
        let (u, _, _) = send_req(&base, "GET", ep, None, None).await;
        assert_eq!(u, 401);
        let (vg, _, _) = send_req(&base, "GET", ep, Some(&viewer), None).await;
        assert_eq!(vg, 200);
        let (vp, _, _) = send_req(&base, "POST", ep, Some(&viewer), Some(payload.clone())).await;
        assert_eq!(vp, 403);
        let (vd, _, _) = send_req(&base, "DELETE", &format!("{ep}/1"), Some(&viewer), None).await;
        assert_eq!(vd, 403);

        let (d0, _, _) = send_req(&base, "DELETE", &format!("{ep}/0"), Some(&editor), None).await;
        assert_eq!(d0, 400);
        let (d999, _, _) = send_req(&base, "DELETE", &format!("{ep}/999"), Some(&editor), None).await;
        assert_eq!(d999, 404);

        let (sc, _, cr) = send_req(&base, "POST", ep, Some(&editor), Some(payload.clone())).await;
        assert_eq!(sc, 201);
        let id = cr["id"].as_u64().unwrap();

        let (su, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
        assert_eq!(su, 200);
        let (_, _, l1) = send_req(&base, "GET", ep, Some(&editor), None).await;
        assert_eq!(l1.as_array().unwrap().len(), 0);

        let (sr, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
        assert_eq!(sr, 200);
        let (_, _, l2) = send_req(&base, "GET", ep, Some(&editor), None).await;
        assert_eq!(l2.as_array().unwrap().len(), 1);

        let (sd, _, del_resp) = send_req(&base, "DELETE", &format!("{ep}/{id}"), Some(&editor), None).await;
        assert_eq!(sd, 200);
        assert_eq!(del_resp["deleted"]["id"].as_u64().unwrap(), id);

        let (sd2, _, _) = send_req(&base, "DELETE", &format!("{ep}/{id}"), Some(&editor), None).await;
        assert_eq!(sd2, 404);

        // Locked delete -> 409 CONFLICT
        let mut locked = payload.clone();
        locked["name"] = json!("Locked-Item");
        locked["locked"] = json!(true);
        let (sl, _, lrec) = send_req(&base, "POST", ep, Some(&editor), Some(locked)).await;
        assert_eq!(sl, 201);
        let lid = lrec["id"].as_u64().unwrap();
        let (dl, _, _) = send_req(&base, "DELETE", &format!("{ep}/{lid}"), Some(&editor), None).await;
        assert_eq!(dl, 409);
    }

    // 512 DoS cap check on grow-racks (1 locked item already exists -> add 511 more, 513th -> 400)
    for i in 1..=511 {
        let mut p = base_vf();
        p["name"] = json!(format!("VF-Cap-{i}"));
        let (s, _, _) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(p)).await;
        assert_eq!(s, 201, "cap item {i}");
    }
    let mut p513 = base_vf();
    p513["name"] = json!("VF-Cap-513");
    let (s513, _, r513) = send_req(&base, "POST", "/api/studio/controlled-agriculture/grow-racks", Some(&editor), Some(p513)).await;
    assert_eq!(s513, 400);
    assert!(r513.to_string().contains("512"));
}

#[tokio::test]
async fn phase108_strict_csp_and_ui_shell_markers() {
    let (base, _viewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"));
    let html = html_val["raw"].as_str().unwrap_or("");
    for marker in
        ["btn-p108-open", "modal-p108", "p108-vf-name", "p108-gh-name", "p108-hf-name", "p108-vf-list", "p108-gh-list", "p108-hf-list"]
    {
        assert!(html.contains(marker), "missing HTML marker {marker}");
    }
    assert!(!html.contains("onclick="));

    let (jst, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(jst, 200);
    let js = js_val["raw"].as_str().unwrap_or("");
    assert!(js.contains("openControlledAgToolsModal"));
    assert!(js.contains("/api/studio/controlled-agriculture/grow-racks"));
    assert!(js.contains("/api/studio/controlled-agriculture/greenhouse-envelopes"));
    assert!(js.contains("/api/studio/controlled-agriculture/fertigation-loops"));
}
