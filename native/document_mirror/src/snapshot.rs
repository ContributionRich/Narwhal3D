//! The patched rhino3dm host's read-only document snapshot, ABI v1.
//!
//! OURS (rhino3dm_patches/document_snapshot.patch): the host exports
//! `narwhal_rhino3dm_document_snapshot_v1`, which serializes the live document's properties
//! (revision history as it is), settings, document user strings and RDK document XML with
//! CONST writers only -- never `ONX_Model::Write`, whose save path mutates a never-saved
//! document. This module admits the bytes it hands back: exact framing, the canonical
//! section order, every required section exactly once, nothing unknown, nothing trailing.
//! A malformed or incomplete snapshot is refused by name; nothing falls back to Encode.
//!
//! Layout (little-endian): "NWDSNAP1" | u32 version | u32 sizeof(wchar_t) | u32 archive
//! version | u32 section count | sections: u32 tag | u64 size | bytes.

pub const MAGIC: &[u8; 8] = b"NWDSNAP1";
pub const VERSION: u32 = 1;
/// The 3dm archive version the host writes and the mirror reads (openNURBS 8).
pub const ARCHIVE_VERSION: u32 = 80;
pub const TAG_PROPERTIES: u32 = 1;
pub const TAG_SETTINGS: u32 = 2;
pub const TAG_DOCUMENT_STRINGS: u32 = 3;
pub const TAG_RDK_XML: u32 = 4;
const HEADER: usize = 8 + 4 * 4;
const SECTION_HEADER: usize = 4 + 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub tag: u32,
    pub offset: u64,
    pub len: u64,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn name(tag: u32) -> &'static str {
    match tag {
        TAG_PROPERTIES => "properties",
        TAG_SETTINGS => "settings",
        TAG_DOCUMENT_STRINGS => "document strings",
        TAG_RDK_XML => "RDK document XML",
        _ => "unknown",
    }
}

/// Index a snapshot for a host whose `wchar_t` is `wchar_size` bytes.
pub fn index(bytes: &[u8], wchar_size: u32) -> Result<Vec<Section>, String> {
    if bytes.len() < HEADER || &bytes[..8] != MAGIC {
        return Err("host snapshot refused: not an NWDSNAP1 snapshot".into());
    }
    let version = u32_at(bytes, 8);
    if version != VERSION {
        return Err(format!(
            "host snapshot refused: unsupported snapshot version {version}"
        ));
    }
    let host_wchar = u32_at(bytes, 12);
    if host_wchar != wchar_size {
        return Err(format!(
            "host snapshot refused: host wchar_t is {host_wchar} bytes, ours {wchar_size}"
        ));
    }
    let archive = u32_at(bytes, 16);
    if archive != ARCHIVE_VERSION {
        return Err(format!(
            "host snapshot refused: archive version {archive}, expected {ARCHIVE_VERSION}"
        ));
    }
    let count = u32_at(bytes, 20) as usize;
    let mut sections = Vec::with_capacity(count.min(64));
    let mut at = HEADER;
    for _ in 0..count {
        if bytes.len() - at < SECTION_HEADER {
            return Err("host snapshot refused: truncated section header".into());
        }
        let tag = u32_at(bytes, at);
        let len = u64_at(bytes, at + 4);
        at += SECTION_HEADER;
        if !(TAG_PROPERTIES..=TAG_RDK_XML).contains(&tag) {
            return Err(format!("host snapshot refused: unknown section tag {tag}"));
        }
        if len > (bytes.len() - at) as u64 {
            return Err(format!(
                "host snapshot refused: truncated {} section",
                name(tag)
            ));
        }
        // Canonical order: properties, settings, document strings (0..n), RDK XML (0..1).
        let previous = sections.last().map(|s: &Section| s.tag).unwrap_or(0);
        let in_order = match tag {
            TAG_PROPERTIES => previous == 0,
            TAG_SETTINGS => previous == TAG_PROPERTIES,
            TAG_DOCUMENT_STRINGS => previous == TAG_SETTINGS || previous == TAG_DOCUMENT_STRINGS,
            _ => previous == TAG_SETTINGS || previous == TAG_DOCUMENT_STRINGS,
        };
        if !in_order {
            return Err(format!(
                "host snapshot refused: {} section out of order",
                name(tag)
            ));
        }
        if tag == TAG_RDK_XML && len % u64::from(wchar_size) != 0 {
            return Err("host snapshot refused: RDK document XML is not whole characters".into());
        }
        sections.push(Section {
            tag,
            offset: at as u64,
            len,
        });
        at += len as usize;
    }
    if at != bytes.len() {
        return Err("host snapshot refused: trailing bytes after the last section".into());
    }
    for required in [TAG_PROPERTIES, TAG_SETTINGS] {
        if !sections.iter().any(|s| s.tag == required) {
            return Err(format!(
                "host snapshot refused: no {} section",
                name(required)
            ));
        }
    }
    Ok(sections)
}

/// The C ABI payload: (tag u32, offset u64, len u64) per section, little-endian.
pub fn encode(sections: &[Section]) -> Vec<u8> {
    let mut out = Vec::with_capacity(sections.len() * 20);
    for s in sections {
        out.extend_from_slice(&s.tag.to_le_bytes());
        out.extend_from_slice(&s.offset.to_le_bytes());
        out.extend_from_slice(&s.len.to_le_bytes());
    }
    out
}
