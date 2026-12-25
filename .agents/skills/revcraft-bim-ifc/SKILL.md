---
name: revcraft-bim-ifc
description: Pure-Rust BIM, IFC4X3 STEP, clean-room .rvt/.rfa inspection, IBC 2024/ADA compliance, and RevCraft-Pipe DSL workflows for RevCraft.
---

# RevCraft BIM & OpenBIM Agent Skill

Use this skill whenever working on `/home/joelmayer/workspace/revcraft-studio` (or upstream `revcraft`) when authoring/auditing BIM models with `revcraft-engineering` / `revcraft-studio-ui` MCP.

## Core Invariants
1. **Strict Proprietary Boundary**: Upstream `crates/core`, `crates/rvt`, `crates/cowork`, and root `Cargo.toml` remain 100% clean vs `upstream/main`; proprietary engineering solvers live in `proprietary/revcraft-engineering/src/{geom,bim,fea.rs,saf.rs,saf_xlsx.rs,pointcloud.rs,bridge.rs}` alongside `proprietary/revcraft-rvt-writer`, `proprietary/revcraft-cloud-workshare`, and `proprietary/revcraft-studio-ui`.
2. **Zero `unsafe`**: `#![forbid(unsafe_code)]` on every proprietary crate entrypoint.
3. **Clean-Room Only**: All `.rvt`/`.rfa` binary authoring and inspection (`proprietary/revcraft-rvt-writer`) must remain strictly clean-room (OLE2/CFB v3/v4, 65,249-byte ECC page strip, bounded gzip inflation, `PartAtom` XML). Never link proprietary SDKs or commit binary `.rvt`/`.rfa` assets.
4. **IFC4X3 Fidelity**:
   - Every `IfcGloballyUniqueId` must be 22 IFC-base64 chars starting with `0..=3`.
   - Use UTF-8-safe STEP P21 slicing and chained `IfcLocalPlacement` 4×4 resolution.
5. **Vector PDF 1.7 Plotting**:
   - Pure-Rust PDF 1.7 with `flate2` `/FlateDecode` only; encode WinAnsi bytes `>= 0x80` as pure-ASCII PDF octal escapes (`\262` for `²`).

## Studio Verification Workflow
```bash
bash scripts/verify_revcraft_proprietary.sh
```
