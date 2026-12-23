//! Self-hosted HTTP + WebSocket sync server for RevCraft Cloud Worksharing.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::auth::{AuthConfig, AuthenticatedPrincipal};
use crate::bcf_zip::BcfImportReport;
use crate::blob_store::{SnapshotBlobStore, sha256_hex};
use crate::phase4::{
    BorrowRequest, ClashCheckInput, ClashFinding, CoordinationIssue, CreateIssueInput, DeltaSyncPacket, DesignPackage, IssueComment,
    IssueStatus, SharePackageInput, TransitionIssueInput,
};
use crate::phase5::{
    ArtifactKind, AttachArtifactInput, AuditChainReport, CreateWebhookInput, LinkModelInput, LinkedModelRef, ModelArtifact,
    WebhookSubscription, validate_artifact_bytes,
};
use crate::phase6::{CdeState, CreateSubmittalInput, ReviewSubmittalInput, SubmittalRecord};
use crate::phase9::{
    ClashExclusionRule, ClashMatrixReport, ClashTriageRecord, CreateClashExclusionRuleInput, CreateTransmittalInput,
    HeartbeatPresenceInput, PresenceEntry, SetClashTriageInput, TransmittalPackage,
};
use crate::sqlite_store::SqliteWorkshareStore;
use crate::webhook_worker::{DispatchBatchSummary, WebhookDeliveryRecord};
use crate::{ConflictResolution, DeltaOp, RevisionEntry, Role, SyncOutcome, WorksetLease, WorkshareError};

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Per-route JSON body cap for `/v1/projects/{project_id}/artifacts` so a 32 MiB binary
/// base64-encoded (~42.7 MiB) plus JSON metadata fits cleanly without raising the global 4 MiB cap.
const MAX_ARTIFACT_BODY_BYTES: usize = 46 * 1024 * 1024;
/// Per-route JSON body cap for `/v1/projects/{project_id}/bcf/import` so a 16 MiB `.bcfzip`
/// base64-encoded (~21.4 MiB) plus JSON metadata fits cleanly without raising the global 4 MiB cap.
const MAX_BCF_BODY_BYTES: usize = 24 * 1024 * 1024;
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
    pub started_at_s: u64,
}

impl WorkshareServerState {
    pub fn new(store: SqliteWorkshareStore, auth: AuthConfig) -> Self {
        let (events, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self { store: Arc::new(store), auth: Arc::new(auth), blobs: None, events, started_at_s: unix_now_s() }
    }

    pub fn with_blob_store(store: SqliteWorkshareStore, auth: AuthConfig, blobs: SnapshotBlobStore) -> Self {
        let (events, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self { store: Arc::new(store), auth: Arc::new(auth), blobs: Some(Arc::new(blobs)), events, started_at_s: unix_now_s() }
    }

    fn emit(&self, event: WorkshareEvent) {
        let _ = self.events.send(event);
    }

    async fn emit_and_enqueue(&self, event: WorkshareEvent) {
        let store = self.store.clone();
        let pid = event.project_id.clone();
        let etype = event.event_type.clone();
        let ts = event.timestamp_s;
        let payload = serde_json::json!({
            "project_id": &event.project_id,
            "event_type": &event.event_type,
            "actor": &event.actor,
            "revision": event.revision,
            "detail": &event.detail,
            "timestamp_s": event.timestamp_s,
        });
        let _ = tokio::task::spawn_blocking(move || store.enqueue_webhook_event(&pid, &etype, &payload, ts)).await;
        let _ = self.events.send(event);
    }
}

pub fn build_router(state: WorkshareServerState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/metrics", get(get_prometheus_metrics))
        .route("/v1/projects", post(create_project))
        .route("/v1/projects/{project_id}/model", get(get_live_model))
        .route("/v1/projects/{project_id}/members", post(set_member_role))
        .route("/v1/projects/{project_id}/worksets", post(create_workset))
        .route("/v1/projects/{project_id}/worksets/{workset}/borrow", post(borrow_workset))
        .route("/v1/projects/{project_id}/worksets/{workset}/release", post(release_workset))
        .route("/v1/projects/{project_id}/worksets/relinquish-all", post(relinquish_all_mine))
        .route("/v1/projects/{project_id}/borrow-requests", get(list_borrow_requests).post(request_workset_borrow))
        .route("/v1/projects/{project_id}/borrow-requests/{request_id}/resolve", post(resolve_borrow_request))
        .route("/v1/projects/{project_id}/sync", post(sync_delta))
        .route("/v1/projects/{project_id}/delta", get(pull_delta_since))
        .route("/v1/projects/{project_id}/revisions", get(list_revisions))
        .route("/v1/projects/{project_id}/revisions/{revision}/restore", post(restore_revision))
        .route("/v1/projects/{project_id}/issues", get(list_issues).post(create_issue))
        .route("/v1/projects/{project_id}/issues/{issue_id}/comments", post(add_issue_comment))
        .route("/v1/projects/{project_id}/issues/{issue_id}/transition", post(transition_issue))
        .route("/v1/projects/{project_id}/clash-check", post(run_clash_check))
        .route("/v1/projects/{project_id}/packages", get(list_design_packages).post(share_design_package))
        .route("/v1/projects/{project_id}/packages/{package_id}/consume", post(consume_design_package))
        .route(
            "/v1/projects/{project_id}/artifacts",
            get(list_artifacts).post(attach_artifact).layer(DefaultBodyLimit::max(MAX_ARTIFACT_BODY_BYTES)),
        )
        .route("/v1/projects/{project_id}/artifacts/{artifact_id}/download", get(download_artifact))
        .route("/v1/projects/{project_id}/links", get(list_linked_models).post(link_model))
        .route("/v1/projects/{project_id}/links/{link_id}", delete(unlink_model))
        .route("/v1/projects/{project_id}/links/{link_id}/sync", post(sync_linked_model))
        .route("/v1/projects/{project_id}/links/{link_id}/clash-check", post(run_federated_clash_check))
        .route("/v1/projects/{project_id}/audit/verify", get(verify_audit_chain))
        .route("/v1/projects/{project_id}/audit-chain", get(list_audit_chain))
        .route("/v1/projects/{project_id}/webhooks", get(list_webhooks).post(create_webhook))
        .route("/v1/projects/{project_id}/webhooks/{webhook_id}", delete(delete_webhook))
        .route("/v1/projects/{project_id}/webhooks/deliveries", get(list_webhook_deliveries))
        .route("/v1/projects/{project_id}/webhooks/deliveries/{delivery_id}/replay", post(replay_dead_letter))
        .route("/v1/projects/{project_id}/webhooks/dispatch", post(dispatch_project_webhooks))
        .route("/v1/projects/{project_id}/submittals", get(list_submittals).post(create_submittal))
        .route("/v1/projects/{project_id}/submittals/{submittal_id}/submit", post(submit_submittal_for_review))
        .route("/v1/projects/{project_id}/submittals/{submittal_id}/review", post(review_submittal))
        .route("/v1/projects/{project_id}/submittals/{submittal_id}/publish", post(publish_submittal))
        .route("/v1/projects/{project_id}/submittals/{submittal_id}/archive", post(archive_submittal))
        .route("/v1/projects/{project_id}/bcf/export", get(export_bcfzip))
        .route("/v1/projects/{project_id}/bcf/import", post(import_bcfzip).layer(DefaultBodyLimit::max(MAX_BCF_BODY_BYTES)))
        .route("/v1/projects/{project_id}/clash-matrix", get(compute_clash_matrix))
        .route("/v1/projects/{project_id}/clash-matrix/rules", get(list_clash_exclusion_rules).post(add_clash_exclusion_rule))
        .route("/v1/projects/{project_id}/clash-matrix/rules/{rule_id}", delete(delete_clash_exclusion_rule))
        .route("/v1/projects/{project_id}/clash-matrix/triage", post(set_clash_triage))
        .route("/v1/projects/{project_id}/transmittals", get(list_transmittals).post(create_transmittal))
        .route("/v1/projects/{project_id}/transmittals/{transmittal_id}/ack", post(acknowledge_transmittal))
        .route("/v1/projects/{project_id}/presence", get(list_presence).post(heartbeat_presence))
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
            WorkshareError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            WorkshareError::ProjectAlreadyExists(_) => (StatusCode::CONFLICT, "project_already_exists"),
            WorkshareError::WorksetAlreadyExists(_) => (StatusCode::CONFLICT, "workset_already_exists"),
            WorkshareError::SnapshotAlreadyExists(_) => (StatusCode::CONFLICT, "snapshot_already_exists"),
            WorkshareError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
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

// ============================================================================
// Phase 4 HTTP Handlers
// ============================================================================

#[derive(Deserialize)]
struct BorrowRequestCreateReq {
    workset: String,
    #[serde(default = "default_lease_ttl")]
    requested_lease_ttl_s: u64,
    #[serde(default)]
    message: String,
}

async fn request_workset_borrow(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<BorrowRequestCreateReq>,
) -> Result<(StatusCode, Json<BorrowRequest>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let created = tokio::task::spawn_blocking(move || {
        store.request_workset_borrow(&pid, &actor, &req.workset, req.requested_lease_ttl_s, req.message, now_s)
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "borrow_request_created".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} workset={}", created.id, created.workset),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(created)))
}

#[derive(Deserialize)]
struct BorrowRequestResolveReq {
    grant: bool,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Serialize)]
struct BorrowRequestResolveResp {
    request: BorrowRequest,
    lease: Option<WorksetLease>,
}

async fn resolve_borrow_request(
    State(state): State<WorkshareServerState>,
    Path((project_id, request_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<BorrowRequestResolveReq>,
) -> Result<Json<BorrowRequestResolveResp>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let (resolved, lease) =
        tokio::task::spawn_blocking(move || store.resolve_borrow_request(&pid, &actor, &request_id, req.grant, req.note, now_s))
            .await
            .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "borrow_request_resolved".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} status={:?}", resolved.id, resolved.status),
        timestamp_s: now_s,
    });
    Ok(Json(BorrowRequestResolveResp { request: resolved, lease }))
}

#[derive(Deserialize, Default)]
struct BorrowRequestListQuery {
    #[serde(default)]
    pending_only: bool,
}

async fn list_borrow_requests(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<BorrowRequestListQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<BorrowRequest>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_borrow_requests(&project_id, &actor, q.pending_only))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn relinquish_all_mine(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let relinquished = tokio::task::spawn_blocking(move || store.relinquish_all_mine(&pid, &actor, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    if !relinquished.is_empty() {
        state.emit(WorkshareEvent {
            project_id,
            event_type: "worksets_relinquished".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("count={}", relinquished.len()),
            timestamp_s: now_s,
        });
    }
    Ok(Json(serde_json::json!({ "relinquished": relinquished })))
}

#[derive(Deserialize, Default)]
struct DeltaQuery {
    #[serde(default)]
    since: u64,
}

async fn pull_delta_since(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<DeltaQuery>,
    headers: HeaderMap,
) -> Result<Json<DeltaSyncPacket>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let packet = tokio::task::spawn_blocking(move || store.pull_delta_since(&project_id, &actor, q.since))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(packet))
}

#[derive(Deserialize, Default)]
struct RevisionsQuery {
    since: Option<u64>,
    #[serde(default = "default_events_limit")]
    limit: usize,
}

async fn list_revisions(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<RevisionsQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<RevisionEntry>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let revs = tokio::task::spawn_blocking(move || store.list_revisions(&project_id, &actor, q.since, q.limit))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(revs))
}

#[derive(Deserialize)]
struct RestoreRevisionReq {
    reason: String,
}

async fn restore_revision(
    State(state): State<WorkshareServerState>,
    Path((project_id, revision)): Path<(String, u64)>,
    headers: HeaderMap,
    Json(req): Json<RestoreRevisionReq>,
) -> Result<Json<SyncOutcome>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let outcome = tokio::task::spawn_blocking(move || store.restore_revision(&pid, &actor, revision, req.reason, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "revision_restored".to_string(),
        actor: principal.user,
        revision: Some(outcome.new_revision),
        detail: format!("target={revision} new_rev={}", outcome.new_revision),
        timestamp_s: now_s,
    });
    Ok(Json(outcome))
}

#[derive(Deserialize, Default)]
struct IssuesQuery {
    status: Option<IssueStatus>,
}

async fn list_issues(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<IssuesQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<CoordinationIssue>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let issues = tokio::task::spawn_blocking(move || store.list_issues(&project_id, &actor, q.status))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(issues))
}

async fn create_issue(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<CreateIssueInput>,
) -> Result<(StatusCode, Json<CoordinationIssue>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let issue = tokio::task::spawn_blocking(move || store.create_issue(&pid, &actor, req, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "issue_created".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} kind={:?}", issue.id, issue.kind),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(issue)))
}

#[derive(Deserialize)]
struct AddCommentReq {
    body: String,
}

async fn add_issue_comment(
    State(state): State<WorkshareServerState>,
    Path((project_id, issue_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<AddCommentReq>,
) -> Result<(StatusCode, Json<IssueComment>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let iid = issue_id.clone();
    let actor = principal.user.clone();
    let comment = tokio::task::spawn_blocking(move || store.add_issue_comment(&pid, &actor, &iid, req.body, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "issue_commented".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("issue={issue_id} comment={}", comment.id),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(comment)))
}

async fn transition_issue(
    State(state): State<WorkshareServerState>,
    Path((project_id, issue_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<TransitionIssueInput>,
) -> Result<Json<CoordinationIssue>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let updated = tokio::task::spawn_blocking(move || store.transition_issue(&pid, &actor, &issue_id, req, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "issue_transitioned".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} status={:?}", updated.id, updated.status),
        timestamp_s: now_s,
    });
    Ok(Json(updated))
}

async fn run_clash_check(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ClashCheckInput>,
) -> Result<Json<Vec<ClashFinding>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let auto_create = req.auto_create_issues;
    let findings = tokio::task::spawn_blocking(move || store.run_clash_check(&pid, &actor, req, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    if auto_create {
        state.emit(WorkshareEvent {
            project_id,
            event_type: "clash_check_completed".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("clashes={}", findings.len()),
            timestamp_s: now_s,
        });
    }
    Ok(Json(findings))
}

async fn list_design_packages(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<DesignPackage>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let pkgs = tokio::task::spawn_blocking(move || store.list_design_packages(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(pkgs))
}

async fn share_design_package(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SharePackageInput>,
) -> Result<(StatusCode, Json<DesignPackage>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let pkg = tokio::task::spawn_blocking(move || store.share_design_package(&pid, &actor, req, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "package_shared".to_string(),
        actor: principal.user,
        revision: Some(pkg.snapshot_revision),
        detail: format!("id={} tag={}", pkg.id, pkg.snapshot_tag),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(pkg)))
}

#[derive(Deserialize, Default)]
struct ConsumePackageReq {
    #[serde(default)]
    note: String,
}

async fn consume_design_package(
    State(state): State<WorkshareServerState>,
    Path((project_id, package_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<ConsumePackageReq>,
) -> Result<Json<DesignPackage>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let pkg = tokio::task::spawn_blocking(move || store.consume_design_package(&pid, &actor, &package_id, req.note, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "package_consumed".to_string(),
        actor: principal.user,
        revision: Some(pkg.snapshot_revision),
        detail: format!("id={}", pkg.id),
        timestamp_s: now_s,
    });
    Ok(Json(pkg))
}

// ============================================================================
// Phase 5 HTTP Handlers
// ============================================================================

#[derive(Deserialize)]
struct AttachArtifactReq {
    name: String,
    kind: ArtifactKind,
    #[serde(default)]
    snapshot_tag: Option<String>,
    #[serde(default)]
    package_id: Option<String>,
    data_base64: String,
}

async fn attach_artifact(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<AttachArtifactReq>,
) -> Result<(StatusCode, Json<ModelArtifact>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let blobs = state
        .blobs
        .clone()
        .ok_or_else(|| WorkshareError::InvalidInput("artifact storage requires SnapshotBlobStore to be enabled".to_string()))?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let input = AttachArtifactInput { name: req.name, kind: req.kind, snapshot_tag: req.snapshot_tag, package_id: req.package_id };
    let data_base64 = req.data_base64;
    let art = tokio::task::spawn_blocking(move || {
        // Validate RBAC, name, snapshot/package refs, and uniqueness BEFORE base64 decode & disk write.
        store.validate_attach_artifact_preconditions(&pid, &actor, &input)?;
        let raw_bytes =
            BASE64_STD.decode(data_base64.trim()).map_err(|e| WorkshareError::InvalidInput(format!("invalid data_base64: {e}")))?;
        validate_artifact_bytes(input.kind, &raw_bytes)?;
        let meta = blobs.put_bytes(&raw_bytes)?;
        store.attach_artifact(&pid, &actor, input, meta.blob_sha256, meta.size_bytes, now_s)
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "artifact_attached".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} kind={}", art.id, art.kind.extension()),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(art)))
}

#[derive(Deserialize, Default)]
struct ArtifactListQuery {
    #[serde(default)]
    snapshot_tag: Option<String>,
}

async fn list_artifacts(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<ArtifactListQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<ModelArtifact>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_artifacts(&project_id, &actor, q.snapshot_tag.as_deref()))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn download_artifact(
    State(state): State<WorkshareServerState>,
    Path((project_id, artifact_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let blobs = state
        .blobs
        .clone()
        .ok_or_else(|| WorkshareError::InvalidInput("artifact storage requires SnapshotBlobStore to be enabled".to_string()))?;
    let store = state.store.clone();
    let actor = principal.user;
    let (art, bytes) = tokio::task::spawn_blocking(move || {
        let art = store.get_artifact(&project_id, &actor, &artifact_id)?;
        let bytes = blobs.get_bytes(&art.blob_sha256)?;
        Ok::<_, WorkshareError>((art, bytes))
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    let mut resp = (StatusCode::OK, bytes).into_response();
    let hdrs = resp.headers_mut();
    if let Ok(v) = art.kind.content_type().parse() {
        hdrs.insert("content-type", v);
    }
    if let Ok(v) = format!("\"{}\"", art.blob_sha256).parse() {
        hdrs.insert("etag", v);
    }
    if let Ok(v) = art.blob_sha256.parse() {
        hdrs.insert("x-revcraft-artifact-sha256", v);
    }
    Ok(resp)
}

async fn link_model(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<LinkModelInput>,
) -> Result<(StatusCode, Json<LinkedModelRef>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    principal.check_project_scope(&input.source_project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let link = tokio::task::spawn_blocking(move || store.link_model(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "model_linked".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} source={}", link.id, link.source_project_id),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(link)))
}

async fn list_linked_models(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<LinkedModelRef>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_linked_models(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

#[derive(Deserialize)]
struct SyncLinkReq {
    snapshot_tag: String,
}

async fn sync_linked_model(
    State(state): State<WorkshareServerState>,
    Path((project_id, link_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<SyncLinkReq>,
) -> Result<Json<LinkedModelRef>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let scope_principal = principal.clone();
    let updated = tokio::task::spawn_blocking(move || {
        store.sync_linked_model_scoped(&pid, &actor, &link_id, &req.snapshot_tag, now_s, |src| scope_principal.check_project_scope(src))
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "model_link_synced".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} tag={}", updated.id, updated.source_snapshot_tag),
        timestamp_s: now_s,
    });
    Ok(Json(updated))
}

async fn unlink_model(
    State(state): State<WorkshareServerState>,
    Path((project_id, link_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let lid = link_id.clone();
    let actor = principal.user.clone();
    tokio::task::spawn_blocking(move || store.unlink_model(&pid, &actor, &lid, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "model_unlinked".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={link_id}"),
        timestamp_s: now_s,
    });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
struct FederatedClashReq {
    #[serde(default)]
    host_workset: Option<String>,
    #[serde(default)]
    tolerance_m: f64,
}

async fn run_federated_clash_check(
    State(state): State<WorkshareServerState>,
    Path((project_id, link_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<FederatedClashReq>,
) -> Result<Json<Vec<ClashFinding>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let findings = tokio::task::spawn_blocking(move || {
        store.run_federated_clash_check_scoped(&project_id, &actor, &link_id, req.host_workset.as_deref(), req.tolerance_m, |src| {
            principal.check_project_scope(src)
        })
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(findings))
}

async fn verify_audit_chain(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AuditChainReport>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let report = tokio::task::spawn_blocking(move || store.verify_audit_chain(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(report))
}

async fn list_audit_chain(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<crate::phase5::AuditChainEntry>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_audit_chain(&project_id, &actor, q.limit))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn create_webhook(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<CreateWebhookInput>,
) -> Result<(StatusCode, Json<WebhookSubscription>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let sub = tokio::task::spawn_blocking(move || store.create_webhook(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok((StatusCode::CREATED, Json(sub)))
}

async fn list_webhooks(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<WebhookSubscription>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_webhooks(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn delete_webhook(
    State(state): State<WorkshareServerState>,
    Path((project_id, webhook_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    tokio::task::spawn_blocking(move || store.delete_webhook(&project_id, &actor, &webhook_id, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Phase 6: ISO 19650 Submittals, Native BCF .bcfzip, & Outbound Webhook Worker
// ============================================================================

#[derive(Deserialize, Default)]
struct SubmittalListQuery {
    #[serde(default)]
    state: Option<CdeState>,
}

async fn create_submittal(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<CreateSubmittalInput>,
) -> Result<(StatusCode, Json<SubmittalRecord>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let sub = tokio::task::spawn_blocking(move || store.create_submittal(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "submittal_created".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("id={} code={}", sub.id, sub.suitability_code),
            timestamp_s: now_s,
        })
        .await;
    Ok((StatusCode::CREATED, Json(sub)))
}

async fn list_submittals(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<SubmittalListQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<SubmittalRecord>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_submittals(&project_id, &actor, q.state))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn submit_submittal_for_review(
    State(state): State<WorkshareServerState>,
    Path((project_id, submittal_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<SubmittalRecord>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let sub = tokio::task::spawn_blocking(move || store.submit_submittal_for_review(&pid, &actor, &submittal_id, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "submittal_shared".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} state=shared", sub.id),
        timestamp_s: now_s,
    });
    Ok(Json(sub))
}

async fn review_submittal(
    State(state): State<WorkshareServerState>,
    Path((project_id, submittal_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<ReviewSubmittalInput>,
) -> Result<Json<SubmittalRecord>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let sub = tokio::task::spawn_blocking(move || store.review_submittal(&pid, &actor, &submittal_id, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "submittal_reviewed".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("id={} state={:?}", sub.id, sub.cde_state),
            timestamp_s: now_s,
        })
        .await;
    Ok(Json(sub))
}

async fn publish_submittal(
    State(state): State<WorkshareServerState>,
    Path((project_id, submittal_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<SubmittalRecord>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let sub = tokio::task::spawn_blocking(move || store.publish_submittal(&pid, &actor, &submittal_id, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "submittal_published".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("id={} state=published", sub.id),
            timestamp_s: now_s,
        })
        .await;
    Ok(Json(sub))
}

async fn archive_submittal(
    State(state): State<WorkshareServerState>,
    Path((project_id, submittal_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<SubmittalRecord>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let sub = tokio::task::spawn_blocking(move || store.archive_submittal(&pid, &actor, &submittal_id, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "submittal_archived".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("id={} state=archived", sub.id),
        timestamp_s: now_s,
    });
    Ok(Json(sub))
}

#[derive(Deserialize)]
struct BcfExportQuery {
    version: Option<String>,
}

async fn export_bcfzip(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<BcfExportQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let version = match q.version.as_deref() {
        Some(v) => crate::bcf_zip::BcfVersion::parse_str(v)?,
        None => crate::bcf_zip::BcfVersion::V2_1,
    };
    let store = state.store.clone();
    let actor = principal.user;
    let bytes = tokio::task::spawn_blocking(move || store.export_bcfzip_with_version(&project_id, &actor, version))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    let digest = sha256_hex(&bytes);
    let mut resp = (StatusCode::OK, bytes).into_response();
    let hdrs = resp.headers_mut();
    hdrs.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    if let Ok(v) = digest.parse() {
        hdrs.insert(HeaderName::from_static("x-revcraft-bcf-sha256"), v);
    }
    Ok(resp)
}

#[derive(Deserialize)]
struct BcfImportReq {
    data_base64: String,
}

async fn import_bcfzip(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<BcfImportReq>,
) -> Result<(StatusCode, Json<BcfImportReport>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user.clone();
    let report = tokio::task::spawn_blocking(move || {
        let raw =
            BASE64_STD.decode(req.data_base64.trim()).map_err(|e| WorkshareError::InvalidInput(format!("invalid data_base64: {e}")))?;
        store.import_bcfzip(&pid, &actor, &raw, now_s)
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "bcf_imported".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("imported={} skipped={}", report.imported_count, report.skipped_duplicate_count),
            timestamp_s: now_s,
        })
        .await;
    Ok((StatusCode::CREATED, Json(report)))
}

async fn list_webhook_deliveries(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<WebhookDeliveryRecord>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_webhook_deliveries(&project_id, &actor, q.limit))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn replay_dead_letter(
    State(state): State<WorkshareServerState>,
    Path((project_id, delivery_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Json<WebhookDeliveryRecord>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let rec = tokio::task::spawn_blocking(move || store.replay_dead_letter(&project_id, &actor, delivery_id, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(rec))
}

#[derive(Deserialize, Default)]
struct DispatchWebhooksReq {
    #[serde(default = "default_dispatch_limit")]
    limit: usize,
}

fn default_dispatch_limit() -> usize {
    20
}

async fn dispatch_project_webhooks(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<DispatchWebhooksReq>,
) -> Result<Json<DispatchBatchSummary>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let pid = project_id.clone();
    let actor = principal.user;
    tokio::task::spawn_blocking(move || {
        let proj = store.load_project(&pid)?;
        proj.require_role(&actor, Role::can_admin, "dispatch webhooks")?;
        Ok::<(), WorkshareError>(())
    })
    .await
    .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    let summary = state.store.dispatch_due_webhooks(Some(&project_id), now_s, req.limit).await?;
    Ok(Json(summary))
}

// -----------------------------------------------------------------------------
// Phase 9 HTTP Handlers: Clash Matrix & Rules, Transmittals, Presence & Metrics
// -----------------------------------------------------------------------------

async fn get_prometheus_metrics(State(state): State<WorkshareServerState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    if principal.allowed_projects.is_some() {
        return Err(ApiError::from(WorkshareError::Unauthorized {
            user: principal.user,
            action: "scrape global metrics with project-scoped token",
        }));
    }
    let store = state.store.clone();
    let actor = principal.user;
    let oidc_count = state.auth.oidc_provider_count();
    let uptime_s = now_s.saturating_sub(state.started_at_s);
    let snap = tokio::task::spawn_blocking(move || store.collect_metrics_snapshot_for_admin(&actor, now_s, oidc_count, uptime_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    let body = snap.render_prometheus();
    Ok(([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], body).into_response())
}

#[derive(Deserialize, Default)]
struct ClashMatrixQuery {
    #[serde(default)]
    tolerance_m: f64,
}

async fn compute_clash_matrix(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    Query(q): Query<ClashMatrixQuery>,
    headers: HeaderMap,
) -> Result<Json<ClashMatrixReport>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let report = tokio::task::spawn_blocking(move || store.compute_clash_matrix(&project_id, &actor, q.tolerance_m))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(report))
}

async fn add_clash_exclusion_rule(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<CreateClashExclusionRuleInput>,
) -> Result<(StatusCode, Json<ClashExclusionRule>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let rule = tokio::task::spawn_blocking(move || store.add_clash_exclusion_rule(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "clash_exclusion_rule_added".to_string(),
        actor: principal.user,
        revision: None,
        detail: rule.id.clone(),
        timestamp_s: now_s,
    });
    Ok((StatusCode::CREATED, Json(rule)))
}

async fn list_clash_exclusion_rules(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<ClashExclusionRule>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let rules = tokio::task::spawn_blocking(move || store.list_clash_exclusion_rules(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(rules))
}

async fn delete_clash_exclusion_rule(
    State(state): State<WorkshareServerState>,
    Path((project_id, rule_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let rid = rule_id.clone();
    tokio::task::spawn_blocking(move || store.delete_clash_exclusion_rule(&pid, &actor, &rid, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "clash_exclusion_rule_deleted".to_string(),
        actor: principal.user,
        revision: None,
        detail: rule_id,
        timestamp_s: now_s,
    });
    Ok(StatusCode::NO_CONTENT)
}

async fn set_clash_triage(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<SetClashTriageInput>,
) -> Result<Json<ClashTriageRecord>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let rec = tokio::task::spawn_blocking(move || store.set_clash_triage(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "clash_triage_updated".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("{}:{:?}", rec.fingerprint, rec.status),
            timestamp_s: now_s,
        })
        .await;
    Ok(Json(rec))
}

async fn create_transmittal(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<CreateTransmittalInput>,
) -> Result<(StatusCode, Json<TransmittalPackage>), ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let pkg = tokio::task::spawn_blocking(move || store.create_transmittal(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "transmittal_created".to_string(),
            actor: principal.user,
            revision: None,
            detail: format!("{} ({})", pkg.id, pkg.purpose_code),
            timestamp_s: now_s,
        })
        .await;
    Ok((StatusCode::CREATED, Json(pkg)))
}

#[derive(Deserialize, Default)]
struct AcknowledgeTransmittalReq {
    #[serde(default)]
    note: String,
}

async fn acknowledge_transmittal(
    State(state): State<WorkshareServerState>,
    Path((project_id, transmittal_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<AcknowledgeTransmittalReq>,
) -> Result<Json<TransmittalPackage>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let tid = transmittal_id.clone();
    let pkg = tokio::task::spawn_blocking(move || store.acknowledge_transmittal(&pid, &actor, &tid, &req.note, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state
        .emit_and_enqueue(WorkshareEvent {
            project_id,
            event_type: "transmittal_acknowledged".to_string(),
            actor: principal.user,
            revision: None,
            detail: transmittal_id,
            timestamp_s: now_s,
        })
        .await;
    Ok(Json(pkg))
}

async fn list_transmittals(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<TransmittalPackage>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let items = tokio::task::spawn_blocking(move || store.list_transmittals(&project_id, &actor))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(items))
}

async fn heartbeat_presence(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<HeartbeatPresenceInput>,
) -> Result<Json<Vec<PresenceEntry>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user.clone();
    let pid = project_id.clone();
    let active = tokio::task::spawn_blocking(move || store.heartbeat_presence(&pid, &actor, input, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    state.emit(WorkshareEvent {
        project_id,
        event_type: "presence_heartbeat".to_string(),
        actor: principal.user,
        revision: None,
        detail: format!("active={}", active.len()),
        timestamp_s: now_s,
    });
    Ok(Json(active))
}

async fn list_presence(
    State(state): State<WorkshareServerState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<PresenceEntry>>, ApiError> {
    let now_s = unix_now_s();
    let principal = authenticate_request(&state.auth, &headers, None, now_s)?;
    principal.check_project_scope(&project_id)?;
    let store = state.store.clone();
    let actor = principal.user;
    let active = tokio::task::spawn_blocking(move || store.list_presence(&project_id, &actor, now_s))
        .await
        .map_err(|e| WorkshareError::Persistence(format!("join error: {e}")))??;
    Ok(Json(active))
}
