//! Immutable per-object observation storage. Unchanged records are shared across
//! snapshots; charges follow allocation lifetimes, not snapshot count.
//!
//! A record keeps the object's name and a SHA-256 fingerprint of its canonical
//! geometry/attribute archive bytes, NOT the bytes themselves. The witness only ever
//! answers "is this object unchanged?"; it is never geometry and nothing is rebuilt
//! from it. Retaining archive bytes made registry state scale with document bytes:
//! the synthetic 72 MiB regression exceeds the unchanged 64 MiB per-state bound.
//! Fingerprints keep the state O(objects); comparisons cover every archive byte.
use super::{MAX_RETAINED, MAX_STATE, Result};
use crate::observation::{Object, decode};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct Charge {
    bytes: usize,
    retained: Arc<AtomicUsize>,
}
impl Charge {
    fn new(bytes: usize, retained: &Arc<AtomicUsize>) -> Result<Self> {
        retained
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(bytes).filter(|n| *n <= MAX_RETAINED)
            })
            .map_err(|_| "retained_limit")?;
        Ok(Self {
            bytes,
            retained: retained.clone(),
        })
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.retained.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// SHA-256 over both archive fields. The geometry length is framed first so bytes
/// cannot move between the geometry and attribute fields with the same digest.
pub(super) fn fingerprint(object: &Object<'_>) -> [u8; 32] {
    if let Some((_, digest)) = object.compact {
        return digest;
    }
    let mut hash = Sha256::new();
    hash.update((object.geometry.len() as u64).to_le_bytes());
    hash.update(object.geometry);
    hash.update(object.attributes);
    hash.finalize().into()
}

pub(super) fn lengths(object: &Object<'_>) -> [u64; 2] {
    object
        .compact
        .map(|v| v.0)
        .unwrap_or([object.geometry.len() as u64, object.attributes.len() as u64])
}

/// Per-record retained bytes: the name, the fingerprint and allocation overhead.
fn record_bytes(name: &str) -> Result<usize> {
    288usize.checked_add(name.len()).ok_or("state_limit")
}

pub(super) struct Record {
    name: String,
    digest: [u8; 32],
    lengths: [u64; 2],
    _charge: Charge,
}
impl Record {
    pub(super) fn matches(&self, other: &Object<'_>) -> bool {
        self.name == other.name
            && self.lengths == lengths(other)
            && self.digest == fingerprint(other)
    }
    fn matches_digest(&self, other: &Object<'_>, digest: &[u8; 32]) -> bool {
        self.name == other.name && self.lengths == lengths(other) && self.digest == *digest
    }
    fn new(
        object: &Object<'_>,
        digest: [u8; 32],
        retained: &Arc<AtomicUsize>,
    ) -> Result<Arc<Self>> {
        let charge = Charge::new(record_bytes(object.name)?, retained)?;
        Ok(Arc::new(Self {
            name: object.name.to_owned(),
            digest,
            lengths: lengths(object),
            _charge: charge,
        }))
    }
}
impl PartialEq for Record {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.lengths == other.lengths && self.digest == other.digest
    }
}
impl Eq for Record {}

pub(super) struct Witness {
    records: HashMap<String, Arc<Record>>,
    pub(super) logical_bytes: usize,
    _charge: Charge,
}
impl Witness {
    pub(super) fn get(&self, id: &str) -> Option<&Record> {
        self.records.get(id).map(Arc::as_ref)
    }

    pub(super) fn build(
        data: &[u8],
        previous: Option<&Self>,
        retained: &Arc<AtomicUsize>,
    ) -> Result<Arc<Self>> {
        let objects = decode(data)?;
        let frame_bytes = objects
            .len()
            .checked_mul(192)
            .and_then(|n| n.checked_add(128))
            .ok_or("state_limit")?;
        // Logical size of what this state retains (not of the transient input batch,
        // which `decode` already bounds): frame/index entries plus every record.
        let mut logical_bytes = frame_bytes;
        for object in &objects {
            logical_bytes = logical_bytes
                .checked_add(record_bytes(object.name)?)
                .ok_or("state_limit")?;
        }
        if logical_bytes > MAX_STATE {
            return Err("state_limit");
        }
        let charge = Charge::new(frame_bytes, retained)?;
        let mut records = HashMap::with_capacity(objects.len());
        for object in objects {
            let digest = fingerprint(&object);
            let shared = previous
                .and_then(|p| p.records.get(object.id))
                .filter(|record| record.matches_digest(&object, &digest));
            let record = match shared {
                Some(record) => record.clone(),
                None => Record::new(&object, digest, retained)?,
            };
            records.insert(object.id.to_owned(), record);
        }
        Ok(Arc::new(Self {
            records,
            logical_bytes,
            _charge: charge,
        }))
    }

    /// Test hook: does `other` hold the very same immutable record for `id`?
    #[cfg(test)]
    pub(super) fn shares_record(&self, other: &Self, id: &str) -> bool {
        match (self.records.get(id), other.records.get(id)) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub(super) fn matches(&self, data: &[u8]) -> Result<bool> {
        let objects = decode(data)?;
        Ok(objects.len() == self.records.len()
            && objects.iter().all(|object| {
                self.get(object.id)
                    .is_some_and(|record| record.matches(object))
            }))
    }
}
impl PartialEq for Witness {
    fn eq(&self, other: &Self) -> bool {
        self.records == other.records
    }
}
impl Eq for Witness {}
