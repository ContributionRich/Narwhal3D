// SPDX-License-Identifier: GPL-3.0-or-later
//! Document edits made by commands, with one Undo record per applied command effect.
//! Geometry is exact: a point is a point, a line is a degree-1 NURBS curve with the
//! openNURBS knot convention (`order + count - 2` knots, domain = its length, as
//! Rhino's line curves). Only additions exist so far, so a record is the objects it
//! appended; Undo removes them from the end, Redo appends them again.

use crate::document::{Document, Geometry, NurbsCurve, Object};
use crate::tess::P3;

/// OURS: new objects take the default layer colour (black).
pub const DEFAULT_COLOR: [u8; 4] = [0, 0, 0, 255];

#[derive(Default)]
pub struct History {
    undo: Vec<Vec<Object>>,
    redo: Vec<Vec<Object>>,
    next_id: u64,
}

pub fn line_curve(a: P3, b: P3) -> NurbsCurve {
    let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
    NurbsCurve {
        order: 2,
        knots: vec![0.0, len],
        cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        rational: false,
    }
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

    /// Appends `geometry` as one new object and one Undo record.
    pub fn add(&mut self, doc: &mut Document, geometry: Geometry) -> String {
        let object = Object {
            id: self.id(),
            color: DEFAULT_COLOR,
            geometry,
        };
        let name = object.id_string();
        doc.objects.push(object.clone());
        self.undo.push(vec![object]);
        self.redo.clear();
        name
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(record) = self.undo.pop() else {
            return false;
        };
        let keep = doc.objects.len() - record.len();
        debug_assert!(doc.objects[keep..] == record[..]);
        doc.objects.truncate(keep);
        self.redo.push(record);
        true
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(record) = self.redo.pop() else {
            return false;
        };
        doc.objects.extend(record.iter().cloned());
        self.undo.push(record);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_record_per_add_and_redo_cleared_by_a_new_edit() {
        let mut doc = Document::default();
        let mut h = History::default();
        h.add(&mut doc, Geometry::Point([1.0, 2.0, 3.0]));
        h.add(
            &mut doc,
            Geometry::Curve(line_curve([0.0; 3], [3.0, 4.0, 0.0])),
        );
        assert_eq!(doc.objects.len(), 2);
        assert!(h.undo(&mut doc));
        assert_eq!(doc.objects.len(), 1);
        assert!(h.redo(&mut doc));
        assert_eq!(doc.objects.len(), 2);
        assert!(h.undo(&mut doc) && h.undo(&mut doc));
        assert!(doc.objects.is_empty() && !h.undo(&mut doc));
        h.add(&mut doc, Geometry::Point([0.0; 3]));
        assert!(!h.can_redo());
    }

    #[test]
    fn a_line_is_an_exact_degree_one_curve_over_its_length() {
        let c = line_curve([0.0; 3], [3.0, 4.0, 0.0]);
        assert_eq!((c.order, c.knots.clone()), (2, vec![0.0, 5.0]));
        assert_eq!(c.cvs, vec![0.0, 0.0, 0.0, 1.0, 3.0, 4.0, 0.0, 1.0]);
    }
}
