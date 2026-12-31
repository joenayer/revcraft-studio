//! Wave 9 TDD: IFC4 Georeferencing (IfcProjectedCRS + IfcMapConversion),
//! Structural Profile & Material Fidelity (IfcMaterialProfileSetUsage +
//! IfcIShapeProfileDef / IfcRectangleHollowProfileDef + IfcMaterialConstituentSet),
//! and Construction Phasing / Work Plans (IfcWorkPlan / IfcTask / IfcRelAssignsToProcess).

use std::collections::{BTreeMap, BTreeSet};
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
use revcraft_rvt_writer::{ElementPhaseSpec, PhaseSpec, ScheduleTask4DSpec};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave9.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave9-ifc4-georef-profile-phase!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave9-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave9-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave9-admin", "wave9-editor", Role::Editor, now)
        .expect("editor role");
    let app = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state, tok, dir)
}

async fn http_call(addr: SocketAddr, method: Method, uri: &str, tok: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b =
        Request::builder().method(method).uri(uri).header("host", addr.to_string()).header("authorization", format!("Bearer {tok}"));
    let req_body = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = sender.send_request(b.body(req_body).unwrap()).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

async fn req_json(addr: &SocketAddr, method: Method, uri: &str, tok: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, bytes) = http_call(*addr, method, uri, tok, body).await;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

async fn export_ifc4(addr: &SocketAddr, tok: &str) -> String {
    let (status, bytes) = http_call(*addr, Method::GET, "/api/studio/export/ifc4", tok, None).await;
    assert_eq!(status, StatusCode::OK, "export/ifc4 must return 200");
    String::from_utf8(bytes).expect("valid utf8 ifc4")
}

async fn audit_ifc4(addr: &SocketAddr, tok: &str) -> Value {
    let (st, val) = req_json(addr, Method::GET, "/api/studio/audit/ifc4-validation", tok, None).await;
    assert_eq!(st, StatusCode::OK, "audit/ifc4-validation failed: {val}");
    val
}

fn step_entities(ifc: &str) -> BTreeMap<u64, String> {
    let mut out = BTreeMap::new();
    for line in ifc.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('#')
            && let Some((id_s, rhs)) = rest.split_once('=')
            && let Ok(id) = id_s.trim().parse::<u64>()
        {
            out.insert(id, rhs.trim().to_string());
        }
    }
    out
}

fn extract_refs(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(id) = s[start..end].parse::<u64>()
            {
                out.push(id);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

#[tokio::test]
async fn wave9_georeferencing_projected_crs_and_map_conversion() {
    let (app, _state, tok, _dir) = setup_app().await;

    // 1. Default unconfigured project must NOT fabricate Null Island EPSG:3857 georeferencing
    let ifc_default = export_ifc4(&app, &tok).await;
    let ents_default = step_entities(&ifc_default);
    let geom_ctx_ids: Vec<u64> =
        ents_default.iter().filter_map(|(&id, rhs)| rhs.starts_with("IFCGEOMETRICREPRESENTATIONCONTEXT(").then_some(id)).collect();
    assert!(!geom_ctx_ids.is_empty(), "expected IFCGEOMETRICREPRESENTATIONCONTEXT");
    assert!(!ents_default.values().any(|r| r.contains("'EPSG:3857'")), "unconfigured project must not fabricate Null Island EPSG:3857");

    // 2. Configure EPSG:32618 (WGS 84 / UTM 18N) + True North 15 deg
    let (st, _) = req_json(
        &app,
        Method::PUT,
        "/api/studio/coordinates",
        &tok,
        Some(json!({
            "site_name": "Brooklyn Navy Yard Parcel B",
            "project_base_point_m": [0.0, 0.0, 0.0],
            "survey_point_m": [10.0, 20.0, 0.0],
            "shared_origin_easting_m": 586900.0,
            "shared_origin_northing_m": 4505800.0,
            "shared_origin_elevation_m": 4.25,
            "angle_to_true_north_deg": 15.0,
            "crs_epsg": 32618
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let ifc_utm = export_ifc4(&app, &tok).await;
    let ents_utm = step_entities(&ifc_utm);
    let crs_utm: Vec<&String> = ents_utm.values().filter(|r| r.starts_with("IFCPROJECTEDCRS(")).collect();
    let mc_utm: Vec<&String> = ents_utm.values().filter(|r| r.starts_with("IFCMAPCONVERSION(")).collect();
    assert_eq!(crs_utm.len(), 1, "must NOT duplicate IFCPROJECTEDCRS: {crs_utm:?}");
    assert_eq!(mc_utm.len(), 1, "HasCoordinateOperation SET [0:1] must have 1 IFCMAPCONVERSION: {mc_utm:?}");
    assert!(
        crs_utm[0].contains("'EPSG:32618'")
            && crs_utm[0].contains("'WGS84'")
            && crs_utm[0].contains("'EGM96'")
            && crs_utm[0].contains("'UTM'")
            && crs_utm[0].contains("'18N'"),
        "expected enriched EPSG:32618 global WGS84/EGM96/UTM/18N metadata on IFCPROJECTEDCRS: {}",
        crs_utm[0]
    );
    assert!(
        mc_utm[0].starts_with(&format!("IFCMAPCONVERSION(#{},", geom_ctx_ids[0])) && mc_utm[0].contains("0.965926,0.258819"),
        "IFCMAPCONVERSION must bind to geom ctx #{} with cos/sin(15 deg): {}",
        geom_ctx_ids[0],
        mc_utm[0]
    );

    // 3. Configure EPSG:2263 (NAD83 / NY Long Island)
    let (st2, _) = req_json(
        &app,
        Method::PUT,
        "/api/studio/coordinates",
        &tok,
        Some(json!({
            "site_name": "Manhattan Tower Site",
            "shared_origin_easting_m": 988000.0,
            "shared_origin_northing_m": 212000.0,
            "shared_origin_elevation_m": 12.0,
            "angle_to_true_north_deg": 29.0,
            "crs_epsg": 2263
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    let ifc_ny = export_ifc4(&app, &tok).await;
    assert!(
        ifc_ny.contains("'EPSG:2263'") && ifc_ny.contains("'NAD83'") && ifc_ny.contains("'Lambert Conformal Conic'"),
        "expected NAD83 / LCC metadata for EPSG:2263"
    );

    let audit = audit_ifc4(&app, &tok).await;
    assert_eq!(audit["valid"], true, "IFC4 validation failed: {audit}");
    assert_eq!(audit["error_count"], 0);
}

#[tokio::test]
async fn wave9_structural_profiles_and_constituent_materials() {
    let (app, _state, tok, _dir) = setup_app().await;
    // architectural wall + door + window, and curtain wall + mullion.
    let (st_c1, _) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "StructuralColumn",
            "name": "W12x40 Steel Column",
            "x_m": 2.0, "y_m": 2.0, "z_m": 0.0,
            "length_x_m": 0.30, "width_y_m": 0.30, "height_z_m": 3.6
        })),
    )
    .await;
    assert_eq!(st_c1, StatusCode::CREATED);

    let (st_c2, _) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "StructuralColumn",
            "name": "HSS 200x200x10 Tube Column",
            "x_m": 6.0, "y_m": 2.0, "z_m": 0.0,
            "length_x_m": 0.20, "width_y_m": 0.20, "height_z_m": 3.6
        })),
    )
    .await;
    assert_eq!(st_c2, StatusCode::CREATED);

    let (st_bm, _) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Beam",
            "name": "W16x36 Girder",
            "x_m": 2.0, "y_m": 2.0, "z_m": 3.6,
            "length_x_m": 4.0, "width_y_m": 0.20, "height_z_m": 0.40
        })),
    )
    .await;
    assert_eq!(st_bm, StatusCode::CREATED);

    let (st_w, w_val) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Wall",
            "name": "South Facade Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 8.0, "width_y_m": 0.25, "height_z_m": 3.6
        })),
    )
    .await;
    assert_eq!(st_w, StatusCode::CREATED);
    let wall_id = w_val["id"].as_u64().or_else(|| w_val["element"]["id"].as_u64()).unwrap();

    let (st_dr, _) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Door",
            "name": "Main Entry Door",
            "x_m": 1.5, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 0.90, "width_y_m": 0.25, "height_z_m": 2.10
        })),
    )
    .await;
    assert_eq!(st_dr, StatusCode::CREATED);

    let (st_wn, _) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Window",
            "name": "Fixed Clerestory Window",
            "x_m": 4.5, "y_m": 0.0, "z_m": 1.0,
            "length_x_m": 1.50, "width_y_m": 0.25, "height_z_m": 1.20
        })),
    )
    .await;
    assert_eq!(st_wn, StatusCode::CREATED);

    // Add native Curtain Wall via Studio API (registers both writer elements and catalog CurtainWallRecord)
    let (st_cw, cw_val) = req_json(
        &app,
        Method::POST,
        "/api/studio/curtain-walls",
        &tok,
        Some(json!({
            "name": "South Facade Curtain Wall",
            "start_m": [0.0, 5.0],
            "end_m": [6.0, 5.0],
            "height_m": 3.6,
            "bay_count": 2,
            "transom_count": 1
        })),
    )
    .await;
    assert_eq!(st_cw, StatusCode::CREATED, "curtain wall create failed: {cw_val}");
    let _ = wall_id;

    let ifc = export_ifc4(&app, &tok).await;
    let ents = step_entities(&ifc);

    // Verify I-Shape and RectangleHollow profiles + MaterialProfileSetUsage
    assert!(
        ents.values().any(|r| r.starts_with("IFCISHAPEPROFILEDEF(.AREA.,")),
        "expected IFCISHAPEPROFILEDEF for wide-flange steel column/beam"
    );
    assert!(
        ents.values().any(|r| r.starts_with("IFCRECTANGLEHOLLOWPROFILEDEF(.AREA.,")),
        "expected IFCRECTANGLEHOLLOWPROFILEDEF for HSS column and curtain mullion"
    );
    assert!(ents.values().any(|r| r.starts_with("IFCMATERIALPROFILE(")), "expected IFCMATERIALPROFILE");
    assert!(ents.values().any(|r| r.starts_with("IFCMATERIALPROFILESET(")), "expected IFCMATERIALPROFILESET");
    assert!(ents.values().any(|r| r.starts_with("IFCMATERIALPROFILESETUSAGE(")), "expected IFCMATERIALPROFILESETUSAGE");

    // Verify MaterialConstituentSet for Door, Window, CurtainWall
    let csets: Vec<&String> = ents.values().filter(|r| r.starts_with("IFCMATERIALCONSTITUENTSET(")).collect();
    assert!(csets.len() >= 3, "expected >= 3 IFCMATERIALCONSTITUENTSET (Door, Window, CurtainWall), got {}", csets.len());
    let constituents: Vec<&String> = ents.values().filter(|r| r.starts_with("IFCMATERIALCONSTITUENT(")).collect();
    assert!(constituents.len() >= 9, "expected >= 9 IFCMATERIALCONSTITUENTs, got {}", constituents.len());

    // Strict MaxOneMaterialAssociation invariant: no element SID may appear in >1 IFCRELASSOCIATESMATERIAL
    let mut mat_rel_count: BTreeMap<u64, usize> = BTreeMap::new();
    for rhs in ents.values() {
        if let Some(rest) = rhs.strip_prefix("IFCRELASSOCIATESMATERIAL(") {
            // RelatedObjects is the 5th arg: inside the first '('..')' list
            if let Some(l_start) = rest.find('(')
                && let Some(l_end) = rest[l_start..].find(')')
            {
                let obj_list = &rest[l_start + 1..l_start + l_end];
                for sid in extract_refs(obj_list) {
                    *mat_rel_count.entry(sid).or_insert(0) += 1;
                }
            }
        }
    }
    for (sid, cnt) in &mat_rel_count {
        assert_eq!(*cnt, 1, "MaxOneMaterialAssociation violated for #{sid}: appears in {cnt} IFCRELASSOCIATESMATERIAL");
    }

    let audit = audit_ifc4(&app, &tok).await;
    assert_eq!(audit["valid"], true, "IFC4 validation failed: {audit}");
    assert_eq!(audit["error_count"], 0);
}

#[tokio::test]
async fn wave9_construction_phasing_workplan_tasks_and_process_links() {
    let (app, state, tok, _dir) = setup_app().await;

    let (st1, e1) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Wall",
            "name": "Existing Partition Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 4.0, "width_y_m": 0.2, "height_z_m": 3.0
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED);
    let wall1_id = e1["id"].as_u64().or_else(|| e1["element"]["id"].as_u64()).unwrap() as u32;

    let (st2, e2) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "StructuralColumn",
            "name": "New Steel Column",
            "x_m": 5.0, "y_m": 1.0, "z_m": 0.0,
            "length_x_m": 0.3, "width_y_m": 0.3, "height_z_m": 3.5
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    let col2_id = e2["id"].as_u64().or_else(|| e2["element"]["id"].as_u64()).unwrap() as u32;

    // Populate construction phases + element phase assignments + 4D schedule task
    {
        let mut w = state.writer.write().unwrap();
        w.phases = vec![
            PhaseSpec { id: 1, name: "Existing".into(), description: "Existing conditions".into() },
            PhaseSpec { id: 2, name: "Demolition".into(), description: "Selective interior demolition".into() },
            PhaseSpec { id: 3, name: "New Construction".into(), description: "New steel & architectural build".into() },
        ];
        w.element_phases = vec![
            ElementPhaseSpec { element_id: wall1_id, created_phase_id: 1, demolished_phase_id: Some(2) },
            ElementPhaseSpec { element_id: col2_id, created_phase_id: 3, demolished_phase_id: None },
        ];
        w.schedule_tasks_4d = vec![ScheduleTask4DSpec {
            id: 101,
            name: "Erect Structural Steel".into(),
            wbs_code: "05.12.00".into(),
            start_day: 10,
            duration_days: 14,
            predecessor_task_ids: vec![],
            element_ids: vec![col2_id],
            phase_id: Some(3),
            percent_complete: 0.0,
        }];
    }

    let ifc = export_ifc4(&app, &tok).await;
    let ents = step_entities(&ifc);

    let wps: Vec<u64> = ents.iter().filter_map(|(&id, r)| r.starts_with("IFCWORKPLAN(").then_some(id)).collect();
    assert_eq!(wps.len(), 1, "expected exactly 1 IFCWORKPLAN");
    let wp_id = wps[0];

    // Declared on IFCPROJECT via IFCRELDECLARES
    assert!(
        ents.values().any(|r| r.starts_with("IFCRELDECLARES(") && r.contains(&format!("#{wp_id}"))),
        "IFCWORKPLAN #{wp_id} must be declared on IFCPROJECT via IFCRELDECLARES"
    );

    // Existing IFCWORKSCHEDULE + dedicated Construction Phasing IFCWORKSCHEDULE aggregated under IFCWORKPLAN
    let ws_ids: Vec<u64> = ents.iter().filter_map(|(&id, r)| r.starts_with("IFCWORKSCHEDULE(").then_some(id)).collect();
    assert_eq!(ws_ids.len(), 2, "expected 2 IFCWORKSCHEDULE (4D task schedule + Construction Phasing Schedule)");
    let phase_ws_id = ents
        .iter()
        .find_map(|(&id, r)| (r.starts_with("IFCWORKSCHEDULE(") && r.contains("'Construction Phasing Schedule'")).then_some(id))
        .expect("missing Construction Phasing Schedule IFCWORKSCHEDULE");
    assert!(
        ents.values().any(|r| r.starts_with("IFCRELAGGREGATES(")
            && r.contains(&format!("#{wp_id},"))
            && ws_ids.iter().all(|wid| r.contains(&format!("#{wid}")))),
        "all IFCWORKSCHEDULEs must be aggregated under IFCWORKPLAN via IFCRELAGGREGATES"
    );

    // Phase tasks with Existing(.OPERATION./COMPLETED), .DEMOLITION., .CONSTRUCTION.,
    // routed via IfcWorkPlan -> IfcWorkSchedule -> IfcRelAssignsToControl -> IfcTask
    let tasks: Vec<&String> = ents.values().filter(|r| r.starts_with("IFCTASK(")).collect();
    assert!(
        tasks.iter().any(|t| t.contains("'Existing'") && t.contains("'COMPLETED'") && t.contains(".OPERATION.")),
        "Existing phase task must use COMPLETED / .OPERATION."
    );
    assert!(tasks.iter().any(|t| t.contains("'Demolition'") && t.contains(".DEMOLITION.")), "missing Demolition IFCTASK");
    assert!(tasks.iter().any(|t| t.contains("'New Construction'") && t.contains(".CONSTRUCTION.")), "missing New Construction IFCTASK");
    assert!(
        ents.values().any(|r| r.starts_with("IFCRELASSIGNSTOCONTROL(") && r.contains(&format!("#{phase_ws_id})"))),
        "phase IFCTASKs must be assigned to Construction Phasing IFCWORKSCHEDULE #{phase_ws_id} via IFCRELASSIGNSTOCONTROL"
    );
    assert!(
        ents.values().any(|r| r.starts_with("IFCRELSEQUENCE(") && r.contains(".FINISH_START.")),
        "chronological phase tasks must be chained via IFCRELSEQUENCE(.FINISH_START.)"
    );
    let proc_links: Vec<&String> = ents.values().filter(|r| r.starts_with("IFCRELASSIGNSTOPROCESS(")).collect();
    assert!(proc_links.len() >= 2, "expected >= 2 IFCRELASSIGNSTOPROCESS links, got {}", proc_links.len());

    let audit = audit_ifc4(&app, &tok).await;
    assert_eq!(audit["valid"], true, "IFC4 validation failed: {audit}");
    assert_eq!(audit["error_count"], 0);
}

#[tokio::test]
async fn wave9_full_scene_export_for_live_ifcopenshell_and_zero_errors() {
    let (app, state, tok, _dir) = setup_app().await;

    // Georeferencing
    let (st, _) = req_json(
        &app,
        Method::PUT,
        "/api/studio/coordinates",
        &tok,
        Some(json!({
            "site_name": "Wave 9 Full Parity Tower",
            "survey_point_m": [5.0, 10.0, 0.0],
            "shared_origin_easting_m": 586900.0,
            "shared_origin_northing_m": 4505800.0,
            "shared_origin_elevation_m": 3.5,
            "angle_to_true_north_deg": 12.5,
            "crs_epsg": 32618
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Architectural + Structural + Curtain Wall elements
    let (_, w_val) = req_json(
        &app,
        Method::POST,
        "/api/studio/elements",
        &tok,
        Some(json!({
            "category": "Wall",
            "name": "Exterior Wall",
            "x_m": 0.0, "y_m": 0.0, "z_m": 0.0,
            "length_x_m": 10.0, "width_y_m": 0.25, "height_z_m": 3.6
        })),
    )
    .await;
    let wall_id = w_val["id"].as_u64().or_else(|| w_val["element"]["id"].as_u64()).unwrap();

    for payload in [
        json!({ "category": "StructuralColumn", "name": "W14x48 Column", "x_m": 1.0, "y_m": 4.0, "z_m": 0.0, "length_x_m": 0.35, "width_y_m": 0.35, "height_z_m": 3.6 }),
        json!({ "category": "StructuralColumn", "name": "HSS 150x150 Column", "x_m": 9.0, "y_m": 4.0, "z_m": 0.0, "length_x_m": 0.15, "width_y_m": 0.15, "height_z_m": 3.6 }),
        json!({ "category": "Beam", "name": "W18x50 Roof Beam", "x_m": 1.0, "y_m": 4.0, "z_m": 3.6, "length_x_m": 8.0, "width_y_m": 0.20, "height_z_m": 0.45 }),
        json!({ "category": "Door", "name": "Lobby Door", "x_m": 2.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 1.0, "width_y_m": 0.25, "height_z_m": 2.2 }),
        json!({ "category": "Window", "name": "Curtain Window", "x_m": 5.5, "y_m": 0.0, "z_m": 1.0, "length_x_m": 2.0, "width_y_m": 0.25, "height_z_m": 1.5 }),
    ] {
        let (st_e, _) = req_json(&app, Method::POST, "/api/studio/elements", &tok, Some(payload)).await;
        assert_eq!(st_e, StatusCode::CREATED);
    }

    let (st_cw, cw_val) = req_json(
        &app,
        Method::POST,
        "/api/studio/curtain-walls",
        &tok,
        Some(json!({
            "name": "Tower Curtain Wall",
            "start_m": [0.0, 6.0],
            "end_m": [8.0, 6.0],
            "height_m": 3.6,
            "bay_count": 2,
            "transom_count": 1
        })),
    )
    .await;
    assert_eq!(st_cw, StatusCode::CREATED, "curtain wall create failed: {cw_val}");

    {
        let mut w = state.writer.write().unwrap();
        w.phases = vec![
            PhaseSpec { id: 1, name: "Existing".into(), description: "Site baseline".into() },
            PhaseSpec { id: 2, name: "New Construction".into(), description: "Superstructure & envelope".into() },
        ];
        w.element_phases = vec![ElementPhaseSpec { element_id: wall_id as u32, created_phase_id: 2, demolished_phase_id: None }];
    }

    let ifc = export_ifc4(&app, &tok).await;
    if let Ok(path) = std::env::var("REVCRAFT_WAVE9_DUMP_IFC") {
        std::fs::write(&path, &ifc).expect("write wave9 dump ifc");
    }

    // GlobalId uniqueness (IfcRoot.UR1)
    let mut guids = BTreeSet::new();
    for line in ifc.lines() {
        let t = line.trim();
        if let Some((_, rhs)) = t.split_once('=')
            && let Some(open) = rhs.find('(')
        {
            let first = rhs[open + 1..].split(',').next().unwrap_or("").trim();
            if first.starts_with('\'') && first.ends_with('\'') && first.len() == 24 {
                assert!(guids.insert(first.to_string()), "duplicate GlobalId: {first}");
            }
        }
    }

    let audit = audit_ifc4(&app, &tok).await;
    assert_eq!(audit["valid"], true, "IFC4 validation failed: {audit}");
    assert_eq!(audit["error_count"], 0);
}
