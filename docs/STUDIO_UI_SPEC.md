# RevCraft Studio Interactive 3D Web/Desktop UI Specification

**Repository:** `joenayer/revcraft-studio` (Private & Proprietary)  
**Crate:** `proprietary/revcraft-studio-ui`  
**Status:** Phase 1 Completed & Verified (`cd0728b14`); Phase 2 Completed & Verified (`43acae912`); Phase 3 Completed & Verified (`8842979c8`); Phase 4 Completed & Verified (`506db8917`); Phase 5 Completed & Verified (`3c278fa7b`); Phase 6 Completed & Verified (Automated AABB/SAT Clash Detection Engine backed by 15-axis `OrientedBox3D` SAT kernel + Deduplicated BCF Clash Pin Sync + RFC-4180 CSV & Pure-Rust Multi-Page PDF 1.4 Clash Report Export + Live Collaborator Presence Strip & Workset-Conflict Banner)

## 1. Architecture & Isolation
- Lives strictly under `proprietary/revcraft-studio-ui/` (`0` diff and `0` untracked files on `crates/core`, `crates/rvt`, `crates/cowork`, root `Cargo.toml`; `0` Autodesk binary assets; `#![forbid(unsafe_code)]` in both `src/lib.rs` and `src/bin/revcraft_studio_ui.rs`).
- Single pure-Rust Axum server (`revcraft-studio-ui`) merging the interactive 3D Studio UI, `/api/studio/*` dual-engine endpoints, and the complete `revcraft-cloud-workshare` `/healthz` + `/v1/*` REST & WebSocket API on one process and port.
- Zero external CDN dependencies (`0` `http://`/`https://` URLs), zero `innerHTML` usage, zero inline `<script>` tags or `onclick`/`onchange` handlers; client logic is served from embedded `GET /app.js` with strict CSP:
  `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; frame-ancestors 'none'`.

## 2. HTTP Route Contract
| Method | Path | Min Role | Description |
| --- | --- | --- | --- |
| `GET` | `/` | Public | Embedded `studio_app.html` with strict CSP, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Cache-Control: no-store`. |
| `GET` | `/app.js` | Public | Embedded `studio_app.js` (`text/javascript; charset=utf-8`, `nosniff`, `no-store`). |
| `GET` | `/api/studio/health` | Public | Returns `StudioHealthResponse` (`status`, `engine`, `version`, `project_id`). |
| `GET` | `/api/studio/scene` | `Viewer+` | Returns `StudioSceneResponse` (3D physical model elements filtered via `is_3d_model_category`, levels/grids counts, transformed Scan-to-BIM point cloud samples, `undo_depth`, `redo_depth`, active `section_box`). |
| `POST` | `/api/studio/elements` | `Editor+` | Validates `CreateElementRequest`, places a parametric element into `RvtWriter`, pushes undo command, broadcasts `element_created`, returning `201 Created` + `SceneElementDto`. |
| `PATCH` | `/api/studio/elements/{id}` | `Editor+` | Translates and/or resizes an existing 3D element (`UpdateElementRequest`), validates coordinate/dimension bounds, pushes undo command, broadcasts `element_updated`. |
| `PATCH` | `/api/studio/elements/{id}/meta` | `Editor+` | Updates BIM metadata (`type_id`, `mark`, `level_name`, `comments`, `unit_cost_override_usd`), verifies category match and workset lease, optionally applies type dims with atomic undo (`apply_type_dims`), broadcasts `element_updated`. |
| `DELETE` | `/api/studio/elements/{id}` | `Editor+` | Removes an existing 3D element (preserving its `ElementSpec` and `ElementPhaseSpec` on the undo stack), broadcasts `element_deleted`, returning `DeleteElementResponse`. |
| `GET` | `/api/studio/families` | `Viewer+` | Lists all seeded & user-created `StudioFamilyTypeDto` entries backed by `RvtWriter::add_type(TypeSpec)` with live instance counts. |
| `POST` | `/api/studio/families` | `Editor+` | Creates a new family type (`CreateFamilyTypeRequest`, bounded by `MAX_STUDIO_FAMILIES = 256`), registers `TypeSpec` in `RvtWriter`, enforces workset lease, broadcasts `family_updated`. |
| `PATCH` | `/api/studio/families/{id}` | `Editor+` | Updates family type name/dims/cost/fire rating/parameters (`UpdateFamilyTypeRequest`), optionally propagates default dimensions to all placed instances via a single atomic `StudioCommand::BatchUpdated` undo entry, broadcasts `family_updated`. |
| `GET` | `/api/studio/schedules/qto` | `Viewer+` | Computes live BIM Schedule & 5D QTO (`StudioScheduleResponse`: per-element rows, quantities, unit/total USD costs, category subtotals, grand totals). |
| `GET` | `/api/studio/export/schedule-csv` | `Viewer+` | Exports live BIM Schedule & 5D QTO as RFC-4180 CSV (`text/csv; charset=utf-8`) with spreadsheet formula-injection neutralization (`=`, `+`, `-`, `@`, `\t`, `\r`). |
| `GET` | `/api/studio/export/schedule-pdf` | `Viewer+` | Exports live multi-page Landscape US Letter PDF 1.4 BIM Schedule & 5D QTO Sheet (`application/pdf`, pure Rust, zero external crates). |
| `GET` | `/api/studio/clashes` | `Viewer+` | Runs X-axis sweep-and-prune `AABB/SAT` 3D clash detection (backed by the 15-axis `OrientedBox3D` SAT kernel with true Euclidean clearance distance; `tolerance_m` `0.0..=1.0`, optional `discipline_a`/`discipline_b`, `include_hosted_openings`), offloaded to `spawn_blocking`, skipping coplanar touches (`<= 1 mm`), annotating existing non-`Closed` BCF clash issues (`StudioClashReport`, capped at `MAX_CLASH_RESULTS = 500`). |
| `POST` | `/api/studio/clashes/sync-bcf` | `Reviewer+` | Auto-generates deduplicated `IssueKind::Clash` BCF pins at exact intersection centroids (canonical `el-A:el-B` key dedup against non-`Closed` BCF issues so resolved/re-introduced clashes can be re-created; `max_create` validated `1..=100`, default `50`), broadcasts `clashes_synced` WS event when `created_count > 0`. |
| `GET` | `/api/studio/export/clash-csv` | `Viewer+` | Exports live 3D Clash Coordination Report as RFC-4180 CSV (`text/csv; charset=utf-8`, `nosniff`) with spreadsheet formula-injection neutralization. |
| `GET` | `/api/studio/export/clash-pdf` | `Viewer+` | Exports live multi-page Landscape US Letter PDF 1.4 Clash Detection Report (`application/pdf`, `nosniff`, pure Rust, zero external crates). |
| `POST` | `/api/studio/undo` | `Editor+` | Pops from the bounded server undo stack (`MAX_UNDO_HISTORY = 128`), reverses Create/Update/Delete, broadcasts `scene_changed` (`409 Conflict` when empty). |
| `POST` | `/api/studio/redo` | `Editor+` | Pops from the redo stack, reapplies Create/Update/Delete, broadcasts `scene_changed` (`409 Conflict` when empty). |
| `GET` | `/api/studio/section-box` | `Viewer+` | Returns the active `StudioSectionBox` (`enabled`, `min_m`, `max_m`). |
| `PUT` | `/api/studio/section-box` | `Editor+` | Validates (`min < max` per axis within `[-10_000, 10_000]` m), persists the 3D section box, and broadcasts `section_box_updated`. |
| `GET` | `/api/studio/collaboration` | `Viewer+` | Returns `StudioCollaborationSnapshot`: active collaborator presence + 3D cursors (`StudioCursorEntry`) and live discipline workset locks (`StudioWorksetLock`). |
| `POST` | `/api/studio/presence` | `Reviewer+` | Validates `StudioPresenceHeartbeatRequest` (`ttl_s` `10..=600`, finite `cursor_m`), updates durable SQLite Phase 9 presence + 3D cursor overlay, broadcasts `presence_updated`. |
| `GET` | `/api/studio/bcf/pins` | `Viewer+` | Lists all project BCF coordination issues as 3D `StudioBcfPinDto` markers (viewpoint target or element centroid fallback). |
| `POST` | `/api/studio/bcf/pins` | `Reviewer+` | Validates `CreateStudioBcfPinRequest` (`title` `1..=160`, finite `pin_m` within `±10_000 m`, distinct `camera_position_m`), persists BCF issue to Cloud Workshare, broadcasts `bcf_pin_created`. |
| `POST` | `/api/studio/bcf/pins/{id}/transition` | `Reviewer+` | Validates `TransitionStudioBcfPinRequest` (`status`, optional `note`), transitions BCF issue status, broadcasts `bcf_pin_updated`. |
| `POST` | `/api/studio/ws-ticket` | `Viewer+` | Mints a CSPRNG single-use 48-hex-char opaque WebSocket ticket (`WS_TICKET_TTL_S = 30s`, capped at `MAX_WS_TICKETS = 1024`) so JWTs/API keys never appear in WS URLs. |
| `GET` | `/api/studio/ws` | `Viewer+` | Real-time WebSocket stream (`Authorization`/`X-API-Key` OR single-use `?ticket=<opaque>`), with pre-upgrade membership verification, 30s live RBAC re-check, and `resync_required` on broadcast lag. |
| `GET` | `/api/studio/export/rvt` | `Viewer+` | Serializes live native `.rvt` OLE/CFB container (`application/octet-stream`, `X-Revcraft-Sha256`, `nosniff`). |
| `GET` | `/api/studio/export/ifc4` | `Viewer+` | Exports live IFC4 STEP (`ISO-10303-21`). |
| `GET` | `/api/studio/export/dxf` | `Viewer+` | Exports live DXF R12 floor plan (`AC1009`, `$MEASUREMENT`). |
| `GET` | `/api/studio/export/svg` | `Viewer+` | Exports live 2D SVG 1.1 architectural sheet (`image/svg+xml`). |
| `GET` | `/api/studio/export/cobie` | `Viewer+` | Exports live 10-sheet COBie 2.4 bundle as JSON `BTreeMap<String, String>`. |
| `POST` | `/api/studio/import/ifc` | `Editor+` | Imports a raw IFC2x3/IFC4 STEP file (up to `MAX_IMPORT_BYTES = 4 MiB`, `?mode=merge\|replace&filename=...`) via `bimcraft-core::import::ifc`, enforcing workset leases, element caps, atomic `StudioCommand::Imported` undo/redo, and `model_imported` WS broadcast. |
| `POST` | `/api/studio/import/rvt` | `Editor+` | Imports a raw `.rvt` MS-CFB file (up to `MAX_IMPORT_BYTES = 4 MiB`, `?mode=merge\|replace&filename=...`) via `bimcraft-rvt::Revit::detailed_inventory` + parametric fallback, enforcing workset leases, element caps, atomic undo/redo, and `model_imported` WS broadcast. |
| `GET` | `/api/studio/analytics/summary` | `Viewer+` | Returns `StudioAnalyticsSummary` (Phases 14–15: 4D CPM, 5D QTO, Scan-to-BIM deviations, Fabrication Spools, Phased Renovation Delta, Coordination View clashes). |
| `GET` | `/api/studio/cloud/status` | `Viewer+` | Returns `StudioCloudStatus` (central revision, workset count, open BCF issues, active presence, stored artifacts). |
| `POST` | `/api/studio/cloud/sync` | `Editor+` | Borrows discipline worksets (`now`, 300s TTL; returns `409` on lock conflict), commits `sync_delta`, stores `.rvt` SHA-256 blob + `ModelArtifact`, computes Cloud `ClashMatrixReport`, and cleanly releases acquired workset leases on completion or error. |
| `*` | `/healthz`, `/v1/*` | Per Workshare | Full merged `revcraft-cloud-workshare` REST + WebSocket API. |

## 3. Exported Rust Types & Validation Bounds
- **Core State & DTOs (`src/lib.rs`, `src/phase5.rs`, `src/phase6.rs`)**: `StudioState`, `StudioHealthResponse`, `SceneElementDto`, `StudioSceneResponse`, `CreateElementRequest`, `UpdateElementRequest`, `DeleteElementResponse`, `UndoRedoResponse`, `StudioSectionBox`, `StudioPresenceHeartbeatRequest`, `StudioCursorEntry`, `StudioWorksetLock`, `StudioCollaborationSnapshot` (incl. `current_user`), `StudioBcfPinDto`, `CreateStudioBcfPinRequest`, `TransitionStudioBcfPinRequest`, `StudioWsTicketResponse`, `StudioWsEvent`, `StudioAnalyticsSummary`, `StudioCloudStatus`, `StudioCloudSyncResponse`, `OrientedBox3D`, `StudioClashQuery`, `StudioClashItem`, `StudioClashReport`, `SyncClashesBcfRequest`, `SyncClashesBcfResponse`.
- **Constants**: `DEFAULT_STUDIO_PROJECT_ID = "studio-showcase"`, `DEFAULT_VIEW_ID = 6001`, `DEFAULT_SHEET_ID = 7001`, `DEFAULT_SCAN_ID = 15001`, `DEFAULT_PHASE_ID = 5002`, `DEFAULT_COORD_VIEW_ID = 15021`, `MAX_STUDIO_BODY_BYTES = 512 * 1024` (512 KiB `DefaultBodyLimit`), `MAX_IMPORT_BYTES = 4 * 1024 * 1024`, `MAX_STUDIO_ELEMENTS = 10_000`, `MAX_COORD_M = 10_000.0`, `MIN_DIM_M = 0.01`, `MAX_DIM_M = 500.0`, `MAX_UNDO_HISTORY = 128`, `WS_TICKET_TTL_S = 30`, `MAX_WS_TICKETS = 1024`, `MAX_WS_TICKETS_PER_USER = 16`, `MAX_ACTIVE_CURSORS = 256`, `MAX_PRESENCE_LABEL_LEN = 128`, `MAX_BCF_TITLE_LEN = 160`, `MAX_BCF_DESC_LEN = 2_000`, `MAX_BCF_NOTE_LEN = 512`, `MAX_BCF_ELEMENT_IDS = 32`, `STUDIO_EVENT_BUS_CAPACITY = 256`, `COPLANAR_EPS_M = 0.001`, `MAX_CLASH_TOLERANCE_M = 1.0`, `MAX_CLASH_RESULTS = 500`, `DEFAULT_SYNC_BCF_LIMIT = 50`, `MAX_SYNC_BCF_LIMIT = 100`.
- **Concurrency, Workset & WS Invariants**: All authoring/undo/redo handlers hold `writer` -> `history` locks in strict order and enforce active collaborator workset leases (`409 Conflict` when locked by another user). `POST /api/studio/cloud/sync` propagates `DeltaOp::Delete` for removed studio elements alongside `DeltaOp::Upsert`. `ws_tickets` stores SHA-256 digests of single-use 192-bit CSPRNG tickets with per-user (`16`) and global (`1024`) bounds. `StudioSectionBox::clip_aabb` fails closed (`None`) on any non-finite (`NaN`/`Inf`) coordinate.
- **Supported Quick-Add Categories**: `Wall`, `Floor`, `Roof`, `Door`, `Window`, `Column`, `Beam`, `Pipe`, `Duct`.

## 4. Authentication, CLI & Environment Variables
- **Dual Auth (`require_studio_role`)**: Accepts `Authorization: Bearer <HS256/OIDC JWT>` OR `X-API-Key: <key>` (both selectable in the UI auth modal, stored in `sessionStorage` only). Enforces `principal.check_project_scope`, project membership, and `Viewer` / `Reviewer` / `Editor` / `Admin` hierarchy.
- **Environment Variables (`revcraft_studio_ui`)**:
  - `REVCRAFT_JWT_SECRET` (required, `>= 32` bytes; strictly env-only)
  - `REVCRAFT_STUDIO_ADDR` (optional, default `127.0.0.1:8790`)
  - `REVCRAFT_STUDIO_DATA_DIR` (optional, default `./revcraft-studio-data`)
  - `REVCRAFT_STUDIO_ADMIN` (optional, default `studio-admin`)
- **CLI Flags (`revcraft-studio-ui`)**: `--help` / `-h`, `--print-dev-token` (local dev only; prints 12-hour HS256 JWT on stdout). `--secret*` / `--token*` flags are rejected with exit code `2`.
- **Native Desktop Shell (`revcraft-studio-desktop`)**: Packaged loopback-only (`127.0.0.1`) native desktop launcher (`#![forbid(unsafe_code)]`) with CSPRNG ephemeral HS256 secret, bounded `--open-file <path.ifc|.rvt>` startup preload (`<= MAX_IMPORT_BYTES`), `--port`, `--data-dir`, `--admin`, `--title`, `--headless`, and optional `--features desktop-webview` (`tao` + `wry` embedded WebKit2GTK/WebView2/WKWebView window with exact-origin `sessionStorage` bootstrap and origin-pinned navigation handler).
