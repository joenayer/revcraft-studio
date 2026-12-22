# Self-Hostable Cloud Worksharing Specification (Revit Cloud / BIM Collaborate Parity)

**Repository:** `joenayer/revcraft-studio` (Private & Proprietary)  
**Crate:** `proprietary/revcraft-cloud-workshare`  
**Status:** Phase 1, Phase 2 & Phase 3 Core Implemented & Verified (Multi-User Concurrency, Workset Locks, Conflict Resolution, Publish Snapshots, RBAC, SQLite WAL Multi-Process Store, HTTP/WebSocket Sync Server with HS256 JWT & Hashed API Keys, Content-Addressed SHA-256 Snapshot Blob Store, Async `WorkshareClient`, and Standalone `revcraft-cloud-server` Binary)

---

## 1. Design Principles

1. **Private & self-hostable first:** Zero dependency on Autodesk Construction Cloud or third-party SaaS. Runs locally on a studio server, LAN appliance, or private cloud VM with file-backed persistence.
2. **Complements BIMCraft Co-Work:** BIMCraft's `crates/cowork` provides encrypted peer-to-peer LAN sessions (Noise `NNpsk0`). `revcraft-cloud-workshare` adds **persistent asynchronous central model hosting**, workset ownership/borrowing, conflict-checked incremental sync, immutable version history, published milestones, and team RBAC.
3. **Upstream isolation:** Lives strictly under `proprietary/revcraft-cloud-workshare/` (`#![forbid(unsafe_code)]`); `crates/core` and `crates/cowork` remain at **0 diff** against `upstream/main`.

---

## 2. Domain Model & Capabilities

| Capability | Behavior |
|---|---|
| **Central Model Hosting** | Hosts named BIM projects with monotonic `revision: u64`, SHA-256 content digests (`ring`), element map, and atomic JSON/WAL persistence on disk. |
| **Worksets & Borrow/Release Locking** | Partitioned discipline worksets (e.g., `Architecture`, `Structure`, `MEP`, `Shared Levels & Grids`). Users explicitly **checkout/borrow** worksets (or individual elements) with expiring leases; conflicting borrows are rejected with the current owner & expiry; admins can force-relinquish stale locks. |
| **Incremental Sync & Conflict Resolution** | Clients submit `SyncDelta` patches anchored to `base_revision`. Non-overlapping edits to different elements auto-merge cleanly; same-element concurrent edits trigger a structured `SyncConflict` requiring explicit resolution (`KeepTheirs`, `ForceMine`, or `MergeProperties`) — never silent last-write-wins data loss. |
| **Version History & Publish Snapshots** | Every successful sync appends an immutable `RevisionEntry` (author, timestamp, parent revision, delta, SHA-256 digest). Team leads can tag **Publish Snapshots** (e.g., `DD-50%`, `IFC-Issue-01`) with frozen full-model state and checksums for downstream review or rollback. |
| **Team Permissions (RBAC)** | Role-based access control per project: `Admin` (manage members, force-relinquish locks, publish, edit), `Editor` (borrow worksets, sync deltas), `Reviewer` (read, view history/snapshots, post issues), `Viewer` (read published snapshots only). |

---

## 3. Phased Delivery Roadmap

### Phase 1 — Self-Hostable Core Engine & Persistence (Completed)
- Pure-Rust `revcraft-cloud-workshare` crate (`#![forbid(unsafe_code)]`, `ring` SHA-256, `serde`/`serde_json`).
- Full in-memory + atomic file-backed central store (`CentralHub`) implementing:
  - Project creation, member RBAC enforcement (`Admin`, `Editor`, `Reviewer`, `Viewer`).
  - Workset creation, exclusive checkout/borrow with lease TTL, release, element-level borrow checks, and admin force-relinquish.
  - Incremental `SyncDelta` (`Upsert` / `Delete` element patches) with `base_revision` optimistic concurrency, automatic non-overlapping merge, structured conflict reporting, and explicit conflict resolution strategies.
  - Immutable revision log, SHA-256 integrity hashes, and named `PublishSnapshot` freezing + diffing between any two revisions/snapshots.
- End-to-end multi-user concurrency, permission, conflict, persistence reload, and snapshot tests.

### Phase 2 — Self-Hosted HTTP/WebSocket Server & SQLite WAL Storage (Completed)
- Axum 0.8 HTTP/JSON + WebSocket sync router (`src/server.rs`) with HS256 JWT & SHA-256 hashed API-key auth (`src/auth.rs`), 4 MiB body cap, redacted HTTP 500 persistence errors, structured HTTP 409 conflict/lock payloads, pre-upgrade + live WS RBAC re-checks, `resync_required` on broadcast lag, and multi-process SQLite WAL storage with `BEGIN IMMEDIATE` transactions (`src/sqlite_store.rs`).

### Phase 3 — Standalone Server Binary, Async Sync Client & Snapshot Blob Offloading (Completed)
- **Standalone `revcraft-cloud-server` binary** (`src/bin/revcraft_cloud_server.rs`): env-only secrets (`REVCRAFT_JWT_SECRET`, optional `--api-key-env`), loopback-by-default safety (`--allow-non-loopback` for reverse-proxy TLS termination), `--issue-token` CLI helper, and graceful `SIGINT` shutdown.
- **Content-Addressed Snapshot Blob Store** (`src/blob_store.rs`): SHA-256 sharded disk store (`<root>/<2-hex>/<64-hex>.json`) with atomic write-sync-rename, symlink/path-traversal rejection, 32 MiB cap, verify-on-read tamper detection, and `GET /v1/projects/{id}/snapshots/{tag}/blob` with `ETag` & `X-Revcraft-Blob-Sha256`.
- **Async Sync Client** (`src/client.rs`): `WorkshareClient` over HTTP/1.1 (`hyper`) + WebSocket (`tokio-tungstenite`) with `Authorization: Bearer`, 15s timeouts, 32 MiB response caps, typed `WorkshareError` decoding, and client-side SHA-256 verification on snapshot blob downloads.

### Phase 4 — BIMCraft Desktop/CLI Integration & Enterprise Audit
- `revcraft-cloud` CLI / plugin commands (`cloud_init`, `cloud_sync`, `cloud_borrow`, `cloud_relinquish`, `cloud_publish`, `cloud_history`), optional `.bimc` / `.rvt` artifact attachment on published snapshots, cross-project linked models, webhook notifications, and signed tamper-evident audit trails.
