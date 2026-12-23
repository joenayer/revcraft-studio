//! Hardened Pure-Rust buildingSMART BCF 2.1 / 3.0 `.bcfzip` Import & Export.
//!
//! Enforces strict ZIP-bomb & XXE/Billion-Laughs hardening:
//! - Compressed archive cap: `16 MiB`
//! - Total decompressed cap: `32 MiB` (enforced via streaming `Read::take` before allocation)
//! - Entry count cap: `512`
//! - Per-entry compression ratio cap: `100:1`
//! - CRC-32 verification, path traversal rejection (`..`, leading `/`, `\`, NUL), duplicate entry rejection
//! - XML-entity hardening: rejects `<!DOCTYPE`, `<!ENTITY`, `<?xml-stylesheet`; unescapes only
//!   standard XML 1.0 predefined entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`) and bounded numeric refs.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use flate2::read::DeflateDecoder;
use serde::{Deserialize, Serialize};

use crate::phase4::{CoordinationIssue, CreateIssueInput, IssueKind, IssuePriority, IssueStatus, IssueViewpoint, MAX_TEXT_FIELD_LEN};
use crate::phase5::append_audit_chain;
use crate::{CentralHub, Role, WorkshareError};

pub const MAX_BCFZIP_COMPRESSED_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_BCFZIP_UNCOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_BCFZIP_ENTRIES: usize = 512;
pub const MAX_BCFZIP_COMPRESSION_RATIO: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BcfVersion {
    #[default]
    V2_1,
    V3_0,
}

impl BcfVersion {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V2_1 => "2.1",
            Self::V3_0 => "3.0",
        }
    }

    pub fn parse_str(raw: &str) -> Result<Self, WorkshareError> {
        match raw.trim() {
            "2.1" => Ok(Self::V2_1),
            "3.0" => Ok(Self::V3_0),
            other => Err(WorkshareError::InvalidInput(format!("unsupported BCF version `{other}` (expected `2.1` or `3.0`)"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BcfImportReport {
    pub imported_count: usize,
    pub skipped_duplicate_count: usize,
    pub issue_ids: Vec<String>,
}

// ============================================================================
// Pure-Rust IEEE 802.3 CRC-32 & Minimal Hardened ZIP Writer/Reader
// ============================================================================

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Writes a deterministic standard ZIP archive (Stored method 0 with valid IEEE CRC-32).
pub(crate) fn write_zip_stored(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, WorkshareError> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();
    if entries.len() > MAX_BCFZIP_ENTRIES {
        return Err(WorkshareError::InvalidInput(format!("BCF archive exceeds max entry count {MAX_BCFZIP_ENTRIES}")));
    }
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let offset = u32::try_from(out.len()).map_err(|_| WorkshareError::InvalidInput("BCF archive exceeds 4 GiB".to_string()))?;
        let size = u32::try_from(data.len()).map_err(|_| WorkshareError::InvalidInput("BCF entry exceeds 4 GiB".to_string()))?;
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| WorkshareError::InvalidInput("BCF entry name too long".to_string()))?;
        let crc = crc32_ieee(data);

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: Store
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central_dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // flags
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // method: Store
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&name_len.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }
    let cd_offset = u32::try_from(out.len()).map_err(|_| WorkshareError::InvalidInput("BCF archive too large".to_string()))?;
    let cd_size = u32::try_from(central_dir.len()).map_err(|_| WorkshareError::InvalidInput("BCF central dir too large".to_string()))?;
    let count = u16::try_from(entries.len()).map_err(|_| WorkshareError::InvalidInput("too many BCF entries".to_string()))?;
    out.extend_from_slice(&central_dir);

    // End of central directory (EOCD)
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk num
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    Ok(out)
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16, WorkshareError> {
    let slice = buf.get(off..off + 2).ok_or_else(|| WorkshareError::InvalidInput("truncated ZIP archive".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, WorkshareError> {
    let slice = buf.get(off..off + 4).ok_or_else(|| WorkshareError::InvalidInput("truncated ZIP archive".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn validate_zip_entry_name(name: &str) -> Result<(), WorkshareError> {
    if name.is_empty()
        || name.len() > 256
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.split('/').any(|seg| seg == "..")
    {
        return Err(WorkshareError::InvalidInput(format!("unsafe BCF ZIP entry path `{name}`")));
    }
    Ok(())
}

/// Reads and validates a `.bcfzip` archive with strict ZIP-bomb, path-traversal, and CRC-32 checks.
pub(crate) fn read_zip_hardened(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, WorkshareError> {
    if bytes.len() < 22 || bytes.len() > MAX_BCFZIP_COMPRESSED_BYTES {
        return Err(WorkshareError::InvalidInput(format!(
            "BCF archive size {} outside allowed range 22..={MAX_BCFZIP_COMPRESSED_BYTES}",
            bytes.len()
        )));
    }
    // Locate EOCD signature 0x06054b50 within last 64 KiB + 22 bytes.
    let search_start = bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (search_start..=bytes.len() - 22).rev() {
        if read_u32_le(bytes, i)? == 0x0605_4b50 {
            let comment_len = usize::from(read_u16_le(bytes, i + 20)?);
            if i + 22 + comment_len == bytes.len() {
                eocd_pos = Some(i);
                break;
            }
        }
    }
    let eocd = eocd_pos.ok_or_else(|| WorkshareError::InvalidInput("invalid BCF ZIP: missing EOCD".to_string()))?;
    let entry_count = usize::from(read_u16_le(bytes, eocd + 10)?);
    if entry_count == 0 || entry_count > MAX_BCFZIP_ENTRIES {
        return Err(WorkshareError::InvalidInput(format!(
            "BCF archive entry count {entry_count} outside allowed range 1..={MAX_BCFZIP_ENTRIES}"
        )));
    }
    let cd_size = read_u32_le(bytes, eocd + 12)? as usize;
    let cd_offset = read_u32_le(bytes, eocd + 16)? as usize;
    if cd_offset.checked_add(cd_size).is_none_or(|end| end > eocd) {
        return Err(WorkshareError::InvalidInput("invalid BCF ZIP central directory bounds".to_string()));
    }

    let cd_end =
        cd_offset.checked_add(cd_size).ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP central directory overflow".to_string()))?;
    let mut files = BTreeMap::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    let mut total_uncompressed: usize = 0;
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        let header_end =
            pos.checked_add(46).ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP central directory offset overflow".to_string()))?;
        if header_end > cd_end || read_u32_le(bytes, pos)? != 0x0201_4b50 {
            return Err(WorkshareError::InvalidInput("invalid BCF ZIP central directory header".to_string()));
        }
        let method = read_u16_le(bytes, pos + 10)?;
        let expected_crc = read_u32_le(bytes, pos + 16)?;
        let comp_size = read_u32_le(bytes, pos + 20)? as usize;
        let declared_uncomp = read_u32_le(bytes, pos + 24)? as usize;
        let name_len = usize::from(read_u16_le(bytes, pos + 28)?);
        let extra_len = usize::from(read_u16_le(bytes, pos + 30)?);
        let comment_len = usize::from(read_u16_le(bytes, pos + 32)?);
        let local_offset = read_u32_le(bytes, pos + 42)? as usize;
        let name_end = header_end
            .checked_add(name_len)
            .ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP entry name length overflow".to_string()))?;
        let name_slice =
            bytes.get(header_end..name_end).ok_or_else(|| WorkshareError::InvalidInput("truncated BCF ZIP entry name".to_string()))?;
        let name = std::str::from_utf8(name_slice)
            .map_err(|_| WorkshareError::InvalidInput("BCF ZIP entry name is not valid UTF-8".to_string()))?
            .to_string();
        pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP central directory cursor overflow".to_string()))?;

        validate_zip_entry_name(&name)?;
        if !seen_names.insert(name.clone()) {
            return Err(WorkshareError::InvalidInput(format!("duplicate BCF ZIP entry `{name}`")));
        }
        if name.ends_with('/') {
            continue;
        }
        if declared_uncomp > MAX_BCFZIP_UNCOMPRESSED_BYTES {
            return Err(WorkshareError::InvalidInput("BCF ZIP entry exceeds uncompressed size cap".to_string()));
        }
        if (comp_size == 0 && declared_uncomp > 0)
            || (comp_size > 0 && declared_uncomp > comp_size.saturating_mul(MAX_BCFZIP_COMPRESSION_RATIO))
        {
            return Err(WorkshareError::InvalidInput(format!(
                "BCF ZIP entry `{name}` exceeds max compression ratio {MAX_BCFZIP_COMPRESSION_RATIO}:1"
            )));
        }

        // Parse local file header and verify filename consistency
        let local_hdr_end =
            local_offset.checked_add(30).ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP local header overflow".to_string()))?;
        if local_hdr_end > cd_offset || read_u32_le(bytes, local_offset)? != 0x0403_4b50 {
            return Err(WorkshareError::InvalidInput("invalid BCF ZIP local file header".to_string()));
        }
        let local_name_len = usize::from(read_u16_le(bytes, local_offset + 26)?);
        let local_extra_len = usize::from(read_u16_le(bytes, local_offset + 28)?);
        let local_name_end = local_hdr_end
            .checked_add(local_name_len)
            .ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP local name overflow".to_string()))?;
        let local_name_slice = bytes
            .get(local_hdr_end..local_name_end)
            .ok_or_else(|| WorkshareError::InvalidInput("truncated BCF ZIP local entry name".to_string()))?;
        if local_name_slice != name.as_bytes() {
            return Err(WorkshareError::InvalidInput(format!("BCF ZIP local file header name mismatch for `{name}`")));
        }
        let data_start = local_name_end
            .checked_add(local_extra_len)
            .ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP data start overflow".to_string()))?;
        let data_end =
            data_start.checked_add(comp_size).ok_or_else(|| WorkshareError::InvalidInput("BCF ZIP entry overflow".to_string()))?;
        let comp_slice =
            bytes.get(data_start..data_end).ok_or_else(|| WorkshareError::InvalidInput("truncated BCF ZIP entry data".to_string()))?;

        let remaining_budget = MAX_BCFZIP_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let data = match method {
            0 => {
                if comp_slice.len() > remaining_budget {
                    return Err(WorkshareError::InvalidInput("BCF ZIP exceeds total uncompressed limit".to_string()));
                }
                comp_slice.to_vec()
            }
            8 => {
                let mut decoder = DeflateDecoder::new(comp_slice).take((remaining_budget as u64).saturating_add(1));
                let mut buf = Vec::new();
                decoder.read_to_end(&mut buf).map_err(|e| WorkshareError::InvalidInput(format!("BCF ZIP deflate decode failed: {e}")))?;
                if buf.len() > remaining_budget {
                    return Err(WorkshareError::InvalidInput(
                        "BCF ZIP decompressed payload exceeds total uncompressed limit (ZIP bomb rejected)".to_string(),
                    ));
                }
                if (comp_size == 0 && !buf.is_empty())
                    || (comp_size > 0 && buf.len() > comp_size.saturating_mul(MAX_BCFZIP_COMPRESSION_RATIO))
                {
                    return Err(WorkshareError::InvalidInput(format!(
                        "BCF ZIP entry `{name}` actual ratio exceeds {MAX_BCFZIP_COMPRESSION_RATIO}:1 (ZIP bomb rejected)"
                    )));
                }
                buf
            }
            other => {
                return Err(WorkshareError::InvalidInput(format!("unsupported BCF ZIP compression method {other}")));
            }
        };
        if crc32_ieee(&data) != expected_crc {
            return Err(WorkshareError::InvalidInput(format!("BCF ZIP CRC-32 mismatch on `{name}`")));
        }
        total_uncompressed = total_uncompressed.saturating_add(data.len());
        files.insert(name, data);
    }
    Ok(files)
}

// ============================================================================
// Hardened XML 1.0 Escaping / Parsing (Zero XXE / Zero Entity Expansion)
// ============================================================================

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn reject_unsafe_xml(xml: &str) -> Result<(), WorkshareError> {
    let upper = xml.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") || upper.contains("<?XML-STYLESHEET") {
        return Err(WorkshareError::InvalidInput("BCF XML contains disallowed DOCTYPE/ENTITY/stylesheet declaration".to_string()));
    }
    Ok(())
}

fn unescape_xml_strict(raw: &str) -> Result<String, WorkshareError> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            return Err(WorkshareError::InvalidInput("malformed XML entity reference".to_string()));
        };
        let ent = &after[..semi];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            num if num.starts_with('#') => {
                let code = if let Some(hex) = num.strip_prefix("#x").or_else(|| num.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).map_err(|_| WorkshareError::InvalidInput("invalid XML hex char ref".to_string()))?
                } else {
                    num[1..].parse::<u32>().map_err(|_| WorkshareError::InvalidInput("invalid XML decimal char ref".to_string()))?
                };
                let ch = char::from_u32(code).ok_or_else(|| WorkshareError::InvalidInput("invalid XML Unicode scalar".to_string()))?;
                out.push(ch);
            }
            _ => {
                return Err(WorkshareError::InvalidInput(format!("disallowed custom XML entity `&{ent};`")));
            }
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn extract_xml_tag(xml: &str, tag: &str) -> Result<Option<String>, WorkshareError> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let Some(start) = xml.find(&open) else {
        return Ok(None);
    };
    let body_start = start + open.len();
    let Some(rel_end) = xml[body_start..].find(&close) else {
        return Err(WorkshareError::InvalidInput(format!("unclosed XML tag <{tag}>")));
    };
    let raw = &xml[body_start..body_start + rel_end];
    Ok(Some(unescape_xml_strict(raw)?))
}

fn extract_xml_attr(xml: &str, tag: &str, attr: &str) -> Result<Option<String>, WorkshareError> {
    let prefix = format!("<{tag} ");
    let Some(start) = xml.find(&prefix) else {
        return Ok(None);
    };
    let Some(gt) = xml[start..].find('>') else {
        return Ok(None);
    };
    let header = &xml[start..start + gt];
    for quote in ['"', '\''] {
        let pat = format!("{attr}={quote}");
        if let Some(a_start) = header.find(&pat) {
            let val_start = a_start + pat.len();
            if let Some(val_end) = header[val_start..].find(quote) {
                return Ok(Some(unescape_xml_strict(&header[val_start..val_start + val_end])?));
            }
        }
    }
    Ok(None)
}

fn extract_xyz(xml: &str, block_tag: &str) -> Result<Option<[f64; 3]>, WorkshareError> {
    let open = format!("<{block_tag}>");
    let close = format!("</{block_tag}>");
    let Some(start) = xml.find(&open) else {
        return Ok(None);
    };
    let body_start = start + open.len();
    let Some(rel_end) = xml[body_start..].find(&close) else {
        return Err(WorkshareError::InvalidInput(format!("unclosed XML block <{block_tag}>")));
    };
    let block = &xml[body_start..body_start + rel_end];
    let parse_f = |t: &str| -> Result<f64, WorkshareError> {
        let s = extract_xml_tag(block, t)?.ok_or_else(|| WorkshareError::InvalidInput(format!("missing <{t}> inside <{block_tag}>")))?;
        let v: f64 = s.trim().parse().map_err(|_| WorkshareError::InvalidInput(format!("invalid float in <{t}>")))?;
        if !v.is_finite() {
            return Err(WorkshareError::InvalidInput(format!("non-finite float in <{t}>")));
        }
        Ok(v)
    };
    Ok(Some([parse_f("X")?, parse_f("Y")?, parse_f("Z")?]))
}

fn issue_kind_to_bcf(t: IssueKind) -> &'static str {
    match t {
        IssueKind::Clash => "Clash",
        IssueKind::Design => "Design",
        IssueKind::Constructability => "Constructability",
        IssueKind::Rfi => "RFI",
        IssueKind::Safety => "Safety",
    }
}

fn bcf_to_issue_kind(s: &str) -> IssueKind {
    match s.trim().to_ascii_lowercase().as_str() {
        "clash" => IssueKind::Clash,
        "constructability" => IssueKind::Constructability,
        "rfi" => IssueKind::Rfi,
        "safety" => IssueKind::Safety,
        _ => IssueKind::Design,
    }
}

fn priority_to_bcf(p: IssuePriority) -> &'static str {
    match p {
        IssuePriority::Low => "Low",
        IssuePriority::Medium => "Normal",
        IssuePriority::High => "High",
        IssuePriority::Critical => "Critical",
    }
}

fn bcf_to_priority(s: &str) -> IssuePriority {
    match s.trim().to_ascii_lowercase().as_str() {
        "low" => IssuePriority::Low,
        "high" => IssuePriority::High,
        "critical" => IssuePriority::Critical,
        _ => IssuePriority::Medium,
    }
}

fn status_to_bcf(s: IssueStatus) -> &'static str {
    match s {
        IssueStatus::Open => "Open",
        IssueStatus::InProgress => "InProgress",
        IssueStatus::Resolved => "Resolved",
        IssueStatus::Closed => "Closed",
    }
}

fn render_markup_xml(issue: &CoordinationIssue, version: BcfVersion) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<Markup>\n");
    if version == BcfVersion::V3_0 {
        xml.push_str("  <Header/>\n");
    }
    xml.push_str(&format!(
        "  <Topic Guid=\"{}\" TopicType=\"{}\" TopicStatus=\"{}\">\n",
        escape_xml(&issue.id),
        issue_kind_to_bcf(issue.kind),
        status_to_bcf(issue.status)
    ));
    xml.push_str(&format!("    <Title>{}</Title>\n", escape_xml(&issue.title)));
    xml.push_str(&format!("    <Priority>{}</Priority>\n", priority_to_bcf(issue.priority)));
    xml.push_str(&format!("    <CreationAuthor>{}</CreationAuthor>\n", escape_xml(&issue.created_by)));
    if let Some(assignee) = issue.assignee.as_deref() {
        xml.push_str(&format!("    <AssignedTo>{}</AssignedTo>\n", escape_xml(assignee)));
    }
    if let Some(due) = issue.due_date.as_deref() {
        xml.push_str(&format!("    <DueDate>{}</DueDate>\n", escape_xml(due)));
    }
    xml.push_str(&format!("    <Description>{}</Description>\n", escape_xml(&issue.description)));
    match version {
        BcfVersion::V2_1 => {
            xml.push_str("  </Topic>\n");
            for c in &issue.comments {
                xml.push_str(&format!("  <Comment Guid=\"{}\">\n", escape_xml(&c.id)));
                xml.push_str(&format!("    <Author>{}</Author>\n", escape_xml(&c.author)));
                xml.push_str(&format!("    <Comment>{}</Comment>\n", escape_xml(&c.body)));
                xml.push_str("  </Comment>\n");
            }
        }
        BcfVersion::V3_0 => {
            if !issue.comments.is_empty() {
                xml.push_str("    <Comments>\n");
                for c in &issue.comments {
                    xml.push_str(&format!("      <Comment Guid=\"{}\">\n", escape_xml(&c.id)));
                    xml.push_str(&format!("        <Author>{}</Author>\n", escape_xml(&c.author)));
                    xml.push_str(&format!("        <Comment>{}</Comment>\n", escape_xml(&c.body)));
                    xml.push_str("      </Comment>\n");
                }
                xml.push_str("    </Comments>\n");
            }
            xml.push_str("  </Topic>\n");
        }
    }
    xml.push_str("</Markup>\n");
    xml
}

fn render_viewpoint_xml(vp: &IssueViewpoint) -> String {
    let dir = [
        vp.camera_target_m[0] - vp.camera_position_m[0],
        vp.camera_target_m[1] - vp.camera_position_m[1],
        vp.camera_target_m[2] - vp.camera_position_m[2],
    ];
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <VisualizationInfo>\n\
         \x20 <PerspectiveCamera>\n\
         \x20   <CameraViewPoint><X>{:.6}</X><Y>{:.6}</Y><Z>{:.6}</Z></CameraViewPoint>\n\
         \x20   <CameraDirection><X>{:.6}</X><Y>{:.6}</Y><Z>{:.6}</Z></CameraDirection>\n\
         \x20   <CameraUpVector><X>{:.6}</X><Y>{:.6}</Y><Z>{:.6}</Z></CameraUpVector>\n\
         \x20   <FieldOfView>60.0</FieldOfView>\n\
         \x20 </PerspectiveCamera>\n",
        vp.camera_position_m[0],
        vp.camera_position_m[1],
        vp.camera_position_m[2],
        dir[0],
        dir[1],
        dir[2],
        vp.camera_up[0],
        vp.camera_up[1],
        vp.camera_up[2],
    );
    if let (Some(min), Some(max)) = (vp.section_box_min_m, vp.section_box_max_m) {
        let mid = [0.5 * (min[0] + max[0]), 0.5 * (min[1] + max[1]), 0.5 * (min[2] + max[2])];
        let planes = [
            ([min[0], mid[1], mid[2]], [-1.0_f64, 0.0, 0.0]),
            ([max[0], mid[1], mid[2]], [1.0_f64, 0.0, 0.0]),
            ([mid[0], min[1], mid[2]], [0.0_f64, -1.0, 0.0]),
            ([mid[0], max[1], mid[2]], [0.0_f64, 1.0, 0.0]),
            ([mid[0], mid[1], min[2]], [0.0_f64, 0.0, -1.0]),
            ([mid[0], mid[1], max[2]], [0.0_f64, 0.0, 1.0]),
        ];
        xml.push_str("  <ClippingPlanes>\n");
        for (loc, norm) in planes {
            xml.push_str(&format!(
                "    <ClippingPlane>\n\
                 \x20     <Location><X>{:.6}</X><Y>{:.6}</Y><Z>{:.6}</Z></Location>\n\
                 \x20     <Direction><X>{:.6}</X><Y>{:.6}</Y><Z>{:.6}</Z></Direction>\n\
                 \x20   </ClippingPlane>\n",
                loc[0], loc[1], loc[2], norm[0], norm[1], norm[2]
            ));
        }
        xml.push_str("  </ClippingPlanes>\n");
    }
    xml.push_str("</VisualizationInfo>\n");
    xml
}

type SectionBoxBounds = Option<([f64; 3], [f64; 3])>;

fn extract_clipping_section_box(xml: &str) -> Result<SectionBoxBounds, WorkshareError> {
    const OPEN: &str = "<ClippingPlanes>";
    const CLOSE: &str = "</ClippingPlanes>";
    let Some(start) = xml.find(OPEN) else {
        return Ok(None);
    };
    let body_start = start + OPEN.len();
    let Some(rel_end) = xml[body_start..].find(CLOSE) else {
        return Err(WorkshareError::InvalidInput("unclosed XML block <ClippingPlanes>".to_string()));
    };
    let mut rest = &xml[body_start..body_start + rel_end];
    let mut mins: [Option<f64>; 3] = [None, None, None];
    let mut maxs: [Option<f64>; 3] = [None, None, None];
    let mut plane_count = 0usize;
    while let Some(p_start) = rest.find("<ClippingPlane") {
        let after_tag = &rest[p_start + "<ClippingPlane".len()..];
        let next_ch = after_tag.chars().next();
        if !matches!(next_ch, Some('>') | Some(' ') | Some('\t') | Some('\r') | Some('\n')) {
            rest = after_tag;
            continue;
        }
        let Some(gt_rel) = after_tag.find('>') else {
            return Err(WorkshareError::InvalidInput("unclosed XML tag <ClippingPlane".to_string()));
        };
        plane_count += 1;
        if plane_count > 64 {
            return Err(WorkshareError::InvalidInput("too many <ClippingPlane> elements in viewpoint.bcfv".to_string()));
        }
        let inner_start = p_start + "<ClippingPlane".len() + gt_rel + 1;
        let Some(p_end) = rest[inner_start..].find("</ClippingPlane>") else {
            return Err(WorkshareError::InvalidInput("unclosed XML block <ClippingPlane>".to_string()));
        };
        let plane_xml = &rest[inner_start..inner_start + p_end];
        let loc = extract_xyz(plane_xml, "Location")?
            .ok_or_else(|| WorkshareError::InvalidInput("missing <Location> inside <ClippingPlane>".to_string()))?;
        let dir = extract_xyz(plane_xml, "Direction")?
            .ok_or_else(|| WorkshareError::InvalidInput("missing <Direction> inside <ClippingPlane>".to_string()))?;
        let abs = [dir[0].abs(), dir[1].abs(), dir[2].abs()];
        let eps = 1e-6;
        let set_bound = |slot: &mut Option<f64>, val: f64, label: &str| -> Result<(), WorkshareError> {
            if slot.is_some() {
                return Err(WorkshareError::InvalidInput(format!("duplicate axis-aligned <ClippingPlane> for {label}")));
            }
            *slot = Some(val);
            Ok(())
        };
        if abs[0] > 0.9 && abs[1] < eps && abs[2] < eps {
            if dir[0] < 0.0 {
                set_bound(&mut mins[0], loc[0], "-X")?;
            } else {
                set_bound(&mut maxs[0], loc[0], "+X")?;
            }
        } else if abs[1] > 0.9 && abs[0] < eps && abs[2] < eps {
            if dir[1] < 0.0 {
                set_bound(&mut mins[1], loc[1], "-Y")?;
            } else {
                set_bound(&mut maxs[1], loc[1], "+Y")?;
            }
        } else if abs[2] > 0.9 && abs[0] < eps && abs[1] < eps {
            if dir[2] < 0.0 {
                set_bound(&mut mins[2], loc[2], "-Z")?;
            } else {
                set_bound(&mut maxs[2], loc[2], "+Z")?;
            }
        }
        rest = &rest[inner_start + p_end + "</ClippingPlane>".len()..];
    }
    if let ([Some(x0), Some(y0), Some(z0)], [Some(x1), Some(y1), Some(z1)]) = (mins, maxs) {
        Ok(Some(([x0, y0, z0], [x1, y1, z1])))
    } else {
        Ok(None)
    }
}

impl CentralHub {
    /// Exports project coordination issues as a buildingSMART BCF 2.1 `.bcfzip` archive.
    /// Requires `Role::can_read_live`.
    pub fn export_bcfzip(&self, project_id: &str, actor: &str, status_filter: Option<IssueStatus>) -> Result<Vec<u8>, WorkshareError> {
        self.export_bcfzip_with_version(project_id, actor, status_filter, BcfVersion::V2_1)
    }

    /// Exports project coordination issues as a buildingSMART BCF 2.1 or 3.0 `.bcfzip` archive.
    /// Requires `Role::can_read_live`.
    pub fn export_bcfzip_with_version(
        &self,
        project_id: &str,
        actor: &str,
        status_filter: Option<IssueStatus>,
        version: BcfVersion,
    ) -> Result<Vec<u8>, WorkshareError> {
        let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
        proj.require_role(actor, Role::can_read_live, "export BCF archive")?;

        let mut entries = Vec::new();
        entries.push((
            "bcf.version".to_string(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Version VersionId=\"{}\"/>\n", version.as_str()).into_bytes(),
        ));
        for issue in proj.issues.values().filter(|i| status_filter.is_none_or(|st| i.status == st)) {
            let folder = issue.id.replace(['/', '\\'], "_");
            entries.push((format!("{folder}/markup.bcf"), render_markup_xml(issue, version).into_bytes()));
            if let Some(vp) = &issue.viewpoint {
                entries.push((format!("{folder}/viewpoint.bcfv"), render_viewpoint_xml(vp).into_bytes()));
            }
        }
        write_zip_stored(&entries)
    }

    /// Imports issues from a hardened BCF 2.1 / 3.0 `.bcfzip` archive into `project_id`, skipping
    /// duplicates by matching existing title+description. Requires `Role::can_read_live` (same as `create_issue`).
    pub fn import_bcfzip(
        &mut self,
        project_id: &str,
        actor: &str,
        bcfzip_bytes: &[u8],
        now_s: u64,
    ) -> Result<BcfImportReport, WorkshareError> {
        {
            let proj = self.projects.get(project_id).ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?;
            proj.require_role(actor, Role::can_read_live, "import BCF archive")?;
        }
        let files = read_zip_hardened(bcfzip_bytes)?;
        if let Some(ver_bytes) = files.get("bcf.version") {
            let ver_xml =
                std::str::from_utf8(ver_bytes).map_err(|_| WorkshareError::InvalidInput("bcf.version is not valid UTF-8".to_string()))?;
            reject_unsafe_xml(ver_xml)?;
            if let Some(ver_id) = extract_xml_attr(ver_xml, "Version", "VersionId")? {
                let _ = BcfVersion::parse_str(&ver_id)?;
            }
        }

        // Group topics by top-level directory containing markup.bcf
        let mut topics: BTreeMap<String, (&[u8], Option<&[u8]>)> = BTreeMap::new();
        for (name, data) in &files {
            if let Some((dir, file)) = name.split_once('/') {
                if file == "markup.bcf" {
                    topics.entry(dir.to_string()).or_insert((data.as_slice(), None)).0 = data.as_slice();
                } else if file == "viewpoint.bcfv" {
                    topics.entry(dir.to_string()).or_insert((&[], None)).1 = Some(data.as_slice());
                }
            }
        }
        if topics.is_empty() {
            return Err(WorkshareError::InvalidInput("BCF archive contains no markup.bcf topics".to_string()));
        }

        let mut existing_keys: BTreeSet<(String, String)> = self
            .projects
            .get(project_id)
            .ok_or_else(|| WorkshareError::ProjectNotFound(project_id.to_string()))?
            .issues
            .values()
            .map(|i| (i.title.to_ascii_lowercase(), i.description.clone()))
            .collect();

        // Pass 1: parse, validate, and deduplicate all topics before mutating project state.
        let mut pending_inputs: Vec<CreateIssueInput> = Vec::new();
        let mut skipped = 0usize;
        for (markup_bytes, vp_bytes) in topics.values() {
            if markup_bytes.is_empty() {
                continue;
            }
            let markup_xml =
                std::str::from_utf8(markup_bytes).map_err(|_| WorkshareError::InvalidInput("markup.bcf is not valid UTF-8".to_string()))?;
            reject_unsafe_xml(markup_xml)?;

            let title = extract_xml_tag(markup_xml, "Title")?
                .ok_or_else(|| WorkshareError::InvalidInput("markup.bcf missing <Title>".to_string()))?;
            let description = extract_xml_tag(markup_xml, "Description")?.unwrap_or_default();
            let desc_clamped = clamp_utf8_bytes(&description, MAX_TEXT_FIELD_LEN);
            let topic_type = extract_xml_attr(markup_xml, "Topic", "TopicType")?.unwrap_or_default();
            let priority = extract_xml_tag(markup_xml, "Priority")?.unwrap_or_default();
            let due_date = extract_xml_tag(markup_xml, "DueDate")?.filter(|d| d.len() == 10);

            let key = (title.trim().to_ascii_lowercase(), desc_clamped.trim().to_string());
            if !existing_keys.insert(key) {
                skipped += 1;
                continue;
            }

            let viewpoint = if let Some(vb) = vp_bytes {
                let vp_xml =
                    std::str::from_utf8(vb).map_err(|_| WorkshareError::InvalidInput("viewpoint.bcfv is not valid UTF-8".to_string()))?;
                reject_unsafe_xml(vp_xml)?;
                if let (Some(pos), Some(dir), Some(up)) = (
                    extract_xyz(vp_xml, "CameraViewPoint")?,
                    extract_xyz(vp_xml, "CameraDirection")?,
                    extract_xyz(vp_xml, "CameraUpVector")?,
                ) {
                    let (section_box_min_m, section_box_max_m) = match extract_clipping_section_box(vp_xml)? {
                        Some((min, max)) => (Some(min), Some(max)),
                        None => (None, None),
                    };
                    let vp = IssueViewpoint {
                        camera_position_m: pos,
                        camera_target_m: [pos[0] + dir[0], pos[1] + dir[1], pos[2] + dir[2]],
                        camera_up: up,
                        section_box_min_m,
                        section_box_max_m,
                    };
                    vp.validate()?;
                    Some(vp)
                } else {
                    None
                }
            } else {
                None
            };

            pending_inputs.push(CreateIssueInput {
                title,
                description: desc_clamped,
                kind: bcf_to_issue_kind(&topic_type),
                priority: bcf_to_priority(&priority),
                assignee: None,
                due_date,
                element_ids: Vec::new(),
                viewpoint,
            });
        }

        // Pass 2: commit validated issues and audit chain entry.
        let mut imported_ids = Vec::with_capacity(pending_inputs.len());
        for input in pending_inputs {
            let created = self.create_issue(project_id, actor, input, now_s)?;
            imported_ids.push(created.id);
        }

        if let Some(proj) = self.projects.get_mut(project_id) {
            append_audit_chain(proj, actor, "bcf_imported", format!("imported={} skipped={skipped}", imported_ids.len()), now_s);
        }
        self.persist()?;

        Ok(BcfImportReport { imported_count: imported_ids.len(), skipped_duplicate_count: skipped, issue_ids: imported_ids })
    }
}

fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    s[..end].to_string()
}
