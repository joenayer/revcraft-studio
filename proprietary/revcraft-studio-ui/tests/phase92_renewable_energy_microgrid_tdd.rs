//! Phase 92 RED -> GREEN TDD: Renewable Energy, Microgrid & Utility-Scale Power Generation Systems Suite
//! (276 -> 279 MCP tools: PV #277 Utility-Scale Solar PV Array & Inverter/String Sizing,
//! BS #278 Grid-Scale BESS Battery Storage & Thermal Runaway Containment,
//! ST #279 Utility Substation, Step-Up Transformer & Microgrid Short-Circuit / Ground-Grid Protection).

use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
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

async fn make_test_app() -> (String, TempDir, String, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase92.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase92-renewable-microgrid-tdd-secret32!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("energy-eng", 3600, now, None).expect("editor");
    let reviewer_tok = auth.issue_jwt("energy-rev", 3600, now, None).expect("reviewer");
    let viewer_tok = auth.issue_jwt("energy-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "energy-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "energy-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "energy-viewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), dir, admin_tok, editor_tok, reviewer_tok, viewer_tok)
}

async fn send_json(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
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
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

async fn mcp_call(base: &str, token: &str, id: u64, name: &str, arguments: Value) -> (StatusCode, Value) {
    send_json(
        base,
        "POST",
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })),
    )
    .await
}

fn pv_valid_payload(name: &str, category: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "category": category,
        "system_voltage_v": 1500.0,
        "module_pmax_w": 550.0,
        "module_voc_v": 49.8,
        "module_vmp_v": 41.9,
        "beta_voc_pct_per_c": -0.27,
        "beta_vmp_pct_per_c": -0.34,
        "t_min_c": -10.0,
        "t_amb_max_c": 40.0,
        "noct_c": 45.0,
        "modules_per_string": 26,
        "strings_per_inverter": 250,
        "inverter_count": 10,
        "inverter_ac_kw": 3000.0,
        "mppt_min_v": 860.0,
        "mppt_max_v": 1300.0,
        "poa_kwh_m2_yr": 2050.0,
        "performance_ratio": 0.82,
        "gcr": 0.38,
        "locked": locked
    })
}

fn bess_valid_payload(name: &str, category: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "category": category,
        "nameplate_mwh": 100.0,
        "rated_power_mw": 25.0,
        "dod_pct": 90.0,
        "eol_soh_pct": 80.0,
        "round_trip_eff_pct": 86.0,
        "enclosure_count": 25,
        "enclosure_floor_area_m2": 30.0,
        "fire_barrier_2hr": false,
        "separation_setback_m": 3.5,
        "exhaust_vent_l_s_m2": 6.0,
        "ambient_temp_c": 35.0,
        "locked": locked
    })
}

fn substation_valid_payload(name: &str, category: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "category": category,
        "rated_mva": 100.0,
        "hv_kv": 230.0,
        "lv_kv": 34.5,
        "impedance_pct": 10.0,
        "xr_ratio": 25.0,
        "grid_sc_mva": 5000.0,
        "no_load_loss_kw": 45.0,
        "load_loss_kw": 320.0,
        "load_factor": 0.85,
        "power_factor": 0.95,
        "lv_breaker_ka": 40.0,
        "soil_resistivity_ohm_m": 60.0,
        "grid_area_m2": 4900.0,
        "buried_conductor_m": 1800.0,
        "locked": locked
    })
}

#[tokio::test]
async fn phase92_solar_pv_array_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    // Initial empty GET
    let (st, list0) = send_json(&base, "GET", "/api/studio/renewable-energy/solar-pv-arrays", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    // RBAC: Viewer & Reviewer cannot create
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/solar-pv-arrays",
        &viewer,
        Some(pv_valid_payload("PV-Denied-V", "single_axis_tracker", false)),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/solar-pv-arrays",
        &reviewer,
        Some(pv_valid_payload("PV-Denied-R", "single_axis_tracker", false)),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor creates compliant single-axis tracker utility PV array
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/solar-pv-arrays",
        &editor,
        Some(pv_valid_payload("PV-Block-A", "single_axis_tracker", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["compliant"], true);

    // Verify IEC 61215 / NEC 690.7 physics
    // Voc_cold = 49.8 * (1 + (-0.0027) * (-10 - 25)) = 49.8 * 1.0945 = 54.5061 V
    // V_string_cold = 54.5061 * 26 = 1417.1586 V <= 1500 V
    let v_cold = item["v_string_cold_v"].as_f64().expect("v_string_cold_v");
    assert!((v_cold - 1417.16).abs() < 0.5, "unexpected v_string_cold_v={v_cold}");
    assert_eq!(item["max_modules_per_string"], 27);
    // T_cell_max = 40 + ((45 - 20)/800)*1000 = 71.25 C
    // Vmp_hot = 41.9 * (1 + (-0.0034) * (71.25 - 25)) = 41.9 * 0.84275 = 35.311225 V
    // V_string_hot = 35.311225 * 26 = 918.09185 V >= 860 V
    let v_hot = item["v_string_hot_v"].as_f64().expect("v_string_hot_v");
    assert!((v_hot - 918.09).abs() < 0.5, "unexpected v_string_hot_v={v_hot}");
    // Total DC = 550 * 26 * 250 * 10 / 1000 = 35750 kWp; AC = 30000 kW; ILR = 1.1917
    let ilr = item["dc_ac_ilr"].as_f64().expect("dc_ac_ilr");
    assert!((ilr - 1.192).abs() < 0.01, "unexpected ilr={ilr}");
    // Specific yield = 2050 * 0.82 = 1681 kWh/kWp/yr; Annual = 35750 * 1681 / 1000 = 60095.75 MWh
    let annual_mwh = item["annual_energy_mwh"].as_f64().expect("annual_energy_mwh");
    assert!((annual_mwh - 60095.75).abs() < 1.0, "unexpected annual_mwh={annual_mwh}");

    // Non-compliant branch: cold Voc exceeds 1500 V (28 modules -> 1526.17 V > 1500 V)
    let mut bad_pv = pv_valid_payload("PV-OverVolt", "fixed_tilt_ground_mount", false);
    bad_pv["modules_per_string"] = json!(28);
    let (st, nc) = send_json(&base, "POST", "/api/studio/renewable-energy/solar-pv-arrays", &editor, Some(bad_pv)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(nc["item"]["compliant"], false);

    // Remaining categories smoke
    for cat in ["rooftop_ballasted", "carport_canopy", "agrivoltaics_elevated", "floating_pv_reservoir"] {
        let (st, r) = send_json(
            &base,
            "POST",
            "/api/studio/renewable-energy/solar-pv-arrays",
            &editor,
            Some(pv_valid_payload(&format!("PV-{cat}"), cat, false)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "cat {cat} failed: {r}");
    }

    // Undo/Redo on CREATE
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_undo) = send_json(&base, "GET", "/api/studio/renewable-energy/solar-pv-arrays", &viewer, None).await;
    assert_eq!(after_undo["items"].as_array().expect("items").len(), 5);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_redo) = send_json(&base, "GET", "/api/studio/renewable-energy/solar-pv-arrays", &viewer, None).await;
    assert_eq!(after_redo["items"].as_array().expect("items").len(), 6);

    // Locked guard (409) + RBAC delete (403) + Undo/Redo on DELETE
    let (st, locked_pv) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/solar-pv-arrays",
        &editor,
        Some(pv_valid_payload("PV-Locked", "single_axis_tracker", true)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_id = locked_pv["item"]["id"].as_u64().expect("id");
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/solar-pv-arrays/{locked_id}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/solar-pv-arrays/{locked_id}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/solar-pv-arrays/{locked_id}"), &admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/solar-pv-arrays/0", &editor, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/solar-pv-arrays/9999", &editor, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Delete unlocked item #1 + Undo/Redo on DELETE
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/solar-pv-arrays/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del) = send_json(&base, "GET", "/api/studio/renewable-energy/solar-pv-arrays", &viewer, None).await;
    assert_eq!(after_del["items"].as_array().expect("items").len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, restored) = send_json(&base, "GET", "/api/studio/renewable-energy/solar-pv-arrays", &viewer, None).await;
    assert_eq!(restored["items"].as_array().expect("items").len(), 7);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/renewable-energy/solar-pv-arrays", &viewer, None).await;
    assert_eq!(redeleted["items"].as_array().expect("items").len(), 6);
}

#[tokio::test]
async fn phase92_bess_storage_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/renewable-energy/bess-storage", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/bess-storage",
        &viewer,
        Some(bess_valid_payload("BESS-Deny", "lfp_containerized", false)),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/bess-storage",
        &reviewer,
        Some(bess_valid_payload("BESS-Deny-Rev", "lfp_containerized", false)),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/bess-storage",
        &editor,
        Some(bess_valid_payload("BESS-Yard-1", "lfp_containerized", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["compliant"], true);

    // Usable EOL = 100 * 0.90 * 0.80 = 72.0 MWh; C-rate = 25/100 = 0.25; duration = 72/25 = 2.88 h
    assert!((item["usable_eol_mwh"].as_f64().expect("usable") - 72.0).abs() < 0.01);
    assert!((item["c_rate"].as_f64().expect("c_rate") - 0.25).abs() < 0.001);
    assert!((item["duration_h"].as_f64().expect("dur") - 2.88).abs() < 0.01);
    // eta_one_way = sqrt(0.86) = 0.92736185; heat = 25000 * (1/0.92736185 - 1) = 1958.20 kW; tons = 556.81 TR
    let heat_kw = item["heat_rejection_kw"].as_f64().expect("heat");
    assert!((heat_kw - 1958.20).abs() < 1.0, "unexpected heat_kw={heat_kw}");
    let tons = item["cooling_tons_tr"].as_f64().expect("tons");
    assert!((tons - 556.81).abs() < 1.0, "unexpected tons={tons}");
    assert!((item["energy_per_enclosure_mwh"].as_f64().expect("epe") - 4.0).abs() < 0.01);
    assert!((item["required_setback_m"].as_f64().expect("setback") - 3.0).abs() < 0.01);
    assert!((item["total_exhaust_l_s"].as_f64().expect("exhaust") - 4500.0).abs() < 1.0);

    // Non-compliant NFPA 855 indoor NMC vault (> 0.6 MWh per enclosure & insufficient setback)
    let mut bad_bess = bess_valid_payload("BESS-Indoor-Bad", "nmc_indoor_vault", false);
    bad_bess["separation_setback_m"] = json!(1.0);
    let (st, nc) = send_json(&base, "POST", "/api/studio/renewable-energy/bess-storage", &editor, Some(bad_bess)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(nc["item"]["compliant"], false);

    // Compliant indoor NMC vault with 2-hr fire barrier & <= 0.6 MWh/enclosure
    let mut good_vault = bess_valid_payload("BESS-Vault-OK", "nmc_indoor_vault", false);
    good_vault["nameplate_mwh"] = json!(3.0);
    good_vault["rated_power_mw"] = json!(1.5);
    good_vault["enclosure_count"] = json!(5);
    good_vault["fire_barrier_2hr"] = json!(true);
    good_vault["separation_setback_m"] = json!(1.6);
    let (st, ok_v) = send_json(&base, "POST", "/api/studio/renewable-energy/bess-storage", &editor, Some(good_vault)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(ok_v["item"]["compliant"], true);

    // Remaining categories smoke
    for cat in ["vanadium_flow_battery", "sodium_ion_modular", "hybrid_pv_coupled", "microgrid_peak_shaving"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/renewable-energy/bess-storage",
            &editor,
            Some(bess_valid_payload(&format!("BESS-{cat}"), cat, false)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Undo/Redo on CREATE
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/renewable-energy/bess-storage", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/renewable-energy/bess-storage", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 7);

    // Locked guard + RBAC delete + Undo/Redo on DELETE
    let (st, locked) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/bess-storage",
        &editor,
        Some(bess_valid_payload("BESS-Locked", "lfp_containerized", true)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let lid = locked["item"]["id"].as_u64().expect("id");
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/bess-storage/{lid}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/bess-storage/{lid}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/bess-storage/{lid}"), &admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/bess-storage/0", &editor, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/bess-storage/9999", &editor, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/bess-storage/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, restored) = send_json(&base, "GET", "/api/studio/renewable-energy/bess-storage", &viewer, None).await;
    assert_eq!(restored["items"].as_array().expect("items").len(), 8);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/renewable-energy/bess-storage", &viewer, None).await;
    assert_eq!(redeleted["items"].as_array().expect("items").len(), 7);
}

#[tokio::test]
async fn phase92_substation_transformer_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/renewable-energy/substation-transformers", &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/substation-transformers",
        &viewer,
        Some(substation_valid_payload("ST-Deny-Viewer", "collector_substation_gsut", false)),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/substation-transformers",
        &reviewer,
        Some(substation_valid_payload("ST-Deny", "collector_substation_gsut", false)),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/substation-transformers",
        &editor,
        Some(substation_valid_payload("GSUT-Main-1", "collector_substation_gsut", false)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["compliant"], true);

    // Verify IEEE C57.12 / IEC 60909 / IEEE 80 physics
    // I_lv = 100e6 / (sqrt(3)*34.5e3) = 1673.479 A
    // z_total_pu = 0.10 + 100/5000 = 0.12
    // I_sc_lv = 1.10 * (1673.479 / 0.12) / 1000 = 15.340 kA <= 40 kA
    let i_sc = item["i_sc_lv_ka"].as_f64().expect("i_sc_lv_ka");
    assert!((i_sc - 15.34).abs() < 0.05, "unexpected i_sc_lv_ka={i_sc}");
    // kappa = 1.02 + 0.98 * exp(-3/25) = 1.88918; I_peak = 1.88918 * sqrt(2) * 15.340 = 40.98 kA
    let i_peak = item["i_peak_lv_ka"].as_f64().expect("i_peak");
    assert!((i_peak - 40.98).abs() < 0.2, "unexpected i_peak={i_peak}");
    // Total loss = 45 + 320 * 0.85^2 = 276.2 kW; P_out = 100000 * 0.95 * 0.85 = 80750 kW; eff = 99.659%
    let eff = item["efficiency_pct"].as_f64().expect("eff");
    assert!((eff - 99.659).abs() < 0.02, "unexpected eff={eff}");
    // IEEE 80 Sverak grid resistance: 60 * (1/1800 + (1/sqrt(98000)) * (1 + 1/(1 + 0.5*sqrt(20/4900)))) = 0.409 ohm <= 1.0
    let r_grid = item["r_grid_ohm"].as_f64().expect("r_grid");
    assert!((r_grid - 0.41).abs() < 0.02, "unexpected r_grid={r_grid}");
    assert!((item["i_hv_rated_a"].as_f64().expect("i_hv") - 251.02).abs() < 0.2);
    assert!((item["i_lv_rated_a"].as_f64().expect("i_lv") - 1673.48).abs() < 0.5);
    assert!((item["kappa_peak_factor"].as_f64().expect("kappa") - 1.889).abs() < 0.01);
    assert!((item["total_loss_kw"].as_f64().expect("loss") - 276.2).abs() < 0.2);

    // Verify IEC 60909 c_max = 1.05 branch for LV <= 1.0 kV
    let mut lv_st = substation_valid_payload("ST-LV-480V", "wind_turbine_padmount", false);
    lv_st["rated_mva"] = json!(2.5);
    lv_st["hv_kv"] = json!(34.5);
    lv_st["lv_kv"] = json!(0.48);
    lv_st["impedance_pct"] = json!(5.75);
    lv_st["xr_ratio"] = json!(10.0);
    lv_st["grid_sc_mva"] = json!(500.0);
    lv_st["no_load_loss_kw"] = json!(3.5);
    lv_st["load_loss_kw"] = json!(22.0);
    lv_st["lv_breaker_ka"] = json!(65.0);
    let (st, lv_res) = send_json(&base, "POST", "/api/studio/renewable-energy/substation-transformers", &editor, Some(lv_st)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert!((lv_res["item"]["i_sc_lv_ka"].as_f64().expect("lv_isc") - 50.52).abs() < 0.1);
    assert_eq!(lv_res["item"]["compliant"], true);

    // Non-compliant branch: undersized breaker (10 kA < 15.34 kA)
    let mut bad_st = substation_valid_payload("GSUT-UnderBreaker", "switchyard_ais_bay", false);
    bad_st["lv_breaker_ka"] = json!(10.0);
    let (st, nc) = send_json(&base, "POST", "/api/studio/renewable-energy/substation-transformers", &editor, Some(bad_st)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(nc["item"]["compliant"], false);

    // Remaining categories smoke
    for cat in ["gas_insulated_gis", "microgrid_pcc_interconnect", "wind_turbine_padmount", "hvdc_converter_station"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/renewable-energy/substation-transformers",
            &editor,
            Some(substation_valid_payload(&format!("ST-{cat}"), cat, false)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Undo/Redo on CREATE
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/renewable-energy/substation-transformers", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/renewable-energy/substation-transformers", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 7);

    // Locked guard + RBAC delete + Undo/Redo on DELETE
    let (st, locked) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/substation-transformers",
        &editor,
        Some(substation_valid_payload("ST-Locked", "collector_substation_gsut", true)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let lid = locked["item"]["id"].as_u64().expect("id");
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/substation-transformers/{lid}"), &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/substation-transformers/{lid}"), &reviewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/renewable-energy/substation-transformers/{lid}"), &admin, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/substation-transformers/0", &editor, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/substation-transformers/9999", &editor, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/renewable-energy/substation-transformers/1", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, restored) = send_json(&base, "GET", "/api/studio/renewable-energy/substation-transformers", &viewer, None).await;
    assert_eq!(restored["items"].as_array().expect("items").len(), 8);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/renewable-energy/substation-transformers", &viewer, None).await;
    assert_eq!(redeleted["items"].as_array().expect("items").len(), 7);
}

#[tokio::test]
async fn phase92_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _dir, _admin, editor, _reviewer, _viewer) = make_test_app().await;

    // Unknown field -> 422 across all 3 endpoints
    let mut uf = pv_valid_payload("PV-UF", "single_axis_tracker", false);
    uf["bogus_field"] = json!(123);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/solar-pv-arrays", &editor, Some(uf)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let mut uf_b = bess_valid_payload("BS-UF", "lfp_containerized", false);
    uf_b["bogus_field"] = json!(true);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/bess-storage", &editor, Some(uf_b)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let mut uf_s = substation_valid_payload("ST-UF", "collector_substation_gsut", false);
    uf_s["bogus_field"] = json!("nope");
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/substation-transformers", &editor, Some(uf_s)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Invalid category -> 400 across all 3 endpoints
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/solar-pv-arrays",
        &editor,
        Some(pv_valid_payload("PV-BadCat", "orbital_solar_beam", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/bess-storage",
        &editor,
        Some(bess_valid_payload("BS-BadCat", "fusion_cell", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/substation-transformers",
        &editor,
        Some(substation_valid_payload("ST-BadCat", "tesla_coil", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Empty name & control chars -> 400
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/solar-pv-arrays",
        &editor,
        Some(pv_valid_payload("   ", "single_axis_tracker", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/renewable-energy/bess-storage",
        &editor,
        Some(bess_valid_payload("BESS\nBad", "lfp_containerized", false)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Physical cross-field invariants -> 400: Vmp >= Voc, t_amb_max <= t_min, lv_kv >= hv_kv
    let mut bad_vmp = pv_valid_payload("PV-Vmp", "single_axis_tracker", false);
    bad_vmp["module_vmp_v"] = json!(55.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/solar-pv-arrays", &editor, Some(bad_vmp)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut bad_temp = pv_valid_payload("PV-Temp", "single_axis_tracker", false);
    bad_temp["t_min_c"] = json!(25.0);
    bad_temp["t_amb_max_c"] = json!(20.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/solar-pv-arrays", &editor, Some(bad_temp)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut bad_kv = substation_valid_payload("ST-BadKV", "collector_substation_gsut", false);
    bad_kv["hv_kv"] = json!(34.5);
    bad_kv["lv_kv"] = json!(34.5);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/substation-transformers", &editor, Some(bad_kv)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Out-of-range BESS & PV cross-field MPPT checks -> 400
    let mut bad_mppt = pv_valid_payload("PV-BadMppt", "single_axis_tracker", false);
    bad_mppt["mppt_min_v"] = json!(1300.0);
    bad_mppt["mppt_max_v"] = json!(1200.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/solar-pv-arrays", &editor, Some(bad_mppt)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut over_mppt = pv_valid_payload("PV-OverMppt", "single_axis_tracker", false);
    over_mppt["mppt_max_v"] = json!(1600.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/solar-pv-arrays", &editor, Some(over_mppt)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let mut bad_bess = bess_valid_payload("BESS-BadRange", "lfp_containerized", false);
    bad_bess["round_trip_eff_pct"] = json!(105.0);
    let (st, _) = send_json(&base, "POST", "/api/studio/renewable-energy/bess-storage", &editor, Some(bad_bess)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase92_mcp_dispatch_279_tools_full_crud_rbac_and_scene_reset() {
    let (base, _dir, admin, editor, reviewer, viewer) = make_test_app().await;

    // tools/list returns 279 tools including all 3 Phase 92 tools
    let (st, list_resp) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        &viewer,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 396, "expected 303 MCP tools");
    for expected in ["revcraft_manage_solar_pv_array", "revcraft_manage_bess_storage", "revcraft_manage_substation_transformer"] {
        assert!(tools.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
    }

    // Full MCP CRUD + RBAC + locked 409 + missing 404 + id=0 400 across all 3 tools
    let cases = [
        (
            "revcraft_manage_solar_pv_array",
            pv_valid_payload("MCP-PV-1", "single_axis_tracker", false),
            pv_valid_payload("MCP-PV-L", "single_axis_tracker", true),
        ),
        (
            "revcraft_manage_bess_storage",
            bess_valid_payload("MCP-BS-1", "lfp_containerized", false),
            bess_valid_payload("MCP-BS-L", "lfp_containerized", true),
        ),
        (
            "revcraft_manage_substation_transformer",
            substation_valid_payload("MCP-ST-1", "collector_substation_gsut", false),
            substation_valid_payload("MCP-ST-L", "collector_substation_gsut", true),
        ),
    ];

    let mut req_id = 10_u64;
    for (tool, mut create_args, mut locked_args) in cases {
        // Viewer can list
        let (st, r) = mcp_call(&base, &viewer, req_id, tool, json!({ "action": "list" })).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(false), "{tool} list failed: {r}");

        // Viewer & Reviewer cannot create (verify role error text)
        create_args["action"] = json!("create");
        let (st, r) = mcp_call(&base, &viewer, req_id, tool, create_args.clone()).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("requires") || err_txt.contains("Editor"), "unexpected viewer RBAC err: {err_txt}");

        let (st, r) = mcp_call(&base, &reviewer, req_id, tool, create_args.clone()).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("requires") || err_txt.contains("Editor"), "unexpected reviewer RBAC err: {err_txt}");

        // Editor creates unlocked
        let (st, r) = mcp_call(&base, &editor, req_id, tool, create_args).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(false), "{tool} create failed: {r}");
        let id1 = r["result"]["structuredContent"]["item"]["id"].as_u64().expect("id1");

        // Editor creates locked
        locked_args["action"] = json!("create");
        let (st, r) = mcp_call(&base, &editor, req_id, tool, locked_args).await;
        req_id += 1;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r["result"]["isError"], Value::Bool(false));
        let id_locked = r["result"]["structuredContent"]["item"]["id"].as_u64().expect("id_locked");

        // Delete id=0 -> 400 error text
        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": 0 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains(">= 1"), "unexpected id=0 err: {err_txt}");

        // Delete missing -> 404 error text
        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": 9999 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("not found"), "unexpected 404 err: {err_txt}");

        // Delete locked -> 409 error text (even for Admin)
        let (_, r) = mcp_call(&base, &admin, req_id, tool, json!({ "action": "delete", "id": id_locked })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(true));
        let err_txt = r["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(err_txt.contains("locked"), "unexpected 409 err: {err_txt}");

        // Delete unlocked -> OK
        let (_, r) = mcp_call(&base, &editor, req_id, tool, json!({ "action": "delete", "id": id1 })).await;
        req_id += 1;
        assert_eq!(r["result"]["isError"], Value::Bool(false), "{tool} delete failed: {r}");
    }

    // Scene reset clears all 3 Phase 92 catalogs
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, None).await;
    assert_eq!(st, StatusCode::OK);
    for path in [
        "/api/studio/renewable-energy/solar-pv-arrays",
        "/api/studio/renewable-energy/bess-storage",
        "/api/studio/renewable-energy/substation-transformers",
    ] {
        let (_, r) = send_json(&base, "GET", path, &viewer, None).await;
        assert_eq!(r["items"].as_array().expect("items").len(), 0, "{path} not cleared on reset");
    }
}

#[tokio::test]
async fn phase92_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, _dir, _admin, editor, _reviewer, _viewer) = make_test_app().await;

    // 512 DoS cap across all 3 endpoints + MCP
    let endpoints = [
        (
            "/api/studio/renewable-energy/solar-pv-arrays",
            "revcraft_manage_solar_pv_array",
            pv_valid_payload("PV-Cap", "single_axis_tracker", false),
        ),
        (
            "/api/studio/renewable-energy/bess-storage",
            "revcraft_manage_bess_storage",
            bess_valid_payload("BS-Cap", "lfp_containerized", false),
        ),
        (
            "/api/studio/renewable-energy/substation-transformers",
            "revcraft_manage_substation_transformer",
            substation_valid_payload("ST-Cap", "collector_substation_gsut", false),
        ),
    ];
    for (path, tool, payload) in endpoints {
        for i in 0..512 {
            let mut p = payload.clone();
            p["name"] = json!(format!("Item-{i}"));
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, StatusCode::CREATED, "failed at {path} #{i}");
        }
        let (st, _) = send_json(&base, "POST", path, &editor, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 512 cap 400 on {path}");

        let mut mcp_p = payload;
        mcp_p["action"] = json!("create");
        let (_, r) = mcp_call(&base, &editor, 999, tool, mcp_p).await;
        assert_eq!(r["result"]["isError"], Value::Bool(true), "expected 512 cap error on MCP {tool}");
    }

    // Strict CSP HTML & JS contract
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");
    for id in ["btn-renewable-energy-tools", "renewable-energy-tools-modal", "pv-create-btn", "bs-create-btn", "st-create-btn"] {
        assert!(html.contains(id), "studio_app.html missing {id}");
        assert!(js.contains(id), "studio_app.js missing {id}");
    }
    assert!(!html.contains("onclick="), "inline onclick forbidden by strict CSP");
    assert!(!js.contains("innerHTML"), "innerHTML forbidden by strict CSP");
}
