//! Phase 94 TDD: Highway, Interchange, Bridges & IFC 4.3 Alignment Infrastructure Suite (282 -> 285 MCP tools).
//! - HA  #283: `revcraft_manage_highway_alignment` (`/api/studio/highway-infra/alignments`)
//! - BG  #284: `revcraft_manage_bridge_girder_deck` (`/api/studio/highway-infra/bridge-girders`)
//! - PVM #285: `revcraft_manage_pavement_subgrade` (`/api/studio/highway-infra/pavements`)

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase94.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase94-highway-bridges-tdd-secret-32b!".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor = auth.issue_jwt("highway-eng", 3600, now, None).expect("editor");
    let reviewer = auth.issue_jwt("highway-rev", 3600, now, None).expect("reviewer");
    let viewer = auth.issue_jwt("highway-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "highway-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "highway-rev", Role::Reviewer, now)
        .expect("set reviewer");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "highway-viewer", Role::Viewer, now)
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

fn ha_valid_payload() -> Value {
    json!({
        "name": "I-95-Interchange-Curve-1",
        "facility_class": "freeway_interstate",
        "design_speed_kmh": 110.0,
        "curve_radius_m": 650.0,
        "superelevation_pct": 6.0,
        "side_friction_factor": 0.11,
        "spiral_length_m": 100.0,
        "grade_in_pct": 2.0,
        "grade_out_pct": -2.0,
        "vertical_curve_length_m": 400.0,
        "perception_reaction_s": 2.5,
        "deceleration_ms2": 3.4,
        "locked": false
    })
}

fn bg_valid_payload() -> Value {
    json!({
        "name": "Span-1-AASHTO-Type-VI",
        "girder_type": "prestressed_i_girder",
        "span_length_m": 30.0,
        "girder_spacing_m": 2.6,
        "dc_dead_load_kn_m": 35.0,
        "dw_wearing_load_kn_m": 6.0,
        "ll_distribution_factor": 0.72,
        "nominal_moment_capacity_knm": 11000.0,
        "composite_ei_knm2": 5500000.0,
        "locked": false
    })
}

fn pvm_valid_payload() -> Value {
    json!({
        "name": "Mainline-NB-Section-A",
        "pavement_class": "interstate_heavy",
        "initial_daily_esals": 2000.0,
        "annual_growth_rate_pct": 3.0,
        "design_life_years": 20,
        "subgrade_cbr_pct": 8.0,
        "hma_surface_in": 6.0,
        "base_course_in": 12.0,
        "subbase_in": 12.0,
        "drainage_coeff": 1.0,
        "locked": false
    })
}

#[tokio::test]
async fn phase94_highway_alignment_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/highway-infra/alignments", &viewer, None).await;
    assert_eq!(st, 200);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    // Viewer & Reviewer denied POST
    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(&base, "POST", "/api/studio/highway-infra/alignments", tok, Some(ha_valid_payload())).await;
        assert_eq!(st, 403);
    }

    // Editor creates compliant freeway_interstate crest alignment
    let (st, created) = send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(ha_valid_payload())).await;
    assert_eq!(st, 201, "create HA failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["facility_class"], "freeway_interstate");
    assert_eq!(item["vertical_curve_type"], "crest");
    // R_min = 110^2 / (127 * (0.06 + 0.11)) = 12100 / 21.59 = 560.445 m
    assert!((item["min_curve_radius_m"].as_f64().expect("rmin") - 560.44).abs() < 0.5);
    // A = sqrt(650 * 100) = 254.951 m
    assert!((item["clothoid_parameter_a_m"].as_f64().expect("a") - 254.95).abs() < 0.2);
    // L_s_min = (110/3.6)^3 / (650 * 0.6) = 73.15 m
    assert!((item["min_spiral_length_m"].as_f64().expect("lsmin") - 73.15).abs() < 0.5);
    // SSD = 0.278*110*2.5 + 110^2 / (254*(3.4/9.81 - 0.02)) = 76.45 + 145.87 = 222.32 m
    assert!((item["stopping_sight_distance_m"].as_f64().expect("ssd") - 222.32).abs() < 1.0);
    // Crest: A_v = 4.0%, K_prov = 400 / 4 = 100.0, K_min = 222.32^2 / 658 = 75.11
    assert!((item["k_provided"].as_f64().expect("kprov") - 100.0).abs() < 0.1);
    assert!((item["k_min_required"].as_f64().expect("kmin") - 75.11).abs() < 1.0);
    assert_eq!(item["aashto_compliant"], true);

    // Admin creates compliant sag vertical curve on arterial_highway
    let mut sag_payload = ha_valid_payload();
    sag_payload["name"] = json!("Arterial-Sag-1");
    sag_payload["facility_class"] = json!("arterial_highway");
    sag_payload["grade_in_pct"] = json!(-3.0);
    sag_payload["grade_out_pct"] = json!(2.0);
    sag_payload["vertical_curve_length_m"] = json!(350.0);
    let (st, sag_ok) = send_json(&base, "POST", "/api/studio/highway-infra/alignments", &admin, Some(sag_payload)).await;
    assert_eq!(st, 201, "admin HA failed: {sag_ok}");
    assert_eq!(sag_ok["item"]["vertical_curve_type"], "sag");
    assert_eq!(sag_ok["item"]["aashto_compliant"], true);
    // Sag SSD = 0.278*110*2.5 + 110^2 / (254*(3.4/9.81 - 0.03)) = 226.92 m, K_min = 226.92^2 / (120 + 3.5*226.92) = 56.33
    assert!((sag_ok["item"]["stopping_sight_distance_m"].as_f64().expect("sag_ssd") - 226.92).abs() < 0.05);
    assert!((sag_ok["item"]["k_min_required"].as_f64().expect("sag_kmin") - 56.33).abs() < 0.05);
    assert!((sag_ok["item"]["k_provided"].as_f64().expect("sag_kprov") - 70.0).abs() < 0.1);

    // Remaining enum variant: interchange_ramp (e_max = 8.0%, max_grade = 6.0%)
    let mut ramp = ha_valid_payload();
    ramp["name"] = json!("Interchange-Loop-Ramp-A");
    ramp["facility_class"] = json!("interchange_ramp");
    ramp["superelevation_pct"] = json!(7.5);
    let (st, ramp_ok) = send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(ramp)).await;
    assert_eq!(st, 201, "interchange_ramp HA failed: {ramp_ok}");
    assert_eq!(ramp_ok["item"]["facility_class"], "interchange_ramp");
    assert_eq!(ramp_ok["item"]["aashto_compliant"], true);

    // Category-threshold discrimination: collector_road has e_max = 6.0%, so e = 7.0% fails compliance
    let mut col_fail = ha_valid_payload();
    col_fail["name"] = json!("Collector-Over-Super");
    col_fail["facility_class"] = json!("collector_road");
    col_fail["superelevation_pct"] = json!(7.0);
    let (st, col_nc) = send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(col_fail)).await;
    assert_eq!(st, 201);
    assert_eq!(col_nc["item"]["aashto_compliant"], false);

    // Undo/Redo after POST
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/highway-infra/alignments", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 3);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/highway-infra/alignments", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 4);

    // Locked item: Viewer/Reviewer 403, Editor 409, Admin 200
    let mut locked = ha_valid_payload();
    locked["name"] = json!("HA-Locked");
    locked["locked"] = json!(true);
    let (st, l_resp) = send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(locked)).await;
    assert_eq!(st, 201);
    let lid = l_resp["item"]["id"].as_u64().expect("lid");
    for (tok, expected) in [(&viewer, 403), (&reviewer, 403), (&editor, 409)] {
        let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/highway-infra/alignments/{lid}"), tok, None).await;
        assert_eq!(st, expected);
    }
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/highway-infra/alignments/{lid}"), &admin, None).await;
    assert_eq!(st, 200);

    // id == 0 -> 400, missing -> 404, DELETE id == 1 -> 200 + Undo/Redo restore
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/alignments/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/alignments/9999", &editor, None).await;
    assert_eq!(st, 404);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/alignments/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, restored) = send_json(&base, "GET", "/api/studio/highway-infra/alignments", &viewer, None).await;
    assert!(restored["items"].as_array().expect("items").iter().any(|x| x["id"] == 1));
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/highway-infra/alignments", &viewer, None).await;
    assert!(!redeleted["items"].as_array().expect("items").iter().any(|x| x["id"] == 1));
}

#[tokio::test]
async fn phase94_bridge_girder_deck_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/highway-infra/bridge-girders", &viewer, None).await;
    assert_eq!(st, 200);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", tok, Some(bg_valid_payload())).await;
        assert_eq!(st, 403);
    }

    // Editor creates compliant prestressed_i_girder
    let (st, created) = send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(bg_valid_payload())).await;
    assert_eq!(st, 201, "create BG failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["girder_type"], "prestressed_i_girder");
    // M_DC = 35*900/8 = 3937.5, M_DW = 6*900/8 = 675.0
    assert!((item["dead_moment_dc_knm"].as_f64().expect("mdc") - 3937.5).abs() < 0.5);
    assert!((item["wearing_moment_dw_knm"].as_f64().expect("mdw") - 675.0).abs() < 0.5);
    // M_LL+IM = 2722.35 kNm, M_u = 10698.49 kNm
    assert!((item["live_moment_ll_im_knm"].as_f64().expect("mll") - 2722.35).abs() < 0.05);
    assert!((item["factored_moment_mu_knm"].as_f64().expect("mu") - 10698.49).abs() < 0.05);
    // phi_f = 1.00 -> phi_Mn = 11000.00, DC = 10698.49 / 11000 = 0.9726
    assert!((item["flexural_phi_mn_knm"].as_f64().expect("phimn") - 11000.0).abs() < 0.05);
    assert!((item["flexural_dc_ratio"].as_f64().expect("dc") - 0.9726).abs() < 0.001);
    // Exact 3-axle HL-93 superposition: delta_LL = 29.86 mm <= L/800 = 37.50 mm
    assert!((item["live_deflection_mm"].as_f64().expect("defl") - 29.86).abs() < 0.05);
    assert!((item["allowable_deflection_mm"].as_f64().expect("allow") - 37.5).abs() < 0.05);
    assert_eq!(item["lrfd_compliant"], true);

    // Category-threshold discrimination: concrete_box_girder (phi_f = 0.90) -> phi_Mn = 9900, DC = 1.0807 > 1.0
    let mut box_fail = bg_valid_payload();
    box_fail["name"] = json!("Box-Girder-Phi090");
    box_fail["girder_type"] = json!("concrete_box_girder");
    let (st, box_nc) = send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &admin, Some(box_fail)).await;
    assert_eq!(st, 201);
    assert!((box_nc["item"]["flexural_phi_mn_knm"].as_f64().expect("phimn_box") - 9900.0).abs() < 0.05);
    assert!((box_nc["item"]["flexural_dc_ratio"].as_f64().expect("dc_box") - 1.0807).abs() < 0.001);
    assert_eq!(box_nc["item"]["lrfd_compliant"], false);

    // pedestrian_truss uses stricter L/1000 = 30.0 mm allowable deflection; EI=4.5e6 -> delta_LL = 36.49 mm
    let mut ped = bg_valid_payload();
    ped["name"] = json!("Ped-Truss-L1000");
    ped["girder_type"] = json!("pedestrian_truss");
    ped["nominal_moment_capacity_knm"] = json!(15000.0);
    ped["composite_ei_knm2"] = json!(4500000.0);
    let (st, ped_nc) = send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(ped)).await;
    assert_eq!(st, 201);
    assert!((ped_nc["item"]["flexural_phi_mn_knm"].as_f64().expect("phimn_ped") - 13500.0).abs() < 0.05);
    assert!((ped_nc["item"]["live_deflection_mm"].as_f64().expect("ped_defl") - 36.49).abs() < 0.05);
    assert!((ped_nc["item"]["allowable_deflection_mm"].as_f64().expect("ped_allow") - 30.0).abs() < 0.05);
    assert_eq!(ped_nc["item"]["lrfd_compliant"], false);

    // Remaining enum variant: steel_plate_girder with short span L = 8.0 m (side axles off-span -> middle 145 kN only)
    let mut spg = bg_valid_payload();
    spg["name"] = json!("Steel-Plate-ShortSpan-8m");
    spg["girder_type"] = json!("steel_plate_girder");
    spg["span_length_m"] = json!(8.0);
    let (st, spg_ok) = send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(spg)).await;
    assert_eq!(st, 201, "steel_plate_girder failed: {spg_ok}");
    assert_eq!(spg_ok["item"]["girder_type"], "steel_plate_girder");
    assert!((spg_ok["item"]["live_moment_ll_im_knm"].as_f64().expect("spg_mll") - 414.08).abs() < 0.05);
    assert!((spg_ok["item"]["live_deflection_mm"].as_f64().expect("spg_defl") - 0.27).abs() < 0.02);
    assert_eq!(spg_ok["item"]["lrfd_compliant"], true);

    // Undo/Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/highway-infra/bridge-girders", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 3);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/highway-infra/bridge-girders", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 4);

    // Locked delete guard + id==0/9999 + DELETE Undo/Redo
    let mut locked = bg_valid_payload();
    locked["name"] = json!("BG-Locked");
    locked["locked"] = json!(true);
    let (st, l_resp) = send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(locked)).await;
    assert_eq!(st, 201);
    let lid = l_resp["item"]["id"].as_u64().expect("lid");
    for (tok, expected) in [(&viewer, 403), (&reviewer, 403), (&editor, 409)] {
        let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/highway-infra/bridge-girders/{lid}"), tok, None).await;
        assert_eq!(st, expected);
    }
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/highway-infra/bridge-girders/{lid}"), &admin, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/bridge-girders/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/bridge-girders/9999", &editor, None).await;
    assert_eq!(st, 404);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/bridge-girders/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, restored) = send_json(&base, "GET", "/api/studio/highway-infra/bridge-girders", &viewer, None).await;
    assert!(restored["items"].as_array().expect("items").iter().any(|x| x["id"] == 1));
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/highway-infra/bridge-girders", &viewer, None).await;
    assert!(!redeleted["items"].as_array().expect("items").iter().any(|x| x["id"] == 1));
}

#[tokio::test]
async fn phase94_pavement_subgrade_crud_physics_undo_redo_rbac_and_lock() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list0) = send_json(&base, "GET", "/api/studio/highway-infra/pavements", &viewer, None).await;
    assert_eq!(st, 200);
    assert_eq!(list0["items"].as_array().expect("items").len(), 0);

    for tok in [&viewer, &reviewer] {
        let (st, _) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", tok, Some(pvm_valid_payload())).await;
        assert_eq!(st, 403);
    }

    // Editor creates compliant interstate_heavy pavement
    let (st, created) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(pvm_valid_payload())).await;
    assert_eq!(st, 201, "create PVM failed: {created}");
    let item = &created["item"];
    assert_eq!(item["id"], 1);
    assert_eq!(item["pavement_class"], "interstate_heavy");
    // W18 = 365 * 2000 * ((1.03^20 - 1)/0.03) = 19,615,373
    assert!((item["design_esals_w18"].as_f64().expect("w18") - 19_615_373.0).abs() < 2000.0);
    // MR = 2555 * 8^0.64 = 9668.7 psi
    assert!((item["subgrade_mr_psi"].as_f64().expect("mr") - 9668.7).abs() < 20.0);
    // SN_prov = 0.44*6 + 0.14*12*1 + 0.11*12*1 = 5.64; hand-verified SN_req = 5.292, util = 0.9384
    assert!((item["sn_provided"].as_f64().expect("sn_prov") - 5.64).abs() < 0.01);
    let sn_req_interstate = item["sn_required"].as_f64().expect("sn_req");
    assert!((sn_req_interstate - 5.292).abs() < 0.01);
    assert!((item["sn_utilization_ratio"].as_f64().expect("sn_util") - 0.9384).abs() < 0.002);
    assert!((item["min_hma_surface_in"].as_f64().expect("min_hma") - 4.0).abs() < 0.01);
    assert_eq!(item["aashto_pavement_compliant"], true);

    // Category-threshold discrimination: local_industrial (R=80%, dPSI=2.2) -> hand-verified SN_req = 4.393
    let mut loc = pvm_valid_payload();
    loc["name"] = json!("Industrial-Access-Rd");
    loc["pavement_class"] = json!("local_industrial");
    let (st, loc_ok) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", &admin, Some(loc)).await;
    assert_eq!(st, 201);
    let sn_req_local = loc_ok["item"]["sn_required"].as_f64().expect("sn_req_loc");
    assert!((sn_req_local - 4.393).abs() < 0.01);
    assert_eq!(loc_ok["item"]["aashto_pavement_compliant"], true);

    // Remaining enum variants: primary_arterial (0% growth) & urban_collector
    let mut pa = pvm_valid_payload();
    pa["name"] = json!("Primary-Arterial-ZeroGrowth");
    pa["pavement_class"] = json!("primary_arterial");
    pa["annual_growth_rate_pct"] = json!(0.0);
    let (st, pa_ok) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(pa)).await;
    assert_eq!(st, 201, "primary_arterial failed: {pa_ok}");
    assert_eq!(pa_ok["item"]["pavement_class"], "primary_arterial");
    assert!((pa_ok["item"]["design_esals_w18"].as_f64().expect("pa_w18") - 14_600_000.0).abs() < 1.0);

    let mut uc = pvm_valid_payload();
    uc["name"] = json!("Urban-Collector-A");
    uc["pavement_class"] = json!("urban_collector");
    uc["initial_daily_esals"] = json!(100.0);
    uc["annual_growth_rate_pct"] = json!(0.0);
    let (st, uc_ok) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(uc)).await;
    assert_eq!(st, 201, "urban_collector failed: {uc_ok}");
    assert_eq!(uc_ok["item"]["pavement_class"], "urban_collector");
    assert!((uc_ok["item"]["min_hma_surface_in"].as_f64().expect("uc_min_hma") - 3.0).abs() < 0.01);

    // Non-compliant thin HMA surface
    let mut thin = pvm_valid_payload();
    thin["name"] = json!("Thin-HMA-Fail");
    thin["hma_surface_in"] = json!(2.5);
    let (st, thin_nc) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(thin)).await;
    assert_eq!(st, 201);
    assert_eq!(thin_nc["item"]["aashto_pavement_compliant"], false);

    // Undo/Redo
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, after_u) = send_json(&base, "GET", "/api/studio/highway-infra/pavements", &viewer, None).await;
    assert_eq!(after_u["items"].as_array().expect("items").len(), 4);
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, after_r) = send_json(&base, "GET", "/api/studio/highway-infra/pavements", &viewer, None).await;
    assert_eq!(after_r["items"].as_array().expect("items").len(), 5);

    // Locked delete guard + id==0/9999 + DELETE Undo/Redo
    let mut locked = pvm_valid_payload();
    locked["name"] = json!("PVM-Locked");
    locked["locked"] = json!(true);
    let (st, l_resp) = send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(locked)).await;
    assert_eq!(st, 201);
    let lid = l_resp["item"]["id"].as_u64().expect("lid");
    for (tok, expected) in [(&viewer, 403), (&reviewer, 403), (&editor, 409)] {
        let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/highway-infra/pavements/{lid}"), tok, None).await;
        assert_eq!(st, expected);
    }
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/highway-infra/pavements/{lid}"), &admin, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/pavements/0", &editor, None).await;
    assert_eq!(st, 400);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/pavements/9999", &editor, None).await;
    assert_eq!(st, 404);
    let (st, _) = send_json(&base, "DELETE", "/api/studio/highway-infra/pavements/1", &editor, None).await;
    assert_eq!(st, 200);
    let (st, _) = send_json(&base, "POST", "/api/studio/undo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, restored) = send_json(&base, "GET", "/api/studio/highway-infra/pavements", &viewer, None).await;
    assert!(restored["items"].as_array().expect("items").iter().any(|x| x["id"] == 1));
    let (st, _) = send_json(&base, "POST", "/api/studio/redo", &editor, None).await;
    assert_eq!(st, 200);
    let (_, redeleted) = send_json(&base, "GET", "/api/studio/highway-infra/pavements", &viewer, None).await;
    assert!(!redeleted["items"].as_array().expect("items").iter().any(|x| x["id"] == 1));
}

#[tokio::test]
async fn phase94_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    // Unknown fields -> 422 on all 3
    for (path, mut payload) in [
        ("/api/studio/highway-infra/alignments", ha_valid_payload()),
        ("/api/studio/highway-infra/bridge-girders", bg_valid_payload()),
        ("/api/studio/highway-infra/pavements", pvm_valid_payload()),
    ] {
        payload["bogus_field"] = json!(123);
        let (st, _) = send_json(&base, "POST", path, &editor, Some(payload)).await;
        assert_eq!(st, 422, "expected 422 for unknown field on {path}");
    }

    // Invalid enums -> 400
    let mut bad_ha = ha_valid_payload();
    bad_ha["facility_class"] = json!("autobahn_unlimited");
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(bad_ha)).await.0, 400);

    let mut bad_bg = bg_valid_payload();
    bad_bg["girder_type"] = json!("bamboo_arch");
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(bad_bg)).await.0, 400);

    let mut bad_pvm = pvm_valid_payload();
    bad_pvm["pavement_class"] = json!("cobblestone_alley");
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(bad_pvm)).await.0, 400);

    // Out-of-range numeric & integer bounds -> 400
    let mut bad_v = ha_valid_payload();
    bad_v["design_speed_kmh"] = json!(200.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(bad_v)).await.0, 400);

    let mut bad_span = bg_valid_payload();
    bad_span["span_length_m"] = json!(5.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(bad_span)).await.0, 400);

    let mut bad_life_low = pvm_valid_payload();
    bad_life_low["design_life_years"] = json!(4);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(bad_life_low)).await.0, 400);

    let mut bad_life_hi = pvm_valid_payload();
    bad_life_hi["design_life_years"] = json!(55);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(bad_life_hi)).await.0, 400);

    // Empty, control-char, exact-120 (201), and 121-char names (400)
    let mut empty_name = ha_valid_payload();
    empty_name["name"] = json!("   ");
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(empty_name)).await.0, 400);

    let mut ctrl_name = bg_valid_payload();
    ctrl_name["name"] = json!("Span-1\nInjected");
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(ctrl_name)).await.0, 400);

    let mut exact_120 = ha_valid_payload();
    exact_120["name"] = json!("A".repeat(120));
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(exact_120)).await.0, 201);

    let mut long_name = pvm_valid_payload();
    long_name["name"] = json!("X".repeat(121));
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(long_name)).await.0, 400);

    // Additional numeric bounds across HA/BG/PVM
    let mut bad_fric = ha_valid_payload();
    bad_fric["side_friction_factor"] = json!(0.01);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/alignments", &editor, Some(bad_fric)).await.0, 400);

    let mut bad_df = bg_valid_payload();
    bad_df["ll_distribution_factor"] = json!(2.5);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/bridge-girders", &editor, Some(bad_df)).await.0, 400);

    let mut bad_drain = pvm_valid_payload();
    bad_drain["drainage_coeff"] = json!(2.0);
    assert_eq!(send_json(&base, "POST", "/api/studio/highway-infra/pavements", &editor, Some(bad_drain)).await.0, 400);
}

#[tokio::test]
async fn phase94_mcp_dispatch_285_tools_full_crud_rbac_and_scene_reset() {
    let (base, viewer, reviewer, editor, admin, _dir) = spawn_server().await;

    let (st, list_resp) = mcp_call(&base, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st, 200);
    let tools = list_resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 345, "expected 303 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_highway_alignment", "revcraft_manage_bridge_girder_deck", "revcraft_manage_pavement_subgrade"] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing MCP tool {name}");
    }

    // Viewer can list all 3
    for (idx, tool) in
        ["revcraft_manage_highway_alignment", "revcraft_manage_bridge_girder_deck", "revcraft_manage_pavement_subgrade"].iter().enumerate()
    {
        let (st, r) =
            mcp_call(&base, &viewer, 10 + idx as u64, "tools/call", json!({ "name": tool, "arguments": { "action": "list" } })).await;
        assert_eq!(st, 200);
        assert_eq!(r["result"]["isError"], false, "viewer list {tool} failed: {r}");
    }

    // Viewer & Reviewer denied create AND delete on all 3 with explicit role-denial text
    for (tool, base_payload) in [
        ("revcraft_manage_highway_alignment", ha_valid_payload()),
        ("revcraft_manage_bridge_girder_deck", bg_valid_payload()),
        ("revcraft_manage_pavement_subgrade", pvm_valid_payload()),
    ] {
        for tok in [&viewer, &reviewer] {
            let mut c_args = base_payload.clone();
            c_args["action"] = json!("create");
            let (_, rc) = mcp_call(&base, tok, 20, "tools/call", json!({ "name": tool, "arguments": c_args })).await;
            assert_eq!(rc["result"]["isError"], true, "expected RBAC error on create {tool}: {rc}");
            let rc_txt = rc["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(rc_txt.contains("requires Editor"), "expected role-denial text on create {tool}: {rc_txt}");

            let (_, rd) =
                mcp_call(&base, tok, 21, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 1 } })).await;
            assert_eq!(rd["result"]["isError"], true, "expected RBAC error on delete {tool}: {rd}");
            let rd_txt = rd["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(rd_txt.contains("requires Editor"), "expected role-denial text on delete {tool}: {rd_txt}");
        }
    }

    // Editor creates, tests id==0 / id==9999 / locked delete (Editor conflict vs Admin OK) / invalid & missing action / unknown fields on list+create+delete
    for (tool, base_payload) in [
        ("revcraft_manage_highway_alignment", ha_valid_payload()),
        ("revcraft_manage_bridge_girder_deck", bg_valid_payload()),
        ("revcraft_manage_pavement_subgrade", pvm_valid_payload()),
    ] {
        let mut c_args = base_payload.clone();
        c_args["action"] = json!("create");
        let (st, cr) = mcp_call(&base, &editor, 30, "tools/call", json!({ "name": tool, "arguments": c_args })).await;
        assert_eq!(st, 200);
        assert_eq!(cr["result"]["isError"], false, "create {tool} failed: {cr}");
        assert_eq!(cr["result"]["structuredContent"]["item"]["id"], 1);

        // id == 0 rejected with descriptive error
        let (_, z) =
            mcp_call(&base, &editor, 31, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 0 } })).await;
        assert_eq!(z["result"]["isError"], true);
        let z_txt = z["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(z_txt.contains("id must be >= 1"), "unexpected id==0 text on {tool}: {z_txt}");

        // id == 9999 rejected with "not found"
        let (_, nf) =
            mcp_call(&base, &editor, 310, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 9999 } })).await;
        assert_eq!(nf["result"]["isError"], true);
        let nf_txt = nf["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(nf_txt.contains("not found"), "unexpected id==9999 text on {tool}: {nf_txt}");

        // missing action rejected
        let (_, ma) = mcp_call(&base, &editor, 311, "tools/call", json!({ "name": tool, "arguments": {} })).await;
        assert_eq!(ma["result"]["isError"], true);
        let ma_txt = ma["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(ma_txt.contains("missing string 'action'"), "unexpected missing action text on {tool}: {ma_txt}");

        // invalid action rejected with descriptive error
        let (_, inv) = mcp_call(&base, &editor, 32, "tools/call", json!({ "name": tool, "arguments": { "action": "truncate" } })).await;
        assert_eq!(inv["result"]["isError"], true);
        let inv_txt = inv["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(inv_txt.contains("unsupported action"), "unexpected invalid action text: {inv_txt}");

        // unknown field rejected on create, list, AND delete
        let mut uf = base_payload.clone();
        uf["action"] = json!("create");
        uf["rogue_param"] = json!(true);
        let (_, ufr) = mcp_call(&base, &editor, 33, "tools/call", json!({ "name": tool, "arguments": uf })).await;
        assert_eq!(ufr["result"]["isError"], true);
        let ufr_txt = ufr["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(ufr_txt.contains("unknown field"), "unexpected create unknown field text: {ufr_txt}");

        let (_, ufl) =
            mcp_call(&base, &editor, 331, "tools/call", json!({ "name": tool, "arguments": { "action": "list", "rogue_list_param": 1 } }))
                .await;
        assert_eq!(ufl["result"]["isError"], true);
        let ufl_txt = ufl["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(ufl_txt.contains("unknown field"), "unexpected list unknown field text: {ufl_txt}");

        let (_, ufd) = mcp_call(
            &base,
            &editor,
            332,
            "tools/call",
            json!({ "name": tool, "arguments": { "action": "delete", "id": 1, "rogue_del_param": 1 } }),
        )
        .await;
        assert_eq!(ufd["result"]["isError"], true);
        let ufd_txt = ufd["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(ufd_txt.contains("unknown field"), "unexpected delete unknown field text: {ufd_txt}");

        // Locked item via MCP: Editor gets "is locked" conflict, Admin succeeds
        let mut lk_args = base_payload.clone();
        lk_args["action"] = json!("create");
        lk_args["name"] = json!("MCP-Locked-Item");
        lk_args["locked"] = json!(true);
        let (_, lkr) = mcp_call(&base, &editor, 333, "tools/call", json!({ "name": tool, "arguments": lk_args })).await;
        assert_eq!(lkr["result"]["isError"], false, "locked create {tool} failed: {lkr}");
        let lkid = lkr["result"]["structuredContent"]["item"]["id"].as_u64().expect("lkid");

        let (_, ed_lk) =
            mcp_call(&base, &editor, 334, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": lkid } })).await;
        assert_eq!(ed_lk["result"]["isError"], true);
        let ed_lk_txt = ed_lk["result"]["content"][0]["text"].as_str().unwrap_or("");
        assert!(ed_lk_txt.contains("is locked"), "expected 'is locked' conflict on {tool}: {ed_lk_txt}");

        let (_, adm_lk) =
            mcp_call(&base, &admin, 335, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": lkid } })).await;
        assert_eq!(adm_lk["result"]["isError"], false, "admin locked delete {tool} failed: {adm_lk}");

        // delete id == 1 succeeds
        let (_, del) =
            mcp_call(&base, &editor, 34, "tools/call", json!({ "name": tool, "arguments": { "action": "delete", "id": 1 } })).await;
        assert_eq!(del["result"]["isError"], false, "delete {tool} failed: {del}");
    }

    // Re-create one of each and verify scene reset clears all 3
    for (path, payload) in [
        ("/api/studio/highway-infra/alignments", ha_valid_payload()),
        ("/api/studio/highway-infra/bridge-girders", bg_valid_payload()),
        ("/api/studio/highway-infra/pavements", pvm_valid_payload()),
    ] {
        assert_eq!(send_json(&base, "POST", path, &editor, Some(payload)).await.0, 201);
    }
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", &admin, Some(json!({}))).await;
    assert_eq!(st, 200);
    for path in ["/api/studio/highway-infra/alignments", "/api/studio/highway-infra/bridge-girders", "/api/studio/highway-infra/pavements"]
    {
        let (_, after) = send_json(&base, "GET", path, &viewer, None).await;
        assert_eq!(after["items"].as_array().expect("items").len(), 0, "{path} not cleared by scene reset");
    }
}

#[tokio::test]
async fn phase94_dos_cap_512_all_three_and_strict_csp_html_js_contract() {
    let (base, viewer, _reviewer, editor, _admin, _dir) = spawn_server().await;

    for (path, payload) in [
        ("/api/studio/highway-infra/alignments", ha_valid_payload()),
        ("/api/studio/highway-infra/bridge-girders", bg_valid_payload()),
        ("/api/studio/highway-infra/pavements", pvm_valid_payload()),
    ] {
        for i in 0..512 {
            let mut p = payload.clone();
            p["name"] = json!(format!("CapItem-{i}"));
            let (st, _) = send_json(&base, "POST", path, &editor, Some(p)).await;
            assert_eq!(st, 201, "failed at {i} on {path}");
        }
        let mut overflow = payload.clone();
        overflow["name"] = json!("CapOverflow");
        let (st, body) = send_json(&base, "POST", path, &editor, Some(overflow)).await;
        assert_eq!(st, 400, "expected 400 DoS cap on {path}");
        assert!(body.to_string().contains("cap (512)"), "expected cap (512) error text on {path}: {body}");
    }

    let (st_h, html) = send_text(&base, "/", &viewer).await;
    assert_eq!(st_h, 200);
    assert!(html.contains("btn-highway-infra-tools"));
    assert!(html.contains("highway-infra-tools-modal"));
    assert!(html.contains("btn-highway-close"));
    assert!(html.contains("highway-form-err"));
    for forbidden in ["onclick=", "onchange=", "onsubmit=", "javascript:"] {
        assert!(!html.contains(forbidden), "forbidden inline handler/scheme '{forbidden}' in HTML");
    }

    let (st_j, js) = send_text(&base, "/app.js", &viewer).await;
    assert_eq!(st_j, 200);
    assert!(js.contains("highway-infra-tools-modal"));
    assert!(js.contains("/api/studio/highway-infra/alignments"));
    assert!(js.contains("/api/studio/highway-infra/bridge-girders"));
    assert!(js.contains("/api/studio/highway-infra/pavements"));
    for forbidden in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval("] {
        assert!(!js.contains(forbidden), "forbidden DOM/eval sink '{forbidden}' in JS");
    }
}
