//! Phase 109 TDD: Commercial Natatorium, Competitive Swimming Pool & Aquatic Filtration Systems Suite
//! (327 -> 330 MCP tools):
//! - NH #328: `revcraft_manage_natatorium_dehumidification` (`/api/studio/aquatic-natatorium/dehumidification-units`)
//! - PF #329: `revcraft_manage_pool_filtration_circulation` (`/api/studio/aquatic-natatorium/filtration-loops`)
//! - PH #330: `revcraft_manage_pool_thermal_chemical_balance` (`/api/studio/aquatic-natatorium/thermal-chemical-systems`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase109.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase109-aquatic-natatorium-32by".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("aqua-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("aqua-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "aqua-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "aqua-viewer", Role::Viewer, now).expect("viewer");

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

fn base_nh() -> Value {
    json!({
        "name": "NH-Olympic-50m-AHU-01",
        "pool_activity": "lap_competition",
        "pool_surface_area_m2": 1250.0,
        "deck_area_m2": 650.0,
        "water_temp_c": 27.0,
        "air_temp_c": 28.5,
        "air_rh_pct": 55.0,
        "air_velocity_m_s": 0.12,
        "outdoor_air_m3_s": 5.0,
        "exhaust_air_m3_s": 5.6,
        "dehumidifier_mrc_kg_h": 240.0,
        "locked": false
    })
}

fn base_pf() -> Value {
    json!({
        "name": "PF-Olympic-50m-Sand-01",
        "pool_category": "competition_50m",
        "filter_media": "high_rate_sand",
        "pool_volume_m3": 2500.0,
        "recirc_flow_m3_h": 500.0,
        "filter_area_m2": 16.0,
        "suction_pipe_dn_mm": 350.0,
        "return_pipe_dn_mm": 250.0,
        "loop_length_m": 160.0,
        "water_temp_c": 27.0,
        "uv_dose_mj_cm2": 60.0,
        "locked": false
    })
}

fn base_ph() -> Value {
    json!({
        "name": "PH-Olympic-50m-Chem-01",
        "water_profile": "competition_chlorine",
        "pool_volume_m3": 2500.0,
        "pool_surface_area_m2": 1250.0,
        "target_water_temp_c": 27.0,
        "makeup_water_temp_c": 14.0,
        "air_temp_c": 28.5,
        "heatup_hours": 48.0,
        "cover_credit_fraction": 0.0,
        "installed_heater_kw": 900.0,
        "water_ph": 7.45,
        "calcium_hardness_ppm": 300.0,
        "total_alkalinity_ppm": 100.0,
        "tds_ppm": 800.0,
        "free_chlorine_ppm": 2.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase109_natatorium_dehumidification_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let (st, _, created) =
        send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(base_nh())).await;
    assert_eq!(st, 201, "nh create: {created}");
    assert!(created["evaporation_rate_kg_h"].as_f64().unwrap() > 80.0);
    assert!(created["evaporation_rate_kg_h"].as_f64().unwrap() < 240.0);
    assert!(created["latent_load_kw"].as_f64().unwrap() > 50.0);
    assert!(created["oa_rate_l_s_m2"].as_f64().unwrap() >= 2.4);
    assert!(created["negative_pressure_pct"].as_f64().unwrap() >= 10.0);
    assert_eq!(created["ashrae_natatorium_compliant"], true);

    // RH boundary flips (50..=60%)
    let mut rh_eq = base_nh();
    rh_eq["name"] = json!("NH-RH-Eq");
    rh_eq["air_rh_pct"] = json!(60.0);
    let (_, _, r1) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(rh_eq)).await;
    assert_eq!(r1["ashrae_natatorium_compliant"], true);

    let mut rh_hi = base_nh();
    rh_hi["name"] = json!("NH-RH-Hi");
    rh_hi["air_rh_pct"] = json!(60.1);
    let (_, _, r2) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(rh_hi)).await;
    assert_eq!(r2["ashrae_natatorium_compliant"], false);

    // Air-to-water temp differential >= 1.1 C flip
    let mut dt_lo = base_nh();
    dt_lo["name"] = json!("NH-dT-Lo");
    dt_lo["air_temp_c"] = json!(28.0);
    let (_, _, r3) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(dt_lo)).await;
    assert_eq!(r3["ashrae_natatorium_compliant"], false);

    // ASHRAE 62.1 outdoor air >= 2.4 L/s*m2 flip (total area = 1900 m2 -> min 4.56 m3/s)
    let mut oa_lo = base_nh();
    oa_lo["name"] = json!("NH-OA-Lo");
    oa_lo["outdoor_air_m3_s"] = json!(4.50);
    oa_lo["exhaust_air_m3_s"] = json!(5.20);
    let (_, _, r4) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(oa_lo)).await;
    assert_eq!(r4["ashrae_natatorium_compliant"], false);

    // Negative pressure balance >= 10% flip
    let mut neg_lo = base_nh();
    neg_lo["name"] = json!("NH-Neg-Lo");
    neg_lo["exhaust_air_m3_s"] = json!(5.40);
    let (_, _, r5) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(neg_lo)).await;
    assert_eq!(r5["ashrae_natatorium_compliant"], false);

    // Undersized dehumidifier MRC flip
    let mut mrc_lo = base_nh();
    mrc_lo["name"] = json!("NH-MRC-Lo");
    mrc_lo["dehumidifier_mrc_kg_h"] = json!(50.0);
    let (_, _, r6) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(mrc_lo)).await;
    assert_eq!(r6["ashrae_natatorium_compliant"], false);

    // Validation 400 + deny_unknown_fields 422
    let mut bad_act = base_nh();
    bad_act["pool_activity"] = json!("unknown_pool");
    let (sb, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(bad_act)).await;
    assert_eq!(sb, 400);

    let mut unk = base_nh();
    unk["extra"] = json!(1);
    let (su, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(unk)).await;
    assert_eq!(su, 422);
}

#[tokio::test]
async fn phase109_pool_filtration_circulation_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let (st, _, created) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(base_pf())).await;
    assert_eq!(st, 201, "pf create: {created}");
    assert_eq!(created["turnover_hours"].as_f64().unwrap(), 5.0);
    assert!((created["filter_flux_m_h"].as_f64().unwrap() - 31.25).abs() < 0.05);
    assert!(created["suction_velocity_m_s"].as_f64().unwrap() <= 1.83);
    assert!(created["return_velocity_m_s"].as_f64().unwrap() <= 3.05);
    assert_eq!(created["mahc_compliant"], true);

    // Turnover boundary flip (competition_50m <= 6.0 h: 416.7 m3/h -> 5.9995 h ok vs 416.0 -> 6.01 h fail)
    let mut turn_bad = base_pf();
    turn_bad["name"] = json!("PF-Turn-Bad");
    turn_bad["recirc_flow_m3_h"] = json!(416.0);
    let (_, _, r1) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(turn_bad)).await;
    assert_eq!(r1["mahc_compliant"], false);

    // Filter flux boundary flip (high_rate_sand <= 36.7 m/h)
    let mut flux_bad = base_pf();
    flux_bad["name"] = json!("PF-Flux-Bad");
    flux_bad["filter_area_m2"] = json!(13.0);
    let (_, _, r2) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(flux_bad)).await;
    assert_eq!(r2["mahc_compliant"], false);

    // VGB suction velocity > 1.83 m/s flip
    let mut suc_bad = base_pf();
    suc_bad["name"] = json!("PF-Suc-Bad");
    suc_bad["suction_pipe_dn_mm"] = json!(250.0);
    let (_, _, r3) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(suc_bad)).await;
    assert_eq!(r3["mahc_compliant"], false);

    // UV dose boundary flip (40.0 vs 39.9 mJ/cm2)
    let mut uv_eq = base_pf();
    uv_eq["name"] = json!("PF-UV-Eq");
    uv_eq["uv_dose_mj_cm2"] = json!(40.0);
    let (_, _, r4) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(uv_eq)).await;
    assert_eq!(r4["mahc_compliant"], true);

    let mut uv_lo = base_pf();
    uv_lo["name"] = json!("PF-UV-Lo");
    uv_lo["uv_dose_mj_cm2"] = json!(39.9);
    let (_, _, r5) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(uv_lo)).await;
    assert_eq!(r5["mahc_compliant"], false);

    // Validation 400 + deny_unknown_fields 422
    let mut bad_media = base_pf();
    bad_media["filter_media"] = json!("gravel");
    let (sb, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(bad_media)).await;
    assert_eq!(sb, 400);

    let mut unk = base_pf();
    unk["bogus"] = json!(true);
    let (su, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/filtration-loops", Some(&editor), Some(unk)).await;
    assert_eq!(su, 422);
}

#[tokio::test]
async fn phase109_pool_thermal_chemical_balance_physics_and_compliance_flips() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;
    let (st, _, created) =
        send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(base_ph())).await;
    assert_eq!(st, 201, "ph create: {created}");
    let lsi = created["langelier_saturation_index"].as_f64().unwrap();
    assert!((-0.30..=0.30).contains(&lsi), "expected balanced LSI, got {lsi}");
    assert!(created["initial_heatup_kw"].as_f64().unwrap() > 700.0);
    assert!(created["steady_state_loss_kw"].as_f64().unwrap() > 50.0);
    assert_eq!(created["apsp_mahc_compliant"], true);

    // Corrosive LSI (< -0.30) flip
    let mut corr = base_ph();
    corr["name"] = json!("PH-Corrosive");
    corr["calcium_hardness_ppm"] = json!(80.0);
    corr["total_alkalinity_ppm"] = json!(50.0);
    let (_, _, r1) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(corr)).await;
    assert!(r1["langelier_saturation_index"].as_f64().unwrap() < -0.30);
    assert_eq!(r1["apsp_mahc_compliant"], false);

    // Scaling LSI (> +0.30) flip
    let mut scale = base_ph();
    scale["name"] = json!("PH-Scaling");
    scale["water_ph"] = json!(7.75);
    scale["calcium_hardness_ppm"] = json!(600.0);
    scale["total_alkalinity_ppm"] = json!(180.0);
    let (_, _, r2) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(scale)).await;
    assert!(r2["langelier_saturation_index"].as_f64().unwrap() > 0.30);
    assert_eq!(r2["apsp_mahc_compliant"], false);

    // Free chlorine < 1.0 ppm flip
    let mut cl_lo = base_ph();
    cl_lo["name"] = json!("PH-Cl-Lo");
    cl_lo["free_chlorine_ppm"] = json!(0.9);
    let (_, _, r3) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(cl_lo)).await;
    assert_eq!(r3["apsp_mahc_compliant"], false);

    // Undersized heater flip
    let mut htr_lo = base_ph();
    htr_lo["name"] = json!("PH-Heater-Lo");
    htr_lo["installed_heater_kw"] = json!(400.0);
    let (_, _, r4) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(htr_lo)).await;
    assert_eq!(r4["apsp_mahc_compliant"], false);

    // Cross-field validation (target_water_temp_c <= makeup_water_temp_c -> 400) + unknown -> 422
    let mut bad_t = base_ph();
    bad_t["makeup_water_temp_c"] = json!(28.0);
    let (sb, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(bad_t)).await;
    assert_eq!(sb, 400);

    let mut unk = base_ph();
    unk["extra"] = json!(1);
    let (su, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/thermal-chemical-systems", Some(&editor), Some(unk)).await;
    assert_eq!(su, 422);
}

#[tokio::test]
async fn phase109_mcp_tools_list_count_330_and_crud_lifecycle() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    let (unauth_list, _) = mcp_call(&base, None, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await;
    assert_eq!(unauth_list, 401);
    let (unauth_call, _) = mcp_call(
        &base,
        None,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"revcraft_manage_natatorium_dehumidification","arguments":{"action":"list"}}}),
    )
    .await;
    assert_eq!(unauth_call, 401);

    let (st, list_resp) = mcp_call(&base, Some(&viewer), json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 366, "expected 333 MCP tools, got {}", tools.len());
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_natatorium_dehumidification"));
    assert!(names.contains(&"revcraft_manage_pool_filtration_circulation"));
    assert!(names.contains(&"revcraft_manage_pool_thermal_chemical_balance"));

    for (tool, mut v_create_args) in [
        ("revcraft_manage_natatorium_dehumidification", base_nh()),
        ("revcraft_manage_pool_filtration_circulation", base_pf()),
        ("revcraft_manage_pool_thermal_chemical_balance", base_ph()),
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
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":tool,"arguments":v_create_args}}),
        )
        .await;
        assert_eq!(v_create["result"]["isError"], json!(true), "viewer create {tool}");

        let (_, v_del) = mcp_call(
            &base,
            Some(&viewer),
            json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":tool,"arguments":{"action":"delete","id":1}}}),
        )
        .await;
        assert_eq!(v_del["result"]["isError"], json!(true), "viewer delete {tool}");
    }

    for (tool, mut args) in [
        ("revcraft_manage_natatorium_dehumidification", base_nh()),
        ("revcraft_manage_pool_filtration_circulation", base_pf()),
        ("revcraft_manage_pool_thermal_chemical_balance", base_ph()),
    ] {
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
async fn phase109_undo_redo_locked_delete_rbac_and_dos_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let endpoints = [
        ("/api/studio/aquatic-natatorium/dehumidification-units", base_nh()),
        ("/api/studio/aquatic-natatorium/filtration-loops", base_pf()),
        ("/api/studio/aquatic-natatorium/thermal-chemical-systems", base_ph()),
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

        let mut locked = payload.clone();
        locked["name"] = json!("Locked-Item");
        locked["locked"] = json!(true);
        let (sl, _, lrec) = send_req(&base, "POST", ep, Some(&editor), Some(locked)).await;
        assert_eq!(sl, 201);
        let lid = lrec["id"].as_u64().unwrap();
        let (dl, _, _) = send_req(&base, "DELETE", &format!("{ep}/{lid}"), Some(&editor), None).await;
        assert_eq!(dl, 409);
    }

    for i in 1..=511 {
        let mut p = base_nh();
        p["name"] = json!(format!("NH-Cap-{i}"));
        let (s, _, _) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(p)).await;
        assert_eq!(s, 201, "cap item {i}");
    }
    let mut p513 = base_nh();
    p513["name"] = json!("NH-Cap-513");
    let (s513, _, r513) = send_req(&base, "POST", "/api/studio/aquatic-natatorium/dehumidification-units", Some(&editor), Some(p513)).await;
    assert_eq!(s513, 400);
    assert!(r513.to_string().contains("512"));
}

#[tokio::test]
async fn phase109_strict_csp_and_ui_shell_markers() {
    let (base, _viewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "missing strict CSP: {csp}");
    let body = html["raw"].as_str().unwrap_or("");
    assert!(body.contains("btn-p109-open"));
    assert!(body.contains("modal-p109"));
    assert!(body.contains("p109-nh-create"));
    assert!(body.contains("p109-pf-create"));
    assert!(body.contains("p109-ph-create"));
    assert!(!body.contains("onclick="));

    let (js_st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(js_st, 200);
    let js = js_val["raw"].as_str().unwrap_or("");
    assert!(js.contains("openAquaticNatatoriumToolsModal"));
    assert!(js.contains("/api/studio/aquatic-natatorium/dehumidification-units"));
    assert!(js.contains("/api/studio/aquatic-natatorium/filtration-loops"));
    assert!(js.contains("/api/studio/aquatic-natatorium/thermal-chemical-systems"));
}
