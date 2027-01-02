//! SPDX-License-Identifier: GPL-3.0-or-later
//! SoftMove (#1826): a place on a curve or an untrimmed surface is picked and moved, and the
//! control points within `Radius` of it follow, the less the farther they are
//! (`narwhal_pure_core::soft_move`), as ONE Undo step.
//!
//! Degree, knots and weights stay. The control points move, so the picked place itself goes
//! less far than the point it was moved to, unless a control point is there; the command says
//! how far it went. `SoftEditCrv` is the one that takes the place to the point.
//!
//! OURS: the distance is straight through space; the Smooth falloff is `1 - 3x^2 + 2x^3`; the
//! first Radius offered is half the diagonal of the box around the control points; one move
//! per run; the wording.
use super::bend::{with_net, New};
use super::end_bulge::srf_point;
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mapped_fit::Net;
use narwhal_pure_core::nearest::{closest_on_nurbs_surface, search};
use narwhal_pure_core::soft_move::{moved, reach, Falloff};

/// The options and what has been picked.
#[derive(Default)]
pub(super) struct Session {
    copy: bool,
    falloff: Falloff,
    /// The typed radius, else `reach`.
    radius: Option<f64>,
    reach: f64,
    /// The parameters of the picked place.
    at: Option<[f64; 2]>,
    /// The other selected curves and surfaces (reference help: the selected objects
    /// move together); the place is picked on the first.
    others: Vec<hd::Id>,
}

impl Session {
    pub(super) fn wants_place(&self) -> bool {
        self.at.is_none()
    }

    fn radius(&self) -> f64 {
        self.radius.unwrap_or(self.reach)
    }

    pub(super) fn options(&self) -> Vec<String> {
        vec![
            format!("Radius={}", py_format_g(self.radius())),
            format!("Falloff={:?}", self.falloff),
            format!("Copy={}", if self.copy { "Yes" } else { "No" }),
        ]
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "Radius" => {
                let v = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or("Radius: type a radius of 0 or more, as Radius=2")?;
                self.radius = Some(v);
            }
            "Falloff" => {
                self.falloff = match value.map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some("smooth") => Falloff::Smooth,
                    Some("linear") => Falloff::Linear,
                    None if self.falloff == Falloff::Smooth => Falloff::Linear,
                    None => Falloff::Smooth,
                    _ => return Err("Falloff must be Smooth or Linear".into()),
                }
            }
            _ => self.copy = yes(value, self.copy).ok_or("Copy must be Yes or No")?,
        }
        Ok(())
    }
}

/// The parameters of the point nearest to `q`.
pub(super) fn nearest(g: &Geometry, q: P3) -> Option<[f64; 2]> {
    match g {
        Geometry::Curve(c) => Some([search(&nurbs(c)?, q, is_closed(c)).t, 0.0]),
        Geometry::Brep { faces, .. } => {
            let s = &faces[0].surface;
            let k = s.knots.clone();
            closest_on_nurbs_surface(s.order, s.count, k, &s.cvs, s.rational, q, 1e-9)
                .ok()
                .map(|c| [c.u, c.v])
        }
        _ => None,
    }
}

fn point(g: &Geometry, [u, v]: [f64; 2]) -> Option<P3> {
    match g {
        Geometry::Curve(c) => Some(nurbs(c)?.point(u)),
        Geometry::Brep { faces, .. } => srf_point(&faces[0].surface, u, v),
        _ => None,
    }
}

impl App {
    /// The curve or surface and its numbers, or why it is not taken.
    pub(super) fn soft_move_net(&self, id: hd::Id) -> Result<(Geometry, Net), &'static str> {
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow");
        }
        let g = self.geometry_of(id).ok_or("is gone")?;
        if let Some(net) = self.net_of(id, &g) {
            return Ok((g, net));
        }
        Err(match &g {
            Geometry::Brep { faces, .. } if faces.len() == 1 => {
                "is a trimmed surface, which is not implemented yet"
            }
            Geometry::Solid(_) if self.trimmed_surface(&id.0).is_some() => {
                "is a trimmed surface, which is not implemented yet"
            }
            Geometry::Brep { .. } | Geometry::Solid(_) => {
                "is a polysurface or a solid, which is not implemented yet"
            }
            _ => "is not a curve or a surface",
        })
    }

    pub(super) fn soft_move_prompt(&self) -> &'static str {
        let r = self.crv_tool.as_ref().expect("running");
        match (r.first.is_some(), r.soft_move.wants_place()) {
            (false, _) => "Select curve or surface to edit:",
            (true, true) => "Point on it to move from:",
            (true, false) => "Point to move to:",
        }
    }

    pub(super) fn soft_move_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        self.scene.selected.clear();
        let mut all = Vec::new();
        for &k in &ids {
            match self.soft_move_net(k) {
                Ok((_, net)) => all.extend_from_slice(&net.cvs),
                Err(e) => {
                    let e = format!("SoftMove: '{}' {e}", self.label_of(k));
                    return self.curve_tool_say(e, false);
                }
            }
        }
        let mut others: Vec<hd::Id> = ids[1..].to_vec();
        others.retain(|k| *k != id);
        others.dedup();
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.soft_move.others = others;
        r.soft_move.reach = reach(&all);
        self.ask_curve_tool();
        quiet()
    }

    /// Where a click takes hold: what was snapped to, else the place of the curve or surface
    /// that is seen there, however far it is from the construction plane.
    pub(super) fn seen_place(&self, x: f64, y: f64) -> Option<P3> {
        let snapped = self.snapped(x, y);
        if let Some(s) = snapped.as_ref().filter(|s| s.kind.is_some()) {
            return Some(s.point);
        }
        let id = self.crv_tool.as_ref()?.first?;
        let cam = self.view_camera(x, y)?;
        let seen = match self.geometry_of(id)? {
            Geometry::Curve(c) => {
                under_cursor(cam, &c, x, y).and_then(|t| nurbs(&c).map(|n| n.point(t)))
            }
            Geometry::Brep { faces, .. } => {
                let (o, d) = cam.ray(x, y);
                crate::app::step_geom::ray_hit(&faces[0], o, d, 0.0).map(|h| h.point)
            }
            _ => None,
        };
        seen.or(snapped.map(|s| s.point))
    }

    /// The place, then where it is moved to.
    pub(super) fn soft_move_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let id = r.first.expect("chosen");
        let (g, net) = match self.soft_move_net(id) {
            Ok(found) => found,
            Err(e) => {
                let e = format!("SoftMove: '{}' {e}", self.label_of(id));
                return self.curve_tool_end(e, false);
            }
        };
        let Some(at) = r.soft_move.at else {
            let Some(at) = nearest(&g, q) else {
                let e = format!("SoftMove: no closest point on '{}'", self.label_of(id));
                return self.curve_tool_say(e, false);
            };
            self.crv_tool.as_mut().expect("running").soft_move.at = Some(at);
            self.ask_curve_tool();
            return quiet();
        };
        let s = &r.soft_move;
        let (copy, radius, falloff) = (s.copy, s.radius(), s.falloff);
        let Some(from) = point(&g, at) else {
            return self.curve_tool_end("SoftMove: the picked place is gone".into(), false);
        };
        let others = s.others.clone();
        let (cvs, mut count) = moved(&net.cvs, from, sub(q, from), radius, falloff);
        let mut all = cvs.len() / 4;
        // The other selected objects move by the same falloff about the same place.
        let mut more = Vec::new();
        for k in others {
            let (og, onet) = match self.soft_move_net(k) {
                Ok(found) => found,
                Err(e) => {
                    let e = format!("SoftMove: '{}' {e}", self.label_of(k));
                    return self.curve_tool_end(e, false);
                }
            };
            let (ocvs, n) = moved(&onet.cvs, from, sub(q, from), radius, falloff);
            all += ocvs.len() / 4;
            count += n;
            if n > 0 {
                more.push((k, New::Shape(with_net(og, Net { cvs: ocvs, ..onet }))));
            }
        }
        let objects = 1 + more.len();
        let told = py_format_g(radius);
        if count == 0 {
            let why = if q == from {
                "the point is where the place is".to_string()
            } else {
                format!("no control point is nearer than the Radius of {told}")
            };
            let e = format!("SoftMove: {why}; nothing changed");
            return self.curve_tool_end(e, false);
        }
        let made = with_net(g, Net { cvs, ..net });
        let went = point(&made, at).map_or(0.0, |p| dist(p, from));
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let mut new = vec![(id, New::Shape(made))];
        new.extend(more);
        let done = match copy {
            true => self.bend_copies("SoftMove", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("SoftMove: {e}"), false);
        }
        let on = match (copy, objects) {
            (true, 1) => " of a copy".to_string(),
            (false, 1) => String::new(),
            (true, n) => format!(" of copies of {n} objects"),
            (false, n) => format!(" on {n} objects"),
        };
        let said = format!(
            "SoftMove: {count} of {all} control points{on} moved within {told} ({falloff:?}); \
             the picked place went {} of {}",
            py_format_g(went),
            py_format_g(dist(q, from))
        );
        self.curve_tool_end(said, true)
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

    fn knots(n: usize) -> Vec<f64> {
        let mut k = vec![0.0; 3];
        k.extend((1..=n - 4).map(|i| i as f64));
        k.extend([(n - 3) as f64; 3]);
        k
    }

    /// A straight degree-3 curve with control points at x = 0 .. 6, `z` up.
    fn straight(z: f64) -> Geometry {
        Geometry::Curve(NurbsCurve {
            order: 4,
            knots: knots(7),
            cvs: (0..7).flat_map(|i| [f64::from(i), 0., z, 1.]).collect(),
            rational: false,
        })
    }

    /// A flat bicubic surface with control points at x, y = 0 .. 4, `slope` up along x.
    fn sheet(slope: f64) -> Geometry {
        let at = |i: u32, j: u32| [f64::from(i), f64::from(j), slope * f64::from(i), 1.];
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [4, 4],
                    count: [5, 5],
                    knots: [knots(5), knots(5)],
                    cvs: (0..25).flat_map(|k| at(k / 5, k % 5)).collect(),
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

    fn net(a: &App, id: hd::Id) -> Net {
        a.net_of(id, &a.geometry_of(id).unwrap()).unwrap()
    }

    fn heights(n: &Net) -> Vec<f64> {
        n.cvs.chunks(4).map(|h| h[2]).collect()
    }

    fn close(a: &[f64], b: &[f64]) {
        let near = a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9);
        assert!(a.len() == b.len() && near, "{a:?} {b:?}");
    }

    fn run(a: &mut App, id: hd::Id, keys: &str) {
        let name = id.to_uuid_string();
        typed(a, &format!("SelNone\nSoftMove\n{name}\n"));
        if !keys.is_empty() {
            typed(a, &format!("{keys}\n"));
        }
    }

    /// Reference help: SoftMove takes the selected objects, not one. Two curves
    /// preselected move together, each with the falloff, in ONE Undo step.
    #[test]
    fn two_selected_curves_move_together_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let one = put(&mut a, straight(0.));
        let two = put(&mut a, straight(1.));
        let (b1, b2, n) = (net(&a, one), net(&a, two), undos(&a));
        let n_objects = a.scene.doc.objects.len() as u32;
        a.scene.selected = vec![n_objects - 2, n_objects - 1];
        assert_eq!(a.scene.selected.len(), 2, "{}", said(&a));
        typed(&mut a, "SoftMove\nRadius=3\n3,0,0\n3,0,5\n");
        assert_eq!(undos(&a), n + 1, "one Undo: {}", said(&a));
        let (h1, h2) = (heights(&net(&a, one)), heights(&net(&a, two)));
        assert!(h1[3] > 0.5, "the first curve's middle rose: {h1:?}");
        assert!(h2[3] > 1.5, "the second curve's middle rose too: {h2:?}");
        assert!(said(&a).contains("on 2 objects"), "{}", said(&a));
        typed(&mut a, "Undo\n");
        close(&heights(&net(&a, one)), &heights(&b1));
        close(&heights(&net(&a, two)), &heights(&b2));
    }

    /// The middle goes up by 5: the control points there follow, the ends stay.
    #[test]
    fn the_middle_of_a_curve_moves_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, straight(0.));
        let (before, n) = (net(&a, id), undos(&a));
        typed(&mut a, "SoftMove\n");
        assert_eq!(a.prompt(), "Select curve or surface to edit:");
        typed(&mut a, &format!("{}\n", id.to_uuid_string()));
        assert_eq!(
            a.prompt(),
            "Point on it to move from ( Radius=3  Falloff=Smooth  Copy=No ):"
        );
        // The nearest place on the curve is taken.
        typed(&mut a, "3,1,0\n");
        assert!(a.prompt().starts_with("Point to move to ("));
        typed(&mut a, "3,0,5\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let after = net(&a, id);
        assert_eq!((after.order, &after.knots), (before.order, &before.knots));
        let (s1, s2) = (5. * 20. / 27., 5. * 7. / 27.);
        close(&heights(&after), &[0., s2, s1, 5., s1, s2, 0.]);
        assert_eq!(
            [&after.cvs[..4], &after.cvs[24..]],
            [&before.cvs[..4], &before.cvs[24..]],
            "the ends stay"
        );
        // N3 at the middle of evenly spaced knots: 1/6, 2/3, 1/6.
        let went = format!("went {} of 5", py_format_g(5. * 2. / 3. + s1 / 3.));
        let want = "SoftMove: 5 of 7 control points moved within 3 (Smooth); the picked place ";
        assert!(said(&a).ends_with(&format!("{want}{went}")), "{}", said(&a));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (1, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(net(&a, id), before);
        typed(&mut a, "Redo\n");
        assert_eq!(net(&a, id), after);
    }

    /// Radius 0, a place left where it is and no control point near: no Undo step.
    #[test]
    fn what_moves_nothing_records_no_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, straight(0.));
        let (before, n) = (net(&a, id), undos(&a));
        for (keys, why) in [
            (
                "Radius=0\n3,0,0\n3,0,5",
                "no control point is nearer than the Radius of 0",
            ),
            (
                "Radius=0.3\n2.5,0,0\n2.5,0,5",
                "no control point is nearer than the Radius of 0.3",
            ),
            ("3,0,0\n3,0,0", "the point is where the place is"),
        ] {
            run(&mut a, id, keys);
            let want = format!("SoftMove: {why}; nothing changed");
            assert!(said(&a).ends_with(&want), "{keys}: {}", said(&a));
            assert!(a.crv_tool.is_none());
        }
        run(&mut a, id, "3,0,0");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((net(&a, id), undos(&a)), (before, n));
    }

    /// A chosen surface, linear, as a copy: the original stays.
    #[test]
    fn a_copy_of_a_surface() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, sheet(0.));
        let (before, n) = (net(&a, id), undos(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "SoftMove\n");
        // Without a value, as a click on the option gives it, it is the other one.
        for other in ["Linear", "Smooth"] {
            typed(&mut a, "Falloff\n");
            assert!(a.prompt().contains(&format!("Falloff={other}")));
        }
        typed(&mut a, "Radius=2\nFalloff=Linear\nCopy=Yes\n");
        assert_eq!(
            a.prompt(),
            "Point on it to move from ( Radius=2  Falloff=Linear  Copy=Yes ):"
        );
        typed(&mut a, "2,2,1\n2,2,4\n");
        let s = said(&a);
        assert!(
            s.contains("SoftMove: 9 of 25 control points of a copy moved within 2 (Linear)"),
            "{s}"
        );
        let new = last(&a);
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, n + 1));
        assert_eq!(a.label_of(new), "SoftMove1");
        assert_eq!(net(&a, id), before);
        let after = net(&a, new);
        assert_eq!((after.order, &after.knots), (before.order, &before.knots));
        let part = |k: usize| {
            let (x, y) = ((k / 5) as f64 - 2., (k % 5) as f64 - 2.);
            4. * (1. - x.hypot(y) / 2.).max(0.)
        };
        close(&heights(&after), &(0..25).map(part).collect::<Vec<_>>());
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// A circle picked where it starts and ends stays closed, and keeps its weights.
    #[test]
    fn a_circle_stays_closed() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n4\n");
        let id = last(&a);
        let before = net(&a, id);
        run(&mut a, id, "Radius=5\n4,0,0\n6,0,1");
        let after = net(&a, id);
        let n = after.cvs.len();
        close(&after.cvs[..4], &after.cvs[n - 4..]);
        close(&after.cvs[..4], &[6., 0., 1., 1.]);
        let w = |n: &Net| n.cvs.chunks(4).map(|h| h[3]).collect::<Vec<_>>();
        assert_eq!(w(&after), w(&before));
        assert!(
            said(&a).ends_with("went 2.23607 of 2.23607"),
            "{}",
            said(&a)
        );
    }

    /// A click takes the place that is seen, not one near the construction plane below it.
    #[test]
    fn a_click_takes_the_place_that_is_seen() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        for (g, place) in [(straight(3.), [2., 0., 3.]), (sheet(1.), [1., 2., 1.])] {
            let mut a = app();
            let id = put(&mut a, g);
            typed(&mut a, &format!("ZE\nSoftMove\n{}\n", id.to_uuid_string()));
            let cam = *a.view_camera(400., 300.).expect("a view");
            let (x, y) = crate::snap::project(&cam, place).unwrap();
            let q = a.seen_place(x, y).unwrap();
            assert!(dist(q, place) < 1e-6, "{q:?} {place:?}");
            a.curve_tool_click(x, y);
            let at = a.crv_tool.as_ref().unwrap().soft_move.at.unwrap();
            let p = point(&a.geometry_of(id).unwrap(), at).unwrap();
            assert!(dist(p, place) < 1e-6, "{p:?} {place:?}");
        }
    }

    /// Refused by name, with nothing changed.
    #[test]
    fn refusals_name_the_object() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = put(&mut a, straight(0.));
        let point = put(&mut a, Geometry::Point([9., 0., 0.]));
        let Geometry::Brep { mut faces, edges } = sheet(0.) else {
            unreachable!()
        };
        faces[0].uv_loops = vec![vec![NurbsCurve {
            order: 2,
            knots: vec![0., 1., 2., 3.],
            cvs: [[0., 0.], [1., 0.], [0., 1.], [0., 0.]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0., 1.])
                .collect(),
            rational: false,
        }]];
        let two = vec![faces[0].clone(), faces[0].clone()];
        let trimmed = Geometry::Brep { faces, edges };
        let shell = Geometry::Brep {
            faces: two,
            edges: Vec::new(),
        };
        let n = undos(&a);
        for (g, why) in [
            (trimmed, "is a trimmed surface"),
            (shell, "is a polysurface"),
        ] {
            // As the document shows it, without storing one.
            a.scene.doc.objects[1].geometry = g;
            let e = a.soft_move_net(point).unwrap_err();
            assert!(e.starts_with(why), "{e}");
        }
        a.scene.doc.objects[1].geometry = Geometry::Point([9., 0., 0.]);
        let label = a.label_of(point);
        run(&mut a, point, "");
        let want = format!("SoftMove: '{label}' is not a curve or a surface");
        assert!(said(&a).contains(&want), "{}", said(&a));
        assert_eq!(a.prompt(), "Select curve or surface to edit:");
        a.key(crate::app::Key::Esc, 0, "");
        for (input, why) in [
            (
                "Radius=-1",
                "Radius: type a radius of 0 or more, as Radius=2",
            ),
            (
                "Radius=x",
                "Radius: type a radius of 0 or more, as Radius=2",
            ),
            ("Falloff=Round", "Falloff must be Smooth or Linear"),
            ("Copy=Maybe", "Copy must be Yes or No"),
        ] {
            run(&mut a, c, input);
            let want = format!("SoftMove: {why}");
            assert!(said(&a).ends_with(&want), "{input}: {}", said(&a));
            assert!(a.crv_tool.is_some());
            a.key(crate::app::Key::Esc, 0, "");
        }
        // A cage: what it holds would not follow.
        let name = c.to_uuid_string();
        typed(&mut a, &format!("CageEdit\n{name}\n\nBoundingBox\n\n\n\n"));
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        let n = (n, undos(&a));
        run(&mut a, cage, "");
        assert!(said(&a).contains("is a cage, whose objects would not follow"));
        assert_eq!(undos(&a), n.1);
    }

    /// Real trimmed surfaces and solids.
    #[cfg(feature = "exact")]
    #[test]
    fn exact_trims_and_solids_are_refused() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        let solid = last(&a);
        typed(&mut a, "SelNone\nCircle\n9,0,0\n2\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "PlanarSrf\n");
        let disc = last(&a);
        let n = undos(&a);
        for (id, why) in [
            (
                solid,
                "is a polysurface or a solid, which is not implemented yet",
            ),
            (disc, "is a trimmed surface, which is not implemented yet"),
        ] {
            let want = format!("SoftMove: '{}' {why}", a.label_of(id));
            run(&mut a, id, "");
            assert!(said(&a).contains(&want), "{want}: {}", said(&a));
            a.key(crate::app::Key::Esc, 0, "");
        }
        assert_eq!(undos(&a), n);
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "softmove" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line("SoftMove").is_some());
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&"SoftMove"));
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("softmove");
        assert_eq!(a.prompt(), "Select curve or surface to edit:");
    }
}
