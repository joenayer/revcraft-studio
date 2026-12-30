//! Phase 116 TDD suite: Central AHU/DOAS Energy Recovery, VAV Terminal & Duct Static Pressure,
//! and Air-Side Economizer / Psychrometrics Suite (348 -> 351 MCP tools):
//! - AHU #349: `revcraft_manage_ahu_doas_erv` (`/api/studio/air-handling/ahu-doas`)
//! - VAV #350: `revcraft_manage_vav_duct_static` (`/api/studio/air-handling/vav-ducts`)
//! - ECO #351: `revcraft_manage_airside_economizer` (`/api/studio/air-handling/economizers`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase116.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase116-ahu-vav-economizer-k32!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("hvac-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("hvac-reviewer", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("hvac-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "hvac-eng", Role::Editor, now).expect("editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "hvac-reviewer", Role::Reviewer, now)
        .expect("reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "hvac-viewer", Role::Viewer, now).expect("viewer");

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
    let (st, _, v) = send_req(base, "POST", "/api/studio/mcp", Some(token), Some(body)).await;
    (st, v)
}

fn valid_ahu(name: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "unit_type": "doas_dedicated_oa",
        "erv_type": "enthalpy_wheel",
        "supply_airflow_l_s": 5000.0,
        "outdoor_air_fraction": 1.0,
        "coil_face_area_m2": 2.4,
        "total_static_pressure_pa": 650.0,
        "fan_total_efficiency": 0.72,
        "motor_efficiency": 0.94,
        "erv_sensible_eff": 0.78,
        "erv_latent_eff": 0.72,
        "oa_temp_c": 35.0,
        "exhaust_temp_c": 24.0,
        "merv_rating": 14,
        "locked": locked
    })
}

fn valid_vav(name: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "terminal_type": "single_duct_reheat",
        "space_class": "office_open",
        "design_airflow_l_s": 1200.0,
        "min_airflow_l_s": 300.0,
        "duct_width_mm": 600.0,
        "duct_height_mm": 400.0,
        "duct_length_m": 45.0,
        "minor_loss_k": 3.5,
        "reheat_supply_temp_c": 32.0,
        "primary_air_temp_c": 13.0,
        "nc_rating": 32.0,
        "locked": locked
    })
}

fn valid_eco(name: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "economizer_control": "differential_enthalpy",
        "climate_zone": "zone_4a_mixed_humid",
        "supply_airflow_l_s": 8000.0,
        "oa_dry_bulb_c": 16.0,
        "oa_rel_humidity_pct": 55.0,
        "ra_dry_bulb_c": 24.0,
        "ra_rel_humidity_pct": 50.0,
        "oa_fraction": 0.75,
        "damper_leakage_cfm_ft2": 3.0,
        "building_pressure_pa": 18.0,
        "locked": locked
    })
}

#[tokio::test]
async fn test_p116_ahu_doas_erv_rest_crud_ashrae901_undo_redo_and_cap() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;

    assert_eq!(send_req(&base, "GET", "/api/studio/air-handling/ahu-doas", None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", None, Some(valid_ahu("U", false))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/ahu-doas/1", None, None).await.0, 401);

    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&vw), Some(valid_ahu("V", false))).await.0, 403);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&rv), Some(valid_ahu("R", false))).await.0, 403);

    let (st, _, created) = send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&ed), Some(valid_ahu("DOAS-01", false))).await;
    assert_eq!(st, 201, "resp: {created}");
    assert_eq!(created["id"], 1);
    assert_eq!(created["ashrae_90_1_compliant"], true);
    assert!(created["coil_face_velocity_m_s"].as_f64().unwrap() <= 2.54);
    assert!(created["erv_sensible_recovery_kw"].as_f64().unwrap() > 40.0);

    let mut bad = valid_ahu("DOAS-Bad", false);
    bad["coil_face_area_m2"] = json!(1.2);
    bad["merv_rating"] = json!(8);
    let (st2, _, nc) = send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&ed), Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(nc["ashrae_90_1_compliant"], false);

    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/ahu-doas/2", Some(&vw), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/ahu-doas/2", Some(&rv), None).await.0, 403);

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&ed), None).await.0, 200);
    let (_, _, list_u) = send_req(&base, "GET", "/api/studio/air-handling/ahu-doas", Some(&vw), None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&ed), None).await.0, 200);
    let (_, _, list_r) = send_req(&base, "GET", "/api/studio/air-handling/ahu-doas", Some(&vw), None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 2);

    let (dst, _, dbody) = send_req(&base, "DELETE", "/api/studio/air-handling/ahu-doas/2", Some(&ed), None).await;
    assert_eq!(dst, 200);
    assert_eq!(dbody["deleted"]["id"], 2);

    for i in 0..511 {
        let (cst, _, _) =
            send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&ed), Some(valid_ahu(&format!("AHU-Cap-{i}"), false))).await;
        assert_eq!(cst, 201);
    }
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&ed), Some(valid_ahu("Over", false))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/ahu-doas/1", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/ahu-doas", Some(&ed), Some(valid_ahu("Recov", false))).await.0, 201);
}

#[tokio::test]
async fn test_p116_vav_duct_static_rest_crud_smacna_undo_redo_and_cap() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;

    assert_eq!(send_req(&base, "GET", "/api/studio/air-handling/vav-ducts", None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", None, Some(valid_vav("U", false))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/vav-ducts/1", None, None).await.0, 401);

    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&vw), Some(valid_vav("V", false))).await.0, 403);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&rv), Some(valid_vav("R", false))).await.0, 403);

    let (st, _, created) = send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&ed), Some(valid_vav("VAV-01", false))).await;
    assert_eq!(st, 201, "resp: {created}");
    assert_eq!(created["smacna_ashrae_compliant"], true);
    assert!(created["friction_gradient_pa_m"].as_f64().unwrap() <= 1.0);
    assert!(created["turndown_ratio_pct"].as_f64().unwrap() <= 30.0);

    let mut bad = valid_vav("VAV-Bad", false);
    bad["min_airflow_l_s"] = json!(600.0);
    bad["nc_rating"] = json!(45.0);
    let (st2, _, nc) = send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&ed), Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(nc["smacna_ashrae_compliant"], false);

    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/vav-ducts/2", Some(&vw), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/vav-ducts/2", Some(&rv), None).await.0, 403);

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&ed), None).await.0, 200);
    let (_, _, list_u) = send_req(&base, "GET", "/api/studio/air-handling/vav-ducts", Some(&vw), None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&ed), None).await.0, 200);
    let (_, _, list_r) = send_req(&base, "GET", "/api/studio/air-handling/vav-ducts", Some(&vw), None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 2);

    let (dst, _, dbody) = send_req(&base, "DELETE", "/api/studio/air-handling/vav-ducts/2", Some(&ed), None).await;
    assert_eq!(dst, 200);
    assert_eq!(dbody["deleted"]["id"], 2);

    for i in 0..511 {
        let (cst, _, _) =
            send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&ed), Some(valid_vav(&format!("VAV-Cap-{i}"), false))).await;
        assert_eq!(cst, 201);
    }
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&ed), Some(valid_vav("Over", false))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/vav-ducts/1", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/vav-ducts", Some(&ed), Some(valid_vav("Recov", false))).await.0, 201);
}

#[tokio::test]
async fn test_p116_airside_economizer_rest_crud_psychrometrics_undo_redo_and_cap() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;

    assert_eq!(send_req(&base, "GET", "/api/studio/air-handling/economizers", None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/economizers", None, Some(valid_eco("U", false))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/economizers/1", None, None).await.0, 401);

    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&vw), Some(valid_eco("V", false))).await.0, 403);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&rv), Some(valid_eco("R", false))).await.0, 403);

    let (st, _, created) =
        send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&ed), Some(valid_eco("ECO-01", false))).await;
    assert_eq!(st, 201, "resp: {created}");
    assert_eq!(created["ashrae_90_1_economizer_compliant"], true);
    assert_eq!(created["economizer_free_cooling_active"], true);
    assert!(created["free_cooling_savings_kw"].as_f64().unwrap() > 100.0);

    let mut bad = valid_eco("ECO-Bad", false);
    bad["damper_leakage_cfm_ft2"] = json!(8.5);
    bad["building_pressure_pa"] = json!(-5.0);
    let (st2, _, nc) = send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&ed), Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(nc["ashrae_90_1_economizer_compliant"], false);

    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/economizers/2", Some(&vw), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/economizers/2", Some(&rv), None).await.0, 403);

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&ed), None).await.0, 200);
    let (_, _, list_u) = send_req(&base, "GET", "/api/studio/air-handling/economizers", Some(&vw), None).await;
    assert_eq!(list_u.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&ed), None).await.0, 200);
    let (_, _, list_r) = send_req(&base, "GET", "/api/studio/air-handling/economizers", Some(&vw), None).await;
    assert_eq!(list_r.as_array().unwrap().len(), 2);

    let (dst, _, dbody) = send_req(&base, "DELETE", "/api/studio/air-handling/economizers/2", Some(&ed), None).await;
    assert_eq!(dst, 200);
    assert_eq!(dbody["deleted"]["id"], 2);

    for i in 0..511 {
        let (cst, _, _) =
            send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&ed), Some(valid_eco(&format!("ECO-Cap-{i}"), false)))
                .await;
        assert_eq!(cst, 201);
    }
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&ed), Some(valid_eco("Over", false))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", "/api/studio/air-handling/economizers/1", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", "/api/studio/air-handling/economizers", Some(&ed), Some(valid_eco("Recov", false))).await.0, 201);
}

#[tokio::test]
async fn test_p116_mcp_351_tools_dispatch_rbac_and_readonly_guard() {
    let (base, vw, _rv, ed, _adm, _dir) = spawn_server().await;

    let (st, _, list_resp) = send_req(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&vw),
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})),
    )
    .await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 375);

    for (tool, payload) in [
        ("revcraft_manage_ahu_doas_erv", valid_ahu("MCP-AHU", true)),
        ("revcraft_manage_vav_duct_static", valid_vav("MCP-VAV", true)),
        ("revcraft_manage_airside_economizer", valid_eco("MCP-ECO", true)),
    ] {
        let mut v_args = payload.clone();
        v_args["action"] = json!("create");
        let (_, v_res) = mcp_call(&base, &vw, tool, v_args).await;
        assert_eq!(v_res["result"]["isError"], true);

        let mut unk_args = payload.clone();
        unk_args["action"] = json!("create");
        unk_args["bogus"] = json!(1);
        let (_, unk_res) = mcp_call(&base, &ed, tool, unk_args).await;
        assert_eq!(unk_res["result"]["isError"], true);

        let mut c_args = payload.clone();
        c_args["action"] = json!("create");
        let (_, c_res) = mcp_call(&base, &ed, tool, c_args).await;
        assert_eq!(c_res["result"]["isError"], json!(false), "create failed for {tool}: {c_res}");
        let created_id = c_res["result"]["structuredContent"]["id"].as_u64().expect("created id");

        let (_, l_res) = mcp_call(&base, &vw, tool, json!({"action": "list"})).await;
        assert_eq!(l_res["result"]["isError"], json!(false), "list failed for {tool}: {l_res}");
        let items = l_res["result"]["structuredContent"]["items"].as_array().expect("items array");
        assert!(
            items.iter().any(|it| it["id"].as_u64() == Some(created_id) && it["name"].as_str().unwrap_or("").contains("MCP-")),
            "persisted MCP item missing from list for {tool}: {l_res}"
        );

        for del_args in [
            json!({"action": "delete", "id": 0}),
            json!({"action": "delete", "id": 999}),
            json!({"action": "delete", "id": created_id, "extra": true}),
        ] {
            let (_, dr) = mcp_call(&base, &ed, tool, del_args).await;
            assert_eq!(dr["result"]["isError"], json!(true));
        }
        let (_, lock_del) = mcp_call(&base, &ed, tool, json!({"action": "delete", "id": created_id})).await;
        assert_eq!(lock_del["result"]["isError"], json!(true));
        assert_eq!(lock_del["result"]["structuredContent"]["error"]["code"], "WORKSET_CONFLICT");

        // Also test unlocked MCP create + delete returning {"deleted": removed}
        let mut ul_args = payload.clone();
        ul_args["name"] = json!("MCP-Unlock");
        ul_args["locked"] = json!(false);
        ul_args["action"] = json!("create");
        let (_, ul_res) = mcp_call(&base, &ed, tool, ul_args).await;
        assert_eq!(ul_res["result"]["isError"], json!(false), "unlocked create failed for {tool}: {ul_res}");
        let ul_id = ul_res["result"]["structuredContent"]["id"].as_u64().expect("unlocked id");
        let (_, ok_del) = mcp_call(&base, &ed, tool, json!({"action": "delete", "id": ul_id})).await;
        assert_eq!(ok_del["result"]["isError"], json!(false), "unlocked delete failed for {tool}: {ok_del}");
        assert_eq!(ok_del["result"]["structuredContent"]["deleted"]["id"].as_u64(), Some(ul_id));
    }
}

#[tokio::test]
async fn test_p116_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _vw, _rv, ed, _adm, _dir) = spawn_server().await;

    for (ep, mut payload) in [
        ("/api/studio/air-handling/ahu-doas", valid_ahu("Lock-AHU", true)),
        ("/api/studio/air-handling/vav-ducts", valid_vav("Lock-VAV", true)),
        ("/api/studio/air-handling/economizers", valid_eco("Lock-ECO", true)),
    ] {
        assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(payload.clone())).await.0, 201);
        assert_eq!(send_req(&base, "DELETE", &format!("{ep}/1"), Some(&ed), None).await.0, 409);
        assert_eq!(send_req(&base, "DELETE", &format!("{ep}/0"), Some(&ed), None).await.0, 400);
        assert_eq!(send_req(&base, "DELETE", &format!("{ep}/999"), Some(&ed), None).await.0, 404);
        payload["unknown_field"] = json!(123);
        let st_unk = send_req(&base, "POST", ep, Some(&ed), Some(payload)).await.0;
        assert!(st_unk == 422 || st_unk == 400);
    }
}

#[tokio::test]
async fn test_p116_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _vw, _rv, _ed, _adm, _dir) = spawn_server().await;
    let (st, csp, body) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"));
    let html = body["raw"].as_str().unwrap();
    for marker in [
        "id=\"btn-p116-open\"",
        "id=\"modal-p116\"",
        "id=\"p116-ahu-create\"",
        "id=\"p116-vav-create\"",
        "id=\"p116-eco-create\"",
        "id=\"p116-ahu-list\"",
        "id=\"p116-vav-list\"",
        "id=\"p116-eco-list\"",
        "id=\"p116-form-status\"",
        "id=\"p116-form-err\"",
    ] {
        assert!(html.contains(marker), "missing HTML marker {marker}");
    }
    let modal_slice = &html[html.find("id=\"modal-p116\"").unwrap()..];
    for forbidden in ["onclick=", "onchange=", "oninput=", "style="] {
        assert!(!modal_slice.contains(forbidden), "CSP violation {forbidden} in #modal-p116");
    }

    let (jst, _, jbody) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(jst, 200);
    let js = jbody["raw"].as_str().unwrap();
    for marker in [
        "openAirHandlingToolsModal",
        "closeAirHandlingToolsModal",
        "refreshAirHandlingToolsLists",
        "submitP116AddAhu",
        "submitP116AddVav",
        "submitP116AddEco",
        "/api/studio/air-handling/ahu-doas",
        "/api/studio/air-handling/vav-ducts",
        "/api/studio/air-handling/economizers",
    ] {
        assert!(js.contains(marker), "missing JS marker {marker}");
    }
}
