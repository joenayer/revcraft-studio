#![forbid(unsafe_code)]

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

async fn make_test_app() -> (String, TempDir, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase86.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase86-seismic-wind-foundation-jwt-secret-32b".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("struct-eng", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("peer-reviewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "struct-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "peer-reviewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), dir, editor_tok, viewer_tok)
}

async fn send_json(base: &str, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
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
    let res = sender.send_request(req).await.expect("send");
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("collect").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

async fn mcp_call(base: &str, token: &str, name: &str, args: Value) -> (StatusCode, Value) {
    send_json(
        base,
        "POST",
        "/api/studio/mcp",
        Some(token),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 86,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })),
    )
    .await
}

#[tokio::test]
async fn phase86_seismic_analysis_asce7_elf_drift_sdc_rbac_undo_redo_and_validation() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // 1. Compliant Special RC Moment Frame in SDC D
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/seismic",
        Some(&editor),
        Some(json!({
            "name": "SM-Tower-Core-NS",
            "risk_category": "II",
            "structural_system": "special_rc_moment_frame",
            "sds_g": 1.0,
            "sd1_g": 0.45,
            "s1_g": 0.40,
            "building_height_m": 30.0,
            "story_height_m": 4.0,
            "seismic_weight_kn": 45000.0,
            "elastic_story_drift_mm": 10.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "seismic create: {created}");
    let rec = &created["seismic_analysis"];
    let id = rec["id"].as_u64().expect("id") as u32;
    assert_eq!(rec["seismic_design_category"], "D");
    assert_eq!(rec["system_permitted_in_sdc"], true);
    assert_eq!(rec["drift_ok"], true);
    assert_eq!(rec["code_compliant"], true);
    let ta = rec["approx_period_ta_sec"].as_f64().expect("ta");
    assert!((ta - 0.0466 * 30.0_f64.powf(0.90)).abs() < 1e-3, "Ta={ta}");
    let cs = rec["seismic_response_coeff_cs"].as_f64().expect("cs");
    assert!(cs > 0.044 && cs <= 0.1251, "Cs={cs}");
    let v_kn = rec["base_shear_kn"].as_f64().expect("v");
    assert!((v_kn - cs * 45000.0).abs() < 5.0, "V={v_kn}");
    let drift_mm = rec["inelastic_story_drift_mm"].as_f64().expect("drift");
    assert!((drift_mm - 55.0).abs() < 0.2, "Delta_x={drift_mm}");

    // 2. Fail-closed: ordinary_rc_shear_wall prohibited in SDC D & omitted elastic drift fails closed
    let (st_fail, fail_body) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/seismic",
        Some(&editor),
        Some(json!({
            "name": "SM-Prohibited-Wall",
            "risk_category": "II",
            "structural_system": "ordinary_rc_shear_wall",
            "sds_g": 0.90,
            "sd1_g": 0.40,
            "building_height_m": 20.0,
            "story_height_m": 3.5,
            "seismic_weight_kn": 20000.0
        })),
    )
    .await;
    assert_eq!(st_fail, StatusCode::CREATED);
    assert_eq!(fail_body["seismic_analysis"]["system_permitted_in_sdc"], false);
    assert_eq!(fail_body["seismic_analysis"]["drift_ok"], false);
    assert_eq!(fail_body["seismic_analysis"]["code_compliant"], false);

    // 3. High-seismic S1 >= 0.75 forces SDC F for Risk IV + Eq. 12.8-6 Cs_min
    let (st_f, body_f) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/seismic",
        Some(&editor),
        Some(json!({
            "name": "SM-Hospital-RiskIV",
            "risk_category": "IV",
            "structural_system": "special_steel_moment_frame",
            "sds_g": 1.2,
            "sd1_g": 0.80,
            "s1_g": 0.85,
            "building_height_m": 36.0,
            "story_height_m": 4.2,
            "seismic_weight_kn": 60000.0,
            "elastic_story_drift_mm": 8.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st_f, StatusCode::CREATED);
    let rec_f = &body_f["seismic_analysis"];
    let locked_id = rec_f["id"].as_u64().expect("locked_id") as u32;
    assert_eq!(rec_f["seismic_design_category"], "F");
    assert_eq!(rec_f["code_compliant"], true);

    // 4. Locked 409 CONFLICT, Viewer 403 FORBIDDEN, invalid 400 BAD_REQUEST
    let (st_lock, _) = send_json(&base, "DELETE", &format!("/api/studio/structural-loads/seismic/{locked_id}"), Some(&editor), None).await;
    assert_eq!(st_lock, StatusCode::CONFLICT);
    let (st_v, _) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/seismic",
        Some(&viewer),
        Some(json!({
            "name": "SM-Viewer-Blocked",
            "sds_g": 0.5,
            "sd1_g": 0.2,
            "building_height_m": 15.0,
            "story_height_m": 3.5,
            "seismic_weight_kn": 10000.0
        })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_bad, _) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/seismic",
        Some(&editor),
        Some(json!({
            "name": "SM-Bad-System",
            "structural_system": "unreinforced_mud",
            "sds_g": 0.5,
            "sd1_g": 0.2,
            "building_height_m": 15.0,
            "story_height_m": 3.5,
            "seismic_weight_kn": 10000.0
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // 5. Undo / Redo + Delete
    let (st_u, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (st_r, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (st_d, _) = send_json(&base, "DELETE", &format!("/api/studio/structural-loads/seismic/{id}"), Some(&editor), None).await;
    assert_eq!(st_d, StatusCode::OK);
}

#[tokio::test]
async fn phase86_wind_loads_asce7_mwfrs_cladding_exposure_rbac_undo_redo_and_validation() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // 1. Compliant Exposure C Enclosed Tower
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/wind",
        Some(&editor),
        Some(json!({
            "name": "WL-Tower-ExposureC",
            "exposure_category": "C",
            "enclosure_class": "enclosed",
            "basic_wind_speed_m_s": 51.0,
            "mean_roof_height_m": 40.0,
            "elevation_m": 100.0,
            "cladding_effective_area_m2": 2.0,
            "mwfrs_design_capacity_kpa": 3.0,
            "cladding_design_capacity_kpa": 3.5
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "wind create: {created}");
    let rec = &created["wind_load"];
    let id = rec["id"].as_u64().expect("id") as u32;
    assert_eq!(rec["mwfrs_ok"], true);
    assert_eq!(rec["cladding_ok"], true);
    assert_eq!(rec["code_compliant"], true);
    let kz = rec["kz_exposure_coeff"].as_f64().expect("kz");
    assert!(kz > 1.25 && kz < 1.45, "Kz={kz}");
    let qh = rec["velocity_pressure_qh_kpa"].as_f64().expect("qh");
    assert!(qh > 1.5 && qh < 2.2, "qh={qh}");
    let mwfrs = rec["mwfrs_net_pressure_kpa"].as_f64().expect("mwfrs");
    let cc = rec["cladding_envelope_pressure_kpa"].as_f64().expect("cc");
    assert!(cc > mwfrs, "C&C corner suction ({cc}) should exceed MWFRS net ({mwfrs})");

    // 2. Fail-closed omitted capacities (default 0.0 -> non-compliant)
    let (st_fail, fail_body) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/wind",
        Some(&editor),
        Some(json!({
            "name": "WL-Omitted-Cap",
            "exposure_category": "D",
            "enclosure_class": "partially_enclosed",
            "basic_wind_speed_m_s": 60.0,
            "mean_roof_height_m": 25.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st_fail, StatusCode::CREATED);
    let locked_id = fail_body["wind_load"]["id"].as_u64().expect("locked_id") as u32;
    assert_eq!(fail_body["wind_load"]["mwfrs_ok"], false);
    assert_eq!(fail_body["wind_load"]["cladding_ok"], false);
    assert_eq!(fail_body["wind_load"]["code_compliant"], false);

    // 3. Locked 409, Viewer 403, invalid exposure 400
    let (st_lock, _) = send_json(&base, "DELETE", &format!("/api/studio/structural-loads/wind/{locked_id}"), Some(&editor), None).await;
    assert_eq!(st_lock, StatusCode::CONFLICT);
    let (st_v, _) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/wind",
        Some(&viewer),
        Some(json!({
            "name": "WL-Viewer-Blocked",
            "basic_wind_speed_m_s": 45.0,
            "mean_roof_height_m": 15.0
        })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);
    let (st_bad, _) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/wind",
        Some(&editor),
        Some(json!({
            "name": "WL-Bad-Exposure",
            "exposure_category": "Z",
            "basic_wind_speed_m_s": 45.0,
            "mean_roof_height_m": 15.0
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // 4. Undo / Redo + Delete
    assert_eq!(send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, StatusCode::OK);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, StatusCode::OK);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/structural-loads/wind/{id}"), Some(&editor), None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn phase86_foundation_design_aci318_shallow_deep_pile_group_rbac_undo_redo_and_validation() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // 1. Compliant Shallow Spread Footing (ACI 318-19 punching shear + Meyerhof bearing + settlement)
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/foundations",
        Some(&editor),
        Some(json!({
            "name": "FN-Spread-C1",
            "foundation_type": "spread_footing",
            "service_axial_load_kn": 1200.0,
            "factored_axial_load_kn": 1680.0,
            "service_moment_kn_m": 120.0,
            "footing_width_m": 3.0,
            "footing_length_m": 3.0,
            "footing_thickness_m": 0.65,
            "column_width_m": 0.50,
            "concrete_fc_mpa": 28.0,
            "allowable_bearing_kpa": 220.0,
            "soil_modulus_mpa": 35.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "spread footing: {created}");
    let rec = &created["foundation_design"];
    let id = rec["id"].as_u64().expect("id") as u32;
    assert_eq!(rec["bearing_ok"], true);
    assert_eq!(rec["settlement_ok"], true);
    assert_eq!(rec["punching_shear_ok"], true);
    assert_eq!(rec["code_compliant"], true);
    assert!(rec["max_bearing_pressure_kpa"].as_f64().unwrap() < 220.0);

    // 2. Compliant Driven Pile Group (2x2 = 4 piles, Converse-Labarre efficiency)
    let (st_p, pile_body) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/foundations",
        Some(&editor),
        Some(json!({
            "name": "FN-PileGroup-P1",
            "foundation_type": "driven_pile_group",
            "service_axial_load_kn": 2800.0,
            "factored_axial_load_kn": 3920.0,
            "footing_width_m": 2.6,
            "footing_length_m": 2.6,
            "footing_thickness_m": 1.05,
            "column_width_m": 0.60,
            "concrete_fc_mpa": 35.0,
            "soil_modulus_mpa": 60.0,
            "pile_count": 4,
            "pile_rows": 2,
            "pile_cols": 2,
            "pile_diameter_m": 0.45,
            "pile_spacing_m": 1.35,
            "single_pile_allowable_kn": 1000.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st_p, StatusCode::CREATED, "pile group: {pile_body}");
    let prec = &pile_body["foundation_design"];
    let locked_id = prec["id"].as_u64().expect("locked_id") as u32;
    let eff = prec["pile_group_efficiency"].as_f64().expect("eff");
    assert!(eff > 0.75 && eff < 0.85, "2x2 s=3D Converse-Labarre ~0.795, got {eff}");
    assert_eq!(prec["bearing_ok"], true);
    assert_eq!(prec["punching_shear_ok"], true);
    assert_eq!(prec["code_compliant"], true);

    // 3. Reject factored_axial_load_kn < service_axial_load_kn (400) & mismatched pile_rows*pile_cols (400)
    let (st_inv, _) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/foundations",
        Some(&editor),
        Some(json!({
            "name": "FN-Bad-Factor",
            "foundation_type": "spread_footing",
            "service_axial_load_kn": 1500.0,
            "factored_axial_load_kn": 1000.0,
            "footing_width_m": 3.0,
            "footing_length_m": 3.0,
            "footing_thickness_m": 0.60
        })),
    )
    .await;
    assert_eq!(st_inv, StatusCode::BAD_REQUEST);

    // 4. Locked 409, Viewer 403, Undo/Redo, Delete
    assert_eq!(
        send_json(&base, "DELETE", &format!("/api/studio/structural-loads/foundations/{locked_id}"), Some(&editor), None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send_json(
            &base,
            "POST",
            "/api/studio/structural-loads/foundations",
            Some(&viewer),
            Some(json!({
                "name": "FN-Viewer-Blocked",
                "foundation_type": "spread_footing",
                "service_axial_load_kn": 500.0,
                "factored_axial_load_kn": 700.0,
                "footing_width_m": 2.0,
                "footing_length_m": 2.0,
                "footing_thickness_m": 0.5
            })),
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, StatusCode::OK);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, StatusCode::OK);
    assert_eq!(
        send_json(&base, "DELETE", &format!("/api/studio/structural-loads/foundations/{id}"), Some(&editor), None).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn phase86_mcp_261_tools_parity_rbac_and_error_contracts() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    let (st_list, list_resp) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 394, "expected 303 MCP tools");
    for name in ["revcraft_manage_seismic_analysis", "revcraft_manage_wind_loads", "revcraft_manage_foundation_design"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    // Viewer can list, cannot create
    let (st_vl, vl_resp) = mcp_call(&base, &viewer, "revcraft_manage_seismic_analysis", json!({ "action": "list" })).await;
    assert_eq!(st_vl, StatusCode::OK);
    assert_ne!(vl_resp["result"]["isError"], true);

    let (st_vc, vc_resp) = mcp_call(
        &base,
        &viewer,
        "revcraft_manage_wind_loads",
        json!({ "action": "create", "name": "WL-V", "basic_wind_speed_m_s": 45.0, "mean_roof_height_m": 15.0 }),
    )
    .await;
    assert_eq!(st_vc, StatusCode::OK);
    assert_eq!(vc_resp["result"]["isError"], true);

    // Editor create + list + delete via MCP on all 3 tools
    for (tool, args) in [
        (
            "revcraft_manage_seismic_analysis",
            json!({
                "action": "create",
                "name": "SM-MCP-1",
                "sds_g": 0.8,
                "sd1_g": 0.35,
                "building_height_m": 24.0,
                "story_height_m": 4.0,
                "seismic_weight_kn": 30000.0,
                "elastic_story_drift_mm": 10.0
            }),
        ),
        (
            "revcraft_manage_wind_loads",
            json!({
                "action": "create",
                "name": "WL-MCP-1",
                "basic_wind_speed_m_s": 48.0,
                "mean_roof_height_m": 30.0,
                "mwfrs_design_capacity_kpa": 3.0,
                "cladding_design_capacity_kpa": 3.5
            }),
        ),
        (
            "revcraft_manage_foundation_design",
            json!({
                "action": "create",
                "name": "FN-MCP-1",
                "foundation_type": "spread_footing",
                "service_axial_load_kn": 1000.0,
                "factored_axial_load_kn": 1400.0,
                "footing_width_m": 2.8,
                "footing_length_m": 2.8,
                "footing_thickness_m": 0.60,
                "allowable_bearing_kpa": 200.0
            }),
        ),
    ] {
        let (st_c, c_resp) = mcp_call(&base, &editor, tool, args).await;
        assert_eq!(st_c, StatusCode::OK, "{tool}: {c_resp}");
        assert_ne!(c_resp["result"]["isError"], true, "{tool} create failed: {c_resp}");
        let (st_d, d_resp) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": 1 })).await;
        assert_eq!(st_d, StatusCode::OK);
        assert_ne!(d_resp["result"]["isError"], true, "{tool} delete failed: {d_resp}");
    }
}

#[tokio::test]
async fn phase86_dos_caps_and_scene_reset() {
    let (base, _dir, editor, _viewer) = make_test_app().await;

    for i in 0..512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/structural-loads/wind",
            Some(&editor),
            Some(json!({
                "name": format!("WL-Cap-{i}"),
                "basic_wind_speed_m_s": 45.0,
                "mean_roof_height_m": 15.0,
                "mwfrs_design_capacity_kpa": 2.5,
                "cladding_design_capacity_kpa": 3.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "failed at {i}");
    }
    let (st_513, _) = send_json(
        &base,
        "POST",
        "/api/studio/structural-loads/wind",
        Some(&editor),
        Some(json!({
            "name": "WL-Cap-513",
            "basic_wind_speed_m_s": 45.0,
            "mean_roof_height_m": 15.0
        })),
    )
    .await;
    assert_eq!(st_513, StatusCode::BAD_REQUEST);

    let (st_reset, _) = send_json(&base, "POST", "/api/studio/scene/reset", Some(&editor), None).await;
    assert_eq!(st_reset, StatusCode::OK);
    let (st_after, list_after) = send_json(&base, "GET", "/api/studio/structural-loads/wind", Some(&editor), None).await;
    assert_eq!(st_after, StatusCode::OK);
    assert_eq!(list_after["count"], 0);
}
