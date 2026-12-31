//! Wave 15 TDD: IFC4 Electrical Panels & Circuit Loads (`IfcElectricDistributionBoard` +
//! `IfcDistributionSystem .ELECTRICAL.` + NEC 80% summary & circuit groups),
//! 2D Detailing & Graphics (`FilledRegion` / `DetailLine` / `DetailComponent` `IfcAnnotation` + `Curve2D`),
//! Sheets (`IfcDocumentInformation`/`IfcDocumentReference` WR1), Views, View Templates, View Filters,
//! Color Fill Schemes, Coordination Views, Custom Schedules (`RevCraft_ScheduleDefinition`),
//! and Parametric Family Formulas & Constraints (`IfcMetric` + `IfcRelAssociatesConstraint`).
//!
//! Verifies end-to-end via Studio HTTP `/api/studio/export/ifc4` and
//! `/api/studio/audit/ifc4-validation`, plus `REVCRAFT_WAVE15_DUMP_IFC`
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
    CategoryId, ColorFillSchemeSpec, ColorFillSwatchSpec, CoordinationViewSpec, DetailComponentSpec, DetailLevel, DetailLineSpec,
    DetailLineStyle, ElectricalCircuitLoadSpec, FamilyConstraintKind, FamilyConstraintSpec, FamilyFormulaSpec, FillPatternKind,
    FilledRegionSpec, GraphicOverrideSpec, ScheduleAggregate, ScheduleFieldSpec, ScheduleSpec, SheetSpec, ViewDiscipline, ViewFilterRuleOp,
    ViewFilterRuleSpec, ViewFilterSpec, ViewKind, ViewSpec, ViewTemplateSpec, ViewportPlacementSpec, VisualStyle,
};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave15.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave15-ifc4-electrical-detailing-views-schedules-formulas").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave15-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave15-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave15-admin", "wave15-editor", Role::Editor, now)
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
    let req = if let Some(b) = body {
        builder.header("content-type", "application/json").body(Body::from(b.to_string())).expect("req")
    } else {
        builder.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("resp");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn seed_wave15_fixtures(state: &StudioState) {
    let mut w = state.writer.write().expect("writer write");
    let level_id = w.levels.first().map(|l| l.id).unwrap_or(1);
    let wall_id = w.elements.first().map(|e| e.id).unwrap_or(100);

    // 23a. Electrical Panels & Circuit Loads (1 normal 3-phase + 1 overloaded 1-phase > 80% NEC)
    w.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
        id: 15101,
        system_id: None,
        panel_name: "LP-1A".to_string(),
        circuit_number: "1,3,5".to_string(),
        description: "HVAC Rooftop Chiller".to_string(),
        voltage_v: 480.0,
        phases: 3,
        power_factor: 0.90,
        apparent_load_va: 24_000.0,
        demand_factor: 0.85,
        breaker_rating_a: 40.0,
        wire_size_awg: "#8 AWG".to_string(),
        partition_id: None,
    });
    w.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
        id: 15102,
        system_id: None,
        panel_name: "LP-1A".to_string(),
        circuit_number: "2".to_string(),
        description: "Server Rack Receptacles".to_string(),
        voltage_v: 120.0,
        phases: 1,
        power_factor: 0.95,
        apparent_load_va: 2_160.0,
        demand_factor: 1.0,
        breaker_rating_a: 20.0, // 18A / 20A = 90% > 80% continuous overload
        wire_size_awg: "#12 AWG".to_string(),
        partition_id: None,
    });

    // 23c. View + Sheet + View Template + View Filter + Color Fill Scheme + Coordination View
    let _ = w.add_view(ViewSpec {
        id: 15201,
        name: "Level 1 Architectural Plan".to_string(),
        kind: ViewKind::FloorPlan,
        discipline: ViewDiscipline::Architectural,
        scale: 100,
        level_id: Some(level_id),
        phase_id: None,
        crop_box_m: Some(([0.0, 0.0, 0.0], [20.0, 15.0, 4.0])),
    });
    let _ = w.add_sheet(SheetSpec {
        id: 15202,
        sheet_number: "A101".to_string(),
        sheet_name: "First Floor Plan".to_string(),
        title_block_name: "ISO A1 Metric".to_string(),
        width_mm: 841.0,
        height_mm: 594.0,
        viewports: vec![ViewportPlacementSpec {
            id: 15203,
            view_id: 15201,
            detail_number: "1".to_string(),
            title_on_sheet: "Level 1 Plan".to_string(),
            center_mm: [360.0, 300.0],
        }],
    });
    w.view_filters.push(ViewFilterSpec {
        id: 15204,
        name: "Fire Rated Walls".to_string(),
        categories: vec![CategoryId::Wall],
        rules: vec![ViewFilterRuleSpec { field_name: "FireRating".to_string(), op: ViewFilterRuleOp::Contains, value: "2HR".to_string() }],
        match_all: true,
        overrides: GraphicOverrideSpec {
            visible: Some(true),
            halftone: Some(false),
            projection_line_color: Some([220, 38, 38]),
            projection_line_weight: Some(6),
            transparency_pct: Some(0),
            ..GraphicOverrideSpec::default()
        },
    });
    w.view_templates.push(ViewTemplateSpec {
        id: 15205,
        name: "Arch Plan 1:100".to_string(),
        scale: 100,
        detail_level: DetailLevel::Fine,
        visual_style: VisualStyle::HiddenLine,
        category_overrides: vec![],
        filter_ids: vec![15204],
        applied_view_ids: vec![15201],
    });
    w.color_fill_schemes.push(ColorFillSchemeSpec {
        id: 15206,
        name: "Department Color Fill".to_string(),
        category: CategoryId::Room,
        parameter_name: "Department".to_string(),
        swatches: vec![ColorFillSwatchSpec {
            label: "Engineering".to_string(),
            match_value: "Engineering".to_string(),
            color_rgb: [59, 130, 246],
        }],
    });
    w.coordination_views.push(CoordinationViewSpec {
        id: 15207,
        name: "MEP vs Structure Clash View".to_string(),
        view_id: 15201,
        phase_id: None,
        clearance_tolerance_m: 0.05,
        discipline_categories: vec![CategoryId::Wall, CategoryId::Duct, CategoryId::Pipe],
    });

    // 23b. 2D Detailing & Graphics
    w.filled_regions.push(FilledRegionSpec {
        id: 15301,
        view_id: 15201,
        name: "Concrete Slab Hatch".to_string(),
        is_masking: false,
        pattern_kind: FillPatternKind::Drafting,
        pattern_name: "ANSI37".to_string(),
        foreground_color: [100, 116, 139],
        background_opaque: true,
        outer_loop_xy_m: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]],
        void_loops_xy_m: vec![vec![[1.0, 1.0], [2.0, 1.0], [2.0, 2.0], [1.0, 2.0]]],
        partition_id: None,
    });
    w.detail_lines.push(DetailLineSpec {
        id: 15302,
        view_id: 15201,
        start_xy_m: [0.0, 0.0],
        end_xy_m: [3.0, 4.0],
        style: DetailLineStyle::MediumLines,
        line_weight: Some(4),
        color: None,
        partition_id: None,
    });
    w.detail_components.push(DetailComponentSpec {
        id: 15303,
        view_id: 15201,
        family_name: "Break Line".to_string(),
        type_name: "Standard 300mm".to_string(),
        origin_m: [2.0, 1.5],
        width_m: 1.2,
        height_m: 0.3,
        rotation_deg: 30.0,
        mirrored: false,
        draw_order: 10,
        partition_id: None,
    });

    // 23d. Custom Schedule
    let _ = w.add_schedule(ScheduleSpec {
        id: 15401,
        name: "Wall Schedule".to_string(),
        target_category: CategoryId::Wall,
        fields: vec![
            ScheduleFieldSpec {
                key: "ElementId".to_string(),
                heading: "ID".to_string(),
                aggregate: ScheduleAggregate::None,
                hidden: false,
                column_width_mm: Some(25.0),
            },
            ScheduleFieldSpec {
                key: "Area_m2".to_string(),
                heading: "Area".to_string(),
                aggregate: ScheduleAggregate::Sum,
                hidden: false,
                column_width_mm: Some(30.0),
            },
        ],
        filters: vec![],
        sort_by: vec![],
        itemize_every_instance: true,
        show_grand_totals: true,
        phase_id: None,
        partition_id: None,
    });

    // 23e. Parametric Family Formulas & Constraints
    w.add_family_formula(FamilyFormulaSpec {
        parameter_name: "ClearHeight".to_string(),
        expression: "DoorHeight - 0.05".to_string(),
        unit_label: "m".to_string(),
    });
    w.add_family_constraint(FamilyConstraintSpec {
        id: 15501,
        name: "MinWallThickness".to_string(),
        kind: FamilyConstraintKind::MinMaxBound,
        parameter_name: "Width".to_string(),
        target_element_ids: vec![wall_id],
        min_value: Some(0.15),
        max_value: Some(0.60),
        locked_value: None,
        locked: true,
        partition_id: None,
    });
}

#[tokio::test]
async fn wave15_electrical_panels_and_nec_circuit_loads_over_http() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave15_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK, "export/ifc4 failed: {ifc}");
    assert!(ifc.contains("IFCELECTRICDISTRIBUTIONBOARD("), "missing IfcElectricDistributionBoard");
    assert!(ifc.contains("'REVCRAFT_PANEL:lp-1a',.DISTRIBUTIONBOARD.)"), "missing panel tag & predefined type");
    assert!(ifc.contains("IFCDISTRIBUTIONSYSTEM(") && ifc.contains(".ELECTRICAL.)"), "missing .ELECTRICAL. distribution system");
    assert!(ifc.contains("'RevCraft_ElectricalPanelSummary'"), "missing panel summary pset");
    assert!(ifc.contains("'OverloadedCircuitCount',$,IFCCOUNTMEASURE(1)"), "expected 1 overloaded circuit (>80% NEC)");
    assert!(ifc.contains("'RevCraft_ElectricalCircuit'"), "missing per-circuit pset");
    assert!(ifc.contains(".ELECTRICCURRENTUNIT.,$,.AMPERE."), "missing AMPERE unit");
    assert!(ifc.contains(".ELECTRICVOLTAGEUNIT.,$,.VOLT."), "missing VOLT unit");
    assert!(ifc.contains(".POWERUNIT.,$,.WATT."), "missing WATT unit");
    assert!(!ifc.contains("=IFCBUILDINGELEMENTPROXY("), "Wave 15 must preserve zero-proxy invariant");
}

#[tokio::test]
async fn wave15_2d_detailing_annotations_and_curve2d_over_http() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave15_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("'Filled Region 15301'"), "missing FilledRegion IfcAnnotation");
    assert!(ifc.contains("'RevCraft_FilledRegion'"), "missing RevCraft_FilledRegion pset");
    assert!(ifc.contains("'OuterArea',$,IFCAREAMEASURE(12.0000)"), "expected 4x3 = 12.0 m2 outer area");
    assert!(ifc.contains("'Detail Line 15302'"), "missing DetailLine IfcAnnotation");
    assert!(ifc.contains("'RevCraft_DetailLine'"), "missing RevCraft_DetailLine pset");
    assert!(ifc.contains("'Length',$,IFCLENGTHMEASURE(5.0000)"), "expected 3-4-5 triangle length = 5.0 m");
    assert!(ifc.contains("'Detail Component 15303'"), "missing DetailComponent IfcAnnotation");
    assert!(ifc.contains("'RevCraft_DetailComponent'"), "missing RevCraft_DetailComponent pset");
    assert!(ifc.contains("'FootPrint','Curve2D'"), "missing 2D Curve2D representation");
}

#[tokio::test]
async fn wave15_views_sheets_schedules_and_parametric_constraints_over_http() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave15_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ifc.contains("IFCDOCUMENTINFORMATION('SHT-15202'"), "missing Sheet IfcDocumentInformation");
    assert!(ifc.contains("IFCDOCUMENTREFERENCE($,'SHT-15202',$,"), "missing WR1-compliant Sheet IfcDocumentReference (Name=$)");
    assert!(ifc.contains("'RevCraft_Sheet'"), "missing RevCraft_Sheet pset");
    assert!(ifc.contains("'RevCraft_View'"), "missing RevCraft_View pset");
    assert!(ifc.contains("'RevCraft_ViewTemplate'"), "missing RevCraft_ViewTemplate pset");
    assert!(ifc.contains("'RevCraft_ViewFilter'"), "missing RevCraft_ViewFilter pset");
    assert!(ifc.contains("'RevCraft_ColorFillScheme'"), "missing RevCraft_ColorFillScheme pset");
    assert!(ifc.contains("'RevCraft_CoordinationView'"), "missing RevCraft_CoordinationView pset");
    assert!(ifc.contains("'RevCraft_ScheduleDefinition'"), "missing RevCraft_ScheduleDefinition pset");
    assert!(ifc.contains("IFCMETRIC('Formula:ClearHeight'"), "missing Formula IfcMetric");
    assert!(ifc.contains("IFCMETRIC('Constraint:15501:MinWallThickness:Min'"), "missing Constraint Min IfcMetric");
    assert!(ifc.contains("IFCMETRIC('Constraint:15501:MinWallThickness:Max'"), "missing Constraint Max IfcMetric");
    assert!(ifc.contains("IFCRELASSOCIATESCONSTRAINT("), "missing IfcRelAssociatesConstraint");
}

#[tokio::test]
async fn wave15_full_scene_export_for_live_ifcopenshell_and_zero_errors() {
    let (addr, state, tok, _dir) = setup_app().await;
    seed_wave15_fixtures(&state);

    let (st, ifc) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st, StatusCode::OK);
    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE15_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc).expect("dump wave15 ifc");
    }

    let (vst, vbody) = http_call(addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&tok), None).await;
    assert_eq!(vst, StatusCode::OK, "audit failed: {vbody}");
    let v: Value = serde_json::from_str(&vbody).expect("json");
    assert_eq!(v["error_count"].as_u64(), Some(0), "expected 0 Stage 3 validation errors: {vbody}");
    assert_eq!(v["valid"].as_bool(), Some(true), "expected Stage 3 validation valid=true: {vbody}");
}
