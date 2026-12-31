//! Wave 12 TDD: IFC4 Reinforcing Bars, Structural Steel Connections/Assemblies/Model Groups,
//! and True 3D TIN Toposurface Tessellation + Site Quantities.
//!
//! Verifies end-to-end via the Studio HTTP `/api/studio/export/ifc4` and
//! `/api/studio/audit/ifc4-validation` endpoints:
//! 1. Reinforcing bar engineering fields (`SteelGrade`, `NominalDiameter`, `CrossSectionArea`,
//!    `BarLength`, `BarSurface=.TEXTURED.`), `Qto_ReinforcingElementBaseQuantities` (`Length`,
//!    `Weight` with kg `MASSUNIT`), `Pset_ReinforcingBarPitchOfSteel`, and `IfcRelConnectsElements`
//!    linking rebar to its concrete host.
//! 2. Structural steel connections (`NominalLength`, `Pset_MechanicalFastenerBolt` with AISC/ISO
//!    bolt grade & shear/tension forces, `IfcRelConnectsElements` between primary/secondary members),
//!    prefabrication assemblies (`Pset_ElementAssemblyCommon`), and model groups (`IfcGroup` +
//!    `IfcRelAssignsToGroup`).
//! 3. True 3D TIN terrain (`IfcTriangulatedFaceSet` + `IfcCartesianPointList3D` replacing the
//!    bounding box on `IfcGeographicElement`), `Qto_SiteBaseQuantities` (`GrossArea`, `GrossPerimeter`),
//!    and `Pset_SiteCommon` (`BuildableArea` from `BuildingPadSpec`).
//! 4. Full-scene IFC4 export dump (`REVCRAFT_WAVE12_DUMP_IFC`) for live `ifcopenshell 0.9.0.post1`
//!    validation (`express_rules=True` -> 0 findings + OpenCASCADE 3D OK).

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
    AssemblySpec, BoltGrade, BuildingPadSpec, CategoryId, ElementSpec, FeetBox, ModelGroupInstanceSpec, ModelGroupTypeSpec,
    RebarBarTypeSpec, RebarHookSpec, RebarLayoutRule, RebarSpec, SteelConnectionKind, StructuralConnectionSpec, ToposurfaceSpec,
    Transform3D,
};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave12.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave12-ifc4-rebar-connections-terrain").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave12-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave12-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave12-admin", "wave12-editor", Role::Editor, now)
        .expect("editor role");
    let app = build_studio_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state, tok, dir)
}

async fn send_req(addr: SocketAddr, method: Method, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, String) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", "localhost").header("authorization", format!("Bearer {tok}"));
    let req = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(v.to_string())).expect("body")
    } else {
        builder.body(Body::empty()).expect("body")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn seed_wave12_domain(state: &StudioState) {
    let mut writer = state.writer.write().expect("writer lock");
    let level_id = writer.levels.first().map(|l| l.id).unwrap_or(100);

    // Concrete host column + steel beam + foundation footing
    writer.add_element(ElementSpec {
        id: 9200,
        category: CategoryId::StructuralColumn,
        placed: true,
        bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [1.5, 1.5, 12.0] },
        refs: vec![],
    });
    writer.add_element(ElementSpec {
        id: 9201,
        category: CategoryId::Beam,
        placed: true,
        bbox: FeetBox { min: [0.0, 0.0, 11.0], max: [18.0, 1.2, 12.0] },
        refs: vec![],
    });
    writer.add_element(ElementSpec {
        id: 9202,
        category: CategoryId::StructuralFoundation,
        placed: true,
        bbox: FeetBox { min: [-1.0, -1.0, -2.0], max: [2.5, 2.5, 0.0] },
        refs: vec![],
    });

    // Rebar bar types + placed rebar sets
    writer.rebar_bar_types.push(RebarBarTypeSpec {
        id: 9300,
        name: "#5 (16M)".to_string(),
        grade: "ASTM A615 Gr 60".to_string(),
        bar_diameter_mm: 16.0,
        standard_bend_diameter_mm: 96.0,
        standard_hook_bend_diameter_mm: 96.0,
        material_id: None,
    });
    writer.rebars.push(RebarSpec {
        id: 9310,
        bar_type_id: 9300,
        host_element_id: 9200,
        centerline_pts_m: vec![[0.2, 0.2, 0.1], [0.2, 0.2, 3.5]],
        distribution_dir: [1.0, 0.0, 0.0],
        array_length_m: 0.3,
        layout: RebarLayoutRule::FixedNumber { count: 4 },
        start_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 200.0 }),
        end_hook: Some(RebarHookSpec { angle_deg: 90.0, extension_mm: 200.0 }),
        cover_mm: 40.0,
        partition_id: None,
    });
    writer.rebars.push(RebarSpec {
        id: 9311,
        bar_type_id: 9300,
        host_element_id: 9202,
        centerline_pts_m: vec![[-0.2, 0.0, -0.4], [0.7, 0.0, -0.4]],
        distribution_dir: [0.0, 1.0, 0.0],
        array_length_m: 0.8,
        layout: RebarLayoutRule::MaximumSpacing { spacing_mm: 200.0 },
        start_hook: None,
        end_hook: None,
        cover_mm: 75.0,
        partition_id: None,
    });

    // Structural steel connection (column-to-beam moment end plate)
    writer.structural_connections.push(StructuralConnectionSpec {
        id: 9400,
        name: "Moment End Plate C1-B1".to_string(),
        kind: SteelConnectionKind::MomentEndPlate,
        primary_member_id: 9200,
        secondary_member_id: Some(9201),
        origin_m: [0.25, 0.25, 3.4],
        bolt_grade: BoltGrade::A490,
        bolt_diameter_mm: 22.0,
        bolt_count: 8,
        plate_thickness_mm: 25.0,
        weld_size_mm: 10.0,
        design_shear_kn: 180.0,
        design_tension_kn: 120.0,
        partition_id: None,
    });

    // Prefabrication assembly
    writer.assemblies.push(AssemblySpec {
        id: 9500,
        name: "Portal Frame Bay 1".to_string(),
        assembly_code: "PF-01".to_string(),
        member_ids: vec![9200, 9201],
        origin_m: [0.0, 0.0, 0.0],
        estimated_mass_kg: 1420.5,
        sheet_id: None,
        partition_id: None,
    });

    // Model group type + instance
    writer.model_group_types.push(ModelGroupTypeSpec {
        id: 9600,
        name: "Typical Structural Bay".to_string(),
        member_ids: vec![9200, 9201],
    });
    writer.model_group_instances.push(ModelGroupInstanceSpec {
        id: 9610,
        group_type_id: 9600,
        level_id,
        transform: Transform3D::identity(),
        partition_id: None,
    });

    // 3D TIN Toposurface (20m x 15m gently sloped site with 5 vertices, 4 triangles) + Building Pad
    writer.toposurfaces.push(ToposurfaceSpec {
        id: 9700,
        name: "Main Site TIN".to_string(),
        points_m: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.5], [20.0, 15.0, 1.2], [0.0, 15.0, 0.4], [10.0, 7.5, 0.9]],
        triangles: vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]],
        material_id: None,
        partition_id: None,
    });
    writer.building_pads.push(BuildingPadSpec {
        id: 9710,
        name: "Main Building Footprint".to_string(),
        toposurface_id: 9700,
        level_id,
        elevation_offset_m: 0.0,
        thickness_m: 0.3,
        boundary_xy_m: vec![[2.0, 2.0], [14.0, 2.0], [14.0, 10.0], [2.0, 10.0]],
        material_id: None,
        partition_id: None,
    });
}

async fn export_and_validate(addr: SocketAddr, tok: &str) -> (String, Value) {
    let (st, ifc_text) = send_req(addr, Method::GET, "/api/studio/export/ifc4", tok, None).await;
    assert_eq!(st, StatusCode::OK, "export ifc4 failed: {ifc_text}");
    let (vst, vbody) = send_req(addr, Method::GET, "/api/studio/audit/ifc4-validation", tok, None).await;
    assert_eq!(vst, StatusCode::OK, "validate ifc4 failed: {vbody}");
    let vjson: Value = serde_json::from_str(&vbody).expect("valid json");
    assert_eq!(vjson["valid"], json!(true), "IFC4 validation errors: {vjson}");
    assert_eq!(vjson["warning_count"], json!(0), "IFC4 validation warnings: {vjson}");
    (ifc_text, vjson)
}

#[tokio::test]
async fn wave12_reinforcing_bars_qto_pset_and_host_connection() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave12_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    assert!(ifc_text.contains("=IFCREINFORCINGBAR("), "missing IFCREINFORCINGBAR");
    assert!(ifc_text.contains("'ASTM A615 Gr 60'"), "missing SteelGrade on IFCREINFORCINGBAR");
    assert!(ifc_text.contains(".TEXTURED."), "missing BarSurface=.TEXTURED.");
    // Analytic rebar 9310: 16mm bar, area=pi*0.008^2=0.00020106, len=3.4+0.2+0.2=3.8m, 4 bars -> 15.2m, 23.9907 kg
    // (PredefinedType is $ on occurrence per IFC4 CorrectPredefinedType since .MAIN. is on IfcReinforcingBarType)
    assert!(
        ifc_text.contains("0.0160,0.00020106,3.8000,$,.TEXTURED."),
        "missing analytic NominalDiameter/CrossSectionArea/BarLength on IFCREINFORCINGBAR"
    );
    assert!(ifc_text.contains("'Qto_ReinforcingElementBaseQuantities'"), "missing rebar Qto");
    assert!(ifc_text.contains("IFCQUANTITYLENGTH('Length',$,$,15.2000,$)"), "missing analytic Length=15.2000");
    assert!(ifc_text.contains("IFCQUANTITYWEIGHT('Weight',$,$,23.9907,$)"), "missing analytic Weight=23.9907");
    assert!(ifc_text.contains("'Pset_ReinforcingBarPitchOfSteel'"), "missing Pset_ReinforcingBarPitchOfSteel");
    assert!(ifc_text.contains("IFCPROPERTYSINGLEVALUE('BarCount',$,IFCCOUNTMEASURE(4),$)"), "missing BarCount=4");
    assert!(ifc_text.contains("IFCPROPERTYSINGLEVALUE('BarCount',$,IFCCOUNTMEASURE(5),$)"), "missing BarCount=5 for MaximumSpacing");
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('BarSpacing',$,IFCPOSITIVELENGTHMEASURE(0.1000),$)"),
        "missing analytic BarSpacing=0.1000"
    );
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('BarSpacing',$,IFCPOSITIVELENGTHMEASURE(0.2000),$)"),
        "missing analytic BarSpacing=0.2000"
    );
    assert!(ifc_text.contains("IFCPROPERTYSINGLEVALUE('ConcreteCover',$,IFCLENGTHMEASURE(0.0400),$)"), "missing ConcreteCover=0.0400");
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('BendDiameter',$,IFCPOSITIVELENGTHMEASURE(0.0960),$)"),
        "missing BendDiameter=0.0960"
    );
    assert!(ifc_text.contains("'RebarHost'"), "missing IfcRelConnectsElements RebarHost");
    assert!(ifc_text.contains(".MASSUNIT.,.KILO.,.GRAM."), "missing kg SI mass unit");
}

#[tokio::test]
async fn wave12_steel_connections_assemblies_and_model_groups() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave12_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    assert!(ifc_text.contains("=IFCMECHANICALFASTENER("), "missing IFCMECHANICALFASTENER");
    // Analytic fastener 9400: 22mm bolt, 2*25mm plate + 40mm grip = 0.0900m NominalLength
    // (PredefinedType is $ on occurrence per IFC4 CorrectPredefinedType since .BOLT. is on IfcMechanicalFastenerType)
    assert!(ifc_text.contains(",0.0220,0.0900,$);"), "missing analytic NominalDiameter/NominalLength on IFCMECHANICALFASTENER");
    assert!(ifc_text.contains("'Pset_MechanicalFastenerBolt'"), "missing Pset_MechanicalFastenerBolt");
    assert!(ifc_text.contains("'A490'"), "missing BoltGrade A490");
    assert!(ifc_text.contains("'MomentEndPlate'"), "missing SteelConnectionKind label");
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('DesignShear',$,IFCFORCEMEASURE(180000.00),$)"),
        "missing analytic DesignShear=180000.00 N"
    );
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('DesignTension',$,IFCFORCEMEASURE(120000.00),$)"),
        "missing analytic DesignTension=120000.00 N"
    );
    assert!(ifc_text.contains(".FORCEUNIT.,$,.NEWTON."), "missing Newton SI force unit");
    assert!(ifc_text.contains("=IFCRELCONNECTSELEMENTS("), "missing IfcRelConnectsElements for connection");
    assert!(ifc_text.contains("'Pset_ElementAssemblyCommon'"), "missing Pset_ElementAssemblyCommon");
    assert!(ifc_text.contains("'PF-01'"), "missing assembly_code Reference");
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('TotalWeight',$,IFCMASSMEASURE(1420.50),$)"),
        "missing analytic assembly TotalWeight=1420.50"
    );
    assert!(ifc_text.contains("IFCPROPERTYSINGLEVALUE('MemberCount',$,IFCCOUNTMEASURE(2),$)"), "missing analytic assembly MemberCount=2");
    assert!(ifc_text.contains("=IFCGROUP("), "missing IfcGroup for ModelGroupInstanceSpec");
    assert!(ifc_text.contains("Typical Structural Bay"), "missing model group type name");
    assert!(ifc_text.contains("=IFCRELASSIGNSTOGROUP("), "missing IfcRelAssignsToGroup");
    assert!(ifc_text.contains("'ModelGroupMembers'"), "missing ModelGroupMembers relationship");
}

#[tokio::test]
async fn wave12_true_3d_tin_toposurface_and_site_quantities() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave12_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    assert!(ifc_text.contains("=IFCGEOGRAPHICELEMENT("), "missing IFCGEOGRAPHICELEMENT");
    assert!(ifc_text.contains("=IFCCARTESIANPOINTLIST3D("), "missing IFCCARTESIANPOINTLIST3D");
    assert!(ifc_text.contains("=IFCTRIANGULATEDFACESET("), "missing IFCTRIANGULATEDFACESET");
    assert!(ifc_text.contains("((1,2,5),(2,3,5),(3,4,5),(4,1,5))"), "missing 1-based TIN CoordIndex on IFCTRIANGULATEDFACESET");
    assert!(ifc_text.contains("'Tessellation'"), "missing Tessellation representation type");
    assert!(ifc_text.contains("'Qto_SiteBaseQuantities'"), "missing Qto_SiteBaseQuantities");
    assert!(ifc_text.contains("'Pset_SiteCommon'"), "missing Pset_SiteCommon");
    assert!(
        ifc_text.contains("IFCPROPERTYSINGLEVALUE('BuildableArea',$,IFCAREAMEASURE(96.0000),$)"),
        "missing analytic BuildableArea=96.0000 m2"
    );
    // Parse exact GrossArea & GrossPerimeter from Qto_SiteBaseQuantities for the sloped 20m x 15m TIN (>300 m2, >70 m)
    let qto_site_line = ifc_text.lines().find(|l| l.contains("'Qto_SiteBaseQuantities'")).expect("Qto_SiteBaseQuantities line");
    let qto_refs: Vec<&str> = qto_site_line.rsplit('(').next().unwrap_or("").trim_end_matches("));").split(',').map(str::trim).collect();
    let gross_area: f64 = qto_refs
        .iter()
        .find_map(|r| {
            let prefix = format!("{r}=IFCQUANTITYAREA('GrossArea',$,$,");
            ifc_text.lines().find_map(|l| l.strip_prefix(&prefix)).and_then(|rest| rest.split(',').next()).and_then(|s| s.parse().ok())
        })
        .expect("numeric Qto_SiteBaseQuantities GrossArea");
    assert!(gross_area > 300.0 && gross_area < 305.0, "unexpected sloped TIN GrossArea: {gross_area}");
    let gross_perim: f64 = qto_refs
        .iter()
        .find_map(|r| {
            let prefix = format!("{r}=IFCQUANTITYLENGTH('GrossPerimeter',$,$,");
            ifc_text.lines().find_map(|l| l.strip_prefix(&prefix)).and_then(|rest| rest.split(',').next()).and_then(|s| s.parse().ok())
        })
        .expect("numeric Qto_SiteBaseQuantities GrossPerimeter");
    assert!(gross_perim > 70.0 && gross_perim < 72.0, "unexpected sloped TIN GrossPerimeter: {gross_perim}");
}

#[tokio::test]
async fn wave12_full_scene_export_and_optional_dump() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave12_domain(&state);
    let (ifc_text, _vjson) = export_and_validate(addr, &tok).await;

    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE12_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc_text).expect("write wave12 dump ifc");
    }
    assert!(ifc_text.contains("ISO-10303-21;"));
    assert!(ifc_text.contains("FILE_SCHEMA(('IFC4'));"));
    assert!(ifc_text.contains("END-ISO-10303-21;"));
}
