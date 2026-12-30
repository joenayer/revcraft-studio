//! Phase 113 TDD: Enclosed Parking Garage Ventilation, EV Charging Load Management & EV Fire Protection Suite
//! (339 -> 342 MCP tools):
//! - PG #340: `revcraft_manage_parking_ventilation` (`/api/studio/parking-ev/ventilation`)
//! - EV #341: `revcraft_manage_ev_charging_system` (`/api/studio/parking-ev/ev-charging`)
//! - EF #342: `revcraft_manage_ev_fire_protection` (`/api/studio/parking-ev/fire-protection`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase113.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase113-parking-ev-mep-key-32b!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("ev-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("ev-reviewer", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("ev-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "ev-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "ev-reviewer", Role::Reviewer, now).expect("reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "ev-viewer", Role::Viewer, now).expect("viewer");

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

fn compliant_pg_payload(name: &str) -> Value {
    json!({
        "name": name,
        "ventilation_mode": "demand_controlled_co_no2",
        "fuel_fleet_mix": "mixed_ice_ev_fleet",
        "floor_area_m2": 4000.0,
        "ceiling_height_m": 3.2,
        "total_spaces": 120,
        "peak_activity_pct": 3.0,
        "exhaust_airflow_m3_s": 16.5,
        "makeup_airflow_m3_s": 15.0,
        "static_pressure_pa": 450.0,
        "fan_efficiency": 0.72,
        "co_sensor_count": 10
    })
}

fn compliant_ev_payload(name: &str) -> Value {
    json!({
        "name": name,
        "charger_level": "level2_ac_11kw",
        "load_management": "dynamic_ems_nec625_42",
        "charger_count": 40,
        "service_voltage_v": 480.0,
        "power_factor": 0.98,
        "sharing_ratio": 1.0,
        "ems_diversity_factor": 0.55,
        "ems_setpoint_kw": 250.0,
        "transformer_kva": 500.0,
        "feeder_length_m": 60.0,
        "conductor_r_ohm_per_km": 0.08,
        "ada_ev_stalls": 2
    })
}

fn compliant_ef_payload(name: &str) -> Value {
    json!({
        "name": name,
        "structure_type": "enclosed_multilevel",
        "hazard_class": "ev_charging_zone_oh2_enhanced",
        "dry_or_preaction": false,
        "installed_density_mm_min": 8.5,
        "installed_area_m2": 240.0,
        "water_supply_lpm": 3200.0,
        "containment_volume_m3": 160.0,
        "deck_fire_rating_hr": 2.0
    })
}

#[tokio::test]
async fn test_p113_pg_parking_ventilation_rest_crud_imc404_undo_redo_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/parking-ev/ventilation";

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_pg_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "POST", url, Some(&reviewer), Some(compliant_pg_payload("Reviewer Blocked"))).await;
    assert_eq!(st, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_pg_payload("B1 Parking Exhaust"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert_eq!(rec["id"], json!(1));
    assert!(rec["ach"].as_f64().unwrap() > 4.0);
    assert!(rec["steady_state_co_ppm"].as_f64().unwrap() <= 35.0);
    assert!(rec["fan_power_kw"].as_f64().unwrap() > 5.0);
    assert_eq!(rec["imc404_ashrae62_compliant"], json!(true));

    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await;
    assert_eq!(st, 403);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await;
    assert_eq!(st, 404);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await;
    assert_eq!(st, 400);

    // Non-compliant: insufficient exhaust below IMC §404 3.81 L/(s*m^2)
    let mut bad = compliant_pg_payload("Under-Ventilated B2");
    bad["exhaust_airflow_m3_s"] = json!(8.0);
    bad["makeup_airflow_m3_s"] = json!(7.2);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["imc404_ashrae62_compliant"], json!(false));

    // Undo / Redo / Delete
    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    // 512 DoS cap + delete-1 recovery
    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_pg_payload(&format!("PG {i}")))).await;
        assert_eq!(st, 201, "PG cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_pg_payload("PG 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_pg_payload("PG Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p113_ev_charging_system_rest_crud_nec625_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/parking-ev/ev-charging";

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_ev_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_ev_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_ev_payload("EV Core-A EMS"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["connected_load_kw"].as_f64().unwrap() > 400.0);
    assert!(rec["demand_kw"].as_f64().unwrap() <= 250.0);
    assert!(rec["nec_continuous_load_kva"].as_f64().unwrap() <= 500.0);
    assert!(rec["feeder_voltage_drop_pct"].as_f64().unwrap() <= 3.0);
    assert_eq!(rec["nec625_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: DC fast charger on 208V + overloaded transformer
    let mut bad = compliant_ev_payload("DCFC-208V-Overload");
    bad["charger_level"] = json!("dc_fast_150kw");
    bad["service_voltage_v"] = json!(208.0);
    bad["load_management"] = json!("dedicated_uncontrolled");
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["nec625_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_ev_payload(&format!("EV {i}")))).await;
        assert_eq!(st, 201, "EV cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_ev_payload("EV 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_ev_payload("EV Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p113_ef_ev_fire_protection_rest_crud_nfpa88a_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/parking-ev/fire-protection";

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_ef_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_ef_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_ef_payload("EV Zone-A Wet"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["sprinkler_flow_lpm"].as_f64().unwrap() > 1800.0);
    assert!(rec["total_flow_lpm"].as_f64().unwrap() > 2800.0);
    assert!(rec["required_storage_m3"].as_f64().unwrap() > 200.0);
    assert_eq!(rec["nfpa88a_nfpa13_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: dry/preaction 30% area penalty not met
    let mut bad = compliant_ef_payload("Dry-Undersized-Area");
    bad["dry_or_preaction"] = json!(true);
    bad["installed_area_m2"] = json!(240.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["nfpa88a_nfpa13_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_ef_payload(&format!("EF {i}")))).await;
        assert_eq!(st, 201, "EF cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_ef_payload("EF 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_ef_payload("EF Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p113_mcp_342_tools_dispatch_rbac_and_readonly_guard() {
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
    assert_eq!(tools.len(), 354, "expected 342 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_parking_ventilation", "revcraft_manage_ev_charging_system", "revcraft_manage_ev_fire_protection"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    for (tool, mut create_args) in [
        ("revcraft_manage_parking_ventilation", compliant_pg_payload("V-PG")),
        ("revcraft_manage_ev_charging_system", compliant_ev_payload("V-EV")),
        ("revcraft_manage_ev_fire_protection", compliant_ef_payload("V-EF")),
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
        ("revcraft_manage_parking_ventilation", compliant_pg_payload("MCP-PG")),
        ("revcraft_manage_ev_charging_system", compliant_ev_payload("MCP-EV")),
        ("revcraft_manage_ev_fire_protection", compliant_ef_payload("MCP-EF")),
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
async fn test_p113_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (url, mut payload) in [
        ("/api/studio/parking-ev/ventilation", compliant_pg_payload("Unknown PG")),
        ("/api/studio/parking-ev/ev-charging", compliant_ev_payload("Unknown EV")),
        ("/api/studio/parking-ev/fire-protection", compliant_ef_payload("Unknown EF")),
    ] {
        payload["bogus_extra_field"] = json!(123);
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert!(st == 400 || st == 422, "expected 400/422 for unknown field on {url}, got {st}");
    }

    let long_name = "P".repeat(121);
    for (url, payload) in [
        ("/api/studio/parking-ev/ventilation", compliant_pg_payload(&long_name)),
        ("/api/studio/parking-ev/ev-charging", compliant_ev_payload(&long_name)),
        ("/api/studio/parking-ev/fire-protection", compliant_ef_payload(&long_name)),
    ] {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert_eq!(st, 400, "expected 400 for >120 char name on {url}");
    }

    for (url, mut payload) in [
        ("/api/studio/parking-ev/ventilation", compliant_pg_payload("Locked PG")),
        ("/api/studio/parking-ev/ev-charging", compliant_ev_payload("Locked EV")),
        ("/api/studio/parking-ev/fire-protection", compliant_ef_payload("Locked EF")),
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
async fn test_p113_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _viewer, _reviewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "CSP missing script-src 'self': {csp}");
    let html = html_val["raw"].as_str().expect("html");
    assert!(html.contains("btn-p113-open"));
    assert!(html.contains("id=\"modal-p113\""));
    assert!(html.contains("<div class=\"modal modal-p113\">"));
    assert!(html.contains("p113-pg-create"));
    assert!(html.contains("p113-ev-create"));
    assert!(html.contains("p113-ef-create"));
    assert!(html.contains(".modal-p113"));
    assert!(html.contains(".p113-list-row"));
    assert!(!html.contains("onclick="));

    let modal_start = html.find("id=\"modal-p113\"").expect("modal-p113 start");
    let modal_slice = &html[modal_start..];
    assert!(!modal_slice.contains("onchange="), "modal-p113 must not contain inline onchange=");
    assert!(!modal_slice.contains("style="), "modal-p113 must not contain inline style=");
    assert!(modal_slice.contains("role=\"dialog\""));
    assert!(modal_slice.contains("aria-modal=\"true\""));
    assert!(modal_slice.contains("aria-labelledby=\"modal-p113-title\""));
    assert!(modal_slice.contains("role=\"status\""));
    assert!(modal_slice.contains("aria-live=\"polite\""));
    assert!(modal_slice.contains("role=\"alert\""));

    let (st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    let js = js_val["raw"].as_str().expect("js");
    assert!(js.contains("/api/studio/parking-ev/ventilation"));
    assert!(js.contains("/api/studio/parking-ev/ev-charging"));
    assert!(js.contains("/api/studio/parking-ev/fire-protection"));
    assert!(js.contains("p113-list-row"));
    assert!(js.contains("handleP113FocusTrap"));
    assert!(!js.contains("innerHTML"));
}
