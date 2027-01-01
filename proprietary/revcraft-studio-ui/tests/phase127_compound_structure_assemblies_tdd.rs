//! Phase 127 TDD: Compound Multi-Layer Assemblies (Wall/Floor/Roof/Ceiling) with
//! Core Boundaries, ISO 6946 Thermal R/U-Value & Mass Physics, Wrapping Rules,
//! Live Thickness Sync, Phase 126 Join Invalidation, 1-Step Undo/Redo, RBAC,
//! Multi-Workset 409, MCP Tools 382-384 (381 -> 384), and Strict-CSP UI.

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use revcraft_cloud_workshare::Role;
use revcraft_cloud_workshare::auth::AuthConfig;
use revcraft_cloud_workshare::blob_store::SnapshotBlobStore;
use revcraft_cloud_workshare::sqlite_store::SqliteWorkshareStore;
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn spawn_studio() -> (SocketAddr, String, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase127.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase127-compound-structure-assemblies-secret").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");
    let other_editor = auth.issue_jwt("carol-editor", 3600, now, None).expect("other editor jwt");
    let viewer = auth.issue_jwt("bob-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "carol-editor", Role::Editor, now)
        .expect("other editor role");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "bob-viewer", Role::Viewer, now).expect("viewer role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, other_editor, viewer, dir)
}

async fn send_raw(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let b = Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
    let req = if let Some(v) = body {
        b.header("content-type", "application/json").body(Body::from(v.to_string())).expect("req")
    } else {
        b.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, bytes)
}

async fn send_json(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (st, bytes) = send_raw(addr, method, path, token, body).await;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }));
    (st, val)
}

async fn mcp_call(addr: SocketAddr, token: &str, id: u64, method: &str, params: Value) -> (StatusCode, Value) {
    send_json(addr, Method::POST, "/api/studio/mcp", token, Some(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })))
        .await
}

fn sample_wall_assembly(name: &str, apply_ids: Vec<u32>) -> Value {
    json!({
        "name": name,
        "host_category": "Wall",
        "core_start_idx": 2,
        "core_end_idx": 2,
        "wrap_at_inserts": "Both",
        "wrap_at_ends": "Exterior",
        "apply_to_element_ids": apply_ids,
        "sync_thickness": true,
        "layers": [
            { "name": "Face Brick", "function": "Finish1", "material_name": "Clay Brick", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.72, "density_kg_m3": 1920.0, "wraps": true },
            { "name": "Mineral Wool", "function": "ThermalAir", "material_name": "Mineral Wool", "thickness_mm": 80.0, "thermal_conductivity_w_mk": 0.038, "density_kg_m3": 45.0 },
            { "name": "Concrete Core", "function": "Structure", "material_name": "Concrete 30MPa", "thickness_mm": 150.0, "thermal_conductivity_w_mk": 1.70, "density_kg_m3": 2400.0, "structural": true },
            { "name": "Gypsum Board", "function": "Finish2", "material_name": "Gypsum Wall Board", "thickness_mm": 15.0, "thermal_conductivity_w_mk": 0.16, "density_kg_m3": 800.0, "wraps": true }
        ]
    })
}

#[tokio::test]
async fn phase127_compound_assembly_physics_core_boundaries_and_validation() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // 1. Create Wall compound assembly & verify exact ISO 6946 thermal R/U & area mass
    let (st, res) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(sample_wall_assembly("Exterior Brick Cavity Wall", vec![])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "upsert wall assembly failed: {res}");
    let asm = &res["assembly"];
    assert_eq!(asm["id"], 1);
    assert!((asm["total_thickness_mm"].as_f64().unwrap() - 345.0).abs() < 1e-6);
    assert!((asm["core_thickness_mm"].as_f64().unwrap() - 150.0).abs() < 1e-6);
    let expected_r = 0.17 + (0.10 / 0.72) + (0.08 / 0.038) + (0.15 / 1.70) + (0.015 / 0.16);
    let got_r = asm["r_value_m2k_w"].as_f64().unwrap();
    assert!((got_r - expected_r).abs() < 1e-3, "expected R={expected_r}, got {got_r}");
    assert!((asm["u_value_w_m2k"].as_f64().unwrap() - (1.0 / expected_r)).abs() < 1e-3);
    let expected_mass = 0.10 * 1920.0 + 0.08 * 45.0 + 0.15 * 2400.0 + 0.015 * 800.0;
    assert!((asm["area_mass_kg_m2"].as_f64().unwrap() - expected_mass).abs() < 1e-3);
    assert!(asm["ifc_material_layer_set"].as_str().unwrap().starts_with("IFCMATERIALLAYERSET(("));

    // 2. Roof assembly with 0mm vapor Membrane + 1 variable insulation layer (upward film 0.14)
    let (st_r, res_r) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "Insulated Roof Deck",
            "host_category": "Roof",
            "core_start_idx": 2,
            "core_end_idx": 2,
            "layers": [
                { "name": "Vapor Barrier", "function": "Membrane", "material_name": "Polyethylene", "thickness_mm": 0.0, "thermal_conductivity_w_mk": 0.33, "density_kg_m3": 920.0 },
                { "name": "Tapered Polyiso", "function": "ThermalAir", "material_name": "Polyiso", "thickness_mm": 120.0, "thermal_conductivity_w_mk": 0.024, "density_kg_m3": 32.0, "variable": true },
                { "name": "Roof Slab", "function": "Structure", "material_name": "Concrete 35MPa", "thickness_mm": 180.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true }
            ]
        })),
    )
    .await;
    assert_eq!(st_r, StatusCode::OK, "roof upsert failed: {res_r}");
    let exp_roof_r = 0.14 + (0.12 / 0.024) + (0.18 / 1.7);
    assert!((res_r["assembly"]["r_value_m2k_w"].as_f64().unwrap() - exp_roof_r).abs() < 1e-3);

    // 2b. Floor (downward film 0.21) & Ceiling (upward film 0.14) + STEP quote doubling
    let (st_fl, res_fl) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "Owner's Composite Floor",
            "host_category": "Floor",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "layers": [
                { "name": "Slab", "function": "Structure", "material_name": "Concrete 35MPa", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true }
            ]
        })),
    )
    .await;
    assert_eq!(st_fl, StatusCode::OK, "floor upsert failed: {res_fl}");
    let exp_floor_r = 0.21 + (0.20 / 1.7);
    assert!((res_fl["assembly"]["r_value_m2k_w"].as_f64().unwrap() - exp_floor_r).abs() < 1e-3);
    assert!(
        res_fl["assembly"]["ifc_material_layer_set"].as_str().unwrap().contains("'Owner''s Composite Floor'"),
        "IFC STEP string must double single quotes"
    );

    let (st_ce, res_ce) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "Acoustic Ceiling",
            "host_category": "Ceiling",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "layers": [
                { "name": "Tile", "function": "Finish2", "material_name": "Mineral Fiber", "thickness_mm": 20.0, "thermal_conductivity_w_mk": 0.06, "density_kg_m3": 320.0 }
            ]
        })),
    )
    .await;
    assert_eq!(st_ce, StatusCode::OK, "ceiling upsert failed: {res_ce}");
    let exp_ceil_r = 0.14 + (0.02 / 0.06);
    assert!((res_ce["assembly"]["r_value_m2k_w"].as_f64().unwrap() - exp_ceil_r).abs() < 1e-3);

    // >1 variable: true layer -> 400
    let (st_var, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "Two Variable Layers",
            "host_category": "Roof",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "layers": [
                { "name": "Core", "function": "Structure", "material_name": "Concrete", "thickness_mm": 150.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "variable": true },
                { "name": "Insul", "function": "ThermalAir", "material_name": "Polyiso", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.024, "density_kg_m3": 32.0, "variable": true }
            ]
        })),
    )
    .await;
    assert_eq!(st_var, StatusCode::BAD_REQUEST);

    // 3. Negative validations
    // Core layer wraps=true -> 400
    let (st_cw, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "Bad Core Wrap",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "layers": [{ "name": "Core", "function": "Structure", "material_name": "Concrete", "thickness_mm": 150.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "wraps": true }]
        })),
    )
    .await;
    assert_eq!(st_cw, StatusCode::BAD_REQUEST);

    // wrap_at_ends = Both -> 400
    let (st_we, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "Bad End Wrap",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "wrap_at_ends": "Both",
            "layers": [{ "name": "Core", "function": "Structure", "material_name": "Concrete", "thickness_mm": 150.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0 }]
        })),
    )
    .await;
    assert_eq!(st_we, StatusCode::BAD_REQUEST);

    // Duplicate case-insensitive name -> 409
    let (st_dup, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(sample_wall_assembly("exterior brick cavity wall", vec![])),
    )
    .await;
    assert_eq!(st_dup, StatusCode::CONFLICT);

    // Viewer can list with host_category filter
    let (st_list, list_res) = send_json(addr, Method::GET, "/api/studio/assemblies/compound?host_category=Roof", &viewer, None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_res["total_assemblies"], 1);
}

#[tokio::test]
async fn phase127_live_thickness_sync_join_invalidation_undo_redo_and_delete_cascade() {
    let (addr, editor, _other, _viewer, _dir) = spawn_studio().await;

    // Create Wall (thickness 0.30m in Y) + intersecting Column
    let (st_w, w_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Wall", "x_m": 40.0, "y_m": 40.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.30, "height_z_m": 3.0 })),
    )
    .await;
    assert!(st_w == StatusCode::CREATED || st_w == StatusCode::OK);
    let wall_id = w_res["id"].as_u64().unwrap() as u32;

    let (st_c, c_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(
            json!({ "category": "Column", "x_m": 42.7, "y_m": 39.85, "z_m": 0.0, "length_x_m": 0.6, "width_y_m": 0.6, "height_z_m": 3.0 }),
        ),
    )
    .await;
    assert!(st_c == StatusCode::CREATED || st_c == StatusCode::OK);
    let col_id = c_res["id"].as_u64().unwrap() as u32;

    // Join Wall & Column (Phase 126)
    let (st_j, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_j, StatusCode::OK);

    // Upsert & apply 345mm compound wall assembly -> syncs thickness + material + invalidates stale join
    let (st_up, up_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(sample_wall_assembly("345mm Cavity Wall", vec![wall_id])),
    )
    .await;
    assert_eq!(st_up, StatusCode::OK, "upsert+apply failed: {up_res}");
    assert_eq!(up_res["applied_count"], 1);

    let (_, scene) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let wall_el = scene["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_id).unwrap();
    let dy = wall_el["bbox_max_m"][1].as_f64().unwrap() - wall_el["bbox_min_m"][1].as_f64().unwrap();
    assert!((dy - 0.345).abs() < 1e-4, "expected wall thickness 0.345m, got {dy}");
    assert_eq!(wall_el["material_name"], "Concrete 30MPa");

    // Stale Phase 126 join must be invalidated
    let (_, joins_after) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &editor, None).await;
    assert_eq!(joins_after["join_count"], 0);

    // 1-step Undo restores original 0.30m thickness + Phase 126 join!
    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, scene_u) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let wall_u = scene_u["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_id).unwrap();
    let dy_u = wall_u["bbox_max_m"][1].as_f64().unwrap() - wall_u["bbox_min_m"][1].as_f64().unwrap();
    assert!((dy_u - 0.30).abs() < 1e-4, "undo should restore 0.30m, got {dy_u}");
    let (_, joins_u) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &editor, None).await;
    assert_eq!(joins_u["join_count"], 1, "undo should restore invalidated join");

    // 1-step Redo re-applies 0.345m assembly
    let (st_re, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_re, StatusCode::OK);
    let (_, list_re) = send_json(addr, Method::GET, "/api/studio/assemblies/compound", &editor, None).await;
    assert_eq!(list_re["total_assigned_elements"], 1);
    let (_, joins_re) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &editor, None).await;
    assert_eq!(joins_re["join_count"], 0, "redo must re-invalidate join");

    // Update existing assembly (id=1) -> 400mm + Concrete 40MPa auto-resyncs already-assigned wall
    let aid = up_res["assembly"]["id"].as_u64().unwrap() as u32;
    let (st_upd, upd_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "id": aid,
            "name": "400mm Cavity Wall",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "sync_thickness": true,
            "layers": [
                { "name": "Thick Core", "function": "Structure", "material_name": "Concrete 40MPa", "thickness_mm": 400.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true }
            ]
        })),
    )
    .await;
    assert_eq!(st_upd, StatusCode::OK, "assembly update failed: {upd_res}");
    assert_eq!(upd_res["applied_count"], 1);
    let (_, scene_upd) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let wall_upd = scene_upd["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_id).unwrap();
    let dy_upd = wall_upd["bbox_max_m"][1].as_f64().unwrap() - wall_upd["bbox_min_m"][1].as_f64().unwrap();
    assert!((dy_upd - 0.40).abs() < 1e-4, "expected 0.40m after update, got {dy_upd}");
    assert_eq!(wall_upd["material_name"], "Concrete 40MPa");

    // Update with sync_thickness: false -> propagates core material without changing thickness
    let (st_mat, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "id": aid,
            "name": "400mm Cavity Wall",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "sync_thickness": false,
            "layers": [
                { "name": "Thick Core", "function": "Structure", "material_name": "Concrete 50MPa", "thickness_mm": 250.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0, "structural": true }
            ]
        })),
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK);
    let (_, scene_mat) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let wall_mat = scene_mat["elements"].as_array().unwrap().iter().find(|e| e["id"] == wall_id).unwrap();
    let dy_mat = wall_mat["bbox_max_m"][1].as_f64().unwrap() - wall_mat["bbox_min_m"][1].as_f64().unwrap();
    assert!((dy_mat - 0.40).abs() < 1e-4, "sync_thickness=false must preserve 0.40m, got {dy_mat}");
    assert_eq!(wall_mat["material_name"], "Concrete 50MPa");

    // Rotated 45 deg wall & short wall stub: zero shrinkage and zero 90-deg flip across repeated syncs
    let (_, rw_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Wall", "x_m": 60.0, "y_m": 60.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.20, "height_z_m": 3.0 })),
    )
    .await;
    let rot_wall_id = rw_res["id"].as_u64().unwrap() as u32;
    let (st_rot, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/viewport/batch-transform",
        &editor,
        Some(json!({ "element_ids": [rot_wall_id], "delta_m": [0.0, 0.0, 0.0], "delta_yaw_deg": 45.0 })),
    )
    .await;
    assert_eq!(st_rot, StatusCode::OK);
    for _ in 0..3 {
        let (st_ra, _) = send_json(
            addr,
            Method::POST,
            "/api/studio/assemblies/compound/assign",
            &editor,
            Some(json!({ "assembly_id": aid, "element_ids": [rot_wall_id], "sync_thickness": true })),
        )
        .await;
        assert_eq!(st_ra, StatusCode::OK);
    }
    let (_, scene_rot) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let rw = scene_rot["elements"].as_array().unwrap().iter().find(|e| e["id"] == rot_wall_id).unwrap();
    let rw_dx = rw["bbox_max_m"][0].as_f64().unwrap() - rw["bbox_min_m"][0].as_f64().unwrap();
    let rw_dy = rw["bbox_max_m"][1].as_f64().unwrap() - rw["bbox_min_m"][1].as_f64().unwrap();
    assert!((rw_dx - 4.0).abs() < 1e-4, "rotated wall length must not shrink: got {rw_dx}");
    assert!((rw_dy - 0.25).abs() < 1e-4, "rotated wall thickness must be 0.25m: got {rw_dy}");

    // Short wall stub (0.25m x 0.20m) assigned 300mm then 350mm -> no 90-deg flip
    let (_, stub_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Wall", "x_m": 70.0, "y_m": 70.0, "z_m": 0.0, "length_x_m": 0.25, "width_y_m": 0.20, "height_z_m": 3.0 })),
    )
    .await;
    let stub_id = stub_res["id"].as_u64().unwrap() as u32;
    let (_, a300) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "300mm Stub Wall",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "apply_to_element_ids": [stub_id],
            "layers": [{ "name": "Core", "function": "Structure", "material_name": "Concrete", "thickness_mm": 300.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0 }]
        })),
    )
    .await;
    let a300_id = a300["assembly"]["id"].as_u64().unwrap() as u32;
    let _ = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "id": a300_id,
            "name": "350mm Stub Wall",
            "host_category": "Wall",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "layers": [{ "name": "Core", "function": "Structure", "material_name": "Concrete", "thickness_mm": 350.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0 }]
        })),
    )
    .await;
    let (_, scene_stub) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let stub_el = scene_stub["elements"].as_array().unwrap().iter().find(|e| e["id"] == stub_id).unwrap();
    let stub_dx = stub_el["bbox_max_m"][0].as_f64().unwrap() - stub_el["bbox_min_m"][0].as_f64().unwrap();
    let stub_dy = stub_el["bbox_max_m"][1].as_f64().unwrap() - stub_el["bbox_min_m"][1].as_f64().unwrap();
    assert!((stub_dx - 0.25).abs() < 1e-4, "short wall length_x must stay 0.25m, got {stub_dx}");
    assert!((stub_dy - 0.35).abs() < 1e-4, "short wall thickness_y must be 0.35m, got {stub_dy}");

    // Floor datum test: FFL (max_m[2]) remains anchored when slab thickness changes
    let (_, fl_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Floor", "x_m": 80.0, "y_m": 80.0, "z_m": 3.0, "length_x_m": 4.0, "width_y_m": 4.0, "height_z_m": 0.20 })),
    )
    .await;
    let fl_id = fl_res["id"].as_u64().unwrap() as u32;
    let (st_fa, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound",
        &editor,
        Some(json!({
            "name": "350mm Structural Slab",
            "host_category": "Floor",
            "core_start_idx": 0,
            "core_end_idx": 0,
            "apply_to_element_ids": [fl_id],
            "layers": [{ "name": "Slab", "function": "Structure", "material_name": "Concrete", "thickness_mm": 350.0, "thermal_conductivity_w_mk": 1.7, "density_kg_m3": 2400.0 }]
        })),
    )
    .await;
    assert_eq!(st_fa, StatusCode::OK);
    let (_, scene_fl) = send_json(addr, Method::GET, "/api/studio/scene", &editor, None).await;
    let fl_el = scene_fl["elements"].as_array().unwrap().iter().find(|e| e["id"] == fl_id).unwrap();
    assert!((fl_el["bbox_max_m"][2].as_f64().unwrap() - 3.20).abs() < 1e-4, "FFL max_z must stay 3.20m");
    assert!((fl_el["bbox_min_m"][2].as_f64().unwrap() - 2.85).abs() < 1e-4, "slab min_z must extend downward to 2.85m");

    // Delete wall -> assignment pruned; Undo delete -> assignment restored
    let (st_del, _) = send_json(addr, Method::DELETE, &format!("/api/studio/elements/{wall_id}"), &editor, None).await;
    assert_eq!(st_del, StatusCode::OK);
    let (_, list_del) = send_json(addr, Method::GET, "/api/studio/assemblies/compound", &editor, None).await;
    let wall_entry_del = list_del["assemblies"].as_array().unwrap().iter().find(|a| a["assembly"]["id"] == aid).unwrap();
    assert!(!wall_entry_del["assigned_element_ids"].as_array().unwrap().iter().any(|v| v == wall_id));

    let (st_udel, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_udel, StatusCode::OK);
    let (_, list_udel) = send_json(addr, Method::GET, "/api/studio/assemblies/compound", &editor, None).await;
    let wall_entry_udel = list_udel["assemblies"].as_array().unwrap().iter().find(|a| a["assembly"]["id"] == aid).unwrap();
    assert!(wall_entry_udel["assigned_element_ids"].as_array().unwrap().iter().any(|v| v == wall_id));
}

#[tokio::test]
async fn phase127_assign_unassign_rbac_and_workset_409() {
    let (addr, editor, other_editor, viewer, _dir) = spawn_studio().await;

    let (_, w_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Wall", "x_m": 10.0, "y_m": 10.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 0.25, "height_z_m": 3.0 })),
    )
    .await;
    let wall_id = w_res["id"].as_u64().unwrap() as u32;

    let (_, f_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Floor", "x_m": 10.0, "y_m": 10.0, "z_m": 0.0, "length_x_m": 4.0, "width_y_m": 4.0, "height_z_m": 0.20 })),
    )
    .await;
    let floor_id = f_res["id"].as_u64().unwrap() as u32;

    // Viewer blocked (403) on upsert & assign
    let (st_v1, _) =
        send_json(addr, Method::POST, "/api/studio/assemblies/compound", &viewer, Some(sample_wall_assembly("Viewer Blocked", vec![])))
            .await;
    assert_eq!(st_v1, StatusCode::FORBIDDEN);

    let (st_up, up) =
        send_json(addr, Method::POST, "/api/studio/assemblies/compound", &editor, Some(sample_wall_assembly("Standard Wall Type", vec![])))
            .await;
    assert_eq!(st_up, StatusCode::OK);
    let aid = up["assembly"]["id"].as_u64().unwrap() as u32;

    let (st_v2, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &viewer,
        Some(json!({ "assembly_id": aid, "element_ids": [wall_id] })),
    )
    .await;
    assert_eq!(st_v2, StatusCode::FORBIDDEN);

    // Category mismatch (Wall assembly on Floor) -> 400
    let (st_mis, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &editor,
        Some(json!({ "assembly_id": aid, "element_ids": [floor_id] })),
    )
    .await;
    assert_eq!(st_mis, StatusCode::BAD_REQUEST);

    // Assign & Unassign succeed before workset lock
    let (st_as, as_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &editor,
        Some(json!({ "assembly_id": aid, "element_ids": [wall_id], "sync_thickness": true })),
    )
    .await;
    assert_eq!(st_as, StatusCode::OK);
    assert_eq!(as_res["assigned_count"], 1);

    let (st_un, un_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &editor,
        Some(json!({ "assembly_id": null, "element_ids": [wall_id], "sync_thickness": false })),
    )
    .await;
    assert_eq!(st_un, StatusCode::OK);
    let depth_after_un = un_res["undo_depth"].as_u64().unwrap();
    // No-op repeat unassign must NOT grow undo_depth
    let (st_un2, un_res2) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &editor,
        Some(json!({ "assembly_id": null, "element_ids": [wall_id], "sync_thickness": false })),
    )
    .await;
    assert_eq!(st_un2, StatusCode::OK);
    assert_eq!(un_res2["assigned_count"], 0);
    assert_eq!(un_res2["undo_depth"].as_u64().unwrap(), depth_after_un);
    let (_, list_un) = send_json(addr, Method::GET, "/api/studio/assemblies/compound", &editor, None).await;
    assert_eq!(list_un["total_assigned_elements"], 0);

    // Join wall with a Column, then lock Structure workset by carol-editor -> 409 Conflict!
    let (_, col_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Column", "x_m": 11.7, "y_m": 9.85, "z_m": 0.0, "length_x_m": 0.6, "width_y_m": 0.6, "height_z_m": 3.0 })),
    )
    .await;
    let col_id = col_res["id"].as_u64().unwrap() as u32;
    let (st_j, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_j, StatusCode::OK);

    let (st_lk_s, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Structure/borrow"),
        &other_editor,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_lk_s, StatusCode::OK);
    let (st_409_s, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &editor,
        Some(json!({ "assembly_id": aid, "element_ids": [wall_id] })),
    )
    .await;
    assert_eq!(st_409_s, StatusCode::CONFLICT, "Structure workset lock on joined Column must return 409");

    // Workset lock by carol-editor on Architecture -> 409 Conflict
    let (st_lk, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &other_editor,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_lk, StatusCode::OK);

    let (st_409, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/assemblies/compound/assign",
        &editor,
        Some(json!({ "assembly_id": aid, "element_ids": [wall_id] })),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase127_mcp_382_384_tools_and_strict_csp_ui() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    let (st_l, list_res) = mcp_call(addr, &editor, 1, "tools/list", json!({})).await;
    assert_eq!(st_l, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 390, "Phase 127 must expose exactly 384 MCP tools");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"revcraft_compound_assembly_upsert"));
    assert!(names.contains(&"revcraft_compound_assembly_assign"));
    assert!(names.contains(&"revcraft_compound_assembly_list"));

    // MCP upsert + list round-trip
    let (st_u, u_res) = mcp_call(
        addr,
        &editor,
        2,
        "tools/call",
        json!({
            "name": "revcraft_compound_assembly_upsert",
            "arguments": sample_wall_assembly("MCP Cavity Wall", vec![])
        }),
    )
    .await;
    assert_eq!(st_u, StatusCode::OK);
    assert_eq!(u_res["result"]["isError"], false);

    let (st_ml, ml_res) =
        mcp_call(addr, &viewer, 3, "tools/call", json!({ "name": "revcraft_compound_assembly_list", "arguments": {} })).await;
    assert_eq!(st_ml, StatusCode::OK);
    assert_eq!(ml_res["result"]["structuredContent"]["total_assemblies"], 1);
    let mcp_aid = u_res["result"]["structuredContent"]["assembly"]["id"].as_u64().unwrap() as u32;

    // Create a wall & exercise MCP revcraft_compound_assembly_assign (assign, missing assembly_id -> error, explicit null -> unassign)
    let (_, mw_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({ "category": "Wall", "x_m": 20.0, "y_m": 20.0, "z_m": 0.0, "length_x_m": 5.0, "width_y_m": 0.20, "height_z_m": 3.0 })),
    )
    .await;
    let mcp_wall_id = mw_res["id"].as_u64().unwrap() as u32;

    let (st_ma, ma_res) = mcp_call(
        addr,
        &editor,
        4,
        "tools/call",
        json!({ "name": "revcraft_compound_assembly_assign", "arguments": { "assembly_id": mcp_aid, "element_ids": [mcp_wall_id] } }),
    )
    .await;
    assert_eq!(st_ma, StatusCode::OK);
    assert_eq!(ma_res["result"]["isError"], false);
    assert_eq!(ma_res["result"]["structuredContent"]["assigned_count"], 1);

    // Omitting assembly_id must fail (explicit null required to unassign)
    let (_, ma_miss) = mcp_call(
        addr,
        &editor,
        5,
        "tools/call",
        json!({ "name": "revcraft_compound_assembly_assign", "arguments": { "element_ids": [mcp_wall_id] } }),
    )
    .await;
    assert_eq!(ma_miss["result"]["isError"], true);

    // Explicit assembly_id: null unassigns
    let (_, ma_un) = mcp_call(
        addr,
        &editor,
        6,
        "tools/call",
        json!({ "name": "revcraft_compound_assembly_assign", "arguments": { "assembly_id": null, "element_ids": [mcp_wall_id] } }),
    )
    .await;
    assert_eq!(ma_un["result"]["isError"], false);
    assert_eq!(ma_un["result"]["structuredContent"]["assigned_count"], 1);

    // Viewer blocked via MCP on upsert & assign
    let (_, mv_up) = mcp_call(
        addr,
        &viewer,
        7,
        "tools/call",
        json!({ "name": "revcraft_compound_assembly_upsert", "arguments": sample_wall_assembly("Viewer MCP Blocked", vec![]) }),
    )
    .await;
    assert_eq!(mv_up["result"]["isError"], true);
    let (_, mv_as) = mcp_call(
        addr,
        &viewer,
        8,
        "tools/call",
        json!({ "name": "revcraft_compound_assembly_assign", "arguments": { "assembly_id": mcp_aid, "element_ids": [mcp_wall_id] } }),
    )
    .await;
    assert_eq!(mv_as["result"]["isError"], true);

    // Strict-CSP UI JS markers
    let (st_js, js_bytes) = send_raw(addr, Method::GET, "/app.js", &viewer, None).await;
    assert_eq!(st_js, StatusCode::OK);
    let js_text = String::from_utf8(js_bytes).expect("utf8");
    for marker in ["p127-assembly-card", "p127-upsert-btn", "p127-assign-btn", "p127-unassign-btn", "p127-list-btn"] {
        assert!(js_text.contains(marker), "studio_app.js missing {marker}");
    }
}
