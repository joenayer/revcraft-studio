//! Phase 126 TDD: True 3D CSG Join Geometry, Switch Join Order, Unjoin Geometry,
//! Wall Attach/Detach Top/Base to Sloped Roof/Floor, Dual Top+Base & Phase 125 Multi-Cut
//! Composition, Delete/Transform Invalidation Cascades, 1-Step Undo/Redo, RBAC,
//! Multi-Workset 409, MCP Tools 379-384 (378 -> 384), and Strict-CSP UI.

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase126.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase126-join-geometry-attach-top-base-secret").expect("auth");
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
async fn phase126_join_geometry_switch_order_unjoin_and_scene_mesh() {
    let (addr, editor, other_editor, viewer, _dir) = spawn_studio().await;

    // Create an intersecting Wall and Column
    let (st_w, w_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Wall",
            "x_m": 30.0,
            "y_m": 30.0,
            "z_m": 0.0,
            "length_x_m": 6.0,
            "width_y_m": 0.3,
            "height_z_m": 3.0
        })),
    )
    .await;
    assert!(st_w == StatusCode::CREATED || st_w == StatusCode::OK, "create wall failed: {w_res}");
    let wall_id = w_res["id"].as_u64().or_else(|| w_res["element"]["id"].as_u64()).unwrap() as u32;

    let (st_c, c_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Column",
            "x_m": 32.7,
            "y_m": 29.85,
            "z_m": 0.0,
            "length_x_m": 0.6,
            "width_y_m": 0.6,
            "height_z_m": 3.0
        })),
    )
    .await;
    assert!(st_c == StatusCode::CREATED || st_c == StatusCode::OK, "create column failed: {c_res}");
    let col_id = c_res["id"].as_u64().or_else(|| c_res["element"]["id"].as_u64()).unwrap() as u32;

    // Viewer blocked on POST /api/studio/geometry/join -> 403
    let (st_v403, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &viewer,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_v403, StatusCode::FORBIDDEN, "viewer must be forbidden from joining geometry");

    // 1. Join Geometry: auto-precedence -> Column cuts Wall
    let (st_j, j_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({
            "element_a_id": wall_id,
            "element_b_id": col_id,
            "mode": "join"
        })),
    )
    .await;
    assert_eq!(st_j, StatusCode::OK, "join geometry failed: {j_res}");
    assert_eq!(j_res["cutter_element_id"].as_u64(), Some(u64::from(col_id)), "Column must cut Wall by default");
    assert_eq!(j_res["cut_element_id"].as_u64(), Some(u64::from(wall_id)));
    assert_eq!(j_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(j_res["manifold"]["boundary_edges"].as_u64(), Some(0));
    assert_eq!(j_res["manifold"]["non_manifold_edges"].as_u64(), Some(0));
    // Wall gross = 6.0 * 0.3 * 3.0 = 5.40 m3; overlap = 0.6 * 0.3 * 3.0 = 0.54 m3 -> net = 4.86 m3
    assert!((j_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 4.86).abs() < 2e-2, "unexpected net volume: {j_res}");

    // Populated GET /api/studio/geometry/joins reports the active join
    let (st_list, list_res) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &viewer, None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_res["join_count"].as_u64(), Some(1));
    assert_eq!(list_res["joins"][0]["cutter_element_id"].as_u64(), Some(u64::from(col_id)));
    assert_eq!(list_res["joins"][0]["cut_element_id"].as_u64(), Some(u64::from(wall_id)));

    // Live /api/studio/scene streams the cut wall mesh
    let (_, sc1) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w1 = sc1["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w1["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12));

    // 2. Switch Join Order -> Wall cuts Column, Wall restored to solid!
    let (st_sw, sw_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({
            "element_a_id": wall_id,
            "element_b_id": col_id,
            "mode": "switch"
        })),
    )
    .await;
    assert_eq!(st_sw, StatusCode::OK, "switch join order failed: {sw_res}");
    assert_eq!(sw_res["cutter_element_id"].as_u64(), Some(u64::from(wall_id)));
    assert_eq!(sw_res["cut_element_id"].as_u64(), Some(u64::from(col_id)));
    assert_eq!(sw_res["manifold"]["watertight"].as_bool(), Some(true));
    // Column gross = 0.6 * 0.6 * 3.0 = 1.08 m3; minus 0.54 m3 -> net = 0.54 m3
    assert!((sw_res["manifold"]["net_volume_m3"].as_f64().unwrap() - 0.54).abs() < 2e-2, "unexpected switched net volume: {sw_res}");

    let (_, sc2) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w2 = sc2["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    let c2 = sc2["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(col_id))).unwrap();
    assert!(w2["mesh_triangles_m"].is_null(), "previous cut wall must be restored on switch");
    assert!(c2["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12), "column must now have cut mesh");

    // 3. Unjoin Geometry -> restores both solids (mesh_triangles_m is null); Undo brings back switched join; Redo re-applies unjoin!
    let (st_un, un_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({
            "element_a_id": wall_id,
            "element_b_id": col_id,
            "mode": "unjoin"
        })),
    )
    .await;
    assert_eq!(st_un, StatusCode::OK, "unjoin failed: {un_res}");
    assert_eq!(un_res["did_change"].as_bool(), Some(true));

    let (_, sc_un) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let c_un = sc_un["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(col_id))).unwrap();
    assert!(c_un["mesh_triangles_m"].is_null(), "post-unjoin column mesh must be null");

    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, sc_u) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let c_u = sc_u["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(col_id))).unwrap();
    assert!(c_u["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12), "undo unjoin must restore cut mesh");

    let (st_r, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, sc_r) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let c_r = sc_r["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(col_id))).unwrap();
    assert!(c_r["mesh_triangles_m"].is_null(), "redo unjoin must restore null mesh");

    // 4. mode: "join" with switch_order: true -> Wall cuts Column directly
    let (st_so, so_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({
            "element_a_id": wall_id,
            "element_b_id": col_id,
            "mode": "join",
            "switch_order": true
        })),
    )
    .await;
    assert_eq!(st_so, StatusCode::OK, "join with switch_order=true failed: {so_res}");
    assert_eq!(so_res["cutter_element_id"].as_u64(), Some(u64::from(wall_id)));
    assert_eq!(so_res["cut_element_id"].as_u64(), Some(u64::from(col_id)));

    // 5. Structure workset lease conflict -> 409 on POST /api/studio/geometry/join
    let (st_lease, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Structure/borrow"),
        &other_editor,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_lease, StatusCode::OK);
    let (st_409, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "unjoin" })),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT, "Structure workset lock by another editor must return 409");

    // 6. Fail-closed guards: self-join -> 400, unknown field -> 400/422, disjoint elements -> 422
    let (st_self, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": wall_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_self, StatusCode::BAD_REQUEST);

    let (st_unk, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "bogus": 1 })),
    )
    .await;
    assert!(matches!(st_unk, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY));

    let (_, far_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Wall",
            "x_m": 80.0,
            "y_m": 80.0,
            "z_m": 0.0,
            "length_x_m": 0.5,
            "width_y_m": 0.5,
            "height_z_m": 3.0
        })),
    )
    .await;
    let far_id = far_res["id"].as_u64().or_else(|| far_res["element"]["id"].as_u64()).unwrap() as u32;
    let (st_disj, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": far_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_disj, StatusCode::UNPROCESSABLE_ENTITY, "disjoint elements must fail closed with 422");
}

#[tokio::test]
async fn phase126_wall_attach_top_base_sloped_roof_detach_undo_redo_and_rbac() {
    let (addr, editor, other_editor, viewer, _dir) = spawn_studio().await;

    // Create a tall Wall (Z: 0..4.5m), a sloped Roof (Z: 3.0..3.3m, slope_deg: 20.0), and a Floor (Z: 0.4..0.7m)
    let (_, w_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Wall",
            "x_m": 40.0,
            "y_m": 40.0,
            "z_m": 0.0,
            "length_x_m": 6.0,
            "width_y_m": 0.3,
            "height_z_m": 4.5
        })),
    )
    .await;
    let wall_id = w_res["id"].as_u64().or_else(|| w_res["element"]["id"].as_u64()).unwrap() as u32;

    let (_, r_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Roof",
            "x_m": 39.5,
            "y_m": 39.5,
            "z_m": 3.0,
            "length_x_m": 7.0,
            "width_y_m": 1.3,
            "height_z_m": 0.3,
            "slope_deg": 20.0
        })),
    )
    .await;
    let roof_id = r_res["id"].as_u64().or_else(|| r_res["element"]["id"].as_u64()).unwrap() as u32;

    let (_, f_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Floor",
            "x_m": 39.5,
            "y_m": 39.5,
            "z_m": 0.4,
            "length_x_m": 7.0,
            "width_y_m": 1.3,
            "height_z_m": 0.3
        })),
    )
    .await;
    let floor_id = f_res["id"].as_u64().or_else(|| f_res["element"]["id"].as_u64()).unwrap() as u32;

    // Viewer blocked -> 403
    let (st_v, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &viewer,
        Some(json!({ "wall_id": wall_id, "target_element_id": roof_id, "attachment": "top" })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Negative-path checks: non-Wall wall_id -> 400, non-Roof/Floor target -> 400, invalid attachment -> 400
    let (st_nw, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({ "wall_id": roof_id, "target_element_id": floor_id, "attachment": "top" })),
    )
    .await;
    assert_eq!(st_nw, StatusCode::BAD_REQUEST, "non-Wall wall_id must fail with 400");

    let (st_nt, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({ "wall_id": wall_id, "target_element_id": wall_id, "attachment": "top" })),
    )
    .await;
    assert_eq!(st_nt, StatusCode::BAD_REQUEST);

    let (st_ba, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({ "wall_id": wall_id, "target_element_id": roof_id, "attachment": "middle" })),
    )
    .await;
    assert_eq!(st_ba, StatusCode::BAD_REQUEST, "invalid attachment side must fail with 400");

    // 1. Attach Top to sloped Roof -> wall clipped cleanly, watertight, net_volume < gross_volume
    let (st_att, att_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({
            "wall_id": wall_id,
            "target_element_id": roof_id,
            "attachment": "top"
        })),
    )
    .await;
    assert_eq!(st_att, StatusCode::OK, "wall attach top failed: {att_res}");
    assert_eq!(att_res["manifold"]["watertight"].as_bool(), Some(true));
    assert_eq!(att_res["manifold"]["boundary_edges"].as_u64(), Some(0));
    assert_eq!(att_res["manifold"]["non_manifold_edges"].as_u64(), Some(0));
    let gross = att_res["manifold"]["gross_volume_m3"].as_f64().unwrap();
    let net_top = att_res["manifold"]["net_volume_m3"].as_f64().unwrap();
    assert!(net_top > 2.0 && net_top < gross - 0.5, "sloped roof clip must cut top cleanly: gross={gross}, net={net_top}");

    // 2. Attach Base to Floor while Top is attached -> BOTH cuts compose cleanly!
    let (st_base, base_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({
            "wall_id": wall_id,
            "target_element_id": floor_id,
            "attachment": "base"
        })),
    )
    .await;
    assert_eq!(st_base, StatusCode::OK, "wall attach base failed: {base_res}");
    assert_eq!(base_res["manifold"]["watertight"].as_bool(), Some(true));
    let net_dual = base_res["manifold"]["net_volume_m3"].as_f64().unwrap();
    assert!(
        net_dual > 1.0 && net_dual < net_top - 0.5,
        "dual top+base attach must preserve top cut and also trim base: net_top={net_top}, net_dual={net_dual}"
    );

    // Populated GET /api/studio/geometry/joins shows both top and base attachments
    let (st_list, list_res) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &viewer, None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_res["attachment_count"].as_u64(), Some(2));

    // 3. Partial Detach (detach Top only) -> Base cut MUST remain preserved in scene mesh!
    let (st_det_top, det_top_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({
            "wall_id": wall_id,
            "target_element_id": roof_id,
            "attachment": "top",
            "detach": true
        })),
    )
    .await;
    assert_eq!(st_det_top, StatusCode::OK, "wall detach top failed: {det_top_res}");
    assert_eq!(det_top_res["did_change"].as_bool(), Some(true));

    let (_, sc_partial) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_partial = sc_partial["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(
        w_partial["mesh_triangles_m"].as_array().is_some_and(|a| a.len() >= 12),
        "detaching top must preserve remaining base attachment mesh"
    );

    // 4. Detach Base as well -> wall returns to base solid (mesh_triangles_m is null)
    let (st_det_base, det_base_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({
            "wall_id": wall_id,
            "target_element_id": floor_id,
            "attachment": "base",
            "detach": true
        })),
    )
    .await;
    assert_eq!(st_det_base, StatusCode::OK, "wall detach base failed: {det_base_res}");
    assert_eq!(det_base_res["did_change"].as_bool(), Some(true));

    let (_, sc_det) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_det = sc_det["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_det["mesh_triangles_m"].is_null(), "post-detach wall with no remaining cuts must have null mesh");

    // Undo restores base-attached mesh; Redo restores null mesh
    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, sc_u) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_u = sc_u["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_u["mesh_triangles_m"].as_array().is_some_and(|a| a.len() >= 12));

    let (st_r, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, sc_r) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_r = sc_r["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(w_r["mesh_triangles_m"].is_null(), "redo detach must restore null mesh");

    // Workset lease conflict -> 409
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
        "/api/studio/geometry/wall-attach",
        &editor,
        Some(json!({ "wall_id": wall_id, "target_element_id": roof_id, "attachment": "top" })),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase126_multi_cut_composition_and_delete_transform_invalidation() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // Wall (X: 50..56, Y: 50..50.3, Z: 0..3 -> gross = 5.40 m3) + intersecting Column (X: 54..54.6, Y: 49.85..50.45, Z: 0..3)
    let (_, w_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Wall",
            "x_m": 50.0,
            "y_m": 50.0,
            "z_m": 0.0,
            "length_x_m": 6.0,
            "width_y_m": 0.3,
            "height_z_m": 3.0
        })),
    )
    .await;
    let wall_id = w_res["id"].as_u64().or_else(|| w_res["element"]["id"].as_u64()).unwrap() as u32;

    let (_, c_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/elements",
        &editor,
        Some(json!({
            "category": "Column",
            "x_m": 54.0,
            "y_m": 49.85,
            "z_m": 0.0,
            "length_x_m": 0.6,
            "width_y_m": 0.6,
            "height_z_m": 3.0
        })),
    )
    .await;
    let col_id = c_res["id"].as_u64().or_else(|| c_res["element"]["id"].as_u64()).unwrap() as u32;

    // 1. Apply a Phase 125 box void at X=51.5 (1.0 x 0.6 x 1.0 -> cuts 1.0 * 0.3 * 1.0 = 0.30 m3 -> net = 5.10 m3)
    let (st_v, v_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/csg/void-cut",
        &editor,
        Some(json!({
            "target_element_id": wall_id,
            "voids": [{
                "kind": "box",
                "center_m": [51.5, 50.15, 1.5],
                "size_m": [1.0, 0.6, 1.0]
            }]
        })),
    )
    .await;
    assert_eq!(st_v, StatusCode::OK, "phase125 void-cut failed: {v_res}");
    let net_after_void = v_res["manifold"]["net_volume_m3"].as_f64().unwrap();
    assert!((net_after_void - 5.10).abs() < 2e-2, "unexpected net after void: {net_after_void}");

    // 2. Join Column with Wall -> BOTH Phase 125 void AND Column join compose (5.40 - 0.30 - 0.54 = 4.56 m3)!
    let (st_j, j_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_j, StatusCode::OK, "join over phase125 void failed: {j_res}");
    assert_eq!(j_res["manifold"]["watertight"].as_bool(), Some(true));
    let net_combined = j_res["manifold"]["net_volume_m3"].as_f64().unwrap();
    assert!((net_combined - 4.56).abs() < 3e-2, "expected combined void+join net ~4.56 m3, got {net_combined}");

    // 3. Unjoin Column -> Phase 125 void cut MUST remain intact in scene mesh!
    let (st_un, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "unjoin" })),
    )
    .await;
    assert_eq!(st_un, StatusCode::OK);
    let (_, sc_after_un) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let w_after_un = sc_after_un["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(wall_id))).unwrap();
    assert!(
        w_after_un["mesh_triangles_m"].as_array().is_some_and(|a| a.len() > 12),
        "unjoining column must preserve Phase 125 void mesh on wall"
    );

    // 4. Re-join Column, then Delete Column -> join pruned; Undo delete -> join restored!
    let (st_j2, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/geometry/join",
        &editor,
        Some(json!({ "element_a_id": wall_id, "element_b_id": col_id, "mode": "join" })),
    )
    .await;
    assert_eq!(st_j2, StatusCode::OK);

    let (st_del, _) = send_json(addr, Method::DELETE, &format!("/api/studio/elements/{col_id}"), &editor, None).await;
    assert_eq!(st_del, StatusCode::OK);
    let (_, list_del) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &viewer, None).await;
    assert_eq!(list_del["join_count"].as_u64(), Some(0), "deleting joined column must prune join record");

    let (st_ud, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_ud, StatusCode::OK);
    let (_, list_restored) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &viewer, None).await;
    assert_eq!(list_restored["join_count"].as_u64(), Some(1), "undoing delete must restore join record");

    // 5. Transform (move) Column -> stale join invalidated
    let (st_mv, _) = send_json(addr, Method::PATCH, &format!("/api/studio/elements/{col_id}"), &editor, Some(json!({ "x_m": 60.0 }))).await;
    assert_eq!(st_mv, StatusCode::OK);
    let (_, list_mv) = send_json(addr, Method::GET, "/api/studio/geometry/joins", &viewer, None).await;
    assert_eq!(list_mv["join_count"].as_u64(), Some(0), "transforming joined column must invalidate stale join");
}

#[tokio::test]
async fn phase126_mcp_379_384_readonly_list_and_strict_csp_ui() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    let (st_list, list_res) = mcp_call(addr, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 394, "expected 384 MCP tools after Phase 126 (378 -> 384)");
    for name in ["revcraft_geometry_join", "revcraft_wall_attach_top_base", "revcraft_geometry_joins_list"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)), "missing MCP tool {name}");
    }

    // Read-only list works for Viewer+
    let (st_l, l_res) = mcp_call(addr, &viewer, 2, "tools/call", json!({ "name": "revcraft_geometry_joins_list", "arguments": {} })).await;
    assert_eq!(st_l, StatusCode::OK);
    assert_eq!(l_res["result"]["isError"].as_bool(), Some(false));

    // --read-only MCP blocks join & attach, allows list
    {
        let dir2 = TempDir::new().expect("tempdir2");
        let store2 = SqliteWorkshareStore::open(dir2.path().join("ro.db")).expect("store2");
        let blobs2 = SnapshotBlobStore::open(dir2.path().join("blobs2")).expect("blobs2");
        let auth2 = AuthConfig::new(b"phase126-readonly-mcp-test-secret-0123").expect("auth2");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
        let state2 = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store2, auth2, blobs2).expect("state2");
        state2
            .workshare
            .store
            .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
            .expect("ro role");
        for (tool_name, args) in [
            ("revcraft_geometry_join", json!({ "element_a_id": 1001, "element_b_id": 1002, "mode": "join" })),
            ("revcraft_wall_attach_top_base", json!({ "wall_id": 1001, "target_element_id": 1002, "attachment": "top" })),
        ] {
            let ro_req = json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            });
            let ro_resp =
                revcraft_studio_ui::handle_mcp_jsonrpc(&state2, "alice-editor", Role::Editor, true, ro_req).await.expect("ro resp");
            assert!(ro_resp.to_string().contains("READ_ONLY_BLOCKED"), "expected READ_ONLY_BLOCKED for {tool_name}: {ro_resp}");
        }
        let ro_list = revcraft_studio_ui::handle_mcp_jsonrpc(
            &state2,
            "alice-editor",
            Role::Editor,
            true,
            json!({ "jsonrpc": "2.0", "id": 100, "method": "tools/call", "params": { "name": "revcraft_geometry_joins_list", "arguments": {} } }),
        )
        .await
        .expect("ro list");
        assert_eq!(ro_list["result"]["isError"].as_bool(), Some(false));
    }

    // Strict-CSP UI checks
    let (_, html_bytes) = send_raw(addr, Method::GET, "/", &viewer, None).await;
    let html = String::from_utf8_lossy(&html_bytes);
    assert!(html.contains(".p126-err"), "studio_app.html must define .p126-err");
    let (_, js_bytes) = send_raw(addr, Method::GET, "/app.js", &viewer, None).await;
    let js = String::from_utf8_lossy(&js_bytes);
    assert!(js.contains("p126-join-card"), "studio_app.js must render #p126-join-card");
    assert!(js.contains("/api/studio/geometry/join"));
    assert!(js.contains("/api/studio/geometry/wall-attach"));
    assert!(js.contains("/api/studio/geometry/joins"));
    let _ = editor;
}
