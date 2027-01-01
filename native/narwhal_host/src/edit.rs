// SPDX-License-Identifier: GPL-3.0-or-later
//! Document edits made by commands, with exactly one Undo step per applied command
//! effect. A record is the objects it removed and the objects it added (a move removes
//! the original and adds the moved object under the same id).
//!
//! The authoritative document (`narwhal_host_document`, [`History::authority`]) is the
//! document of record and keeps the ONLY Undo history -- exact OCCT solids included, as
//! masters with their recipes. The host's [`Document`] is its display cache. This type
//! only turns records into authority transactions and refreshes the cache; without an
//! authority every edit is refused by name.

use crate::document::{Document, Geometry, NurbsCurve, Object};
use crate::tess::P3;

/// OURS: new objects take the default layer colour (black).
pub const DEFAULT_COLOR: [u8; 4] = [0, 0, 0, 255];

#[derive(Clone, Debug, Default)]
struct Record {
    removed: Vec<Object>,
    added: Vec<Object>,
}

#[derive(Default)]
pub struct History {
    next_id: u64,
    /// Python `NarwhalContext.counters` (object names `base<n>`).
    counters: std::collections::HashMap<String, u64>,
    /// The authoritative document (Open/Save); every record is applied to it.
    pub authority: Option<crate::authority::Authority>,
}

pub fn line_curve(a: P3, b: P3) -> NurbsCurve {
    crate::geom::polyline(&[a, b])
}

fn swap(doc: &mut Document, out: &[Object], back: &[Object]) {
    doc.objects.retain(|o| !out.iter().any(|r| r.id == o.id));
    doc.objects.extend(back.iter().cloned());
}

impl History {
    fn id(&mut self) -> [u8; 16] {
        loop {
            self.next_id += 1;
            // OURS: a version-4-shaped UUID from a per-session counter (no randomness, so
            // runs are reproducible); unique within the document this host edits -- a
            // reopened file this host saved already holds the counter's first ids.
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&self.next_id.to_le_bytes());
            id[8..].copy_from_slice(b"nwhost\x40\x80");
            let taken = self
                .authority
                .as_ref()
                .is_some_and(|a| a.doc.object(narwhal_host_document::Id(id)).is_some());
            if !taken {
                return id;
            }
        }
    }

    /// A history over an authoritative document.
    pub fn with_authority(authority: crate::authority::Authority) -> Self {
        let mut h = Self {
            authority: Some(authority),
            ..Default::default()
        };
        h.seed_counters_from_names();
        h
    }

    /// commands.rebuild_display: keep `next_name` past every name the opened document
    /// holds ("Box7" -> Box:7), so a new Box never reuses a name in the file.
    fn seed_counters_from_names(&mut self) {
        let Some(a) = self.authority.as_ref() else {
            return;
        };
        for o in a.doc.objects() {
            let name = &o.attributes.name;
            let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            if digits == 0 {
                continue;
            }
            let (base, n) = name.split_at(name.len() - digits);
            if let Ok(n) = n.parse::<u64>() {
                let c = self.counters.entry(base.to_string()).or_insert(0);
                *c = (*c).max(n);
            }
        }
    }

    fn commit(&mut self, doc: &mut Document, record: Record) -> Result<(), String> {
        let a = self
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        a.apply(&record.removed, &record.added)?;
        let solid = |o: &Object| matches!(o.geometry, Geometry::Solid(_));
        if record.removed.iter().chain(&record.added).any(solid) {
            // Solids display from what the document now holds (the composed recipe).
            crate::authority::refresh_changed(&mut a.doc, doc, a.page)
        } else {
            // The display already has these objects.
            let _ = a.doc.take_changed();
            swap(doc, &record.removed, &record.added);
            Ok(())
        }
    }

    /// Updates the display cache from the authority: only what it reports changed.
    pub fn refresh(&mut self, doc: &mut Document) -> Result<(), String> {
        match self.authority.as_mut() {
            Some(a) => crate::authority::refresh_changed(&mut a.doc, doc, a.page),
            None => Ok(()),
        }
    }

    /// Rebuilds the whole display cache (a layer shown or hidden changes many objects).
    pub fn refresh_all(&mut self, doc: &mut Document) -> Result<(), String> {
        let Some(a) = self.authority.as_mut() else {
            return Ok(());
        };
        let _ = a.doc.take_changed();
        *doc = crate::authority::display_cache_of(&a.doc, a.page)?;
        Ok(())
    }

    /// Layer and/or name for the NEXT record's new objects (in order), and a group name
    /// that gathers them -- all applied inside that record's ONE Undo step.
    pub fn set_new_attrs(&mut self, attrs: Vec<crate::authority::NewAttrs>, groups: Vec<String>) {
        if let Some(a) = self.authority.as_mut() {
            a.pending_attrs = attrs.into();
            a.pending_groups = groups;
        }
    }

    /// The Undo name of the next document edits (the running command's name, as today's
    /// "Undoing Box"); the label stays until another command starts.
    pub fn set_label(&mut self, name: &str) {
        if let Some(a) = self.authority.as_mut() {
            a.edit_label = name.to_string();
        }
    }

    /// Python `NarwhalContext.next_name`: `base` + a per-session counter per base.
    pub fn next_name(&mut self, base: &str) -> String {
        let n = self.counters.entry(base.to_string()).or_insert(0);
        *n += 1;
        format!("{base}{n}")
    }

    /// Import as the app's Import command: the new objects named by [`Self::next_name`].
    pub fn import_message(&mut self, path: &std::path::Path) -> Result<String, String> {
        let counters = &mut self.counters;
        let a = self.authority.as_mut().ok_or("no document authority")?;
        a.import_message_named(path, &mut |base| {
            let n = counters.entry(base.to_string()).or_insert(0);
            *n += 1;
            format!("{base}{n}")
        })
    }

    /// `next_name(base)` for each of `layers`' new objects, with that layer.
    pub fn named(
        &mut self,
        base: &str,
        layers: impl IntoIterator<Item = Option<narwhal_host_document::Id>>,
    ) -> Vec<crate::authority::NewAttrs> {
        layers
            .into_iter()
            .map(|layer| crate::authority::NewAttrs {
                layer,
                name: Some(self.next_name(base)),
                group: None,
            })
            .collect()
    }

    /// Appends new objects as one Undo record; returns their names.
    pub fn add_all(
        &mut self,
        doc: &mut Document,
        geometry: Vec<Geometry>,
        color: [u8; 4],
    ) -> Result<Vec<String>, String> {
        let added: Vec<Object> = geometry
            .into_iter()
            .map(|geometry| Object {
                id: self.id(),
                color,
                geometry,
            })
            .collect();
        let names = added.iter().map(Object::id_string).collect();
        self.commit(
            doc,
            Record {
                removed: Vec::new(),
                added,
            },
        )?;
        Ok(names)
    }

    /// Removes the named objects and appends new ones as ONE Undo record (a Boolean
    /// that deletes its inputs); returns the new names.
    pub fn replace(
        &mut self,
        doc: &mut Document,
        remove: &[String],
        geometry: Vec<Geometry>,
        color: [u8; 4],
    ) -> Result<Vec<String>, String> {
        let removed: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| remove.contains(&o.id_string()))
            .cloned()
            .collect();
        let added: Vec<Object> = geometry
            .into_iter()
            .map(|geometry| Object {
                id: self.id(),
                color,
                geometry,
            })
            .collect();
        let names = added.iter().map(Object::id_string).collect();
        self.commit(doc, Record { removed, added })?;
        Ok(names)
    }

    pub fn add(&mut self, doc: &mut Document, geometry: Geometry) -> Result<String, String> {
        Ok(self.add_all(doc, vec![geometry], DEFAULT_COLOR)?.remove(0))
    }

    /// Removes the named objects as one record; returns how many were removed.
    pub fn delete(&mut self, doc: &mut Document, names: &[String]) -> Result<usize, String> {
        let removed: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| names.contains(&o.id_string()))
            .cloned()
            .collect();
        let n = removed.len();
        if n > 0 {
            self.commit(
                doc,
                Record {
                    removed,
                    added: Vec::new(),
                },
            )?;
        }
        Ok(n)
    }

    /// Replaces each named object by `edit(object)` (same id) as one record.
    pub fn modify(
        &mut self,
        doc: &mut Document,
        names: &[String],
        edit: impl Fn(&mut Geometry) -> Result<(), String>,
    ) -> Result<usize, String> {
        self.modify_each(doc, names, |_, g| edit(g))
    }

    /// [`History::modify`] with the object's id handed to `edit`.
    pub fn modify_each(
        &mut self,
        doc: &mut Document,
        names: &[String],
        edit: impl Fn(&[u8; 16], &mut Geometry) -> Result<(), String>,
    ) -> Result<usize, String> {
        let removed: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| names.contains(&o.id_string()))
            .cloned()
            .collect();
        // All or nothing: one refusal leaves the document untouched.
        let added = removed
            .iter()
            .map(|o| {
                let mut o = o.clone();
                edit(&o.id, &mut o.geometry)?;
                Ok(o)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let n = added.len();
        if n > 0 {
            self.commit(doc, Record { removed, added })?;
        }
        Ok(n)
    }

    /// [`History::modify_each`] with the objects `remove` deleted in the same Undo record
    /// (curves joined into the first one).
    pub fn modify_and_delete(
        &mut self,
        doc: &mut Document,
        names: &[String],
        remove: &[String],
        edit: impl Fn(&[u8; 16], &mut Geometry) -> Result<(), String>,
    ) -> Result<usize, String> {
        let named = |names: &[String]| -> Vec<Object> {
            doc.objects
                .iter()
                .filter(|o| names.contains(&o.id_string()))
                .cloned()
                .collect()
        };
        let mut removed = named(names);
        let mut added = removed.clone();
        for o in &mut added {
            edit(&o.id, &mut o.geometry)?;
        }
        removed.extend(named(remove));
        let n = added.len();
        self.commit(doc, Record { removed, added })?;
        Ok(n)
    }

    /// [`History::modify_each`] with new objects appended, as ONE Undo record (a mesh that
    /// loses faces to a new mesh); returns the new objects' names.
    pub fn modify_and_add(
        &mut self,
        doc: &mut Document,
        names: &[String],
        edit: impl Fn(&[u8; 16], &mut Geometry) -> Result<(), String>,
        geometry: Vec<Geometry>,
        color: [u8; 4],
    ) -> Result<Vec<String>, String> {
        let removed: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| names.contains(&o.id_string()))
            .cloned()
            .collect();
        let mut added = removed
            .iter()
            .map(|o| {
                let mut o = o.clone();
                edit(&o.id, &mut o.geometry)?;
                Ok(o)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let new: Vec<Object> = geometry
            .into_iter()
            .map(|geometry| Object {
                id: self.id(),
                color,
                geometry,
            })
            .collect();
        let out = new.iter().map(Object::id_string).collect();
        added.extend(new);
        self.commit(doc, Record { removed, added })?;
        Ok(out)
    }

    /// The named objects' geometry, in document order.
    /// The named objects' geometry and colour, in `names` order (missing names skipped).
    pub fn geometry_of(doc: &Document, names: &[String]) -> Vec<(Geometry, [u8; 4])> {
        names
            .iter()
            .filter_map(|n| doc.objects.iter().find(|o| &o.id_string() == n))
            .map(|o| (o.geometry.clone(), o.color))
            .collect()
    }

    pub fn can_undo(&self) -> bool {
        self.authority.as_ref().is_some_and(|a| a.doc.can_undo())
    }

    pub fn can_redo(&self) -> bool {
        self.authority.as_ref().is_some_and(|a| a.doc.can_redo())
    }

    /// One step back in the document's Undo history, then redisplay (everything after
    /// a layer record, which changes which objects show).
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        self.step(doc, false)
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        self.step(doc, true)
    }

    /// The name of the step Undo (or Redo) would take next.
    pub fn next_step_name(&self, redo: bool) -> Option<String> {
        let a = self.authority.as_ref()?;
        if redo {
            a.doc.redo_name().map(str::to_string)
        } else {
            a.doc.undo_name().map(str::to_string)
        }
    }

    fn step(&mut self, doc: &mut Document, redo: bool) -> bool {
        let Some(a) = self.authority.as_mut() else {
            return false;
        };
        let name = if redo {
            a.doc.redo_name()
        } else {
            a.doc.undo_name()
        };
        let layer_step = name == Some("Layer");
        let layers = a.doc.layers().to_vec();
        let hatch_scale = a.doc.model_hatch_scale();
        let done = if redo { a.doc.redo() } else { a.doc.undo() };
        if done.is_err() {
            return false;
        }
        // Whatever the step is called (OneLayerOff, a restored layer state): a layer shown
        // or hidden changes objects the step itself does not name.
        // The document hatch scale (HatchScale) redraws every patterned hatch.
        if layer_step || a.doc.layers() != layers || a.doc.model_hatch_scale() != hatch_scale {
            self.refresh_all(doc).is_ok()
        } else {
            self.refresh(doc).is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_record_per_edit_and_redo_cleared_by_a_new_edit() {
        let mut doc = Document::default();
        let mut h = History::with_authority(crate::authority::Authority::new().unwrap());
        let p = h.add(&mut doc, Geometry::Point([1.0, 2.0, 3.0])).unwrap();
        h.add(
            &mut doc,
            Geometry::Curve(line_curve([0.0; 3], [3.0, 4.0, 0.0])),
        )
        .unwrap();
        assert_eq!(doc.objects.len(), 2);
        assert_eq!(
            h.modify(&mut doc, std::slice::from_ref(&p), |g| {
                crate::geom::translate(g, [1.0, 0.0, 0.0])
            }),
            Ok(1)
        );
        let moved = |d: &Document| {
            d.objects
                .iter()
                .any(|o| o.geometry == Geometry::Point([2.0, 2.0, 3.0]))
        };
        assert!(moved(&doc));
        assert!(h.undo(&mut doc));
        assert!(!moved(&doc) && doc.objects.len() == 2);
        assert!(h.redo(&mut doc) && moved(&doc));
        assert_eq!(h.delete(&mut doc, &[p]), Ok(1));
        assert_eq!(doc.objects.len(), 1);
        assert!(h.undo(&mut doc) && doc.objects.len() == 2 && moved(&doc));
        h.add(&mut doc, Geometry::Point([0.0; 3])).unwrap();
        assert!(!h.can_redo());
    }

    #[test]
    fn a_line_is_an_exact_degree_one_curve_over_its_length() {
        let c = line_curve([0.0; 3], [3.0, 4.0, 0.0]);
        assert_eq!((c.order, c.knots.clone()), (2, vec![0.0, 5.0]));
        assert_eq!(c.cvs, vec![0.0, 0.0, 0.0, 1.0, 3.0, 4.0, 0.0, 1.0]);
    }
}
