//! Layer 2: Pure-Rust Scan-to-BIM Point-Cloud Ingestion (ASPRS LAS 1.2/1.4 + ASCII XYZ/PTS),
//! Deterministic Voxel-Grid Downsampling, SplitMix64 Multi-Plane RANSAC + 3x3 Jacobi PCA Refit,
//! USIBD LOA Deviation Audit, and Candidate `RevCraft-Pipe` DSL Generation.

use crate::geom::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Hard memory/DoS cap on ingested point-cloud records.
pub const MAX_CLOUD_POINTS: usize = 2_000_000;
/// Hard byte-size cap on a single binary LAS buffer (256 MiB).
pub const MAX_LAS_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point3d {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub intensity: u16,
    pub classification: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LasHeader {
    pub version_major: u8,
    pub version_minor: u8,
    pub header_size: u16,
    pub offset_to_point_data: u32,
    pub point_format: u8,
    pub record_length: u16,
    pub point_count: u64,
    pub scale: [f64; 3],
    pub offset: [f64; 3],
    pub min_bounds: [f64; 3],
    pub max_bounds: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PointCloud {
    pub source_format: String,
    pub header: Option<LasHeader>,
    pub points: Vec<Point3d>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaneKind {
    Floor,
    Ceiling,
    Wall,
    Sloped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedPlane {
    pub kind: PlaneKind,
    pub normal: [f64; 3],
    pub offset_d: f64,
    pub centroid: [f64; 3],
    pub inlier_count: usize,
    pub rmse_mm: f64,
    pub p95_mm: f64,
    pub max_dev_mm: f64,
    /// For walls: `[start_x, start_y, end_x, end_y]`; for floors/ceilings: `[min_x, min_y, max_x, max_y]`.
    pub extent_2d: [f64; 4],
    pub z_range: [f64; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RansacOptions {
    pub seed: u64,
    pub voxel_size_m: f64,
    pub dist_threshold_m: f64,
    pub iterations: usize,
    pub min_inliers: usize,
    pub max_planes: usize,
    pub tolerance_mm: f64,
}

impl Default for RansacOptions {
    fn default() -> Self {
        Self {
            seed: 0x5EED_C0DE_2026_0008,
            voxel_size_m: 0.10,
            dist_threshold_m: 0.015,
            iterations: 128,
            min_inliers: 50,
            max_planes: 16,
            tolerance_mm: 15.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanToBimReport {
    pub source_format: String,
    pub raw_point_count: usize,
    pub downsampled_point_count: usize,
    pub planes: Vec<ExtractedPlane>,
    pub global_rmse_mm: f64,
    pub global_p95_mm: f64,
    pub global_max_dev_mm: f64,
    pub in_tolerance_pct: f64,
    pub usibd_loa: String,
    pub candidate_dsl: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointCloudError {
    InvalidMagic,
    UnsupportedVersion(u8, u8),
    CompressedLazUnsupported,
    UnsupportedPointFormat(u8),
    InvalidHeader(String),
    TooManyPoints(u64),
    Overflow,
    TruncatedData,
    NonFiniteCoordinate,
    InvalidParameter(String),
}

impl std::fmt::Display for PointCloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidMagic => write!(f, "invalid LAS file signature (expected 'LASF')"),
            Self::UnsupportedVersion(maj, min) => {
                write!(f, "unsupported LAS version {maj}.{min} (expected 1.2..=1.4)")
            }
            Self::CompressedLazUnsupported => {
                write!(f, "LAZ compressed point data is not supported in clean-room LAS reader")
            }
            Self::UnsupportedPointFormat(p) => write!(f, "unsupported LAS point format {p}"),
            Self::InvalidHeader(m) => write!(f, "invalid LAS header: {m}"),
            Self::TooManyPoints(n) => {
                write!(f, "point cloud exceeds MAX_CLOUD_POINTS ({n} > {MAX_CLOUD_POINTS})")
            }
            Self::Overflow => write!(f, "integer overflow while computing LAS payload bounds"),
            Self::TruncatedData => write!(f, "truncated LAS binary payload"),
            Self::NonFiniteCoordinate => write!(f, "non-finite point coordinate"),
            Self::InvalidParameter(m) => write!(f, "invalid scan parameter: {m}"),
        }
    }
}

impl std::error::Error for PointCloudError {}

fn read_u16_le(data: &[u8], off: usize) -> Result<u16, PointCloudError> {
    let bytes: [u8; 2] =
        data.get(off..off + 2).ok_or(PointCloudError::TruncatedData)?.try_into().map_err(|_| PointCloudError::TruncatedData)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32_le(data: &[u8], off: usize) -> Result<u32, PointCloudError> {
    let bytes: [u8; 4] =
        data.get(off..off + 4).ok_or(PointCloudError::TruncatedData)?.try_into().map_err(|_| PointCloudError::TruncatedData)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_i32_le(data: &[u8], off: usize) -> Result<i32, PointCloudError> {
    let bytes: [u8; 4] =
        data.get(off..off + 4).ok_or(PointCloudError::TruncatedData)?.try_into().map_err(|_| PointCloudError::TruncatedData)?;
    Ok(i32::from_le_bytes(bytes))
}

fn read_u64_le(data: &[u8], off: usize) -> Result<u64, PointCloudError> {
    let bytes: [u8; 8] =
        data.get(off..off + 8).ok_or(PointCloudError::TruncatedData)?.try_into().map_err(|_| PointCloudError::TruncatedData)?;
    Ok(u64::from_le_bytes(bytes))
}

fn read_f64_le(data: &[u8], off: usize) -> Result<f64, PointCloudError> {
    let bytes: [u8; 8] =
        data.get(off..off + 8).ok_or(PointCloudError::TruncatedData)?.try_into().map_err(|_| PointCloudError::TruncatedData)?;
    Ok(f64::from_le_bytes(bytes))
}

fn min_record_length(pdrf: u8) -> Result<u16, PointCloudError> {
    match pdrf {
        0 => Ok(20),
        1 => Ok(28),
        2 => Ok(26),
        3 => Ok(34),
        6 => Ok(30),
        7 => Ok(36),
        8 => Ok(38),
        other => Err(PointCloudError::UnsupportedPointFormat(other)),
    }
}

/// Parses an ASPRS LAS 1.2 / 1.3 / 1.4 binary buffer with strict security & DoS bounds.
pub fn parse_las(data: &[u8]) -> Result<PointCloud, PointCloudError> {
    if data.len() > MAX_LAS_BYTES {
        return Err(PointCloudError::InvalidHeader(format!("buffer exceeds MAX_LAS_BYTES ({} > {MAX_LAS_BYTES})", data.len())));
    }
    if data.len() < 227 {
        return Err(PointCloudError::TruncatedData);
    }
    if &data[0..4] != b"LASF" {
        return Err(PointCloudError::InvalidMagic);
    }
    let version_major = data[24];
    let version_minor = data[25];
    if version_major != 1 || !(2..=4).contains(&version_minor) {
        return Err(PointCloudError::UnsupportedVersion(version_major, version_minor));
    }
    let header_size = read_u16_le(data, 94)?;
    let min_hdr = if version_minor == 4 { 375 } else { 227 };
    if (header_size as usize) < min_hdr || (header_size as usize) > data.len() {
        return Err(PointCloudError::InvalidHeader(format!("header_size {header_size} invalid for LAS {version_major}.{version_minor}")));
    }
    let offset_to_point_data = read_u32_le(data, 96)?;
    if (offset_to_point_data as usize) < (header_size as usize) || (offset_to_point_data as usize) > data.len() {
        return Err(PointCloudError::InvalidHeader(format!("offset_to_point_data {offset_to_point_data} out of bounds")));
    }
    let pdrf_raw = data[104];
    if pdrf_raw & 0x80 != 0 {
        return Err(PointCloudError::CompressedLazUnsupported);
    }
    let min_stride = min_record_length(pdrf_raw)?;
    let record_length = read_u16_le(data, 105)?;
    if record_length < min_stride {
        return Err(PointCloudError::InvalidHeader(format!("record_length {record_length} < min {min_stride} for PDRF {pdrf_raw}")));
    }

    let legacy_count = u64::from(read_u32_le(data, 107)?);
    let point_count = if version_minor == 4 {
        let ext_count = read_u64_le(data, 247)?;
        if ext_count > 0 { ext_count } else { legacy_count }
    } else {
        legacy_count
    };
    if point_count > MAX_CLOUD_POINTS as u64 {
        return Err(PointCloudError::TooManyPoints(point_count));
    }

    let scale = [read_f64_le(data, 131)?, read_f64_le(data, 139)?, read_f64_le(data, 147)?];
    let offset = [read_f64_le(data, 155)?, read_f64_le(data, 163)?, read_f64_le(data, 171)?];
    if !scale.iter().all(|s| s.is_finite() && *s > 0.0) || !offset.iter().all(|o| o.is_finite()) {
        return Err(PointCloudError::InvalidHeader("scale factors must be finite > 0 and offsets finite".into()));
    }
    // ASPRS LAS Public Header stores MAX before MIN per axis
    let max_x = read_f64_le(data, 179)?;
    let min_x = read_f64_le(data, 187)?;
    let max_y = read_f64_le(data, 195)?;
    let min_y = read_f64_le(data, 203)?;
    let max_z = read_f64_le(data, 211)?;
    let min_z = read_f64_le(data, 219)?;

    let payload_bytes = point_count.checked_mul(u64::from(record_length)).ok_or(PointCloudError::Overflow)?;
    let end = u64::from(offset_to_point_data).checked_add(payload_bytes).ok_or(PointCloudError::Overflow)?;
    if end > data.len() as u64 {
        return Err(PointCloudError::TruncatedData);
    }

    let count_usize = usize::try_from(point_count).map_err(|_| PointCloudError::Overflow)?;
    let stride = usize::from(record_length);
    let base = offset_to_point_data as usize;
    let mut points = Vec::with_capacity(count_usize);

    for i in 0..count_usize {
        let p_off = base + i * stride;
        let rx = read_i32_le(data, p_off)?;
        let ry = read_i32_le(data, p_off + 4)?;
        let rz = read_i32_le(data, p_off + 8)?;
        let intensity = read_u16_le(data, p_off + 12)?;
        let classification = if pdrf_raw <= 5 { data[p_off + 15] & 0x1F } else { data[p_off + 16] };
        let x = f64::from(rx) * scale[0] + offset[0];
        let y = f64::from(ry) * scale[1] + offset[1];
        let z = f64::from(rz) * scale[2] + offset[2];
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return Err(PointCloudError::NonFiniteCoordinate);
        }
        points.push(Point3d { x, y, z, intensity, classification });
    }

    Ok(PointCloud {
        source_format: format!("LAS {version_major}.{version_minor} (PDRF {pdrf_raw})"),
        header: Some(LasHeader {
            version_major,
            version_minor,
            header_size,
            offset_to_point_data,
            point_format: pdrf_raw,
            record_length,
            point_count,
            scale,
            offset,
            min_bounds: [min_x, min_y, min_z],
            max_bounds: [max_x, max_y, max_z],
        }),
        points,
    })
}

/// Parses an ASCII XYZ or Leica PTS point-cloud text stream with `MAX_CLOUD_POINTS` enforcement.
pub fn parse_ascii_xyz_pts(text: &str) -> Result<PointCloud, PointCloudError> {
    let mut points = Vec::new();
    let mut first_data_line = true;
    let mut is_pts = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let tokens: Vec<&str> = line.split(|c: char| c.is_ascii_whitespace() || c == ',').filter(|s| !s.is_empty()).collect();
        if first_data_line {
            first_data_line = false;
            if tokens.len() == 1 && tokens[0].parse::<u64>().is_ok() {
                is_pts = true;
                continue;
            }
        }
        if tokens.len() < 3 {
            continue;
        }
        let x = tokens[0].parse::<f64>().map_err(|_| PointCloudError::NonFiniteCoordinate)?;
        let y = tokens[1].parse::<f64>().map_err(|_| PointCloudError::NonFiniteCoordinate)?;
        let z = tokens[2].parse::<f64>().map_err(|_| PointCloudError::NonFiniteCoordinate)?;
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return Err(PointCloudError::NonFiniteCoordinate);
        }
        let intensity =
            tokens.get(3).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite()).map_or(0u16, |v| v.clamp(0.0, 65535.0) as u16);
        if points.len() >= MAX_CLOUD_POINTS {
            return Err(PointCloudError::TooManyPoints((points.len() + 1) as u64));
        }
        points.push(Point3d { x, y, z, intensity, classification: 0 });
    }

    Ok(PointCloud { source_format: if is_pts { "ASCII PTS" } else { "ASCII XYZ" }.into(), header: None, points })
}

/// Deterministic `BTreeMap` voxel-grid centroid downsampling.
pub fn voxel_downsample(points: &[Point3d], voxel_size_m: f64) -> Result<Vec<Vec3>, PointCloudError> {
    if !(voxel_size_m.is_finite() && voxel_size_m > 0.0) {
        return Err(PointCloudError::InvalidParameter("voxel_size_m must be finite and > 0".into()));
    }
    let inv = 1.0 / voxel_size_m;
    type VoxelKey = (i64, i64, i64);
    type VoxelAccum = (f64, f64, f64, u64);
    let mut grid: BTreeMap<VoxelKey, VoxelAccum> = BTreeMap::new();
    for p in points {
        let key = ((p.x * inv).floor() as i64, (p.y * inv).floor() as i64, (p.z * inv).floor() as i64);
        let entry = grid.entry(key).or_insert((0.0, 0.0, 0.0, 0));
        entry.0 += p.x;
        entry.1 += p.y;
        entry.2 += p.z;
        entry.3 += 1;
    }
    Ok(grid
        .into_values()
        .map(|(sx, sy, sz, c)| {
            let cf = c as f64;
            Vec3::new(sx / cf, sy / cf, sz / cf)
        })
        .collect())
}

#[derive(Clone, Copy)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_index(&mut self, len: usize) -> usize {
        (self.next_u64() % (len as u64)) as usize
    }
}

fn canonicalize_plane(mut n: Vec3, mu: Vec3) -> (Vec3, f64) {
    let ax = n.x.abs();
    let ay = n.y.abs();
    let az = n.z.abs();
    let flip = if az >= ax && az >= ay {
        n.z < 0.0
    } else if ax >= ay {
        n.x < 0.0
    } else {
        n.y < 0.0
    };
    if flip {
        n = Vec3::new(-n.x, -n.y, -n.z);
    }
    let d = -(n.x * mu.x + n.y * mu.y + n.z * mu.z);
    (n, d)
}

/// Exact 3x3 symmetric covariance PCA plane refit via cyclic Jacobi rotations.
fn pca_refit_plane(pts: &[Vec3]) -> (Vec3, f64, Vec3) {
    let n = pts.len() as f64;
    let mut mu = Vec3::new(0.0, 0.0, 0.0);
    for p in pts {
        mu.x += p.x;
        mu.y += p.y;
        mu.z += p.z;
    }
    mu = Vec3::new(mu.x / n, mu.y / n, mu.z / n);

    let mut c = [[0.0_f64; 3]; 3];
    for p in pts {
        let dx = p.x - mu.x;
        let dy = p.y - mu.y;
        let dz = p.z - mu.z;
        c[0][0] += dx * dx;
        c[0][1] += dx * dy;
        c[0][2] += dx * dz;
        c[1][1] += dy * dy;
        c[1][2] += dy * dz;
        c[2][2] += dz * dz;
    }
    c[1][0] = c[0][1];
    c[2][0] = c[0][2];
    c[2][1] = c[1][2];

    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..50 {
        let mut p_idx = 0usize;
        let mut q_idx = 1usize;
        let mut max_off = c[0][1].abs();
        if c[0][2].abs() > max_off {
            max_off = c[0][2].abs();
            p_idx = 0;
            q_idx = 2;
        }
        if c[1][2].abs() > max_off {
            max_off = c[1][2].abs();
            p_idx = 1;
            q_idx = 2;
        }
        if max_off < 1e-12 {
            break;
        }
        let app = c[p_idx][p_idx];
        let aqq = c[q_idx][q_idx];
        let apq = c[p_idx][q_idx];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 { 1.0 / (tau + (1.0 + tau * tau).sqrt()) } else { -1.0 / (-tau + (1.0 + tau * tau).sqrt()) };
        let cos_t = 1.0 / (1.0 + t * t).sqrt();
        let sin_t = t * cos_t;

        c[p_idx][p_idx] = app - t * apq;
        c[q_idx][q_idx] = aqq + t * apq;
        c[p_idx][q_idx] = 0.0;
        c[q_idx][p_idx] = 0.0;
        let r = 3 - p_idx - q_idx;
        let arp = c[r][p_idx];
        let arq = c[r][q_idx];
        c[r][p_idx] = cos_t * arp - sin_t * arq;
        c[p_idx][r] = c[r][p_idx];
        c[r][q_idx] = sin_t * arp + cos_t * arq;
        c[q_idx][r] = c[r][q_idx];
        for row in &mut v {
            let vrp = row[p_idx];
            let vrq = row[q_idx];
            row[p_idx] = cos_t * vrp - sin_t * vrq;
            row[q_idx] = sin_t * vrp + cos_t * vrq;
        }
    }

    let mut min_col = 0usize;
    if c[1][1] < c[min_col][min_col] {
        min_col = 1;
    }
    if c[2][2] < c[min_col][min_col] {
        min_col = 2;
    }
    let raw_n = Vec3::new(v[0][min_col], v[1][min_col], v[2][min_col]);
    let len = (raw_n.x * raw_n.x + raw_n.y * raw_n.y + raw_n.z * raw_n.z).sqrt();
    let unit_n = if len > 1e-12 { Vec3::new(raw_n.x / len, raw_n.y / len, raw_n.z / len) } else { Vec3::new(0.0, 0.0, 1.0) };
    let (norm_n, d) = canonicalize_plane(unit_n, mu);
    (norm_n, d, mu)
}

fn deviation_stats_mm(dists_mm: &mut [f64]) -> (f64, f64, f64) {
    if dists_mm.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    dists_mm.sort_by(|a, b| a.total_cmp(b));
    let n = dists_mm.len();
    let mse: f64 = dists_mm.iter().map(|d| d * d).sum::<f64>() / (n as f64);
    let rmse = mse.sqrt();
    let p95_idx = ((0.95 * (n as f64)).ceil() as usize).saturating_sub(1).min(n - 1);
    let p95 = dists_mm[p95_idx];
    let max_d = dists_mm[n - 1];
    (rmse, p95, max_d)
}

fn classify_usibd_loa(p95_mm: f64) -> &'static str {
    if p95_mm <= 1.0 {
        "LOA 50 (0–1 mm)"
    } else if p95_mm <= 5.0 {
        "LOA 40 (1–5 mm)"
    } else if p95_mm <= 15.0 {
        "LOA 30 (5–15 mm)"
    } else if p95_mm <= 50.0 {
        "LOA 20 (15–50 mm)"
    } else {
        "LOA 10 (>50 mm)"
    }
}

/// Runs deterministic voxel downsampling, sequential multi-plane RANSAC + 3x3 Jacobi PCA refit,
/// Wall/Floor/Ceiling classification, USIBD LOA deviation audit, and `RevCraft-Pipe` DSL generation.
pub fn analyze_point_cloud(cloud: &PointCloud, opts: &RansacOptions) -> Result<ScanToBimReport, PointCloudError> {
    if !(opts.dist_threshold_m.is_finite() && opts.dist_threshold_m > 0.0) {
        return Err(PointCloudError::InvalidParameter("dist_threshold_m must be finite and > 0".into()));
    }
    if !(opts.tolerance_mm.is_finite() && opts.tolerance_mm > 0.0) {
        return Err(PointCloudError::InvalidParameter("tolerance_mm must be finite and > 0".into()));
    }
    let iterations = opts.iterations.clamp(1, 10_000);
    let max_planes = opts.max_planes.clamp(1, 64);
    let min_inliers = opts.min_inliers.max(3);

    let downsampled = voxel_downsample(&cloud.points, opts.voxel_size_m)?;
    let ds_count = downsampled.len();
    let z_mid = if downsampled.is_empty() {
        0.0
    } else {
        let mut zs: Vec<f64> = downsampled.iter().map(|p| p.z).collect();
        zs.sort_by(|a, b| a.total_cmp(b));
        0.5 * (zs[0] + zs[zs.len() - 1])
    };

    let mut remaining = downsampled;
    let mut rng = SplitMix64::new(opts.seed);
    let mut planes = Vec::new();
    let mut all_residuals_mm: Vec<f64> = Vec::new();

    while remaining.len() >= min_inliers && planes.len() < max_planes {
        let mut best_count = 0usize;
        let mut best_sse = f64::INFINITY;
        let mut best_plane: Option<(Vec3, f64)> = None;

        for _ in 0..iterations {
            let n_rem = remaining.len();
            let i0 = rng.gen_index(n_rem);
            let mut i1 = rng.gen_index(n_rem);
            if i1 == i0 {
                i1 = (i1 + 1) % n_rem;
            }
            let mut i2 = rng.gen_index(n_rem);
            while i2 == i0 || i2 == i1 {
                i2 = (i2 + 1) % n_rem;
            }
            let p0 = remaining[i0];
            let p1 = remaining[i1];
            let p2 = remaining[i2];
            let ux = p1.x - p0.x;
            let uy = p1.y - p0.y;
            let uz = p1.z - p0.z;
            let vx = p2.x - p0.x;
            let vy = p2.y - p0.y;
            let vz = p2.z - p0.z;
            let cx = uy * vz - uz * vy;
            let cy = uz * vx - ux * vz;
            let cz = ux * vy - uy * vx;
            let norm = (cx * cx + cy * cy + cz * cz).sqrt();
            if norm < 1e-9 {
                continue;
            }
            let n_vec = Vec3::new(cx / norm, cy / norm, cz / norm);
            let d = -(n_vec.x * p0.x + n_vec.y * p0.y + n_vec.z * p0.z);

            let mut count = 0usize;
            let mut sse = 0.0_f64;
            for p in &remaining {
                let dist = (n_vec.x * p.x + n_vec.y * p.y + n_vec.z * p.z + d).abs();
                if dist <= opts.dist_threshold_m {
                    count += 1;
                    sse += dist * dist;
                }
            }
            if count > best_count || (count == best_count && sse < best_sse) {
                best_count = count;
                best_sse = sse;
                best_plane = Some((n_vec, d));
            }
        }

        if best_count < min_inliers {
            break;
        }
        let Some((cand_n, cand_d)) = best_plane else {
            break;
        };

        let init_inliers: Vec<Vec3> = remaining
            .iter()
            .copied()
            .filter(|p| (cand_n.x * p.x + cand_n.y * p.y + cand_n.z * p.z + cand_d).abs() <= opts.dist_threshold_m)
            .collect();
        if init_inliers.len() < min_inliers {
            break;
        }

        let (refit_n, refit_d, mu) = pca_refit_plane(&init_inliers);
        let mut final_inliers = Vec::new();
        let mut next_rem = Vec::new();
        let mut plane_dists_mm = Vec::new();
        for p in remaining {
            let dist = (refit_n.x * p.x + refit_n.y * p.y + refit_n.z * p.z + refit_d).abs();
            if dist <= opts.dist_threshold_m {
                final_inliers.push(p);
                plane_dists_mm.push(dist * 1000.0);
                all_residuals_mm.push(dist * 1000.0);
            } else {
                next_rem.push(p);
            }
        }
        remaining = next_rem;
        if final_inliers.len() < min_inliers {
            break;
        }

        let kind = if refit_n.z.abs() > 0.90 {
            if mu.z <= z_mid { PlaneKind::Floor } else { PlaneKind::Ceiling }
        } else if refit_n.z.abs() < 0.20 {
            PlaneKind::Wall
        } else {
            PlaneKind::Sloped
        };

        let mut z_min = f64::INFINITY;
        let mut z_max = f64::NEG_INFINITY;
        for p in &final_inliers {
            z_min = z_min.min(p.z);
            z_max = z_max.max(p.z);
        }
        let extent_2d = match kind {
            PlaneKind::Wall => {
                let t_len = (refit_n.x * refit_n.x + refit_n.y * refit_n.y).sqrt().max(1e-9);
                let tx = -refit_n.y / t_len;
                let ty = refit_n.x / t_len;
                let mut u_min = f64::INFINITY;
                let mut u_max = f64::NEG_INFINITY;
                for p in &final_inliers {
                    let u = (p.x - mu.x) * tx + (p.y - mu.y) * ty;
                    u_min = u_min.min(u);
                    u_max = u_max.max(u);
                }
                [mu.x + u_min * tx, mu.y + u_min * ty, mu.x + u_max * tx, mu.y + u_max * ty]
            }
            _ => {
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for p in &final_inliers {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                [min_x, min_y, max_x, max_y]
            }
        };

        let (rmse_mm, p95_mm, max_dev_mm) = deviation_stats_mm(&mut plane_dists_mm);
        planes.push(ExtractedPlane {
            kind,
            normal: [refit_n.x, refit_n.y, refit_n.z],
            offset_d: refit_d,
            centroid: [mu.x, mu.y, mu.z],
            inlier_count: final_inliers.len(),
            rmse_mm,
            p95_mm,
            max_dev_mm,
            extent_2d,
            z_range: [z_min, z_max],
        });
    }

    let (global_rmse_mm, global_p95_mm, global_max_dev_mm) = deviation_stats_mm(&mut all_residuals_mm);
    let in_tol = all_residuals_mm.iter().filter(|&&d| d <= opts.tolerance_mm).count();
    let in_tolerance_pct = if all_residuals_mm.is_empty() { 0.0 } else { 100.0 * (in_tol as f64) / (all_residuals_mm.len() as f64) };
    let usibd_loa = classify_usibd_loa(global_p95_mm).to_string();
    let candidate_dsl = generate_candidate_dsl(&planes);

    Ok(ScanToBimReport {
        source_format: cloud.source_format.clone(),
        raw_point_count: cloud.points.len(),
        downsampled_point_count: ds_count,
        planes,
        global_rmse_mm,
        global_p95_mm,
        global_max_dev_mm,
        in_tolerance_pct,
        usibd_loa,
        candidate_dsl,
    })
}

fn generate_candidate_dsl(planes: &[ExtractedPlane]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "project(\"Scan-to-BIM As-Built\", unit=\"m\")");
    let floor_z = planes.iter().find(|p| p.kind == PlaneKind::Floor).map_or(0.0, |p| p.centroid[2]);
    let _ = writeln!(out, "level(\"L1\", {floor_z:.3})");

    let mut floor_idx = 0usize;
    let mut wall_idx = 0usize;
    for p in planes {
        match p.kind {
            PlaneKind::Floor => {
                floor_idx += 1;
                let [x0, y0, x1, y1] = p.extent_2d;
                let _ = writeln!(
                    out,
                    "floor(\"Scan_Floor_{floor_idx}\", [({x0:.3},{y0:.3}),({x1:.3},{y0:.3}),({x1:.3},{y1:.3}),({x0:.3},{y1:.3})], level=\"L1\", t=0.25)"
                );
            }
            PlaneKind::Wall => {
                wall_idx += 1;
                let [x0, y0, x1, y1] = p.extent_2d;
                let h = (p.z_range[1] - p.z_range[0]).max(2.4);
                let _ =
                    writeln!(out, "wall(\"Scan_Wall_{wall_idx}\", ({x0:.3},{y0:.3}), ({x1:.3},{y1:.3}), level=\"L1\", h={h:.3}, t=0.25)");
            }
            _ => {}
        }
    }
    out
}

/// Formats a `ScanToBimReport` as Markdown.
pub fn scan_report_to_markdown(rep: &ScanToBimReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# RevCraft Scan-to-BIM Point-Cloud Audit");
    let _ = writeln!(
        out,
        "\n- **Source**: `{}` ({} raw pts → {} voxel centroids)\n- **Extracted Planes**: {}\n- **Deviation Audit**: RMSE = **{:.2} mm**, P95 = **{:.2} mm**, Max = **{:.2} mm**, In-Tolerance = **{:.1}%** (**{}**)\n",
        rep.source_format,
        rep.raw_point_count,
        rep.downsampled_point_count,
        rep.planes.len(),
        rep.global_rmse_mm,
        rep.global_p95_mm,
        rep.global_max_dev_mm,
        rep.in_tolerance_pct,
        rep.usibd_loa
    );
    let _ = writeln!(out, "| # | Kind | Normal | d (m) | Inliers | RMSE (mm) | P95 (mm) | Max (mm) |");
    let _ = writeln!(out, "|---:|---|---|---:|---:|---:|---:|---:|");
    for (idx, p) in rep.planes.iter().enumerate() {
        let _ = writeln!(
            out,
            "| {} | {:?} | ({:.4}, {:.4}, {:.4}) | {:.4} | {} | {:.2} | {:.2} | {:.2} |",
            idx + 1,
            p.kind,
            p.normal[0],
            p.normal[1],
            p.normal[2],
            p.offset_d,
            p.inlier_count,
            p.rmse_mm,
            p.p95_mm,
            p.max_dev_mm
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_las12() -> Vec<u8> {
        let mut pts: Vec<(f64, f64, f64, u8)> = Vec::with_capacity(300);
        // Plane 0: Floor z = 0
        for i in 0..10 {
            for j in 0..10 {
                let x = 0.5 + 0.5 * (i as f64);
                let y = 0.5 + 0.5 * (j as f64);
                let dz = ((i * 7 + j * 13) % 5) - 2;
                pts.push((x, y, f64::from(dz) * 0.001, 2));
            }
        }
        // Plane 1: Wall A y = 0
        for i in 0..10 {
            for j in 0..10 {
                let x = 0.5 + 0.5 * (i as f64);
                let z = 0.3 + 0.3 * (j as f64);
                let dy = ((i * 11 + j * 3) % 5) - 2;
                pts.push((x, f64::from(dy) * 0.001, z, 6));
            }
        }
        // Plane 2: Wall B x = 6.0
        for i in 0..10 {
            for j in 0..10 {
                let y = 0.5 + 0.5 * (i as f64);
                let z = 0.3 + 0.3 * (j as f64);
                let dx = ((i * 5 + j * 17) % 5) - 2;
                pts.push((6.0 + f64::from(dx) * 0.001, y, z, 6));
            }
        }

        let mut buf = vec![0u8; 227 + pts.len() * 20];
        buf[0..4].copy_from_slice(b"LASF");
        buf[24] = 1;
        buf[25] = 2;
        buf[94..96].copy_from_slice(&227u16.to_le_bytes());
        buf[96..100].copy_from_slice(&227u32.to_le_bytes());
        buf[104] = 0; // PDRF 0
        buf[105..107].copy_from_slice(&20u16.to_le_bytes());
        buf[107..111].copy_from_slice(&(pts.len() as u32).to_le_bytes());
        for off in [131usize, 139, 147] {
            buf[off..off + 8].copy_from_slice(&0.001f64.to_le_bytes());
        }
        buf[179..187].copy_from_slice(&6.002f64.to_le_bytes());
        buf[187..195].copy_from_slice(&0.500f64.to_le_bytes());
        buf[195..203].copy_from_slice(&5.000f64.to_le_bytes());
        buf[203..211].copy_from_slice(&(-0.002f64).to_le_bytes());
        buf[211..219].copy_from_slice(&3.000f64.to_le_bytes());
        buf[219..227].copy_from_slice(&(-0.002f64).to_le_bytes());

        for (idx, &(x, y, z, cls)) in pts.iter().enumerate() {
            let p_off = 227 + idx * 20;
            buf[p_off..p_off + 4].copy_from_slice(&((x / 0.001).round() as i32).to_le_bytes());
            buf[p_off + 4..p_off + 8].copy_from_slice(&((y / 0.001).round() as i32).to_le_bytes());
            buf[p_off + 8..p_off + 12].copy_from_slice(&((z / 0.001).round() as i32).to_le_bytes());
            buf[p_off + 12..p_off + 14].copy_from_slice(&1000u16.to_le_bytes());
            buf[p_off + 14] = 0x09;
            buf[p_off + 15] = cls;
        }
        buf
    }

    #[test]
    fn las12_synthetic_three_planes_ransac_and_deviation_matches_benchmark() {
        let raw = build_synthetic_las12();
        assert_eq!(raw.len(), 6227);
        let cloud = parse_las(&raw).unwrap_or_else(|e| unreachable!("valid LAS 1.2: {e}"));
        assert_eq!(cloud.points.len(), 300);

        let rep = analyze_point_cloud(&cloud, &RansacOptions::default()).unwrap_or_else(|e| unreachable!("RANSAC must succeed: {e}"));
        assert_eq!(rep.planes.len(), 3);
        let floors = rep.planes.iter().filter(|p| p.kind == PlaneKind::Floor).count();
        let walls = rep.planes.iter().filter(|p| p.kind == PlaneKind::Wall).count();
        assert_eq!(floors, 1);
        assert_eq!(walls, 2);

        assert!(rep.global_rmse_mm <= 2.0, "rmse={}", rep.global_rmse_mm);
        assert!(rep.global_p95_mm <= 3.0, "p95={}", rep.global_p95_mm);
        assert!(rep.global_max_dev_mm <= 4.0, "max={}", rep.global_max_dev_mm);
        assert!((rep.in_tolerance_pct - 100.0).abs() < 1e-6);
        assert!(rep.candidate_dsl.contains("floor(\"Scan_Floor_1\""));
        assert!(rep.candidate_dsl.contains("wall(\"Scan_Wall_1\""));
        assert!(rep.candidate_dsl.contains("wall(\"Scan_Wall_2\""));
    }

    #[test]
    fn las_parser_rejects_malformed_truncated_and_laz_inputs() {
        assert_eq!(parse_las(b"NOPE"), Err(PointCloudError::TruncatedData));
        let mut bad_magic = build_synthetic_las12();
        bad_magic[0..4].copy_from_slice(b"XXXX");
        assert_eq!(parse_las(&bad_magic), Err(PointCloudError::InvalidMagic));

        let mut laz = build_synthetic_las12();
        laz[104] = 0x80;
        assert_eq!(parse_las(&laz), Err(PointCloudError::CompressedLazUnsupported));

        let mut zero_scale = build_synthetic_las12();
        zero_scale[131..139].copy_from_slice(&0.0f64.to_le_bytes());
        assert!(matches!(parse_las(&zero_scale), Err(PointCloudError::InvalidHeader(_))));

        let trunc = &build_synthetic_las12()[..400];
        assert_eq!(parse_las(trunc), Err(PointCloudError::TruncatedData));
    }

    #[test]
    fn ascii_pts_parses_count_header_and_points() {
        let pts = "3\n0.0 0.0 0.0 500\n1.0 0.0 0.0 500\n0.0 1.0 0.0 500\n";
        let cloud = parse_ascii_xyz_pts(pts).unwrap_or_else(|e| unreachable!("valid PTS: {e}"));
        assert_eq!(cloud.source_format, "ASCII PTS");
        assert_eq!(cloud.points.len(), 3);
    }
}
