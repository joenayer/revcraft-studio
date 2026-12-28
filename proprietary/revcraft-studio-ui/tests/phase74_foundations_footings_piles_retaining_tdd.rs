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

async fn spawn_phase74_studio() -> (TempDir, SocketAddr, String, String, String) {
    let dir = TempDir::new().unwrap();
    let store = SqliteWorkshareStore::open(dir.path().join("phase74.db")).unwrap();
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
    let auth = AuthConfig::new(b"phase74-foundations-footings-piles-retaining-tdd!".to_vec()).unwrap();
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
        "id": 74,
        "method": method,
        "params": params,
    });
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/mcp", token, Some(payload)).await;
    (st, serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes).to_string()})))
}

#[tokio::test]
async fn phase74_footings_crud_aci_bearing_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase74_studio().await;

    let payload = json!({
        "name": "Column Grid A1 Pad FT-1",
        "footing_kind": "isolated_pad",
        "width_m": 2.5,
        "length_m": 2.5,
        "thickness_m": 0.6,
        "factored_load_kn": 1000.0,
        "allowable_bearing_kpa": 200.0,
        "material": "Reinforced Concrete 35MPa"
    });

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::GET, "/api/studio/foundations/footings", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = json_req(addr, Method::POST, "/api/studio/foundations/footings", tok, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // area = 6.25 m2, vol = 3.75 m3, applied = 1000/6.25 = 160 kPa, ratio = 0.80 <= 1.0, thickness = 0.60 >= 0.30 -> compliant
    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/foundations/footings", &alice, Some(payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let ft_id = created["footing"]["id"].as_u64().unwrap() as u32;
    assert!((created["footing"]["bearing_area_m2"].as_f64().unwrap() - 6.25).abs() < 1e-6);
    assert!((created["footing"]["concrete_volume_m3"].as_f64().unwrap() - 3.75).abs() < 1e-6);
    assert!((created["footing"]["applied_bearing_kpa"].as_f64().unwrap() - 160.0).abs() < 1e-6);
    assert!((created["footing"]["bearing_utilization_ratio"].as_f64().unwrap() - 0.8).abs() < 1e-6);
    assert_eq!(created["footing"]["aci_bearing_compliant"], true);

    // Non-compliant (overstressed + shallow) locked strip footing -> 409 on delete
    let (st, bytes) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/footings",
        &alice,
        Some(json!({
            "name": "Shallow Strip FT-2",
            "footing_kind": "strip_wall",
            "width_m": 1.0,
            "length_m": 4.0,
            "thickness_m": 0.25,
            "factored_load_kn": 1200.0,
            "allowable_bearing_kpa": 200.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let nc_v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(nc_v["footing"]["aci_bearing_compliant"], false);
    let locked_id = nc_v["footing"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/footings/{locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/footings/{ft_id}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Delete unlocked -> 200, double-delete -> 404, Undo -> 2, Redo -> 1
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/footings/{ft_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/footings/{ft_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/foundations/footings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_footings"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/foundations/footings", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_footings"], 1);

    // Validation boundaries
    let long_name = "F".repeat(129);
    for bad in [
        json!({"name": "BadKind", "footing_kind": "quicksand", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0}),
        json!({"name": "", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0}),
        json!({"name": "   ", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0}),
        json!({"name": long_name, "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0}),
        json!({"name": "Ctrl\x07FT", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0}),
        json!({"name": "CtrlMat", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0, "material": "Bad\nMat"}),
        json!({"name": "ZeroWidth", "footing_kind": "isolated_pad", "width_m": 0.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0}),
        json!({"name": "ZeroAllow", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 0.0}),
        json!({"name": "Extra", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/foundations/footings", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
    let raw_inf = raw_json_post(
        addr,
        "/api/studio/foundations/footings",
        &alice,
        r#"{"name":"Inf","footing_kind":"isolated_pad","width_m":1e309,"length_m":2.0,"thickness_m":0.5,"factored_load_kn":500.0,"allowable_bearing_kpa":200.0}"#,
    )
    .await;
    assert!(raw_inf == StatusCode::BAD_REQUEST || raw_inf == StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn phase74_piles_cascade_locked_guard_atomic_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase74_studio().await;

    // Missing host_footing_id -> 404
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/piles",
        &alice,
        Some(json!({
            "name": "Orphan Pile",
            "host_footing_id": 999,
            "pile_kind": "bored_cast_in_place",
            "diameter_m": 0.6,
            "length_m": 12.0,
            "design_load_kn": 800.0,
            "axial_capacity_kn": 1200.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Create host footing (pile cap)
    let (st, b_ft) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/footings",
        &alice,
        Some(json!({"name": "Pile Cap FT-A", "footing_kind": "combined_footing", "width_m": 3.0, "length_m": 3.0, "thickness_m": 0.9, "factored_load_kn": 1500.0, "allowable_bearing_kpa": 250.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ft_id = serde_json::from_slice::<Value>(&b_ft).unwrap()["footing"]["id"].as_u64().unwrap() as u32;

    let pl_payload = json!({
        "name": "Drilled Shaft PL-1",
        "host_footing_id": ft_id,
        "pile_kind": "bored_cast_in_place",
        "diameter_m": 0.6,
        "length_m": 12.0,
        "design_load_kn": 900.0,
        "axial_capacity_kn": 1200.0
    });

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::GET, "/api/studio/foundations/piles", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = json_req(addr, Method::POST, "/api/studio/foundations/piles", tok, Some(pl_payload.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Create hosted unlocked pile: L/D = 20, ratio = 0.75 <= 1.0, compliant = true
    let (st, b_pl) = json_req(addr, Method::POST, "/api/studio/foundations/piles", &alice, Some(pl_payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let pl_v: Value = serde_json::from_slice(&b_pl).unwrap();
    let pl_id = pl_v["pile"]["id"].as_u64().unwrap() as u32;
    assert!((pl_v["pile"]["slenderness_l_over_d"].as_f64().unwrap() - 20.0).abs() < 1e-6);
    assert!((pl_v["pile"]["axial_utilization_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(pl_v["pile"]["geo_capacity_compliant"], true);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/piles/{pl_id}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Deleting parent footing cascades unlocked pile; Undo restores BOTH; Redo re-applies cascade
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/footings/{ft_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_piles"], 0);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bf) = json_req(addr, Method::GET, "/api/studio/foundations/footings", &alice, None).await;
    let (_, bp) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bf).unwrap()["total_footings"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&bp).unwrap()["total_piles"], 1);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bp) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bp).unwrap()["total_piles"], 0);

    // Locked pile bound to parent footing -> parent footing delete returns 409 & both stay intact
    let (st, b_ft2) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/footings",
        &alice,
        Some(json!({"name": "Guarded Cap FT-B", "footing_kind": "mat_raft", "width_m": 4.0, "length_m": 4.0, "thickness_m": 1.0, "factored_load_kn": 2000.0, "allowable_bearing_kpa": 250.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ft2_id = serde_json::from_slice::<Value>(&b_ft2).unwrap()["footing"]["id"].as_u64().unwrap() as u32;
    let (st, b_lpl) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/piles",
        &alice,
        Some(json!({
            "name": "Locked Steel H-Pile PL-2",
            "host_footing_id": ft2_id,
            "pile_kind": "driven_steel_h",
            "diameter_m": 0.4,
            "length_m": 15.0,
            "design_load_kn": 700.0,
            "axial_capacity_kn": 1000.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let locked_pl_id = serde_json::from_slice::<Value>(&b_lpl).unwrap()["pile"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/piles/{locked_pl_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/footings/{ft2_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT, "deleting footing with locked bound pile must return 409");
    let (_, bf_intact) = json_req(addr, Method::GET, "/api/studio/foundations/footings", &alice, None).await;
    let (_, bp_intact) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    assert!(serde_json::from_slice::<Value>(&bf_intact).unwrap()["footings"].as_array().unwrap().iter().any(|f| f["id"] == ft2_id));
    assert!(serde_json::from_slice::<Value>(&bp_intact).unwrap()["piles"].as_array().unwrap().iter().any(|p| p["id"] == locked_pl_id));

    // Freestanding non-compliant pile CRUD + double-delete 404 + Undo/Redo with GET assertions
    let (st, b_fs) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/piles",
        &alice,
        Some(json!({
            "name": "Overloaded Helical Pier PL-3",
            "pile_kind": "helical_pier",
            "diameter_m": 0.25,
            "length_m": 2.5,
            "design_load_kn": 500.0,
            "axial_capacity_kn": 400.0
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let fs_v: Value = serde_json::from_slice(&b_fs).unwrap();
    assert_eq!(fs_v["pile"]["geo_capacity_compliant"], false);
    let fs_id = fs_v["pile"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/piles/{fs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/piles/{fs_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, bu) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&bu).unwrap()["total_piles"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, br) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&br).unwrap()["total_piles"], 1);

    // Validation boundaries
    let long_pl = "P".repeat(129);
    for bad in [
        json!({"name": "BadKind", "pile_kind": "bamboo", "diameter_m": 0.5, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 800.0}),
        json!({"name": "", "pile_kind": "micropile", "diameter_m": 0.3, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 800.0}),
        json!({"name": "   ", "pile_kind": "micropile", "diameter_m": 0.3, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 800.0}),
        json!({"name": long_pl, "pile_kind": "micropile", "diameter_m": 0.3, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 800.0}),
        json!({"name": "Ctrl\x07PL", "pile_kind": "micropile", "diameter_m": 0.3, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 800.0}),
        json!({"name": "ZeroCap", "pile_kind": "micropile", "diameter_m": 0.3, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 0.0}),
        json!({"name": "Extra", "pile_kind": "micropile", "diameter_m": 0.3, "length_m": 10.0, "design_load_kn": 500.0, "axial_capacity_kn": 800.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/foundations/piles", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase74_retaining_walls_crud_rankine_stability_rbac_undo_redo_and_validation() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase74_studio().await;

    // phi=30 deg -> Ka = (1 - 0.5)/(1 + 0.5) = 1/3; gamma=18 kN/m3, H=3.0m -> Pa = 0.5 * (1/3) * 18 * 9 = 27.0 kN/m
    // M_ot = Pa * H/3 = 27.0 kN-m/m; resisting_moment=60 -> FS_ot=2.22 >= 1.5; sliding_resistance=54 -> FS_sl=2.0 >= 1.5
    let payload = json!({
        "name": "South Site Cantilever RW-1",
        "wall_kind": "cantilever_concrete",
        "retained_height_m": 3.0,
        "length_m": 20.0,
        "base_width_m": 2.2,
        "soil_unit_weight_kn_m3": 18.0,
        "friction_angle_deg": 30.0,
        "resisting_moment_knm_per_m": 60.0,
        "sliding_resistance_kn_per_m": 54.0,
        "material": "Cast-in-Place Concrete"
    });

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::GET, "/api/studio/foundations/retaining-walls", tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = json_req(addr, Method::POST, "/api/studio/foundations/retaining-walls", tok, Some(payload.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    let (st, bytes) = json_req(addr, Method::POST, "/api/studio/foundations/retaining-walls", &alice, Some(payload)).await;
    assert_eq!(st, StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let rw_id = created["retaining_wall"]["id"].as_u64().unwrap() as u32;
    assert!((created["retaining_wall"]["rankine_ka"].as_f64().unwrap() - (1.0 / 3.0)).abs() < 1e-6);
    assert!((created["retaining_wall"]["active_thrust_kn_per_m"].as_f64().unwrap() - 27.0).abs() < 1e-6);
    assert!((created["retaining_wall"]["fs_sliding"].as_f64().unwrap() - 2.0).abs() < 1e-6);
    assert_eq!(created["retaining_wall"]["ibc_stability_compliant"], true);

    // Non-compliant locked gravity wall (FS < 1.5) -> 409 on delete
    let (st, b_nc) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/retaining-walls",
        &alice,
        Some(json!({
            "name": "Under-Anchored Gravity Wall RW-2",
            "wall_kind": "gravity_masonry",
            "retained_height_m": 3.0,
            "length_m": 10.0,
            "base_width_m": 1.2,
            "soil_unit_weight_kn_m3": 18.0,
            "friction_angle_deg": 30.0,
            "resisting_moment_knm_per_m": 30.0,
            "sliding_resistance_kn_per_m": 30.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let nc_v: Value = serde_json::from_slice(&b_nc).unwrap();
    assert_eq!(nc_v["retaining_wall"]["ibc_stability_compliant"], false);
    let locked_id = nc_v["retaining_wall"]["id"].as_u64().unwrap() as u32;
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/retaining-walls/{locked_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    for tok in [&viewer, &reviewer] {
        let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/retaining-walls/{rw_id}"), tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // Delete unlocked -> 200, double-delete -> 404, Undo -> 2, Redo -> 1
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/retaining-walls/{rw_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = json_req(addr, Method::DELETE, &format!("/api/studio/foundations/retaining-walls/{rw_id}"), &alice, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/undo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/foundations/retaining-walls", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_retaining_walls"], 2);
    let (st, _) = json_req(addr, Method::POST, "/api/studio/redo", &alice, None).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = json_req(addr, Method::GET, "/api/studio/foundations/retaining-walls", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["total_retaining_walls"], 1);

    // Validation boundaries
    let long_rw = "R".repeat(129);
    for bad in [
        json!({"name": "BadKind", "wall_kind": "hedge", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0}),
        json!({"name": "", "wall_kind": "sheet_pile", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0}),
        json!({"name": "   ", "wall_kind": "sheet_pile", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0}),
        json!({"name": long_rw, "wall_kind": "sheet_pile", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0}),
        json!({"name": "Ctrl\x07RW", "wall_kind": "sheet_pile", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0}),
        json!({"name": "BadPhi", "wall_kind": "sheet_pile", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0, "friction_angle_deg": 5.0}),
        json!({"name": "Extra", "wall_kind": "sheet_pile", "retained_height_m": 3.0, "length_m": 10.0, "base_width_m": 2.0, "bogus": 1}),
    ] {
        let (st, _) = json_req(addr, Method::POST, "/api/studio/foundations/retaining-walls", &alice, Some(bad)).await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY, "expected 400/422, got {st}");
    }
}

#[tokio::test]
async fn phase74_dos_caps_and_scene_reset() {
    let (_dir, addr, alice, _viewer, _reviewer) = spawn_phase74_studio().await;

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/foundations/footings",
            &alice,
            Some(json!({"name": format!("FT-{i}"), "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "footing #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/footings",
        &alice,
        Some(json!({"name": "FT-overflow", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/foundations/piles",
            &alice,
            Some(json!({"name": format!("PL-{i}"), "pile_kind": "precast_concrete", "diameter_m": 0.5, "length_m": 10.0, "design_load_kn": 600.0, "axial_capacity_kn": 900.0})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "pile #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/piles",
        &alice,
        Some(json!({"name": "PL-overflow", "pile_kind": "precast_concrete", "diameter_m": 0.5, "length_m": 10.0, "design_load_kn": 600.0, "axial_capacity_kn": 900.0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for i in 0..512 {
        let (st, _) = json_req(
            addr,
            Method::POST,
            "/api/studio/foundations/retaining-walls",
            &alice,
            Some(json!({"name": format!("RW-{i}"), "wall_kind": "cantilever_concrete", "retained_height_m": 2.5, "length_m": 10.0, "base_width_m": 1.8})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "retaining wall #{i} should succeed");
    }
    let (st, _) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/retaining-walls",
        &alice,
        Some(json!({"name": "RW-overflow", "wall_kind": "cantilever_concrete", "retained_height_m": 2.5, "length_m": 10.0, "base_width_m": 1.8})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = json_req(addr, Method::POST, "/api/studio/scene/reset", &alice, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b1) = json_req(addr, Method::GET, "/api/studio/foundations/footings", &alice, None).await;
    let (_, b2) = json_req(addr, Method::GET, "/api/studio/foundations/piles", &alice, None).await;
    let (_, b3) = json_req(addr, Method::GET, "/api/studio/foundations/retaining-walls", &alice, None).await;
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["total_footings"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["total_piles"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b3).unwrap()["total_retaining_walls"], 0);

    let (st, b_ft_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/footings",
        &alice,
        Some(json!({"name": "FT-reset-1", "footing_kind": "isolated_pad", "width_m": 2.0, "length_m": 2.0, "thickness_m": 0.5, "factored_load_kn": 500.0, "allowable_bearing_kpa": 200.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_ft_new).unwrap()["footing"]["id"], 1);

    let (st, b_pl_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/piles",
        &alice,
        Some(json!({"name": "PL-reset-1", "pile_kind": "precast_concrete", "diameter_m": 0.5, "length_m": 10.0, "design_load_kn": 600.0, "axial_capacity_kn": 900.0})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_pl_new).unwrap()["pile"]["id"], 1);

    let (st, b_rw_new) = json_req(
        addr,
        Method::POST,
        "/api/studio/foundations/retaining-walls",
        &alice,
        Some(json!({"name": "RW-reset-1", "wall_kind": "cantilever_concrete", "retained_height_m": 2.5, "length_m": 10.0, "base_width_m": 1.8})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(serde_json::from_slice::<Value>(&b_rw_new).unwrap()["retaining_wall"]["id"], 1);
}

#[tokio::test]
async fn phase74_mcp_225_tools_parity_rbac_and_error_contracts() {
    let (_dir, addr, alice, viewer, reviewer) = spawn_phase74_studio().await;

    let (st, resp) = mcp_call(addr, &viewer, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 267, "expected 267 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_manage_footings", "revcraft_manage_piles", "revcraft_manage_retaining_walls"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    for role_tok in [&viewer, &reviewer] {
        for tool in ["revcraft_manage_footings", "revcraft_manage_piles", "revcraft_manage_retaining_walls"] {
            let (st, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(r["result"]["isError"], false, "list must succeed for {tool}: {r}");
        }
        for (tool, args) in [
            ("revcraft_manage_footings", json!({"action": "create", "name": "Denied"})),
            ("revcraft_manage_piles", json!({"action": "create", "name": "Denied"})),
            ("revcraft_manage_retaining_walls", json!({"action": "create", "name": "Denied"})),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true);
            let txt = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains("editor") || txt.contains("forbidden"), "expected RBAC denial text, got: {txt}");
        }
    }

    // Editor locked create + locked delete 409 parity across all 3 tools
    let (_, r_ft) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_footings", "arguments": {"action": "create", "name": "MCP Locked FT", "locked": true}}),
    )
    .await;
    assert_eq!(r_ft["result"]["isError"], false);
    let ft_id = r_ft["result"]["structuredContent"]["footing"]["id"].as_u64().unwrap() as u32;
    let (_, r_ft_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_footings", "arguments": {"action": "delete", "footing_id": ft_id}}),
    )
    .await;
    assert_eq!(r_ft_lock["result"]["isError"], true);
    assert!(r_ft_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_pl) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_piles", "arguments": {"action": "create", "name": "MCP Locked PL", "locked": true}}),
    )
    .await;
    assert_eq!(r_pl["result"]["isError"], false);
    let pl_id = r_pl["result"]["structuredContent"]["pile"]["id"].as_u64().unwrap() as u32;
    let (_, r_pl_lock) =
        mcp_call(addr, &alice, "tools/call", json!({"name": "revcraft_manage_piles", "arguments": {"action": "delete", "pile_id": pl_id}}))
            .await;
    assert_eq!(r_pl_lock["result"]["isError"], true);
    assert!(r_pl_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    let (_, r_rw) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_retaining_walls", "arguments": {"action": "create", "name": "MCP Locked RW", "locked": true}}),
    )
    .await;
    assert_eq!(r_rw["result"]["isError"], false);
    let rw_id = r_rw["result"]["structuredContent"]["retaining_wall"]["id"].as_u64().unwrap() as u32;
    let (_, r_rw_lock) = mcp_call(
        addr,
        &alice,
        "tools/call",
        json!({"name": "revcraft_manage_retaining_walls", "arguments": {"action": "delete", "retaining_wall_id": rw_id}}),
    )
    .await;
    assert_eq!(r_rw_lock["result"]["isError"], true);
    assert!(r_rw_lock["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase().contains("locked"));

    // Viewer/Reviewer MCP delete RBAC denial across all 3 tools
    for role_tok in [&viewer, &reviewer] {
        for (tool, args) in [
            ("revcraft_manage_footings", json!({"action": "delete", "footing_id": ft_id})),
            ("revcraft_manage_piles", json!({"action": "delete", "pile_id": pl_id})),
            ("revcraft_manage_retaining_walls", json!({"action": "delete", "retaining_wall_id": rw_id})),
        ] {
            let (_, r) = mcp_call(addr, role_tok, "tools/call", json!({"name": tool, "arguments": args})).await;
            assert_eq!(r["result"]["isError"], true);
            let txt = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains("editor") || txt.contains("forbidden"), "expected RBAC denial text, got: {txt}");
        }
    }

    // MCP error contracts
    for (tool, id_field) in [
        ("revcraft_manage_footings", "footing_id"),
        ("revcraft_manage_piles", "pile_id"),
        ("revcraft_manage_retaining_walls", "retaining_wall_id"),
    ] {
        for (bad_args, expected_needle) in [
            (json!({"action": "bogus"}), "unsupported action"),
            (json!({"action": "delete"}), "required for delete"),
            (json!({"action": "delete", id_field: 999_999}), "not found"),
            (json!({"action": "list", "bogus_field": 1}), "unknown field"),
        ] {
            let (_, r) = mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": bad_args})).await;
            assert_eq!(r["result"]["isError"], true);
            let txt = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_lowercase();
            assert!(txt.contains(expected_needle), "{tool} expected '{expected_needle}' in error text, got: {txt}");
        }
    }

    // Unlocked MCP create + delete happy path across all 3 tools
    for (tool, create_args, id_key, id_field) in [
        ("revcraft_manage_footings", json!({"action": "create", "name": "MCP Unlocked FT"}), "footing", "footing_id"),
        ("revcraft_manage_piles", json!({"action": "create", "name": "MCP Unlocked PL"}), "pile", "pile_id"),
        ("revcraft_manage_retaining_walls", json!({"action": "create", "name": "MCP Unlocked RW"}), "retaining_wall", "retaining_wall_id"),
    ] {
        let (_, r_c) = mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert_eq!(r_c["result"]["isError"], false, "{tool} create failed: {r_c}");
        let created_id = r_c["result"]["structuredContent"][id_key]["id"].as_u64().unwrap() as u32;
        let (_, r_d) =
            mcp_call(addr, &alice, "tools/call", json!({"name": tool, "arguments": {"action": "delete", id_field: created_id}})).await;
        assert_eq!(r_d["result"]["isError"], false, "{tool} unlocked delete failed: {r_d}");
    }
}
