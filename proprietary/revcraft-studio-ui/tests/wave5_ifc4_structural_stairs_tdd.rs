//! Wave 5 TDD: Structural Column/Beam Types, Psets, & Complete Base Quantities
//! (`IFCCOLUMNTYPE`, `IFCBEAMTYPE`, `Pset_ColumnCommon`, `Pset_BeamCommon`,
//! `Qto_ColumnBaseQuantities`, `Qto_BeamBaseQuantities`) AND Real Multi-Story
//! `IFCSTAIR` / `IFCSTAIRFLIGHT` Stepped 3D SweptSolid Geometry, `IFCRELAGGREGATES`
//! Decomposition, `IFCSTAIRTYPE` / `IFCSTAIRFLIGHTTYPE` / `IFCRAILINGTYPE`,
//! `Pset_StairCommon` / `Pset_StairFlightCommon`, and `Qto_StairFlightBaseQuantities`.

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
    let store = SqliteWorkshareStore::open(dir.path().join("wave5.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"wave5-ifc4-struct-stairs-tdd-32b!").expect("auth");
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

/// Quote- and parenthesis-aware top-level STEP argument splitter.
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
    assert!(ok, "property/quantity set #{prop_def_id} is not linked to element #{expected_obj} via IFCRELDEFINESBYPROPERTIES");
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

fn pset_nominal_values(ents: &BTreeMap<u64, (String, String)>, pset_rhs: &str) -> BTreeMap<String, String> {
    let args = split_step_args(pset_rhs);
    let mut map = BTreeMap::new();
    if let Some(plist) = args.get(4) {
        for pid in refs_in(plist) {
            if let Some((_, prhs)) = ents.get(&pid) {
                let pargs = split_step_args(prhs);
                if let (Some(name), Some(val)) = (pargs.first().and_then(|a| unquote_step(a)), pargs.get(2)) {
                    map.insert(name.to_string(), val.to_string());
                }
            }
        }
    }
    map
}

fn extract_typed_measure_f64(expr: &str) -> Option<f64> {
    let open = expr.find('(')?;
    let close = expr.rfind(')')?;
    expr[open + 1..close].trim().parse::<f64>().ok()
}

#[tokio::test]
async fn wave5_structural_column_beam_types_psets_and_complete_qtos() {
    let (addr, tok, _dir) = spawn_studio().await;

    // Create a clean project with 1 column (0.40 x 0.40 x 3.50 m) and 1 beam (6.00 x 0.30 x 0.50 m)
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    let col = mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({
            "category": "Column",
            "x_m": 2.0,
            "y_m": 2.0,
            "z_m": 0.0,
            "length_x_m": 0.40,
            "width_y_m": 0.40,
            "height_z_m": 3.50
        }),
    )
    .await;
    let col_id = col["id"].as_u64().or_else(|| col["element"]["id"].as_u64()).unwrap_or(0);
    if col_id > 0 {
        mcp_ok(addr, &tok, "revcraft_update_element", json!({ "element_id": col_id, "mark": "C-101" })).await;
    }

    let beam = mcp_ok(
        addr,
        &tok,
        "revcraft_create_element",
        json!({
            "category": "Beam",
            "x_m": 5.0,
            "y_m": 2.0,
            "z_m": 3.50,
            "length_x_m": 6.00,
            "width_y_m": 0.30,
            "height_z_m": 0.50
        }),
    )
    .await;
    let beam_id = beam["id"].as_u64().or_else(|| beam["element"]["id"].as_u64()).unwrap_or(0);
    if beam_id > 0 {
        mcp_ok(addr, &tok, "revcraft_update_element", json!({ "element_id": beam_id, "mark": "B-101" })).await;
    }

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    let col_sid = ents.iter().find(|(_, (t, _))| t == "IFCCOLUMN").map(|(&id, _)| id).expect("IFCCOLUMN");
    let beam_sid = ents.iter().find(|(_, (t, _))| t == "IFCBEAM").map(|(&id, _)| id).expect("IFCBEAM");

    // 1. Pset_ColumnCommon & Pset_BeamCommon linked via IFCRELDEFINESBYPROPERTIES with exact values
    let (pset_col_id, (_, pset_col_rhs)) =
        ents.iter().find(|(_, (t, r))| t == "IFCPROPERTYSET" && r.contains("'Pset_ColumnCommon'")).expect("Pset_ColumnCommon");
    let (pset_beam_id, (_, pset_beam_rhs)) =
        ents.iter().find(|(_, (t, r))| t == "IFCPROPERTYSET" && r.contains("'Pset_BeamCommon'")).expect("Pset_BeamCommon");
    assert_rel_defines_props(&ents, *pset_col_id, col_sid);
    assert_rel_defines_props(&ents, *pset_beam_id, beam_sid);

    let col_props = pset_nominal_values(&ents, pset_col_rhs);
    assert!(col_props.contains_key("Reference"), "Pset_ColumnCommon missing Reference: {col_props:?}");
    assert!(col_props.contains_key("IsExternal"), "Pset_ColumnCommon missing IsExternal: {col_props:?}");
    assert_eq!(col_props.get("LoadBearing").map(String::as_str), Some("IFCBOOLEAN(.T.)"));

    let beam_props = pset_nominal_values(&ents, pset_beam_rhs);
    assert!(beam_props.contains_key("Reference"), "Pset_BeamCommon missing Reference: {beam_props:?}");
    assert!(beam_props.contains_key("IsExternal"), "Pset_BeamCommon missing IsExternal: {beam_props:?}");
    assert_eq!(beam_props.get("LoadBearing").map(String::as_str), Some("IFCBOOLEAN(.T.)"));
    let span_val = extract_typed_measure_f64(beam_props.get("Span").expect("Span")).expect("Span float");
    assert!((span_val - 6.0).abs() < 0.02, "expected Beam Span ~6.0m, got {span_val}");

    // 2. IFCCOLUMNTYPE and IFCBEAMTYPE linked via exact IFCRELDEFINESBYTYPE graph edges
    let col_types: Vec<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCCOLUMNTYPE").map(|(&id, _)| id).collect();
    let beam_types: Vec<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCBEAMTYPE").map(|(&id, _)| id).collect();
    assert_eq!(col_types.len(), 1, "expected 1 IFCCOLUMNTYPE");
    assert_eq!(beam_types.len(), 1, "expected 1 IFCBEAMTYPE");
    assert_rel_defines_type(&ents, col_types[0], &BTreeSet::from([col_sid]));
    assert_rel_defines_type(&ents, beam_types[0], &BTreeSet::from([beam_sid]));

    // 3. Complete Qto_ColumnBaseQuantities & Qto_BeamBaseQuantities linked & quantitatively accurate
    let (qto_col_id, (_, qto_col_rhs)) = ents
        .iter()
        .find(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_ColumnBaseQuantities'"))
        .expect("Qto_ColumnBaseQuantities");
    assert_rel_defines_props(&ents, *qto_col_id, col_sid);
    let col_qtos = qto_values_map(&ents, qto_col_rhs);
    for req in ["Length", "CrossSectionArea", "OuterSurfaceArea", "GrossSurfaceArea", "NetSurfaceArea", "GrossVolume", "NetVolume"] {
        assert!(col_qtos.contains_key(req), "Qto_ColumnBaseQuantities missing {req}: {col_qtos:?}");
    }
    assert!((col_qtos["Length"] - 3.50).abs() < 0.02, "col Length={}", col_qtos["Length"]);
    assert!((col_qtos["CrossSectionArea"] - 0.16).abs() < 0.01, "col CrossSectionArea={}", col_qtos["CrossSectionArea"]);
    assert!((col_qtos["GrossVolume"] - 0.56).abs() < 0.02, "col GrossVolume={}", col_qtos["GrossVolume"]);
    assert!((col_qtos["NetVolume"] - 0.56).abs() < 0.02, "col NetVolume={}", col_qtos["NetVolume"]);

    let (qto_beam_id, (_, qto_beam_rhs)) = ents
        .iter()
        .find(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_BeamBaseQuantities'"))
        .expect("Qto_BeamBaseQuantities");
    assert_rel_defines_props(&ents, *qto_beam_id, beam_sid);
    let beam_qtos = qto_values_map(&ents, qto_beam_rhs);
    for req in ["Length", "CrossSectionArea", "OuterSurfaceArea", "GrossSurfaceArea", "NetSurfaceArea", "GrossVolume", "NetVolume"] {
        assert!(beam_qtos.contains_key(req), "Qto_BeamBaseQuantities missing {req}: {beam_qtos:?}");
    }
    assert!((beam_qtos["Length"] - 6.00).abs() < 0.02, "beam Length={}", beam_qtos["Length"]);
    assert!((beam_qtos["CrossSectionArea"] - 0.15).abs() < 0.01, "beam CrossSectionArea={}", beam_qtos["CrossSectionArea"]);
    assert!((beam_qtos["GrossVolume"] - 0.90).abs() < 0.02, "beam GrossVolume={}", beam_qtos["GrossVolume"]);
    assert!((beam_qtos["NetVolume"] - 0.90).abs() < 0.02, "beam NetVolume={}", beam_qtos["NetVolume"]);

    // 4. Stage 3 validator passes cleanly (0 errors, 0 warnings)
    let val = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "warnings: {val}");
}

#[tokio::test]
async fn wave5_multi_story_stair_stepped_geometry_aggregation_types_psets_qtos() {
    let (addr, tok, _dir) = spawn_studio().await;

    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    // Create a 2-story Switchback stair (4 flights, 3 landings, 8 railings) with comma in name
    let stair_res = mcp_ok(
        addr,
        &tok,
        "revcraft_create_stair",
        json!({
            "origin_m": [1.0, 2.0],
            "direction": "PosX",
            "layout": "Switchback",
            "story_count": 2,
            "story_height_m": 3.2,
            "run_width_m": 1.20,
            "name": "Brownstone, Main Stair"
        }),
    )
    .await;
    assert_eq!(stair_res["stair"]["story_count"], json!(2), "stair_res={stair_res}");

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    // 1. IFCSTAIR is .HALF_TURN_STAIR. and has Representation = $ (decomposed container)
    let stairs: Vec<(u64, &str)> = ents.iter().filter(|(_, (t, _))| t == "IFCSTAIR").map(|(&id, (_, r))| (id, r.as_str())).collect();
    assert_eq!(stairs.len(), 1, "expected 1 IFCSTAIR");
    let (stair_sid, stair_rhs) = stairs[0];
    let stair_fields = split_step_args(stair_rhs);
    assert_eq!(stair_fields.len(), 9, "IFCSTAIR must have 9 attributes: {stair_rhs}");
    assert_eq!(unquote_step(stair_fields[2]), Some("Brownstone, Main Stair"));
    assert_eq!(stair_fields[6], "$", "decomposed IFCSTAIR must have Representation=$: {stair_rhs}");
    assert_eq!(stair_fields[8], ".HALF_TURN_STAIR.");

    // 2. 4x IFCSTAIRFLIGHT with populated riser/tread attrs, closed stepped polyline,
    //    extrusion depth == 1.20 m, and alternating Switchback run directions (+X and -X)
    let flights: Vec<(u64, &str)> = ents.iter().filter(|(_, (t, _))| t == "IFCSTAIRFLIGHT").map(|(&id, (_, r))| (id, r.as_str())).collect();
    assert_eq!(flights.len(), 4, "expected 4 IFCSTAIRFLIGHT");
    let mut saw_pos_x = false;
    let mut saw_neg_x = false;
    let mut flight_tread_by_sid: BTreeMap<u64, f64> = BTreeMap::new();
    for (fid, frhs) in &flights {
        let flds = split_step_args(frhs);
        assert_eq!(flds.len(), 13, "IFCSTAIRFLIGHT must have 13 attributes: {frhs}");
        let n_risers: u32 = flds[8].parse().expect("NumberOfRisers must be integer");
        let n_treads: u32 = flds[9].parse().expect("NumberOfTreads must be integer");
        let riser_h: f64 = flds[10].parse().expect("RiserHeight must be positive float");
        let tread_l: f64 = flds[11].parse().expect("TreadLength must be positive float");
        assert!(n_risers >= 2, "flight #{fid} NumberOfRisers={n_risers}");
        assert_eq!(n_treads, n_risers - 1, "flight #{fid} NumberOfTreads={n_treads} vs NumberOfRisers={n_risers}");
        assert!(riser_h > 0.10 && riser_h < 0.22, "flight #{fid} RiserHeight={riser_h}");
        assert!(tread_l > 0.20 && tread_l < 0.40, "flight #{fid} TreadLength={tread_l}");
        assert_eq!(flds[12], ".STRAIGHT.");
        flight_tread_by_sid.insert(*fid, tread_l);

        // Inspect placement RefDirection to verify alternating Switchback (+X / -X)
        let lp_id = single_ref(flds[5]).expect("flight LocalPlacement ref");
        let lp_args = split_step_args(&ents[&lp_id].1);
        let ax_id = single_ref(lp_args[1]).expect("Axis2Placement3D ref");
        let ax_args = split_step_args(&ents[&ax_id].1);
        let ref_x_id = single_ref(ax_args[2]).expect("RefDirection ref");
        let ref_x_rhs = &ents[&ref_x_id].1;
        if ref_x_rhs.contains("(1.0000,0.0000,0.0000)") {
            saw_pos_x = true;
        } else if ref_x_rhs.contains("(-1.0000,0.0000,0.0000)") {
            saw_neg_x = true;
        }

        // Inspect PDS -> ShapeRep -> ExtrudedAreaSolid depth == 1.20 & closed Polyline
        let pds_id = single_ref(flds[6]).expect("flight PDS ref");
        let rep_id = refs_in(split_step_args(&ents[&pds_id].1)[2])[0];
        let solid_id = refs_in(split_step_args(&ents[&rep_id].1)[3])[0];
        let solid_args = split_step_args(&ents[&solid_id].1);
        let depth: f64 = solid_args[3].parse().expect("extrusion depth");
        assert!((depth - 1.20).abs() < 0.01, "expected flight extrusion depth 1.20m, got {depth}");
        let prof_id = single_ref(solid_args[0]).expect("profile ref");
        assert_eq!(ents[&prof_id].0, "IFCARBITRARYCLOSEDPROFILEDEF");
        let poly_id = single_ref(split_step_args(&ents[&prof_id].1)[2]).expect("polyline ref");
        let poly_pts = refs_in(split_step_args(&ents[&poly_id].1)[0]);
        assert!(poly_pts.len() >= 6, "stepped polyline must have >= 6 points, got {}", poly_pts.len());
        assert_eq!(poly_pts.first(), poly_pts.last(), "stepped IFCPOLYLINE must be closed (first == last)");
    }
    assert!(saw_pos_x && saw_neg_x, "Switchback stair must alternate +X and -X run directions");

    // 3. IFCRELAGGREGATES decomposes IFCSTAIR into 4 flights + 3 landings + 8 railings (15 parts),
    //    and NONE of those 15 parts appear in IFCRELCONTAINEDINSPATIALSTRUCTURE!
    let stair_agg = ents
        .values()
        .find(|(t, r)| t == "IFCRELAGGREGATES" && single_ref(split_step_args(r)[4]) == Some(stair_sid))
        .expect("missing IFCRELAGGREGATES for IFCSTAIR");
    let agg_children: BTreeSet<u64> = refs_in(split_step_args(&stair_agg.1)[5]).into_iter().collect();
    assert_eq!(agg_children.len(), 15, "expected 15 aggregated stair parts (4 flights + 3 landings + 8 railings): {agg_children:?}");

    for (t, r) in ents.values() {
        if t == "IFCRELCONTAINEDINSPATIALSTRUCTURE" {
            for r_id in refs_in(split_step_args(r)[4]) {
                assert!(
                    !agg_children.contains(&r_id),
                    "aggregated stair child #{r_id} must NOT also be in IFCRELCONTAINEDINSPATIALSTRUCTURE: {r}"
                );
            }
        }
    }

    // 4. IFCSTAIRTYPE, IFCSTAIRFLIGHTTYPE, IFCRAILINGTYPE linked via IFCRELDEFINESBYTYPE
    let stair_type_id = ents.iter().find(|(_, (t, _))| t == "IFCSTAIRTYPE").map(|(&id, _)| id).expect("IFCSTAIRTYPE");
    let flight_type_id = ents.iter().find(|(_, (t, _))| t == "IFCSTAIRFLIGHTTYPE").map(|(&id, _)| id).expect("IFCSTAIRFLIGHTTYPE");
    let rail_type_id = ents.iter().find(|(_, (t, _))| t == "IFCRAILINGTYPE").map(|(&id, _)| id).expect("IFCRAILINGTYPE");
    let flight_ids: BTreeSet<u64> = flights.iter().map(|(id, _)| *id).collect();
    let rail_ids: BTreeSet<u64> = ents.iter().filter(|(_, (t, _))| t == "IFCRAILING").map(|(&id, _)| id).collect();
    assert_eq!(rail_ids.len(), 8);
    assert_rel_defines_type(&ents, stair_type_id, &BTreeSet::from([stair_sid]));
    assert_rel_defines_type(&ents, flight_type_id, &flight_ids);
    assert_rel_defines_type(&ents, rail_type_id, &rail_ids);

    // 5. Pset_StairCommon, Pset_StairFlightCommon (TreadLength matches IFCSTAIRFLIGHT!), and Qto_StairFlightBaseQuantities
    let (ps_stair_id, _) =
        ents.iter().find(|(_, (t, r))| t == "IFCPROPERTYSET" && r.contains("'Pset_StairCommon'")).expect("Pset_StairCommon");
    assert_rel_defines_props(&ents, *ps_stair_id, stair_sid);

    let flight_psets: Vec<(u64, &str)> = ents
        .iter()
        .filter(|(_, (t, r))| t == "IFCPROPERTYSET" && r.contains("'Pset_StairFlightCommon'"))
        .map(|(&id, (_, r))| (id, r.as_str()))
        .collect();
    assert_eq!(flight_psets.len(), 4, "expected 4 Pset_StairFlightCommon");
    for (ps_id, ps_rhs) in flight_psets {
        let linked_fid = ents
            .values()
            .find_map(|(t, r)| {
                if t != "IFCRELDEFINESBYPROPERTIES" {
                    return None;
                }
                let a = split_step_args(r);
                (a.len() >= 6 && single_ref(a[5]) == Some(ps_id)).then(|| refs_in(a[4]).first().copied()).flatten()
            })
            .expect("Pset_StairFlightCommon must be linked to a flight");
        assert!(flight_ids.contains(&linked_fid));
        let props = pset_nominal_values(&ents, ps_rhs);
        let pset_tl = extract_typed_measure_f64(props.get("TreadLength").expect("TreadLength")).expect("float");
        assert!(
            (pset_tl - flight_tread_by_sid[&linked_fid]).abs() < 1e-3,
            "Pset_StairFlightCommon.TreadLength ({pset_tl}) must match IFCSTAIRFLIGHT.TreadLength ({})",
            flight_tread_by_sid[&linked_fid]
        );
    }

    let flight_qtos: Vec<(u64, &str)> = ents
        .iter()
        .filter(|(_, (t, r))| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_StairFlightBaseQuantities'"))
        .map(|(&id, (_, r))| (id, r.as_str()))
        .collect();
    assert_eq!(flight_qtos.len(), 4, "expected 4 Qto_StairFlightBaseQuantities");
    for (qid, qrhs) in flight_qtos {
        let linked_fid = ents
            .values()
            .find_map(|(t, r)| {
                if t != "IFCRELDEFINESBYPROPERTIES" {
                    return None;
                }
                let a = split_step_args(r);
                (a.len() >= 6 && single_ref(a[5]) == Some(qid)).then(|| refs_in(a[4]).first().copied()).flatten()
            })
            .expect("Qto_StairFlightBaseQuantities must be linked to a flight");
        assert!(flight_ids.contains(&linked_fid));
        let vals = qto_values_map(&ents, qrhs);
        assert!(vals["Length"] > 1.5, "flight Length must be positive sloped length: {vals:?}");
        assert!(vals["GrossVolume"] > 0.3, "flight GrossVolume must be positive: {vals:?}");
        assert!((vals["NetVolume"] - vals["GrossVolume"]).abs() < 1e-4);
    }

    // 6. Stage 3 validator passes cleanly (0 errors, 0 warnings)
    let val = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "warnings: {val}");
}

#[tokio::test]
async fn wave5_straight_stair_posy_direction_and_stage3_valid() {
    let (addr, tok, _dir) = spawn_studio().await;
    mcp_ok(addr, &tok, "revcraft_reset_scene", json!({})).await;

    let stair_res = mcp_ok(
        addr,
        &tok,
        "revcraft_create_stair",
        json!({
            "origin_m": [2.0, 1.0],
            "direction": "PosY",
            "layout": "Straight",
            "story_count": 1,
            "story_height_m": 2.8,
            "run_width_m": 1.15,
            "name": "Garden Stoop Stair"
        }),
    )
    .await;
    assert_eq!(stair_res["stair"]["layout"], json!("Straight"));
    assert_eq!(stair_res["stair"]["direction"], json!("PosY"));

    let ifc = export_ifc4(addr, &tok).await;
    let ents = parse_entities(&ifc);

    let stair = ents.values().find(|(t, _)| t == "IFCSTAIR").expect("IFCSTAIR");
    assert_eq!(split_step_args(&stair.1)[8], ".STRAIGHT_RUN_STAIR.");

    // Verify PosY flight placement RefDirection == (0,1,0) and extrusion depth == 1.15 m
    let (_, frhs) = ents.values().find(|(t, _)| t == "IFCSTAIRFLIGHT").expect("IFCSTAIRFLIGHT");
    let flds = split_step_args(frhs);
    let lp_id = single_ref(flds[5]).expect("lp");
    let ax_id = single_ref(split_step_args(&ents[&lp_id].1)[1]).expect("ax");
    let ref_x_id = single_ref(split_step_args(&ents[&ax_id].1)[2]).expect("ref_x");
    assert!(ents[&ref_x_id].1.contains("(0.0000,1.0000,0.0000)"), "PosY flight RefDirection must be (0,1,0), got {}", ents[&ref_x_id].1);
    let pds_id = single_ref(flds[6]).expect("pds");
    let rep_id = refs_in(split_step_args(&ents[&pds_id].1)[2])[0];
    let solid_id = refs_in(split_step_args(&ents[&rep_id].1)[3])[0];
    let depth: f64 = split_step_args(&ents[&solid_id].1)[3].parse().expect("depth");
    assert!((depth - 1.15).abs() < 0.01, "expected PosY flight extrusion depth 1.15m, got {depth}");

    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_StairCommon'")).count(), 1);
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCPROPERTYSET" && r.contains("'Pset_StairFlightCommon'")).count(), 1);
    assert_eq!(ents.values().filter(|(t, r)| t == "IFCELEMENTQUANTITY" && r.contains("'Qto_StairFlightBaseQuantities'")).count(), 1);

    let val = mcp_ok(addr, &tok, "revcraft_validate_ifc4", json!({})).await;
    assert_eq!(val["valid"], json!(true), "validation failed: {val}");
    assert_eq!(val["error_count"], json!(0), "errors: {val}");
    assert_eq!(val["warning_count"], json!(0), "warnings: {val}");
}
