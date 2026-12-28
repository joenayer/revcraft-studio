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

async fn spawn_phase73_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase73.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase73-envelope-ceilings-soffits-skylights-tdd!".to_vec()).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let alice = auth.issue_jwt("alice", 3600, now, None).unwrap();
    let viewer = auth.issue_jwt("viewer", 3600, now, None).unwrap();
    let reviewer = auth.issue_jwt("reviewer", 3600, now, None).unwrap();
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice", Role::Editor, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "viewer", Role::Viewer, now).unwrap();
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "reviewer", Role::Reviewer, now).unwrap();
    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (dir, addr, alice, viewer, reviewer)
}

async fn json_req(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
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
    let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

async fn raw_json_post(addr: SocketAddr, path: &str, token: &str, raw_body: &'static str) -> StatusCode {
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
        .body(Body::from(raw_body))
        .unwrap();
    sender.send_request(req).await.unwrap().status()
}

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 73,
        "method": method,
        "params": params
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/mcp", token, Some(payload)).await;
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (st, v)
}

#[tokio::test]
async fn phase73_ceilings_crud_ibc_plenum_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase73_studio().await;

    let payload = json!({
        "name": "Office Acoustic Grid CL-1",
        "ceiling_kind": "acoustic_grid_600",
        "floor_elevation_m": 0.0,
        "ceiling_elevation_m": 2.7,
        "slab_elevation_m": 3.6,
        "width_m": 6.0,
        "length_m": 8.0,
        "nrc_rating": 0.75,
        "material": "Mineral Fiber ACT"
    });

    // Viewer & Reviewer GET 200, POST 403
    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::GET, "/api/studio/envelope/ceilings", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = json_req(addr, Method::POST, "/api/studio/envelope/ceilings", tok, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Create IBC-compliant ceiling: clear=2.7, plenum=0.9, area=48.0, tiles=ceil(48/0.36)=134
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/envelope/ceilings", &alice, Some(payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let cl_id = created["ceiling"]["id"].as_u64().unwrap() as u32;
    assert!((created["ceiling"]["clear_height_m"].as_f64().unwrap() - 2.7).abs() < 1e-6);
    assert!((created["ceiling"]["plenum_height_m"].as_f64().unwrap() - 0.9).abs() < 1e-6);
    assert!((created["ceiling"]["area_m2"].as_f64().unwrap() - 48.0).abs() < 1e-6);
    assert_eq!(created["ceiling"]["grid_tile_count"], 134);
    assert_eq!(created["ceiling"]["ibc_height_compliant"], true);

    // Non-compliant low ceiling (< 2.286m) + locked delete 409
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/ceilings",
        &alice,
        Some(json!({
            "name": "Low Utility Ceiling CL-2",
            "ceiling_kind": "gypsum_board",
            "floor_elevation_m": 0.0,
            "ceiling_elevation_m": 2.0,
            "slab_elevation_m": 2.4,
            "width_m": 3.0,
            "length_m": 4.0,
            "nrc_rating": 0.15,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let low_v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(low_v["ceiling"]["ibc_height_compliant"], false);
    assert_eq!(low_v["ceiling"]["grid_tile_count"], 0);
    let locked_id = low_v["ceiling"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/ceilings/{locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Viewer & Reviewer DELETE 403
    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/ceilings/{cl_id}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Delete unlocked ceiling -> 200, double-delete -> 404, Undo -> 2, Redo -> 1
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/ceilings/{cl_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/ceilings/{cl_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/envelope/ceilings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_ceilings"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/envelope/ceilings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_ceilings"], 1);

    // Validation boundaries (including acoustic_grid_1200 happy path, control chars, length, extreme elevations & non-finite JSON)
    let (st, b1200) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/ceilings",
        &alice,
        Some(json!({"name": "Corridor 600x1200 CL-3", "ceiling_kind": "acoustic_grid_1200", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 3.0, "length_m": 2.4})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let v1200: Value = serde_json::from_slice(&b1200).unwrap();
    // 3.0 * 2.4 = 7.2 m2 / 0.72 = exact 10 tiles (no IEEE 754 .ceil() overshoot)
    assert_eq!(v1200["ceiling"]["grid_tile_count"], 10);

    let long_name = "A".repeat(129);
    for bad in [
        json!({"name": "BadKind", "ceiling_kind": "straw", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "InvertFloor", "ceiling_kind": "gypsum_board", "floor_elevation_m": 3.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "SlabBelowCeiling", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 3.0, "slab_elevation_m": 2.8, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "BadNRC", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0, "nrc_rating": 1.5}),
        json!({"name": "LowElev", "ceiling_kind": "gypsum_board", "floor_elevation_m": -101.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "HighElev", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 1001.0, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "   ", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": long_name, "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "Ctrl\x07Char", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
        json!({"name": "CtrlMat", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0, "material": "Bad\nMat"}),
        json!({"name": "Extra", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/envelope/ceilings", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
    // Raw overflowing float JSON (1e309 -> non-finite / deserialization rejection)
    let raw_inf_st = raw_json_post(
        addr,
        "/api/studio/envelope/ceilings",
        &alice,
        r#"{"name":"Inf","ceiling_kind":"gypsum_board","floor_elevation_m":0.0,"ceiling_elevation_m":2.7,"slab_elevation_m":3.5,"width_m":1e309,"length_m":4.0}"#,
    )
    .await;
    assert!(raw_inf_st == StatusCode::BAD_REQUEST || raw_inf_st == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase73_soffits_fascia_gutters_crud_ipc_drainage_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase73_studio().await;

    let payload = json!({
        "name": "North Eave Box Gutter SO-1",
        "accessory_kind": "box_gutter",
        "length_m": 18.0,
        "profile_width_m": 0.15,
        "drainage_area_m2": 240.0,
        "rainfall_mm_hr": 100.0,
        "material": "Anodized Aluminum"
    });

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::GET, "/api/studio/envelope/soffits", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = json_req(addr, Method::POST, "/api/studio/envelope/soffits", tok, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // flow_rate_l_min = 240 * 100 / 60 = 400.0, downspouts = ceil(240 / 90) = 3, surface_area_m2 = 2.7
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/envelope/soffits", &alice, Some(payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let so_id = created["soffit"]["id"].as_u64().unwrap() as u32;
    assert!((created["soffit"]["surface_area_m2"].as_f64().unwrap() - 2.7).abs() < 1e-6);
    assert!((created["soffit"]["flow_rate_l_min"].as_f64().unwrap() - 400.0).abs() < 1e-6);
    assert_eq!(created["soffit"]["recommended_downspouts"], 3);
    assert_eq!(created["soffit"]["ipc_drainage_compliant"], true);

    // Locked soffit -> 409
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/soffits",
        &alice,
        Some(json!({
            "name": "Locked Vented Soffit SO-2",
            "accessory_kind": "vented_soffit",
            "length_m": 12.0,
            "profile_width_m": 0.6,
            "drainage_area_m2": 0.0,
            "rainfall_mm_hr": 0.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_id = serde_json::from_slice::<Value>(&bytes).unwrap()["soffit"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/soffits/{locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // RBAC delete 403
    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/soffits/{so_id}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Delete unlocked -> 200, double-delete -> 404, Undo -> 2, Redo -> 1
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/soffits/{so_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/soffits/{so_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/envelope/soffits", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_soffits"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/envelope/soffits", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_soffits"], 1);

    // Undersized gutter (< 0.10m) -> ipc_drainage_compliant: false
    let (st, b_nc) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/soffits",
        &alice,
        Some(json!({
            "name": "Narrow Half-Round Gutter SO-NC",
            "accessory_kind": "half_round_gutter",
            "length_m": 10.0,
            "profile_width_m": 0.05,
            "drainage_area_m2": 120.0,
            "rainfall_mm_hr": 80.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let nc_v: Value = serde_json::from_slice(&b_nc).unwrap();
    assert_eq!(nc_v["soffit"]["ipc_drainage_compliant"], false);

    // Validation boundaries (including control chars, length, and out-of-range)
    let long_so = "S".repeat(129);
    for bad in [
        json!({"name": "BadKind", "accessory_kind": "chimney", "length_m": 10.0, "profile_width_m": 0.2}),
        json!({"name": "ZeroLen", "accessory_kind": "fascia", "length_m": 0.0, "profile_width_m": 0.2}),
        json!({"name": "   ", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2}),
        json!({"name": long_so, "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2}),
        json!({"name": "Ctrl\x07SO", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2}),
        json!({"name": "Extra", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/envelope/soffits", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase73_skylights_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase73_studio().await;

    // Missing host_ceiling_id -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/skylights",
        &alice,
        Some(json!({
            "name": "Orphan Skylight",
            "host_ceiling_id": 999,
            "skylight_kind": "fixed_skylight",
            "width_m": 1.2,
            "length_m": 1.5,
            "room_floor_area_m2": 48.0,
            "u_factor_w_m2k": 2.2,
            "shgc": 0.35
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Create host ceiling
    let (st, b_cl) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/ceilings",
        &alice,
        Some(json!({"name": "Atrium Ceiling CL-A", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 3.0, "slab_elevation_m": 3.8, "width_m": 6.0, "length_m": 8.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cl_id = serde_json::from_slice::<Value>(&b_cl).unwrap()["ceiling"]["id"].as_u64().unwrap() as u32;

    let sk_payload = json!({
        "name": "Atrium Skylight SK-1",
        "host_ceiling_id": cl_id,
        "skylight_kind": "fixed_skylight",
        "width_m": 1.2,
        "length_m": 1.5,
        "room_floor_area_m2": 48.0,
        "u_factor_w_m2k": 2.2,
        "shgc": 0.35
    });

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = json_req(addr, Method::POST, "/api/studio/envelope/skylights", tok, Some(sk_payload.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Create hosted unlocked skylight: area=1.8, sfr=3.75%, iecc_compliant=true
    let (st, b_sk) = json_req(addr, Method::POST, "/api/studio/envelope/skylights", &alice, Some(sk_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let sk_v: Value = serde_json::from_slice(&b_sk).unwrap();
    let sk_id = sk_v["skylight"]["id"].as_u64().unwrap() as u32;
    assert!((sk_v["skylight"]["glazed_area_m2"].as_f64().unwrap() - 1.8).abs() < 1e-6);
    assert!((sk_v["skylight"]["sfr_pct"].as_f64().unwrap() - 3.75).abs() < 1e-6);
    assert_eq!(sk_v["skylight"]["iecc_compliant"], true);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/skylights/{sk_id}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Deleting parent ceiling cascades unlocked skylight; Undo restores BOTH; Redo re-applies cascade
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/ceilings/{cl_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_skylights"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bc) = json_req(addr, Method::GET, "/api/studio/envelope/ceilings", &alice, None).await;
    let (_, bs) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bc).unwrap()["total_ceilings"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&bs).unwrap()["total_skylights"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bs) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bs).unwrap()["total_skylights"], 0);

    // Locked skylight bound to parent ceiling -> parent ceiling delete returns 409 (both stay intact)
    let (st, b_cl2) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/ceilings",
        &alice,
        Some(json!({"name": "Guarded Ceiling CL-B", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 3.0, "slab_elevation_m": 3.8, "width_m": 6.0, "length_m": 8.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cl2_id = serde_json::from_slice::<Value>(&b_cl2).unwrap()["ceiling"]["id"].as_u64().unwrap() as u32;
    let (st, b_lsk) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/skylights",
        &alice,
        Some(json!({
            "name": "Locked Roof Hatch SK-2",
            "host_ceiling_id": cl2_id,
            "skylight_kind": "roof_hatch",
            "width_m": 0.9,
            "length_m": 1.2,
            "room_floor_area_m2": 48.0,
            "u_factor_w_m2k": 2.4,
            "shgc": 0.30,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_sk_id = serde_json::from_slice::<Value>(&b_lsk).unwrap()["skylight"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/skylights/{locked_sk_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/ceilings/{cl2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT, "deleting ceiling with locked bound skylight must return 409");
    let (_, bc_intact) = json_req(addr, Method::GET, "/api/studio/envelope/ceilings", &alice, None).await;
    let (_, bs_intact) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert!(serde_json::from_slice::<Value>(&bc_intact).unwrap()["ceilings"].as_array().unwrap().iter().any(|c| c["id"] == cl2_id));
    assert!(serde_json::from_slice::<Value>(&bs_intact).unwrap()["skylights"].as_array().unwrap().iter().any(|s| s["id"] == locked_sk_id));

    // Freestanding non-compliant skylight CRUD + double-delete 404 + Undo/Redo
    let (st, b_fs) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/skylights",
        &alice,
        Some(json!({
            "name": "High-U Freestanding Skylight",
            "skylight_kind": "venting_skylight",
            "width_m": 1.5,
            "length_m": 2.0,
            "room_floor_area_m2": 30.0,
            "u_factor_w_m2k": 4.5,
            "shgc": 0.65
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let fs_v: Value = serde_json::from_slice(&b_fs).unwrap();
    assert_eq!(fs_v["skylight"]["iecc_compliant"], false);
    let fs_id = fs_v["skylight"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/skylights/{fs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/envelope/skylights/{fs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b_u) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b_u).unwrap()["total_skylights"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b_r) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b_r).unwrap()["total_skylights"], 1);

    // Validation boundaries (including control chars & length)
    let long_sk = "K".repeat(129);
    for bad in [
        json!({"name": "BadKind", "skylight_kind": "chimney", "width_m": 1.0, "length_m": 1.0, "room_floor_area_m2": 20.0}),
        json!({"name": "BadSHGC", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.0, "room_floor_area_m2": 20.0, "shgc": 1.2}),
        json!({"name": "   ", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.0, "room_floor_area_m2": 20.0}),
        json!({"name": long_sk, "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.0, "room_floor_area_m2": 20.0}),
        json!({"name": "Ctrl\x07SK", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.0, "room_floor_area_m2": 20.0}),
        json!({"name": "Extra", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.0, "room_floor_area_m2": 20.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/envelope/skylights", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase73_dos_caps_and_scene_reset() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase73_studio().await;

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/envelope/ceilings",
            &alice,
            Some(json!({"name": format!("CL-{i}"), "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "ceiling #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/ceilings",
        &alice,
        Some(json!({"name": "CL-overflow", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/envelope/soffits",
            &alice,
            Some(json!({"name": format!("SO-{i}"), "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "soffit #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/soffits",
        &alice,
        Some(json!({"name": "SO-overflow", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/envelope/skylights",
            &alice,
            Some(json!({"name": format!("SK-{i}"), "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.2, "room_floor_area_m2": 40.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "skylight #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/skylights",
        &alice,
        Some(
            json!({"name": "SK-overflow", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.2, "room_floor_area_m2": 40.0}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b1) = json_req(addr, Method::GET, "/api/studio/envelope/ceilings", &alice, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/envelope/soffits", &alice, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/envelope/skylights", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_ceilings"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_soffits"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_skylights"], 0);

    // Verify ID counters reset back to 1 across all three collections
    let (st, b_cl_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/ceilings",
        &alice,
        Some(json!({"name": "CL-reset-1", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_cl_new).unwrap()["ceiling"]["id"], 1);

    let (st, b_so_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/soffits",
        &alice,
        Some(json!({"name": "SO-reset-1", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_so_new).unwrap()["soffit"]["id"], 1);

    let (st, b_sk_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/envelope/skylights",
        &alice,
        Some(json!({"name": "SK-reset-1", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.2, "room_floor_area_m2": 40.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_sk_new).unwrap()["skylight"]["id"], 1);
}

#[tokio::test]
async fn phase73_mcp_222_tools_parity_rbac_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase73_studio().await;

    let (st, resp) = mcp_call(addr, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 252, "expected 252 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_manage_ceilings", "revcraft_manage_soffits", "revcraft_manage_skylights"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // Viewer/Reviewer list OK, create denied
    for role_tok in [&viewer, &reviewer] {
        for tool in ["revcraft_manage_ceilings", "revcraft_manage_soffits", "revcraft_manage_skylights"] {
            let (st, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], false, "list must succeed for {tool}: {r}");
        }
        for (tool, args) in [
            (
                "revcraft_manage_ceilings",
                json!({"action": "create", "name": "Denied", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
            ),
            (
                "revcraft_manage_soffits",
                json!({"action": "create", "name": "Denied", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2}),
            ),
            (
                "revcraft_manage_skylights",
                json!({"action": "create", "name": "Denied", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.2, "room_floor_area_m2": 40.0}),
            ),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true);
            let txt = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains("editor") || txt.contains("forbidden"), "expected RBAC denial text, got: {txt}");
        }
    }

    // Editor locked create + locked delete 409 parity across all 3 tools
    let (_, r_cl) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_ceilings", "arguments": {"action": "create", "name": "MCP Locked CL", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0, "locked": true}}),
    )
    .await;
    assert_eq!(r_cl["result"]["isError"], false);
    let cl_id = r_cl["result"]["structuredContent"]["ceiling"]["id"].as_u64().unwrap() as u32;
    let (_, r_cl_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_ceilings", "arguments": {"action": "delete", "ceiling_id": cl_id}}),
    )
    .await;
    assert_eq!(r_cl_lock["result"]["isError"], true);
    assert!(r_cl_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_so) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_soffits", "arguments": {"action": "create", "name": "MCP Locked SO", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2, "locked": true}}),
    )
    .await;
    assert_eq!(r_so["result"]["isError"], false);
    let so_id = r_so["result"]["structuredContent"]["soffit"]["id"].as_u64().unwrap() as u32;
    let (_, r_so_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_soffits", "arguments": {"action": "delete", "soffit_id": so_id}}),
    )
    .await;
    assert_eq!(r_so_lock["result"]["isError"], true);
    assert!(r_so_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_sk) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_skylights", "arguments": {"action": "create", "name": "MCP Locked SK", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.2, "room_floor_area_m2": 40.0, "locked": true}}),
    )
    .await;
    assert_eq!(r_sk["result"]["isError"], false);
    let sk_id = r_sk["result"]["structuredContent"]["skylight"]["id"].as_u64().unwrap() as u32;
    let (_, r_sk_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_skylights", "arguments": {"action": "delete", "skylight_id": sk_id}}),
    )
    .await;
    assert_eq!(r_sk_lock["result"]["isError"], true);
    assert!(r_sk_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    // Viewer/Reviewer MCP delete RBAC denial across all 3 tools
    for role_tok in [&viewer, &reviewer] {
        for (tool, args) in [
            ("revcraft_manage_ceilings", json!({"action": "delete", "ceiling_id": cl_id})),
            ("revcraft_manage_soffits", json!({"action": "delete", "soffit_id": so_id})),
            ("revcraft_manage_skylights", json!({"action": "delete", "skylight_id": sk_id})),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true, "{tool} delete must be denied for non-editor");
            let txt = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains("editor") || txt.contains("forbidden"), "expected RBAC denial text, got: {txt}");
        }
    }

    // MCP error contracts: unsupported action, missing delete ID, nonexistent ID (404), unknown fields
    for (tool, id_field) in
        [("revcraft_manage_ceilings", "ceiling_id"), ("revcraft_manage_soffits", "soffit_id"), ("revcraft_manage_skylights", "skylight_id")]
    {
        for (bad_args, expected_needle) in [
            (json!({"action": "bogus"}), "unsupported action"),
            (json!({"action": "delete"}), "required for delete"),
            (json!({"action": "delete", id_field: 999_999}), "not found"),
            (json!({"action": "list", "bogus_field": 1}), "unknown field"),
        ] {
            let (_, r) = mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": bad_args})).await;
            assert_eq!(r["result"]["isError"], true, "{tool} bad args {bad_args} must error");
            let txt = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains(expected_needle), "{tool} expected '{expected_needle}' in error text, got: {txt}");
        }
    }

    // Unlocked MCP create + delete happy path across all 3 tools
    for (tool, create_args, id_key, id_field) in [
        (
            "revcraft_manage_ceilings",
            json!({"action": "create", "name": "MCP Unlocked CL", "ceiling_kind": "gypsum_board", "floor_elevation_m": 0.0, "ceiling_elevation_m": 2.7, "slab_elevation_m": 3.5, "width_m": 4.0, "length_m": 4.0}),
            "ceiling",
            "ceiling_id",
        ),
        (
            "revcraft_manage_soffits",
            json!({"action": "create", "name": "MCP Unlocked SO", "accessory_kind": "fascia", "length_m": 10.0, "profile_width_m": 0.2}),
            "soffit",
            "soffit_id",
        ),
        (
            "revcraft_manage_skylights",
            json!({"action": "create", "name": "MCP Unlocked SK", "skylight_kind": "fixed_skylight", "width_m": 1.0, "length_m": 1.2, "room_floor_area_m2": 40.0}),
            "skylight",
            "skylight_id",
        ),
    ] {
        let (_, r_c) = mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert_eq!(r_c["result"]["isError"], false, "{tool} create failed: {r_c}");
        let created_id = r_c["result"]["structuredContent"][id_key]["id"].as_u64().unwrap() as u32;
        let (_, r_d) =
            mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": {"action": "delete", id_field: created_id}})).await;
        assert_eq!(r_d["result"]["isError"], false, "{tool} unlocked delete failed: {r_d}");
    }
}
