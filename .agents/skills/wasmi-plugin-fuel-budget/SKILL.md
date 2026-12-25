---
name: wasmi-plugin-fuel-budget
description: Budgeting and optimizing BIMCraft WASM plugins under wasmi's 20M instruction fuel cap — compact host queries (assets brief:true), category-scoped element pagination, room-sampling limits with explicit truncation disclosure, and zero-WASI cdylib guardrails.
---

# WASM Plugin Fuel Budgeting (`wasmi` 20M Instruction Cap)

Use this skill when designing, implementing, or debugging BIMCraft WASM plugins (`crates/plugin-sdk` + `wasm32-unknown-unknown` `cdylib`) that execute inside `wasmi`'s deterministic 20,000,000-instruction fuel budget per command invocation.

## 1. Fuel Cost Anatomy in `wasmi`

- **JSON parsing dominates fuel**: `serde_json::from_str` on large host responses (full `inspect`, unfiltered `elements`, or full `assets` payloads with textures/styles/hatch definitions) can consume 10M–25M instructions on a single call and trap with `OutOfFuel` before any solver runs.
- **Avoid double-fetching**: Never call `elements` twice for the same category in one command; pass a fetched slice or `BimModel` into composite commands (e.g. `engineering_audit`) rather than re-querying the host.
- **Keep WASM binary & allocator lean (Empirical `opt-level = "s"` Rule)**:
  - **NEVER use `opt-level = "z"` or `wasm-opt -Oz`** on plugins that deserialize multi-category JSON payloads: LLVM's `minsize` strips `serde_json` loop unrolling/inlining and triggers `OutOfFuel` traps under `wasmi`'s 20M instruction cap (measured on `revcraft-engineering` Milestone #8: `opt-level = "z"` shrunk binary to `920.5 KiB` but tripped `OutOfFuel` on `fea_check`, `saf_analytical_export`, and `engineering_audit`).
  - **Use `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`** (and `wasm-opt -Os` if Binaryen is installed): balances compact binary size (`1044.0 KiB` vs `1188.9 KiB` at `opt-level = 2` for 13 commands) while staying comfortably inside `wasmi`'s 20M fuel cap, with **zero** WASI imports (`imports == 0`).
  - **Enforce a hard WASM size-budget guardrail** in `scripts/verify_revcraft_plugin.sh` (e.g., `MAX_WASM_BYTES = 1280 * 1024` / `1.25 MiB`) alongside live `bimcraft-cli` execution of every command.

## 2. Host Query Patterns That Stay Under 20M Fuel

### A. Compact Asset & Material Queries (`assets { brief: true }`)
- When resolving material physical properties (`density`, `mass_per_m2`, `grade`) from the host, prefer compact queries (`assets { "kind": "materials", "brief": true }` when supported by the host) or explicit caller-supplied `host_materials` / `material_overrides` parameters rather than parsing full `inspect` or verbose `assets` payloads.
- Validate explicit parameter maps before issuing host calls so invalid inputs fail fast with `0` wasted host round-trips.

### B. Category-Scoped & Paginated Element Queries
- Always filter `elements` by explicit `category` (e.g. `beam`, `column`, `wall`, `slab`, `room`) and only query categories required by the active command.
- When a composite command (such as an all-in-one audit) touches multiple domains, cap high-cardinality secondary categories (e.g. `room_limit: Some(2)` for daylight sampling) so total fuel across all solvers stays comfortably below 20M on multi-story models.

### C. Explicit Truncation Disclosure (Never Silently Drop Data)
- Whenever a query or solver caps elements (rooms, beams, columns, etc.) for fuel safety, **never** silently truncate:
  - Emit structured counts in JSON: `<entity>_total`, `<entity>_sampled`, and `<entity>_truncated: bool` (e.g. `rooms_total`, `rooms_sampled`, `rooms_truncated`).
  - Surface a clear human-readable notice in Markdown output whenever `<entity>_truncated == true` (e.g. `Sampled 2 of 6 rooms (4 omitted for WASM fuel budget; run daylight_bem directly for full-model coverage)`).

## 3. Verification & Guardrail Checklist

1. Compile for `wasm32-unknown-unknown --release` and verify `0` WASI imports.
2. Execute every plugin command live via `bimcraft-cli` on both `--sample` and a realistic multi-story IFC model (e.g. `two_story_office.ifc`), asserting zero `OutOfFuel` traps.
3. Unit-test parameter validation and truncation-disclosure formatting natively (`cargo test`) alongside `cargo clippy --all-targets -- -D warnings`.
