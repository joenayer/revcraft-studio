//! Phase 114 TDD: Steam Boiler Plant, High-Pressure Condensate Return & Steam Piping / Trap Systems Suite
//! (342 -> 345 MCP tools):
//! - SB #343: `revcraft_manage_steam_boiler_plant` (`/api/studio/steam-plant/boilers`)
//! - CR #344: `revcraft_manage_condensate_return` (`/api/studio/steam-plant/condensate-return`)
//! - ST #345: `revcraft_manage_steam_piping_traps` (`/api/studio/steam-plant/piping-traps`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase114.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase114-steam-boiler-mep-key32!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("steam-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("steam-reviewer", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("steam-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "steam-eng", Role::Editor, now).expect("editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "steam-reviewer", Role::Reviewer, now)
        .expect("reviewer");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "steam-viewer", Role::Viewer, now).expect("viewer");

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

fn compliant_sb_payload(name: &str) -> Value {
    json!({
        "name": name,
        "boiler_type": "firetube_scotch_marine",
        "pressure_class": "medium_pressure_100psig",
        "boiler_count": 3,
        "unit_capacity_kg_h": 2500.0,
        "design_load_kg_h": 4500.0,
        "thermal_efficiency": 0.84,
        "feedwater_tds_ppm": 150.0,
        "max_boiler_tds_ppm": 3000.0,
        "relief_valve_capacity_kg_h": 2750.0,
        "combustion_air_area_cm2": 20000.0
    })
}

fn compliant_cr_payload(name: &str) -> Value {
    json!({
        "name": name,
        "system_type": "duplex_electric_pump",
        "pipe_material": "schedule80_carbon_steel",
        "condensate_load_kg_h": 4000.0,
        "supply_condensate_temp_c": 140.0,
        "receiver_temp_c": 95.0,
        "pipe_id_mm": 40.0,
        "static_head_m": 2.4,
        "friction_loss_m": 0.3,
        "pump_npsh_required_m": 1.2,
        "receiver_volume_l": 600.0,
        "pump_capacity_lpm": 180.0
    })
}

fn compliant_st_payload(name: &str) -> Value {
    json!({
        "name": name,
        "trap_type": "float_and_thermostatic",
        "header_service": "saturated_main_header",
        "steam_mass_flow_kg_h": 3500.0,
        "steam_density_kg_m3": 4.12,
        "pipe_id_mm": 102.3,
        "condensate_design_kg_h": 450.0,
        "installed_trap_capacity_kg_h": 1100.0,
        "upstream_pressure_bar": 8.0,
        "back_pressure_bar": 1.5,
        "drip_leg_spacing_m": 36.0,
        "pipe_length_m": 80.0,
        "steam_temp_c": 170.0,
        "ambient_temp_c": 20.0
    })
}

#[tokio::test]
async fn test_p114_sb_steam_boiler_plant_rest_crud_asme_undo_redo_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/steam-plant/boilers";

    // Unauthenticated requests must fail with 401
    assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", url, None, Some(compliant_sb_payload("Unauth SB"))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_sb_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_sb_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_sb_payload("Central Plant B1-B3"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert_eq!(rec["id"], json!(1));
    assert!(rec["thermal_output_kw"].as_f64().unwrap() > 1400.0);
    assert!(rec["boiler_horsepower"].as_f64().unwrap() > 140.0);
    assert!(rec["blowdown_pct"].as_f64().unwrap() > 4.0 && rec["blowdown_pct"].as_f64().unwrap() < 6.0);
    assert_eq!(rec["asme_bpvc_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: undersized relief valve & N+1 shortage
    let mut bad = compliant_sb_payload("Under-Relieved Boiler");
    bad["relief_valve_capacity_kg_h"] = json!(1800.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["asme_bpvc_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 2);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_sb_payload(&format!("SB {i}")))).await;
        assert_eq!(st, 201, "SB cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_sb_payload("SB 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_sb_payload("SB Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p114_cr_condensate_return_rest_crud_npsh_flash_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/steam-plant/condensate-return";

    // Unauthenticated requests must fail with 401
    assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", url, None, Some(compliant_cr_payload("Unauth CR"))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_cr_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_cr_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_cr_payload("CR Duplex Receiver"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["flash_steam_pct"].as_f64().unwrap() > 5.0);
    assert!(rec["condensate_velocity_m_s"].as_f64().unwrap() <= 1.5);
    assert!(rec["npsh_margin_m"].as_f64().unwrap() >= 0.6);
    assert_eq!(rec["condensate_system_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: cavitation (insufficient NPSH margin)
    let mut bad = compliant_cr_payload("Cavitation-Risk CR");
    bad["static_head_m"] = json!(1.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["condensate_system_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_cr_payload(&format!("CR {i}")))).await;
        assert_eq!(st, 201, "CR cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_cr_payload("CR 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_cr_payload("CR Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p114_st_steam_piping_traps_rest_crud_b311_and_cap() {
    let (base, viewer, reviewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/steam-plant/piping-traps";

    // Unauthenticated requests must fail with 401
    assert_eq!(send_req(&base, "GET", url, None, None).await.0, 401);
    assert_eq!(send_req(&base, "POST", url, None, Some(compliant_st_payload("Unauth ST"))).await.0, 401);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), None, None).await.0, 401);

    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    assert_eq!(send_req(&base, "POST", url, Some(&viewer), Some(compliant_st_payload("Viewer Blocked"))).await.0, 403);
    assert_eq!(send_req(&base, "POST", url, Some(&reviewer), Some(compliant_st_payload("Reviewer Blocked"))).await.0, 403);

    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_st_payload("MP-Header-FT"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["steam_velocity_m_s"].as_f64().unwrap() <= 35.0);
    assert!(rec["thermal_expansion_mm"].as_f64().unwrap() > 100.0);
    assert_eq!(rec["asme_b31_1_compliant"], json!(true));

    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&viewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&reviewer), None).await.0, 403);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await.0, 404);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await.0, 400);

    // Non-compliant: excessive drip leg spacing (> 45 m)
    let mut bad = compliant_st_payload("Waterhammer-Risk-Header");
    bad["drip_leg_spacing_m"] = json!(65.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["asme_b31_1_compliant"], json!(false));

    assert_eq!(send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "GET", url, Some(&editor), None).await.2.as_array().unwrap().len(), 1);
    assert_eq!(send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await.0, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));

    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_st_payload(&format!("ST {i}")))).await;
        assert_eq!(st, 201, "ST cap fill failed at {i}");
    }
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_st_payload("ST 513"))).await.0, 400);
    assert_eq!(send_req(&base, "DELETE", &format!("{url}/1"), Some(&editor), None).await.0, 200);
    assert_eq!(send_req(&base, "POST", url, Some(&editor), Some(compliant_st_payload("ST Recovered"))).await.0, 201);
}

#[tokio::test]
async fn test_p114_mcp_345_tools_dispatch_rbac_and_readonly_guard() {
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
    assert_eq!(tools.len(), 394, "expected 345 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_steam_boiler_plant", "revcraft_manage_condensate_return", "revcraft_manage_steam_piping_traps"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    for (tool, mut create_args) in [
        ("revcraft_manage_steam_boiler_plant", compliant_sb_payload("V-SB")),
        ("revcraft_manage_condensate_return", compliant_cr_payload("V-CR")),
        ("revcraft_manage_steam_piping_traps", compliant_st_payload("V-ST")),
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
        ("revcraft_manage_steam_boiler_plant", compliant_sb_payload("MCP-SB")),
        ("revcraft_manage_condensate_return", compliant_cr_payload("MCP-CR")),
        ("revcraft_manage_steam_piping_traps", compliant_st_payload("MCP-ST")),
    ] {
        create_args["action"] = json!("create");

        // Unknown key on create must be rejected
        let mut bad_create = create_args.clone();
        bad_create["bogus_extra_key"] = json!(42);
        let (_, r_bad_create) = mcp_call(&base, &editor, tool, bad_create).await;
        assert_eq!(r_bad_create["result"]["isError"], json!(true), "unknown key on create should fail for {tool}");

        let (_, r_create) = mcp_call(&base, &editor, tool, create_args.clone()).await;
        assert_eq!(r_create["result"]["isError"], json!(false), "create failed for {tool}: {r_create}");
        let id = r_create["result"]["structuredContent"]["id"].as_u64().expect("created id");

        // Persisted record must appear in MCP list
        let (_, r_list_persisted) = mcp_call(&base, &viewer, tool, json!({ "action": "list" })).await;
        assert_eq!(r_list_persisted["result"]["isError"], json!(false), "list persisted failed for {tool}");
        let items = r_list_persisted["result"]["structuredContent"]["items"].as_array().expect("items array");
        assert!(items.iter().any(|item| item["id"].as_u64() == Some(id)), "persisted id {id} missing from MCP list for {tool}");

        for (role_label, tok) in [("viewer", &viewer), ("reviewer", &reviewer)] {
            let (_, r_del_blocked) = mcp_call(&base, tok, tool, json!({ "action": "delete", "id": id })).await;
            assert_eq!(r_del_blocked["result"]["isError"], json!(true), "{role_label} delete should fail for {tool}");
        }
        // Invalid/missing IDs and extra keys on delete must be rejected
        let (_, r_del_zero) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": 0 })).await;
        assert_eq!(r_del_zero["result"]["isError"], json!(true), "id=0 on delete should fail for {tool}");
        let (_, r_del_missing) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": 999 })).await;
        assert_eq!(r_del_missing["result"]["isError"], json!(true), "missing id=999 on delete should fail for {tool}");
        let (_, r_del_extra) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": id, "bogus": 1 })).await;
        assert_eq!(r_del_extra["result"]["isError"], json!(true), "extra key on delete should fail for {tool}");
        let (_, r_del) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": id })).await;
        assert_eq!(r_del["result"]["isError"], json!(false), "delete failed for {tool}: {r_del}");
        assert_eq!(r_del["result"]["structuredContent"]["deleted"]["id"], json!(id));

        // Locked record delete via MCP must be rejected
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
async fn test_p114_validation_unknown_fields_and_locked_409_conflict() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (url, mut payload) in [
        ("/api/studio/steam-plant/boilers", compliant_sb_payload("Unknown SB")),
        ("/api/studio/steam-plant/condensate-return", compliant_cr_payload("Unknown CR")),
        ("/api/studio/steam-plant/piping-traps", compliant_st_payload("Unknown ST")),
    ] {
        payload["bogus_extra_field"] = json!(123);
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert!(st == 400 || st == 422, "expected 400/422 for unknown field on {url}, got {st}");
    }

    let long_name = "S".repeat(121);
    for (url, payload) in [
        ("/api/studio/steam-plant/boilers", compliant_sb_payload(&long_name)),
        ("/api/studio/steam-plant/condensate-return", compliant_cr_payload(&long_name)),
        ("/api/studio/steam-plant/piping-traps", compliant_st_payload(&long_name)),
    ] {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(payload)).await;
        assert_eq!(st, 400, "expected 400 for >120 char name on {url}");
    }

    for (url, mut payload) in [
        ("/api/studio/steam-plant/boilers", compliant_sb_payload("Locked SB")),
        ("/api/studio/steam-plant/condensate-return", compliant_cr_payload("Locked CR")),
        ("/api/studio/steam-plant/piping-traps", compliant_st_payload("Locked ST")),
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
async fn test_p114_ui_html_js_strict_csp_and_modal_markers() {
    let (base, _viewer, _reviewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "CSP missing script-src 'self': {csp}");
    let html = html_val["raw"].as_str().expect("html");
    assert!(html.contains("btn-p114-open"));
    assert!(html.contains("id=\"modal-p114\""));
    assert!(html.contains("<div class=\"modal modal-p114\">"));
    assert!(html.contains("p114-sb-create"));
    assert!(html.contains("p114-cr-create"));
    assert!(html.contains("p114-st-create"));
    assert!(html.contains(".modal-p114"));
    assert!(html.contains(".p114-list-row"));
    assert!(!html.contains("onclick="));

    let modal_start = html.find("id=\"modal-p114\"").expect("modal-p114 start");
    let modal_slice = &html[modal_start..];
    assert!(!modal_slice.contains("onchange="), "modal-p114 must not contain inline onchange=");
    assert!(!modal_slice.contains("style="), "modal-p114 must not contain inline style=");
    assert!(modal_slice.contains("role=\"dialog\""));
    assert!(modal_slice.contains("aria-modal=\"true\""));
    assert!(modal_slice.contains("aria-labelledby=\"modal-p114-title\""));
    assert!(modal_slice.contains("role=\"status\""));
    assert!(modal_slice.contains("aria-live=\"polite\""));
    assert!(modal_slice.contains("role=\"alert\""));

    let (st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    let js = js_val["raw"].as_str().expect("js");
    assert!(js.contains("/api/studio/steam-plant/boilers"));
    assert!(js.contains("/api/studio/steam-plant/condensate-return"));
    assert!(js.contains("/api/studio/steam-plant/piping-traps"));
    assert!(js.contains("p114-list-row"));
    assert!(js.contains("handleP114FocusTrap"));
    assert!(!js.contains("innerHTML"));
}
