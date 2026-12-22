---
name: rvt-cleanroom-writer
description: Clean-room pure-Rust .rvt and .rfa binary container writer invariants for revcraft-studio: MS-CFB stream layout, 64-bit vs 32-bit ElementId framing, Global/History MS-DTYP mixed-endian GUIDs, Global/PartitionTable, typed ParameterSet SI-to-feet conversion, .rfa PartAtom solid primitives, XML/BasicFileInfo sanitization, and atomic writes.
---

# Clean-Room `.rvt` / `.rfa` Binary Writer Skill

## Legal & Isolation Boundaries
1. **Strict Clean-Room**: Zero Autodesk templates, `.rfa` families, icons, binaries, or proprietary SDK code anywhere in the repo. Every stream is synthesized from public MS-CFB, MS-DTYP, RFC 1952 gzip, PNG, and UTF-16LE/XML standards.
2. **Upstream Isolation**: All writing code lives under `proprietary/revcraft-rvt-writer/` inside the isolated `proprietary/` Cargo workspace. Root `Cargo.toml`, `crates/core`, `crates/rvt`, and `crates/cowork` MUST remain at **0 diff** and **0 untracked files** vs `upstream/main`.
3. **Memory Safety**: Every crate entrypoint MUST enforce un-commented `#![forbid(unsafe_code)]`.

## Binary Encoding Guardrails
- **`/BasicFileInfo`**: Reject `\r`, `\n`, and `\0` in all caller-supplied string fields before emitting UTF-16LE `Key: value\r\n` lines so callers cannot inject fake `Format:` or `Unique Document GUID:` headers.
- **`/Global/ElemTable`**:
  - Reject `ElementId == 0` and `ElementId == u32::MAX`.
  - 2024+ uses **40-byte** records (64-bit `ElementId`); <=2023 uses **28-byte** records (32-bit `ElementId`).
  - Pad with 5 non-colliding sentinel IDs so table stride detection is unambiguous.
- **`/Partitions/21`**:
  - Patch frame length headers dynamically (`f[8..12]` for 64-bit, `f[4..8]` for 32-bit) so `refs.len() != 1` never emits a stale length.
  - Reject `refs > u32::MAX` when targeting `<= 2023`.
  - Interleave 16-byte page trailers after every `32_768`-byte payload chunk (`PAGE_STORED = 32_784`).
- **`/Global/History`**: Encode canonical UUIDs into 16-byte Microsoft mixed-endian GUIDs per [MS-DTYP §2.3.4.2] (`Data1` u32 LE, `Data2` u16 LE, `Data3` u16 LE, `Data4[0..8]` BE) prefixed with `EPIS`, gzip-compressed.
- **`/Global/PartitionTable`**: Emit `Workset: <name>` (`.rvt`) or `Partition: <name>` (`.rfa`) lines, rejecting CR/LF/NUL, gzip-compressed.
- **`/Global/ParameterSet`**: Validate finite values, SI-to-internal-feet conversion (`1 ft = 0.3048 m`, `sq ft`, `cu ft`), and canonical UUIDs for shared parameters.
- **`/PartAtom` (`.rfa`) & `/TransmissionData`**: Escape all XML attributes/text (`&`, `<`, `>`, `"`, `'`). Validate positive finite solid dimensions (`Extrusion`, `Sweep`, `Revolve` in `(0, 360]`, `Blend`).
- **Error Propagation & Durability**: Never swallow `flate2` write/finish errors. Write files atomically via same-directory unique temp file + `sync_all()` + `rename()`.

## Verification Bar
- Run `bash scripts/verify_revcraft_proprietary.sh` (6/6 guardrails PASS).
- Round-trip generated `.rvt` and `.rfa` files through both `bimcraft-rvt` (`Revit::open`, `BasicFileInfo::parse`, `inventory()`, `preview::find`) and `rvt-binary-forensics` decoders (`Global/History`, `Global/PartitionTable`, `ParameterSet`, `PartAtom`).
