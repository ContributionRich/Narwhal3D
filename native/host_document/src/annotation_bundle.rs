// SPDX-License-Identifier: GPL-3.0-or-later
//! Annotation and dimension style bundles (#669; the policy is OURS).
//!
//! A [`Bundle`] carries chosen annotations of a `.3dm` archive, each as its complete
//! openNURBS archive with its style overrides and user data, and every dimension style they
//! name, ids included. [`extract`] takes one from a model archive, [`validate`] checks one
//! by itself, and [`replace`] puts one into a private copy of a model and gives that copy's
//! archive back. Nothing here reads or changes an open [`crate::Document`].
//!
//! What cannot be carried exactly is refused, with the id of the ANNOTATION concerned also
//! when its dimension style is at fault, and then nothing is given back.
use crate::ffi;
use narwhal_document_core::sha256;
use std::collections::HashSet;
use std::fmt;

/// An object id as openNURBS holds it in memory (the first three fields little-endian).
pub type Uuid = [u8; 16];

pub const ABI_VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 64;
pub const STYLE_PREFIX_SIZE: usize = 40;
pub const ANNOTATION_PREFIX_SIZE: usize = 56;
const MAGIC: &[u8; 8] = b"NHANNBN1";
const KIND_STYLE: u32 = 1;
const KIND_ANNOTATION: u32 = 2;

pub const MAX_STYLES: usize = 4096;
pub const MAX_ANNOTATIONS: usize = 65_536;
pub const MAX_RECORD_BYTES: usize = 64 << 20;
pub const MAX_BUNDLE_BYTES: usize = 256 << 20;
pub const MAX_MODEL_BYTES: usize = 512 << 20;

/// Why a bundle was refused. The numbers are those of `include/narwhal_annotation_bundle.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Status {
    /// No live token of that value.
    Absent = 1,
    /// The token's slot holds something newer.
    Stale = 2,
    /// The request itself is wrong.
    Invalid = 3,
    /// More than this interface admits.
    Limit = 4,
    /// An annotation's dimension style is not there.
    MissingStyle = 5,
    /// The model has something else under that id or name.
    Conflict = 6,
    /// Damaged, or it does not read back the same.
    Corrupt = 7,
    /// Leases or calls still use the token: keep it and try again.
    Busy = 8,
    Closed = 9,
    Cancelled = 10,
    Panic = 11,
    Poisoned = 12,
    /// The model has no such object.
    NotFound = 13,
    /// Not an annotation, or an archive older than version 6.
    Unsupported = 14,
    /// This build has no openNURBS.
    Unavailable = 15,
}

impl Status {
    fn from_native(code: i32) -> Self {
        match code {
            3 => Self::Invalid,
            5 => Self::MissingStyle,
            6 => Self::Conflict,
            13 => Self::NotFound,
            14 => Self::Unsupported,
            15 => Self::Unavailable,
            _ => Self::Corrupt,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: Status,
    /// The annotation concerned; None when the refusal is about no single one.
    pub annotation: Option<Uuid>,
    pub message: String,
}

impl Refusal {
    pub(crate) fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            annotation: None,
            message: message.into(),
        }
    }
    fn of(status: Status, annotation: Uuid, message: impl Into<String>) -> Self {
        Self {
            annotation: Some(annotation),
            ..Self::new(status, message)
        }
    }
    fn native((status, annotation, message): ffi::BundleRefusal) -> Self {
        Self {
            status: Status::from_native(status),
            annotation: (annotation != [0; 16]).then_some(annotation),
            message,
        }
    }
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Refusal {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleRecord {
    pub id: Uuid,
    /// One of openNURBS' built-in styles, which a model does not list.
    pub system: bool,
    pub archive: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnotationRecord {
    pub id: Uuid,
    pub style: Uuid,
    pub overridden: bool,
    pub archive: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub styles: Vec<StyleRecord>,
    pub annotations: Vec<AnnotationRecord>,
}

/// An id in the usual text form.
pub fn uuid_text(id: &Uuid) -> String {
    let [a, b, c, d, e, f, g, h, rest @ ..] = *id;
    let mut out = format!(
        "{:08x}-{:04x}-{:04x}-",
        u32::from_le_bytes([a, b, c, d]),
        u16::from_le_bytes([e, f]),
        u16::from_le_bytes([g, h])
    );
    for (i, byte) in rest.iter().enumerate() {
        if i == 2 {
            out.push('-');
        }
        out += &format!("{byte:02x}");
    }
    out
}

struct Cursor<'a> {
    bytes: &'a [u8],
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Refusal> {
        let (head, tail) = self
            .bytes
            .split_at_checked(n)
            .ok_or_else(|| Refusal::new(Status::Corrupt, "the bundle is cut off"))?;
        self.bytes = tail;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Refusal> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }
    fn u32(&mut self) -> Result<u32, Refusal> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    /// A 64-bit count or length of at most `max`.
    fn length(&mut self, max: usize, what: &str) -> Result<usize, Refusal> {
        let n = u64::from_le_bytes(self.array()?);
        usize::try_from(n)
            .ok()
            .filter(|n| *n <= max)
            .ok_or_else(|| Refusal::new(Status::Limit, format!("the bundle has too {what}")))
    }
    /// The version, size and kind every record starts with.
    fn record(&mut self, size: usize, kind: u32) -> Result<(), Refusal> {
        if self.u32()? != ABI_VERSION || self.u32()? as usize != size || self.u32()? != kind {
            return Err(Refusal::new(
                Status::Invalid,
                "a record of the bundle has another version, size or kind",
            ));
        }
        Ok(())
    }
    fn flag(&mut self) -> Result<bool, Refusal> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Refusal::new(
                Status::Invalid,
                "a record of the bundle has an unknown flag",
            )),
        }
    }
}

impl Bundle {
    /// The sizes, the ids and the references between the records. No openNURBS.
    pub fn check_records(&self) -> Result<(), Refusal> {
        if self.styles.len() > MAX_STYLES || self.annotations.len() > MAX_ANNOTATIONS {
            return Err(Refusal::new(
                Status::Limit,
                "the bundle has too many records",
            ));
        }
        if self.annotations.is_empty() {
            return Err(Refusal::new(
                Status::Invalid,
                "the bundle has no annotation",
            ));
        }
        let mut total = HEADER_SIZE;
        let archives = (self.styles.iter().map(|s| (&s.archive, STYLE_PREFIX_SIZE)))
            .chain((self.annotations.iter()).map(|a| (&a.archive, ANNOTATION_PREFIX_SIZE)));
        for (archive, prefix) in archives {
            if archive.is_empty() {
                return Err(Refusal::new(
                    Status::Corrupt,
                    "a record of the bundle is empty",
                ));
            }
            total += prefix + archive.len();
            if archive.len() > MAX_RECORD_BYTES || total > MAX_BUNDLE_BYTES {
                return Err(Refusal::new(Status::Limit, "the bundle is too large"));
            }
        }
        let mut styles = HashSet::new();
        for s in &self.styles {
            if s.id == [0; 16] || !styles.insert(s.id) {
                return Err(Refusal::new(
                    Status::Invalid,
                    "a dimension style of the bundle has no id of its own",
                ));
            }
        }
        let (mut seen, mut used) = (HashSet::new(), HashSet::new());
        for a in &self.annotations {
            if a.id == [0; 16] || !seen.insert(a.id) {
                return Err(Refusal::new(
                    Status::Invalid,
                    "an annotation of the bundle has no id of its own",
                ));
            }
            if !styles.contains(&a.style) {
                return Err(Refusal::of(
                    Status::MissingStyle,
                    a.id,
                    format!(
                        "the dimension style {} of annotation {} is not in the bundle",
                        uuid_text(&a.style),
                        uuid_text(&a.id)
                    ),
                ));
            }
            used.insert(a.style);
        }
        if used.len() != styles.len() {
            return Err(Refusal::new(
                Status::Invalid,
                "the bundle has a dimension style no annotation of it uses",
            ));
        }
        Ok(())
    }

    /// The bundle as bytes (the layout is in `include/narwhal_annotation_bundle.h`).
    pub fn encode(&self) -> Result<Vec<u8>, Refusal> {
        self.check_records()?;
        let mut body = Vec::new();
        let mut put = |size: usize, kind: u32, flag: bool, ids: &[&Uuid], archive: &[u8]| {
            for v in [ABI_VERSION, size as u32, kind, u32::from(flag)] {
                body.extend(v.to_le_bytes());
            }
            for id in ids {
                body.extend_from_slice(*id);
            }
            body.extend((archive.len() as u64).to_le_bytes());
            body.extend_from_slice(archive);
        };
        for s in &self.styles {
            put(
                STYLE_PREFIX_SIZE,
                KIND_STYLE,
                s.system,
                &[&s.id],
                &s.archive,
            );
        }
        for a in &self.annotations {
            let ids = [&a.id, &a.style];
            put(
                ANNOTATION_PREFIX_SIZE,
                KIND_ANNOTATION,
                a.overridden,
                &ids,
                &a.archive,
            );
        }
        let mut out = Vec::with_capacity(HEADER_SIZE + body.len());
        out.extend_from_slice(MAGIC);
        out.extend(ABI_VERSION.to_le_bytes());
        out.extend((HEADER_SIZE as u32).to_le_bytes());
        out.extend((self.styles.len() as u32).to_le_bytes());
        out.extend((self.annotations.len() as u32).to_le_bytes());
        out.extend(((HEADER_SIZE + body.len()) as u64).to_le_bytes());
        // over the header so far and the records, so that the counts are covered too
        let mut covered = out.clone();
        covered.extend_from_slice(&body);
        out.extend(sha256::digest(&covered));
        out.extend(body);
        Ok(out)
    }

    /// The bundle in `bytes`, its records checked ([`Bundle::check_records`]).
    pub fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        if bytes.len() > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(Status::Limit, "the bundle is too large"));
        }
        let mut c = Cursor { bytes };
        if c.take(8)? != MAGIC {
            return Err(Refusal::new(
                Status::Invalid,
                "these bytes are not an annotation bundle",
            ));
        }
        if c.u32()? != ABI_VERSION || c.u32()? as usize != HEADER_SIZE {
            return Err(Refusal::new(
                Status::Invalid,
                "the bundle has another version",
            ));
        }
        let (styles, annotations) = (c.u32()? as usize, c.u32()? as usize);
        if styles > MAX_STYLES || annotations > MAX_ANNOTATIONS {
            return Err(Refusal::new(
                Status::Limit,
                "the bundle has too many records",
            ));
        }
        let total = c.length(MAX_BUNDLE_BYTES, "many bytes")?;
        let sum: [u8; 32] = c.array()?;
        let mut covered = bytes.get(..32).unwrap_or_default().to_vec();
        covered.extend_from_slice(c.bytes);
        if total != bytes.len() || sha256::digest(&covered) != sum {
            return Err(Refusal::new(
                Status::Corrupt,
                "the bundle is damaged: its checksum is wrong",
            ));
        }
        let mut out = Self {
            styles: Vec::new(),
            annotations: Vec::new(),
        };
        for _ in 0..styles {
            c.record(STYLE_PREFIX_SIZE, KIND_STYLE)?;
            let system = c.flag()?;
            let id = c.array()?;
            let n = c.length(MAX_RECORD_BYTES, "large a style")?;
            let archive = c.take(n)?.to_vec();
            out.styles.push(StyleRecord {
                id,
                system,
                archive,
            });
        }
        for _ in 0..annotations {
            c.record(ANNOTATION_PREFIX_SIZE, KIND_ANNOTATION)?;
            let overridden = c.flag()?;
            let (id, style) = (c.array()?, c.array()?);
            let n = c.length(MAX_RECORD_BYTES, "large an annotation")?;
            let archive = c.take(n)?.to_vec();
            out.annotations.push(AnnotationRecord {
                id,
                style,
                overridden,
                archive,
            });
        }
        if !c.bytes.is_empty() {
            return Err(Refusal::new(
                Status::Corrupt,
                "the bundle has bytes after its last record",
            ));
        }
        out.check_records()?;
        Ok(out)
    }

    /// As cpp/annotation_bundle.inc reads it.
    fn plan(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let blob = |out: &mut Vec<u8>, b: &[u8]| {
            out.extend((b.len() as u32).to_le_bytes());
            out.extend_from_slice(b);
        };
        out.extend((self.styles.len() as u32).to_le_bytes());
        for s in &self.styles {
            out.extend_from_slice(&s.id);
            out.push(u8::from(s.system));
            blob(&mut out, &s.archive);
        }
        out.extend((self.annotations.len() as u32).to_le_bytes());
        for a in &self.annotations {
            out.extend_from_slice(&a.id);
            out.extend_from_slice(&a.style);
            out.push(u8::from(a.overridden));
            blob(&mut out, &a.archive);
        }
        out
    }

    fn from_plan(bytes: &[u8]) -> Result<Self, Refusal> {
        let mut c = Cursor { bytes };
        let blob = |c: &mut Cursor| -> Result<Vec<u8>, Refusal> {
            let n = c.u32()? as usize;
            Ok(c.take(n)?.to_vec())
        };
        let mut out = Self {
            styles: Vec::new(),
            annotations: Vec::new(),
        };
        for _ in 0..c.u32()? {
            out.styles.push(StyleRecord {
                id: c.array()?,
                system: c.array::<1>()? != [0],
                archive: blob(&mut c)?,
            });
        }
        for _ in 0..c.u32()? {
            out.annotations.push(AnnotationRecord {
                id: c.array()?,
                style: c.array()?,
                overridden: c.array::<1>()? != [0],
                archive: blob(&mut c)?,
            });
        }
        out.check_records()?;
        Ok(out)
    }
}

fn admit_model(model: &[u8]) -> Result<(), Refusal> {
    if model.len() > MAX_MODEL_BYTES {
        return Err(Refusal::new(Status::Limit, "the .3dm archive is too large"));
    }
    Ok(())
}

/// The annotations `ids` of the `.3dm` archive `model`, with their dimension styles.
pub fn extract(model: &[u8], ids: &[Uuid]) -> Result<Bundle, Refusal> {
    admit_model(model)?;
    if ids.len() > MAX_ANNOTATIONS {
        return Err(Refusal::new(Status::Limit, "too many annotations"));
    }
    let mut seen = HashSet::new();
    if ids.is_empty() || !ids.iter().all(|id| *id != [0; 16] && seen.insert(*id)) {
        return Err(Refusal::new(
            Status::Invalid,
            "a bundle needs annotation ids, each once",
        ));
    }
    Bundle::from_plan(&ffi::annotation_bundle_extract(model, ids).map_err(Refusal::native)?)
}

/// Checks a bundle by itself: its records, and that openNURBS reads every style and
/// annotation as what the bundle says it is.
pub fn validate(bundle: &Bundle) -> Result<(), Refusal> {
    bundle.check_records()?;
    ffi::annotation_bundle_check(&bundle.plan()).map_err(Refusal::native)
}

/// A new archive of `model` in which the annotations of `bundle` stand in the place of those
/// with their ids. They keep the model's attributes (layer, name); a dimension style the
/// model lacks is added; every other annotation and style is checked to be as it was.
pub fn replace(model: &[u8], bundle: &Bundle) -> Result<Vec<u8>, Refusal> {
    admit_model(model)?;
    bundle.check_records()?;
    ffi::annotation_bundle_replace(model, &bundle.plan()).map_err(Refusal::native)
}
