//! SPDX-License-Identifier: GPL-3.0-or-later
//! Stretch (#94): makes the part of objects between two planes across an axis longer or
//! shorter (`narwhal_pure_core::stretch`) as ONE Undo step. What lies beyond moves along.
//!
//! A curve or a surface keeps its degree and becomes the exact NURBS of the stretch, with
//! corners where it crosses a plane. A surface that crosses one across its own parameter
//! lines would not be exact and is refused by name, and so are
//! solids, trimmed surfaces, polysurfaces and meshes.
//!
//! OURS: the typed factor, the defaults and the wording.
use super::bend::{with_net, New};
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mapped_fit;
use narwhal_pure_core::stretch::{Refusal, Stretch};

/// What it asks for, once the objects are chosen.
pub(super) fn prompt(points: usize) -> &'static str {
    match points {
        0 => "Start of the stretch axis:",
        1 => "End of the stretch axis:",
        _ => "New place of the end of the axis, or the stretch factor:",
    }
}

fn no(r: Refusal) -> &'static str {
    match r {
        Refusal::Axis => "the axis has no length",
        Refusal::Factor => "the factor must be more than 0, so the end stays beyond the start",
        Refusal::Net(mapped_fit::Refusal::Invalid) => "has invalid data",
        Refusal::Net(mapped_fit::Refusal::TooFine) => "would need too many control points",
        Refusal::Slant => {
            "crosses an end of the axis at a slant, which is not implemented yet; use an axis \
             that starts and ends beyond it, or one along its sides"
        }
    }
}

impl App {
    /// The next point of the axis, or the new place of its end.
    pub(super) fn stretch_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        match r.points[..] {
            [start] if dist(start, q) < 1e-9 => {
                self.curve_tool_say(format!("Stretch: {}", no(Refusal::Axis)), false)
            }
            [] | [_] => {
                r.points.push(q);
                self.ask_curve_tool();
                quiet()
            }
            [a, b, ..] => self.stretch_run(Stretch::along([a, b]).and_then(|s| s.to(q))),
        }
    }

    /// The factor, typed.
    pub(super) fn stretch_factor(&mut self, factor: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let axis = [r.points[0], r.points[1]];
        self.stretch_run(Stretch::along(axis).and_then(|s| s.by(factor)))
    }

    /// `Length=`: the new overall length of the axis, typed. OURS: the factor is that length
    /// over the axis length, and it is taken once both ends of the axis are given.
    pub(super) fn stretch_length(&mut self, length: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let factor = length / dist(r.points[0], r.points[1]);
        self.stretch_factor(factor)
    }

    /// The object stretched, `None` when it stays as it is.
    fn stretched(&self, id: hd::Id, stretch: &Stretch) -> Result<Option<New>, String> {
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        let g = self.geometry_of(id).ok_or("is gone")?;
        if let Geometry::Point(p) = g {
            let q = stretch.point(p);
            return Ok((q != p).then_some(New::Shape(Geometry::Point(q))));
        }
        let net = self.net_of(id, &g).ok_or(
            "is not a curve, an untrimmed surface or a point; its stretch is not implemented yet",
        )?;
        let made = stretch.image(&net).map_err(no)?;
        Ok((made != net).then(|| New::Shape(with_net(g, made))))
    }

    /// Stretches the objects and ends the command. A refusal changes nothing, and another
    /// place or factor can be given.
    fn stretch_run(&mut self, stretch: Result<Stretch, Refusal>) -> Changed {
        let stretch = match stretch {
            Ok(s) => s,
            Err(e) => return self.curve_tool_say(format!("Stretch: {}", no(e)), false),
        };
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, copy) = (r.set.clone(), r.stretch_copy);
        let mut new = Vec::new();
        for id in &ids {
            match self.stretched(*id, &stretch) {
                Ok(n) => new.extend(n.map(|n| (*id, n))),
                Err(e) => {
                    let name = self.label_of(*id);
                    let e = format!("Stretch: '{name}' {e}; nothing changed");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        if new.is_empty() {
            let e = "Stretch: the stretch moves nothing; nothing changed";
            return self.curve_tool_end(e.into(), false);
        }
        let n = new.len();
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let done = match copy {
            true => self.bend_copies("Stretch", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("Stretch: {e}"), false);
        }
        let what = format!("{n} object{}", if n == 1 { "" } else { "s" });
        let what = if copy {
            format!("a copy of {what}")
        } else {
            what
        };
        let factor = py_format_g(stretch.factor);
        self.curve_tool_end(
            format!("Stretch: {what} stretched by {factor} along the axis"),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn last(a: &App) -> hd::Id {
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        last(a)
    }

    fn select(a: &mut App, ids: &[hd::Id]) {
        let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    fn drawn(a: &mut App, keys: &str) -> hd::Id {
        typed(a, keys);
        last(a)
    }

    fn curve(a: &App, id: hd::Id) -> NurbsCurve {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c,
            g => panic!("{g:?}"),
        }
    }

    fn spot(a: &App, id: hd::Id) -> P3 {
        match a.geometry_of(id) {
            Some(Geometry::Point(p)) => p,
            g => panic!("{g:?}"),
        }
    }

    /// Points along a curve, its ends included.
    fn along(c: &NurbsCurve) -> Vec<P3> {
        let s = nurbs(c).unwrap();
        let (lo, hi) = s.domain();
        (0..=200)
            .map(|i| s.point(lo + (hi - lo) * f64::from(i) / 200.0))
            .collect()
    }

    /// A flat sheet over x from 0 to 20 with its far side moved by `tilt`.
    fn sheet(tilt: f64) -> Geometry {
        let p = [[0., 0.], [20., 0.], [tilt, 7.], [20. + tilt, 7.]];
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0., 1.], vec![0., 1.]],
                    cvs: p.iter().flat_map(|[x, y]| [*x, *y, 0.0, 1.0]).collect(),
                    rational: false,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    /// A circle across both ends of the axis and points beside it, in one Undo step.
    #[test]
    fn stretch_a_circle_and_points_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = drawn(&mut a, "Circle\n5,0,0\n8\n");
        let points = [[-3., 1., 2.], [4., 1., 2.], [12., 1., 2.]];
        let points = points.map(|p| put(&mut a, Geometry::Point(p)));
        let (before, n) = (curve(&a, c), undos(&a));
        typed(&mut a, "SelNone\nStretch\n");
        assert_eq!(a.prompt(), "Select objects to stretch:");
        a.key(crate::app::Key::Esc, 0, "");
        select(&mut a, &[&[c][..], &points].concat());
        typed(&mut a, "Stretch\n");
        assert_eq!(a.prompt(), "Start of the stretch axis ( Copy=No ):");
        typed(&mut a, "0,0,0\n");
        assert!(a.prompt().starts_with("End of the stretch axis"));
        typed(&mut a, "0,0,0\n");
        assert!(said(&a).ends_with("Stretch: the axis has no length"));
        typed(&mut a, "10,0,0\n");
        assert!(a.prompt().starts_with("New place of the end of the axis"));
        typed(&mut a, "15,3,0\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        // The first point is before the axis and stays.
        assert!(
            said(&a).contains("Stretch: 3 objects stretched by 1.5 along the axis"),
            "{}",
            said(&a)
        );
        let after = curve(&a, c);
        assert_eq!(after.order, before.order, "the degree stays");
        for (p, q) in along(&before).iter().zip(along(&after)) {
            let want = [p[0] + 0.5 * p[0].clamp(0.0, 10.0), p[1], p[2]];
            assert!(dist(want, q) < 1e-11, "{want:?} {q:?}");
        }
        let now = points.map(|p| spot(&a, p));
        assert_eq!(now, [[-3., 1., 2.], [6., 1., 2.], [17., 1., 2.]]);
        assert_eq!((a.scene.selected.len(), undos(&a)), (4, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!((curve(&a, c), spot(&a, points[2])), (before, [12., 1., 2.]));
        typed(&mut a, "Redo\n");
        assert_eq!(curve(&a, c), after);
        typed(&mut a, "Undo\n");
        // The same by its factor, on objects picked after the command.
        typed(&mut a, "SelNone\nStretch\n");
        select(&mut a, &[c]);
        typed(&mut a, "\n0,0,0\n10,0,0\n1.5\n");
        assert_eq!(curve(&a, c), after);
    }

    /// Length= is the new length of the axis: 15 over an axis of 10 is a factor of 1.5.
    #[test]
    fn stretch_by_the_new_length_of_the_axis() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let p = put(&mut a, Geometry::Point([12., 1., 2.]));
        let n = undos(&a);
        select(&mut a, &[p]);
        typed(&mut a, "Stretch\n0,0,0\n");
        assert!(!a.prompt().contains("Length"), "{}", a.prompt());
        typed(&mut a, "10,0,0\n");
        assert!(a.prompt().contains("Length"), "{}", a.prompt());
        for bad in ["Length=x", "Length"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(
                said(&a).ends_with("Length: type Length=<number>"),
                "{}",
                said(&a)
            );
        }
        typed(&mut a, "Length=0\n");
        assert!(
            said(&a).contains("the factor must be more than 0"),
            "{}",
            said(&a)
        );
        assert_eq!(undos(&a), n);
        typed(&mut a, "Length=15\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        assert!(said(&a).contains("stretched by 1.5 along"), "{}", said(&a));
        assert_eq!((spot(&a, p), undos(&a)), ([17., 1., 2.], n + 1));
    }

    /// A surface along its own lines; one at a slant only where all of it is in one part.
    #[test]
    fn stretch_surfaces_only_where_it_is_exact() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let straight = put(&mut a, sheet(0.0));
        let slanted = put(&mut a, sheet(2.0));
        select(&mut a, &[straight]);
        typed(&mut a, "Stretch\n5,0,0\n10,0,0\n3\n");
        assert!(said(&a).contains("1 object stretched by 3 along the axis"));
        let Some(Geometry::Brep { faces, .. }) = a.geometry_of(straight) else {
            panic!("a surface")
        };
        let s = &faces[0].surface;
        assert_eq!((s.order, s.count), ([2, 2], [2, 4]));
        for (k, x) in [0.0, 5.0, 20.0, 30.0].into_iter().enumerate() {
            assert!((s.cvs[4 * k] - x).abs() < 1e-11, "{:?}", s.cvs);
        }
        select(&mut a, &[slanted]);
        typed(&mut a, "Stretch\n5,0,0\n10,0,0\n1.1\n");
        assert!(
            said(&a).ends_with("or one along its sides; nothing changed"),
            "{}",
            said(&a)
        );
        a.key(crate::app::Key::Esc, 0, "");
        select(&mut a, &[slanted]);
        typed(&mut a, "Stretch\n0,0,0\n30,0,0\n2\n");
        let Some(Geometry::Brep { faces, .. }) = a.geometry_of(slanted) else {
            panic!("a surface")
        };
        let x: Vec<f64> = faces[0].surface.cvs.chunks(4).map(|h| h[0]).collect();
        assert_eq!(x, [0.0, 40.0, 4.0, 44.0]);
    }

    /// Copy=Yes: the original stays, the copy is a new object; one Undo step.
    #[test]
    fn stretch_copy_leaves_the_original() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = drawn(&mut a, "Line\n0,2,0\n10,2,0\n");
        let (before, n) = (curve(&a, c), undos(&a));
        select(&mut a, &[c]);
        typed(&mut a, "Stretch\nCopy=Yes\n0,0,0\n10,0,0\n0.5\n");
        assert!(said(&a).contains("Stretch: a copy of 1 object stretched by 0.5 along"));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, n + 1));
        assert_eq!(curve(&a, c), before);
        let new = last(&a);
        assert_eq!(a.label_of(new), "Stretch1");
        assert_eq!(curve(&a, new).cvs[4..7], [5., 2., 0.]);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Refused by name, with nothing changed.
    #[test]
    fn stretch_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = drawn(&mut a, "Line\n0,2,0\n30,2,1\n");
        let mesh = put(
            &mut a,
            Geometry::Mesh {
                vertices: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
                triangles: vec![[0, 1, 2]],
            },
        );
        let (before, n) = (curve(&a, c), undos(&a));
        let zero = "the factor must be more than 0, so the end stays beyond the start";
        for (ids, input, why) in [
            (
                &[c, mesh][..],
                "2",
                "its stretch is not implemented yet; nothing changed",
            ),
            (&[c], "0", zero),
            (&[c], "-1", zero),
            (&[c], "-5,0,0", zero),
            (&[c], "Copy=Maybe", "Copy must be Yes or No"),
        ] {
            select(&mut a, ids);
            typed(&mut a, &format!("Stretch\n0,0,0\n10,0,0\n{input}\n"));
            assert!(said(&a).ends_with(why), "{why}: {}", said(&a));
            assert!(a.crv_tool.is_some(), "{why}");
            a.key(crate::app::Key::Esc, 0, "");
            assert!(a.crv_tool.is_none());
        }
        // The end stays where it is, or all of it is before the axis: nothing to do.
        for input in ["0,0,0\n10,0,0\n1", "40,0,0\n50,0,0\n3"] {
            select(&mut a, &[c]);
            typed(&mut a, &format!("Stretch\n{input}\n"));
            assert!(said(&a).ends_with("the stretch moves nothing; nothing changed"));
            assert!(a.crv_tool.is_none());
        }
        assert_eq!((curve(&a, c), undos(&a)), (before, n));
        // A cage: what it holds would not follow.
        a.scene.selected.clear();
        let name = c.to_uuid_string();
        typed(&mut a, &format!("CageEdit\n{name}\n\nBoundingBox\n\n\n\n"));
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        select(&mut a, &[cage]);
        typed(&mut a, "Stretch\n0,0,0\n10,0,0\n2\n");
        assert!(said(&a).ends_with("is a cage, whose objects would not follow; nothing changed"));
    }
}
