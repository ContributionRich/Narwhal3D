// SPDX-License-Identifier: GPL-3.0-or-later
//! Document edits made by commands, with exactly one Undo step per applied command
//! effect. A record is the objects it removed and the objects it added (a move removes
//! the original and adds the moved object under the same id).
//!
//! The authoritative document (`narwhal_host_document`, [`History::authority`]) is the
//! document of record and keeps the Undo history; the host's [`Document`] is its display
//! cache. The one exception: exact OCCT solids cannot be stored in host_document yet (it
//! has no master-object constructor), so records touching ONLY solids live in a small
//! overlay here, interleaved with the authority's steps in one Undo order. A record that
//! mixes both is refused by name. Without an authority (unit tests) every record is
//! in-memory.

use crate::document::{Document, Geometry, NurbsCurve, Object};
use crate::tess::P3;

/// OURS: new objects take the default layer colour (black).
pub const DEFAULT_COLOR: [u8; 4] = [0, 0, 0, 255];

#[derive(Clone, Debug, Default)]
struct Record {
    removed: Vec<Object>,
    added: Vec<Object>,
}

/// One Undo step: the authority's next record, or an overlay (solids) record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Doc,
    Solids,
}

#[derive(Default)]
pub struct History {
    undo: Vec<Record>,
    redo: Vec<Record>,
    steps: Vec<Step>,
    redo_steps: Vec<Step>,
    next_id: u64,
    /// The authoritative document (Open/Save); every record is applied to it too.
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
        self.next_id += 1;
        // OURS: a version-4-shaped UUID from a per-session counter (no randomness, so
        // runs are reproducible); unique within the document this host edits.
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&self.next_id.to_le_bytes());
        id[8..].copy_from_slice(b"nwhost\x40\x80");
        id
    }

    /// A history over an authoritative document.
    pub fn with_authority(authority: crate::authority::Authority) -> Self {
        let mut h = Self {
            authority: Some(authority),
            ..Default::default()
        };
        h.sync_steps();
        h
    }

    /// Matches the Doc steps to the authority's own Undo records, which other editors
    /// (AI batches, their undo) also add and remove.
    fn sync_steps(&mut self) {
        let Some(a) = self.authority.as_ref() else {
            return;
        };
        let want = a.doc.undo_count();
        let mut have = self.steps.iter().filter(|s| **s == Step::Doc).count();
        while have > want {
            let k = self
                .steps
                .iter()
                .rposition(|s| *s == Step::Doc)
                .expect("counted");
            self.steps.remove(k);
            have -= 1;
        }
        while have < want {
            self.steps.push(Step::Doc);
            have += 1;
        }
    }

    fn commit(&mut self, doc: &mut Document, record: Record) -> Result<(), String> {
        let solid = |o: &Object| matches!(o.geometry, Geometry::Solid(_));
        let all = || record.removed.iter().chain(&record.added);
        let overlay = match self.authority.as_mut() {
            Some(a) if !all().any(solid) => {
                a.apply(&record.removed, &record.added)?;
                // The display already has these objects (the swap below).
                let _ = a.doc.take_changed();
                false
            }
            Some(_) if !all().all(solid) => {
                return Err(
                    "exact OCCT solids and other objects in one command are not \
                            supported yet (the document cannot store OCCT masters yet)"
                        .into(),
                )
            }
            _ => true,
        };
        swap(doc, &record.removed, &record.added);
        self.redo.clear();
        self.redo_steps.clear();
        if overlay {
            self.undo.push(record);
            self.steps.push(Step::Solids);
        } else {
            self.sync_steps();
        }
        Ok(())
    }

    /// Updates the display cache from the authority: only what it reports changed.
    pub fn refresh(&mut self, doc: &mut Document) -> Result<(), String> {
        match self.authority.as_mut() {
            Some(a) => crate::authority::refresh_changed(&mut a.doc, doc),
            None => Ok(()),
        }
    }

    /// Rebuilds the whole display cache (a layer shown or hidden changes many objects).
    pub fn refresh_all(&mut self, doc: &mut Document) -> Result<(), String> {
        let Some(a) = self.authority.as_mut() else {
            return Ok(());
        };
        let _ = a.doc.take_changed();
        let mut shown = crate::authority::display_cache(&a.doc)?;
        shown.objects.extend(
            doc.objects
                .iter()
                .filter(|o| matches!(o.geometry, Geometry::Solid(_)))
                .cloned(),
        );
        *doc = shown;
        Ok(())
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
                edit(&mut o.geometry)?;
                Ok(o)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let n = added.len();
        if n > 0 {
            self.commit(doc, Record { removed, added })?;
        }
        Ok(n)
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
        !self.undo.is_empty() || self.authority.as_ref().is_some_and(|a| a.doc.can_undo())
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty() || (self.authority.is_some() && !self.redo_steps.is_empty())
    }

    pub fn undo(&mut self, doc: &mut Document) -> bool {
        self.sync_steps();
        let step = if self.authority.is_some() {
            self.steps.pop()
        } else {
            (!self.undo.is_empty()).then_some(Step::Solids)
        };
        match step {
            Some(Step::Doc) => {
                let a = self.authority.as_mut().expect("Doc steps need one");
                // A layer record changes which objects show: redisplay them all.
                let layers = a.doc.undo_name() == Some("Layer");
                if a.doc.undo().is_err() {
                    self.steps.push(Step::Doc);
                    return false;
                }
                self.redo_steps.push(Step::Doc);
                if layers {
                    self.refresh_all(doc).is_ok()
                } else {
                    self.refresh(doc).is_ok()
                }
            }
            Some(Step::Solids) => {
                let r = self.undo.pop().expect("a Solids step has a record");
                swap(doc, &r.added, &r.removed);
                self.redo.push(r);
                self.redo_steps.push(Step::Solids);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let step = if self.authority.is_some() {
            self.redo_steps.pop()
        } else {
            (!self.redo.is_empty()).then_some(Step::Solids)
        };
        match step {
            Some(Step::Doc) => {
                let a = self.authority.as_mut().expect("Doc steps need one");
                // A layer record changes which objects show: redisplay them all.
                let layers = a.doc.redo_name() == Some("Layer");
                if a.doc.redo().is_err() {
                    self.redo_steps.push(Step::Doc);
                    return false;
                }
                self.steps.push(Step::Doc);
                if layers {
                    self.refresh_all(doc).is_ok()
                } else {
                    self.refresh(doc).is_ok()
                }
            }
            Some(Step::Solids) => {
                let r = self.redo.pop().expect("a Solids step has a record");
                swap(doc, &r.removed, &r.added);
                self.undo.push(r);
                self.steps.push(Step::Solids);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_record_per_edit_and_redo_cleared_by_a_new_edit() {
        let mut doc = Document::default();
        let mut h = History::default();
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
