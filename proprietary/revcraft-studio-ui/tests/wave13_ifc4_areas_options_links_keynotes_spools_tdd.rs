//! Wave 13 TDD: IFC4 Area Plans & IBC Egress Occupancy (`IfcSpatialZone` + `IfcZone`),
//! Design Options (`IfcGroup` + `RevCraft_DesignOption`), Linked Revit Models
//! (`IfcDocumentInformation` / `IfcDocumentReference`), CSI MasterFormat Keynotes
//! (`IfcClassification` / nested `IfcClassificationReference`), and Fabrication Spools
//! (`IfcGroup` + `RevCraft_FabricationSpool`).
//!
//! Verifies end-to-end via the Studio HTTP `/api/studio/export/ifc4` and
//! `/api/studio/audit/ifc4-validation` endpoints, plus `REVCRAFT_WAVE13_DUMP_IFC`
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
    AreaSchemeKind, AreaSchemeSpec, AreaSpec, CategoryId, DesignOptionSetSpec, DesignOptionSpec, ElementDesignOptionSpec, ElementSpec,
    FabricationDiscipline, FabricationSpoolSpec, FabricationStatus, FeetBox, KeynoteEntrySpec, KeynoteNumbering, KeynoteTagSpec,
    LinkPositioning, OccupancyGroup, RvtLinkSpec, Transform3D,
};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave13.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave13-ifc4-areas-options-links-keynotes-spools").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave13-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave13-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave13-admin", "wave13-editor", Role::Editor, now)
        .expect("editor role");
    let app = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state, tok, dir)
}

async fn http_req(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}"));
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let req = builder.body(req_body).expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

async fn export_ifc4(addr: SocketAddr, tok: &str) -> String {
    let (st, v) = http_req(addr, Method::GET, "/api/studio/export/ifc4", tok, None).await;
    assert_eq!(st, StatusCode::OK, "export ifc4 failed: {v}");
    v["raw"].as_str().or_else(|| v["step_text"].as_str()).expect("step_text string").to_string()
}

fn seed_full_wave13_scene(state: &StudioState) {
    let mut g = state.writer.write().expect("writer lock");
    let lvl_id = g.levels.first().map(|l| l.id).unwrap_or(100);
    let wall_id = g.elements.iter().find(|e| e.category == CategoryId::Wall).map(|e| e.id).unwrap_or(200);

    // Add a deterministic 10 ft (3.048 m) chilled-water pipe for fabrication spool mass verification
    let pipe_id = 9101;
    g.elements.push(ElementSpec {
        id: pipe_id,
        category: CategoryId::Pipe,
        placed: true,
        bbox: FeetBox { min: [2.0, 2.0, 9.0], max: [12.0, 2.5, 9.5] }, // max dim = 10 ft = 3.048 m
        refs: vec![],
    });

    // 1. Area Plan Schemes & IBC Egress Occupancy Areas
    g.area_schemes.push(AreaSchemeSpec {
        id: 9200,
        name: "BOMA Rentable".to_string(),
        kind: AreaSchemeKind::RentableBoma,
        description: "BOMA 2017 Office Rentable Area Plan".to_string(),
    });
    g.areas.push(AreaSpec {
        id: 9201,
        scheme_id: 9200,
        level_id: lvl_id,
        name: "West Open Office".to_string(),
        number: "A-101".to_string(),
        occupancy: OccupancyGroup::Business, // default 13.94 m^2/person
        custom_load_factor_m2_per_person: None,
        boundary_m: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]], // 80.0 m^2, perim 36.0 m, occ = ceil(80/13.94) = 6
        elevation_m: 0.0,
        partition_id: None,
    });
    g.areas.push(AreaSpec {
        id: 9202,
        scheme_id: 9200,
        level_id: lvl_id,
        name: "Main Assembly Hall".to_string(),
        number: "A-102".to_string(),
        occupancy: OccupancyGroup::AssemblyConcentrated, // default 0.65 m^2/person
        custom_load_factor_m2_per_person: Some(1.0),     // custom override -> ceil(50/1.0) = 50
        boundary_m: vec![[12.0, 0.0], [22.0, 0.0], [22.0, 5.0], [12.0, 5.0]], // 50.0 m^2, perim 30.0 m
        elevation_m: 0.0,
        partition_id: None,
    });

    // 2. Design Options
    g.design_option_sets.push(DesignOptionSetSpec { id: 9300, name: "Envelope Facade".to_string() });
    g.design_options.push(DesignOptionSpec { id: 9301, set_id: 9300, name: "Option A - Unitized Glass".to_string(), is_primary: true });
    g.design_options.push(DesignOptionSpec { id: 9302, set_id: 9300, name: "Option B - Precast Cladding".to_string(), is_primary: false });
    g.element_design_options.push(ElementDesignOptionSpec { element_id: wall_id, design_option_id: 9301 });

    // 3. Linked Revit Models
    g.rvt_links.push(RvtLinkSpec {
        id: 9400,
        link_type_id: 9401,
        name: "Structural_Tower.rvt".to_string(),
        relative_path: "links/Structural_Tower.rvt".to_string(),
        positioning: LinkPositioning::BySharedCoordinates,
        transform: Transform3D::translate_m([15.0, -5.0, 0.0]),
        local_bounds_m: [0.0, 0.0, 0.0, 40.0, 25.0, 18.0],
        pinned: true,
        room_bounding: true,
        partition_id: None,
    });

    // 4. CSI MasterFormat Keynotes (hierarchical parent -> child)
    g.keynote_entries.push(KeynoteEntrySpec { key: "03 00 00".to_string(), text: "Concrete".to_string(), parent_key: None });
    g.keynote_entries.push(KeynoteEntrySpec {
        key: "03 30 00".to_string(),
        text: "Cast-in-Place Concrete".to_string(),
        parent_key: Some("03 00 00".to_string()),
    });
    g.keynote_tags.push(KeynoteTagSpec {
        id: 9500,
        view_id: 1,
        host_element_id: Some(wall_id),
        keynote_key: "03 30 00".to_string(),
        head_xy_m: [4.0, 2.0],
        leader_end_xy_m: Some([2.0, 0.5]),
        numbering: KeynoteNumbering::ByKeynote,
        partition_id: None,
    });

    // 5. Fabrication Spools
    g.fabrication_spools.push(FabricationSpoolSpec {
        id: 9600,
        spool_code: "SP-CHW-01".to_string(),
        name: "Chilled Water Riser Header".to_string(),
        discipline: FabricationDiscipline::Piping,
        status: FabricationStatus::IssuedForFab,
        material_grade: "ASTM A53 Gr. B".to_string(),
        member_element_ids: vec![pipe_id],
        shop_weld_count: 8,
        field_weld_count: 2,
        unit_weight_kg_per_m: 20.0, // 3.048 m * 20.0 = 60.9600 kg
    });
}

#[tokio::test]
async fn wave13_area_plans_and_ibc_egress_occupancy_export() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_full_wave13_scene(&state);
    let step = export_ifc4(addr, &tok).await;

    assert!(step.contains("=IFCSPATIALZONE("), "missing IfcSpatialZone");
    assert!(step.contains("'West Open Office'"), "missing West Open Office zone");
    assert!(step.contains("'Main Assembly Hall'"), "missing Main Assembly Hall zone");
    assert!(step.contains("'BuildingSpatialZones'"), "missing IfcRelAggregates BuildingSpatialZones");
    assert!(step.contains("=IFCZONE(") && step.contains("'BOMA Rentable'"), "missing BOMA Rentable IfcZone");
    assert!(step.contains("'AreaSchemeZones'"), "missing AreaSchemeZones IfcRelAssignsToGroup");
    // Analytic numeric checks:
    // West Open Office: 10*8 = 80.0000 m^2, perim = 36.0000 m, height = 3.0000 m, vol = 240.0000 m^3, occ = ceil(80/13.94) = 6
    assert!(step.contains("IFCQUANTITYAREA('NetFloorArea',$,$,80.0000,$)"), "exact NetFloorArea 80.0000");
    assert!(step.contains("IFCQUANTITYLENGTH('GrossPerimeter',$,$,36.0000,$)"), "exact GrossPerimeter 36.0000");
    assert!(step.contains("IFCQUANTITYVOLUME('GrossVolume',$,$,240.0000,$)"), "exact GrossVolume 240.0000");
    assert!(step.contains("IFCPROPERTYSINGLEVALUE('OccupantLoad',$,IFCCOUNTMEASURE(6),$)"), "exact Business OccupantLoad=6");
    // Main Assembly Hall: 10*5 = 50.0000 m^2, custom load factor 1.0000 -> occ = 50
    assert!(step.contains("IFCQUANTITYAREA('NetFloorArea',$,$,50.0000,$)"), "exact NetFloorArea 50.0000");
    assert!(
        step.contains("IFCPROPERTYSINGLEVALUE('LoadFactorM2PerPerson',$,IFCAREAMEASURE(1.0000),$)"),
        "exact custom LoadFactorM2PerPerson 1.0000"
    );
    assert!(step.contains("IFCPROPERTYSINGLEVALUE('OccupantLoad',$,IFCCOUNTMEASURE(50),$)"), "exact custom OccupantLoad=50");
    assert!(step.contains("'Pset_ZoneCommon'"), "missing standard Pset_ZoneCommon");
    assert!(step.contains("'RevCraft_AreaOccupancy'"), "missing custom RevCraft_AreaOccupancy");
}

#[tokio::test]
async fn wave13_design_options_rvt_links_and_csi_keynotes_export() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_full_wave13_scene(&state);
    let step = export_ifc4(addr, &tok).await;

    // Design Options
    assert!(step.contains("'Envelope Facade :: Option A - Unitized Glass'"), "missing primary design option group");
    assert!(step.contains("'Envelope Facade :: Option B - Precast Cladding'"), "missing secondary design option group");
    assert!(step.contains("'RevCraft_DesignOption'"), "missing RevCraft_DesignOption");
    assert!(step.contains("'DesignOptionMembers'"), "missing DesignOptionMembers IfcRelAssignsToGroup");

    // Linked Revit Models
    assert!(
        step.contains("IFCDOCUMENTINFORMATION('RVTLINK-9400','Structural_Tower.rvt'"),
        "missing IfcDocumentInformation for Structural_Tower.rvt"
    );
    assert!(
        step.contains("IFCDOCUMENTREFERENCE('links/Structural_Tower.rvt','RVTLINK-9400',$,'"),
        "missing WR1-compliant IfcDocumentReference (Name=$)"
    );
    assert!(step.contains("'RevitLink'"), "missing IfcRelAssociatesDocument RevitLink");

    // CSI MasterFormat Keynotes
    assert!(step.contains("'CSI MasterFormat Keynotes'"), "missing CSI MasterFormat Keynotes IfcClassification");
    assert!(step.contains("IFCCLASSIFICATIONREFERENCE($,'03 00 00','Concrete',"), "missing CSI parent 03 00 00");
    assert!(step.contains("IFCCLASSIFICATIONREFERENCE($,'03 30 00','Cast-in-Place Concrete',"), "missing CSI child 03 30 00");
    assert!(step.contains("'KeynoteRef'"), "missing KeynoteRef IfcRelAssociatesClassification");
}

#[tokio::test]
async fn wave13_fabrication_spools_export_with_exact_mass() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_full_wave13_scene(&state);
    let step = export_ifc4(addr, &tok).await;

    assert!(step.contains("'SP-CHW-01 - Chilled Water Riser Header'"), "missing FabricationSpool IfcGroup");
    assert!(step.contains("'RevCraft_FabricationSpool'"), "missing RevCraft_FabricationSpool");
    assert!(step.contains("IFCIDENTIFIER('SP-CHW-01')"), "missing SpoolCode");
    assert!(step.contains("IFCLABEL('ASTM A53 Gr. B')"), "missing MaterialGrade");
    assert!(step.contains("IFCPROPERTYSINGLEVALUE('ShopWeldCount',$,IFCCOUNTMEASURE(8),$)"), "missing ShopWeldCount=8");
    assert!(step.contains("IFCPROPERTYSINGLEVALUE('FieldWeldCount',$,IFCCOUNTMEASURE(2),$)"), "missing FieldWeldCount=2");
    // 10 ft = 3.048 m * 20.0 kg/m = 60.9600 kg
    assert!(step.contains("IFCMASSMEASURE(60.9600)"), "exact spool estimated mass 60.9600 kg");
    assert!(step.contains("'FabricationSpoolMembers'"), "missing FabricationSpoolMembers IfcRelAssignsToGroup");
    assert!(step.contains("IFCSIUNIT(*,.MASSUNIT.,.KILO.,.GRAM.)"), "missing kg MASSUNIT");
}

#[tokio::test]
async fn wave13_full_scene_validation_audit_and_dump_for_ifcopenshell() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_full_wave13_scene(&state);

    let step = export_ifc4(addr, &tok).await;
    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE13_DUMP_IFC") {
        std::fs::write(&dump_path, &step).expect("write wave13 dump ifc");
    }

    let (st, audit) = http_req(addr, Method::GET, "/api/studio/audit/ifc4-validation", &tok, None).await;
    assert_eq!(st, StatusCode::OK, "ifc4 validation audit failed: {audit}");
    assert_eq!(audit["valid"].as_bool(), Some(true), "ifc4 audit must pass: {audit}");
    assert_eq!(audit["error_count"].as_u64(), Some(0), "ifc4 audit error_count must be 0: {audit}");
    assert_eq!(audit["warning_count"].as_u64(), Some(0), "ifc4 audit warning_count must be 0: {audit}");
}
