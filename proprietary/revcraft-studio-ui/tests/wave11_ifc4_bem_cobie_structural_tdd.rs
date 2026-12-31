//! Wave 11 TDD: IFC4 BEM Thermal Space Boundaries & Named HVAC Zones,
//! COBie 2.4 Asset Handover & External Document References, and
//! IFC4 Structural Analytical Model (`IfcStructuralAnalysisModel`).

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
    AnalyticalMemberSpec, AnalyticalNodeSpec, BoundarySupportKind, CategoryId, CostRateSpec, ElementSpec, EndReleaseKind, EnergySpaceSpec,
    FeetBox, HvacServiceKind, HvacZoneSpec, LoadCaseCategory, LoadCaseSpec, QtoUnit, RevisionNumberType, RevisionSpec, SheetSpec,
    SpaceConditionKind, StructuralLoadKind, StructuralLoadSpec,
};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave11.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave11-ifc4-bem-cobie-structural").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave11-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave11-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave11-admin", "wave11-editor", Role::Editor, now)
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

fn seed_wave11_domain(state: &StudioState) {
    let mut writer = state.writer.write().expect("writer lock");
    let level_id = writer.levels.first().map(|l| l.id).unwrap_or(100);

    // Add a maintainable AirTerminal if none present
    if !writer.elements.iter().any(|e| e.category == CategoryId::AirTerminal) {
        writer.add_element(ElementSpec {
            id: 9206,
            category: CategoryId::AirTerminal,
            placed: true,
            bbox: FeetBox { min: [8.0, 8.0, 9.0], max: [10.0, 10.0, 9.5] },
            refs: vec![],
        });
    }

    // Pillar 11A: Energy space + named HVAC zone
    writer.energy_spaces.push(EnergySpaceSpec {
        id: 9300,
        name: "Main Office".to_string(),
        number: "101".to_string(),
        level_id,
        room_id: None,
        condition: SpaceConditionKind::Conditioned,
        floor_area_m2: 36.0,
        volume_m3: 108.0,
        occupant_count: 6.0,
        lighting_w_m2: 8.5,
        equipment_w_m2: 12.0,
        outdoor_air_l_s_person: 10.0,
        heating_setpoint_c: 21.0,
        cooling_setpoint_c: 24.0,
        infiltration_ach: 0.35,
        envelope_surfaces: vec![],
        bbox_min_m: [0.0, 0.0, 0.0],
        bbox_max_m: [8.0, 8.0, 3.2],
        partition_id: None,
    });
    writer.hvac_zones.push(HvacZoneSpec {
        id: 9310,
        name: "North Perimeter VAV Zone".to_string(),
        service_kind: HvacServiceKind::Vav,
        space_ids: vec![9300],
        design_supply_airflow_l_s: 320.0,
        cooling_capacity_w: 4500.0,
        heating_capacity_w: 3800.0,
        partition_id: None,
    });

    // Pillar 11B: Sheets & Revisions for IFC4 Document References + CostRate for monetary unit
    writer.sheets.push(SheetSpec {
        id: 9400,
        sheet_number: "A101".to_string(),
        sheet_name: "Level 1 Floor Plan".to_string(),
        title_block_name: "ARCH D 24x36".to_string(),
        width_mm: 914.4,
        height_mm: 609.6,
        viewports: vec![],
    });
    writer.revisions.push(RevisionSpec {
        id: 9401,
        sequence_number: 1,
        revision_number: "1".to_string(),
        date: "2026-12-31".to_string(),
        description: "Issued for Construction".to_string(),
        issued_to: "General Contractor".to_string(),
        issued_by: "RevCraft Studio".to_string(),
        issued: true,
        number_type: RevisionNumberType::Numeric,
    });
    writer.add_cost_rate(CostRateSpec {
        id: 9410,
        classification_code: "23 37 13".to_string(),
        description: "Air Diffusers".to_string(),
        category: CategoryId::AirTerminal,
        unit: QtoUnit::Each,
        unit_cost: 425.0,
        currency: "USD".to_string(),
        waste_factor_pct: 5.0,
    });

    // Pillar 11C: Structural Analytical Model
    writer.analytical_nodes.push(AnalyticalNodeSpec {
        id: 9500,
        position_m: [0.0, 0.0, 0.0],
        support: BoundarySupportKind::Fixed,
        translational_stiffness_kn_per_m: None,
        partition_id: None,
    });
    writer.analytical_nodes.push(AnalyticalNodeSpec {
        id: 9501,
        position_m: [0.0, 0.0, 3.0],
        support: BoundarySupportKind::Free,
        translational_stiffness_kn_per_m: None,
        partition_id: None,
    });
    writer.analytical_nodes.push(AnalyticalNodeSpec {
        id: 9502,
        position_m: [6.0, 0.0, 3.0],
        support: BoundarySupportKind::Pinned,
        translational_stiffness_kn_per_m: None,
        partition_id: None,
    });
    writer.analytical_members.push(AnalyticalMemberSpec {
        id: 9510,
        physical_element_id: None,
        start_node_id: 9500,
        end_node_id: 9501,
        section_name: "W12x40".to_string(),
        area_cm2: 76.1,
        ix_cm4: 12900.0,
        iy_cm4: 1840.0,
        elastic_modulus_mpa: 200_000.0,
        start_release: EndReleaseKind::Fixed,
        end_release: EndReleaseKind::Fixed,
        partition_id: None,
    });
    writer.analytical_members.push(AnalyticalMemberSpec {
        id: 9511,
        physical_element_id: None,
        start_node_id: 9501,
        end_node_id: 9502,
        section_name: "W16x36".to_string(),
        area_cm2: 68.4,
        ix_cm4: 18600.0,
        iy_cm4: 1020.0,
        elastic_modulus_mpa: 200_000.0,
        start_release: EndReleaseKind::Pinned,
        end_release: EndReleaseKind::Pinned,
        partition_id: None,
    });
    writer.load_cases.push(LoadCaseSpec {
        id: 9520,
        name: "DL1 Dead Load".to_string(),
        category: LoadCaseCategory::Dead,
        load_factor: 1.2,
    });
    writer.load_cases.push(LoadCaseSpec {
        id: 9521,
        name: "LL1 Live Load".to_string(),
        category: LoadCaseCategory::Live,
        load_factor: 1.6,
    });
    writer.structural_loads.push(StructuralLoadSpec {
        id: 9530,
        load_case_id: 9520,
        target_id: 9501,
        kind: StructuralLoadKind::PointLoad,
        force_kn: [0.0, 0.0, -25.0],
        moment_knm: [0.0, 0.0, 0.0],
        partition_id: None,
    });
    writer.structural_loads.push(StructuralLoadSpec {
        id: 9531,
        load_case_id: 9521,
        target_id: 9511,
        kind: StructuralLoadKind::LineLoad,
        force_kn: [0.0, 0.0, -12.5],
        moment_knm: [0.0, 0.0, 0.0],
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
async fn wave11_bem_space_boundaries_thermal_psets_and_named_hvac_zones() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave11_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    assert!(ifc_text.contains("=IFCRELSPACEBOUNDARY("), "missing 1st-level IfcRelSpaceBoundary");
    assert!(ifc_text.contains(".PHYSICAL.,.EXTERNAL."), "missing EXTERNAL space boundary");
    assert!(ifc_text.contains(".PHYSICAL.,.EXTERNAL_EARTH."), "missing EXTERNAL_EARTH ground slab space boundary");
    assert!(ifc_text.contains("'Pset_SpaceThermalDesign'"), "missing Pset_SpaceThermalDesign");
    assert!(ifc_text.contains("'CoolingDryBulb'"), "missing CoolingDryBulb in Pset_SpaceThermalDesign");
    assert!(ifc_text.contains("'HeatingDryBulb'"), "missing HeatingDryBulb in Pset_SpaceThermalDesign");
    assert!(ifc_text.contains("'Pset_SpaceOccupancyRequirements'"), "missing Pset_SpaceOccupancyRequirements");
    assert!(ifc_text.contains("'North Perimeter VAV Zone'"), "missing named IfcZone from hvac_zones");
}

#[tokio::test]
async fn wave11_cobie_assets_manufacturer_warranty_and_document_references() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave11_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    assert!(ifc_text.contains("=IFCASSET("), "missing IfcAsset");
    assert!(ifc_text.contains("'Pset_ManufacturerTypeInformation'"), "missing Pset_ManufacturerTypeInformation");
    assert!(ifc_text.contains("'Pset_Warranty'"), "missing Pset_Warranty");
    assert!(ifc_text.contains("=IFCDOCUMENTINFORMATION("), "missing IfcDocumentInformation");
    assert!(ifc_text.contains("=IFCDOCUMENTREFERENCE("), "missing IfcDocumentReference");
    assert!(ifc_text.contains("=IFCRELASSOCIATESDOCUMENT("), "missing IfcRelAssociatesDocument");
    assert!(ifc_text.contains("'A101'"), "missing Sheet A101 document reference");
    assert!(ifc_text.contains("'REV-1'"), "missing Revision 1 document reference");
}

#[tokio::test]
async fn wave11_structural_analytical_model_connections_members_and_loads() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave11_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    assert!(ifc_text.contains("=IFCSTRUCTURALANALYSISMODEL("), "missing IfcStructuralAnalysisModel");
    assert!(ifc_text.contains("=IFCSTRUCTURALPOINTCONNECTION("), "missing IfcStructuralPointConnection");
    assert!(ifc_text.contains("=IFCSTRUCTURALCURVEMEMBER("), "missing IfcStructuralCurveMember");
    assert!(ifc_text.contains("=IFCBOUNDARYNODECONDITION("), "missing IfcBoundaryNodeCondition");
    assert!(ifc_text.contains("=IFCRELCONNECTSSTRUCTURALMEMBER("), "missing IfcRelConnectsStructuralMember");
    assert!(ifc_text.contains("=IFCSTRUCTURALLOADCASE("), "missing IfcStructuralLoadCase");
    assert!(ifc_text.contains("=IFCSTRUCTURALLOADSINGLEFORCE("), "missing IfcStructuralLoadSingleForce");
    assert!(ifc_text.contains("=IFCSTRUCTURALPOINTACTION("), "missing IfcStructuralPointAction");
    assert!(ifc_text.contains("=IFCSTRUCTURALLOADLINEARFORCE("), "missing IfcStructuralLoadLinearForce");
    assert!(ifc_text.contains("=IFCSTRUCTURALLINEARACTION("), "missing IfcStructuralLinearAction");
    assert!(ifc_text.contains("=IFCRELCONNECTSSTRUCTURALACTIVITY("), "missing IfcRelConnectsStructuralActivity");
    assert!(ifc_text.contains("=IFCRELDECLARES("), "missing IfcRelDeclares for structural model");
}

#[tokio::test]
async fn wave11_full_scene_export_for_live_ifcopenshell_and_zero_errors() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave11_domain(&state);
    let (ifc_text, _) = export_and_validate(addr, &tok).await;

    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE11_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc_text).expect("write Wave 11 IFC dump");
    }
}
