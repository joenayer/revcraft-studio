//! Phase 91 RED -> GREEN TDD: Water, Wastewater & Desalination Treatment Plant Systems Suite
//! (273 -> 276 MCP tools: WC #274 Rapid-Mix Flocculation, Circular Clarifier & Dual-Media Filter,
//! WW #275 Activated Sludge Bioreactor, Diffused Aeration & Clarifier SVI,
//! RO #276 Reverse Osmosis Desalination Membrane Train, Energy Recovery & Brine Outfall).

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase91.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase91-water-wastewater-desal-tdd-secret32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("water-eng", 3600, now, None).expect("editor");
    let reviewer_tok = auth.issue_jwt("water-rev", 3600, now, None).expect("reviewer");
    let viewer_tok = auth.issue_jwt("water-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "water-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "water-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "water-viewer", Role::Viewer, now)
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

#[tokio::test]
async fn phase91_water_clarifier_filtration_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin_tok, editor_tok, reviewer_tok, viewer_tok) = make_test_app().await;
    let path = "/api/studio/water-treatment/clarifier-filtration";

    let (st, list) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["items"].as_array().expect("items").len(), 0);

    // Valid Ten States Standards circular clarifier: 24,000 m3/day = 1000 m3/h, area 800 m2 -> SOR = 1.25 m/h <= 2.0
    // Depth 4.0 m -> V = 3200 m3 -> HRT = 3.2 h >= 2.0; Weir 120 m -> WOR = 200 m3/m/d <= 250
    // Floc time 30 min -> V_floc = 500 m3, P = 1.0 kW -> G ~ 44.68 s^-1, G*t ~ 80,432
    let valid_wc = json!({
        "label": "WC-Primary-Clarifier-1",
        "category": "circular_clarifier",
        "design_flow_m3_day": 24000.0,
        "surface_area_m2": 800.0,
        "basin_depth_m": 4.0,
        "weir_length_m": 120.0,
        "water_temp_c": 20.0,
        "floc_power_kw": 1.0,
        "floc_time_min": 30.0,
        "filter_media_depth_m": 0.9,
        "media_effective_size_mm": 0.85,
        "media_porosity": 0.45,
        "locked": true
    });

    let (st, _) = send_json(&base, "POST", path, &viewer_tok, Some(valid_wc.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "POST", path, &reviewer_tok, Some(valid_wc.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = send_json(&base, "POST", path, &editor_tok, Some(valid_wc)).await;
    assert_eq!(st, StatusCode::CREATED);
    let item = &created["item"];
    let id1 = item["id"].as_u64().expect("id");
    assert_eq!(item["compliant"], json!(true));
    let sor = item["surface_overflow_rate_m_h"].as_f64().expect("sor");
    assert!((sor - 1.25).abs() < 0.01, "expected SOR 1.25, got {sor}");
    let hrt = item["hrt_hr"].as_f64().expect("hrt");
    assert!((hrt - 3.2).abs() < 0.01, "expected HRT 3.2, got {hrt}");
    let wor = item["weir_overflow_rate_m3_m_day"].as_f64().expect("wor");
    assert!((wor - 200.0).abs() < 0.1, "expected WOR 200, got {wor}");
    let g_val = item["camp_stein_g_s_inv"].as_f64().expect("g");
    assert!((44.0..=45.5).contains(&g_val), "expected G ~44.68 s^-1, got {g_val}");
    let headloss = item["clean_bed_headloss_m"].as_f64().expect("hl");
    assert!(headloss > 0.005 && headloss < 0.05, "expected Ergun headloss ~0.01-0.02 m, got {headloss}");

    // Locked DELETE -> 409 for both Editor and Admin; 403 for Viewer and Reviewer
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &viewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &reviewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Remaining WC categories: rectangular_sedimentation, daf_clarifier, gac_contactor (compliant) + dual_media_filter (overloaded non-compliant)
    for (label, cat, area, depth, weir, ebct_ok) in [
        ("WC-Rect-Sed", "rectangular_sedimentation", 800.0, 4.0, 120.0, true),
        ("WC-DAF-1", "daf_clarifier", 100.0, 3.0, 80.0, true),
        ("WC-GAC-1", "gac_contactor", 100.0, 3.0, 80.0, true),
    ] {
        let mut req = json!({
            "label": label,
            "category": cat,
            "design_flow_m3_day": 24000.0,
            "surface_area_m2": area,
            "basin_depth_m": depth,
            "weir_length_m": weir,
            "water_temp_c": 20.0,
            "floc_power_kw": 1.0,
            "floc_time_min": 30.0,
            "filter_media_depth_m": 1.8,
            "media_effective_size_mm": 0.95,
            "media_porosity": 0.48,
            "locked": false
        });
        if cat == "daf_clarifier" {
            req["floc_time_min"] = json!(15.0);
        }
        let (st, c) = send_json(&base, "POST", path, &editor_tok, Some(req)).await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(c["item"]["compliant"], json!(ebct_ok), "category {cat} compliance: {}", c["item"]["compliance_notes"]);
    }

    // Admin creates unlocked overloaded dual_media_filter (SOR = 20.0 m/h > 12.2 m/h -> non-compliant)
    let overloaded_filter = json!({
        "label": "WC-Overloaded-Filter",
        "category": "dual_media_filter",
        "design_flow_m3_day": 24000.0,
        "surface_area_m2": 50.0,
        "basin_depth_m": 3.0,
        "weir_length_m": 60.0,
        "water_temp_c": 10.0,
        "floc_power_kw": 0.5,
        "floc_time_min": 20.0,
        "filter_media_depth_m": 1.2,
        "media_effective_size_mm": 0.55,
        "media_porosity": 0.42,
        "locked": false
    });
    let (st, created2) = send_json(&base, "POST", path, &admin_tok, Some(overloaded_filter)).await;
    assert_eq!(st, StatusCode::CREATED);
    let id2 = created2["item"]["id"].as_u64().expect("id2");
    assert_eq!(created2["item"]["compliant"], json!(false));

    // Undo / Redo on CREATE
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_undo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(list_after_undo["items"].as_array().expect("items").len(), 4);

    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_redo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(list_after_redo["items"].as_array().expect("items").len(), 5);

    // DELETE + Undo/Redo on DELETE + 404
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id2}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del_undo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_del_undo["items"].as_array().expect("items").len(), 5);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del_redo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_del_redo["items"].as_array().expect("items").len(), 4);

    let (st, _) = send_json(&base, "DELETE", &format!("{path}/999999"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn phase91_wastewater_bioreactor_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin_tok, editor_tok, reviewer_tok, viewer_tok) = make_test_app().await;
    let path = "/api/studio/water-treatment/wastewater-bioreactor";

    let (st, init_list) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_list["items"].as_array().expect("items").len(), 0);

    let valid_ww = json!({
        "label": "WW-BNR-Train-A",
        "category": "bnr_a2o",
        "design_flow_m3_day": 20000.0,
        "influent_bod5_mg_l": 240.0,
        "effluent_bod5_mg_l": 10.0,
        "influent_nh4_n_mg_l": 35.0,
        "effluent_nh4_n_mg_l": 1.5,
        "reactor_volume_m3": 8000.0,
        "mlss_mg_l": 3500.0,
        "mlvss_fraction": 0.78,
        "srt_days": 14.0,
        "diffuser_submergence_m": 5.5,
        "alpha_factor": 0.55,
        "fouling_factor": 0.85,
        "clarifier_area_m2": 1200.0,
        "ras_ratio": 0.75,
        "locked": true
    });

    let (st, _) = send_json(&base, "POST", path, &viewer_tok, Some(valid_ww.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "POST", path, &reviewer_tok, Some(valid_ww.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created) = send_json(&base, "POST", path, &editor_tok, Some(valid_ww)).await;
    assert_eq!(st, StatusCode::CREATED);
    let item = &created["item"];
    let id1 = item["id"].as_u64().expect("id");
    assert_eq!(item["compliant"], json!(true));
    let fm = item["fm_ratio_day_inv"].as_f64().expect("fm");
    assert!((fm - 0.2198).abs() < 0.005, "expected F/M ~0.220, got {fm}");
    let aor = item["aor_kg_o2_day"].as_f64().expect("aor");
    assert!((7600.0..=8000.0).contains(&aor), "expected AOR ~7805 kg/d, got {aor}");
    let sotr = item["sotr_kg_o2_day"].as_f64().expect("sotr");
    assert!((20000.0..=23000.0).contains(&sotr), "expected SOTR ~21,600 kg/d, got {sotr}");
    // STP airflow (1.292 kg/Nm3, 0.299744 kg O2/Nm3)
    let airflow = item["airflow_nm3_min"].as_f64().expect("airflow");
    assert!((130.0..=150.0).contains(&airflow), "expected STP airflow ~140 Nm3/min, got {airflow}");
    let blower_kw = item["blower_power_kw"].as_f64().expect("kw");
    assert!((175.0..=190.0).contains(&blower_kw), "expected blower ~181 kW, got {blower_kw}");
    let slr = item["clarifier_slr_kg_m2_day"].as_f64().expect("slr");
    assert!((slr - 102.08).abs() < 0.5, "expected SLR ~102.08, got {slr}");

    // Locked DELETE -> 409 for Editor & Admin; 403 for Viewer & Reviewer
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &viewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &reviewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Cover remaining WW categories: conventional_activated_sludge, mbr_bioreactor, sbr_reactor, oxidation_ditch + non-compliant
    for (label, cat, vol, mlss, srt, clar_area, expected_ok) in [
        ("WW-CAS-1", "conventional_activated_sludge", 5000.0, 3000.0, 6.0, 1200.0, true),
        ("WW-MBR-1", "mbr_bioreactor", 2500.0, 10000.0, 18.0, 300.0, true),
        ("WW-SBR-1", "sbr_reactor", 8000.0, 3500.0, 12.0, 1200.0, true),
        ("WW-OxDitch-1", "oxidation_ditch", 16000.0, 4000.0, 20.0, 1400.0, true),
        ("WW-NonCompliant-CAS", "conventional_activated_sludge", 1500.0, 3000.0, 2.0, 300.0, false),
    ] {
        let req = json!({
            "label": label,
            "category": cat,
            "design_flow_m3_day": 20000.0,
            "influent_bod5_mg_l": 240.0,
            "effluent_bod5_mg_l": 10.0,
            "influent_nh4_n_mg_l": 35.0,
            "effluent_nh4_n_mg_l": 1.5,
            "reactor_volume_m3": vol,
            "mlss_mg_l": mlss,
            "mlvss_fraction": 0.78,
            "srt_days": srt,
            "diffuser_submergence_m": 5.0,
            "alpha_factor": 0.55,
            "fouling_factor": 0.85,
            "clarifier_area_m2": clar_area,
            "ras_ratio": 0.75,
            "locked": false
        });
        let (st, c) = send_json(&base, "POST", path, &admin_tok, Some(req)).await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(c["item"]["compliant"], json!(expected_ok), "category {cat} compliance: {}", c["item"]["compliance_notes"]);
    }

    let (_, list_all) = send_json(&base, "GET", path, &viewer_tok, None).await;
    let items = list_all["items"].as_array().expect("items");
    assert_eq!(items.len(), 6);
    let last_id = items.last().expect("last")["id"].as_u64().expect("id");

    // Undo / Redo verified via GET
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_undo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_undo["items"].as_array().expect("items").len(), 5);

    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_redo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_redo["items"].as_array().expect("items").len(), 6);

    // DELETE + Undo/Redo on DELETE + 404
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{last_id}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del_undo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_del_undo["items"].as_array().expect("items").len(), 6);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del_redo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_del_redo["items"].as_array().expect("items").len(), 5);

    let (st, _) = send_json(&base, "DELETE", &format!("{path}/999999"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn phase91_desalination_ro_train_crud_physics_undo_redo_rbac_and_lock() {
    let (base, _dir, admin_tok, editor_tok, reviewer_tok, viewer_tok) = make_test_app().await;
    let path = "/api/studio/water-treatment/desalination-ro";

    let (st, init_list) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_list["items"].as_array().expect("items").len(), 0);

    let swro_px = json!({
        "label": "RO-SWRO-Train-1-PX",
        "category": "swro_single_pass",
        "permeate_flow_m3_day": 25000.0,
        "feed_tds_mg_l": 35000.0,
        "recovery_pct": 45.0,
        "water_temp_c": 22.0,
        "target_flux_lmh": 14.0,
        "elements_per_vessel": 7,
        "salt_rejection_pct": 99.6,
        "erd_type": "isobaric_px",
        "high_pressure_pump_eff": 0.85,
        "locked": true
    });

    let (st, _) = send_json(&base, "POST", path, &viewer_tok, Some(swro_px.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "POST", path, &reviewer_tok, Some(swro_px.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, created_px) = send_json(&base, "POST", path, &editor_tok, Some(swro_px)).await;
    assert_eq!(st, StatusCode::CREATED);
    let item_px = &created_px["item"];
    let id1 = item_px["id"].as_u64().expect("id1");
    assert_eq!(item_px["compliant"], json!(true));
    let p_feed = item_px["feed_pressure_bar"].as_f64().expect("p_feed");
    // Log-mean pi_avg + ndp + 0.5*array_dp -> ~48-54 bar
    assert!((46.0..=56.0).contains(&p_feed), "expected SWRO feed pressure ~50 bar, got {p_feed}");
    let sec_px = item_px["sec_kwh_m3"].as_f64().expect("sec_px");
    assert!((1.7..=2.4).contains(&sec_px), "expected SWRO PX SEC ~1.8-2.2 kWh/m3, got {sec_px}");
    let brine_tds = item_px["brine_tds_mg_l"].as_f64().expect("brine_tds");
    assert!((63000.0..=64000.0).contains(&brine_tds), "expected brine TDS ~63,480 mg/L, got {brine_tds}");
    let elems_1pass = item_px["element_count"].as_u64().expect("elems");
    assert!(elems_1pass > 1900 && elems_1pass < 2100);
    assert!(item_px["vessel_count"].as_u64().expect("vessels") > 270);

    // ERD ordering: isobaric_px < pelton_turbine < none
    let swro_pelton = json!({
        "label": "RO-SWRO-Train-2-Pelton",
        "category": "swro_single_pass",
        "permeate_flow_m3_day": 25000.0,
        "feed_tds_mg_l": 35000.0,
        "recovery_pct": 45.0,
        "water_temp_c": 22.0,
        "target_flux_lmh": 14.0,
        "elements_per_vessel": 7,
        "salt_rejection_pct": 99.6,
        "erd_type": "pelton_turbine",
        "high_pressure_pump_eff": 0.85,
        "locked": false
    });
    let (st, created_pelton) = send_json(&base, "POST", path, &admin_tok, Some(swro_pelton)).await;
    assert_eq!(st, StatusCode::CREATED);
    let sec_pelton = created_pelton["item"]["sec_kwh_m3"].as_f64().expect("sec_pelton");
    let id2 = created_pelton["item"]["id"].as_u64().expect("id2");

    let swro_none = json!({
        "label": "RO-SWRO-Train-3-None",
        "category": "swro_single_pass",
        "permeate_flow_m3_day": 25000.0,
        "feed_tds_mg_l": 35000.0,
        "recovery_pct": 45.0,
        "water_temp_c": 22.0,
        "target_flux_lmh": 14.0,
        "elements_per_vessel": 7,
        "salt_rejection_pct": 99.6,
        "erd_type": "none",
        "high_pressure_pump_eff": 0.85,
        "locked": false
    });
    let (st, created_none) = send_json(&base, "POST", path, &admin_tok, Some(swro_none)).await;
    assert_eq!(st, StatusCode::CREATED);
    let sec_none = created_none["item"]["sec_kwh_m3"].as_f64().expect("sec_none");
    assert!(
        sec_px < sec_pelton && sec_pelton < sec_none,
        "expected SEC ordering PX ({sec_px}) < Pelton ({sec_pelton}) < None ({sec_none})"
    );

    // 2-pass SWRO must model Pass 2 polish: much lower permeate TDS (<30 mg/L), more elements & higher SEC than 1-pass
    let swro_2pass = json!({
        "label": "RO-SWRO-TwoPass",
        "category": "swro_two_pass",
        "permeate_flow_m3_day": 25000.0,
        "feed_tds_mg_l": 35000.0,
        "recovery_pct": 45.0,
        "water_temp_c": 22.0,
        "target_flux_lmh": 14.0,
        "elements_per_vessel": 7,
        "salt_rejection_pct": 99.5,
        "erd_type": "isobaric_px",
        "high_pressure_pump_eff": 0.85,
        "locked": false
    });
    let (st, c2p) = send_json(&base, "POST", path, &admin_tok, Some(swro_2pass)).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(c2p["item"]["compliant"], json!(true));
    let cp_2pass = c2p["item"]["permeate_tds_mg_l"].as_f64().expect("cp2");
    assert!(cp_2pass < 20.0, "expected 2-pass permeate TDS <20 mg/L, got {cp_2pass}");
    assert!(c2p["item"]["element_count"].as_u64().expect("elems2") > elems_1pass);
    assert!(c2p["item"]["sec_kwh_m3"].as_f64().expect("sec2") > sec_px);

    // Cover remaining RO categories: bwro_brackish, ro_water_reuse, zld_brine_concentrator (compliant + non-compliant)
    for (label, cat, tds, rec, flux, expected_ok) in [
        ("RO-BWRO-1", "bwro_brackish", 3500.0, 80.0, 20.0, true),
        ("RO-Reuse-1", "ro_water_reuse", 1200.0, 82.0, 19.0, true),
        ("RO-ZLD-OK", "zld_brine_concentrator", 45000.0, 60.0, 12.0, true),
        ("RO-ZLD-NonCompliant", "zld_brine_concentrator", 55000.0, 90.0, 20.0, false),
    ] {
        let req = json!({
            "label": label,
            "category": cat,
            "permeate_flow_m3_day": 10000.0,
            "feed_tds_mg_l": tds,
            "recovery_pct": rec,
            "water_temp_c": 22.0,
            "target_flux_lmh": flux,
            "elements_per_vessel": 7,
            "salt_rejection_pct": 99.5,
            "erd_type": "isobaric_px",
            "high_pressure_pump_eff": 0.85,
            "locked": false
        });
        let (st, c) = send_json(&base, "POST", path, &admin_tok, Some(req)).await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(c["item"]["compliant"], json!(expected_ok), "RO {cat} compliance: {}", c["item"]["compliance_notes"]);
    }

    // Locked DELETE -> 409 for Editor & Admin; 403 for Viewer & Reviewer
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &viewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id1}"), &reviewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Undo / Redo verified via GET (8 total items -> 7 -> 8)
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_undo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_undo["items"].as_array().expect("items").len(), 7);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_redo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_redo["items"].as_array().expect("items").len(), 8);

    // DELETE + Undo/Redo on DELETE + 404
    let (st, _) = send_json(&base, "DELETE", &format!("{path}/{id2}"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del_undo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_del_undo["items"].as_array().expect("items").len(), 8);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &admin_tok, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, after_del_redo) = send_json(&base, "GET", path, &viewer_tok, None).await;
    assert_eq!(after_del_redo["items"].as_array().expect("items").len(), 7);

    let (st, _) = send_json(&base, "DELETE", &format!("{path}/999999"), &admin_tok, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn phase91_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _dir, _admin_tok, editor_tok, _reviewer_tok, _viewer_tok) = make_test_app().await;
    let over_120 = "A".repeat(121);

    let wc_base = "/api/studio/water-treatment/clarifier-filtration";
    let bad_wc_400 = vec![
        json!({"label":"","category":"circular_clarifier","design_flow_m3_day":1000.0,"surface_area_m2":50.0,"basin_depth_m":3.0,"weir_length_m":20.0,"water_temp_c":20.0,"floc_power_kw":0.5,"floc_time_min":20.0,"filter_media_depth_m":0.9,"media_effective_size_mm":0.8,"media_porosity":0.45,"locked":false}),
        json!({"label":over_120,"category":"circular_clarifier","design_flow_m3_day":1000.0,"surface_area_m2":50.0,"basin_depth_m":3.0,"weir_length_m":20.0,"water_temp_c":20.0,"floc_power_kw":0.5,"floc_time_min":20.0,"filter_media_depth_m":0.9,"media_effective_size_mm":0.8,"media_porosity":0.45,"locked":false}),
        json!({"label":"WC\nCtrl","category":"circular_clarifier","design_flow_m3_day":1000.0,"surface_area_m2":50.0,"basin_depth_m":3.0,"weir_length_m":20.0,"water_temp_c":20.0,"floc_power_kw":0.5,"floc_time_min":20.0,"filter_media_depth_m":0.9,"media_effective_size_mm":0.8,"media_porosity":0.45,"locked":false}),
        json!({"label":"WC-Bad-Cat","category":"invalid_cat","design_flow_m3_day":1000.0,"surface_area_m2":50.0,"basin_depth_m":3.0,"weir_length_m":20.0,"water_temp_c":20.0,"floc_power_kw":0.5,"floc_time_min":20.0,"filter_media_depth_m":0.9,"media_effective_size_mm":0.8,"media_porosity":0.45,"locked":false}),
        json!({"label":"WC-Bad-Porosity","category":"circular_clarifier","design_flow_m3_day":1000.0,"surface_area_m2":50.0,"basin_depth_m":3.0,"weir_length_m":20.0,"water_temp_c":20.0,"floc_power_kw":0.5,"floc_time_min":20.0,"filter_media_depth_m":0.9,"media_effective_size_mm":0.8,"media_porosity":0.90,"locked":false}),
    ];
    for payload in bad_wc_400 {
        let (st, _) = send_json(&base, "POST", wc_base, &editor_tok, Some(payload)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for invalid WC payload");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        wc_base,
        &editor_tok,
        Some(json!({"label":"WC-Unknown","category":"circular_clarifier","design_flow_m3_day":1000.0,"surface_area_m2":50.0,"basin_depth_m":3.0,"weir_length_m":20.0,"water_temp_c":20.0,"floc_power_kw":0.5,"floc_time_min":20.0,"filter_media_depth_m":0.9,"media_effective_size_mm":0.8,"media_porosity":0.45,"locked":false,"bogus":1})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let ww_base = "/api/studio/water-treatment/wastewater-bioreactor";
    let bad_ww_400 = vec![
        json!({"label":"","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":over_120,"category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":"WW\tCtrl","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":"WW-Eq-BOD","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":80.0,"effluent_bod5_mg_l":80.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":"WW-Bad-BOD","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":80.0,"effluent_bod5_mg_l":90.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":"WW-Bad-NH4","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":20.0,"effluent_nh4_n_mg_l":25.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":"WW-Bad-MLSS","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
        json!({"label":"WW-Bad-Cat","category":"bad_reactor","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false}),
    ];
    for payload in bad_ww_400 {
        let (st, _) = send_json(&base, "POST", ww_base, &editor_tok, Some(payload)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for invalid WW payload");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        ww_base,
        &editor_tok,
        Some(json!({"label":"WW-Unknown","category":"bnr_a2o","design_flow_m3_day":10000.0,"influent_bod5_mg_l":200.0,"effluent_bod5_mg_l":10.0,"influent_nh4_n_mg_l":30.0,"effluent_nh4_n_mg_l":2.0,"reactor_volume_m3":4000.0,"mlss_mg_l":3500.0,"mlvss_fraction":0.75,"srt_days":12.0,"diffuser_submergence_m":5.0,"alpha_factor":0.55,"fouling_factor":0.85,"clarifier_area_m2":600.0,"ras_ratio":0.75,"locked":false,"bogus":1})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let ro_base = "/api/studio/water-treatment/desalination-ro";
    let bad_ro_400 = vec![
        json!({"label":"","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":over_120,"category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":"RO\rCtrl","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":"RO-Bad-Cat","category":"bad_ro_cat","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":"RO-Bad-ERD","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"turbo_magic","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":"RO-Low-Elems","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":3,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":"RO-High-Elems","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":12,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
        json!({"label":"RO-Bad-Rec","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":99.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false}),
    ];
    for payload in bad_ro_400 {
        let (st, _) = send_json(&base, "POST", ro_base, &editor_tok, Some(payload)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for invalid RO payload");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        ro_base,
        &editor_tok,
        Some(json!({"label":"RO-Unknown","category":"swro_single_pass","permeate_flow_m3_day":10000.0,"feed_tds_mg_l":35000.0,"recovery_pct":45.0,"water_temp_c":22.0,"target_flux_lmh":14.0,"elements_per_vessel":7,"salt_rejection_pct":99.5,"erd_type":"isobaric_px","high_pressure_pump_eff":0.85,"locked":false,"extra":true})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase91_mcp_dispatch_276_tools_full_crud_rbac_and_scene_reset() {
    let (base, _dir, admin_tok, editor_tok, reviewer_tok, viewer_tok) = make_test_app().await;

    let (st, resp) =
        send_json(&base, "POST", "/api/studio/mcp", &viewer_tok, Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}})))
            .await;
    assert_eq!(st, StatusCode::OK);
    let tools = resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 375, "expected 303 MCP tools in Phase 91");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_water_clarifier_filtration"));
    assert!(names.contains(&"revcraft_manage_wastewater_aeration_bioreactor"));
    assert!(names.contains(&"revcraft_manage_desalination_ro_train"));

    let wc_create_unlocked = json!({
        "action": "create", "label": "MCP-WC-1", "category": "circular_clarifier",
        "design_flow_m3_day": 12000.0, "surface_area_m2": 400.0, "basin_depth_m": 3.5,
        "weir_length_m": 80.0, "water_temp_c": 18.0, "floc_power_kw": 0.6, "floc_time_min": 25.0,
        "filter_media_depth_m": 0.9, "media_effective_size_mm": 0.85, "media_porosity": 0.45, "locked": false
    });
    let mut wc_create_locked = wc_create_unlocked.clone();
    wc_create_locked["label"] = json!("MCP-WC-Locked");
    wc_create_locked["locked"] = json!(true);

    let ww_create_unlocked = json!({
        "action": "create", "label": "MCP-WW-1", "category": "bnr_a2o",
        "design_flow_m3_day": 20000.0, "influent_bod5_mg_l": 240.0, "effluent_bod5_mg_l": 10.0,
        "influent_nh4_n_mg_l": 35.0, "effluent_nh4_n_mg_l": 1.5, "reactor_volume_m3": 8000.0,
        "mlss_mg_l": 3500.0, "mlvss_fraction": 0.78, "srt_days": 14.0, "diffuser_submergence_m": 5.5,
        "alpha_factor": 0.55, "fouling_factor": 0.85, "clarifier_area_m2": 1200.0, "ras_ratio": 0.75, "locked": false
    });
    let mut ww_create_locked = ww_create_unlocked.clone();
    ww_create_locked["label"] = json!("MCP-WW-Locked");
    ww_create_locked["locked"] = json!(true);

    let ro_create_unlocked = json!({
        "action": "create", "label": "MCP-RO-1", "category": "swro_single_pass",
        "permeate_flow_m3_day": 25000.0, "feed_tds_mg_l": 35000.0, "recovery_pct": 45.0,
        "water_temp_c": 22.0, "target_flux_lmh": 14.0, "elements_per_vessel": 7,
        "salt_rejection_pct": 99.6, "erd_type": "isobaric_px", "high_pressure_pump_eff": 0.85, "locked": false
    });
    let mut ro_create_locked = ro_create_unlocked.clone();
    ro_create_locked["label"] = json!("MCP-RO-Locked");
    ro_create_locked["locked"] = json!(true);

    for (idx, (tool_name, unlocked_args, locked_args)) in [
        ("revcraft_manage_water_clarifier_filtration", wc_create_unlocked, wc_create_locked),
        ("revcraft_manage_wastewater_aeration_bioreactor", ww_create_unlocked, ww_create_locked),
        ("revcraft_manage_desalination_ro_train", ro_create_unlocked, ro_create_locked),
    ]
    .into_iter()
    .enumerate()
    {
        let base_id = (idx as u64 + 1) * 100;
        // Viewer list -> OK
        let (st, r) = mcp_call(&base, &viewer_tok, base_id + 1, tool_name, json!({"action": "list"})).await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(r["result"]["isError"], json!(true), "viewer list failed for {tool_name}: {r}");

        // Viewer & Reviewer create -> RBAC 403 (isError: true)
        for bad_tok in [&viewer_tok, &reviewer_tok] {
            let (st, r) = mcp_call(&base, bad_tok, base_id + 2, tool_name, unlocked_args.clone()).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], json!(true), "expected RBAC error on create for {tool_name}: {r}");
        }

        // Editor create unlocked -> OK (id=1)
        let (st, r_u) = mcp_call(&base, &editor_tok, base_id + 3, tool_name, unlocked_args).await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(r_u["result"]["isError"], json!(true), "MCP create unlocked failed for {tool_name}: {r_u}");

        // Editor create locked -> OK (id=2)
        let (st, r_l) = mcp_call(&base, &editor_tok, base_id + 4, tool_name, locked_args).await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(r_l["result"]["isError"], json!(true), "MCP create locked failed for {tool_name}: {r_l}");

        // Viewer & Reviewer delete -> RBAC 403 (isError: true)
        for bad_tok in [&viewer_tok, &reviewer_tok] {
            let (st, r) = mcp_call(&base, bad_tok, base_id + 5, tool_name, json!({"action": "delete", "id": 1})).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], json!(true), "expected RBAC error on delete for {tool_name}: {r}");
        }

        // MCP delete id=0 -> 400 (isError: true)
        let (st, r_zero) = mcp_call(&base, &editor_tok, base_id + 6, tool_name, json!({"action": "delete", "id": 0})).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r_zero["result"]["isError"], json!(true), "expected 400 error on id=0 delete for {tool_name}");

        // MCP delete unlocked id=1 -> OK
        let (st, r_del) = mcp_call(&base, &editor_tok, base_id + 7, tool_name, json!({"action": "delete", "id": 1})).await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(r_del["result"]["isError"], json!(true), "MCP delete unlocked failed for {tool_name}: {r_del}");

        // MCP delete locked id=2 -> 409 CONFLICT (isError: true)
        let (st, r_lck) = mcp_call(&base, &editor_tok, base_id + 8, tool_name, json!({"action": "delete", "id": 2})).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r_lck["result"]["isError"], json!(true), "expected 409 error on locked delete for {tool_name}");

        // MCP delete missing id=999 -> 404 NOT_FOUND (isError: true)
        let (st, r_miss) = mcp_call(&base, &editor_tok, base_id + 9, tool_name, json!({"action": "delete", "id": 999})).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r_miss["result"]["isError"], json!(true), "expected 404 error on missing delete for {tool_name}");
    }

    // Scene reset clears all 3 Phase 91 collections (WC, WW, RO)
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    for rest_path in [
        "/api/studio/water-treatment/clarifier-filtration",
        "/api/studio/water-treatment/wastewater-bioreactor",
        "/api/studio/water-treatment/desalination-ro",
    ] {
        let (_, after) = send_json(&base, "GET", rest_path, &viewer_tok, None).await;
        assert_eq!(after["items"].as_array().expect("items").len(), 0, "expected 0 after reset for {rest_path}");
    }
}

#[tokio::test]
async fn phase91_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, _dir, _admin_tok, editor_tok, _reviewer_tok, _viewer_tok) = make_test_app().await;

    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");
    for needle in [
        "id=\"btn-water-treatment-tools\"",
        "id=\"water-treatment-tools-modal\"",
        "id=\"btn-wt-add-wc\"",
        "id=\"btn-wt-add-ww\"",
        "id=\"btn-wt-add-ro\"",
        "id=\"wt-form-err\"",
    ] {
        assert!(html.contains(needle), "studio_app.html missing {needle}");
    }
    assert!(!html.contains("onclick="), "inline onclick forbidden by strict CSP");
    assert!(!js.contains("innerHTML"), "innerHTML forbidden by strict CSP");

    let wc_payload = json!({
        "label": "WC-Cap", "category": "circular_clarifier", "design_flow_m3_day": 12000.0,
        "surface_area_m2": 400.0, "basin_depth_m": 3.5, "weir_length_m": 80.0, "water_temp_c": 20.0,
        "floc_power_kw": 0.5, "floc_time_min": 25.0, "filter_media_depth_m": 0.9,
        "media_effective_size_mm": 0.85, "media_porosity": 0.45, "locked": false
    });
    let ww_payload = json!({
        "label": "WW-Cap", "category": "bnr_a2o", "design_flow_m3_day": 20000.0,
        "influent_bod5_mg_l": 240.0, "effluent_bod5_mg_l": 10.0, "influent_nh4_n_mg_l": 35.0,
        "effluent_nh4_n_mg_l": 1.5, "reactor_volume_m3": 8000.0, "mlss_mg_l": 3500.0,
        "mlvss_fraction": 0.78, "srt_days": 14.0, "diffuser_submergence_m": 5.5,
        "alpha_factor": 0.55, "fouling_factor": 0.85, "clarifier_area_m2": 1200.0,
        "ras_ratio": 0.75, "locked": false
    });
    let ro_payload = json!({
        "label": "RO-Cap", "category": "swro_single_pass", "permeate_flow_m3_day": 25000.0,
        "feed_tds_mg_l": 35000.0, "recovery_pct": 45.0, "water_temp_c": 22.0, "target_flux_lmh": 14.0,
        "elements_per_vessel": 7, "salt_rejection_pct": 99.6, "erd_type": "isobaric_px",
        "high_pressure_pump_eff": 0.85, "locked": false
    });

    for (rest_path, mcp_tool, payload) in [
        ("/api/studio/water-treatment/clarifier-filtration", "revcraft_manage_water_clarifier_filtration", wc_payload),
        ("/api/studio/water-treatment/wastewater-bioreactor", "revcraft_manage_wastewater_aeration_bioreactor", ww_payload),
        ("/api/studio/water-treatment/desalination-ro", "revcraft_manage_desalination_ro_train", ro_payload),
    ] {
        for _ in 0..512 {
            let (st, _) = send_json(&base, "POST", rest_path, &editor_tok, Some(payload.clone())).await;
            assert_eq!(st, StatusCode::CREATED);
        }
        // 513th via REST -> 400 BAD_REQUEST
        let (st, _) = send_json(&base, "POST", rest_path, &editor_tok, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 DoS cap on {rest_path}");

        // 513th via MCP -> isError: true
        let mut mcp_args = payload;
        mcp_args["action"] = json!("create");
        let (st, r_cap) = mcp_call(&base, &editor_tok, 900, mcp_tool, mcp_args).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r_cap["result"]["isError"], json!(true), "expected MCP DoS cap error on {mcp_tool}");
    }
}
