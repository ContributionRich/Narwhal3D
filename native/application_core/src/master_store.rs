//! Exact analytic master/recipe store: the authority behind every master key.
//!
//! A master key (`m-<uuid>`, written on a display proxy) resolves here to the exact
//! OCCT BinTools bytes of its shape, their SHA256, the shape's wrapper type and the
//! recipe tree JSON recorded for it. Python holds only a decoded-shape cache keyed
//! by `(key, generation)`; a cache miss decodes these bytes, never a mesh.
//!
//! Keys are immutable: a live key never changes generation, so a stale key resolves
//! to NOTHING or to its own exact bytes, never to another shape. History integration
//! is copy-on-write: a snapshot shares the current table in O(1) and a restore
//! reinstates the named keys' exact entries, so Undo/Redo does not depend on the
//! Python cache still holding them. Bytes are opaque here; OCCT stays the kernel.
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

#[derive(Debug)]
pub(crate) struct Entry {
    generation: u64,
    data: Arc<[u8]>,
    sha256: [u8; 32],
    wrapper: Arc<str>,
    recipe: Option<Arc<str>>,
}

type Table = HashMap<Arc<str>, Arc<Entry>>;

#[derive(Default)]
pub(crate) struct Store {
    table: Arc<Table>,
    snapshots: HashMap<u64, Arc<Table>>,
    next_generation: u64,
    next_snapshot: u64,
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

    pub(crate) fn drop_key(&mut self, key: &[u8], expected: u64) -> Result<(), i32> {
        self.checked(key, expected)?;
        let name = valid_key(key).ok_or(INVALID)?;
        Arc::make_mut(&mut self.table).remove(name);
        Ok(())
    }

    /// Destructive reset of the LIVE table, as in a new process. Snapshots are owned
    /// by their holders (Undo records, rollback values) and are released only by them.
    pub(crate) fn clear(&mut self) {
        self.table = Arc::default();
    }

    /// O(1) copy-on-write capture of every live entry.
    pub(crate) fn snapshot(&mut self) -> Result<u64, i32> {
        if self.snapshots.len() >= MAX_SNAPSHOTS {
            return Err(LIMIT);
        }
        let handle = self.next_snapshot.checked_add(1).ok_or(LIMIT)?;
        self.snapshots.insert(handle, self.table.clone());
        self.next_snapshot = handle;
        Ok(handle)
    }

    pub(crate) fn release(&mut self, handle: u64) -> Result<(), i32> {
        self.snapshots.remove(&handle).map(|_| ()).ok_or(ABSENT)
    }

    /// Reinstate the snapshot's exact entry for each named key (all keys when
    /// `keys` is None). Validates the whole request before changing anything.
    /// A live entry already identical is left alone; a live key whose shape
    /// generation differs is refused, because keys never change meaning.
    /// Keys the snapshot never held are ignored (their proxies say BROKEN).
    pub(crate) fn restore(&mut self, handle: u64, keys: Option<&[u8]>) -> Result<u64, i32> {
        let captured = self.snapshots.get(&handle).ok_or(ABSENT)?.clone();
        let mut chosen: Vec<(Arc<str>, Arc<Entry>)> = Vec::new();
        let mut consider = |name: &Arc<str>, entry: &Arc<Entry>| -> Result<(), i32> {
            match self.table.get(name) {
                Some(live) if Arc::ptr_eq(live, entry) => Ok(()),
                Some(live) if live.generation != entry.generation => Err(GENERATION_MISMATCH),
                _ => {
                    chosen.push((name.clone(), entry.clone()));
                    Ok(())
                }
            }
        };
        match keys {
            None => {
                for (name, entry) in captured.iter() {
                    consider(name, entry)?;
                }
            }
            Some(list) => {
                if list.len() > MAX_KEY_LIST {
                    return Err(LIMIT);
                }
                for raw in list.split(|b| *b == b'\n') {
                    let name = valid_key(raw).ok_or(INVALID)?;
                    if let Some((name, entry)) = captured.get_key_value(name) {
                        consider(name, entry)?;
                    }
                }
            }
        }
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

    pub(crate) fn stats(&self) -> (u64, u64, u64) {
        let bytes = self.table.values().map(|e| e.data.len() as u64).sum();
        (self.table.len() as u64, self.snapshots.len() as u64, bytes)
    }
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn with_store<T>(f: impl FnOnce(&mut Store) -> Result<T, i32>) -> Result<T, i32> {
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
    1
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

/// Capture the whole table copy-on-write. Writes a nonzero handle.
///
/// # Safety
/// `handle` addresses one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_snapshot_v1(handle: *mut u64) -> i32 {
    if handle.is_null() {
        return INVALID;
    }
    match with_store(|s| s.snapshot()) {
        Ok(value) => {
            // SAFETY: caller provided one exclusive u64.
            unsafe { *handle = value };
            OK
        }
        Err(status) => status,
    }
}

/// Reinstate entries from a snapshot. `keys` is a `\n`-separated key list, or null
/// (with `keys_len == 0`) for every captured key. Writes the reinstated count.
///
/// # Safety
/// `keys` addresses `keys_len` bytes; `restored` one writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_store_restore_v1(
    handle: u64,
    keys: *const u8,
    keys_len: usize,
    restored: *mut u64,
) -> i32 {
    if restored.is_null() {
        return INVALID;
    }
    let list = if keys.is_null() {
        if keys_len != 0 {
            return INVALID;
        }
        None
    } else {
        // SAFETY: caller contract.
        match unsafe { bytes(keys, keys_len) } {
            Some(list) => Some(list),
            None => return INVALID,
        }
    };
    match with_store(|s| s.restore(handle, list)) {
        Ok(count) => {
            // SAFETY: caller provided one exclusive u64.
            unsafe { *restored = count };
            OK
        }
        Err(status) => status,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_store_release_v1(handle: u64) -> i32 {
    code(with_store(|s| s.release(handle)))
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

#[cfg(test)]
#[path = "master_store_tests.rs"]
mod tests;
