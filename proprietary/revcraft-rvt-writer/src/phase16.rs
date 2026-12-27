//! Phase 16: Clean-room `/Global/ElemTable`, `/Partitions/*`, `/Global/GeometryTable`, and
//! `/Global/ElementTransformCatalog` (`RCTC` v1) geometry/transform/material emission,
//! architectural mesh tessellation (curved walls, sloped walls/roofs, cantilevered slabs),
//! and full pure-Rust `.rvt` round-trip read-back across element categories.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};

use crate::phase2::{
    MAX_PAGED_STREAM_BYTES, ParameterEntry, decode_parameter_set, decode_partition_table, inflate_global_gzip_bounded,
    inflate_gzip_bounded, unpage_cfb_stream,
};
use crate::phase3::{GeometryBody, GeometryEntry, decode_geometry_table};
use crate::{CategoryId, WriteError, gzip};

pub const TRANSFORM_CATALOG_MAGIC: &[u8; 4] = b"RCTC";
pub const TRANSFORM_CATALOG_VERSION: u16 = 1;
pub const MAX_TRANSFORM_CATALOG_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TRANSFORM_RECORDS: usize = 100_000;
pub const MAX_SLOPE_DEG: f64 = 60.0;
pub const MAX_ARC_SAGITTA_M: f64 = 25.0;
pub const MAX_CANTILEVER_M: f64 = 25.0;
pub const MAX_COORD_M: f64 = 100_000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct ElementTransformRecord {
    pub element_id: u32,
    pub category: CategoryId,
    pub partition_id: u32,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub yaw_rad: f64,
    pub slope_deg: f64,
    pub arc_sagitta_m: f64,
    pub cantilever_m: f64,
    pub material_id: Option<u32>,
    pub material_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RvtRoundTripElement {
    pub element_id: u32,
    pub category: CategoryId,
    pub partition_id: u32,
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub yaw_rad: f64,
    pub slope_deg: f64,
    pub arc_sagitta_m: f64,
    pub cantilever_m: f64,
    pub material_id: Option<u32>,
    pub material_name: String,
    pub geometry: Option<GeometryBody>,
    pub parameters: Vec<ParameterEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RvtRoundTripModel {
    pub revit_release: u32,
    pub unique_document_guid: String,
    pub last_save_path: String,
    pub elem_table_ids: Vec<u32>,
    pub partitions_read: Vec<u32>,
    pub worksets: Vec<String>,
    pub elements: Vec<RvtRoundTripElement>,
}

fn validate_transform_record(rec: &ElementTransformRecord) -> Result<(), WriteError> {
    if rec.element_id == 0 || rec.element_id == u32::MAX {
        return Err(WriteError::InvalidField("ElementTransformRecord.element_id", format!("invalid element id {}", rec.element_id)));
    }
    if rec.partition_id < 21 {
        return Err(WriteError::InvalidField(
            "ElementTransformRecord.partition_id",
            format!("partition_id {} must be >= 21", rec.partition_id),
        ));
    }
    for i in 0..3 {
        let lo = rec.bbox_min_m[i];
        let hi = rec.bbox_max_m[i];
        if !lo.is_finite() || !hi.is_finite() || lo.abs() > MAX_COORD_M || hi.abs() > MAX_COORD_M || hi < lo {
            return Err(WriteError::InvalidField("ElementTransformRecord.bbox", "non-finite or inverted bbox".to_string()));
        }
    }
    if !rec.yaw_rad.is_finite() || rec.yaw_rad.abs() > std::f64::consts::TAU + 1e-6 {
        return Err(WriteError::InvalidField("ElementTransformRecord.yaw_rad", "yaw_rad out of bounds".to_string()));
    }
    if !rec.slope_deg.is_finite() || rec.slope_deg.abs() > MAX_SLOPE_DEG {
        return Err(WriteError::InvalidField("ElementTransformRecord.slope_deg", format!("slope_deg must be within ±{MAX_SLOPE_DEG}")));
    }
    if !rec.arc_sagitta_m.is_finite() || rec.arc_sagitta_m.abs() > MAX_ARC_SAGITTA_M {
        return Err(WriteError::InvalidField(
            "ElementTransformRecord.arc_sagitta_m",
            format!("arc_sagitta_m must be within ±{MAX_ARC_SAGITTA_M}"),
        ));
    }
    if !rec.cantilever_m.is_finite() || !(0.0..=MAX_CANTILEVER_M).contains(&rec.cantilever_m) {
        return Err(WriteError::InvalidField(
            "ElementTransformRecord.cantilever_m",
            format!("cantilever_m must be in 0..={MAX_CANTILEVER_M}"),
        ));
    }
    if rec.material_name.len() > 128 || rec.material_name.chars().any(char::is_control) {
        return Err(WriteError::InvalidField(
            "ElementTransformRecord.material_name",
            "material_name must be <= 128 bytes with no control chars".to_string(),
        ));
    }
    Ok(())
}

fn rotate_pt_z(pt: [f64; 3], cx: f64, cy: f64, yaw_rad: f64) -> [f64; 3] {
    if yaw_rad.abs() < 1e-12 {
        return pt;
    }
    let c = yaw_rad.cos();
    let s = yaw_rad.sin();
    let dx = pt[0] - cx;
    let dy = pt[1] - cy;
    [cx + dx * c - dy * s, cy + dx * s + dy * c, pt[2]]
}

fn push_quad(tris: &mut Vec<[[f64; 3]; 3]>, p0: [f64; 3], p1: [f64; 3], p2: [f64; 3], p3: [f64; 3]) {
    tris.push([p0, p1, p2]);
    tris.push([p0, p2, p3]);
}

/// Tessellates a curved/arc wall along local X with circular arc sagitta bow in local Y.
/// Produces a closed, outward-wound 16-segment manifold triangle mesh in world meters.
pub fn tessellate_curved_wall_m(bbox_min_m: [f64; 3], bbox_max_m: [f64; 3], yaw_rad: f64, arc_sagitta_m: f64) -> Vec<[[f64; 3]; 3]> {
    let x0 = bbox_min_m[0];
    let x1 = bbox_max_m[0];
    let y0 = bbox_min_m[1];
    let y1 = bbox_max_m[1];
    let z0 = bbox_min_m[2];
    let z1 = bbox_max_m[2];
    let cx = 0.5 * (x0 + x1);
    let cy = 0.5 * (y0 + y1);
    let half_t = (0.5 * (y1 - y0)).max(0.02);
    let len = (x1 - x0).max(0.05);
    let sag = arc_sagitta_m.clamp(-MAX_ARC_SAGITTA_M, MAX_ARC_SAGITTA_M);
    let segs: usize = 16;

    // Sample centerline parabola/circular-arc profile y(t) = cy + 4*sag*t*(1-t)
    let mut left_bot = Vec::with_capacity(segs + 1);
    let mut right_bot = Vec::with_capacity(segs + 1);
    let mut left_top = Vec::with_capacity(segs + 1);
    let mut right_top = Vec::with_capacity(segs + 1);

    for i in 0..=segs {
        let t = (i as f64) / (segs as f64);
        let x = x0 + t * len;
        let y_mid = cy + 4.0 * sag * t * (1.0 - t);
        let dy_dx = (4.0 * sag * (1.0 - 2.0 * t)) / len;
        let inv_n = 1.0 / (1.0 + dy_dx * dy_dx).sqrt();
        let nx = -dy_dx * inv_n;
        let ny = inv_n;

        let lb = rotate_pt_z([x - nx * half_t, y_mid - ny * half_t, z0], cx, cy, yaw_rad);
        let rb = rotate_pt_z([x + nx * half_t, y_mid + ny * half_t, z0], cx, cy, yaw_rad);
        let lt = rotate_pt_z([x - nx * half_t, y_mid - ny * half_t, z1], cx, cy, yaw_rad);
        let rt = rotate_pt_z([x + nx * half_t, y_mid + ny * half_t, z1], cx, cy, yaw_rad);
        left_bot.push(lb);
        right_bot.push(rb);
        left_top.push(lt);
        right_top.push(rt);
    }

    let mut tris = Vec::with_capacity(segs * 8 + 4);
    for i in 0..segs {
        // Outer (+n) face (outward CCW)
        push_quad(&mut tris, right_bot[i], right_top[i], right_top[i + 1], right_bot[i + 1]);
        // Inner (-n) face (outward CCW)
        push_quad(&mut tris, left_bot[i + 1], left_top[i + 1], left_top[i], left_bot[i]);
        // Top (+Z) cap (outward CCW)
        push_quad(&mut tris, left_top[i], left_top[i + 1], right_top[i + 1], right_top[i]);
        // Bottom (-Z) cap (outward CCW)
        push_quad(&mut tris, left_bot[i + 1], left_bot[i], right_bot[i], right_bot[i + 1]);
    }
    // Start (-X) & end (+X) caps (outward CCW)
    push_quad(&mut tris, left_bot[0], left_top[0], right_top[0], right_bot[0]);
    push_quad(&mut tris, right_bot[segs], right_top[segs], left_top[segs], left_bot[segs]);
    tris
}

/// Tessellates a sloped wall (shed/raked top along local X) or sloped roof (gable ridge when
/// `is_gable_roof == true && slope_deg > 0.0`, otherwise shed pitch) in world meters.
pub fn tessellate_sloped_element_m(
    bbox_min_m: [f64; 3],
    bbox_max_m: [f64; 3],
    yaw_rad: f64,
    slope_deg: f64,
    is_gable_roof: bool,
) -> Vec<[[f64; 3]; 3]> {
    let x0 = bbox_min_m[0];
    let x1 = bbox_max_m[0];
    let y0 = bbox_min_m[1];
    let y1 = bbox_max_m[1];
    let z0 = bbox_min_m[2];
    let z1 = bbox_max_m[2];
    let cx = 0.5 * (x0 + x1);
    let cy = 0.5 * (y0 + y1);
    let dx = (x1 - x0).max(0.05);
    let dy = (y1 - y0).max(0.05);
    let slope_rad = slope_deg.clamp(-MAX_SLOPE_DEG, MAX_SLOPE_DEG).to_radians();
    let rot = |p: [f64; 3]| rotate_pt_z(p, cx, cy, yaw_rad);

    let mut tris = Vec::with_capacity(16);
    if is_gable_roof && slope_deg > 0.0 {
        // Gable roof prism with ridge running along local X at y = cy
        let rise = (0.5 * dy * slope_rad.tan()).clamp(0.05, (z1 - z0).max(0.10) * 3.0);
        let eave_z = z0 + ((z1 - z0) * 0.25).clamp(0.05, 0.35);
        let ridge_z = eave_z + rise;

        let b0 = rot([x0, y0, z0]);
        let b1 = rot([x1, y0, z0]);
        let b2 = rot([x1, y1, z0]);
        let b3 = rot([x0, y1, z0]);
        let e0 = rot([x0, y0, eave_z]);
        let e1 = rot([x1, y0, eave_z]);
        let e2 = rot([x1, y1, eave_z]);
        let e3 = rot([x0, y1, eave_z]);
        let r0 = rot([x0, cy, ridge_z]);
        let r1 = rot([x1, cy, ridge_z]);

        // Bottom soffit
        push_quad(&mut tris, b0, b3, b2, b1);
        // Fascia walls
        push_quad(&mut tris, b0, b1, e1, e0);
        push_quad(&mut tris, b2, b3, e3, e2);
        push_quad(&mut tris, b0, e0, e3, b3);
        push_quad(&mut tris, b1, b2, e2, e1);
        // Sloped roof planes
        push_quad(&mut tris, e0, e1, r1, r0);
        push_quad(&mut tris, e2, e3, r0, r1);
        // Gable end triangles
        tris.push([e0, r0, e3]);
        tris.push([e1, e2, r1]);
        tris
    } else {
        // Shed / raked top along local X
        let delta_z = (dx * slope_rad.tan()).clamp(-(z1 - z0) * 0.8, (z1 - z0) * 2.0);
        let z_top_l = (z1 - 0.5 * delta_z).max(z0 + 0.05);
        let z_top_r = (z1 + 0.5 * delta_z).max(z0 + 0.05);

        let b0 = rot([x0, y0, z0]);
        let b1 = rot([x1, y0, z0]);
        let b2 = rot([x1, y1, z0]);
        let b3 = rot([x0, y1, z0]);
        let t0 = rot([x0, y0, z_top_l]);
        let t1 = rot([x1, y0, z_top_r]);
        let t2 = rot([x1, y1, z_top_r]);
        let t3 = rot([x0, y1, z_top_l]);

        push_quad(&mut tris, b0, b3, b2, b1); // bottom
        push_quad(&mut tris, t0, t1, t2, t3); // sloped top
        push_quad(&mut tris, b0, b1, t1, t0); // front
        push_quad(&mut tris, b2, b3, t3, t2); // back
        push_quad(&mut tris, b3, b0, t0, t3); // left
        push_quad(&mut tris, b1, b2, t2, t1); // right
        tris
    }
}

/// Tessellates a cantilevered slab/floor with a deeper supported structural core and a
/// tapered/haunched cantilevered terrace overhang extending `cantilever_m` toward `+X`.
pub fn tessellate_cantilevered_slab_m(bbox_min_m: [f64; 3], bbox_max_m: [f64; 3], yaw_rad: f64, cantilever_m: f64) -> Vec<[[f64; 3]; 3]> {
    let x0 = bbox_min_m[0];
    let x1 = bbox_max_m[0];
    let y0 = bbox_min_m[1];
    let y1 = bbox_max_m[1];
    let z0 = bbox_min_m[2];
    let z1 = bbox_max_m[2];
    let cx = 0.5 * (x0 + x1);
    let cy = 0.5 * (y0 + y1);
    let dx = (x1 - x0).max(0.10);
    let dz = (z1 - z0).max(0.08);
    let cant = cantilever_m.clamp(0.05, dx * 0.75);
    let x_hinge = x1 - cant;
    let z_tip_bot = z1 - (dz * 0.45).max(0.05);
    let rot = |p: [f64; 3]| rotate_pt_z(p, cx, cy, yaw_rad);

    // 6-vertex cross-section in (X, Z) extruded across Y:
    // Top flat deck: (x0,z1) -> (x_hinge,z1) -> (x1,z1)
    // Stepped/tapered soffit: (x0,z0) -> (x_hinge,z0) -> (x1,z_tip_bot)
    let f_b0 = rot([x0, y0, z0]);
    let f_bh = rot([x_hinge, y0, z0]);
    let f_bt = rot([x1, y0, z_tip_bot]);
    let f_t0 = rot([x0, y0, z1]);
    let f_th = rot([x_hinge, y0, z1]);
    let f_tt = rot([x1, y0, z1]);

    let r_b0 = rot([x0, y1, z0]);
    let r_bh = rot([x_hinge, y1, z0]);
    let r_bt = rot([x1, y1, z_tip_bot]);
    let r_t0 = rot([x0, y1, z1]);
    let r_th = rot([x_hinge, y1, z1]);
    let r_tt = rot([x1, y1, z1]);

    let mut tris = Vec::with_capacity(20);
    // Top deck (flat terrace)
    push_quad(&mut tris, f_t0, f_th, r_th, r_t0);
    push_quad(&mut tris, f_th, f_tt, r_tt, r_th);
    // Bottom soffit (supported core + tapered cantilever haunch)
    push_quad(&mut tris, f_bh, f_b0, r_b0, r_bh);
    push_quad(&mut tris, f_bt, f_bh, r_bh, r_bt);
    // Left root face & right cantilevered fascia edge
    push_quad(&mut tris, r_b0, f_b0, f_t0, r_t0);
    push_quad(&mut tris, f_bt, r_bt, r_tt, f_tt);
    // Front (-Y) profile
    push_quad(&mut tris, f_b0, f_bh, f_th, f_t0);
    push_quad(&mut tris, f_bh, f_bt, f_tt, f_th);
    // Back (+Y) profile
    push_quad(&mut tris, r_bh, r_b0, r_t0, r_th);
    push_quad(&mut tris, r_bt, r_bh, r_th, r_tt);
    tris
}

/// Converts a list of world-meter triangles into a `GeometryBody::TriMesh`.
pub fn triangles_to_trimesh(tris: &[[[f64; 3]; 3]]) -> GeometryBody {
    let mut vertices_m = Vec::with_capacity(tris.len() * 3);
    let mut triangles = Vec::with_capacity(tris.len());
    for tri in tris {
        let base = vertices_m.len() as u32;
        vertices_m.push(tri[0]);
        vertices_m.push(tri[1]);
        vertices_m.push(tri[2]);
        triangles.push([base, base + 1, base + 2]);
    }
    GeometryBody::TriMesh { vertices_m, triangles }
}

/// Encodes `/Global/ElementTransformCatalog` (`RCTC` v1, gzip-compressed).
pub fn encode_element_transform_catalog(records: &[ElementTransformRecord]) -> Result<Vec<u8>, WriteError> {
    if records.len() > MAX_TRANSFORM_RECORDS {
        return Err(WriteError::InvalidField("ElementTransformCatalog", "record count exceeds cap".to_string()));
    }
    let mut seen = BTreeSet::new();
    let mut raw = Vec::with_capacity(10 + records.len() * 96);
    raw.extend_from_slice(TRANSFORM_CATALOG_MAGIC);
    raw.extend_from_slice(&TRANSFORM_CATALOG_VERSION.to_le_bytes());
    raw.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for rec in records {
        validate_transform_record(rec)?;
        if !seen.insert(rec.element_id) {
            return Err(WriteError::DuplicateElementId(rec.element_id));
        }
        raw.extend_from_slice(&rec.element_id.to_le_bytes());
        raw.extend_from_slice(&rec.category.as_i64().to_le_bytes());
        raw.extend_from_slice(&rec.partition_id.to_le_bytes());
        for v in rec.bbox_min_m {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        for v in rec.bbox_max_m {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&rec.yaw_rad.to_le_bytes());
        raw.extend_from_slice(&rec.slope_deg.to_le_bytes());
        raw.extend_from_slice(&rec.arc_sagitta_m.to_le_bytes());
        raw.extend_from_slice(&rec.cantilever_m.to_le_bytes());
        match rec.material_id {
            Some(mid) => {
                raw.push(1);
                raw.extend_from_slice(&mid.to_le_bytes());
            }
            None => raw.push(0),
        }
        let mb = rec.material_name.as_bytes();
        raw.extend_from_slice(&(mb.len() as u16).to_le_bytes());
        raw.extend_from_slice(mb);
    }
    gzip(&raw)
}

/// Decodes a gzip-compressed (paged or unpaged) `/Global/ElementTransformCatalog` (`RCTC` v1).
pub fn decode_element_transform_catalog(stream: &[u8]) -> Result<Vec<ElementTransformRecord>, WriteError> {
    let data = inflate_gzip_bounded(stream)?;
    if data.len() > MAX_TRANSFORM_CATALOG_DECOMPRESSED_BYTES {
        return Err(WriteError::InvalidField("ElementTransformCatalog", "decompressed stream exceeds 16 MiB cap".to_string()));
    }
    let bad = |why: &str| WriteError::InvalidField("ElementTransformCatalog", why.to_string());
    if data.len() < 10 || &data[0..4] != TRANSFORM_CATALOG_MAGIC {
        return Err(bad("missing RCTC magic header"));
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    if version != TRANSFORM_CATALOG_VERSION {
        return Err(bad("unsupported ElementTransformCatalog version"));
    }
    let count = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;
    if count > MAX_TRANSFORM_RECORDS {
        return Err(bad("record count exceeds cap"));
    }
    let mut pos = 10usize;
    let take = |pos: &mut usize, n: usize| -> Result<&[u8], WriteError> {
        let end = pos.checked_add(n).ok_or_else(|| bad("offset overflow"))?;
        let s = data.get(*pos..end).ok_or_else(|| bad("unexpected EOF"))?;
        *pos = end;
        Ok(s)
    };
    let read_u32 =
        |pos: &mut usize| -> Result<u32, WriteError> { Ok(u32::from_le_bytes(take(pos, 4)?.try_into().map_err(|_| bad("u32"))?)) };
    let read_i64 =
        |pos: &mut usize| -> Result<i64, WriteError> { Ok(i64::from_le_bytes(take(pos, 8)?.try_into().map_err(|_| bad("i64"))?)) };
    let read_f64 =
        |pos: &mut usize| -> Result<f64, WriteError> { Ok(f64::from_le_bytes(take(pos, 8)?.try_into().map_err(|_| bad("f64"))?)) };

    let mut out = Vec::with_capacity(count.min(4096));
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let element_id = read_u32(&mut pos)?;
        let category = CategoryId::from_i64(read_i64(&mut pos)?);
        let partition_id = read_u32(&mut pos)?;
        let bbox_min_m = [read_f64(&mut pos)?, read_f64(&mut pos)?, read_f64(&mut pos)?];
        let bbox_max_m = [read_f64(&mut pos)?, read_f64(&mut pos)?, read_f64(&mut pos)?];
        let yaw_rad = read_f64(&mut pos)?;
        let slope_deg = read_f64(&mut pos)?;
        let arc_sagitta_m = read_f64(&mut pos)?;
        let cantilever_m = read_f64(&mut pos)?;
        let has_mat = take(&mut pos, 1)?[0];
        let material_id = match has_mat {
            0 => None,
            1 => Some(read_u32(&mut pos)?),
            _ => return Err(bad("invalid material flag")),
        };
        let name_len = u16::from_le_bytes(take(&mut pos, 2)?.try_into().map_err(|_| bad("name_len"))?) as usize;
        let material_name = String::from_utf8(take(&mut pos, name_len)?.to_vec()).map_err(|_| bad("non-UTF8 material_name"))?;
        let rec = ElementTransformRecord {
            element_id,
            category,
            partition_id,
            bbox_min_m,
            bbox_max_m,
            yaw_rad,
            slope_deg,
            arc_sagitta_m,
            cantilever_m,
            material_id,
            material_name,
        };
        validate_transform_record(&rec)?;
        if !seen.insert(rec.element_id) {
            return Err(WriteError::DuplicateElementId(rec.element_id));
        }
        out.push(rec);
    }
    if pos != data.len() {
        return Err(bad("unexpected trailing bytes in ElementTransformCatalog"));
    }
    Ok(out)
}

fn parse_basic_file_info_lines(bytes: &[u8]) -> (u32, String, String) {
    let mut release = 2024u32;
    let mut guid = String::new();
    let mut save_path = String::new();
    // Scan UTF-16LE pairs starting after the binary prefix
    for offset in [0usize, 1usize] {
        if bytes.len() <= offset + 2 {
            continue;
        }
        let units: Vec<u16> = bytes[offset..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let text = String::from_utf16_lossy(&units);
        if text.contains("Format:") || text.contains("Unique Document GUID:") {
            for line in text.lines() {
                let line = line.trim_matches(|c: char| c == '\0' || c.is_whitespace());
                if let Some(rest) = line.strip_prefix("Format:")
                    && let Some(year_str) = rest.split_whitespace().next()
                    && let Ok(y) = year_str.parse::<u32>()
                {
                    release = y;
                } else if let Some(rest) = line.strip_prefix("Unique Document GUID:") {
                    guid = rest.trim().to_string();
                } else if let Some(rest) = line.strip_prefix("Last Save Path:") {
                    save_path = rest.trim().to_string();
                }
            }
            break;
        }
    }
    (release, guid, save_path)
}

fn decode_elem_table_ids(stream: &[u8], is_wide: bool) -> Result<Vec<u32>, WriteError> {
    let raw = inflate_global_gzip_bounded(stream)?;
    if raw.len() < 6 || raw[0] != 0xaa || raw[1] != 0x05 {
        return Err(WriteError::InvalidField("ElemTable", "missing 0xAA 0x05 ElemTable header".to_string()));
    }
    let count = u32::from_le_bytes([raw[2], raw[3], raw[4], raw[5]]) as usize;
    let stride = if is_wide { 40usize } else { 28usize };
    let needed = 6usize
        .checked_add(count.checked_mul(stride).ok_or_else(|| WriteError::InvalidField("ElemTable", "size overflow".to_string()))?)
        .ok_or_else(|| WriteError::InvalidField("ElemTable", "size overflow".to_string()))?;
    if raw.len() < needed {
        return Err(WriteError::InvalidField("ElemTable", "truncated ElemTable payload".to_string()));
    }
    let mut ids = Vec::with_capacity(count.min(65_536));
    for i in 0..count {
        let off = 6 + i * stride;
        let id = if is_wide {
            let v = u64::from_le_bytes(raw[off..off + 8].try_into().map_err(|_| WriteError::InvalidField("ElemTable", "u64".to_string()))?);
            u32::try_from(v).unwrap_or(0)
        } else {
            u32::from_le_bytes(raw[off..off + 4].try_into().map_err(|_| WriteError::InvalidField("ElemTable", "u32".to_string()))?)
        };
        if id != 0 && id != u32::MAX {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Reads a clean-room `.rvt` container and round-trips `/BasicFileInfo`, `/Global/ElemTable`,
/// `/Partitions/*`, `/Global/GeometryTable`, `/Global/ElementTransformCatalog`,
/// `/Global/ParameterSet`, and `/Global/PartitionTable`.
pub fn read_rvt_roundtrip(bytes: &[u8]) -> Result<RvtRoundTripModel, WriteError> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes))?;

    let read_opt = |f: &mut cfb::CompoundFile<Cursor<&[u8]>>, path: &str| -> Result<Option<Vec<u8>>, WriteError> {
        if !f.exists(path) {
            return Ok(None);
        }
        let s = f.open_stream(path)?;
        let mut buf = Vec::new();
        s.take((MAX_PAGED_STREAM_BYTES as u64) + 1).read_to_end(&mut buf)?;
        if buf.len() > MAX_PAGED_STREAM_BYTES {
            return Err(WriteError::InvalidField("CfbStream", format!("stream {path} exceeds {MAX_PAGED_STREAM_BYTES} bytes")));
        }
        Ok(Some(buf))
    };

    let bfi = read_opt(&mut file, "/BasicFileInfo")?
        .ok_or_else(|| WriteError::InvalidField("BasicFileInfo", "missing /BasicFileInfo stream".to_string()))?;
    let (revit_release, unique_document_guid, last_save_path) = parse_basic_file_info_lines(&bfi);
    let is_wide = revit_release >= 2024;

    let elem_table_bytes = read_opt(&mut file, "/Global/ElemTable")?
        .ok_or_else(|| WriteError::InvalidField("ElemTable", "missing /Global/ElemTable stream".to_string()))?;
    let elem_table_ids = decode_elem_table_ids(&elem_table_bytes, is_wide)?;
    let elem_id_set: BTreeSet<u32> = elem_table_ids.iter().copied().collect();

    // Enumerate & verify all /Partitions/<pid> streams
    let mut partitions_read = Vec::new();
    let entries: Vec<String> = file.walk().filter(|e| e.is_stream()).map(|e| e.path().to_string_lossy().into_owned()).collect();
    for path in &entries {
        if let Some(pid_str) = path.strip_prefix("/Partitions/")
            && let Ok(pid) = pid_str.parse::<u32>()
            && let Some(raw_part) = read_opt(&mut file, path)?
        {
            let unpaged = unpage_cfb_stream(&raw_part)?;
            if unpaged.is_empty() {
                return Err(WriteError::InvalidField("Partitions", format!("empty partition stream {path}")));
            }
            partitions_read.push(pid);
        }
    }
    partitions_read.sort_unstable();
    let part_set: BTreeSet<u32> = partitions_read.iter().copied().collect();

    let worksets = match read_opt(&mut file, "/Global/PartitionTable")? {
        Some(raw) => decode_partition_table(&raw)?,
        None => Vec::new(),
    };

    let mut geom_by_id: BTreeMap<u32, GeometryBody> = BTreeMap::new();
    if let Some(raw_gt) = read_opt(&mut file, "/Global/GeometryTable")? {
        let entries: Vec<GeometryEntry> = decode_geometry_table(&raw_gt)?;
        for ge in entries {
            geom_by_id.insert(ge.element_id, ge.body);
        }
    }

    let mut params_by_id: BTreeMap<u32, Vec<ParameterEntry>> = BTreeMap::new();
    if let Some(raw_ps) = read_opt(&mut file, "/Global/ParameterSet")? {
        let params = decode_parameter_set(&raw_ps)?;
        for p in params {
            params_by_id.entry(p.element_id).or_default().push(p);
        }
    }

    let transforms = match read_opt(&mut file, "/Global/ElementTransformCatalog")? {
        Some(raw_tc) => decode_element_transform_catalog(&raw_tc)?,
        None => Vec::new(),
    };

    let mut elements = Vec::with_capacity(transforms.len());
    for rec in transforms {
        if !elem_id_set.contains(&rec.element_id) {
            return Err(WriteError::InvalidField(
                "ElementTransformCatalog",
                format!("element {} missing from /Global/ElemTable", rec.element_id),
            ));
        }
        if !part_set.contains(&rec.partition_id) {
            return Err(WriteError::InvalidField(
                "ElementTransformCatalog",
                format!("partition {} for element {} missing from /Partitions/*", rec.partition_id, rec.element_id),
            ));
        }
        let geometry = geom_by_id.remove(&rec.element_id);
        let parameters = params_by_id.remove(&rec.element_id).unwrap_or_default();
        elements.push(RvtRoundTripElement {
            element_id: rec.element_id,
            category: rec.category,
            partition_id: rec.partition_id,
            bbox_min_m: rec.bbox_min_m,
            bbox_max_m: rec.bbox_max_m,
            yaw_rad: rec.yaw_rad,
            slope_deg: rec.slope_deg,
            arc_sagitta_m: rec.arc_sagitta_m,
            cantilever_m: rec.cantilever_m,
            material_id: rec.material_id,
            material_name: rec.material_name,
            geometry,
            parameters,
        });
    }

    Ok(RvtRoundTripModel { revit_release, unique_document_guid, last_save_path, elem_table_ids, partitions_read, worksets, elements })
}

impl crate::RvtWriter {
    /// Registers or replaces a clean-room transform/shape/material record for an element.
    pub fn add_element_transform(&mut self, rec: ElementTransformRecord) -> &mut Self {
        if let Some(slot) = self.element_transforms.iter_mut().find(|r| r.element_id == rec.element_id) {
            *slot = rec;
        } else {
            self.element_transforms.push(rec);
        }
        self
    }

    /// Synthesizes complete clean-room `/Global/ElementTransformCatalog` and `/Global/GeometryTable`
    /// entries covering all placed elements across all categories (preserving explicit overrides).
    pub(crate) fn build_effective_transforms_and_geometry(&self) -> (Vec<ElementTransformRecord>, Vec<GeometryEntry>) {
        let part_map: BTreeMap<u32, u32> = self.partition_assignments.iter().copied().collect();
        let mat_names: BTreeMap<u32, &str> = self.materials.iter().map(|m| (m.id, m.name.as_str())).collect();
        let explicit_trf: BTreeMap<u32, &ElementTransformRecord> = self.element_transforms.iter().map(|r| (r.element_id, r)).collect();
        let placed_yaws: BTreeMap<u32, f64> =
            self.placed_family_geometries.iter().map(|p| (p.id, p.transform.axes[0][1].atan2(p.transform.axes[0][0]))).collect();

        let mut transforms = Vec::new();
        for e in &self.elements {
            if !e.placed {
                continue;
            }
            let pid = part_map.get(&e.id).copied().unwrap_or(21);
            let min_m =
                [e.bbox.min[0] * crate::METERS_PER_FOOT, e.bbox.min[1] * crate::METERS_PER_FOOT, e.bbox.min[2] * crate::METERS_PER_FOOT];
            let max_m =
                [e.bbox.max[0] * crate::METERS_PER_FOOT, e.bbox.max[1] * crate::METERS_PER_FOOT, e.bbox.max[2] * crate::METERS_PER_FOOT];
            if let Some(rec) = explicit_trf.get(&e.id) {
                let mut cloned = (*rec).clone();
                cloned.partition_id = pid;
                if cloned.material_name.is_empty()
                    && let Some(mid) = cloned.material_id
                    && let Some(name) = mat_names.get(&mid)
                {
                    cloned.material_name = (*name).to_string();
                }
                transforms.push(cloned);
            } else {
                transforms.push(ElementTransformRecord {
                    element_id: e.id,
                    category: e.category,
                    partition_id: pid,
                    bbox_min_m: min_m,
                    bbox_max_m: max_m,
                    yaw_rad: placed_yaws.get(&e.id).copied().unwrap_or(0.0),
                    slope_deg: 0.0,
                    arc_sagitta_m: 0.0,
                    cantilever_m: 0.0,
                    material_id: None,
                    material_name: String::new(),
                });
            }
        }

        let mut geoms = self.geometry_entries.clone();
        let covered_geom_ids: BTreeSet<u32> = geoms.iter().map(|g| g.element_id).collect();
        for rec in &transforms {
            if covered_geom_ids.contains(&rec.element_id) {
                continue;
            }
            let body = if rec.arc_sagitta_m.abs() > 1e-4 {
                triangles_to_trimesh(&tessellate_curved_wall_m(rec.bbox_min_m, rec.bbox_max_m, rec.yaw_rad, rec.arc_sagitta_m))
            } else if rec.cantilever_m > 1e-4 {
                triangles_to_trimesh(&tessellate_cantilevered_slab_m(rec.bbox_min_m, rec.bbox_max_m, rec.yaw_rad, rec.cantilever_m))
            } else if rec.slope_deg.abs() > 1e-4 {
                triangles_to_trimesh(&tessellate_sloped_element_m(
                    rec.bbox_min_m,
                    rec.bbox_max_m,
                    rec.yaw_rad,
                    rec.slope_deg,
                    rec.category == CategoryId::Roof,
                ))
            } else {
                let w_m = (rec.bbox_max_m[0] - rec.bbox_min_m[0]).max(0.01);
                let d_m = (rec.bbox_max_m[1] - rec.bbox_min_m[1]).max(0.01);
                let h_m = (rec.bbox_max_m[2] - rec.bbox_min_m[2]).max(0.01);
                GeometryBody::Solid(crate::SolidPrimitive::Extrusion {
                    id: format!("el-{}", rec.element_id),
                    width_m: w_m,
                    depth_m: d_m,
                    height_m: h_m,
                })
            };
            geoms.push(GeometryEntry { element_id: rec.element_id, material_id: rec.material_id, body });
        }
        (transforms, geoms)
    }
}
