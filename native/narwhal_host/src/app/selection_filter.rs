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
//! one face; polysurfaces are breps of more and exact solids.
//!
//! MEASURED (help selectionfilter.htm): the types Points, Curves, Surfaces, Polysurfaces,
//! SubDs, Meshes, Annotations ("Dimensions, Leaders, Dots, and Text"), Lights, Blocks,
//! Control points, Point clouds, Hatches and Others ("the object types that are not
//! explicitly listed ... Clipping Planes, Cages, Detail views"). The document class
//! decides (ON_SubD, ON_PointCloud, ON_Hatch, ON_Light, ON_InstanceRef...); a class
//! no type names is Others. Control points and Sub-objects filter grips and sub-object
//! picks, which are not wired to the filter yet, so they are refused by name.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;

pub(super) const NAME: &str = "SelectionFilter";

/// The filterable types, in option order, with their bit.
const TYPES: [(&str, u16); 12] = [
    ("Points", 1),
    ("Curves", 2),
    ("Surfaces", 4),
    ("Polysurfaces", 8),
    ("SubDs", 256),
    ("Meshes", 16),
    ("Annotations", 32),
    ("Lights", 64),
    ("Blocks", 128),
    ("PointClouds", 512),
    ("Hatches", 1024),
    ("Others", 2048),
];

/// MEASURED filter types not wired yet (refused by name).
const NOT_YET: [&str; 2] = ["ControlPoints", "SubObjects"];

/// The type bit of a document class, when the class decides it.
fn class_bit(class: &str) -> Option<u16> {
    Some(match class {
        "ON_Point" => 1,
        "ON_SubD" => 256,
        "ON_Mesh" => 16,
        "ON_Text" | "ON_TextDot" | "ON_Leader" | "ON_Centermark" => 32,
        c if c.starts_with("ON_Dim") => 32,
        "ON_Light" => 64,
        "ON_InstanceRef" => 128,
        "ON_PointCloud" => 512,
        "ON_Hatch" => 1024,
        c if c.ends_with("Curve") => 2,
        // Breps, extrusions and surfaces: by face count (the drawn geometry).
        "ON_Brep" | "ON_Extrusion" => return None,
        c if c.ends_with("Surface") && c != "ON_ClippingPlaneSurface" => return None,
        _ => 2048,
    })
}

/// The type bit of one geometry.
fn type_bit(g: &Geometry) -> u16 {
    match g {
        Geometry::Point(_) => 1,
        Geometry::Points(_) => 512,
        Geometry::Curve(_) => 2,
        Geometry::Brep { faces, .. } if faces.len() == 1 => 4,
        Geometry::Brep { .. } | Geometry::Solid(_) => 8,
        Geometry::Mesh { .. } => 16,
        Geometry::SubD(_) => 256,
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
        if let Some(n) = NOT_YET.iter().find(|n| n.eq_ignore_ascii_case(w)) {
            return Err(format!("{NAME}: the {n} filter is not implemented yet"));
        }
        let w = if w.eq_ignore_ascii_case("hatch") {
            "Hatches"
        } else {
            w
        };
        let Some((_, bit)) = TYPES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(w) || n[..n.len() - 1].eq_ignore_ascii_case(w))
        else {
            return Err(format!(
                "{NAME}: unknown option '{w}'; type Points, Curves, Surfaces, Polysurfaces, \
                 SubDs, Meshes, Annotations, Lights, Blocks, PointClouds, Hatches, Others \
                 or Disable"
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
        // DERIVED (commands/matchannotation.htm: it changes annotations' properties):
        // MatchAnnotation's select prompts take only texts, leaders and dimensions, as a
        // GetObject filter would; a curve cannot be picked there at all.
        if (self.shapec.as_ref()).is_some_and(|r| r.name == "MatchAnnotation")
            && !self.match_annotation_pickable(k as u32)
        {
            return false;
        }
        match (self.sel_type_filter, self.scene.doc.objects.get(k)) {
            (Some(mask), Some(o)) => {
                let class = (self.history.authority.as_ref())
                    .and_then(|a| a.doc.object(hd::Id(o.id)))
                    .and_then(|d| class_bit(&d.geometry.class));
                mask & class.unwrap_or_else(|| type_bit(&o.geometry)) != 0
            }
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

    /// A point cloud passes the PointClouds filter (MEASURED "Point clouds") and no other.
    #[test]
    fn a_point_cloud_is_picked_under_the_points_filter() {
        let mut a = super::super::tests::four_views();
        typed(&mut a, "Point\n0,0,0\nPoint\n1,0,0\n");
        a.scene.selected.clear();
        typed(&mut a, "PointCloud\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Delete\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        a.scene.selected.clear();
        typed(&mut a, "SelectionFilter Curves\nSelAll\n");
        assert!(a.scene.selected.is_empty(), "Curves");
        typed(&mut a, "SelectionFilter Points\nSelAll\n");
        assert!(a.scene.selected.is_empty(), "Points");
        typed(&mut a, "SelectionFilter PointClouds\nSelAll\n");
        assert_eq!(a.scene.selected, vec![0], "PointClouds");
        a.scene.selected.clear();
        typed(&mut a, "SelectionFilter Others SubDs Hatches\nSelAll\n");
        assert!(a.scene.selected.is_empty(), "Others/SubDs/Hatches");
    }

    /// A hatch is a Hatches object (MEASURED), not an Annotation; a class no type names
    /// is Others; Control points are refused by name.
    #[test]
    fn hatches_others_and_refusals() {
        assert_eq!(super::class_bit("ON_Hatch"), Some(1024));
        assert_eq!(super::class_bit("ON_TextDot"), Some(32));
        assert_eq!(super::class_bit("ON_DimLinear"), Some(32));
        assert_eq!(super::class_bit("ON_SubD"), Some(256));
        assert_eq!(super::class_bit("ON_ClippingPlaneSurface"), Some(2048));
        assert_eq!(super::class_bit("ON_DetailView"), Some(2048));
        assert_eq!(super::class_bit("ON_NurbsCurve"), Some(2));
        assert_eq!(super::class_bit("ON_Brep"), None);
        assert_eq!(super::class_bit("ON_PlaneSurface"), None);
        let mut a = box_and_line();
        typed(&mut a, "SelectionFilter ControlPoints\n");
        assert!(
            last(&a).contains("ControlPoints filter is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, "SelectionFilter Hatch Curves\n");
        assert_eq!(
            last(&a),
            "Selection filter: only Curves, Hatches can be picked"
        );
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
