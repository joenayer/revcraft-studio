use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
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
    let store = SqliteWorkshareStore::open(dir.path().join("phase117.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase117-vrf-gshp-radiant-k32!!!").expect("auth");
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
    let host_port = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(host_port).await.expect("connect");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder().method(method).uri(path).header("host", host_port);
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

fn valid_vrf(name: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "system_type": "three_pipe_heat_recovery",
        "refrigerant": "r410a_a1",
        "outdoor_capacity_kw": 70.0,
        "connected_indoor_kw": 80.0,
        "cooling_ieer": 22.5,
        "heating_cop": 3.8,
        "simultaneous_recovery_pct": 45.0,
        "refrigerant_charge_kg": 18.0,
        "smallest_room_volume_m3": 85.0,
        "max_piping_length_m": 95.0,
        "locked": locked
    })
}

fn valid_gshp(name: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "borehole_config": "vertical_double_u",
        "soil_lithology": "granite_bedrock",
        "borehole_count": 24,
        "borehole_depth_m": 120.0,
        "borehole_spacing_m": 6.5,
        "peak_cooling_load_kw": 140.0,
        "peak_heating_load_kw": 125.0,
        "undisturbed_ground_temp_c": 13.5,
        "loop_flow_l_s": 9.5,
        "borehole_resistance_m_k_w": 0.11,
        "locked": locked
    })
}

fn valid_rad(name: &str, locked: bool) -> Value {
    json!({
        "name": name,
        "terminal_type": "tabs_radiant_slab",
        "fluid_type": "chilled_water_ht",
        "zone_area_m2": 120.0,
        "water_supply_temp_c": 16.5,
        "water_return_temp_c": 19.5,
        "zone_air_temp_c": 24.0,
        "zone_rh_pct": 48.0,
        "loop_flow_l_s": 0.45,
        "pipe_id_mm": 26.0,
        "circuit_length_m": 85.0,
        "locked": locked
    })
}

#[tokio::test]
async fn test_p117_vrf_heat_recovery_rest_crud_ashrae15_undo_redo_and_cap() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;
    let ep = "/api/studio/heat-pump-radiant/vrf-systems";

    assert_eq!(send_req(&base, "GET", ep, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", ep, None, Some(valid_vrf("X", false))).await.0, 401);
    assert_eq!(send_req(&base, "POST", ep, Some(&vw), Some(valid_vrf("X", false))).await.0, 403);
    assert_eq!(send_req(&base, "POST", ep, Some(&rv), Some(valid_vrf("X", false))).await.0, 403);

    let (st, _, ok_rec) = send_req(&base, "POST", ep, Some(&ed), Some(valid_vrf("VRF-01", false))).await;
    assert_eq!(st, 201, "create failed: {ok_rec}");
    assert_eq!(ok_rec["ahri1230_ashrae15_compliant"], json!(true));
    assert!(ok_rec["effective_schp_cop"].as_f64().unwrap() > 4.0);

    let mut bad = valid_vrf("VRF-Bad", false);
    bad["refrigerant"] = json!("r32_a2l");
    bad["refrigerant_charge_kg"] = json!(50.0);
    bad["smallest_room_volume_m3"] = json!(25.0);
    let (st2, _, bad_rec) = send_req(&base, "POST", ep, Some(&ed), Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(bad_rec["ahri1230_ashrae15_compliant"], json!(false));

    assert_eq!(send_req(&base, "DELETE", &format!("{ep}/2"), Some(&vw), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{ep}/2"), Some(&rv), None).await.0, 403);

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", ep, Some(&vw), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", ep, Some(&vw), None).await.2.as_array().unwrap().len(), 2);

    let (dst, _, del_v) = send_req(&base, "DELETE", &format!("{ep}/2"), Some(&ed), None).await;
    assert_eq!(dst, 200);
    assert_eq!(del_v["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (cst, _, _) = send_req(&base, "POST", ep, Some(&ed), Some(valid_vrf(&format!("V-{i}"), false))).await;
        assert_eq!(cst, 201);
    }
    assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(valid_vrf("Over", false))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{ep}/1"), Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(valid_vrf("Recov", false))).await.0, 201);
}

#[tokio::test]
async fn test_p117_gshp_borefield_rest_crud_igshpa_undo_redo_and_cap() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;
    let ep = "/api/studio/heat-pump-radiant/gshp-borefields";

    assert_eq!(send_req(&base, "GET", ep, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", ep, Some(&vw), Some(valid_gshp("X", false))).await.0, 403);
    assert_eq!(send_req(&base, "POST", ep, Some(&rv), Some(valid_gshp("X", false))).await.0, 403);

    let (st, _, ok_rec) = send_req(&base, "POST", ep, Some(&ed), Some(valid_gshp("GSHP-01", false))).await;
    assert_eq!(st, 201, "create failed: {ok_rec}");
    assert_eq!(ok_rec["igshpa_ashrae_compliant"], json!(true));
    assert!(ok_rec["total_drilled_length_m"].as_f64().unwrap() > 2000.0);

    let mut bad = valid_gshp("GSHP-Bad", false);
    bad["soil_lithology"] = json!("dry_silty_loam");
    bad["borehole_count"] = json!(6);
    bad["borehole_spacing_m"] = json!(4.5);
    let (st2, _, bad_rec) = send_req(&base, "POST", ep, Some(&ed), Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(bad_rec["igshpa_ashrae_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", ep, Some(&vw), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", ep, Some(&vw), None).await.2.as_array().unwrap().len(), 2);

    let (dst, _, del_v) = send_req(&base, "DELETE", &format!("{ep}/2"), Some(&ed), None).await;
    assert_eq!(dst, 200);
    assert_eq!(del_v["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (cst, _, _) = send_req(&base, "POST", ep, Some(&ed), Some(valid_gshp(&format!("G-{i}"), false))).await;
        assert_eq!(cst, 201);
    }
    assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(valid_gshp("Over", false))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{ep}/1"), Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(valid_gshp("Recov", false))).await.0, 201);
}

#[tokio::test]
async fn test_p117_radiant_chilled_beam_rest_crud_iso11855_undo_redo_and_cap() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;
    let ep = "/api/studio/heat-pump-radiant/radiant-beams";

    assert_eq!(send_req(&base, "GET", ep, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", ep, Some(&vw), Some(valid_rad("X", false))).await.0, 403);
    assert_eq!(send_req(&base, "POST", ep, Some(&rv), Some(valid_rad("X", false))).await.0, 403);

    let (st, _, ok_rec) = send_req(&base, "POST", ep, Some(&ed), Some(valid_rad("RAD-01", false))).await;
    assert_eq!(st, 201, "create failed: {ok_rec}");
    assert_eq!(ok_rec["iso11855_en14240_compliant"], json!(true));
    assert!(ok_rec["condensation_margin_c"].as_f64().unwrap() >= 1.5);

    let mut bad = valid_rad("RAD-Condense", false);
    bad["water_supply_temp_c"] = json!(12.5);
    bad["zone_rh_pct"] = json!(70.0);
    let (st2, _, bad_rec) = send_req(&base, "POST", ep, Some(&ed), Some(bad)).await;
    assert_eq!(st2, 201);
    assert_eq!(bad_rec["iso11855_en14240_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", ep, Some(&vw), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", ep, Some(&vw), None).await.2.as_array().unwrap().len(), 2);

    let (dst, _, del_v) = send_req(&base, "DELETE", &format!("{ep}/2"), Some(&ed), None).await;
    assert_eq!(dst, 200);
    assert_eq!(del_v["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (cst, _, _) = send_req(&base, "POST", ep, Some(&ed), Some(valid_rad(&format!("R-{i}"), false))).await;
        assert_eq!(cst, 201);
    }
    assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(valid_rad("Over", false))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{ep}/1"), Some(&ed), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(valid_rad("Recov", false))).await.0, 201);
}

#[tokio::test]
async fn test_p117_mcp_354_tools_dispatch_rbac_and_delete_contracts() {
    let (base, vw, rv, ed, _adm, _dir) = spawn_server().await;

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
    assert_eq!(tools.len(), 394);

    for (tool, payload) in [
        ("revcraft_manage_vrf_heat_recovery", valid_vrf("MCP-VRF", true)),
        ("revcraft_manage_gshp_borefield", valid_gshp("MCP-GSHP", true)),
        ("revcraft_manage_radiant_chilled_beam", valid_rad("MCP-RAD", true)),
    ] {
        for tok in [&vw, &rv] {
            let mut ro_args = payload.clone();
            ro_args["action"] = json!("create");
            let (_, r_res) = mcp_call(&base, tok, tool, ro_args).await;
            assert_eq!(r_res["result"]["isError"], json!(true));
        }

        let mut unk_args = payload.clone();
        unk_args["action"] = json!("create");
        unk_args["bogus"] = json!(1);
        let (_, unk_res) = mcp_call(&base, &ed, tool, unk_args).await;
        assert_eq!(unk_res["result"]["isError"], json!(true));

        let mut c_args = payload.clone();
        c_args["action"] = json!("create");
        let (_, c_res) = mcp_call(&base, &ed, tool, c_args).await;
        assert_eq!(c_res["result"]["isError"], json!(false), "create failed for {tool}: {c_res}");
        let created_id = c_res["result"]["structuredContent"]["id"].as_u64().expect("created id");

        let (_, l_res) = mcp_call(&base, &vw, tool, json!({"action": "list"})).await;
        assert_eq!(l_res["result"]["isError"], json!(false), "list failed for {tool}: {l_res}");
        let items = l_res["result"]["structuredContent"]["items"].as_array().expect("items array");
        assert!(items.iter().any(|it| it["id"].as_u64() == Some(created_id) && it["name"].as_str().unwrap_or("").contains("MCP-")));

        for tok in [&vw, &rv] {
            let (_, d_ro) = mcp_call(&base, tok, tool, json!({"action": "delete", "id": created_id})).await;
            assert_eq!(d_ro["result"]["isError"], json!(true));
        }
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

        let mut ul_args = payload.clone();
        ul_args["name"] = json!("MCP-Unlock");
        ul_args["locked"] = json!(false);
        ul_args["action"] = json!("create");
        let (_, ul_res) = mcp_call(&base, &ed, tool, ul_args).await;
        assert_eq!(ul_res["result"]["isError"], json!(false));
        let ul_id = ul_res["result"]["structuredContent"]["id"].as_u64().expect("unlocked id");
        let (_, ok_del) = mcp_call(&base, &ed, tool, json!({"action": "delete", "id": ul_id})).await;
        assert_eq!(ok_del["result"]["isError"], json!(false));
        assert_eq!(ok_del["result"]["structuredContent"]["deleted"]["id"].as_u64(), Some(ul_id));
    }
}

#[tokio::test]
async fn test_p117_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _vw, _rv, ed, _adm, _dir) = spawn_server().await;

    for (ep, mut payload) in [
        ("/api/studio/heat-pump-radiant/vrf-systems", valid_vrf("Lock-VRF", true)),
        ("/api/studio/heat-pump-radiant/gshp-borefields", valid_gshp("Lock-GSHP", true)),
        ("/api/studio/heat-pump-radiant/radiant-beams", valid_rad("Lock-RAD", true)),
    ] {
        assert_eq!(send_req(&base, "POST", ep, Some(&ed), Some(payload.clone())).await.0, 201);
        assert_eq!(send_req(&base, "DELETE", &format!("{ep}/1"), Some(&ed), None).await.0, 409);
        assert_eq!(send_req(&base, "DELETE", &format!("{ep}/0"), Some(&ed), None).await.0, 400);
        assert_eq!(send_req(&base, "DELETE", &format!("{ep}/999"), Some(&ed), None).await.0, 404);
        payload["unknown_field"] = json!(123);
        let st_unk = send_req(&base, "POST", ep, Some(&ed), Some(payload)).await.0;
        assert!(st_unk == 400 || st_unk == 422);
    }
}

#[tokio::test]
async fn test_p117_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _vw, _rv, _ed, _adm, _dir) = spawn_server().await;
    let (st_html, csp, html_v) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st_html, 200);
    assert!(csp.contains("script-src 'self'"), "missing strict CSP: {csp}");
    let html = html_v["raw"].as_str().unwrap_or("");
    for marker in [
        "id=\"btn-p117-open\"",
        "id=\"modal-p117\"",
        "role=\"dialog\"",
        "aria-modal=\"true\"",
        "id=\"p117-vrf-list\"",
        "id=\"p117-gshp-list\"",
        "id=\"p117-rad-list\"",
        "id=\"p117-form-status\"",
        "id=\"p117-form-err\"",
    ] {
        assert!(html.contains(marker), "HTML missing {marker}");
    }
    let start = html.find("id=\"modal-p117\"").expect("modal-p117 start");
    let end = html[start..].find("<script src=\"/app.js\"").map(|i| start + i).unwrap_or(html.len());
    let modal_slice = &html[start..end];
    assert!(!modal_slice.contains("onclick="));
    assert!(!modal_slice.contains("onchange="));
    assert!(!modal_slice.contains("oninput="));
    assert!(!modal_slice.contains("style="));

    let (st_js, _, js_v) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st_js, 200);
    let js = js_v["raw"].as_str().unwrap_or("");
    for marker in [
        "openHeatPumpRadiantToolsModal",
        "closeHeatPumpRadiantToolsModal",
        "refreshHeatPumpRadiantToolsLists",
        "submitP117AddVrf",
        "submitP117AddGshp",
        "submitP117AddRad",
    ] {
        assert!(js.contains(marker), "JS missing {marker}");
    }
}
