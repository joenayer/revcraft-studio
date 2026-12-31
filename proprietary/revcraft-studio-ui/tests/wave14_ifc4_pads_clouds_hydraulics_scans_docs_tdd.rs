//! Wave 14 TDD: IFC4 Building Pads (`IfcSlab .BASESLAB.` + `Qto_SlabBaseQuantities`),
//! Revision Clouds (`IfcAnnotation` + `Curve2D` + parent Revision doc link),
//! MEP Fitting Hydraulics (`RevCraft_MepFittingHydraulics` + `PRESSUREUNIT`/`LINEARVELOCITYUNIT`),
//! Scan-to-BIM Point Clouds (3D `IfcBuildingElementProxy` + `IfcDocumentInformation`/`IfcDocumentReference`),
//! and Title Blocks (`IfcGroup`), Annotation Tags & Dimensions (`IfcAnnotation`).
//!
//! Verifies end-to-end via the Studio HTTP `/api/studio/export/ifc4` and
//! `/api/studio/audit/ifc4-validation` endpoints, plus `REVCRAFT_WAVE14_DUMP_IFC`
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
    AnnotationTagSpec, BuildingPadSpec, CategoryId, DimensionKind, DimensionSpec, ElementSpec, FeetBox, MepFittingHydraulicKind,
    MepFittingHydraulicSpec, PaperSizeSpec, PointCloudFormat, PointCloudSample, PointCloudScanSpec, RevisionCloudSpec, RevisionNumberType,
    RevisionSpec, TagLeaderStyle, TagOrientation, TitleBlockSpec, Transform3D,
};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave14.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave14-ifc4-pads-clouds-hydraulics-scans-docs").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave14-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave14-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave14-admin", "wave14-editor", Role::Editor, now)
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
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let req = builder.body(Body::from(body.unwrap_or("").to_string())).expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn wave14_building_pads_and_revision_clouds_in_ifc4() {
    let (addr, state, tok, _dir) = setup_app().await;
    {
        let mut w = state.writer.write().expect("writer lock");
        let lvl_id = w.levels.first().map(|l| l.id).unwrap_or(1);
        w.building_pads.push(BuildingPadSpec {
            id: 9101,
            name: "South Plaza Pad".to_string(),
            toposurface_id: 1,
            level_id: lvl_id,
            elevation_offset_m: -0.30,
            thickness_m: 0.40,
            boundary_xy_m: vec![[0.0, 0.0], [15.0, 0.0], [15.0, 10.0], [0.0, 10.0]],
            material_id: None,
            partition_id: None,
        });
        w.revisions.push(RevisionSpec {
            id: 9201,
            sequence_number: 1,
            revision_number: "R1".to_string(),
            date: "2026-12-31".to_string(),
            description: "Permit Set".to_string(),
            issued_to: "City DOB".to_string(),
            issued_by: "RevCraft Studio".to_string(),
            issued: true,
            number_type: RevisionNumberType::Numeric,
        });
        w.revision_clouds.push(RevisionCloudSpec {
            id: 9202,
            revision_id: 9201,
            view_or_sheet_id: 100,
            boundary_xy_m: vec![[1.0, 1.0], [5.0, 1.0], [5.0, 4.0], [1.0, 4.0]],
            mark: Some("RC-101".to_string()),
            comments: Some("Expanded egress corridor".to_string()),
            tag_id: None,
            partition_id: None,
        });
    }

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("'RVT-9101',.BASESLAB.)"), "missing Building Pad IfcSlab");
    assert_eq!(ifc.matches("'RVT-9101',.BASESLAB.)").count(), 1, "must not duplicate Building Pad IfcSlab");
    assert!(ifc.contains("IFCQUANTITYAREA('GrossArea',$,$,150.0000,$)"), "expected 15x10=150 GrossArea");
    assert!(ifc.contains("IFCQUANTITYVOLUME('GrossVolume',$,$,60.0000,$)"), "expected 150*0.40=60 GrossVolume");
    assert!(ifc.contains("'RevCraft_BuildingPad'"), "missing RevCraft_BuildingPad Pset");
    assert!(ifc.contains("'Revision Cloud 9202'"), "missing Revision Cloud IfcAnnotation");
    assert!(ifc.contains("'Annotation','Curve2D'"), "missing Curve2D representation");
    assert!(ifc.contains("'RevCraft_RevisionCloud'"), "missing RevCraft_RevisionCloud Pset");
    assert!(ifc.contains("'RevisionCloudDocument'"), "missing RevisionCloudDocument association");
}

#[tokio::test]
async fn wave14_mep_fitting_hydraulics_and_units_in_ifc4() {
    let (addr, state, tok, _dir) = setup_app().await;
    {
        let mut w = state.writer.write().expect("writer lock");
        w.elements.push(ElementSpec {
            id: 9301,
            category: CategoryId::PipeFitting,
            placed: true,
            bbox: FeetBox { min: [6.0, 6.0, 8.5], max: [7.0, 7.0, 9.5] },
            refs: vec![],
        });
        w.mep_fitting_hydraulics.push(MepFittingHydraulicSpec {
            fitting_id: 9301,
            system_id: 40,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.42,
            equivalent_length_m: 1.85,
            design_flow_lps: 12.5,
            velocity_mps: 1.8,
            pressure_drop_pa: 64.2,
            insulation_thickness_mm: 38.0,
            lining_thickness_mm: 0.0,
        });
    }

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("'RevCraft_MepFittingHydraulics'"), "missing RevCraft_MepFittingHydraulics");
    assert!(ifc.contains("IFCPRESSUREMEASURE(64.2000)"), "expected 64.2 Pa PressureDrop");
    assert!(ifc.contains("IFCLINEARVELOCITYMEASURE(1.8000)"), "expected 1.8 m/s Velocity");
    assert!(ifc.contains(".PRESSUREUNIT.,$,.PASCAL."), "missing SI PRESSUREUNIT");
    assert!(ifc.contains(".LINEARVELOCITYUNIT."), "missing LINEARVELOCITYUNIT derived unit");
}

#[tokio::test]
async fn wave14_point_clouds_title_blocks_and_annotations_in_ifc4() {
    let (addr, state, tok, _dir) = setup_app().await;
    {
        let mut w = state.writer.write().expect("writer lock");
        w.point_clouds.push(PointCloudScanSpec {
            id: 9401,
            name: "Facade Laser Scan".to_string(),
            format: PointCloudFormat::E57,
            source_path: "scans/facade_north.e57".to_string(),
            registration: Transform3D::translate_m([0.0, 0.0, 0.0]),
            voxel_size_m: 0.04,
            samples: vec![
                PointCloudSample { position_m: [0.0, 0.0, 0.0], intensity: 900, classification: 2 },
                PointCloudSample { position_m: [12.0, 4.0, 9.0], intensity: 2100, classification: 6 },
            ],
        });
        w.title_blocks.push(TitleBlockSpec {
            id: 9501,
            sheet_id: 101,
            family_name: "ISO A1".to_string(),
            type_name: "Landscape".to_string(),
            paper_size: PaperSizeSpec::ArchD,
            width_mm: 841.0,
            height_mm: 594.0,
            drawn_by: "JM".to_string(),
            checked_by: "AB".to_string(),
            designed_by: "CD".to_string(),
            approved_by: "EF".to_string(),
            issue_date: "2026-12-31".to_string(),
            project_number: "P-14".to_string(),
            project_name: "RevCraft Tower".to_string(),
            client_name: "Client".to_string(),
            scale_label: "1:50".to_string(),
            custom_parameters: vec![],
            partition_id: None,
        });
        w.annotation_tags.push(AnnotationTagSpec {
            id: 9502,
            view_id: 102,
            host_element_id: 10,
            tag_category: CategoryId::Wall,
            head_position_m: [2.0, 3.0, 1.5],
            orientation: TagOrientation::Horizontal,
            has_leader: true,
            leader_style: TagLeaderStyle::AttachedEnd,
            leader_elbow_m: None,
            leader_end_m: None,
            label_text: "W-EXT-01".to_string(),
            partition_id: None,
        });
        w.dimensions.push(DimensionSpec {
            id: 9503,
            view_id: 102,
            kind: DimensionKind::Aligned,
            dimension_line_origin_m: [0.0, 0.0, 0.0],
            dimension_line_dir: [1.0, 0.0, 0.0],
            references: vec![],
            segments: vec![],
            measured_values: vec![3.2, 4.8],
            locked: true,
            partition_id: None,
        });
    }

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("IFCDOCUMENTINFORMATION('PC-9401','Facade Laser Scan'"), "missing PC-9401 DocumentInformation");
    assert!(ifc.contains("'REVCRAFT_PC:9401',.USERDEFINED.)"), "missing Point Cloud 3D Proxy");
    assert!(ifc.contains("'RevCraft_PointCloudScan'"), "missing RevCraft_PointCloudScan Pset");
    assert!(ifc.contains("'TitleBlock:101:9501'"), "missing TitleBlock IfcGroup");
    assert!(ifc.contains("'RevCraft_TitleBlock'"), "missing RevCraft_TitleBlock Pset");
    assert!(ifc.contains("'Annotation Tag 9502'"), "missing Annotation Tag IfcAnnotation");
    assert!(ifc.contains("'Dimension 9503'"), "missing Dimension IfcAnnotation");
    assert!(ifc.contains("'TotalMeasuredValue',$,IFCREAL(8.0000)"), "expected 3.2+4.8=8.0000 TotalMeasuredValue");
}

#[tokio::test]
async fn wave14_full_scene_export_for_live_ifcopenshell_and_zero_errors() {
    let (addr, state, tok, _dir) = setup_app().await;
    {
        let mut w = state.writer.write().expect("writer lock");
        let lvl_id = w.levels.first().map(|l| l.id).unwrap_or(1);
        w.elements.push(ElementSpec {
            id: 9601,
            category: CategoryId::DuctFitting,
            placed: true,
            bbox: FeetBox { min: [9.0, 9.0, 8.8], max: [10.5, 10.5, 10.0] },
            refs: vec![],
        });
        w.building_pads.push(BuildingPadSpec {
            id: 9602,
            name: "Tower Foundation Pad".to_string(),
            toposurface_id: 1,
            level_id: lvl_id,
            elevation_offset_m: -0.25,
            thickness_m: 0.50,
            boundary_xy_m: vec![[0.0, 0.0], [18.0, 0.0], [18.0, 12.0], [0.0, 12.0]],
            material_id: None,
            partition_id: None,
        });
        w.revisions.push(RevisionSpec {
            id: 9603,
            sequence_number: 1,
            revision_number: "R1".to_string(),
            date: "2026-12-31".to_string(),
            description: "Construction Issue".to_string(),
            issued_to: "GC".to_string(),
            issued_by: "RevCraft".to_string(),
            issued: true,
            number_type: RevisionNumberType::Numeric,
        });
        w.revision_clouds.push(RevisionCloudSpec {
            id: 9604,
            revision_id: 9603,
            view_or_sheet_id: 200,
            boundary_xy_m: vec![[1.0, 1.0], [7.0, 1.0], [7.0, 5.0], [1.0, 5.0]],
            mark: Some("RC-01".to_string()),
            comments: Some("Structural core update".to_string()),
            tag_id: None,
            partition_id: None,
        });
        w.mep_fitting_hydraulics.push(MepFittingHydraulicSpec {
            fitting_id: 9601,
            system_id: 77,
            kind: MepFittingHydraulicKind::Elbow90,
            loss_coefficient_k: 0.30,
            equivalent_length_m: 2.1,
            design_flow_lps: 320.0,
            velocity_mps: 5.5,
            pressure_drop_pa: 14.8,
            insulation_thickness_mm: 25.0,
            lining_thickness_mm: 10.0,
        });
        w.point_clouds.push(PointCloudScanSpec {
            id: 9605,
            name: "As-Built Core Scan".to_string(),
            format: PointCloudFormat::Las14,
            source_path: "scans/core_2026.las".to_string(),
            registration: Transform3D::translate_m([0.5, 0.5, 0.0]),
            voxel_size_m: 0.05,
            samples: vec![
                PointCloudSample { position_m: [0.0, 0.0, 0.0], intensity: 1000, classification: 2 },
                PointCloudSample { position_m: [8.0, 6.0, 4.0], intensity: 2500, classification: 6 },
            ],
        });
        w.title_blocks.push(TitleBlockSpec {
            id: 9606,
            sheet_id: 200,
            family_name: "Arch D".to_string(),
            type_name: "Standard".to_string(),
            paper_size: PaperSizeSpec::ArchD,
            width_mm: 914.4,
            height_mm: 609.6,
            drawn_by: "JM".to_string(),
            checked_by: "AR".to_string(),
            designed_by: "RS".to_string(),
            approved_by: "PE".to_string(),
            issue_date: "2026-12-31".to_string(),
            project_number: "RC-14".to_string(),
            project_name: "Wave 14 Scene".to_string(),
            client_name: "Client".to_string(),
            scale_label: "1:100".to_string(),
            custom_parameters: vec![],
            partition_id: None,
        });
        w.annotation_tags.push(AnnotationTagSpec {
            id: 9607,
            view_id: 201,
            host_element_id: 9601,
            tag_category: CategoryId::DuctFitting,
            head_position_m: [3.2, 3.2, 2.9],
            orientation: TagOrientation::Horizontal,
            has_leader: true,
            leader_style: TagLeaderStyle::AttachedEnd,
            leader_elbow_m: None,
            leader_end_m: None,
            label_text: "ELB-9601".to_string(),
            partition_id: None,
        });
        w.dimensions.push(DimensionSpec {
            id: 9608,
            view_id: 201,
            kind: DimensionKind::Linear,
            dimension_line_origin_m: [0.0, 0.0, 0.0],
            dimension_line_dir: [1.0, 0.0, 0.0],
            references: vec![],
            segments: vec![],
            measured_values: vec![6.0, 6.0, 6.0],
            locked: true,
            partition_id: None,
        });
    }

    let (st_ifc, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st_ifc, StatusCode::OK);
    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE14_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc).expect("dump Wave 14 IFC");
    }

    let (st_val, val_body) = http_call(addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&tok), None).await;
    assert_eq!(st_val, StatusCode::OK);
    let report: Value = serde_json::from_str(&val_body).expect("validation json");
    assert_eq!(report["valid"], true, "IFC4 validation failed: {val_body}");
    assert_eq!(report["error_count"], 0, "IFC4 error_count > 0: {val_body}");
    assert_eq!(report["warning_count"], 0, "IFC4 warning_count > 0: {val_body}");
}
