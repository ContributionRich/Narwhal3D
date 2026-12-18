// SPDX-License-Identifier: GPL-3.0-or-later
//! Document edits made by commands, with exactly one Undo record per applied command
//! effect. A record is the objects it removed and the objects it added (a move removes
//! the original and adds the moved object under the same id), so Undo and Redo are
//! the same swap in opposite directions. Geometry is exact (see `geom`).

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
    undo: Vec<Record>,
    redo: Vec<Record>,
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

    fn commit(&mut self, doc: &mut Document, record: Record) -> Result<(), String> {
        if let Some(a) = self.authority.as_mut() {
            a.apply(&record.removed, &record.added)?;
        }
        swap(doc, &record.removed, &record.added);
        self.undo.push(record);
        self.redo.clear();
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
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(r) = self.undo.pop() else {
            return false;
        };
        if let Some(a) = self.authority.as_mut() {
            if a.doc.undo().is_err() {
                self.undo.push(r);
                return false;
            }
        }
        swap(doc, &r.added, &r.removed);
        self.redo.push(r);
        true
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(r) = self.redo.pop() else {
            return false;
        };
        if let Some(a) = self.authority.as_mut() {
            if a.doc.redo().is_err() {
                self.redo.push(r);
                return false;
            }
        }
        swap(doc, &r.removed, &r.added);
        self.undo.push(r);
        true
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
