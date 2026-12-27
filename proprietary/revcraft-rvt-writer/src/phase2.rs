//! Phase 2 clean-room `.rvt` / `.rfa` semantic streams:
//! - `/Global/History`: MS-DTYP §2.3.4.2 mixed-endian episode GUIDs (`EPIS` + 16B) for `UniqueId` synthesis
//! - `/Global/PartitionTable`: Workset (`.rvt`) and partition (`.rfa`) directory
//! - `/Global/ParameterSet`: Clean-room typed built-in & shared parameter serialization (SI -> internal feet)
//! - `/PartAtom`: Clean-room `.rfa` family types, parameters, and `<Extrusion>`/`<Sweep>`/`<Revolve>`/`<Blend>` solids

use std::collections::BTreeSet;
use std::io::{Cursor, Read};

use flate2::bufread::GzDecoder;

use crate::{DocumentKind, METERS_PER_FOOT, PAGE_PAYLOAD, PAGE_STORED, WriteError, gzip, xml_escape_attr};

const PARAM_SET_MAGIC: &[u8; 4] = b"RCPS";
const PARAM_SET_VERSION: u16 = 1;
const MAX_DECODE_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_PAGED_STREAM_BYTES: usize =
    (MAX_DECODE_BYTES as usize) + ((MAX_DECODE_BYTES as usize) / PAGE_PAYLOAD + 1) * (PAGE_STORED - PAGE_PAYLOAD);

/// Built-in parameter grouping for typed element & family parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ParameterGroup {
    Dimensions = 1,
    IdentityData = 2,
    MaterialsAndFinishes = 3,
    Constraints = 4,
    Structural = 5,
    Mechanical = 6,
    Other = 7,
}

impl ParameterGroup {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Dimensions),
            2 => Some(Self::IdentityData),
            3 => Some(Self::MaterialsAndFinishes),
            4 => Some(Self::Constraints),
            5 => Some(Self::Structural),
            6 => Some(Self::Mechanical),
            7 => Some(Self::Other),
            _ => None,
        }
    }
}

/// Typed Revit parameter value (SI public constructors converted to internal feet on disk).
#[derive(Debug, Clone, PartialEq)]
pub enum ParameterValue {
    Text(String),
    Integer(i64),
    Number(f64),
    /// Stored on disk as decimal feet (`meters / 0.3048`).
    LengthMeters(f64),
    /// Stored on disk as square feet (`m2 / 0.3048^2`).
    AreaSqMeters(f64),
    /// Stored on disk as cubic feet (`m3 / 0.3048^3`).
    VolumeCuMeters(f64),
    YesNo(bool),
    ElementRef(u32),
}

impl ParameterValue {
    fn validate(&self, field: &'static str) -> Result<(), WriteError> {
        match self {
            Self::Text(s) => {
                if s.contains('\0') {
                    return Err(WriteError::InvalidField(field, "text parameter must not contain NUL".to_string()));
                }
            }
            Self::Number(v) | Self::LengthMeters(v) | Self::AreaSqMeters(v) | Self::VolumeCuMeters(v) => {
                if !v.is_finite() {
                    return Err(WriteError::InvalidField(field, "numeric parameter must be finite".to_string()));
                }
            }
            Self::ElementRef(id) => {
                if *id == 0 || *id == u32::MAX {
                    return Err(WriteError::InvalidElementId(*id));
                }
            }
            Self::Integer(_) | Self::YesNo(_) => {}
        }
        Ok(())
    }

    pub fn display_type(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Integer(_) => "integer",
            Self::Number(_) => "number",
            Self::LengthMeters(_) => "length",
            Self::AreaSqMeters(_) => "area",
            Self::VolumeCuMeters(_) => "volume",
            Self::YesNo(_) => "yesno",
            Self::ElementRef(_) => "element_id",
        }
    }
}

/// Typed parameter entry bound to an element, level, type, or material ID.
#[derive(Debug, Clone, PartialEq)]
pub struct ParameterEntry {
    pub element_id: u32,
    pub name: String,
    pub group: ParameterGroup,
    pub value: ParameterValue,
    pub is_shared: bool,
    pub shared_guid: Option<String>,
}

impl ParameterEntry {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.element_id == 0 || self.element_id == u32::MAX {
            return Err(WriteError::InvalidElementId(self.element_id));
        }
        if self.name.trim().is_empty() {
            return Err(WriteError::EmptyField("parameter.name"));
        }
        if self.name.contains('\r') || self.name.contains('\n') || self.name.contains('\0') {
            return Err(WriteError::InvalidField("parameter.name", "must not contain CR, LF, or NUL".to_string()));
        }
        self.value.validate("parameter.value")?;
        if self.is_shared {
            let guid = self
                .shared_guid
                .as_deref()
                .ok_or_else(|| WriteError::InvalidField("parameter.shared_guid", "shared parameter requires a UUID".to_string()))?;
            let _ = parse_uuid_to_ms_dtyp(guid)?;
        } else if let Some(ref guid) = self.shared_guid {
            let _ = parse_uuid_to_ms_dtyp(guid)?;
        }
        Ok(())
    }
}

/// Clean-room `.rfa` parametric solid primitive serialized into `/PartAtom`.
#[derive(Debug, Clone, PartialEq)]
pub enum SolidPrimitive {
    Extrusion { id: String, width_m: f64, depth_m: f64, height_m: f64 },
    Sweep { id: String, radius_m: f64, length_m: f64 },
    Revolve { id: String, radius_m: f64, height_m: f64, angle_deg: f64 },
    Blend { id: String, bottom_width_m: f64, top_width_m: f64, height_m: f64 },
}

pub(crate) fn check_xml10_text(s: &str, field: &'static str) -> Result<(), WriteError> {
    if s.chars().any(is_illegal_xml10_char) {
        return Err(WriteError::InvalidField(field, "contains illegal XML 1.0 control character".to_string()));
    }
    Ok(())
}

fn is_illegal_xml10_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(cp, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x7F | 0xFFFE | 0xFFFF)
}

impl SolidPrimitive {
    pub fn validate(&self) -> Result<(), WriteError> {
        let check_pos = |v: f64, label: &'static str| -> Result<(), WriteError> {
            if !v.is_finite() || v <= 0.0 {
                return Err(WriteError::InvalidField(label, "dimension must be finite and > 0".to_string()));
            }
            Ok(())
        };
        let check_id = |id: &str| -> Result<(), WriteError> {
            if id.trim().is_empty() || id.contains('\r') || id.contains('\n') || id.contains('\0') {
                return Err(WriteError::InvalidField("solid.id", "must be non-empty without control chars".to_string()));
            }
            check_xml10_text(id, "solid.id")?;
            Ok(())
        };
        match self {
            Self::Extrusion { id, width_m, depth_m, height_m } => {
                check_id(id)?;
                check_pos(*width_m, "extrusion.width_m")?;
                check_pos(*depth_m, "extrusion.depth_m")?;
                check_pos(*height_m, "extrusion.height_m")?;
            }
            Self::Sweep { id, radius_m, length_m } => {
                check_id(id)?;
                check_pos(*radius_m, "sweep.radius_m")?;
                check_pos(*length_m, "sweep.length_m")?;
            }
            Self::Revolve { id, radius_m, height_m, angle_deg } => {
                check_id(id)?;
                check_pos(*radius_m, "revolve.radius_m")?;
                check_pos(*height_m, "revolve.height_m")?;
                if !angle_deg.is_finite() || *angle_deg <= 0.0 || *angle_deg > 360.0 {
                    return Err(WriteError::InvalidField("revolve.angle_deg", "must be in (0, 360]".to_string()));
                }
            }
            Self::Blend { id, bottom_width_m, top_width_m, height_m } => {
                check_id(id)?;
                check_pos(*bottom_width_m, "blend.bottom_width_m")?;
                check_pos(*top_width_m, "blend.top_width_m")?;
                check_pos(*height_m, "blend.height_m")?;
            }
        }
        Ok(())
    }
}

/// Named family type inside `/PartAtom` (`<A:part>`).
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyTypeSpec {
    pub name: String,
    /// `(display_name, param_type, value_string)`
    pub parameters: Vec<(String, String, String)>,
}

/// Clean-room `.rfa` `/PartAtom` metadata & solid primitives specification.
#[derive(Debug, Clone, PartialEq)]
pub struct PartAtomSpec {
    pub title: String,
    pub category: String,
    pub updated: Option<String>,
    pub product_version: Option<String>,
    pub omniclass: Option<String>,
    pub family_types: Vec<FamilyTypeSpec>,
    pub solids: Vec<SolidPrimitive>,
}

impl PartAtomSpec {
    pub fn validate(&self) -> Result<(), WriteError> {
        if self.title.trim().is_empty() {
            return Err(WriteError::EmptyField("part_atom.title"));
        }
        check_xml10_text(&self.title, "part_atom.title")?;
        if self.category.trim().is_empty() {
            return Err(WriteError::EmptyField("part_atom.category"));
        }
        check_xml10_text(&self.category, "part_atom.category")?;
        if let Some(ref updated) = self.updated {
            if updated.trim().is_empty() {
                return Err(WriteError::EmptyField("part_atom.updated"));
            }
            check_xml10_text(updated, "part_atom.updated")?;
        }
        if let Some(ref pv) = self.product_version {
            if pv.trim().is_empty() {
                return Err(WriteError::EmptyField("part_atom.product_version"));
            }
            check_xml10_text(pv, "part_atom.product_version")?;
        }
        if let Some(ref oc) = self.omniclass
            && (!oc.contains('.') || !oc.split('.').all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit())))
        {
            return Err(WriteError::InvalidField("part_atom.omniclass", "must be a dotted numeric OmniClass code".to_string()));
        }
        for ft in &self.family_types {
            if ft.name.trim().is_empty() {
                return Err(WriteError::EmptyField("family_type.name"));
            }
            check_xml10_text(&ft.name, "family_type.name")?;
            for (pname, ptype, pval) in &ft.parameters {
                if pname.trim().is_empty() || ptype.trim().is_empty() {
                    return Err(WriteError::EmptyField("family_type.parameter"));
                }
                check_xml10_text(pname, "family_type.parameter.name")?;
                check_xml10_text(ptype, "family_type.parameter.type")?;
                check_xml10_text(pval, "family_type.parameter.value")?;
            }
        }
        for solid in &self.solids {
            solid.validate()?;
        }
        Ok(())
    }
}

/// Encodes a canonical hyphenated UUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) into
/// 16-byte Microsoft mixed-endian GUID layout per [MS-DTYP] §2.3.4.2:
/// `Data1` (u32 LE), `Data2` (u16 LE), `Data3` (u16 LE), `Data4[0..8]` (big-endian).
pub fn parse_uuid_to_ms_dtyp(uuid: &str) -> Result<[u8; 16], WriteError> {
    let parts: Vec<&str> = uuid.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
        || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(WriteError::InvalidField("uuid", format!("invalid canonical UUID `{uuid}`")));
    }
    let bad = |why: &str| WriteError::InvalidField("uuid", format!("invalid UUID `{uuid}`: {why}"));
    let d1 = u32::from_str_radix(parts[0], 16).map_err(|_| bad("bad Data1"))?;
    let d2 = u16::from_str_radix(parts[1], 16).map_err(|_| bad("bad Data2"))?;
    let d3 = u16::from_str_radix(parts[2], 16).map_err(|_| bad("bad Data3"))?;
    let d4_hi = u16::from_str_radix(parts[3], 16).map_err(|_| bad("bad Data4 high"))?;
    let d4_lo = u64::from_str_radix(parts[4], 16).map_err(|_| bad("bad Data4 low"))?;

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    out[8..10].copy_from_slice(&d4_hi.to_be_bytes());
    out[10..16].copy_from_slice(&d4_lo.to_be_bytes()[2..8]);
    Ok(out)
}

/// Formats a 16-byte Microsoft mixed-endian GUID ([MS-DTYP] §2.3.4.2) back into canonical lowercase UUID.
pub fn format_ms_dtyp_guid(raw: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let d2 = u16::from_le_bytes([raw[4], raw[5]]);
    let d3 = u16::from_le_bytes([raw[6], raw[7]]);
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]
    )
}

/// Synthesizes a Revit `UniqueId` (`<episode_guid>-<8-hex>`) from an episode GUID and element ID.
pub fn format_revit_unique_id(episode_guid: &str, element_id: u32) -> String {
    format!("{episode_guid}-{element_id:08x}")
}

/// Strips 16-byte page trailers inserted after every 32,768-byte payload chunk in paged CFB streams.
pub fn unpage_cfb_stream(stream: &[u8]) -> Result<Vec<u8>, WriteError> {
    if stream.len() > MAX_PAGED_STREAM_BYTES {
        return Err(WriteError::InvalidField("paged_stream", "paged stream exceeds bounded maximum size".to_string()));
    }
    if stream.len() < PAGE_PAYLOAD {
        return Ok(stream.to_vec());
    }
    let mut out = Vec::with_capacity(stream.len());
    for chunk in stream.chunks(PAGE_STORED) {
        if chunk.len() == PAGE_STORED {
            out.extend_from_slice(&chunk[..PAGE_PAYLOAD]);
        } else if chunk.len() < PAGE_PAYLOAD {
            out.extend_from_slice(chunk);
        } else {
            return Err(WriteError::InvalidField("paged_stream", "truncated 16-byte page trailer after 32768-byte page".to_string()));
        }
    }
    Ok(out)
}

/// Encodes `/Global/History` with an 8-byte `u64` Revit 2026 stream prefix followed by
/// gzip-compressed `EPIS` + 16-byte MS-DTYP mixed-endian GUID records.
pub fn encode_global_history(episode_guids: &[String]) -> Result<Vec<u8>, WriteError> {
    let mut raw = Vec::with_capacity(episode_guids.len() * 20);
    for g in episode_guids {
        let ms = parse_uuid_to_ms_dtyp(g)?;
        raw.extend_from_slice(b"EPIS");
        raw.extend_from_slice(&ms);
    }
    let mut out = Vec::with_capacity(8 + raw.len());
    out.extend_from_slice(&1u64.to_le_bytes());
    out.extend_from_slice(&gzip(&raw)?);
    Ok(out)
}

/// Decodes `EPIS` + 16-byte MS-DTYP episode GUIDs from a gzip-compressed (8-byte-prefixed or legacy unprefixed,
/// paged or unpaged) `/Global/History` stream.
pub fn decode_global_history(stream: &[u8]) -> Result<Vec<String>, WriteError> {
    let data = inflate_global_gzip_bounded(stream)?;
    let mut guids = Vec::new();
    let mut i = 0usize;
    while i + 20 <= data.len() {
        if &data[i..i + 4] == b"EPIS" {
            let mut buf = [0u8; 16];
            buf.copy_from_slice(&data[i + 4..i + 20]);
            guids.push(format_ms_dtyp_guid(&buf));
            i += 20;
        } else {
            i += 1;
        }
    }
    Ok(guids)
}

/// Encodes `/Global/PartitionTable` with an 8-byte `u64` Revit 2026 stream prefix followed by
/// gzip-compressed `Workset:` (`.rvt`) or `Partition:` (`.rfa`) lines.
pub fn encode_partition_table(kind: DocumentKind, names: &[String]) -> Result<Vec<u8>, WriteError> {
    let prefix = match kind {
        DocumentKind::ProjectRvt => "Workset",
        DocumentKind::FamilyRfa => "Partition",
    };
    let mut seen = BTreeSet::new();
    let mut text = String::new();
    for name in names {
        if name.trim().is_empty() || name.contains('\r') || name.contains('\n') || name.contains('\0') {
            return Err(WriteError::InvalidField("workset", "workset/partition name must be non-empty without CR, LF, or NUL".to_string()));
        }
        let normalized = name.trim();
        if seen.insert(normalized) {
            text.push_str(prefix);
            text.push_str(": ");
            text.push_str(normalized);
            text.push_str("\r\n");
        }
    }
    let gz = gzip(text.as_bytes())?;
    let mut out = Vec::with_capacity(8 + gz.len());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&gz);
    Ok(out)
}

/// Decodes workset / partition names from a gzip-compressed (8-byte-prefixed or legacy unprefixed,
/// paged or unpaged) `/Global/PartitionTable` stream.
pub fn decode_partition_table(stream: &[u8]) -> Result<Vec<String>, WriteError> {
    let data = inflate_global_gzip_bounded(stream)?;
    let text = String::from_utf8_lossy(&data);
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Workset:").or_else(|| trimmed.strip_prefix("Partition:")) {
            let name = rest.trim();
            if !name.is_empty() && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        }
    }
    Ok(out)
}

/// Encodes clean-room typed `ParameterEntry` records into a gzip-compressed `/Global/ParameterSet` stream.
pub fn encode_parameter_set(entries: &[ParameterEntry]) -> Result<Vec<u8>, WriteError> {
    let count =
        u32::try_from(entries.len()).map_err(|_| WriteError::InvalidField("ParameterSet", "entry count exceeds u32::MAX".to_string()))?;
    let mut raw = Vec::new();
    raw.extend_from_slice(PARAM_SET_MAGIC);
    raw.extend_from_slice(&PARAM_SET_VERSION.to_le_bytes());
    raw.extend_from_slice(&count.to_le_bytes());
    for entry in entries {
        entry.validate()?;
        raw.extend_from_slice(&entry.element_id.to_le_bytes());
        raw.push(entry.group as u8);
        raw.push(u8::from(entry.is_shared));
        match &entry.shared_guid {
            Some(g) => {
                raw.push(1);
                raw.extend_from_slice(&parse_uuid_to_ms_dtyp(g)?);
            }
            None => raw.push(0),
        }
        let name_bytes = entry.name.as_bytes();
        let name_len =
            u16::try_from(name_bytes.len()).map_err(|_| WriteError::InvalidField("parameter.name", "exceeds 65535 bytes".to_string()))?;
        raw.extend_from_slice(&name_len.to_le_bytes());
        raw.extend_from_slice(name_bytes);
        match &entry.value {
            ParameterValue::Text(s) => {
                raw.push(1);
                let sb = s.as_bytes();
                let slen = u32::try_from(sb.len())
                    .map_err(|_| WriteError::InvalidField("parameter.value", "text exceeds u32::MAX".to_string()))?;
                raw.extend_from_slice(&slen.to_le_bytes());
                raw.extend_from_slice(sb);
            }
            ParameterValue::Integer(v) => {
                raw.push(2);
                raw.extend_from_slice(&v.to_le_bytes());
            }
            ParameterValue::Number(v) => {
                raw.push(3);
                raw.extend_from_slice(&v.to_le_bytes());
            }
            ParameterValue::LengthMeters(m) => {
                raw.push(4);
                raw.extend_from_slice(&(m / METERS_PER_FOOT).to_le_bytes());
            }
            ParameterValue::AreaSqMeters(m2) => {
                raw.push(5);
                raw.extend_from_slice(&(m2 / (METERS_PER_FOOT * METERS_PER_FOOT)).to_le_bytes());
            }
            ParameterValue::VolumeCuMeters(m3) => {
                raw.push(6);
                raw.extend_from_slice(&(m3 / (METERS_PER_FOOT * METERS_PER_FOOT * METERS_PER_FOOT)).to_le_bytes());
            }
            ParameterValue::YesNo(b) => {
                raw.push(7);
                raw.push(u8::from(*b));
            }
            ParameterValue::ElementRef(id) => {
                raw.push(8);
                raw.extend_from_slice(&id.to_le_bytes());
            }
        }
    }
    gzip(&raw)
}

fn decode_bool_byte(b: u8, field: &str) -> Result<bool, WriteError> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(WriteError::InvalidField("ParameterSet", format!("invalid boolean byte {b} for {field}"))),
    }
}

/// Decodes a gzip-compressed (paged or unpaged) `/Global/ParameterSet` stream back into validated `ParameterEntry` records.
pub fn decode_parameter_set(stream: &[u8]) -> Result<Vec<ParameterEntry>, WriteError> {
    let data = inflate_gzip_bounded(stream)?;
    let bad = |why: &str| WriteError::InvalidField("ParameterSet", why.to_string());
    if data.len() < 10 || &data[0..4] != PARAM_SET_MAGIC {
        return Err(bad("missing RCPS magic header"));
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    if version != PARAM_SET_VERSION {
        return Err(bad("unsupported ParameterSet version"));
    }
    let count = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;
    let mut pos = 10usize;
    fn take<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], WriteError> {
        let end = pos.checked_add(n).ok_or_else(|| WriteError::InvalidField("ParameterSet", "offset overflow".to_string()))?;
        let slice = buf.get(*pos..end).ok_or_else(|| WriteError::InvalidField("ParameterSet", "unexpected EOF".to_string()))?;
        *pos = end;
        Ok(slice)
    }
    let mut entries = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let element_id = u32::from_le_bytes(take(&data, &mut pos, 4)?.try_into().map_err(|_| bad("element_id"))?);
        let group = ParameterGroup::from_u8(take(&data, &mut pos, 1)?[0]).ok_or_else(|| bad("invalid ParameterGroup"))?;
        let is_shared = decode_bool_byte(take(&data, &mut pos, 1)?[0], "is_shared")?;
        let has_guid = decode_bool_byte(take(&data, &mut pos, 1)?[0], "has_guid")?;
        let shared_guid = if has_guid {
            let raw_g: [u8; 16] = take(&data, &mut pos, 16)?.try_into().map_err(|_| bad("shared_guid"))?;
            Some(format_ms_dtyp_guid(&raw_g))
        } else {
            None
        };
        let name_len = u16::from_le_bytes(take(&data, &mut pos, 2)?.try_into().map_err(|_| bad("name_len"))?) as usize;
        let name = String::from_utf8(take(&data, &mut pos, name_len)?.to_vec()).map_err(|_| bad("non-UTF8 name"))?;
        let tag = take(&data, &mut pos, 1)?[0];
        let value = match tag {
            1 => {
                let slen = u32::from_le_bytes(take(&data, &mut pos, 4)?.try_into().map_err(|_| bad("text_len"))?) as usize;
                let text = String::from_utf8(take(&data, &mut pos, slen)?.to_vec()).map_err(|_| bad("non-UTF8 text"))?;
                ParameterValue::Text(text)
            }
            2 => {
                let v = i64::from_le_bytes(take(&data, &mut pos, 8)?.try_into().map_err(|_| bad("int"))?);
                ParameterValue::Integer(v)
            }
            3 => {
                let v = f64::from_le_bytes(take(&data, &mut pos, 8)?.try_into().map_err(|_| bad("number"))?);
                ParameterValue::Number(v)
            }
            4 => {
                let ft = f64::from_le_bytes(take(&data, &mut pos, 8)?.try_into().map_err(|_| bad("length"))?);
                ParameterValue::LengthMeters(ft * METERS_PER_FOOT)
            }
            5 => {
                let sf = f64::from_le_bytes(take(&data, &mut pos, 8)?.try_into().map_err(|_| bad("area"))?);
                ParameterValue::AreaSqMeters(sf * METERS_PER_FOOT * METERS_PER_FOOT)
            }
            6 => {
                let cf = f64::from_le_bytes(take(&data, &mut pos, 8)?.try_into().map_err(|_| bad("volume"))?);
                ParameterValue::VolumeCuMeters(cf * METERS_PER_FOOT * METERS_PER_FOOT * METERS_PER_FOOT)
            }
            7 => ParameterValue::YesNo(decode_bool_byte(take(&data, &mut pos, 1)?[0], "yesno")?),
            8 => {
                let id = u32::from_le_bytes(take(&data, &mut pos, 4)?.try_into().map_err(|_| bad("element_ref"))?);
                ParameterValue::ElementRef(id)
            }
            _ => return Err(bad("unknown ParameterValue tag")),
        };
        let entry = ParameterEntry { element_id, name, group, value, is_shared, shared_guid };
        entry.validate()?;
        entries.push(entry);
    }
    if pos != data.len() {
        return Err(bad("unexpected trailing bytes after ParameterSet entries"));
    }
    Ok(entries)
}

/// Encodes a clean-room `.rfa` `/PartAtom` XML stream compatible with `rvt-binary-forensics`.
pub fn encode_part_atom_xml(spec: &PartAtomSpec) -> Result<Vec<u8>, WriteError> {
    spec.validate()?;
    let title = xml_escape_attr(&spec.title);
    let category = xml_escape_attr(&spec.category);
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n");
    xml.push_str("<entry xmlns=\"http://www.w3.org/2005/Atom\" xmlns:A=\"urn:revcraft:partatom\">\r\n");
    xml.push_str(&format!("  <title>{title}</title>\r\n"));
    if let Some(ref updated) = spec.updated {
        xml.push_str(&format!("  <updated>{}</updated>\r\n", xml_escape_attr(updated)));
    }
    if let Some(ref pv) = spec.product_version {
        xml.push_str(&format!("  <A:product-version>{}</A:product-version>\r\n", xml_escape_attr(pv)));
    }
    if let Some(ref oc) = spec.omniclass {
        xml.push_str(&format!("  <category term=\"{}\"/>\r\n", xml_escape_attr(oc)));
    }
    xml.push_str(&format!("  <category term=\"{category}\">{category}</category>\r\n"));
    for ft in &spec.family_types {
        let ft_name = xml_escape_attr(&ft.name);
        xml.push_str("  <A:part>\r\n");
        xml.push_str(&format!("    <title>{ft_name}</title>\r\n"));
        for (pname, ptype, pval) in &ft.parameters {
            xml.push_str(&format!(
                "    <A:param displayName=\"{}\" type=\"{}\" value=\"{}\"/>\r\n",
                xml_escape_attr(pname),
                xml_escape_attr(ptype),
                xml_escape_attr(pval),
            ));
        }
        xml.push_str("  </A:part>\r\n");
    }
    if !spec.solids.is_empty() {
        xml.push_str("  <A:geometry>\r\n");
        for solid in &spec.solids {
            match solid {
                SolidPrimitive::Extrusion { id, width_m, depth_m, height_m } => {
                    xml.push_str(&format!(
                        "    <Extrusion id=\"{}\" width=\"{width_m:.6}\" depth=\"{depth_m:.6}\" height=\"{height_m:.6}\"/>\r\n",
                        xml_escape_attr(id),
                    ));
                }
                SolidPrimitive::Sweep { id, radius_m, length_m } => {
                    xml.push_str(&format!(
                        "    <Sweep id=\"{}\" radius=\"{radius_m:.6}\" length=\"{length_m:.6}\"/>\r\n",
                        xml_escape_attr(id),
                    ));
                }
                SolidPrimitive::Revolve { id, radius_m, height_m, angle_deg } => {
                    xml.push_str(&format!(
                        "    <Revolve id=\"{}\" radius=\"{radius_m:.6}\" height=\"{height_m:.6}\" angle=\"{angle_deg:.6}\"/>\r\n",
                        xml_escape_attr(id),
                    ));
                }
                SolidPrimitive::Blend { id, bottom_width_m, top_width_m, height_m } => {
                    xml.push_str(&format!(
                        "    <Blend id=\"{}\" bottomWidth=\"{bottom_width_m:.6}\" topWidth=\"{top_width_m:.6}\" height=\"{height_m:.6}\"/>\r\n",
                        xml_escape_attr(id),
                    ));
                }
            }
        }
        xml.push_str("  </A:geometry>\r\n");
    }
    xml.push_str("</entry>\r\n");
    Ok(xml.into_bytes())
}

fn inflate_single_gzip_strict(raw_gz: &[u8]) -> Result<Vec<u8>, WriteError> {
    if raw_gz.len() < 18 || raw_gz[0] != 0x1f || raw_gz[1] != 0x8b || raw_gz[2] != 0x08 {
        return Err(WriteError::InvalidField("gzip", "missing RFC 1952 gzip header".to_string()));
    }
    let mut decoder = GzDecoder::new(Cursor::new(raw_gz));
    let mut out = Vec::new();
    (&mut decoder)
        .take(MAX_DECODE_BYTES + 1)
        .read_to_end(&mut out)
        .map_err(|e| WriteError::InvalidField("gzip", format!("RFC 1952 gzip decode failed: {e}")))?;
    if (out.len() as u64) > MAX_DECODE_BYTES {
        return Err(WriteError::InvalidField("gzip", "inflated stream exceeds bounded limit".to_string()));
    }
    let consumed = decoder.into_inner().position() as usize;
    if consumed != raw_gz.len() {
        return Err(WriteError::InvalidField("gzip", "unexpected trailing bytes after gzip member".to_string()));
    }
    Ok(out)
}

pub(crate) fn inflate_gzip_bounded(stream: &[u8]) -> Result<Vec<u8>, WriteError> {
    if stream.len() < PAGE_PAYLOAD {
        return inflate_single_gzip_strict(stream);
    }
    // Fail closed on framing errors (truncated 16-byte page trailers or oversized paged streams).
    let unpaged = unpage_cfb_stream(stream)?;
    if let Ok(decoded) = inflate_single_gzip_strict(&unpaged) {
        return Ok(decoded);
    }
    inflate_single_gzip_strict(stream)
}

/// Inflates a Revit 2026 `/Global/*` stream prefixed with an 8-byte `u64` header before the GZIP member
/// (with fallback to legacy unprefixed GZIP@0 streams for backward compatibility).
pub(crate) fn inflate_global_gzip_bounded(stream: &[u8]) -> Result<Vec<u8>, WriteError> {
    let unpaged = if stream.len() < PAGE_PAYLOAD { stream.to_vec() } else { unpage_cfb_stream(stream)? };
    if unpaged.len() >= 26 && unpaged[8] == 0x1f && unpaged[9] == 0x8b && unpaged[10] == 0x08 {
        return inflate_single_gzip_strict(&unpaged[8..]);
    }
    if let Ok(decoded) = inflate_single_gzip_strict(&unpaged) {
        return Ok(decoded);
    }
    inflate_single_gzip_strict(stream)
}
