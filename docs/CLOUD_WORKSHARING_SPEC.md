# Self-Hostable Cloud Worksharing Specification (Revit Cloud / BIM Collaborate Parity)

**Repository:** `joenayer/revcraft-studio` (Private & Proprietary)  
**Crate:** `proprietary/revcraft-cloud-workshare`  
**Status:** Phase 1–6 Completed & Verified (Core Engine, SQLite WAL + WS Server, Blob Offloading + Client, Interactive Borrowing + BCF/Clash + Rollback + Packages, Native Artifacts + Linked Models + Audit Chain + Webhooks + CLI, and ISO 19650 Submittals + Hardened BCF 2.1 `.bcfzip` + Live Outbound Webhook Delivery Worker)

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

### Phase 4 — Interactive Borrowing, Delta Sync Packets, BCF Issues & Clash Detection, Forward Rollback & Design Packages (Completed)
- **Interactive Borrowing Requests & Relinquish All Mine (`src/phase4.rs`)**: `BorrowRequest` lifecycle (`Pending` -> `Granted` with atomic workset lease transfer & requester RBAC re-check, `Denied`, or requester `Cancelled`), plus atomic `relinquish_all_mine` ("Relinquish All Mine").
- **Incremental Delta Sync Packets**: `pull_delta_since(project_id, actor, since_revision)` returning `DeltaSyncPacket` with revision history slice, deterministic compacted net `DeltaOp`s, touched worksets, and live SHA-256 digest.
- **BCF-Compatible Coordination Issues & Automated 3D AABB Clash Detection**: `CoordinationIssue` (`Clash`/`Design`/`Constructability`/`Rfi`/`Safety`, `Open`/`InProgress`/`Resolved`/`Closed` state machine, pinned 3D `IssueViewpoint` with finite camera/section-box validation, threaded `IssueComment`s, `Reviewer` create/comment RBAC) and `run_clash_check` (cross-workset 3D AABB overlap volume & centroid with configurable clearance tolerance and fingerprint-deduplicated auto-issue creation).
- **Model Version History, Point-in-Time Reconstruction & Forward Rollback**: `list_revisions`, `reconstruct_model_at_revision` (fail-closed SHA-256 verification), and admin-only `restore_revision` (blocked on active leases held by others; appends a new forward immutable revision rather than rewriting history).
- **Design Collaboration Packages**: `share_design_package` (`Admin`, frozen to a `PublishSnapshot` SHA-256 and discipline worksets), `consume_design_package` (`Editor`/`Admin`, deduplicated per consumer), and `list_design_packages` (all project members including `Viewer`).
- **Full Stack Wiring**: Delegated inside `SqliteWorkshareStore` `BEGIN IMMEDIATE` transactions with audit events, exposed on Axum `/v1/projects/{id}/...` HTTP routes with real-time WebSocket event broadcasts, and wrapped with typed async methods on `WorkshareClient`.

### Phase 5 — Native Artifacts, Cross-Project Linked Models, Hash-Chained Audit, Signed Webhooks & `revcraft-cloud` CLI (Completed)
- **Native Model Artifact Attachments (`src/phase5.rs`, `SnapshotBlobStore`)**: Attach `.rvt`, `.rfa`, `.bimc`, `.ifc`, `.bcf`, and `.pdf` binaries (32 MiB binary cap with a per-route `46 MiB` JSON body limit on `POST /v1/projects/{id}/artifacts`, magic-byte validation, path-traversal rejection, content-addressed SHA-256 disk storage) linked to optional snapshots or design packages, with `CentralHub::validate_attach_artifact_preconditions` (`Role::can_edit`, name/ref/uniqueness) enforced before base64 decode & disk write, Viewer published-only visibility, and `ETag` + `X-Revcraft-Artifact-Sha256` client-verified downloads.
- **Cross-Project Linked-Model Coordination & Federated 3D Clash Detection**: `link_model`, `sync_linked_model`, `unlink_model`, `list_linked_models`, and `run_federated_clash_check` with single-transaction dual-project reads/writes, host-RBAC-first ordering (`Role::can_edit` on host + membership on source, plus token `project_scope` on both), fail-closed linked snapshot SHA-256 verification, and finite `(rotation_deg, offset_m)` 3D rigid-transform AABB clash detection across projects.
- **Tamper-Evident SHA-256 Hash-Chained Audit Log**: Per-project `AuditChainEntry` governance chain (`prev_hash` -> `entry_hash` via `ring::digest::SHA256`) covering Phase 5 governance mutations (artifacts, linked models, webhooks) with `verify_audit_chain` fail-closed integrity reporting (`first_broken_seq`) and `list_audit_chain` (most recent `limit` entries in chronological order).
- **SSRF-Safe HMAC-SHA256 Signed Webhooks**: Admin-only `create_webhook`/`list_webhooks`/`delete_webhook` with SSRF URL validation (HTTPS-only by default, blocking trailing-dot hosts, non-canonical IPv4 forms, IPv6 transition prefixes, private/loopback/link-local/metadata/benchmark IPs, embedded credentials, backslashes, invalid ports, and internal hostnames), caller-supplied secrets (`>= 16` bytes) stored strictly as `secret_sha256` (no plaintext persisted or echoed), and constant-time `ring::hmac` signing/verification with replay-skew checks.
- **Standalone `revcraft-cloud` CLI (`src/bin/revcraft_cloud.rs`)**: `#![forbid(unsafe_code)]`, env-only auth (`REVCRAFT_CLOUD_URL`, `REVCRAFT_CLOUD_TOKEN`; rejects `--token` CLI flags and extra positional args), covering `status`, `borrow`, `relinquish-all`, `pull`, `history`, `issues`, `packages`, `links`, `artifacts`, `audit-verify` (exiting non-zero when chain verification fails), `submittals`, `bcf-export`, and `webhook-deliveries`.

### Phase 6 — ISO 19650 Submittals, Native BCF 2.1 `.bcfzip` Import/Export & Live Outbound Webhook Worker (Completed)
- **ISO 19650 Formal Submittal & Approval Workflows (`src/phase6.rs`)**: Common Data Environment (CDE) state machine (`Wip` -> `Shared` -> `Published` -> `Archived`) with validated ISO 19650 suitability codes (`S0`–`S4`, `A1`, `B1`), non-Viewer project-member approvers, 100% `Approved` gate before `Admin` `publish_submittal` (promoting suitability to `A1`), automatic `Rejected` -> `Wip` return, Viewer visibility restricted to `Published`/`Archived`, and tamper-evident SHA-256 `audit_chain` recording on every state transition.
- **Native BCF 2.1 `.bcfzip` Import & Export (`src/bcf_zip.rs`)**: Pure-Rust ZIP writer/reader (Store + Deflate via `flate2`, CRC-32 & local/central-directory filename verification) exporting `bcf.version`, per-topic `<guid>/markup.bcf` (`Title`, `Description`, `TopicType`, `Priority`, `DueDate`, `TopicStatus`, `CreationAuthor`, `AssignedTo`, `Comments`), and `<guid>/viewpoint.bcfv` (3D perspective camera: `CameraViewPoint`, `CameraDirection`, `CameraUpVector`, `FieldOfView`), and importing `Title`, `Description` (UTF-8 byte-clamped), `TopicType`, `Priority`, `DueDate`, and 3D perspective camera (`CameraViewPoint`/`CameraDirection`/`CameraUpVector`) with two-pass pre-validation and intra-archive/project deduplication. Hardened against ZIP bombs (`<= 16 MiB` compressed, `<= 32 MiB` streaming decompressed via `Read::take`, `<= 512` entries, `<= 100:1` compression ratio), path traversal (`..`, absolute, backslash, NUL), duplicate entries (files & directories), and XML entity attacks (`<!DOCTYPE`, `<!ENTITY`, `<?xml-stylesheet`, unknown entities).
- **Live Outbound Webhook Delivery Worker (`src/webhook_worker.rs`, `src/sqlite_store.rs`)**: Durable SQLite `webhook_deliveries` queue with atomic `BEGIN IMMEDIATE` `in_flight` claim/lease (`claim_token`, `locked_until_s` 30s lease), exponential backoff (`30s`, `60s`, `120s`, `240s`, ... capped at `3600s`), dead-letter queue (DLQ), and Admin-only `list_webhook_deliveries`, `replay_dead_letter` (requires active enabled webhook), and `dispatch_due_webhooks`. Signing secrets live in a dedicated non-exported `webhook_secrets` table deleted atomically on `delete_webhook` (canceling `pending`/`in_flight` rows). Every outbound delivery resolves DNS via `tokio::net::lookup_host`, validates every resolved `IpAddr` via `is_blocked_ip` to defeat DNS-rebinding SSRF, formats IPv6 `Host` headers with RFC 9110 brackets, and connects directly to the verified `SocketAddr` with `X-Revcraft-Signature` HMAC-SHA256, 5s timeout, 64 KiB response cap, and no redirects.
