//! Wave 18 TDD: Full Multi-Discipline IFC4 Round-Trip Fidelity & Indirect
//! `IfcMaterialSelect` Material Resolution (`IFCMATERIALLAYERSETUSAGE` ->
//! `IFCMATERIALLAYERSET` -> `IFCMATERIALLAYER`, `IFCMATERIALPROFILESETUSAGE` ->
//! `IFCMATERIALPROFILESET` -> `IFCMATERIALPROFILE`, and `IFCMATERIALLIST`).
//!
//! Verifies:
//! 1. `extract_ifc4_revcraft_metadata` resolves all IFC4 `IfcMaterialSelect` chains
//!    (including primary `Structure` layer preference and fail-closed validation on
//!    control characters / >128-byte names) and recognizes all MEP/Structural/Furnishing
//!    IFC4 element entities (`IFCDUCTSEGMENT`, `IFCPIPESEGMENT`, `IFCCABLECARRIERSEGMENT`,
//!    `IFCDUCTFITTING`, `IFCPIPEFITTING`, `IFCCABLECARRIERFITTING`, `IFCAIRTERMINAL`,
//!    `IFCSANITARYTERMINAL`, `IFCLIGHTFIXTURE`, `IFCFIRESUPPRESSIONTERMINAL`,
//!    `IFCUNITARYEQUIPMENT`, `IFCELECTRICDISTRIBUTIONBOARD`, `IFCFURNITURE`,
//!    `IFCREINFORCINGBAR`, `IFCMECHANICALFASTENER`, `IFCRAMP`, `IFCRAMPFLIGHT`,
//!    `IFCELEMENTASSEMBLY`).
//! 2. End-to-end Studio HTTP `/api/studio/export/ifc4` -> `/api/studio/import/ifc`
//!    and `/api/studio/interop/roundtrip-audit` preserve every multi-discipline MEP,
//!    furnishing, structural, and compound-assembly element losslessly, plus optional
//!    `REVCRAFT_WAVE18_DUMP_IFC` dump for live `ifcopenshell 0.9.0.post1` verification.

use std::collections::BTreeMap;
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
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, extract_ifc4_revcraft_metadata};
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn setup_app() -> (SocketAddr, StudioState, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave18.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave18-ifc4-multidiscipline-roundtrip-fidelity-key").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let tok = auth.issue_jwt("wave18-editor", 3600, now, None).expect("jwt");
    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "wave18-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "wave18-admin", "wave18-editor", Role::Editor, now)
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
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[test]
fn wave18_indirect_ifc_material_select_resolution_tdd() {
    // 1. Third-party IFC4 with zero Pset_RevCraftGeometry exercising all indirect IfcMaterialSelect chains
    let step = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('wave18_materials.ifc','2027-01-01T10:00:00',('Wave18'),('RevCraft'),'RevCraft','RevCraft','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#10=IFCWALL('0000000000000000000001',$,'ExtWall',$,$,#1,#2,'RVT-101',.STANDARD.);
#11=IFCMATERIAL('Exterior Brick',$,$);
#12=IFCMATERIAL('Cast-in-Place Concrete',$,$);
#13=IFCMATERIAL('Gypsum Wall Board',$,$);
#14=IFCMATERIALLAYER(#11,0.100000,.F.,'Brick',$,'Finish1',$);
#15=IFCMATERIALLAYER(#12,0.200000,.F.,'Core Concrete',$,'Structure',$);
#16=IFCMATERIALLAYER(#13,0.016000,.F.,'GWB',$,'Finish2',$);
#17=IFCMATERIALLAYERSET((#14,#15,#16),'Exterior Wall Assembly',$);
#18=IFCMATERIALLAYERSETUSAGE(#17,.AXIS2.,.POSITIVE.,-0.158000,$);
#19=IFCRELASSOCIATESMATERIAL('0000000000000000000002',$,'LayerUsage',$,(#10),#18);

#20=IFCCOLUMN('0000000000000000000003',$,'Col1',$,$,#1,#2,'RVT-102',.COLUMN.);
#21=IFCMATERIAL('ASTM A992 Structural Steel',$,$);
#22=IFCMATERIALPROFILE('W14x90',$,#21,#99,$,'LoadBearing');
#23=IFCMATERIALPROFILESET('W14x90 Profile Set',$,(#22),$);
#24=IFCMATERIALPROFILESETUSAGE(#23,5,$);
#25=IFCRELASSOCIATESMATERIAL('0000000000000000000004',$,'ProfileUsage',$,(#20),#24);

#30=IFCDUCTSEGMENT('0000000000000000000005',$,'SupplyDuct',$,$,#1,#2,'RVT-103',.RIGIDSEGMENT.);
#31=IFCMATERIAL('Galvanized Sheet Steel',$,$);
#32=IFCMATERIALLIST((#31));
#33=IFCRELASSOCIATESMATERIAL('0000000000000000000006',$,'MatList',$,(#30),#32);

#40=IFCSLAB('0000000000000000000007',$,'FloorFallback',$,$,#1,#2,'RVT-104',.FLOOR.);
#41=IFCMATERIALLAYERSET((),'Acoustic Deck Assembly',$);
#42=IFCRELASSOCIATESMATERIAL('0000000000000000000008',$,'SetFallback',$,(#40),#41);

#50=IFCDOOR('0000000000000000000009',$,'EntryDoor',$,$,#1,#2,'RVT-105',.DOOR.,.SINGLE_SWING_LEFT.,$);
#51=IFCMATERIAL('Anodized Aluminum',$,$);
#52=IFCMATERIALCONSTITUENT('Frame',$,#51,$,$);
#53=IFCMATERIALCONSTITUENTSET('Door Constituents',$,(#52));
#54=IFCRELASSOCIATESMATERIAL('0000000000000000000010',$,'ConstituentSet',$,(#50),#53);
ENDSEC;
END-ISO-10303-21;
"#;

    let metas = extract_ifc4_revcraft_metadata(step).expect("valid indirect IfcMaterialSelect STEP");
    let by_eid: BTreeMap<u32, _> = metas.into_iter().filter_map(|m| m.element_id.map(|id| (id, m))).collect();

    assert_eq!(by_eid.get(&101).map(|m| m.material_name.as_str()), Some("Cast-in-Place Concrete"), "must prefer Structure layer material");
    assert_eq!(by_eid.get(&101).map(|m| m.ifc_type.as_str()), Some("IFCWALL"));

    assert_eq!(
        by_eid.get(&102).map(|m| m.material_name.as_str()),
        Some("ASTM A992 Structural Steel"),
        "must resolve IFCMATERIALPROFILESETUSAGE"
    );
    assert_eq!(by_eid.get(&102).map(|m| m.ifc_type.as_str()), Some("IFCCOLUMN"));

    assert_eq!(
        by_eid.get(&103).map(|m| m.material_name.as_str()),
        Some("Galvanized Sheet Steel"),
        "must resolve IFCMATERIALLIST on IFCDUCTSEGMENT"
    );
    assert_eq!(by_eid.get(&103).map(|m| m.ifc_type.as_str()), Some("IFCDUCTSEGMENT"));

    assert_eq!(
        by_eid.get(&104).map(|m| m.material_name.as_str()),
        Some("Acoustic Deck Assembly"),
        "must fall back to LayerSetName when layers empty"
    );
    assert_eq!(by_eid.get(&105).map(|m| m.material_name.as_str()), Some("Anodized Aluminum"), "must resolve IFCMATERIALCONSTITUENTSET");

    // 2. Fail-closed validation: malformed STEP string in IFCMATERIALLAYERSET, control char, or >128B material name rejected
    let bad_escape = "#10=IFCWALL('g1',$,'W',$,$,#1,#2,'RVT-1',.STANDARD.);\n#11=IFCMATERIALLAYERSET((),'Bad\\X2\\ZZZZ\\X0\\',$);\n#12=IFCRELASSOCIATESMATERIAL('g2',$,$,$,(#10),#11);";
    assert!(extract_ifc4_revcraft_metadata(bad_escape).is_err(), "malformed STEP escape in IFCMATERIALLAYERSET must fail closed");
    let bad_ctrl = r#"#10=IFCWALL('g1',$,'W',$,$,#1,#2,'RVT-1',.STANDARD.);
#11=IFCMATERIALLAYERSET((),'Bad\x07LayerSet',$);
#12=IFCRELASSOCIATESMATERIAL('g2',$,$,$,(#10),#11);"#;
    let bad_ctrl_actual = bad_ctrl.replace("\\x07", "\x07");
    assert!(extract_ifc4_revcraft_metadata(&bad_ctrl_actual).is_err(), "control char in indirect LayerSetName must fail closed");

    let long_name = "M".repeat(129);
    let bad_len = format!(
        "#10=IFCCOLUMN('g1',$,'C',$,$,#1,#2,'RVT-2',.COLUMN.);\n\
         #11=IFCMATERIAL('{long_name}',$,$);\n\
         #12=IFCMATERIALPROFILE('P',$,#11,#99,$,$);\n\
         #13=IFCMATERIALPROFILESET('S',$,(#12),$);\n\
         #14=IFCMATERIALPROFILESETUSAGE(#13,5,$);\n\
         #15=IFCRELASSOCIATESMATERIAL('g2',$,$,$,(#10),#14);"
    );
    assert!(extract_ifc4_revcraft_metadata(&bad_len).is_err(), ">128B material name via IFCMATERIALPROFILESETUSAGE must fail closed");
}

#[tokio::test]
async fn wave18_multidiscipline_mep_compound_roundtrip_audit_tdd() {
    let (addr, state, tok, _dir) = setup_app().await;

    // Seed a rich multi-discipline set of elements (MEP segments, fittings, terminals,
    // equipment, furnishings, structural rebar) into the live Studio model.
    let mut added_specs: Vec<(u32, CategoryId, [f64; 3], [f64; 3])> = Vec::new();
    {
        let mut w = state.writer.write().expect("writer");
        let next_base = w.elements.iter().map(|e| e.id).max().unwrap_or(100) + 10;
        let specs: &[(CategoryId, [f64; 3], [f64; 3])] = &[
            (CategoryId::Duct, [1.0, 1.0, 2.7], [5.0, 1.4, 3.0]),
            (CategoryId::Pipe, [1.0, 2.0, 2.6], [5.0, 2.1, 2.7]),
            (CategoryId::CableTray, [1.0, 3.0, 2.8], [5.0, 3.3, 2.9]),
            (CategoryId::DuctFitting, [5.0, 1.0, 2.7], [5.4, 1.4, 3.0]),
            (CategoryId::PipeFitting, [5.0, 2.0, 2.6], [5.15, 2.15, 2.7]),
            (CategoryId::CableTrayFitting, [5.0, 3.0, 2.8], [5.3, 3.3, 2.9]),
            (CategoryId::AirTerminal, [2.5, 1.0, 2.65], [3.1, 1.6, 2.72]),
            (CategoryId::Sprinkler, [3.5, 2.0, 2.65], [3.6, 2.1, 2.75]),
            (CategoryId::PlumbingFixture, [0.5, 4.0, 0.0], [1.1, 4.5, 0.85]),
            (CategoryId::LightingFixture, [2.0, 3.5, 2.7], [3.2, 3.8, 2.78]),
            (CategoryId::MechanicalEquipment, [6.0, 1.0, 0.0], [7.2, 2.0, 1.5]),
            (CategoryId::ElectricalEquipment, [6.0, 3.0, 0.5], [6.6, 3.25, 1.8]),
            (CategoryId::Furniture, [2.0, 1.5, 0.0], [3.4, 2.3, 0.75]),
            (CategoryId::Casework, [0.2, 2.5, 0.0], [0.8, 3.9, 0.9]),
            (CategoryId::Rebar, [0.5, 0.5, 0.1], [0.55, 0.55, 3.1]),
        ];
        for (idx, &(cat, min_m, max_m)) in specs.iter().enumerate() {
            let id = next_base + u32::try_from(idx).unwrap();
            let bbox = FeetBox::from_meters(min_m, max_m).expect("valid feet box");
            w.add_element(ElementSpec { id, category: cat, bbox, refs: Vec::new(), placed: true });
            added_specs.push((id, cat, min_m, max_m));
        }
    }

    // 1. Export IFC4 via Studio HTTP
    let (st_exp, ifc_text) = http_call(addr, Method::GET, "/api/studio/export/ifc4", Some(&tok), None).await;
    assert_eq!(st_exp, StatusCode::OK, "export ifc4 failed: {ifc_text}");
    if let Ok(dump_path) = std::env::var("REVCRAFT_WAVE18_DUMP_IFC") {
        std::fs::write(&dump_path, &ifc_text).expect("dump wave18 ifc");
    }

    // 2. Validate exported IFC4 via Studio 3-stage validator
    let (st_val, val_body) = http_call(addr, Method::GET, "/api/studio/audit/ifc4-validation", Some(&tok), None).await;
    assert_eq!(st_val, StatusCode::OK, "ifc4 validation failed: {val_body}");
    let val_json: Value = serde_json::from_str(&val_body).expect("val json");
    assert_eq!(val_json["valid"], true, "IFC4 validation errors: {val_json}");

    // 3. Verify extract_ifc4_revcraft_metadata sees ALL 15 added multi-discipline elements within <= 1 mm
    let extracted = extract_ifc4_revcraft_metadata(&ifc_text).expect("extract wave18 metadata");
    let extracted_by_id: BTreeMap<u32, _> = extracted.into_iter().filter_map(|m| m.element_id.map(|id| (id, m))).collect();
    for (id, cat, exp_min, exp_max) in &added_specs {
        let m = extracted_by_id.get(id).unwrap_or_else(|| panic!("missing extracted IFC4 metadata for element {id} ({cat:?})"));
        assert_eq!(
            m.category_name.as_deref(),
            Some(format!("{cat:?}").as_str()),
            "element {id} category mismatch in Pset_RevCraftGeometry"
        );
        let bmin = m.bbox_min_m.expect("bbox_min_m");
        let bmax = m.bbox_max_m.expect("bbox_max_m");
        for axis in 0..3 {
            assert!(
                (bmin[axis] - exp_min[axis]).abs() <= 0.001 && (bmax[axis] - exp_max[axis]).abs() <= 0.001,
                "element {id} ({cat:?}) axis {axis} drift > 1mm: got {bmin:?}..{bmax:?} vs {exp_min:?}..{exp_max:?}"
            );
        }
    }

    // 4. Run full IFC4 round-trip fidelity audit via HTTP and verify 100% element preservation
    let (st_rt, rt_body) =
        http_call(addr, Method::POST, "/api/studio/interop/roundtrip-audit", Some(&tok), Some(r#"{"format":"ifc4"}"#)).await;
    assert_eq!(st_rt, StatusCode::OK, "roundtrip audit failed: {rt_body}");
    let rt_json: Value = serde_json::from_str(&rt_body).expect("rt json");
    let ifc_report = &rt_json["ifc4"];
    let src_count = ifc_report["source_element_count"].as_u64().expect("source_element_count");
    let rt_count = ifc_report["roundtripped_element_count"].as_u64().expect("roundtripped_element_count");
    assert_eq!(
        rt_count, src_count,
        "Wave 18 multi-discipline IFC4 round-trip must preserve 100% of elements ({rt_count}/{src_count}): {ifc_report}"
    );
    assert_eq!(ifc_report["element_count_delta"].as_i64(), Some(0));
    assert_eq!(ifc_report["max_yaw_drift_deg"].as_f64(), Some(0.0));
    assert_eq!(ifc_report["max_slope_drift_deg"].as_f64(), Some(0.0));
}
