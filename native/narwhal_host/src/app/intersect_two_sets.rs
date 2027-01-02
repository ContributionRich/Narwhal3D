// SPDX-License-Identifier: GPL-3.0-or-later
//! IntersectTwoSets (#91): each object of a first set is intersected with each object of a
//! second set, never two objects of the same set. A child module of `curves1` sharing its
//! running-tool state; the exact intersections are `Intersect`'s own (`intersect::Found`).
//!
//! A selection made before the command is the first set. The new points and curves are named
//! and placed like `Intersect`'s, on the layer of the first object of the first set, in ONE
//! Undo step; a run that finds nothing records none.
//!
//! OURS: an object of the first set cannot be in the second one. Curves, surfaces,
//! polysurfaces and solids are taken; anything else (meshes, points, annotations, blocks) is
//! refused by name when its set is finished, and the set is asked for again.
use super::*;
use crate::app::intersect::Found;

const NAME: &str = "IntersectTwoSets";

pub(super) fn prompt(first: bool) -> &'static str {
    if first {
        "Select first set of objects. Press Enter when done:"
    } else {
        "Select second set of objects. Press Enter when done:"
    }
}

/// One object of a set, as the intersections read it.
enum Input {
    Curve(NurbsCurve),
    /// An exact surface, polysurface or solid.
    Shape(serde_json::Value),
}

impl App {
    /// The object's name and exact form, or why it cannot be intersected.
    fn two_sets_input(&self, id: hd::Id) -> Result<(String, Input), String> {
        let name = self.label_of(id);
        let what = match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => return Ok((name, Input::Curve(c))),
            Some(Geometry::Brep { .. } | Geometry::Solid(_)) => {
                return match self.master_recipe(id) {
                    Ok((shape, _)) => Ok((name, Input::Shape(shape))),
                    Err(e) => Err(format!("'{name}' has no exact surface ({})", e.trim())),
                }
            }
            Some(Geometry::Mesh { .. }) => "a mesh (meshes are not implemented yet)",
            Some(Geometry::SubD(_)) => "a SubD (SubDs are not implemented yet)",
            Some(Geometry::Point(_)) => "a point",
            Some(Geometry::Points(_)) => "a point cloud",
            Some(Geometry::Annotation { .. }) => "an annotation",
            Some(Geometry::Instance(_)) => "a block (explode it first)",
            None => return Err(format!("'{name}' is gone")),
        };
        Err(format!(
            "'{name}' is {what}; select curves, surfaces, polysurfaces or solids"
        ))
    }

    /// The two object steps: the first set, then the second, which runs the command.
    pub(super) fn two_sets_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let first = self.crv_tool.as_ref().expect("running").set.clone();
        if let Some(&id) = ids.iter().find(|id| first.contains(id)) {
            let name = self.label_of(id);
            return self.curve_tool_say(
                format!("{NAME}: '{name}' was already selected for an earlier prompt"),
                false,
            );
        }
        let mut inputs = Vec::new();
        for &id in ids {
            match self.two_sets_input(id) {
                Ok(i) => inputs.push(i),
                Err(e) => return self.curve_tool_say(format!("{NAME}: {e}"), false),
            }
        }
        self.scene.selected.clear();
        if first.is_empty() {
            self.crv_tool.as_mut().expect("running").set = ids.to_vec();
            self.ask_curve_tool();
            return quiet();
        }
        self.two_sets_run(&first, &inputs)
    }

    fn two_sets_run(&mut self, first: &[hd::Id], second: &[(String, Input)]) -> Changed {
        let mut found = Found::default();
        for &id in first {
            let (na, a) = match self.two_sets_input(id) {
                Ok(i) => i,
                Err(e) => return self.curve_tool_end(format!("{NAME}: {e}"), false),
            };
            for (nb, b) in second {
                match (&a, b) {
                    (Input::Curve(a), Input::Curve(b)) => found.curves((&na, a), (nb, b)),
                    (Input::Curve(c), Input::Shape(s)) => found.curve_surface((&na, c), (nb, s)),
                    (Input::Shape(s), Input::Curve(c)) => found.curve_surface((nb, c), (&na, s)),
                    (Input::Shape(a), Input::Shape(b)) => found.surfaces((&na, a), (nb, b)),
                }
            }
        }
        let n = found.count();
        let notes = std::mem::take(&mut found.notes);
        if let Err(e) = self.add_found(found, first.first().copied()) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let mut msg = format!("Found {n} intersection{}.", if n == 1 { "" } else { "s" });
        if !notes.is_empty() {
            msg += &format!(" ({})", notes.join("; "));
        }
        self.curve_tool_end(msg, n > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        (a.history.authority.as_ref()).map_or(0, |x| x.doc.undo_count())
    }
    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn select(a: &mut App, ks: &[u32]) {
        a.scene.selected = ks.to_vec();
        a.sync();
    }
    fn points(a: &App) -> Vec<P3> {
        let mut p: Vec<P3> = (a.scene.doc.objects.iter())
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        p.sort_by(|a, b| a.partial_cmp(b).unwrap());
        p
    }
    fn same(a: &[P3], b: &[P3]) -> bool {
        a.len() == b.len()
            && (a.iter().zip(b)).all(|(p, q)| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9))
    }
    /// Two lines that cross each other at (0,0,0), and two that cross each other at (5,0,0):
    /// four crossings between the pairs, one inside each pair.
    fn crossing_lines() -> App {
        let mut a = app();
        typed(
            &mut a,
            "Line\n-1,-1,0\n9,9,0\nLine\n-1,1,0\n9,-9,0\n\
             Line\n4,-9,0\n6,9,0\nLine\n4,9,0\n6,-9,0\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", said(&a));
        select(&mut a, &[]);
        a
    }

    /// Only pairs across the sets count: y = x and y = -x against y = 9(x-5) and
    /// y = -9(x-5) meet at x = 45/8 and 45/10. The crossings inside each set, (0,0) and
    /// (5,0), are not made. ONE Undo step, and Redo brings the points back.
    #[test]
    fn only_pairs_across_the_two_sets_are_intersected() {
        let mut a = crossing_lines();
        let before = undos(&a);
        typed(&mut a, "IntersectTwoSets\n");
        assert_eq!(
            a.prompt(),
            "Select first set of objects. Press Enter when done:"
        );
        select(&mut a, &[0, 1]);
        typed(&mut a, "\n");
        assert_eq!(
            a.prompt(),
            "Select second set of objects. Press Enter when done:"
        );
        assert!(a.scene.selected.is_empty(), "the first set is put aside");
        select(&mut a, &[2, 3]);
        typed(&mut a, "\n");
        assert!(said(&a).contains("Found 4 intersections."), "{}", said(&a));
        let (p, q) = (45.0 / 10.0, 45.0 / 8.0);
        let want = [[p, -p, 0.0], [p, p, 0.0], [q, -q, 0.0], [q, q, 0.0]];
        assert!(same(&points(&a), &want), "{:?}", points(&a));
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
        typed(&mut a, "Redo\n");
        assert!(same(&points(&a), &want));
    }

    /// What is selected when the command starts is the first set; overlapping lines give the
    /// shared part of the FIRST set's curve, on the first set's layer.
    #[test]
    fn a_selection_is_the_first_set_and_overlaps_are_cut_from_it() {
        let mut a = app();
        typed(&mut a, "Line\n2,0,0\n6,0,0\nLine\n8,0,0\n0,0,0\n");
        let layer = |a: &App, k: usize| a.layer_id_of(hd::Id(a.scene.doc.objects[k].id));
        let id = hd::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        let mut cuts = auth.doc.layers()[0].clone();
        cuts.name = "Cuts".into();
        cuts.id = hd::Id::new_random();
        let mine = cuts.id;
        auth.step("t", |t| {
            let layer = t.add_layer(cuts)?;
            t.set_object_layer(id, layer)
        })
        .unwrap();
        select(&mut a, &[0]);
        typed(&mut a, "IntersectTwoSets\n");
        assert_eq!(
            a.prompt(),
            "Select second set of objects. Press Enter when done:"
        );
        select(&mut a, &[1]);
        typed(&mut a, "\n");
        assert!(said(&a).contains("Found 1 intersection."), "{}", said(&a));
        let Geometry::Curve(c) = &a.scene.doc.objects[2].geometry else {
            panic!("an overlap curve")
        };
        // The whole first line in its own direction; the second line runs the other way.
        let end = c.cvs.len() - 4;
        assert!((c.cvs[0] - 2.0).abs() < 1e-9 && (c.cvs[end] - 6.0).abs() < 1e-9);
        assert_eq!(layer(&a, 2), Some(mine));
        assert_ne!(layer(&a, 1), Some(mine), "the second line's layer differs");
    }

    /// Nothing found adds nothing and records no Undo step; neither does Esc.
    #[test]
    fn a_miss_and_esc_leave_the_document_alone() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\nLine\n0,1,0\n4,1,0\n");
        let before = undos(&a);
        select(&mut a, &[0]);
        typed(&mut a, "IntersectTwoSets\n");
        select(&mut a, &[1]);
        typed(&mut a, "\n");
        assert!(said(&a).contains("Found 0 intersections."), "{}", said(&a));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, before));
        select(&mut a, &[0]);
        typed(&mut a, "IntersectTwoSets\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, before));
    }

    /// An object of the first set is refused in the second, and what is not a curve or an
    /// exact surface is refused by name in both; the step stays open and then completes.
    #[test]
    fn repeated_and_unsupported_objects_are_refused_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\nLine\n2,-1,0\n2,1,0\n");
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,3,0\n4\nPoint\n0,0,0\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", said(&a));
        let name = |a: &App, k: usize| a.label_of(hd::Id(a.scene.doc.objects[k].id));
        let before = undos(&a);
        select(&mut a, &[0, 2]);
        typed(&mut a, "IntersectTwoSets\n");
        let mesh = format!("IntersectTwoSets: '{}' is a mesh", name(&a, 2));
        assert!(said(&a).contains(&mesh), "{}", said(&a));
        assert_eq!(
            a.prompt(),
            "Select first set of objects. Press Enter when done:"
        );
        select(&mut a, &[0]);
        typed(&mut a, "\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "\n");
        let twice = format!(
            "'{}' was already selected for an earlier prompt",
            name(&a, 0)
        );
        assert!(said(&a).contains(&twice), "{}", said(&a));
        select(&mut a, &[1, 3]);
        typed(&mut a, "\n");
        let point = format!("'{}' is a point", name(&a, 3));
        assert!(said(&a).contains(&point), "{}", said(&a));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (4, before));
        select(&mut a, &[1]);
        typed(&mut a, "\n");
        assert!(said(&a).contains("Found 1 intersection."), "{}", said(&a));
        assert_eq!(undos(&a), before + 1);
    }

    /// The exact kernel: a cylinder and a line against two boxes. The line meets the first
    /// box (x 1..3) twice, the second (x 10..12) twice; the cylinder's side meets only the
    /// first box. The line through the cylinder is inside the first set, and the section
    /// curves lie on the cylinder.
    #[cfg(feature = "exact")]
    #[test]
    fn curves_and_solids_mix_in_both_sets() {
        for swapped in [false, true] {
            let mut a = app();
            typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
            typed(&mut a, "Line\n-5,0,2\n20,0,2\n");
            typed(&mut a, "Box\n1,-4,1\n3,4,1\n2\nBox\n10,-4,1\n12,4,1\n2\n");
            assert_eq!(a.scene.doc.objects.len(), 4, "{}", said(&a));
            let (one, two) = ([0, 1], [2, 3]);
            let (one, two) = if swapped { (two, one) } else { (one, two) };
            select(&mut a, &one);
            typed(&mut a, "IntersectTwoSets\n");
            select(&mut a, &two);
            typed(&mut a, "\n");
            let want = [1.0, 3.0, 10.0, 12.0].map(|x| [x, 0.0, 2.0]);
            assert!(same(&points(&a), &want), "{:?}\n{}", points(&a), said(&a));
            let curves: Vec<_> = (a.scene.doc.objects[4..].iter())
                .filter_map(|o| match &o.geometry {
                    Geometry::Curve(c) => Some(c.clone()),
                    _ => None,
                })
                .collect();
            assert!(!curves.is_empty(), "{}", said(&a));
            for c in curves {
                let n =
                    narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                        .unwrap();
                let (t0, t1) = n.domain();
                for i in 0..=8 {
                    let p = n.point(t0 + (t1 - t0) * f64::from(i) / 8.0);
                    let r = p[0].hypot(p[1]);
                    assert!((r - 2.0).abs() < 1e-6, "off the cylinder: {p:?}");
                    assert!(p[0] > 1.0 - 1e-6 && (1.0 - 1e-6..3.0 + 1e-6).contains(&p[2]));
                }
            }
        }
    }

    /// A pair that is not supported is named with the count; the other pairs are kept.
    #[cfg(feature = "exact")]
    #[test]
    fn a_pair_that_cannot_be_intersected_is_named() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        typed(&mut a, "Line\n0.5,1,0\n1.5,1,0\nLine\n1,1,1\n1,1,5\n");
        let name = |a: &App, k: usize| a.label_of(hd::Id(a.scene.doc.objects[k].id));
        let pair = format!(
            "({} x {}: the curve lies in a face",
            name(&a, 1),
            name(&a, 0)
        );
        select(&mut a, &[0]);
        typed(&mut a, "IntersectTwoSets\n");
        select(&mut a, &[1, 2]);
        typed(&mut a, "\n");
        assert!(
            said(&a).contains(&format!("Found 1 intersection. {pair}")),
            "{}",
            said(&a)
        );
        assert!(same(&points(&a), &[[1.0, 1.0, 2.0]]), "{:?}", points(&a));
    }
}
