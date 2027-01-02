//! Wave 25 TRUE RED -> GREEN TDD suite:
//! - P2 #30: `GET /api/studio/materials` synthesizes active-model materials, assignments,
//!   mass, and embodied carbon from placed physical elements when no manual material-library
//!   POSTs exist.
//! - P2 #31: `GET /api/studio/export/cobie` emits `Space` worksheet rows for committed
//!   `CategoryId::Room` elements matching `GET /api/studio/schedules/rooms`.
//! - P2 #32: `POST /api/studio/ifc/validate-file` and `POST /api/studio/ifc/parse-graph`
//!   accept full-size RevCraft IFC4 exports (>512 KiB and >2,000 STEP entities).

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
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, String, StudioState, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave25.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave25-materials-cobie-ifc-limits-test-key-0123456789abcdef").expect("auth");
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

async fn http_json(addr: SocketAddr, method: Method, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, Value) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", "localhost").header("authorization", format!("Bearer {tok}"));
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = sender.send_request(builder.body(req_body).unwrap()).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));
    (status, parsed)
}

#[tokio::test]
async fn wave25_issue30_materials_synthesizes_from_active_model() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Seed physical elements (Wall, Floor, Column, Pipe) + a non-physical Room
    for payload in [
        json!({"category": "Wall", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 0.25, "height_z_m": 3.0}),
        json!({"category": "Floor", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 6.0, "width_y_m": 6.0, "height_z_m": 0.20}),
        json!({"category": "StructuralColumn", "x_m": 0.0, "y_m": 0.0, "z_m": 0.0, "length_x_m": 0.40, "width_y_m": 0.40, "height_z_m": 3.0}),
        json!({"category": "Pipe", "x_m": 1.0, "y_m": 1.0, "z_m": 2.5, "length_x_m": 4.0, "width_y_m": 0.10, "height_z_m": 0.10}),
    ] {
        let (st, body) = http_json(addr, Method::POST, "/api/studio/elements", &tok, Some(payload)).await;
        assert_eq!(st, StatusCode::CREATED, "seed element failed: {body}");
    }
    {
        let mut w = state.writer.write().expect("w");
        w.elements.push(ElementSpec {
            id: 98501,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [15.0, 15.0, 10.0] },
            refs: vec![],
        });
    }

    // Without any manual POST /api/studio/materials, GET /api/studio/materials must reflect active physical elements
    let (st, mat) = http_json(addr, Method::GET, "/api/studio/materials", &tok, None).await;
    assert_eq!(st, StatusCode::OK, "materials GET failed: {mat}");
    let total_materials = mat["total_materials"].as_u64().unwrap_or(0);
    let assigned_count = mat["assigned_element_count"].as_u64().unwrap_or(0);
    let mass_kg = mat["gross_bbox_mass_kg_est"].as_f64().unwrap_or(0.0);
    let carbon = mat["gross_bbox_embodied_carbon_kgco2e_est"].as_f64().unwrap_or(0.0);
    assert!(total_materials >= 4, "expected >=4 synthesized materials for Wall/Floor/Column/Pipe, got {total_materials}: {mat}");
    assert!(assigned_count >= 4, "expected >=4 assigned physical elements, got {assigned_count}: {mat}");
    assert!(mass_kg > 1000.0, "expected positive gross_bbox_mass_kg_est, got {mass_kg}");
    assert!(carbon > 100.0, "expected positive gross_bbox_embodied_carbon_kgco2e_est, got {carbon}");
    assert_eq!(mat["materials"].as_array().map(Vec::len).unwrap_or(0), total_materials as usize);
    assert_eq!(mat["assignments"].as_object().map(serde_json::Map::len).unwrap_or(0), assigned_count as usize);
    // Non-physical Room (98501) must NOT be assigned a physical material
    assert!(mat["assignments"].get("98501").is_none(), "Room element must be excluded from physical material assignments: {mat}");
}

#[tokio::test]
async fn wave25_issue31_cobie_export_includes_committed_rooms_in_space_sheet() {
    let (addr, tok, state, _dir) = setup_app().await;

    // Clear explicit room_identities/energy_spaces and seed 2 committed CategoryId::Room elements
    {
        let mut w = state.writer.write().expect("w");
        w.room_identities.clear();
        w.energy_spaces.clear();
        w.elements.push(ElementSpec {
            id: 98601,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox { min: [0.0, 0.0, 0.0], max: [16.0, 12.0, 10.0] },
            refs: vec![],
        });
        w.elements.push(ElementSpec {
            id: 98602,
            category: CategoryId::Room,
            placed: true,
            bbox: FeetBox { min: [16.0, 0.0, 0.0], max: [32.0, 12.0, 10.0] },
            refs: vec![],
        });
    }

    let (st_r, rooms) = http_json(addr, Method::GET, "/api/studio/schedules/rooms", &tok, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let room_count = rooms["total_rooms"].as_u64().unwrap_or(0);
    assert!(room_count >= 2, "expected >=2 rooms in schedule, got {room_count}");

    let (st_c, cobie) = http_json(addr, Method::GET, "/api/studio/export/cobie", &tok, None).await;
    assert_eq!(st_c, StatusCode::OK, "cobie export failed: {cobie}");
    let space_csv = cobie["Space"].as_str().expect("Space worksheet missing");
    let data_rows: Vec<&str> = space_csv.lines().skip(1).filter(|l| !l.trim().is_empty()).collect();
    assert!(
        data_rows.len() >= room_count as usize,
        "expected COBie Space sheet to contain at least {room_count} room rows, got {}:\n{space_csv}",
        data_rows.len()
    );
    assert!(space_csv.contains("RM-98601"), "expected RM-98601 in Space CSV:\n{space_csv}");
    assert!(space_csv.contains("RM-98602"), "expected RM-98602 in Space CSV:\n{space_csv}");
}

#[tokio::test]
async fn wave25_issue32_ifc4_validate_and_parse_graph_accept_large_export_payloads() {
    let (addr, tok, _state, _dir) = setup_app().await;

    // Build a valid IFC4 STEP payload > 550 KiB and > 3,000 entities (exceeding old 512 KiB body limit & 2,000 entity cap)
    let mut step = String::with_capacity(750_000);
    step.push_str(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('ViewDefinition [CoordinationView_V2.0]'),'2;1');\n\
         FILE_NAME('large_roundtrip.ifc','2027-01-01T00:00:00',('RevCraft'),('RevCraft'),'RevCraft','RevCraft','');\n\
         FILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n\
         #1=IFCPROJECT('0000000000000000000001',$,'LargeProject',$,$,$,$,$,#9);\n\
         #2=IFCSITE('0000000000000000000002',$,'Site',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);\n\
         #3=IFCBUILDING('0000000000000000000003',$,'Bldg',$,$,$,$,$,.ELEMENT.,$,$,$);\n\
         #4=IFCBUILDINGSTOREY('0000000000000000000004',$,'Level 1',$,$,$,$,$,.ELEMENT.,0.0);\n\
         #5=IFCRELAGGREGATES('0000000000000000000005',$,$,$,#1,(#2));\n\
         #6=IFCRELAGGREGATES('0000000000000000000006',$,$,$,#2,(#3));\n\
         #7=IFCRELAGGREGATES('0000000000000000000007',$,$,$,#3,(#4));\n\
         #8=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
         #9=IFCUNITASSIGNMENT((#8));\n",
    );
    for i in 10..=3010 {
        step.push_str(&format!(
            "#{i}=IFCPROPERTYSINGLEVALUE('Prop_{i:05}_LargeRoundtripPaddingNameForPayloadSize',$,IFCTEXT('Value_{i:05}_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'),$);\n"
        ));
    }
    step.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
    assert!(step.len() > 550_000, "test payload must exceed old 512 KiB limit, got {}", step.len());

    let (st_val, val_body) =
        http_json(addr, Method::POST, "/api/studio/ifc/validate-file", &tok, Some(json!({ "step_text": step, "expected_schema": "IFC4" })))
            .await;
    assert_eq!(st_val, StatusCode::OK, "validate-file should accept >512KiB & >2000 entities: {val_body}");
    assert_eq!(val_body["conformant"], true, "expected conformant=true: {val_body}");
    assert!(val_body["entity_count"].as_u64().unwrap_or(0) >= 3000, "expected >=3000 entities: {val_body}");

    let (st_pg, pg_body) =
        http_json(addr, Method::POST, "/api/studio/ifc/parse-graph", &tok, Some(json!({ "step_text": step, "max_entities": 500 }))).await;
    assert_eq!(st_pg, StatusCode::OK, "parse-graph should accept >512KiB & >2000 entities: {pg_body}");
    assert_eq!(pg_body["detected_schema"], "IFC4", "expected IFC4 schema: {pg_body}");
    assert!(pg_body["entity_count"].as_u64().unwrap_or(0) >= 3000, "expected >=3000 entity_count: {pg_body}");
}
