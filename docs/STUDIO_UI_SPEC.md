# RevCraft Studio Interactive 3D Web/Desktop UI Specification

**Repository:** `joenayer/revcraft-studio` (Private & Proprietary)  
**Crate:** `proprietary/revcraft-studio-ui`  
**Status:** Phase 1 Completed & Verified (Integrated Interactive 3D BIM Studio Web/Desktop UI wiring `revcraft-rvt-writer` Phases 1–15 and `revcraft-cloud-workshare` Phases 1–9)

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
| `GET` | `/api/studio/scene` | `Viewer+` | Returns `StudioSceneResponse` (3D physical model elements filtered via `is_3d_model_category`, levels/grids counts, transformed Scan-to-BIM point cloud samples). |
| `POST` | `/api/studio/elements` | `Editor+` | Validates `CreateElementRequest` and places a parametric element into `RvtWriter`, returning `201 Created` + `SceneElementDto`. |
| `GET` | `/api/studio/export/rvt` | `Viewer+` | Serializes live native `.rvt` OLE/CFB container (`application/octet-stream`, `X-Revcraft-Sha256`, `nosniff`). |
| `GET` | `/api/studio/export/ifc4` | `Viewer+` | Exports live IFC4 STEP (`ISO-10303-21`). |
| `GET` | `/api/studio/export/dxf` | `Viewer+` | Exports live DXF R12 floor plan (`AC1009`, `$MEASUREMENT`). |
| `GET` | `/api/studio/export/svg` | `Viewer+` | Exports live 2D SVG 1.1 architectural sheet (`image/svg+xml`). |
| `GET` | `/api/studio/export/cobie` | `Viewer+` | Exports live 10-sheet COBie 2.4 bundle as JSON `BTreeMap<String, String>`. |
| `GET` | `/api/studio/analytics/summary` | `Viewer+` | Returns `StudioAnalyticsSummary` (Phases 14–15: 4D CPM, 5D QTO, Scan-to-BIM deviations, Fabrication Spools, Phased Renovation Delta, Coordination View clashes). |
| `GET` | `/api/studio/cloud/status` | `Viewer+` | Returns `StudioCloudStatus` (central revision, workset count, open BCF issues, active presence, stored artifacts). |
| `POST` | `/api/studio/cloud/sync` | `Editor+` | Borrows discipline worksets (`now`, 300s TTL; returns `409` on lock conflict), commits `sync_delta`, stores `.rvt` SHA-256 blob + `ModelArtifact`, computes Cloud `ClashMatrixReport`, and cleanly releases acquired workset leases on completion or error. |
| `*` | `/healthz`, `/v1/*` | Per Workshare | Full merged `revcraft-cloud-workshare` REST + WebSocket API. |

## 3. Exported Rust Types & Validation Bounds
- **Core State & DTOs (`src/lib.rs`)**: `StudioState`, `StudioHealthResponse`, `SceneElementDto`, `StudioSceneResponse`, `CreateElementRequest`, `StudioAnalyticsSummary`, `StudioCloudStatus`, `StudioCloudSyncResponse`.
- **Constants**: `DEFAULT_STUDIO_PROJECT_ID = "studio-showcase"`, `MAX_STUDIO_BODY_BYTES = 512 * 1024` (512 KiB `DefaultBodyLimit`), `MAX_STUDIO_ELEMENTS = 10_000`, `MAX_COORD_M = 10_000.0`, `MIN_DIM_M = 0.01`, `MAX_DIM_M = 500.0`.
- **Supported Quick-Add Categories**: `Wall`, `Floor`, `Roof`, `Door`, `Window`, `Column`, `Beam`, `Pipe`, `Duct`.

## 4. Authentication, CLI & Environment Variables
- **Dual Auth (`require_studio_role`)**: Accepts `Authorization: Bearer <HS256/OIDC JWT>` OR `X-API-Key: <key>` (both selectable in the UI auth modal, stored in `sessionStorage` only). Enforces `principal.check_project_scope`, project membership, and `Viewer` / `Reviewer` / `Editor` / `Admin` hierarchy.
- **Environment Variables (`revcraft_studio_ui`)**:
  - `REVCRAFT_JWT_SECRET` (required, `>= 32` bytes; strictly env-only)
  - `REVCRAFT_STUDIO_ADDR` (optional, default `127.0.0.1:8790`)
  - `REVCRAFT_STUDIO_DATA_DIR` (optional, default `./revcraft-studio-data`)
  - `REVCRAFT_STUDIO_ADMIN` (optional, default `studio-admin`)
- **CLI Flags**: `--help` / `-h`, `--print-dev-token` (local dev only; prints 12-hour HS256 JWT on stdout). `--secret*` / `--token*` flags are rejected with exit code `2`.
