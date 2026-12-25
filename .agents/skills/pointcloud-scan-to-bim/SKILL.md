---
name: pointcloud-scan-to-bim
description: Clean-room ASPRS LAS 1.2/1.4 binary and ASCII XYZ/PTS point-cloud ingestion, deterministic voxel downsampling, SplitMix64 RANSAC + 3x3 Jacobi PCA plane extraction, USIBD LOA 10-50 deviation audit, and RevCraft-Pipe DSL generation.
---

# Point-Cloud Scan-to-BIM Pipeline

## 1. Binary ASPRS LAS 1.2 / 1.4 & ASCII XYZ/PTS Ingestion

- **Magic Signature**: `b"LASF"` (4 bytes). Reject compressed `.laz` when bit 7 (`0x80`) or bit 6 (`0x40`) of `point_data_record_format` (byte 104) is set.
- **Version-Specific Header Size & Point Count**:
  - LAS 1.2 (`header_size >= 227`): legacy `u32` point count at offset 107.
  - LAS 1.4 (`header_size >= 375`): `u64` extended point count at offset 247 (fallback to legacy if 0).
  - Coordinate transform: $X = X_{\text{int}} \cdot s_x + x_0$, $Y = Y_{\text{int}} \cdot s_y + y_0$, $Z = Z_{\text{int}} \cdot s_z + z_0$ (reject non-finite scales/offsets).
- **Hard Security Bounds**:
  - `MAX_LAS_BYTES = 256 MiB`, `MAX_CLOUD_POINTS = 2_000_000`.
  - Always use `checked_mul` / `checked_add` for `offset_to_point_data + count * record_len <= data.len()`.
- **ASCII XYZ/PTS**: Support optional leading point-count line (PTS), whitespace/comma delimiters, `#`/`//` comments, and optional RGB/intensity trailing columns.

## 2. Deterministic Voxel Downsampling & RANSAC + Jacobi PCA

- **Voxel Grid Centroids**: Quantize $(x, y, z) \mapsto (\lfloor x/v \rfloor, \lfloor y/v \rfloor, \lfloor z/v \rfloor)$ into a `BTreeMap<(i64, i64, i64), (Vec3, usize)>` for bit-for-bit deterministic centroids across platforms.
- **Sequential Multi-Plane RANSAC**:
  - Deterministic `SplitMix64` PRNG (fixed seed `0x5245_5643_5241_4654`).
  - Sample 3 non-collinear points ($\|(p_2 - p_1) \times (p_3 - p_1)\| > 10^{-8}$), count inliers within `dist_threshold_m`.
  - Refit inliers via exact 3×3 symmetric covariance matrix **Jacobi eigensolver** (smallest-eigenvalue eigenvector = optimal total-least-squares plane normal).
  - Canonicalize normal sign (first non-zero component $> 0$) and classify: $|n_z| \ge 0.85$ → `Floor` ($z \le z_{\text{mid}}$) / `Ceiling` ($z > z_{\text{mid}}$); $|n_z| \le 0.25$ → `Wall`; else `Sloped`.

## 3. USIBD LOA 10–50 Deviation Audit & DSL Synthesis

- Compute per-plane RMS, P95, and max absolute orthogonal deviation in millimeters.
- **USIBD Level of Accuracy (95% confidence, P95)**:
  - `LOA 50`: $\le 1\,\text{mm}$; `LOA 40`: $\le 5\,\text{mm}$; `LOA 30`: $\le 15\,\text{mm}$; `LOA 20`: $\le 50\,\text{mm}$; `LOA 10`: $> 50\,\text{mm}$.
- Project wall plane inliers onto horizontal tangent to synthesize candidate `RevCraft-Pipe` `level(...)` and `wall(...)` statements.

## 4. RevCraft CLI & WASM Surface

- CLI: `revcraft scan <CLOUD.las|.xyz|.pts> [--voxel-m 0.05] [--max-planes 12] [--dist-tol-m 0.02] [--out-rcp <OUT.rcp>] [--format md|json]`
- WASM: `eval_scan_las_json(las_bytes, voxel_m, max_planes)`
