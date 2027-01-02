//! Generational slot storage. A removed slot is reused with a new generation,
//! so an id taken before the removal never names the replacement.

use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub(crate) struct Slots<T> {
    items: Vec<(u32, Option<T>)>,
    free: BTreeSet<u32>,
}

impl<T> Default for Slots<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            free: BTreeSet::new(),
        }
    }
}

impl<T> Slots<T> {
    /// Stores `value` in the lowest free slot and returns (index, generation).
    pub(crate) fn insert(&mut self, value: T) -> (u32, u32) {
        if let Some(index) = self.free.pop_first() {
            let slot = &mut self.items[index as usize];
            slot.1 = Some(value);
            (index, slot.0)
        } else {
            let index = u32::try_from(self.items.len()).expect("SubD component count exceeds u32");
            self.items.push((0, Some(value)));
            (index, 0)
        }
    }

    /// Appends a slot exactly as recorded, live or dead.
    pub(crate) fn push_recorded(&mut self, generation: u32, value: Option<T>) {
        if value.is_none() {
            self.free.insert(self.items.len() as u32);
        }
        self.items.push((generation, value));
    }

    pub(crate) fn remove(&mut self, index: u32) {
        let slot = &mut self.items[index as usize];
        if slot.1.take().is_some() {
            slot.0 = slot.0.wrapping_add(1);
            self.free.insert(index);
        }
    }

    pub(crate) fn get(&self, index: u32) -> Option<&T> {
        self.items.get(index as usize)?.1.as_ref()
    }

    pub(crate) fn get_mut(&mut self, index: u32) -> Option<&mut T> {
        self.items.get_mut(index as usize)?.1.as_mut()
    }

    pub(crate) fn generation(&self, index: u32) -> Option<u32> {
        self.items.get(index as usize).map(|slot| slot.0)
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len() - self.free.len()
    }

    /// Every slot in index order, dead ones included.
    pub(crate) fn records(&self) -> impl ExactSizeIterator<Item = (u32, Option<&T>)> {
        self.items.iter().map(|(g, v)| (*g, v.as_ref()))
    }

    /// Live slots in index order as (index, generation, value).
    pub(crate) fn iter(&self) -> impl Iterator<Item = (u32, u32, &T)> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(i, (g, v))| v.as_ref().map(|v| (i as u32, *g, v)))
    }
}
