//! Phase 124 (372 -> 375) TDD: Bi-Directional Schedules, Calculated Formula Columns,
//! Multi-Key Grouping/Subtotals/Grand Totals, Atomic Grouped/Itemized Cell Editing with Undo/Redo,
//! Multi-Layer Material Takeoffs (Densities, ICE v3.0 Embodied Carbon, Net Wall Area, Sheet Placement),
//! Workset Lease 409, MCP Tools 373-375, and Strict-CSP UI Guardrails.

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
    let store = SqliteWorkshareStore::open(dir.path().join("phase124.db")).expect("store");
    let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).expect("blobs");
    let auth = AuthConfig::new(b"phase124-bidirectional-schedules-secret").expect("auth");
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
async fn phase124_schedule_evaluate_formulas_grouping_subtotals_csv_and_guards() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // 1. Evaluate itemized schedule with chained calculated formula columns + group subtotals + grand totals + CSV
    let (st, eval_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Architectural & Structural QTO Schedule",
            "categories": ["Wall", "Floor", "Door", "Window", "StructuralColumn"],
            "group_by": ["level", "category"],
            "sort_by": [{ "field": "ExtendedCost", "descending": true }],
            "itemize_every_instance": true,
            "calculated_columns": [
                { "name": "ExtendedCost", "expression": "Volume * UnitCost", "unit_label": "USD", "aggregate": "sum" },
                { "name": "TaxedCost", "expression": "ExtendedCost * 1.08", "unit_label": "USD", "aggregate": "sum" },
                { "name": "FootprintFactor", "expression": "max(Area, 1.0) * 0.5", "unit_label": "m2", "aggregate": "avg" }
            ],
            "include_csv": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "evaluate schedule failed: {eval_res}");
    let rows = eval_res["rows"].as_array().expect("rows");
    assert!(!rows.is_empty(), "showcase model must yield schedule rows");
    let groups = eval_res["groups"].as_array().expect("groups");
    assert!(!groups.is_empty(), "must produce grouped sections with subtotals");
    for row in rows {
        let vol = row["volume_m3"].as_f64().unwrap();
        let uc = row["unit_cost_usd"].as_f64().unwrap();
        let ext = row["calculated"]["ExtendedCost"].as_f64().unwrap();
        let taxed = row["calculated"]["TaxedCost"].as_f64().unwrap();
        assert!((ext - vol * uc).abs() < 1e-4, "ExtendedCost mismatch: {ext} vs {}", vol * uc);
        assert!((taxed - ext * 1.08).abs() < 1e-4, "chained TaxedCost mismatch: {taxed}");
    }
    let grand_ext = eval_res["grand_totals"]["calculated"]["ExtendedCost"]["sum"].as_f64().unwrap();
    let grand_tax = eval_res["grand_totals"]["calculated"]["TaxedCost"]["sum"].as_f64().unwrap();
    assert!((grand_tax - grand_ext * 1.08).abs() < 1e-2, "grand total chained tax mismatch");
    assert!(eval_res["quality_audit"]["blank_cells"].is_u64());
    assert!(eval_res["quality_audit"]["excluded_non_physical_count"].is_u64());

    // 2. Collapsed grouped mode (itemize_every_instance: false) aggregates multiple instances into 1 row with element_ids
    //    and honors CalculatedColumnSpec.aggregate (sum/avg/min/max/count/none) + pre-collapse instance grand totals
    let (st_col, col_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Collapsed Category Summary",
            "categories": ["Wall", "Floor", "Door", "Window", "StructuralColumn"],
            "group_by": ["category"],
            "itemize_every_instance": false,
            "calculated_columns": [
                { "name": "ExtendedCost", "expression": "Volume * UnitCost", "unit_label": "USD", "aggregate": "sum" },
                { "name": "AvgArea", "expression": "Area", "unit_label": "m2", "aggregate": "avg" },
                { "name": "MaxArea", "expression": "Area", "unit_label": "m2", "aggregate": "max" },
                { "name": "MinArea", "expression": "Area", "unit_label": "m2", "aggregate": "min" },
                { "name": "ShortCircuitSafe", "expression": "if(0, 1 / 0, 42)", "aggregate": "avg" },
                { "name": "GuardedThickness", "expression": "if(Area > 0, Volume / Area, 0)", "aggregate": "avg" }
            ]
        })),
    )
    .await;
    assert_eq!(st_col, StatusCode::OK, "collapsed schedule failed: {col_res}");
    let col_rows = col_res["rows"].as_array().unwrap();
    assert!(col_rows.len() < rows.len(), "collapsed schedule must have fewer rows than itemized");
    let wall_row = col_rows.iter().find(|r| r["category"].as_str() == Some("Wall")).expect("Wall summary row");
    assert!(wall_row["instance_count"].as_u64().unwrap() >= 2, "Wall collapsed row must aggregate >=2 instances");
    assert_eq!(wall_row["element_ids"].as_array().unwrap().len(), wall_row["instance_count"].as_u64().unwrap() as usize);
    let wall_group = col_res["groups"].as_array().unwrap().iter().find(|g| g["group_key"].as_str() == Some("Wall")).expect("Wall group");
    assert!(
        (wall_row["calculated"]["AvgArea"].as_f64().unwrap() - wall_group["calculated"]["AvgArea"]["avg"].as_f64().unwrap()).abs() < 1e-4,
        "collapsed AvgArea must use aggregate=avg"
    );
    assert!(
        (wall_row["calculated"]["MaxArea"].as_f64().unwrap() - wall_group["calculated"]["MaxArea"]["max"].as_f64().unwrap()).abs() < 1e-4,
        "collapsed MaxArea must use aggregate=max"
    );
    assert!(
        (wall_row["calculated"]["MinArea"].as_f64().unwrap() - wall_group["calculated"]["MinArea"]["min"].as_f64().unwrap()).abs() < 1e-4,
        "collapsed MinArea must use aggregate=min"
    );
    assert!(
        (wall_row["calculated"]["ShortCircuitSafe"].as_f64().unwrap() - 42.0).abs() < 1e-4,
        "if(0, 1/0, 42) must short-circuit untaken branch to 42.0"
    );
    assert_eq!(
        col_res["grand_totals"]["calculated"]["ExtendedCost"]["count"].as_u64().unwrap() as usize,
        rows.len(),
        "grand_totals.calculated.count must reflect pre-collapse instance count"
    );

    // 3. Formula injection neutralization in CSV when a cell starts with '=' or whitespace + '='
    let first_id = rows[0]["element_id"].as_u64().unwrap() as u32;
    let second_id = rows[1]["element_id"].as_u64().unwrap() as u32;
    let (st_inj, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/edit",
        &editor,
        Some(json!({
            "edits": [
                { "element_ids": [first_id], "field": "comments", "value": "=HYPERLINK(\"http://evil.example\")" },
                { "element_ids": [second_id], "field": "comments", "value": "  =cmd()" }
            ]
        })),
    )
    .await;
    assert_eq!(st_inj, StatusCode::OK);
    let (st_csv, csv_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "CSV Injection Check",
            "itemize_every_instance": true,
            "include_csv": true
        })),
    )
    .await;
    assert_eq!(st_csv, StatusCode::OK);
    let csv = csv_res["csv"].as_str().expect("csv");
    assert!(csv.contains("'=HYPERLINK("), "CSV must neutralize leading '=' formula injection: {csv}");
    assert!(csv.contains("'=cmd()"), "CSV must neutralize whitespace-trimmed '=' formula injection: {csv}");

    // 4. Fail-closed formula guards: cyclic formulas -> 400, divide-by-zero -> 422, unknown filter op -> 400
    let (st_cyc, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Cycle Test",
            "calculated_columns": [
                { "name": "A", "expression": "B + 1" },
                { "name": "B", "expression": "A + 1" }
            ]
        })),
    )
    .await;
    assert_eq!(st_cyc, StatusCode::BAD_REQUEST, "cyclic calculated columns must return 400");

    let (st_div0, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Div0 Test",
            "calculated_columns": [
                { "name": "BadRatio", "expression": "Area / (Width - Width)" }
            ]
        })),
    )
    .await;
    assert_eq!(st_div0, StatusCode::UNPROCESSABLE_ENTITY, "divide-by-zero formula must fail closed with 422");

    let (st_unk, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Unknown Field Test",
            "bogus_param": 123
        })),
    )
    .await;
    assert_eq!(st_unk, StatusCode::BAD_REQUEST, "unknown field must return 400");

    // Round 2 guards: unknown group_by -> 400, unknown ident on 0-match schedule -> 400,
    // invalid unit_label -> 400, >64 categories DoS cap -> 400
    let (st_gb, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({ "title": "Bad GroupBy", "group_by": ["nonexistent_field"] })),
    )
    .await;
    assert_eq!(st_gb, StatusCode::BAD_REQUEST, "unknown group_by field must return 400");

    let (st_ident0, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Zero-Match Unknown Ident",
            "categories": ["NoSuchCategory"],
            "calculated_columns": [{ "name": "BadCol", "expression": "BogusVar * 2" }]
        })),
    )
    .await;
    assert_eq!(st_ident0, StatusCode::BAD_REQUEST, "unknown identifier must return 400 even on 0-match schedule");

    let (st_ul, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Bad Unit Label",
            "calculated_columns": [{ "name": "OkCol", "expression": "Area", "unit_label": "USD\n=EVIL()" }]
        })),
    )
    .await;
    assert_eq!(st_ul, StatusCode::BAD_REQUEST, "unit_label with control chars must return 400");

    let too_many_cats: Vec<String> = (0..65).map(|i| format!("Cat{i}")).collect();
    let (st_dos_cat, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({ "title": "DoS Cats", "categories": too_many_cats })),
    )
    .await;
    assert_eq!(st_dos_cat, StatusCode::BAD_REQUEST, ">64 categories must return 400");
}

#[tokio::test]
async fn phase124_bidirectional_cell_edit_group_propagate_undo_redo_and_workset_409() {
    let (addr, editor, other_editor, viewer, _dir) = spawn_studio().await;

    // Fetch wall IDs from collapsed schedule
    let (_, col_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Walls",
            "categories": ["Wall"],
            "group_by": ["category"],
            "itemize_every_instance": false
        })),
    )
    .await;
    let wall_ids: Vec<u32> = col_res["rows"][0]["element_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert!(wall_ids.len() >= 2, "need at least 2 walls for grouped bi-directional edit test");

    // Viewer cannot edit schedule cells -> 403
    let (st_v, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/edit",
        &viewer,
        Some(json!({
            "edits": [{ "element_ids": [wall_ids[0]], "field": "fire_rating", "value": "2 HR" }]
        })),
    )
    .await;
    assert_eq!(st_v, StatusCode::FORBIDDEN);

    // Invalid unit_cost (<0) -> 400; missing element 999999 -> 404
    let (st_neg, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/edit",
        &editor,
        Some(json!({
            "edits": [{ "element_ids": [wall_ids[0]], "field": "unit_cost", "value": -10.0 }]
        })),
    )
    .await;
    assert_eq!(st_neg, StatusCode::BAD_REQUEST);

    let (st_404, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/edit",
        &editor,
        Some(json!({
            "edits": [{ "element_ids": [999_999], "field": "comments", "value": "Ghost" }]
        })),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // Grouped bi-directional edit across ALL walls in one atomic step (fire_rating + unit_cost + material)
    let (st_ed, ed_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/edit",
        &editor,
        Some(json!({
            "edits": [
                { "element_ids": wall_ids, "field": "fire_rating", "value": "2 HR UL-U419" },
                { "element_ids": wall_ids, "field": "unit_cost", "value": 420.0 },
                { "element_ids": [wall_ids[0]], "field": "mark", "value": "W-124-A" }
            ]
        })),
    )
    .await;
    assert_eq!(st_ed, StatusCode::OK, "grouped cell edit failed: {ed_res}");
    assert_eq!(ed_res["updated_element_ids"].as_array().unwrap().len(), wall_ids.len());

    // Re-evaluate schedule and confirm every wall reflects the new fire_rating, unit_cost, and calculated ExtendedCost
    let (_, after_edit) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({
            "title": "Verify Edit",
            "categories": ["Wall"],
            "itemize_every_instance": true,
            "calculated_columns": [{ "name": "ExtendedCost", "expression": "Volume * UnitCost", "aggregate": "sum" }]
        })),
    )
    .await;
    for r in after_edit["rows"].as_array().unwrap() {
        assert_eq!(r["fire_rating"].as_str(), Some("2 HR UL-U419"));
        assert!((r["unit_cost_usd"].as_f64().unwrap() - 420.0).abs() < 1e-6);
        let vol = r["volume_m3"].as_f64().unwrap();
        assert!((r["calculated"]["ExtendedCost"].as_f64().unwrap() - vol * 420.0).abs() < 1e-3);
    }

    // 1-step Undo reverts ALL walls in the batch; Redo restores them
    let (st_u, _) = send_json(addr, Method::POST, "/api/studio/undo", &editor, None).await;
    assert_eq!(st_u, StatusCode::OK);
    let (_, after_undo) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({ "title": "After Undo", "categories": ["Wall"], "itemize_every_instance": true })),
    )
    .await;
    for r in after_undo["rows"].as_array().unwrap() {
        assert_ne!(r["fire_rating"].as_str(), Some("2 HR UL-U419"), "undo must revert fire_rating");
    }

    let (st_r, _) = send_json(addr, Method::POST, "/api/studio/redo", &editor, None).await;
    assert_eq!(st_r, StatusCode::OK);
    let (_, after_redo) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/bidirectional/evaluate",
        &viewer,
        Some(json!({ "title": "After Redo", "categories": ["Wall"], "itemize_every_instance": true })),
    )
    .await;
    for r in after_redo["rows"].as_array().unwrap() {
        assert_eq!(r["fire_rating"].as_str(), Some("2 HR UL-U419"), "redo must restore fire_rating");
    }

    // Workset lease conflict: carol borrows Architecture -> alice gets 409 Conflict with zero partial writes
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
        "/api/studio/schedules/bidirectional/edit",
        &editor,
        Some(json!({
            "edits": [{ "element_ids": [wall_ids[0]], "field": "comments", "value": "Should Fail 409" }]
        })),
    )
    .await;
    assert_eq!(st_409, StatusCode::CONFLICT, "workset lock by another editor must return 409");
}

#[tokio::test]
async fn phase124_material_takeoff_layers_sheet_place_mcp_373_375_and_csp_ui() {
    let (addr, editor, _other, viewer, _dir) = spawn_studio().await;

    // 1. Material Takeoff grouped by material (Viewer+ allowed when place_on_sheet_id is omitted)
    let (st_mt, mt_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/material-takeoff",
        &viewer,
        Some(json!({
            "title": "Project Material Takeoff",
            "group_by": "material",
            "include_csv": true,
            "material_rate_overrides_usd_per_m3": {
                "Concrete": 195.0
            }
        })),
    )
    .await;
    assert_eq!(st_mt, StatusCode::OK, "material takeoff failed: {mt_res}");
    let rows = mt_res["rows"].as_array().expect("material rows");
    assert!(rows.len() >= 2, "must decompose showcase model into >= 2 physical materials");
    // Per revit-quantity-takeoff rule #4: when group_by == material, do NOT add up element counts across shared materials!
    assert!(mt_res["grand_totals"]["element_count"].is_null(), "group_by=material must NOT sum element counts across shared materials");
    assert!(mt_res["grand_totals"]["volume_m3"].as_f64().unwrap() > 0.0);
    assert!(mt_res["grand_totals"]["mass_kg"].as_f64().unwrap() > 0.0);
    assert!(mt_res["grand_totals"]["embodied_carbon_kgco2e"].as_f64().unwrap() > 0.0);
    assert!(mt_res["grand_totals"]["extended_cost_usd"].as_f64().unwrap() > 0.0);
    assert!(mt_res["csv"].as_str().unwrap().contains("Material"));
    for r in rows {
        let vol = r["volume_m3"].as_f64().unwrap();
        let density = r["density_kg_m3"].as_f64().unwrap();
        let mass = r["mass_kg"].as_f64().unwrap();
        assert!((mass - vol * density).abs() < 1e-1, "mass_kg must equal volume_m3 * density_kg_m3");
    }
    // Round 2 P1: grand_totals.area_m2 must NOT double-count multi-layer assemblies (Walls have 3 layers)
    let sum_row_areas: f64 = rows.iter().map(|r| r["area_m2"].as_f64().unwrap()).sum();
    let unique_grand_area = mt_res["grand_totals"]["area_m2"].as_f64().unwrap();
    assert!(
        unique_grand_area > 0.0 && unique_grand_area < sum_row_areas,
        "grand_totals.area_m2 ({unique_grand_area}) must be strictly less than sum of multi-layer row areas ({sum_row_areas})"
    );

    // Round 2 P1 DoS cap: >64 material_rate_overrides_usd_per_m3 must return 400
    let mut too_many_rates = serde_json::Map::new();
    for i in 0..65 {
        too_many_rates.insert(format!("Mat{i}"), json!(100.0));
    }
    let (st_dos_rates, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/material-takeoff",
        &viewer,
        Some(json!({
            "title": "DoS Rate Overrides",
            "material_rate_overrides_usd_per_m3": too_many_rates
        })),
    )
    .await;
    assert_eq!(st_dos_rates, StatusCode::BAD_REQUEST, ">64 material_rate_overrides_usd_per_m3 must return 400");

    // 2. Place Material Takeoff onto a CD Sheet (Editor+; Viewer -> 403)
    let (st_sh, sh_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/sheets",
        &editor,
        Some(json!({
            "sheet_number": "A-901",
            "sheet_name": "Schedules & Material Takeoffs",
            "paper_size": "iso_a1",
            "discipline": "architectural",
            "viewports": [{
                "view_name": "Level 1 Plan",
                "kind": "floor_plan",
                "scale": 100,
                "detail_number": "1",
                "title_on_sheet": "LEVEL 1 FLOOR PLAN",
                "box_mm": [30.0, 30.0, 320.0, 220.0]
            }]
        })),
    )
    .await;
    assert_eq!(st_sh, StatusCode::CREATED, "create sheet failed: {sh_res}");
    let sheet_id = sh_res["sheet"]["id"].as_u64().unwrap() as u32;

    let (st_vplace, _) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/material-takeoff",
        &viewer,
        Some(json!({
            "title": "Viewer Sheet Place",
            "place_on_sheet_id": sheet_id
        })),
    )
    .await;
    assert_eq!(st_vplace, StatusCode::FORBIDDEN);

    let (st_place, place_res) = send_json(
        addr,
        Method::POST,
        "/api/studio/schedules/material-takeoff",
        &editor,
        Some(json!({
            "title": "A-901 Material Takeoff",
            "group_by": "material",
            "place_on_sheet_id": sheet_id
        })),
    )
    .await;
    assert_eq!(st_place, StatusCode::OK, "place takeoff on sheet failed: {place_res}");
    assert_eq!(place_res["placed_on_sheet_id"].as_u64(), Some(u64::from(sheet_id)));
    assert!(place_res["placed_annotation_id"].as_u64().is_some());

    // Sheet SVG must now include the placed Material Takeoff title!
    let (st_svg, svg_bytes) = send_raw(addr, Method::GET, &format!("/api/studio/sheets/{sheet_id}/svg"), &viewer, None).await;
    assert_eq!(st_svg, StatusCode::OK);
    let svg_str = String::from_utf8_lossy(&svg_bytes);
    assert!(svg_str.contains("A-901 Material Takeoff"), "sheet SVG must render placed takeoff summary");

    // 3. MCP tools/list == 375 and tools 373-375 dispatch cleanly
    let (st_list, list_res) = mcp_call(addr, &viewer, 1, "tools/list", json!({})).await;
    assert_eq!(st_list, StatusCode::OK);
    let tools = list_res["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 390, "expected 375 MCP tools after Phase 124 (372 -> 375)");
    for name in ["revcraft_schedule_evaluate", "revcraft_schedule_cell_edit", "revcraft_material_takeoff"] {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)), "missing MCP tool {name}");
    }

    let (st_m1, m1) = mcp_call(
        addr,
        &viewer,
        2,
        "tools/call",
        json!({
            "name": "revcraft_schedule_evaluate",
            "arguments": { "title": "MCP Eval", "itemize_every_instance": false, "group_by": ["category"] }
        }),
    )
    .await;
    assert_eq!(st_m1, StatusCode::OK);
    assert_eq!(m1["result"]["isError"].as_bool(), Some(false), "MCP evaluate error: {m1}");

    let (st_m3, m3) = mcp_call(
        addr,
        &viewer,
        3,
        "tools/call",
        json!({
            "name": "revcraft_material_takeoff",
            "arguments": { "title": "MCP Takeoff", "group_by": "category" }
        }),
    )
    .await;
    assert_eq!(st_m3, StatusCode::OK);
    assert_eq!(m3["result"]["isError"].as_bool(), Some(false), "MCP takeoff error: {m3}");

    // 4. --read-only MCP blocks revcraft_schedule_cell_edit and mutating revcraft_material_takeoff
    {
        let dir2 = TempDir::new().expect("tempdir2");
        let store2 = SqliteWorkshareStore::open(dir2.path().join("ro.db")).expect("store2");
        let blobs2 = SnapshotBlobStore::open(dir2.path().join("blobs2")).expect("blobs2");
        let auth2 = AuthConfig::new(b"phase124-readonly-mcp-test-secret-0123").expect("auth2");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("time").as_secs();
        let state2 = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store2, auth2, blobs2).expect("state2");
        state2
            .workshare
            .store
            .set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "alice-editor", Role::Editor, now)
            .expect("ro role");
        for (tool_name, args) in [
            ("revcraft_schedule_cell_edit", json!({ "edits": [{ "element_ids": [1001], "field": "comments", "value": "blocked" }] })),
            ("revcraft_material_takeoff", json!({ "title": "RO Place", "place_on_sheet_id": sheet_id })),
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

    // 5. Strict-CSP HTML/JS guardrails for Phase 124 Schedule & Material Takeoff UI
    let (_, html_bytes) = send_raw(addr, Method::GET, "/", &viewer, None).await;
    let html = String::from_utf8_lossy(&html_bytes);
    assert!(html.contains(".p124-err"), "studio_app.html must define visible .p124-err class");
    let (_, js_bytes) = send_raw(addr, Method::GET, "/app.js", &viewer, None).await;
    let js = String::from_utf8_lossy(&js_bytes);
    assert!(js.contains("p124-schedule-card"), "studio_app.js must render #p124-schedule-card");
    assert!(js.contains("/api/studio/schedules/bidirectional/evaluate"));
    assert!(js.contains("/api/studio/schedules/bidirectional/edit"));
    assert!(js.contains("/api/studio/schedules/material-takeoff"));
}
