//! Wave 2 TDD: Phase 127 Compound Assembly QTO Wiring + Hosted/Spatial/Phase70 Opening Deductions
//! 1. Assigned Phase 127 compound assembly layers replace default category layers in `revcraft_material_takeoff`
//! 2. Explicitly hosted Doors/Windows deduct accurately from gross wall area and scale compound layer volumes
//! 3. Unlinked spatially intersecting Doors/Windows and Phase 70 `StudioWallOpening`s deduct accurately
//! 4. Floor/Slab compound assemblies + `material_rate_overrides_usd_per_m3` compute exact volume and cost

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

async fn spawn_studio() -> (SocketAddr, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave2.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave2-compound-qto-opening-tdd-secret-32b!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, dir)
}

async fn mcp_ok(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> Value {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/studio/mcp")
        .header("host", addr.to_string())
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(payload.to_string()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK, "HTTP 200 expected for MCP call {name}");
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let v: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(v.get("error").is_none(), "JSON-RPC error on {name}: {v}");
    let res = &v["result"];
    assert!(!res["isError"].as_bool().unwrap_or(false), "MCP error on {name}: {res}");
    if let Some(sc) = res.get("structuredContent").filter(|v| !v.is_null()) {
        sc.clone()
    } else {
        let text = res["content"][0]["text"].as_str().unwrap_or("{}");
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
    }
}

fn find_row<'a>(qto: &'a Value, material: &str) -> Option<&'a Value> {
    qto["rows"].as_array()?.iter().find(|r| r["material"].as_str() == Some(material))
}

#[tokio::test]
async fn wave2_tdd1_compound_assembly_layers_replace_default_qto_materials() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "South Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    let asm = mcp_ok(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Brooklyn Brick Cavity Wall",
            "host_category": "Wall",
            "layers": [
                { "name": "Face Brick", "function": "Finish1", "material_name": "Brick Masonry", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.77, "density_kg_m3": 1920.0 },
                { "name": "Mineral Wool", "function": "ThermalAir", "material_name": "Mineral Wool Insulation", "thickness_mm": 100.0, "thermal_conductivity_w_mk": 0.038, "density_kg_m3": 45.0 },
                { "name": "CMU Core", "function": "Structure", "material_name": "Concrete Masonry Unit", "thickness_mm": 130.0, "thermal_conductivity_w_mk": 1.10, "density_kg_m3": 2100.0, "structural": true },
                { "name": "Gypsum Board", "function": "Finish2", "material_name": "Gypsum Wallboard", "thickness_mm": 15.0, "thermal_conductivity_w_mk": 0.25, "density_kg_m3": 800.0 }
            ],
            "core_start_idx": 2,
            "core_end_idx": 2
        }),
    )
    .await;
    let asm_id = asm["assembly"]["id"].as_u64().expect("assembly id");
    mcp_ok(addr, &token, "revcraft_compound_assembly_assign", json!({ "assembly_id": asm_id, "element_ids": [wall_id] })).await;

    let qto = mcp_ok(addr, &token, "revcraft_material_takeoff", json!({ "categories": ["Wall"] })).await;
    assert!(find_row(&qto, "Concrete").is_none(), "default Concrete should be replaced by compound assembly layers: {qto}");
    assert!(find_row(&qto, "Rigid Insulation").is_none(), "default Rigid Insulation should be replaced: {qto}");

    let brick = find_row(&qto, "Brick Masonry").expect("Brick Masonry row missing");
    let wool = find_row(&qto, "Mineral Wool Insulation").expect("Mineral Wool Insulation row missing");
    let cmu = find_row(&qto, "Concrete Masonry Unit").expect("Concrete Masonry Unit row missing");
    let gyp = find_row(&qto, "Gypsum Wallboard").expect("Gypsum Wallboard row missing");

    assert!((brick["volume_m3"].as_f64().unwrap() - 3.0).abs() < 0.05, "brick vol: {brick}");
    assert!((wool["volume_m3"].as_f64().unwrap() - 3.0).abs() < 0.05, "wool vol: {wool}");
    assert!((cmu["volume_m3"].as_f64().unwrap() - 3.9).abs() < 0.05, "cmu vol: {cmu}");
    assert!((gyp["volume_m3"].as_f64().unwrap() - 0.45).abs() < 0.02, "gyp vol: {gyp}");
    assert!((brick["mass_kg"].as_f64().unwrap() - 5760.0).abs() < 20.0, "brick mass: {brick}");
}

#[tokio::test]
async fn wave2_tdd2_hosted_door_and_window_deduct_from_compound_wall_layers() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "Front Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    let asm = mcp_ok(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Sandstone Cavity Wall",
            "host_category": "Wall",
            "layers": [
                { "name": "Sandstone", "function": "Finish1", "material_name": "Pottsville Sandstone", "thickness_mm": 150.0, "thermal_conductivity_w_mk": 1.8, "density_kg_m3": 2300.0 },
                { "name": "Concrete Core", "function": "Structure", "material_name": "Cast-in-Place Concrete", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.6, "density_kg_m3": 2400.0, "structural": true }
            ],
            "core_start_idx": 1,
            "core_end_idx": 1
        }),
    )
    .await;
    let asm_id = asm["assembly"]["id"].as_u64().expect("assembly id");
    mcp_ok(addr, &token, "revcraft_compound_assembly_assign", json!({ "assembly_id": asm_id, "element_ids": [wall_id] })).await;

    // Place hosted door (1.0m x 2.1m = 2.1 m2) and hosted window (2.0m x 1.5m = 3.0 m2) -> total 5.1 m2 deduction -> net 24.9 m2
    mcp_ok(
        addr,
        &token,
        "revcraft_place_hosted_opening",
        json!({
            "host_wall_id": wall_id,
            "category": "Door",
            "offset_along_wall_m": 2.0,
            "width_m": 1.0,
            "height_m": 2.1,
            "sill_height_m": 0.0
        }),
    )
    .await;
    mcp_ok(
        addr,
        &token,
        "revcraft_place_hosted_opening",
        json!({
            "host_wall_id": wall_id,
            "category": "Window",
            "offset_along_wall_m": 6.0,
            "width_m": 2.0,
            "height_m": 1.5,
            "sill_height_m": 0.9
        }),
    )
    .await;

    let qto = mcp_ok(addr, &token, "revcraft_material_takeoff", json!({ "categories": ["Wall"] })).await;
    let ded = qto["total_opening_deduction_area_m2"].as_f64().expect("total_opening_deduction_area_m2 field");
    assert!((ded - 5.1).abs() < 0.05, "expected 5.1 m2 opening deduction, got {ded}");
    let net_area = qto["grand_totals"]["area_m2"].as_f64().unwrap();
    assert!((net_area - 24.9).abs() < 0.1, "expected 24.9 m2 net wall area, got {net_area}");

    let stone = find_row(&qto, "Pottsville Sandstone").expect("Pottsville Sandstone row missing");
    let conc = find_row(&qto, "Cast-in-Place Concrete").expect("Cast-in-Place Concrete row missing");
    assert!((stone["volume_m3"].as_f64().unwrap() - (24.9 * 0.15)).abs() < 0.05, "stone vol: {stone}");
    assert!((conc["volume_m3"].as_f64().unwrap() - (24.9 * 0.20)).abs() < 0.05, "conc vol: {conc}");
}

#[tokio::test]
async fn wave2_tdd3_unlinked_spatial_door_and_phase70_wall_opening_deduct_accurately() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "Gallery Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    // Unlinked spatial door intersecting wall (1.0m wide x 2.0m tall = 2.0 m2)
    mcp_ok(
        addr,
        &token,
        "revcraft_create_element",
        json!({
            "category": "door",
            "x_m": 2.5, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 1.0, "width_y_m": 0.35, "height_z_m": 2.0
        }),
    )
    .await;

    // Phase 70 wall opening on same wall (2.0m wide x 1.5m tall = 3.0 m2)
    mcp_ok(
        addr,
        &token,
        "revcraft_manage_wall_openings",
        json!({
            "action": "create",
            "name": "Pass-through",
            "host_element_id": wall_id,
            "opening_kind": "rectangular",
            "width_m": 2.0,
            "height_m": 1.5,
            "sill_height_m": 0.9,
            "offset_along_wall_m": 6.5
        }),
    )
    .await;

    let qto = mcp_ok(addr, &token, "revcraft_material_takeoff", json!({ "categories": ["Wall"] })).await;
    let ded = qto["total_opening_deduction_area_m2"].as_f64().expect("total_opening_deduction_area_m2 field");
    assert!((ded - 5.0).abs() < 0.05, "expected 5.0 m2 combined deduction (2.0 spatial door + 3.0 wall opening), got {ded}");
    let net_area = qto["grand_totals"]["area_m2"].as_f64().unwrap();
    assert!((net_area - 25.0).abs() < 0.1, "expected 25.0 m2 net wall area, got {net_area}");
}

#[tokio::test]
async fn wave2_tdd4_floor_compound_assembly_and_rate_overrides() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    let slab = mcp_ok(
        addr,
        &token,
        "revcraft_create_element",
        json!({
            "category": "floors",
            "x_m": 5.0, "y_m": 3.0, "z_m": -0.20,
            "length_x_m": 10.0, "width_y_m": 6.0, "height_z_m": 0.20
        }),
    )
    .await;
    let slab_id = slab["id"].as_u64().or_else(|| slab["element"]["id"].as_u64()).expect("slab id");

    let asm = mcp_ok(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Concrete + Oak Floor",
            "host_category": "Floor",
            "layers": [
                { "name": "Oak Finish", "function": "Finish1", "material_name": "Oak Flooring", "thickness_mm": 25.0, "thermal_conductivity_w_mk": 0.17, "density_kg_m3": 700.0 },
                { "name": "Structural Slab", "function": "Structure", "material_name": "Cast-in-Place Concrete", "thickness_mm": 150.0, "thermal_conductivity_w_mk": 1.6, "density_kg_m3": 2400.0, "structural": true }
            ],
            "core_start_idx": 1,
            "core_end_idx": 1
        }),
    )
    .await;
    let asm_id = asm["assembly"]["id"].as_u64().expect("assembly id");
    mcp_ok(addr, &token, "revcraft_compound_assembly_assign", json!({ "assembly_id": asm_id, "element_ids": [slab_id] })).await;

    let qto = mcp_ok(
        addr,
        &token,
        "revcraft_material_takeoff",
        json!({
            "categories": ["Floor"],
            "material_rate_overrides_usd_per_m3": { "Oak Flooring": 1200.0 }
        }),
    )
    .await;
    let oak = find_row(&qto, "Oak Flooring").expect("Oak Flooring row missing");
    assert!((oak["volume_m3"].as_f64().unwrap() - 1.5).abs() < 0.02, "oak vol: {oak}");
    assert!((oak["extended_cost_usd"].as_f64().unwrap() - 1800.0).abs() < 2.0, "oak cost: {oak}");
}

#[tokio::test]
async fn wave2_tdd5_round2_edge_cases_tokens_thin_door_overhang_dup_layers_wr22() {
    let (addr, token, _dir) = spawn_studio().await;
    mcp_ok(addr, &token, "revcraft_reset_scene", json!({})).await;

    // 10m x 3m wall (gross face = 30.0 m2)
    let wl = mcp_ok(
        addr,
        &token,
        "revcraft_create_wall_layout",
        json!({
            "height_m": 3.0,
            "thickness_m": 0.30,
            "segments": [{ "start_m": [0.0, 0.0], "end_m": [10.0, 0.0], "name": "Edge Case Wall" }]
        }),
    )
    .await;
    let wall_id = wl["created_wall_ids"][0].as_u64().expect("wall id");

    // Compound assembly with:
    // - "Air-Entrained Concrete" (must NOT match "air" -> $0; must price as Concrete $185/m3, 0.13 kgCO2e/kg)
    // - Duplicate interior + exterior "Gypsum Wallboard" layers (must sum volume/cost across both layers, NOT double-count one-face area_m2)
    let asm = mcp_ok(
        addr,
        &token,
        "revcraft_compound_assembly_upsert",
        json!({
            "name": "Double Gypsum Air-Entrained Wall",
            "host_category": "Wall",
            "layers": [
                { "name": "Ext Gypsum", "function": "Finish1", "material_name": "Gypsum Wallboard", "thickness_mm": 15.0, "thermal_conductivity_w_mk": 0.25, "density_kg_m3": 800.0 },
                { "name": "AEC Core", "function": "Structure", "material_name": "Air-Entrained Concrete", "thickness_mm": 200.0, "thermal_conductivity_w_mk": 1.6, "density_kg_m3": 2300.0, "structural": true },
                { "name": "Int Gypsum", "function": "Finish2", "material_name": "Gypsum Wallboard", "thickness_mm": 15.0, "thermal_conductivity_w_mk": 0.25, "density_kg_m3": 800.0 }
            ],
            "core_start_idx": 1,
            "core_end_idx": 1
        }),
    )
    .await;
    let asm_id = asm["assembly"]["id"].as_u64().expect("assembly id");
    mcp_ok(addr, &token, "revcraft_compound_assembly_assign", json!({ "assembly_id": asm_id, "element_ids": [wall_id] })).await;

    // 40mm thin unlinked door leaf centered inside wall (0.9m wide x 0.04m thick x 2.0m tall = 1.8 m2)
    mcp_ok(
        addr,
        &token,
        "revcraft_create_element",
        json!({
            "category": "door",
            "x_m": 2.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 0.9, "width_y_m": 0.04, "height_z_m": 2.0
        }),
    )
    .await;

    // Overhanging unlinked window straddling x=10.0 end of wall (min corner at x=9.0, length_x=2.0 -> x=[9.0, 11.0], only 1.0m overlaps wall; height=1.5m -> 1.5 m2 clipped)
    mcp_ok(
        addr,
        &token,
        "revcraft_create_element",
        json!({
            "category": "window",
            "x_m": 9.0, "y_m": 0.0, "z_m": 1.0,
            "length_x_m": 2.0, "width_y_m": 0.04, "height_z_m": 1.5
        }),
    )
    .await;

    let qto = mcp_ok(addr, &token, "revcraft_material_takeoff", json!({ "categories": ["Wall"] })).await;
    let ded = qto["total_opening_deduction_area_m2"].as_f64().unwrap();
    // 1.8 m2 (thin door) + 1.5 m2 (clipped overhanging window) = 3.3 m2 -> net area = 26.7 m2
    assert!((ded - 3.3).abs() < 0.05, "expected 3.3 m2 deduction (thin 40mm door + X-clipped window), got {ded}");
    let net_area = qto["grand_totals"]["area_m2"].as_f64().unwrap();
    assert!((net_area - 26.7).abs() < 0.1, "expected 26.7 m2 net wall area, got {net_area}");

    // Air-Entrained Concrete must NOT get zeroed out by "air"
    let aec = find_row(&qto, "Air-Entrained Concrete").expect("Air-Entrained Concrete row missing");
    assert!((aec["unit_rate_usd_per_m3"].as_f64().unwrap() - 185.0).abs() < 0.5, "AEC rate: {aec}");
    assert!((aec["embodied_carbon_factor_kgco2e_per_kg"].as_f64().unwrap() - 0.13).abs() < 0.01, "AEC carbon: {aec}");
    assert!(aec["extended_cost_usd"].as_f64().unwrap() > 900.0, "AEC cost should be > $900: {aec}");

    // Duplicate Gypsum layers: area_m2 must equal one-face net_area (26.7), while volume_m3 = 26.7 * (0.015 + 0.015) = 0.801 m3
    let gyp = find_row(&qto, "Gypsum Wallboard").expect("Gypsum Wallboard row missing");
    assert!((gyp["area_m2"].as_f64().unwrap() - 26.7).abs() < 0.1, "dup gypsum area should not double-count: {gyp}");
    assert!((gyp["volume_m3"].as_f64().unwrap() - (26.7 * 0.030)).abs() < 0.02, "dup gypsum vol should sum both layers: {gyp}");

    // WR22 clamp check: add oversized Phase 70 wall opening (40 m2 > 30 m2 gross face) -> net area must clamp to 0.0 (never negative)
    mcp_ok(
        addr,
        &token,
        "revcraft_manage_wall_openings",
        json!({
            "action": "create",
            "name": "Oversized Cutout",
            "host_element_id": wall_id,
            "opening_kind": "rectangular",
            "width_m": 10.0,
            "height_m": 4.0,
            "sill_height_m": 0.0,
            "offset_along_wall_m": 5.0
        }),
    )
    .await;
    let qto_clamped = mcp_ok(addr, &token, "revcraft_material_takeoff", json!({ "categories": ["Wall"] })).await;
    assert!((qto_clamped["grand_totals"]["area_m2"].as_f64().unwrap() - 0.0).abs() < 1e-6, "WR22 net area must clamp to 0: {qto_clamped}");
    assert!(
        (qto_clamped["total_opening_deduction_area_m2"].as_f64().unwrap() - 30.0).abs() < 0.1,
        "WR22 deduction must clamp to gross 30 m2: {qto_clamped}"
    );
}
