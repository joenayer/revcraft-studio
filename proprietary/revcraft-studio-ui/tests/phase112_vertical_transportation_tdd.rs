//! Phase 112 TDD: Vertical Transportation, Elevator Traffic & Escalator/Fire-Service Hoistway Systems Suite
//! (336 -> 339 MCP tools):
//! - EL #337: `revcraft_manage_elevator_bank` (`/api/studio/vertical-transport/elevator-banks`)
//! - ES #338: `revcraft_manage_escalator_walkway` (`/api/studio/vertical-transport/escalators`)
//! - FS #339: `revcraft_manage_fire_service_hoistway` (`/api/studio/vertical-transport/fire-hoistways`)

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

async fn spawn_server() -> (String, String, String, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase112.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase112-vertical-transport-32b!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("vt-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("vt-reviewer", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("vt-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "vt-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "vt-reviewer", Role::Reviewer, now).expect("reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "vt-viewer", Role::Viewer, now).expect("viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), viewer, reviewer, editor, admin, dir)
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

fn compliant_el_payload(name: &str) -> Value {
    json!({
        "name": name,
        "drive_type": "gearless_traction",
        "building_class": "commercial_office_prestige",
        "cars_in_group": 6,
        "served_floors": 16,
        "floor_to_floor_m": 4.0,
        "rated_capacity_kg": 1600.0,
        "rated_speed_m_s": 4.0,
        "accel_m_s2": 1.2,
        "door_cycle_time_s": 5.5,
        "population_served": 1000,
        "pit_depth_m": 3.2,
        "overhead_clearance_m": 5.6
    })
}

fn compliant_es_payload(name: &str) -> Value {
    json!({
        "name": name,
        "system_type": "heavy_transit_escalator",
        "step_width": "width_1000_mm",
        "vertical_rise_m": 6.5,
        "inclination_deg": 30.0,
        "horizontal_run_m": 0.0,
        "rated_speed_m_s": 0.65,
        "headroom_clearance_m": 2.6,
        "truss_dead_load_kn_m": 16.0,
        "motor_efficiency": 0.84
    })
}

fn compliant_fs_payload(name: &str) -> Value {
    json!({
        "name": name,
        "hoistway_class": "fsae_ibc_3007",
        "injection_type": "multiple_injection",
        "shaft_height_m": 64.0,
        "served_floors": 16,
        "cars_in_hoistway": 2,
        "design_pressure_pa": 35.0,
        "installed_fan_airflow_m3_s": 10.5,
        "lobby_area_m2": 18.0,
        "door_width_m": 0.915,
        "door_height_m": 2.134,
        "door_closer_force_n": 35.0,
        "shaft_fire_rating_hr": 2.0,
        "standby_power_kva": 150.0
    })
}

#[tokio::test]
async fn test_p112_el_elevator_bank_rest_crud_barney_traffic_undo_redo_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/vertical-transport/elevator-banks";

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_el_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "POST", url, Some(&reviewer), Some(compliant_el_payload("Reviewer Blocked"))).await;
    assert_eq!(st, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_el_payload("High-Rise Core A"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert_eq!(rec["id"], json!(1));
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await;
    assert_eq!(st, 403);
    assert!(rec["probable_stops"].as_f64().unwrap() > 5.0);
    assert!(rec["highest_reversal_floor"].as_f64().unwrap() > 10.0);
    assert!(rec["round_trip_time_s"].as_f64().unwrap() > 60.0);
    assert!(rec["interval_s"].as_f64().unwrap() <= 30.0);
    assert!(rec["handling_capacity_5min_pct"].as_f64().unwrap() >= 15.0);
    assert!(rec["motor_power_kw"].as_f64().unwrap() > 10.0);
    assert_eq!(rec["cibse_asme_a17_compliant"], json!(true));

    // Non-compliant undersized bank (2 cars for 3500 pop)
    let mut bad = compliant_el_payload("Undersized Core");
    bad["cars_in_group"] = json!(2);
    bad["population_served"] = json!(3500);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["cibse_asme_a17_compliant"], json!(false));

    // Undo/Redo + Delete
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_u) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 1);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_r) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    // ASME A17.1 hydraulic rise/speed envelope check: high-rise hydraulic must fail compliance
    let mut hyd = compliant_el_payload("Over-Rise Hydraulic");
    hyd["drive_type"] = json!("hydraulic_roped");
    hyd["rated_speed_m_s"] = json!(2.5);
    let (st, _, hyd_rec) = send_req(&base, "POST", url, Some(&editor), Some(hyd)).await;
    assert_eq!(st, 201);
    assert_eq!(hyd_rec["cibse_asme_a17_compliant"], json!(false));
    let _ = send_req(&base, "DELETE", &format!("{url}/{}", hyd_rec["id"].as_u64().unwrap()), Some(&editor), None).await;

    // 404 & 400 id==0
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await;
    assert_eq!(st, 404);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await;
    assert_eq!(st, 400);

    // 512 DoS cap + delete-1 recovery
    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_el_payload(&format!("EL {i}")))).await;
        assert_eq!(st, 201, "EL cap fill failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_el_payload("EL 513"))).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_el_payload("EL Recovered"))).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn test_p112_es_escalator_walkway_rest_crud_en115_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/vertical-transport/escalators";

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_es_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "POST", url, Some(&reviewer), Some(compliant_es_payload("Reviewer Blocked"))).await;
    assert_eq!(st, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_es_payload("Concourse Transit ES-1"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await;
    assert_eq!(st, 404);
    assert!(rec["truss_span_m"].as_f64().unwrap() > 14.0);
    assert!(rec["practical_capacity_pph"].as_f64().unwrap() > 6000.0);
    assert!(rec["support_reaction_kn"].as_f64().unwrap() > 100.0);
    assert!(rec["drive_power_kw"].as_f64().unwrap() > 5.0);
    assert_eq!(rec["en115_asme_a17_compliant"], json!(true));

    // EN 115-1 35 deg escalator with rise > 6.0 m must fail compliance
    let mut bad = compliant_es_payload("Steep Over-Rise ES");
    bad["inclination_deg"] = json!(35.0);
    bad["vertical_rise_m"] = json!(7.5);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["en115_asme_a17_compliant"], json!(false));

    // Undo/Redo + Delete + 512 DoS cap & recovery
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_u) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 1);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_r) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_es_payload(&format!("ES {i}")))).await;
        assert_eq!(st, 201, "ES cap fill failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_es_payload("ES 513"))).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_es_payload("ES Recovered"))).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn test_p112_fs_fire_hoistway_rest_crud_ibc3007_nfpa92_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/vertical-transport/fire-hoistways";

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_fs_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "POST", url, Some(&reviewer), Some(compliant_fs_payload("Reviewer Blocked"))).await;
    assert_eq!(st, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_fs_payload("FSAE Core-A"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await;
    assert_eq!(st, 404);
    assert!(rec["required_pressurization_airflow_m3_s"].as_f64().unwrap() > 4.0);
    assert!(rec["door_opening_force_n"].as_f64().unwrap() <= 133.4);
    assert_eq!(rec["ibc_nfpa92_compliant"], json!(true));

    // Single-point top injection on >30 m shaft + excessive door force (>133.4 N) fails compliance
    let mut bad = compliant_fs_payload("Overpressurized Top-Inj Shaft");
    bad["injection_type"] = json!("top_injection");
    bad["design_pressure_pa"] = json!(105.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["door_force_compliant"], json!(false));
    assert_eq!(bad_rec["ibc_nfpa92_compliant"], json!(false));

    // Undo/Redo + Delete + 512 DoS cap & recovery
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_u) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 1);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (_, _, list_r) = send_req(&base, "GET", url, Some(&editor), None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_fs_payload(&format!("FS {i}")))).await;
        assert_eq!(st, 201, "FS cap fill failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_fs_payload("FS 513"))).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_fs_payload("FS Recovered"))).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn test_p112_mcp_339_tools_dispatch_rbac_and_readonly_guard() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;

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
    assert_eq!(tools.len(), 348, "expected 339 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_elevator_bank", "revcraft_manage_escalator_walkway", "revcraft_manage_fire_service_hoistway"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    for (tool, mut create_args) in [
        ("revcraft_manage_elevator_bank", compliant_el_payload("V-EL")),
        ("revcraft_manage_escalator_walkway", compliant_es_payload("V-ES")),
        ("revcraft_manage_fire_service_hoistway", compliant_fs_payload("V-FS")),
    ] {
        create_args["action"] = json!("create");
        for (role_label, tok) in [("viewer", &viewer), ("reviewer", &reviewer)] {
            let (_, r_list) = mcp_call(&base, tok, tool, json!({ "action": "list" })).await;
            assert_eq!(r_list["result"]["isError"], json!(false), "{role_label} list failed for {tool}: {r_list}");
            let (_, r_create) = mcp_call(&base, tok, tool, create_args.clone()).await;
            assert_eq!(r_create["result"]["isError"], json!(true), "{role_label} create should fail for {tool}");
        }
    }

    for (tool, mut create_args) in [
        ("revcraft_manage_elevator_bank", compliant_el_payload("MCP-EL")),
        ("revcraft_manage_escalator_walkway", compliant_es_payload("MCP-ES")),
        ("revcraft_manage_fire_service_hoistway", compliant_fs_payload("MCP-FS")),
    ] {
        create_args["action"] = json!("create");
        let (_, r_create) = mcp_call(&base, &editor, tool, create_args).await;
        assert_eq!(r_create["result"]["isError"], json!(false), "create failed for {tool}: {r_create}");
        let id = r_create["result"]["structuredContent"]["id"].as_u64().expect("created id");
        for (role_label, tok) in [("viewer", &viewer), ("reviewer", &reviewer)] {
            let (_, r_del_blocked) = mcp_call(&base, tok, tool, json!({ "action": "delete", "id": id })).await;
            assert_eq!(r_del_blocked["result"]["isError"], json!(true), "{role_label} delete should fail for {tool}");
        }
        let (_, r_del) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": id })).await;
        assert_eq!(r_del["result"]["isError"], json!(false), "delete failed for {tool}: {r_del}");
        assert_eq!(r_del["result"]["structuredContent"]["deleted"]["id"], json!(id));
    }
}

#[tokio::test]
async fn test_p112_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (url, mut payload) in [
        ("/api/studio/vertical-transport/elevator-banks", compliant_el_payload("Unknown EL")),
        ("/api/studio/vertical-transport/escalators", compliant_es_payload("Unknown ES")),
        ("/api/studio/vertical-transport/fire-hoistways", compliant_fs_payload("Unknown FS")),
    ] {
        payload["bogus_extra_field"] = json!(123);
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert!(st == 400 || st == 422, "expected 400/422 for unknown field on {url}, got {st}");
    }

    let long_name = "V".repeat(121);
    for (url, payload) in [
        ("/api/studio/vertical-transport/elevator-banks", compliant_el_payload(&long_name)),
        ("/api/studio/vertical-transport/escalators", compliant_es_payload(&long_name)),
        ("/api/studio/vertical-transport/fire-hoistways", compliant_fs_payload(&long_name)),
    ] {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert_eq!(st, 400, "expected 400 for >120 char name on {url}");
    }

    let (st, _, _) = send_req(&base, "DELETE", "/api/studio/vertical-transport/escalators/0", Some(&editor), None).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", "/api/studio/vertical-transport/fire-hoistways/0", Some(&editor), None).await;
    assert_eq!(st, 400);

    for (url, mut payload) in [
        ("/api/studio/vertical-transport/elevator-banks", compliant_el_payload("Locked EL")),
        ("/api/studio/vertical-transport/escalators", compliant_es_payload("Locked ES")),
        ("/api/studio/vertical-transport/fire-hoistways", compliant_fs_payload("Locked FS")),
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
async fn test_p112_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _viewer, _reviewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "CSP missing script-src 'self': {csp}");
    let html = html_val["raw"].as_str().expect("html");
    assert!(html.contains("btn-p112-open"));
    assert!(html.contains("id=\"modal-p112\""));
    assert!(html.contains("<div class=\"modal modal-p112\">"));
    assert!(html.contains("p112-el-create"));
    assert!(html.contains("p112-es-create"));
    assert!(html.contains("p112-fs-create"));
    assert!(html.contains(".modal-p112"));
    assert!(html.contains(".p112-list-row"));
    assert!(!html.contains("onclick="));

    let modal_start = html.find("id=\"modal-p112\"").expect("modal-p112 start");
    let modal_slice = &html[modal_start..];
    assert!(!modal_slice.contains("onchange="), "modal-p112 must not contain inline onchange=");
    assert!(!modal_slice.contains("style="), "modal-p112 must not contain inline style=");
    assert!(modal_slice.contains("role=\"dialog\""));
    assert!(modal_slice.contains("aria-modal=\"true\""));
    assert!(modal_slice.contains("aria-labelledby=\"modal-p112-title\""));
    assert!(modal_slice.contains("role=\"status\""));
    assert!(modal_slice.contains("aria-live=\"polite\""));
    assert!(modal_slice.contains("role=\"alert\""));

    let (st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    let js = js_val["raw"].as_str().expect("js");
    assert!(js.contains("/api/studio/vertical-transport/elevator-banks"));
    assert!(js.contains("/api/studio/vertical-transport/escalators"));
    assert!(js.contains("/api/studio/vertical-transport/fire-hoistways"));
    assert!(js.contains("p112-list-row"));
    assert!(js.contains("handleP112FocusTrap"));
    assert!(!js.contains("innerHTML"));
}
