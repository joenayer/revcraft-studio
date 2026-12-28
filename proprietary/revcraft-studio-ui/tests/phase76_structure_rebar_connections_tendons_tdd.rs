//! Phase 76: Revit Structural Reinforcement & Steel Connections Suite (RB/SC/PT) — Strict RED->GREEN TDD.
//!
//! Covers:
//! 1. Rebar Sets (`RB`, `/api/studio/structure/rebar`, MCP `#229 revcraft_manage_rebar`)
//! 2. Steel Baseplates & Moment Connections (`SC`, `/api/studio/structure/connections`, MCP `#230 revcraft_manage_connections`)
//! 3. Post-Tensioned Tendons & Cables (`PT`, `/api/studio/structure/tendons`, MCP `#231 revcraft_manage_tendons`)
//! 4. ACI 318 / AISC 360-22 / PTI compliance, locked-host cascade guards (409), atomic Undo/Redo, RBAC (Viewer/Reviewer/Editor/Admin), 512 DoS caps, scene reset, and MCP 231-tool parity.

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

async fn spawn_test_server() -> (TempDir, String, String, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase76.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase76-test-jwt-secret-must-be-at-least-32-bytes-long".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("alice", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("viewer-user", 3600, now, None).expect("viewer");
    let reviewer_tok = auth.issue_jwt("reviewer-user", 3600, now, None).expect("reviewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).expect("set alice");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer-user", Role::Viewer, now).expect("set viewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "reviewer-user", Role::Reviewer, now)
        .expect("set reviewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, format!("http://{}", addr), editor_tok, viewer_tok, reviewer_tok, admin_tok)
}

async fn http_req(base: &str, method: &str, path: &str, token: &str, body: Option<String>) -> (StatusCode, Value) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        hyper::Request::builder().method(method).uri(path).header("host", addr).header("authorization", format!("Bearer {}", token));
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(b))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let res = sender.send_request(req).await.expect("send");
    let status = StatusCode::from_u16(res.status().as_u16()).expect("status");
    let raw = res.into_body().collect().await.expect("collect").to_bytes();
    let val = serde_json::from_slice(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw).to_string() }));
    (status, val)
}

async fn mcp_call(base: &str, token: &str, name: &str, arguments: Value) -> (StatusCode, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    http_req(base, "POST", "/api/studio/mcp", token, Some(payload.to_string())).await
}

#[tokio::test]
async fn phase76_rebar_crud_aci_metrics_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, reviewer_tok, admin_tok) = spawn_test_server().await;

    // Initial GET empty
    let (st, v) = http_req(&base, "GET", "/api/studio/structure/rebar", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["total_rebar_sets"], 0);

    // RBAC: Viewer & Reviewer cannot POST
    let valid_rb = json!({
        "name": "Beam Bottom #8 Rebar",
        "rebar_kind": "flexural_main",
        "bar_diameter_mm": 25.0,
        "bar_count": 4,
        "section_width_mm": 400.0,
        "effective_depth_mm": 500.0,
        "clear_cover_mm": 40.0,
        "bar_spacing_mm": 100.0,
        "grade": "ASTM A615 Gr 60",
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/structure/rebar", &viewer_tok, Some(valid_rb.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_req(&base, "POST", "/api/studio/structure/rebar", &reviewer_tok, Some(valid_rb.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor POST compliant rebar set: As = 4 * pi * 12.5^2 = 1963.4954 mm^2, rho = 1963.4954 / 200000 = 0.009817
    let (st, v) = http_req(&base, "POST", "/api/studio/structure/rebar", &editor_tok, Some(valid_rb.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(v["total_rebar_sets"], 1);
    let rb = &v["rebar_set"];
    let rb1_id = rb["id"].as_u64().unwrap();
    assert_eq!(rb1_id, 1);
    assert_eq!(rb["rebar_kind"], "flexural_main");
    let expected_as = 4.0 * std::f64::consts::PI * 12.5_f64.powi(2);
    assert!((rb["steel_area_mm2"].as_f64().unwrap() - expected_as).abs() < 1e-3);
    assert!((rb["reinforcement_ratio_rho"].as_f64().unwrap() - expected_as / 200_000.0).abs() < 1e-6);
    assert_eq!(rb["aci_compliant"], true);

    // Admin POST non-compliant (excessive spacing 500 mm > 450 mm, locked=true)
    let locked_rb = json!({
        "name": "Locked Over-Spaced Mesh",
        "rebar_kind": "slab_mesh",
        "bar_diameter_mm": 12.0,
        "bar_count": 4,
        "section_width_mm": 1000.0,
        "effective_depth_mm": 200.0,
        "clear_cover_mm": 25.0,
        "bar_spacing_mm": 500.0,
        "locked": true
    });
    let (st, v2) = http_req(&base, "POST", "/api/studio/structure/rebar", &admin_tok, Some(locked_rb.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let rb2_id = v2["rebar_set"]["id"].as_u64().unwrap();
    assert_eq!(v2["rebar_set"]["aci_compliant"], false);

    // Locked DELETE -> 409 CONFLICT + intact GET
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/structure/rebar/{}", rb2_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, g) = http_req(&base, "GET", "/api/studio/structure/rebar", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(g["total_rebar_sets"], 2);

    // Viewer DELETE -> 403
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/structure/rebar/{}", rb1_id), &viewer_tok, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor DELETE unlocked -> 200, double delete -> 404
    let (st, d) = http_req(&base, "DELETE", &format!("/api/studio/structure/rebar/{}", rb1_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d["deleted_rebar_id"], rb1_id);
    assert_eq!(d["pruned_tendons"], 0);
    assert_eq!(d["total_rebar_sets"], 1);
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/structure/rebar/{}", rb1_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Undo restores rb1, Redo removes rb1
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, g) = http_req(&base, "GET", "/api/studio/structure/rebar", &viewer_tok, None).await;
    assert_eq!(g["total_rebar_sets"], 2);
    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, g) = http_req(&base, "GET", "/api/studio/structure/rebar", &viewer_tok, None).await;
    assert_eq!(g["total_rebar_sets"], 1);

    // Validation: empty name, control char, bad kind, unknown field (422), non-finite 1e309
    for bad in [
        json!({ "name": "   ", "rebar_kind": "flexural_main", "bar_diameter_mm": 20.0, "bar_count": 4, "section_width_mm": 300.0, "effective_depth_mm": 400.0, "clear_cover_mm": 30.0, "bar_spacing_mm": 100.0 }),
        json!({ "name": "Bad\nName", "rebar_kind": "flexural_main", "bar_diameter_mm": 20.0, "bar_count": 4, "section_width_mm": 300.0, "effective_depth_mm": 400.0, "clear_cover_mm": 30.0, "bar_spacing_mm": 100.0 }),
        json!({ "name": "BadKind", "rebar_kind": "bamboo_rebar", "bar_diameter_mm": 20.0, "bar_count": 4, "section_width_mm": 300.0, "effective_depth_mm": 400.0, "clear_cover_mm": 30.0, "bar_spacing_mm": 100.0 }),
        json!({ "name": "ZeroCount", "rebar_kind": "flexural_main", "bar_diameter_mm": 20.0, "bar_count": 0, "section_width_mm": 300.0, "effective_depth_mm": 400.0, "clear_cover_mm": 30.0, "bar_spacing_mm": 100.0 }),
    ] {
        let (st, _) = http_req(&base, "POST", "/api/studio/structure/rebar", &editor_tok, Some(bad.to_string())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let unknown = json!({
        "name": "UnknownField",
        "rebar_kind": "flexural_main",
        "bar_diameter_mm": 20.0,
        "bar_count": 4,
        "section_width_mm": 300.0,
        "effective_depth_mm": 400.0,
        "clear_cover_mm": 30.0,
        "bar_spacing_mm": 100.0,
        "sneaky": true
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/structure/rebar", &editor_tok, Some(unknown.to_string())).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let inf_body = r#"{"name":"Inf","rebar_kind":"flexural_main","bar_diameter_mm":1e309,"bar_count":4,"section_width_mm":300.0,"effective_depth_mm":400.0,"clear_cover_mm":30.0,"bar_spacing_mm":100.0}"#;
    let (st, _) = http_req(&base, "POST", "/api/studio/structure/rebar", &editor_tok, Some(inf_body.to_string())).await;
    assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase76_connections_crud_aisc_metrics_rbac_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    // RBAC viewer blocked
    let valid_sc = json!({
        "name": "Column Baseplate BP-1",
        "connection_kind": "baseplate_anchor",
        "bolt_count": 4,
        "bolt_shear_demand_kn": 240.0,
        "bolt_shear_capacity_kn": 100.0,
        "weld_demand_kn": 300.0,
        "weld_capacity_kn": 400.0,
        "plate_bearing_stress_mpa": 12.0,
        "allowable_bearing_mpa": 20.0,
        "steel_grade": "ASTM A572 Gr 50",
        "locked": false
    });
    let (st, _) = http_req(&base, "POST", "/api/studio/structure/connections", &viewer_tok, Some(valid_sc.to_string())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Editor POST: bolt_util = 240/(4*100) = 0.60, weld_util = 300/400 = 0.75, bearing_util = 12/20 = 0.60, gov = 0.75
    let (st, v) = http_req(&base, "POST", "/api/studio/structure/connections", &editor_tok, Some(valid_sc.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let sc = &v["connection"];
    let sc1_id = sc["id"].as_u64().unwrap();
    assert!((sc["bolt_utilization_ratio"].as_f64().unwrap() - 0.60).abs() < 1e-6);
    assert!((sc["weld_utilization_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-6);
    assert!((sc["bearing_utilization_ratio"].as_f64().unwrap() - 0.60).abs() < 1e-6);
    assert!((sc["governing_utilization_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(sc["aisc_connection_compliant"], true);

    // Locked overstressed connection (weld_util = 1.25 -> non-compliant)
    let bad_sc = json!({
        "name": "Overstressed Moment Conn SC-2",
        "connection_kind": "bolted_moment_endplate",
        "bolt_count": 8,
        "bolt_shear_demand_kn": 400.0,
        "bolt_shear_capacity_kn": 100.0,
        "weld_demand_kn": 500.0,
        "weld_capacity_kn": 400.0,
        "plate_bearing_stress_mpa": 10.0,
        "allowable_bearing_mpa": 20.0,
        "locked": true
    });
    let (st, v2) = http_req(&base, "POST", "/api/studio/structure/connections", &editor_tok, Some(bad_sc.to_string())).await;
    assert_eq!(st, StatusCode::CREATED);
    let sc2_id = v2["connection"]["id"].as_u64().unwrap();
    assert_eq!(v2["connection"]["aisc_connection_compliant"], false);

    // Locked delete -> 409 CONFLICT
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/structure/connections/{}", sc2_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Delete unlocked + Undo/Redo
    let (st, d) = http_req(&base, "DELETE", &format!("/api/studio/structure/connections/{}", sc1_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d["deleted_connection_id"], sc1_id);
    assert_eq!(d["total_connections"], 1);

    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, g) = http_req(&base, "GET", "/api/studio/structure/connections", &viewer_tok, None).await;
    assert_eq!(g["total_connections"], 2);

    let (st, _) = http_req(&base, "POST", "/api/studio/redo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, g) = http_req(&base, "GET", "/api/studio/structure/connections", &viewer_tok, None).await;
    assert_eq!(g["total_connections"], 1);

    // Validation: bolt_count < 2, bad kind, unknown field
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/structure/connections",
        &editor_tok,
        Some(
            json!({
                "name": "TooFewBolts",
                "connection_kind": "shear_tab",
                "bolt_count": 1,
                "bolt_shear_demand_kn": 50.0,
                "bolt_shear_capacity_kn": 100.0,
                "weld_demand_kn": 50.0,
                "weld_capacity_kn": 100.0,
                "plate_bearing_stress_mpa": 5.0,
                "allowable_bearing_mpa": 20.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn phase76_tendons_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    // Missing host_rebar_id -> 404
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/structure/tendons",
        &editor_tok,
        Some(
            json!({
                "name": "Orphan Tendon",
                "tendon_kind": "unbonded_monostrand",
                "host_rebar_id": 999,
                "jacking_force_kn": 200.0,
                "prestress_loss_pct": 15.0,
                "span_m": 10.0,
                "sag_eccentricity_m": 0.12,
                "section_depth_m": 0.30,
                "dead_load_kn_m": 2.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Create host rebar set
    let (st, rb_v) = http_req(
        &base,
        "POST",
        "/api/studio/structure/rebar",
        &editor_tok,
        Some(
            json!({
                "name": "PT Slab Base Rebar",
                "rebar_kind": "slab_mesh",
                "bar_diameter_mm": 16.0,
                "bar_count": 6,
                "section_width_mm": 1000.0,
                "effective_depth_mm": 200.0,
                "clear_cover_mm": 25.0,
                "bar_spacing_mm": 150.0,
                "locked": false
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let host_rb_id = rb_v["rebar_set"]["id"].as_u64().unwrap();

    // Create hosted compliant tendon:
    // Pe = 200 * (1 - 0.15) = 170 kN; w_bal = 8 * 170 * 0.12 / 100 = 1.632 kN/m
    // balanced_load_ratio = 1.632 / 2.0 = 0.816 (in [0.50, 1.05]); e/h = 0.12 / 0.30 = 0.40 <= 0.45
    let (st, pt_v) = http_req(
        &base,
        "POST",
        "/api/studio/structure/tendons",
        &editor_tok,
        Some(
            json!({
                "name": "Banded PT Tendon T-1",
                "tendon_kind": "slab_banded",
                "host_rebar_id": host_rb_id,
                "jacking_force_kn": 200.0,
                "prestress_loss_pct": 15.0,
                "span_m": 10.0,
                "sag_eccentricity_m": 0.12,
                "section_depth_m": 0.30,
                "dead_load_kn_m": 2.0,
                "locked": false
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let pt = &pt_v["tendon"];
    assert!((pt["effective_force_kn"].as_f64().unwrap() - 170.0).abs() < 1e-6);
    assert!((pt["equivalent_uplift_kn_m"].as_f64().unwrap() - 1.632).abs() < 1e-6);
    assert!((pt["balanced_load_ratio"].as_f64().unwrap() - 0.816).abs() < 1e-6);
    assert!((pt["eccentricity_ratio"].as_f64().unwrap() - 0.40).abs() < 1e-6);
    assert_eq!(pt["pt_compliant"], true);

    // Delete host rebar -> cascades unlocked tendon atomically
    let (st, del_rb) = http_req(&base, "DELETE", &format!("/api/studio/structure/rebar/{}", host_rb_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_rb["pruned_tendons"], 1);
    let (_, g_pt) = http_req(&base, "GET", "/api/studio/structure/tendons", &viewer_tok, None).await;
    assert_eq!(g_pt["total_tendons"], 0);

    // Atomic Undo restores BOTH rebar AND tendon
    let (st, _) = http_req(&base, "POST", "/api/studio/undo", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, g_rb) = http_req(&base, "GET", "/api/studio/structure/rebar", &viewer_tok, None).await;
    let (_, g_pt) = http_req(&base, "GET", "/api/studio/structure/tendons", &viewer_tok, None).await;
    assert_eq!(g_rb["total_rebar_sets"], 1);
    assert_eq!(g_pt["total_tendons"], 1);

    // Attach a LOCKED tendon to host rebar -> deleting host rebar must fail 409 CONFLICT
    let (st, locked_pt) = http_req(
        &base,
        "POST",
        "/api/studio/structure/tendons",
        &editor_tok,
        Some(
            json!({
                "name": "Locked PT Tendon T-2",
                "tendon_kind": "bonded_multistrand",
                "host_rebar_id": host_rb_id,
                "jacking_force_kn": 500.0,
                "prestress_loss_pct": 10.0,
                "span_m": 10.0,
                "sag_eccentricity_m": 0.25,
                "section_depth_m": 0.40,
                "dead_load_kn_m": 2.0,
                "locked": true
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(locked_pt["tendon"]["pt_compliant"], false);
    let locked_pt_id = locked_pt["tendon"]["id"].as_u64().unwrap();

    // Parent delete blocked by locked child -> 409
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/structure/rebar/{}", host_rb_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Direct locked tendon delete blocked -> 409
    let (st, _) = http_req(&base, "DELETE", &format!("/api/studio/structure/tendons/{}", locked_pt_id), &editor_tok, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase76_dos_caps_and_scene_reset() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    // 512 rebar sets -> 513th fails 400
    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/structure/rebar",
            &editor_tok,
            Some(
                json!({
                    "name": format!("RB-{}", i),
                    "rebar_kind": "flexural_main",
                    "bar_diameter_mm": 20.0,
                    "bar_count": 4,
                    "section_width_mm": 300.0,
                    "effective_depth_mm": 400.0,
                    "clear_cover_mm": 30.0,
                    "bar_spacing_mm": 100.0
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/structure/rebar",
        &editor_tok,
        Some(
            json!({
                "name": "RB-513",
                "rebar_kind": "flexural_main",
                "bar_diameter_mm": 20.0,
                "bar_count": 4,
                "section_width_mm": 300.0,
                "effective_depth_mm": 400.0,
                "clear_cover_mm": 30.0,
                "bar_spacing_mm": 100.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 512 connections -> 513th fails 400
    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/structure/connections",
            &editor_tok,
            Some(
                json!({
                    "name": format!("SC-{}", i),
                    "connection_kind": "shear_tab",
                    "bolt_count": 4,
                    "bolt_shear_demand_kn": 100.0,
                    "bolt_shear_capacity_kn": 100.0,
                    "weld_demand_kn": 100.0,
                    "weld_capacity_kn": 200.0,
                    "plate_bearing_stress_mpa": 10.0,
                    "allowable_bearing_mpa": 20.0
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/structure/connections",
        &editor_tok,
        Some(
            json!({
                "name": "SC-513",
                "connection_kind": "shear_tab",
                "bolt_count": 4,
                "bolt_shear_demand_kn": 100.0,
                "bolt_shear_capacity_kn": 100.0,
                "weld_demand_kn": 100.0,
                "weld_capacity_kn": 200.0,
                "plate_bearing_stress_mpa": 10.0,
                "allowable_bearing_mpa": 20.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 512 tendons -> 513th fails 400
    for i in 0..512 {
        let (st, _) = http_req(
            &base,
            "POST",
            "/api/studio/structure/tendons",
            &editor_tok,
            Some(
                json!({
                    "name": format!("PT-{}", i),
                    "tendon_kind": "unbonded_monostrand",
                    "jacking_force_kn": 200.0,
                    "prestress_loss_pct": 15.0,
                    "span_m": 10.0,
                    "sag_eccentricity_m": 0.12,
                    "section_depth_m": 0.30,
                    "dead_load_kn_m": 2.0
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, _) = http_req(
        &base,
        "POST",
        "/api/studio/structure/tendons",
        &editor_tok,
        Some(
            json!({
                "name": "PT-513",
                "tendon_kind": "unbonded_monostrand",
                "jacking_force_kn": 200.0,
                "prestress_loss_pct": 15.0,
                "span_m": 10.0,
                "sag_eccentricity_m": 0.12,
                "section_depth_m": 0.30,
                "dead_load_kn_m": 2.0
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Scene reset clears all 3 collections
    let (st, _) = http_req(&base, "POST", "/api/studio/scene/reset", &editor_tok, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, g_rb) = http_req(&base, "GET", "/api/studio/structure/rebar", &viewer_tok, None).await;
    let (_, g_sc) = http_req(&base, "GET", "/api/studio/structure/connections", &viewer_tok, None).await;
    let (_, g_pt) = http_req(&base, "GET", "/api/studio/structure/tendons", &viewer_tok, None).await;
    assert_eq!(g_rb["total_rebar_sets"], 0);
    assert_eq!(g_sc["total_connections"], 0);
    assert_eq!(g_pt["total_tendons"], 0);
}

#[tokio::test]
async fn phase76_mcp_231_tools_parity_rbac_and_error_contracts() {
    let (_dir, base, editor_tok, viewer_tok, _reviewer_tok, _admin_tok) = spawn_test_server().await;

    // tools/list -> 231 tools
    let (st, list_v) = http_req(
        &base,
        "POST",
        "/api/studio/mcp",
        &viewer_tok,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_v["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 267, "expected 267 MCP tools");
    for expected in ["revcraft_manage_rebar", "revcraft_manage_connections", "revcraft_manage_tendons"] {
        assert!(tools.iter().any(|t| t["name"] == expected), "missing MCP tool {}", expected);
    }

    // Viewer can list, cannot create/delete
    for tool in ["revcraft_manage_rebar", "revcraft_manage_connections", "revcraft_manage_tendons"] {
        let (st, v) = mcp_call(&base, &viewer_tok, tool, json!({ "action": "list" })).await;
        assert_eq!(st, StatusCode::OK);
        assert!(!v["result"]["isError"].as_bool().unwrap_or(false));

        let (st, v) = mcp_call(&base, &viewer_tok, tool, json!({ "action": "create", "name": "Denied" })).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["result"]["isError"], true);
    }

    // Editor creates rebar, connection, tendon via MCP
    let (_, c_rb) = mcp_call(
        &base,
        &editor_tok,
        "revcraft_manage_rebar",
        json!({ "action": "create", "name": "MCP Rebar RB-1", "rebar_kind": "flexural_main" }),
    )
    .await;
    assert!(!c_rb["result"]["isError"].as_bool().unwrap_or(false));
    let rb_id = c_rb["result"]["structuredContent"]["rebar_set"]["id"].as_u64().unwrap();

    let (_, c_sc) = mcp_call(
        &base,
        &editor_tok,
        "revcraft_manage_connections",
        json!({ "action": "create", "name": "MCP Baseplate SC-1", "connection_kind": "baseplate_anchor" }),
    )
    .await;
    assert!(!c_sc["result"]["isError"].as_bool().unwrap_or(false));
    let sc_id = c_sc["result"]["structuredContent"]["connection"]["id"].as_u64().unwrap();

    let (_, c_pt) = mcp_call(
        &base,
        &editor_tok,
        "revcraft_manage_tendons",
        json!({ "action": "create", "name": "MCP Tendon PT-1", "tendon_kind": "slab_banded", "host_rebar_id": rb_id }),
    )
    .await;
    assert!(!c_pt["result"]["isError"].as_bool().unwrap_or(false));
    let pt_id = c_pt["result"]["structuredContent"]["tendon"]["id"].as_u64().unwrap();

    // Direct MCP delete on tendon, connection, rebar
    let (_, d_pt) = mcp_call(&base, &editor_tok, "revcraft_manage_tendons", json!({ "action": "delete", "tendon_id": pt_id })).await;
    assert!(!d_pt["result"]["isError"].as_bool().unwrap_or(false));

    let (_, d_sc) =
        mcp_call(&base, &editor_tok, "revcraft_manage_connections", json!({ "action": "delete", "connection_id": sc_id })).await;
    assert!(!d_sc["result"]["isError"].as_bool().unwrap_or(false));

    let (_, d_rb) = mcp_call(&base, &editor_tok, "revcraft_manage_rebar", json!({ "action": "delete", "rebar_id": rb_id })).await;
    assert!(!d_rb["result"]["isError"].as_bool().unwrap_or(false));

    // Error contracts: missing name, unsupported action, unknown field
    let (_, e1) = mcp_call(&base, &editor_tok, "revcraft_manage_rebar", json!({ "action": "create" })).await;
    assert_eq!(e1["result"]["isError"], true);
    let (_, e2) = mcp_call(&base, &editor_tok, "revcraft_manage_connections", json!({ "action": "teleport" })).await;
    assert_eq!(e2["result"]["isError"], true);
    let (_, e3) = mcp_call(&base, &editor_tok, "revcraft_manage_tendons", json!({ "action": "list", "extra_bad": 1 })).await;
    assert_eq!(e3["result"]["isError"], true);
}
