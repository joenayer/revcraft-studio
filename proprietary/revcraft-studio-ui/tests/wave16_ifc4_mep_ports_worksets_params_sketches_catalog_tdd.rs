//! Wave 16 TDD: IFC4 MEP Network Port Topology (`IfcDistributionPort` + `IfcRelNests` +
//! `IfcRelConnectsPorts` + `IfcDistributionSystem` metadata), Worksharing Worksets &
//! Collaboration History (`IfcGroup` + `IfcRelAssignsToGroup` + `RevCraft_Workset` /
//! `RevCraft_WorksharingHistory`), Shared & Custom Instance Parameters + Room Identities
//! (`RevCraft_SharedParameters` / `RevCraft_CustomParameters` / `RevCraft_RoomIdentity`),
//! 2D Sketch Lines (`IfcAnnotation` + `Curve2D` Line/Arc), and Parametric Family Type Catalog.
//!
//! Verifies end-to-end via Studio HTTP `/api/studio/export/ifc4` and
//! `/api/studio/audit/ifc4-validation`, plus `REVCRAFT_WAVE16_DUMP_IFC`
//! for live `ifcopenshell 0.9.0.post1` validation (`express_rules=True` -> 0 findings
//! + 100% OpenCASCADE 3D OK).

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
use revcraft_rvt_writer::{
    CategoryId, DuctSpec, ElementSpec, FamilyTypeCatalog, FeetBox, MepSystemClassification, MepSystemEdgeSpec, MepSystemSpec,
    MepSystemTypeSpec, ParameterEntry, ParameterGroup, ParameterValue, RoomIdentitySpec, SketchLineSpec, TypeCatalogColumn,
    TypeCatalogParamType, TypeCatalogRow, WallCurve,
};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave16.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave16-ifc4-mep-ports-worksets-params-sketches-catalog").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave16-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave16-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave16-admin", "wave16-editor", Role::Editor, now)
        .expect("editor membership");
    let router = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });
    (addr, state, tok, dir)
}

async fn http_call(addr: SocketAddr, method: Method, uri: &str, token: Option<&str>, body: Option<&str>) -> (StatusCode, String) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder().method(method).uri(uri).header("host", "localhost");
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = match body {
        Some(b) => builder.header("content-type", "application/json").body(Body::from(b.to_string())).expect("req"),
        None => builder.body(Body::empty()).expect("req"),
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn seed_wave16_fixtures(state: &StudioState) {
    let mut w = state.writer.write().expect("writer lock");
    let existing_wall_id = w.wall_geometries.first().map(|wl| wl.element_id).unwrap_or(16101);
    let level_id = w.levels.first().map(|l| l.id).unwrap_or(1);

    // 24a. MEP Network Port Topology & System Metadata
    w.add_element(ElementSpec {
        id: 16101,
        category: CategoryId::Duct,
        placed: true,
        bbox: FeetBox { min: [3.2, 6.0, 8.5], max: [16.4, 7.5, 10.0] },
        refs: vec![u64::from(level_id)],
    });
    w.add_element(ElementSpec {
        id: 16102,
        category: CategoryId::Duct,
        placed: true,
        bbox: FeetBox { min: [16.4, 6.0, 8.5], max: [29.5, 7.5, 10.0] },
        refs: vec![u64::from(level_id)],
    });
    w.ducts.push(DuctSpec {
        id: 16101,
        level_id,
        cable_tray: false,
        round: false,
        start_m: [1.0, 2.0, 2.8],
        end_m: [5.0, 2.0, 2.8],
        width_m: 0.45,
        height_m: 0.30,
    });
    w.ducts.push(DuctSpec {
        id: 16102,
        level_id,
        cable_tray: false,
        round: false,
        start_m: [5.0, 2.0, 2.8],
        end_m: [9.0, 2.0, 2.8],
        width_m: 0.35,
        height_m: 0.30,
    });
    w.mep_system_types.push(MepSystemTypeSpec {
        id: 16201,
        name: "Supply Air Trunk".to_string(),
        abbreviation: "SAT".to_string(),
        classification: MepSystemClassification::SupplyAir,
        color_rgb: Some([0, 140, 255]),
        material_id: None,
        fluid_temp_k: Some(286.15),
    });
    w.mep_systems.push(MepSystemSpec {
        id: 16202,
        name: "AHU-01 Supply Network".to_string(),
        type_id: 16201,
        member_ids: vec![16101, 16102],
        design_flow_l_s: Some(420.0),
        design_load_va: Some(5200.0),
        voltage_v: Some(480.0),
    });
    w.mep_system_edges.push(MepSystemEdgeSpec {
        system_id: 16202,
        from_element_id: 16101,
        from_port: 2,
        to_element_id: 16102,
        to_port: 1,
        flow_l_s: Some(260.0),
    });

    // 24b. Worksharing, Worksets & Collaboration History
    w.info.worksharing = "Central".to_string();
    w.info.central_model_path = "\\\\bim-server\\projects\\showcase_central.rvt".to_string();
    w.info.username = "lead_architect".to_string();
    w.info.author = "RevCraft Studio".to_string();
    w.info.client_app = "RevCraft Studio 2026".to_string();
    w.info.increments = 19;
    w.worksets = vec!["Architecture Shell".to_string(), "MEP Distribution".to_string()];
    w.history_episodes = vec!["Initial Workshared Central".to_string(), "Wave 16 MEP Coordination Sync".to_string()];
    w.partition_assignments.push((existing_wall_id, 0));
    w.partition_assignments.push((16101, 1));
    w.partition_assignments.push((16102, 1));

    // 24c. Shared & Custom Instance Parameters + Room Identities
    w.parameters.push(ParameterEntry {
        element_id: existing_wall_id,
        name: "FireAssemblyCode".to_string(),
        group: ParameterGroup::IdentityData,
        value: ParameterValue::Text("UL-U419-2HR".to_string()),
        is_shared: true,
        shared_guid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_string()),
    });
    w.parameters.push(ParameterEntry {
        element_id: existing_wall_id,
        name: "AcousticRatingSTC".to_string(),
        group: ParameterGroup::IdentityData,
        value: ParameterValue::Integer(58),
        is_shared: true,
        shared_guid: None,
    });
    w.parameters.push(ParameterEntry {
        element_id: existing_wall_id,
        name: "StudSpacingM".to_string(),
        group: ParameterGroup::Dimensions,
        value: ParameterValue::LengthMeters(0.4064),
        is_shared: false,
        shared_guid: None,
    });
    w.room_identities.push(RoomIdentitySpec { element_id: existing_wall_id, number: "A-101".to_string(), name: "Main Atrium".to_string() });

    // 24d. 2D Sketch Lines (Line + Arc)
    w.sketch_lines.push(SketchLineSpec {
        id: 16301,
        owner_id: existing_wall_id,
        level_id,
        bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [12.0, 0.0, 0.0] },
        curve: WallCurve::Line { start_m: [0.0, 0.0, 0.0], end_m: [3.6, 0.0, 0.0] },
    });
    w.sketch_lines.push(SketchLineSpec {
        id: 16302,
        owner_id: existing_wall_id,
        level_id,
        bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [6.0, 6.0, 0.0] },
        curve: WallCurve::Arc {
            centre_m: [2.0, 2.0, 0.0],
            radius_m: 1.5,
            start_angle_rad: 0.0,
            end_angle_rad: std::f64::consts::FRAC_PI_2,
            ccw: true,
        },
    });

    // 24e. Parametric Family Type Catalog
    w.family_type_catalog = Some(FamilyTypeCatalog {
        columns: vec![
            TypeCatalogColumn {
                name: "Width".to_string(),
                param_type: TypeCatalogParamType::Length,
                units: Some("MILLIMETERS".to_string()),
            },
            TypeCatalogColumn {
                name: "Height".to_string(),
                param_type: TypeCatalogParamType::Length,
                units: Some("MILLIMETERS".to_string()),
            },
        ],
        rows: vec![
            TypeCatalogRow { type_name: "915x2134".to_string(), values: vec!["915".to_string(), "2134".to_string()] },
            TypeCatalogRow { type_name: "1067x2134".to_string(), values: vec!["1067".to_string(), "2134".to_string()] },
        ],
    });
}

#[tokio::test]
async fn wave16_mep_port_topology_and_system_metadata_over_http() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave16_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("=IFCDISTRIBUTIONPORT("), "missing IfcDistributionPort");
    assert!(ifc.contains(".SOURCE.,.DUCT.,.VENTILATION."), "missing SOURCE DUCT VENTILATION port");
    assert!(ifc.contains(".SINK.,.DUCT.,.VENTILATION."), "missing SINK DUCT VENTILATION port");
    assert!(ifc.contains("=IFCRELNESTS("), "missing IfcRelNests for ports");
    assert!(ifc.contains("=IFCRELCONNECTSPORTS("), "missing IfcRelConnectsPorts");
    assert!(ifc.contains("'MepEdge:16202:16101:2->16102:1'"), "missing MepEdge name");
    assert!(ifc.contains("'RevCraft_MepPortFlow'"), "missing RevCraft_MepPortFlow");
    assert!(ifc.contains("'RevCraft_MepSystemMetadata'"), "missing RevCraft_MepSystemMetadata");
    assert!(!ifc.contains("=IFCBUILDINGELEMENTPROXY("), "zero proxy fallback");
}

#[tokio::test]
async fn wave16_worksets_history_and_shared_parameters_over_http() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave16_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("'Workset 0 - Architecture Shell'"), "missing Architecture Shell workset");
    assert!(ifc.contains("'Workset 1 - MEP Distribution'"), "missing MEP Distribution workset");
    assert!(ifc.contains("'RevCraft_Workset'"), "missing RevCraft_Workset pset");
    assert!(ifc.contains("'RevCraft_WorksharingHistory'"), "missing RevCraft_WorksharingHistory pset");
    assert!(ifc.contains("'RevCraft_SharedParameters'"), "missing RevCraft_SharedParameters pset");
    assert!(ifc.contains("'FireAssemblyCode','aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee',IFCTEXT('UL-U419-2HR')"), "missing shared GUID param");
    assert!(ifc.contains("'RevCraft_CustomParameters'"), "missing RevCraft_CustomParameters pset");
    assert!(ifc.contains("'RevCraft_RoomIdentity'"), "missing RevCraft_RoomIdentity pset");
}

#[tokio::test]
async fn wave16_sketch_lines_and_family_type_catalog_over_http() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave16_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("'Sketch Line 16301'"), "missing Line sketch annotation");
    assert!(ifc.contains("'Sketch Line 16302'"), "missing Arc sketch annotation");
    assert!(ifc.contains("'RevCraft_SketchLine'"), "missing RevCraft_SketchLine pset");
    assert!(ifc.contains("'CurveKind',$,IFCLABEL('Arc')"), "missing Arc curve kind");
    assert!(ifc.contains("'Family Type Catalog'"), "missing Family Type Catalog group");
    assert!(ifc.contains("'RevCraft_FamilyTypeCatalog'"), "missing RevCraft_FamilyTypeCatalog pset");
}

#[tokio::test]
async fn wave16_full_scene_export_for_live_ifcopenshell_and_zero_errors() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave16_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE16_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc).expect("dump wave16 ifc");
    }

    let (vst, vbody) = http_call(addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&tok), None).await;
    assert_eq!(vst, StatusCode::OK, "audit failed: {vbody}");
    let v: Value = serde_json::from_str(&vbody).expect("json");
    assert_eq!(v["error_count"].as_u64(), Some(0), "expected 0 Stage 3 validation errors: {vbody}");
    assert_eq!(v["valid"].as_bool(), Some(true), "expected Stage 3 validation valid=true: {vbody}");
}
