//! Wave 10 TDD: IFC4 Building Systems & Electrical Distribution Circuits,
//! Thermal/Acoustic/Fire Performance Completeness (`Pset_*Common`), and
//! 5D Cost / Bill of Quantities (`IfcCostSchedule` / `IfcCostItem` / `IfcCostValue`).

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
use revcraft_rvt_writer::{CategoryId, CostRateSpec, ElectricalCircuitLoadSpec, QtoUnit};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave10.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave10-ifc4-systems-perf-cost!!!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave10-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave10-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave10-admin", "wave10-editor", Role::Editor, now)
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
    let req = b.body(req_body).expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes().to_vec();
    (status, bytes)
}

async fn post_json(addr: SocketAddr, uri: &str, tok: &str, body: Value) -> (StatusCode, Value) {
    let (st, bytes) = http_call(addr, Method::POST, uri, tok, Some(body)).await;
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (st, val)
}

async fn export_ifc4(addr: SocketAddr, tok: &str) -> String {
    let (st, bytes) = http_call(addr, Method::GET, "/api/studio/export/ifc4", tok, None).await;
    assert_eq!(st, StatusCode::OK, "export ifc4 failed: {}", String::from_utf8_lossy(&bytes));
    String::from_utf8(bytes).expect("utf8")
}

async fn populate_wave10_scene(addr: SocketAddr, state: &StudioState, tok: &str) {
    let level_id = state.writer.read().expect("writer").levels[0].id;
    // Add Curtain Wall
    let (st, cw) = post_json(
        addr,
        "/api/studio/curtain-walls",
        tok,
        json!({
            "level_id": level_id,
            "start_m": [0.0, 8.0],
            "end_m": [6.0, 8.0],
            "height_m": 3.0,
            "bay_count": 2,
            "transom_count": 1,
            "name": "North Facade Curtain Wall"
        }),
    )
    .await;
    assert!(st.is_success(), "curtain wall failed ({st}): {cw}");

    // Add ElectricalCircuitLoadSpec + CostRateSpec + Railing directly onto RvtWriter
    {
        let mut w = state.writer.write().expect("writer");
        w.add_element(revcraft_rvt_writer::ElementSpec {
            id: 9901,
            category: CategoryId::Railing,
            placed: true,
            bbox: revcraft_rvt_writer::FeetBox { min: [0.0, 3.0, 0.0], max: [12.0, 3.3, 3.5] },
            refs: vec![],
        });
        w.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 1,
            system_id: None,
            panel_name: "LP-1".to_string(),
            circuit_number: "1".to_string(),
            description: "Level 1 General Lighting".to_string(),
            voltage_v: 277.0,
            phases: 1,
            power_factor: 0.95,
            apparent_load_va: 1800.0,
            demand_factor: 0.85,
            breaker_rating_a: 20.0,
            wire_size_awg: "12 AWG".to_string(),
            partition_id: None,
        });
        w.add_electrical_circuit_load(ElectricalCircuitLoadSpec {
            id: 2,
            system_id: None,
            panel_name: "PP-1".to_string(),
            circuit_number: "3,5,7".to_string(),
            description: "3-Phase HVAC Feeder".to_string(),
            voltage_v: 480.0,
            phases: 3,
            power_factor: 0.90,
            apparent_load_va: 12000.0,
            demand_factor: 0.80,
            breaker_rating_a: 30.0,
            wire_size_awg: "10 AWG".to_string(),
            partition_id: None,
        });
        w.add_cost_rate(CostRateSpec {
            id: 1,
            classification_code: "03 30 00".to_string(),
            description: "Cast-in-Place Concrete Slab".to_string(),
            category: CategoryId::Floor,
            unit: QtoUnit::CubicMeter,
            unit_cost: 240.0,
            currency: "USD".to_string(),
            waste_factor_pct: 5.0,
        });
        w.add_cost_rate(CostRateSpec {
            id: 2,
            classification_code: "05 12 00".to_string(),
            description: "Structural Steel Framing".to_string(),
            category: CategoryId::Column,
            unit: QtoUnit::Each,
            unit_cost: 1850.0,
            currency: "USD".to_string(),
            waste_factor_pct: 2.0,
        });
        w.add_cost_rate(CostRateSpec {
            id: 3,
            classification_code: "08 11 00".to_string(),
            description: "Exterior Doors & Frames".to_string(),
            category: CategoryId::Door,
            unit: QtoUnit::Each,
            unit_cost: 1250.0,
            currency: "USD".to_string(),
            waste_factor_pct: 0.0,
        });
    }
}

#[tokio::test]
async fn wave10_building_systems_and_electrical_distribution_circuits() {
    let (addr, state, tok, _dir) = setup_app().await;
    populate_wave10_scene(addr, &state, &tok).await;
    let ifc = export_ifc4(addr, &tok).await;

    // 1. IfcBuildingSystem with exact IFC4 attribute order ([5]=PredefinedType, [6]=LongName)
    assert!(ifc.contains("=IFCBUILDINGSYSTEM("), "expected IFCBUILDINGSYSTEM");
    assert!(ifc.contains(",.LOADBEARING.,"), "expected LOADBEARING building system");
    assert!(ifc.contains(",.OUTERSHELL.,"), "expected OUTERSHELL building system");
    assert!(ifc.contains(",.FENESTRATION.,"), "expected FENESTRATION building system");
    assert!(ifc.contains(",.TRANSPORT.,"), "expected TRANSPORT building system");

    // 2. IfcDistributionCircuit from writer.electrical_circuit_loads + Pset_DistributionSystemTypeElectrical
    assert!(ifc.contains("=IFCDISTRIBUTIONCIRCUIT("), "expected IFCDISTRIBUTIONCIRCUIT");
    assert!(ifc.contains("'LP-1 / 1'"), "expected LP-1 circuit 1");
    assert!(ifc.contains("'PP-1 / 3,5,7'"), "expected PP-1 circuit 3,5,7");
    assert!(ifc.contains("'Pset_DistributionSystemTypeElectrical'"), "expected standard Pset_DistributionSystemTypeElectrical");
    assert!(ifc.contains("'Diversity',$,IFCPOSITIVERATIOMEASURE("), "expected Diversity as IFCPOSITIVERATIOMEASURE");
    assert!(ifc.contains("'NumberOfLiveConductors',$,IFCINTEGER("), "expected NumberOfLiveConductors as IFCINTEGER");
    assert!(
        ifc.contains("'MaximumAllowedVoltageDrop',$,IFCELECTRICVOLTAGEMEASURE("),
        "expected MaximumAllowedVoltageDrop as IFCELECTRICVOLTAGEMEASURE"
    );
    assert!(!ifc.contains("'Pset_ElectricalCircuit'"), "must NEVER emit non-standard Pset_ElectricalCircuit");

    // 3. Systems linked to building via IFCRELSERVICESBUILDINGS
    assert!(ifc.contains("=IFCRELSERVICESBUILDINGS("), "expected IFCRELSERVICESBUILDINGS");
}

#[tokio::test]
async fn wave10_thermal_acoustic_fire_performance_completeness() {
    let (addr, state, tok, _dir) = setup_app().await;
    populate_wave10_scene(addr, &state, &tok).await;
    let ifc = export_ifc4(addr, &tok).await;

    // Must never invent non-standard Pset_ names
    assert!(!ifc.contains("'Pset_ThermalTransmittance'"), "must not emit non-standard Pset_ThermalTransmittance");
    assert!(!ifc.contains("'Pset_FireRating'"), "must not emit non-standard Pset_FireRating");

    // Standard Pset_*Common sets must carry ThermalTransmittance, FireRating, AcousticRating
    let thermal_count = ifc.matches("'ThermalTransmittance',$,IFCTHERMALTRANSMITTANCEMEASURE(").count();
    let fire_count = ifc.matches("'FireRating',$,IFCLABEL(").count();
    let acoustic_count = ifc.matches("'AcousticRating',$,IFCLABEL(").count();
    assert!(thermal_count >= 5, "expected ThermalTransmittance across envelope elements, got {thermal_count}");
    assert!(fire_count >= 6, "expected FireRating across envelope + structural elements, got {fire_count}");
    assert!(acoustic_count >= 5, "expected AcousticRating across Wall/Slab/Door/Window/CurtainWall, got {acoustic_count}");
}

#[tokio::test]
async fn wave10_5d_cost_schedule_items_values_and_product_links() {
    let (addr, state, tok, _dir) = setup_app().await;
    populate_wave10_scene(addr, &state, &tok).await;
    let ifc = export_ifc4(addr, &tok).await;

    // 5D BoQ hierarchy: IfcProject -> IfcRelDeclares -> IfcCostSchedule -> IfcCostItem -> IfcCostValue + IfcProduct
    assert!(ifc.contains("=IFCMONETARYUNIT('USD');"), "expected IFCMONETARYUNIT('USD')");
    assert!(ifc.contains("=IFCCOSTSCHEDULE("), "expected IFCCOSTSCHEDULE");
    assert!(
        ifc.contains(",.PRICEDBILLOFQUANTITIES.,") || ifc.contains(",.BUDGET.,"),
        "expected PRICEDBILLOFQUANTITIES or BUDGET cost schedule"
    );
    assert!(ifc.contains("=IFCCOSTITEM("), "expected IFCCOSTITEM");
    assert!(ifc.contains("=IFCCOSTVALUE("), "expected IFCCOSTVALUE");
    assert!(ifc.contains("IFCMONETARYMEASURE("), "expected IFCMONETARYMEASURE on IfcCostValue");
    assert!(
        !ifc.contains("IFCCOSTVALUE(") || !ifc.lines().any(|l| l.contains("=IFCCOSTVALUE(") && l.contains("IFCREAL(")),
        "must upgrade IFCREAL to IFCMONETARYMEASURE on all IfcCostValues"
    );
    assert!(ifc.contains("'03 30 00'"), "expected CSI 03 30 00 concrete slab cost item");
    assert!(ifc.contains("'05 12 00'"), "expected CSI 05 12 00 structural steel cost item");
    assert!(ifc.contains("'08 11 00'"), "expected CSI 08 11 00 doors cost item");
    // Must link cost items to schedule and products to cost items via IFCRELASSIGNSTOCONTROL (RelatedObjectsType = $ per IFC4)
    assert!(ifc.contains("'CostScheduleItems',$,("), "expected IFCRELASSIGNSTOCONTROL linking CostItems to CostSchedule");
    assert!(ifc.contains("'CostItemProducts',$,("), "expected IFCRELASSIGNSTOCONTROL linking Products to CostItems");
    assert!(
        ifc.lines().filter(|l| l.contains("'CostItemProducts'")).all(|l| l.contains("),$,#")),
        "IFCRELASSIGNSTOCONTROL.RelatedObjectsType must be $ (deprecated in IFC4)"
    );
}

#[tokio::test]
async fn wave10_full_scene_export_for_live_ifcopenshell_and_zero_errors() {
    let (addr, state, tok, _dir) = setup_app().await;
    populate_wave10_scene(addr, &state, &tok).await;
    let ifc = export_ifc4(addr, &tok).await;

    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE10_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc).unwrap();
    }

    let (vst, vbytes) = http_call(addr, Method::GET, "/api/studio/audit/ifc4-validation", &tok, None).await;
    let vval: Value = serde_json::from_slice(&vbytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&vbytes)}));
    assert_eq!(vst, StatusCode::OK, "audit/ifc4-validation failed: {vval}");
    assert_eq!(vval["valid"], true, "IFC4 validator failed: {vval}");
    assert_eq!(vval["error_count"], 0, "IFC4 errors: {vval}");
    assert_eq!(vval["warning_count"], 0, "IFC4 warnings: {vval}");
}
