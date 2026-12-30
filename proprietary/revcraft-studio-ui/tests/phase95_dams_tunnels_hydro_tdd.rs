//! Phase 95 TDD: Dams, TBM Tunnels & Hydroelectric Penstock Suite (285 -> 288 MCP tools).
//! - GD #286: `revcraft_manage_gravity_dam` (`/api/studio/hydro-geo/gravity-dams`)
//! - TB #287: `revcraft_manage_tunnel_boring_lining` (`/api/studio/hydro-geo/tunnel-linings`)
//! - HP #288: `revcraft_manage_hydro_penstock_turbine` (`/api/studio/hydro-geo/hydro-penstocks`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase95.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase95-dams-tunnels-hydro-secret-32b!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("hydro-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("hydro-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("hydro-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "hydro-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "hydro-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "hydro-viewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), viewer, reviewer, editor, admin, dir)
}

async fn send_json(base: &str, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        hyper::Request::builder().method(method).uri(path).header("host", addr).header("authorization", format!("Bearer {token}"));
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(b.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed = serde_json::from_slice::<Value>(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }));
    (status, parsed)
}

async fn send_text(base: &str, path: &str, token: &str) -> (u16, String) {
    let addr = base.trim_start_matches("http://");
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = hyper::Request::builder()
        .method("GET")
        .uri(path)
        .header("host", addr)
        .header("authorization", format!("Bearer {token}"))
        .body(Full::new(Bytes::new()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&raw).to_string())
}

async fn mcp_call(base: &str, token: &str, id: u64, method: &str, params: Value) -> (u16, Value) {
    send_json(
        base,
        "POST",
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })),
    )
    .await
}

fn gd_valid_payload() -> Value {
    json!({
        "name": "Hoover-Monolith-Block-1",
        "dam_category": "high_hazard_concrete",
        "dam_height_m": 40.0,
        "crest_width_m": 6.0,
        "base_width_m": 32.0,
        "headwater_depth_m": 36.0,
        "tailwater_depth_m": 4.0,
        "concrete_unit_weight_kn_m3": 24.0,
        "base_friction_angle_deg": 38.0,
        "base_cohesion_kpa": 150.0,
        "drainage_gallery_efficiency": 0.50,
        "foundation_bearing_capacity_kpa": 3500.0
    })
}

fn tb_valid_payload() -> Value {
    json!({
        "name": "Metro-Line2-TBM-Ring-01",
        "tunnel_category": "metro_transit_tbm",
        "internal_diameter_m": 6.0,
        "segment_thickness_m": 0.35,
        "overburden_depth_m": 25.0,
        "groundwater_head_m": 15.0,
        "soil_unit_weight_kn_m3": 20.0,
        "earth_pressure_k0": 0.65,
        "ground_modulus_mpa": 120.0,
        "concrete_fc_mpa": 50.0
    })
}

fn hp_valid_payload() -> Value {
    json!({
        "name": "Francis-Unit1-Penstock",
        "turbine_type": "francis_reaction",
        "gross_head_m": 180.0,
        "design_flow_m3s": 35.0,
        "penstock_diameter_m": 3.2,
        "penstock_length_m": 600.0,
        "wall_thickness_mm": 24.0,
        "steel_yield_mpa": 355.0,
        "roughness_mm": 0.045,
        "valve_closure_time_s": 12.0,
        "turbine_efficiency": 0.92,
        "generator_efficiency": 0.97
    })
}

#[tokio::test]
async fn phase95_gravity_dam_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    // RBAC: Viewer/Reviewer cannot create
    let (st_v, _) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &viewer, Some(gd_valid_payload())).await;
    assert_eq!(st_v, 403);
    let (st_r, _) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &reviewer, Some(gd_valid_payload())).await;
    assert_eq!(st_r, 403);

    // Create compliant high_hazard_concrete dam
    let (st, created) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_valid_payload())).await;
    assert_eq!(st, 201, "created: {created}");
    assert_eq!(created["id"], 1);
    assert!((created["concrete_weight_kn_per_m"].as_f64().unwrap() - 18240.0).abs() < 0.1);
    assert!((created["uplift_force_kn_per_m"].as_f64().unwrap() - 4604.16).abs() < 0.2);
    assert!((created["net_hydrostatic_kn_per_m"].as_f64().unwrap() - 6278.40).abs() < 0.2);
    assert!((created["sliding_fs"].as_f64().unwrap() - 2.461).abs() < 0.005);
    assert!((created["overturning_fs"].as_f64().unwrap() - 2.207).abs() < 0.005);
    assert!((created["eccentricity_ratio"].as_f64().unwrap() - 0.0194).abs() < 0.001);
    assert!((created["toe_bearing_stress_kpa"].as_f64().unwrap() - 475.74).abs() < 0.5);
    assert_eq!(created["usace_compliant"], true);

    // Non-compliant slender dam without drainage
    let mut bad = gd_valid_payload();
    bad["name"] = json!("Slender-Unstable-Dam");
    bad["crest_width_m"] = json!(4.0);
    bad["base_width_m"] = json!(18.0);
    bad["headwater_depth_m"] = json!(38.0);
    bad["tailwater_depth_m"] = json!(0.0);
    bad["base_friction_angle_deg"] = json!(30.0);
    bad["base_cohesion_kpa"] = json!(0.0);
    bad["drainage_gallery_efficiency"] = json!(0.0);
    let (st2, nc) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(bad)).await;
    assert_eq!(st2, 201);
    // Full heel crack penetrates base when x_res <= 0 -> elevated full-headwater uplift & non-compliant
    assert!((nc["sliding_fs"].as_f64().unwrap() - 0.314).abs() < 0.005, "nc: {nc}");
    assert!((nc["overturning_fs"].as_f64().unwrap() - 0.827).abs() < 0.005, "nc: {nc}");
    assert_eq!(nc["toe_bearing_stress_kpa"], 0.0);
    assert_eq!(nc["usace_compliant"], false);

    // Category compliance flip: moderate cracked-base dam passes flood_pmf_extreme (FS_s>=1.3, FS_ot>=1.2, e/B<=0.25)
    // but fails high_hazard_concrete (FS_s>=2.0, FS_ot>=1.5, e/B<=1/6)
    let mut flip_pmf = gd_valid_payload();
    flip_pmf["name"] = json!("Flip-PMF-Cracked");
    flip_pmf["dam_category"] = json!("flood_pmf_extreme");
    flip_pmf["base_width_m"] = json!(26.0);
    flip_pmf["crest_width_m"] = json!(4.0);
    flip_pmf["headwater_depth_m"] = json!(36.0);
    flip_pmf["tailwater_depth_m"] = json!(0.0);
    flip_pmf["base_cohesion_kpa"] = json!(60.0);
    let (st_pmf, pmf_rec) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(flip_pmf.clone())).await;
    assert_eq!(st_pmf, 201);
    assert_eq!(pmf_rec["usace_compliant"], true, "PMF should pass: {pmf_rec}");
    flip_pmf["name"] = json!("Flip-HighHazard-Fail");
    flip_pmf["dam_category"] = json!("high_hazard_concrete");
    let (st_hh, hh_rec) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(flip_pmf)).await;
    assert_eq!(st_hh, 201);
    assert_eq!(hh_rec["usace_compliant"], false, "high_hazard_concrete should fail: {hh_rec}");

    // Remaining enum variants (rcc_gravity, overflow_spillway, flood_pmf_extreme)
    for cat in ["rcc_gravity", "overflow_spillway", "flood_pmf_extreme"] {
        let mut p = gd_valid_payload();
        p["name"] = json!(format!("Dam-{cat}"));
        p["dam_category"] = json!(cat);
        let (sc, _) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(p)).await;
        assert_eq!(sc, 201, "category {cat} should succeed");
    }

    // Viewer can list
    let (stl, listed) = send_json(&base, "GET", "/api/studio/hydro-geo/gravity-dams", &viewer, None).await;
    assert_eq!(stl, 200);
    assert_eq!(listed["count"], 7);

    // Locked item: Editor gets 409 CONFLICT, Admin deletes cleanly
    let mut locked_p = gd_valid_payload();
    locked_p["name"] = json!("Locked-Dam");
    locked_p["locked"] = json!(true);
    let (st_lk, lk_item) = send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(locked_p)).await;
    assert_eq!(st_lk, 201);
    let lk_id = lk_item["id"].as_u64().unwrap();
    let (st_del_ed, _) = send_json(&base, "DELETE", &format!("/api/studio/hydro-geo/gravity-dams/{lk_id}"), &editor, None).await;
    assert_eq!(st_del_ed, 409);
    let (st_del_adm, _) = send_json(&base, "DELETE", &format!("/api/studio/hydro-geo/gravity-dams/{lk_id}"), &admin, None).await;
    assert_eq!(st_del_adm, 200);

    // id == 0 -> 400, id == 9999 -> 404
    let (st_z, _) = send_json(&base, "DELETE", "/api/studio/hydro-geo/gravity-dams/0", &editor, None).await;
    assert_eq!(st_z, 400);
    let (st_nf, _) = send_json(&base, "DELETE", "/api/studio/hydro-geo/gravity-dams/9999", &editor, None).await;
    assert_eq!(st_nf, 404);

    // Undo / Redo restores deleted locked item
    let (st_u, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, 200);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/hydro-geo/gravity-dams", &viewer, None).await;
    assert_eq!(after_u["count"], 8);
    let (st_rd, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st_rd, 200);
    let (_, after_rd) = send_json(&base, "GET", "/api/studio/hydro-geo/gravity-dams", &viewer, None).await;
    assert_eq!(after_rd["count"], 7);
}

#[tokio::test]
async fn phase95_tunnel_lining_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st_v, _) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &viewer, Some(tb_valid_payload())).await;
    assert_eq!(st_v, 403);
    let (st_r, _) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &reviewer, Some(tb_valid_payload())).await;
    assert_eq!(st_r, 403);

    // Compliant metro_transit_tbm
    let (st, created) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(tb_valid_payload())).await;
    assert_eq!(st, 201, "created: {created}");
    assert!((created["hoop_thrust_kn_per_m"].as_f64().unwrap() - 1391.45).abs() < 0.2);
    assert!((created["ovalization_moment_knm_per_m"].as_f64().unwrap() - 72.09).abs() < 0.2);
    assert!((created["aci_axial_capacity_kn_per_m"].as_f64().unwrap() - 7735.0).abs() < 0.5);
    assert!((created["hoop_safety_factor"].as_f64().unwrap() - 5.559).abs() < 0.005);
    assert!((created["eccentricity_ratio"].as_f64().unwrap() - 0.1480).abs() < 0.002);
    assert!((created["radial_convergence_pct"].as_f64().unwrap() - 0.0918).abs() < 0.002);
    assert_eq!(created["ita_aci_compliant"], true);

    // Non-compliant deep soft-ground highway TBM
    let mut bad = tb_valid_payload();
    bad["name"] = json!("Highway-SoftGround-TBM");
    bad["tunnel_category"] = json!("highway_road_tbm");
    bad["internal_diameter_m"] = json!(10.0);
    bad["segment_thickness_m"] = json!(0.50);
    bad["overburden_depth_m"] = json!(40.0);
    bad["groundwater_head_m"] = json!(25.0);
    bad["soil_unit_weight_kn_m3"] = json!(22.0);
    bad["earth_pressure_k0"] = json!(0.55);
    bad["ground_modulus_mpa"] = json!(80.0);
    bad["concrete_fc_mpa"] = json!(55.0);
    let (st2, nc) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(bad)).await;
    assert_eq!(st2, 201);
    assert!((nc["hoop_thrust_kn_per_m"].as_f64().unwrap() - 3870.20).abs() < 0.5);
    assert!((nc["ovalization_moment_knm_per_m"].as_f64().unwrap() - 460.94).abs() < 0.5);
    assert!((nc["eccentricity_ratio"].as_f64().unwrap() - 0.2382).abs() < 0.002);
    assert!((nc["radial_convergence_pct"].as_f64().unwrap() - 0.3174).abs() < 0.005);
    assert_eq!(nc["ita_aci_compliant"], false);

    // Category compliance flip: e/t ~ 0.158 passes metro_transit_tbm (<= 0.1667) but fails water_conveyance_tbm (<= 0.15)
    let mut flip_tb = tb_valid_payload();
    flip_tb["name"] = json!("TB-Flip-Metro-OK");
    flip_tb["earth_pressure_k0"] = json!(0.62);
    let (_, tb_metro) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(flip_tb.clone())).await;
    assert_eq!(tb_metro["ita_aci_compliant"], true, "metro_transit_tbm should pass: {tb_metro}");
    flip_tb["name"] = json!("TB-Flip-Water-Fail");
    flip_tb["tunnel_category"] = json!("water_conveyance_tbm");
    let (_, tb_water) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(flip_tb)).await;
    assert_eq!(tb_water["ita_aci_compliant"], false, "water_conveyance_tbm should fail: {tb_water}");

    // Remaining enum variants (water_conveyance_tbm, utility_microtunnel)
    for cat in ["water_conveyance_tbm", "utility_microtunnel"] {
        let mut p = tb_valid_payload();
        p["name"] = json!(format!("TBM-{cat}"));
        p["tunnel_category"] = json!(cat);
        let (sc, _) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(p)).await;
        assert_eq!(sc, 201);
    }

    // Locked delete & id==0/9999 & Undo/Redo
    let mut lk = tb_valid_payload();
    lk["name"] = json!("Locked-TBM");
    lk["locked"] = json!(true);
    let (_, lk_item) = send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(lk)).await;
    let lk_id = lk_item["id"].as_u64().unwrap();
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/hydro-geo/tunnel-linings/{lk_id}"), &editor, None).await.0, 409);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/hydro-geo/tunnel-linings/{lk_id}"), &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/hydro-geo/tunnel-linings/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/hydro-geo/tunnel-linings/9999", &editor, None).await.0, 404);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/hydro-geo/tunnel-linings", &viewer, None).await.1["count"], 7);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/hydro-geo/tunnel-linings", &viewer, None).await.1["count"], 6);
}

#[tokio::test]
async fn phase95_hydro_penstock_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &viewer, Some(hp_valid_payload())).await.0, 403);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &reviewer, Some(hp_valid_payload())).await.0, 403);

    // Compliant Francis slow-closure penstock
    let (st, created) = send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(hp_valid_payload())).await;
    assert_eq!(st, 201, "created: {created}");
    assert!((created["flow_velocity_ms"].as_f64().unwrap() - 4.352).abs() < 0.005);
    assert!((created["friction_head_loss_m"].as_f64().unwrap() - 1.657).abs() < 0.01);
    assert!((created["net_head_m"].as_f64().unwrap() - 178.34).abs() < 0.05);
    assert!((created["electrical_power_mw"].as_f64().unwrap() - 54.63).abs() < 0.05);
    assert!((created["wave_celerity_ms"].as_f64().unwrap() - 939.98).abs() < 0.5);
    assert!((created["joukowsky_surge_head_m"].as_f64().unwrap() - 44.38).abs() < 0.1);
    assert!((created["max_transient_head_m"].as_f64().unwrap() - 224.38).abs() < 0.1);
    assert!((created["hoop_stress_mpa"].as_f64().unwrap() - 146.69).abs() < 0.2);
    assert!((created["hoop_stress_dc_ratio"].as_f64().unwrap() - 0.6887).abs() < 0.002);
    assert_eq!(created["asce79_compliant"], true);

    // Rapid valve closure (Tc = 1.0 s <= T_crit = 1.277 s -> full Joukowsky surge -> fails D/C)
    let mut rapid = hp_valid_payload();
    rapid["name"] = json!("Rapid-Closure-Surge");
    rapid["valve_closure_time_s"] = json!(1.0);
    let (st2, r_item) = send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(rapid)).await;
    assert_eq!(st2, 201);
    assert!((r_item["joukowsky_surge_head_m"].as_f64().unwrap() - 417.13).abs() < 0.5);
    assert!((r_item["hoop_stress_dc_ratio"].as_f64().unwrap() - 1.8328).abs() < 0.005);
    assert_eq!(r_item["asce79_compliant"], false);

    // Pumped storage stricter 0.55*fy limit flips compliance vs francis_reaction (0.60*fy)
    let mut ps_flip = hp_valid_payload();
    ps_flip["name"] = json!("HP-Flip-Francis-OK");
    ps_flip["wall_thickness_mm"] = json!(17.5);
    let (_, fr_ok) = send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(ps_flip.clone())).await;
    assert_eq!(fr_ok["asce79_compliant"], true, "francis should pass at t=17.5mm: {fr_ok}");
    ps_flip["name"] = json!("HP-Flip-Pumped-Fail");
    ps_flip["turbine_type"] = json!("pumped_storage_reversible");
    let (_, ps_fail) = send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(ps_flip)).await;
    assert_eq!(ps_fail["asce79_compliant"], false, "pumped_storage_reversible should fail at t=17.5mm: {ps_fail}");

    for tt in ["pelton_impulse", "kaplan_propeller"] {
        let mut p = hp_valid_payload();
        p["name"] = json!(format!("Hydro-{tt}"));
        p["turbine_type"] = json!(tt);
        assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(p)).await.0, 201);
    }

    // Locked delete & id==0/9999 & Undo/Redo
    let mut lk = hp_valid_payload();
    lk["name"] = json!("Locked-Penstock");
    lk["locked"] = json!(true);
    let (_, lk_item) = send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(lk)).await;
    let lk_id = lk_item["id"].as_u64().unwrap();
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/hydro-geo/hydro-penstocks/{lk_id}"), &editor, None).await.0, 409);
    assert_eq!(send_json(&base, "DELETE", &format!("/api/studio/hydro-geo/hydro-penstocks/{lk_id}"), &admin, None).await.0, 200);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/hydro-geo/hydro-penstocks/0", &editor, None).await.0, 400);
    assert_eq!(send_json(&base, "DELETE", "/api/studio/hydro-geo/hydro-penstocks/9999", &editor, None).await.0, 404);

    assert_eq!(send_json(&base, "POST", "/api/studio/undo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/hydro-geo/hydro-penstocks", &viewer, None).await.1["count"], 7);
    assert_eq!(send_json(&base, "POST", "/api/studio/redo", &editor, None).await.0, 200);
    assert_eq!(send_json(&base, "GET", "/api/studio/hydro-geo/hydro-penstocks", &viewer, None).await.1["count"], 6);
}

#[tokio::test]
async fn phase95_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    // 120-char name accepted, 121-char & control char rejected
    let mut ok120 = gd_valid_payload();
    ok120["name"] = json!("A".repeat(120));
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(ok120)).await.0, 201);
    let mut bad121 = gd_valid_payload();
    bad121["name"] = json!("A".repeat(121));
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(bad121)).await.0, 400);
    let mut bad_ctrl = gd_valid_payload();
    bad_ctrl["name"] = json!("Dam\x07Bell");
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(bad_ctrl)).await.0, 400);

    // Whitespace-only names rejected across all 3 tools
    for (path, mut payload) in [
        ("/api/studio/hydro-geo/gravity-dams", gd_valid_payload()),
        ("/api/studio/hydro-geo/tunnel-linings", tb_valid_payload()),
        ("/api/studio/hydro-geo/hydro-penstocks", hp_valid_payload()),
    ] {
        payload["name"] = json!("   \t  ");
        assert_eq!(send_json(&base, "POST", path, &editor, Some(payload)).await.0, 400, "whitespace name should fail on {path}");
    }

    // Numeric lower/upper bounds on GD & TB
    let mut gd_lo = gd_valid_payload();
    gd_lo["dam_height_m"] = json!(1.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_lo)).await.0, 400);
    let mut gd_hi = gd_valid_payload();
    gd_hi["drainage_gallery_efficiency"] = json!(0.95);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_hi)).await.0, 400);
    let mut tb_lo = tb_valid_payload();
    tb_lo["earth_pressure_k0"] = json!(0.10);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(tb_lo)).await.0, 400);
    let mut tb_hi = tb_valid_payload();
    tb_hi["concrete_fc_mpa"] = json!(120.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(tb_hi)).await.0, 400);

    // Invalid enums, cross-field invariants, numeric bounds, unknown fields
    let mut gd_bad_enum = gd_valid_payload();
    gd_bad_enum["dam_category"] = json!("arch_dam");
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_bad_enum)).await.0, 400);
    let mut gd_hw_gt_h = gd_valid_payload();
    gd_hw_gt_h["headwater_depth_m"] = json!(45.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_hw_gt_h)).await.0, 400);
    let mut gd_ht_gt_hw = gd_valid_payload();
    gd_ht_gt_hw["tailwater_depth_m"] = json!(37.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_ht_gt_hw)).await.0, 400);
    let mut gd_b_lt_bc = gd_valid_payload();
    gd_b_lt_bc["base_width_m"] = json!(5.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_b_lt_bc)).await.0, 400);
    let mut gd_unk = gd_valid_payload();
    gd_unk["extra_field"] = json!(true);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/gravity-dams", &editor, Some(gd_unk)).await.0, 422);

    let mut tb_bad_enum = tb_valid_payload();
    tb_bad_enum["tunnel_category"] = json!("drill_blast");
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(tb_bad_enum)).await.0, 400);
    let mut tb_hw_gt_h = tb_valid_payload();
    tb_hw_gt_h["groundwater_head_m"] = json!(30.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(tb_hw_gt_h)).await.0, 400);
    let mut tb_unk = tb_valid_payload();
    tb_unk["unknown_k"] = json!(1);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/tunnel-linings", &editor, Some(tb_unk)).await.0, 422);

    let mut hp_bad_enum = hp_valid_payload();
    hp_bad_enum["turbine_type"] = json!("tesla_turbine");
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(hp_bad_enum)).await.0, 400);
    let mut hp_bad_eff = hp_valid_payload();
    hp_bad_eff["turbine_efficiency"] = json!(1.05);
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(hp_bad_eff)).await.0, 400);
    let mut hp_unk = hp_valid_payload();
    hp_unk["bogus"] = json!("x");
    assert_eq!(send_json(&base, "POST", "/api/studio/hydro-geo/hydro-penstocks", &editor, Some(hp_unk)).await.0, 422);
}

#[tokio::test]
async fn phase95_mcp_dispatch_288_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st_list, list_resp) = mcp_call(&base, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_list, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 384, "expected 303 MCP tools, got {}", tools.len());
    for tool_name in ["revcraft_manage_gravity_dam", "revcraft_manage_tunnel_boring_lining", "revcraft_manage_hydro_penstock_turbine"] {
        assert!(tools.iter().any(|t| t["name"] == tool_name), "missing MCP tool {tool_name}");
    }

    // Exercise all 3 MCP tools: RBAC denial text, create, list, id==0, id==9999, unknown field, locked conflict + Admin OK
    let cases = [
        ("revcraft_manage_gravity_dam", gd_valid_payload()),
        ("revcraft_manage_tunnel_boring_lining", tb_valid_payload()),
        ("revcraft_manage_hydro_penstock_turbine", hp_valid_payload()),
    ];
    for (idx, (tool, payload)) in cases.iter().enumerate() {
        let base_id = (idx as u64 + 1) * 100;
        let mut create_args = payload.clone();
        create_args["action"] = json!("create");

        // Viewer & Reviewer denied with role-denial text
        let (_, v_err) = mcp_call(&base, &viewer, base_id + 1, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        let v_txt = v_err.to_string();
        assert!(v_txt.contains("requires") || v_txt.contains("Forbidden") || v_txt.contains("cannot"), "viewer err: {v_txt}");
        let (_, r_err) = mcp_call(&base, &reviewer, base_id + 2, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        let r_txt = r_err.to_string();
        assert!(r_txt.contains("requires") || r_txt.contains("Forbidden") || r_txt.contains("cannot"), "reviewer err: {r_txt}");

        // Editor creates
        let (st_c, c_resp) = mcp_call(&base, &editor, base_id + 3, "tools/call", json!({"name": tool, "arguments": create_args})).await;
        assert_eq!(st_c, 200);
        assert!(c_resp["error"].is_null(), "create err: {c_resp}");

        // Viewer lists (readonly subaction)
        let (st_l, l_resp) =
            mcp_call(&base, &viewer, base_id + 4, "tools/call", json!({"name": tool, "arguments": {"action": "list"}})).await;
        assert_eq!(st_l, 200);
        assert_eq!(l_resp["result"]["structuredContent"]["count"], 1);

        // MCP unknown field rejected on create, list & delete
        let mut unk_create = create_args.clone();
        unk_create["extra"] = json!(1);
        let (_, unk_c) = mcp_call(&base, &editor, base_id + 12, "tools/call", json!({"name": tool, "arguments": unk_create})).await;
        assert!(!unk_c["error"].is_null() || unk_c["result"]["isError"] == true, "expected error on create unknown field: {unk_c}");
        let (_, unk_l) =
            mcp_call(&base, &viewer, base_id + 5, "tools/call", json!({"name": tool, "arguments": {"action": "list", "extra": 1}})).await;
        assert!(!unk_l["error"].is_null() || unk_l["result"]["isError"] == true, "expected error on list unknown field: {unk_l}");
        let (_, unk_d) = mcp_call(
            &base,
            &editor,
            base_id + 6,
            "tools/call",
            json!({"name": tool, "arguments": {"action": "delete", "id": 1, "extra": 1}}),
        )
        .await;
        assert!(!unk_d["error"].is_null() || unk_d["result"]["isError"] == true, "expected error on delete unknown field: {unk_d}");

        // MCP id==0 and id==9999
        let (_, z_resp) =
            mcp_call(&base, &editor, base_id + 7, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": 0}})).await;
        assert!(z_resp.to_string().contains("id must be >= 1"), "expected id>=1 msg: {z_resp}");
        let (_, nf_resp) =
            mcp_call(&base, &editor, base_id + 8, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": 9999}})).await;
        assert!(nf_resp.to_string().contains("not found"), "expected not found msg: {nf_resp}");

        // MCP locked create -> Editor delete conflict ("is locked"), Admin delete OK
        let mut lk_args = create_args.clone();
        lk_args["name"] = json!(format!("Locked-MCP-{idx}"));
        lk_args["locked"] = json!(true);
        let (_, lk_c) = mcp_call(&base, &editor, base_id + 9, "tools/call", json!({"name": tool, "arguments": lk_args})).await;
        let lk_id = lk_c["result"]["structuredContent"]["id"].as_u64().expect("lk id");
        let (_, lk_ed) =
            mcp_call(&base, &editor, base_id + 10, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": lk_id}}))
                .await;
        assert!(lk_ed.to_string().contains("is locked"), "expected locked msg: {lk_ed}");
        let (_, lk_adm) =
            mcp_call(&base, &admin, base_id + 11, "tools/call", json!({"name": tool, "arguments": {"action": "delete", "id": lk_id}}))
                .await;
        assert!(lk_adm["error"].is_null() && lk_adm["result"]["isError"] != true, "admin delete failed: {lk_adm}");
    }

    // Scene reset clears all 3 Phase 95 collections
    let (st_rst, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await;
    assert_eq!(st_rst, 200);
    for path in ["/api/studio/hydro-geo/gravity-dams", "/api/studio/hydro-geo/tunnel-linings", "/api/studio/hydro-geo/hydro-penstocks"] {
        let (_, r) = send_json(&base, "GET", path, &viewer, None).await;
        assert_eq!(r["count"], 0, "expected 0 after reset for {path}");
    }
}

#[tokio::test]
async fn phase95_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (path, payload) in [
        ("/api/studio/hydro-geo/gravity-dams", gd_valid_payload()),
        ("/api/studio/hydro-geo/tunnel-linings", tb_valid_payload()),
        ("/api/studio/hydro-geo/hydro-penstocks", hp_valid_payload()),
    ] {
        for i in 0..512 {
            let mut p = payload.clone();
            p["name"] = json!(format!("Cap-{i}"));
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, 201, "failed at {path} #{i}");
        }
        let mut over = payload.clone();
        over["name"] = json!("Cap-512-Overflow");
        let (st_over, body_over) = send_json(&base, "POST", path, &editor, Some(over)).await;
        assert_eq!(st_over, 400);
        assert!(body_over.to_string().contains("cap (512)"), "expected cap (512) for {path}: {body_over}");
    }

    // Strict CSP HTML & JS contract
    let (st_h, html) = send_text(&base, "/", &viewer).await;
    assert_eq!(st_h, 200);
    for id in ["btn-hydro-geo-tools", "hydro-geo-tools-modal", "btn-hydro-geo-close", "hydro-geo-form-err"] {
        assert!(html.contains(id), "missing HTML id {id}");
    }
    assert!(!html.contains("onclick="), "inline onclick forbidden");

    let (st_j, js) = send_text(&base, "/app.js", &viewer).await;
    assert_eq!(st_j, 200);
    for sink in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "new Function"] {
        assert!(!js.contains(sink), "forbidden CSP sink {sink} in studio_app.js");
    }
    assert!(js.contains("/api/studio/hydro-geo/gravity-dams"), "missing GD route in studio_app.js");
    assert!(js.contains("/api/studio/hydro-geo/tunnel-linings"), "missing TB route in studio_app.js");
    assert!(js.contains("/api/studio/hydro-geo/hydro-penstocks"), "missing HP route in studio_app.js");
}
