---
name: studio-3d-ui
description: Interactive 3D Studio UI invariants for proprietary/revcraft-studio-ui — zero-CDN strict CSP, camera-aware direct 3D manipulation with server-authoritative undo/redo, active workset-lease enforcement, 3D section-box AABB clipping, and CSPRNG hashed single-use WebSocket presence/event streaming.
---

# RevCraft Studio 3D UI (`proprietary/revcraft-studio-ui`)

## Core Architecture & Lock Ordering
1. **Atomic Writer + History Lock Order**: Every mutating handler (`POST /api/studio/elements`, `PATCH /api/studio/elements/{id}`, `DELETE /api/studio/elements/{id}`, `POST /api/studio/undo`, `POST /api/studio/redo`) MUST acquire `state.writer.write()` followed by `state.history.write()` in that exact order, holding both locks while mutating `RvtWriter` and updating `StudioHistory`. Never drop `writer` before updating `history`, and always propagate lock poison as `500 INTERNAL_SERVER_ERROR`.
2. **Active Workset-Lease Enforcement**: Map every `CategoryId` to its discipline workset (`Structure`, `MEP`, `Architecture`) via `workset_for_category()`. Reject authoring, transform, delete, undo, and redo mutations with `409 Conflict` whenever an unexpired workset lease is held by a different user.
3. **Cloud Sync Deletion Propagation**: `POST /api/studio/cloud/sync` MUST emit `DeltaOp::Delete` for any `el-*` element present in the cloud workshare project that no longer exists in the local `RvtWriter`, in addition to `DeltaOp::Upsert` for live elements.

## Security, Auth & WebSocket Invariants
1. **Strict CSP & Zero Inline Code**: `STUDIO_CSP` enforces `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; frame-ancestors 'none'`. Serve `/app.js` with `text/javascript; charset=utf-8`. Never add inline `<script>`, inline event handlers (`onclick=`, `onchange=`, `oninput=`), `innerHTML`/`outerHTML`/`insertAdjacentHTML`, `eval(`, `new Function`, or external CDN URLs.
2. **Single-Use Hashed WS Tickets**: Mint 192-bit CSPRNG 48-hex-char tickets (`WS_TICKET_TTL_S = 30s`), store only their SHA-256 hash in `ws_tickets`, cap per-user (`MAX_WS_TICKETS_PER_USER = 16`) and globally (`MAX_WS_TICKETS = 1024`), consume atomically on upgrade, and re-verify live project membership both pre-upgrade (`403`) and every 30s while connected. Emit `resync_required` on `broadcast::error::RecvError::Lagged`.
3. **Bounded Presence & Geometry Inputs**: Validate all coordinates (`±10_000 m`), dimensions (`0.01..=500 m`), `ttl_s` (`10..=600`), and presence labels (`1..=128` bytes, no control chars). `StudioSectionBox::clip_aabb` MUST fail closed (`None`) on any `NaN` or infinite coordinate.

## Frontend 3D Viewport & Lifecycle Rules
1. **Camera-Aware Direct Manipulation & 3D Transform Gizmos**: Selected elements render X/Y/Z axis translation arrows and a corner resize grip (`S`) via `drawTransformGizmo` + `hitTestGizmoHandle`. Axis drags project screen `(dx, dy)` onto the projected world axis vector 1:1 with a foreshortening guard (`denom >= 36`); `Shift+Drag` and the `"S"` resize grip project through the inverse of `projectPoint()` (`yaw` + clamped `sin(pitch)`). Active drags cancel cleanly on `Escape` or window `blur`, live-update transform inputs during drag, and roll back `bbox_min_m`/`bbox_max_m` on `PATCH` failure.
2. **Live `.ifc`/`.rvt` Import & Desktop Shell**: `POST /api/studio/import/ifc` and `POST /api/studio/import/rvt` (capped at `MAX_IMPORT_BYTES = 4 MiB` on both client and server, `merge`/`replace` modes) MUST map `StructuralColumn`/`StructuralFoundation` to `"Structure"`, validate finite geometry + `MAX_DIM_M` (500 m) bounds, enforce workset leases across every touched discipline (incoming and replaced), hold `writer` -> `history` locks atomically, allocate monotonic IDs on `replace`, push a single `StudioCommand::Imported` for 1-step Undo/Redo, and emit `model_imported` on WS. `revcraft-studio-desktop` binds strictly to `127.0.0.1`, enforces `metadata.is_file()` + `Read::take(MAX_IMPORT_BYTES + 1)` on `--open-file`, pins its WebView init script to exact `window.location.origin === "<origin>"` + `with_navigation_handler` (never URLs or argv), and supports `--features desktop-webview` (`tao` + `wry`).
3. **WebSocket Reconnect & Timer Hygiene**: Always clear `heartbeatTimer` on socket `close` and schedule bounded exponential-backoff reconnect (`1s..15s`); clear both timers and close the prior socket when auth credentials change.

## Verification Checklist
- Run `bash scripts/verify_revcraft_proprietary.sh` (6/6 PASS: 0 upstream drift, 0 Autodesk assets, `#![forbid(unsafe_code)]`, `fmt`, `clippy -D warnings`, `cargo test --workspace`).
