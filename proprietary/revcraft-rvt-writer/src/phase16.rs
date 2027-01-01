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

/// Maximum IFC4 STEP text size accepted by [`extract_ifc4_revcraft_metadata`] (256 MiB, aligned with streaming import).
pub const MAX_IFC4_METADATA_BYTES: usize = 256 * 1024 * 1024;

/// Clean-room geometry, transform, and material metadata extracted from an IFC4 STEP file
/// (`Pset_RevCraftGeometry` + `IFCMATERIAL`/`IFCRELASSOCIATESMATERIAL`).
#[derive(Debug, Clone, PartialEq)]
pub struct Ifc4RevCraftElementMeta {
    pub element_id: Option<u32>,
    pub category_name: Option<String>,
    pub global_id: String,
    pub ifc_type: String,
    pub tag: String,
    pub yaw_rad: f64,
    pub slope_deg: f64,
    pub arc_sagitta_m: f64,
    pub cantilever_m: f64,
    pub material_name: String,
    pub bbox_min_m: Option<[f64; 3]>,
    pub bbox_max_m: Option<[f64; 3]>,
}

const MAX_IFC4_ENTITIES: usize = 250_000;
const MAX_IFC4_TARGETS_PER_REL: usize = 65_536;
const MAX_IFC4_PROPS_PER_PSET: usize = 64;
const MAX_IFC4_TOTAL_PROP_EVALS: usize = 500_000;
const MAX_IFC4_YAW_RAD: f64 = 100.0;
const MAX_IFC4_BBOX_COORD_M: f64 = 1_000_000.0;

fn is_ifc_building_element(etype_upper: &str) -> bool {
    matches!(
        etype_upper,
        "IFCWALL"
            | "IFCWALLSTANDARDCASE"
            | "IFCSLAB"
            | "IFCROOF"
            | "IFCCOVERING"
            | "IFCDOOR"
            | "IFCWINDOW"
            | "IFCCOLUMN"
            | "IFCBEAM"
            | "IFCSTAIR"
            | "IFCSTAIRFLIGHT"
            | "IFCRAILING"
            | "IFCRAMP"
            | "IFCRAMPFLIGHT"
            | "IFCFURNISHINGELEMENT"
            | "IFCFURNITURE"
            | "IFCCURTAINWALL"
            | "IFCBUILDINGELEMENTPROXY"
            | "IFCMEMBER"
            | "IFCPLATE"
            | "IFCFOOTING"
            | "IFCSPACE"
            | "IFCDUCTSEGMENT"
            | "IFCPIPESEGMENT"
            | "IFCCABLECARRIERSEGMENT"
            | "IFCDUCTFITTING"
            | "IFCPIPEFITTING"
            | "IFCCABLECARRIERFITTING"
            | "IFCAIRTERMINAL"
            | "IFCSANITARYTERMINAL"
            | "IFCLIGHTFIXTURE"
            | "IFCFIRESUPPRESSIONTERMINAL"
            | "IFCUNITARYEQUIPMENT"
            | "IFCELECTRICDISTRIBUTIONBOARD"
            | "IFCREINFORCINGBAR"
            | "IFCMECHANICALFASTENER"
            | "IFCGEOGRAPHICELEMENT"
            | "IFCELEMENTASSEMBLY"
    )
}

fn strip_step_comments_and_split_statements(step_text: &str) -> Result<Vec<String>, WriteError> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut chars = step_text.chars().peekable();
    let mut in_str = false;
    let mut in_comment = false;

    while let Some(c) = chars.next() {
        if in_comment {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_comment = false;
                current.push(' ');
            }
            continue;
        }
        if in_str {
            current.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(next_q) = chars.next() {
                        current.push(next_q);
                    }
                } else {
                    in_str = false;
                }
            }
            continue;
        }
        if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            in_comment = true;
            continue;
        }
        if c == '\'' {
            in_str = true;
            current.push(c);
            continue;
        }
        if c == ';' {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                statements.push(trimmed.to_string());
                if statements.len() > MAX_IFC4_ENTITIES + 64 {
                    return Err(WriteError::InvalidField(
                        "ifc4.step_text",
                        format!("IFC4 STEP statements exceed {MAX_IFC4_ENTITIES} limit"),
                    ));
                }
            }
            current.clear();
        } else if c == '\r' || c == '\n' {
            current.push(' ');
        } else {
            current.push(c);
        }
    }
    if in_comment {
        return Err(WriteError::InvalidField("ifc4.step_text", "unclosed STEP /* comment */".to_string()));
    }
    if in_str {
        return Err(WriteError::InvalidField("ifc4.step_text", "unclosed STEP string literal".to_string()));
    }
    Ok(statements)
}

fn split_step_args(args: &str) -> Result<Vec<&str>, WriteError> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut in_str = false;
    let bytes = args.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_str = false;
            }
        } else {
            match b {
                b'\'' => in_str = true,
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        return Err(WriteError::InvalidField("ifc4.step_args", "unbalanced ')' in STEP arguments".to_string()));
                    }
                    depth -= 1;
                }
                b',' if depth == 0 => {
                    out.push(args[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if in_str {
        return Err(WriteError::InvalidField("ifc4.step_args", "unclosed string literal in STEP arguments".to_string()));
    }
    if depth != 0 {
        return Err(WriteError::InvalidField("ifc4.step_args", "unbalanced '(' in STEP arguments".to_string()));
    }
    if start <= args.len() {
        let tail = args[start..].trim();
        if !tail.is_empty() || !out.is_empty() {
            out.push(tail);
        }
    }
    Ok(out)
}

fn unescape_step_string(tok: &str) -> Result<String, WriteError> {
    let t = tok.trim();
    if t.len() < 2 || !t.starts_with('\'') || !t.ends_with('\'') {
        return Err(WriteError::InvalidField("ifc4.string", format!("expected quoted STEP string, got '{t}'")));
    }
    let inner = &t[1..t.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let chars: Vec<char> = inner.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            if i + 1 < chars.len() && chars[i + 1] == '\'' {
                out.push('\'');
                i += 2;
            } else {
                return Err(WriteError::InvalidField("ifc4.string", "unescaped single quote in STEP string".to_string()));
            }
        } else if c == '\\' {
            if i + 1 < chars.len() && chars[i + 1] == '\\' {
                out.push('\\');
                i += 2;
            } else if i + 4 <= chars.len() && chars[i + 1] == 'X' && (chars[i + 2] == '2' || chars[i + 2] == '4') && chars[i + 3] == '\\' {
                let width = if chars[i + 2] == '2' { 4usize } else { 8usize };
                let hex_start = i + 4;
                let mut end_pos = None;
                let mut j = hex_start;
                while j + 4 <= chars.len() {
                    if chars[j] == '\\' && chars[j + 1] == 'X' && chars[j + 2] == '0' && chars[j + 3] == '\\' {
                        end_pos = Some(j);
                        break;
                    }
                    j += 1;
                }
                let Some(hex_end) = end_pos else {
                    return Err(WriteError::InvalidField("ifc4.string", "unterminated STEP \\X2\\/\\X4\\ escape".to_string()));
                };
                let hex_slice = &chars[hex_start..hex_end];
                if hex_slice.is_empty() || !hex_slice.len().is_multiple_of(width) {
                    return Err(WriteError::InvalidField("ifc4.string", "malformed STEP \\X2\\/\\X4\\ hex length".to_string()));
                }
                if width == 4 {
                    let mut u16s = Vec::with_capacity(hex_slice.len() / 4);
                    for chunk in hex_slice.chunks(4) {
                        let s: String = chunk.iter().collect();
                        let code = u16::from_str_radix(&s, 16)
                            .map_err(|_| WriteError::InvalidField("ifc4.string", "invalid hex in STEP \\X2\\ escape".to_string()))?;
                        u16s.push(code);
                    }
                    for decoded in char::decode_utf16(u16s) {
                        let ch = decoded
                            .map_err(|_| WriteError::InvalidField("ifc4.string", "invalid UTF-16 in STEP \\X2\\ escape".to_string()))?;
                        out.push(ch);
                    }
                } else {
                    for chunk in hex_slice.chunks(8) {
                        let s: String = chunk.iter().collect();
                        let code = u32::from_str_radix(&s, 16)
                            .map_err(|_| WriteError::InvalidField("ifc4.string", "invalid hex in STEP \\X4\\ escape".to_string()))?;
                        let ch = char::from_u32(code)
                            .ok_or_else(|| WriteError::InvalidField("ifc4.string", "invalid Unicode scalar in STEP \\X4\\".to_string()))?;
                        out.push(ch);
                    }
                }
                i = hex_end + 4;
            } else {
                out.push(c);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

fn parse_step_ref(tok: &str) -> Option<usize> {
    let id = tok.trim().strip_prefix('#')?.parse::<usize>().ok()?;
    (id > 0).then_some(id)
}

fn parse_step_ref_list(tok: &str, max_len: usize, field: &'static str) -> Result<Vec<usize>, WriteError> {
    let t = tok.trim();
    let Some(inner) = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
        return Err(WriteError::InvalidField(field, format!("expected parenthesized STEP ref list, got '{t}'")));
    };
    let inner = inner.trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for part in inner.split(',') {
        let id =
            parse_step_ref(part).ok_or_else(|| WriteError::InvalidField(field, format!("malformed STEP reference '{}'", part.trim())))?;
        out.push(id);
        if out.len() > max_len {
            return Err(WriteError::InvalidField(field, format!("STEP ref list exceeds {max_len} entries")));
        }
    }
    Ok(out)
}

fn parse_step_typed_inner(tok: &str) -> Option<(&str, &str)> {
    let t = tok.trim();
    let open = t.find('(')?;
    if !t.ends_with(')') {
        return None;
    }
    Some((t[..open].trim(), t[open + 1..t.len() - 1].trim()))
}

fn parse_bbox_csv(s: &str) -> Result<[f64; 3], WriteError> {
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(WriteError::InvalidField("ifc4.bbox", format!("expected 3 comma-separated coords, got '{s}'")));
    }
    let mut out = [0.0f64; 3];
    for (idx, p) in parts.iter().enumerate() {
        let v = p.parse::<f64>().map_err(|_| WriteError::InvalidField("ifc4.bbox", format!("invalid float '{p}'")))?;
        if !v.is_finite() || v.abs() > MAX_IFC4_BBOX_COORD_M {
            return Err(WriteError::InvalidField(
                "ifc4.bbox",
                format!("bbox coordinate must be finite and within +/-{MAX_IFC4_BBOX_COORD_M} m"),
            ));
        }
        out[idx] = v;
    }
    Ok(out)
}

/// Extracts clean-room `Pset_RevCraftGeometry` and `IFCMATERIAL`/`IFCRELASSOCIATESMATERIAL`
/// metadata from an IFC4 STEP file for lossless Studio round-trip.
///
/// Supports multi-line ISO-10303-21 statements, `/* ... */` comments, and case-insensitive
/// IFC entity names. Fails closed on empty, oversized, DoS-amplified, or malformed inputs.
pub fn extract_ifc4_revcraft_metadata(step_text: &str) -> Result<Vec<Ifc4RevCraftElementMeta>, WriteError> {
    if step_text.trim().is_empty() {
        return Err(WriteError::InvalidField("ifc4.step_text", "empty IFC4 STEP text".to_string()));
    }
    if step_text.len() > MAX_IFC4_METADATA_BYTES {
        return Err(WriteError::InvalidField("ifc4.step_text", format!("IFC4 STEP text exceeds {MAX_IFC4_METADATA_BYTES} bytes")));
    }

    let statements = strip_step_comments_and_split_statements(step_text)?;

    let mut props: BTreeMap<usize, (String, String)> = BTreeMap::new();
    let mut geom_psets: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut rel_props: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut materials: BTreeMap<usize, String> = BTreeMap::new();
    let mut mat_layers: BTreeMap<usize, (Option<usize>, bool)> = BTreeMap::new();
    let mut mat_layer_sets: BTreeMap<usize, (Vec<usize>, String)> = BTreeMap::new();
    let mut mat_layer_set_usages: BTreeMap<usize, usize> = BTreeMap::new();
    let mut mat_profiles: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    let mut mat_profile_sets: BTreeMap<usize, (Vec<usize>, String)> = BTreeMap::new();
    let mut mat_profile_set_usages: BTreeMap<usize, usize> = BTreeMap::new();
    let mut mat_constituents: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    let mut mat_constituent_sets: BTreeMap<usize, (Vec<usize>, String)> = BTreeMap::new();
    let mut mat_lists: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut rel_mats: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut entity_info: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut entity_count = 0usize;

    for stmt in &statements {
        let Some(rest) = stmt.strip_prefix('#') else {
            continue;
        };
        let Some((id_str, rhs)) = rest.split_once('=') else {
            continue;
        };
        let Ok(step_id) = id_str.trim().parse::<usize>() else {
            continue;
        };
        if step_id == 0 {
            continue;
        }
        entity_count += 1;
        if entity_count > MAX_IFC4_ENTITIES {
            return Err(WriteError::InvalidField("ifc4.step_text", format!("IFC4 entity count exceeds {MAX_IFC4_ENTITIES} limit")));
        }
        let Some((etype_raw, args_str)) = parse_step_typed_inner(rhs.trim()) else {
            continue;
        };
        let etype_upper = etype_raw.to_ascii_uppercase();
        match etype_upper.as_str() {
            "IFCPROPERTYSINGLEVALUE" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 3 && args[0] != "$" {
                    let name = unescape_step_string(args[0])?;
                    props.insert(step_id, (name, args[2].to_string()));
                }
            }
            "IFCPROPERTYSET" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 5 && args[2] != "$" && unescape_step_string(args[2]).ok().as_deref() == Some("Pset_RevCraftGeometry") {
                    let plist = parse_step_ref_list(args[4], MAX_IFC4_PROPS_PER_PSET, "ifc4.Pset_RevCraftGeometry")?;
                    geom_psets.insert(step_id, plist);
                }
            }
            "IFCRELDEFINESBYPROPERTIES" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(pset_id) = parse_step_ref(args[5])
                {
                    let targets = parse_step_ref_list(args[4], MAX_IFC4_TARGETS_PER_REL, "ifc4.IFCRELDEFINESBYPROPERTIES")?;
                    rel_props.push((targets, pset_id));
                }
            }
            "IFCMATERIAL" => {
                let args = split_step_args(args_str)?;
                if !args.is_empty() && args[0] != "$" {
                    let mat_name = unescape_step_string(args[0])?;
                    materials.insert(step_id, mat_name);
                }
            }
            "IFCMATERIALLAYER" => {
                let args = split_step_args(args_str)?;
                let mat_ref = args.first().and_then(|a| parse_step_ref(a));
                let is_structure = match args.get(5) {
                    Some(a) if *a != "$" => unescape_step_string(a)?.eq_ignore_ascii_case("Structure"),
                    _ => false,
                };
                mat_layers.insert(step_id, (mat_ref, is_structure));
            }
            "IFCMATERIALLAYERSET" => {
                let args = split_step_args(args_str)?;
                if !args.is_empty() {
                    let layer_ids = parse_step_ref_list(args[0], MAX_IFC4_PROPS_PER_PSET, "ifc4.IFCMATERIALLAYERSET")?;
                    let set_name = match args.get(1) {
                        Some(a) if *a != "$" => unescape_step_string(a)?,
                        _ => String::new(),
                    };
                    mat_layer_sets.insert(step_id, (layer_ids, set_name));
                }
            }
            "IFCMATERIALLAYERSETUSAGE" => {
                let args = split_step_args(args_str)?;
                if let Some(set_id) = args.first().and_then(|a| parse_step_ref(a)) {
                    mat_layer_set_usages.insert(step_id, set_id);
                }
            }
            "IFCMATERIALPROFILE" => {
                let args = split_step_args(args_str)?;
                let mat_ref = args.get(2).and_then(|a| parse_step_ref(a));
                mat_profiles.insert(step_id, mat_ref);
            }
            "IFCMATERIALPROFILESET" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 3 {
                    let set_name = if args[0] == "$" { String::new() } else { unescape_step_string(args[0])? };
                    let prof_ids = parse_step_ref_list(args[2], MAX_IFC4_PROPS_PER_PSET, "ifc4.IFCMATERIALPROFILESET")?;
                    mat_profile_sets.insert(step_id, (prof_ids, set_name));
                }
            }
            "IFCMATERIALPROFILESETUSAGE" => {
                let args = split_step_args(args_str)?;
                if let Some(set_id) = args.first().and_then(|a| parse_step_ref(a)) {
                    mat_profile_set_usages.insert(step_id, set_id);
                }
            }
            "IFCMATERIALCONSTITUENT" => {
                let args = split_step_args(args_str)?;
                let mat_ref = args.get(2).and_then(|a| parse_step_ref(a));
                mat_constituents.insert(step_id, mat_ref);
            }
            "IFCMATERIALCONSTITUENTSET" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 3 {
                    let set_name = if args[0] == "$" { String::new() } else { unescape_step_string(args[0])? };
                    let c_ids = parse_step_ref_list(args[2], MAX_IFC4_PROPS_PER_PSET, "ifc4.IFCMATERIALCONSTITUENTSET")?;
                    mat_constituent_sets.insert(step_id, (c_ids, set_name));
                }
            }
            "IFCMATERIALLIST" => {
                let args = split_step_args(args_str)?;
                if !args.is_empty() {
                    let mids = parse_step_ref_list(args[0], MAX_IFC4_PROPS_PER_PSET, "ifc4.IFCMATERIALLIST")?;
                    mat_lists.insert(step_id, mids);
                }
            }
            "IFCRELASSOCIATESMATERIAL" => {
                let args = split_step_args(args_str)?;
                if args.len() >= 6
                    && let Some(mat_id) = parse_step_ref(args[5])
                {
                    let targets = parse_step_ref_list(args[4], MAX_IFC4_TARGETS_PER_REL, "ifc4.IFCRELASSOCIATESMATERIAL")?;
                    rel_mats.push((targets, mat_id));
                }
            }
            _ if is_ifc_building_element(&etype_upper) => {
                let args = split_step_args(args_str)?;
                let gid = args.first().and_then(|a| if *a == "$" { None } else { unescape_step_string(a).ok() }).unwrap_or_default();
                // On IfcSpace, attr 7 is LongName rather than Tag.
                let tag = if etype_upper == "IFCSPACE" {
                    String::new()
                } else {
                    args.get(7).and_then(|a| if *a == "$" { None } else { unescape_step_string(a).ok() }).unwrap_or_default()
                };
                entity_info.insert(step_id, (gid, etype_upper, tag));
            }
            _ => {}
        }
    }

    let mut by_target: BTreeMap<usize, Ifc4RevCraftElementMeta> = BTreeMap::new();
    let mut total_evals = 0usize;

    let make_default_meta = |target: usize| -> Ifc4RevCraftElementMeta {
        let (gid, itype, tag) = entity_info.get(&target).cloned().unwrap_or_default();
        let element_id = tag.strip_prefix("RVT-").and_then(|n| n.parse::<u32>().ok());
        Ifc4RevCraftElementMeta {
            element_id,
            category_name: None,
            global_id: gid,
            ifc_type: itype,
            tag,
            yaw_rad: 0.0,
            slope_deg: 0.0,
            arc_sagitta_m: 0.0,
            cantilever_m: 0.0,
            material_name: String::new(),
            bbox_min_m: None,
            bbox_max_m: None,
        }
    };

    let resolve_layer_set_name = |set_id: usize| -> Option<&str> {
        let (layer_ids, set_name) = mat_layer_sets.get(&set_id)?;
        // Prefer primary structural layer (Category == "Structure") matching compound assembly core convention
        for lid in layer_ids {
            if let Some((Some(mid), true)) = mat_layers.get(lid)
                && let Some(mname) = materials.get(mid)
                && !mname.is_empty()
            {
                return Some(mname.as_str());
            }
        }
        for lid in layer_ids {
            if let Some((Some(mid), _)) = mat_layers.get(lid)
                && let Some(mname) = materials.get(mid)
                && !mname.is_empty()
            {
                return Some(mname.as_str());
            }
        }
        if !set_name.is_empty() { Some(set_name.as_str()) } else { None }
    };

    let resolve_profile_set_name = |set_id: usize| -> Option<&str> {
        let (prof_ids, set_name) = mat_profile_sets.get(&set_id)?;
        for pid in prof_ids {
            if let Some(Some(mid)) = mat_profiles.get(pid)
                && let Some(mname) = materials.get(mid)
                && !mname.is_empty()
            {
                return Some(mname.as_str());
            }
        }
        if !set_name.is_empty() { Some(set_name.as_str()) } else { None }
    };

    let resolve_constituent_set_name = |set_id: usize| -> Option<&str> {
        let (c_ids, set_name) = mat_constituent_sets.get(&set_id)?;
        for cid in c_ids {
            if let Some(Some(mid)) = mat_constituents.get(cid)
                && let Some(mname) = materials.get(mid)
                && !mname.is_empty()
            {
                return Some(mname.as_str());
            }
        }
        if !set_name.is_empty() { Some(set_name.as_str()) } else { None }
    };

    for (targets, mat_id) in rel_mats {
        let mat_name_opt: Option<&str> = if let Some(mname) = materials.get(&mat_id) {
            Some(mname.as_str())
        } else if let Some(&set_id) = mat_layer_set_usages.get(&mat_id) {
            resolve_layer_set_name(set_id)
        } else if mat_layer_sets.contains_key(&mat_id) {
            resolve_layer_set_name(mat_id)
        } else if let Some(&set_id) = mat_profile_set_usages.get(&mat_id) {
            resolve_profile_set_name(set_id)
        } else if mat_profile_sets.contains_key(&mat_id) {
            resolve_profile_set_name(mat_id)
        } else if mat_constituent_sets.contains_key(&mat_id) {
            resolve_constituent_set_name(mat_id)
        } else if let Some(mids) = mat_lists.get(&mat_id) {
            mids.iter().find_map(|mid| materials.get(mid).filter(|s| !s.is_empty()).map(String::as_str))
        } else {
            None
        };
        let Some(mat_name) = mat_name_opt else {
            continue;
        };
        if mat_name.len() > 128 || mat_name.chars().any(char::is_control) {
            return Err(WriteError::InvalidField(
                "ifc4.material_name",
                "IFCMATERIAL name must be <= 128 bytes with no control chars".to_string(),
            ));
        }
        for target in targets {
            total_evals += 1;
            if total_evals > MAX_IFC4_TOTAL_PROP_EVALS {
                return Err(WriteError::InvalidField(
                    "ifc4.step_text",
                    format!("IFC4 metadata evaluation limit ({MAX_IFC4_TOTAL_PROP_EVALS}) exceeded"),
                ));
            }
            let entry = by_target.entry(target).or_insert_with(|| make_default_meta(target));
            entry.material_name = mat_name.to_string();
        }
    }

    for (targets, pset_id) in rel_props {
        let Some(prop_ids) = geom_psets.get(&pset_id) else {
            continue;
        };
        for target in targets {
            total_evals += 1;
            if total_evals > MAX_IFC4_TOTAL_PROP_EVALS {
                return Err(WriteError::InvalidField(
                    "ifc4.step_text",
                    format!("IFC4 metadata evaluation limit ({MAX_IFC4_TOTAL_PROP_EVALS}) exceeded"),
                ));
            }
            let entry = by_target.entry(target).or_insert_with(|| make_default_meta(target));
            for pid in prop_ids {
                total_evals += 1;
                if total_evals > MAX_IFC4_TOTAL_PROP_EVALS {
                    return Err(WriteError::InvalidField(
                        "ifc4.step_text",
                        format!("IFC4 metadata evaluation limit ({MAX_IFC4_TOTAL_PROP_EVALS}) exceeded"),
                    ));
                }
                let Some((pname, raw_val)) = props.get(pid) else {
                    return Err(WriteError::InvalidField(
                        "ifc4.Pset_RevCraftGeometry",
                        format!("dangling property reference #{pid} in Pset_RevCraftGeometry"),
                    ));
                };
                let Some((vtype, vinner)) = parse_step_typed_inner(raw_val) else {
                    return Err(WriteError::InvalidField(
                        "ifc4.Pset_RevCraftGeometry",
                        format!("malformed typed value '{raw_val}' for property '{pname}'"),
                    ));
                };
                match pname.as_str() {
                    "RevCraftElementId" => {
                        let id = vinner
                            .parse::<u32>()
                            .map_err(|_| WriteError::InvalidField("ifc4.RevCraftElementId", format!("invalid integer '{vinner}'")))?;
                        entry.element_id = Some(id);
                    }
                    "RevCraftCategory" => {
                        if !vtype.eq_ignore_ascii_case("IFCTEXT") {
                            return Err(WriteError::InvalidField(
                                "ifc4.RevCraftCategory",
                                format!("RevCraftCategory must be IFCTEXT, got '{vtype}'"),
                            ));
                        }
                        if entry.category_name.is_some() {
                            return Err(WriteError::InvalidField(
                                "ifc4.RevCraftCategory",
                                "duplicate RevCraftCategory in Pset_RevCraftGeometry".to_string(),
                            ));
                        }
                        let cat_s = unescape_step_string(vinner)?;
                        if cat_s.is_empty() || cat_s.trim() != cat_s || cat_s.len() > 64 || cat_s.chars().any(char::is_control) {
                            return Err(WriteError::InvalidField(
                                "ifc4.RevCraftCategory",
                                "RevCraftCategory must be 1..=64 trimmed bytes with no control chars".to_string(),
                            ));
                        }
                        entry.category_name = Some(cat_s);
                    }
                    "YawRad" => {
                        let v = vinner
                            .parse::<f64>()
                            .map_err(|_| WriteError::InvalidField("ifc4.YawRad", format!("invalid float '{vinner}'")))?;
                        if !v.is_finite() || v.abs() > MAX_IFC4_YAW_RAD {
                            return Err(WriteError::InvalidField(
                                "ifc4.YawRad",
                                format!("YawRad must be finite and within +/-{MAX_IFC4_YAW_RAD}"),
                            ));
                        }
                        entry.yaw_rad = v;
                    }
                    "SlopeDeg" => {
                        let v = vinner
                            .parse::<f64>()
                            .map_err(|_| WriteError::InvalidField("ifc4.SlopeDeg", format!("invalid float '{vinner}'")))?;
                        if !v.is_finite() || v.abs() > MAX_SLOPE_DEG {
                            return Err(WriteError::InvalidField(
                                "ifc4.SlopeDeg",
                                format!("SlopeDeg must be finite and within +/-{MAX_SLOPE_DEG}"),
                            ));
                        }
                        entry.slope_deg = v;
                    }
                    "ArcSagittaM" => {
                        let v = vinner
                            .parse::<f64>()
                            .map_err(|_| WriteError::InvalidField("ifc4.ArcSagittaM", format!("invalid float '{vinner}'")))?;
                        if !v.is_finite() || v.abs() > MAX_ARC_SAGITTA_M {
                            return Err(WriteError::InvalidField(
                                "ifc4.ArcSagittaM",
                                format!("ArcSagittaM must be finite and within +/-{MAX_ARC_SAGITTA_M}"),
                            ));
                        }
                        entry.arc_sagitta_m = v;
                    }
                    "CantileverM" => {
                        let v = vinner
                            .parse::<f64>()
                            .map_err(|_| WriteError::InvalidField("ifc4.CantileverM", format!("invalid float '{vinner}'")))?;
                        if !v.is_finite() || !(0.0..=MAX_CANTILEVER_M).contains(&v) {
                            return Err(WriteError::InvalidField(
                                "ifc4.CantileverM",
                                format!("CantileverM must be finite and in 0..={MAX_CANTILEVER_M}"),
                            ));
                        }
                        entry.cantilever_m = v;
                    }
                    "MaterialName" => {
                        let m = unescape_step_string(vinner)?;
                        if m.len() > 128 || m.chars().any(char::is_control) {
                            return Err(WriteError::InvalidField(
                                "ifc4.MaterialName",
                                "MaterialName must be <= 128 bytes with no control chars".to_string(),
                            ));
                        }
                        entry.material_name = m;
                    }
                    "BboxMinM" => {
                        let s = unescape_step_string(vinner)?;
                        entry.bbox_min_m = Some(parse_bbox_csv(&s)?);
                    }
                    "BboxMaxM" => {
                        let s = unescape_step_string(vinner)?;
                        entry.bbox_max_m = Some(parse_bbox_csv(&s)?);
                    }
                    _ => {}
                }
            }
        }
    }

    let result: Vec<Ifc4RevCraftElementMeta> = by_target.into_values().collect();
    for m in &result {
        if let (Some(bmin), Some(bmax)) = (m.bbox_min_m, m.bbox_max_m)
            && (0..3).any(|k| bmin[k] > bmax[k])
        {
            return Err(WriteError::InvalidField("ifc4.bbox", "BboxMinM must be <= BboxMaxM on all axes".to_string()));
        }
    }
    Ok(result)
}
