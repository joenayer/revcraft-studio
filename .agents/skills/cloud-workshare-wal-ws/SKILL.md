---
name: cloud-workshare-wal-ws
description: Self-hosted RevCraft Cloud Worksharing Phase 2–4 invariants: SQLite WAL BEGIN IMMEDIATE concurrency, HS256-only JWT & SHA-256 hashed API-key auth, pre-upgrade & live WebSocket RBAC enforcement, content-addressed SHA-256 snapshot blob offloading, async WorkshareClient, standalone revcraft-cloud-server security, and Phase 4 coordination/history invariants.
---

# Cloud Worksharing SQLite WAL, WebSocket, Blob Store & Server Skill

## Concurrency & Storage Guardrails
1. **SQLite WAL Pragmas**: Configure `PRAGMA journal_mode = WAL` once in `SqliteWorkshareStore::open()`, and configure `busy_timeout(5000ms)`, `PRAGMA synchronous = NORMAL`, and `PRAGMA foreign_keys = ON` on every connection in `connect()`.
2. **`BEGIN IMMEDIATE` Writes**: All project mutations MUST run inside `TransactionBehavior::Immediate` (acquiring SQLite's RESERVED write lock up front) to prevent `SQLITE_BUSY` upgrade deadlocks under multi-process/multi-thread contention.
3. **Optimistic Version Guard + Audit Trail**: Increment `projects.version` on every commit (`WHERE project_id = ? AND version = ?`) and append an immutable `audit_events` row in the same transaction.
4. **Single Source of Truth**: Never duplicate RBAC, workset lock-bypass, conflict resolution, or SHA-256 snapshot logic in the SQLite or HTTP layer—delegate inside the transaction to `CentralHub`.
5. **Content-Addressed Snapshot Blob Store (`SnapshotBlobStore`)**: Store offloaded snapshots under `<root>/<2-hex>/<64-hex-sha256>.json` using atomic `temp -> sync_all -> rename`, reject non-hex/path-traversal hashes and symlinks, bound payloads (`MAX_BLOB_BYTES = 32 MiB`), and recompute SHA-256 on every read (fail closed on tampering).

## Auth, WebSocket & Server Binary Guardrails
1. **Strict HS256 JWT**: Reject secrets `< 32` bytes. Verify header `alg == "HS256"` and `typ == "JWT"` before signature check (blocks `alg: none` and algorithm confusion). Use `ring::hmac::verify` (constant-time), check `iss`, `exp > now`, and `iat <= now + 60`.
2. **Hashed API Keys**: Never store plaintext API keys in memory or logs—store only SHA-256 hex digests, enforce minimum length (`>= 16`), revocation, expiration, and optional per-project scope.
3. **Pre-Upgrade & Live WebSocket RBAC**: Authenticate the caller, verify `project_scope`, and verify `can_read_live` membership on the target `project_id` **before** calling `ws.on_upgrade(...)`. Re-check token validity and RBAC every 30s, on every `member_role_set` event, and on `RecvError::Lagged(dropped)` before emitting `resync_required`.
4. **HTTP Hardening**: Bound HTTP JSON payloads with `DefaultBodyLimit::max(4 * 1024 * 1024)`, run blocking SQLite/disk work inside `tokio::task::spawn_blocking`, redact raw `Persistence` errors from HTTP 500 JSON, and return structured `conflicts` / `WorksetLocked` payloads on HTTP 409.
5. **Standalone Binary (`revcraft-cloud-server`)**: Read secrets strictly from environment variables (never CLI flags), refuse non-loopback binds without explicit `--allow-non-loopback`, and support graceful `SIGINT` shutdown.
6. **Phase 4 Coordination & History Invariants (`src/phase4.rs`)**: Re-verify requester `Role::can_edit` before granting a `BorrowRequest` lease transfer; keep `restore_revision` strictly append-only (forward rollback blocked if any workset is actively leased by another user) with fail-closed SHA-256 reconstruction verification; validate finite 3D `IssueViewpoint` geometry, ISO `YYYY-MM-DD` due dates, control-byte-free text, and clash tolerance bounds (`0.0..=10.0` m); deduplicate auto-created clash issues by sorted `element_a::element_b` fingerprint.

## Verification Bar
- Run `bash scripts/verify_revcraft_proprietary.sh` (6/6 guardrails PASS).
- Verify concurrent multi-connection SQLite WAL borrows/syncs, forged/expired/`alg:none`/wrong-scope auth rejection, live `WorkshareClient` HTTP/WebSocket sync, content-addressed blob integrity & tamper rejection, and standalone `revcraft-cloud-server` binary execution.
