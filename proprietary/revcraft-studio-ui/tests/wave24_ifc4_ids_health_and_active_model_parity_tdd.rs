//! Wave 24 TRUE RED->GREEN TDD suite:
//! - P1 #24: Exported IFC4 passes `ifc4_design_transfer` IDS/BCF with zero errors on decomposed
//!   `StairLanding` (`IFCSLAB .LANDING.`) and pitched `Roof Slope` (`IFCSLAB .ROOF.`), AND
//!   `POST /api/studio/export/ids-bcf` / `POST /api/studio/audit/ids` without `ifc_text` evaluate
//!   the exact enriched `GET /api/studio/export/ifc4` output (parity).
//! - P2 #25: `GET /api/studio/audit/revit-health` and `GET /api/studio/audit/model-health` agree
//!   on `unplaced_elements` (neither counts active shared `Stair`/`Railing` parent containers as
//!   unplaced) and honor `Mark` values from both `w.parameters` and `cat.element_meta`.
//! - P2 #26: `GET /api/studio/schedules/structural-framing` and `GET /api/studio/schedules/sheets`
//!   report live active-model structural elements and `w.sheets` even before calling
//!   `POST /api/studio/structural/framing-bays` or `POST /api/studio/sheets`.
//! - P2 #27: `GET /api/studio/analytics/summary` reflects live active-model clash detection
//!   (`coordination_checked_elements`, `coordination_clash_count`, `coordination_clash_free`) and
//!   non-empty `qto_total_cost_summary` even without explicit `coordination_views` or `cost_rates`.
//! - P2 #28: `GET /api/studio/schedules/energy` synthesizes energy spaces from active
//!   `CategoryId::Room` elements + envelope walls/windows when `w.energy_spaces` is empty.
//! - P2 #29: `GET /api/studio/analytical/model` bridges active structural elements into analytical
//!   nodes and members when no manual analytical nodes/members were created yet.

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
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, ParameterEntry, ParameterGroup, ParameterValue, SymbolNameSpec};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, String, StudioState, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave24.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave24-ifc4-ids-health-active-model-parity-key-0123456789").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("qa-admin", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "qa-admin", "qa-admin", Role::Admin, now).expect("admin membership");
    let router = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    (addr, tok, state, dir)
}

async fn http_req(addr: SocketAddr, method: Method, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", "localhost").header("authorization", format!("Bearer {tok}"));
    let req_body = match body {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&v).expect("json"))
        }
        None => Body::empty(),
    };
    let req = builder.body(req_body).expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, bytes)
}

#[tokio::test]
async fn wave24_issue24_ifc4_ids_bcf_parity_and_decomposed_slabs() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Assign a valid material_name to showcase wall transforms so ifc4_design_transfer isolates slab/stair/roof checks cleanly.
    {
        let mut w = state.writer.write().expect("w");
        let wall_ids: std::collections::BTreeSet<u32> =
            w.elements.iter().filter(|e| e.category == CategoryId::Wall).map(|e| e.id).collect();
        for trf in &mut w.element_transforms {
            if wall_ids.contains(&trf.element_id) && trf.material_name.is_empty() {
                trf.material_name = "Cast-in-Place Concrete".to_string();
            }
        }
        let walls_to_add: Vec<(u32, u32, [f64; 3], [f64; 3])> = w
            .elements
            .iter()
            .filter(|e| e.category == CategoryId::Wall && !w.element_transforms.iter().any(|t| t.element_id == e.id))
            .map(|e| (e.id, 0u32, e.bbox.min, e.bbox.max))
            .collect();
        for (wid, pid, bmin, bmax) in walls_to_add {
            w.element_transforms.push(revcraft_rvt_writer::ElementTransformRecord {
                element_id: wid,
                category: CategoryId::Wall,
                partition_id: pid,
                bbox_min_m: [bmin[0] * 0.3048, bmin[1] * 0.3048, bmin[2] * 0.3048],
                bbox_max_m: [bmax[0] * 0.3048, bmax[1] * 0.3048, bmax[2] * 0.3048],
                yaw_rad: 0.0,
                slope_deg: 0.0,
                arc_sagitta_m: 0.0,
                cantilever_m: 0.0,
                material_id: Some(1),
                material_name: "Cast-in-Place Concrete".to_string(),
            });
        }
    }

    // 1. Add a Switchback Stair (Stair + StairRun x2 + StairLanding IFCSLAB .LANDING.)
    let (st_stair, b_stair) = http_req(
        addr,
        Method::POST,
        "/api/studio/stairs",
        &tok,
        Some(json!({
            "name": "Wave24 Main Stair",
            "layout": "switchback",
            "origin_m": [2.0, 2.0],
            "run_width_m": 1.2,
            "story_height_m": 3.2,
            "max_riser_m": 0.175,
            "tread_depth_m": 0.28
        })),
    )
    .await;
    assert_eq!(st_stair, StatusCode::CREATED, "stair create failed: {}", String::from_utf8_lossy(&b_stair));

    // 2. Add a Gable Roof (IFCROOF decomposed into 2 pitched Roof Slope IFCSLAB .ROOF. panels)
    let (st_roof, b_roof) = http_req(
        addr,
        Method::POST,
        "/api/studio/roofs",
        &tok,
        Some(json!({
            "name": "Wave24 Gable Roof",
            "kind": "gable",
            "origin_m": [0.0, 0.0],
            "width_x_m": 12.0,
            "depth_y_m": 8.0,
            "slope_deg": 25.0,
            "thickness_m": 0.25,
            "ridge_axis": "x"
        })),
    )
    .await;
    assert_eq!(st_roof, StatusCode::CREATED, "roof create failed: {}", String::from_utf8_lossy(&b_roof));

    // 3. Export enriched IFC4
    let (st_ifc, b_ifc) = http_req(addr, Method::GET, "/api/studio/export/ifc4", &tok, None).await;
    assert_eq!(st_ifc, StatusCode::OK);
    let ifc_text = String::from_utf8(b_ifc).expect("utf8 ifc4");
    assert!(ifc_text.contains(".LANDING."), "exported IFC4 must include StairLanding IFCSLAB");
    assert!(ifc_text.contains("Roof Slope"), "exported IFC4 must include pitched Roof Slope IFCSLAB");

    // 4. IDS-BCF with explicit exported ifc_text must pass with 0 BCF errors
    let (st_bcf_exp, b_bcf_exp) = http_req(
        addr,
        Method::POST,
        "/api/studio/export/ids-bcf",
        &tok,
        Some(json!({ "preset": "ifc4_design_transfer", "ifc_text": ifc_text })),
    )
    .await;
    assert_eq!(st_bcf_exp, StatusCode::OK);
    let bcf_exp: Value = serde_json::from_slice(&b_bcf_exp).expect("bcf json");
    assert_eq!(
        bcf_exp["ids_passed"].as_bool(),
        Some(true),
        "exported IFC4 must pass ifc4_design_transfer IDS with 0 topics, got: {bcf_exp}"
    );
    assert_eq!(bcf_exp["topic_count"].as_u64(), Some(0));

    // 5. Parity: POST /api/studio/audit/ids without ifc_text must evaluate the exact same enriched IFC4
    //    (same checked entity count on IDS-DTV-02 Slabs/Columns/Beams as explicit ifc_text)
    let (st_aud_exp, b_aud_exp) = http_req(
        addr,
        Method::POST,
        "/api/studio/audit/ids",
        &tok,
        Some(json!({ "preset": "ifc4_design_transfer", "ifc_text": ifc_text })),
    )
    .await;
    let (st_aud_imp, b_aud_imp) =
        http_req(addr, Method::POST, "/api/studio/audit/ids", &tok, Some(json!({ "preset": "ifc4_design_transfer" }))).await;
    assert_eq!(st_aud_exp, StatusCode::OK);
    assert_eq!(st_aud_imp, StatusCode::OK);
    let aud_exp: Value = serde_json::from_slice(&b_aud_exp).expect("aud_exp");
    let aud_imp: Value = serde_json::from_slice(&b_aud_imp).expect("aud_imp");
    assert_eq!(
        aud_imp["specifications"][1]["applicable_count"], aud_exp["specifications"][1]["applicable_count"],
        "implicit audit/ids must evaluate enriched IFC4 (including Roof Slope IFCSLABs), not bare writer.export_ifc4()"
    );
}

#[tokio::test]
async fn wave24_issue25_revit_health_audit_parity() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Seed an active shared Stair parent container (placed=false, registered in symbol_names)
    // and set a Mark parameter directly in w.parameters on a Wall.
    {
        let mut w = state.writer.write().expect("w");
        let stair_sym_id = 99001u32;
        w.elements.push(ElementSpec {
            id: stair_sym_id,
            category: CategoryId::Stair,
            placed: false,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [10.0, 4.0, 10.0] },
            refs: vec![],
        });
        w.symbol_names.push(SymbolNameSpec {
            symbol_id: stair_sym_id,
            category: CategoryId::Stair,
            name: "Monolithic Stair: Cast-In-Place".to_string(),
        });
        if let Some(wall) = w.elements.iter().find(|e| e.placed && e.category == CategoryId::Wall) {
            let wall_id = wall.id;
            w.parameters.push(ParameterEntry {
                element_id: wall_id,
                name: "Mark".to_string(),
                group: ParameterGroup::IdentityData,
                value: ParameterValue::Text("W-24-TEST".to_string()),
                is_shared: false,
                shared_guid: None,
            });
        }
    }

    let (st_r, b_r) = http_req(addr, Method::GET, "/api/studio/audit/revit-health", &tok, None).await;
    let (st_m, b_m) = http_req(addr, Method::GET, "/api/studio/audit/model-health", &tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    assert_eq!(st_m, StatusCode::OK);
    let revit_h: Value = serde_json::from_slice(&b_r).expect("revit-health");
    let model_h: Value = serde_json::from_slice(&b_m).expect("model-health");

    assert_eq!(
        revit_h["unplaced_elements"].as_u64(),
        Some(0),
        "revit-health must not count active Stair shared symbols as unplaced: {revit_h}"
    );
    assert_eq!(
        revit_h["unplaced_elements"].as_u64(),
        model_h["statistics"]["unplaced_elements"].as_u64(),
        "revit-health and model-health must agree on unplaced_elements"
    );
}

#[tokio::test]
async fn wave24_issue26_active_model_structural_and_sheet_schedules() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Ensure showcase model has structural columns/beams/floors in w.elements without cat.framing_bays
    {
        let mut w = state.writer.write().expect("w");
        w.elements.push(ElementSpec {
            id: 98101,
            category: CategoryId::StructuralColumn,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.5, 1.5, 12.0] },
            refs: vec![],
        });
        w.elements.push(ElementSpec {
            id: 98102,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 11.0], max: [20.0, 1.0, 12.5] },
            refs: vec![],
        });
    }

    let (st_f, b_f) = http_req(addr, Method::GET, "/api/studio/schedules/structural-framing", &tok, None).await;
    assert_eq!(st_f, StatusCode::OK);
    let framing: Value = serde_json::from_slice(&b_f).expect("framing");
    assert!(
        framing["total_columns"].as_u64().unwrap_or(0) >= 1 && framing["total_beams"].as_u64().unwrap_or(0) >= 1,
        "structural-framing schedule must synthesize from active model elements: {framing}"
    );
    assert!(framing["total_concrete_volume_m3"].as_f64().unwrap_or(0.0) > 0.0);

    let (st_s, b_s) = http_req(addr, Method::GET, "/api/studio/schedules/sheets", &tok, None).await;
    assert_eq!(st_s, StatusCode::OK);
    let sheets: Value = serde_json::from_slice(&b_s).expect("sheets");
    assert!(
        sheets["total_sheets"].as_u64().unwrap_or(0) >= 1 && sheets["active_sheets"].as_u64().unwrap_or(0) >= 1,
        "sheets schedule must include active w.sheets even when cat.sheets is empty: {sheets}"
    );
}

#[tokio::test]
async fn wave24_issue27_analytics_summary_clashes_and_qto_parity() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Clear coordination_views and add two clearly overlapping cross-discipline elements (Wall vs StructuralColumn)
    {
        let mut w = state.writer.write().expect("w");
        w.coordination_views.clear();
        w.cost_rates.clear();
        w.elements.push(ElementSpec {
            id: 98201,
            category: CategoryId::Wall,
            placed: true,
            bbox: FeetBox { min: [5.0, 5.0, 0.0], max: [15.0, 6.0, 10.0] },
            refs: vec![],
        });
        w.elements.push(ElementSpec {
            id: 98202,
            category: CategoryId::Duct,
            placed: true,
            bbox: FeetBox { min: [8.0, 4.0, 4.0], max: [10.0, 8.0, 6.0] },
            refs: vec![],
        });
    }

    let (st_c, b_c) = http_req(addr, Method::GET, "/api/studio/clashes", &tok, None).await;
    let (st_a, b_a) = http_req(addr, Method::GET, "/api/studio/analytics/summary", &tok, None).await;
    assert_eq!(st_c, StatusCode::OK);
    assert_eq!(st_a, StatusCode::OK);
    let clashes: Value = serde_json::from_slice(&b_c).expect("clashes");
    let analytics: Value = serde_json::from_slice(&b_a).expect("analytics");

    let live_clash_count = clashes["total_clashes"].as_u64().unwrap_or(0);
    assert!(live_clash_count >= 1, "expected live clash between wall and duct");
    assert!(
        analytics["coordination_checked_elements"].as_u64().unwrap_or(0) > 0,
        "analytics summary must check active elements when coordination_views is empty: {analytics}"
    );
    assert_eq!(
        analytics["coordination_clash_count"].as_u64(),
        Some(live_clash_count),
        "analytics coordination_clash_count must match /api/studio/clashes: {analytics}"
    );
    assert_eq!(analytics["coordination_clash_free"].as_bool(), Some(false));
    assert!(
        !analytics["qto_total_cost_summary"].as_str().unwrap_or("").trim().is_empty(),
        "analytics qto_total_cost_summary must not be empty when active model has elements: {analytics}"
    );
}

#[tokio::test]
async fn wave24_issue28_energy_schedule_synthesizes_from_active_rooms() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Clear explicit energy_spaces; keep active model Rooms + Walls + Windows
    {
        let mut w = state.writer.write().expect("w");
        w.energy_spaces.clear();
        w.elements.push(ElementSpec {
            id: 98301,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [20.0, 15.0, 10.0] },
            refs: vec![],
        });
    }

    let (st_e, b_e) = http_req(addr, Method::GET, "/api/studio/schedules/energy", &tok, None).await;
    assert_eq!(st_e, StatusCode::OK);
    let energy: Value = serde_json::from_slice(&b_e).expect("energy");
    assert!(
        energy["space_count"].as_u64().unwrap_or(0) >= 1,
        "energy schedule must synthesize spaces from active Rooms when energy_spaces is empty: {energy}"
    );
    assert!(energy["total_conditioned_area_m2"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(energy["eui_kwh_m2_yr"].as_f64().unwrap_or(0.0) > 0.0);
}

#[tokio::test]
async fn wave24_issue29_analytical_model_bridges_active_structure() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Clear explicit analytical nodes/members; ensure active columns & beams exist
    {
        let mut w = state.writer.write().expect("w");
        w.analytical_nodes.clear();
        w.analytical_members.clear();
        w.elements.push(ElementSpec {
            id: 98401,
            category: CategoryId::StructuralColumn,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.5, 1.5, 12.0] },
            refs: vec![],
        });
        w.elements.push(ElementSpec {
            id: 98402,
            category: CategoryId::Beam,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 11.0], max: [20.0, 1.0, 12.5] },
            refs: vec![],
        });
    }

    let (st_an, b_an) = http_req(addr, Method::GET, "/api/studio/analytical/model", &tok, None).await;
    assert_eq!(st_an, StatusCode::OK);
    let an: Value = serde_json::from_slice(&b_an).expect("analytical");
    assert!(
        an["summary"]["node_count"].as_u64().unwrap_or(0) >= 2 && an["summary"]["member_count"].as_u64().unwrap_or(0) >= 1,
        "analytical model must bridge active structural elements when manual analytical_nodes/members are empty: {an}"
    );
    assert!(!an["nodes"].as_array().unwrap().is_empty());
    assert!(!an["members"].as_array().unwrap().is_empty());
    assert!(an["summary"]["total_member_length_m"].as_f64().unwrap_or(0.0) > 0.0);
}
