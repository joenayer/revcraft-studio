//! Async HTTP/1.1 + WebSocket sync client for RevCraft Cloud Worksharing.
//!
//! Uses `hyper` (HTTP/1.1) and `tokio-tungstenite` (WebSocket) with strict
//! response size bounds, request timeouts, `Authorization: Bearer` headers
//! (never leaking tokens into URL query strings), and client-side SHA-256
//! verification for snapshot blobs.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::blob_store::{is_valid_sha256_hex, sha256_hex};
use crate::server::WorkshareEvent;
use crate::{
    ConflictResolution, DeltaOp, ElementRecord, PublishSnapshot, Role, SyncConflict, SyncOutcome, WorksetLease, WorkshareError,
    compute_elements_sha256,
};

const MAX_CLIENT_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct WorkshareClient {
    host: String,
    port: u16,
    authority: String,
    bearer_token: String,
    request_timeout: Duration,
}

pub struct WorkshareEventStream {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl WorkshareEventStream {
    /// Receive the next parsed `WorkshareEvent`, skipping control frames (`Ping`/`Pong`).
    /// Returns `Ok(None)` when the server cleanly closes the connection.
    pub async fn next_event(&mut self) -> Result<Option<WorkshareEvent>, WorkshareError> {
        while let Some(item) = self.ws.next().await {
            let msg = item.map_err(|e| WorkshareError::Persistence(format!("websocket read failed: {e}")))?;
            match msg {
                Message::Text(txt) => {
                    let evt: WorkshareEvent = serde_json::from_str(&txt)
                        .map_err(|e| WorkshareError::Persistence(format!("invalid websocket event JSON: {e}")))?;
                    return Ok(Some(evt));
                }
                Message::Close(_) => return Ok(None),
                Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => continue,
            }
        }
        Ok(None)
    }

    pub async fn close(&mut self) -> Result<(), WorkshareError> {
        self.ws.close(None).await.map_err(|e| WorkshareError::Persistence(format!("websocket close failed: {e}")))
    }
}

#[derive(Deserialize)]
struct LiveModelResp {
    revision: u64,
    elements: BTreeMap<String, ElementRecord>,
}

#[derive(Deserialize)]
struct ErrorResp {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: String,
    #[serde(default)]
    conflicts: Option<Vec<SyncConflict>>,
    #[serde(default)]
    workset: Option<String>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    expires_at_s: Option<u64>,
    #[serde(default)]
    base: Option<u64>,
    #[serde(default)]
    current: Option<u64>,
}

impl WorkshareClient {
    /// Create a client targeting an HTTP worksharing server (e.g. `http://127.0.0.1:8790`).
    pub fn new(base_url: impl AsRef<str>, bearer_token: impl Into<String>) -> Result<Self, WorkshareError> {
        let raw = base_url.as_ref().trim().trim_end_matches('/');
        if raw.bytes().any(|b| b.is_ascii_control()) {
            return Err(WorkshareError::InvalidInput("base_url contains control characters".to_string()));
        }
        let uri: Uri = raw.parse().map_err(|e| WorkshareError::InvalidInput(format!("invalid base_url: {e}")))?;
        if uri.scheme_str() != Some("http") {
            return Err(WorkshareError::InvalidInput("base_url must use http:// (terminate TLS at reverse proxy or loopback)".to_string()));
        }
        if uri.query().is_some() || (!uri.path().is_empty() && uri.path() != "/") {
            return Err(WorkshareError::InvalidInput("base_url must not include a path or query string".to_string()));
        }
        let raw_host = uri.host().ok_or_else(|| WorkshareError::InvalidInput("base_url missing host".to_string()))?;
        let host = raw_host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(raw_host).to_string();
        let port = uri.port_u16().unwrap_or(80);
        let authority = uri.authority().ok_or_else(|| WorkshareError::InvalidInput("base_url missing authority".to_string()))?.to_string();

        let bearer_token = bearer_token.into().trim().to_string();
        if bearer_token.is_empty() || bearer_token.bytes().any(|b| b.is_ascii_control()) {
            return Err(WorkshareError::InvalidInput("bearer_token must be non-empty without control characters".to_string()));
        }

        Ok(Self { host, port, authority, bearer_token, request_timeout: DEFAULT_REQUEST_TIMEOUT })
    }

    pub fn with_timeout(mut self, request_timeout: Duration) -> Self {
        self.request_timeout = request_timeout;
        self
    }

    pub async fn healthz(&self) -> Result<serde_json::Value, WorkshareError> {
        self.request_json(Method::GET, "/healthz", Option::<&()>::None, false).await
    }

    pub async fn create_project(&self, project_id: &str, name: &str, initial_worksets: &[&str]) -> Result<(), WorkshareError> {
        let body = serde_json::json!({
            "project_id": project_id,
            "name": name,
            "initial_worksets": initial_worksets,
        });
        let _: serde_json::Value = self.request_json(Method::POST, "/v1/projects", Some(&body), true).await?;
        Ok(())
    }

    pub async fn set_member_role(&self, project_id: &str, user: &str, role: Role) -> Result<(), WorkshareError> {
        let path = format!("/v1/projects/{}/members", pct_encode_segment(project_id));
        let body = serde_json::json!({ "user": user, "role": role });
        self.request_empty(Method::POST, &path, Some(&body)).await
    }

    pub async fn create_workset(&self, project_id: &str, name: &str) -> Result<(), WorkshareError> {
        let path = format!("/v1/projects/{}/worksets", pct_encode_segment(project_id));
        let body = serde_json::json!({ "name": name });
        self.request_empty(Method::POST, &path, Some(&body)).await
    }

    pub async fn borrow_workset(&self, project_id: &str, workset: &str, lease_ttl_s: u64) -> Result<WorksetLease, WorkshareError> {
        let path = format!("/v1/projects/{}/worksets/{}/borrow", pct_encode_segment(project_id), pct_encode_segment(workset));
        let body = serde_json::json!({ "lease_ttl_s": lease_ttl_s });
        self.request_json(Method::POST, &path, Some(&body), true).await
    }

    pub async fn release_workset(&self, project_id: &str, workset: &str, force: bool) -> Result<(), WorkshareError> {
        let path = format!("/v1/projects/{}/worksets/{}/release", pct_encode_segment(project_id), pct_encode_segment(workset));
        let body = serde_json::json!({ "force": force });
        self.request_empty(Method::POST, &path, Some(&body)).await
    }

    pub async fn sync_delta(
        &self,
        project_id: &str,
        base_revision: u64,
        ops: Vec<DeltaOp>,
        resolutions: BTreeMap<String, ConflictResolution>,
        message: &str,
    ) -> Result<SyncOutcome, WorkshareError> {
        let path = format!("/v1/projects/{}/sync", pct_encode_segment(project_id));
        let body = serde_json::json!({
            "base_revision": base_revision,
            "ops": ops,
            "resolutions": resolutions,
            "message": message,
        });
        self.request_json(Method::POST, &path, Some(&body), true).await
    }

    pub async fn get_live_model(&self, project_id: &str) -> Result<(u64, BTreeMap<String, ElementRecord>), WorkshareError> {
        let path = format!("/v1/projects/{}/model", pct_encode_segment(project_id));
        let resp: LiveModelResp = self.request_json(Method::GET, &path, Option::<&()>::None, true).await?;
        Ok((resp.revision, resp.elements))
    }

    pub async fn publish_snapshot(&self, project_id: &str, tag: &str, notes: &str) -> Result<PublishSnapshot, WorkshareError> {
        let path = format!("/v1/projects/{}/snapshots", pct_encode_segment(project_id));
        let body = serde_json::json!({ "tag": tag, "notes": notes });
        self.request_json(Method::POST, &path, Some(&body), true).await
    }

    pub async fn get_snapshot(&self, project_id: &str, tag: &str) -> Result<PublishSnapshot, WorkshareError> {
        let path = format!("/v1/projects/{}/snapshots/{}", pct_encode_segment(project_id), pct_encode_segment(tag));
        self.request_json(Method::GET, &path, Option::<&()>::None, true).await
    }

    /// Download a published snapshot from the content-addressed blob endpoint and
    /// cryptographically verify `X-Revcraft-Blob-Sha256` against the received bytes.
    pub async fn get_snapshot_blob(&self, project_id: &str, tag: &str) -> Result<(PublishSnapshot, String), WorkshareError> {
        let path = format!("/v1/projects/{}/snapshots/{}/blob", pct_encode_segment(project_id), pct_encode_segment(tag));
        let (status, headers, bytes) = self.send_raw(Method::GET, &path, None, true).await?;
        if !status.is_success() {
            return Err(map_http_error(status, &bytes));
        }
        let header_hash = headers
            .get("x-revcraft-blob-sha256")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| WorkshareError::Persistence("missing X-Revcraft-Blob-Sha256 header".to_string()))?;
        if !is_valid_sha256_hex(header_hash) {
            return Err(WorkshareError::Persistence("invalid X-Revcraft-Blob-Sha256 header".to_string()));
        }
        let computed = sha256_hex(&bytes);
        if computed != header_hash {
            return Err(WorkshareError::Persistence(format!("snapshot blob digest mismatch: header {header_hash}, computed {computed}")));
        }
        let snap: PublishSnapshot =
            serde_json::from_slice(&bytes).map_err(|e| WorkshareError::Persistence(format!("invalid snapshot blob JSON: {e}")))?;
        let expected_elem_hash = compute_elements_sha256(&snap.elements)?;
        if snap.sha256 != expected_elem_hash {
            return Err(WorkshareError::Persistence(format!(
                "snapshot element digest mismatch: header {}, computed {expected_elem_hash}",
                snap.sha256
            )));
        }
        Ok((snap, computed))
    }

    /// Subscribe to real-time project events over WebSocket using `Authorization: Bearer`.
    pub async fn subscribe_events(&self, project_id: &str) -> Result<WorkshareEventStream, WorkshareError> {
        let ws_url = format!("ws://{}/v1/projects/{}/ws", self.authority, pct_encode_segment(project_id));
        let mut req = ws_url.into_client_request().map_err(|e| WorkshareError::InvalidInput(format!("invalid ws request: {e}")))?;
        let auth_val = format!("Bearer {}", self.bearer_token)
            .parse()
            .map_err(|e| WorkshareError::InvalidInput(format!("invalid auth header: {e}")))?;
        req.headers_mut().insert("authorization", auth_val);

        let (ws, _) = timeout(self.request_timeout, tokio_tungstenite::connect_async(req))
            .await
            .map_err(|_| WorkshareError::Persistence("websocket connect timed out".to_string()))?
            .map_err(|e| match e {
                tokio_tungstenite::tungstenite::Error::Http(resp) => {
                    let body = resp.body().as_deref().unwrap_or(&[]);
                    map_http_error(resp.status(), body)
                }
                other => WorkshareError::Persistence(format!("ws subscribe failed: {other}")),
            })?;
        Ok(WorkshareEventStream { ws })
    }

    async fn request_json<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        include_auth: bool,
    ) -> Result<R, WorkshareError> {
        let payload = match body {
            Some(b) => {
                Some(serde_json::to_vec(b).map_err(|e| WorkshareError::InvalidInput(format!("serialize request body failed: {e}")))?)
            }
            None => None,
        };
        let (status, _, bytes) = self.send_raw(method, path, payload, include_auth).await?;
        if !status.is_success() {
            return Err(map_http_error(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|e| WorkshareError::Persistence(format!("decode response JSON failed: {e}")))
    }

    async fn request_empty<B: Serialize>(&self, method: Method, path: &str, body: Option<&B>) -> Result<(), WorkshareError> {
        let payload = match body {
            Some(b) => {
                Some(serde_json::to_vec(b).map_err(|e| WorkshareError::InvalidInput(format!("serialize request body failed: {e}")))?)
            }
            None => None,
        };
        let (status, _, bytes) = self.send_raw(method, path, payload, true).await?;
        if !status.is_success() {
            return Err(map_http_error(status, &bytes));
        }
        Ok(())
    }

    async fn send_raw(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        include_auth: bool,
    ) -> Result<(StatusCode, http::HeaderMap, Vec<u8>), WorkshareError> {
        timeout(self.request_timeout, async {
            let stream = TcpStream::connect((self.host.as_str(), self.port))
                .await
                .map_err(|e| WorkshareError::Persistence(format!("tcp connect failed: {e}")))?;
            let io = TokioIo::new(stream);
            let (mut sender, conn) =
                http1::handshake(io).await.map_err(|e| WorkshareError::Persistence(format!("http1 handshake failed: {e}")))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });

            let mut builder = Request::builder().method(method).uri(path).header(http::header::HOST, &self.authority);
            if include_auth {
                builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {}", self.bearer_token));
            }
            let req = if let Some(b) = body {
                builder.header(http::header::CONTENT_TYPE, "application/json").body(Full::new(Bytes::from(b)))
            } else {
                builder.body(Full::new(Bytes::new()))
            }
            .map_err(|e| WorkshareError::InvalidInput(format!("build http request failed: {e}")))?;

            let resp = sender.send_request(req).await.map_err(|e| WorkshareError::Persistence(format!("http request failed: {e}")))?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let limited = Limited::new(resp.into_body(), MAX_CLIENT_RESPONSE_BYTES);
            let collected = limited.collect().await.map_err(|e| WorkshareError::Persistence(format!("read response body failed: {e}")))?;
            Ok((status, headers, collected.to_bytes().to_vec()))
        })
        .await
        .map_err(|_| WorkshareError::Persistence("http request timed out".to_string()))?
    }
}

fn map_http_error(status: StatusCode, body: &[u8]) -> WorkshareError {
    let parsed: Option<ErrorResp> = serde_json::from_slice(body).ok();
    let msg = parsed.as_ref().map(|p| p.error.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("HTTP {status}"));
    if let Some(mut p) = parsed {
        if let Some(code) = p.code.as_deref() {
            match code {
                "unauthenticated" => return WorkshareError::Unauthenticated(msg),
                "unauthorized" => return WorkshareError::Unauthorized { user: "client".to_string(), action: "http_request" },
                "project_not_found" => return WorkshareError::ProjectNotFound(msg),
                "workset_not_found" => return WorkshareError::WorksetNotFound(msg),
                "snapshot_not_found" => return WorkshareError::SnapshotNotFound(msg),
                "project_already_exists" => return WorkshareError::ProjectAlreadyExists(msg),
                "workset_already_exists" => return WorkshareError::WorksetAlreadyExists(msg),
                "snapshot_already_exists" => return WorkshareError::SnapshotAlreadyExists(msg),
                "conflicts" => {
                    if let Some(cs) = p.conflicts.take() {
                        return WorkshareError::Conflicts(cs);
                    }
                }
                "workset_locked" => {
                    if let (Some(workset), Some(owner), Some(expires_at_s)) = (p.workset.take(), p.owner.take(), p.expires_at_s) {
                        return WorkshareError::WorksetLocked { workset, owner, expires_at_s };
                    }
                }
                "invalid_base_revision" => {
                    if let (Some(base), Some(current)) = (p.base, p.current) {
                        return WorkshareError::InvalidBaseRevision { base, current };
                    }
                }
                "invalid_input" => return WorkshareError::InvalidInput(msg),
                "internal_persistence_error" => return WorkshareError::Persistence(msg),
                _ => {}
            }
        }
        if status == StatusCode::CONFLICT {
            if let Some(cs) = p.conflicts.take() {
                return WorkshareError::Conflicts(cs);
            }
            if let (Some(workset), Some(owner), Some(expires_at_s)) = (p.workset.take(), p.owner.take(), p.expires_at_s) {
                return WorkshareError::WorksetLocked { workset, owner, expires_at_s };
            }
        }
    }
    match status {
        StatusCode::UNAUTHORIZED => WorkshareError::Unauthenticated(msg),
        StatusCode::FORBIDDEN => WorkshareError::Unauthorized { user: "client".to_string(), action: "http_request" },
        StatusCode::NOT_FOUND => WorkshareError::ProjectNotFound(msg),
        StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE => WorkshareError::InvalidInput(msg),
        _ => WorkshareError::Persistence(msg),
    }
}

fn pct_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
