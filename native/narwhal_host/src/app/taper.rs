//! SPDX-License-Identifier: GPL-3.0-or-later
//! Taper (#94): makes objects evenly thinner or thicker along an axis
//! (`narwhal_pure_core::taper`) as ONE Undo step.
//!
//! The taper of a curve or a surface is a NURBS of twice its degree, and that exact one is
//! what the object becomes. Only a surface that crosses an end of the axis across its own
//! parameter lines, or a degree above 5, is approximated within the model tolerance, and the
//! result says so. Solids, trimmed surfaces, polysurfaces and meshes are refused by name.
//!
//! OURS: command-line options, typed distances, the defaults and the wording.
use super::bend::{with_net, New};
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mapped_fit;
use narwhal_pure_core::taper::{Refusal, Taper};

#[derive(Default)]
pub(super) struct Session {
    copy: bool,
    flat: bool,
    infinite: bool,
    /// The distance at the start of the axis, once given.
    start: Option<f64>,
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        [
            ("Copy", self.copy),
            ("Flat", self.flat),
            ("Infinite", self.infinite),
        ]
        .into_iter()
        .map(|(name, on)| format!("{name}={}", if on { "Yes" } else { "No" }))
        .collect()
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let flag = match option {
            "Copy" => &mut self.copy,
            "Flat" => &mut self.flat,
            _ => &mut self.infinite,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }

    pub(super) fn prompt(&self, points: usize) -> &'static str {
        match (points, self.start) {
            (0, _) => "Start of the taper axis:",
            (1, _) => "End of the taper axis:",
            (_, None) => "Distance from the axis at its start:",
            _ => "Distance from the axis at its end:",
        }
    }
}

fn no(r: Refusal) -> &'static str {
    match r {
        Refusal::Axis => "the axis has no length",
        Refusal::Distance => "the distance must be more than 0",
        Refusal::TurnedOver => {
            "reaches the place where the taper comes to a point; use Infinite=No or a longer axis"
        }
        Refusal::Net(mapped_fit::Refusal::Invalid) => "has invalid data",
        Refusal::Net(mapped_fit::Refusal::TooFine) => {
            "crosses an end of the axis at a slant and would need too many control points; \
             use Infinite=Yes or a longer axis"
        }
    }
}

impl App {
    /// The axis as it is given now, with the options as they are now.
    fn taper_axis(&self) -> Result<Taper, Refusal> {
        let [_, x, _, z] = self.scene.camera().cplane;
        let r = self.crv_tool.as_ref().expect("running");
        let flat = r.taper.flat.then_some([z, x]);
        let mut taper = Taper::along([r.points[0], r.points[1]], flat)?;
        taper.infinite = r.taper.infinite;
        Ok(taper)
    }

    /// The next point of the axis, or one at the distance to give.
    pub(super) fn taper_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        match r.points[..] {
            [start] if dist(start, q) < 1e-9 => {
                self.curve_tool_say(format!("Taper: {}", no(Refusal::Axis)), false)
            }
            [] | [_] => {
                r.points.push(q);
                self.ask_curve_tool();
                quiet()
            }
            _ => match self.taper_axis() {
                Ok(t) => self.taper_distance(t.distance(q)),
                Err(e) => self.curve_tool_say(format!("Taper: {}", no(e)), false),
            },
        }
    }

    /// The distance at the start of the axis, then the one at its end.
    pub(super) fn taper_distance(&mut self, distance: f64) -> Changed {
        if !(distance.is_finite() && distance > 1e-9) {
            return self.curve_tool_say(format!("Taper: {}", no(Refusal::Distance)), false);
        }
        let r = self.crv_tool.as_mut().expect("running");
        let Some(start) = r.taper.start else {
            r.taper.start = Some(distance);
            self.ask_curve_tool();
            return quiet();
        };
        match self.taper_axis().and_then(|t| t.between(start, distance)) {
            Ok(t) => self.taper_run(t),
            Err(e) => self.curve_tool_say(format!("Taper: {}", no(e)), false),
        }
    }

    /// The object tapered, `None` when it stays as it is, and how far it is off.
    fn tapered(&self, id: hd::Id, taper: &Taper) -> Result<(Option<New>, f64), String> {
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        let g = self.geometry_of(id).ok_or("is gone")?;
        if let Geometry::Point(p) = g {
            if !taper.keeps_sides(p) {
                return Err(no(Refusal::TurnedOver).into());
            }
            let q = taper.point(p);
            return Ok(((q != p).then_some(New::Shape(Geometry::Point(q))), 0.0));
        }
        let net = self.net_of(id, &g).ok_or(
            "is not a curve, an untrimmed surface or a point; its taper is not implemented yet",
        )?;
        let made = taper
            .image(&net, self.model_tolerance())
            .map_err(|e| no(e).to_string())?;
        if made.net == net {
            return Ok((None, 0.0));
        }
        Ok((Some(New::Shape(with_net(g, made.net))), made.deviation))
    }

    /// Tapers the objects and ends the command. A refusal changes nothing, and another end
    /// distance can be given.
    fn taper_run(&mut self, taper: Taper) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, copy) = (r.set.clone(), r.taper.copy);
        let mut new = Vec::new();
        let mut off = 0.0f64;
        for id in &ids {
            match self.tapered(*id, &taper) {
                Ok((n, deviation)) => {
                    off = off.max(deviation);
                    new.extend(n.map(|n| (*id, n)));
                }
                Err(e) => {
                    let name = self.label_of(*id);
                    let e = format!("Taper: '{name}' {e}; nothing changed");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        if new.is_empty() {
            let e = "Taper: the taper moves nothing; nothing changed";
            return self.curve_tool_end(e.into(), false);
        }
        let n = new.len();
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let done = match copy {
            true => self.bend_copies("Taper", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("Taper: {e}"), false);
        }
        let what = format!("{n} object{}", if n == 1 { "" } else { "s" });
        let what = if copy {
            format!("a copy of {what}")
        } else {
            what
        };
        let how = match off > 0.0 {
            false => "exact".to_string(),
            true => format!("approximate, off by {} at most", py_format_g(off)),
        };
        let ratio = py_format_g(taper.ratio);
        self.curve_tool_end(
            format!("Taper: {what} tapered to {ratio} of the size at the end of the axis; {how}"),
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

    fn line(a: &mut App, ends: &str) -> hd::Id {
        typed(a, &format!("Line\n{ends}\n"));
        last(a)
    }

    fn curve(a: &App, id: hd::Id) -> NurbsCurve {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c,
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

    /// A wall of a tube: a quarter of a cylinder about the z axis.
    fn wall(radius: f64, from: f64, to: f64) -> Geometry {
        let h = 0.5f64.sqrt();
        let row = [[radius, 0.0, 1.0], [radius, radius, h], [0.0, radius, 1.0]];
        let cvs = row
            .iter()
            .flat_map(|[x, y, w]| [from, to].map(|z| [x * w, y * w, z * w, *w]))
            .flatten()
            .collect();
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [3, 2],
                    count: [3, 2],
                    knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
                    cvs,
                    rational: true,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn surface(a: &App, id: hd::Id) -> crate::document::NurbsSurface {
        match a.geometry_of(id) {
            Some(Geometry::Brep { faces, .. }) => faces[0].surface.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// A cylinder wall becomes the wall of a cone, exactly, in one Undo step.
    #[test]
    fn taper_makes_a_cone_of_a_cylinder_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = put(&mut a, wall(4.0, 0.0, 10.0));
        let (before, n) = (surface(&a, c), undos(&a));
        typed(&mut a, "SelNone\nTaper\n");
        assert_eq!(a.prompt(), "Select objects to taper:");
        a.key(crate::app::Key::Esc, 0, "");
        select(&mut a, &[c]);
        typed(&mut a, "Taper\n");
        assert_eq!(
            a.prompt(),
            "Start of the taper axis ( Copy=No  Flat=No  Infinite=No ):"
        );
        typed(&mut a, "0,0,0\n");
        assert!(a.prompt().starts_with("End of the taper axis"));
        typed(&mut a, "0,0,0\n");
        assert!(said(&a).ends_with("Taper: the axis has no length"));
        typed(&mut a, "0,0,10\n");
        assert!(a
            .prompt()
            .starts_with("Distance from the axis at its start"));
        typed(&mut a, "4\n");
        assert!(a.prompt().starts_with("Distance from the axis at its end"));
        typed(&mut a, "1\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        assert!(said(&a)
            .contains("Taper: 1 object tapered to 0.25 of the size at the end of the axis; exact"));
        // Its rulings stay lines, so it keeps its degrees.
        let after = surface(&a, c);
        assert_eq!((after.order, after.count), ([3, 2], [3, 2]));
        for (p, q) in before.cvs.chunks(4).zip(after.cvs.chunks(4)) {
            let f = if p[2] == 0.0 { 1.0 } else { 0.25 };
            let want = [p[0] * f, p[1] * f, p[2], p[3]];
            assert!((0..4).all(|k| (want[k] - q[k]).abs() < 1e-12), "{q:?}");
        }
        assert_eq!((a.scene.selected.len(), undos(&a)), (1, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, c), before);
        typed(&mut a, "Redo\n");
        assert_eq!(surface(&a, c), after);
        typed(&mut a, "Undo\n");
        // The same by points: only their distance from the axis counts.
        select(&mut a, &[c]);
        typed(&mut a, "Taper\n0,0,0\n0,0,10\n0,4,7\n1,0,3\n");
        assert_eq!(surface(&a, c), after);
    }

    /// A slanted line becomes a parabola; across the ends of the axis it has corners there.
    #[test]
    fn taper_options_say_what_tapers() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "-5,2,3\n15,4,1");
        let p = put(&mut a, Geometry::Point([10., 3., 3.]));
        let (before, n) = (curve(&a, c), undos(&a));
        let from = along(&before);
        for (options, ramp, flat) in [
            ("", false, false),
            ("Infinite=Yes\n", true, false),
            ("Flat=Yes\n", false, true),
        ] {
            select(&mut a, &[c, p]);
            typed(&mut a, &format!("Taper\n{options}0,0,0\n10,0,0\n2\n3\n"));
            assert!(said(&a).ends_with(
                "Taper: 2 objects tapered to 1.5 of the size at the end of the axis; exact"
            ));
            let made = curve(&a, c);
            assert_eq!(made.order, 3);
            assert_eq!(made.cvs.len() / 4, if ramp { 3 } else { 7 });
            for (x, y) in from.iter().zip(along(&made)) {
                let s = if ramp { x[0] } else { x[0].clamp(0.0, 10.0) };
                let f = 1.0 + 0.05 * s;
                let want = [x[0], x[1] * f, x[2] * if flat { 1.0 } else { f }];
                assert!(dist(want, y) < 1e-12, "{options}: {want:?} {y:?}");
            }
            let Some(Geometry::Point(q)) = a.geometry_of(p) else {
                panic!("a point")
            };
            assert!(dist(q, [10., 4.5, if flat { 3.0 } else { 4.5 }]) < 1e-12);
            assert_eq!(undos(&a), n + 1);
            typed(&mut a, "Undo\n");
            assert_eq!(curve(&a, c), before);
        }
    }

    /// A surface whose own lines do not meet the end of the axis is within the tolerance.
    #[test]
    fn taper_says_what_is_approximate() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let mut g = wall(1.0, -1.0, 3.0);
        if let Geometry::Brep { faces, .. } = &mut g {
            // Tilted: the last row is higher.
            for h in faces[0].surface.cvs[16..].chunks_mut(4) {
                h[2] += 0.5 * h[3];
            }
        }
        let c = put(&mut a, g);
        select(&mut a, &[c]);
        typed(&mut a, "Taper\n0,0,0\n0,0,10\n1\n2\n");
        let t = said(&a);
        assert!(
            t.contains("end of the axis; approximate, off by 0.0"),
            "{t}"
        );
        let number = t.split("off by ").nth(1).unwrap();
        let number: f64 = number.split(' ').next().unwrap().parse().unwrap();
        assert!(number > 0.0 && number <= a.model_tolerance());
    }

    /// Copy=Yes: the original stays, the copies are new objects; one Undo step.
    #[test]
    fn taper_copy_leaves_the_original() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,2,0\n10,2,0");
        let (before, n) = (curve(&a, c), undos(&a));
        select(&mut a, &[c]);
        typed(&mut a, "Taper\nCopy=Yes\n0,0,0\n10,0,0\n2\n1\n");
        assert!(said(&a).contains("Taper: a copy of 1 object tapered to 0.5 of"));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, n + 1));
        assert_eq!(curve(&a, c), before);
        let new = last(&a);
        assert_eq!(a.label_of(new), "Taper1");
        assert_eq!(curve(&a, new).cvs[4..7], [10., 1., 0.]);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Objects picked after the command.
        typed(&mut a, "SelNone\nTaper\n");
        select(&mut a, &[c]);
        typed(&mut a, "\n");
        assert!(
            a.prompt().starts_with("Start of the taper axis"),
            "{}",
            said(&a)
        );
        typed(&mut a, "0,0,0\n10,0,0\n2\n1\n");
        assert_eq!(curve(&a, c).cvs[4..7], [10., 1., 0.]);
    }

    /// Refused by name, with nothing changed.
    #[test]
    fn taper_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,2,0\n30,2,1");
        let mesh = put(
            &mut a,
            Geometry::Mesh {
                vertices: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
                triangles: vec![[0, 1, 2]],
            },
        );
        let p = put(&mut a, Geometry::Point([30., 1., 0.]));
        let (before, n) = (curve(&a, c), undos(&a));
        let point = "comes to a point; use Infinite=No or a longer axis; nothing changed";
        for (ids, input, why) in [
            (
                &[c, mesh][..],
                "2\n1",
                "its taper is not implemented yet; nothing changed",
            ),
            (&[c], "Infinite=Yes\n2\n1", point),
            (&[p], "Infinite=Yes\n2\n1", point),
            (&[c], "0", "the distance must be more than 0"),
            (&[c], "2\n-1", "the distance must be more than 0"),
            (&[c], "5,0,0", "the distance must be more than 0"),
            (&[c], "Flat=Maybe", "Flat must be Yes or No"),
        ] {
            select(&mut a, ids);
            typed(&mut a, &format!("Taper\n0,0,0\n10,0,0\n{input}\n"));
            assert!(said(&a).ends_with(why), "{why}: {}", said(&a));
            assert!(a.crv_tool.is_some(), "{why}");
            a.key(crate::app::Key::Esc, 0, "");
            assert!(a.crv_tool.is_none());
        }
        // As far from the axis at the end as at the start: nothing to do.
        select(&mut a, &[c]);
        typed(&mut a, "Taper\n0,0,0\n10,0,0\n2\n2\n");
        assert!(said(&a).ends_with("the taper moves nothing; nothing changed"));
        assert!(a.crv_tool.is_none());
        assert_eq!((curve(&a, c), undos(&a)), (before, n));
        // A cage: what it holds would not follow.
        a.scene.selected.clear();
        let name = c.to_uuid_string();
        typed(&mut a, &format!("CageEdit\n{name}\n\nBoundingBox\n\n\n\n"));
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        select(&mut a, &[cage]);
        typed(&mut a, "Taper\n0,0,0\n10,0,0\n2\n1\n");
        assert!(said(&a).ends_with("is a cage, whose objects would not follow; nothing changed"));
    }
}
