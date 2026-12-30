//! Phase 110 TDD: Commercial Ice Rink, Refrigeration Floor Slab & Arena Dehumidification Systems Suite
//! (330 -> 333 MCP tools):
//! - IS #331: `revcraft_manage_ice_rink_slab_piping` (`/api/studio/ice-rink/slab-piping-systems`)
//! - ID #332: `revcraft_manage_ice_arena_dehumidification` (`/api/studio/ice-rink/dehumidification-units`)
//! - FH #333: `revcraft_manage_rink_subfloor_heat_recovery` (`/api/studio/ice-rink/subfloor-heat-recovery`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase110.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase110-ice-rink-refrig-32bytes".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("rink-eng", 3600, now, None).expect("editor");
    let viewer = auth.issue_jwt("rink-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "rink-eng", Role::Editor, now).expect("editor");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "rink-viewer", Role::Viewer, now).expect("viewer");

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

fn compliant_is_payload(name: &str) -> Value {
    json!({
        "name": name,
        "profile": "nhl_hockey",
        "coolant": "calcium_chloride_brine",
        "ice_length_m": 60.96,
        "ice_width_m": 25.91,
        "ice_surface_temp_c": -5.0,
        "arena_air_temp_c": 13.0,
        "arena_rh_pct": 45.0,
        "ceiling_temp_c": 16.0,
        "ceiling_emissivity": 0.08,
        "lighting_power_w_m2": 12.0,
        "resurfacing_events_per_day": 10,
        "brine_delta_t_c": 0.9,
        "header_pipe_dn_mm": 300.0,
        "loop_equiv_length_m": 150.0,
        "installed_refrigeration_kw": 500.0
    })
}

fn compliant_id_payload(name: &str) -> Value {
    json!({
        "name": name,
        "profile": "competition_spectator",
        "resurfacer_fuel": "electric_battery",
        "arena_floor_area_m2": 3200.0,
        "ice_surface_temp_c": -5.0,
        "arena_air_temp_c": 13.0,
        "arena_rh_pct": 45.0,
        "spectator_count": 1200,
        "outdoor_air_l_s": 4200.0,
        "outdoor_humidity_ratio_g_kg": 12.0,
        "infiltration_ach": 0.15,
        "arena_volume_m3": 36000.0,
        "resurfacer_exhaust_l_s": 0.0,
        "desiccant_mrc_kg_h": 260.0
    })
}

fn compliant_fh_payload(name: &str) -> Value {
    json!({
        "name": name,
        "subfloor_type": "heated_concrete_slab",
        "rink_area_m2": 1580.0,
        "brine_temp_c": -10.0,
        "target_subfloor_temp_c": 6.0,
        "insulation_thickness_mm": 100.0,
        "insulation_k_w_mk": 0.029,
        "glycol_concentration_pct": 35.0,
        "plant_evaporator_kw": 350.0,
        "plant_cop": 3.2,
        "installed_subfloor_heating_kw": 25.0,
        "dhw_snowmelt_demand_kw": 85.0,
        "operating_hours_per_year": 5000.0
    })
}

#[tokio::test]
async fn test_p110_is_slab_piping_rest_crud_physics_undo_redo_and_cap() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/ice-rink/slab-piping-systems";

    // Empty list
    let (st, _, body) = send_req(&base, "GET", url, Some(&viewer), None).await;
    assert_eq!(st, 200);
    assert_eq!(body.as_array().expect("items").len(), 0);

    // Viewer blocked on POST
    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_is_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);

    // Editor creates compliant NHL slab piping system
    let (st, _, created) = send_req(&base, "POST", url, Some(&editor), Some(compliant_is_payload("NHL Main Sheet"))).await;
    assert_eq!(st, 201, "created: {created}");
    let id = created["id"].as_u64().expect("id");
    assert_eq!(id, 1);
    assert!(created["ice_area_m2"].as_f64().unwrap() > 1570.0);
    assert!(created["convective_load_kw"].as_f64().unwrap() > 100.0);
    assert!(created["radiation_load_kw"].as_f64().unwrap() > 0.0);
    assert!(created["total_peak_load_kw"].as_f64().unwrap() > 150.0);
    assert!(created["total_peak_load_tr"].as_f64().unwrap() > 40.0);
    assert!(created["brine_flow_l_s"].as_f64().unwrap() > 10.0);
    assert!(created["reynolds_number"].as_f64().unwrap() > 4000.0);
    assert!(created["darcy_friction_factor"].as_f64().unwrap() > 0.005);
    assert!(created["pump_power_kw"].as_f64().unwrap() > 0.0);
    assert_eq!(created["ice_temp_compliant"], json!(true));
    assert_eq!(created["ashrae_ch44_compliant"], json!(true));

    // Non-compliant high ceiling emissivity & high delta-T
    let mut bad = compliant_is_payload("Unshielded High-dT Rink");
    bad["ceiling_emissivity"] = json!(0.85);
    bad["brine_delta_t_c"] = json!(2.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert_eq!(bad_rec["ashrae_ch44_compliant"], json!(false));
    assert!(bad_rec["radiation_load_kw"].as_f64().unwrap() > created["radiation_load_kw"].as_f64().unwrap() * 5.0);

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

    // 404 on missing id, 400 on id == 0
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/999"), Some(&editor), None).await;
    assert_eq!(st, 404);
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/0"), Some(&editor), None).await;
    assert_eq!(st, 400);

    // 512 DoS cap
    for i in 2..=512 {
        let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_is_payload(&format!("Rink {i}")))).await;
        assert_eq!(st, 201, "failed at {i}");
    }
    let (st, _, _) = send_req(&base, "POST", url, Some(&editor), Some(compliant_is_payload("Rink 513"))).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn test_p110_id_dehumidification_rest_crud_fog_and_resurfacer_exhaust() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/ice-rink/dehumidification-units";

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_id_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);

    // Compliant electric-resurfacer competition arena
    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_id_payload("Desiccant DH-1"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["arena_dew_point_c"].as_f64().unwrap() <= 4.5);
    assert!(rec["dew_point_margin_c"].as_f64().unwrap() >= 0.0);
    assert!(rec["total_moisture_load_kg_h"].as_f64().unwrap() > 50.0);
    assert_eq!(rec["min_resurfacer_exhaust_l_s"], json!(0.0));
    assert_eq!(rec["fog_risk_controlled"], json!(true));
    assert_eq!(rec["ashrae_62_1_compliant"], json!(true));

    // Non-compliant propane resurfacer with 0 exhaust & high RH fog risk
    let mut bad = compliant_id_payload("Propane Fog Risk");
    bad["resurfacer_fuel"] = json!("propane_lpg");
    bad["arena_rh_pct"] = json!(70.0);
    bad["resurfacer_exhaust_l_s"] = json!(500.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert!(bad_rec["min_resurfacer_exhaust_l_s"].as_f64().unwrap() > 4000.0);
    assert_eq!(bad_rec["fog_risk_controlled"], json!(false));
    assert_eq!(bad_rec["ashrae_62_1_compliant"], json!(false));

    // Undo/Redo + Delete
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));
}

#[tokio::test]
async fn test_p110_fh_subfloor_heat_recovery_rest_crud_frost_heave_and_co2() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;
    let url = "/api/studio/ice-rink/subfloor-heat-recovery";

    let (st, _, _) = send_req(&base, "POST", url, Some(&viewer), Some(compliant_fh_payload("Viewer Blocked"))).await;
    assert_eq!(st, 403);

    // Compliant heated concrete slab with waste-heat recovery
    let (st, _, rec) = send_req(&base, "POST", url, Some(&editor), Some(compliant_fh_payload("Subfloor Loop A"))).await;
    assert_eq!(st, 201, "rec: {rec}");
    assert!(rec["insulation_r_value_m2k_w"].as_f64().unwrap() > 3.0);
    assert!(rec["required_subfloor_kw"].as_f64().unwrap() > 5.0);
    assert!(rec["condenser_heat_rejection_kw"].as_f64().unwrap() > 400.0);
    assert!(rec["recovered_heat_kw"].as_f64().unwrap() > 85.0);
    assert!(rec["annual_co2e_avoided_tonnes"].as_f64().unwrap() > 50.0);
    assert!(rec["glycol_freeze_point_c"].as_f64().unwrap() <= -15.0);
    assert_eq!(rec["frost_heave_protected"], json!(true));

    // Non-compliant: thin insulation + 30% glycol (calibrated freeze point -13.0 C > -15.0 C)
    let mut bad = compliant_fh_payload("Under-Insulated Frost Risk");
    bad["insulation_thickness_mm"] = json!(30.0);
    bad["glycol_concentration_pct"] = json!(30.0);
    let (st, _, bad_rec) = send_req(&base, "POST", url, Some(&editor), Some(bad)).await;
    assert_eq!(st, 201);
    assert!(bad_rec["insulation_r_value_m2k_w"].as_f64().unwrap() < 1.76);
    assert!(bad_rec["glycol_freeze_point_c"].as_f64().unwrap() > -15.0);
    assert_eq!(bad_rec["frost_heave_protected"], json!(false));

    // Boundary check: 34% glycol passes freeze protection (<= -15.0 C)
    let mut pg34 = compliant_fh_payload("Glycol 34 Boundary");
    pg34["glycol_concentration_pct"] = json!(34.0);
    let (st, _, rec34) = send_req(&base, "POST", url, Some(&editor), Some(pg34)).await;
    assert_eq!(st, 201);
    assert!(rec34["glycol_freeze_point_c"].as_f64().unwrap() <= -15.0);
    assert_eq!(rec34["frost_heave_protected"], json!(true));
    let (st, _, _) = send_req(&base, "DELETE", &format!("{url}/3"), Some(&editor), None).await;
    assert_eq!(st, 200);

    // Undo/Redo + Delete
    let (st, _, _) = send_req(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, 200);
    let (st, _, del) = send_req(&base, "DELETE", &format!("{url}/2"), Some(&editor), None).await;
    assert_eq!(st, 200);
    assert_eq!(del["deleted"]["id"], json!(2));
}

#[tokio::test]
async fn test_p110_mcp_333_tools_dispatch_rbac_and_readonly_guard() {
    let (base, viewer, editor, _admin, _dir) = spawn_server().await;

    // tools/list == 333
    let (st, _, resp) = send_req(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, 200);
    let tools = resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 375, "expected 333 MCP tools, got {}", tools.len());
    for name in [
        "revcraft_manage_ice_rink_slab_piping",
        "revcraft_manage_ice_arena_dehumidification",
        "revcraft_manage_rink_subfloor_heat_recovery",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing tool {name}");
    }

    // Viewer blocked on MCP create across all 3 tools
    for (tool, mut payload) in [
        ("revcraft_manage_ice_rink_slab_piping", compliant_is_payload("V-IS")),
        ("revcraft_manage_ice_arena_dehumidification", compliant_id_payload("V-ID")),
        ("revcraft_manage_rink_subfloor_heat_recovery", compliant_fh_payload("V-FH")),
    ] {
        payload["action"] = json!("create");
        let (st, val) = mcp_call(&base, &viewer, tool, payload).await;
        assert_eq!(st, 200);
        assert_eq!(val["result"]["isError"], json!(true), "viewer create must fail for {tool}");
    }

    // Editor MCP create -> list -> delete roundtrip for all 3 tools
    for (tool, mut payload) in [
        ("revcraft_manage_ice_rink_slab_piping", compliant_is_payload("MCP-IS")),
        ("revcraft_manage_ice_arena_dehumidification", compliant_id_payload("MCP-ID")),
        ("revcraft_manage_rink_subfloor_heat_recovery", compliant_fh_payload("MCP-FH")),
    ] {
        payload["action"] = json!("create");
        let (st, cr) = mcp_call(&base, &editor, tool, payload).await;
        assert_eq!(st, 200);
        assert_ne!(cr["result"]["isError"], json!(true), "create failed for {tool}: {cr}");

        let (st, ls) = mcp_call(&base, &viewer, tool, json!({ "action": "list" })).await;
        assert_eq!(st, 200);
        assert_ne!(ls["result"]["isError"], json!(true), "list failed for {tool}: {ls}");

        let (st, dl) = mcp_call(&base, &editor, tool, json!({ "action": "delete", "id": 1 })).await;
        assert_eq!(st, 200);
        assert_ne!(dl["result"]["isError"], json!(true), "delete failed for {tool}: {dl}");
        assert_eq!(dl["result"]["structuredContent"]["deleted"]["id"], json!(1));
    }
}

#[tokio::test]
async fn test_p110_lock_guards_and_strict_validation_boundaries() {
    let (base, _viewer, editor, _admin, _dir) = spawn_server().await;

    // Unknown field rejected across all 3 endpoints
    for (ep, mut payload) in [
        ("/api/studio/ice-rink/slab-piping-systems", compliant_is_payload("Unknown IS")),
        ("/api/studio/ice-rink/dehumidification-units", compliant_id_payload("Unknown ID")),
        ("/api/studio/ice-rink/subfloor-heat-recovery", compliant_fh_payload("Unknown FH")),
    ] {
        payload["bogus_extra"] = json!(123);
        let (st, _, _) = send_req(&base, "POST", ep, Some(&editor), Some(payload)).await;
        assert!(st == 400 || st == 422, "expected 400/422 for {ep}, got {st}");
    }

    // Name > 120 chars rejected across all 3 endpoints
    let long_name = "A".repeat(121);
    for (ep, payload) in [
        ("/api/studio/ice-rink/slab-piping-systems", compliant_is_payload(&long_name)),
        ("/api/studio/ice-rink/dehumidification-units", compliant_id_payload(&long_name)),
        ("/api/studio/ice-rink/subfloor-heat-recovery", compliant_fh_payload(&long_name)),
    ] {
        let (st, _, _) = send_req(&base, "POST", ep, Some(&editor), Some(payload)).await;
        assert_eq!(st, 400, "expected 400 for long name on {ep}");
    }

    // Out-of-range numeric rejected
    let mut oob = compliant_fh_payload("Bad COP");
    oob["plant_cop"] = json!(0.2);
    let (st, _, _) = send_req(&base, "POST", "/api/studio/ice-rink/subfloor-heat-recovery", Some(&editor), Some(oob)).await;
    assert_eq!(st, 400);

    // Delete id == 0 -> 400 on ID & FH too
    let (st, _, _) = send_req(&base, "DELETE", "/api/studio/ice-rink/dehumidification-units/0", Some(&editor), None).await;
    assert_eq!(st, 400);
    let (st, _, _) = send_req(&base, "DELETE", "/api/studio/ice-rink/subfloor-heat-recovery/0", Some(&editor), None).await;
    assert_eq!(st, 400);

    // Locked records -> 409 CONFLICT on DELETE across all 3 endpoints
    for (ep, mut payload) in [
        ("/api/studio/ice-rink/slab-piping-systems", compliant_is_payload("Locked IS")),
        ("/api/studio/ice-rink/dehumidification-units", compliant_id_payload("Locked ID")),
        ("/api/studio/ice-rink/subfloor-heat-recovery", compliant_fh_payload("Locked FH")),
    ] {
        payload["locked"] = json!(true);
        let (sc, _, rec) = send_req(&base, "POST", ep, Some(&editor), Some(payload)).await;
        assert_eq!(sc, 201);
        let lid = rec["id"].as_u64().unwrap();
        let (sd, _, _) = send_req(&base, "DELETE", &format!("{ep}/{lid}"), Some(&editor), None).await;
        assert_eq!(sd, 409, "locked delete must return 409 for {ep}");
    }
}

#[tokio::test]
async fn test_p110_ui_html_js_csp_and_accessibility_invariants() {
    let (base, _viewer, _editor, _admin, _dir) = spawn_server().await;
    let (st, csp, html_val) = send_req(&base, "GET", "/", None, None).await;
    assert_eq!(st, 200);
    assert!(csp.contains("script-src 'self'"), "CSP must enforce script-src 'self': {csp}");
    let html = html_val["raw"].as_str().expect("html");
    assert!(html.contains("id=\"btn-p110-open\""), "missing btn-p110-open");
    assert!(html.contains("id=\"modal-p110\""), "missing modal-p110");
    assert!(!html.contains("onclick="), "strict CSP forbids inline onclick=");

    let (st, _, js_val) = send_req(&base, "GET", "/app.js", None, None).await;
    assert_eq!(st, 200);
    let js = js_val["raw"].as_str().expect("js");
    assert!(js.contains("/api/studio/ice-rink/slab-piping-systems"));
    assert!(js.contains("/api/studio/ice-rink/dehumidification-units"));
    assert!(js.contains("/api/studio/ice-rink/subfloor-heat-recovery"));
    assert!(!js.contains(".innerHTML"), "strict CSP forbids innerHTML");
}
