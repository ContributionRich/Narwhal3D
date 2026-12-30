// SPDX-License-Identifier: GPL-3.0-or-later
//! `.narwhal` open/save: the app's container (narwhal3d/narwhal_document.py) through
//! `narwhal-document-core`. `document.3dm` goes through the openNURBS writer; every exact
//! master (`masters/<uuid>.brep`, OCCT BinTools) is carried byte for byte with its manifest
//! record and checked by SHA-256 on open. This crate never decodes or re-measures a master:
//! a master the opened file did not hold (no OCCT-measured record) is refused by name.
use crate::{
    Document, Error, Id, Master, Result, ANALYTIC_MASTER, MASTER_DIGEST_KEY, REPRESENTATION_KEY,
};
use narwhal_document_core::{container, sha256 as sha};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const FORMAT: &str = "Narwhal 3D Document";
const MASTER_ENCODING: &str = "OCCT BinTools";
const MAX_MANIFEST: u64 = 16 * 1024 * 1024;
const MAX_MASTER: u64 = 256 * 1024 * 1024;

/// The opened file's manifest fields other than `masters` (format, schema, summary codec,
/// OCCT version, BinTools format ...), written back unchanged.
#[derive(Clone, Debug, PartialEq)]
pub struct NarwhalContract(pub Map<String, Value>);

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    sha::digest(bytes)
}

pub(crate) fn hex(bytes: &[u8; 32]) -> String {
    hex_sha(bytes)
}

fn hex_sha(bytes: &[u8; 32]) -> String {
    sha::hex(bytes)
}

struct Scratch(PathBuf);
impl Scratch {
    fn path(tag: &str) -> Result<Self> {
        let p = std::env::temp_dir().join(format!(
            "narwhal-hostdoc-{tag}-{}",
            Id::new_random().to_uuid_string()
        ));
        Ok(Scratch(p))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn io(what: &str, e: impl std::fmt::Display) -> Error {
    Error::new(format!("{what}: {e}"))
}

impl Document {
    /// Open a `.narwhal`: unpack (validated), read document.3dm, attach each master after
    /// checking its SHA-256 against the manifest and the object's digest user string.
    pub fn open_narwhal(path: &Path) -> Result<Self> {
        let scratch = Scratch::path("open")?;
        container::unpack(path, &scratch.0)
            .map_err(|e| io("the container cannot be unpacked", e))?;
        let manifest_path = scratch.0.join("manifest.json");
        let size = std::fs::metadata(&manifest_path)
            .map_err(|e| io("manifest.json", e))?
            .len();
        if size > MAX_MANIFEST {
            return Err(Error::new("native document manifest exceeds 16 MiB"));
        }
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(&manifest_path).map_err(|e| io("manifest.json", e))?,
        )
        .map_err(|e| io("manifest.json is not JSON", e))?;
        let Value::Object(mut manifest) = manifest else {
            return Err(Error::new("manifest.json is not an object"));
        };
        if manifest.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(Error::new("not a Narwhal 3D Document"));
        }
        match manifest.get("schema").and_then(Value::as_u64) {
            Some(1 | 2) => {}
            _ => return Err(Error::new("unsupported .narwhal schema")),
        }
        if manifest.get("master_encoding").and_then(Value::as_str) != Some(MASTER_ENCODING) {
            return Err(Error::new("unsupported master encoding"));
        }
        let member = manifest
            .get("document_member")
            .and_then(Value::as_str)
            .unwrap_or("document.3dm")
            .to_owned();
        if member.contains('/') || member.contains('\\') || member == ".." {
            return Err(Error::new("invalid document member"));
        }
        let masters = match manifest.remove("masters") {
            Some(Value::Array(m)) => m,
            _ => return Err(Error::new("manifest has no masters list")),
        };
        let mut doc = Document::open_3dm(&scratch.0.join(&member))?;
        for record in masters {
            let Value::Object(mut record) = record else {
                return Err(Error::new("a master record is not an object"));
            };
            let take = |r: &mut Map<String, Value>, k: &str| match r.remove(k) {
                Some(Value::String(s)) => Ok(s),
                _ => Err(Error::new(format!("a master record has no {k}"))),
            };
            let object_id = take(&mut record, "object_id")?;
            let member = take(&mut record, "member")?;
            let digest = take(&mut record, "sha256")?;
            let id = Id::parse_uuid(&object_id)
                .ok_or_else(|| Error::new("a master names an invalid object id"))?;
            if member != format!("masters/{object_id}.brep") {
                return Err(Error::new(format!(
                    "master {object_id} has an unexpected member {member:?}"
                )));
            }
            let file = scratch.0.join(&member);
            let len = std::fs::metadata(&file)
                .map_err(|e| io(&format!("master {object_id}"), e))?
                .len();
            if len == 0 || len > MAX_MASTER {
                return Err(Error::new(format!(
                    "exact master {object_id} has unsupported size {len}"
                )));
            }
            let bytes: Arc<[u8]> = std::fs::read(&file)
                .map_err(|e| io(&format!("master {object_id}"), e))?
                .into();
            let sha = sha256(&bytes);
            if hex_sha(&sha) != digest {
                return Err(Error::new(format!(
                    "master {object_id} does not match its SHA-256"
                )));
            }
            let object = doc
                .objects
                .get_mut(&id)
                .ok_or_else(|| Error::new(format!("master {object_id} names no object")))?;
            if object.geometry.user_string(MASTER_DIGEST_KEY) != Some(digest.as_str()) {
                return Err(Error::new(format!(
                    "object {object_id} is not bound to its master's digest"
                )));
            }
            if object.master.is_some() {
                return Err(Error::new(format!("object {object_id} has two masters")));
            }
            doc.ref_bytes.insert(digest.clone(), bytes.clone());
            object.master = Some(Master {
                bintools: bytes,
                sha256: sha,
                summary: Arc::new(record),
            });
        }
        doc.contract = Some(NarwhalContract(manifest));
        doc.path = Some(path.to_path_buf());
        Ok(doc)
    }

    /// Save a `.narwhal`. Refuses (by name, writing nothing) an object whose representation
    /// tag and master disagree. A document not opened from a `.narwhal` gets the contract the
    /// app writes with the bundled kernel (OCCT 8.0.1, BinTools format 4, schema1-v1).
    pub fn save_narwhal(&mut self, path: &Path) -> Result<()> {
        let (snapshot, contract) = self.narwhal_snapshot()?;
        let preview_error = snapshot.write(path)?;
        self.narwhal_saved(path, self.edit_state(), contract, preview_error);
        Ok(())
    }

    /// Records a `.narwhal` written from a [`Document::narwhal_snapshot`] taken at edit
    /// state `state` (e.g. by a background Save): the document's file becomes `path`, saved
    /// AS OF `state` -- still modified when edited since, unmodified again when Undo
    /// returns to it (today's save_queue `_mark_saved_as_staged`).
    pub fn narwhal_saved(
        &mut self,
        path: &Path,
        state: u64,
        contract: NarwhalContract,
        preview_error: Option<String>,
    ) {
        self.preview_error = preview_error;
        self.path = Some(path.to_path_buf());
        self.mark_saved(state);
        self.contract = Some(contract);
    }

    /// Everything a `.narwhal` save needs, taken cheaply on the owning thread: the save plan,
    /// the masters (shared, not copied), the manifest and the preview. [`NarwhalSnapshot::write`]
    /// then serialises and writes on any thread while the document keeps changing.
    pub fn narwhal_snapshot(&self) -> Result<(NarwhalSnapshot, NarwhalContract)> {
        let mut contract = self.contract.clone().unwrap_or_else(default_contract);
        let mut records = Vec::new();
        let mut masters = Vec::new();
        let (overrides, refs_kept) = self.save_overrides(true)?;
        // narwhal_document: schema 2 only when a native_master_ref is actually kept.
        contract.0.insert(
            "schema".into(),
            Value::from(if refs_kept > 0 { 2 } else { 1 }),
        );
        for object in self.objects() {
            let name = if object.attributes.name.is_empty() {
                "(unnamed)"
            } else {
                &object.attributes.name
            };
            let declared = object.geometry.user_string(REPRESENTATION_KEY);
            let Some(master) = &object.master else {
                if declared == Some(ANALYTIC_MASTER) {
                    return Err(Error::new(format!(
                        "{name} claims an exact master but none is registered"
                    )));
                }
                continue;
            };
            // #1614: an adopted master's tag is written by save_overrides above.
            if declared != Some(ANALYTIC_MASTER) && !self.adopted_unchanged(object) {
                return Err(Error::new(format!(
                    "{name} has an exact master but declares {declared:?}"
                )));
            }
            let uuid = object.id.to_uuid_string();
            let member = format!("masters/{uuid}.brep");
            let digest = hex_sha(&master.sha256);
            let mut record = (*master.summary).clone();
            record.insert("object_id".into(), Value::String(uuid));
            record.insert("member".into(), Value::String(member.clone()));
            record.insert("sha256".into(), Value::String(digest));
            records.push(Value::Object(record));
            masters.push((member, master.bintools.clone(), master.sha256));
        }
        let member = contract
            .0
            .get("document_member")
            .and_then(Value::as_str)
            .unwrap_or("document.3dm")
            .to_owned();
        let mut manifest = contract.0.clone();
        manifest.insert("masters".into(), Value::Array(records));
        let mut text =
            serde_json::to_vec(&Value::Object(manifest)).map_err(|e| io("manifest", e))?;
        text.push(b'\n');
        if text.len() as u64 > MAX_MANIFEST {
            return Err(Error::new("native document manifest exceeds 16 MiB"));
        }
        let snapshot = NarwhalSnapshot {
            native: self.native.clone(),
            plan: crate::codec::save_plan(self, &overrides),
            masters,
            manifest: text,
            member,
            preview: self.preview_image(),
        };
        Ok((snapshot, contract))
    }

    /// Attach the contract of another `.narwhal` (e.g. to save a document opened as .3dm).
    pub fn set_narwhal_contract(&mut self, contract: NarwhalContract) {
        self.contract = Some(contract);
    }
}

/// The manifest fields the app writes with the bundled kernel (MEASURED in its own saves).
pub fn default_contract() -> NarwhalContract {
    let mut m = Map::new();
    m.insert("format".into(), Value::from(FORMAT));
    m.insert("schema".into(), Value::from(1));
    m.insert("summary_codec".into(), Value::from("schema1-v1"));
    m.insert("document_member".into(), Value::from("document.3dm"));
    m.insert("master_encoding".into(), Value::from(MASTER_ENCODING));
    m.insert("occt_version".into(), Value::from("8.0.1.0"));
    m.insert(
        "bintools_format".into(),
        Value::from(crate::occt::DEFAULT_BINTOOLS_FORMAT),
    );
    NarwhalContract(m)
}

/// A `.narwhal` save taken on the document's thread ([`Document::narwhal_snapshot`]); it is
/// `Send` and writes the file on any thread without touching the document.
pub struct NarwhalSnapshot {
    native: Arc<crate::ffi::Model>,
    plan: Vec<u8>,
    masters: Vec<(String, Arc<[u8]>, [u8; 32])>,
    manifest: Vec<u8>,
    member: String,
    preview: Option<narwhal_document_core::png::Rgba>,
}

impl NarwhalSnapshot {
    /// Serialise and write the container to `path` (temporary staging, then packed). Returns
    /// a note when the preview image had to be omitted.
    pub fn write(&self, path: &Path) -> Result<Option<String>> {
        let scratch = Scratch::path("save")?;
        std::fs::create_dir_all(scratch.0.join("masters")).map_err(|e| io("staging", e))?;
        for (member, bytes, digest) in &self.masters {
            if sha256(bytes) != *digest {
                return Err(Error::new(format!(
                    "{member}: master bytes do not match their SHA-256"
                )));
            }
            std::fs::write(scratch.0.join(member), bytes).map_err(|e| io("staging a master", e))?;
        }
        let document = scratch.0.join(&self.member);
        self.native.save(&self.plan, &document, &document)?;
        let mut note = None;
        if let Some(image) = &self.preview {
            if let Err(e) = crate::preview::embed_preview(&document, image) {
                note = Some(format!("preview image omitted: {e}"));
            }
        }
        std::fs::write(scratch.0.join("manifest.json"), &self.manifest)
            .map_err(|e| io("staging the manifest", e))?;
        container::pack(&scratch.0, path).map_err(|e| io("the container cannot be written", e))?;
        Ok(note)
    }
}
