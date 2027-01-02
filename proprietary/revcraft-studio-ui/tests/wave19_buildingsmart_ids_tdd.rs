//! Wave 19 TDD: buildingSMART IDS 1.0 (Information Delivery Specification)
//! Compliance Engine, XML Authoring & Agent-Native MCP/REST Audit Suite.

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
use revcraft_studio_ui::{DEFAULT_STUDIO_PROJECT_ID, StudioState, build_studio_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};

async fn spawn_studio() -> (SocketAddr, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("wave19.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave19-buildingsmart-ids-secret-key-32b").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let viewer = auth.issue_jwt("bob-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "bob-viewer", Role::Viewer, now).expect("viewer role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, viewer, dir)
}

async fn send_json(addr: SocketAddr, method: Method, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = body.to_string();
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(payload))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, val)
}

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        }),
    )
    .await
}

#[tokio::test]
async fn wave19_ids_presets_xml_export_and_live_scene_audit_tdd() {
    let (addr, viewer_tok, _dir) = spawn_studio().await;

    // 1. MCP tools/list must now expose 390 tools including the 2 new IDS 1.0 tools
    let (st, list_body) = mcp_call(addr, &viewer_tok, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_body["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 396, "Wave 19 must expose 390 MCP tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"revcraft_audit_ids"));
    assert!(names.contains(&"revcraft_export_ids_xml"));

    // 2. Export buildingSMART IDS 1.0 XML via MCP (Viewer+ read-only)
    let (st, xml_res) = mcp_call(
        addr,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_export_ids_xml",
            "arguments": {
                "preset": "ifc4_design_transfer"
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(xml_res["result"]["isError"], json!(true), "xml export failed: {xml_res}");
    let structured = &xml_res["result"]["structuredContent"];
    let xml = structured["ids_xml"].as_str().expect("ids_xml string");
    assert!(xml.contains("http://standards.buildingsmart.org/IDS"));
    assert!(xml.contains("<specifications>"));
    assert!(xml.contains("<applicability"));
    assert!(xml.contains("<requirements>"));
    assert!(xml.contains("IFCWALL"));

    // 3. Audit live Studio scene via MCP using ifc4_design_transfer preset
    let (st, audit_res) = mcp_call(
        addr,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_audit_ids",
            "arguments": {
                "preset": "ifc4_design_transfer",
                "include_xml": true
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(audit_res["result"]["isError"], json!(true), "ids audit failed: {audit_res}");
    let report = &audit_res["result"]["structuredContent"];
    assert_eq!(report["ids_version"], json!("1.0"));
    assert!(report["total_specifications"].as_u64().unwrap_or(0) >= 3, "expected >=3 preset specifications: {report}");
    assert!(report["total_applicable_entities"].as_u64().unwrap_or(0) >= 5, "expected live scene entities audited: {report}");
    assert!(report["ids_xml"].as_str().is_some());
}

#[tokio::test]
async fn wave19_ids_all_six_facets_bounds_enumeration_and_fail_closed_tdd() {
    let (addr, viewer_tok, _dir) = spawn_studio().await;

    // Synthetic IFC4 snippet exercising all 6 IDS facets:
    // Entity, Attribute, Property (string + numeric), indirect Material (LayerSetUsage),
    // Classification (UniFormat/CSI), and PartOf (IFCRELCONTAINEDINSPATIALSTRUCTURE -> IFCBUILDINGSTOREY).
    let sample_ifc = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('ids_test.ifc','2027-01-01T00:00:00',('QA'),('RevCraft'),'RevCraft','RevCraft','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#10=IFCBUILDINGSTOREY('0000000000000000000001',$,'Level 1',$,$,$,$,$,.ELEMENT.,0.0);
#20=IFCWALL('1000000000000000000001',$,'W-101 Exterior Wall','Rated wall','WallTypeA',$,$,'TAG-01',.STANDARD.);
#21=IFCWALL('1000000000000000000002',$,'W-102 Unrated Wall',$,'WallTypeB',$,$,'TAG-02',.STANDARD.);
#30=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('2HR'),$);
#31=IFCPROPERTYSINGLEVALUE('ThermalTransmittance',$,IFCTHERMALTRANSMITTANCEMEASURE(0.24),$);
#32=IFCPROPERTYSET('2000000000000000000001',$,'Pset_WallCommon',$,(#30,#31));
#33=IFCRELDEFINESBYPROPERTIES('2000000000000000000002',$,$,$,(#20),#32);
#40=IFCMATERIAL('Reinforced Concrete 4000psi',$,'Concrete');
#41=IFCMATERIALLAYER(#40,200.0,.F.,'Core',$,'Structure',$);
#42=IFCMATERIALLAYERSET((#41),'ExtWallSet',$);
#43=IFCMATERIALLAYERSETUSAGE(#42,.AXIS2.,.POSITIVE.,0.0,$);
#44=IFCRELASSOCIATESMATERIAL('3000000000000000000001',$,$,$,(#20,#21),#43);
#50=IFCCLASSIFICATION('CSI','2010',$,'UniFormat',$,$,$);
#51=IFCCLASSIFICATIONREFERENCE($,'B2010','Exterior Walls',#50,$,$);
#52=IFCRELASSOCIATESCLASSIFICATION('4000000000000000000001',$,$,$,(#20),#51);
#60=IFCRELCONTAINEDINSPATIALSTRUCTURE('5000000000000000000001',$,'L1Containment',$,(#20,#21),#10);
ENDSEC;
END-ISO-10303-21;
"#;

    let custom_ids = json!({
        "info": {
            "title": "NYC DOB Fire-Rated Exterior Wall IDS",
            "version": "1.0.0",
            "author": "qa@revcraft.local"
        },
        "specifications": [
            {
                "name": "Exterior walls require FireRating, U-value <= 0.35, Material, UniFormat B2010, and Storey containment",
                "ifc_version": ["IFC4"],
                "applicability": [
                    { "facet": "entity", "name": "IFCWALL", "predefined_type": "STANDARD" }
                ],
                "requirements": [
                    { "facet": "attribute", "name": "Name", "value": { "pattern": "^W-[0-9]{3}" } },
                    { "facet": "property", "property_set": "Pset_WallCommon", "base_name": "FireRating", "value": { "enumeration": ["1HR", "2HR", "3HR"] } },
                    { "facet": "property", "property_set": "Pset_WallCommon", "base_name": "ThermalTransmittance", "value": { "max_inclusive": 0.35 } },
                    { "facet": "material", "value": { "pattern": "Concrete" } },
                    { "facet": "classification", "system": "UniFormat", "value": "B2010" },
                    { "facet": "part_of", "entity": "IFCBUILDINGSTOREY" }
                ]
            }
        ]
    });

    // POST /api/studio/audit/ids
    let (st, body) = send_json(
        addr,
        Method::POST,
        "/api/studio/audit/ids",
        &viewer_tok,
        json!({
            "ids": custom_ids,
            "ifc_text": sample_ifc,
            "include_xml": true
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "audit failed: {body}");

    // Wall #20 passes all 6 facets; Wall #21 fails Pset_WallCommon + Classification
    assert_eq!(body["passed"], json!(false));
    assert_eq!(body["total_specifications"], json!(1));
    assert_eq!(body["total_applicable_entities"], json!(2));
    assert_eq!(body["passed_entities"], json!(1));
    assert_eq!(body["failed_entities"], json!(1));
    let spec0 = &body["specifications"][0];
    let failures = spec0["failures"].as_array().expect("failures array");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["global_id"], json!("1000000000000000000002"));
    let xml = body["ids_xml"].as_str().expect("ids_xml");
    assert!(xml.contains("<xs:enumeration value=\"2HR\"/>"));
    assert!(xml.contains("<xs:maxInclusive value=\"0.35\"/>"));
    assert!(xml.contains("<classification"));

    // Fail-closed checks: unknown preset rejected with 400
    let (bad_st, _) = send_json(addr, Method::POST, "/api/studio/audit/ids", &viewer_tok, json!({ "preset": "nonexistent_preset" })).await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);

    // Fail-closed checks: malformed STEP string escape rejected with 400
    let (bad_ifc_st, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/audit/ids",
        &viewer_tok,
        json!({
            "preset": "ifc4_design_transfer",
            "ifc_text": "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\n#1=IFCWALL('1',$,'Bad\\X2\\ZZZZ\\X0\\',$,$,$,$,$,.STANDARD.);\nENDSEC;\nEND-ISO-10303-21;\n"
        }),
    )
    .await;
    assert_eq!(bad_ifc_st, StatusCode::BAD_REQUEST);

    // Fail-closed checks: strict STEP Part 21 envelope check rejects missing HEADER;/END-ISO-10303-21;
    let (bad_env_st, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/audit/ids",
        &viewer_tok,
        json!({
            "preset": "ifc4_design_transfer",
            "ifc_text": "not-step ISO-10303-21; #1=IFCWALL('1',$,'W',$,$,$,$,$,.STANDARD.);"
        }),
    )
    .await;
    assert_eq!(bad_env_st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wave19_ids_cardinality_occurs_nfa_cap_and_all_presets_tdd() {
    let (addr, viewer_tok, _dir) = spawn_studio().await;

    let minimal_ifc = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('card.ifc','2027-01-01T00:00:00',('QA'),('RevCraft'),'RevCraft','RevCraft','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#10=IFCBUILDINGSTOREY('0000000000000000000001',$,'Level 1',$,$,$,$,$,.ELEMENT.,0.0);
#20=IFCWALL('1000000000000000000001',$,'W-101 Wall','TBD draft',$,$,$,'TAG-01',.STANDARD.);
#60=IFCRELCONTAINEDINSPATIALSTRUCTURE('5000000000000000000001',$,'L1',$,(#20),#10);
ENDSEC;
END-ISO-10303-21;
"#;

    // 1. Prohibited & Optional cardinality + min_occurs violation + default minOccurs="1" in XML
    let card_ids = json!({
        "info": { "title": "Cardinality & Occurs Test" },
        "specifications": [
            {
                "name": "Walls must not contain TBD in Description; optional Tag allowed",
                "ifc_version": ["IFC4"],
                "applicability": [{ "facet": "entity", "name": "IFCWALL" }],
                "requirements": [
                    { "facet": "attribute", "name": "Description", "value": { "pattern": "TBD" }, "cardinality": "prohibited" },
                    { "facet": "attribute", "name": "LongName", "cardinality": "optional" }
                ]
            },
            {
                "name": "At least 2 doors required",
                "ifc_version": ["IFC4"],
                "min_occurs": 2,
                "max_occurs": "10",
                "applicability": [{ "facet": "entity", "name": "IFCDOOR" }],
                "requirements": [{ "facet": "attribute", "name": "Name" }]
            }
        ]
    });
    let (st, body) = send_json(
        addr,
        Method::POST,
        "/api/studio/audit/ids",
        &viewer_tok,
        json!({ "ids": card_ids, "ifc_text": minimal_ifc, "include_xml": true }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cardinality audit failed: {body}");
    assert_eq!(body["passed"], json!(false));
    assert_eq!(body["specifications"][0]["passed"], json!(false), "prohibited TBD must fail");
    assert_eq!(body["specifications"][0]["failed_count"], json!(1));
    assert_eq!(body["specifications"][1]["passed"], json!(false), "min_occurs=2 with 0 doors must fail");
    let xml = body["ids_xml"].as_str().expect("ids_xml");
    assert!(xml.contains("<applicability minOccurs=\"1\" maxOccurs=\"unbounded\">"), "default minOccurs must be 1");
    assert!(xml.contains("cardinality=\"prohibited\""));
    assert!(xml.contains("cardinality=\"optional\""));

    // 2. Fail-closed validation: invalid max_occurs ("bogus") and min_occurs > max_occurs -> 400
    for bad_spec in [
        json!({ "name": "Bad max", "ifc_version": ["IFC4"], "max_occurs": "bogus", "applicability": [{ "facet": "entity", "name": "IFCWALL" }], "requirements": [] }),
        json!({ "name": "Inverted bounds", "ifc_version": ["IFC4"], "min_occurs": 5, "max_occurs": "2", "applicability": [{ "facet": "entity", "name": "IFCWALL" }], "requirements": [] }),
    ] {
        let (bad_st, _) = send_json(
            addr,
            Method::POST,
            "/api/studio/audit/ids",
            &viewer_tok,
            json!({ "ids": { "info": { "title": "Bad" }, "specifications": [bad_spec] }, "ifc_text": minimal_ifc }),
        )
        .await;
        assert_eq!(bad_st, StatusCode::BAD_REQUEST);
    }

    // 3. Fail-closed NFA state explosion cap (>256 states) -> 400
    let (nfa_st, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/audit/ids",
        &viewer_tok,
        json!({
            "ids": {
                "info": { "title": "NFA Cap" },
                "specifications": [{
                    "name": "Huge pattern",
                    "ifc_version": ["IFC4"],
                    "applicability": [{ "facet": "entity", "name": "IFCWALL" }],
                    "requirements": [{ "facet": "attribute", "name": "Name", "value": { "pattern": "a{64}b{64}c{64}d{64}e{64}" } }]
                }]
            },
            "ifc_text": minimal_ifc
        }),
    )
    .await;
    assert_eq!(nfa_st, StatusCode::BAD_REQUEST);

    // 4. All 3 built-in presets export valid XML and run live scene audits cleanly
    for preset in ["ifc4_design_transfer", "nyc_dob_nb_submittal", "mep_coordination"] {
        let (exp_st, exp_body) = send_json(addr, Method::POST, "/api/studio/export/ids", &viewer_tok, json!({ "preset": preset })).await;
        assert_eq!(exp_st, StatusCode::OK, "export preset {preset} failed: {exp_body}");
        assert!(exp_body["ids_xml"].as_str().is_some_and(|x| x.contains("http://standards.buildingsmart.org/IDS")));

        let (aud_st, aud_body) = send_json(addr, Method::POST, "/api/studio/audit/ids", &viewer_tok, json!({ "preset": preset })).await;
        assert_eq!(aud_st, StatusCode::OK, "audit preset {preset} failed: {aud_body}");
        assert!(aud_body["total_specifications"].as_u64().unwrap_or(0) >= 1);
    }
}
