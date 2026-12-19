//! Exact analytic master/recipe store: the authority behind every master key.
//!
//! A master key (`m-<uuid>`, written on a display proxy) resolves here to the exact
//! OCCT BinTools bytes of its shape, their SHA256, the shape's wrapper type and the
//! recipe tree JSON recorded for it. Python holds only master HANDLES (key plus
//! generation) and a decoded-shape cache keyed by `(key, generation)` that is consulted
//! only after this store confirms that exact pair; a cache miss decodes these bytes,
//! never a mesh.
//!
//! Keys are immutable: a live key never changes generation, so a stale key resolves
//! to NOTHING or to its own exact bytes, never to another shape. History integration
//! is copy-on-write: a snapshot shares the current table in O(1) and a restore
//! reinstates the named keys' exact entries, so Undo/Redo does not depend on the
//! Python cache still holding them. Bytes are opaque here; OCCT stays the kernel.
//!
//! OBJECT IDENTITY (ABI2). A document object (16-byte UUID) is bound to the master
//! handle `(key, generation)` its geometry names. The binding map is captured in the
//! same copy-on-write snapshot as the entries, so one Undo record restores both:
//! an object the snapshot held comes back bound to its exact entry, and an object it
//! did not hold comes back UNBOUND. A copy binds the same immutable handle; it stays
//! independent because a changed object is always rebound to a NEW key, never by
//! rewriting the shared entry. A key still bound by a live object is never dropped,
//! and a binding whose entry is gone or has another generation resolves to nothing.
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, OnceLock},
};

// OURS: admission bounds (process-wide). Keys are short ASCII identifiers.
const MAX_KEY: usize = 256;
const MAX_WRAPPER: usize = 64;
const MAX_ENTRIES: usize = 4_000_000;
const MAX_SNAPSHOTS: usize = 200_000;
const MAX_DATA: usize = 4 << 30;
const MAX_RECIPE: usize = 256 << 20;
const MAX_KEY_LIST: usize = 1 << 30;

/// Status codes shared by every `narwhal_master_store_*_v1` call.
pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const GENERATION_MISMATCH: i32 = 2;
pub const INVALID: i32 = 3;
pub const EXISTS: i32 = 4;
pub const LIMIT: i32 = 5;
pub const CORRUPT: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
/// `drop` refused: a live document object is still bound to this key.
pub const BOUND: i32 = 9;
/// A rollback token used through the history/snapshot route, or a history capture
/// used through the rollback route: each capture has exactly one owner and route.
pub const ROLLBACK_SCOPE: i32 = 13;
// OURS: bound on simultaneously open rollback scopes (commands nest a handful).
const MAX_ROLLBACKS: usize = 4096;

/// A document object's identity: its UUID's 16 bytes (never the nil UUID).
pub type ObjectId = [u8; 16];
const MAX_OBJECT_LIST: usize = 1 << 30;

#[derive(Debug)]
pub(crate) struct Entry {
    generation: u64,
    data: Arc<[u8]>,
    sha256: [u8; 32],
    wrapper: Arc<str>,
    recipe: Option<Arc<str>>,
}

impl Entry {
    /// Exact nonzero generation of this immutable master entry.
    pub(crate) fn read_lease_generation(&self) -> u64 {
        self.generation
    }

    /// Exact BinTools payload bytes of this immutable master entry.
    pub(crate) fn read_lease_data(&self) -> &[u8] {
        &self.data
    }

    /// Stored SHA-256 digest of `data`.
    pub(crate) fn read_lease_sha256(&self) -> &[u8; 32] {
        &self.sha256
    }

    /// Shape wrapper type name of this master entry.
    pub(crate) fn read_lease_wrapper(&self) -> &str {
        &self.wrapper
    }

    /// Optional recipe JSON object frozen on this entry.
    pub(crate) fn read_lease_recipe(&self) -> Option<&str> {
        self.recipe.as_deref()
    }
}

type Table = HashMap<Arc<str>, Arc<Entry>>;

/// The master handle a document object is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    key: Arc<str>,
    generation: u64,
}

type Objects = HashMap<ObjectId, Binding>;

/// One copy-on-write capture: the entry table and the object bindings together.
#[derive(Clone)]
pub(crate) struct Capture {
    table: Arc<Table>,
    objects: Arc<Objects>,
}

/// OURS (#631): one captured object binding plus an immutable pin on its exact
/// entry. Cloned `Arc`s keep the entry bytes, wrapper and recipe alive for as
/// long as the pin is held, independent of the live table and of the snapshot
/// that produced it.
pub(crate) struct PinnedBinding {
    pub(crate) object: ObjectId,
    pub(crate) key: Arc<str>,
    pub(crate) generation: u64,
    pub(crate) data: Arc<[u8]>,
    pub(crate) sha256: [u8; 32],
    pub(crate) wrapper: Arc<str>,
    pub(crate) recipe: Option<Arc<str>>,
    /// The exact captured entry itself, so applying the delta reinstates the very
    /// `Arc` the capture holds (never an equal copy).
    pub(crate) entry: Arc<Entry>,
}

/// Immutable pin of one generation-checked `master_store` entry.
pub(crate) struct PinnedStoreEntry {
    pub(crate) data: Arc<[u8]>,
    pub(crate) sha256: [u8; 32],
    pub(crate) wrapper: Arc<str>,
    pub(crate) recipe: Option<Arc<str>>,
}

/// The live bindings a delta was prepared against: shared, so any later change to
/// them copies on write and is detected as STALE by pointer identity.
pub(crate) type BindingBasis = Arc<Objects>;

impl Capture {
    /// Read-only view of every captured binding with its exact entry pinned,
    /// sorted by object UUID. A binding whose entry is missing or at another
    /// generation is CORRUPT (the same check `restore_objects` performs).
    pub(crate) fn binding_restore_delta_view(&self) -> Result<Vec<PinnedBinding>, i32> {
        let mut pins = Vec::with_capacity(self.objects.len());
        for (id, binding) in self.objects.iter() {
            let entry = self.table.get(&binding.key).ok_or(CORRUPT)?;
            if entry.generation != binding.generation {
                return Err(CORRUPT);
            }
            pins.push(PinnedBinding {
                object: *id,
                key: binding.key.clone(),
                generation: entry.generation,
                data: entry.data.clone(),
                sha256: entry.sha256,
                wrapper: entry.wrapper.clone(),
                recipe: entry.recipe.clone(),
                entry: entry.clone(),
            });
        }
        pins.sort_by_key(|pin| pin.object);
        Ok(pins)
    }
}

#[derive(Default)]
pub(crate) struct Store {
    table: Arc<Table>,
    objects: Arc<Objects>,
    snapshots: HashMap<u64, Capture>,
    /// Open command-rollback scopes, oldest first. Each names a capture in
    /// `snapshots` that only the rollback route may restore or release.
    rollbacks: Vec<u64>,
    next_generation: u64,
    next_snapshot: u64,
    /// The object-registry owner whose document edits drive the bindings (0: none).
    /// Exactly one document writes the bindings: a candidate model shares its UUIDs.
    binding_holder: u64,
    /// The published document (A1 step 5), set by the host's document switch:
    /// None while no application state exists (headless: the most recently edited
    /// document claims the bindings), Some(0) when the published document has no
    /// registry, else that document's registry owner, the only one that may claim.
    designated: Option<u64>,
}

/// Which part a registry owner plays in the bindings ([`Store::binding_role`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingRole {
    /// It holds the bindings.
    Owner,
    /// It does not hold them but may claim them (it is the published document, or
    /// no document is published and it is the most recently edited one).
    Claim,
    /// Another document is published: it never claims, even while it still holds
    /// the bindings from before the switch.
    Other,
}

fn valid_object(object: &[u8]) -> Option<ObjectId> {
    let id: ObjectId = object.try_into().ok()?;
    (id != [0; 16]).then_some(id)
}

fn valid_key(key: &[u8]) -> Option<&str> {
    if key.is_empty() || key.len() > MAX_KEY {
        return None;
    }
    let text = std::str::from_utf8(key).ok()?;
    text.bytes().all(|b| b.is_ascii_graphic()).then_some(text)
}

fn digest(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

impl Store {
    pub(crate) fn put(
        &mut self,
        key: &[u8],
        data: &[u8],
        wrapper: &[u8],
    ) -> Result<(u64, [u8; 32]), i32> {
        let key = valid_key(key).ok_or(INVALID)?;
        if data.is_empty() || data.len() > MAX_DATA {
            return Err(if data.is_empty() { INVALID } else { LIMIT });
        }
        let wrapper = valid_key(wrapper)
            .filter(|w| w.len() <= MAX_WRAPPER)
            .ok_or(INVALID)?;
        if self.table.contains_key(key) {
            return Err(EXISTS);
        }
        if self.table.len() >= MAX_ENTRIES {
            return Err(LIMIT);
        }
        let generation = self.next_generation.checked_add(1).ok_or(LIMIT)?;
        let sha256 = digest(data);
        let entry = Entry {
            generation,
            data: Arc::from(data),
            sha256,
            wrapper: Arc::from(wrapper),
            recipe: None,
        };
        Arc::make_mut(&mut self.table).insert(Arc::from(key), Arc::new(entry));
        self.next_generation = generation;
        Ok((generation, sha256))
    }

    pub(crate) fn entry(&self, key: &[u8]) -> Result<&Arc<Entry>, i32> {
        let key = valid_key(key).ok_or(INVALID)?;
        self.table.get(key).ok_or(ABSENT)
    }

    fn checked(&self, key: &[u8], expected: u64) -> Result<&Arc<Entry>, i32> {
        let entry = self.entry(key)?;
        if expected != 0 && entry.generation != expected {
            return Err(GENERATION_MISMATCH);
        }
        Ok(entry)
    }

    /// Bind (or clear, with an empty recipe) the recipe tree of a live entry.
    /// The generation is unchanged: it names the exact shape bytes, not the recipe.
    pub(crate) fn set_recipe(
        &mut self,
        key: &[u8],
        expected: u64,
        recipe: &[u8],
    ) -> Result<(), i32> {
        if recipe.len() > MAX_RECIPE {
            return Err(LIMIT);
        }
        let recipe = if recipe.is_empty() {
            None
        } else {
            let text = std::str::from_utf8(recipe).map_err(|_| INVALID)?;
            // A recipe is a JSON object tree; reject anything else at the boundary.
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(serde_json::Value::Object(_)) => Some(Arc::from(text)),
                _ => return Err(INVALID),
            }
        };
        let current = self.checked(key, expected)?;
        let replacement = Entry {
            generation: current.generation,
            data: current.data.clone(),
            sha256: current.sha256,
            wrapper: current.wrapper.clone(),
            recipe,
        };
        let name = valid_key(key).ok_or(INVALID)?;
        Arc::make_mut(&mut self.table).insert(Arc::from(name), Arc::new(replacement));
        Ok(())
    }

    /// Exact bytes of one part, verified against the stored SHA256 for the data part.
    pub(crate) fn read(&self, key: &[u8], part: u32, expected: u64) -> Result<Vec<u8>, i32> {
        let entry = self.checked(key, expected)?;
        match part {
            0 => {
                if digest(&entry.data) != entry.sha256 {
                    return Err(CORRUPT);
                }
                Ok(entry.data.to_vec())
            }
            1 => Ok(entry.wrapper.as_bytes().to_vec()),
            2 => entry
                .recipe
                .as_ref()
                .map(|r| r.as_bytes().to_vec())
                .ok_or(ABSENT),
            _ => Err(INVALID),
        }
    }

    /// Validate bounded key, exact nonzero expected generation, pinned-byte
    /// budget, and stored data SHA256 under the store mutex, then clone the
    /// existing `Arc<Entry>` for a sibling read lease without copying payload bytes.
    pub(crate) fn acquire_read_lease_entry(
        &self,
        key: &[u8],
        expected: u64,
        max_pinned_bytes: u64,
    ) -> Result<Arc<Entry>, i32> {
        let key = valid_key(key).ok_or(INVALID)?;
        if expected == 0 {
            return Err(INVALID);
        }
        let entry = self.table.get(key).ok_or(ABSENT)?;
        if entry.generation != expected {
            return Err(GENERATION_MISMATCH);
        }
        let charge = (entry.data.len() as u64)
            .checked_add(entry.recipe.as_ref().map_or(0, |r| r.len() as u64))
            .ok_or(LIMIT)?;
        if charge > max_pinned_bytes {
            return Err(LIMIT);
        }
        if digest(&entry.data) != entry.sha256 {
            return Err(CORRUPT);
        }
        Ok(Arc::clone(entry))
    }

    /// Check `key`/`expected` generation and enforce `max_data_len` BEFORE cloning
    /// or hashing payload bytes, pinning `(data, wrapper, recipe)` atomically.
    pub(crate) fn pin_checked(
        &self,
        key: &[u8],
        expected: u64,
        max_data_len: usize,
    ) -> Result<PinnedStoreEntry, i32> {
        let entry = self.checked(key, expected)?;
        if entry.data.is_empty() {
            return Err(INVALID);
        }
        if entry.data.len() > max_data_len {
            return Err(LIMIT);
        }
        Ok(PinnedStoreEntry {
            data: entry.data.clone(),
            sha256: entry.sha256,
            wrapper: entry.wrapper.clone(),
            recipe: entry.recipe.clone(),
        })
    }

    pub(crate) fn drop_key(&mut self, key: &[u8], expected: u64) -> Result<(), i32> {
        self.checked(key, expected)?;
        let name = valid_key(key).ok_or(INVALID)?;
        // A bound document object still names this entry: dropping it would leave a
        // live object without its exact master.
        if self.objects.values().any(|b| &*b.key == name) {
            return Err(BOUND);
        }
        Arc::make_mut(&mut self.table).remove(name);
        Ok(())
    }

    /// Destructive reset of the LIVE table and bindings, as in a new process. Snapshots
    /// are owned by their holders (Undo records, rollback values) and released only by them.
    pub(crate) fn clear(&mut self) {
        self.table = Arc::default();
        self.objects = Arc::default();
    }

    /// Bind a document object to the live master handle `(key, generation)`.
    /// Rebinding replaces only this object's binding; other objects (copies) that
    /// share the old handle keep it.
    pub(crate) fn bind_object(
        &mut self,
        object: &[u8],
        key: &[u8],
        generation: u64,
    ) -> Result<(), i32> {
        let id = valid_object(object).ok_or(INVALID)?;
        if generation == 0 {
            return Err(INVALID);
        }
        let name = valid_key(key).ok_or(INVALID)?;
        let (name, entry) = self.table.get_key_value(name).ok_or(ABSENT)?;
        if entry.generation != generation {
            return Err(GENERATION_MISMATCH);
        }
        if !self.objects.contains_key(&id) && self.objects.len() >= MAX_ENTRIES {
            return Err(LIMIT);
        }
        let binding = Binding {
            key: name.clone(),
            generation,
        };
        Arc::make_mut(&mut self.objects).insert(id, binding);
        Ok(())
    }

    pub(crate) fn unbind_object(&mut self, object: &[u8]) -> Result<(), i32> {
        let id = valid_object(object).ok_or(INVALID)?;
        if !self.objects.contains_key(&id) {
            return Err(ABSENT);
        }
        Arc::make_mut(&mut self.objects).remove(&id);
        Ok(())
    }

    /// Name the object-registry owner whose document publications drive the bindings
    /// (0 releases the role). The bindings belong to ONE document: a different owner
    /// (File > New/Open, or the document released) starts from none, and its next
    /// `index` publication binds every object it holds. Undo captures keep their own.
    pub(crate) fn set_binding_owner(&mut self, holder: u64) {
        if holder != self.binding_holder {
            self.objects = Arc::default();
        }
        self.binding_holder = holder;
    }

    /// A native publication of registry `owner` witnessed `present` objects (each
    /// with the master key its geometry names, "" for none) and `absent` objects that
    /// are no longer in its document (A1 step 4). When `owner` is the binding owner,
    /// each present object is bound to the LIVE handle its key names (unbound when the
    /// key is empty or not live) and each absent object is unbound. Another holder's
    /// publication (a library or import candidate) changes nothing. Returns
    /// (bindings set, bindings released).
    pub(crate) fn document_published(
        &mut self,
        holder: u64,
        present: &[(ObjectId, &str)],
        absent: &[ObjectId],
    ) -> Result<(u64, u64), i32> {
        if holder == 0 || holder != self.binding_holder {
            return Ok((0, 0));
        }
        let mut wanted = Vec::with_capacity(present.len());
        for (id, key) in present {
            let handle = self.table.get_key_value(*key).map(|(name, entry)| Binding {
                key: name.clone(),
                generation: entry.generation,
            });
            wanted.push((*id, handle));
        }
        let changed = wanted
            .iter()
            .any(|(id, want)| self.objects.get(id) != want.as_ref())
            || absent.iter().any(|id| self.objects.contains_key(id));
        if !changed {
            return Ok((0, 0));
        }
        let grow = wanted
            .iter()
            .filter(|(id, want)| want.is_some() && !self.objects.contains_key(id))
            .count();
        if self.objects.len() + grow > MAX_ENTRIES {
            return Err(LIMIT);
        }
        let objects = Arc::make_mut(&mut self.objects);
        let (mut bound, mut released) = (0, 0);
        for (id, want) in wanted {
            match want {
                Some(binding) => {
                    if objects.insert(id, binding.clone()).as_ref() != Some(&binding) {
                        bound += 1;
                    }
                }
                None => released += u64::from(objects.remove(&id).is_some()),
            }
        }
        for id in absent {
            released += u64::from(objects.remove(id).is_some());
        }
        Ok((bound, released))
    }

    /// The registry owner driving the bindings (0: none).
    #[cfg(test)]
    pub(crate) fn binding_owner(&self) -> u64 {
        self.binding_holder
    }

    /// A registry owner closed: it no longer drives the bindings, and a closed
    /// published document leaves no document that may claim them.
    pub(crate) fn registry_owner_closed(&mut self, holder: u64) {
        if holder != 0 && holder == self.binding_holder {
            self.set_binding_owner(0);
        }
        if holder != 0 && self.designated == Some(holder) {
            self.designated = Some(0);
        }
    }

    /// The host published `holder`'s document (File > New/Open, or the application
    /// state's model); 0 publishes a document without a registry. Only that owner may
    /// claim the bindings from now on. The current holder keeps them until it does.
    pub(crate) fn designate_document(&mut self, holder: u64) {
        self.designated = Some(holder);
    }

    /// No application state: the headless most-recently-edited rule (tests only).
    #[cfg(test)]
    pub(crate) fn reset_designation(&mut self) {
        self.designated = None;
    }

    /// `holder`'s part in the bindings.
    pub(crate) fn binding_role(&self, holder: u64) -> BindingRole {
        if holder == 0 || matches!(self.designated, Some(d) if d != holder) {
            BindingRole::Other
        } else if holder == self.binding_holder {
            BindingRole::Owner
        } else {
            BindingRole::Claim
        }
    }

    /// `holder` claims the bindings when its role allows: it becomes the binding
    /// owner (a new owner starts from none). False, changing nothing, for `Other`.
    pub(crate) fn claim_bindings(&mut self, holder: u64) -> bool {
        match self.binding_role(holder) {
            BindingRole::Other => false,
            BindingRole::Owner => true,
            BindingRole::Claim => {
                self.set_binding_owner(holder);
                true
            }
        }
    }

    /// A copy (paste, Duplicate) binds `target` to `source`'s exact handle.
    pub(crate) fn copy_object(&mut self, source: &[u8], target: &[u8]) -> Result<(), i32> {
        let from = valid_object(source).ok_or(INVALID)?;
        valid_object(target).ok_or(INVALID)?;
        let binding = self.objects.get(&from).cloned().ok_or(ABSENT)?;
        self.bind_object(target, binding.key.as_bytes(), binding.generation)
    }

    /// The handle an object is bound to, only while its exact entry is live at
    /// that generation: a binding never serves another or a missing shape.
    pub(crate) fn object_master(&self, object: &[u8]) -> Result<(Arc<str>, u64), i32> {
        let id = valid_object(object).ok_or(INVALID)?;
        let binding = self.objects.get(&id).ok_or(ABSENT)?;
        let entry = self.table.get(&binding.key).ok_or(ABSENT)?;
        if entry.generation != binding.generation {
            return Err(GENERATION_MISMATCH);
        }
        Ok((binding.key.clone(), binding.generation))
    }

    /// O(1) copy-on-write capture of every live entry and object binding.
    pub(crate) fn snapshot(&mut self) -> Result<u64, i32> {
        let capture = Capture {
            table: self.table.clone(),
            objects: self.objects.clone(),
        };
        self.hold(capture)
    }

    fn hold(&mut self, capture: Capture) -> Result<u64, i32> {
        if self.snapshots.len() >= MAX_SNAPSHOTS {
            return Err(LIMIT);
        }
        let handle = self.next_snapshot.checked_add(1).ok_or(LIMIT)?;
        self.snapshots.insert(handle, capture);
        self.next_snapshot = handle;
        Ok(handle)
    }

    /// A pre-command baseline becoming a history record's `before`: a NEW capture,
    /// O(1) and equal to open rollback scope `token`'s (the state when the scope was
    /// opened, not now), for the history payload to own. The scope stays open and
    /// owned by its command. A closed scope is ABSENT; a non-scope capture refuses
    /// with ROLLBACK_SCOPE (each capture has exactly one owner and route).
    pub(crate) fn adopt_rollback(&mut self, token: u64) -> Result<u64, i32> {
        if !self.rollbacks.contains(&token) {
            return Err(if self.snapshots.contains_key(&token) {
                ROLLBACK_SCOPE
            } else {
                ABSENT
            });
        }
        let capture = self.snapshots.get(&token).ok_or(CORRUPT)?.clone();
        self.hold(capture)
    }

    pub(crate) fn release(&mut self, handle: u64) -> Result<(), i32> {
        if self.rollbacks.contains(&handle) {
            return Err(ROLLBACK_SCOPE);
        }
        self.snapshots.remove(&handle).map(|_| ()).ok_or(ABSENT)
    }

    /// Whether `handle` is an open command-rollback token.
    #[cfg(test)]
    pub(crate) fn is_rollback(&self, handle: u64) -> bool {
        self.rollbacks.contains(&handle)
    }

    /// Open a command-rollback scope: an O(1) copy-on-write capture of every live
    /// entry and object binding, owned by this store (not by any history record).
    pub(crate) fn rollback_take(&mut self) -> Result<u64, i32> {
        if self.rollbacks.len() >= MAX_ROLLBACKS {
            return Err(LIMIT);
        }
        let token = self.snapshot()?;
        self.rollbacks.push(token);
        Ok(token)
    }

    /// Close rollback scope `token`. Scopes nest: every scope opened after it and
    /// still open is closed with it, so a nested capture the host never released
    /// is freed here, natively. Returns how many captures were freed.
    pub(crate) fn rollback_release(&mut self, token: u64) -> Result<u64, i32> {
        let at = self
            .rollbacks
            .iter()
            .position(|t| *t == token)
            .ok_or(ABSENT)?;
        let closed: Vec<u64> = self.rollbacks.drain(at..).collect();
        for handle in &closed {
            self.snapshots.remove(handle);
        }
        Ok(closed.len() as u64)
    }

    /// Roll back to open scope `token`. `whole`: every captured entry and every
    /// object binding (`keys`/`objects` must be empty). Otherwise the named keys
    /// (`\n`-separated) are reinstated, then each named object (16-byte UUIDs)
    /// returns to its captured binding. Returns (entries reinstated, bindings changed).
    pub(crate) fn rollback_restore(
        &mut self,
        token: u64,
        whole: bool,
        keys: &[u8],
        objects: &[u8],
    ) -> Result<(u64, u64), i32> {
        if !self.rollbacks.contains(&token) {
            return Err(if self.snapshots.contains_key(&token) {
                ROLLBACK_SCOPE
            } else {
                ABSENT
            });
        }
        if whole {
            if !keys.is_empty() || !objects.is_empty() {
                return Err(INVALID);
            }
            let restored = self.restore(token, None)?;
            return Ok((restored, 0));
        }
        if !objects.len().is_multiple_of(16) {
            return Err(INVALID);
        }
        let restored = if keys.is_empty() {
            0
        } else {
            self.restore(token, Some(keys))?
        };
        let changed = if objects.is_empty() {
            0
        } else {
            self.restore_objects(token, objects)?
        };
        Ok((restored, changed))
    }

    /// Roll every LIVE object binding back to open scope `token`'s capture (A1
    /// slice 3b): each captured binding's exact entry is reinstated, then the
    /// bindings become the captured ones -- objects bound since are unbound. The
    /// active domain is the live table itself, never a host list. Returns how many
    /// bindings changed.
    pub(crate) fn rollback_bindings(&mut self, token: u64) -> Result<u64, i32> {
        if !self.rollbacks.contains(&token) {
            return Err(if self.snapshots.contains_key(&token) {
                ROLLBACK_SCOPE
            } else {
                ABSENT
            });
        }
        let captured = self.snapshots.get(&token).ok_or(ABSENT)?.clone();
        let pins = captured.binding_restore_delta_view()?;
        let mut chosen: Vec<(Arc<str>, Arc<Entry>)> = Vec::new();
        for pin in &pins {
            self.consider(&mut chosen, &pin.key, &pin.entry)?;
        }
        self.reinstate(chosen)?;
        if Arc::ptr_eq(&self.objects, &captured.objects) {
            return Ok(0);
        }
        let changed = self
            .objects
            .iter()
            .filter(|(id, b)| captured.objects.get(*id) != Some(*b))
            .count()
            + captured
                .objects
                .keys()
                .filter(|id| !self.objects.contains_key(*id))
                .count();
        self.objects = captured.objects.clone();
        Ok(changed as u64)
    }

    pub(crate) fn open_rollbacks(&self) -> u64 {
        self.rollbacks.len() as u64
    }

    /// Reinstate the snapshot's exact entry for each named key (all keys when
    /// `keys` is None). Validates the whole request before changing anything.
    /// A live entry already identical is left alone; a live key whose shape
    /// generation differs is refused, because keys never change meaning.
    /// Keys the snapshot never held are ignored (their proxies say BROKEN).
    pub(crate) fn restore(&mut self, handle: u64, keys: Option<&[u8]>) -> Result<u64, i32> {
        let captured = self.snapshots.get(&handle).ok_or(ABSENT)?.clone();
        let mut chosen: Vec<(Arc<str>, Arc<Entry>)> = Vec::new();
        match keys {
            None => {
                for (name, entry) in captured.table.iter() {
                    self.consider(&mut chosen, name, entry)?;
                }
            }
            Some(list) => {
                if list.len() > MAX_KEY_LIST {
                    return Err(LIMIT);
                }
                for raw in list.split(|b| *b == b'\n') {
                    let name = valid_key(raw).ok_or(INVALID)?;
                    if let Some((name, entry)) = captured.table.get_key_value(name) {
                        self.consider(&mut chosen, name, entry)?;
                    }
                }
            }
        }
        let count = self.reinstate(chosen)?;
        if keys.is_none() {
            // A whole-registry rollback also returns every object binding to its capture.
            self.objects = captured.objects.clone();
        }
        Ok(count)
    }

    /// Queue `entry` for reinstatement unless the live one is identical; refuse a
    /// live key with another generation, because keys never change meaning.
    fn consider(
        &self,
        chosen: &mut Vec<(Arc<str>, Arc<Entry>)>,
        name: &Arc<str>,
        entry: &Arc<Entry>,
    ) -> Result<(), i32> {
        match self.table.get(name) {
            Some(live) if Arc::ptr_eq(live, entry) => Ok(()),
            Some(live) if live.generation != entry.generation => Err(GENERATION_MISMATCH),
            _ => {
                chosen.push((name.clone(), entry.clone()));
                Ok(())
            }
        }
    }

    fn reinstate(&mut self, chosen: Vec<(Arc<str>, Arc<Entry>)>) -> Result<u64, i32> {
        let added = chosen
            .iter()
            .filter(|(name, _)| !self.table.contains_key(name))
            .count();
        if self.table.len() + added > MAX_ENTRIES {
            return Err(LIMIT);
        }
        let count = chosen.len() as u64;
        if !chosen.is_empty() {
            let table = Arc::make_mut(&mut self.table);
            for (name, entry) in chosen {
                table.insert(name, entry);
            }
        }
        Ok(count)
    }

    /// Undo/Redo for the named objects (concatenated 16-byte UUIDs): each comes back
    /// exactly as captured -- bound to its captured entry (reinstated if collected
    /// since) or, if the capture did not bind it, unbound. Validated as a whole before
    /// anything changes. Returns how many bindings changed.
    pub(crate) fn restore_objects(&mut self, handle: u64, list: &[u8]) -> Result<u64, i32> {
        if !list.len().is_multiple_of(16) {
            return Err(INVALID);
        }
        if list.len() > MAX_OBJECT_LIST {
            return Err(LIMIT);
        }
        let captured = self.snapshots.get(&handle).ok_or(ABSENT)?.clone();
        let mut chosen: Vec<(Arc<str>, Arc<Entry>)> = Vec::new();
        let mut plan: Vec<(ObjectId, Option<Binding>)> = Vec::new();
        for raw in list.chunks_exact(16) {
            let id = valid_object(raw).ok_or(INVALID)?;
            let want = captured.objects.get(&id).cloned();
            if let Some(binding) = &want {
                let (name, entry) = captured.table.get_key_value(&binding.key).ok_or(CORRUPT)?;
                if entry.generation != binding.generation {
                    return Err(CORRUPT);
                }
                self.consider(&mut chosen, name, entry)?;
            }
            if self.objects.get(&id) != want.as_ref() {
                plan.push((id, want));
            }
        }
        let grown = plan
            .iter()
            .filter(|(id, want)| want.is_some() && !self.objects.contains_key(id))
            .count();
        if self.objects.len() + grown > MAX_ENTRIES {
            return Err(LIMIT);
        }
        self.reinstate(chosen)?;
        let count = plan.len() as u64;
        if !plan.is_empty() {
            let objects = Arc::make_mut(&mut self.objects);
            for (id, want) in plan {
                match want {
                    Some(binding) => objects.insert(id, binding),
                    None => objects.remove(&id),
                };
            }
        }
        Ok(count)
    }

    /// The pinned-binding view of capture `handle` (see
    /// `Capture::binding_restore_delta_view`); ABSENT when no such capture.
    pub(crate) fn binding_restore_delta_view(
        &self,
        handle: u64,
    ) -> Result<Vec<PinnedBinding>, i32> {
        let capture = self.snapshots.get(&handle).ok_or(ABSENT)?;
        capture.binding_restore_delta_view()
    }

    /// Read-only validation and pinning of explicitly supplied private binding
    /// candidate records (`(object_id, key, generation)`). Validates each record
    /// against `self.table`, checks the `max_pinned_bytes` budget before hashing,
    /// verifies each distinct immutable `Entry`'s SHA-256 once, and clones
    /// immutable `Arc` handles into `PinnedBinding`s sorted by object UUID.
    /// Empty `records` yields an empty private result without reading
    /// `self.objects`. Never modifies `self.table` or `self.objects`.
    pub(crate) fn prepare_private_binding_candidate(
        &self,
        records: &[(ObjectId, &[u8], u64)],
        max_pinned_bytes: u64,
    ) -> Result<Vec<PinnedBinding>, i32> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = std::collections::HashSet::with_capacity(records.len());
        let mut resolved: Vec<(ObjectId, &Arc<str>, &Arc<Entry>)> =
            Vec::with_capacity(records.len());
        let mut total_bytes: u64 = 0;
        for &(id, key, generation) in records {
            if id == [0; 16] || !seen.insert(id) || generation == 0 {
                return Err(INVALID);
            }
            let key_str = valid_key(key).ok_or(INVALID)?;
            let (name, entry) = self.table.get_key_value(key_str).ok_or(ABSENT)?;
            if entry.generation != generation {
                return Err(GENERATION_MISMATCH);
            }
            let recipe_len = entry.recipe.as_ref().map_or(0u64, |r| r.len() as u64);
            let charge = (entry.data.len() as u64)
                .checked_add(recipe_len)
                .ok_or(LIMIT)?;
            total_bytes = total_bytes.checked_add(charge).ok_or(LIMIT)?;
            if total_bytes > max_pinned_bytes {
                return Err(LIMIT);
            }
            resolved.push((id, name, entry));
        }
        let mut verified = std::collections::HashSet::new();
        let mut pins = Vec::with_capacity(resolved.len());
        for (id, name, entry) in resolved {
            if verified.insert(Arc::as_ptr(entry) as usize) && digest(&entry.data) != entry.sha256 {
                return Err(CORRUPT);
            }
            pins.push(PinnedBinding {
                object: id,
                key: name.clone(),
                generation: entry.generation,
                data: entry.data.clone(),
                sha256: entry.sha256,
                wrapper: entry.wrapper.clone(),
                recipe: entry.recipe.clone(),
                entry: entry.clone(),
            });
        }
        pins.sort_by_key(|pin| pin.object);
        Ok(pins)
    }

    /// The live bound objects (sorted) and the shared basis they were read from:
    /// the native active domain of a live binding-restore delta (#631 slice 3b).
    pub(crate) fn live_binding_domain(&self) -> (Vec<ObjectId>, BindingBasis) {
        let mut ids: Vec<ObjectId> = self.objects.keys().copied().collect();
        ids.sort_unstable();
        (ids, self.objects.clone())
    }

    /// Apply a prepared binding-restore delta to the LIVE bindings: unbind every
    /// removal, reinstate every pinned entry and bind its object to it. Refuses
    /// STALE when the live bindings changed since `basis` was read (the removal set
    /// would no longer be exact). Validated as a whole before anything changes.
    /// Returns how many bindings changed.
    pub(crate) fn apply_binding_delta(
        &mut self,
        basis: &BindingBasis,
        removals: &[ObjectId],
        pins: &[PinnedBinding],
    ) -> Result<u64, i32> {
        if !Arc::ptr_eq(&self.objects, basis) {
            return Err(crate::binding_restore_delta::STALE);
        }
        let mut chosen: Vec<(Arc<str>, Arc<Entry>)> = Vec::new();
        let mut plan: Vec<(ObjectId, Option<Binding>)> = Vec::new();
        for id in removals {
            if self.objects.contains_key(id) {
                plan.push((*id, None));
            }
        }
        for pin in pins {
            self.consider(&mut chosen, &pin.key, &pin.entry)?;
            let want = Binding {
                key: pin.key.clone(),
                generation: pin.generation,
            };
            if self.objects.get(&pin.object) != Some(&want) {
                plan.push((pin.object, Some(want)));
            }
        }
        let grown = plan
            .iter()
            .filter(|(id, want)| want.is_some() && !self.objects.contains_key(id))
            .count();
        if self.objects.len() + grown > MAX_ENTRIES {
            return Err(LIMIT);
        }
        self.reinstate(chosen)?;
        let count = plan.len() as u64;
        if !plan.is_empty() {
            let objects = Arc::make_mut(&mut self.objects);
            for (id, want) in plan {
                match want {
                    Some(binding) => objects.insert(id, binding),
                    None => objects.remove(&id),
                };
            }
        }
        Ok(count)
    }

    pub(crate) fn stats(&self) -> (u64, u64, u64) {
        let bytes = self.table.values().map(|e| e.data.len() as u64).sum();
        (self.table.len() as u64, self.snapshots.len() as u64, bytes)
    }

    /// Whether two captures hold the same masters (key, generation, recipe) and the
    /// same object bindings. O(1) when nothing changed between them (shared tables).
    pub(crate) fn snapshots_equal(&self, a: u64, b: u64) -> Result<bool, i32> {
        let (a, b) = (
            self.snapshots.get(&a).ok_or(ABSENT)?,
            self.snapshots.get(&b).ok_or(ABSENT)?,
        );
        let tables = Arc::ptr_eq(&a.table, &b.table)
            || (a.table.len() == b.table.len()
                && a.table.iter().all(|(name, x)| {
                    b.table.get(name).is_some_and(|y| {
                        Arc::ptr_eq(x, y) || (x.generation == y.generation && x.recipe == y.recipe)
                    })
                }));
        Ok(tables && (Arc::ptr_eq(&a.objects, &b.objects) || a.objects == b.objects))
    }

    pub(crate) fn bound_objects(&self) -> u64 {
        self.objects.len() as u64
    }
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

/// Whether the process store holds capture `handle`.
#[cfg(test)]
pub(crate) fn snapshot_exists(handle: u64) -> bool {
    with_store(|store| Ok(store.snapshots.contains_key(&handle))).unwrap_or(false)
}

/// A history payload's capture: of the live store now (`None`), or of the state when
/// open rollback scope `token` was taken (a pre-command baseline).
pub(crate) fn take_for_history(rollback: Option<u64>) -> Result<u64, i32> {
    with_store(|store| match rollback {
        None => store.snapshot(),
        Some(token) => store.adopt_rollback(token),
    })
}

/// A registry id (`xxxxxxxx-xxxx-...`, as the object registry admits) as the 16 UUID
/// bytes the bindings key on; None for anything else (never guessed).
pub(crate) fn object_id_of(text: &str) -> Option<ObjectId> {
    let hex: Vec<u8> = text.bytes().filter(|b| *b != b'-').collect();
    if hex.len() != 32 || text.len() != 36 {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, pair) in hex.chunks(2).enumerate() {
        let pair = std::str::from_utf8(pair).ok()?;
        id[i] = u8::from_str_radix(pair, 16).ok()?;
    }
    valid_object(&id)
}

/// Process-store hook for the object registry: `owner` published `present`
/// (registry id, master key) rows and `absent` registry ids.
pub(crate) fn document_published(
    holder: u64,
    present: &[(&str, &str)],
    absent: &[&str],
    complete: bool,
) -> Result<(u64, u64), i32> {
    let parse = |id: &str| object_id_of(id).ok_or(INVALID);
    let present: Vec<(ObjectId, &str)> = present
        .iter()
        .map(|(id, key)| Ok((parse(id)?, *key)))
        .collect::<Result<_, i32>>()?;
    let absent: Vec<ObjectId> = absent
        .iter()
        .map(|id| parse(id))
        .collect::<Result<_, _>>()?;
    with_store(|store| {
        let mut absent = absent;
        if complete && holder != 0 && holder == store.binding_holder {
            // The witness is the whole document: whatever it does not list is gone.
            let listed: std::collections::HashSet<_> = present.iter().map(|(id, _)| *id).collect();
            absent.extend(store.objects.keys().filter(|id| !listed.contains(*id)));
        }
        store.document_published(holder, &present, &absent)
    })
}

/// Process-store hook for the object registry: the host published `holder`'s document.
pub(crate) fn designate_document(holder: u64) -> Result<(), i32> {
    with_store(|store| {
        store.designate_document(holder);
        Ok(())
    })
}

/// Process-store hook for the object registry: `holder`'s binding role.
pub(crate) fn binding_role(holder: u64) -> Result<BindingRole, i32> {
    with_store(|store| Ok(store.binding_role(holder)))
}

/// Process-store hook for the object registry: `holder` claims the bindings.
pub(crate) fn claim_bindings(holder: u64) -> Result<bool, i32> {
    with_store(|store| Ok(store.claim_bindings(holder)))
}

/// Process-store hook for the object registry: `owner` closed.
pub(crate) fn registry_owner_closed(holder: u64) {
    let _ = with_store(|store| {
        store.registry_owner_closed(holder);
        Ok(())
    });
}

/// Release capture `handle` on behalf of the history record payload that owned it.
pub(crate) fn release_snapshot(handle: u64) -> Result<(), i32> {
    with_store(|store| store.release(handle))
}

/// The process store's bindings, binding holder and published document are global, and
/// each test registry numbers its owners from 1: a test that binds objects in it or
/// changes who holds the bindings runs under this lock (a claim drops every binding).
#[cfg(test)]
pub(crate) static BINDINGS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn with_store<T>(f: impl FnOnce(&mut Store) -> Result<T, i32>) -> Result<T, i32> {
    catch_unwind(AssertUnwindSafe(|| {
        let mut guard = STORE
            .get_or_init(|| Mutex::new(Store::default()))
            .lock()
            .map_err(|_| POISONED)?;
        f(&mut guard)
    }))
    .unwrap_or(Err(PANIC))
}

/// # Safety
/// `ptr` must address `len` readable bytes (or be null with `len == 0`).
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() {
        return (len == 0).then_some(&[]);
    }
    if len > isize::MAX as usize {
        return None;
    }
    // SAFETY: caller contract.
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn code(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or(OK)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_store_abi() -> u32 {
    2
}

/// Store a NEW key's exact BinTools bytes. Writes the generation (>0) and SHA256.
///
/// # Safety
/// Inputs address their stated lengths; `generation` addresses one u64 and
/// `sha256` 32 writable bytes. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_put_v1(
    key: *const u8,
    key_len: usize,
    data: *const u8,
    data_len: usize,
    wrapper: *const u8,
    wrapper_len: usize,
    generation: *mut u64,
    sha256: *mut u8,
) -> i32 {
    if generation.is_null() || sha256.is_null() {
        return INVALID;
    }
    // SAFETY: caller contract.
    let (Some(key), Some(data), Some(wrapper)) = (
        unsafe { bytes(key, key_len) },
        unsafe { bytes(data, data_len) },
        unsafe { bytes(wrapper, wrapper_len) },
    ) else {
        return INVALID;
    };
    match with_store(|s| s.put(key, data, wrapper)) {
        Ok((value, digest)) => {
            // SAFETY: caller provided one u64 and 32 bytes of exclusive output.
            unsafe {
                *generation = value;
                std::ptr::copy_nonoverlapping(digest.as_ptr(), sha256, 32);
            }
            OK
        }
        Err(status) => status,
    }
}

/// Bind the recipe JSON object (empty clears) to a live key.
///
/// # Safety
/// Inputs address their stated lengths. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_set_recipe_v1(
    key: *const u8,
    key_len: usize,
    expected_generation: u64,
    recipe: *const u8,
    recipe_len: usize,
) -> i32 {
    // SAFETY: caller contract.
    let (Some(key), Some(recipe)) = (unsafe { bytes(key, key_len) }, unsafe {
        bytes(recipe, recipe_len)
    }) else {
        return INVALID;
    };
    code(with_store(|s| {
        s.set_recipe(key, expected_generation, recipe)
    }))
}

/// Generation (0 when absent), byte length, SHA256 and recipe presence of a key.
///
/// # Safety
/// `key` addresses `key_len` bytes; every output pointer is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_info_v1(
    key: *const u8,
    key_len: usize,
    generation: *mut u64,
    data_len: *mut u64,
    sha256: *mut u8,
    has_recipe: *mut u8,
) -> i32 {
    if generation.is_null() || data_len.is_null() || sha256.is_null() || has_recipe.is_null() {
        return INVALID;
    }
    // SAFETY: caller contract.
    let Some(key) = (unsafe { bytes(key, key_len) }) else {
        return INVALID;
    };
    let found = with_store(|s| {
        let e = s.entry(key)?;
        Ok((
            e.generation,
            e.data.len() as u64,
            e.sha256,
            e.recipe.is_some(),
        ))
    });
    match found {
        Ok((g, n, digest, recipe)) => {
            // SAFETY: caller provided exclusive outputs.
            unsafe {
                *generation = g;
                *data_len = n;
                std::ptr::copy_nonoverlapping(digest.as_ptr(), sha256, 32);
                *has_recipe = u8::from(recipe);
            }
            OK
        }
        Err(status) => {
            // SAFETY: as above; absent keys report generation 0.
            unsafe { *generation = 0 };
            status
        }
    }
}

/// Copy part 0 (exact data, SHA256-verified), 1 (wrapper type) or 2 (recipe).
/// Returns the required length (copying only when it fits) or a negated status.
///
/// # Safety
/// `key` addresses `key_len` bytes and `output` `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_read_v1(
    key: *const u8,
    key_len: usize,
    part: u32,
    expected_generation: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    // SAFETY: caller contract.
    let Some(key) = (unsafe { bytes(key, key_len) }) else {
        return -(INVALID as i64);
    };
    match with_store(|s| s.read(key, part, expected_generation)) {
        Ok(value) => {
            if value.len() <= capacity && !value.is_empty() {
                // SAFETY: capacity checked; caller owns the output exclusively.
                unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), output, value.len()) };
            }
            value.len() as i64
        }
        Err(status) => -(status as i64),
    }
}

/// Remove a key (when `expected_generation` is 0 or matches).
///
/// # Safety
/// `key` addresses `key_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_drop_v1(
    key: *const u8,
    key_len: usize,
    expected_generation: u64,
) -> i32 {
    // SAFETY: caller contract.
    let Some(key) = (unsafe { bytes(key, key_len) }) else {
        return INVALID;
    };
    code(with_store(|s| s.drop_key(key, expected_generation)))
}

/// Destructive reset of every live entry; held snapshots stay valid.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_store_clear_v1() -> i32 {
    code(with_store(|s| {
        s.clear();
        Ok(())
    }))
}

/// Live entry count, retained snapshot count and live exact bytes.
///
/// # Safety
/// Each output addresses one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_stats_v1(
    entries: *mut u64,
    snapshots: *mut u64,
    data_bytes: *mut u64,
) -> i32 {
    if entries.is_null() || snapshots.is_null() || data_bytes.is_null() {
        return INVALID;
    }
    match with_store(|s| Ok(s.stats())) {
        Ok((e, n, b)) => {
            // SAFETY: caller provided exclusive outputs.
            unsafe {
                *entries = e;
                *snapshots = n;
                *data_bytes = b;
            }
            OK
        }
        Err(status) => status,
    }
}

/// # Safety
/// `object` addresses 16 bytes (or is null, which is refused).
unsafe fn object_bytes<'a>(object: *const u8) -> Option<&'a [u8]> {
    // SAFETY: caller contract.
    unsafe { bytes(object, if object.is_null() { 0 } else { 16 }) }.filter(|b| b.len() == 16)
}

/// Bind document object `object` (16-byte UUID) to the live handle `(key, generation)`.
///
/// # Safety
/// `object` addresses 16 bytes and `key` `key_len` bytes. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_bind_object_v1(
    object: *const u8,
    key: *const u8,
    key_len: usize,
    generation: u64,
) -> i32 {
    // SAFETY: caller contract.
    let (Some(object), Some(key)) = (unsafe { object_bytes(object) }, unsafe {
        bytes(key, key_len)
    }) else {
        return INVALID;
    };
    code(with_store(|s| s.bind_object(object, key, generation)))
}

/// Remove a deleted object's binding (status 1 when it had none).
///
/// # Safety
/// `object` addresses 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_unbind_object_v1(object: *const u8) -> i32 {
    // SAFETY: caller contract.
    let Some(object) = (unsafe { object_bytes(object) }) else {
        return INVALID;
    };
    code(with_store(|s| s.unbind_object(object)))
}

/// Name the object-registry owner whose native document edits drive the object
/// bindings (A1 step 4); 0 releases the role. A removal that owner publishes (the
/// `index`/`publish` operations) unbinds the removed objects natively.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_store_binding_owner_v1(holder: u64) -> i32 {
    code(with_store(|s| {
        s.set_binding_owner(holder);
        Ok(())
    }))
}

/// Bind `target` to the exact handle `source` is bound to (copy/paste).
///
/// # Safety
/// `source` and `target` each address 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_copy_object_v1(
    source: *const u8,
    target: *const u8,
) -> i32 {
    // SAFETY: caller contract.
    let (Some(source), Some(target)) = (unsafe { object_bytes(source) }, unsafe {
        object_bytes(target)
    }) else {
        return INVALID;
    };
    code(with_store(|s| s.copy_object(source, target)))
}

/// The live handle bound to `object`: writes its generation (0 when none) and copies
/// the key when it fits. Returns the key length or a negated status.
///
/// # Safety
/// `object` addresses 16 bytes, `generation` one u64, `key` `capacity` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_object_v1(
    object: *const u8,
    generation: *mut u64,
    key: *mut u8,
    capacity: usize,
) -> i64 {
    if generation.is_null() || (key.is_null() && capacity != 0) {
        return -(INVALID as i64);
    }
    // SAFETY: caller contract.
    let Some(object) = (unsafe { object_bytes(object) }) else {
        return -(INVALID as i64);
    };
    match with_store(|s| s.object_master(object)) {
        Ok((name, value)) => {
            // SAFETY: caller provided exclusive outputs; capacity checked.
            unsafe {
                *generation = value;
                if name.len() <= capacity {
                    std::ptr::copy_nonoverlapping(name.as_ptr(), key, name.len());
                }
            }
            name.len() as i64
        }
        Err(status) => {
            // SAFETY: as above.
            unsafe { *generation = 0 };
            -(status as i64)
        }
    }
}

/// Writes 1 when snapshots `a` and `b` hold the same masters and bindings, else 0.
///
/// # Safety
/// `equal` addresses one writable byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_snapshot_equal_v1(
    a: u64,
    b: u64,
    equal: *mut u8,
) -> i32 {
    if equal.is_null() {
        return INVALID;
    }
    match with_store(|s| s.snapshots_equal(a, b)) {
        Ok(value) => {
            // SAFETY: caller provided one exclusive byte.
            unsafe { *equal = u8::from(value) };
            OK
        }
        Err(status) => status,
    }
}

/// Number of live object bindings.
///
/// # Safety
/// `bound` addresses one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_object_stats_v1(bound: *mut u64) -> i32 {
    if bound.is_null() {
        return INVALID;
    }
    match with_store(|s| Ok(s.bound_objects())) {
        Ok(value) => {
            // SAFETY: caller provided one exclusive u64.
            unsafe { *bound = value };
            OK
        }
        Err(status) => status,
    }
}

/// Open a command-rollback scope (see `Store::rollback_take`). Writes the token.
///
/// # Safety
/// `token` addresses one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_rollback_take_v1(token: *mut u64) -> i32 {
    if token.is_null() {
        return INVALID;
    }
    match with_store(|s| s.rollback_take()) {
        Ok(value) => {
            // SAFETY: caller provided one exclusive u64.
            unsafe { *token = value };
            OK
        }
        Err(status) => status,
    }
}

/// Roll back to open scope `token` (see `Store::rollback_restore`). `whole` == 1:
/// every captured entry and binding (keys/objects empty). `whole` == 2: every live
/// object binding only (`Store::rollback_bindings`; keys/objects empty). Otherwise `keys` is a
/// `\n`-separated master-key list and `objects` holds `16 * count` UUID bytes.
///
/// # Safety
/// `keys`/`objects` address the stated byte counts; `restored`/`changed` one u64 each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_rollback_restore_v1(
    token: u64,
    whole: u32,
    keys: *const u8,
    keys_len: usize,
    objects: *const u8,
    count: usize,
    restored: *mut u64,
    changed: *mut u64,
) -> i32 {
    if restored.is_null() || changed.is_null() || whole > 2 {
        return INVALID;
    }
    let Some(len) = count.checked_mul(16) else {
        return LIMIT;
    };
    // SAFETY: caller contract; `bytes` checks null/length.
    let (Some(keys), Some(objects)) = (unsafe { bytes(keys, keys_len) }, unsafe {
        bytes(objects, len)
    }) else {
        return INVALID;
    };
    let result = if whole == 2 {
        if !keys.is_empty() || !objects.is_empty() {
            return INVALID;
        }
        with_store(|s| s.rollback_bindings(token).map(|c| (0, c)))
    } else {
        with_store(|s| s.rollback_restore(token, whole == 1, keys, objects))
    };
    match result {
        Ok((r, c)) => {
            // SAFETY: caller provided one exclusive u64 each.
            unsafe {
                *restored = r;
                *changed = c;
            }
            OK
        }
        Err(status) => status,
    }
}

/// Close rollback scope `token` and every scope opened after it; Rust frees each
/// capture. Writes how many were freed (`freed` may be null).
///
/// # Safety
/// `freed` is null or addresses one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_rollback_release_v1(token: u64, freed: *mut u64) -> i32 {
    match with_store(|s| s.rollback_release(token)) {
        Ok(count) => {
            if !freed.is_null() {
                // SAFETY: caller provided one exclusive u64.
                unsafe { *freed = count };
            }
            OK
        }
        Err(status) => status,
    }
}

/// Number of open rollback scopes.
///
/// # Safety
/// `open` addresses one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_rollback_stats_v1(open: *mut u64) -> i32 {
    if open.is_null() {
        return INVALID;
    }
    match with_store(|s| Ok(s.open_rollbacks())) {
        Ok(value) => {
            // SAFETY: caller provided one exclusive u64.
            unsafe { *open = value };
            OK
        }
        Err(status) => status,
    }
}

#[cfg(test)]
#[path = "master_store_tests.rs"]
mod tests;
