---
name: rvt-binary-forensics
description: Clean-room Microsoft OLE2/CFB binary inspection for Autodesk Revit .rvt and .rfa files: 65,249-byte checksum-page stripping, truncated-gzip and RFC 1950 zlib bounded decompression, Global/ElemTable 12/28/40-byte stride detection, Formats/Latest schema inventory, Global/History MS-DTYP mixed-endian GUIDs, Partitions/* GStep markers, and semantic stream-coverage grading.
---

# RVT Binary Forensics (Clean-Room OLE2/CFB Inspection)

## Scope & Legal Clean-Room Boundary
- **Crate**: `revcraft-rvt-writer` (`proprietary/revcraft-rvt-writer/src/`) in RevCraft Studio (originally mined from `revcraft-formats/src/rvt_cfb.rs`).
- **Strict Clean-Room Rule**: Only parse documented public container standards ([MS-CFB], [MS-DTYP], RFC 1950 zlib, RFC 1952 gzip, RFC 1951 DEFLATE) and publicly documented community stream observations. Zero disassembly of proprietary binaries, zero proprietary SDKs, zero GPL code.

## 1. OLE2 / MS-CFB Container Guardrails
- Validate 8-byte CFB magic `D0 CF 11 E0 A1 B1 1A E1`, `major_version` (v3 = 512B sectors, v4 = 4096B sectors), and `sector_shift` (`9` or `12`).
- Always compute sector offsets with `checked_sector_offset(sector, sector_size)` (`512 + sector * sector_size` via `checked_mul`/`checked_add`) so corrupted FAT/DIFAT indices never wrap or panic.
- Bound FAT chains (`steps < 131_072`), mini-FAT chains (`steps < 65_536`), directory tree depth (`depth <= 64`), and per-stream allocation (`MAX_STREAM_ALLOC = 64 MiB`).

## 2. Revit Checksum-Paged Streams & Bounded Decompression
- **Checksum-Page Geometry**: `Partitions/*`, `Global/*`, and `Formats/Latest` insert a 353-byte ECC/checksum tail after every 64,896-byte payload block (`REVIT_PAGE_TOTAL = 65_249`, `REVIT_PAGE_PAYLOAD = 64_896`). Strip page trailers via `strip_revit_pages` before decompression.
- **Dual Compression Framing**:
  - **Truncated-gzip**: `1F 8B 08 FLG ...` (RFC 1952 header with optional `FEXTRA`/`FNAME`/`FCOMMENT`/`FHCRC`, followed by raw DEFLATE via `flate2::read::DeflateDecoder` — do **not** require a trailing CRC-32/ISIZE footer).
  - **RFC 1950 zlib**: `CM == 8`, `CINFO <= 7`, `FDICT == 0`, `(CMF * 256 + FLG) % 31 == 0` (e.g. `78 01`, `78 9C`, `78 DA`), decoded via `flate2::read::ZlibDecoder`.
- **Zip-Bomb Defense**: Always route both truncated-gzip and RFC 1950 zlib through `inflate_bounded_revit_stream` using `.take((max_bytes as u64).saturating_add(1))`, rejecting with `RvtCfbError::StreamTooLarge` if `out.len() > max_bytes` OR expansion ratio against actual consumed compressed bytes (`decoder.total_in()`) exceeds `100x` above `1 MiB`.

## 3. Core Revit Stream Decoders
- **`BasicFileInfo`**: UTF-16LE `Key: Value` lines -> `BasicFileInfoDetails` (`format_year`, `revit_build`, `worksharing`, `username`, `central_model_path`, `last_save_path`, `locale`, `unique_document_guid`). Graded `Full` only when core `format_year` or `revit_build` fields are recovered.
- **`Global/ElemTable`**: 6-byte header (`[version, marker, count: u32 LE]`), records at `+0x06`, matched strictly with `payload_len % count == 0` and `count <= payload_len / 12` (empty tables yield `Unknown(0)` rather than `Revit2024Plus40`):
  - `Compact12` (12 bytes): `i32` ID + trailing `u32` ref (compact/family files).
  - `Legacy28` (28 bytes): `i32` ID + trailing `u32` owner/partition ref (pre-2024 `.rvt`).
  - `Revit2024Plus40` (40 bytes): `i64` ElementId + trailing `u32` owner/partition ref (Revit 2024+).
- **`Formats/Latest`**: Depaged + inflated class schema inventory (`FormatsClassEntry { class_name, parent_class }`, currently using clean-room text-line `class Name : Parent` extraction).
- **`Global/PartitionTable`**: Workset (`.rvt`) and partition (`.rfa`) names (currently using clean-room `Workset:`/`Partition:` text-line extraction).
- **`Global/History`**: 16-byte Microsoft mixed-endian episode GUIDs per [MS-DTYP §2.3.4.2] (`Data1` u32 LE, `Data2` u16 LE, `Data3` u16 LE, `Data4[0..8]` BE) matched via `EPIS` prefix markers. Pair with `ElemTable` IDs to synthesize Revit `UniqueId` (`<guid>-<8-hex>` for 32-bit non-negative IDs, lossless 64-bit/signed suffix for out-of-range IDs).
- **`Partitions/*`**: Scan for truncated-gzip and RFC 1950 zlib members (capped at 128 members/stream), count `GStep`/`GNode`/`GElem` geometry-step markers (ASCII + UTF-16LE), and decode Revit 2024+ `BuiltInCategory` (`-3_000_000..=-1_999_000`) + 6×`f64` bounding boxes (feet -> meters via `0.3048`).
- **`PartAtom` (`.rfa`)**: Decode `<Extrusion>`, `<Sweep>`, `<Revolve>`, `<Blend>` primitives into watertight `PolyMesh` solids; enforce whitespace/start boundary before attribute names and whitespace/`/`/`>` after tag names so `<Extrusion` never matches `<ExtrusionData` and `id="` never matches `void="`.

## 4. Semantic Stream-Coverage Grading
- Grade each stream class strictly by **semantic decoding depth**: `Full` | `Partial` | `Detected` | `None`.
- **Never** report byte-percentage coverage (a single large opaque preview or unparsed partition blob would skew byte percentages and mislead users about real semantic fidelity).
