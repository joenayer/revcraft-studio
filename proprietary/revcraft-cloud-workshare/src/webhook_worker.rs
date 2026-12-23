//! Durable Outbound Webhook Delivery Worker with SQLite Retry/Backoff, Dead-Letter Queue (DLQ),
//! and DNS-Rebind-Safe SSRF-Hardened HTTP/1.1 Dispatch.

use std::net::SocketAddr;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use tokio::net::{TcpStream, lookup_host};

use crate::WorkshareError;
use crate::phase5::{is_blocked_ip, sign_webhook_payload, validate_webhook_url};

pub const DEFAULT_WEBHOOK_MAX_ATTEMPTS: u32 = 5;
pub const MAX_WEBHOOK_RESPONSE_BYTES: usize = 64 * 1024;
pub const WEBHOOK_DISPATCH_TIMEOUT_SECS: u64 = 5;
pub const WEBHOOK_CLAIM_LEASE_SECS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookDeliveryStatus {
    Pending,
    InFlight,
    Delivered,
    DeadLetter,
}

impl WebhookDeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InFlight => "in_flight",
            Self::Delivered => "delivered",
            Self::DeadLetter => "dead_letter",
        }
    }

    pub fn parse(s: &str) -> Result<Self, WorkshareError> {
        match s {
            "pending" => Ok(Self::Pending),
            "in_flight" => Ok(Self::InFlight),
            "delivered" => Ok(Self::Delivered),
            "dead_letter" => Ok(Self::DeadLetter),
            other => Err(WorkshareError::InvalidInput(format!("invalid webhook delivery status `{other}`"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDeliveryRecord {
    pub delivery_id: String,
    pub project_id: String,
    pub webhook_id: String,
    pub target_url: String,
    pub event_type: String,
    pub payload_json: String,
    pub status: WebhookDeliveryStatus,
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_attempt_at_s: u64,
    pub last_http_status: Option<u16>,
    pub last_error: Option<String>,
    pub created_at_s: u64,
    pub updated_at_s: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchBatchSummary {
    pub attempted: usize,
    pub delivered: usize,
    pub rescheduled: usize,
    pub dead_lettered: usize,
}

/// Deterministic exponential backoff: `30s, 60s, 120s, 240s, ...` capped at `3600s` (1 hour).
pub fn webhook_backoff_secs(attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(10);
    30u64.saturating_mul(1u64 << shift).min(3_600)
}

struct ParsedTarget {
    scheme_is_https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_target_url(url: &str) -> Result<ParsedTarget, WorkshareError> {
    let (scheme_is_https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(WorkshareError::InvalidInput("unsupported webhook scheme".to_string()));
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']').ok_or_else(|| WorkshareError::InvalidInput("invalid IPv6 host".to_string()))?;
        let h = stripped[..end].to_string();
        let after = &stripped[end + 1..];
        let p = if let Some(ps) = after.strip_prefix(':') {
            ps.parse::<u16>().map_err(|_| WorkshareError::InvalidInput("invalid webhook port".to_string()))?
        } else if scheme_is_https {
            443
        } else {
            80
        };
        (h, p)
    } else if let Some((h, ps)) = authority.split_once(':') {
        let p = ps.parse::<u16>().map_err(|_| WorkshareError::InvalidInput("invalid webhook port".to_string()))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), if scheme_is_https { 443 } else { 80 })
    };
    Ok(ParsedTarget { scheme_is_https, host, port, path_and_query: path_and_query.to_string() })
}

/// DNS-rebind-safe SSRF resolution: validates URL syntax, resolves host via OS DNS, checks
/// **every** returned `IpAddr` against `is_blocked_ip`, and returns a pinned `SocketAddr`.
pub async fn resolve_and_pin_webhook_addr(
    url: &str,
    allow_loopback_http: bool,
) -> Result<(SocketAddr, String, String, bool), WorkshareError> {
    let clean = validate_webhook_url(url, allow_loopback_http)?;
    let parsed = parse_target_url(&clean)?;
    let addrs: Vec<SocketAddr> = lookup_host((parsed.host.as_str(), parsed.port))
        .await
        .map_err(|e| WorkshareError::InvalidInput(format!("webhook DNS resolution failed: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(WorkshareError::InvalidInput("webhook DNS returned no addresses".to_string()));
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip(), allow_loopback_http) {
            return Err(WorkshareError::InvalidInput(format!("webhook DNS resolved to blocked/private IP {}", addr.ip())));
        }
    }
    let display_host = if parsed.host.contains(':') { format!("[{}]", parsed.host) } else { parsed.host };
    let host_header = if (parsed.scheme_is_https && parsed.port == 443) || (!parsed.scheme_is_https && parsed.port == 80) {
        display_host
    } else {
        format!("{display_host}:{}", parsed.port)
    };
    Ok((addrs[0], host_header, parsed.path_and_query, parsed.scheme_is_https))
}

/// Dispatches a single signed webhook HTTP POST directly to the DNS-pinned `SocketAddr`
/// (no redirect following, 5s timeout, 64 KiB response cap).
pub async fn dispatch_signed_webhook_http(
    delivery: &WebhookDeliveryRecord,
    signing_secret: &str,
    allow_loopback_http: bool,
    now_s: u64,
) -> Result<u16, String> {
    let (pinned_addr, host_header, path_and_query, is_https) =
        resolve_and_pin_webhook_addr(&delivery.target_url, allow_loopback_http).await.map_err(|e| e.to_string())?;
    if is_https {
        // Pure-Rust hyper HTTP/1.1 without native-tls/rustls dependency: fail closed with clear message
        // unless reverse-proxy TLS termination or loopback HTTP test receiver is used.
        return Err("direct outbound TLS requires a local TLS egress proxy (or allow_loopback_http for local receivers)".to_string());
    }

    let sig = sign_webhook_payload(signing_secret, now_s, delivery.payload_json.as_bytes());
    let req = Request::builder()
        .method(Method::POST)
        .uri(path_and_query)
        .header("host", host_header)
        .header("content-type", "application/json")
        .header("user-agent", "RevCraft-Cloud-Workshare/0.1")
        .header("x-revcraft-event", &delivery.event_type)
        .header("x-revcraft-delivery", &delivery.delivery_id)
        .header("x-revcraft-signature", sig)
        .body(Full::new(Bytes::from(delivery.payload_json.clone())))
        .map_err(|e| format!("request build failed: {e}"))?;

    let fut = async move {
        let stream = TcpStream::connect(pinned_addr).await.map_err(|e| format!("tcp connect failed: {e}"))?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.map_err(|e| format!("http1 handshake failed: {e}"))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let resp = sender.send_request(req).await.map_err(|e| format!("http request failed: {e}"))?;
        let status = resp.status().as_u16();
        // Drain bounded response body (<= 64 KiB) to close connection cleanly.
        let mut body = resp.into_body();
        let mut total = 0usize;
        while let Some(frame) = body.frame().await {
            if let Ok(f) = frame
                && let Some(data) = f.data_ref()
            {
                total = total.saturating_add(data.len());
                if total > MAX_WEBHOOK_RESPONSE_BYTES {
                    break;
                }
            }
        }
        Ok::<u16, String>(status)
    };

    tokio::time::timeout(Duration::from_secs(WEBHOOK_DISPATCH_TIMEOUT_SECS), fut)
        .await
        .map_err(|_| "webhook dispatch timed out after 5s".to_string())?
}
