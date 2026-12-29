//! Phase 90 RED -> GREEN TDD: Sports, Stadium & Large-Assembly Venue Systems Suite
//! (270 -> 276 MCP tools: SB #271 Stadium Bowl Sightlines, C-Value & Vomitory Egress Sizing,
//! LR #272 Long-Span Arena Roof Truss, Snow Drift & Cable-Net Deflection Sizing,
//! BL #276 Broadcast Sports Lighting, Glare (GR) & Acoustic Speech Intelligibility (STI/RT60)).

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

async fn make_test_app() -> (String, TempDir, String, String, String) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase90.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase90-assembly-venue-stadium-tdd-secret32".to_vec()).expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).expect("admin");
    let editor_tok = auth.issue_jwt("venue-eng", 3600, now, None).expect("editor");
    let viewer_tok = auth.issue_jwt("venue-viewer", 3600, now, None).expect("viewer");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "venue-eng", Role::Editor, now).expect("set editor");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "venue-viewer", Role::Viewer, now)
        .expect("set viewer");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), dir, admin_tok, editor_tok, viewer_tok)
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
async fn phase90_stadium_sightlines_crud_physics_undo_redo_and_lock() {
    let (base, _dir, admin, editor, viewer) = make_test_app().await;

    // Viewer blocked (403)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&viewer),
        Some(json!({
            "name": "SB-Lower-East",
            "tier_type": "lower_bowl",
            "vomitory_type": "stepped",
            "focal_distance_m": 30.0,
            "eye_height_above_focal_m": 6.0,
            "riser_height_mm": 320.0,
            "tread_depth_mm": 850.0,
            "tier_occupants": 2400,
            "vomitory_clear_width_m": 16.0,
            "smoke_protected_seating": true,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Compliant premium lower bowl (stepped vomitory)
    let (st, created) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&editor),
        Some(json!({
            "name": "SB-Lower-East",
            "tier_type": "lower_bowl",
            "vomitory_type": "stepped",
            "focal_distance_m": 30.0,
            "eye_height_above_focal_m": 6.0,
            "riser_height_mm": 320.0,
            "tread_depth_mm": 850.0,
            "tier_occupants": 2400,
            "vomitory_clear_width_m": 16.0,
            "smoke_protected_seating": true,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "resp={created}");
    let id = created["id"].as_u64().expect("id");
    // C = 30000*(320+6000)/(30000+850) - 6000 = 145.867 mm
    let c_val = created["c_value_mm"].as_f64().expect("c_value_mm");
    assert!((c_val - 145.867).abs() < 0.2, "c_val={c_val}");
    assert_eq!(created["sightline_grade"].as_str(), Some("premium"));
    let rake = created["rake_angle_deg"].as_f64().expect("rake_angle_deg");
    assert!((rake - 20.629).abs() < 0.1, "rake={rake}");
    let t_clear = created["egress_clearance_min"].as_f64().expect("egress_clearance_min");
    assert!((t_clear - 2.276).abs() < 0.05, "t_clear={t_clear}");
    assert_eq!(created["compliant"].as_bool(), Some(true));

    // Level/ramped vomitory uses 82 pax/m/min and 3.8 mm/occ (smoke-protected)
    let (st, ramp) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&admin),
        Some(json!({
            "name": "SB-Ramp-Conc",
            "tier_type": "lower_bowl",
            "vomitory_type": "level_or_ramp",
            "focal_distance_m": 30.0,
            "eye_height_above_focal_m": 6.0,
            "riser_height_mm": 320.0,
            "tread_depth_mm": 850.0,
            "tier_occupants": 2400,
            "vomitory_clear_width_m": 10.0,
            "smoke_protected_seating": true,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "ramp={ramp}");
    assert!((ramp["required_vomitory_width_m"].as_f64().unwrap_or(0.0) - 9.12).abs() < 0.05);
    assert_eq!(ramp["compliant"].as_bool(), Some(true));
    let ramp_id = ramp["id"].as_u64().expect("ramp_id");
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/stadium-sightlines/{ramp_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);

    // Non-compliant steep standing terrace (>25 deg max rake) + obstructed egress
    let (st, bad) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&editor),
        Some(json!({
            "name": "SB-Terrace-Steep",
            "tier_type": "standing_terrace",
            "vomitory_type": "stepped",
            "focal_distance_m": 60.0,
            "eye_height_above_focal_m": 32.0,
            "riser_height_mm": 400.0,
            "tread_depth_mm": 750.0,
            "tier_occupants": 4000,
            "vomitory_clear_width_m": 5.0,
            "smoke_protected_seating": false,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "bad={bad}");
    assert_eq!(bad["compliant"].as_bool(), Some(false));
    assert_eq!(bad["max_rake_angle_deg"].as_f64(), Some(25.0));
    assert!(bad["rake_angle_deg"].as_f64().unwrap_or(0.0) > 25.0);
    assert!(bad["egress_clearance_min"].as_f64().unwrap_or(0.0) > 8.0);
    let bad_id = bad["id"].as_u64().expect("bad_id");

    // Locked item refuses delete (409)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/stadium-sightlines/{bad_id}"), Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Delete unlocked item, undo restores, redo deletes
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/stadium-sightlines/{id}"), Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/stadium-sightlines", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["stadium_sightlines"].as_array().map(|a| a.len()), Some(1));

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/stadium-sightlines", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["stadium_sightlines"].as_array().map(|a| a.len()), Some(2));

    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/stadium-sightlines", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["stadium_sightlines"].as_array().map(|a| a.len()), Some(1));
}

#[tokio::test]
async fn phase90_arena_roof_truss_snow_drift_crud_rbac_and_lock() {
    let (base, _dir, admin, editor, viewer) = make_test_app().await;

    // Viewer blocked on POST (403)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/arena-roof",
        Some(&viewer),
        Some(json!({
            "name": "LR-Viewer-Blocked",
            "roof_system": "long_span_truss",
            "span_m": 90.0,
            "truss_depth_m": 6.5,
            "bay_spacing_m": 12.0,
            "roof_slope_pct": 3.0,
            "dead_load_kpa": 1.4,
            "ground_snow_pg_kpa": 1.8,
            "exposure_ce": 1.0,
            "thermal_ct": 1.0,
            "winter_wind_w2": 0.45,
            "drift_fetch_lu_m": 30.0,
            "step_height_hc_m": 2.5,
            "rigging_point_load_kn": 250.0,
            "flexural_rigidity_ei_mn_m2": 220000.0,
            "chord_area_cm2": 450.0,
            "steel_fy_mpa": 345.0,
            "unbraced_chord_len_m": 6.0,
            "chord_radius_gyration_mm": 120.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Compliant 90m long-span steel arena roof truss (true ASCE 7-22 + AISC 360-22 §E3)
    let (st, ok) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/arena-roof",
        Some(&editor),
        Some(json!({
            "name": "LR-Main-Bowl-Truss",
            "roof_system": "long_span_truss",
            "span_m": 90.0,
            "truss_depth_m": 6.5,
            "bay_spacing_m": 12.0,
            "roof_slope_pct": 3.0,
            "dead_load_kpa": 1.4,
            "ground_snow_pg_kpa": 1.8,
            "exposure_ce": 1.0,
            "thermal_ct": 1.0,
            "winter_wind_w2": 0.45,
            "drift_fetch_lu_m": 30.0,
            "step_height_hc_m": 2.5,
            "rigging_point_load_kn": 250.0,
            "flexural_rigidity_ei_mn_m2": 220000.0,
            "chord_area_cm2": 450.0,
            "steel_fy_mpa": 345.0,
            "unbraced_chord_len_m": 6.0,
            "chord_radius_gyration_mm": 120.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "ok={ok}");
    let ok_id = ok["id"].as_u64().expect("ok_id");
    // ASCE 7-22 Eq. 7.3-1: pf = 0.7 * 1.0 * 1.0 * 1.8 = 1.26 kPa (no Is)
    let pf = ok["flat_roof_snow_kpa"].as_f64().expect("pf");
    assert!((pf - 1.26).abs() < 0.01, "pf={pf}");
    // ASCE 7-22 §7.3.3 low-slope (<15 deg) pm = min(1.8, 1.44) = 1.44 kPa
    let pm = ok["minimum_snow_pm_kpa"].as_f64().expect("pm");
    assert!((pm - 1.44).abs() < 0.01, "pm={pm}");
    assert!(ok["drift_surcharge_kpa"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(ok["drift_height_hd_m"].as_f64().unwrap_or(99.0) <= 2.5);
    assert_eq!(ok["governing_load_combo"].as_str(), Some("1.2D+1.0S+0.5L"));
    // AISC 360-22 §E3: Fcr < Fy (345 MPa) due to slenderness Lc/r = 50
    let fcr = ok["chord_fcr_mpa"].as_f64().expect("chord_fcr_mpa");
    assert!(fcr > 250.0 && fcr < 345.0, "fcr={fcr}");
    assert!(ok["chord_utilization"].as_f64().unwrap_or(9.0) <= 1.0);
    assert!(ok["live_deflection_mm"].as_f64().unwrap_or(999.0) <= ok["allowable_deflection_mm"].as_f64().unwrap_or(0.0));
    assert_eq!(ok["compliant"].as_bool(), Some(true));

    // Non-compliant locked flat ponding slope + slender buckling chord + excessive deflection
    let (st, bad) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/arena-roof",
        Some(&admin),
        Some(json!({
            "name": "LR-Undersized-Flat",
            "roof_system": "space_frame",
            "span_m": 120.0,
            "truss_depth_m": 4.0,
            "bay_spacing_m": 15.0,
            "roof_slope_pct": 0.5,
            "dead_load_kpa": 2.0,
            "ground_snow_pg_kpa": 3.5,
            "exposure_ce": 1.1,
            "thermal_ct": 1.1,
            "winter_wind_w2": 0.65,
            "drift_fetch_lu_m": 60.0,
            "step_height_hc_m": 1.2,
            "rigging_point_load_kn": 500.0,
            "flexural_rigidity_ei_mn_m2": 30000.0,
            "chord_area_cm2": 120.0,
            "steel_fy_mpa": 345.0,
            "unbraced_chord_len_m": 14.0,
            "chord_radius_gyration_mm": 80.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "bad={bad}");
    let bad_id = bad["id"].as_u64().expect("bad_id");
    assert_eq!(bad["compliant"].as_bool(), Some(false));
    assert!(bad["drift_height_hd_m"].as_f64().unwrap_or(99.0) <= 1.201, "hc cap violated");
    assert!(bad["chord_utilization"].as_f64().unwrap_or(0.0) > 1.0);

    // Viewer blocked on DELETE (403); locked refuses delete (409)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/arena-roof/{ok_id}"), Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/arena-roof/{bad_id}"), Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Admin deletes unlocked item, undo restores, redo deletes
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/arena-roof/{ok_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/arena-roof", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["arena_roofs"].as_array().map(|a| a.len()), Some(1));

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/arena-roof", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["arena_roofs"].as_array().map(|a| a.len()), Some(2));

    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/arena-roof", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["arena_roofs"].as_array().map(|a| a.len()), Some(1));
}

#[tokio::test]
async fn phase90_broadcast_lighting_glare_and_acoustic_rt60_sti_crud_rbac_and_lock() {
    let (base, _dir, admin, editor, viewer) = make_test_app().await;

    // Viewer blocked on POST (403)
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/broadcast-acoustics",
        Some(&viewer),
        Some(json!({
            "name": "BL-Viewer-Blocked",
            "lighting_class": "broadcast_4k_uhd",
            "venue_environment": "outdoor",
            "field_area_m2": 7140.0,
            "maintained_eh_lux": 2200.0,
            "maintained_ev_lux": 1600.0,
            "uniformity_u1": 0.78,
            "glare_rating_gr": 44.0,
            "cri": 92.0,
            "luminaire_lumens": 180000.0,
            "luminaire_watts": 1500.0,
            "utilization_cu": 0.68,
            "maintenance_mf": 0.85,
            "venue_volume_m3": 180000.0,
            "surface_area_m2": 42000.0,
            "mean_absorption_alpha": 0.38,
            "pa_snr_db": 18.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Compliant 4K UHD broadcast arena with Eyring-Norris (alpha = 0.38 >= 0.25) & 7-band STI >= 0.50
    let (st, ok) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/broadcast-acoustics",
        Some(&editor),
        Some(json!({
            "name": "BL-Arena-4K-UHD",
            "lighting_class": "broadcast_4k_uhd",
            "venue_environment": "outdoor",
            "field_area_m2": 7140.0,
            "maintained_eh_lux": 2200.0,
            "maintained_ev_lux": 1800.0,
            "uniformity_u1": 0.78,
            "glare_rating_gr": 44.0,
            "cri": 92.0,
            "luminaire_lumens": 180000.0,
            "luminaire_watts": 1500.0,
            "utilization_cu": 0.68,
            "maintenance_mf": 0.85,
            "venue_volume_m3": 180000.0,
            "surface_area_m2": 42000.0,
            "mean_absorption_alpha": 0.38,
            "pa_snr_db": 18.0,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "ok={ok}");
    let ok_id = ok["id"].as_u64().expect("ok_id");
    assert_eq!(ok["rt60_formula"].as_str(), Some("eyring_norris"));
    // 2 kHz Eyring: 0.161*180000 / (-42000*ln(0.62) + 0.010*180000) = 1.325 s
    let rt60 = ok["rt60_s"].as_f64().expect("rt60_s");
    assert!((rt60 - 1.325).abs() < 0.05, "rt60={rt60}");
    let sti = ok["sti"].as_f64().expect("sti");
    assert!((0.50..=1.0).contains(&sti), "sti={sti}");
    // Ev * 1.35 = 2430 > Eh 2200 drives luminaire sizing: ceil(2430*7140 / (180000*0.68*0.85)) = 167
    assert_eq!(ok["luminaire_count"].as_u64(), Some(167));
    assert_eq!(ok["compliant"].as_bool(), Some(true));

    // Non-compliant locked indoor Class I hall (indoor threshold Eh >= 750 lx, Sabine alpha = 0.10, high GR)
    let (st, bad) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/broadcast-acoustics",
        Some(&admin),
        Some(json!({
            "name": "BL-Echo-Hall",
            "lighting_class": "class_i_international",
            "venue_environment": "indoor",
            "field_area_m2": 2000.0,
            "maintained_eh_lux": 600.0,
            "maintained_ev_lux": 350.0,
            "uniformity_u1": 0.55,
            "glare_rating_gr": 58.0,
            "cri": 72.0,
            "luminaire_lumens": 120000.0,
            "luminaire_watts": 1000.0,
            "utilization_cu": 0.65,
            "maintenance_mf": 0.80,
            "venue_volume_m3": 120000.0,
            "surface_area_m2": 24000.0,
            "mean_absorption_alpha": 0.10,
            "pa_snr_db": 2.0,
            "locked": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "bad={bad}");
    let bad_id = bad["id"].as_u64().expect("bad_id");
    assert_eq!(bad["rt60_formula"].as_str(), Some("sabine"));
    assert!(bad["sti"].as_f64().unwrap_or(1.0) < 0.50);
    assert_eq!(bad["compliant"].as_bool(), Some(false));

    // Viewer blocked on DELETE (403); locked refuses delete (409)
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/broadcast-acoustics/{ok_id}"), Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) =
        send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/broadcast-acoustics/{bad_id}"), Some(&editor), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Admin deletes unlocked item, undo restores, redo deletes
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/broadcast-acoustics/{ok_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/broadcast-acoustics", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["venue_broadcast_acoustics"].as_array().map(|a| a.len()), Some(1));

    let (st, _) = send_json(&base, "POST", "/api/studio/undo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/broadcast-acoustics", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["venue_broadcast_acoustics"].as_array().map(|a| a.len()), Some(2));

    let (st, _) = send_json(&base, "POST", "/api/studio/redo", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, list) = send_json(&base, "GET", "/api/studio/assembly-venue/broadcast-acoustics", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["venue_broadcast_acoustics"].as_array().map(|a| a.len()), Some(1));
}

#[tokio::test]
async fn phase90_mcp_dispatch_273_tools_rbac_and_scene_reset() {
    let (base, _dir, admin, editor, viewer) = make_test_app().await;

    let (st, list) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 303, "expected 303 MCP tools, got {}", tools.len());
    for name in ["revcraft_manage_stadium_sightlines", "revcraft_manage_arena_roof", "revcraft_manage_venue_broadcast_acoustics"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)), "missing MCP tool {name}");
    }

    // Create via MCP for all 3 tools
    let (st, r1) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "revcraft_manage_stadium_sightlines",
                "arguments": {
                    "action": "create", "name": "MCP-SB-1", "tier_type": "club_tier",
                    "vomitory_type": "level_or_ramp",
                    "focal_distance_m": 28.0, "eye_height_above_focal_m": 8.0,
                    "riser_height_mm": 340.0, "tread_depth_mm": 900.0,
                    "tier_occupants": 1200, "vomitory_clear_width_m": 10.0,
                    "smoke_protected_seating": true
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "r1={r1}");
    assert_eq!(r1["result"]["isError"].as_bool(), Some(false));

    let (st, r2) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "name": "revcraft_manage_arena_roof",
                "arguments": {
                    "action": "create", "name": "MCP-LR-1", "roof_system": "tied_arch",
                    "span_m": 80.0, "truss_depth_m": 6.0, "bay_spacing_m": 10.0,
                    "roof_slope_pct": 3.5, "dead_load_kpa": 1.2, "ground_snow_pg_kpa": 1.5,
                    "exposure_ce": 1.0, "thermal_ct": 1.0, "winter_wind_w2": 0.45,
                    "drift_fetch_lu_m": 25.0, "step_height_hc_m": 2.5, "rigging_point_load_kn": 200.0,
                    "flexural_rigidity_ei_mn_m2": 180000.0, "chord_area_cm2": 280.0, "steel_fy_mpa": 345.0,
                    "unbraced_chord_len_m": 6.0, "chord_radius_gyration_mm": 120.0
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "r2={r2}");
    assert_eq!(r2["result"]["isError"].as_bool(), Some(false));

    let (st, r3) = send_json(
        &base,
        "POST",
        "/api/studio/mcp",
        Some(&editor),
        Some(json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": "revcraft_manage_venue_broadcast_acoustics",
                "arguments": {
                    "action": "create", "name": "MCP-BL-1", "lighting_class": "broadcast_4k_uhd",
                    "venue_environment": "outdoor",
                    "field_area_m2": 7140.0, "maintained_eh_lux": 2200.0, "maintained_ev_lux": 1500.0,
                    "uniformity_u1": 0.75, "glare_rating_gr": 45.0, "cri": 92.0,
                    "luminaire_lumens": 180000.0, "luminaire_watts": 1500.0,
                    "utilization_cu": 0.68, "maintenance_mf": 0.85,
                    "venue_volume_m3": 160000.0, "surface_area_m2": 40000.0,
                    "mean_absorption_alpha": 0.32, "pa_snr_db": 18.0
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "r3={r3}");
    assert_eq!(r3["result"]["isError"].as_bool(), Some(false));

    // Viewer can call MCP list on all 3 tools
    for (idx, tool) in
        ["revcraft_manage_stadium_sightlines", "revcraft_manage_arena_roof", "revcraft_manage_venue_broadcast_acoustics"].iter().enumerate()
    {
        let (st, lr) = send_json(
            &base,
            "POST",
            "/api/studio/mcp",
            Some(&viewer),
            Some(json!({
                "jsonrpc": "2.0", "id": 10 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": { "action": "list" } }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "tool={tool} lr={lr}");
        assert_eq!(lr["result"]["isError"].as_bool(), Some(false));
    }

    // Viewer blocked on REST DELETE (403)
    let (st, _) = send_json(&base, "DELETE", "/api/studio/assembly-venue/stadium-sightlines/1", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin JWT can create & delete
    let (st, admin_sb) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&admin),
        Some(json!({
            "name": "Admin-SB", "tier_type": "lower_bowl",
            "focal_distance_m": 25.0, "eye_height_above_focal_m": 5.0,
            "riser_height_mm": 300.0, "tread_depth_mm": 850.0,
            "tier_occupants": 1000, "vomitory_clear_width_m": 10.0,
            "smoke_protected_seating": true, "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let aid = admin_sb["id"].as_u64().expect("aid");
    let (st, _) = send_json(&base, "DELETE", &format!("/api/studio/assembly-venue/stadium-sightlines/{aid}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);

    // Scene reset clears all 3 catalogs
    let (st, _) = send_json(&base, "POST", "/api/studio/scene/reset", Some(&editor), None).await;
    assert_eq!(st, StatusCode::OK);
    for (path, key) in [
        ("/api/studio/assembly-venue/stadium-sightlines", "stadium_sightlines"),
        ("/api/studio/assembly-venue/arena-roof", "arena_roofs"),
        ("/api/studio/assembly-venue/broadcast-acoustics", "venue_broadcast_acoustics"),
    ] {
        let (st, body) = send_json(&base, "GET", path, Some(&viewer), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body[key].as_array().map(|a| a.len()), Some(0), "{key} not cleared");
    }
}

#[tokio::test]
async fn phase90_dos_cap_512_and_strict_csp_html_js_contract() {
    let (base, _dir, _admin, editor, _viewer) = make_test_app().await;

    for i in 0..512 {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/stadium-sightlines",
            Some(&editor),
            Some(json!({
                "name": format!("SB-Cap-{i}"),
                "tier_type": "lower_bowl",
                "focal_distance_m": 30.0,
                "eye_height_above_focal_m": 6.0,
                "riser_height_mm": 320.0,
                "tread_depth_mm": 850.0,
                "tier_occupants": 1000,
                "vomitory_clear_width_m": 12.0,
                "smoke_protected_seating": true,
                "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "failed at {i}");
    }
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&editor),
        Some(json!({
            "name": "SB-Cap-Overflow",
            "tier_type": "lower_bowl",
            "focal_distance_m": 30.0,
            "eye_height_above_focal_m": 6.0,
            "riser_height_mm": 320.0,
            "tread_depth_mm": 850.0,
            "tier_occupants": 1000,
            "vomitory_clear_width_m": 12.0,
            "smoke_protected_seating": true,
            "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Strict CSP HTML & JS wiring checks
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");
    assert!(html.contains("id=\"btn-assembly-venue-tools\""));
    assert!(html.contains("id=\"assembly-venue-tools-modal\""));
    assert!(js.contains("/api/studio/assembly-venue/stadium-sightlines"));
    assert!(js.contains("/api/studio/assembly-venue/arena-roof"));
    assert!(js.contains("/api/studio/assembly-venue/broadcast-acoustics"));
    assert!(!js.contains("innerHTML"));
    assert!(!html.contains("onclick="));
}

#[tokio::test]
async fn phase90_validation_enums_ranges_text_and_unknown_fields() {
    let (base, _dir, _admin, editor, _viewer) = make_test_app().await;

    // Invalid tier_type & vomitory_type enums
    for (tier, vom) in [("balcony_vip", "stepped"), ("lower_bowl", "escalator")] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/stadium-sightlines",
            Some(&editor),
            Some(json!({
                "name": "Bad-Enum-SB", "tier_type": tier, "vomitory_type": vom,
                "focal_distance_m": 30.0, "eye_height_above_focal_m": 6.0,
                "riser_height_mm": 320.0, "tread_depth_mm": 850.0,
                "tier_occupants": 1000, "vomitory_clear_width_m": 12.0,
                "smoke_protected_seating": true, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Invalid roof_system enum
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/arena-roof",
        Some(&editor),
        Some(json!({
            "name": "Bad-Enum-LR", "roof_system": "inflatable_dome",
            "span_m": 90.0, "truss_depth_m": 6.0, "bay_spacing_m": 12.0,
            "roof_slope_pct": 3.0, "dead_load_kpa": 1.4, "ground_snow_pg_kpa": 1.5,
            "exposure_ce": 1.0, "thermal_ct": 1.0, "winter_wind_w2": 0.45,
            "drift_fetch_lu_m": 20.0, "step_height_hc_m": 2.5, "rigging_point_load_kn": 200.0,
            "flexural_rigidity_ei_mn_m2": 200000.0, "chord_area_cm2": 300.0,
            "steel_fy_mpa": 345.0, "locked": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Invalid lighting_class & venue_environment enums
    for (cls, env) in [("cinema_imax", "outdoor"), ("broadcast_4k_uhd", "underwater")] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/broadcast-acoustics",
            Some(&editor),
            Some(json!({
                "name": "Bad-Enum-BL", "lighting_class": cls, "venue_environment": env,
                "field_area_m2": 7140.0, "maintained_eh_lux": 2000.0, "maintained_ev_lux": 1400.0,
                "uniformity_u1": 0.75, "glare_rating_gr": 45.0, "cri": 90.0,
                "luminaire_lumens": 180000.0, "luminaire_watts": 1500.0,
                "utilization_cu": 0.68, "maintenance_mf": 0.85,
                "venue_volume_m3": 150000.0, "surface_area_m2": 38000.0,
                "mean_absorption_alpha": 0.30, "pa_snr_db": 18.0, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Out-of-range numeric bounds across SB (including tier_occupants [50, 50000]), LR, and BL
    for (focal, occ) in [(4.9, 1000_u32), (150.1, 1000), (30.0, 49), (30.0, 50_001)] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/stadium-sightlines",
            Some(&editor),
            Some(json!({
                "name": "Bad-Range-SB", "tier_type": "lower_bowl",
                "focal_distance_m": focal, "eye_height_above_focal_m": 6.0,
                "riser_height_mm": 320.0, "tread_depth_mm": 850.0,
                "tier_occupants": occ, "vomitory_clear_width_m": 12.0,
                "smoke_protected_seating": true, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "focal={focal} occ={occ}");
    }

    for (span, w2, lc) in [(19.0, 0.45, 6.0), (90.0, 0.10, 6.0), (90.0, 0.45, 0.5)] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/arena-roof",
            Some(&editor),
            Some(json!({
                "name": "Bad-Range-LR", "roof_system": "long_span_truss",
                "span_m": span, "truss_depth_m": 6.0, "bay_spacing_m": 12.0,
                "roof_slope_pct": 3.0, "dead_load_kpa": 1.4, "ground_snow_pg_kpa": 1.5,
                "exposure_ce": 1.0, "thermal_ct": 1.0, "winter_wind_w2": w2,
                "drift_fetch_lu_m": 20.0, "step_height_hc_m": 2.5, "rigging_point_load_kn": 200.0,
                "flexural_rigidity_ei_mn_m2": 200000.0, "chord_area_cm2": 300.0,
                "steel_fy_mpa": 345.0, "unbraced_chord_len_m": lc, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "span={span} w2={w2} lc={lc}");
    }

    for (alpha, snr) in [(0.01, 18.0), (0.99, 18.0), (0.30, -10.0)] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/broadcast-acoustics",
            Some(&editor),
            Some(json!({
                "name": "Bad-Range-BL", "lighting_class": "broadcast_4k_uhd",
                "field_area_m2": 7140.0, "maintained_eh_lux": 2000.0, "maintained_ev_lux": 1400.0,
                "uniformity_u1": 0.75, "glare_rating_gr": 45.0, "cri": 90.0,
                "luminaire_lumens": 180000.0, "luminaire_watts": 1500.0,
                "utilization_cu": 0.68, "maintenance_mf": 0.85,
                "venue_volume_m3": 150000.0, "surface_area_m2": 38000.0,
                "mean_absorption_alpha": alpha, "pa_snr_db": snr, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "alpha={alpha} snr={snr}");
    }

    // Text validation (empty "", whitespace, 129 chars, control char) across SB, LR, and BL
    for bad_name in ["", "   ", &"A".repeat(129), "Bad\nName"] {
        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/stadium-sightlines",
            Some(&editor),
            Some(json!({
                "name": bad_name, "tier_type": "lower_bowl",
                "focal_distance_m": 30.0, "eye_height_above_focal_m": 6.0,
                "riser_height_mm": 320.0, "tread_depth_mm": 850.0,
                "tier_occupants": 1000, "vomitory_clear_width_m": 12.0,
                "smoke_protected_seating": true, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/arena-roof",
            Some(&editor),
            Some(json!({
                "name": bad_name, "roof_system": "long_span_truss",
                "span_m": 90.0, "truss_depth_m": 6.0, "bay_spacing_m": 12.0,
                "roof_slope_pct": 3.0, "dead_load_kpa": 1.4, "ground_snow_pg_kpa": 1.5,
                "exposure_ce": 1.0, "thermal_ct": 1.0, "winter_wind_w2": 0.45,
                "drift_fetch_lu_m": 20.0, "step_height_hc_m": 2.5, "rigging_point_load_kn": 200.0,
                "flexural_rigidity_ei_mn_m2": 200000.0, "chord_area_cm2": 300.0,
                "steel_fy_mpa": 345.0, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _) = send_json(
            &base,
            "POST",
            "/api/studio/assembly-venue/broadcast-acoustics",
            Some(&editor),
            Some(json!({
                "name": bad_name, "lighting_class": "broadcast_4k_uhd",
                "field_area_m2": 7140.0, "maintained_eh_lux": 2000.0, "maintained_ev_lux": 1400.0,
                "uniformity_u1": 0.75, "glare_rating_gr": 45.0, "cri": 90.0,
                "luminaire_lumens": 180000.0, "luminaire_watts": 1500.0,
                "utilization_cu": 0.68, "maintenance_mf": 0.85,
                "venue_volume_m3": 150000.0, "surface_area_m2": 38000.0,
                "mean_absorption_alpha": 0.30, "pa_snr_db": 18.0, "locked": false
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Unknown fields rejected across all 3 endpoints
    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/stadium-sightlines",
        Some(&editor),
        Some(json!({
            "name": "Unknown-SB", "tier_type": "lower_bowl",
            "focal_distance_m": 30.0, "eye_height_above_focal_m": 6.0,
            "riser_height_mm": 320.0, "tread_depth_mm": 850.0,
            "tier_occupants": 1000, "vomitory_clear_width_m": 12.0,
            "smoke_protected_seating": true, "locked": false, "rogue": 1
        })),
    )
    .await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY || st == StatusCode::BAD_REQUEST, "st={st}");

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/arena-roof",
        Some(&editor),
        Some(json!({
            "name": "Unknown-LR", "roof_system": "long_span_truss",
            "span_m": 90.0, "truss_depth_m": 6.0, "bay_spacing_m": 12.0,
            "roof_slope_pct": 3.0, "dead_load_kpa": 1.4, "ground_snow_pg_kpa": 1.5,
            "exposure_ce": 1.0, "thermal_ct": 1.0, "winter_wind_w2": 0.45,
            "drift_fetch_lu_m": 20.0, "step_height_hc_m": 2.5, "rigging_point_load_kn": 200.0,
            "flexural_rigidity_ei_mn_m2": 200000.0, "chord_area_cm2": 300.0,
            "steel_fy_mpa": 345.0, "locked": false, "rogue": 1
        })),
    )
    .await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY || st == StatusCode::BAD_REQUEST, "st={st}");

    let (st, _) = send_json(
        &base,
        "POST",
        "/api/studio/assembly-venue/broadcast-acoustics",
        Some(&editor),
        Some(json!({
            "name": "Unknown-BL", "lighting_class": "broadcast_4k_uhd",
            "field_area_m2": 7140.0, "maintained_eh_lux": 2000.0, "maintained_ev_lux": 1400.0,
            "uniformity_u1": 0.75, "glare_rating_gr": 45.0, "cri": 90.0,
            "luminaire_lumens": 180000.0, "luminaire_watts": 1500.0,
            "utilization_cu": 0.68, "maintenance_mf": 0.85,
            "venue_volume_m3": 150000.0, "surface_area_m2": 38000.0,
            "mean_absorption_alpha": 0.30, "pa_snr_db": 18.0, "locked": false, "rogue": 1
        })),
    )
    .await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY || st == StatusCode::BAD_REQUEST, "st={st}");
}
