//! Wave 20 TDD: Revit Model Health & Parameter Fill Audit (`s81/Autodesk--mcp`),
//! buildingSMART 5-Stage IFC Validation Pipeline (`Impertio-Studio/IFC-Claude-Skill-Package`),
//! and IDS 1.0 -> BCF 2.1/3.0 Coordination Export (MCP Tools 391-394, 390 -> 394).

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave20.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave20-audit-5stage-ids-bcf-secret-32b").expect("auth");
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

async fn send_req(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder =
        Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
    let req = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(b.to_string())).expect("req")
    } else {
        builder.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, val)
}

async fn mcp_call(addr: SocketAddr, token: &str, method: &str, params: Value) -> (StatusCode, Value) {
    send_req(
        addr,
        Method::POST,
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        })),
    )
    .await
}

#[tokio::test]
async fn wave20_mcp_394_tools_model_health_and_parameter_fill_tdd() {
    let (addr, viewer_tok, _dir) = spawn_studio().await;

    // 1. MCP tools/list must advertise 394 tools including all 4 Wave 20 tools
    let (st, list_body) = mcp_call(addr, &viewer_tok, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let tools = list_body["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 396, "Wave 20 must expose 394 MCP tools (390 -> 394)");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in ["revcraft_model_health", "revcraft_parameter_fill_check", "revcraft_validate_ifc_5stage", "revcraft_export_ids_bcf"] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }

    // 2. GET /api/studio/audit/revit-health (Viewer+ read-only)
    let (st, health) = send_req(addr, Method::GET, "/api/studio/audit/revit-health", &viewer_tok, None).await;
    assert_eq!(st, StatusCode::OK, "model-health failed: {health}");
    assert!(health["total_elements"].as_u64().unwrap_or(0) > 0);
    assert!(health["counts_by_category"].is_object());
    assert!(health["levels"].as_array().is_some_and(|l| !l.is_empty()));
    assert!(health["findings"].is_array());

    // 3. MCP revcraft_model_health parity
    let (st, mcp_health) = mcp_call(addr, &viewer_tok, "tools/call", json!({ "name": "revcraft_model_health", "arguments": {} })).await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(mcp_health["result"]["isError"], json!(true));
    assert_eq!(mcp_health["result"]["structuredContent"]["total_elements"], health["total_elements"]);

    // 4. POST /api/studio/audit/parameter-fill + fail-closed 400 on empty parameter name
    let (st, pfill) = send_req(
        addr,
        Method::POST,
        "/api/studio/audit/parameter-fill",
        &viewer_tok,
        Some(json!({
            "categories": ["Walls", "Doors", "Rooms"],
            "parameters": ["mark", "level_name", "fire_rating", "material"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "parameter-fill failed: {pfill}");
    assert!(pfill["checked_elements"].as_u64().unwrap_or(0) > 0);
    assert!(pfill["categories"].as_array().is_some_and(|c| !c.is_empty()));

    let (bad_st, _) =
        send_req(addr, Method::POST, "/api/studio/audit/parameter-fill", &viewer_tok, Some(json!({ "parameters": ["   "] }))).await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wave20_ifc_5stage_stop_on_syntax_and_ids_to_bcf_export_tdd() {
    let (addr, viewer_tok, _dir) = spawn_studio().await;

    // 1. Live scene 5-stage IFC validation via MCP (Stage 5 bSDD MUST be "disabled", never "pass")
    let (st, live_5s) = mcp_call(addr, &viewer_tok, "tools/call", json!({ "name": "revcraft_validate_ifc_5stage", "arguments": {} })).await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(live_5s["result"]["isError"], json!(true), "5-stage failed: {live_5s}");
    let sc = &live_5s["result"]["structuredContent"];
    assert_eq!(sc["anti_patterns_checked"], json!(15));
    let stages = sc["stages"].as_array().expect("5 stages");
    assert_eq!(stages.len(), 5);
    assert_eq!(stages[4]["stage"], json!(5));
    assert_eq!(stages[4]["status"], json!("disabled"), "Stage 5 bSDD must ALWAYS be disabled");

    // 2. Stop-on-syntax gate: broken STEP envelope MUST stop at Stage 1 with Stages 2-4 not_applicable
    let (st, bad_step) =
        send_req(addr, Method::POST, "/api/studio/audit/ifc-5stage", &viewer_tok, Some(json!({ "ifc_text": "GARBAGE NOT STEP DATA" })))
            .await;
    assert_eq!(st, StatusCode::OK, "5-stage should return structured non_conformant report: {bad_step}");
    assert_eq!(bad_step["conformant"], json!(false));
    assert_eq!(bad_step["status"], json!("non_conformant"));
    assert_eq!(bad_step["stages"][0]["status"], json!("error"));
    assert_eq!(bad_step["stages"][1]["status"], json!("not_applicable"));
    assert_eq!(bad_step["stages"][2]["status"], json!("not_applicable"));
    assert_eq!(bad_step["stages"][3]["status"], json!("not_applicable"));
    assert_eq!(bad_step["stages"][4]["status"], json!("disabled"));

    // 3. Stage 2 abstract instantiation + duplicate GlobalId + Stage 4 industry warning routing
    let faulty_ifc = r#"ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');
FILE_NAME('faulty.ifc','2027-01-01T00:00:00',('QA'),('RevCraft'),'RevCraft','RevCraft','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,$);
#2=IFCPRODUCT('0000000000000000000001',$,'AbstractBad',$,$,$,$,$);
#3=IFCWALL('1000000000000000000001',$,'UncontainedWall',$,$,$,$,$,.STANDARD.);
ENDSEC;
END-ISO-10303-21;
"#;
    let (st, faulty_rep) =
        send_req(addr, Method::POST, "/api/studio/audit/ifc-5stage", &viewer_tok, Some(json!({ "ifc_text": faulty_ifc }))).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(faulty_rep["conformant"], json!(false));
    let findings = faulty_rep["findings"].as_array().expect("findings");
    assert!(
        findings.iter().any(|f| f["anti_pattern_id"] == json!(5) && f["owning_skill"] == json!("ifc-errors-schema-validation")),
        "expected abstract instantiation AP#5 finding: {findings:?}"
    );
    assert!(findings.iter().any(|f| f["anti_pattern_id"] == json!(3)), "expected duplicate GlobalId AP#3 finding: {findings:?}");
    assert!(
        findings.iter().any(|f| f["anti_pattern_id"] == json!(1) && f["owning_skill"] == json!("ifc-errors-spatial-structure")),
        "expected missing spatial containment AP#1 finding: {findings:?}"
    );

    // 4. IDS 1.0 -> BCF 2.1/3.0 Coordination Export via MCP (revcraft_export_ids_bcf)
    let (st, bcf_res) = mcp_call(
        addr,
        &viewer_tok,
        "tools/call",
        json!({
            "name": "revcraft_export_ids_bcf",
            "arguments": {
                "preset": "ifc4_design_transfer",
                "include_markup_xml": true
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(bcf_res["result"]["isError"], json!(true), "ids-bcf export failed: {bcf_res}");
    let bcf_sc = &bcf_res["result"]["structuredContent"];
    assert_eq!(bcf_sc["bcf_version"], json!("3.0"));
    assert!(bcf_sc["topic_count"].as_u64().unwrap_or(0) >= 1, "expected BCF topics for live scene IDS failures: {bcf_sc}");
    let first_topic = &bcf_sc["topics"][0];
    assert!(first_topic["guid"].as_str().is_some_and(|g| g.len() == 36));
    assert!(first_topic["ifc_guid"].as_str().is_some_and(|g| !g.is_empty()));
    assert!(first_topic["creation_date"].as_str().is_some_and(|d| d.ends_with('Z')));
    let xml30 = first_topic["bcf_markup_xml"].as_str().expect("bcf 3.0 xml");
    assert!(
        xml30.contains("<Markup")
            && xml30.contains("<Topic")
            && xml30.contains("<CreationDate>")
            && xml30.contains("<ReferenceLinks>")
            && xml30.contains("<Label>")
    );

    // 5. BCF 2.1 schema branch (direct <ReferenceLink>, repeatable <Labels>, <CreationDate>)
    let (st, bcf21) = send_req(
        addr,
        Method::POST,
        "/api/studio/export/ids-bcf",
        &viewer_tok,
        Some(json!({
            "preset": "ifc4_design_transfer",
            "bcf_version": "2.1",
            "include_markup_xml": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bcf 2.1 export failed: {bcf21}");
    assert_eq!(bcf21["bcf_version"], json!("2.1"));
    let xml21 = bcf21["topics"][0]["bcf_markup_xml"].as_str().expect("bcf 2.1 xml");
    assert!(
        xml21.contains("<CreationDate>")
            && xml21.contains("<ReferenceLink>ifc://guid/")
            && !xml21.contains("<ReferenceLinks>")
            && xml21.contains("<Labels>IDS-1.0</Labels>")
    );

    // 6. Multi-byte UTF-8 malformed STEP line straddling byte 64 must NEVER panic
    let utf8_bad_step = format!(
        "ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n{}€€€€€€€€€€\nENDSEC;\nEND-ISO-10303-21;\n",
        "A".repeat(62)
    );
    let (st, utf8_rep) =
        send_req(addr, Method::POST, "/api/studio/audit/ifc-5stage", &viewer_tok, Some(json!({ "ifc_text": utf8_bad_step }))).await;
    assert_eq!(st, StatusCode::OK, "utf8 malformed STEP should not panic: {utf8_rep}");
    assert_eq!(utf8_rep["stages"][0]["status"], json!("error"));
    assert_eq!(utf8_rep["stages"][1]["status"], json!("not_applicable"));
}
