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
    let store = SqliteWorkshareStore::open(dir.path().join("phase85.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase85-acoustic-fire-smoke-egress-jwt-secret-32b".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("life-safety-eng", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("code-reviewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "life-safety-eng", Role::Editor, now)
        .expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "code-reviewer", Role::Viewer, now)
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
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })),
    )
    .await
}

#[tokio::test]
async fn phase85_acoustics_iso3382_astm_e90_and_undo_redo() {
    let (app, _dir, editor, viewer) = make_test_app().await;

    // 1. Compliant classroom (< 283 m3 -> ANSI S12.60 RT60 <= 0.6s, STC >= 50, IIC >= 50, bg <= 35 dBA)
    let (st, v) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/acoustics",
        Some(&editor),
        Some(json!({
            "name": "AC-Classroom-101",
            "space_type": "classroom",
            "room_volume_m3": 240.0,
            "surface_area_m2": 240.0,
            "mean_absorption_alpha": 0.30,
            "partition_stc": 54.0,
            "floor_ceiling_iic": 52.0,
            "background_noise_dba": 32.0,
            "speech_level_dba": 62.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "acoustics create failed: {v}");
    let ac = &v["acoustic_assessment"];
    assert_eq!(ac["id"], 1);
    assert_eq!(ac["equation_used"], "eyring_norris");
    assert!(ac["rt60_sec"].as_f64().unwrap() < 0.6, "expected RT60 < 0.6s: {ac}");
    assert!(ac["rt60_ok"].as_bool().unwrap());
    assert!(ac["stc_ok"].as_bool().unwrap());
    assert!(ac["iic_ok"].as_bool().unwrap());
    assert!(ac["background_noise_ok"].as_bool().unwrap());
    assert!(ac["sti_ok"].as_bool().unwrap());
    assert!(ac["code_compliant"].as_bool().unwrap());

    // 2. Fail-closed omitted STC/IIC/background_noise -> non-compliant; Sabine used when alpha < 0.25
    let (st, v2) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/acoustics",
        Some(&editor),
        Some(json!({
            "name": "AC-FailClosed-Classroom",
            "space_type": "classroom",
            "room_volume_m3": 240.0,
            "surface_area_m2": 240.0,
            "mean_absorption_alpha": 0.10
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ac2 = &v2["acoustic_assessment"];
    assert_eq!(ac2["equation_used"], "sabine");
    assert!(!ac2["stc_ok"].as_bool().unwrap());
    assert!(!ac2["iic_ok"].as_bool().unwrap());
    assert!(!ac2["background_noise_ok"].as_bool().unwrap());
    assert!(!ac2["code_compliant"].as_bool().unwrap());

    // 3. Impossible geometry (surface_area smaller than sphere of same volume) rejected 400
    let (st_bad, _) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/acoustics",
        Some(&editor),
        Some(json!({
            "name": "AC-Impossible-Geom",
            "space_type": "classroom",
            "room_volume_m3": 500.0,
            "surface_area_m2": 20.0,
            "mean_absorption_alpha": 0.30
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // 4. Undo / Redo + Viewer list
    let (st_u, _) = send_json(&app, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (st_l, vl) = send_json(&app, "GET", "/api/studio/life-safety/acoustics", Some(&viewer), None).await;
    assert_eq!(st_l, StatusCode::OK);
    assert_eq!(vl["count"], 1);
    let (st_r, _) = send_json(&app, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, vl2) = send_json(&app, "GET", "/api/studio/life-safety/acoustics", Some(&viewer), None).await;
    assert_eq!(vl2["count"], 2);
}

#[tokio::test]
async fn phase85_smoke_control_nfpa92_ibc_ch7_compartmentation() {
    let (app, _dir, editor, _viewer) = make_test_app().await;

    // 1. Compliant pressurized stairwell (NFPA 92: 12.5..=87 Pa sprinklered, door force <= 133 N, 2-hr shaft, 1.5-hr door, Class I damper)
    let (st, v) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/smoke-compartmentation",
        Some(&editor),
        Some(json!({
            "name": "FS-Stair-A-Pressurized",
            "compartment_type": "stairwell_pressurization",
            "sprinklered": true,
            "compartment_area_m2": 45.0,
            "fire_rating_hr": 2.0,
            "opening_protective_rating_hr": 1.5,
            "smoke_damper_leakage_class": "class_i",
            "pressure_diff_pa": 37.5,
            "door_opening_force_n": 110.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "smoke create failed: {v}");
    let fs = &v["smoke_compartment"];
    assert!(fs["area_limit_ok"].as_bool().unwrap());
    assert!(fs["fire_rating_ok"].as_bool().unwrap());
    assert!(fs["smoke_damper_ok"].as_bool().unwrap());
    assert!(fs["pressurization_ok"].as_bool().unwrap());
    assert!(fs["code_compliant"].as_bool().unwrap());

    // 2. Unsprinklered stairwell at 15 Pa (< 25 Pa NFPA 92 unsprinklered min) & excessive door force (150 N > 133 N) -> FAIL
    let (st2, v2) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/smoke-compartmentation",
        Some(&editor),
        Some(json!({
            "name": "FS-Stair-B-Fail",
            "compartment_type": "stairwell_pressurization",
            "sprinklered": false,
            "compartment_area_m2": 45.0,
            "fire_rating_hr": 2.0,
            "opening_protective_rating_hr": 1.5,
            "smoke_damper_leakage_class": "class_i",
            "pressure_diff_pa": 15.0,
            "door_opening_force_n": 150.0
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    assert!(!v2["smoke_compartment"]["pressurization_ok"].as_bool().unwrap());
    assert!(!v2["smoke_compartment"]["code_compliant"].as_bool().unwrap());

    // 3. Atrium smoke control: exhaust >= plume & clear height >= 1.83 m
    let (st3, v3) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/smoke-compartmentation",
        Some(&editor),
        Some(json!({
            "name": "FS-Atrium-Main",
            "compartment_type": "atrium_smoke_control",
            "sprinklered": true,
            "compartment_area_m2": 1200.0,
            "fire_rating_hr": 1.0,
            "opening_protective_rating_hr": 0.75,
            "smoke_damper_leakage_class": "class_ii",
            "smoke_exhaust_rate_m3_s": 42.0,
            "design_plume_rate_m3_s": 36.0,
            "tenable_clear_height_m": 2.4,
            "door_opening_force_n": 100.0
        })),
    )
    .await;
    assert_eq!(st3, StatusCode::CREATED);
    assert!(v3["smoke_compartment"]["code_compliant"].as_bool().unwrap());
}

#[tokio::test]
async fn phase85_egress_nfpa101_ibc_ch10_rset_aset_and_bounds() {
    let (app, _dir, editor, _viewer) = make_test_app().await;

    // 1. Compliant sprinklered Business (B) floor: 2000 m2 -> 144 occupants -> 2 exits, 1800 mm stair width, 914 mm clear door, 55 m travel <= 91.4 m, 10 m dead-end <= 15.2 m
    let (st, v) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/egress",
        Some(&editor),
        Some(json!({
            "name": "EG-Office-Floor3",
            "occupancy_group": "business_b",
            "sprinklered": true,
            "floor_area_m2": 2000.0,
            "exit_count": 2,
            "total_exit_width_mm": 2200.0,
            "min_door_clear_width_mm": 914.0,
            "stair_egress": true,
            "max_travel_distance_m": 55.0,
            "common_path_of_travel_m": 20.0,
            "dead_end_corridor_m": 10.0,
            "aset_sec": 480.0,
            "pre_movement_time_sec": 60.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "egress create failed: {v}");
    let eg = &v["egress_simulation"];
    assert_eq!(eg["design_occupant_load"], 144);
    assert_eq!(eg["required_exits"], 2);
    assert!(eg["exit_count_ok"].as_bool().unwrap());
    assert!(eg["exit_width_ok"].as_bool().unwrap());
    assert!(eg["door_width_ok"].as_bool().unwrap());
    assert!(eg["travel_distance_ok"].as_bool().unwrap());
    assert!(eg["dead_end_ok"].as_bool().unwrap());
    assert!(eg["rset_ok"].as_bool().unwrap());
    assert!(eg["code_compliant"].as_bool().unwrap());

    // 2. Under-reported occupant_load_override clamped up to IBC Table 1004.5 minimum; narrow door + short ASET -> FAIL
    let (st2, v2) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/egress",
        Some(&editor),
        Some(json!({
            "name": "EG-UnderReported-Fail",
            "occupancy_group": "business_b",
            "sprinklered": false,
            "floor_area_m2": 2000.0,
            "occupant_load_override": 10,
            "exit_count": 2,
            "total_exit_width_mm": 2200.0,
            "min_door_clear_width_mm": 750.0,
            "stair_egress": true,
            "max_travel_distance_m": 70.0,
            "dead_end_corridor_m": 10.0,
            "aset_sec": 120.0,
            "pre_movement_time_sec": 60.0
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let eg2 = &v2["egress_simulation"];
    assert_eq!(eg2["design_occupant_load"], 144, "must not allow under-reporting below IBC Table 1004.5");
    assert!(!eg2["door_width_ok"].as_bool().unwrap());
    assert!(!eg2["travel_distance_ok"].as_bool().unwrap());
    assert!(!eg2["dead_end_ok"].as_bool().unwrap());
    assert!(!eg2["rset_ok"].as_bool().unwrap());
    assert!(!eg2["code_compliant"].as_bool().unwrap());
}

#[tokio::test]
async fn phase85_mcp_258_tool_parity_and_full_rbac_contracts() {
    let (app, _dir, editor, viewer) = make_test_app().await;

    // 1. Unauthenticated -> 401
    let (st_unauth, _) = send_json(&app, "GET", "/api/studio/life-safety/acoustics", None, None).await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    // 2. MCP tools/list == 261 including #256, #257, #258
    let (st_list, v_list) = send_json(
        &app,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = v_list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 333, "expected 303 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_acoustics", "revcraft_manage_smoke_compartmentation", "revcraft_manage_egress_simulation"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // 3. Viewer can list via MCP, blocked (isError=true) on MCP create, and 403 on HTTP POST
    let (st_vl, v_vl) = mcp_call(&app, &viewer, "revcraft_manage_acoustics", json!({ "action": "list" })).await;
    assert_eq!(st_vl, StatusCode::OK);
    assert_eq!(v_vl["result"]["isError"], Value::Bool(false));
    let (st_vc, v_vc) = mcp_call(
        &app,
        &viewer,
        "revcraft_manage_acoustics",
        json!({ "action": "create", "name": "Denied", "room_volume_m3": 100.0, "surface_area_m2": 130.0, "mean_absorption_alpha": 0.3 }),
    )
    .await;
    assert_eq!(st_vc, StatusCode::OK);
    assert_eq!(v_vc["result"]["isError"], Value::Bool(true));
    let (st_http_v, _) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/acoustics",
        Some(&viewer),
        Some(json!({ "name": "Denied", "room_volume_m3": 100.0, "surface_area_m2": 130.0, "mean_absorption_alpha": 0.3 })),
    )
    .await;
    assert_eq!(st_http_v, StatusCode::FORBIDDEN);

    // 4. Editor creates locked record via MCP -> delete returns 409 CONFLICT
    let (st_ec, _) = mcp_call(
        &app,
        &editor,
        "revcraft_manage_smoke_compartmentation",
        json!({
            "action": "create",
            "name": "FS-Locked",
            "compartment_type": "fire_wall_barrier",
            "sprinklered": true,
            "compartment_area_m2": 500.0,
            "fire_rating_hr": 2.0,
            "opening_protective_rating_hr": 1.5,
            "smoke_damper_leakage_class": "class_i",
            "door_opening_force_n": 100.0,
            "locked": true
        }),
    )
    .await;
    assert_eq!(st_ec, StatusCode::OK);
    let (st_del, _) = send_json(&app, "DELETE", "/api/studio/life-safety/smoke-compartmentation/1", Some(&editor), None).await;
    assert_eq!(st_del, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase85_dos_caps_and_scene_reset() {
    let (app, _dir, editor, _viewer) = make_test_app().await;

    for i in 1..=512 {
        let (st, _) = send_json(
            &app,
            "POST",
            "/api/studio/life-safety/acoustics",
            Some(&editor),
            Some(json!({
                "name": format!("AC-Cap-{i}"),
                "space_type": "office_open",
                "room_volume_m3": 200.0,
                "surface_area_m2": 220.0,
                "mean_absorption_alpha": 0.30,
                "partition_stc": 48.0,
                "floor_ceiling_iic": 48.0,
                "background_noise_dba": 40.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st_over, _) = send_json(
        &app,
        "POST",
        "/api/studio/life-safety/acoustics",
        Some(&editor),
        Some(json!({
            "name": "AC-Cap-513",
            "space_type": "office_open",
            "room_volume_m3": 200.0,
            "surface_area_m2": 220.0,
            "mean_absorption_alpha": 0.30
        })),
    )
    .await;
    assert_eq!(st_over, StatusCode::BAD_REQUEST);

    let (st_rst, _) = send_json(&app, "POST", "/api/studio/scene/reset", Some(&editor), None).await;
    assert_eq!(st_rst, StatusCode::OK);
    let (_, vl) = send_json(&app, "GET", "/api/studio/life-safety/acoustics", Some(&editor), None).await;
    assert_eq!(vl["count"], 0);
}
