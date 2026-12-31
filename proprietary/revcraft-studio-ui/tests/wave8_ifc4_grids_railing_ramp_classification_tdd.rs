//! Wave 8 RED->GREEN TDD: IFC4 Architectural & Structural Completeness + Classification & Grids
//! - `IFCGRID` + `IFCGRIDAXIS` (`UAxes` & `VAxes`, `IFCPOLYLINE`, spatial containment)
//! - `IFCRAILING` + `IFCRAILINGTYPE` + `Pset_RailingCommon` + `Qto_RailingBaseQuantities`
//! - `IFCRAMP` + `IFCRAMPFLIGHT` decomposition (`IFCRELAGGREGATES`, parent `Representation=$`,
//!   spatial containment exclusivity, `IFCRAMPTYPE`, `IFCRAMPFLIGHTTYPE`,
//!   `Pset_RampCommon`, `Pset_RampFlightCommon`, `Qto_RampFlightBaseQuantities`)
//! - `IFCCLASSIFICATION` (OmniClass Table 21) + `IFCCLASSIFICATIONREFERENCE` + `IFCRELASSOCIATESCLASSIFICATION`
//! - Eliminate remaining `IFCBUILDINGELEMENTPROXY` fallbacks for Furniture, Casework,
//!   MechanicalEquipment, ElectricalEquipment, Rebar, StructuralConnection, Topography,
//!   Assembly, FabricationDuctwork, FabricationPipework, StairSupport
//! - Incremental idempotency, `IfcRoot.UR1` GlobalId uniqueness, and `IfcTypeObject.Types : SET [0:1]`.

use std::collections::{BTreeMap, BTreeSet};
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
    let store = SqliteWorkshareStore::open(dir.path().join("wave8.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave8-ifc4-grids-ramp-class-tdd!").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, dir)
}

async fn mcp_ok(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> Value {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/studio/mcp")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(payload.to_string()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK, "MCP HTTP status for {name}");
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let v: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(v.get("error").is_none(), "MCP error for {name}: {v}");
    assert_ne!(v["result"]["isError"], json!(true), "MCP tool isError=true for {name}: {v}");
    if let Some(sc) = v["result"].get("structuredContent") {
        return sc.clone();
    }
    let text = v["result"]["content"][0]["text"].as_str().expect("content text");
    serde_json::from_str(text).unwrap_or_else(|_| json!({ "raw": text }))
}

async fn export_ifc4(addr: SocketAddr, token: &str) -> String {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/studio/export/ifc4")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

fn split_top_args(rhs: &str) -> Vec<String> {
    let Some(open) = rhs.find('(') else { return Vec::new() };
    let Some(close) = rhs.rfind(')') else { return Vec::new() };
    if close <= open {
        return Vec::new();
    }
    let inner = &rhs[open + 1..close];
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut start = 0usize;
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
        } else {
            match b {
                b'\'' => in_str = true,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    out.push(inner[start..i].trim().to_string());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out.push(inner[start..].trim().to_string());
    out
}

fn extract_refs(s: &str) -> Vec<u64> {
    let mut refs = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'\'' {
            in_str = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(v) = s[start..end].parse::<u64>()
            {
                refs.push(v);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    refs
}

fn parse_entities(step: &str) -> BTreeMap<u64, (String, String)> {
    let mut map = BTreeMap::new();
    let mut in_data = false;
    for line in step.lines() {
        let t = line.trim();
        if t == "DATA;" {
            in_data = true;
            continue;
        }
        if in_data && t == "ENDSEC;" {
            break;
        }
        if !in_data || !t.starts_with('#') {
            continue;
        }
        if let Some((lhs, rhs)) = t.split_once('=')
            && let Ok(sid) = lhs[1..].trim().parse::<u64>()
        {
            let etype = rhs.split_once('(').map(|(e, _)| e.trim().to_ascii_uppercase()).unwrap_or_default();
            map.insert(sid, (etype, rhs.to_string()));
        }
    }
    map
}

#[tokio::test]
async fn wave8_grids_emitted_with_u_v_axes_and_spatial_containment() {
    let (addr, editor, _dir) = spawn_studio().await;

    let step = export_ifc4(addr, &editor).await;
    let ents = parse_entities(&step);

    let grids: Vec<(u64, &String)> = ents.iter().filter(|(_, (t, _))| t == "IFCGRID").map(|(id, (_, r))| (*id, r)).collect();
    assert!(!grids.is_empty(), "expected at least 1 IFCGRID from showcase GridSpecs");

    let axes: Vec<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCGRIDAXIS").map(|(id, _)| *id).collect();
    assert!(axes.len() >= 4, "expected >= 4 IFCGRIDAXIS entities, got {}", axes.len());

    let mut contained_ids: BTreeSet<u64> = BTreeSet::new();
    for (t, rhs) in ents.values() {
        if t == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            let args = split_top_args(rhs);
            if let Some(rel_objs) = args.get(4) {
                contained_ids.extend(extract_refs(rel_objs));
            }
        }
    }

    for (gid, rhs) in &grids {
        let args = split_top_args(rhs);
        assert_eq!(args.len(), 11, "IFCGRID #{gid} must have 11 attributes: {rhs}");
        let u_refs = extract_refs(&args[7]);
        let v_refs = extract_refs(&args[8]);
        assert!(!u_refs.is_empty(), "IFCGRID #{gid} UAxes must be non-empty: {rhs}");
        assert!(!v_refs.is_empty(), "IFCGRID #{gid} VAxes must be non-empty: {rhs}");
        assert!(contained_ids.contains(gid), "IFCGRID #{gid} must be spatially contained");
    }

    let val = mcp_ok(addr, &editor, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}

#[tokio::test]
async fn wave8_railing_and_ramp_decomposition_psets_qtos_and_exclusivity() {
    let (addr, editor, _dir) = spawn_studio().await;

    // Create 2 ramps (straight + switchback) and 2 railings (catalog guardrail + placed handrail)
    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_manage_ramps",
        json!({
            "action": "create",
            "name": "Lobby ADA Ramp",
            "ramp_kind": "straight",
            "base_level_m": 0.0,
            "top_level_m": 0.6,
            "run_length_m": 7.2,
            "width_m": 1.2,
            "material": "Concrete"
        }),
    )
    .await;
    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_manage_ramps",
        json!({
            "action": "create",
            "name": "Mezzanine Switchback Ramp",
            "ramp_kind": "switchback",
            "base_level_m": 0.0,
            "top_level_m": 1.2,
            "run_length_m": 14.4,
            "width_m": 1.5,
            "material": "Concrete"
        }),
    )
    .await;
    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_manage_railings",
        json!({
            "action": "create",
            "name": "Lobby Guardrail",
            "railing_kind": "guardrail",
            "height_m": 1.07,
            "length_m": 7.2,
            "post_spacing_m": 1.2,
            "material": "Stainless Steel"
        }),
    )
    .await;
    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_create_element",
        json!({
            "category": "Railing",
            "x_m": 1.0,
            "y_m": 2.0,
            "z_m": 0.0,
            "length_x_m": 4.0,
            "width_y_m": 0.08,
            "height_z_m": 1.05
        }),
    )
    .await;

    let step = export_ifc4(addr, &editor).await;
    let ents = parse_entities(&step);

    let ramps: Vec<(u64, &String)> = ents.iter().filter(|(_, (t, _))| t == "IFCRAMP").map(|(id, (_, r))| (*id, r)).collect();
    let flights: Vec<(u64, &String)> = ents.iter().filter(|(_, (t, _))| t == "IFCRAMPFLIGHT").map(|(id, (_, r))| (*id, r)).collect();
    let railings: Vec<(u64, &String)> = ents.iter().filter(|(_, (t, _))| t == "IFCRAILING").map(|(id, (_, r))| (*id, r)).collect();
    assert!(ramps.len() >= 2, "expected >= 2 IFCRAMP, got {}", ramps.len());
    assert!(flights.len() >= 2, "expected >= 2 IFCRAMPFLIGHT, got {}", flights.len());
    assert!(railings.len() >= 2, "expected >= 2 IFCRAILING, got {}", railings.len());

    let mut contained: BTreeSet<u64> = BTreeSet::new();
    let mut agg_children_by_parent: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (t, rhs) in ents.values() {
        let args = split_top_args(rhs);
        if t == "IFCRELCONTAINEDINSPATIALSTRUCTURE" && args.len() >= 6 {
            contained.extend(extract_refs(&args[4]));
        } else if t == "IFCRELAGGREGATES"
            && args.len() >= 6
            && let Some(&parent) = extract_refs(&args[4]).first()
        {
            agg_children_by_parent.entry(parent).or_default().extend(extract_refs(&args[5]));
        }
    }

    for (rid, rhs) in &ramps {
        let args = split_top_args(rhs);
        assert_eq!(args.len(), 9, "IFCRAMP #{rid} must have 9 attrs");
        assert_eq!(args[6], "$", "parent IFCRAMP #{rid} must clear Representation=$ when decomposed");
        assert!(contained.contains(rid), "parent IFCRAMP #{rid} must be spatially contained");
        let children = agg_children_by_parent.get(rid).expect("IFCRAMP must have IFCRELAGGREGATES children");
        assert!(!children.is_empty(), "IFCRAMP #{rid} must aggregate >= 1 IFCRAMPFLIGHT");
    }
    for (fid, _) in &flights {
        assert!(!contained.contains(fid), "child IFCRAMPFLIGHT #{fid} must NOT be in IFCRELCONTAINEDINSPATIALSTRUCTURE");
    }

    assert!(step.contains("IFCRAMPTYPE("), "missing IFCRAMPTYPE");
    assert!(step.contains("IFCRAMPFLIGHTTYPE("), "missing IFCRAMPFLIGHTTYPE");
    assert!(step.contains("IFCRAILINGTYPE("), "missing IFCRAILINGTYPE");
    assert!(step.contains("'Pset_RampCommon'"), "missing Pset_RampCommon");
    assert!(step.contains("'Pset_RampFlightCommon'"), "missing Pset_RampFlightCommon");
    assert!(step.contains("'Qto_RampFlightBaseQuantities'"), "missing Qto_RampFlightBaseQuantities");
    assert!(step.contains("'Pset_RailingCommon'"), "missing Pset_RailingCommon");
    assert!(step.contains("'Qto_RailingBaseQuantities'"), "missing Qto_RailingBaseQuantities");
    assert_eq!(
        ents.values().filter(|(t, r)| t == "IFCPROPERTYENUMERATION" && r.contains("'PEnum_ElementStatus'")).count(),
        1,
        "expected exactly 1 shared PEnum_ElementStatus IFCPROPERTYENUMERATION"
    );
    assert!(
        ents.values().filter(|(t, r)| t == "IFCPROPERTYENUMERATEDVALUE" && r.contains("'Status'")).count() >= 4,
        "expected PEnum_ElementStatus IFCPROPERTYENUMERATEDVALUE for Railing/Ramp/RampFlight Status"
    );
    // Verify typed occurrences clear redundant PredefinedType -> $
    for (rid, rhs) in &ramps {
        let args = split_top_args(rhs);
        assert_eq!(args[8], "$", "typed IFCRAMP #{rid} must clear redundant PredefinedType to $");
    }
    for (fid, rhs) in &flights {
        let args = split_top_args(rhs);
        assert_eq!(args[8], "$", "typed IFCRAMPFLIGHT #{fid} must clear redundant PredefinedType to $");
    }

    let val = mcp_ok(addr, &editor, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}

#[tokio::test]
async fn wave8_classification_and_zero_proxy_fallback_for_mapped_categories() {
    let (addr, editor, _dir) = spawn_studio().await;

    for (idx, cat) in [
        "Furniture",
        "Casework",
        "MechanicalEquipment",
        "ElectricalEquipment",
        "Rebar",
        "StructuralConnection",
        "Topography",
        "Assembly",
        "StairSupport",
    ]
    .iter()
    .enumerate()
    {
        let x = 2.0 + (idx as f64) * 1.5;
        let _ = mcp_ok(
            addr,
            &editor,
            "revcraft_create_element",
            json!({
                "category": cat,
                "x_m": x,
                "y_m": 4.0,
                "z_m": 0.0,
                "length_x_m": 0.8,
                "width_y_m": 0.6,
                "height_z_m": 0.9
            }),
        )
        .await;
    }

    let step = export_ifc4(addr, &editor).await;
    if let Ok(dump_path) = std::env::var("REVCRAFT_DUMP_WAVE8_ALL_IFC") {
        let _ = std::fs::write(dump_path, &step);
    }
    let ents = parse_entities(&step);

    assert_eq!(
        ents.values().filter(|(t, _)| t == "IFCBUILDINGELEMENTPROXY").count(),
        0,
        "mapped categories must NOT fall back to IFCBUILDINGELEMENTPROXY"
    );
    assert!(ents.values().filter(|(t, _)| t == "IFCFURNITURE").count() >= 2, "expected Furniture + Casework -> IFCFURNITURE");
    assert!(ents.values().any(|(t, _)| t == "IFCUNITARYEQUIPMENT"), "expected MechanicalEquipment -> IFCUNITARYEQUIPMENT");
    assert!(
        ents.values().any(|(t, _)| t == "IFCELECTRICDISTRIBUTIONBOARD"),
        "expected ElectricalEquipment -> IFCELECTRICDISTRIBUTIONBOARD"
    );
    assert!(ents.values().any(|(t, _)| t == "IFCREINFORCINGBAR"), "expected Rebar -> IFCREINFORCINGBAR");
    assert!(ents.values().any(|(t, _)| t == "IFCMECHANICALFASTENER"), "expected StructuralConnection -> IFCMECHANICALFASTENER");
    assert!(ents.values().any(|(t, _)| t == "IFCGEOGRAPHICELEMENT"), "expected Topography -> IFCGEOGRAPHICELEMENT");
    assert!(ents.values().any(|(t, _)| t == "IFCELEMENTASSEMBLY"), "expected Assembly -> IFCELEMENTASSEMBLY");
    assert!(ents.values().any(|(t, _)| t == "IFCMEMBER"), "expected StairSupport -> IFCMEMBER");
    assert!(
        ents.values().any(|(t, r)| t == "IFCMEMBERTYPE" && r.contains(".STRINGER.")),
        "expected StairSupport typed by IFCMEMBERTYPE(.STRINGER.)"
    );

    // Verify IFC4 Type objects for newly mapped categories
    assert!(step.contains("IFCFURNITURETYPE("), "missing IFCFURNITURETYPE");
    assert!(step.contains("IFCUNITARYEQUIPMENTTYPE("), "missing IFCUNITARYEQUIPMENTTYPE");
    assert!(step.contains("IFCELECTRICDISTRIBUTIONBOARDTYPE("), "missing IFCELECTRICDISTRIBUTIONBOARDTYPE");
    assert!(step.contains("IFCREINFORCINGBARTYPE("), "missing IFCREINFORCINGBARTYPE");
    assert!(step.contains("IFCMECHANICALFASTENERTYPE("), "missing IFCMECHANICALFASTENERTYPE");
    assert!(step.contains("IFCGEOGRAPHICELEMENTTYPE("), "missing IFCGEOGRAPHICELEMENTTYPE");
    assert!(step.contains("IFCELEMENTASSEMBLYTYPE("), "missing IFCELEMENTASSEMBLYTYPE");

    // Verify OmniClass Table 21 classification tree + ReferenceTokens ('-',' ') + IfcProject association
    let cls_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCCLASSIFICATION").map(|(id, _)| *id).collect();
    assert_eq!(cls_ids.len(), 1, "expected exactly 1 IFCCLASSIFICATION system");
    assert!(step.contains("('-',' ')"), "IFCCLASSIFICATION must declare ReferenceTokens ('-',' ')");
    let proj_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCPROJECT").map(|(id, _)| *id).collect();
    let has_proj_cls = ents.values().any(|(t, rhs)| {
        if t != "IFCRELASSOCIATESCLASSIFICATION" {
            return false;
        }
        let args = split_top_args(rhs);
        args.len() >= 6
            && extract_refs(&args[4]).iter().any(|r| proj_ids.contains(r))
            && extract_refs(&args[5]).iter().any(|r| cls_ids.contains(r))
    });
    assert!(has_proj_cls, "IFCCLASSIFICATION must be associated with IFCPROJECT via IFCRELASSOCIATESCLASSIFICATION");
    let cls_refs: Vec<(u64, &String)> =
        ents.iter().filter(|(_, (t, _))| t == "IFCCLASSIFICATIONREFERENCE").map(|(id, (_, r))| (*id, r)).collect();
    assert!(cls_refs.len() >= 5, "expected >= 5 IFCCLASSIFICATIONREFERENCE codes, got {}", cls_refs.len());
    for (ref_id, rhs) in &cls_refs {
        let args = split_top_args(rhs);
        assert_eq!(args.len(), 6, "IFCCLASSIFICATIONREFERENCE #{ref_id} must have 6 attrs");
        let src_refs = extract_refs(&args[3]);
        assert!(src_refs.iter().any(|r| cls_ids.contains(r)), "IFCCLASSIFICATIONREFERENCE #{ref_id} must reference IFCCLASSIFICATION");
    }
    let rel_cls_count = ents.values().filter(|(t, _)| t == "IFCRELASSOCIATESCLASSIFICATION").count();
    assert!(rel_cls_count >= 5, "expected >= 5 IFCRELASSOCIATESCLASSIFICATION, got {rel_cls_count}");

    let val = mcp_ok(addr, &editor, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "IFC4 validation failed: {val}");
    assert_eq!(val["warning_count"], json!(0), "IFC4 warnings: {val}");
}

#[tokio::test]
async fn wave8_enrichment_idempotency_globalid_ur1_and_type_cardinality() {
    let (addr, editor, _dir) = spawn_studio().await;

    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_manage_ramps",
        json!({
            "action": "create",
            "name": "Entry Ramp",
            "ramp_kind": "straight",
            "base_level_m": 0.0,
            "top_level_m": 0.5,
            "run_length_m": 6.0,
            "width_m": 1.2,
            "material": "Concrete"
        }),
    )
    .await;
    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_manage_railings",
        json!({
            "action": "create",
            "name": "Entry Handrail",
            "railing_kind": "handrail",
            "height_m": 0.91,
            "length_m": 6.0,
            "post_spacing_m": 1.2,
            "material": "Steel"
        }),
    )
    .await;
    let _ = mcp_ok(
        addr,
        &editor,
        "revcraft_create_element",
        json!({
            "category": "Furniture",
            "x_m": 3.0,
            "y_m": 3.0,
            "z_m": 0.0,
            "length_x_m": 1.6,
            "width_y_m": 0.8,
            "height_z_m": 0.75
        }),
    )
    .await;

    let step1 = export_ifc4(addr, &editor).await;
    if let Ok(dump_path) = std::env::var("REVCRAFT_DUMP_WAVE8_IFC") {
        let _ = std::fs::write(dump_path, &step1);
    }
    let step2 = export_ifc4(addr, &editor).await;

    let ents1 = parse_entities(&step1);
    let ents2 = parse_entities(&step2);

    for etype in [
        "IFCGRID",
        "IFCGRIDAXIS",
        "IFCRAMP",
        "IFCRAMPFLIGHT",
        "IFCRAILING",
        "IFCCLASSIFICATION",
        "IFCCLASSIFICATIONREFERENCE",
        "IFCRELASSOCIATESCLASSIFICATION",
        "IFCRELDEFINESBYTYPE",
        "IFCFURNITURETYPE",
    ] {
        let c1 = ents1.values().filter(|(t, _)| t == etype).count();
        let c2 = ents2.values().filter(|(t, _)| t == etype).count();
        assert_eq!(c1, c2, "count mismatch across exports for {etype}: {c1} vs {c2}");
        assert!(c1 >= 1, "expected >= 1 {etype}");
    }

    // Check IfcRoot.UR1 GlobalId uniqueness
    let mut guids: BTreeSet<String> = BTreeSet::new();
    let mut dup_guids = Vec::new();
    for (sid, (_, rhs)) in &ents1 {
        let args = split_top_args(rhs);
        if let Some(a0) = args.first()
            && a0.starts_with('\'')
            && a0.ends_with('\'')
            && a0.len() == 24
            && !guids.insert(a0.clone())
        {
            dup_guids.push((*sid, a0.clone()));
        }
    }
    assert!(dup_guids.is_empty(), "IfcRoot.UR1 duplicate GlobalIds: {dup_guids:?}");

    // Check IfcTypeObject.Types : SET [0:1]
    let mut rels_per_type: BTreeMap<u64, usize> = BTreeMap::new();
    for (t, rhs) in ents1.values() {
        if t == "IFCRELDEFINESBYTYPE" {
            let args = split_top_args(rhs);
            if let Some(tid) = args.get(5).and_then(|a| extract_refs(a).into_iter().next()) {
                *rels_per_type.entry(tid).or_insert(0) += 1;
            }
        }
    }
    for (tid, cnt) in &rels_per_type {
        assert_eq!(*cnt, 1, "IfcTypeObject.Types SET [0:1] violated for #{tid}: {cnt} IFCRELDEFINESBYTYPE");
    }
}
