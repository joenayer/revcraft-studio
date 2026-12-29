//! Phase 75 strict RED -> GREEN TDD suite:
//! Revit Structural Framing & Bracing Suite (MCP #226-#228 -> 228 tools):
//! 1. Structural Beams & Joists (`BM`, `GET/POST/DELETE /api/studio/structure/beams`, MCP `#226 revcraft_manage_beams`)
//! 2. Lateral Bracing & Shear Connections (`BR`, `GET/POST/DELETE /api/studio/structure/bracing`, MCP `#227 revcraft_manage_bracing`)
//! 3. Structural Trusses (`TR`, `GET/POST/DELETE /api/studio/structure/trusses`, MCP `#228 revcraft_manage_trusses`)
//!
//! Verifies AISC/ACI span-to-depth, shear/moment utilization, KL/r buckling, truss chord force,
//! beam->bracing cascade + locked bound bracing 409 guard + post-409 intact GET + atomic Undo/Redo,
//! freestanding Undo/Redo, REST & MCP RBAC, unknown fields, upper/lower bounds & 1e309 non-finite
//! validation, 512 DoS caps, scene reset ID=1, and 228 MCP tool parity.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

struct TestServer {
    _dir: TempDir,
    addr: SocketAddr,
    alice_tok: String,
    viewer_tok: String,
    reviewer_tok: String,
    _handle: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self._handle.abort();
    }
}

async fn start_server(tag: &str) -> TestServer {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join(format!("phase75_{tag}.db"))).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(format!("phase75-structure-beams-bracing-trusses-{tag}!").into_bytes()).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let alice_tok = auth.issue_jwt("alice", 3600, now, None).unwrap();
    let viewer_tok = auth.issue_jwt("viewer", 3600, now, None).unwrap();
    let reviewer_tok = auth.issue_jwt("reviewer", 3600, now, None).unwrap();
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer", Role::Viewer, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "reviewer", Role::Reviewer, now).unwrap();
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer { _dir: dir, addr, alice_tok, viewer_tok, reviewer_tok, _handle: handle }
}

async fn json_req(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
    let req = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(serde_json::to_vec(&v).unwrap())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status();
    let collected = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&collected).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&collected).to_string() }));
    (status, val)
}

async fn raw_json_post(addr: SocketAddr, path: &str, token: &str, raw_json: &'static str) -> StatusCode {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(raw_json))
        .unwrap();
    sender.send_request(req).await.unwrap().status()
}

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    json_req(addr, Method::POST, "/api/studio/mcp", token, Some(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })))
        .await
}

#[tokio::test]
async fn phase75_beams_crud_aisc_aci_rbac_undo_redo_and_validation() {
    let srv = start_server("beams").await;

    // RBAC: Viewer & Reviewer can GET, denied POST
    for tok in [&srv.viewer_tok, &srv.reviewer_tok] {
        let (st, v) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["total_beams"], 0);
        let (st_post, _) = json_req(
            srv.addr,
            Method::POST,
            "/api/studio/structure/beams",
            tok,
            Some(json!({
                "name": "Denied Beam",
                "beam_kind": "wide_flange_steel",
                "span_m": 8.0,
                "depth_m": 0.5,
                "width_m": 0.2,
                "factored_moment_knm": 180.0,
                "moment_capacity_knm": 250.0,
                "factored_shear_kn": 90.0,
                "shear_capacity_kn": 180.0
            })),
        )
        .await;
        assert_eq!(st_post, StatusCode::FORBIDDEN);
    }

    // Create compliant wide-flange steel beam: L/d = 8/0.5 = 16 <= 24, M_u/phiMn = 0.72, V_u/phiVn = 0.50 -> compliant
    let (st, v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({
            "name": "W21x62 Girder BM-1",
            "beam_kind": "wide_flange_steel",
            "span_m": 8.0,
            "depth_m": 0.5,
            "width_m": 0.21,
            "factored_moment_knm": 180.0,
            "moment_capacity_knm": 250.0,
            "factored_shear_kn": 90.0,
            "shear_capacity_kn": 180.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(v["total_beams"], 1);
    let bm = &v["beam"];
    let bm1_id = bm["id"].as_u64().unwrap();
    assert_eq!(bm1_id, 1);
    assert!((bm["span_to_depth_ratio"].as_f64().unwrap() - 16.0).abs() < 1e-6);
    assert!((bm["moment_utilization_ratio"].as_f64().unwrap() - 0.72).abs() < 1e-6);
    assert!((bm["shear_utilization_ratio"].as_f64().unwrap() - 0.50).abs() < 1e-6);
    assert!((bm["governing_utilization_ratio"].as_f64().unwrap() - 0.72).abs() < 1e-6);
    assert_eq!(bm["code_compliant"], true);
    assert_eq!(bm["material"], "A992 Structural Steel");

    // Create non-compliant locked beam (slender L/d = 10/0.3 = 33.33 > 24 AND shear util = 1.2 > 1.0)
    let (st, v2) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({
            "name": "Overstressed Beam BM-2",
            "beam_kind": "rc_rectangular",
            "span_m": 10.0,
            "depth_m": 0.3,
            "width_m": 0.25,
            "factored_moment_knm": 120.0,
            "moment_capacity_knm": 200.0,
            "factored_shear_kn": 180.0,
            "shear_capacity_kn": 150.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bm2_id = v2["beam"]["id"].as_u64().unwrap();
    assert_eq!(v2["beam"]["code_compliant"], false);
    assert!((v2["beam"]["governing_utilization_ratio"].as_f64().unwrap() - 1.2).abs() < 1e-6);

    // Locked beam delete -> 409 CONFLICT + post-409 intact GET
    let (st_lock, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/beams/{bm2_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_lock, StatusCode::CONFLICT);
    let (_, intact) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", &srv.alice_tok, None).await;
    assert_eq!(intact["total_beams"], 2);

    // Viewer & Reviewer denied DELETE
    for tok in [&srv.viewer_tok, &srv.reviewer_tok] {
        let (st_del, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/beams/{bm1_id}"), tok, None).await;
        assert_eq!(st_del, StatusCode::FORBIDDEN);
    }

    // Delete unlocked beam -> 200, double delete -> 404, Undo -> restores, Redo -> deletes again
    let (st_del, del_v) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/beams/{bm1_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_del, StatusCode::OK);
    assert_eq!(del_v["deleted_beam_id"], bm1_id);
    assert_eq!(del_v["pruned_bracing"], 0);
    assert_eq!(del_v["total_beams"], 1);

    let (st_del2, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/beams/{bm1_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_del2, StatusCode::NOT_FOUND);

    let (st_u, _) = json_req(srv.addr, Method::POST, "/api/studio/undo", &srv.alice_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, after_u) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", &srv.alice_tok, None).await;
    assert_eq!(after_u["total_beams"], 2);

    let (st_r, _) = json_req(srv.addr, Method::POST, "/api/studio/redo", &srv.alice_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, after_r) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", &srv.alice_tok, None).await;
    assert_eq!(after_r["total_beams"], 1);

    // Validation: empty, >128, control char, bad kind, lower & upper bounds, unknown field, 1e309
    let long_name = "B".repeat(129);
    for bad in [
        json!({ "name": "   ", "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
        json!({ "name": long_name, "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
        json!({ "name": "Bad\u{0007}Beam", "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
        json!({ "name": "BadKind", "beam_kind": "bamboo_stick", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
        json!({ "name": "LowSpan", "beam_kind": "wide_flange_steel", "span_m": 0.1, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
        json!({ "name": "HighSpan", "beam_kind": "wide_flange_steel", "span_m": 61.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
        json!({ "name": "ZeroCap", "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 0.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0 }),
    ] {
        let (s, _) = json_req(srv.addr, Method::POST, "/api/studio/structure/beams", &srv.alice_tok, Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (st_unk, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({ "name": "Unk", "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 50.0, "moment_capacity_knm": 100.0, "factored_shear_kn": 30.0, "shear_capacity_kn": 80.0, "bogus": 1 })),
    )
    .await;
    assert_eq!(st_unk, StatusCode::UNPROCESSABLE_ENTITY);

    let st_inf = raw_json_post(
        srv.addr,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        r#"{"name":"Inf","beam_kind":"wide_flange_steel","span_m":1e309,"depth_m":0.4,"width_m":0.2,"factored_moment_knm":50.0,"moment_capacity_knm":100.0,"factored_shear_kn":30.0,"shear_capacity_kn":80.0}"#,
    )
    .await;
    assert!(st_inf == StatusCode::BAD_REQUEST || st_inf == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase75_bracing_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let srv = start_server("bracing").await;

    // Create host beam #1
    let (st, bm_v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({
            "name": "Host Girder BM-1",
            "beam_kind": "wide_flange_steel",
            "span_m": 9.0,
            "depth_m": 0.6,
            "width_m": 0.25,
            "factored_moment_knm": 200.0,
            "moment_capacity_knm": 400.0,
            "factored_shear_kn": 100.0,
            "shear_capacity_kn": 250.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bm1_id = bm_v["beam"]["id"].as_u64().unwrap();

    // Missing host beam -> 404
    let (st_404, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({
            "name": "Ghost Brace",
            "host_beam_id": 999,
            "bracing_kind": "diagonal_x_brace",
            "unbraced_length_m": 4.5,
            "radius_of_gyration_mm": 60.0,
            "axial_force_kn": 300.0,
            "axial_capacity_kn": 500.0
        })),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // RBAC on bracing
    for tok in [&srv.viewer_tok, &srv.reviewer_tok] {
        let (s_get, _) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", tok, None).await;
        assert_eq!(s_get, StatusCode::OK);
        let (s_post, _) = json_req(
            srv.addr,
            Method::POST,
            "/api/studio/structure/bracing",
            tok,
            Some(json!({ "name": "Denied", "bracing_kind": "chevron_inverted_v", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 200.0, "axial_capacity_kn": 400.0 })),
        )
        .await;
        assert_eq!(s_post, StatusCode::FORBIDDEN);
    }

    // Create compliant bound brace: KL/r = (1.0 * 4.5 * 1000) / 60 = 75.0 <= 200, util = 0.60 -> compliant
    let (st, br_v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({
            "name": "Bay 1 X-Brace BR-1",
            "host_beam_id": bm1_id,
            "bracing_kind": "diagonal_x_brace",
            "unbraced_length_m": 4.5,
            "radius_of_gyration_mm": 60.0,
            "effective_length_k": 1.0,
            "axial_force_kn": 300.0,
            "axial_capacity_kn": 500.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let br = &br_v["brace"];
    let br1_id = br["id"].as_u64().unwrap();
    assert!((br["slenderness_kl_over_r"].as_f64().unwrap() - 75.0).abs() < 1e-6);
    assert!((br["axial_utilization_ratio"].as_f64().unwrap() - 0.6).abs() < 1e-6);
    assert_eq!(br["aisc_buckling_compliant"], true);

    // Viewer & Reviewer denied DELETE
    for tok in [&srv.viewer_tok, &srv.reviewer_tok] {
        let (s_del, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/bracing/{br1_id}"), tok, None).await;
        assert_eq!(s_del, StatusCode::FORBIDDEN);
    }

    // Delete host beam #1 -> cascades unlocked bound brace #1 atomically
    let (st_del, del_v) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/beams/{bm1_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_del, StatusCode::OK);
    assert_eq!(del_v["pruned_bracing"], 1);
    let (_, br_after_cascade) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    assert_eq!(br_after_cascade["total_bracing"], 0);

    // Atomic Undo restores BOTH host beam and bound brace
    let (st_u, _) = json_req(srv.addr, Method::POST, "/api/studio/undo", &srv.alice_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, bm_u) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", &srv.alice_tok, None).await;
    let (_, br_u) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    assert_eq!(bm_u["total_beams"], 1);
    assert_eq!(br_u["total_bracing"], 1);

    // Atomic Redo re-applies cascade
    let (st_r, _) = json_req(srv.addr, Method::POST, "/api/studio/redo", &srv.alice_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, br_r) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    assert_eq!(br_r["total_bracing"], 0);

    // Create host beam #2 + locked bound brace -> host beam delete must return 409 CONFLICT and leave BOTH intact
    let (st, bm2_v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({ "name": "Host Girder BM-2", "beam_kind": "composite_steel", "span_m": 8.0, "depth_m": 0.5, "width_m": 0.25, "factored_moment_knm": 150.0, "moment_capacity_knm": 300.0, "factored_shear_kn": 80.0, "shear_capacity_kn": 200.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bm2_id = bm2_v["beam"]["id"].as_u64().unwrap();

    let (st, lbr_v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({ "name": "Locked BRB", "host_beam_id": bm2_id, "bracing_kind": "buckling_restrained_brb", "unbraced_length_m": 5.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 400.0, "axial_capacity_kn": 600.0, "locked": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_br_id = lbr_v["brace"]["id"].as_u64().unwrap();

    let (st_409, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/beams/{bm2_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_409, StatusCode::CONFLICT);
    let (_, bm_intact) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", &srv.alice_tok, None).await;
    let (_, br_intact) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    assert_eq!(bm_intact["total_beams"], 1);
    assert_eq!(br_intact["total_bracing"], 1);

    // Locked brace direct delete -> 409 CONFLICT
    let (st_br_lock, _) =
        json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/bracing/{locked_br_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_br_lock, StatusCode::CONFLICT);

    // Freestanding non-compliant brace (KL/r = 1.0*6.0*1000/20 = 300 > 200) -> delete + Undo + Redo
    let (st, free_v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({ "name": "Slender K-Brace", "bracing_kind": "k_brace", "unbraced_length_m": 6.0, "radius_of_gyration_mm": 20.0, "axial_force_kn": 100.0, "axial_capacity_kn": 300.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(free_v["brace"]["aisc_buckling_compliant"], false);
    let free_id = free_v["brace"]["id"].as_u64().unwrap();

    let (st_d, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/bracing/{free_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_d, StatusCode::OK);
    let (st_d2, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/bracing/{free_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_d2, StatusCode::NOT_FOUND);

    let (st_u2, _) = json_req(srv.addr, Method::POST, "/api/studio/undo", &srv.alice_tok, None).await;
    assert_eq!(st_u2, StatusCode::OK);
    let (_, br_u2) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    assert_eq!(br_u2["total_bracing"], 2);
    let (st_r2, _) = json_req(srv.addr, Method::POST, "/api/studio/redo", &srv.alice_tok, None).await;
    assert_eq!(st_r2, StatusCode::OK);
    let (_, br_r2) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    assert_eq!(br_r2["total_bracing"], 1);

    // Validation: bad kind, lower/upper bounds, unknown field, 1e309
    for bad in [
        json!({ "name": "BadKind", "bracing_kind": "rope", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 100.0, "axial_capacity_kn": 300.0 }),
        json!({ "name": "HighLen", "bracing_kind": "diagonal_x_brace", "unbraced_length_m": 31.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 100.0, "axial_capacity_kn": 300.0 }),
        json!({ "name": "ZeroCap", "bracing_kind": "diagonal_x_brace", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 100.0, "axial_capacity_kn": 0.0 }),
    ] {
        let (s, _) = json_req(srv.addr, Method::POST, "/api/studio/structure/bracing", &srv.alice_tok, Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (st_unk, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({ "name": "Unk", "bracing_kind": "diagonal_x_brace", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 100.0, "axial_capacity_kn": 300.0, "bogus": 1 })),
    )
    .await;
    assert_eq!(st_unk, StatusCode::UNPROCESSABLE_ENTITY);
    let st_inf = raw_json_post(
        srv.addr,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        r#"{"name":"Inf","bracing_kind":"diagonal_x_brace","unbraced_length_m":1e309,"radius_of_gyration_mm":50.0,"axial_force_kn":100.0,"axial_capacity_kn":300.0}"#,
    )
    .await;
    assert!(st_inf == StatusCode::BAD_REQUEST || st_inf == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase75_trusses_crud_chord_force_rbac_undo_redo_and_validation() {
    let srv = start_server("trusses").await;

    // RBAC
    for tok in [&srv.viewer_tok, &srv.reviewer_tok] {
        let (st, v) = json_req(srv.addr, Method::GET, "/api/studio/structure/trusses", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["total_trusses"], 0);
        let (st_p, _) = json_req(
            srv.addr,
            Method::POST,
            "/api/studio/structure/trusses",
            tok,
            Some(json!({ "name": "Denied Truss", "truss_kind": "pratt_steel", "span_m": 24.0, "depth_m": 2.0, "panel_count": 8, "uniform_load_kn_m": 20.0, "chord_capacity_kn": 1000.0 })),
        )
        .await;
        assert_eq!(st_p, StatusCode::FORBIDDEN);
    }

    // Compliant Pratt steel truss: span=24m, depth=2m (L/d=12 <= 16), 8 panels (3m each), w=20 kN/m
    // M = 20 * 576 / 8 = 1440 kNm, chord force = 1440 / 2 = 720 kN, util = 720 / 1000 = 0.72 -> compliant
    let (st, v) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/trusses",
        &srv.alice_tok,
        Some(json!({
            "name": "Roof Pratt Truss TR-1",
            "truss_kind": "pratt_steel",
            "span_m": 24.0,
            "depth_m": 2.0,
            "panel_count": 8,
            "uniform_load_kn_m": 20.0,
            "chord_capacity_kn": 1000.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let tr = &v["truss"];
    let tr1_id = tr["id"].as_u64().unwrap();
    assert!((tr["panel_length_m"].as_f64().unwrap() - 3.0).abs() < 1e-6);
    assert!((tr["span_to_depth_ratio"].as_f64().unwrap() - 12.0).abs() < 1e-6);
    assert!((tr["midspan_moment_knm"].as_f64().unwrap() - 1440.0).abs() < 1e-6);
    assert!((tr["max_chord_force_kn"].as_f64().unwrap() - 720.0).abs() < 1e-6);
    assert!((tr["chord_utilization_ratio"].as_f64().unwrap() - 0.72).abs() < 1e-6);
    assert_eq!(tr["truss_compliant"], true);

    // Non-compliant locked Warren truss (L/d = 20 > 16 AND util = 1.2 > 1.0)
    let (st, v2) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/trusses",
        &srv.alice_tok,
        Some(json!({
            "name": "Shallow Warren TR-2",
            "truss_kind": "warren_steel",
            "span_m": 20.0,
            "depth_m": 1.0,
            "panel_count": 10,
            "uniform_load_kn_m": 24.0,
            "chord_capacity_kn": 1000.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let tr2_id = v2["truss"]["id"].as_u64().unwrap();
    assert_eq!(v2["truss"]["truss_compliant"], false);

    // Locked truss delete -> 409 CONFLICT + post-409 intact GET
    let (st_lock, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/trusses/{tr2_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_lock, StatusCode::CONFLICT);
    let (_, intact) = json_req(srv.addr, Method::GET, "/api/studio/structure/trusses", &srv.alice_tok, None).await;
    assert_eq!(intact["total_trusses"], 2);

    // Viewer & Reviewer denied DELETE
    for tok in [&srv.viewer_tok, &srv.reviewer_tok] {
        let (st_del, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/trusses/{tr1_id}"), tok, None).await;
        assert_eq!(st_del, StatusCode::FORBIDDEN);
    }

    // Delete + double-delete 404 + Undo/Redo
    let (st_del, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/trusses/{tr1_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_del, StatusCode::OK);
    let (st_del2, _) = json_req(srv.addr, Method::DELETE, &format!("/api/studio/structure/trusses/{tr1_id}"), &srv.alice_tok, None).await;
    assert_eq!(st_del2, StatusCode::NOT_FOUND);

    let (st_u, _) = json_req(srv.addr, Method::POST, "/api/studio/undo", &srv.alice_tok, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, tr_u) = json_req(srv.addr, Method::GET, "/api/studio/structure/trusses", &srv.alice_tok, None).await;
    assert_eq!(tr_u["total_trusses"], 2);

    let (st_r, _) = json_req(srv.addr, Method::POST, "/api/studio/redo", &srv.alice_tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, tr_r) = json_req(srv.addr, Method::GET, "/api/studio/structure/trusses", &srv.alice_tok, None).await;
    assert_eq!(tr_r["total_trusses"], 1);

    // Validation: bad kind, panel_count out of bounds, upper span bound, unknown field, 1e309
    for bad in [
        json!({ "name": "BadKind", "truss_kind": "bamboo_truss", "span_m": 20.0, "depth_m": 2.0, "panel_count": 6, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 800.0 }),
        json!({ "name": "LowPanels", "truss_kind": "pratt_steel", "span_m": 20.0, "depth_m": 2.0, "panel_count": 1, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 800.0 }),
        json!({ "name": "HighPanels", "truss_kind": "pratt_steel", "span_m": 20.0, "depth_m": 2.0, "panel_count": 65, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 800.0 }),
        json!({ "name": "HighSpan", "truss_kind": "pratt_steel", "span_m": 121.0, "depth_m": 2.0, "panel_count": 8, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 800.0 }),
    ] {
        let (s, _) = json_req(srv.addr, Method::POST, "/api/studio/structure/trusses", &srv.alice_tok, Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (st_unk, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/trusses",
        &srv.alice_tok,
        Some(json!({ "name": "Unk", "truss_kind": "pratt_steel", "span_m": 20.0, "depth_m": 2.0, "panel_count": 6, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 800.0, "bogus": 1 })),
    )
    .await;
    assert_eq!(st_unk, StatusCode::UNPROCESSABLE_ENTITY);
    let st_inf = raw_json_post(
        srv.addr,
        "/api/studio/structure/trusses",
        &srv.alice_tok,
        r#"{"name":"Inf","truss_kind":"pratt_steel","span_m":1e309,"depth_m":2.0,"panel_count":6,"uniform_load_kn_m":15.0,"chord_capacity_kn":800.0}"#,
    )
    .await;
    assert!(st_inf == StatusCode::BAD_REQUEST || st_inf == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase75_dos_caps_and_scene_reset() {
    let srv = start_server("dos").await;

    for i in 0..512 {
        let (st, _) = json_req(
            srv.addr,
            Method::POST,
            "/api/studio/structure/beams",
            &srv.alice_tok,
            Some(json!({ "name": format!("BM-{i}"), "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 100.0, "moment_capacity_knm": 200.0, "factored_shear_kn": 50.0, "shear_capacity_kn": 150.0 })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "beam #{i} should succeed");
    }
    let (st_cap, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({ "name": "BM-Overflow", "beam_kind": "wide_flange_steel", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.2, "factored_moment_knm": 100.0, "moment_capacity_knm": 200.0, "factored_shear_kn": 50.0, "shear_capacity_kn": 150.0 })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            srv.addr,
            Method::POST,
            "/api/studio/structure/bracing",
            &srv.alice_tok,
            Some(json!({ "name": format!("BR-{i}"), "bracing_kind": "diagonal_x_brace", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 200.0, "axial_capacity_kn": 400.0 })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "brace #{i} should succeed");
    }
    let (st_cap, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({ "name": "BR-Overflow", "bracing_kind": "diagonal_x_brace", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 200.0, "axial_capacity_kn": 400.0 })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            srv.addr,
            Method::POST,
            "/api/studio/structure/trusses",
            &srv.alice_tok,
            Some(json!({ "name": format!("TR-{i}"), "truss_kind": "pratt_steel", "span_m": 20.0, "depth_m": 2.0, "panel_count": 8, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 900.0 })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "truss #{i} should succeed");
    }
    let (st_cap, _) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/trusses",
        &srv.alice_tok,
        Some(json!({ "name": "TR-Overflow", "truss_kind": "pratt_steel", "span_m": 20.0, "depth_m": 2.0, "panel_count": 8, "uniform_load_kn_m": 15.0, "chord_capacity_kn": 900.0 })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST);

    // Scene reset clears all 3 collections and resets next ID to 1
    let (st_rst, _) = json_req(srv.addr, Method::POST, "/api/studio/scene/reset", &srv.alice_tok, Some(json!({}))).await;
    assert_eq!(st_rst, StatusCode::OK);

    let (_, bm_l) = json_req(srv.addr, Method::GET, "/api/studio/structure/beams", &srv.alice_tok, None).await;
    let (_, br_l) = json_req(srv.addr, Method::GET, "/api/studio/structure/bracing", &srv.alice_tok, None).await;
    let (_, tr_l) = json_req(srv.addr, Method::GET, "/api/studio/structure/trusses", &srv.alice_tok, None).await;
    assert_eq!(bm_l["total_beams"], 0);
    assert_eq!(br_l["total_bracing"], 0);
    assert_eq!(tr_l["total_trusses"], 0);

    let (st_b, vb) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/beams",
        &srv.alice_tok,
        Some(json!({ "name": "Fresh BM", "beam_kind": "glulam_timber", "span_m": 6.0, "depth_m": 0.4, "width_m": 0.15, "factored_moment_knm": 80.0, "moment_capacity_knm": 160.0, "factored_shear_kn": 40.0, "shear_capacity_kn": 100.0 })),
    )
    .await;
    assert_eq!(st_b, StatusCode::CREATED);
    assert_eq!(vb["beam"]["id"], 1);

    let (st_br, vbr) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/bracing",
        &srv.alice_tok,
        Some(json!({ "name": "Fresh BR", "bracing_kind": "eccentric_ebf", "unbraced_length_m": 4.0, "radius_of_gyration_mm": 50.0, "axial_force_kn": 200.0, "axial_capacity_kn": 400.0 })),
    )
    .await;
    assert_eq!(st_br, StatusCode::CREATED);
    assert_eq!(vbr["brace"]["id"], 1);

    let (st_t, vt) = json_req(
        srv.addr,
        Method::POST,
        "/api/studio/structure/trusses",
        &srv.alice_tok,
        Some(json!({ "name": "Fresh TR", "truss_kind": "howe_timber", "span_m": 16.0, "depth_m": 1.6, "panel_count": 8, "uniform_load_kn_m": 10.0, "chord_capacity_kn": 500.0 })),
    )
    .await;
    assert_eq!(st_t, StatusCode::CREATED);
    assert_eq!(vt["truss"]["id"], 1);
}

#[tokio::test]
async fn phase75_mcp_228_tools_parity_rbac_and_error_contracts() {
    let srv = start_server("mcp").await;

    let (st, list_v) = mcp_call(srv.addr, &srv.alice_tok, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_v["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 342, "expected 303 MCP tools");
    for expected in ["revcraft_manage_beams", "revcraft_manage_bracing", "revcraft_manage_trusses"] {
        assert!(tools.iter().any(|t| t["name"] == expected), "missing MCP tool {expected}");
    }

    // Viewer: list succeeds, create fails with editor/forbidden
    for tool in ["revcraft_manage_beams", "revcraft_manage_bracing", "revcraft_manage_trusses"] {
        let (_, v_list) =
            mcp_call(srv.addr, &srv.viewer_tok, "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert!(!v_list["result"]["isError"].as_bool().unwrap_or(false));

        let (_, v_create) = mcp_call(
            srv.addr,
            &srv.viewer_tok,
            "tools/call",
            json!({ "name": tool, "arguments": { "action": "create", "name": "Denied" } }),
        )
        .await;
        assert_eq!(v_create["result"]["isError"], true);
        let msg = v_create["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
        assert!(msg.contains("editor") || msg.contains("forbidden"), "expected rbac msg, got: {msg}");
    }

    // Editor: create BM -> create bound BR -> create TR -> list -> delete all
    let (_, c_bm) = mcp_call(
        srv.addr,
        &srv.alice_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_beams", "arguments": { "action": "create", "name": "MCP W18x50", "beam_kind": "wide_flange_steel" } }),
    )
    .await;
    assert!(!c_bm["result"]["isError"].as_bool().unwrap_or(false));
    let bm_id = c_bm["result"]["structuredContent"]["beam"]["id"].as_u64().unwrap();

    let (_, c_br) = mcp_call(
        srv.addr,
        &srv.alice_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_bracing", "arguments": { "action": "create", "name": "MCP Brace", "host_beam_id": bm_id } }),
    )
    .await;
    assert!(!c_br["result"]["isError"].as_bool().unwrap_or(false));
    let br_id = c_br["result"]["structuredContent"]["brace"]["id"].as_u64().unwrap();

    let (_, c_tr) = mcp_call(
        srv.addr,
        &srv.alice_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_trusses", "arguments": { "action": "create", "name": "MCP Truss", "truss_kind": "warren_steel" } }),
    )
    .await;
    assert!(!c_tr["result"]["isError"].as_bool().unwrap_or(false));
    let tr_id = c_tr["result"]["structuredContent"]["truss"]["id"].as_u64().unwrap();

    // Viewer denied delete
    for (tool, id_key, id_val) in [
        ("revcraft_manage_beams", "beam_id", bm_id),
        ("revcraft_manage_bracing", "bracing_id", br_id),
        ("revcraft_manage_trusses", "truss_id", tr_id),
    ] {
        let (_, v_del) =
            mcp_call(srv.addr, &srv.viewer_tok, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", id_key: id_val } }))
                .await;
        assert_eq!(v_del["result"]["isError"], true);
    }

    // Error contracts: missing name on create, unsupported action, missing id on delete, not found, unknown field
    for (tool, id_key) in
        [("revcraft_manage_beams", "beam_id"), ("revcraft_manage_bracing", "bracing_id"), ("revcraft_manage_trusses", "truss_id")]
    {
        for (args, expected_substr) in [
            (json!({ "action": "create" }), "name is required"),
            (json!({ "action": "explode" }), "unsupported action"),
            (json!({ "action": "delete" }), "required for delete"),
            (json!({ "action": "delete", id_key: 9999 }), "not found"),
            (json!({ "action": "list", "bogus_field": 1 }), "unknown field"),
        ] {
            let (_, e) = mcp_call(srv.addr, &srv.alice_tok, "tools/call", json!({ "name": tool, "arguments": args })).await;
            assert_eq!(e["result"]["isError"], true, "expected error for {tool} {args}");
            let txt = e["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains(expected_substr), "expected '{expected_substr}' in '{txt}'");
        }
    }

    // Clean delete via MCP
    let (_, d_bm) = mcp_call(
        srv.addr,
        &srv.alice_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_beams", "arguments": { "action": "delete", "beam_id": bm_id } }),
    )
    .await;
    assert!(!d_bm["result"]["isError"].as_bool().unwrap_or(false));
    assert_eq!(d_bm["result"]["structuredContent"]["pruned_bracing"], 1);

    let (_, d_tr) = mcp_call(
        srv.addr,
        &srv.alice_tok,
        "tools/call",
        json!({ "name": "revcraft_manage_trusses", "arguments": { "action": "delete", "truss_id": tr_id } }),
    )
    .await;
    assert!(!d_tr["result"]["isError"].as_bool().unwrap_or(false));
}
