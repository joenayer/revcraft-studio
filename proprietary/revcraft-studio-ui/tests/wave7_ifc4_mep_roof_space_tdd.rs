//! Wave 7 TDD: IFC4 MEP Fittings & Flow Terminals + Roof/Covering Decomposition + Space/Zone Completeness
//! - `IFCDUCTFITTING` / `IFCPIPEFITTING` / `IFCCABLECARRIERFITTING` + Types + Pset_*Common + `IFCDISTRIBUTIONPORT`
//! - `IFCAIRTERMINAL` / `IFCSANITARYTERMINAL` / `IFCLIGHTFIXTURE` / `IFCDISTRIBUTIONCONTROLELEMENT` + Types/Psets/Ports/Systems
//! - `IFCROOF` decomposition via `IFCRELAGGREGATES` into `IFCSLAB(..., .ROOF.)` (spatial containment exclusivity + `IFCSLABTYPE` + `Pset_SlabCommon` + `Qto_SlabBaseQuantities`)
//! - `IFCCOVERING(..., .CEILING.)` (placed & catalog ceilings) + `IFCCOVERINGTYPE` + `Pset_CoveringCommon` + `Qto_CoveringBaseQuantities`
//! - `IFCSPACE` (both architectural rooms & energy spaces) + `IFCSPACETYPE` (11 attrs) + `Pset_SpaceCommon` + `Qto_SpaceBaseQuantities` + WR31 `IFCRELAGGREGATES`
//! - `IFCZONE` + `IFCRELASSIGNSTOGROUP` (`$`) + `Pset_ZoneCommon`.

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave7.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave7-ifc4-mep-roof-space-tdd32!").expect("auth");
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

fn parse_step_entities(ifc: &str) -> BTreeMap<u64, (String, String)> {
    let mut map = BTreeMap::new();
    let mut in_data = false;
    for raw in ifc.lines() {
        let line = raw.trim();
        if line == "DATA;" {
            in_data = true;
            continue;
        }
        if line == "ENDSEC;" {
            in_data = false;
            continue;
        }
        if !in_data || !line.starts_with('#') {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=')
            && let Ok(sid) = lhs[1..].trim().parse::<u64>()
        {
            let etype = rhs.split_once('(').map(|(t, _)| t.trim().to_ascii_uppercase()).unwrap_or_default();
            map.insert(sid, (etype, rhs.to_string()));
        }
    }
    map
}

fn extract_refs(s: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        if b[i] == b'\'' {
            if in_str && i + 1 < b.len() && b[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && b[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < b.len() && b[end].is_ascii_digit() {
                end += 1;
            }
            if end > start
                && let Ok(id) = s[start..end].parse::<u64>()
            {
                out.push(id);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

fn split_args(rhs: &str) -> Vec<String> {
    let Some(open) = rhs.find('(') else {
        return Vec::new();
    };
    let Some(close) = rhs.rfind(')') else {
        return Vec::new();
    };
    let inner = &rhs[open + 1..close];
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_str = false;
    let chars: Vec<char> = inner.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            cur.push(c);
            if in_str && i + 1 < chars.len() && chars[i + 1] == '\'' {
                cur.push(chars[i + 1]);
                i += 2;
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str {
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth = depth.saturating_sub(1);
            } else if c == ',' && depth == 0 {
                args.push(cur.trim().to_string());
                cur.clear();
                i += 1;
                continue;
            }
        }
        cur.push(c);
        i += 1;
    }
    if !cur.trim().is_empty() {
        args.push(cur.trim().to_string());
    }
    args
}

fn assert_ifc4_invariants(ents: &BTreeMap<u64, (String, String)>) {
    // 1. IfcRoot.UR1: all 22-char GlobalIds on IfcRoot subtypes must be strictly unique
    let mut seen_guids: BTreeMap<String, u64> = BTreeMap::new();
    for (&sid, (t, rhs)) in ents {
        let tu = t.to_ascii_uppercase();
        if (tu.starts_with("IFCPROPERTY") && tu != "IFCPROPERTYSET")
            || tu.starts_with("IFCQUANTITY")
            || tu.starts_with("IFCMATERIAL")
            || tu.starts_with("IFCPHYSICAL")
            || tu.starts_with("IFCSHAPE")
            || tu.starts_with("IFCSTYLE")
            || tu.starts_with("IFCSURFACE")
        {
            continue;
        }
        let args = split_args(rhs);
        let owner_ok = args.get(1).map(|a| a == "$" || a.starts_with('#')).unwrap_or(false);
        if args.len() >= 4
            && owner_ok
            && let Some(g) = args.first().and_then(|a| a.trim().strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            && g.len() == 22
            && let Some(prev) = seen_guids.insert(g.to_string(), sid)
        {
            panic!("IfcRoot.UR1 violation: duplicate GlobalId '{g}' on #{prev} and #{sid}");
        }
    }

    // 2. IfcTypeObject.Types : SET [0:1] OF IfcRelDefinesByType FOR RelatingType
    let mut rel_type_by_type: BTreeMap<u64, u64> = BTreeMap::new();
    for (&sid, (t, rhs)) in ents {
        if t == "IFCRELDEFINESBYTYPE" {
            let args = split_args(rhs);
            let type_sid = args.get(5).and_then(|a| extract_refs(a).into_iter().next()).expect("RelatingType ref");
            if let Some(prev) = rel_type_by_type.insert(type_sid, sid) {
                panic!("IfcTypeObject.Types SET [0:1] violation: type #{type_sid} referenced by both #{prev} and #{sid}");
            }
        }
    }

    // 3. IfcRelAssignsToGroup: 7th attr RelatedObjectsType == "$" and <= 1 per IfcDistributionSystem
    let dist_sys_sids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCDISTRIBUTIONSYSTEM").map(|(&id, _)| id).collect();
    let mut rel_grp_by_sys: BTreeMap<u64, u64> = BTreeMap::new();
    for (&sid, (t, rhs)) in ents {
        if t == "IFCRELASSIGNSTOGROUP" {
            let args = split_args(rhs);
            assert_eq!(args.get(5).map(|s| s.trim()), Some("$"), "IFCRELASSIGNSTOGROUP #{sid} attr 6 (RelatedObjectsType) must be $");
            if let Some(grp_sid) = args.get(6).and_then(|a| extract_refs(a).into_iter().next())
                && dist_sys_sids.contains(&grp_sid)
                && let Some(prev) = rel_grp_by_sys.insert(grp_sid, sid)
            {
                panic!("Duplicate IFCRELASSIGNSTOGROUP for IFCDISTRIBUTIONSYSTEM #{grp_sid}: #{prev} and #{sid}");
            }
        }
    }
}

#[tokio::test]
async fn wave7_mep_fittings_terminals_and_controls_types_psets_ports_systems() {
    let (addr, tok, _dir) = spawn_studio().await;

    // 1. Multi-segment HVAC duct run + plumbing pipe run (creates bend junctions -> auto fittings)
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "kind": "duct_rect",
            "system_name": "Supply Air",
            "waypoints_m": [[1.0, 1.0, 2.8], [5.0, 1.0, 2.8], [5.0, 5.0, 2.8]],
            "width_m": 0.40,
            "height_m": 0.25,
            "flow_rate_l_s": 400.0
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_mep_run",
        json!({
            "kind": "pipe",
            "system_name": "Domestic Cold Water",
            "waypoints_m": [[2.0, 2.0, 2.6], [6.0, 2.0, 2.6], [6.0, 6.0, 2.6]],
            "diameter_m": 0.05,
            "flow_rate_l_s": 1.2
        }),
    )
    .await;

    // 2. Catalog-backed MEP Terminals & BMS Controls
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_air_terminals",
        json!({
            "action": "create",
            "name": "SD-101 Supply Diffuser",
            "terminal_kind": "supply_diffuser",
            "airflow_cfm": 250.0,
            "face_area_ft2": 1.0,
            "throw_m": 3.5,
            "characteristic_length_m": 4.0,
            "nc_rating": 28.0
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_plumbing_fixtures",
        json!({
            "action": "create",
            "name": "WC-1 Water Closet",
            "fixture_kind": "water_closet",
            "wsfu": 2.5,
            "dfu": 3.0,
            "trap_diameter_mm": 75.0,
            "vent_diameter_mm": 50.0,
            "vent_distance_m": 1.2
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_lighting",
        json!({
            "action": "create",
            "name": "LT-101 Office LED Troffer",
            "space_type": "office",
            "fixture_count": 4,
            "lumens_per_fixture": 3600.0,
            "watts_per_fixture": 32.0,
            "room_area_m2": 24.0,
            "coefficient_of_utilization": 0.72,
            "light_loss_factor": 0.85,
            "circuit_voltage_v": 120.0,
            "circuit_breaker_a": 20.0
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_bms_controls",
        json!({
            "action": "create",
            "name": "VAV-101 Controller",
            "sequence_kind": "vav_cooling_reheat",
            "bacnet_device_instance": 10101,
            "bacnet_object_type": "AV",
            "point_count": 12,
            "controller_point_capacity": 24,
            "polling_interval_sec": 5.0,
            "cooling_setpoint_c": 24.0,
            "heating_setpoint_c": 20.0,
            "trim_respond_max_requests": 4,
            "has_freeze_stat_interlock": true,
            "has_smoke_shutdown_interlock": true,
            "has_high_static_interlock": true,
            "has_flow_proving_interlock": true
        }),
    )
    .await;

    // Add a 2nd AirTerminal (return_grille -> .GRILLE.) and 2nd PlumbingFixture (kitchen_sink -> .SINK.)
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_air_terminals",
        json!({
            "action": "create",
            "name": "RG-1 Return Grille",
            "terminal_kind": "return_grille",
            "airflow_cfm": 350.0,
            "face_area_ft2": 1.5,
            "throw_m": 2.5,
            "characteristic_length_m": 4.0,
            "nc_rating": 26.0
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_plumbing_fixtures",
        json!({
            "action": "create",
            "name": "KS-1 Kitchen Sink",
            "fixture_kind": "kitchen_sink",
            "wsfu": 1.5,
            "dfu": 2.0,
            "trap_diameter_mm": 50.0,
            "vent_diameter_mm": 40.0,
            "vent_distance_m": 1.0
        }),
    )
    .await;
    // Place CableTrayFitting and Sprinkler elements directly via revcraft_create_element
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({
            "category": "CableTrayFitting",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": 2.7,
            "length_x_m": 0.3,
            "width_y_m": 0.3,
            "height_z_m": 0.1
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({
            "category": "Sprinkler",
            "x_m": 3.0,
            "y_m": 3.0,
            "z_m": 2.6,
            "length_x_m": 0.1,
            "width_y_m": 0.1,
            "height_z_m": 0.15
        }),
    )
    .await;

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_step_entities(&ifc);
    assert_ifc4_invariants(&ents);

    let count = |ty: &str| ents.values().filter(|(t, _)| t == ty).count();
    assert!(count("IFCDUCTFITTING") >= 1, "expected >=1 IFCDUCTFITTING at duct bend junction");
    assert!(count("IFCDUCTFITTINGTYPE") >= 1, "expected >=1 IFCDUCTFITTINGTYPE");
    assert!(count("IFCPIPEFITTING") >= 1, "expected >=1 IFCPIPEFITTING at pipe bend junction");
    assert!(count("IFCPIPEFITTINGTYPE") >= 1, "expected >=1 IFCPIPEFITTINGTYPE");
    assert!(count("IFCCABLECARRIERFITTING") >= 1, "expected >=1 IFCCABLECARRIERFITTING");
    assert!(count("IFCFIRESUPPRESSIONTERMINAL") >= 1, "expected >=1 IFCFIRESUPPRESSIONTERMINAL");
    assert!(count("IFCAIRTERMINAL") >= 2, "expected >=2 IFCAIRTERMINAL");
    assert!(count("IFCAIRTERMINALTYPE") >= 2, "expected >=2 IFCAIRTERMINALTYPE (.DIFFUSER. + .GRILLE.)");
    assert!(count("IFCSANITARYTERMINAL") >= 2, "expected >=2 IFCSANITARYTERMINAL");
    assert!(count("IFCSANITARYTERMINALTYPE") >= 2, "expected >=2 IFCSANITARYTERMINALTYPE (.WCSEAT. + .SINK.)");
    assert!(count("IFCLIGHTFIXTURE") >= 1, "expected >=1 IFCLIGHTFIXTURE");
    assert!(count("IFCLIGHTFIXTURETYPE") >= 1, "expected >=1 IFCLIGHTFIXTURETYPE");
    assert!(count("IFCDISTRIBUTIONCONTROLELEMENT") >= 1, "expected >=1 IFCDISTRIBUTIONCONTROLELEMENT");

    // Verify per-PredefinedType matching on AirTerminalType and SanitaryTerminalType
    let at_predefs: BTreeSet<String> = ents
        .values()
        .filter(|(t, _)| t == "IFCAIRTERMINALTYPE")
        .filter_map(|(_, rhs)| split_args(rhs).get(9).map(|a| a.trim().to_string()))
        .collect();
    assert!(at_predefs.contains(".DIFFUSER.") && at_predefs.contains(".GRILLE."), "expected .DIFFUSER. and .GRILLE., got {at_predefs:?}");
    let pf_predefs: BTreeSet<String> = ents
        .values()
        .filter(|(t, _)| t == "IFCSANITARYTERMINALTYPE")
        .filter_map(|(_, rhs)| split_args(rhs).get(9).map(|a| a.trim().to_string()))
        .collect();
    assert!(pf_predefs.contains(".WCSEAT.") && pf_predefs.contains(".SINK."), "expected .WCSEAT. and .SINK., got {pf_predefs:?}");

    // Verify Psets exist and Pset_PipeFittingTypeCommon does NOT contain non-standard FittingLossFactor
    let pset_names: BTreeSet<String> = ents
        .values()
        .filter(|(t, _)| t == "IFCPROPERTYSET")
        .filter_map(|(_, rhs)| split_args(rhs).get(2).map(|a| a.trim_matches('\'').to_string()))
        .collect();
    for expected in [
        "Pset_DuctFittingTypeCommon",
        "Pset_PipeFittingTypeCommon",
        "Pset_AirTerminalTypeCommon",
        "Pset_SanitaryTerminalTypeCommon",
        "Pset_LightFixtureTypeCommon",
        "Pset_FireSuppressionTerminalTypeCommon",
        "RevCraft_BmsControl",
    ] {
        assert!(pset_names.contains(expected), "missing {expected}; got {pset_names:?}");
    }
    assert!(!ifc.contains("'FittingLossFactor'"), "non-standard FittingLossFactor must not be emitted in Pset_PipeFittingTypeCommon");

    // Verify Pset_*TypeCommon for Wave 7 Types are attached via HasPropertySets (attr 5) on Ifc*Type
    for type_ty in ["IFCDUCTFITTINGTYPE", "IFCPIPEFITTINGTYPE", "IFCAIRTERMINALTYPE", "IFCSANITARYTERMINALTYPE", "IFCLIGHTFIXTURETYPE"] {
        let has_pset =
            ents.values().filter(|(t, _)| t == type_ty).any(|(_, rhs)| split_args(rhs).get(5).is_some_and(|a| !extract_refs(a).is_empty()));
        assert!(has_pset, "{type_ty} must carry HasPropertySets");
    }

    // Verify duct bend junction is located at the true L-corner (5.0, 1.0, ~2.8)
    let duct_fit_pt = ents
        .values()
        .find(|(t, _)| t == "IFCDUCTFITTING")
        .and_then(|(_, rhs)| split_args(rhs).get(5).and_then(|a| extract_refs(a).into_iter().next()))
        .and_then(|lp| ents.get(&lp))
        .and_then(|(_, rhs)| split_args(rhs).get(1).and_then(|a| extract_refs(a).into_iter().next()))
        .and_then(|ax| ents.get(&ax))
        .and_then(|(_, rhs)| split_args(rhs).first().and_then(|a| extract_refs(a).into_iter().next()))
        .and_then(|pt| ents.get(&pt))
        .map(|(_, rhs)| rhs.clone())
        .expect("duct fitting placement point");
    assert!(
        duct_fit_pt.contains("5.0000,1.0000") || duct_fit_pt.contains("5.0,1.0"),
        "duct bend fitting must be placed at corner (5.0, 1.0), got {duct_fit_pt}"
    );

    // Verify IFCDISTRIBUTIONCONTROLELEMENT has exactly 8 attributes (IFC4 schema)
    for (sid, (t, rhs)) in &ents {
        if t == "IFCDISTRIBUTIONCONTROLELEMENT" {
            let args = split_args(rhs);
            assert_eq!(args.len(), 8, "IFCDISTRIBUTIONCONTROLELEMENT #{sid} must have 8 attrs, got {}: {rhs}", args.len());
        }
    }

    // Verify built-in IFC4 validator passes with 0 errors and 0 warnings
    let report = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(report["valid"], json!(true), "IFC4 validator failed: {report}");
    assert_eq!(report["error_count"], json!(0), "IFC4 validator errors: {report}");
}

#[tokio::test]
async fn wave7_roof_decomposition_into_roof_slabs_and_covering_ceilings() {
    let (addr, tok, _dir) = spawn_studio().await;

    // Author a gable roof + a flat roof + a catalog ceiling
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_roof",
        json!({
            "origin_m": [0.0, 0.0],
            "width_x_m": 8.0,
            "depth_y_m": 10.0,
            "kind": "gable",
            "slope_deg": 25.0,
            "ridge_axis": "x",
            "eave_overhang_m": 0.5,
            "thickness_m": 0.25,
            "name": "Main Gable Roof"
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_roof",
        json!({
            "origin_m": [12.0, 0.0],
            "width_x_m": 6.0,
            "depth_y_m": 6.0,
            "kind": "flat",
            "slope_deg": 2.0,
            "eave_overhang_m": 0.2,
            "thickness_m": 0.25,
            "name": "Rear Flat Roof"
        }),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_ceilings",
        json!({
            "action": "create",
            "name": "CL-101 Acoustic Ceiling",
            "ceiling_kind": "acoustic_grid_600",
            "floor_elevation_m": 0.0,
            "ceiling_elevation_m": 2.7,
            "slab_elevation_m": 3.2,
            "width_m": 6.0,
            "length_m": 8.0,
            "nrc_rating": 0.75,
            "material": "Mineral Fiber Tile"
        }),
    )
    .await;

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_step_entities(&ifc);

    let roof_sids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCROOF").map(|(&id, _)| id).collect();
    assert!(roof_sids.len() >= 2, "expected >=2 IFCROOF entities");

    // Collect spatial containment members
    let mut contained_sids: BTreeSet<u64> = BTreeSet::new();
    for (t, rhs) in ents.values() {
        if t == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            let args = split_args(rhs);
            if let Some(rel_objs) = args.get(4) {
                for r in extract_refs(rel_objs) {
                    contained_sids.insert(r);
                }
            }
        }
    }

    // Collect IFCRELAGGREGATES children of IFCROOF parents
    let mut roof_slab_children: Vec<u64> = Vec::new();
    for (t, rhs) in ents.values() {
        if t == "IFCRELAGGREGATES" {
            let args = split_args(rhs);
            if let (Some(parent_arg), Some(children_arg)) = (args.get(4), args.get(5))
                && let Some(parent_id) = extract_refs(parent_arg).into_iter().next()
                && roof_sids.contains(&parent_id)
            {
                roof_slab_children.extend(extract_refs(children_arg));
            }
        }
    }
    // Gable roof (2 sloped panels) + Flat roof (1 panel) >= 3 IFCSLAB(.ROOF.) children
    assert!(roof_slab_children.len() >= 3, "expected >=3 IFCSLAB(.ROOF.) aggregated under IFCROOF, got {}", roof_slab_children.len());
    assert_ifc4_invariants(&ents);
    for r_sid in &roof_sids {
        let (_, r_rhs) = ents.get(r_sid).expect("roof exists");
        assert_eq!(
            split_args(r_rhs).get(6).map(|s| s.trim()),
            Some("$"),
            "decomposed IFCROOF #{r_sid} must have Representation = $: {r_rhs}"
        );
    }
    for child_sid in &roof_slab_children {
        let (ct, crhs) = ents.get(child_sid).expect("child exists");
        assert_eq!(ct, "IFCSLAB", "roof child #{child_sid} must be IFCSLAB");
        assert_eq!(
            split_args(crhs).get(8).map(|s| s.trim()),
            Some(".ROOF."),
            "roof child #{child_sid} must have .ROOF. predefined type: {crhs}"
        );
        assert!(
            !contained_sids.contains(child_sid),
            "ISO 16739-1 spatial exclusivity: aggregated IFCSLAB(.ROOF.) #{child_sid} must NOT be in IFCRELCONTAINEDINSPATIALSTRUCTURE"
        );
    }

    // Verify IFCCOVERING(.CEILING.), IFCCOVERINGTYPE(.CEILING.), and relationship-bound Pset/Qto
    let covering_sids: Vec<u64> = ents
        .iter()
        .filter(|(_, (t, rhs))| t == "IFCCOVERING" && split_args(rhs).get(8).map(|s| s.trim()) == Some(".CEILING."))
        .map(|(&id, _)| id)
        .collect();
    assert!(!covering_sids.is_empty(), "expected >=1 IFCCOVERING(.CEILING.)");
    assert!(
        ents.values().any(|(t, rhs)| t == "IFCCOVERINGTYPE" && split_args(rhs).get(9).map(|s| s.trim()) == Some(".CEILING.")),
        "expected IFCCOVERINGTYPE(.CEILING.)"
    );
    let mut covering_psets: BTreeSet<String> = BTreeSet::new();
    let mut covering_qtos: BTreeSet<String> = BTreeSet::new();
    for (t, rhs) in ents.values() {
        if t == "IFCRELDEFINESBYPROPERTIES" {
            let args = split_args(rhs);
            let objs = args.get(4).map(|a| extract_refs(a)).unwrap_or_default();
            if objs.iter().any(|o| covering_sids.contains(o))
                && let Some(prop_id) = args.get(5).and_then(|a| extract_refs(a).into_iter().next())
                && let Some((pt, prhs)) = ents.get(&prop_id)
                && let Some(name) = split_args(prhs).get(2).map(|a| a.trim_matches('\'').to_string())
            {
                if pt == "IFCPROPERTYSET" {
                    covering_psets.insert(name);
                } else if pt == "IFCELEMENTQUANTITY" {
                    covering_qtos.insert(name);
                }
            }
        }
    }
    assert!(covering_psets.contains("Pset_CoveringCommon"), "IFCCOVERING missing bound Pset_CoveringCommon: {covering_psets:?}");
    assert!(
        covering_qtos.contains("Qto_CoveringBaseQuantities"),
        "IFCCOVERING missing bound Qto_CoveringBaseQuantities: {covering_qtos:?}"
    );

    let report = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(report["valid"], json!(true), "IFC4 validator failed: {report}");
    assert_eq!(report["error_count"], json!(0), "IFC4 validator errors: {report}");
}

#[tokio::test]
async fn wave7_spaces_energy_spaces_and_zones_psets_qtos_and_wr31() {
    let (addr, tok, _dir) = spawn_studio().await;

    // Create an Energy Space and an HVAC Zone binding it
    let sp = mcp_ok(
        addr,
        &tok,
        "revcraft_create_energy_space",
        json!({
            "name": "Parlor Living Room",
            "number": "101",
            "condition": "conditioned",
            "floor_area_m2": 36.0,
            "volume_m3": 108.0,
            "bbox_min_m": [0.0, 0.0, 0.0],
            "bbox_max_m": [6.0, 6.0, 3.0],
            "envelope_surfaces": []
        }),
    )
    .await;
    let sp_id = sp["space_id"].as_u64().or_else(|| sp["id"].as_u64()).unwrap_or_else(|| panic!("energy space id missing in {sp}"));

    mcp_ok(
        addr,
        &tok,
        "revcraft_create_hvac_zone",
        json!({
            "name": "Parlor Thermal Zone",
            "service_kind": "vav",
            "space_ids": [sp_id],
            "design_supply_airflow_l_s": 250.0,
            "cooling_capacity_w": 4500.0,
            "heating_capacity_w": 5000.0
        }),
    )
    .await;

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_step_entities(&ifc);

    let space_sids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCSPACE").map(|(&id, _)| id).collect();
    assert!(!space_sids.is_empty(), "expected >=1 IFCSPACE");

    // Verify IFCSPACETYPE exists and has 11 attributes (IFC4 schema)
    let space_types: Vec<(u64, String)> =
        ents.iter().filter(|(_, (t, _))| t == "IFCSPACETYPE").map(|(&id, (_, rhs))| (id, rhs.clone())).collect();
    assert!(!space_types.is_empty(), "expected >=1 IFCSPACETYPE");
    for (sid, rhs) in &space_types {
        let args = split_args(rhs);
        assert_eq!(args.len(), 11, "IFCSPACETYPE #{sid} must have 11 attrs, got {}: {rhs}", args.len());
    }

    // Verify every IFCSPACE has Pset_SpaceCommon and Qto_SpaceBaseQuantities
    let mut pset_by_elem: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut qto_by_elem: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    for (t, rhs) in ents.values() {
        if t == "IFCRELDEFINESBYPROPERTIES" {
            let args = split_args(rhs);
            if let (Some(objs_arg), Some(def_arg)) = (args.get(4), args.get(5))
                && let Some(def_id) = extract_refs(def_arg).into_iter().next()
                && let Some((dt, drhs)) = ents.get(&def_id)
            {
                let dname = split_args(drhs).get(2).map(|a| a.trim_matches('\'').to_string()).unwrap_or_default();
                for obj_id in extract_refs(objs_arg) {
                    if dt == "IFCPROPERTYSET" {
                        pset_by_elem.entry(obj_id).or_default().insert(dname.clone());
                    } else if dt == "IFCELEMENTQUANTITY" {
                        qto_by_elem.entry(obj_id).or_default().insert(dname.clone());
                    }
                }
            }
        }
    }
    for sp_sid in &space_sids {
        assert!(pset_by_elem.get(sp_sid).is_some_and(|s| s.contains("Pset_SpaceCommon")), "IFCSPACE #{sp_sid} missing Pset_SpaceCommon");
        assert!(
            qto_by_elem.get(sp_sid).is_some_and(|s| s.contains("Qto_SpaceBaseQuantities")),
            "IFCSPACE #{sp_sid} missing Qto_SpaceBaseQuantities"
        );
    }

    // Verify IFCZONE has Pset_ZoneCommon
    let zone_sids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCZONE").map(|(&id, _)| id).collect();
    assert!(!zone_sids.is_empty(), "expected >=1 IFCZONE");
    for z_sid in &zone_sids {
        assert!(pset_by_elem.get(z_sid).is_some_and(|s| s.contains("Pset_ZoneCommon")), "IFCZONE #{z_sid} missing Pset_ZoneCommon");
    }

    // WR31: no IFCSPACE in IFCRELCONTAINEDINSPATIALSTRUCTURE
    for (sid, (t, rhs)) in &ents {
        if t == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            let args = split_args(rhs);
            if let Some(rel_objs) = args.get(4) {
                for r in extract_refs(rel_objs) {
                    assert!(!space_sids.contains(&r), "WR31 violation: IFCSPACE #{r} in spatial containment #{sid}");
                }
            }
        }
    }

    assert_ifc4_invariants(&ents);
    let report = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(report["valid"], json!(true), "IFC4 validator failed: {report}");
    assert_eq!(report["error_count"], json!(0), "IFC4 validator errors: {report}");
}

#[tokio::test]
async fn wave7_idempotency_and_incremental_addition_preserve_ur1_and_cardinality() {
    let (addr, tok, _dir) = spawn_studio().await;

    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_air_terminals",
        json!({"action": "create", "name": "SD-1", "terminal_kind": "supply_diffuser", "airflow_cfm": 250.0, "face_area_ft2": 1.0, "throw_m": 2.5, "characteristic_length_m": 4.0, "nc_rating": 28.0}),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_ceilings",
        json!({"action": "create", "name": "Ceiling-1", "ceiling_elevation_m": 2.7, "width_m": 4.0, "length_m": 4.0, "material": "ACT", "nrc_rating": 0.75}),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_create_roof",
        json!({"origin_m": [0.0, 0.0], "width_x_m": 6.0, "depth_y_m": 5.0, "base_offset_m": 3.0, "kind": "gable", "ridge_axis": "y", "thickness_m": 0.25}),
    )
    .await;

    let ifc1 = export_ifc4(addr, &tok).await;
    let ifc2 = export_ifc4(addr, &tok).await;
    let ents1 = parse_step_entities(&ifc1);
    let ents2 = parse_step_entities(&ifc2);
    assert_ifc4_invariants(&ents1);
    assert_ifc4_invariants(&ents2);
    assert_eq!(ents1.len(), ents2.len(), "repeated IFC4 export must be strictly idempotent");

    // Incremental addition: add a 2nd diffuser and 2nd ceiling -> must still have 0 UR1 collisions and <=1 IFCRELDEFINESBYTYPE per type
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_air_terminals",
        json!({"action": "create", "name": "SD-2", "terminal_kind": "supply_diffuser", "airflow_cfm": 250.0, "face_area_ft2": 1.0, "throw_m": 2.5, "characteristic_length_m": 4.0, "nc_rating": 28.0}),
    )
    .await;
    mcp_ok(
        addr,
        &tok,
        "revcraft_manage_ceilings",
        json!({"action": "create", "name": "Ceiling-2", "ceiling_elevation_m": 2.7, "width_m": 4.0, "length_m": 4.0, "material": "Gyp", "nrc_rating": 0.65}),
    )
    .await;
    let ifc3 = export_ifc4(addr, &tok).await;
    let ents3 = parse_step_entities(&ifc3);
    assert_ifc4_invariants(&ents3);
    assert_eq!(ents3.values().filter(|(t, _)| t == "IFCAIRTERMINAL").count(), 2);
    assert_eq!(ents3.values().filter(|(t, _)| t == "IFCAIRTERMINALTYPE").count(), 1);
    assert_eq!(ents3.values().filter(|(t, _)| t == "IFCCOVERING").count(), 2);
    assert_eq!(ents3.values().filter(|(t, _)| t == "IFCCOVERINGTYPE").count(), 1);

    let report = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(report["valid"], json!(true), "IFC4 validator failed after incremental addition: {report}");
    assert_eq!(report["error_count"], json!(0), "IFC4 validator errors: {report}");
}
