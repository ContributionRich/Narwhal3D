// SPDX-License-Identifier: GPL-3.0-or-later
//! DragCopy (#1860): leave a copy behind while dragging objects.
//!
//! MEASURED (help): the command "creates a copy of the object being dragged at the
//! current cursor location" and "only works while dragging objects with or without
//! using Gumball"; it is meant to be bound to a keyboard shortcut.
//!
//! Here, each run during a Gumball drag records the drag's transform so far; when the
//! drag ends, a copy of the dragged objects stays at each recorded place and the objects
//! themselves end where the drag ends -- ONE Undo step for the drag and its copies. Each
//! copy is the exact object through the exact transform (recipe and master, as Copy
//! makes them), never the display proxy. Esc during the drag cancels both.
//!
//! OURS (flagged): outside a Gumball drag it says it only works while dragging and does
//! nothing; with control points or sub-objects picked it is refused by name (not
//! implemented yet); with Alt-copy on as well, the drag's end is one more copy.
use super::{copy_each, App, Changed};
use crate::geom;
use std::collections::BTreeSet;

pub(super) const NAME: &str = "DragCopy";

impl App {
    /// `DragCopy`, typed or from its shortcut.
    pub(super) fn drag_copy_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next().unwrap_or("");
        if !word
            .trim_start_matches(['_', '-', '!', '\''])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        let redraw = Changed {
            redraw: true,
            ..Default::default()
        };
        let msg = match self.gum.as_mut() {
            None => format!("{NAME} only works while dragging objects; nothing was copied"),
            Some(_) if !self.sel_points.is_empty() || !self.sel_parts.is_empty() => {
                format!("{NAME}: copying control points or sub-objects is not implemented yet")
            }
            Some(g) if !g.moved => format!("{NAME}: drag the objects first"),
            Some(g) => {
                g.stamps.push(g.total);
                format!(
                    "{NAME}: a copy stays here when the drag ends ({} so far)",
                    g.stamps.len()
                )
            }
        };
        self.hud.cmd.message(msg);
        Some(redraw)
    }

    /// The end of a drag DragCopy ran in: the selection transformed by `m` and a copy at
    /// each of `stamps` (with Alt-copy `copy`, copies at `m` too and the originals stay),
    /// as ONE Undo record.
    pub(super) fn drag_copy_apply(
        &mut self,
        m: [f64; 16],
        copy: bool,
        stamps: &[[f64; 16]],
    ) -> Changed {
        let names: Vec<String> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| o.id_string())
            .collect();
        let before: BTreeSet<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let r: Result<bool, String> = if copy {
            let mut ms = stamps.to_vec();
            ms.push(m);
            copy_each(&mut self.history, &mut self.scene.doc, &names, &ms).map(|(_, c)| c)
        } else {
            self.drag_copy_record(&names, m, stamps)
        };
        let keep: Vec<u32> = (0..self.scene.doc.objects.len() as u32)
            .filter(|&k| {
                let o = &self.scene.doc.objects[k as usize];
                if copy {
                    !before.contains(&o.id)
                } else {
                    names.contains(&o.id_string())
                }
            })
            .collect();
        match r {
            Ok(changed) => {
                if changed {
                    self.scene.rebuild();
                }
                self.scene.selected = keep;
                Changed {
                    redraw: true,
                    geometry: false,
                    upload: changed,
                }
            }
            Err(e) => {
                self.hud.cmd.message(format!("{NAME}: {e}"));
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    /// One record: `names` moved by `m`, and exact copies of them at `stamps`.
    fn drag_copy_record(
        &mut self,
        names: &[String],
        m: [f64; 16],
        stamps: &[[f64; 16]],
    ) -> Result<bool, String> {
        let doc = &mut self.scene.doc;
        let h = &mut self.history;
        let originals: Vec<_> = names
            .iter()
            .filter_map(|n| doc.objects.iter().find(|o| &o.id_string() == n))
            .map(|o| (o.id, o.geometry.clone(), o.color))
            .collect();
        if originals.is_empty() {
            return Ok(false);
        }
        let mut copies = Vec::new();
        let mut sources = Vec::new();
        for s in stamps {
            for (id, g, _) in &originals {
                let mut g = g.clone();
                geom::transform(&mut g, s)?;
                sources.push((narwhal_host_document::Id(*id), *s));
                copies.push(g);
            }
        }
        let color = originals[0].2;
        if let Some(a) = h.authority.as_mut() {
            // The moved objects by the drag's transform, each copy from ITS source.
            a.pending_xform = Some(m);
            a.pending_copies = sources;
        }
        let attrs = h.named("Copy", vec![None; copies.len()]);
        h.set_new_attrs(attrs, Vec::new());
        let done = h.modify_and_add(doc, names, |_, g| geom::transform(g, &m), copies, color);
        if let Some(a) = h.authority.as_mut() {
            a.pending_xform = None;
            a.pending_copies.clear();
        }
        done.map(|_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::document::Geometry;
    use crate::snap;

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// The selected objects' bounding-box minimum x, by id order of the document.
    fn xs(a: &App) -> Vec<f64> {
        let mut v: Vec<f64> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| match &o.geometry {
                Geometry::Curve(c) => c.cvs[0] / c.cvs[3],
                _ => f64::NAN,
            })
            .collect();
        v.sort_by(f64::total_cmp);
        v
    }

    /// Presses the Gumball's x move arrow of the selection and drags by `dx` px.
    fn start_drag(a: &mut App) -> (f64, f64) {
        let w = a.gumball_widget(a.scene.active).expect("gumball");
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
            .expect("move arrow");
        let line = &h.hot[0];
        let (x, y) = snap::project(a.scene.camera(), line[line.len() / 2]).unwrap();
        a.press_with(x, y, false, false);
        (x, y)
    }

    /// A line dragged with the Gumball, DragCopy pressed half way: one copy stays where
    /// it was then and the line ends at the cursor, exactly, as ONE Undo step; Undo takes
    /// both back.
    #[test]
    fn drag_copy_leaves_a_copy_and_is_one_undo_step() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n0,1,0\n");
        a.scene.selected = vec![0];
        a.sync();
        let n = undos(&a);
        let (x, y) = start_drag(&mut a);
        a.cursor(x + 40.0, y);
        let half = a.gum.as_ref().unwrap().total[3];
        assert!(half > 0.0);
        typed(&mut a, "DragCopy\n");
        assert!(last(&a).contains("a copy stays here"), "{}", last(&a));
        a.cursor(x + 80.0, y);
        a.release(x + 80.0, y);
        let end = a.gum_last;
        assert!(end > half + 1e-9, "{end} {half}");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(undos(&a), n + 1, "the drag and its copy are one step");
        let got = xs(&a);
        assert!(
            (got[0] - half).abs() < 1e-9 && (got[1] - end).abs() < 1e-9,
            "{got:?}"
        );
        // The copy is the exact line: same degree and control points moved.
        for o in &a.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                panic!("a curve")
            };
            assert_eq!(c.cvs[1] / c.cvs[3], 0.0);
            assert_eq!(c.cvs[5] / c.cvs[7], 1.0);
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(xs(&a), vec![0.0]);
    }

    /// Esc during the drag cancels the drag and its copies; DragCopy outside a drag
    /// says it only works while dragging and changes nothing.
    #[test]
    fn drag_copy_outside_a_drag_or_cancelled_does_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n0,1,0\n");
        let n = undos(&a);
        typed(&mut a, "DragCopy\n");
        assert_eq!(
            last(&a),
            "DragCopy only works while dragging objects; nothing was copied"
        );
        assert_eq!(undos(&a), n);
        a.scene.selected = vec![0];
        a.sync();
        let (x, y) = start_drag(&mut a);
        a.cursor(x + 40.0, y);
        typed(&mut a, "DragCopy\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        a.release(x + 80.0, y);
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(undos(&a), n);
        assert_eq!(xs(&a), vec![0.0]);
    }
}
