//! Phase 115 TDD: Chilled Water Central Plant, Cooling Towers & Hydronic Distribution Suite
//! (345 -> 348 MCP tools):
//! - CW #346: `revcraft_manage_chilled_water_plant` (`/api/studio/chiller-plant/chillers`)
//! - CT #347: `revcraft_manage_cooling_tower_system` (`/api/studio/chiller-plant/cooling-towers`)
//! - HP #348: `revcraft_manage_hydronic_distribution` (`/api/studio/chiller-plant/hydronic-distribution`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase115.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase115-chiller-plant-mep-key32").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("chiller-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("chiller-reviewer", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("chiller-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "chiller-eng", Role::Editor, now).expect("editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "chiller-reviewer", Role::Reviewer, now)
        .expect("reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "chiller-viewer", Role::Viewer, now).expect("viewer");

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

fn compliant_cw_payload(name: &str) -> Value {
    json!({
        "name": name,
        "chiller_type": "water_cooled_centrifugal",
        "refrigerant_class": "r1233zd_e_a1",
        "chiller_count": 3,
        "unit_capacity_rt": 600.0,
        "design_load_rt": 1100.0,
        "full_load_kw_per_rt": 0.52,
        "iplv_kw_per_rt": 0.36,
        "chw_supply_temp_c": 6.5,
        "chw_return_temp_c": 13.5,
        "machinery_room_volume_m3": 1200.0,
        "ventilation_cfm": 2500.0
    })
}

fn compliant_ct_payload(name: &str) -> Value {
    json!({
        "name": name,
        "tower_type": "induced_counterflow",
        "fill_media": "pvc_film",
        "cell_count": 3,
        "heat_rejection_kw": 4600.0,
        "entering_water_temp_c": 35.0,
        "leaving_water_temp_c": 29.4,
        "ambient_wet_bulb_c": 25.5,
        "cycles_of_concentration": 5.0,
        "drift_loss_pct": 0.001,
        "fan_power_kw": 45.0
    })
}

fn compliant_hp_payload(name: &str) -> Value {
    json!({
        "name": name,
        "pumping_topology": "variable_primary",
        "hydronic_fluid": "chilled_water",
        "flow_rate_l_s": 130.0,
        "pipe_id_mm": 300.0,
        "pipe_length_m": 240.0,
        "minor_loss_k": 14.0,
        "roughness_mm": 0.045,
        "pump_efficiency": 0.82,
        "motor_efficiency": 0.95,
        "system_volume_m3": 45.0,
        "static_npsh_available_m": 6.5,
        "pump_npsh_required_m": 2.8
    })
}

#[tokio::test]
async fn test_p115_cw_chilled_water_plant_rest_crud_ashrae901_undo_redo_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/chiller-plant/chillers";

    assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", url, None, Some(compliant_cw_payload("Unauth CW"))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_cw_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_cw_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_cw_payload("Central Chiller Plant C1-C3"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert_eq!(rec["id"], json!(1));
    assert!(rec["full_load_cop"].as_f64().unwrap() > 6.5);
    assert!(rec["evaporator_flow_l_s"].as_f64().unwrap() > 100.0);
    assert!(rec["condenser_rejection_kw"].as_f64().unwrap() > 4200.0);
    assert_eq!(rec["ashrae_90_1_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: Low-Delta-T syndrome & poor IPLV
    let mut bad = compliant_cw_payload("Low-Delta-T Chiller");
    bad["chw_return_temp_c"] = json!(10.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["ashrae_90_1_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_cw_payload(&format!("CW {i}")))).await;
        assert_eq!(st, 201, "CW cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_cw_payload("CW 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_cw_payload("CW Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p115_ct_cooling_tower_rest_crud_cti_ashrae188_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/chiller-plant/cooling-towers";

    assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", url, None, Some(compliant_ct_payload("Unauth CT"))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_ct_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_ct_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_ct_payload("Roof Tower CT-1"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["approach_c"].as_f64().unwrap() > 3.0);
    assert!(rec["total_makeup_l_s"].as_f64().unwrap() > 1.5);
    assert!(rec["fan_efficiency_gpm_per_hp"].as_f64().unwrap() > 40.2);
    assert_eq!(rec["cti_ashrae188_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: excessive drift loss (> 0.002% ASHRAE 188)
    let mut bad = compliant_ct_payload("High-Drift Tower");
    bad["drift_loss_pct"] = json!(0.01);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["cti_ashrae188_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_ct_payload(&format!("CT {i}")))).await;
        assert_eq!(st, 201, "CT cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_ct_payload("CT 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_ct_payload("CT Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p115_hp_hydronic_distribution_rest_crud_darcy_ashrae_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/chiller-plant/hydronic-distribution";

    assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", url, None, Some(compliant_hp_payload("Unauth HP"))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_hp_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_hp_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_hp_payload("Primary CHW Loop"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["velocity_m_s"].as_f64().unwrap() <= 2.4);
    assert!(rec["reynolds_number"].as_f64().unwrap() > 4000.0);
    assert!(rec["head_loss_m"].as_f64().unwrap() > 0.5);
    assert_eq!(rec["ashrae_hydronic_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: undersized pipe causing high erosion velocity (> 2.4 m/s)
    let mut bad = compliant_hp_payload("Undersized CHW Pipe");
    bad["pipe_id_mm"] = json!(150.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["ashrae_hydronic_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_hp_payload(&format!("HP {i}")))).await;
        assert_eq!(st, 201, "HP cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_hp_payload("HP 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_hp_payload("HP Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p115_mcp_348_tools_dispatch_rbac_and_readonly_guard() {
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
    assert_eq!(tools.len(), 348, "expected 348 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_chilled_water_plant", "revcraft_manage_cooling_tower_system", "revcraft_manage_hydronic_distribution"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    for (tool, mut create_args) in [
        ("revcraft_manage_chilled_water_plant", compliant_cw_payload("V-CW")),
        ("revcraft_manage_cooling_tower_system", compliant_ct_payload("V-CT")),
        ("revcraft_manage_hydronic_distribution", compliant_hp_payload("V-HP")),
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
        ("revcraft_manage_chilled_water_plant", compliant_cw_payload("MCP-CW")),
        ("revcraft_manage_cooling_tower_system", compliant_ct_payload("MCP-CT")),
        ("revcraft_manage_hydronic_distribution", compliant_hp_payload("MCP-HP")),
    ] {
        create_args["action"] = json!("create");

        let mut bad_create = create_args.clone();
        bad_create["bogus_extra_key"] = json!(42);
        let (_, r_bad_create) = mcp_call(&base, &editor, tool, bad_create).await;
        assert_eq!(r_bad_create["result"]["isError"], json!(true), "unknown key on create should fail for {tool}");

        let (_, r_create) = mcp_call(&base, &editor, tool, create_args.clone()).await;
        assert_eq!(r_create["result"]["isError"], json!(false), "create failed for {tool}: {r_create}");
        let id = r_create["result"]["structuredContent"]["id"].as_u64().expect("created id");

        let (_, r_list_persisted) = mcp_call(&base, &viewer, tool, json!({ "action": "list" })).await;
        assert_eq!(r_list_persisted["result"]["isError"], json!(false), "list persisted failed for {tool}");
        let items = r_list_persisted["result"]["structuredContent"]["items"].as_array().expect("items array");
        assert!(items.iter().any(|item| item["id"].as_u64() == Some(id)), "persisted id {id} missing from MCP list for {tool}");

        for (role_label, tok) in [("viewer", &viewer), ("reviewer", &reviewer)] {
            let (_, r_del_blocked) = mcp_call(&base, tok, tool, json!({ "action": "delete", "id": id })).await;
            assert_eq!(r_del_blocked["result"]["isError"], json!(true), "{role_label} delete should fail for {tool}");
        }
        let (_, r_del_zero) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": 0 })).await;
        assert_eq!(r_del_zero["result"]["isError"], json!(true), "id=0 on delete should fail for {tool}");
        let (_, r_del_missing) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": 999 })).await;
        assert_eq!(r_del_missing["result"]["isError"], json!(true), "missing id=999 on delete should fail for {tool}");
        let (_, r_del_extra) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": id, "bogus": 1 })).await;
        assert_eq!(r_del_extra["result"]["isError"], json!(true), "extra key on delete should fail for {tool}");
        let (_, r_del) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": id })).await;
        assert_eq!(r_del["result"]["isError"], json!(false), "delete failed for {tool}: {r_del}");
        assert_eq!(r_del["result"]["structuredContent"]["deleted"]["id"], json!(id));

        let mut locked_create = create_args;
        locked_create["name"] = json!(format!("Locked-{tool}"));
        locked_create["locked"] = json!(true);
        let (_, r_locked) = mcp_call(&base, &editor, tool, locked_create).await;
        assert_eq!(r_locked["result"]["isError"], json!(false), "locked create failed for {tool}: {r_locked}");
        let locked_id = r_locked["result"]["structuredContent"]["id"].as_u64().expect("locked id");
        let (_, r_del_locked) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": locked_id })).await;
        assert_eq!(r_del_locked["result"]["isError"], json!(true), "deleting locked record via MCP should fail for {tool}");
    }
}

#[tokio::test]
async fn test_p115_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (url, mut payload) in [
        ("/api/studio/chiller-plant/chillers", compliant_cw_payload("Unknown CW")),
        ("/api/studio/chiller-plant/cooling-towers", compliant_ct_payload("Unknown CT")),
        ("/api/studio/chiller-plant/hydronic-distribution", compliant_hp_payload("Unknown HP")),
    ] {
        payload["bogus_extra_field"] = json!(123);
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert!(st == 400 || st == 422, "expected 400/422 for unknown field on {url}, got {st}");
    }

    let long_name = "C".repeat(121);
    for (url, payload) in [
        ("/api/studio/chiller-plant/chillers", compliant_cw_payload(&long_name)),
        ("/api/studio/chiller-plant/cooling-towers", compliant_ct_payload(&long_name)),
        ("/api/studio/chiller-plant/hydronic-distribution", compliant_hp_payload(&long_name)),
    ] {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert_eq!(st, 400, "expected 400 for >120 char name on {url}");
    }

    for (url, mut payload) in [
        ("/api/studio/chiller-plant/chillers", compliant_cw_payload("Locked CW")),
        ("/api/studio/chiller-plant/cooling-towers", compliant_ct_payload("Locked CT")),
        ("/api/studio/chiller-plant/hydronic-distribution", compliant_hp_payload("Locked HP")),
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
async fn test_p115_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _viewer, _reviewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "CSP missing script-src 'self': {csp}");
    let html = html_val["raw"].as_str().expect("html");
    assert!(html.contains("btn-p115-open"));
    assert!(html.contains("id=\"modal-p115\""));
    assert!(html.contains("<div class=\"modal modal-p115\">"));
    assert!(html.contains("p115-cw-create"));
    assert!(html.contains("p115-ct-create"));
    assert!(html.contains("p115-hp-create"));
    assert!(html.contains(".modal-p115"));
    assert!(html.contains(".p115-list-row"));
    assert!(!html.contains("onclick="));

    let modal_start = html.find("id=\"modal-p115\"").expect("modal-p115 start");
    let modal_slice = &html[modal_start..];
    assert!(!modal_slice.contains("onchange="), "modal-p115 must not contain inline onchange=");
    assert!(!modal_slice.contains("style="), "modal-p115 must not contain inline style=");
    assert!(modal_slice.contains("role=\"dialog\""));
    assert!(modal_slice.contains("aria-modal=\"true\""));
    assert!(modal_slice.contains("aria-labelledby=\"modal-p115-title\""));
    assert!(modal_slice.contains("role=\"status\""));
    assert!(modal_slice.contains("aria-live=\"polite\""));
    assert!(modal_slice.contains("role=\"alert\""));

    let (st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    let js = js_val["raw"].as_str().expect("js");
    assert!(js.contains("/api/studio/chiller-plant/chillers"));
    assert!(js.contains("/api/studio/chiller-plant/cooling-towers"));
    assert!(js.contains("/api/studio/chiller-plant/hydronic-distribution"));
    assert!(js.contains("p115-list-row"));
    assert!(js.contains("handleP115FocusTrap"));
    assert!(!js.contains("innerHTML"));
}
