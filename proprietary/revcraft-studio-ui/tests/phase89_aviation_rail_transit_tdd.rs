//! Phase 89 RED -> GREEN TDD: Aviation, Rail & Transit Infrastructure Systems Suite
//! (267 -> 270 MCP tools: AT #268 Airport Terminal Passenger Flow & Gate/Baggage Sizing,
//! TV #269 Transit Station Tunnel Ventilation & NFPA 130 Emergency Egress,
//! PB #270 Pedestrian Skybridge / Concourse Vibration & Live-Load Deck Sizing).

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase89.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase89-aviation-rail-transit-tdd-secret-32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor_tok = auth.issue_jwt("transit-eng", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("transit-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "transit-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "transit-viewer", Role::Viewer, now)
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
    let st = res.status();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (st, val)
}

#[tokio::test]
async fn phase89_airport_terminal_iata_adrm_flow_gates_baggage_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Viewer blocked from creating (403)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&viewer),
        Some(json!({
            "name": "Concourse-A-Optimum",
            "aircraft_mix": "narrowbody",
            "target_los": "optimum",
            "peak_hour_departing_pax": 1800,
            "peak_hour_arriving_pax": 1600,
            "avg_seats_per_flight": 180,
            "turnaround_min": 50.0,
            "gate_count": 14,
            "holdroom_area_m2": 3200.0,
            "security_lanes": 14,
            "lane_throughput_pax_hr": 150.0,
            "baggage_carousels": 4,
            "carousel_claim_length_m": 75.0,
            "baggage_hall_area_m2": 2800.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor creates compliant IATA ADRM Optimum terminal
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&editor),
        Some(json!({
            "name": "Concourse-A-Optimum",
            "aircraft_mix": "narrowbody",
            "target_los": "optimum",
            "peak_hour_departing_pax": 1800,
            "peak_hour_arriving_pax": 1600,
            "avg_seats_per_flight": 180,
            "turnaround_min": 50.0,
            "gate_count": 14,
            "holdroom_area_m2": 3200.0,
            "security_lanes": 14,
            "lane_throughput_pax_hr": 150.0,
            "baggage_carousels": 4,
            "carousel_claim_length_m": 75.0,
            "baggage_hall_area_m2": 2800.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["airport_terminal"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["gates_ok"], true);
    assert_eq!(rec["holdroom_ok"], true);
    assert_eq!(rec["security_ok"], true);
    assert_eq!(rec["baggage_ok"], true);
    assert_eq!(rec["code_compliant"], true);

    // Non-compliant overcrowded terminal (too few gates, under-sized holdroom & security)
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&editor),
        Some(json!({
            "name": "Concourse-B-Overcrowded",
            "aircraft_mix": "widebody",
            "target_los": "optimum",
            "peak_hour_departing_pax": 3000,
            "peak_hour_arriving_pax": 2800,
            "avg_seats_per_flight": 300,
            "turnaround_min": 90.0,
            "gate_count": 6,
            "holdroom_area_m2": 1000.0,
            "security_lanes": 8,
            "lane_throughput_pax_hr": 140.0,
            "baggage_carousels": 2,
            "carousel_claim_length_m": 40.0,
            "baggage_hall_area_m2": 1000.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let frec = &fail_rec["airport_terminal"];
    assert_eq!(frec["code_compliant"], false);
    assert_eq!(frec["gates_ok"], false);
    assert_eq!(frec["security_ok"], false);

    // Locked record cannot be deleted (409 CONFLICT)
    let (st, _) = send_json(&base, "DELETE", "/api/studio/transit-infra/airport-terminal/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Unknown field rejected (deny_unknown_fields)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&editor),
        Some(json!({
            "name": "Bad-Field",
            "aircraft_mix": "narrowbody",
            "target_los": "optimum",
            "peak_hour_departing_pax": 500,
            "peak_hour_arriving_pax": 500,
            "avg_seats_per_flight": 150,
            "turnaround_min": 45.0,
            "gate_count": 6,
            "holdroom_area_m2": 1200.0,
            "security_lanes": 6,
            "lane_throughput_pax_hr": 150.0,
            "baggage_carousels": 2,
            "carousel_claim_length_m": 60.0,
            "baggage_hall_area_m2": 1200.0,
            "unexpected_field": true
        })),
    )
    .await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);

    // Undo / Redo roundtrip
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_undo) = send_json(&base, "GET", "/api/studio/transit-infra/airport-terminal", Some(&viewer), None).await;
    assert_eq!(list_after_undo["count"], 1);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_after_redo) = send_json(&base, "GET", "/api/studio/transit-infra/airport-terminal", Some(&viewer), None).await;
    assert_eq!(list_after_redo["count"], 2);
}

#[tokio::test]
async fn phase89_tunnel_ventilation_nfpa130_critical_velocity_egress_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Viewer blocked from POST
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&viewer),
        Some(json!({
            "name": "Metro-Tube-North",
            "lining_material": "concrete_lined",
            "tunnel_length_m": 1200.0,
            "tunnel_area_m2": 32.0,
            "tunnel_height_m": 5.5,
            "tunnel_grade_pct": -2.0,
            "design_fire_mw": 20.0,
            "jet_fan_thrust_n": 800.0,
            "jet_fan_count": 6,
            "platform_occupant_load": 900,
            "platform_egress_width_m": 10.5,
            "total_egress_width_m": 10.5,
            "max_travel_distance_m": 85.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Compliant NFPA 130 tunnel & station egress
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&editor),
        Some(json!({
            "name": "Metro-Tube-North",
            "lining_material": "concrete_lined",
            "tunnel_length_m": 1200.0,
            "tunnel_area_m2": 32.0,
            "tunnel_height_m": 5.5,
            "tunnel_grade_pct": -2.0,
            "design_fire_mw": 20.0,
            "jet_fan_thrust_n": 800.0,
            "jet_fan_count": 6,
            "platform_occupant_load": 900,
            "platform_egress_width_m": 10.5,
            "total_egress_width_m": 10.5,
            "max_travel_distance_m": 85.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["tunnel_ventilation"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["critical_velocity_ok"], true);
    assert_eq!(rec["tenability_velocity_ok"], true);
    assert_eq!(rec["ventilation_thrust_ok"], true);
    assert_eq!(rec["platform_egress_ok"], true);
    assert_eq!(rec["total_egress_ok"], true);
    assert_eq!(rec["code_compliant"], true);
    let vc = rec["critical_velocity_m_s"].as_f64().unwrap();
    assert!(vc > 2.0 && vc < 4.5, "expected realistic 20MW critical velocity ~2.5-3.8 m/s, got {vc}");

    // Non-compliant: under-sized thrust & slow platform evacuation (> 4 min)
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&editor),
        Some(json!({
            "name": "Metro-Tube-Undersized",
            "lining_material": "shotcrete",
            "tunnel_length_m": 2000.0,
            "tunnel_area_m2": 30.0,
            "tunnel_height_m": 5.2,
            "tunnel_grade_pct": -4.0,
            "design_fire_mw": 40.0,
            "jet_fan_thrust_n": 600.0,
            "jet_fan_count": 3,
            "platform_occupant_load": 1800,
            "platform_egress_width_m": 3.0,
            "total_egress_width_m": 3.0,
            "max_travel_distance_m": 150.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let frec = &fail_rec["tunnel_ventilation"];
    assert_eq!(frec["code_compliant"], false);
    assert_eq!(frec["ventilation_thrust_ok"], false);
    assert_eq!(frec["platform_egress_ok"], false);

    // Locked 409 CONFLICT
    let (st, _) = send_json(&base, "DELETE", "/api/studio/transit-infra/tunnel-ventilation/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Undo + Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/transit-infra/tunnel-ventilation", Some(&viewer), None).await;
    assert_eq!(list_u["count"], 1);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/transit-infra/tunnel-ventilation", Some(&viewer), None).await;
    assert_eq!(list_r["count"], 2);
}

#[tokio::test]
async fn phase89_pedestrian_bridge_aashto_vibration_deflection_rbac_undo_redo() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    // Viewer blocked from POST
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&viewer),
        Some(json!({
            "name": "Concourse-Skybridge-East",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.0,
            "dead_load_kpa": 7.5,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 8000.0,
            "lateral_frequency_hz": 2.2,
            "damping_ratio": 0.025
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Compliant AASHTO LRFD / ISO 10137 skybridge
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&editor),
        Some(json!({
            "name": "Concourse-Skybridge-East",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.0,
            "dead_load_kpa": 7.5,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 8000.0,
            "lateral_frequency_hz": 2.2,
            "damping_ratio": 0.025
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "unexpected: {created}");
    let rec = &created["pedestrian_bridge"];
    assert_eq!(rec["id"], 1);
    assert_eq!(rec["live_load_ok"], true);
    assert_eq!(rec["clear_width_ok"], true);
    assert_eq!(rec["vertical_freq_ok"], true);
    assert_eq!(rec["lateral_freq_ok"], true);
    assert_eq!(rec["acceleration_ok"], true);
    assert_eq!(rec["deflection_ok"], true);
    assert_eq!(rec["code_compliant"], true);

    // Non-compliant flexible narrow bridge (fv < 3 Hz, fh < 1.3 Hz, LL < 4.3 kPa, excessive deflection)
    let (st, fail_rec) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&editor),
        Some(json!({
            "name": "Slender-Footbridge-Fail",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 42.0,
            "deck_clear_width_m": 2.0,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 3.5,
            "flexural_rigidity_ei_mn_m2": 80.0,
            "lateral_frequency_hz": 0.9,
            "damping_ratio": 0.008,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let frec = &fail_rec["pedestrian_bridge"];
    assert_eq!(frec["code_compliant"], false);
    assert_eq!(frec["live_load_ok"], false);
    assert_eq!(frec["clear_width_ok"], false);
    assert_eq!(frec["vertical_freq_ok"], false);
    assert_eq!(frec["lateral_freq_ok"], false);

    // Locked 409 CONFLICT
    let (st, _) = send_json(&base, "DELETE", "/api/studio/transit-infra/pedestrian-bridge/2", Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Undo + Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_u) = send_json(&base, "GET", "/api/studio/transit-infra/pedestrian-bridge", Some(&viewer), None).await;
    assert_eq!(list_u["count"], 1);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, list_r) = send_json(&base, "GET", "/api/studio/transit-infra/pedestrian-bridge", Some(&viewer), None).await;
    assert_eq!(list_r["count"], 2);
}

#[tokio::test]
async fn phase89_mcp_270_tools_parity_rbac_and_error_contracts() {
    let (base, _dir, editor, viewer) = make_test_app().await;

    let (st, list_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 270, "Phase 89 must expose exactly 270 MCP tools");
    for expected in ["revcraft_manage_airport_terminal", "revcraft_manage_tunnel_ventilation", "revcraft_manage_pedestrian_bridge"] {
        assert!(tools.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
    }

    // Editor creates all 3 via MCP
    let (st, at_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_airport_terminal",
                "arguments": {
                    "action": "create",
                    "name": "MCP-AT-01",
                    "aircraft_mix": "narrowbody",
                    "target_los": "optimum",
                    "peak_hour_departing_pax": 1200,
                    "peak_hour_arriving_pax": 1000,
                    "avg_seats_per_flight": 180,
                    "turnaround_min": 45.0,
                    "gate_count": 10,
                    "holdroom_area_m2": 2200.0,
                    "security_lanes": 10,
                    "lane_throughput_pax_hr": 150.0,
                    "baggage_carousels": 3,
                    "carousel_claim_length_m": 70.0,
                    "baggage_hall_area_m2": 2000.0
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(at_res["result"]["isError"], false);

    let (st, tv_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_tunnel_ventilation",
                "arguments": {
                    "action": "create",
                    "name": "MCP-TV-01",
                    "lining_material": "concrete_lined",
                    "tunnel_length_m": 1000.0,
                    "tunnel_area_m2": 32.0,
                    "tunnel_height_m": 5.5,
                    "tunnel_grade_pct": 0.0,
                    "design_fire_mw": 15.0,
                    "jet_fan_thrust_n": 1800.0,
                    "jet_fan_count": 8,
                    "platform_occupant_load": 800,
                    "platform_egress_width_m": 7.0,
                    "total_egress_width_m": 7.5,
                    "max_travel_distance_m": 75.0
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tv_res["result"]["isError"], false);

    let (st, pb_res) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_pedestrian_bridge",
                "arguments": {
                    "action": "create",
                    "name": "MCP-PB-01",
                    "support_condition": "simply_supported",
                    "environment_class": "outdoor_skybridge",
                    "span_length_m": 22.0,
                    "deck_clear_width_m": 3.5,
                    "dead_load_kpa": 4.8,
                    "design_live_load_kpa": 4.5,
                    "flexural_rigidity_ei_mn_m2": 280.0,
                    "lateral_frequency_hz": 2.0,
                    "damping_ratio": 0.02
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pb_res["result"]["isError"], false);

    // Viewer can call read-only "list" across all 3 tools
    for (req_id, tool_name) in
        [(5, "revcraft_manage_airport_terminal"), (6, "revcraft_manage_tunnel_ventilation"), (7, "revcraft_manage_pedestrian_bridge")]
    {
        let (st, v_list) = send_json(
            &base,
            "POST",
            "/api/studio/mcp",
            Some(&viewer),
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": { "action": "list" } }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(v_list["error"].is_null());
        assert_eq!(v_list["result"]["isError"], false);
    }

    // Viewer blocked from "create" and "delete" with exact FORBIDDEN_ROLE contract
    let (st, v_create) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "revcraft_manage_pedestrian_bridge",
                "arguments": {
                    "action": "create",
                    "name": "Viewer-Denied",
                    "support_condition": "simply_supported",
                    "environment_class": "indoor_concourse",
                    "span_length_m": 20.0,
                    "deck_clear_width_m": 3.5,
                    "dead_load_kpa": 4.5,
                    "design_live_load_kpa": 4.5,
                    "flexural_rigidity_ei_mn_m2": 250.0,
                    "lateral_frequency_hz": 2.0,
                    "damping_ratio": 0.02
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_create["result"]["isError"], true);
    assert!(v_create["result"]["content"][0]["text"].as_str().unwrap_or("").contains("FORBIDDEN_ROLE"));

    let (st, v_delete) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&viewer),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_tunnel_ventilation", "arguments": { "action": "delete", "id": 1 } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_delete["result"]["isError"], true);
    assert!(v_delete["result"]["content"][0]["text"].as_str().unwrap_or("").contains("FORBIDDEN_ROLE"));

    // Editor deletes all 3 created records via MCP
    for (req_id, tool_name) in
        [(10, "revcraft_manage_airport_terminal"), (11, "revcraft_manage_tunnel_ventilation"), (12, "revcraft_manage_pedestrian_bridge")]
    {
        let (st, del_res) = send_json(
            &base,
            "POST",
            "/api/studio/mcp",
            Some(&editor),
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": { "action": "delete", "id": 1 } }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(del_res["result"]["isError"], false, "delete failed for {tool_name}: {del_res}");
    }

    // Error contracts: unknown field, unknown tool, unknown JSON-RPC method (-32601)
    let (st, bad_field) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": "revcraft_manage_airport_terminal", "arguments": { "action": "list", "bogus_key": 1 } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_field["result"]["isError"], true);
    let bad_txt = bad_field["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(bad_txt.contains("UNKNOWN_FIELD") || bad_txt.contains("INVALID_PARAMS"));

    let (st, unk_tool) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": { "name": "revcraft_nonexistent_phase89_tool", "arguments": {} }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unk_tool["result"]["isError"], true);
    assert!(unk_tool["result"]["content"][0]["text"].as_str().unwrap_or("").contains("UNKNOWN_TOOL"));

    let (st, unk_method) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({ "jsonrpc": "2.0", "id": 15, "method": "tools/nonexistent", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unk_method["error"]["code"], -32601);
}

#[tokio::test]
async fn phase89_dos_caps_and_scene_reset() {
    let (base, _dir, editor, _viewer) = make_test_app().await;

    for i in 1..=512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/transit-infra/pedestrian-bridge",
            Some(&editor),
            Some(json!({
                "name": format!("PB-{i}"),
                "support_condition": "simply_supported",
                "environment_class": "indoor_concourse",
                "span_length_m": 20.0,
                "deck_clear_width_m": 3.5,
                "dead_load_kpa": 4.5,
                "design_live_load_kpa": 4.5,
                "flexural_rigidity_ei_mn_m2": 250.0,
                "lateral_frequency_hz": 2.0,
                "damping_ratio": 0.02
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&editor),
        Some(json!({
            "name": "PB-513",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 20.0,
            "deck_clear_width_m": 3.5,
            "dead_load_kpa": 4.5,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 250.0,
            "lateral_frequency_hz": 2.0,
            "damping_ratio": 0.02
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "513th record must hit 512 cap");

    // Scene reset clears all Phase 89 collections (AT, TV, PB)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&editor),
        Some(json!({
            "name": "AT-Reset-Check",
            "aircraft_mix": "mixed",
            "target_los": "optimum",
            "peak_hour_departing_pax": 600,
            "peak_hour_arriving_pax": 600,
            "avg_seats_per_flight": 180,
            "turnaround_min": 50.0,
            "gate_count": 6,
            "holdroom_area_m2": 1500.0,
            "security_lanes": 6,
            "lane_throughput_pax_hr": 150.0,
            "baggage_carousels": 3,
            "carousel_claim_length_m": 50.0,
            "baggage_hall_area_m2": 1200.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&editor),
        Some(json!({
            "name": "TV-Reset-Check",
            "lining_material": "concrete_lined",
            "tunnel_length_m": 800.0,
            "tunnel_area_m2": 45.0,
            "tunnel_height_m": 6.0,
            "tunnel_grade_pct": 0.0,
            "design_fire_mw": 15.0,
            "jet_fan_thrust_n": 800.0,
            "jet_fan_count": 6,
            "platform_occupant_load": 900,
            "platform_egress_width_m": 10.5,
            "total_egress_width_m": 10.5,
            "max_travel_distance_m": 72.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    for ep in [
        "/api/studio/transit-infra/airport-terminal",
        "/api/studio/transit-infra/tunnel-ventilation",
        "/api/studio/transit-infra/pedestrian-bridge",
    ] {
        let (_, list_after) = send_json(&base, "GET", ep, Some(&editor), None).await;
        assert_eq!(list_after["count"], 0, "scene reset must clear {ep}");
    }
}

#[tokio::test]
async fn phase89_validation_enums_ranges_text_admin_rbac_and_unknown_fields() {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase89_val.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase89-aviation-rail-transit-tdd-secret-32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let viewer = auth.issue_jwt("transit-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "transit-viewer", Role::Viewer, now)
        .expect("set viewer");
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Invalid enums -> 400 BAD_REQUEST across all 5 Phase 89 enums
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&admin),
        Some(json!({
            "name": "AT-BadMix",
            "aircraft_mix": "supersonic",
            "target_los": "optimum",
            "peak_hour_departing_pax": 600,
            "peak_hour_arriving_pax": 600,
            "avg_seats_per_flight": 180,
            "turnaround_min": 50.0,
            "gate_count": 6,
            "holdroom_area_m2": 1500.0,
            "security_lanes": 6,
            "lane_throughput_pax_hr": 150.0,
            "baggage_carousels": 3,
            "carousel_claim_length_m": 50.0,
            "baggage_hall_area_m2": 1200.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/airport-terminal",
        Some(&admin),
        Some(json!({
            "name": "AT-BadLos",
            "aircraft_mix": "mixed",
            "target_los": "luxury",
            "peak_hour_departing_pax": 600,
            "peak_hour_arriving_pax": 600,
            "avg_seats_per_flight": 180,
            "turnaround_min": 50.0,
            "gate_count": 6,
            "holdroom_area_m2": 1500.0,
            "security_lanes": 6,
            "lane_throughput_pax_hr": 150.0,
            "baggage_carousels": 3,
            "carousel_claim_length_m": 50.0,
            "baggage_hall_area_m2": 1200.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&admin),
        Some(json!({
            "name": "TV-BadLining",
            "lining_material": "brick_arch",
            "tunnel_length_m": 800.0,
            "tunnel_area_m2": 45.0,
            "tunnel_height_m": 6.0,
            "tunnel_grade_pct": 0.0,
            "design_fire_mw": 15.0,
            "jet_fan_thrust_n": 800.0,
            "jet_fan_count": 6,
            "platform_occupant_load": 900,
            "platform_egress_width_m": 10.5,
            "total_egress_width_m": 10.5,
            "max_travel_distance_m": 72.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&admin),
        Some(json!({
            "name": "PB-BadSupport",
            "support_condition": "cantilever",
            "environment_class": "indoor_concourse",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.5,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 4000.0,
            "lateral_frequency_hz": 1.8,
            "damping_ratio": 0.02
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&admin),
        Some(json!({
            "name": "PB-BadEnv",
            "support_condition": "simply_supported",
            "environment_class": "subsea_tunnel",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.5,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 4000.0,
            "lateral_frequency_hz": 1.8,
            "damping_ratio": 0.02
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. Out-of-range numeric bounds & validate_text rejections -> 400 BAD_REQUEST
    let long_name = "X".repeat(129);
    for bad_name in ["", "   ", long_name.as_str(), "Bad\x07Name"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/transit-infra/pedestrian-bridge",
            Some(&admin),
            Some(json!({
                "name": bad_name,
                "support_condition": "simply_supported",
                "environment_class": "indoor_concourse",
                "span_length_m": 24.0,
                "deck_clear_width_m": 4.5,
                "dead_load_kpa": 6.0,
                "design_live_load_kpa": 4.5,
                "flexural_rigidity_ei_mn_m2": 4000.0,
                "lateral_frequency_hz": 1.8,
                "damping_ratio": 0.02
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for bad name");
    }

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&admin),
        Some(json!({
            "name": "PB-BadSpan",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 1.0,
            "deck_clear_width_m": 4.5,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 4000.0,
            "lateral_frequency_hz": 1.8,
            "damping_ratio": 0.02
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&admin),
        Some(json!({
            "name": "TV-ZeroFans",
            "lining_material": "concrete_lined",
            "tunnel_length_m": 800.0,
            "tunnel_area_m2": 45.0,
            "tunnel_height_m": 6.0,
            "tunnel_grade_pct": 0.0,
            "design_fire_mw": 15.0,
            "jet_fan_thrust_n": 800.0,
            "jet_fan_count": 0,
            "platform_occupant_load": 900,
            "platform_egress_width_m": 10.5,
            "total_egress_width_m": 10.5,
            "max_travel_distance_m": 72.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Unknown-field rejection on TV & PB
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/tunnel-ventilation",
        Some(&admin),
        Some(json!({
            "name": "TV-Unknown",
            "lining_material": "concrete_lined",
            "tunnel_length_m": 800.0,
            "tunnel_area_m2": 45.0,
            "tunnel_height_m": 6.0,
            "tunnel_grade_pct": 0.0,
            "design_fire_mw": 15.0,
            "jet_fan_thrust_n": 800.0,
            "jet_fan_count": 6,
            "platform_occupant_load": 900,
            "platform_egress_width_m": 10.5,
            "total_egress_width_m": 10.5,
            "max_travel_distance_m": 72.0,
            "unexpected_field": true
        })),
    )
    .await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&admin),
        Some(json!({
            "name": "PB-Unknown",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.5,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 4000.0,
            "lateral_frequency_hz": 1.8,
            "damping_ratio": 0.02,
            "unexpected_field": 42
        })),
    )
    .await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);

    // 4. Verify continuous_two_span uses lambda1 = pi^2 (matches simply_supported fv) & Admin create + Viewer DELETE 403
    let (st, ss) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&admin),
        Some(json!({
            "name": "PB-Simply",
            "support_condition": "simply_supported",
            "environment_class": "indoor_concourse",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.5,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 4000.0,
            "lateral_frequency_hz": 1.8,
            "damping_ratio": 0.02
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, c2) = send_json(
        &base,
        "POST",
        "/api/studio/transit-infra/pedestrian-bridge",
        Some(&admin),
        Some(json!({
            "name": "PB-Cont2Span",
            "support_condition": "continuous_two_span",
            "environment_class": "indoor_concourse",
            "span_length_m": 24.0,
            "deck_clear_width_m": 4.5,
            "dead_load_kpa": 6.0,
            "design_live_load_kpa": 4.5,
            "flexural_rigidity_ei_mn_m2": 4000.0,
            "lateral_frequency_hz": 1.8,
            "damping_ratio": 0.02
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(ss["pedestrian_bridge"]["vertical_frequency_hz"], c2["pedestrian_bridge"]["vertical_frequency_hz"]);
    let ss_defl = ss["pedestrian_bridge"]["live_load_deflection_mm"].as_f64().unwrap();
    let c2_defl = c2["pedestrian_bridge"]["live_load_deflection_mm"].as_f64().unwrap();
    assert!(c2_defl < ss_defl, "continuous_two_span deflection must be smaller than simply_supported");

    // Viewer DELETE -> 403, Admin DELETE -> 200
    let ss_id = ss["pedestrian_bridge"]["id"].as_u64().unwrap();
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/transit-infra/pedestrian-bridge/{ss_id}"), Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/transit-infra/pedestrian-bridge/{ss_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
}
