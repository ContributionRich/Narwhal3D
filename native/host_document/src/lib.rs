// SPDX-License-Identifier: GPL-3.0-or-later
//! The native host's document model.
//!
//! * Objects with stable 16-byte ids (the openNURBS object UUID), in file order.
//! * Layers (id, name, parent, colour, visible, locked).
//! * Attributes the host edits (layer, name, mode, visibility, colour, user strings);
//!   everything else in an object's attributes is carried untouched.
//! * EXACT geometry payloads: an object's geometry is either the object exactly as the
//!   opened file holds it ([`Payload::Source`]) or a complete openNURBS archive
//!   ([`Payload::Archive`]) -- NURBS curves, NURBS surfaces, breps, anything openNURBS
//!   holds. Nothing here tessellates; display meshes belong to the renderer.
//! * The app's exact OCCT masters ([`Master`]: BinTools bytes, SHA-256 and the manifest
//!   record) and recipes (the `Narwhal3D:Recipe` geometry user string, carried inside the
//!   exact archive).
//! * ONE Undo/Redo history: a [`Transaction`] is one command; commit records exactly one
//!   record (none when nothing changed), cancel or drop records nothing and restores the
//!   document.
//! * Selection state (not part of the history, as in Rhino; Undo deselects what it removes).
//! * Open/save `.3dm` ([`Document::open_3dm`], [`Document::save_3dm`]) through the pinned
//!   openNURBS ONX_Model reader/writer -- "write what was read", the qualified native save
//!   -- and `.narwhal` ([`Document::open_narwhal`], [`Document::save_narwhal`]) through
//!   `narwhal-document-core`'s container, masters carried byte for byte.
#![deny(unsafe_code)]

mod codec;
mod ffi;
mod history;
mod narwhal;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use codec::geometry_facts;

/// Signed volume of an exact brep archive whose faces are all untrimmed surfaces
/// (positive = outward faces). Trimmed faces are refused: not implemented.
pub fn brep_signed_volume(bytes: &[u8]) -> Result<f64> {
    let b = ffi::signed_volume(bytes)?;
    let a: [u8; 8] = b.as_slice().try_into().map_err(|_| Error::new("malformed volume"))?;
    Ok(f64::from_ne_bytes(a))
}
pub use history::{Record, Transaction};
pub use narwhal::NarwhalContract;

/// The app's geometry user-string keys (narwhal3d/kernel/__init__.py, narwhal_document.py).
pub const MASTER_KEY: &str = "Narwhal3D:KernelShape";
pub const RECIPE_KEY: &str = "Narwhal3D:Recipe";
pub const REPRESENTATION_KEY: &str = "Narwhal3D:Representation";
pub const ANALYTIC_MASTER: &str = "analytic-master";
pub const MASTER_DIGEST_KEY: &str = "Narwhal3D:NativeMasterSHA256";

/// Is the openNURBS glue linked? Without it open/save/geometry calls fail by name.
pub fn opennurbs_available() -> bool {
    ffi::available()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);
impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
    pub fn message(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// A stable object or layer id (the openNURBS UUID bytes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Id(pub [u8; 16]);
impl Id {
    pub const NIL: Id = Id([0; 16]);
    /// A fresh random (version 4) id.
    pub fn new_random() -> Id {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut out = [0u8; 16];
        for half in 0..2 {
            let mut h = RandomState::new().build_hasher();
            h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()));
            out[half * 8..half * 8 + 8].copy_from_slice(&h.finish().to_le_bytes());
        }
        // openNURBS stores Data1..3 little-endian; the version nibble lives in Data3's high byte.
        out[7] = (out[7] & 0x0f) | 0x40;
        out[8] = (out[8] & 0x3f) | 0x80;
        Id(out)
    }
    /// The canonical text form openNURBS and rhino3dm print.
    pub fn to_uuid_string(&self) -> String {
        let b = &self.0;
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
        )
    }
    pub fn parse_uuid(text: &str) -> Option<Id> {
        let hex: String = text.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || text.len() != 36 {
            return None;
        }
        let mut v = [0u8; 16];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Id([v[3], v[2], v[1], v[0], v[5], v[4], v[7], v[6], v[8], v[9], v[10], v[11], v[12], v[13], v[14], v[15]]))
    }
}
impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_uuid_string())
    }
}

/// Exact payload: as the opened file holds it, or a complete openNURBS archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Source,
    Archive(Arc<[u8]>),
}

/// RGBA, alpha 255 = opaque.
pub type Color = [u8; 4];

#[derive(Clone, Debug, PartialEq)]
pub struct Attributes {
    pub layer: Id,
    pub name: String,
    /// ON::object_mode (0 normal, 1 hidden, 2 locked, ...).
    pub mode: u8,
    pub visible: bool,
    /// ON::object_color_source (0 layer, 1 object, ...).
    pub color_source: u8,
    pub color: Color,
    pub user_strings: Vec<(String, String)>,
    /// The attribute record the edited fields above are applied onto.
    pub base: Payload,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    /// openNURBS class name (ON_NurbsCurve, ON_Brep, ON_Extrusion, ...).
    pub class: String,
    /// Geometry user strings (recipe, master key, representation tag ...), as in the payload.
    pub user_strings: Vec<(String, String)>,
    pub payload: Payload,
}
impl Geometry {
    pub fn user_string(&self, key: &str) -> Option<&str> {
        self.user_strings.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    pub fn recipe(&self) -> Option<&str> {
        self.user_string(RECIPE_KEY)
    }
}

/// An exact OCCT master as the app stores it in `.narwhal` (`masters/<uuid>.brep`).
#[derive(Clone, Debug, PartialEq)]
pub struct Master {
    /// OCCT BinTools bytes, carried byte for byte (never decoded here).
    pub bintools: Arc<[u8]>,
    pub sha256: [u8; 32],
    /// The manifest's shape summary (wrapper_type, shape_enum, airtight, face_types,
    /// bounds, volume) measured by OCCT when the master was saved; object_id/member/sha256
    /// are rewritten on save.
    pub summary: Arc<serde_json::Map<String, serde_json::Value>>,
}

impl Master {
    /// A master from its exact bytes and the OCCT-measured manifest summary.
    pub fn new(bintools: Arc<[u8]>, summary: serde_json::Map<String, serde_json::Value>) -> Self {
        let sha256 = narwhal::sha256(&bintools);
        Master { bintools, sha256, summary: Arc::new(summary) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: Id,
    pub attributes: Attributes,
    pub geometry: Geometry,
    pub master: Option<Master>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: Id,
    pub name: String,
    pub parent: Id,
    pub color: Color,
    pub visible: bool,
    pub locked: bool,
}

/// The document. Mutate only through a [`Transaction`].
pub struct Document {
    native: ffi::Model,
    path: Option<PathBuf>,
    units: u32,
    tolerance: f64,
    layers: Vec<Layer>,
    order: Vec<Id>,
    objects: HashMap<Id, Object>,
    /// What the opened file holds: compared at save to decide what is unchanged.
    base_objects: HashMap<Id, Attributes>,
    base_layers: HashMap<Id, Layer>,
    selection: BTreeSet<Id>,
    history: history::History,
    revision: u64,
    changed: BTreeSet<Id>,
    modified: bool,
    contract: Option<NarwhalContract>,
}

impl Document {
    /// A new empty document with the default layer (openNURBS `AddDefaultLayer`).
    pub fn new() -> Result<Self> {
        let native = ffi::Model::new()?;
        let mut doc = Self::from_native(native, None)?;
        doc.base_layers.clear();   // nothing is on disk yet: every layer is new at save
        Ok(doc)
    }

    /// Open a `.3dm` through openNURBS.
    pub fn open_3dm(path: &Path) -> Result<Self> {
        let native = ffi::Model::open(path)?;
        Self::from_native(native, Some(path.to_path_buf()))
    }

    fn from_native(native: ffi::Model, path: Option<PathBuf>) -> Result<Self> {
        let export = codec::parse_export(&native.export()?)?;
        let mut doc = Document {
            native,
            path,
            units: export.units,
            tolerance: export.tolerance,
            layers: export.layers.clone(),
            order: Vec::new(),
            objects: HashMap::new(),
            base_objects: HashMap::new(),
            base_layers: export.layers.iter().map(|l| (l.id, l.clone())).collect(),
            selection: BTreeSet::new(),
            history: history::History::new(1000),
            revision: 0,
            changed: BTreeSet::new(),
            modified: false,
            contract: None,
        };
        for object in export.objects {
            if doc.objects.contains_key(&object.id) {
                return Err(Error::new(format!("duplicate object id {:?}", object.id)));
            }
            doc.base_objects.insert(object.id, object.attributes.clone());
            doc.order.push(object.id);
            doc.objects.insert(object.id, object);
        }
        Ok(doc)
    }

    /// Save `.3dm` (openNURBS version 8). Unchanged objects are written exactly as read.
    pub fn save_3dm(&mut self, path: &Path) -> Result<()> {
        self.write_3dm(path, &HashMap::new())?;
        self.path = Some(path.to_path_buf());
        self.modified = false;
        Ok(())
    }

    /// `overrides`: geometry payloads to write instead of the document's (save-only edits).
    pub(crate) fn write_3dm(&self, path: &Path, overrides: &HashMap<Id, Arc<[u8]>>) -> Result<()> {
        let plan = codec::save_plan(self, overrides);
        self.native.save(&plan, path)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    /// openNURBS ON::LengthUnitSystem value and absolute tolerance.
    pub fn units(&self) -> (u32, f64) {
        (self.units, self.tolerance)
    }
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }
    pub fn layer(&self, id: Id) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }
    /// Object ids in document order.
    pub fn object_ids(&self) -> &[Id] {
        &self.order
    }
    pub fn object(&self, id: Id) -> Option<&Object> {
        self.objects.get(&id)
    }
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.order.iter().map(|id| &self.objects[id])
    }
    /// Incremented by every applied change (commit, cancel, undo, redo).
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Ids (objects and layers) changed since the last call: what the display re-reads.
    pub fn take_changed(&mut self) -> Vec<Id> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }
    /// Changed since open/save?
    pub fn is_modified(&self) -> bool {
        self.modified
    }
    pub fn narwhal_contract(&self) -> Option<&NarwhalContract> {
        self.contract.as_ref()
    }

    /// The exact openNURBS archive of an object's geometry (materialized from the opened
    /// file when the payload is [`Payload::Source`]).
    pub fn geometry_archive(&self, id: Id) -> Result<Arc<[u8]>> {
        let object = self.objects.get(&id).ok_or_else(|| Error::new("no such object"))?;
        match &object.geometry.payload {
            Payload::Archive(bytes) => Ok(bytes.clone()),
            Payload::Source => Ok(self.native.object_archive(&id.0, false)?.into()),
        }
    }
    fn attributes_archive(&self, id: Id) -> Result<Arc<[u8]>> {
        let object = self.objects.get(&id).ok_or_else(|| Error::new("no such object"))?;
        match &object.attributes.base {
            Payload::Archive(bytes) => Ok(bytes.clone()),
            Payload::Source => Ok(self.native.object_archive(&id.0, true)?.into()),
        }
    }

    /// A new object (fresh id) on `layer` from an exact geometry archive.
    pub fn new_object(&self, geometry: Arc<[u8]>, layer: Id) -> Result<Object> {
        if self.layer(layer).is_none() {
            return Err(Error::new("no such layer"));
        }
        let info = codec::parse_geometry_info(&ffi::geometry_info(&geometry)?)?;
        Ok(Object {
            id: Id::new_random(),
            attributes: Attributes {
                layer,
                name: String::new(),
                mode: 0,
                visible: true,
                color_source: 0,
                color: [0, 0, 0, 255],
                user_strings: Vec::new(),
                base: Payload::Archive(ffi::default_attributes()?.into()),
            },
            geometry: Geometry { class: info.class, user_strings: info.user_strings, payload: Payload::Archive(geometry) },
            master: None,
        })
    }

    /// An exact copy with a fresh id (Copy, Paste). A master is copied byte for byte and
    /// re-keyed: a key resolves to one master only (narwhal3d/kernel: stale keys).
    pub fn duplicate_object(&self, id: Id) -> Result<Object> {
        let source = self.objects.get(&id).ok_or_else(|| Error::new("no such object"))?;
        let mut copy = source.clone();
        copy.id = Id::new_random();
        copy.attributes.base = Payload::Archive(self.attributes_archive(id)?);
        let mut bytes = self.geometry_archive(id)?;
        if copy.master.is_some() {
            let key = Id::new_random().to_uuid_string();
            bytes = ffi::set_user_string(&bytes, MASTER_KEY, Some(&key))?.into();
        }
        copy.geometry = geometry_from(bytes)?;
        Ok(copy)
    }

    /// The object with its geometry transformed EXACTLY (openNURBS `ON_Geometry::Transform`
    /// on the curve/surface/brep itself). `m` is row-major 4x4.
    /// An object with an OCCT master is refused: the master must follow its proxy (gate 5)
    /// and only the OCCT kernel can move it.
    pub fn transformed_object(&self, id: Id, m: &[f64; 16]) -> Result<Object> {
        let source = self.objects.get(&id).ok_or_else(|| Error::new("no such object"))?;
        if source.master.is_some() {
            return Err(Error::new(
                "not implemented yet: an exact OCCT master moves only through the OCCT kernel"));
        }
        let mut out = source.clone();
        out.geometry = geometry_from(ffi::transform(&self.geometry_archive(id)?, m)?.into())?;
        Ok(out)
    }

    /// The object with one geometry user string set (`Some`) or removed (`None`).
    pub fn with_geometry_user_string(&self, id: Id, key: &str, value: Option<&str>) -> Result<Object> {
        let mut out = self.objects.get(&id).ok_or_else(|| Error::new("no such object"))?.clone();
        out.geometry = geometry_from(ffi::set_user_string(&self.geometry_archive(id)?, key, value)?.into())?;
        Ok(out)
    }

    /// `object` (possibly not in the document) with a closed brep's faces pointing outward:
    /// flipped when a reflection left them inward. Additive (host_automation mirror).
    pub fn object_oriented_outward(&self, object: &Object) -> Result<Object> {
        let bytes = match &object.geometry.payload {
            Payload::Archive(b) => b.clone(),
            Payload::Source => self.geometry_archive(object.id)?,
        };
        let mut out = object.clone();
        out.geometry = geometry_from(ffi::orient_outward(&bytes)?.into())?;
        Ok(out)
    }

    /// `object` (possibly not yet in the document) with one geometry user string set or
    /// removed. Additive (host_automation's NarwhalAI tags on new objects).
    pub fn object_with_geometry_user_string(&self, object: &Object, key: &str, value: Option<&str>) -> Result<Object> {
        let bytes = match &object.geometry.payload {
            Payload::Archive(b) => b.clone(),
            Payload::Source => self.geometry_archive(object.id)?,
        };
        let mut out = object.clone();
        out.geometry = geometry_from(ffi::set_user_string(&bytes, key, value)?.into())?;
        Ok(out)
    }

    // ---- selection -------------------------------------------------------------------
    pub fn selection(&self) -> &BTreeSet<Id> {
        &self.selection
    }
    pub fn select(&mut self, id: Id, on: bool) -> bool {
        if on {
            self.objects.contains_key(&id) && self.selection.insert(id)
        } else {
            self.selection.remove(&id)
        }
    }
    pub fn select_all(&mut self) {
        self.selection = self.order.iter().copied().collect();
    }
    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    // ---- history ---------------------------------------------------------------------
    /// Begin one command. Commit records one Undo record; cancel or drop records nothing.
    pub fn begin(&mut self, name: &str) -> Transaction<'_> {
        Transaction::new(self, name)
    }
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }
    pub fn undo_name(&self) -> Option<&str> {
        self.history.undo_name()
    }
    pub fn redo_name(&self) -> Option<&str> {
        self.history.redo_name()
    }
    pub fn undo_count(&self) -> usize {
        self.history.undo_len()
    }
    pub fn undo(&mut self) -> Result<String> {
        history::undo(self)
    }
    pub fn redo(&mut self) -> Result<String> {
        history::redo(self)
    }
    pub fn set_undo_limit(&mut self, records: usize) {
        self.history.set_limit(records);
    }
}

pub(crate) fn geometry_from(bytes: Arc<[u8]>) -> Result<Geometry> {
    let info = codec::parse_geometry_info(&ffi::geometry_info(&bytes)?)?;
    Ok(Geometry { class: info.class, user_strings: info.user_strings, payload: Payload::Archive(bytes) })
}

/// Exact geometry builders (openNURBS objects, archived).
pub mod build {
    use super::{ffi, Error, Result};
    use std::sync::Arc;
    /// A NURBS curve: `cv` holds `count` points of `dim` (+1 weight when rational,
    /// homogeneous as openNURBS stores them); `knots` has order+count-2 values.
    pub fn nurbs_curve(dim: i32, rational: bool, order: i32, count: i32, cv: &[f64], knots: &[f64])
        -> Result<Arc<[u8]>> {
        let stride = (dim + rational as i32) as usize;
        if order < 2 || count < order || cv.len() != stride * count as usize
            || knots.len() != (order + count - 2) as usize {
            return Err(Error::new("NURBS curve data has the wrong size"));
        }
        Ok(ffi::nurbs_curve(dim, rational, order, count, cv, knots)?.into())
    }
    /// A 3-D NURBS surface; `cv` is u-major (`cv[(i*count_v + j)*stride]`).
    pub fn nurbs_surface(rational: bool, order: [i32; 2], count: [i32; 2], cv: &[f64], knots_u: &[f64],
        knots_v: &[f64]) -> Result<Arc<[u8]>> {
        let stride = 3 + rational as usize;
        if order.iter().any(|o| *o < 2) || count[0] < order[0] || count[1] < order[1]
            || cv.len() != stride * (count[0] * count[1]) as usize
            || knots_u.len() != (order[0] + count[0] - 2) as usize
            || knots_v.len() != (order[1] + count[1] - 2) as usize {
            return Err(Error::new("NURBS surface data has the wrong size"));
        }
        Ok(ffi::nurbs_surface(rational, order, count, cv, knots_u, knots_v)?.into())
    }
}

/// Test support: openNURBS-built fixtures and comparison records.
pub mod testing {
    use super::{ffi, Error, Id, Result};
    use std::collections::BTreeMap;
    use std::path::Path;
    /// Write the corpus-style fixture `.3dm` (layers, curves, surface, breps, user strings,
    /// recipe and master keys).
    pub fn write_fixture(path: &Path) -> Result<()> {
        ffi::write_fixture(path)
    }
    /// Canonical per-record comparison stream of a file (settings + every table, keyed by
    /// id; chunk CRCs and userdata copy counters zeroed; properties excluded).
    pub fn records(path: &Path) -> Result<Records> {
        parse_records(&ffi::records(path)?)
    }

    /// A file's comparison records: settings, and every table record keyed by
    /// (openNURBS component type, id).
    #[derive(Debug, PartialEq, Eq)]
    pub struct Records {
        pub settings: Vec<u8>,
        pub tables: BTreeMap<(u32, Id), Vec<u8>>,
    }
    /// openNURBS ON_ModelComponent::Type values used as table keys.
    pub const LAYER: u32 = 5;
    pub const MODEL_GEOMETRY: u32 = 12;

    fn parse_records(b: &[u8]) -> Result<Records> {
        let bad = || Error::new("malformed records");
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8]> {
            let s = b.get(at..at + n).ok_or_else(bad)?;
            at += n;
            Ok(s)
        };
        if take(4)? != b"NHR1" {
            return Err(bad());
        }
        let u32_of = |s: &[u8]| u32::from_le_bytes(s.try_into().unwrap());
        let n = u32_of(take(4)?) as usize;
        let settings = take(n)?.to_vec();
        let mut tables = BTreeMap::new();
        for _ in 0..16 {
            let kind = u32_of(take(4)?);
            let count = u32_of(take(4)?);
            for _ in 0..count {
                let id = Id(take(16)?.try_into().unwrap());
                let n = u32_of(take(4)?) as usize;
                if tables.insert((kind, id), take(n)?.to_vec()).is_some() {
                    return Err(Error::new("duplicate record key"));
                }
            }
        }
        Ok(Records { settings, tables })
    }
}
