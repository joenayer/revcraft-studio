//! Phase 82 TDD Suite — Revit Construction Phasing, Logistics & Temporary Works (`246 -> 249` MCP tools).
//!
//! Covers:
//! 1. Tower Cranes & Hoists (`TC`, `/api/studio/construction/cranes`, MCP `#247 revcraft_manage_tower_cranes`)
//! 2. Shoring, Scaffolding & Formwork (`SF`, `/api/studio/construction/shoring`, MCP `#248 revcraft_manage_shoring_formwork`)
//! 3. Site Logistics, Laydown & Haul Routes (`SL`, `/api/studio/construction/logistics`, MCP `#249 revcraft_manage_site_logistics`)
//! 4. MCP 249-tool parity, RBAC (Viewer read-only / Editor mutate), strict JSON error contracts
//! 5. 512 DoS caps, Undo/Redo, and scene reset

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

async fn spawn_test_server() -> (TempDir, String, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase82.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase82-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("alice", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("viewer-user", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).expect("set alice");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-user", Role::Viewer, now).expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, format!("http://{addr}"), admin_tok, editor_tok, viewer_tok)
}

async fn http_req(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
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
    let res = sender.send_request(req).await.expect("send");
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("collect").to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, json)
}

async fn call_mcp(base: &str, token: &str, tool_name: &str, arguments: Value) -> (StatusCode, Value) {
    http_req(
        base,
        "POST",
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 82,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments
            }
        })),
    )
    .await
}

#[tokio::test]
async fn phase82_tower_cranes_load_moment_swing_wind_and_undo_redo() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // 1. Compliant hammerhead tower crane: 250 t*m moment, 50 m jib (5.0 t tip),
    // pick 4.5 t @ 40 m (capacity = min(12, 250/40=6.25) = 6.25 t -> 72% util),
    // hook 65 m > freestanding 50 m with 2 tie-ins, 3.5 m clearance, 16 m/s wind, 180/220 kPa bearing.
    let (status, created) = http_req(
        &base,
        "POST",
        "/api/studio/construction/cranes",
        &editor,
        Some(json!({
            "name": "TC-North-01",
            "phase": "Phase 2 — Superstructure",
            "crane_type": "hammerhead",
            "jib_radius_m": 50.0,
            "rated_load_moment_tm": 250.0,
            "max_capacity_t": 12.0,
            "design_pick_t": 4.5,
            "design_pick_radius_m": 40.0,
            "hook_height_m": 65.0,
            "freestanding_height_m": 50.0,
            "tie_in_count": 2,
            "swing_clearance_m": 3.5,
            "in_service_wind_ms": 16.0,
            "foundation_bearing_kpa": 180.0,
            "allowable_bearing_kpa": 220.0
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create crane failed: {created}");
    let crane = &created["crane"];
    assert_eq!(crane["id"], 1);
    assert!((crane["tip_capacity_t"].as_f64().unwrap() - 5.0).abs() < 0.01);
    assert!((crane["capacity_at_pick_radius_t"].as_f64().unwrap() - 6.25).abs() < 0.01);
    assert_eq!(crane["load_chart_ok"], true);
    assert_eq!(crane["swing_clearance_ok"], true);
    assert_eq!(crane["tie_in_ok"], true);
    assert_eq!(crane["wind_ok"], true);
    assert_eq!(crane["foundation_ok"], true);
    assert_eq!(crane["code_compliant"], true);

    // 2. Non-compliant crane failing all 5 checks
    let (status2, fail_resp) = http_req(
        &base,
        "POST",
        "/api/studio/construction/cranes",
        &editor,
        Some(json!({
            "name": "TC-Overloaded-02",
            "crane_type": "luffing_jib",
            "jib_radius_m": 50.0,
            "rated_load_moment_tm": 250.0,
            "max_capacity_t": 12.0,
            "design_pick_t": 7.5,
            "design_pick_radius_m": 40.0,
            "hook_height_m": 70.0,
            "freestanding_height_m": 50.0,
            "tie_in_count": 0,
            "swing_clearance_m": 1.2,
            "in_service_wind_ms": 24.0,
            "foundation_bearing_kpa": 260.0,
            "allowable_bearing_kpa": 220.0
        })),
    )
    .await;
    assert_eq!(status2, StatusCode::CREATED);
    let c2 = &fail_resp["crane"];
    assert_eq!(c2["load_chart_ok"], false);
    assert_eq!(c2["swing_clearance_ok"], false);
    assert_eq!(c2["tie_in_ok"], false);
    assert_eq!(c2["wind_ok"], false);
    assert_eq!(c2["foundation_ok"], false);
    assert_eq!(c2["code_compliant"], false);
    assert!(c2["warnings"].as_array().unwrap().len() >= 5);

    // 3. Viewer RBAC: POST blocked (403), GET allowed (200)
    let (v_post, _) = http_req(
        &base,
        "POST",
        "/api/studio/construction/cranes",
        &viewer,
        Some(json!({
            "name": "TC-Viewer",
            "crane_type": "hammerhead",
            "jib_radius_m": 40.0,
            "rated_load_moment_tm": 200.0,
            "max_capacity_t": 10.0,
            "design_pick_t": 3.0,
            "design_pick_radius_m": 30.0,
            "hook_height_m": 40.0,
            "freestanding_height_m": 50.0,
            "swing_clearance_m": 4.0,
            "foundation_bearing_kpa": 150.0,
            "allowable_bearing_kpa": 200.0
        })),
    )
    .await;
    assert_eq!(v_post, StatusCode::FORBIDDEN);

    let (v_get, list) = http_req(&base, "GET", "/api/studio/construction/cranes", &viewer, None).await;
    assert_eq!(v_get, StatusCode::OK);
    assert_eq!(list["count"], 2);

    // 4. Delete + Undo + Redo
    let (del_s, _) = http_req(&base, "DELETE", "/api/studio/construction/cranes/2", &editor, None).await;
    assert_eq!(del_s, StatusCode::OK);
    let (_, after_del) = http_req(&base, "GET", "/api/studio/construction/cranes", &editor, None).await;
    assert_eq!(after_del["count"], 1);

    let (undo_s, _) = http_req(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(undo_s, StatusCode::OK);
    let (_, after_undo) = http_req(&base, "GET", "/api/studio/construction/cranes", &editor, None).await;
    assert_eq!(after_undo["count"], 2);

    let (redo_s, _) = http_req(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(redo_s, StatusCode::OK);
    let (_, after_redo) = http_req(&base, "GET", "/api/studio/construction/cranes", &editor, None).await;
    assert_eq!(after_redo["count"], 1);
}

#[tokio::test]
async fn phase82_shoring_scaffolding_osha_1926_451_and_aci_347_formwork() {
    let (_dir, base, _admin, editor, _viewer) = spawn_test_server().await;

    // 1. OSHA 1926.451 medium-duty supported scaffold (2.40 kPa limit, 4:1 SF):
    // applied = 2.2 kPa <= 2.4 kPa, ultimate = 10.0 kPa -> SF = 4.545 >= 4.0 -> PASS
    let (s1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/construction/shoring",
        &editor,
        Some(json!({
            "name": "SF-Facade-Scaffold-01",
            "system_type": "supported_scaffold",
            "duty_class": "medium",
            "applied_load_kpa": 2.2,
            "ultimate_capacity_kpa": 10.0
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "scaffold create failed: {r1}");
    assert_eq!(r1["shoring"]["duty_ok"], true);
    assert_eq!(r1["shoring"]["safety_factor_ok"], true);
    assert_eq!(r1["shoring"]["code_compliant"], true);

    // 2. Scaffold failing 4:1 SF (SF = 3.0 < 4.0) and exceeding light duty (1.5 > 1.2 kPa)
    let (s2, r2) = http_req(
        &base,
        "POST",
        "/api/studio/construction/shoring",
        &editor,
        Some(json!({
            "name": "SF-Scaffold-UnderSF",
            "system_type": "supported_scaffold",
            "duty_class": "light",
            "applied_load_kpa": 1.5,
            "ultimate_capacity_kpa": 4.5
        })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);
    assert_eq!(r2["shoring"]["duty_ok"], false);
    assert_eq!(r2["shoring"]["safety_factor_ok"], false);
    assert_eq!(r2["shoring"]["code_compliant"], false);

    // 3. ACI 347R-14 wall formwork: R=1.8 m/hr <= 2.1, h=3.6 m <= 4.2, T=20 C, Cw=1.0, Cc=1.0
    // p_max = 7.2 + 785 * 1.8 / 37.8 = 44.58 kPa (< p_hydro = 24 * 3.6 = 86.4 kPa, >= 30 kPa).
    // Ultimate capacity = 110 kPa -> SF = 2.47 >= 2.0 -> PASS
    let (s3, r3) = http_req(
        &base,
        "POST",
        "/api/studio/construction/shoring",
        &editor,
        Some(json!({
            "name": "SF-CoreWall-Form-01",
            "system_type": "wall_formwork",
            "applied_load_kpa": 0.0,
            "ultimate_capacity_kpa": 110.0,
            "pour_height_m": 3.6,
            "pour_rate_m_hr": 1.8,
            "concrete_temp_c": 20.0,
            "unit_weight_kn_m3": 24.0,
            "c_w": 1.0,
            "c_c": 1.0
        })),
    )
    .await;
    assert_eq!(s3, StatusCode::CREATED, "wall formwork failed: {r3}");
    let p_lat = r3["shoring"]["lateral_pressure_kpa"].as_f64().unwrap();
    assert!((p_lat - 44.58).abs() < 0.25, "expected ~44.58 kPa, got {p_lat}");
    assert_eq!(r3["shoring"]["safety_factor_ok"], true);
    assert_eq!(r3["shoring"]["code_compliant"], true);

    // 4. Slab shoring/reshoring failing reshoring_levels (1 < 2) and SF (2.0 < 2.5)
    let (s4, r4) = http_req(
        &base,
        "POST",
        "/api/studio/construction/shoring",
        &editor,
        Some(json!({
            "name": "SF-Slab-Reshore-Fail",
            "system_type": "slab_shoring_reshoring",
            "applied_load_kpa": 12.0,
            "ultimate_capacity_kpa": 24.0,
            "reshoring_levels": 1,
            "min_reshoring_levels": 2
        })),
    )
    .await;
    assert_eq!(s4, StatusCode::CREATED);
    assert_eq!(r4["shoring"]["safety_factor_ok"], false);
    assert_eq!(r4["shoring"]["reshoring_ok"], false);
    assert_eq!(r4["shoring"]["code_compliant"], false);
}

#[tokio::test]
async fn phase82_site_logistics_haul_roads_laydown_and_gate_throughput() {
    let (_dir, base, _admin, editor, _viewer) = spawn_test_server().await;

    // 1. Compliant two-way haul road: 8.0 m >= 7.3 m, R = 14.0 m >= 12.0 m, grade 6.0% <= 10.0%
    let (s1, r1) = http_req(
        &base,
        "POST",
        "/api/studio/construction/logistics",
        &editor,
        Some(json!({
            "name": "SL-Main-Haul-01",
            "zone_type": "haul_road_two_way",
            "road_width_m": 8.0,
            "turning_radius_m": 14.0,
            "road_grade_pct": 6.0,
            "allowable_bearing_kpa": 150.0
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "haul road failed: {r1}");
    assert_eq!(r1["logistics"]["geometry_ok"], true);
    assert_eq!(r1["logistics"]["code_compliant"], true);

    // 2. Non-compliant gate staging + laydown: narrow road (3.5 < 4.0), tight turn (10 < 12), steep grade (12 > 10),
    // overbearing (190 > 150 kPa), gate congested (11/12 = 91.7% > 85%)
    let (s2, r2) = http_req(
        &base,
        "POST",
        "/api/studio/construction/logistics",
        &editor,
        Some(json!({
            "name": "SL-East-Gate-Congested",
            "zone_type": "gate_staging",
            "road_width_m": 3.5,
            "turning_radius_m": 10.0,
            "road_grade_pct": 12.0,
            "laydown_area_m2": 400.0,
            "laydown_load_kpa": 190.0,
            "allowable_bearing_kpa": 150.0,
            "peak_trucks_per_hr": 11.0,
            "gate_capacity_trucks_hr": 12.0
        })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);
    assert_eq!(r2["logistics"]["geometry_ok"], false);
    assert_eq!(r2["logistics"]["bearing_ok"], false);
    assert_eq!(r2["logistics"]["throughput_ok"], false);
    assert_eq!(r2["logistics"]["code_compliant"], false);
}

#[tokio::test]
async fn phase82_mcp_249_tools_rbac_and_strict_contracts() {
    let (_dir, base, _admin, editor, viewer) = spawn_test_server().await;

    // tools/list returns exact 249 tools including #247, #248, #249
    let (status, list_resp) = http_req(
        &base,
        "POST",
        "/api/studio/mcp",
        &viewer,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 285, "expected 285 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_manage_tower_cranes"));
    assert!(names.contains(&"revcraft_manage_shoring_formwork"));
    assert!(names.contains(&"revcraft_manage_site_logistics"));

    // MCP create/list parity for all 3 tools
    let (_, tc_add) = call_mcp(
        &base,
        &editor,
        "revcraft_manage_tower_cranes",
        json!({
            "action": "create",
            "name": "TC-MCP-01",
            "crane_type": "hammerhead",
            "jib_radius_m": 45.0,
            "rated_load_moment_tm": 225.0,
            "max_capacity_t": 10.0,
            "design_pick_t": 4.0,
            "design_pick_radius_m": 35.0,
            "hook_height_m": 45.0,
            "freestanding_height_m": 50.0,
            "swing_clearance_m": 3.0,
            "foundation_bearing_kpa": 160.0,
            "allowable_bearing_kpa": 200.0
        }),
    )
    .await;
    assert!(tc_add["error"].is_null(), "tc_add err: {tc_add}");
    assert_eq!(tc_add["result"]["structuredContent"]["crane"]["code_compliant"], true);

    let (_, sf_add) = call_mcp(
        &base,
        &editor,
        "revcraft_manage_shoring_formwork",
        json!({
            "action": "create",
            "name": "SF-MCP-01",
            "system_type": "supported_scaffold",
            "duty_class": "medium",
            "applied_load_kpa": 2.0,
            "ultimate_capacity_kpa": 9.0
        }),
    )
    .await;
    assert!(sf_add["error"].is_null(), "sf_add err: {sf_add}");
    assert_eq!(sf_add["result"]["structuredContent"]["shoring"]["code_compliant"], true);

    let (_, sl_add) = call_mcp(
        &base,
        &editor,
        "revcraft_manage_site_logistics",
        json!({
            "action": "create",
            "name": "SL-MCP-01",
            "zone_type": "laydown_yard",
            "laydown_area_m2": 600.0,
            "laydown_load_kpa": 110.0,
            "allowable_bearing_kpa": 150.0
        }),
    )
    .await;
    assert!(sl_add["error"].is_null(), "sl_add err: {sl_add}");
    assert_eq!(sl_add["result"]["structuredContent"]["logistics"]["code_compliant"], true);

    // Viewer can list via MCP but cannot create
    let (_, v_list) = call_mcp(&base, &viewer, "revcraft_manage_tower_cranes", json!({ "action": "list" })).await;
    assert!(v_list["error"].is_null(), "viewer list failed: {v_list}");
    assert_eq!(v_list["result"]["structuredContent"]["count"], 1);

    let (_, v_create) = call_mcp(
        &base,
        &viewer,
        "revcraft_manage_tower_cranes",
        json!({
            "action": "create",
            "name": "TC-Blocked",
            "crane_type": "hammerhead",
            "jib_radius_m": 40.0,
            "rated_load_moment_tm": 200.0,
            "max_capacity_t": 10.0,
            "design_pick_t": 3.0,
            "design_pick_radius_m": 30.0,
            "hook_height_m": 40.0,
            "freestanding_height_m": 50.0,
            "swing_clearance_m": 3.0,
            "foundation_bearing_kpa": 150.0,
            "allowable_bearing_kpa": 200.0
        }),
    )
    .await;
    assert!(v_create["error"].is_object() || v_create["result"]["isError"] == true, "viewer create should fail: {v_create}");

    // deny_unknown_fields check
    let (_, unk) = call_mcp(&base, &viewer, "revcraft_manage_site_logistics", json!({ "action": "list", "bogus_field": 123 })).await;
    assert!(unk["error"].is_object() || unk["result"]["isError"] == true);
}

#[tokio::test]
async fn phase82_dos_512_caps_and_scene_reset() {
    let (_dir, base, admin, editor, _viewer) = spawn_test_server().await;

    for i in 1..=512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/construction/cranes",
            &editor,
            Some(json!({
                "name": format!("TC-{i}"),
                "crane_type": "hammerhead",
                "jib_radius_m": 40.0,
                "rated_load_moment_tm": 200.0,
                "max_capacity_t": 10.0,
                "design_pick_t": 3.0,
                "design_pick_radius_m": 30.0,
                "hook_height_m": 40.0,
                "freestanding_height_m": 50.0,
                "swing_clearance_m": 3.0,
                "foundation_bearing_kpa": 150.0,
                "allowable_bearing_kpa": 200.0
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (cap_st, _) = http_req(
        &base,
        "POST",
        "/api/studio/construction/cranes",
        &editor,
        Some(json!({
            "name": "TC-513",
            "crane_type": "hammerhead",
            "jib_radius_m": 40.0,
            "rated_load_moment_tm": 200.0,
            "max_capacity_t": 10.0,
            "design_pick_t": 3.0,
            "design_pick_radius_m": 30.0,
            "hook_height_m": 40.0,
            "freestanding_height_m": 50.0,
            "swing_clearance_m": 3.0,
            "foundation_bearing_kpa": 150.0,
            "allowable_bearing_kpa": 200.0
        })),
    )
    .await;
    assert_eq!(cap_st, StatusCode::BAD_REQUEST);

    let (reset_st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &admin, None).await;
    assert_eq!(reset_st, StatusCode::OK);

    let (_, list_tc) = http_req(&base, "GET", "/api/studio/construction/cranes", &editor, None).await;
    assert_eq!(list_tc["count"], 0);
}
