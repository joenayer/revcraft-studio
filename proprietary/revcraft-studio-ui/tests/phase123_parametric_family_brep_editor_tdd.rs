//! Phase 123 (369 -> 372) TDD: Parametric Family Editor, Formula-Driven Solid/Void B-rep Engine,
//! Multi-Type Flexing, Live 3D Family Instance Placement & Clean-Room `.rfa` Binary Export
//! (+ IFC4 SweptSolid WHERE rules, Undo/Redo, Workset Lease 409, MCP 370-372, and CSP UI guardrails).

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase123.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase123-parametric-family-brep-secret").expect("auth");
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

fn sample_door_family_payload() -> Value {
    json!({
        "name": "Parametric Curtain Glazed Door",
        "category": "Door",
        "parameters": {
            "Width": 1.2,
            "Height": 2.2,
            "Depth": 0.12,
            "FrameThick": 0.08
        },
        "formulas": [
            { "parameter_name": "ClearWidth", "expression": "Width - 2 * FrameThick", "unit_label": "m" },
            { "parameter_name": "ClearHeight", "expression": "Height - 2 * FrameThick", "unit_label": "m" },
            { "parameter_name": "Area", "expression": "Width * Height", "unit_label": "m2" }
        ],
        "constraints": [
            { "name": "Door Width Range", "kind": "min_max_bound", "parameter_name": "Width", "min_value": 0.6, "max_value": 3.0 },
            { "name": "Clear Opening Width", "kind": "min_max_bound", "parameter_name": "ClearWidth", "min_value": 0.3, "max_value": 2.8 }
        ],
        "forms": [
            {
                "id": "frame-solid",
                "kind": "extrusion",
                "is_void": false,
                "width_param": "Width",
                "depth_param": "Depth",
                "height_param": "Height",
                "origin_m": [0.0, 0.0, 0.0]
            },
            {
                "id": "glazing-void",
                "kind": "extrusion",
                "is_void": true,
                "width_param": "ClearWidth",
                "depth_param": "Depth",
                "height_param": "ClearHeight",
                "origin_m": [0.08, 0.0, 0.08]
            },
            {
                "id": "pull-handle-sweep",
                "kind": "sweep",
                "is_void": false,
                "radius_m": 0.015,
                "inner_radius_m": 0.008,
                "directrix_m": [[0.95, -0.06, 0.90], [0.95, -0.10, 0.90], [0.95, -0.10, 1.25], [0.95, -0.06, 1.25]]
            },
            {
                "id": "arch-crown-revolve",
                "kind": "revolve",
                "is_void": false,
                "radius_m": 0.12,
                "height_m": 0.06,
                "angle_deg": 180.0,
                "axis_origin_m": [0.6, 0.0, 0.0],
                "axis_dir": [1.0, 0.0, 0.0],
                "origin_m": [0.6, 0.0, 2.2]
            },
            {
                "id": "tapered-sill-blend",
                "kind": "blend",
                "is_void": false,
                "bottom_width_m": 1.2,
                "top_width_m": 1.0,
                "depth_m": 0.16,
                "height_m": 0.05,
                "origin_m": [0.0, -0.02, -0.05]
            }
        ]
    })
}

#[tokio::test]
async fn phase123_parametric_family_brep_author_formulas_voids_rfa_and_guards() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // Viewer cannot author parametric families (403)
    let (st_v, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &viewer, Some(sample_door_family_payload())).await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Editor authors full multi-form solid + void parametric family
    let (st, created) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(sample_door_family_payload())).await;
    assert_eq!(st, StatusCode::OK, "author failed: {created}");
    let fam_id = created["id"].as_u64().expect("family id") as u32;
    assert_eq!(created["category"].as_str(), Some("Door"));
    assert_eq!(created["all_constraints_satisfied"].as_bool(), Some(true));
    assert!((created["evaluated_parameters"]["ClearWidth"].as_f64().unwrap() - 1.04).abs() < 1e-6);
    assert!((created["evaluated_parameters"]["ClearHeight"].as_f64().unwrap() - 2.04).abs() < 1e-6);
    assert!((created["evaluated_parameters"]["Area"].as_f64().unwrap() - 2.64).abs() < 1e-6);

    let brep = &created["brep_summary"];
    assert!(brep["triangle_count"].as_u64().unwrap() >= 48, "expected real B-rep triangles: {brep}");
    assert!(brep["vertex_count"].as_u64().unwrap() >= 24);
    assert_eq!(brep["is_watertight"].as_bool(), Some(true));
    let gross = brep["gross_solid_volume_m3"].as_f64().unwrap();
    let void_v = brep["void_cut_volume_m3"].as_f64().unwrap();
    let net = brep["net_solid_volume_m3"].as_f64().unwrap();
    assert!(gross > 0.30 && void_v > 0.20 && net > 0.0 && net < gross, "gross={gross} void={void_v} net={net}");
    assert!(brep["surface_area_m2"].as_f64().unwrap() > 1.0);
    assert_eq!(brep["ifc_representation_type"].as_str(), Some("AdvancedSweptSolid"));

    // GET list returns the authored family
    let (st_list, list_json) = send_json(addr, Method::GET, "/api/studio/families/parametric", &viewer, None).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_json["families"].as_array().unwrap().len(), 1);

    // Download clean-room .rfa binary (valid MS-CFB OLE2 magic)
    let (st_rfa, rfa_bytes) = send_raw(addr, Method::GET, &format!("/api/studio/families/parametric/{fam_id}/rfa"), &viewer, None).await;
    assert_eq!(st_rfa, StatusCode::OK);
    assert!(rfa_bytes.len() >= 512, "rfa too small: {}", rfa_bytes.len());
    assert_eq!(&rfa_bytes[0..8], &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1], "must be valid MS-CFB .rfa");

    // Fail-closed: cyclic formula rejected
    let mut bad_cycle = sample_door_family_payload();
    bad_cycle["formulas"] = json!([
        { "parameter_name": "A", "expression": "B + 1", "unit_label": "m" },
        { "parameter_name": "B", "expression": "A + 1", "unit_label": "m" }
    ]);
    let (st_cyc, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_cycle)).await;
    assert!(st_cyc == StatusCode::BAD_REQUEST || st_cyc == StatusCode::UNPROCESSABLE_ENTITY, "cycle must fail closed: {st_cyc}");

    // Fail-closed: constraint violation -> 422
    let mut bad_constraint = sample_door_family_payload();
    bad_constraint["parameters"]["Width"] = json!(0.2);
    let (st_con, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_constraint)).await;
    assert_eq!(st_con, StatusCode::UNPROCESSABLE_ENTITY);

    // Fail-closed: IFC InnerRadiusSize (inner_radius >= radius) -> 400
    let mut bad_sweep = sample_door_family_payload();
    bad_sweep["forms"][2]["inner_radius_m"] = json!(0.02);
    let (st_sw, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_sweep)).await;
    assert_eq!(st_sw, StatusCode::BAD_REQUEST);

    // Fail-closed: IFC AxisDirectionInXY & AxisStartInXY (non-zero Z in revolve axis) -> 400
    let mut bad_rev = sample_door_family_payload();
    bad_rev["forms"][3]["axis_dir"] = json!([1.0, 0.0, 0.5]);
    let (st_rv, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_rev)).await;
    assert_eq!(st_rv, StatusCode::BAD_REQUEST);

    let mut bad_rev_origin = sample_door_family_payload();
    bad_rev_origin["forms"][3]["axis_origin_m"] = json!([0.0, 0.0, 0.5]);
    let (st_rvo, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_rev_origin)).await;
    assert_eq!(st_rvo, StatusCode::BAD_REQUEST);

    // Fail-closed: IFC ValidExtrusionDirection (Z == 0) -> 400
    let mut bad_ext_dir = sample_door_family_payload();
    bad_ext_dir["forms"][0]["extrusion_dir"] = json!([1.0, 0.0, 0.0]);
    let (st_ed, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_ext_dir)).await;
    assert_eq!(st_ed, StatusCode::BAD_REQUEST);

    // Fail-closed: IFC SweptAreaType (zero-area degenerate polygon) -> 400
    let mut bad_poly = sample_door_family_payload();
    bad_poly["forms"][0] = json!({
        "id": "bad-poly",
        "kind": "extrusion",
        "is_void": false,
        "profile_m": [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]],
        "height_m": 2.0
    });
    let (st_pl, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bad_poly)).await;
    assert_eq!(st_pl, StatusCode::BAD_REQUEST);

    // Fail-closed: self-intersecting bowtie polygon rejected -> 400
    let mut bowtie = sample_door_family_payload();
    bowtie["forms"] = json!([{
        "id": "bowtie",
        "kind": "extrusion",
        "is_void": false,
        "profile_m": [[0.0, 0.0], [2.0, 2.0], [2.0, 0.0], [0.0, 2.0]],
        "height_m": 1.0
    }]);
    let (st_bt, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(bowtie)).await;
    assert_eq!(st_bt, StatusCode::BAD_REQUEST);

    // Concave L-shape extrusion via ear-clipping: exact area 3.0 m2 * height 1.0 m = 3.0 m3, watertight
    let l_shape_payload = json!({
        "name": "Concave L-Shape Pier",
        "category": "Column",
        "forms": [{
            "id": "l-solid",
            "kind": "extrusion",
            "is_void": false,
            "profile_m": [[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [1.0, 1.0], [1.0, 2.0], [0.0, 2.0]],
            "height_m": 1.0
        }]
    });
    let (st_ls, ls_json) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(l_shape_payload)).await;
    assert_eq!(st_ls, StatusCode::OK, "L-shape failed: {ls_json}");
    assert_eq!(ls_json["brep_summary"]["is_watertight"].as_bool(), Some(true));
    let l_vol = ls_json["brep_summary"]["gross_solid_volume_m3"].as_f64().unwrap();
    assert!((l_vol - 3.0).abs() < 1e-4, "concave L-shape volume must be 3.0 m3, got {l_vol}");

    // Overlapping identical voids must NOT double-count void subtraction
    let dup_void_payload = json!({
        "name": "Overlapping Void Check",
        "category": "Wall",
        "forms": [
            { "id": "solid", "kind": "extrusion", "is_void": false, "width_m": 2.0, "depth_m": 1.0, "height_m": 2.0, "origin_m": [0.0, 0.0, 0.0] },
            { "id": "void-a", "kind": "extrusion", "is_void": true, "width_m": 1.0, "depth_m": 1.0, "height_m": 1.0, "origin_m": [0.5, 0.0, 0.5] },
            { "id": "void-b", "kind": "extrusion", "is_void": true, "width_m": 1.0, "depth_m": 1.0, "height_m": 1.0, "origin_m": [0.5, 0.0, 0.5] }
        ]
    });
    let (st_dv, dv_json) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(dup_void_payload)).await;
    assert_eq!(st_dv, StatusCode::OK, "dup void failed: {dv_json}");
    let dv_cut = dv_json["brep_summary"]["void_cut_volume_m3"].as_f64().unwrap();
    let dv_net = dv_json["brep_summary"]["net_solid_volume_m3"].as_f64().unwrap();
    assert!((dv_cut - 1.0).abs() < 1e-4 && (dv_net - 3.0).abs() < 1e-4, "overlapping voids double-counted: cut={dv_cut} net={dv_net}");

    // Revolve honors non-trivial axis_origin_m and axis_dir ([0, 1, 0]) + hollow sweep emits real bore mesh
    let rev_sweep_payload = json!({
        "name": "Axis Revolve And Hollow Sweep",
        "category": "Column",
        "forms": [
            {
                "id": "rev-y",
                "kind": "revolve",
                "is_void": false,
                "radius_m": 0.5,
                "height_m": 2.0,
                "angle_deg": 360.0,
                "axis_origin_m": [1.0, 2.0, 0.0],
                "axis_dir": [0.0, 1.0, 0.0],
                "origin_m": [0.0, 0.0, 0.0]
            },
            {
                "id": "hollow-pipe",
                "kind": "sweep",
                "is_void": false,
                "radius_m": 0.10,
                "inner_radius_m": 0.05,
                "directrix_m": [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]]
            },
            {
                "id": "pyramidal-blend",
                "kind": "blend",
                "is_void": false,
                "bottom_width_m": 1.0,
                "top_width_m": 0.5,
                "depth_m": 1.0,
                "top_depth_m": 0.5,
                "height_m": 1.0,
                "origin_m": [0.0, 0.0, 0.0]
            }
        ]
    });
    let (st_rs, rs_json) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(rev_sweep_payload)).await;
    assert_eq!(st_rs, StatusCode::OK, "revolve/sweep/blend failed: {rs_json}");
    assert_eq!(rs_json["brep_summary"]["is_watertight"].as_bool(), Some(true));
    assert!(rs_json["brep_summary"]["local_bbox_max_m"][1].as_f64().unwrap() >= 3.99, "revolve axis_dir Y must extend bbox_max.y to 4.0");

    // 404 Not Found checks for nonexistent family_id = 9999 across all endpoints
    let (st_404_rfa, _) = send_raw(addr, Method::GET, "/api/studio/families/parametric/9999/rfa", &viewer, None).await;
    assert_eq!(st_404_rfa, StatusCode::NOT_FOUND);
    let (st_404_flex, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/families/parametric/9999/flex",
        &viewer,
        Some(json!({ "dry_run": true, "types": [{ "name": "T", "overrides": {} }] })),
    )
    .await;
    assert_eq!(st_404_flex, StatusCode::NOT_FOUND);
    let (st_404_place, _) =
        send_json(addr, Method::POST, "/api/studio/families/parametric/9999/place", &editor, Some(json!({ "origin_m": [0.0, 0.0, 0.0] })))
            .await;
    assert_eq!(st_404_place, StatusCode::NOT_FOUND);
    let mut upd_missing = sample_door_family_payload();
    upd_missing["id"] = json!(9999);
    let (st_404_upd, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(upd_missing)).await;
    assert_eq!(st_404_upd, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn phase123_family_flex_types_place_instance_propagate_undo_redo_and_workset_409() {
    let (addr, editor, other_editor, viewer, _dir) = spawn_studio().await;

    let mut fam_payload = sample_door_family_payload();
    fam_payload["types"] = json!([{ "name": "Standard 1200", "overrides": { "Width": 1.2 } }]);
    let (st, created) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(fam_payload)).await;
    assert_eq!(st, StatusCode::OK);
    let fam_id = created["id"].as_u64().unwrap() as u32;

    // Unknown type_name fails closed with 404 Not Found
    let (st_unk_type, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/families/parametric/{fam_id}/place"),
        &editor,
        Some(json!({ "type_name": "NonExistentType", "origin_m": [1.0, 1.0, 0.0] })),
    )
    .await;
    assert_eq!(st_unk_type, StatusCode::NOT_FOUND);

    // Place parametric family instance in 3D scene
    let (st_p, placed) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/families/parametric/{fam_id}/place"),
        &editor,
        Some(json!({
            "type_name": "Standard 1200",
            "origin_m": [4.0, 2.0, 0.0],
            "yaw_deg": 90.0,
            "mark": "PF-101",
            "level_name": "Level 1"
        })),
    )
    .await;
    assert_eq!(st_p, StatusCode::OK, "place failed: {placed}");
    let elem_id = placed["element_id"].as_u64().unwrap() as u32;
    assert!(elem_id >= 2000, "element_id must use allocate_next_id(2000+): {elem_id}");
    assert!((placed["yaw_rad"].as_f64().unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-6);

    // Undo of placement removes element AND prunes parametric_family_instances (flex propagates to 0); Redo restores both!
    let (st_up, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_up, StatusCode::OK);
    let (_, scene_after_undo_place) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    assert!(
        !scene_after_undo_place["elements"].as_array().unwrap().iter().any(|e| e["id"].as_u64() == Some(u64::from(elem_id))),
        "undo placement must remove element"
    );
    let (st_fu, flex_while_undone) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/families/parametric/{fam_id}/flex"),
        &editor,
        Some(json!({
            "dry_run": false,
            "propagate_to_instances": true,
            "types": [
                { "name": "Standard 1200", "overrides": { "Width": 1.2 } }
            ]
        })),
    )
    .await;
    assert_eq!(st_fu, StatusCode::OK, "flex while placement undone failed: {flex_while_undone}");
    assert_eq!(
        flex_while_undone["propagated_instance_ids"].as_array().unwrap().len(),
        0,
        "flex while placement is undone must propagate to 0 instances: {flex_while_undone}"
    );
    let (st_rp, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_rp, StatusCode::OK);

    // Confirm instance appears in /api/studio/scene
    let (st_sc, scene) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    assert_eq!(st_sc, StatusCode::OK);
    let elem_before = scene["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"].as_u64() == Some(u64::from(elem_id)))
        .expect("placed element in scene");
    let width_y_before = elem_before["bbox_max_m"][1].as_f64().unwrap() - elem_before["bbox_min_m"][1].as_f64().unwrap();
    assert!(width_y_before > 1.0 && width_y_before < 1.5, "rotated 90deg width along Y expected ~1.2m, got {width_y_before}");

    // Dry-run flex as Viewer (allowed!) testing valid + invalid type presets
    let (st_fd, flex_dry) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/families/parametric/{fam_id}/flex"),
        &viewer,
        Some(json!({
            "dry_run": true,
            "types": [
                { "name": "Standard 1200", "overrides": { "Width": 2.4 } },
                { "name": "Too Narrow", "overrides": { "Width": 0.2 } }
            ]
        })),
    )
    .await;
    assert_eq!(st_fd, StatusCode::OK, "dry-run flex failed: {flex_dry}");
    let results = flex_dry["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["passed"].as_bool(), Some(true));
    assert!((results[0]["evaluated_parameters"]["ClearWidth"].as_f64().unwrap() - 2.24).abs() < 1e-6);
    assert_eq!(results[1]["passed"].as_bool(), Some(false));

    // Apply flex + propagate_to_instances as Editor
    let (st_fa, flex_apply) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/families/parametric/{fam_id}/flex"),
        &editor,
        Some(json!({
            "dry_run": false,
            "propagate_to_instances": true,
            "types": [
                { "name": "Standard 1200", "overrides": { "Width": 2.4 } }
            ]
        })),
    )
    .await;
    assert_eq!(st_fa, StatusCode::OK, "apply flex failed: {flex_apply}");
    assert_eq!(flex_apply["propagated_instance_ids"].as_array().unwrap().len(), 1);

    // Scene element grew to ~2.4m along rotated Y axis
    let (_, scene_after) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let elem_after = scene_after["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(elem_id))).unwrap();
    let width_y_after = elem_after["bbox_max_m"][1].as_f64().unwrap() - elem_after["bbox_min_m"][1].as_f64().unwrap();
    assert!(width_y_after > 2.2, "expected propagated width > 2.2m, got {width_y_after}");

    // Undo restores pre-flex bbox
    let (st_u1, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u1, StatusCode::OK);
    let (_, scene_u1) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let elem_u1 = scene_u1["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(elem_id))).unwrap();
    let width_y_u1 = elem_u1["bbox_max_m"][1].as_f64().unwrap() - elem_u1["bbox_min_m"][1].as_f64().unwrap();
    assert!((width_y_u1 - width_y_before).abs() < 1e-4, "undo must restore width: {width_y_u1} vs {width_y_before}");

    // Redo re-applies flexed bbox
    let (st_r1, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r1, StatusCode::OK);
    let (_, scene_r1) = send_json(addr, Method::GET, "/api/studio/scene", &viewer, None).await;
    let elem_r1 = scene_r1["elements"].as_array().unwrap().iter().find(|e| e["id"].as_u64() == Some(u64::from(elem_id))).unwrap();
    let width_y_r1 = elem_r1["bbox_max_m"][1].as_f64().unwrap() - elem_r1["bbox_min_m"][1].as_f64().unwrap();
    assert!((width_y_r1 - width_y_after).abs() < 1e-4, "redo must restore flexed width");

    // Updating family with stricter constraint that breaks existing preset "Standard 1200" (Width=2.4) fails closed (422)
    let mut strict_upd = sample_door_family_payload();
    strict_upd["id"] = json!(fam_id);
    strict_upd["constraints"] = json!([
        { "name": "Strict Max", "kind": "min_max_bound", "parameter_name": "Width", "min_value": 0.6, "max_value": 1.5 }
    ]);
    let (st_strict, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(strict_upd)).await;
    assert_eq!(st_strict, StatusCode::UNPROCESSABLE_ENTITY, "updating family must re-validate retained type presets");

    // Workset lease held by carol-editor on "Architecture" blocks alice-editor with 409 Conflict
    let (st_lease, _) = send_json(
        addr,
        Method::POST,
        &format!("/v1/projects/{DEFAULT_STUDIO_PROJECT_ID}/worksets/Architecture/borrow"),
        &other_editor,
        Some(json!({ "ttl_s": 120 })),
    )
    .await;
    assert_eq!(st_lease, StatusCode::OK);

    let (st_c1, _) = send_json(addr, Method::POST, "/api/studio/families/parametric", &editor, Some(sample_door_family_payload())).await;
    assert_eq!(st_c1, StatusCode::CONFLICT);
    let (st_c2, _) = send_json(
        addr,
        Method::POST,
        &format!("/api/studio/families/parametric/{fam_id}/place"),
        &editor,
        Some(json!({ "origin_m": [1.0, 1.0, 0.0] })),
    )
    .await;
    assert_eq!(st_c2, StatusCode::CONFLICT);
}

#[tokio::test]
async fn phase123_mcp_370_372_tools_list_372_and_csp_ui_guardrails() {
    let (addr, editor, _other, _viewer, _dir) = spawn_studio().await;

    // 1. tools/list has 372 tools including 370-372
    let (st_list, list_resp) = mcp_call(addr, &editor, 1, "tools/list", json!({})).await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 384, "expected 372 MCP tools");
    for name in ["revcraft_family_brep_author", "revcraft_family_flex_types", "revcraft_family_place_instance"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)), "missing MCP tool {name}");
    }

    // 2. Call #370 revcraft_family_brep_author
    let (st_a, resp_a) = mcp_call(
        addr,
        &editor,
        2,
        "tools/call",
        json!({ "name": "revcraft_family_brep_author", "arguments": sample_door_family_payload() }),
    )
    .await;
    assert_eq!(st_a, StatusCode::OK);
    assert_eq!(resp_a["result"]["isError"].as_bool(), Some(false), "author MCP failed: {resp_a}");
    let fam_id = resp_a["result"]["structuredContent"]["id"].as_u64().unwrap() as u32;

    // 3. Call #371 revcraft_family_flex_types (persist Double 1800 preset)
    let (st_f, resp_f) = mcp_call(
        addr,
        &editor,
        3,
        "tools/call",
        json!({
            "name": "revcraft_family_flex_types",
            "arguments": {
                "family_id": fam_id,
                "dry_run": false,
                "types": [{ "name": "Double 1800", "overrides": { "Width": 1.8 } }]
            }
        }),
    )
    .await;
    assert_eq!(st_f, StatusCode::OK);
    assert_eq!(resp_f["result"]["isError"].as_bool(), Some(false), "flex MCP failed: {resp_f}");
    assert_eq!(resp_f["result"]["structuredContent"]["results"][0]["passed"].as_bool(), Some(true));

    // 4. Call #372 revcraft_family_place_instance
    let (st_p, resp_p) = mcp_call(
        addr,
        &editor,
        4,
        "tools/call",
        json!({
            "name": "revcraft_family_place_instance",
            "arguments": {
                "family_id": fam_id,
                "type_name": "Double 1800",
                "origin_m": [2.0, 3.0, 0.0],
                "yaw_deg": 0.0,
                "mark": "MCP-PF-1"
            }
        }),
    )
    .await;
    assert_eq!(st_p, StatusCode::OK);
    assert_eq!(resp_p["result"]["isError"].as_bool(), Some(false), "place MCP failed: {resp_p}");
    assert!(resp_p["result"]["structuredContent"]["element_id"].as_u64().unwrap() >= 2000);

    // 5. Strict unknown-field rejection on MCP
    let (_, resp_unk) = mcp_call(
        addr,
        &editor,
        5,
        "tools/call",
        json!({
            "name": "revcraft_family_flex_types",
            "arguments": { "family_id": fam_id, "dry_run": true, "bogus_field": 123 }
        }),
    )
    .await;
    assert_eq!(resp_unk["result"]["isError"].as_bool(), Some(true));

    // 5b. --read-only MCP mode blocks mutating tools 370-372 with READ_ONLY_BLOCKED
    {
        let ro_dir = TempDir::new().expect("ro tempdir");
        let ro_store = SqliteWorkshareStore::open(ro_dir.path().join("ro.db")).expect("ro store");
        let ro_blobs = SnapshotBlobStore::open(ro_dir.path().join("ro_blobs")).expect("ro blobs");
        let ro_auth = AuthConfig::new(b"phase123-readonly-jwt-secret-32bytes!").expect("ro auth");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
        let ro_state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", ro_store, ro_auth, ro_blobs).expect("ro state");
        ro_state
            .workshare
            .store
            .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
            .expect("ro editor role");
        for (tool_name, args) in [
            ("revcraft_family_brep_author", sample_door_family_payload()),
            ("revcraft_family_flex_types", json!({ "family_id": 1, "dry_run": false, "types": [{ "name": "T", "overrides": {} }] })),
            ("revcraft_family_place_instance", json!({ "family_id": 1, "origin_m": [0.0, 0.0, 0.0] })),
        ] {
            let ro_req = json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": args }
            });
            let ro_resp =
                revcraft_studio_ui::handle_mcp_jsonrpc(&ro_state, "alice-editor", Role::Editor, true, ro_req).await.expect("ro resp");
            let raw = ro_resp.to_string();
            assert!(raw.contains("READ_ONLY_BLOCKED"), "expected READ_ONLY_BLOCKED for {tool_name}, got {raw}");
        }
    }

    // 6. Static HTML/JS CSP & Phase 123 UI guardrails
    let html = include_str!("../src/studio_app.html");
    let js = include_str!("../src/studio_app.js");
    assert!(html.contains(".p123-err"), "studio_app.html must define visible .p123-err");
    let err_rule = html.split(".p123-err").nth(1).unwrap_or("").split('}').next().unwrap_or("");
    assert!(!err_rule.contains("display: none") && !err_rule.contains("display:none"), ".p123-err must be visible");
    assert!(!html.contains("onclick="), "strict CSP forbids inline onclick=");
    assert!(js.contains("p123-author-btn") && js.contains("p123-flex-btn") && js.contains("p123-place-btn") && js.contains("p123-rfa-btn"));
    assert!(js.contains("p123Draft") && js.contains("parsePositiveFinite"));
    assert!(js.contains("p123-err"));
    assert!(!js.contains("innerHTML"), "strict CSP forbids innerHTML");
}
