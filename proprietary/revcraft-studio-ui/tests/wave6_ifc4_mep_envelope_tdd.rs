//! Wave 6 TDD: IFC4 MEP & Structural Envelope Completeness
//! - `IFCDISTRIBUTIONSYSTEM` (`.VENTILATION.`, `.DOMESTICCOLDWATER.`, `.ELECTRICAL.`) + `IFCRELASSIGNSTOGROUP`
//! - `IFCDUCTSEGMENTTYPE` / `IFCPIPESEGMENTTYPE` / `IFCCABLECARRIERSEGMENTTYPE` + `IFCRELDEFINESBYTYPE`
//! - `Pset_DuctSegmentTypeCommon` / `Pset_PipeSegmentTypeCommon` / `Pset_CableCarrierSegmentTypeCommon`
//! - `Qto_DuctSegmentBaseQuantities` / `Qto_PipeSegmentBaseQuantities` / `Qto_CableCarrierSegmentBaseQuantities`
//! - `IFCDISTRIBUTIONPORT` + `IFCRELNESTS` + `IFCRELCONNECTSPORTS` connectivity
//! - `IFCFOOTINGTYPE` + `Pset_FootingCommon` + `Qto_FootingBaseQuantities`
//! - `IFCCURTAINWALL` + `IFCRELAGGREGATES` (`IFCMEMBER` mullions + `IFCPLATE` panels) with spatial
//!   containment exclusivity, `IFCCURTAINWALLTYPE`/`IFCMEMBERTYPE`/`IFCPLATETYPE`,
//!   `Pset_CurtainWallCommon`/`Pset_MemberCommon`/`Pset_PlateCommon`, and
//!   `Qto_CurtainWallQuantities`/`Qto_MemberBaseQuantities`/`Qto_PlateBaseQuantities`.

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave6.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave6-ifc4-mep-envelope-tdd-32b!").expect("auth");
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
        .header("host", addr.to_string())
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(payload.to_string()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK, "HTTP 200 expected for MCP call {name}");
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    let v: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(v.get("error").is_none(), "MCP call {name} returned JSON-RPC error: {v}");
    let result = v.get("result").expect("result");
    assert_ne!(result.get("isError").and_then(Value::as_bool), Some(true), "MCP tool {name} returned isError=true: {result}");
    result.get("structuredContent").cloned().unwrap_or(Value::Null)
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
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.expect("collect").to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf8 ifc")
}

fn parse_entities(step: &str) -> BTreeMap<u64, (String, String)> {
    let mut map = BTreeMap::new();
    for line in step.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('#')
            && let Some((id_s, rhs)) = rest.split_once('=')
            && let Ok(id) = id_s.trim().parse::<u64>()
            && let Some((etype, _)) = rhs.split_once('(')
        {
            map.insert(id, (etype.trim().to_ascii_uppercase(), rhs.to_string()));
        }
    }
    map
}

fn split_step_args(rhs: &str) -> Vec<&str> {
    let Some(open) = rhs.find('(') else {
        return Vec::new();
    };
    let Some(close) = rhs.rfind(')') else {
        return Vec::new();
    };
    if close <= open {
        return Vec::new();
    }
    let inner = &rhs[open + 1..close];
    let bytes = inner.as_bytes();
    let mut out = Vec::new();
    let mut depth: usize = 0;
    let mut in_str = false;
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                if in_str {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    in_str = false;
                } else {
                    in_str = true;
                }
            }
            b'(' if !in_str => depth += 1,
            b')' if !in_str => depth = depth.saturating_sub(1),
            b',' if !in_str && depth == 0 => {
                out.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= inner.len() {
        out.push(inner[start..].trim());
    }
    out
}

fn unquote_step(arg: &str) -> Option<&str> {
    arg.trim().strip_prefix('\'')?.strip_suffix('\'')
}

fn refs_in(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'#' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i > start
                && let Ok(id) = s[start..i].parse::<u64>()
            {
                out.push(id);
            }
        } else {
            i += 1;
        }
    }
    out
}

fn single_ref(arg: &str) -> Option<u64> {
    arg.trim().strip_prefix('#')?.trim().parse::<u64>().ok()
}

fn assert_rel_defines_type(ents: &BTreeMap<u64, (String, String)>, type_id: u64, expected_objs: &BTreeSet<u64>) {
    let mut linked = BTreeSet::new();
    for (t, r) in ents.values() {
        if t == "IFCRELDEFINESBYTYPE" {
            let args = split_step_args(r);
            if args.len() >= 6 && single_ref(args[5]) == Some(type_id) {
                linked.extend(refs_in(args[4]));
            }
        }
    }
    for obj in expected_objs {
        assert!(linked.contains(obj), "IFCRELDEFINESBYTYPE #{type_id} missing object #{obj} (linked={linked:?})");
    }
}

fn assert_rel_defines_props(ents: &BTreeMap<u64, (String, String)>, prop_def_id: u64, expected_obj: u64) {
    let ok = ents.values().any(|(t, r)| {
        if t != "IFCRELDEFINESBYPROPERTIES" {
            return false;
        }
        let args = split_step_args(r);
        args.len() >= 6 && single_ref(args[5]) == Some(prop_def_id) && refs_in(args[4]).contains(&expected_obj)
    });
    assert!(ok, "property/quantity set #{prop_def_id} is not linked to element #{expected_obj}");
}

fn qto_values_map(ents: &BTreeMap<u64, (String, String)>, qto_rhs: &str) -> BTreeMap<String, f64> {
    let args = split_step_args(qto_rhs);
    let mut map = BTreeMap::new();
    if let Some(qlist) = args.get(5) {
        for qid in refs_in(qlist) {
            if let Some((_, qrhs)) = ents.get(&qid) {
                let qargs = split_step_args(qrhs);
                if let (Some(name), Some(val_s)) = (qargs.first().and_then(|a| unquote_step(a)), qargs.get(3))
                    && let Ok(val) = val_s.parse::<f64>()
                {
                    map.insert(name.to_string(), val);
                }
            }
        }
    }
    map
}

#[tokio::test]
async fn wave6_mep_systems_segments_ports_connectivity_types_psets_qtos() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    // 1. 2-segment HVAC Ventilation Duct Run
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "kind": "duct_rect",
            "system_name": "Supply Air",
            "waypoints_m": [[0.0, 0.0, 3.0], [4.0, 0.0, 3.0], [4.0, 3.0, 3.0]],
            "width_m": 0.40,
            "height_m": 0.25,
            "flow_rate_l_s": 350.0,
            "name": "HVAC Main Trunk"
        }),
    )
    .await;

    // 2. 2-segment Domestic Cold Water Pipe Run
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "kind": "pipe",
            "system_name": "Domestic Cold Water",
            "waypoints_m": [[0.0, 2.0, 2.6], [3.0, 2.0, 2.6], [3.0, 5.0, 2.6]],
            "diameter_m": 0.05,
            "flow_rate_l_s": 2.5,
            "name": "DCW Riser Feed"
        }),
    )
    .await;

    // 3. 2-segment Electrical Cable Tray Run
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "kind": "cable_tray",
            "system_name": "Main Power",
            "waypoints_m": [[0.0, 4.0, 2.8], [5.0, 4.0, 2.8], [5.0, 7.0, 2.8]],
            "width_m": 0.30,
            "height_m": 0.10,
            "name": "Power Feeder Tray"
        }),
    )
    .await;

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    let duct_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCDUCTSEGMENT").map(|(&id, _)| id).collect();
    let pipe_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCPIPESEGMENT").map(|(&id, _)| id).collect();
    let tray_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCCABLECARRIERSEGMENT").map(|(&id, _)| id).collect();
    assert_eq!(duct_ids.len(), 2, "expected 2 IFCDUCTSEGMENT");
    assert_eq!(pipe_ids.len(), 2, "expected 2 IFCPIPESEGMENT");
    assert_eq!(tray_ids.len(), 2, "expected 2 IFCCABLECARRIERSEGMENT");

    // Systems: VENTILATION, DOMESTICCOLDWATER, ELECTRICAL + IFCRELASSIGNSTOGROUP
    let systems: Vec<(u64, String)> = ents
        .iter()
        .filter(|(_, (t, _))| t == "IFCDISTRIBUTIONSYSTEM")
        .map(|(&id, (_, r))| (id, split_step_args(r)[6].to_string()))
        .collect();
    let sys_types: BTreeSet<&str> = systems.iter().map(|(_, s)| s.as_str()).collect();
    assert!(sys_types.contains(".VENTILATION."), "missing .VENTILATION. system: {systems:?}");
    assert!(sys_types.contains(".DOMESTICCOLDWATER."), "missing .DOMESTICCOLDWATER. system: {systems:?}");
    assert!(sys_types.contains(".ELECTRICAL."), "missing .ELECTRICAL. system: {systems:?}");

    for (sys_id, sys_predef) in &systems {
        let assigned: BTreeSet<u64> = ents
            .values()
            .filter(|(t, r)| t == "IFCRELASSIGNSTOGROUP" && single_ref(split_step_args(r)[6]) == Some(*sys_id))
            .flat_map(|(_, r)| refs_in(split_step_args(r)[4]))
            .collect();
        let expected = match sys_predef.as_str() {
            ".VENTILATION." => &duct_ids,
            ".DOMESTICCOLDWATER." => &pipe_ids,
            ".ELECTRICAL." => &tray_ids,
            _ => continue,
        };
        assert!(
            expected.is_subset(&assigned),
            "system {sys_predef} missing expected segments: expected={expected:?}, assigned={assigned:?}"
        );
        for extra_id in assigned.difference(expected) {
            let extra_type = ents.get(extra_id).map(|(t, _)| t.as_str()).unwrap_or("");
            assert!(extra_type.ends_with("FITTING"), "system {sys_predef} unexpected non-fitting extra member #{extra_id} ({extra_type})");
        }
    }

    // Types linked via IFCRELDEFINESBYTYPE
    let duct_type = ents.iter().find(|(_, (t, _))| t == "IFCDUCTSEGMENTTYPE").map(|(&id, _)| id).expect("IFCDUCTSEGMENTTYPE");
    let pipe_type = ents.iter().find(|(_, (t, _))| t == "IFCPIPESEGMENTTYPE").map(|(&id, _)| id).expect("IFCPIPESEGMENTTYPE");
    let tray_type =
        ents.iter().find(|(_, (t, _))| t == "IFCCABLECARRIERSEGMENTTYPE").map(|(&id, _)| id).expect("IFCCABLECARRIERSEGMENTTYPE");
    assert_rel_defines_type(&ents, duct_type, &duct_ids);
    assert_rel_defines_type(&ents, pipe_type, &pipe_ids);
    assert_rel_defines_type(&ents, tray_type, &tray_ids);

    // Psets & Qtos for all 6 segments
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_DuctSegmentTypeCommon'")).count(), 2);
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_PipeSegmentTypeCommon'")).count(), 2);
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_CableCarrierSegmentTypeCommon'")).count(), 2);

    for (qname, expected_keys) in [
        ("Qto_DuctSegmentBaseQuantities", vec!["Length", "GrossCrossSectionArea", "NetCrossSectionArea", "OuterSurfaceArea"]),
        ("Qto_PipeSegmentBaseQuantities", vec!["Length", "GrossCrossSectionArea", "NetCrossSectionArea", "OuterSurfaceArea"]),
        ("Qto_CableCarrierSegmentBaseQuantities", vec!["Length", "CrossSectionArea", "OuterSurfaceArea"]),
    ] {
        let qtos: Vec<_> = ents.iter().filter(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains(&format!("'{qname}'"))).collect();
        assert_eq!(qtos.len(), 2, "expected 2 {qname}");
        for (_, (_, qrhs)) in qtos {
            let vals = qto_values_map(&ents, qrhs);
            for k in &expected_keys {
                assert!(vals.get(*k).copied().unwrap_or(0.0) > 0.0, "{qname} missing positive {k}: {vals:?}");
            }
        }
    }

    // Ports: 2 per segment (12) + 2 per auto-generated bend fitting (6) = 18; 9 IFCRELNESTS (6 segments + 3 fittings); 3 IFCRELCONNECTSPORTS
    let fitting_count = ents.values().filter(|(t, _)| t.ends_with("FITTING")).count();
    let ports: Vec<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCDISTRIBUTIONPORT").map(|(&id, _)| id).collect();
    assert_eq!(ports.len(), 12 + 2 * fitting_count, "expected 2 IFCDISTRIBUTIONPORT per segment and fitting");
    let nests: Vec<_> = ents.values().filter(|(t, _)| t == "IFCRELNESTS").collect();
    assert_eq!(nests.len(), 6 + fitting_count, "expected 1 IFCRELNESTS per MEP segment and fitting");
    let conns: Vec<_> = ents.values().filter(|(t, _)| t == "IFCRELCONNECTSPORTS").collect();
    assert_eq!(conns.len(), 3, "expected 3 IFCRELCONNECTSPORTS (1 per 2-segment run)");

    let val = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "warnings: {val}");
}

#[tokio::test]
async fn wave6_structural_footing_type_pset_and_complete_qto() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    let f = mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({
            "category": "StructuralFoundation",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": -0.60,
            "length_x_m": 1.50,
            "width_y_m": 1.50,
            "height_z_m": 0.60
        }),
    )
    .await;
    let fid = f["id"].as_u64().or_else(|| f["element"]["id"].as_u64()).unwrap_or(0);
    if fid > 0 {
        mcp_ok(addr, &tok, "revcraft_update_element", json!({ "element_id": fid, "mark": "F-101" })).await;
    }

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    let foot_sid = ents.iter().find(|(_, (t, _))| t == "IFCFOOTING").map(|(&id, _)| id).expect("IFCFOOTING");
    let foot_type = ents.iter().find(|(_, (t, _))| t == "IFCFOOTINGTYPE").map(|(&id, _)| id).expect("IFCFOOTINGTYPE");
    assert_rel_defines_type(&ents, foot_type, &BTreeSet::from([foot_sid]));

    let (pset_id, _) =
        ents.iter().find(|(_, (t, r))| t == "IFCPROPERTYSET" && r.contains("'Pset_FootingCommon'")).expect("Pset_FootingCommon");
    assert_rel_defines_props(&ents, *pset_id, foot_sid);

    let (qto_id, (_, qto_rhs)) = ents
        .iter()
        .find(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_FootingBaseQuantities'"))
        .expect("Qto_FootingBaseQuantities");
    assert_rel_defines_props(&ents, *qto_id, foot_sid);
    let vals = qto_values_map(&ents, qto_rhs);
    for k in ["Length", "Width", "Height", "CrossSectionArea", "OuterSurfaceArea", "GrossSurfaceArea", "GrossVolume", "NetVolume"] {
        assert!(vals.contains_key(k), "Qto_FootingBaseQuantities missing {k}: {vals:?}");
    }
    assert!((vals["Length"] - 1.50).abs() < 0.02);
    assert!((vals["Width"] - 1.50).abs() < 0.02);
    assert!((vals["Height"] - 0.60).abs() < 0.02);
    assert!((vals["GrossVolume"] - 1.35).abs() < 0.03);

    let val = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "warnings: {val}");
}

#[tokio::test]
async fn wave6_curtain_wall_aggregation_types_psets_qtos_and_spatial_exclusivity() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    mcp_ok(
        addr,
        &tok,
        "revcraft_create_curtain_wall",
        json!({
            "start_m": [0.0, 0.0],
            "end_m": [6.0, 0.0],
            "height_m": 3.2,
            "bay_count": 3,
            "transom_count": 1,
            "name": "South Facade Curtain Wall"
        }),
    )
    .await;

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    let (cw_sid, cw_rhs) =
        ents.iter().find(|(_, (t, _))| t == "IFCCURTAINWALL").map(|(&id, (_, r))| (id, r.as_str())).expect("expected IFCCURTAINWALL");
    let cw_args = split_step_args(cw_rhs);
    assert_eq!(cw_args.len(), 9);
    assert_eq!(cw_args[6], "$", "decomposed IFCCURTAINWALL must have Representation=$");
    assert_eq!(cw_args[8], ".NOTDEFINED.");

    let mullion_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCMEMBER").map(|(&id, _)| id).collect();
    let panel_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCPLATE").map(|(&id, _)| id).collect();
    assert!(!mullion_ids.is_empty(), "expected IFCMEMBER mullions");
    assert!(!panel_ids.is_empty(), "expected IFCPLATE curtain panels");

    // IFCRELAGGREGATES decomposes IFCCURTAINWALL into all mullions + panels
    let cw_agg = ents
        .values()
        .find(|(t, r)| t == "IFCRELAGGREGATES" && single_ref(split_step_args(r)[4]) == Some(cw_sid))
        .expect("missing IFCRELAGGREGATES for IFCCURTAINWALL");
    let agg_children: BTreeSet<u64> = refs_in(split_step_args(&cw_agg.1)[5]).into_iter().collect();
    let expected_children: BTreeSet<u64> = mullion_ids.union(&panel_ids).copied().collect();
    assert_eq!(agg_children, expected_children, "IFCCURTAINWALL aggregate children mismatch");

    // Spatial containment exclusivity: IFCCURTAINWALL is contained in storey; aggregated parts are NOT
    let mut cw_contained = false;
    for (t, r) in ents.values() {
        if t == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            let contained = refs_in(split_step_args(r)[4]);
            if contained.contains(&cw_sid) {
                cw_contained = true;
            }
            for cid in contained {
                assert!(!agg_children.contains(&cid), "aggregated curtain wall child #{cid} must NOT be in spatial containment");
            }
        }
    }
    assert!(cw_contained, "IFCCURTAINWALL #{cw_sid} must be contained in IFCRELCONTAINEDINSPATIALSTRUCTURE");

    // Types
    let cw_type = ents.iter().find(|(_, (t, _))| t == "IFCCURTAINWALLTYPE").map(|(&id, _)| id).expect("IFCCURTAINWALLTYPE");
    let mem_type = ents.iter().find(|(_, (t, _))| t == "IFCMEMBERTYPE").map(|(&id, _)| id).expect("IFCMEMBERTYPE");
    let plt_type = ents.iter().find(|(_, (t, _))| t == "IFCPLATETYPE").map(|(&id, _)| id).expect("IFCPLATETYPE");
    assert_rel_defines_type(&ents, cw_type, &BTreeSet::from([cw_sid]));
    assert_rel_defines_type(&ents, mem_type, &mullion_ids);
    assert_rel_defines_type(&ents, plt_type, &panel_ids);

    // Psets & Qtos
    let (ps_cw, _) =
        ents.iter().find(|(_, (t, r))| t == "IFCPROPERTYSET" && r.contains("'Pset_CurtainWallCommon'")).expect("Pset_CurtainWallCommon");
    assert_rel_defines_props(&ents, *ps_cw, cw_sid);
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_MemberCommon'")).count(), mullion_ids.len());
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_PlateCommon'")).count(), panel_ids.len());

    let (qto_cw, (_, qto_cw_rhs)) = ents
        .iter()
        .find(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_CurtainWallQuantities'"))
        .expect("Qto_CurtainWallQuantities");
    assert_rel_defines_props(&ents, *qto_cw, cw_sid);
    let cw_vals = qto_values_map(&ents, qto_cw_rhs);
    assert!((cw_vals["Length"] - 6.0).abs() < 0.05);
    assert!((cw_vals["Height"] - 3.2).abs() < 0.05);
    assert!((cw_vals["GrossSideArea"] - 19.2).abs() < 0.2);

    assert_eq!(
        ents.values().filter(|(t, r)| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_MemberBaseQuantities'")).count(),
        mullion_ids.len()
    );
    assert_eq!(
        ents.values().filter(|(t, r)| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_PlateBaseQuantities'")).count(),
        panel_ids.len()
    );

    let val = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "warnings: {val}");
}

#[tokio::test]
async fn wave6_mep_cross_system_isolation_stub_length_and_pset_schema() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    // 1. Two pipes placed 0.05 m apart in DIFFERENT systems (Cold vs Hot water) must NOT connect
    let _ = mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "name": "Cold Main",
            "kind": "pipe",
            "system_name": "Domestic Cold Water",
            "waypoints_m": [[0.0, 0.0, 2.5], [2.0, 0.0, 2.5]],
            "diameter_m": 0.05
        }),
    )
    .await;
    let _ = mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "name": "Hot Main",
            "kind": "pipe",
            "system_name": "Domestic Hot Water",
            "waypoints_m": [[2.05, 0.0, 2.5], [4.05, 0.0, 2.5]],
            "diameter_m": 0.05
        }),
    )
    .await;

    // 2. Short stub duct segment (length 0.20 m < width 0.50 m) must preserve Length = 0.20 m
    let _ = mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "name": "Short Stub Duct",
            "kind": "duct_rect",
            "system_name": "Supply Ventilation",
            "waypoints_m": [[10.0, 10.0, 2.8], [10.20, 10.0, 2.8]],
            "width_m": 0.50,
            "height_m": 0.30
        }),
    )
    .await;

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    // Cross-system proximity MUST NOT connect Domestic Cold Water to Domestic Hot Water
    let port_conns = ents.values().filter(|(t, _)| t == "IFCRELCONNECTSPORTS").count();
    assert_eq!(port_conns, 0, "different-system pipes 0.05m apart must NOT be connected by IFCRELCONNECTSPORTS");

    // Pipe Pset_PipeSegmentTypeCommon uses NominalDiameter (not NominalDiameterOrWidth)
    assert!(
        ents.values().any(|(t, r)| t == "IFCPROPERTYSINGLEVALUE" && r.contains("'NominalDiameter'")),
        "Pset_PipeSegmentTypeCommon must emit NominalDiameter"
    );
    // Duct Pset_DuctSegmentTypeCommon uses IFCPROPERTYLISTVALUE for NominalDiameterOrWidth
    assert!(
        ents.values().any(|(t, r)| t == "IFCPROPERTYLISTVALUE" && r.contains("'NominalDiameterOrWidth'")),
        "Pset_DuctSegmentTypeCommon must emit IFCPROPERTYLISTVALUE('NominalDiameterOrWidth',...)"
    );

    // Short stub duct Qto_DuctSegmentBaseQuantities must use centerline Length = 0.20 m (not 0.50 m width)
    let (_, (_, duct_qto_rhs)) = ents
        .iter()
        .find(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_DuctSegmentBaseQuantities'"))
        .expect("Qto_DuctSegmentBaseQuantities");
    let duct_vals = qto_values_map(&ents, duct_qto_rhs);
    assert!(
        (duct_vals["Length"] - 0.20).abs() < 0.02,
        "short stub duct Length should be ~0.20m (not swapped with 0.50m width), got {}",
        duct_vals["Length"]
    );
}
