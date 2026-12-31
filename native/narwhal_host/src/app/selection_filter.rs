// SPDX-License-Identifier: GPL-3.0-or-later
//! SelectionFilter (#1741): limit what picking can select by object type.
//!
//! One predicate, [`App::pick_admits`], decides whether an object may be picked. It
//! reaches every pick path from two places: [`App::pick_blocked`], which every selection
//! command builds its locked rows from (SelAll, SelCrv, SelWindow, SelCrossing ... and
//! the typed ones), and `select_scene` / `pick_object`, which clicks, window and
//! crossing rectangles go through. A filtered object is treated as locked for picking:
//! still drawn, still snapped to, never selected.
//!
//! OURS: the options are typed on the line. `SelectionFilter Curves Points` lets only
//! those types be picked; `SelectionFilter Disable` (or `All`) restores normal picking;
//! `SelectionFilter` alone reports the active filter. The filter lasts for the session
//! and never changes the document, so it records no Undo step. Surfaces are breps of
//! one face; polysurfaces are breps of more and exact solids. Lights are accepted as a
//! type, but the document holds none, so filtering to Lights alone picks nothing.
use super::{App, Changed};
use crate::document::Geometry;

pub(super) const NAME: &str = "SelectionFilter";

/// The filterable types, in option order, with their bit.
const TYPES: [(&str, u16); 8] = [
    ("Points", 1),
    ("Curves", 2),
    ("Surfaces", 4),
    ("Polysurfaces", 8),
    ("Meshes", 16),
    ("Annotations", 32),
    ("Lights", 64),
    ("Blocks", 128),
];

/// The type bit of one geometry.
fn type_bit(g: &Geometry) -> u16 {
    match g {
        Geometry::Point(_) => 1,
        // OURS: a point cloud passes the Points filter (no separate point cloud type yet).
        Geometry::Points(_) => 1,
        Geometry::Curve(_) => 2,
        Geometry::Brep { faces, .. } if faces.len() == 1 => 4,
        Geometry::Brep { .. } | Geometry::Solid(_) => 8,
        Geometry::Mesh { .. } => 16,
        Geometry::Annotation { .. } => 32,
        Geometry::Instance(_) => 128,
    }
}

/// The filter a line's options ask for: `Ok(None)` is no filter.
fn parse(rest: &str) -> Result<Option<u16>, String> {
    let mut mask = 0u16;
    for w in rest.split_whitespace() {
        let w = w.trim_start_matches(['_', '-']);
        if w.eq_ignore_ascii_case("disable") || w.eq_ignore_ascii_case("all") {
            return Ok(None);
        }
        let Some((_, bit)) = TYPES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(w) || n[..n.len() - 1].eq_ignore_ascii_case(w))
        else {
            return Err(format!(
                "{NAME}: unknown option '{w}'; type Points, Curves, Surfaces, Polysurfaces, \
                 Meshes, Annotations, Lights, Blocks or Disable"
            ));
        };
        mask |= bit;
    }
    Ok(Some(mask))
}

fn describe(filter: Option<u16>) -> String {
    match filter {
        None => "Selection filter disabled: every object type can be picked".into(),
        Some(m) => {
            let on: Vec<&str> = TYPES
                .iter()
                .filter(|(_, b)| m & b != 0)
                .map(|(n, _)| *n)
                .collect();
            format!("Selection filter: only {} can be picked", on.join(", "))
        }
    }
}

impl App {
    /// Whether object row `k` passes the selection filter.
    pub(super) fn pick_admits(&self, k: usize) -> bool {
        match (self.sel_type_filter, self.scene.doc.objects.get(k)) {
            (Some(mask), Some(o)) => mask & type_bit(&o.geometry) != 0,
            _ => true,
        }
    }

    /// Ids no pick may select: the locked objects and those the filter excludes.
    pub(super) fn pick_blocked(&self) -> Vec<[u8; 16]> {
        let mut v: Vec<[u8; 16]> = self.scene.doc.locked.iter().copied().collect();
        v.extend(
            (self.scene.doc.objects.iter().enumerate())
                .filter(|&(k, _)| !self.pick_admits(k))
                .map(|(_, o)| o.id),
        );
        v
    }

    /// `SelectionFilter [types... | Disable]` typed with its options on one line.
    pub(super) fn selection_filter_command(&mut self, line: &str) -> Option<Changed> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        if !word
            .trim_start_matches(['_', '-', '!', '\''])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let msg = if rest.trim().is_empty() {
            describe(self.sel_type_filter)
        } else {
            match parse(rest) {
                Ok(f) => {
                    self.sel_type_filter = f;
                    describe(f)
                }
                Err(e) => e,
            }
        };
        self.hud.cmd.message(msg);
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, last, typed};
    use crate::snap;

    /// A box (one polysurface) and a line, side by side in Top.
    fn box_and_line() -> super::App {
        let mut a = four_views();
        a.scene.active = 0; // Top
        a.hud.toggle("gumball");
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        typed(&mut a, "Line\n4,0,0\n6,0,0\n");
        a.scene.selected.clear();
        a.sync();
        a
    }

    fn px(a: &super::App, p: [f64; 3]) -> (f64, f64) {
        snap::project(a.scene.camera(), p).unwrap()
    }

    fn window(a: &mut super::App, p: [f64; 3], q: [f64; 3]) {
        let (p, q) = (px(a, p), px(a, q));
        a.press_with(p.0, p.1, false, false);
        a.cursor(q.0, q.1);
        a.release(q.0, q.1);
    }

    #[test]
    fn curves_filter_limits_window_click_and_typed_selection() {
        let mut a = box_and_line();
        typed(&mut a, "SelectionFilter Curves\n");
        assert_eq!(last(&a), "Selection filter: only Curves can be picked");
        // Window over both: only the line.
        window(&mut a, [-3.0, -3.0, 0.0], [8.0, 5.0, 0.0]);
        assert_eq!(a.scene.selected, vec![1], "window");
        // Crossing (right to left) over both: only the line.
        a.scene.selected.clear();
        a.sync();
        window(&mut a, [8.0, 5.0, 0.0], [-3.0, -3.0, 0.0]);
        assert_eq!(a.scene.selected, vec![1], "crossing");
        // A click on the box picks nothing.
        a.scene.selected.clear();
        a.sync();
        let (x, y) = px(&a, [1.0, 0.0, 2.0]);
        assert_eq!(a.pick_object(x, y), None, "pick_object");
        a.click(x, y);
        assert!(a.scene.selected.is_empty(), "click");
        // Typed selection commands.
        typed(&mut a, "SelAll\n");
        assert_eq!(a.scene.selected, vec![1], "SelAll");
        typed(&mut a, "SelNone\nSelPolysrf\n");
        assert!(a.scene.selected.is_empty(), "SelPolysrf");
        typed(&mut a, "SelWindow\n-3,-3\n8,5\n");
        assert_eq!(a.scene.selected, vec![1], "SelWindow");
        // Disable restores normal picking; no Undo step, document unchanged.
        let objects = a.scene.doc.objects.len();
        typed(&mut a, "SelNone\nSelectionFilter Disable\n");
        typed(&mut a, "SelAll\n");
        assert_eq!(a.scene.selected, vec![0, 1]);
        a.scene.selected.clear();
        a.sync();
        a.click(x, y);
        assert_eq!(a.scene.selected, vec![0], "click after Disable");
        assert_eq!(a.scene.doc.objects.len(), objects);
    }

    /// A point cloud passes the Points filter (OURS) and no other.
    #[test]
    fn a_point_cloud_is_picked_under_the_points_filter() {
        let mut a = super::super::tests::four_views();
        typed(&mut a, "Point\n0,0,0\nPoint\n1,0,0\n");
        a.scene.selected.clear();
        typed(&mut a, "PointCloud\nDeleteInput=Yes\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        a.scene.selected.clear();
        typed(&mut a, "SelectionFilter Curves\nSelAll\n");
        assert!(a.scene.selected.is_empty(), "Curves");
        typed(&mut a, "SelectionFilter Points\nSelAll\n");
        assert_eq!(a.scene.selected, vec![0], "Points");
    }

    #[test]
    fn polysurface_filter_and_bad_options() {
        let mut a = box_and_line();
        typed(&mut a, "SelectionFilter Polysurfaces Points\n");
        window(&mut a, [-3.0, -3.0, 0.0], [8.0, 5.0, 0.0]);
        assert_eq!(a.scene.selected, vec![0]);
        typed(&mut a, "SelectionFilter Spline\n");
        assert!(last(&a).contains("unknown option 'Spline'"), "{}", last(&a));
        typed(&mut a, "SelectionFilter\n");
        assert_eq!(
            last(&a),
            "Selection filter: only Points, Polysurfaces can be picked",
            "a bad option keeps the filter"
        );
    }
}
