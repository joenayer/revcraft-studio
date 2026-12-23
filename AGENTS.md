# RevCraft Studio — Proprietary Agent Guide & Skill Index

This repository (`joenayer/revcraft-studio`, strictly private & proprietary) houses RevCraft Studio's clean-room proprietary pillars alongside an untouched upstream mirror of `IPedrax/BIMCraft`.

## Hard Guardrails (Enforced by `scripts/verify_revcraft_proprietary.sh`)
1. **Zero Upstream Drift**: `crates/core`, `crates/rvt`, `crates/cowork`, and root `Cargo.toml` MUST remain at 0 diff and 0 untracked files vs `upstream/main`.
2. **Clean-Room Only**: Never commit `.rvt`, `.rfa`, `.rte`, `.rft`, or `.adsklib` binary assets or any third-party proprietary code.
3. **Memory Safety**: Every proprietary crate entrypoint (`lib.rs`, `bin/*.rs`) MUST enforce `#![forbid(unsafe_code)]`.
4. **Verification Gate**: Always run `bash scripts/verify_revcraft_proprietary.sh` (6/6 guardrails PASS: isolation, clean-room asset check, `forbid(unsafe_code)`, `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace`).

## Repo-Local Skills (`.agents/skills/`)
Always read the relevant skill before modifying its pillar:
- **`.agents/skills/rvt-cleanroom-writer/SKILL.md`** — Clean-room `.rvt`/`.rfa` MS-CFB writer invariants: MS-DTYP §2.3.4.2 mixed-endian GUIDs, strict RFC 1952 `GzDecoder`, fail-closed multi-page (>32 KiB) CFB unpaging with pre-allocation cap, 8-variant SI-to-feet `ParameterSet` binary framing, and XML 1.0 `/PartAtom` escaping.
- **`.agents/skills/openbim-interchange-qto/SKILL.md`** — OpenBIM interchange (IFC4 STEP `IFCRELAGGREGATES` WR31, COBie 2.4), 2D vector plotting (SVG 1.1, strict DXF R12 `$MEASUREMENT=1` + `LTYPE CONTINUOUS`), 4D CPM / 5D QTO (`RCIQ` v1), Scan-to-BIM point clouds (`E57`/`LAS 1.4`), fabrication spools & cut lists, and phased demolition/renovation deltas (`RCFS` v1).
- **`.agents/skills/cloud-workshare-wal-ws/SKILL.md`** — Self-hosted Cloud Worksharing invariants: one-time `PRAGMA journal_mode = WAL`, `BEGIN IMMEDIATE` optimistic-version SQLite transactions, HS256 JWT & SHA-256 hashed API-key auth, pre-upgrade + live WebSocket RBAC re-checks, content-addressed SHA-256 snapshot blob store, async `WorkshareClient`, and env-only secret handling in `revcraft-cloud-server`.
- **`.agents/skills/studio-3d-ui/SKILL.md`** — Interactive 3D Studio UI invariants (`proprietary/revcraft-studio-ui`): atomic `writer`+`history` lock ordering, active workset-lease enforcement, cloud-sync deletion propagation, `StudioSectionBox` AABB clipping, CSPRNG SHA-256 hashed single-use WS tickets, camera-aware `Shift+Drag` with rollback, WS auto-reconnect/timer cleanup, and strict `script-src 'self'` CSP.

## Proprietary Pillars & Specs
- **Integrated 3D Studio UI (`proprietary/revcraft-studio-ui`, `docs/STUDIO_UI_SPEC.md`)** — Zero-CDN interactive 3D Web/Desktop UI (Phases 1–2) unifying `revcraft-rvt-writer` (Phases 1–15) and `revcraft-cloud-workshare` (Phases 1–9) with real-time WebSocket presence & workset-lock cursors, camera-aware direct 3D manipulation + server-authoritative undo/redo, live 3D section-box clipping, `Authorization: Bearer` JWT + `X-API-Key` RBAC, and strict `script-src 'self'` CSP (`/app.js`).
