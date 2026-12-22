---
name: cloud-workshare-wal-ws
description: Self-hosted RevCraft Cloud Worksharing Phase 2 invariants: SQLite WAL BEGIN IMMEDIATE multi-process concurrency, HS256-only JWT & SHA-256 hashed API-key auth, pre-upgrade WebSocket RBAC enforcement, and single-source-of-truth domain engine reuse.
---

# Cloud Worksharing SQLite WAL & WebSocket Sync Skill

## Concurrency & Storage Guardrails
1. **SQLite WAL Pragmas**: Every connection MUST configure `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, `PRAGMA busy_timeout = 5000`, and `PRAGMA foreign_keys = ON`.
2. **`BEGIN IMMEDIATE` Writes**: All project mutations MUST run inside `TransactionBehavior::Immediate` (acquiring SQLite's RESERVED write lock up front) to prevent `SQLITE_BUSY` upgrade deadlocks under multi-process/multi-thread contention.
3. **Optimistic Version Guard + Audit Trail**: Increment `projects.version` on every commit (`WHERE project_id = ? AND version = ?`) and append an immutable `audit_events` row in the same transaction.
4. **Single Source of Truth**: Never duplicate RBAC, workset lock-bypass, conflict resolution, or SHA-256 snapshot logic in the SQLite or HTTP layer—delegate inside the transaction to `CentralHub`.

## Auth & WebSocket Guardrails
1. **Strict HS256 JWT**: Reject secrets `< 32` bytes. Verify header `alg == "HS256"` and `typ == "JWT"` before signature check (blocks `alg: none` and algorithm confusion). Use `ring::hmac::verify` (constant-time), check `iss`, `exp > now`, and `iat <= now + 60`.
2. **Hashed API Keys**: Never store plaintext API keys in memory or logs—store only SHA-256 hex digests, enforce minimum length (`>= 16`), revocation, expiration, and optional per-project scope.
3. **Pre-Upgrade WebSocket RBAC**: Authenticate the caller, verify `project_scope`, and verify `can_read_live` membership on the target `project_id` **before** calling `ws.on_upgrade(...)`. Prefer `Authorization: Bearer` over `?token=` query params.
4. **Body Cap**: Bound HTTP JSON payloads with `DefaultBodyLimit::max(4 * 1024 * 1024)` and run blocking SQLite work inside `tokio::task::spawn_blocking`.

## Verification Bar
- Run `bash scripts/verify_revcraft_proprietary.sh` (6/6 guardrails PASS).
- Verify concurrent multi-connection SQLite WAL borrows/syncs, forged/expired/`alg:none`/wrong-scope auth rejection, and live HTTP + WebSocket event delivery on an ephemeral loopback port.
