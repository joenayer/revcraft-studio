//! Phase 111 TDD: Commercial Kitchen, Exhaust Hood Ventilation & Grease/Fire Suppression Systems Suite
//! (333 -> 336 MCP tools):
//! - KH #334: `revcraft_manage_kitchen_exhaust_hood` (`/api/studio/kitchen/exhaust-hoods`)
//! - GI #335: `revcraft_manage_grease_interceptor` (`/api/studio/kitchen/grease-interceptors`)
//! - KF #336: `revcraft_manage_kitchen_fire_suppression` (`/api/studio/kitchen/fire-suppression`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase111.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase111-kitchen-mep-32bytes-key".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("kitchen-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("kitchen-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "kitchen-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "kitchen-viewer", Role::Viewer, now).expect("viewer");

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

async fn mcp_call(base: &str, token: &str, tool: &str, args: Value) -> (u16, Value) {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": args }
    });
    let (st, _, val) = send_req(base, "POST", "/api/studio/mcp", Some(token), Some(body)).await;
    (st, val)
}

fn compliant_kh_payload(name: &str) -> Value {
    json!({
        "name": name,
        "hood_type": "type_i_wall_canopy",
        "duty_class": "heavy_duty",
        "hood_length_m": 3.6,
        "hood_width_m": 1.35,
        "hood_overhang_mm": 200.0,
        "exhaust_airflow_l_s": 2600.0,
        "makeup_air_l_s": 2210.0,
        "duct_width_mm": 650.0,
        "duct_height_mm": 500.0,
        "duct_length_m": 24.0,
        "fitting_loss_coeff_sum": 4.2,
        "filter_pressure_drop_pa": 140.0,
        "fan_efficiency": 0.68
    })
}

fn compliant_gi_payload(name: &str) -> Value {
    json!({
        "name": name,
        "interceptor_type": "gravity_exterior_tank",
        "facility_class": "full_service_restaurant",
        "fixture_unit_dfu": 28,
        "peak_influent_flow_l_s": 3.2,
        "interceptor_liquid_vol_l": 7500.0,
        "rated_flow_capacity_l_s": 4.5,
        "fog_storage_capacity_kg": 500.0,
        "daily_meals_served": 400,
        "pumpout_interval_days": 30,
        "influent_temp_c": 48.0,
        "drain_pipe_dn_mm": 75.0,
        "drain_pipe_length_m": 22.0
    })
}

fn compliant_kf_payload(name: &str) -> Value {
    json!({
        "name": name,
        "agent": "potassium_carbonate_wet_chem",
        "hazard_class": "deep_fat_fryer_line",
        "hood_length_m": 3.6,
        "protected_appliances_count": 6,
        "duct_exhaust_collars_count": 2,
        "installed_flow_points": 30,
        "installed_agent_volume_l": 105.0,
        "discharge_duration_s": 45.0,
        "fuel_electric_shunt_interlock": true,
        "manual_pull_distance_m": 5.5,
        "class_k_extinguisher_distance_m": 6.5
    })
}

#[tokio::test]
async fn test_p111_kh_exhaust_hood_rest_crud_physics_undo_redo_and_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/kitchen/exhaust-hoods";

    // Empty list
    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    // Viewer blocked on POST
    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_kh_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);

    // Editor creates compliant Type I heavy-duty wall canopy hood
    let (st, _, created) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kh_payload("Main Cookline Hood-1"))).await;
    assert_eq!(st, 201, "created: {created}");
    let id = created["id"].as_u64().expect("id");
    assert_eq!(id, 1);
    assert!(created["min_exhaust_l_s"].as_f64().unwrap() > 2200.0);
    assert!(created["duct_velocity_m_s"].as_f64().unwrap() >= 2.54);
    assert!(created["duct_velocity_m_s"].as_f64().unwrap() <= 12.7);
    assert!(created["huebscher_equiv_diam_mm"].as_f64().unwrap() > 500.0);
    assert!(created["altshul_tsal_friction"].as_f64().unwrap() > 0.01);
    assert!(created["fan_static_pressure_pa"].as_f64().unwrap() > 150.0);
    assert!(created["fan_shaft_power_kw"].as_f64().unwrap() > 0.5);
    assert!(created["makeup_air_ratio_pct"].as_f64().unwrap() >= 80.0);
    assert_eq!(created["ashrae_154_nfpa_96_compliant"], json!(true));

    // Non-compliant under-ventilated & low-overhang hood
    let mut bad = compliant_kh_payload("Under-Ventilated Hood");
    bad["exhaust_airflow_l_s"] = json!(1200.0);
    bad["hood_overhang_mm"] = json!(50.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["ashrae_154_nfpa_96_compliant"], json!(false));

    // Undo removes record #2, Redo restores it
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_after_undo) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_after_undo.as_array().unwrap().len(), 1);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_after_redo) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_after_redo.as_array().unwrap().len(), 2);

    // Delete returns { "deleted": removed }
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    // Axis 1 P1 regression: Type II condensate hood MUST NOT be compliant for heavy/extra-heavy grease duty
    for bad_duty in ["heavy_duty", "extra_heavy_duty"] {
        let mut t2 = compliant_kh_payload(&format!("TypeII-{bad_duty}"));
        t2["hood_type"] = json!("type_ii_condensate");
        t2["duty_class"] = json!(bad_duty);
        let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(t2)).await;
        assert_eq!(st, 201);
        assert_eq!(rec["ashrae_154_nfpa_96_compliant"], json!(false), "Type II + {bad_duty} must fail IMC/NFPA 96");
        let rid = rec["id"].as_u64().unwrap();
        let (st_d, _, _) = send_req(&base, "DELETE", &format!("{url}/{rid}"), Some(&editor), None).await;
        assert_eq!(st_d, 200);
    }

    // Exact IMC §507.2.5 overhang boundary: 152.3 mm fails, 152.4 mm passes
    let mut ov_fail = compliant_kh_payload("Overhang-152.3");
    ov_fail["hood_overhang_mm"] = json!(152.3);
    let (st, _, rec_f) = send_req(&base, "POST", url, Some(&editor), Some(ov_fail)).await;
    assert_eq!(st, 201);
    assert_eq!(rec_f["ashrae_154_nfpa_96_compliant"], json!(false));
    let _ = send_req(&base, "DELETE", &format!("{url}/{}", rec_f["id"].as_u64().unwrap()), Some(&editor), None).await;

    let mut ov_pass = compliant_kh_payload("Overhang-152.4");
    ov_pass["hood_overhang_mm"] = json!(152.4);
    let (st, _, rec_p) = send_req(&base, "POST", url, Some(&editor), Some(ov_pass)).await;
    assert_eq!(st, 201);
    assert_eq!(rec_p["ashrae_154_nfpa_96_compliant"], json!(true));
    let _ = send_req(&base, "DELETE", &format!("{url}/{}", rec_p["id"].as_u64().unwrap()), Some(&editor), None).await;

    // 404 on missing id, 400 on id == 0
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await;
    assert_eq!(st, 404);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await;
    assert_eq!(st, 400);

    // 512 DoS cap + delete-1 recovery
    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kh_payload(&format!("Hood {i}")))).await;
        assert_eq!(st, 201, "failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kh_payload("Hood 513"))).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kh_payload("Hood Recovered"))).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn test_p111_gi_grease_interceptor_rest_crud_hydraulics_and_fog() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/kitchen/grease-interceptors";

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_gi_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);

    // Compliant gravity exterior grease interceptor
    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_gi_payload("GI-Exterior-01"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["retention_time_min"].as_f64().unwrap() >= 30.0);
    assert!(rec["fog_generated_kg"].as_f64().unwrap() > 100.0);
    assert!(rec["fog_utilization_pct"].as_f64().unwrap() <= 100.0);
    assert!(rec["drain_velocity_m_s"].as_f64().unwrap() >= 0.60);
    assert!(rec["reynolds_number"].as_f64().unwrap() > 4000.0);
    assert!(rec["darcy_friction_factor"].as_f64().unwrap() > 0.01);
    assert!(rec["friction_head_loss_m"].as_f64().unwrap() > 0.0);
    assert_eq!(rec["ipc_pdi_g101_compliant"], json!(true));

    // Non-compliant scalding effluent (>60 C) & low retention time
    let mut bad = compliant_gi_payload("Hot Undersized GI");
    bad["influent_temp_c"] = json!(75.0);
    bad["interceptor_liquid_vol_l"] = json!(2000.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["temp_compliant"], json!(false));
    assert_eq!(bad_rec["ipc_pdi_g101_compliant"], json!(false));

    // Undo/Redo + Delete + 512 DoS cap & recovery
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_after_undo) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_after_undo.as_array().unwrap().len(), 1);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_after_redo) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_after_redo.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_gi_payload(&format!("GI {i}")))).await;
        assert_eq!(st, 201, "GI cap fill failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_gi_payload("GI 513"))).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_gi_payload("GI Recovered"))).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn test_p111_kf_fire_suppression_rest_crud_ul300_and_interlock() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/kitchen/fire-suppression";

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_kf_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);

    // Compliant UL 300 wet-chemical suppression system
    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kf_payload("KF-Ansul-Line-01"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert_eq!(rec["required_flow_points"], json!(24));
    assert!(rec["required_agent_volume_l"].as_f64().unwrap() > 40.0);
    assert!(rec["agent_discharge_rate_l_s"].as_f64().unwrap() > 1.0);
    assert!(rec["cylinder_count_3gal_equiv"].as_u64().unwrap() >= 1);
    assert_eq!(rec["interlock_compliant"], json!(true));
    assert_eq!(rec["nfpa_96_ul300_compliant"], json!(true));

    // Non-compliant missing fuel/electric shunt-trip interlock & short discharge
    let mut bad = compliant_kf_payload("No-Interlock KF");
    bad["fuel_electric_shunt_interlock"] = json!(false);
    bad["discharge_duration_s"] = json!(18.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["interlock_compliant"], json!(false));
    assert_eq!(bad_rec["nfpa_96_ul300_compliant"], json!(false));

    // Undo/Redo + Delete + 512 DoS cap & recovery
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_after_undo) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_after_undo.as_array().unwrap().len(), 1);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_after_redo) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_after_redo.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kf_payload(&format!("KF {i}")))).await;
        assert_eq!(st, 201, "KF cap fill failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kf_payload("KF 513"))).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_kf_payload("KF Recovered"))).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn test_p111_mcp_336_tools_dispatch_rbac_and_readonly_guard() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // tools/list == 336
    let (st, _, resp) = send_req(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, 200);
    let tools = resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 366, "expected 336 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_kitchen_exhaust_hood", "revcraft_manage_grease_interceptor", "revcraft_manage_kitchen_fire_suppression"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    // Viewer can list, cannot create
    for (tool, mut create_args) in [
        ("revcraft_manage_kitchen_exhaust_hood", compliant_kh_payload("V-KH")),
        ("revcraft_manage_grease_interceptor", compliant_gi_payload("V-GI")),
        ("revcraft_manage_kitchen_fire_suppression", compliant_kf_payload("V-KF")),
    ] {
        let (_, r_list) = mcp_call(&base, &viewer, tool, json!({ "action": "list" })).await;
        assert_eq!(r_list["result"]["isError"], json!(false), "viewer list failed for {tool}: {r_list}");
        create_args["action"] = json!("create");
        let (_, r_create) = mcp_call(&base, &viewer, tool, create_args).await;
        assert_eq!(r_create["result"]["isError"], json!(true), "viewer create should fail for {tool}");
    }

    // Editor create -> list -> delete round-trip
    for (tool, mut create_args) in [
        ("revcraft_manage_kitchen_exhaust_hood", compliant_kh_payload("MCP-KH")),
        ("revcraft_manage_grease_interceptor", compliant_gi_payload("MCP-GI")),
        ("revcraft_manage_kitchen_fire_suppression", compliant_kf_payload("MCP-KF")),
    ] {
        create_args["action"] = json!("create");
        let (_, r_create) = mcp_call(&base, &editor, tool, create_args).await;
        assert_eq!(r_create["result"]["isError"], json!(false), "create failed for {tool}: {r_create}");
        let id = r_create["result"]["structuredContent"]["id"].as_u64().expect("created id");
        let (_, r_del) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": id })).await;
        assert_eq!(r_del["result"]["isError"], json!(false), "delete failed for {tool}: {r_del}");
        assert_eq!(r_del["result"]["structuredContent"]["deleted"]["id"], json!(id));
    }
}

#[tokio::test]
async fn test_p111_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Unknown fields rejected with 400/422
    for (url, mut payload) in [
        ("/api/studio/kitchen/exhaust-hoods", compliant_kh_payload("Unknown KH")),
        ("/api/studio/kitchen/grease-interceptors", compliant_gi_payload("Unknown GI")),
        ("/api/studio/kitchen/fire-suppression", compliant_kf_payload("Unknown KF")),
    ] {
        payload["bogus_extra_field"] = json!(123);
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert!(st == 400 || st == 422, "expected 400/422 for unknown field on {url}, got {st}");
    }

    // Name > 120 chars rejected with 400
    let long_name = "K".repeat(121);
    for (url, payload) in [
        ("/api/studio/kitchen/exhaust-hoods", compliant_kh_payload(&long_name)),
        ("/api/studio/kitchen/grease-interceptors", compliant_gi_payload(&long_name)),
        ("/api/studio/kitchen/fire-suppression", compliant_kf_payload(&long_name)),
    ] {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert_eq!(st, 400, "expected 400 for >120 char name on {url}");
    }

    // Out-of-range numeric parameter rejected with 400
    let mut oob = compliant_kf_payload("OOB Discharge");
    oob["discharge_duration_s"] = json!(500.0);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/kitchen/fire-suppression", Some(&editor), Some(oob)).await;
    assert_eq!(st, 400);

    // id == 0 rejected with 400 on GI and KF DELETE
    let (st, _, _) = send_req(&base, "DELETE", "/api/studio/kitchen/grease-interceptors/0", Some(&editor), None).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", "/api/studio/kitchen/fire-suppression/0", Some(&editor), None).await;
    assert_eq!(st, 400);

    // Locked record returns 409 CONFLICT on DELETE
    for (url, mut payload) in [
        ("/api/studio/kitchen/exhaust-hoods", compliant_kh_payload("Locked KH")),
        ("/api/studio/kitchen/grease-interceptors", compliant_gi_payload("Locked GI")),
        ("/api/studio/kitchen/fire-suppression", compliant_kf_payload("Locked KF")),
    ] {
        payload["locked"] = json!(true);
        let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert_eq!(st, 201);
        let id = rec["id"].as_u64().expect("id");
        let (st_del, _, _) = send_req(&base, "DELETE", &format!("{url}/{id}"), Some(&editor), None).await;
        assert_eq!(st_del, 409, "expected 409 CONFLICT deleting locked record on {url}");
    }
}

#[tokio::test]
async fn test_p111_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _viewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "CSP missing script-src 'self': {csp}");
    let html = html_val["raw"].as_str().expect("html");
    assert!(html.contains("btn-p111-open"));
    assert!(html.contains("id=\"modal-p111\""));
    assert!(html.contains("<div class=\"modal modal-p111\">"));
    assert!(html.contains("p111-kh-create"));
    assert!(html.contains("p111-gi-create"));
    assert!(html.contains("p111-kf-create"));
    assert!(html.contains(".modal-p111"));
    assert!(html.contains(".p111-list-row"));
    assert!(!html.contains("onclick="));

    let (st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    let js = js_val["raw"].as_str().expect("js");
    assert!(js.contains("/api/studio/kitchen/exhaust-hoods"));
    assert!(js.contains("/api/studio/kitchen/grease-interceptors"));
    assert!(js.contains("/api/studio/kitchen/fire-suppression"));
    assert!(js.contains("aria-describedby"));
    assert!(js.contains("p111-list-row"));
    assert!(!js.contains("innerHTML"));
}
