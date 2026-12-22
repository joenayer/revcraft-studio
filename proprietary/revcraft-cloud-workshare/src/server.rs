//! Self-hosted HTTP + WebSocket sync server for RevCraft Cloud Worksharing.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::auth::{AuthConfig, AuthenticatedPrincipal};
use crate::blob_store::{SnapshotBlobStore, sha256_hex};
use crate::sqlite_store::SqliteWorkshareStore;
use crate::{ConflictResolution, DeltaOp, Role, WorkshareError};

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const EVENT_BUS_CAPACITY: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkshareEvent {
    pub project_id: String,
    pub event_type: String,
    pub actor: String,
    pub revision: Option<u64>,
    pub detail: String,
    pub timestamp_s: u64,
}

#[derive(Clone)]
pub struct WorkshareServerState {
    pub store: Arc<SqliteWorkshareStore>,
    pub auth: Arc<AuthConfig>,
    pub blobs: Option<Arc<SnapshotBlobStore>>,
    pub events: broadcast::Sender<WorkshareEvent>,
}

impl WorkshareServerState {
    pub fn new(store: SqliteWorkshareStore, auth: AuthConfig) -> Self {
        let (events, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self { store: Arc::new(store), auth: Arc::new(auth), blobs: None, events }
    }

    pub fn with_blob_store(store: SqliteWorkshareStore, auth: AuthConfig, blobs: SnapshotBlobStore) -> Self {
        let (events, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self { store: Arc::new(store), auth: Arc::new(auth), blobs: Some(Arc::new(blobs)), events }
    }

    fn emit(&self, event: WorkshareEvent) {
        let _ = self.events.send(event);
    }
}

pub fn build_router(state: WorkshareServerState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/projects", post(create_project))
        .route("/v1/projects/{project_id}/model", get(get_live_model))
        .route("/v1/projects/{project_id}/members", post(set_member_role))
        .route("/v1/projects/{project_id}/worksets", post(create_workset))
        .route("/v1/projects/{project_id}/worksets/{workset}/borrow", post(borrow_workset))
        .route("/v1/projects/{project_id}/worksets/{workset}/release", post(release_workset))
        .route("/v1/projects/{project_id}/sync", post(sync_delta))
        .route("/v1/projects/{project_id}/snapshots", post(publish_snapshot))
        .route("/v1/projects/{project_id}/snapshots/{tag}", get(get_snapshot))
        .route("/v1/projects/{project_id}/snapshots/{tag}/blob", get(get_snapshot_blob))
        .route("/v1/projects/{project_id}/events", get(list_events))
        .route("/v1/projects/{project_id}/ws", get(ws_subscribe))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}

fn unix_now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn authenticate_request(
    auth: &AuthConfig,
    headers: &HeaderMap,
    query_token: Option<&str>,
    now_s: u64,
) -> Result<AuthenticatedPrincipal, ApiError> {
    let auth_hdr = headers.get("authorization").and_then(|v| v.to_str().ok());
    let key_hdr = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    if auth_hdr.is_some() || key_hdr.is_some() {
        return auth.authenticate(auth_hdr, key_hdr, now_s).map_err(ApiError::from);
    }
    if let Some(tok) = query_token {
        return auth.verify_jwt(tok.trim(), now_s).map_err(ApiError::from);
    }
    Err(ApiError::from(WorkshareError::Unauthenticated("missing Authorization or X-API-Key header".to_string())))
}

#[derive(Debug)]
struct ApiError(WorkshareError);

impl From<WorkshareError> for ApiError {
    fn from(value: WorkshareError) -> Self {
        Self(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match &self.0 {
            WorkshareError::Persistence(_) => {
                // Never leak internal SQLite, filesystem, or runtime errors to HTTP clients.
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({
                        "code": "internal_persistence_error",
                        "error": "internal persistence error"
                    })),
                )
                    .into_response();
            }
            WorkshareError::Conflicts(cs) => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "code": "conflicts",
                        "error": self.0.to_string(),
                        "conflicts": cs,
                    })),
                )
                    .into_response();
            }
            WorkshareError::WorksetLocked { workset, owner, expires_at_s } => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "code": "workset_locked",
                        "error": self.0.to_string(),
                        "workset": workset,
                        "owner": owner,
                        "expires_at_s": expires_at_s,
                    })),
                )
                    .into_response();
            }
            WorkshareError::InvalidBaseRevision { base, current } => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "code": "invalid_base_revision",
                        "error": self.0.to_string(),
                        "base": base,
                        "current": current,
                    })),
                )
                    .into_response();
            }
            _ => {}
        }
        let (status, code) = match &self.0 {
            WorkshareError::Unauthenticated(_) => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            WorkshareError::Unauthorized { .. } => (StatusCode::FORBIDDEN, "unauthorized"),
            WorkshareError::ProjectNotFound(_) => (StatusCode::NOT_FOUND, "project_not_found"),
            WorkshareError::WorksetNotFound(_) => (StatusCode::NOT_FOUND, "workset_not_found"),
            WorkshareError::SnapshotNotFound(_) => (StatusCode::NOT_FOUND, "snapshot_not_found"),
            WorkshareError::ProjectAlreadyExists(_) => (StatusCode::CONFLICT, "project_already_exists"),
            WorkshareError::WorksetAlreadyExists(_) => (StatusCode::CONFLICT, "workset_already_exists"),
            WorkshareError::SnapshotAlreadyExists(_) => (StatusCode::CONFLICT, "snapshot_already_exists"),
            WorkshareError::WorksetLocked { .. } => (StatusCode::CONFLICT, "workset_locked"),
            WorkshareError::Conflicts(_) => (StatusCode::CONFLICT, "conflicts"),
            WorkshareError::InvalidInput(_) => (StatusCode::BAD_REQUEST, "invalid_input"),
            WorkshareError::InvalidBaseRevision { .. } => (StatusCode::BAD_REQUEST, "invalid_base_revision"),
            WorkshareError::Persistence(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_persistence_error"),
        };
        let body = serde_json::json!({ "code": code, "error": self.0.to_string() });
        (status, Json(body)).into_response()
    }
}

async fn healthz(State(state): State<WorkshareServerState>) -> Result<Json<serde_json::Value>, ApiError> {
    let store = state.store.clone();
    let mode = tokio::task::spawn_blocking(move || store.journal_mode())
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(serde_json::json!({
        "status": "ok",
        "sqlite_journal_mode": mode,
        "blob_store_enabled": state.blobs.is_some()
    })))
}

#[derive(Deserialize)]
struct CreateProjectReq {
    project_id: String,
    name: String,
    #[serde(default)]
    initial_worksets: Vec<String>,
}

async fn create_project(
    State(state): State<WorkshareServerState>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&req.project_id)?;

    let store = state.store.clone();
    let pid = req.project_id.clone();
    let name = req.name.clone();
    let actor = principal.user.clone();
    let worksets = req.initial_worksets;
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = worksets.iter().map(String::as_str).collect();
        store.create_project(&pid, &name, &actor, &refs, now_s)
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;

    state.emit(WorkshareEvent {
        project_id: req.project_id.clone(),
        event_type: "project_created".to_string(),
        actor: principal.user,
        revision: Some(0),
        detail: req.name,
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "project_id": req.project_id }))))
}

async fn get_live_model(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let (revision, elements) = tokio::task::spawn_blocking(move || store.read_live_model(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(serde_json::json!({ "revision": revision, "elements": elements })))
}

#[derive(Deserialize)]
struct SetMemberRoleReq {
    user: String,
    role: Role,
}

async fn set_member_role(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SetMemberRoleReq>,
) -> Result<StatusCode, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let target_user = req.user.clone();
    let role = req.role;
    tokio::task::spawn_blocking(move || store.set_member_role(&pid, &actor, target_user, role, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "member_role_set".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("{}:{:?}", req.user, req.role),
        timestamp_s: now_s,
    });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct CreateWorksetReq {
    name: String,
}

async fn create_workset(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<CreateWorksetReq>,
) -> Result<StatusCode, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let ws = req.name.clone();
    tokio::task::spawn_blocking(move || store.create_workset(&pid, &actor, ws, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "workset_created".to_string(),
        actor: principal.user,
        revision: None,
        detail: req.name,
        timestamp_s: now_s,
    });
    Ok(StatusCode::CREATED)
}

#[derive(Deserialize)]
struct BorrowReq {
    #[serde(default = "default_lease_ttl")]
    lease_ttl_s: u64,
}

fn default_lease_ttl() -> u64 {
    300
}

async fn borrow_workset(
    State(state): State<WorkshareServerState>,
    Path((project_id, workset)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<BorrowReq>,
) -> Result<Json<crate::WorksetLease>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let ws = workset.clone();
    let actor = principal.user.clone();
    let lease = tokio::task::spawn_blocking(move || store.borrow_workset(&pid, &actor, &ws, now_s, req.lease_ttl_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "workset_borrowed".to_string(),
        actor: principal.user,
        revision: None,
        detail: workset,
        timestamp_s: now_s,
    });
    Ok(Json(lease))
}

#[derive(Deserialize, Default)]
struct ReleaseReq {
    #[serde(default)]
    force: bool,
}

async fn release_workset(
    State(state): State<WorkshareServerState>,
    Path((project_id, workset)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<ReleaseReq>,
) -> Result<StatusCode, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let ws = workset.clone();
    let actor = principal.user.clone();
    tokio::task::spawn_blocking(move || store.release_workset(&pid, &actor, &ws, req.force, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "workset_released".to_string(),
        actor: principal.user,
        revision: None,
        detail: workset,
        timestamp_s: now_s,
    });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct SyncReq {
    base_revision: u64,
    ops: Vec<DeltaOp>,
    #[serde(default)]
    resolutions: BTreeMap<String, ConflictResolution>,
    #[serde(default)]
    message: String,
}

async fn sync_delta(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SyncReq>,
) -> Result<Json<crate::SyncOutcome>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        store.sync_delta(crate::sqlite_store::SyncDeltaInput {
            project_id: &pid,
            actor: &actor,
            base_revision: req.base_revision,
            ops: req.ops,
            resolutions: &req.resolutions,
            message: req.message,
            now_s,
        })
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "delta_synced".to_string(),
        actor: principal.user,
        revision: Some(outcome.new_revision),
        detail: format!("applied={}", outcome.applied_ops),
        timestamp_s: now_s,
    });
    Ok(Json(outcome))
}

#[derive(Deserialize)]
struct PublishSnapshotReq {
    tag: String,
    #[serde(default)]
    notes: String,
}

async fn publish_snapshot(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<PublishSnapshotReq>,
) -> Result<Response, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let blobs = state.blobs.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let tag = req.tag.clone();
    let (snap, blob_sha) = tokio::task::spawn_blocking(move || -> Result<_, WorkshareError> {
        let snap = store.publish_snapshot(&pid, &actor, tag.clone(), req.notes, now_s)?;
        // Best-effort post-commit blob offload: SQLite already durably committed the snapshot,
        // and `GET /snapshots/{tag}/blob` will write-through backfill on demand if offload fails.
        let blob_sha = if let Some(blob_store) = blobs {
            match blob_store.put_snapshot(&snap) {
                Ok(meta) => {
                    if store.record_snapshot_blob(&pid, &tag, &meta.blob_sha256, meta.size_bytes, now_s).is_ok() {
                        Some(meta.blob_sha256)
                    } else {
                        None
                    }
                }
                Err(_) => None,
            }
        } else {
            None
        };
        Ok((snap, blob_sha))
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "snapshot_published".to_string(),
        actor: principal.user,
        revision: Some(snap.revision),
        detail: req.tag,
        timestamp_s: now_s,
    });
    let mut resp = (StatusCode::CREATED, Json(snap)).into_response();
    if let Some(sha) = blob_sha
        && let Ok(hv) = HeaderValue::from_str(&sha)
    {
        resp.headers_mut().insert(HeaderName::from_static("x-revcraft-blob-sha256"), hv);
    }
    Ok(resp)
}

async fn get_snapshot(
    State(state): State<WorkshareServerState>,
    Path((project_id, tag)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<crate::PublishSnapshot>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let snap = tokio::task::spawn_blocking(move || store.read_snapshot(&project_id, &actor, &tag))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(snap))
}

async fn get_snapshot_blob(
    State(state): State<WorkshareServerState>,
    Path((project_id, tag)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let blobs = state.blobs.clone();
    let actor = principal.user;
    let (bytes, sha, source) = tokio::task::spawn_blocking(move || -> Result<_, WorkshareError> {
        // Enforce project membership & snapshot read permission via CentralHub first.
        let snap = store.read_snapshot(&project_id, &actor, &tag)?;
        if let Some(blob_store) = blobs {
            if let Some(recorded_sha) = store.get_snapshot_blob_sha256(&project_id, &tag)? {
                let bytes = blob_store.get_bytes(&recorded_sha)?;
                return Ok((bytes, recorded_sha, "disk"));
            }
            // Write-through backfill if snapshot predated blob store enablement.
            let meta = blob_store.put_snapshot(&snap)?;
            store.record_snapshot_blob(&project_id, &tag, &meta.blob_sha256, meta.size_bytes, now_s)?;
            let bytes = blob_store.get_bytes(&meta.blob_sha256)?;
            return Ok((bytes, meta.blob_sha256, "disk"));
        }
        let bytes = serde_json::to_vec(&snap).map_err(|e| WorkshareError::Persistence(format!("serialize snapshot failed: {e}")))?;
        let sha = sha256_hex(&bytes);
        Ok((bytes, sha, "inline"))
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;

    let mut resp = (StatusCode::OK, bytes).into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(etag) = HeaderValue::from_str(&format!("\"{sha}\"")) {
        h.insert(header::ETAG, etag);
    }
    if let Ok(hv) = HeaderValue::from_str(&sha) {
        h.insert(HeaderName::from_static("x-revcraft-blob-sha256"), hv);
    }
    h.insert(HeaderName::from_static("x-revcraft-blob-store"), HeaderValue::from_static(source));
    Ok(resp)
}

#[derive(Deserialize, Default)]
struct EventsQuery {
    #[serde(default = "default_events_limit")]
    limit: usize,
}

fn default_events_limit() -> usize {
    100
}

async fn list_events(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<crate::sqlite_store::AuditEvent>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let events = tokio::task::spawn_blocking(move || store.list_audit_events(&project_id, &actor, q.limit))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(events))
}

#[derive(Deserialize, Default)]
struct WsQuery {
    token: Option<String>,
}

async fn ws_subscribe(
    ws: WebSocketUpgrade,
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<WsQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, q.token.as_deref(), now_s)?;
    principal.check_project_scope(&project_id)?;

    // Enforce project RBAC membership BEFORE upgrading the WebSocket connection.
    let store = state.store.clone();
    let pid_check = project_id.clone();
    let actor_check = principal.user.clone();
    let _ = tokio::task::spawn_blocking(move || store.read_live_model(&pid_check, &actor_check))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;

    let rx = state.events.subscribe();
    let ws_state = state.clone();
    Ok(ws.on_upgrade(move |socket| handle_ws(socket, project_id, principal, ws_state, rx)))
}

async fn handle_ws(
    mut socket: WebSocket,
    project_id: String,
    principal: AuthenticatedPrincipal,
    state: WorkshareServerState,
    mut rx: broadcast::Receiver<WorkshareEvent>,
) {
    let mut auth_tick = tokio::time::interval(std::time::Duration::from_secs(30));
    auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so checks run after 30s intervals.
    auth_tick.tick().await;

    loop {
        tokio::select! {
            _ = auth_tick.tick() => {
                if !state.auth.is_principal_still_valid(&principal, unix_now_s()) {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
                let store = state.store.clone();
                let pid = project_id.clone();
                let user = principal.user.clone();
                let still_member = tokio::task::spawn_blocking(move || store.read_live_model(&pid, &user).is_ok())
                    .await
                    .unwrap_or(false);
                if !still_member {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            }
            recv = rx.recv() => {
                match recv {
                    Ok(ev) if ev.project_id == project_id => {
                        if !state.auth.is_principal_still_valid(&principal, unix_now_s()) {
                            let _ = socket.send(Message::Close(None)).await;
                            break;
                        }
                        if ev.event_type == "member_role_set" {
                            let store = state.store.clone();
                            let pid = project_id.clone();
                            let user = principal.user.clone();
                            let still_member = tokio::task::spawn_blocking(move || store.read_live_model(&pid, &user).is_ok())
                                .await
                                .unwrap_or(false);
                            if !still_member {
                                let _ = socket.send(Message::Close(None)).await;
                                break;
                            }
                        }
                        if let Ok(text) = serde_json::to_string(&ev)
                            && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(dropped)) => {
                        if !state.auth.is_principal_still_valid(&principal, unix_now_s()) {
                            let _ = socket.send(Message::Close(None)).await;
                            break;
                        }
                        let store = state.store.clone();
                        let pid = project_id.clone();
                        let user = principal.user.clone();
                        let still_member = tokio::task::spawn_blocking(move || store.read_live_model(&pid, &user).is_ok())
                            .await
                            .unwrap_or(false);
                        if !still_member {
                            let _ = socket.send(Message::Close(None)).await;
                            break;
                        }
                        let resync = WorkshareEvent {
                            project_id: project_id.clone(),
                            event_type: "resync_required".to_string(),
                            actor: "system".to_string(),
                            revision: None,
                            detail: format!("dropped={dropped}"),
                            timestamp_s: unix_now_s(),
                        };
                        if let Ok(text) = serde_json::to_string(&resync)
                            && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(p))) => {
                        if socket.send(Message::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}
