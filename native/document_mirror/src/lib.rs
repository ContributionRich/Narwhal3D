//! Stage-1 native document mirror POLICY (Rust half).
//!
//! The C++ half (`mirror.cpp`) owns the openNURBS model and extracts the same canonical
//! record stream (`NWMRC01`) from the live rhino3dm document and from the mirror. This
//! crate owns everything that is not openNURBS:
//!
//! * strict parsing/validation of the record stream,
//! * per-field and per-record SHA-256 semantic digests,
//! * the live-vs-mirror compare and its human-readable mismatch report,
//! * the publication plan (which ids to remove, update in place, or append) derived
//!   from the ordered id lists plus the ids a publication says it changed.
//!
//! Ownership rule (owner-approved plan, stage 1): rhino3dm stays the authority. A
//! mismatch is never repaired in place; the caller drops the mirror and rebuilds it.
//! Nothing here reads, approximates or reconstructs geometry: the geometry field is an
//! opaque canonical openNURBS archive, compared byte-exactly through its digest.

use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub const MAGIC: &[u8; 8] = b"NWMRC01\0";
pub const KIND_LAYER: u8 = 1;
pub const KIND_OBJECT: u8 = 2;
/// Exactly one, first: document settings, properties and document user strings.
pub const KIND_DOCUMENT: u8 = 3;
pub const KIND_DIMSTYLE: u8 = 4;
/// One per `ONX_Model_UserData` entry (e.g. RDK document data); id = plug-in UUID.
pub const KIND_PLUGIN: u8 = 5;
/// One per component of the other model-component tables (groups, materials, line
/// patterns, text styles, hatch patterns, block definitions, images, texture mappings,
/// history records, section styles), keyed by UUID. Render content and embedded files are
/// derived from the RDK document user data and are not carried yet.
pub const KIND_COMPONENT: u8 = 6;

pub const TAG_ID: u8 = 1;
pub const TAG_NAME: u8 = 2;
pub const TAG_INDEX: u8 = 3;
pub const TAG_LAYER_ID: u8 = 4;
pub const TAG_USER_STRINGS: u8 = 5;
pub const TAG_GEOMETRY_CLASS: u8 = 6;
pub const TAG_GEOMETRY: u8 = 7;
pub const TAG_ATTRIBUTES: u8 = 8;
pub const TAG_PARENT: u8 = 9;
pub const TAG_LAYER_ARCHIVE: u8 = 10;
pub const TAG_SETTINGS: u8 = 11;
pub const TAG_PROPERTIES: u8 = 12;
pub const TAG_PLUGIN_DATA: u8 = 13;
pub const TAG_TABLE: u8 = 14;
/// The RDK document XML text (render settings `ON_3dmSettings::Write` omits).
pub const TAG_RDK_XML: u8 = 15;

/// Field order is fixed per kind. Semantic fields come before the archives so a
/// report names the most specific field that differs.
pub const LAYER_TAGS: [u8; 6] = [
    TAG_ID,
    TAG_NAME,
    TAG_INDEX,
    TAG_PARENT,
    TAG_USER_STRINGS,
    TAG_LAYER_ARCHIVE,
];
pub const DOCUMENT_TAGS: [u8; 4] = [TAG_SETTINGS, TAG_PROPERTIES, TAG_USER_STRINGS, TAG_RDK_XML];
pub const DIMSTYLE_TAGS: [u8; 4] = [TAG_ID, TAG_NAME, TAG_INDEX, TAG_LAYER_ARCHIVE];
pub const PLUGIN_TAGS: [u8; 2] = [TAG_ID, TAG_PLUGIN_DATA];
pub const COMPONENT_TAGS: [u8; 5] = [TAG_ID, TAG_TABLE, TAG_NAME, TAG_INDEX, TAG_LAYER_ARCHIVE];
pub const OBJECT_TAGS: [u8; 8] = [
    TAG_ID,
    TAG_NAME,
    TAG_INDEX,
    TAG_LAYER_ID,
    TAG_USER_STRINGS,
    TAG_GEOMETRY_CLASS,
    TAG_GEOMETRY,
    TAG_ATTRIBUTES,
];

const MAX_RECORDS: u32 = 200_000;
const MAX_FIELD: usize = 16 * 1024 * 1024;
const MAX_STREAM: usize = 512 * 1024 * 1024;
pub const ID_LEN: usize = 36;

pub fn field_name(kind: u8, tag: u8) -> &'static str {
    match (kind, tag) {
        (_, TAG_ID) => "id",
        (_, TAG_NAME) => "name",
        (KIND_LAYER | KIND_DIMSTYLE | KIND_COMPONENT, TAG_INDEX) => "index",
        (KIND_DIMSTYLE | KIND_COMPONENT, TAG_LAYER_ARCHIVE) => "archive",
        (_, TAG_TABLE) => "table",
        (_, TAG_INDEX) => "layer_index",
        (_, TAG_LAYER_ID) => "layer_id",
        (_, TAG_USER_STRINGS) => "user_strings",
        (_, TAG_GEOMETRY_CLASS) => "geometry_class",
        (_, TAG_GEOMETRY) => "geometry",
        (_, TAG_ATTRIBUTES) => "attributes",
        (_, TAG_PARENT) => "parent",
        (_, TAG_LAYER_ARCHIVE) => "layer_archive",
        (_, TAG_SETTINGS) => "settings",
        (_, TAG_PROPERTIES) => "properties",
        (_, TAG_PLUGIN_DATA) => "data",
        (_, TAG_RDK_XML) => "rdk_document_xml",
        _ => "unknown",
    }
}

fn kind_name(kind: u8) -> &'static str {
    match kind {
        KIND_LAYER => "layer",
        KIND_DOCUMENT => "document",
        KIND_DIMSTYLE => "dimstyle",
        KIND_PLUGIN => "plugin data",
        KIND_COMPONENT => "component",
        _ => "object",
    }
}

fn tags_of(kind: u8) -> &'static [u8] {
    match kind {
        KIND_LAYER => &LAYER_TAGS,
        KIND_DOCUMENT => &DOCUMENT_TAGS,
        KIND_DIMSTYLE => &DIMSTYLE_TAGS,
        KIND_PLUGIN => &PLUGIN_TAGS,
        KIND_COMPONENT => &COMPONENT_TAGS,
        _ => &OBJECT_TAGS,
    }
}

/// Stream order of the kinds: document, layers, dimstyles, components, plug-in data, objects.
fn rank(kind: u8) -> Option<usize> {
    [
        KIND_DOCUMENT,
        KIND_LAYER,
        KIND_DIMSTYLE,
        KIND_COMPONENT,
        KIND_PLUGIN,
        KIND_OBJECT,
    ]
    .iter()
    .position(|k| *k == kind)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub kind: u8,
    pub id: String,
    /// One SHA-256 per field, in the kind's fixed tag order.
    pub fields: Vec<[u8; 32]>,
    pub digest: [u8; 32],
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Records {
    pub document: Vec<Record>,
    pub layers: Vec<Record>,
    pub dimstyles: Vec<Record>,
    pub components: Vec<Record>,
    pub plugins: Vec<Record>,
    pub objects: Vec<Record>,
}

impl Records {
    fn table(&mut self, kind: u8) -> &mut Vec<Record> {
        match kind {
            KIND_DOCUMENT => &mut self.document,
            KIND_LAYER => &mut self.layers,
            KIND_DIMSTYLE => &mut self.dimstyles,
            KIND_COMPONENT => &mut self.components,
            KIND_PLUGIN => &mut self.plugins,
            _ => &mut self.objects,
        }
    }
}

fn sha(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Record digest: domain tag, kind, then (tag, field digest) for every field.
pub fn record_digest(kind: u8, tags: &[u8], fields: &[[u8; 32]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"NWMDG01\0");
    hasher.update([kind]);
    for (tag, field) in tags.iter().zip(fields) {
        hasher.update([*tag]);
        hasher.update(field);
    }
    hasher.finalize().into()
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.data.len())
            .ok_or("truncated record stream")?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn blob(&mut self) -> Result<&'a [u8], String> {
        let len = self.u32()? as usize;
        if len > MAX_FIELD {
            return Err("record field limit".into());
        }
        self.take(len)
    }
}

fn valid_id(id: &[u8]) -> bool {
    id.len() == ID_LEN
        && id.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A complete stream: exactly one document record, first.
pub fn parse(data: &[u8]) -> Result<Records, String> {
    let records = parse_stream(data)?;
    if records.document.len() != 1 {
        return Err("exactly one document record is required, first".into());
    }
    Ok(records)
}

/// A PARTIAL stream (publication): the document record is optional; tables are complete;
/// objects are any subset. Kinds must appear in stream order.
pub fn parse_partial(data: &[u8]) -> Result<Records, String> {
    let records = parse_stream(data)?;
    if records.document.len() > 1 {
        return Err("at most one document record".into());
    }
    Ok(records)
}

fn parse_stream(data: &[u8]) -> Result<Records, String> {
    if data.len() > MAX_STREAM {
        return Err("record stream limit".into());
    }
    let mut reader = Reader { data, at: 0 };
    if reader.take(8)? != MAGIC {
        return Err("not an NWMRC01 record stream".into());
    }
    let count = reader.u32()?;
    if count > MAX_RECORDS {
        return Err("record count limit".into());
    }
    let mut records = Records::default();
    let mut seen: HashSet<(u8, String)> = HashSet::new();
    let mut last = 0usize;
    for _ in 0..count {
        let kind = reader.u8()?;
        let position = rank(kind).ok_or_else(|| format!("unknown record kind {kind}"))?;
        if position < last {
            return Err(if kind == KIND_DOCUMENT {
                "exactly one document record is required, first".to_string()
            } else {
                format!("{} record out of stream order", kind_name(kind))
            });
        }
        last = position;
        let tags = tags_of(kind);
        let field_count = reader.u8()?;
        if usize::from(field_count) != tags.len() {
            return Err(format!(
                "{} record has {field_count} fields, expected {}",
                kind_name(kind),
                tags.len()
            ));
        }
        let mut fields = Vec::with_capacity(tags.len());
        let mut id = if kind == KIND_DOCUMENT {
            "document".to_string()
        } else {
            String::new()
        };
        for expected in tags {
            let tag = reader.u8()?;
            if tag != *expected {
                return Err(format!(
                    "{} field tag {tag}, expected {expected}",
                    kind_name(kind)
                ));
            }
            let bytes = reader.blob()?;
            if tag == TAG_ID {
                if !valid_id(bytes) {
                    return Err("invalid record id".into());
                }
                id = String::from_utf8_lossy(bytes).into_owned();
            }
            fields.push(sha(bytes));
        }
        if !seen.insert((kind, id.clone())) {
            return Err(if kind == KIND_DOCUMENT {
                "exactly one document record is required, first".to_string()
            } else {
                format!("duplicate {} id {id}", kind_name(kind))
            });
        }
        let digest = record_digest(kind, tags, &fields);
        records.table(kind).push(Record {
            kind,
            id,
            fields,
            digest,
        });
    }
    if reader.at != data.len() {
        return Err("trailing bytes after record stream".into());
    }
    Ok(records)
}

fn field_report(a: &Record, b: &Record) -> String {
    let field = tags_of(a.kind)
        .iter()
        .zip(a.fields.iter().zip(&b.fields))
        .find(|(_, (x, y))| x != y)
        .map_or("record", |(tag, _)| field_name(a.kind, *tag));
    if a.kind == KIND_DOCUMENT {
        format!("document field {field} differs")
    } else {
        format!("{} {} field {field} differs", kind_name(a.kind), a.id)
    }
}

fn compare_order(kind: u8, live: &[&str], mirror: &[&str]) -> Option<String> {
    for (position, (a, b)) in live.iter().zip(mirror).enumerate() {
        if a != b {
            return Some(format!(
                "{} membership/order differs at position {position}: live {a} mirror {b}",
                kind_name(kind)
            ));
        }
    }
    (live.len() != mirror.len()).then(|| {
        format!(
            "{} count differs: live {} mirror {}",
            kind_name(kind),
            live.len(),
            mirror.len()
        )
    })
}

fn compare_kind(kind: u8, live: &[Record], mirror: &[Record]) -> Option<String> {
    let ids = |records: &[Record]| records.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    let (a, b) = (ids(live), ids(mirror));
    let (a, b): (Vec<&str>, Vec<&str>) = (
        a.iter().map(String::as_str).collect(),
        b.iter().map(String::as_str).collect(),
    );
    compare_order(kind, &a, &b).or_else(|| {
        live.iter()
            .zip(mirror)
            .find(|(x, y)| x.digest != y.digest)
            .map(|(x, y)| field_report(x, y))
    })
}

fn compare_tables(live: &Records, mirror: &Records) -> Option<String> {
    compare_kind(KIND_DOCUMENT, &live.document, &mirror.document)
        .or_else(|| compare_kind(KIND_LAYER, &live.layers, &mirror.layers))
        .or_else(|| compare_kind(KIND_DIMSTYLE, &live.dimstyles, &mirror.dimstyles))
        .or_else(|| compare_kind(KIND_COMPONENT, &live.components, &mirror.components))
        .or_else(|| compare_kind(KIND_PLUGIN, &live.plugins, &mirror.plugins))
}

/// `Ok(None)` when the mirror equals the live document; `Ok(Some(report))` names the
/// first difference (tables before objects, membership/order before content).
pub fn compare(live: &[u8], mirror: &[u8]) -> Result<Option<String>, String> {
    let live = parse(live).map_err(|e| format!("live: {e}"))?;
    let mirror = parse(mirror).map_err(|e| format!("mirror: {e}"))?;
    Ok(compare_tables(&live, &mirror)
        .or_else(|| compare_kind(KIND_OBJECT, &live.objects, &mirror.objects)))
}

/// Per-id digest cache of the MIRROR side, updated from partial streams at each
/// publication, so a publication costs O(changed) serialization instead of O(document).
#[derive(Debug, Default)]
pub struct Cache {
    records: Records,
}

impl Cache {
    pub fn load(&mut self, stream: &[u8]) -> Result<(), String> {
        self.records = parse(stream)?;
        Ok(())
    }

    pub fn object_ids(&self) -> Vec<&str> {
        self.records.objects.iter().map(|r| r.id.as_str()).collect()
    }

    /// Apply a mirror-side publication: tables replaced (the document only when present),
    /// `removed` dropped, partial objects upserted, then put in the mirror's `order`.
    pub fn publish(
        &mut self,
        partial: &[u8],
        removed: &[&str],
        order: &[&str],
    ) -> Result<(), String> {
        // Transactional: nothing changes unless the whole publication applies.
        let partial = parse_partial(partial)?;
        let removed: HashSet<&str> = removed.iter().copied().collect();
        let mut by_id: std::collections::HashMap<&str, &Record> = self
            .records
            .objects
            .iter()
            .filter(|r| !removed.contains(r.id.as_str()))
            .map(|r| (r.id.as_str(), r))
            .collect();
        for record in &partial.objects {
            by_id.insert(record.id.as_str(), record);
        }
        if by_id.len() != order.len() {
            return Err("mirror cache order does not match its records".into());
        }
        let mut objects = Vec::with_capacity(order.len());
        for id in order {
            objects.push(
                (*by_id
                    .get(id)
                    .ok_or("mirror cache order names an unknown id")?)
                .clone(),
            );
        }
        let Records {
            document,
            layers,
            dimstyles,
            components,
            plugins,
            ..
        } = partial;
        if let Some(document) = document.into_iter().next() {
            self.records.document = vec![document];
        }
        self.records.layers = layers;
        self.records.dimstyles = dimstyles;
        self.records.components = components;
        self.records.plugins = plugins;
        self.records.objects = objects;
        Ok(())
    }

    /// Compare a live PARTIAL stream (complete tables, optional document, changed objects)
    /// plus the complete live object order against the cache; with an NWOBS01 witness,
    /// every object's name/geometry/attribute bytes are compared too (no serialization).
    pub fn compare(
        &self,
        live: &[u8],
        order: &[&str],
        witness: Option<&[u8]>,
    ) -> Result<Option<String>, String> {
        let live = parse_partial(live).map_err(|e| format!("live: {e}"))?;
        let mirror = Records {
            document: if live.document.is_empty() {
                Vec::new()
            } else {
                self.records.document.clone()
            },
            layers: self.records.layers.clone(),
            dimstyles: self.records.dimstyles.clone(),
            components: self.records.components.clone(),
            plugins: self.records.plugins.clone(),
            objects: Vec::new(),
        };
        if let Some(report) = compare_tables(&live, &mirror) {
            return Ok(Some(report));
        }
        if let Some(report) = compare_order(KIND_OBJECT, order, &self.object_ids()) {
            return Ok(Some(report));
        }
        let index: std::collections::HashMap<&str, &Record> = self
            .records
            .objects
            .iter()
            .map(|r| (r.id.as_str(), r))
            .collect();
        for record in &live.objects {
            let cached = index
                .get(record.id.as_str())
                .ok_or_else(|| format!("live object {} not in order", record.id))?;
            if record.digest != cached.digest {
                return Ok(Some(field_report(record, cached)));
            }
        }
        if let Some(witness) = witness {
            return witness_compare(witness, &self.records.objects)
                .map_err(|e| format!("witness: {e}"));
        }
        Ok(None)
    }
}

/// The record field digest of one NWOBS02 witness field. An exact field is hashed as its
/// bytes. A digest field (u32 0xFFFFFFFF, u8 kind 1, u64 length, SHA-256 of every byte)
/// already IS that hash for a field up to MAX_FIELD; past it, mirror.cpp `field()` carries
/// the large-field tag followed by that SHA-256, so the tagged form is hashed. Unknown
/// kinds are refused.
fn witness_field(reader: &mut Reader<'_>) -> Result<[u8; 32], String> {
    let marker = reader.u32()?;
    if marker != u32::MAX {
        let len = marker as usize;
        if len > MAX_FIELD {
            return Err("record field limit".into());
        }
        return Ok(sha(reader.take(len)?));
    }
    if reader.u8()? != 1 {
        return Err("unknown witness field kind".into());
    }
    let b = reader.take(8)?;
    let len = u64::from_le_bytes(b.try_into().expect("eight bytes"));
    let digest: [u8; 32] = reader.take(32)?.try_into().expect("32 bytes");
    if len <= MAX_FIELD as u64 {
        return Ok(digest);
    }
    let mut carried = LARGE_FIELD_TAG.to_vec();
    carried.extend_from_slice(&digest);
    Ok(sha(&carried))
}

/// mirror.cpp `large_field_tag`: a record field past MAX_FIELD carries this tag + SHA-256.
const LARGE_FIELD_TAG: &[u8] = b"NWM-SHA256\0";

/// NWOBS01/NWOBS02 rows (id, name, geometry witness, attribute witness) against cached digests.
/// MEASURED: the mirror's canonical archives are byte-identical to the observer's witness.
fn witness_compare(witness: &[u8], objects: &[Record]) -> Result<Option<String>, String> {
    let mut reader = Reader {
        data: witness,
        at: 0,
    };
    let version2 = match reader.take(8)? {
        b"NWOBS01\0" => false,
        b"NWOBS02\0" => true,
        _ => return Err("not an NWOBS01/NWOBS02 witness".into()),
    };
    let count = reader.u32()? as usize;
    let mut ids = Vec::with_capacity(count.min(objects.len() + 1));
    let mut rows = Vec::new();
    for _ in 0..count {
        let id = reader.take(ID_LEN)?;
        if !valid_id(id) {
            return Err("invalid witness id".into());
        }
        let id = std::str::from_utf8(id).map_err(|_| "invalid witness id")?;
        let name = sha(reader.blob()?);
        let (geometry, attributes) = if version2 {
            (witness_field(&mut reader)?, witness_field(&mut reader)?)
        } else {
            (sha(reader.blob()?), sha(reader.blob()?))
        };
        ids.push(id);
        rows.push((name, geometry, attributes));
    }
    if reader.at != witness.len() {
        return Err("trailing bytes after witness".into());
    }
    let cached: Vec<&str> = objects.iter().map(|r| r.id.as_str()).collect();
    if let Some(report) = compare_order(KIND_OBJECT, &ids, &cached) {
        return Ok(Some(report));
    }
    // OBJECT_TAGS positions: 1 name, 6 geometry, 7 attributes.
    for ((id, row), record) in ids.iter().zip(&rows).zip(objects) {
        for (slot, digest, name) in [
            (1, row.0, "name"),
            (6, row.1, "geometry"),
            (7, row.2, "attributes"),
        ] {
            if record.fields[slot] != digest {
                return Ok(Some(format!("object {id} field {name} differs")));
            }
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Remove,
    Update,
    Append,
}

impl Op {
    pub fn byte(self) -> u8 {
        match self {
            Op::Remove => b'R',
            Op::Update => b'U',
            Op::Append => b'A',
        }
    }
}

pub fn split_ids(data: &[u8]) -> Result<Vec<&str>, String> {
    if data.len() % ID_LEN != 0 {
        return Err("id list length is not a multiple of 36".into());
    }
    data.chunks(ID_LEN)
        .map(|id| {
            if valid_id(id) {
                Ok(std::str::from_utf8(id).unwrap_or_default())
            } else {
                Err("invalid id".to_string())
            }
        })
        .collect()
}

/// Publication plan. OURS (derived from measured rhino3dm/ONX_Model semantics): the live
/// object table only ever APPENDS (Add, Undo/compensation re-adds) or REMOVES, and edits
/// in place keep position. So the live order is "mirror survivors in mirror order, some
/// re-added at the end, then new ids". The longest prefix of the live order that is a
/// subsequence of the survivors stays in place (changed ids there update in place); every
/// later id is (re)appended. The caller still verifies the whole mirror afterwards, so a
/// wrong inference becomes a mismatch and a rebuild, never silent divergence.
pub fn plan<'a>(
    mirror: &[&'a str],
    live: &[&'a str],
    changed: &[&str],
) -> Result<Vec<(Op, &'a str)>, String> {
    let live_set: HashSet<&str> = live.iter().copied().collect();
    if live_set.len() != live.len() {
        return Err("duplicate live id".into());
    }
    let mirror_set: HashSet<&str> = mirror.iter().copied().collect();
    if mirror_set.len() != mirror.len() {
        return Err("duplicate mirror id".into());
    }
    let changed: HashSet<&str> = changed.iter().copied().collect();
    let survivors: Vec<&str> = mirror
        .iter()
        .copied()
        .filter(|id| live_set.contains(id))
        .collect();
    let mut j = 0;
    let mut prefix = 0;
    for id in live {
        while j < survivors.len() && survivors[j] != *id {
            j += 1;
        }
        if j == survivors.len() {
            break;
        }
        j += 1;
        prefix += 1;
    }
    let appended: HashSet<&str> = live[prefix..].iter().copied().collect();
    let mut ops = Vec::new();
    for id in mirror {
        if !live_set.contains(id) || appended.contains(id) {
            ops.push((Op::Remove, *id));
        }
    }
    for id in &live[..prefix] {
        if changed.contains(id) {
            ops.push((Op::Update, *id));
        }
    }
    for id in &live[prefix..] {
        ops.push((Op::Append, *id));
    }
    Ok(ops)
}

pub fn digests(data: &[u8]) -> Result<Vec<u8>, String> {
    let records = parse(data)?;
    let mut out =
        Vec::with_capacity((records.layers.len() + records.objects.len()) * (1 + ID_LEN + 32));
    for record in records
        .layers
        .iter()
        .chain(&records.dimstyles)
        .chain(&records.components)
        .chain(&records.plugins)
        .chain(&records.objects)
    {
        out.push(record.kind);
        out.extend_from_slice(record.id.as_bytes());
        out.extend_from_slice(&record.digest);
    }
    for record in &records.document {
        // The document record has no UUID: its row id is 36 '-' characters.
        out.push(record.kind);
        out.extend_from_slice(&[b'-'; ID_LEN]);
        out.extend_from_slice(&record.digest);
    }
    Ok(out)
}

/// Tables a mirror built from a live document carries. Everything else a document can
/// hold is NOT carried, and a native write of such a mirror must refuse by name.
pub const CARRIED: [&str; 18] = [
    "Layer",
    "ModelGeometry",
    "Document",
    "DimStyle",
    "PluginUserData",
    "Group",
    "RenderMaterial",
    "LinePattern",
    "TextStyle",
    "HatchPattern",
    "InstanceDefinition",
    "Image",
    "TextureMapping",
    "HistoryRecord",
    "SectionStyle",
    "EmbeddedFile",
    "RenderContent",
    "RenderLight",
];

/// `inventory` lines are `Name count`. Returns the uncarried names with a nonzero count,
/// in input order. Malformed lines refuse (never treated as empty).
pub fn uncarried(inventory: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for line in inventory.lines().filter(|line| !line.is_empty()) {
        let (name, count) = line
            .split_once(' ')
            .ok_or_else(|| format!("malformed inventory line {line:?}"))?;
        let count: u64 = count
            .parse()
            .map_err(|_| format!("malformed inventory count {line:?}"))?;
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err(format!("malformed inventory name {line:?}"));
        }
        if count > 0 && !CARRIED.contains(&name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

/// Strict standard-alphabet base64 (rhino3dm `File3dm.Encode` output). Whitespace,
/// bad padding or stray characters refuse.
pub fn base64_decode(text: &[u8]) -> Result<Vec<u8>, String> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    if text.len() % 4 != 0 {
        return Err("base64 length is not a multiple of 4".into());
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for (index, chunk) in text.chunks(4).enumerate() {
        let last = index + 1 == text.len() / 4;
        let pad = chunk.iter().rev().take_while(|c| **c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return Err("invalid base64 padding".into());
        }
        let mut n = 0u32;
        for c in &chunk[..4 - pad] {
            n = n << 6 | value(*c).ok_or("invalid base64 character")?;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Ok(out)
}

// ---------------------------------------------------------------- C ABI

#[cfg(feature = "c-abi")]
#[repr(C)]
pub struct NwmBuffer {
    pub ptr: *mut u8,
    pub len: usize,
}

#[cfg(feature = "c-abi")]
fn give(out: *mut NwmBuffer, data: Vec<u8>) {
    if out.is_null() {
        return;
    }
    let boxed = data.into_boxed_slice();
    let len = boxed.len();
    let ptr = Box::into_raw(boxed) as *mut u8;
    // SAFETY: the caller passes a valid, writable NwmBuffer.
    unsafe { *out = NwmBuffer { ptr, len } };
}

#[cfg(feature = "c-abi")]
unsafe fn slice<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    }
}

#[cfg(feature = "c-abi")]
fn guarded(out: *mut NwmBuffer, body: impl FnOnce() -> Result<(i32, Vec<u8>), String>) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(Ok((code, data))) => {
            give(out, data);
            code
        }
        Ok(Err(error)) => {
            give(out, error.into_bytes());
            -1
        }
        Err(_) => {
            give(out, b"internal mirror policy failure".to_vec());
            -2
        }
    }
}

/// 0 = equal (empty output), 1 = mismatch (output = report), -1 = malformed (output = error).
///
/// # Safety
/// Pointers must reference `len` readable bytes; `out` must be writable.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_compare(
    live: *const u8,
    live_len: usize,
    mirror: *const u8,
    mirror_len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let (live, mirror) = (slice(live, live_len), slice(mirror, mirror_len));
    guarded(out, || {
        Ok(match compare(live, mirror)? {
            None => (0, Vec::new()),
            Some(report) => (1, report.into_bytes()),
        })
    })
}

/// Output rows: kind byte, 36-byte id, 32-byte SHA-256 record digest.
///
/// # Safety
/// As for `nwm_compare`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_digests(stream: *const u8, len: usize, out: *mut NwmBuffer) -> i32 {
    let stream = slice(stream, len);
    guarded(out, || Ok((0, digests(stream)?)))
}

/// Inputs are concatenated 36-byte ids. Output rows: op byte (R/U/A) + 36-byte id.
///
/// # Safety
/// As for `nwm_compare`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_plan(
    mirror: *const u8,
    mirror_len: usize,
    live: *const u8,
    live_len: usize,
    changed: *const u8,
    changed_len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let (mirror, live, changed) = (
        slice(mirror, mirror_len),
        slice(live, live_len),
        slice(changed, changed_len),
    );
    guarded(out, || {
        let (mirror, live, changed) = (split_ids(mirror)?, split_ids(live)?, split_ids(changed)?);
        let mut data = Vec::new();
        for (op, id) in plan(&mirror, &live, &changed)? {
            data.push(op.byte());
            data.extend_from_slice(id.as_bytes());
        }
        Ok((0, data))
    })
}

/// Output: uncarried table names, one per line (empty when everything is carried).
///
/// # Safety
/// As for `nwm_compare`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_uncarried(
    inventory: *const u8,
    len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let inventory = slice(inventory, len);
    guarded(out, || {
        let text =
            std::str::from_utf8(inventory).map_err(|_| "inventory is not UTF-8".to_string())?;
        Ok((0, uncarried(text)?.join("\n").into_bytes()))
    })
}

/// SHA-256 of `len` bytes into `out` (32 bytes): the record of an embedded file carries
/// the digest of its archive, so a payload larger than a record field is still compared
/// exactly.
///
/// # Safety
/// `data` is readable for `len` bytes (or `len` is 0) and `out` is writable for 32 bytes.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_sha256(data: *const u8, len: usize, out: *mut u8) {
    let digest = sha(slice(data, len));
    std::ptr::copy_nonoverlapping(digest.as_ptr(), out, 32);
}

/// # Safety
/// As for `nwm_compare`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_base64_decode(
    text: *const u8,
    len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let text = slice(text, len);
    guarded(out, || Ok((0, base64_decode(text)?)))
}

/// # Safety
/// Returns an owned cache handle; free it with `nwm_cache_free`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub extern "C" fn nwm_cache_new() -> *mut Cache {
    Box::into_raw(Box::default())
}

/// # Safety
/// `cache` must come from `nwm_cache_new` and be freed once.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_cache_free(cache: *mut Cache) {
    if !cache.is_null() {
        drop(Box::from_raw(cache));
    }
}

/// Replace the cache from a complete mirror stream.
///
/// # Safety
/// `cache` is a live handle; other pointers as for `nwm_compare`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_cache_load(
    cache: *mut Cache,
    stream: *const u8,
    len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let stream = slice(stream, len);
    let Some(cache) = cache.as_mut() else {
        return -1;
    };
    guarded(out, || cache.load(stream).map(|()| (0, Vec::new())))
}

/// Mirror-side publication: partial stream, removed ids, the mirror's object order.
///
/// # Safety
/// As for `nwm_cache_load`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_cache_publish(
    cache: *mut Cache,
    partial: *const u8,
    partial_len: usize,
    removed: *const u8,
    removed_len: usize,
    order: *const u8,
    order_len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let (partial, removed, order) = (
        slice(partial, partial_len),
        slice(removed, removed_len),
        slice(order, order_len),
    );
    let Some(cache) = cache.as_mut() else {
        return -1;
    };
    guarded(out, || {
        cache
            .publish(partial, &split_ids(removed)?, &split_ids(order)?)
            .map(|()| (0, Vec::new()))
    })
}

/// 0 = equal, 1 = mismatch (report), -1 = malformed. An empty witness means none.
///
/// # Safety
/// As for `nwm_cache_load`.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_cache_compare(
    cache: *const Cache,
    live: *const u8,
    live_len: usize,
    order: *const u8,
    order_len: usize,
    witness: *const u8,
    witness_len: usize,
    out: *mut NwmBuffer,
) -> i32 {
    let (live, order, witness) = (
        slice(live, live_len),
        slice(order, order_len),
        slice(witness, witness_len),
    );
    let Some(cache) = cache.as_ref() else {
        return -1;
    };
    guarded(out, || {
        let witness = (!witness.is_empty()).then_some(witness);
        Ok(match cache.compare(live, &split_ids(order)?, witness)? {
            None => (0, Vec::new()),
            Some(report) => (1, report.into_bytes()),
        })
    })
}

/// Index the patched host's read-only document snapshot (`snapshot::index`). Output: the
/// sections (`snapshot::encode`), or the refusal naming what is wrong.
///
/// # Safety
/// `bytes` must reference `len` readable bytes; `out` must be writable.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_snapshot_index(
    bytes: *const u8,
    len: usize,
    wchar_size: u32,
    out: *mut NwmBuffer,
) -> i32 {
    let bytes = slice(bytes, len);
    guarded(out, || {
        Ok((0, snapshot::encode(&snapshot::index(bytes, wchar_size)?)))
    })
}

/// # Safety
/// `buffer` must come from one of the functions above and be freed once.
#[cfg(feature = "c-abi")]
#[no_mangle]
pub unsafe extern "C" fn nwm_free(buffer: NwmBuffer) {
    if !buffer.ptr.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            buffer.ptr, buffer.len,
        )));
    }
}

pub mod attribute_records;
pub mod definition_bundle;
pub mod document_state_archive;
pub mod geometry_records;
pub mod group_archive;
pub mod group_restore;
pub mod layer_archive;
pub mod material_archive;
pub mod owned_mirror_facade;
pub mod render_bundle;
pub mod resource_bundle;
pub mod selected_archive;
pub mod snapshot;
pub mod table_reference_admission;

#[cfg(all(test, feature = "c-abi"))]
mod tests;

#[cfg(feature = "native-reader")]
pub mod native_reader;
