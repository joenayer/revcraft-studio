//! Phase 125 TDD: True 3D CSG Boolean Void Cutting (BSP B-rep Subtraction, T-Junction Resolution,
//! 2-Manifold Watertight Verification, Euler/Genus Diagnostics, Live 3D Scene Mesh Streaming,
//! 1-Step Undo/Redo, Workset 409, Parametric Family CSG Inspect, MCP Tools 376-378 & Strict-CSP UI).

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

async fn spawn_studio() -> (SocketAddr, String, String, String, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let store = SqliteWorkshareStore::open(dir.path().join("phase125.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase125-csg-boolean-void-cutting-secret").expect("auth");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
    let editor = auth.issue_jwt("alice-editor", 3600, now, None).expect("editor jwt");
    let other_editor = auth.issue_jwt("carol-editor", 3600, now, None).expect("other editor jwt");
    let viewer = auth.issue_jwt("bob-viewer", 3600, now, None).expect("viewer jwt");

    let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).expect("state");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
        .expect("editor role");
    state
        .workshare
        .store
        .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "carol-editor", Role::Editor, now)
        .expect("other editor role");
    state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "bob-viewer", Role::Viewer, now).expect("viewer role");

    let app = build_studio_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, editor, other_editor, viewer, dir)
}

async fn send_raw(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let b = Request::builder().method(method).uri(path).header("host", addr.to_string()).header("authorization", format!("Bearer {token}"));
    let req = if let Some(v) = body {
        b.header("content-type", "application/json").body(Body::from(v.to_string())).expect("req")
    } else {
        b.body(Body::empty()).expect("req")
    };
    let resp = sender.send_request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes().to_vec();
    (status, bytes)
}

async fn send_json(addr: SocketAddr, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (st, bytes) = send_raw(addr, method, path, token, body).await;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }));
    (st, val)
}

async fn mcp_call(addr: SocketAddr, token: &str, id: u64, method: &str, params: Value) -> (StatusCode, Value) {
    send_json(
        addr,
        Method::POST,
        "/api/studio/mcp",
        token,
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })),
    )
    .await
}

#[tokio::test]
async fn phase125_csg_void_cut_hosted_openings_box_cylinder_manifold_and_scene_mesh() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // Fetch a Wall from showcase scene
    let (st_sc, sc) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    assert_eq!(st_sc, StatusCode::OK);
    let wall = sc["elements"].as_array().unwrap().iter().find(|e| e["category"].as_str() == Some("Wall")).expect("showcase wall").clone();
    let wall_id = wall["id"].as_u64().unwrap() as u32;
    let bmin = wall["bbox_min_m"].as_array().unwrap();
    let bmax = wall["bbox_max_m"].as_array().unwrap();
    let cx = (bmin[0].as_f64().unwrap() + bmax[0].as_f64().unwrap()) * 0.5;
    let cy = (bmin[1].as_f64().unwrap() + bmax[1].as_f64().unwrap()) * 0.5;
    let cz = (bmin[2].as_f64().unwrap() + bmax[2].as_f64().unwrap()) * 0.5;
    let dx = (bmax[0].as_f64().unwrap() - bmin[0].as_f64().unwrap()).abs();
    let dy = (bmax[1].as_f64().unwrap() - bmin[1].as_f64().unwrap()).abs();
    let dz = (bmax[2].as_f64().unwrap() - bmin[2].as_f64().unwrap()).abs();
    let wall_gross = dx * dy * dz;
    // Cut a through-window centered in the wall (smaller along major axis & Z, oversized along thickness)
    let (vw, vd) = if dx >= dy { (dx * 0.3, dy + 0.4) } else { (dx + 0.4, dy * 0.3) };
    let vh = dz * 0.4;
    let expected_cut = (vw.min(dx)) * (vd.min(dy)) * vh;

    // 1. Through-window box void cut -> watertight 2-manifold, genus == 1, exact volume subtraction
    let (st_cut, cut_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{
                "kind": "box",
                "center_m": [cx, cy, cz],
                "size_m": [vw, vd, vh]
            }]
        })),
    )
    .await;
    assert_eq!(st_cut, StatusCode::OK, "through-box CSG void cut failed: {cut_res}");
    assert_eq!(cut_res["manifold"]["watertight"].as_bool(), Some(true), "through-box cut must be watertight: {cut_res}");
    assert_eq!(cut_res["manifold"]["boundary_edges"].as_u64(), Some(0));
    assert_eq!(cut_res["manifold"]["non_manifold_edges"].as_u64(), Some(0));
    assert_eq!(cut_res["manifold"]["genus"].as_i64(), Some(1), "single through-hole must have genus 1");
    assert_eq!(cut_res["manifold"]["euler_characteristic"].as_i64(), Some(0));
    let net_vol = cut_res["manifold"]["net_volume_m3"].as_f64().unwrap();
    let expected_net = wall_gross - expected_cut;
    assert!(
        (net_vol - expected_net).abs() < 1e-2,
        "net_volume_m3 mismatch: got {net_vol}, expected {expected_net} (gross={wall_gross}, cut={expected_cut})"
    );
    assert!(cut_res["manifold"]["triangle_count"].as_u64().unwrap() > 12, "cut wall must have > 12 triangles");

    // Live /api/studio/scene must now stream the real CSG mesh_triangles_m to the 3D viewport!
    let (_, sc_after) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let wall_after =
        sc_after["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).expect("wall in scene");
    let mesh_tris = wall_after["mesh_triangles_m"].as_array().expect("mesh_triangles_m must be present in scene");
    assert_eq!(mesh_tris.len(), cut_res["manifold"]["triangle_count"].as_u64().unwrap() as usize);

    // 2. Cylindrical pipe penetration through the wall -> watertight 2-manifold, genus == 1
    let cyl_axis = if dx >= dy { "y" } else { "x" };
    let cyl_len = if dx >= dy { dy + 0.4 } else { dx + 0.4 };
    let (st_cyl, cyl_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{
                "kind": "cylinder",
                "center_m": [cx, cy, cz],
                "radius_m": 0.25,
                "length_m": cyl_len,
                "axis": cyl_axis,
                "segments": 16
            }]
        })),
    )
    .await;
    assert_eq!(st_cyl, StatusCode::OK, "cylindrical CSG void cut failed: {cyl_res}");
    assert_eq!(cyl_res["manifold"]["watertight"].as_bool(), Some(true), "cylindrical cut must be watertight: {cyl_res}");
    assert_eq!(cyl_res["manifold"]["boundary_edges"].as_u64(), Some(0));
    assert_eq!(cyl_res["manifold"]["non_manifold_edges"].as_u64(), Some(0));
    assert_eq!(cyl_res["manifold"]["genus"].as_i64(), Some(1));
    assert!(cyl_res["manifold"]["void_cut_volume_m3"].as_f64().unwrap() > 0.01);

    // 3. Fail-closed guards: engulfing void -> 422, >16 voids -> 400, bad segments -> 400, unknown field -> 400, missing element -> 404
    let (st_engulf, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{
                "kind": "box",
                "center_m": [cx, cy, cz],
                "size_m": [dx + 2.0, dy + 2.0, dz + 2.0]
            }]
        })),
    )
    .await;
    assert_eq!(st_engulf, StatusCode::UNPROCESSABLE_ENTITY, "engulfing void leaving zero volume must fail closed with 422");

    let too_many: Vec<Value> =
        (0..17).map(|i| json!({ "kind": "box", "center_m": [cx + (i as f64) * 0.01, cy, cz], "size_m": [0.1, 0.5, 0.1] })).collect();
    let (st_dos, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({ "target_element_id": wall_id, "voids": too_many })),
    )
    .await;
    assert_eq!(st_dos, StatusCode::BAD_REQUEST, ">16 voids must return 400");

    let (st_seg, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{ "kind": "cylinder", "center_m": [cx, cy, cz], "radius_m": 0.2, "length_m": 1.0, "segments": 64 }]
        })),
    )
    .await;
    assert_eq!(st_seg, StatusCode::BAD_REQUEST, "segments > 32 must return 400");

    let (st_404, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": 999_999,
            "voids": [{ "kind": "box", "center_m": [0.0, 0.0, 1.0], "size_m": [0.5, 0.5, 0.5] }]
        })),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn phase125_csg_undo_redo_reset_rbac_and_workset_409() {
    let (addr, editor, other_editor, viewer, _dir) = spawn_studio().await;

    let (_, sc) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let wall = sc["elements"].as_array().unwrap().iter().find(|e| e["category"].as_str() == Some("Wall")).unwrap().clone();
    let wall_id = wall["id"].as_u64().unwrap() as u32;
    let bmin = wall["bbox_min_m"].as_array().unwrap();
    let bmax = wall["bbox_max_m"].as_array().unwrap();
    let cx = (bmin[0].as_f64().unwrap() + bmax[0].as_f64().unwrap()) * 0.5;
    let cy = (bmin[1].as_f64().unwrap() + bmax[1].as_f64().unwrap()) * 0.5;
    let cz = (bmin[2].as_f64().unwrap() + bmax[2].as_f64().unwrap()) * 0.5;

    // Viewer blocked on cut & reset -> 403
    let (st_vcut, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &viewer,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{ "kind": "box", "center_m": [cx, cy, cz], "size_m": [0.6, 0.6, 0.6] }]
        })),
    )
    .await;
    assert_eq!(st_vcut, StatusCode::FORBIDDEN);

    let (st_vrst, _) =
        send_json(addr, Method::POST, "/api/studio/geometry/csg/void-reset", &viewer, Some(json!({ "target_element_id": wall_id }))).await;
    assert_eq!(st_vrst, StatusCode::FORBIDDEN);

    // Cut -> Undo -> Redo -> Reset -> Undo
    let (st_cut, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{ "kind": "box", "center_m": [cx, cy, cz], "size_m": [0.6, 0.6, 0.6] }]
        })),
    )
    .await;
    assert_eq!(st_cut, StatusCode::OK);

    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, sc_u) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_u = sc_u["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_u["mesh_triangles_m"].is_null(), "undo must clear CSG void mesh");

    let (st_r, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, sc_r) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_r = sc_r["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_r["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12), "redo must restore CSG void mesh");

    let (st_rst, rst_res) =
        send_json(addr, Method::POST, "/api/studio/geometry/csg/void-reset", &editor, Some(json!({ "target_element_id": wall_id }))).await;
    assert_eq!(st_rst, StatusCode::OK, "void-reset failed: {rst_res}");
    assert_eq!(rst_res["did_reset"].as_bool(), Some(true));

    // Workset lease conflict: carol borrows Architecture -> alice gets 409
    let (st_lease, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &other_editor,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_lease, StatusCode::OK);

    let (st_409, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{ "kind": "box", "center_m": [cx, cy, cz], "size_m": [0.6, 0.6, 0.6] }]
        })),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT, "workset lock by another editor must return 409");
}

#[tokio::test]
async fn phase125_csg_inspect_family_brep_mcp_376_378_readonly_and_csp_ui() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // 1. Ad-hoc dry-run CSG inspect: blind recess (genus 0) + dual through-holes (genus 2)
    let (st_blind, blind_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/inspect",
        &viewer,
        Some(json!({
            "solid_box_m": { "min_m": [0.0, 0.0, 0.0], "max_m": [6.0, 0.3, 3.0] },
            "voids": [{ "kind": "box", "center_m": [3.0, 0.05, 1.5], "size_m": [2.0, 0.2, 1.2] }]
        })),
    )
    .await;
    assert_eq!(st_blind, StatusCode::OK, "blind recess inspect failed: {blind_res}");
    assert_eq!(blind_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(blind_res["manifold"]["genus"].as_i64(), Some(0), "blind pocket must have genus 0");
    assert_eq!(blind_res["manifold"]["euler_characteristic"].as_i64(), Some(2));
    // Solid = 5.40 m3, pocket inside [0..0.15] in Y = 2.0 * 0.15 * 1.2 = 0.36 m3 -> net = 5.04 m3
    assert!((blind_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 5.04).abs() < 1e-2);

    let (st_dual, dual_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/inspect",
        &viewer,
        Some(json!({
            "solid_box_m": { "min_m": [0.0, 0.0, 0.0], "max_m": [6.0, 0.3, 3.0] },
            "voids": [
                { "kind": "box", "center_m": [1.5, 0.15, 1.5], "size_m": [1.0, 0.6, 1.0] },
                { "kind": "box", "center_m": [4.5, 0.15, 1.5], "size_m": [1.0, 0.6, 1.0] }
            ]
        })),
    )
    .await;
    assert_eq!(st_dual, StatusCode::OK, "dual through-hole inspect failed: {dual_res}");
    assert_eq!(dual_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(dual_res["manifold"]["genus"].as_i64(), Some(2), "two disjoint through-holes must have genus 2");
    assert_eq!(dual_res["manifold"]["euler_characteristic"].as_i64(), Some(-2));
    // Solid = 5.40 - 2 * (1.0 * 0.3 * 1.0) = 4.80 m3
    assert!((dual_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 4.80).abs() < 1e-2);

    // 2. Author a Phase 123 Parametric Family with Solid + Void and inspect its true CSG mesh
    let (st_fam, fam_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/families/parametric",
        &editor,
        Some(json!({
            "name": "CSG Glazed Frame",
            "category": "Window",
            "parameters": { "Width": 1.6, "Depth": 0.2, "Height": 1.4, "Frame": 0.1 },
            "formulas": [
                { "parameter_name": "ClearW", "expression": "Width - 2 * Frame", "unit_label": "m" },
                { "parameter_name": "ClearH", "expression": "Height - 2 * Frame", "unit_label": "m" }
            ],
            "forms": [
                { "id": "outer", "kind": "extrusion", "is_void": false, "width_param": "Width", "depth_param": "Depth", "height_param": "Height", "origin_m": [0.0, 0.0, 0.0] },
                { "id": "opening", "kind": "extrusion", "is_void": true, "width_param": "ClearW", "depth_param": "Depth", "height_param": "ClearH", "origin_m": [0.1, 0.0, 0.1] }
            ]
        })),
    )
    .await;
    assert_eq!(st_fam, StatusCode::OK, "author family failed: {fam_res}");
    let fam_id = fam_res["id"].as_u64().unwrap() as u32;

    let (st_fi, fi_res) =
        send_json(addr, Method::POST, "/api/studio/geometry/csg/inspect", &viewer, Some(json!({ "family_id": fam_id }))).await;
    assert_eq!(st_fi, StatusCode::OK, "family CSG inspect failed: {fi_res}");
    assert_eq!(fi_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(fi_res["manifold"]["genus"].as_i64(), Some(1), "family window frame must have genus 1");
    // Outer = 1.6 * 0.2 * 1.4 = 0.448; Void = 1.4 * 0.2 * 1.2 = 0.336 -> net = 0.112 m3
    assert!((fi_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 0.112).abs() < 1e-2);

    // 3. MCP tools/list == 378 and tools 376-378 dispatch cleanly
    let (st_list, list_res) = mcp_call(addr, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 378, "expected 378 MCP tools after Phase 125 (375 -> 378)");
    for name in ["revcraft_csg_void_cut", "revcraft_csg_void_reset", "revcraft_csg_mesh_inspect"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)), "missing MCP tool {name}");
    }

    let (st_m3, m3) = mcp_call(
        addr,
        &viewer,
        2,
        "tools/call",
        json!({
            "name": "revcraft_csg_mesh_inspect",
            "arguments": {
                "solid_box_m": { "min_m": [0.0, 0.0, 0.0], "max_m": [2.0, 0.2, 2.0] },
                "voids": [{ "kind": "box", "center_m": [1.0, 0.1, 1.0], "size_m": [0.8, 0.5, 0.8] }]
            }
        }),
    )
    .await;
    assert_eq!(st_m3, StatusCode::OK);
    assert_eq!(m3["result"]["isError"].as_bool(), Some(false), "MCP inspect error: {m3}");

    // 4. --read-only MCP blocks revcraft_csg_void_cut and revcraft_csg_void_reset, allows revcraft_csg_mesh_inspect
    {
        let dir2 = TempDir::new().expect("tempdir2");
        let store2 = SqliteWorkshareStore::open(dir2.path().join("ro.db")).expect("store2");
        let blobs2 = SnapshotBlobStore::open(dir2.path().join("blobs2")).expect("blobs2");
        let auth2 = AuthConfig::new(b"phase125-readonly-mcp-test-secret-0123").expect("auth2");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
        let state2 = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store2, auth2, blobs2).expect("state2");
        state2
            .workshare
            .store
            .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
            .expect("ro role");
        for (tool_name, args) in [
            (
                "revcraft_csg_void_cut",
                json!({ "target_element_id": 1001, "voids": [{ "kind": "box", "center_m": [1.0, 0.1, 1.0], "size_m": [0.5, 0.5, 0.5] }] }),
            ),
            ("revcraft_csg_void_reset", json!({ "target_element_id": 1001 })),
        ] {
            let ro_req = json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            });
            let ro_resp =
                revcraft_studio_ui::handle_mcp_jsonrpc(&state2, "alice-editor", Role::Editor, true, ro_req).await.expect("ro resp");
            let raw = ro_resp.to_string();
            assert!(raw.contains("READ_ONLY_BLOCKED"), "expected READ_ONLY_BLOCKED for {tool_name}, got {raw}");
        }
    }

    // 5. Strict-CSP HTML/JS guardrails for Phase 125 CSG Void Cutting UI
    let (_, html_bytes) = send_raw(addr, Method::GET, "/", &viewer, None).await;
    let html = String::from_utf8_lossy(&html_bytes);
    assert!(html.contains(".p125-err"), "studio_app.html must define visible .p125-err class");
    let (_, js_bytes) = send_raw(addr, Method::GET, "/app.js", &viewer, None).await;
    let js = String::from_utf8_lossy(&js_bytes);
    assert!(js.contains("p125-csg-card"), "studio_app.js must render #p125-csg-card");
    assert!(js.contains("/api/studio/geometry/csg/void-cut"));
    assert!(js.contains("/api/studio/geometry/csg/void-reset"));
    assert!(js.contains("/api/studio/geometry/csg/inspect"));
    assert!(js.contains("data.did_reset"), "studio_app.js must check data.did_reset on Reset Solid");
    assert!(js.contains("length_m:"), "studio_app.js must send length_m on cylinder void");
    assert!(js.contains("element_id:"), "studio_app.js must send element_id on inspect");
    assert!(js.contains("yaw_deg:"), "studio_app.js must include yaw_deg on box void");
}

#[tokio::test]
async fn phase125_round2_regressions_prism_rotated_hosted_stale_invalidation_multi_solid_and_mcp_writes() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // 1. Unknown field rejection (deny_unknown_fields -> 400)
    let (st_unk, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": 1001,
            "voids": [{ "kind": "box", "id": "bad", "center_m": [1.0, 0.1, 1.0], "size_m": [0.5, 0.5, 0.5] }]
        })),
    )
    .await;
    assert_eq!(st_unk, StatusCode::BAD_REQUEST, "unknown field 'id' on void spec must return 400");

    // 2. Prism void cut + non-convex prism rejection
    let (st_prism, prism_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/inspect",
        &viewer,
        Some(json!({
            "solid_box_m": { "min_m": [0.0, 0.0, 0.0], "max_m": [4.0, 4.0, 0.4] },
            "voids": [{
                "kind": "prism",
                "profile_xy_m": [[1.0, 1.0], [3.0, 1.0], [2.0, 2.5]],
                "z_min_m": -0.1,
                "z_max_m": 0.5
            }]
        })),
    )
    .await;
    assert_eq!(st_prism, StatusCode::OK, "convex triangular prism void failed: {prism_res}");
    assert_eq!(prism_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(prism_res["manifold"]["genus"].as_i64(), Some(1));
    // Solid = 4*4*0.4 = 6.4; triangle area = 0.5 * 2.0 * 1.5 = 1.5, vol = 1.5 * 0.4 = 0.6 -> net = 5.8
    assert!((prism_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 5.8).abs() < 1e-2);

    let (st_concave, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/inspect",
        &viewer,
        Some(json!({
            "solid_box_m": { "min_m": [0.0, 0.0, 0.0], "max_m": [4.0, 4.0, 0.4] },
            "voids": [{
                "kind": "prism",
                "profile_xy_m": [[0.5, 0.5], [3.5, 0.5], [2.0, 1.5], [3.5, 3.5], [0.5, 3.5]],
                "z_min_m": -0.1,
                "z_max_m": 0.5
            }]
        })),
    )
    .await;
    assert_eq!(st_concave, StatusCode::BAD_REQUEST, "non-convex prism must be rejected with 400");

    // 3. Multi-solid parametric family CSG union (two overlapping extrusions + 1 through void)
    let (st_mf, mf_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/families/parametric",
        &editor,
        Some(json!({
            "name": "L-Shape Multi-Solid CSG",
            "category": "Window",
            "parameters": { "W1": 2.0, "D1": 0.5, "H": 1.0, "W2": 0.5, "D2": 2.0, "VW": 0.4, "VD": 0.8, "VH": 0.4 },
            "forms": [
                { "id": "leg_x", "kind": "extrusion", "is_void": false, "width_param": "W1", "depth_param": "D1", "height_param": "H", "origin_m": [0.0, 0.0, 0.0] },
                { "id": "leg_y", "kind": "extrusion", "is_void": false, "width_param": "W2", "depth_param": "D2", "height_param": "H", "origin_m": [0.0, 0.0, 0.0] },
                { "id": "hole", "kind": "extrusion", "is_void": true, "width_param": "VW", "depth_param": "VD", "height_param": "VH", "origin_m": [1.0, -0.15, 0.3] }
            ]
        })),
    )
    .await;
    assert_eq!(st_mf, StatusCode::OK, "multi-solid family failed: {mf_res}");
    let mf_id = mf_res["id"].as_u64().unwrap() as u32;
    let (st_mfi, mfi_res) =
        send_json(addr, Method::POST, "/api/studio/geometry/csg/inspect", &viewer, Some(json!({ "family_id": mf_id }))).await;
    assert_eq!(st_mfi, StatusCode::OK, "multi-solid family CSG inspect failed: {mfi_res}");
    assert_eq!(mfi_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(mfi_res["manifold"]["genus"].as_i64(), Some(1));
    // Union of 2.0x0.5x1.0 (1.0) and 0.5x2.0x1.0 (1.0) overlapping by 0.5x0.5x1.0 (0.25) = 1.75 m3
    // Minus through-hole 0.4x0.5x0.4 = 0.08 m3 -> net = 1.67 m3
    assert!(
        (mfi_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 1.67).abs() < 2e-2,
        "multi-solid CSG union net volume mismatch: {mfi_res}"
    );

    // 4. Live MCP tools/call for revcraft_csg_void_cut & revcraft_csg_void_reset + Reset->Undo round-trip
    let (_, sc) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let wall = sc["elements"].as_array().unwrap().iter().find(|e| e["category"].as_str() == Some("Wall")).unwrap().clone();
    let wall_id = wall["id"].as_u64().unwrap() as u32;
    let bmin = wall["bbox_min_m"].as_array().unwrap();
    let bmax = wall["bbox_max_m"].as_array().unwrap();
    let cx = (bmin[0].as_f64().unwrap() + bmax[0].as_f64().unwrap()) * 0.5;
    let cy = (bmin[1].as_f64().unwrap() + bmax[1].as_f64().unwrap()) * 0.5;
    let cz = (bmin[2].as_f64().unwrap() + bmax[2].as_f64().unwrap()) * 0.5;

    let (st_mc, mc_res) = mcp_call(
        addr,
        &editor,
        10,
        "tools/call",
        json!({
            "name": "revcraft_csg_void_cut",
            "arguments": {
                "target_element_id": wall_id,
                "voids": [{ "kind": "box", "center_m": [cx, cy, cz], "size_m": [0.7, 0.7, 0.7], "yaw_deg": 0.0 }]
            }
        }),
    )
    .await;
    assert_eq!(st_mc, StatusCode::OK);
    assert_eq!(mc_res["result"]["isError"].as_bool(), Some(false), "MCP void_cut failed: {mc_res}");

    let (st_mr, mr_res) = mcp_call(
        addr,
        &editor,
        11,
        "tools/call",
        json!({ "name": "revcraft_csg_void_reset", "arguments": { "target_element_id": wall_id } }),
    )
    .await;
    assert_eq!(st_mr, StatusCode::OK);
    assert_eq!(mr_res["result"]["isError"].as_bool(), Some(false), "MCP void_reset failed: {mr_res}");

    // Undo the reset -> CSG mesh must come back in scene!
    let (st_ur, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_ur, StatusCode::OK);
    let (_, sc_ur) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_ur = sc_ur["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_ur["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12), "undoing reset must restore CSG mesh");

    // 5. Stale CSG mesh invalidation on element move (PATCH /api/studio/elements/{id})
    let (st_mv, mv_res) =
        send_json(addr, Method::PATCH, &format!("/api/studio/elements/{wall_id}"), &editor, Some(json!({ "x_m": cx + 2.0 }))).await;
    assert_eq!(st_mv, StatusCode::OK, "move wall failed: {mv_res}");
    let (_, sc_mv) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_mv = sc_mv["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_mv["mesh_triangles_m"].is_null(), "moving element must invalidate stale CSG mesh in scene");

    // Undo move -> element returns to original bbox, CSG mesh matches source again!
    let (st_umv, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_umv, StatusCode::OK);
    let (_, sc_umv) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_umv = sc_umv["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_umv["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12), "undoing move must restore matching CSG mesh");

    // 6. Delete element + Undo restore must preserve CSG mesh cleanly (no orphan leak)
    let (st_del, _) = send_json(addr, Method::DELETE, &format!("/api/studio/elements/{wall_id}"), &editor, None).await;
    assert_eq!(st_del, StatusCode::OK);
    let (st_udel, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_udel, StatusCode::OK);
    let (_, sc_udel) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_udel = sc_udel["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_udel["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12), "undoing delete must restore CSG mesh");

    // 7. Rotated wall + hosted opening use_hosted_openings=true
    let (st_rw, rw_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Wall",
            "x_m": 20.0,
            "y_m": 20.0,
            "z_m": 0.0,
            "length_x_m": 6.0,
            "width_y_m": 0.3,
            "height_z_m": 3.0,
            "yaw_deg": 35.0
        })),
    )
    .await;
    assert!(st_rw == StatusCode::CREATED || st_rw == StatusCode::OK, "create rotated wall failed: {rw_res}");
    let rw_id = rw_res["id"].as_u64().or_else(|| rw_res["element"]["id"].as_u64()).unwrap() as u32;
    let (st_open, open_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/openings",
        &editor,
        Some(json!({
            "host_wall_id": rw_id,
            "category": "Window",
            "width_m": 1.2,
            "height_m": 1.0,
            "sill_height_m": 1.0,
            "offset_along_wall_m": 2.4
        })),
    )
    .await;
    assert!(st_open == StatusCode::CREATED || st_open == StatusCode::OK, "create hosted opening on rotated wall failed: {open_res}");

    let (st_hcut, hcut_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": rw_id,
            "use_hosted_openings": true,
            "voids": []
        })),
    )
    .await;
    assert_eq!(st_hcut, StatusCode::OK, "hosted opening CSG cut on rotated wall failed: {hcut_res}");
    assert_eq!(hcut_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(hcut_res["manifold"]["genus"].as_i64(), Some(1), "hosted opening on rotated wall must cut clean through-hole (genus 1)");
    assert!(hcut_res["manifold"]["void_cut_volume_m3"].as_f64().unwrap() > 0.30);
}
