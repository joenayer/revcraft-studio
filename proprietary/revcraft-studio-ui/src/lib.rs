#![forbid(unsafe_code)]
//! Integrated interactive 3D BIM Studio Web/Desktop UI (`revcraft-studio-ui`)
//! wiring `revcraft-rvt-writer` (Phases 1–15) and `revcraft-cloud-workshare` (Phases 1–9)
//! inside a single clean-room, zero-CDN Rust HTTP/WebSocket application.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use revcraft_cloud_workshare::auth::{AuthConfig, AuthenticatedPrincipal};
use revcraft_cloud_workshare::blob_store::{SnapshotBlobStore, sha256_hex};
use revcraft_cloud_workshare::phase4::{CreateIssueInput, IssueKind, IssuePriority, IssueStatus};
use revcraft_cloud_workshare::phase5::{ArtifactKind, AttachArtifactInput};
use revcraft_cloud_workshare::server::{WorkshareServerState, build_router as build_workshare_router};
use revcraft_cloud_workshare::sqlite_store::{SqliteWorkshareStore, SyncDeltaInput};
use revcraft_cloud_workshare::{DeltaOp, Role, WorkshareError};
use revcraft_rvt_writer::phase7::{GridCurve, GridSpec, PhaseSpec, SheetSpec, ViewDiscipline, ViewKind, ViewSpec, ViewportPlacementSpec};
use revcraft_rvt_writer::phase8::Transform3D;
use revcraft_rvt_writer::phase14::{CostRateSpec, QtoUnit, ScheduleTask4DSpec};
use revcraft_rvt_writer::phase15::{
    CoordinationViewSpec, FabricationDiscipline, FabricationSpoolSpec, FabricationStatus, PointCloudFormat, PointCloudSample,
    PointCloudScanSpec,
};
use revcraft_rvt_writer::{CategoryId, ElementSpec, FeetBox, LevelSpec, RvtWriter};
use serde::{Deserialize, Serialize};

const FT_PER_M: f64 = 1.0 / 0.3048;
const M_PER_FT: f64 = 0.3048;
const MAX_STUDIO_BODY_BYTES: usize = 512 * 1024;
const MAX_STUDIO_ELEMENTS: usize = 10_000;
const MAX_COORD_M: f64 = 10_000.0;
const MIN_DIM_M: f64 = 0.01;
const MAX_DIM_M: f64 = 500.0;

const STUDIO_APP_HTML: &str = include_str!("studio_app.html");
const STUDIO_APP_JS: &str = include_str!("studio_app.js");
const STUDIO_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; frame-ancestors 'none'";

pub const DEFAULT_STUDIO_PROJECT_ID: &str = "studio-showcase";
pub const DEFAULT_VIEW_ID: u32 = 6001;
pub const DEFAULT_SHEET_ID: u32 = 7001;
pub const DEFAULT_SCAN_ID: u32 = 15001;
pub const DEFAULT_PHASE_ID: u32 = 5002;
pub const DEFAULT_COORD_VIEW_ID: u32 = 15021;

fn unix_now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn m_to_ft(m: f64) -> f64 {
    m * FT_PER_M
}

fn ft_to_m(ft: f64) -> f64 {
    ft * M_PER_FT
}

fn is_3d_model_category(cat: CategoryId) -> bool {
    !matches!(
        cat,
        CategoryId::Level
            | CategoryId::Grid
            | CategoryId::Phase
            | CategoryId::View
            | CategoryId::Sheet
            | CategoryId::Viewport
            | CategoryId::DuctSystem
            | CategoryId::PipingSystem
            | CategoryId::ElectricalCircuit
            | CategoryId::Material
            | CategoryId::Schedule
            | CategoryId::Dimension
            | CategoryId::WallTag
            | CategoryId::DoorTag
            | CategoryId::WindowTag
            | CategoryId::RoomTag
            | CategoryId::FurnitureTag
            | CategoryId::GenericModelTag
            | CategoryId::DuctTag
            | CategoryId::PipeTag
            | CategoryId::SketchLines
    )
}

fn category_color_hex(cat: CategoryId) -> &'static str {
    match cat {
        CategoryId::Wall | CategoryId::CurtainPanel => "#cbd5e1",
        CategoryId::Floor | CategoryId::Ceiling | CategoryId::Roof => "#64748b",
        CategoryId::Door => "#f59e0b",
        CategoryId::Window => "#38bdf8",
        CategoryId::Column | CategoryId::Beam | CategoryId::Rebar => "#818cf8",
        CategoryId::Pipe | CategoryId::FabricationPipework => "#10b981",
        CategoryId::Duct | CategoryId::FabricationDuctwork => "#22d3ee",
        CategoryId::CableTray => "#a78bfa",
        _ => "#94a3b8",
    }
}

/// Shared application state uniting live `RvtWriter` authoring and `WorkshareServerState` cloud collaboration.
#[derive(Clone)]
pub struct StudioState {
    pub project_id: String,
    pub writer: Arc<RwLock<RvtWriter>>,
    pub workshare: WorkshareServerState,
}

impl StudioState {
    /// Creates a live dual-engine Studio state backed by SQLite WAL + SHA-256 blob store
    /// and pre-seeded with a multi-discipline Phases 1–15 showcase building.
    pub fn new_showcase(
        project_id: impl Into<String>,
        admin_user: impl Into<String>,
        store: SqliteWorkshareStore,
        auth: AuthConfig,
        blobs: SnapshotBlobStore,
    ) -> Result<Self, WorkshareError> {
        let project_id = project_id.into();
        let admin_user = admin_user.into();
        let now = unix_now_s();
        let writer = build_showcase_writer();

        if store.load_project(&project_id).is_err() {
            store.create_project(&project_id, "RevCraft Studio Showcase", &admin_user, &["Architecture", "Structure", "MEP"], now)?;
            let _ = store.create_issue(
                &project_id,
                &admin_user,
                CreateIssueInput {
                    title: "Overhead Chilled Water Pipe vs Main Beam Clearance".to_string(),
                    description: "Pipe #2012 intersects Structural Beam #2010 at z=2.75m; route below 2.40m.".to_string(),
                    kind: IssueKind::Clash,
                    priority: IssuePriority::High,
                    assignee: Some(admin_user.clone()),
                    due_date: None,
                    viewpoint: None,
                    element_ids: vec!["el-2010".to_string(), "el-2012".to_string()],
                },
                now,
            );
        }

        let workshare = WorkshareServerState::with_blob_store(store, auth, blobs);
        Ok(Self { project_id, writer: Arc::new(RwLock::new(writer)), workshare })
    }
}

/// Constructs a clean-room multi-discipline showcase building exercising `revcraft-rvt-writer` Phases 1–15.
pub fn build_showcase_writer() -> RvtWriter {
    let mut w = RvtWriter::new_project(2026, "revcraft_studio_showcase.rvt");
    w.add_level(LevelSpec { id: 1001, name: "Level 1".to_string(), elevation_feet: 0.0, building_story: true });
    w.add_level(LevelSpec { id: 1002, name: "Level 2".to_string(), elevation_feet: m_to_ft(3.6), building_story: true });

    let _ = w.add_grid(GridSpec {
        id: 4001,
        label: "A".to_string(),
        curve: GridCurve::Straight { start_m: [0.0, -1.0], end_m: [0.0, 9.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: false,
        end_bubble: true,
        partition_id: None,
    });
    let _ = w.add_grid(GridSpec {
        id: 4002,
        label: "B".to_string(),
        curve: GridCurve::Straight { start_m: [10.0, -1.0], end_m: [10.0, 9.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: false,
        end_bubble: true,
        partition_id: None,
    });
    let _ = w.add_grid(GridSpec {
        id: 4003,
        label: "1".to_string(),
        curve: GridCurve::Straight { start_m: [-1.0, 0.0], end_m: [11.0, 0.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: true,
        end_bubble: false,
        partition_id: None,
    });
    let _ = w.add_grid(GridSpec {
        id: 4004,
        label: "2".to_string(),
        curve: GridCurve::Straight { start_m: [-1.0, 8.0], end_m: [11.0, 8.0] },
        bottom_m: 0.0,
        top_m: 4.0,
        start_bubble: true,
        end_bubble: false,
        partition_id: None,
    });

    let _ = w.add_phase(PhaseSpec { id: 5001, name: "Existing".to_string(), description: "Existing core shell".to_string() });
    let _ = w.add_phase(PhaseSpec { id: 5002, name: "Renovation".to_string(), description: "2026 tenant fit-out".to_string() });
    let _ = w.add_phase(PhaseSpec { id: 5003, name: "Future".to_string(), description: "Phase 2 penthouse".to_string() });

    // Ground slab (Floor 2000)
    w.add_element(ElementSpec {
        id: 2000,
        category: CategoryId::Floor,
        placed: true,
        bbox: FeetBox { min: [0.0, 0.0, m_to_ft(-0.25)], max: [m_to_ft(10.0), m_to_ft(8.0), 0.0] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2000, 5001, None);

    // Perimeter Walls (2001 South, 2002 North, 2003 West Existing->Demolished, 2004 New Partition)
    w.add_element(ElementSpec {
        id: 2001,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [0.0, m_to_ft(-0.15), 0.0], max: [m_to_ft(10.0), m_to_ft(0.15), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2001, 5001, None);

    w.add_element(ElementSpec {
        id: 2002,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [0.0, m_to_ft(7.85), 0.0], max: [m_to_ft(10.0), m_to_ft(8.15), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2002, 5001, None);

    w.add_element(ElementSpec {
        id: 2003,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(4.0), m_to_ft(0.2), 0.0], max: [m_to_ft(4.2), m_to_ft(4.5), m_to_ft(3.2)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2003, 5001, Some(5002));

    w.add_element(ElementSpec {
        id: 2004,
        category: CategoryId::Wall,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(6.5), m_to_ft(0.2), 0.0], max: [m_to_ft(6.7), m_to_ft(7.8), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2004, 5002, None);

    // Structural Columns (2008, 2009) & Beam (2010)
    w.add_element(ElementSpec {
        id: 2008,
        category: CategoryId::Column,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(0.2), m_to_ft(3.8), 0.0], max: [m_to_ft(0.6), m_to_ft(4.2), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2008, 5001, None);

    w.add_element(ElementSpec {
        id: 2009,
        category: CategoryId::Column,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(9.4), m_to_ft(3.8), 0.0], max: [m_to_ft(9.8), m_to_ft(4.2), m_to_ft(3.4)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2009, 5001, None);

    w.add_element(ElementSpec {
        id: 2010,
        category: CategoryId::Beam,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(0.6), m_to_ft(3.85), m_to_ft(2.6)], max: [m_to_ft(9.4), m_to_ft(4.15), m_to_ft(3.0)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2010, 5002, None);

    // MEP Piping (2011 clear, 2012 intentional clash with Beam 2010) & Supply Duct (2013)
    w.add_element(ElementSpec {
        id: 2011,
        category: CategoryId::Pipe,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(2.0), m_to_ft(1.0), m_to_ft(2.15)], max: [m_to_ft(2.15), m_to_ft(7.0), m_to_ft(2.3)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2011, 5002, None);

    w.add_element(ElementSpec {
        id: 2012,
        category: CategoryId::Pipe,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(5.0), m_to_ft(2.0), m_to_ft(2.7)], max: [m_to_ft(5.15), m_to_ft(5.5), m_to_ft(2.85)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2012, 5002, None);

    w.add_element(ElementSpec {
        id: 2013,
        category: CategoryId::Duct,
        placed: true,
        bbox: FeetBox { min: [m_to_ft(1.0), m_to_ft(6.0), m_to_ft(2.4)], max: [m_to_ft(9.0), m_to_ft(6.45), m_to_ft(2.85)] },
        refs: vec![1001],
    });
    let _ = w.assign_element_phase(2013, 5002, None);

    // 2D Floor Plan View & Sheet
    let _ = w.add_view(ViewSpec {
        id: DEFAULT_VIEW_ID,
        name: "Level 1 Coordination Plan".to_string(),
        kind: ViewKind::FloorPlan,
        discipline: ViewDiscipline::Coordination,
        scale: 100,
        level_id: Some(1001),
        phase_id: Some(DEFAULT_PHASE_ID),
        crop_box_m: Some(([-1.0, -1.0, 0.0], [11.0, 9.0, 4.0])),
    });
    let _ = w.add_sheet(SheetSpec {
        id: DEFAULT_SHEET_ID,
        sheet_number: "A101".to_string(),
        sheet_name: "Level 1 Coordination & Fit-Out".to_string(),
        title_block_name: "A2 Metric".to_string(),
        width_mm: 594.0,
        height_mm: 420.0,
        viewports: vec![ViewportPlacementSpec {
            id: 7011,
            view_id: DEFAULT_VIEW_ID,
            detail_number: "1".to_string(),
            title_on_sheet: "Level 1 Coordination Plan".to_string(),
            center_mm: [297.0, 210.0],
        }],
    });

    // Phase 14: 4D CPM Schedule & 5D QTO Cost Rates
    w.add_cost_rate(CostRateSpec {
        id: 14001,
        classification_code: "03-30-00".to_string(),
        description: "Architectural Walls".to_string(),
        category: CategoryId::Wall,
        unit: QtoUnit::SquareMeter,
        unit_cost: 240.0,
        currency: "USD".to_string(),
        waste_factor_pct: 5.0,
    });
    w.add_cost_rate(CostRateSpec {
        id: 14002,
        classification_code: "05-12-00".to_string(),
        description: "Structural Steel Framing".to_string(),
        category: CategoryId::Beam,
        unit: QtoUnit::LinearMeter,
        unit_cost: 420.0,
        currency: "USD".to_string(),
        waste_factor_pct: 3.0,
    });
    w.add_schedule_task_4d(ScheduleTask4DSpec {
        id: 14010,
        wbs_code: "1.1".to_string(),
        name: "Structural Steel Erection".to_string(),
        phase_id: Some(DEFAULT_PHASE_ID),
        start_day: 0,
        duration_days: 10,
        predecessor_task_ids: vec![],
        element_ids: vec![2010],
        percent_complete: 100.0,
    });
    w.add_schedule_task_4d(ScheduleTask4DSpec {
        id: 14011,
        wbs_code: "1.2".to_string(),
        name: "Interior Partitions & MEP Rough-In".to_string(),
        phase_id: Some(DEFAULT_PHASE_ID),
        start_day: 10,
        duration_days: 14,
        predecessor_task_ids: vec![14010],
        element_ids: vec![2004, 2011, 2012, 2013],
        percent_complete: 45.0,
    });

    // Phase 15: Scan-to-BIM Point Cloud, Fabrication Spools & Coordination View
    w.add_point_cloud_scan(PointCloudScanSpec {
        id: DEFAULT_SCAN_ID,
        name: "L1 Terrestrial LiDAR Scan".to_string(),
        format: PointCloudFormat::E57,
        source_path: "scans/l1_showcase.e57".to_string(),
        registration: Transform3D::identity(),
        voxel_size_m: 0.25,
        samples: vec![
            PointCloudSample { position_m: [2.0, -0.15, 1.5], intensity: 4000, classification: 6 },
            PointCloudSample { position_m: [5.0, -0.16, 1.5], intensity: 4100, classification: 6 },
            PointCloudSample { position_m: [8.0, -0.20, 1.5], intensity: 3800, classification: 6 },
            PointCloudSample { position_m: [6.5, 4.0, 1.7], intensity: 4300, classification: 6 },
        ],
    });
    w.add_fabrication_spool(FabricationSpoolSpec {
        id: 15010,
        spool_code: "STL-B1".to_string(),
        name: "Primary Roof Girder".to_string(),
        discipline: FabricationDiscipline::StructuralSteel,
        status: FabricationStatus::IssuedForFab,
        material_grade: "ASTM A992".to_string(),
        member_element_ids: vec![2010],
        shop_weld_count: 8,
        field_weld_count: 4,
        unit_weight_kg_per_m: 58.0,
    });
    w.add_fabrication_spool(FabricationSpoolSpec {
        id: 15011,
        spool_code: "PIP-CHW-01".to_string(),
        name: "Chilled Water Mains".to_string(),
        discipline: FabricationDiscipline::Piping,
        status: FabricationStatus::InShop,
        material_grade: "ASTM A53 Gr B".to_string(),
        member_element_ids: vec![2011, 2012],
        shop_weld_count: 6,
        field_weld_count: 4,
        unit_weight_kg_per_m: 15.2,
    });
    w.add_coordination_view(CoordinationViewSpec {
        id: DEFAULT_COORD_VIEW_ID,
        name: "Struct-MEP Overhead Check".to_string(),
        view_id: DEFAULT_VIEW_ID,
        phase_id: Some(DEFAULT_PHASE_ID),
        clearance_tolerance_m: 0.02,
        discipline_categories: vec![CategoryId::Beam, CategoryId::Pipe, CategoryId::Duct],
    });

    w
}

/// Builds the unified Axum router serving:
/// - `GET /`: Interactive 3D BIM Studio Web/Desktop UI (zero CDN, strict CSP)
/// - `/api/studio/*`: Authenticated dual-engine BIM authoring, exports, analytics & cloud sync
/// - `/healthz`, `/v1/*`: Full merged `revcraft-cloud-workshare` REST + WebSocket API
pub fn build_studio_router(state: StudioState) -> Router {
    let workshare_router = build_workshare_router(state.workshare.clone());
    let studio_routes = Router::new()
        .route("/", get(serve_studio_html))
        .route("/app.js", get(serve_studio_js))
        .route("/api/studio/health", get(studio_health))
        .route("/api/studio/scene", get(get_studio_scene))
        .route("/api/studio/elements", post(create_studio_element))
        .route("/api/studio/export/rvt", get(export_studio_rvt))
        .route("/api/studio/export/ifc4", get(export_studio_ifc4))
        .route("/api/studio/export/dxf", get(export_studio_dxf))
        .route("/api/studio/export/svg", get(export_studio_svg))
        .route("/api/studio/export/cobie", get(export_studio_cobie))
        .route("/api/studio/analytics/summary", get(get_studio_analytics))
        .route("/api/studio/cloud/status", get(get_cloud_status))
        .route("/api/studio/cloud/sync", post(sync_studio_to_cloud))
        .layer(DefaultBodyLimit::max(MAX_STUDIO_BODY_BYTES))
        .with_state(state);

    studio_routes.merge(workshare_router)
}

fn require_studio_role(state: &StudioState, headers: &HeaderMap, min_role: Role) -> Result<AuthenticatedPrincipal, (StatusCode, String)> {
    let auth_hdr = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let api_key_hdr = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    let principal = state
        .workshare
        .auth
        .authenticate(auth_hdr, api_key_hdr, unix_now_s())
        .map_err(|e| (StatusCode::UNAUTHORIZED, format!("authentication failed: {e}")))?;
    principal.check_project_scope(&state.project_id).map_err(|e| (StatusCode::FORBIDDEN, format!("project scope denied: {e}")))?;
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("project load failed: {e}")))?;
    let role = project
        .members
        .get(&principal.user)
        .copied()
        .ok_or_else(|| (StatusCode::FORBIDDEN, format!("actor '{}' is not a project member", principal.user)))?;
    let allowed = match min_role {
        Role::Viewer => true,
        Role::Reviewer => matches!(role, Role::Reviewer | Role::Editor | Role::Admin),
        Role::Editor => matches!(role, Role::Editor | Role::Admin),
        Role::Admin => matches!(role, Role::Admin),
    };
    if !allowed {
        return Err((StatusCode::FORBIDDEN, format!("role {role:?} insufficient; requires {min_role:?}")));
    }
    Ok(principal)
}

async fn serve_studio_html() -> Response {
    let mut res = (StatusCode::OK, STUDIO_APP_HTML).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(HeaderName::from_static("content-security-policy"), HeaderValue::from_static(STUDIO_CSP));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    h.insert(HeaderName::from_static("x-frame-options"), HeaderValue::from_static("DENY"));
    h.insert(HeaderName::from_static("cache-control"), HeaderValue::from_static("no-store"));
    res
}

async fn serve_studio_js() -> Response {
    let mut res = (StatusCode::OK, STUDIO_APP_JS).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    h.insert(HeaderName::from_static("cache-control"), HeaderValue::from_static("no-store"));
    res
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioHealthResponse {
    pub status: String,
    pub engine: String,
    pub version: String,
    pub project_id: String,
}

async fn studio_health(State(state): State<StudioState>) -> Json<StudioHealthResponse> {
    Json(StudioHealthResponse {
        status: "ok".to_string(),
        engine: "revcraft-studio-ui".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        project_id: state.project_id,
    })
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SceneElementDto {
    pub id: u32,
    pub category: String,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub color_hex: String,
    pub phase_created: Option<String>,
    pub phase_demolished: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioSceneResponse {
    pub project_name: String,
    pub revit_release: u32,
    pub level_count: usize,
    pub grid_count: usize,
    pub elements: Vec<SceneElementDto>,
    pub point_cloud_samples_m: Vec<[f64; 3]>,
}

async fn get_studio_scene(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<StudioSceneResponse>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    let phase_names: BTreeMap<u32, String> = w.phases.iter().map(|p| (p.id, p.name.clone())).collect();
    let elem_phases: BTreeMap<u32, (Option<String>, Option<String>)> = w
        .element_phases
        .iter()
        .map(|ep| {
            let c = phase_names.get(&ep.created_phase_id).cloned();
            let d = ep.demolished_phase_id.and_then(|did| phase_names.get(&did).cloned());
            (ep.element_id, (c, d))
        })
        .collect();

    let elements = w
        .elements
        .iter()
        .filter(|e| e.placed && is_3d_model_category(e.category))
        .map(|e| {
            let (pc, pd) = elem_phases.get(&e.id).cloned().unwrap_or((None, None));
            SceneElementDto {
                id: e.id,
                category: format!("{:?}", e.category),
                bbox_min_m: [ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])],
                bbox_max_m: [ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])],
                color_hex: category_color_hex(e.category).to_string(),
                phase_created: pc,
                phase_demolished: pd,
            }
        })
        .collect();

    let mut point_cloud_samples_m = Vec::new();
    for scan in &w.point_clouds {
        for s in &scan.samples {
            point_cloud_samples_m.push(scan.registration.transform_point_m(s.position_m));
        }
    }

    Ok(Json(StudioSceneResponse {
        project_name: w.info.last_save_path.clone(),
        revit_release: w.info.release,
        level_count: w.levels.len(),
        grid_count: w.grids.len(),
        elements,
        point_cloud_samples_m,
    }))
}

#[derive(Debug, Deserialize)]
pub struct CreateElementRequest {
    pub id: Option<u32>,
    pub category: String,
    pub level_id: Option<u32>,
    pub x_m: f64,
    pub y_m: f64,
    pub z_m: f64,
    pub length_x_m: f64,
    pub width_y_m: f64,
    pub height_z_m: f64,
}

fn parse_supported_category(raw: &str) -> Result<CategoryId, (StatusCode, String)> {
    match raw.trim() {
        "Wall" => Ok(CategoryId::Wall),
        "Floor" => Ok(CategoryId::Floor),
        "Roof" => Ok(CategoryId::Roof),
        "Door" => Ok(CategoryId::Door),
        "Window" => Ok(CategoryId::Window),
        "Column" => Ok(CategoryId::Column),
        "Beam" => Ok(CategoryId::Beam),
        "Pipe" => Ok(CategoryId::Pipe),
        "Duct" => Ok(CategoryId::Duct),
        other => Err((StatusCode::BAD_REQUEST, format!("unsupported category '{other}'"))),
    }
}

fn validate_coord(name: &str, v: f64) -> Result<(), (StatusCode, String)> {
    if !v.is_finite() || !(-MAX_COORD_M..=MAX_COORD_M).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite within [-{MAX_COORD_M}, {MAX_COORD_M}]")));
    }
    Ok(())
}

fn validate_dim(name: &str, v: f64) -> Result<(), (StatusCode, String)> {
    if !v.is_finite() || !(MIN_DIM_M..=MAX_DIM_M).contains(&v) {
        return Err((StatusCode::BAD_REQUEST, format!("{name} must be finite within [{MIN_DIM_M}, {MAX_DIM_M}]")));
    }
    Ok(())
}

async fn create_studio_element(
    State(state): State<StudioState>,
    headers: HeaderMap,
    Json(req): Json<CreateElementRequest>,
) -> Result<(StatusCode, Json<SceneElementDto>), (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Editor)?;
    let category = parse_supported_category(&req.category)?;
    validate_coord("x_m", req.x_m)?;
    validate_coord("y_m", req.y_m)?;
    validate_coord("z_m", req.z_m)?;
    validate_dim("length_x_m", req.length_x_m)?;
    validate_dim("width_y_m", req.width_y_m)?;
    validate_dim("height_z_m", req.height_z_m)?;

    let mut w = state.writer.write().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    if w.elements.len() >= MAX_STUDIO_ELEMENTS {
        return Err((StatusCode::BAD_REQUEST, format!("element limit ({MAX_STUDIO_ELEMENTS}) reached")));
    }
    let level_id = req.level_id.unwrap_or(1001);
    if !w.levels.iter().any(|l| l.id == level_id) {
        return Err((StatusCode::BAD_REQUEST, format!("level_id {level_id} not found")));
    }
    let new_id = match req.id {
        Some(0) => return Err((StatusCode::BAD_REQUEST, "id must be non-zero".to_string())),
        Some(id) => {
            if w.elements.iter().any(|e| e.id == id) {
                return Err((StatusCode::CONFLICT, format!("element id {id} already exists")));
            }
            id
        }
        None => w.elements.iter().map(|e| e.id).max().unwrap_or(2000).saturating_add(1),
    };

    let min_m = [req.x_m, req.y_m, req.z_m];
    let max_m = [req.x_m + req.length_x_m, req.y_m + req.width_y_m, req.z_m + req.height_z_m];
    w.add_element(ElementSpec {
        id: new_id,
        category,
        placed: true,
        bbox: FeetBox {
            min: [m_to_ft(min_m[0]), m_to_ft(min_m[1]), m_to_ft(min_m[2])],
            max: [m_to_ft(max_m[0]), m_to_ft(max_m[1]), m_to_ft(max_m[2])],
        },
        refs: vec![u64::from(level_id)],
    });
    let _ = w.assign_element_phase(new_id, DEFAULT_PHASE_ID, None);
    let phase_created = w.phases.iter().find(|p| p.id == DEFAULT_PHASE_ID).map(|p| p.name.clone());

    Ok((
        StatusCode::CREATED,
        Json(SceneElementDto {
            id: new_id,
            category: format!("{category:?}"),
            bbox_min_m: min_m,
            bbox_max_m: max_m,
            color_hex: category_color_hex(category).to_string(),
            phase_created,
            phase_demolished: None,
        }),
    ))
}

async fn export_studio_rvt(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bytes = w.to_bytes().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("rvt export failed: {e}")))?;
    let digest = sha256_hex(&bytes);
    let mut res = (StatusCode::OK, bytes).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-studio.rvt\""));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    if let Ok(v) = HeaderValue::from_str(&digest) {
        h.insert(HeaderName::from_static("x-revcraft-sha256"), v);
    }
    Ok(res)
}

async fn export_studio_ifc4(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let ifc = w.export_ifc4().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("ifc4 export failed: {e}")))?;
    let mut res = (StatusCode::OK, ifc.step_text).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-studio.ifc\""));
    res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    Ok(res)
}

async fn export_studio_dxf(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let dxf = w.export_plan_dxf(DEFAULT_VIEW_ID).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("dxf export failed: {e}")))?;
    let mut res = (StatusCode::OK, dxf).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"revcraft-plan.dxf\""));
    res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    Ok(res)
}

async fn export_studio_svg(State(state): State<StudioState>, headers: HeaderMap) -> Result<Response, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let svg = w.export_sheet_svg(DEFAULT_SHEET_ID).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("svg export failed: {e}")))?;
    let mut res = (StatusCode::OK, svg).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml; charset=utf-8"));
    res.headers_mut().insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    Ok(res)
}

async fn export_studio_cobie(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<BTreeMap<String, String>>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
    let bundle = w.export_cobie_2_4();
    let sheets = BTreeMap::from([
        ("Facility".to_string(), bundle.facility_csv),
        ("Floor".to_string(), bundle.floor_csv),
        ("Space".to_string(), bundle.space_csv),
        ("Zone".to_string(), bundle.zone_csv),
        ("Type".to_string(), bundle.type_csv),
        ("Component".to_string(), bundle.component_csv),
        ("System".to_string(), bundle.system_csv),
        ("Assembly".to_string(), bundle.assembly_csv),
        ("Attribute".to_string(), bundle.attribute_csv),
        ("Coordinate".to_string(), bundle.coordinate_csv),
    ]);
    Ok(Json(sheets))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioAnalyticsSummary {
    pub schedule_duration_days: u32,
    pub critical_task_count: usize,
    pub qto_total_cost_summary: String,
    pub scan_total_points: usize,
    pub scan_occupied_voxels: usize,
    pub scan_out_of_tolerance_points: usize,
    pub scan_all_within_tolerance: bool,
    pub fabrication_spool_count: usize,
    pub fabrication_piece_count: usize,
    pub fabrication_total_length_m: f64,
    pub fabrication_total_mass_kg: f64,
    pub fabrication_shop_welds: u64,
    pub fabrication_field_welds: u64,
    pub renovation_phase_name: String,
    pub renovation_existing: usize,
    pub renovation_new: usize,
    pub renovation_demolished: usize,
    pub renovation_net_volume_m3: f64,
    pub coordination_checked_elements: usize,
    pub coordination_clash_count: usize,
    pub coordination_clash_free: bool,
}

async fn get_studio_analytics(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioAnalyticsSummary>, (StatusCode, String)> {
    let _ = require_studio_role(&state, &headers, Role::Viewer)?;
    let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;

    let qto = w.evaluate_4d_5d_qto().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("4d/5d qto failed: {e}")))?;
    let scan = w
        .analyze_scan_deviations(DEFAULT_SCAN_ID, 0.02)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("scan analysis failed: {e}")))?;
    let fab = w
        .evaluate_all_fabrication_cut_lists()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("fabrication cut lists failed: {e}")))?;
    let reno = w
        .evaluate_phased_renovation_delta(DEFAULT_PHASE_ID)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("renovation delta failed: {e}")))?;
    let cv = w
        .evaluate_coordination_view(DEFAULT_COORD_VIEW_ID)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("coordination view failed: {e}")))?;

    let cost_summary = qto.totals_by_currency.iter().map(|(cur, amt)| format!("{cur} {amt:.2}")).collect::<Vec<_>>().join(", ");

    Ok(Json(StudioAnalyticsSummary {
        schedule_duration_days: qto.project_duration_days,
        critical_task_count: qto.critical_task_ids.len(),
        qto_total_cost_summary: cost_summary,
        scan_total_points: scan.voxel_summary.total_points,
        scan_occupied_voxels: scan.voxel_summary.occupied_voxels,
        scan_out_of_tolerance_points: scan.total_out_of_tolerance_points,
        scan_all_within_tolerance: scan.all_within_tolerance,
        fabrication_spool_count: fab.spools.len(),
        fabrication_piece_count: fab.total_pieces,
        fabrication_total_length_m: fab.total_length_m,
        fabrication_total_mass_kg: fab.total_mass_kg,
        fabrication_shop_welds: fab.total_shop_welds,
        fabrication_field_welds: fab.total_field_welds,
        renovation_phase_name: reno.target_phase_name,
        renovation_existing: reno.total_existing,
        renovation_new: reno.total_new,
        renovation_demolished: reno.total_demolished,
        renovation_net_volume_m3: reno.total_net_volume_delta_m3,
        coordination_checked_elements: cv.checked_elements,
        coordination_clash_count: cv.findings.len(),
        coordination_clash_free: cv.clash_free,
    }))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioCloudStatus {
    pub project_id: String,
    pub revision: u64,
    pub workset_count: usize,
    pub open_issue_count: usize,
    pub active_presence_count: usize,
    pub artifact_count: usize,
}

async fn get_cloud_status(State(state): State<StudioState>, headers: HeaderMap) -> Result<Json<StudioCloudStatus>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Viewer)?;
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("cloud load failed: {e}")))?;
    let presence = state.workshare.store.list_presence(&state.project_id, &principal.user, unix_now_s()).unwrap_or_default();
    let open_issue_count = project.issues.values().filter(|i| !matches!(i.status, IssueStatus::Closed | IssueStatus::Resolved)).count();
    Ok(Json(StudioCloudStatus {
        project_id: state.project_id,
        revision: project.revision,
        workset_count: project.worksets.len(),
        open_issue_count,
        active_presence_count: presence.len(),
        artifact_count: project.artifacts.len(),
    }))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StudioCloudSyncResponse {
    pub project_id: String,
    pub revision: u64,
    pub rvt_bytes: usize,
    pub rvt_sha256: String,
    pub artifact_id: String,
    pub clash_count: usize,
}

async fn sync_studio_to_cloud(
    State(state): State<StudioState>,
    headers: HeaderMap,
) -> Result<Json<StudioCloudSyncResponse>, (StatusCode, String)> {
    let principal = require_studio_role(&state, &headers, Role::Editor)?;
    let now = unix_now_s();

    let (rvt_bytes, delta_ops) = {
        let w = state.writer.read().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "writer lock poisoned".to_string()))?;
        let bytes = w.to_bytes().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("rvt serialize failed: {e}")))?;
        let mut ops = Vec::with_capacity(w.elements.len());
        for e in w.elements.iter().filter(|e| e.placed && is_3d_model_category(e.category)) {
            let ws = match e.category {
                CategoryId::Column | CategoryId::Beam | CategoryId::Rebar => "Structure",
                CategoryId::Pipe
                | CategoryId::Duct
                | CategoryId::CableTray
                | CategoryId::FabricationPipework
                | CategoryId::FabricationDuctwork => "MEP",
                _ => "Architecture",
            };
            let mut properties = BTreeMap::new();
            properties.insert(
                "bbox_min".to_string(),
                serde_json::json!([ft_to_m(e.bbox.min[0]), ft_to_m(e.bbox.min[1]), ft_to_m(e.bbox.min[2])]),
            );
            properties.insert(
                "bbox_max".to_string(),
                serde_json::json!([ft_to_m(e.bbox.max[0]), ft_to_m(e.bbox.max[1]), ft_to_m(e.bbox.max[2])]),
            );
            ops.push(DeltaOp::Upsert {
                id: format!("el-{}", e.id),
                workset: ws.to_string(),
                category: format!("{:?}", e.category),
                properties,
            });
        }
        (bytes, ops)
    };

    let rvt_sha256 = sha256_hex(&rvt_bytes);
    let rvt_len = rvt_bytes.len();
    let project = state
        .workshare
        .store
        .load_project(&state.project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("cloud load failed: {e}")))?;

    let mut borrowed_worksets: Vec<&'static str> = Vec::with_capacity(3);
    for ws in ["Architecture", "Structure", "MEP"] {
        if let Err(e) = state.workshare.store.borrow_workset(&state.project_id, &principal.user, ws, now, 300) {
            for acquired in &borrowed_worksets {
                let _ = state.workshare.store.release_workset(&state.project_id, &principal.user, acquired, false, now);
            }
            return Err((StatusCode::CONFLICT, format!("workset '{ws}' borrow failed: {e}")));
        }
        borrowed_worksets.push(ws);
    }

    let sync_result: Result<StudioCloudSyncResponse, (StatusCode, String)> = (|| {
        let resolutions = BTreeMap::new();
        let short_sha = rvt_sha256.get(..12).unwrap_or(&rvt_sha256);
        let outcome = state
            .workshare
            .store
            .sync_delta(SyncDeltaInput {
                project_id: &state.project_id,
                actor: &principal.user,
                base_revision: project.revision,
                ops: delta_ops,
                resolutions: &resolutions,
                message: format!("RevCraft Studio live sync (rvt sha256: {short_sha})"),
                now_s: now,
            })
            .map_err(|e| (StatusCode::CONFLICT, format!("cloud sync_delta failed: {e}")))?;

        let new_rev = outcome.new_revision;
        if let Some(blobs) = &state.workshare.blobs {
            blobs.put_bytes(&rvt_bytes).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("blob write failed: {e}")))?;
        }
        let art = state
            .workshare
            .store
            .attach_artifact(
                &state.project_id,
                &principal.user,
                AttachArtifactInput {
                    name: format!("revcraft-studio-rev{new_rev}.rvt"),
                    kind: ArtifactKind::Rvt,
                    snapshot_tag: None,
                    package_id: None,
                },
                rvt_sha256.clone(),
                rvt_len,
                now,
            )
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("attach_artifact failed: {e}")))?;

        let matrix = state
            .workshare
            .store
            .compute_clash_matrix(&state.project_id, &principal.user, 0.02)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("clash matrix failed: {e}")))?;

        Ok(StudioCloudSyncResponse {
            project_id: state.project_id.clone(),
            revision: new_rev,
            rvt_bytes: rvt_len,
            rvt_sha256,
            artifact_id: art.id,
            clash_count: matrix.total_clashes,
        })
    })();

    for acquired in &borrowed_worksets {
        let _ = state.workshare.store.release_workset(&state.project_id, &principal.user, acquired, false, now);
    }

    sync_result.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http::{Method, Request};
    use http_body_util::BodyExt;
    use hyper_util::rt::TokioIo;
    use std::net::SocketAddr;
    use tempfile::TempDir;

    struct TestStudio {
        _dir: TempDir,
        addr: SocketAddr,
        state: StudioState,
        admin_tok: String,
        editor_tok: String,
        reviewer_tok: String,
        viewer_tok: String,
        outsider_tok: String,
        wrong_scope_tok: String,
        valid_api_key: String,
        revoked_api_key: String,
    }

    async fn spawn_test_studio() -> TestStudio {
        let dir = TempDir::new().unwrap();
        let store = SqliteWorkshareStore::open(dir.path().join("studio.db")).unwrap();
        let blobs = SnapshotBlobStore::open(dir.path().join("blobs")).unwrap();
        let mut auth = AuthConfig::new(b"0123456789abcdef0123456789abcdef".to_vec()).unwrap();
        let now = unix_now_s();

        let valid_api_key = "revcraft_live_test_api_key_0123456789".to_string();
        let revoked_api_key = "revcraft_revoked_test_api_key_0123456".to_string();
        auth.register_api_key(&valid_api_key, "studio-viewer", None, None).unwrap();
        auth.register_api_key(&revoked_api_key, "studio-viewer", None, None).unwrap();
        assert!(auth.revoke_api_key(&revoked_api_key));

        let admin_tok = auth.issue_jwt("studio-admin", 3600, now, None).unwrap();
        let editor_tok = auth.issue_jwt("studio-editor", 3600, now, None).unwrap();
        let reviewer_tok = auth.issue_jwt("studio-reviewer", 3600, now, None).unwrap();
        let viewer_tok = auth.issue_jwt("studio-viewer", 3600, now, None).unwrap();
        let outsider_tok = auth.issue_jwt("studio-outsider", 3600, now, None).unwrap();
        let wrong_scope_tok = auth.issue_jwt("studio-admin", 3600, now, Some(vec!["other-project".to_string()])).unwrap();

        let state = StudioState::new_showcase(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", store, auth, blobs).unwrap();
        state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-editor", Role::Editor, now).unwrap();
        state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-reviewer", Role::Reviewer, now).unwrap();
        state.workshare.store.set_member_role(DEFAULT_STUDIO_PROJECT_ID, "studio-admin", "studio-viewer", Role::Viewer, now).unwrap();

        let router = build_studio_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        TestStudio {
            _dir: dir,
            addr,
            state,
            admin_tok,
            editor_tok,
            reviewer_tok,
            viewer_tok,
            outsider_tok,
            wrong_scope_tok,
            valid_api_key,
            revoked_api_key,
        }
    }

    async fn http_call_with_headers(
        addr: SocketAddr,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        api_key: Option<&str>,
        json_body: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = Request::builder().method(method).uri(path).header(header::HOST, addr.to_string());
        if let Some(t) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if let Some(k) = api_key {
            builder = builder.header("x-api-key", k);
        }
        let req = if let Some(b) = json_body {
            builder.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())).unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let res = sender.send_request(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, headers, bytes)
    }

    async fn http_call(
        addr: SocketAddr,
        method: Method,
        path: &str,
        token: Option<&str>,
        json_body: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        http_call_with_headers(addr, method, path, token, None, json_body).await
    }

    #[tokio::test]
    async fn studio_ui_html_js_csp_and_route_parity_served_cleanly() {
        let s = spawn_test_studio().await;
        let (status, headers, body) = http_call(s.addr, Method::GET, "/", None, None).await;
        assert_eq!(status, StatusCode::OK);
        let csp = headers.get("content-security-policy").unwrap().to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("script-src 'self';"));
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
        assert_eq!(headers.get("cache-control").unwrap(), "no-store");
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains("RevCraft Studio"));
        assert!(html.contains(r#"<script src="/app.js" defer></script>"#));
        assert!(!html.contains("https://"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("innerHTML"));
        assert!(!html.contains("onclick="));
        assert!(!html.contains("onchange="));
        for cat in ["Wall", "Floor", "Roof", "Door", "Window", "Column", "Beam", "Pipe", "Duct"] {
            assert!(html.contains(&format!(r#"value="{cat}""#)), "missing category option {cat}");
        }

        let (js_status, js_headers, js_body) = http_call(s.addr, Method::GET, "/app.js", None, None).await;
        assert_eq!(js_status, StatusCode::OK);
        assert!(js_headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/javascript"));
        assert_eq!(js_headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(js_headers.get("cache-control").unwrap(), "no-store");
        let js = String::from_utf8(js_body).unwrap();
        assert!(!js.contains("innerHTML"));
        assert!(!js.contains("https://"));
        assert!(!js.contains("http://"));
        for route in [
            "/api/studio/scene",
            "/api/studio/analytics/summary",
            "/api/studio/cloud/status",
            "/api/studio/elements",
            "/api/studio/cloud/sync",
            "/api/studio/export/svg",
            "/api/studio/export/",
        ] {
            assert!(js.contains(route), "expected route '{route}' in studio_app.js");
        }

        let (h_status, _, h_body) = http_call(s.addr, Method::GET, "/api/studio/health", None, None).await;
        assert_eq!(h_status, StatusCode::OK);
        let h: StudioHealthResponse = serde_json::from_slice(&h_body).unwrap();
        assert_eq!(h.status, "ok");
        assert_eq!(h.engine, "revcraft-studio-ui");

        // Merged revcraft-cloud-workshare /healthz route is live
        let (ws_health, _, _) = http_call(s.addr, Method::GET, "/healthz", None, None).await;
        assert_eq!(ws_health, StatusCode::OK);
    }

    #[tokio::test]
    async fn studio_rbac_enforces_jwt_api_key_scope_and_role_boundaries() {
        let s = spawn_test_studio().await;

        // Unauthenticated & bad JWT rejected with 401
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some("bad.jwt.token"), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // X-API-Key: valid succeeds (200), invalid & revoked rejected (401)
        let (st, _, _) = http_call_with_headers(s.addr, Method::GET, "/api/studio/scene", None, Some(&s.valid_api_key), None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = http_call_with_headers(s.addr, Method::GET, "/api/studio/scene", None, Some("invalid_key_1234567890"), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = http_call_with_headers(s.addr, Method::GET, "/api/studio/scene", None, Some(&s.revoked_api_key), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // Project-scoped JWT mismatch and non-member rejected with 403
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.wrong_scope_tok), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.outsider_tok), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Viewer can read scene, analytics, cloud status, and all 5 exports
        for path in [
            "/api/studio/scene",
            "/api/studio/analytics/summary",
            "/api/studio/cloud/status",
            "/api/studio/export/rvt",
            "/api/studio/export/ifc4",
            "/api/studio/export/dxf",
            "/api/studio/export/svg",
            "/api/studio/export/cobie",
        ] {
            let (st, _, _) = http_call(s.addr, Method::GET, path, Some(&s.viewer_tok), None).await;
            assert_eq!(st, StatusCode::OK, "Viewer should read {path}");
        }

        // Viewer and Reviewer are forbidden (403) from mutating elements or syncing to cloud
        let payload = r#"{"category":"Wall","x_m":1.0,"y_m":1.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#;
        for tok in [&s.viewer_tok, &s.reviewer_tok] {
            let (st, _, _) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(tok), None).await;
            assert_eq!(st, StatusCode::OK);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(tok), Some(payload)).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(tok), None).await;
            assert_eq!(st, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn studio_end_to_end_scene_authoring_exports_analytics_and_cloud_sync() {
        let s = spawn_test_studio().await;

        // 1. Live 3D scene
        let (st, _, body) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let scene: StudioSceneResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(scene.elements.len(), 11);
        assert_eq!(scene.point_cloud_samples_m.len(), 4);

        // 2. Parametric element authoring (Editor role permitted)
        let payload = r#"{"category":"Column","x_m":3.0,"y_m":3.0,"z_m":0.0,"length_x_m":0.4,"width_y_m":0.4,"height_z_m":3.4}"#;
        let (st, _, body) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.editor_tok), Some(payload)).await;
        assert_eq!(st, StatusCode::CREATED);
        let created: SceneElementDto = serde_json::from_slice(&body).unwrap();
        assert_eq!(created.category, "Column");
        assert_eq!(created.phase_created.as_deref(), Some("Renovation"));
        let (_, _, body2) = http_call(s.addr, Method::GET, "/api/studio/scene", Some(&s.admin_tok), None).await;
        let scene2: StudioSceneResponse = serde_json::from_slice(&body2).unwrap();
        assert_eq!(scene2.elements.len(), 12);

        // 3. Live .rvt, IFC4, DXF R12, SVG 1.1, and COBie 2.4 exports
        let (st, headers, rvt_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/rvt", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(&rvt_bytes[..8], &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        assert_eq!(headers.get("x-revcraft-sha256").unwrap().to_str().unwrap(), sha256_hex(&rvt_bytes));

        let (st, _, ifc_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/ifc4", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let ifc_text = String::from_utf8(ifc_bytes).unwrap();
        assert!(ifc_text.starts_with("ISO-10303-21;"));
        assert!(ifc_text.contains("IFC4"));

        let (st, _, dxf_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/dxf", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let dxf_text = String::from_utf8(dxf_bytes).unwrap();
        assert!(dxf_text.contains("AC1009"));
        assert!(dxf_text.contains("$MEASUREMENT"));

        let (st, _, svg_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/svg", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8(svg_bytes).unwrap().contains("<svg"));

        let (st, _, cobie_bytes) = http_call(s.addr, Method::GET, "/api/studio/export/cobie", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let sheets: BTreeMap<String, String> = serde_json::from_slice(&cobie_bytes).unwrap();
        assert_eq!(sheets.len(), 10);
        assert!(sheets.contains_key("Facility"));
        assert!(sheets.contains_key("Component"));

        // 4. Live Phases 14 & 15 analytics
        let (st, _, a_body) = http_call(s.addr, Method::GET, "/api/studio/analytics/summary", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let a: StudioAnalyticsSummary = serde_json::from_slice(&a_body).unwrap();
        assert_eq!(a.schedule_duration_days, 24);
        assert_eq!(a.scan_total_points, 4);
        assert_eq!(a.fabrication_spool_count, 2);
        assert_eq!(a.renovation_phase_name, "Renovation");
        assert_eq!(a.coordination_clash_count, 1);
        assert!(!a.coordination_clash_free);

        // 5. Live Cloud Workshare Sync #1 -> revision 1 + clash_count == 7 + leases released
        let (st, _, s_body) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let synced: StudioCloudSyncResponse = serde_json::from_slice(&s_body).unwrap();
        assert_eq!(synced.revision, 1);
        assert!(synced.rvt_bytes > 1024);
        assert!(!synced.artifact_id.is_empty());
        assert_eq!(synced.clash_count, 7);

        // Verify leases were released: another editor can borrow MEP, which then causes 409 Conflict on admin sync
        let now = unix_now_s();
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", now, 300).unwrap();
        let (st_locked, _, _) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.admin_tok), None).await;
        assert_eq!(st_locked, StatusCode::CONFLICT);
        // Verify admin's partial Architecture/Structure leases were rolled back on conflict
        s.state.workshare.store.borrow_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", now, 300).unwrap();
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "Architecture", false, now).unwrap();
        s.state.workshare.store.release_workset(DEFAULT_STUDIO_PROJECT_ID, "studio-editor", "MEP", false, now).unwrap();

        // 6. Repeated Cloud Workshare Sync #2 -> revision 2
        let (st2, _, s_body2) = http_call(s.addr, Method::POST, "/api/studio/cloud/sync", Some(&s.admin_tok), None).await;
        assert_eq!(st2, StatusCode::OK);
        let synced2: StudioCloudSyncResponse = serde_json::from_slice(&s_body2).unwrap();
        assert_eq!(synced2.revision, 2);
        assert_eq!(synced2.clash_count, 7);

        let (st, _, rev_body) = http_call(s.addr, Method::GET, "/v1/projects/studio-showcase/revisions", Some(&s.admin_tok), None).await;
        assert_eq!(st, StatusCode::OK);
        let rev_text = String::from_utf8(rev_body).unwrap();
        assert!(rev_text.contains("RevCraft Studio live sync"));
    }

    #[tokio::test]
    async fn studio_negative_and_adversarial_element_validation() {
        let s = spawn_test_studio().await;
        let bad_cases = [
            // Unsupported category
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Spaceship","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":1.0,"width_y_m":1.0,"height_z_m":1.0}"#,
            ),
            // Out-of-range coord (> 10_000)
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":10000.1,"y_m":0.0,"z_m":0.0,"length_x_m":1.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Zero/negative/too-small/too-large dimensions
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":0.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":0.005,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":500.1,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":-1.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Unknown level_id
            (
                StatusCode::BAD_REQUEST,
                r#"{"category":"Wall","level_id":9999,"x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Zero element id
            (
                StatusCode::BAD_REQUEST,
                r#"{"id":0,"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
            // Duplicate existing id 2001
            (
                StatusCode::CONFLICT,
                r#"{"id":2001,"category":"Wall","x_m":0.0,"y_m":0.0,"z_m":0.0,"length_x_m":2.0,"width_y_m":0.2,"height_z_m":3.0}"#,
            ),
        ];
        for (expected, body) in bad_cases {
            let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(body)).await;
            assert_eq!(st, expected, "unexpected status for body: {body}");
        }

        // Exact boundary coordinates (-10_000, +10_000) & min/max dims accepted
        let boundary_ok =
            r#"{"category":"Door","x_m":-10000.0,"y_m":10000.0,"z_m":0.0,"length_x_m":0.01,"width_y_m":500.0,"height_z_m":2.1}"#;
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(boundary_ok)).await;
        assert_eq!(st, StatusCode::CREATED);

        // Oversized body (> 512 KiB) rejected with 413 Payload Too Large
        let huge = format!("{{\"category\":\"{}\"}}", "A".repeat(MAX_STUDIO_BODY_BYTES + 1024));
        let (st, _, _) = http_call(s.addr, Method::POST, "/api/studio/elements", Some(&s.admin_tok), Some(&huge)).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    }
}
