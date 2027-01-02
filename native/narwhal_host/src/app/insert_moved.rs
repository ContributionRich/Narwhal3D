//! SPDX-License-Identifier: GPL-3.0-or-later
//! `InsertControlPoint` with `ChangeShape=Yes` (#1436): a control point of a curve, or a row
//! of an untrimmed surface, at the picked location (`narwhal_pure_core::insert_moved`). The
//! shape changes. `ChangeShape=Yes` is the default, as in the reference help, where
//! inserting a control point changes the shape; `ChangeShape=No` is #1290 and keeps it
//! (InsertKnot's behaviour).
//!
//! OURS: the option names, the defaults and the wording. `Direction=U` gives a row that runs
//! along U, so its knot is a V knot. A click without an object snap is a point of the
//! construction plane, as for the other commands that take points.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::insert_moved::{insert, Inserted, Net, Refusal};
use narwhal_pure_core::nearest::{closest_on_nurbs_surface, search};

const NAME: &str = "InsertControlPoint";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Direction {
    U,
    V,
    Both,
}

pub(super) struct Session {
    pub(super) change: bool,
    direction: Direction,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            // Reference help: the new point goes where it is picked and the shape changes.
            change: true,
            direction: Direction::U,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let mut out = vec![format!(
            "ChangeShape={}",
            if self.change { "Yes" } else { "No" }
        )];
        if self.change {
            let d = match self.direction {
                Direction::U => "U",
                Direction::V => "V",
                Direction::Both => "Both",
            };
            out.push(format!("Direction={d}"));
        }
        out
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        if option == "ChangeShape" {
            self.change = yes(value, self.change).ok_or("ChangeShape must be Yes or No")?;
            return Ok(());
        }
        self.direction = match value.unwrap_or_default().to_ascii_lowercase().as_str() {
            "u" => Direction::U,
            "v" => Direction::V,
            "both" => Direction::Both,
            _ => return Err("Direction must be U, V or Both".into()),
        };
        Ok(())
    }
}

impl App {
    /// The control points of the curve or untrimmed surface `id` is, or why it is neither.
    fn insert_moved_net(&self, id: hd::Id) -> Result<Net, String> {
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => Ok(Net {
                order: [c.order, 1],
                count: [c.cvs.len() / 4, 1],
                knots: [c.knots, Vec::new()],
                cvs: c.cvs,
                rational: c.rational,
            }),
            Some(Geometry::Brep { mut faces, edges })
                if crate::authority::surface_object(&faces, &edges)
                    && self.trimmed_surface(&id.0).is_none() =>
            {
                let s = faces.remove(0).surface;
                Ok(Net {
                    order: s.order,
                    count: s.count,
                    knots: s.knots,
                    cvs: s.cvs,
                    rational: s.rational,
                })
            }
            None => Err("is gone".into()),
            _ => Err("is not a curve or an untrimmed surface".into()),
        }
    }

    /// The object with a control point, or a row, at `q`.
    fn insert_moved_made(&self, id: hd::Id, q: P3) -> Result<Inserted, String> {
        let net = self.insert_moved_net(id)?;
        let surface = net.order[1] > 1;
        let direction = self.crv_tool.as_ref().expect("running").moved.direction;
        let bad = "has invalid data";
        let at = if surface {
            let hit = closest_on_nurbs_surface(
                net.order,
                net.count,
                net.knots.clone(),
                &net.cvs,
                net.rational,
                q,
                self.model_tolerance(),
            )
            .map_err(|_| bad)?;
            [
                (direction != Direction::U).then_some(hit.u),
                (direction != Direction::V).then_some(hit.v),
            ]
        } else {
            let c = NurbsCurve {
                order: net.order[0],
                knots: net.knots[0].clone(),
                cvs: net.cvs.clone(),
                rational: net.rational,
            };
            let n = nurbs(&c).ok_or(bad)?;
            [Some(search(&n, q, is_closed(&c)).t), None]
        };
        insert(&net, at, q).map_err(|e| {
            match (e, surface) {
                (Refusal::Invalid, _) => bad,
                (Refusal::AtEnd, false) => {
                    "is nearest to that point at its end, where no control point can go"
                }
                (Refusal::AtEnd, true) => {
                    "is nearest to that point at its edge, where no row can go"
                }
                (Refusal::Sharp, false) => {
                    "already passes through a control point there; move that one"
                }
                (Refusal::Sharp, true) => "already passes through a row there; move that one",
            }
            .into()
        })
    }

    /// A point while `ChangeShape=Yes`: ONE Undo record, and the loop asks for the next.
    /// A refusal changes nothing, and another point can be given.
    pub(super) fn insert_moved_at(&mut self, id: hd::Id, q: P3) -> Changed {
        let name = self.label_of(id);
        let Inserted { net, at, moved } = match self.insert_moved_made(id, q) {
            Ok(m) => m,
            Err(e) => {
                let e = format!("{NAME}: '{name}' {e}; nothing changed");
                return self.curve_tool_say(e, false);
            }
        };
        let [nu, nv] = net.count;
        let what = match (net.order[1] > 1, at) {
            (false, _) => format!(
                "a control point moved by {}; {nu} control points",
                py_format_g(moved)
            ),
            (true, [Some(_), Some(_)]) => {
                format!(
                    "two rows moved by {}; {nu} by {nv} control points",
                    py_format_g(moved)
                )
            }
            _ => format!(
                "a row moved by {}; {nu} by {nv} control points",
                py_format_g(moved)
            ),
        };
        let display = self.display_name(id).expect("listed");
        let done = self.history.modify(&mut self.scene.doc, &[display], |g| {
            match g {
                Geometry::Curve(c) => {
                    (c.knots, c.cvs) = (net.knots[0].clone(), net.cvs.clone());
                }
                Geometry::Brep { faces, .. } => {
                    faces[0].planar = false;
                    let s = &mut faces[0].surface;
                    (s.count, s.knots, s.cvs) = (net.count, net.knots.clone(), net.cvs.clone());
                }
                _ => return Err("the object changed".into()),
            }
            Ok(())
        });
        self.scene.rebuild();
        match done {
            Ok(_) => self.curve_tool_say(format!("{NAME}: '{name}' has {what}"), true),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}"), false),
        }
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

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn curve(a: &App, id: hd::Id) -> NurbsCurve {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c,
            g => panic!("{g:?}"),
        }
    }

    fn cv(cvs: &[f64], i: usize) -> P3 {
        [cvs[4 * i], cvs[4 * i + 1], cvs[4 * i + 2]]
    }

    /// Acceptance 1 and 2: 4 control points become 5, one knot more, degree 3, the ends
    /// stay, the shape does not; each point is one Undo step.
    #[test]
    fn insert_moved_changes_a_curve_in_one_undo_for_each_point() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let c = hd::Id(a.scene.doc.objects[0].id);
        let before = curve(&a, c);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "InsertControlPoint\nChangeShape=No\n");
        assert_eq!(
            a.prompt(),
            "Point on curve to add control point. Press Enter when done ( ChangeShape=No ):"
        );
        // As it was: the point has to be on the curve.
        typed(&mut a, "3,8,0\n");
        assert!(said(&a).contains("that point is not on '"));
        assert_eq!(curve(&a, c), before);
        typed(&mut a, "ChangeShape=Yes\n");
        assert_eq!(
            a.prompt(),
            "Location of the new control point or row. Press Enter when done \
             ( ChangeShape=Yes  Direction=U ):"
        );
        typed(&mut a, "3,8,0\n");
        let after = curve(&a, c);
        assert_eq!((after.order, after.cvs.len()), (4, before.cvs.len() + 4));
        assert_eq!(after.knots.len(), before.knots.len() + 1);
        assert!(dist(cv(&after.cvs, 2), [3., 8., 0.]) < 1e-9);
        for (i, p) in [
            (0, [0., 0., 0.]),
            (1, [0., 3., 0.]),
            (3, [6., 3., 0.]),
            (4, [6., 0., 0.]),
        ] {
            assert!(dist(cv(&after.cvs, i), p) < 1e-6, "{i}");
        }
        assert!(said(&a).contains("has a control point moved by 2; 5 control points"));
        let (x, y) = (nurbs(&before).unwrap(), nurbs(&after).unwrap());
        let (lo, hi) = x.domain();
        assert_eq!(y.domain(), (lo, hi));
        assert_eq!((x.point(lo), x.point(hi)), (y.point(lo), y.point(hi)));
        let mid = 0.5 * (lo + hi);
        assert!((dist(x.point(mid), y.point(mid)) - 1.0).abs() < 1e-6);
        typed(&mut a, "1,5,2\n\n");
        assert!(a.crv_tool.is_none());
        assert_eq!((curve(&a, c).cvs.len(), undos(&a)), (24, n + 2));
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, c), after);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, c), before);
    }

    /// Acceptance 3: a periodic curve is still periodic.
    #[test]
    fn insert_moved_keeps_a_periodic_curve_periodic() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let ring = [
            [4., 0.],
            [2., 3.],
            [-2., 3.],
            [-4., 0.],
            [-2., -3.],
            [2., -3.],
        ];
        let c = put(
            &mut a,
            Geometry::Curve(NurbsCurve {
                order: 4,
                knots: (0..11).map(|i| f64::from(i) - 2.0).collect(),
                cvs: (0..9)
                    .flat_map(|i| [ring[i % 6][0], ring[i % 6][1], 0.0, 1.0])
                    .collect(),
                rational: false,
            }),
        );
        let periodic = |c: &NurbsCurve| {
            narwhal_pure_core::crv_seam::is_periodic(c.order, c.rational, &c.knots, &c.cvs)
        };
        assert!(periodic(&curve(&a, c)));
        let name = c.to_uuid_string();
        // Next to the seam, where the new control points and their repeats meet.
        typed(
            &mut a,
            &format!("InsertControlPoint\nChangeShape=Yes\n{name}\n3,3,1\n\n"),
        );
        let made = curve(&a, c);
        assert_eq!(made.cvs.len() / 4, 10, "{}", said(&a));
        assert!(periodic(&made) && is_closed(&made));
        assert!((0..10).any(|i| dist(cv(&made.cvs, i), [3., 3., 1.]) < 1e-9));
    }

    fn sheet() -> Geometry {
        Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: crate::document::NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0., 1.], vec![0., 1.]],
                    cvs: vec![
                        0., 0., 0., 1., 0., 4., 0., 1., 8., 0., 0., 1., 8., 4., 0., 1.,
                    ],
                    rational: false,
                },
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    /// Direction=U gives a row along U, V one along V, Both one each.
    #[test]
    fn insert_moved_gives_a_surface_rows() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let s = put(&mut a, sheet());
        let surface = |a: &App| match a.geometry_of(s) {
            Some(Geometry::Brep { faces, .. }) => faces[0].surface.clone(),
            g => panic!("{g:?}"),
        };
        let before = surface(&a);
        let n = undos(&a);
        // For each direction: the counts, and the control points at height 2.
        for (d, count, high) in [
            ("U", [2, 3], &[1, 4][..]),
            ("V", [3, 2], &[2, 3]),
            ("Both", [3, 3], &[1, 3, 4, 5, 7]),
        ] {
            a.scene.selected = vec![0];
            typed(&mut a, "InsertControlPoint\nChangeShape=Yes\n");
            typed(&mut a, &format!("Direction={d}\n4,1,2\n\n"));
            let made = surface(&a);
            assert_eq!((made.order, made.count), ([2, 2], count), "{}", said(&a));
            for i in 0..count[0] * count[1] {
                let z = if high.contains(&i) { 2.0 } else { 0.0 };
                assert!((cv(&made.cvs, i)[2] - z).abs() < 1e-9, "{d} {i}");
            }
            assert_eq!(undos(&a), n + 1);
            typed(&mut a, "Undo\n");
            assert_eq!(surface(&a), before);
        }
        assert!(said(&a).contains("has a row moved by 2; 2 by 3 control points"));
        assert!(said(&a).contains("has two rows moved by 2; 3 by 3 control points"));
    }

    /// Refused by name with nothing changed; the command goes on.
    #[test]
    fn insert_moved_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n6,0,0\n6,6,0\n\n");
        let line = hd::Id(a.scene.doc.objects[0].id);
        let s = put(&mut a, sheet());
        let mesh = put(
            &mut a,
            Geometry::Mesh {
                vertices: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
                triangles: vec![[0, 1, 2]],
            },
        );
        let n = undos(&a);
        for (id, input, why) in [
            (
                line,
                "-1,0,0",
                "at its end, where no control point can go; nothing changed",
            ),
            (
                line,
                "7,-1,0",
                "through a control point there; move that one; nothing changed",
            ),
            (
                s,
                "9,1,0\n4,9,0",
                "at its edge, where no row can go; nothing changed",
            ),
            (
                mesh,
                "1,1,0",
                "is not a curve or an untrimmed surface; nothing changed",
            ),
            (line, "ChangeShape=Maybe", "ChangeShape must be Yes or No"),
            (line, "Direction=W", "Direction must be U, V or Both"),
        ] {
            let id = id.to_uuid_string();
            typed(
                &mut a,
                &format!("InsertControlPoint\nChangeShape=Yes\nDirection=U\n{id}\n"),
            );
            let input = input.replace("9,1,0\n", "");
            typed(&mut a, &format!("{input}\n"));
            assert!(said(&a).ends_with(why), "{why}: {}", said(&a));
            assert!(a.crv_tool.is_some(), "{why}");
            typed(&mut a, "\n");
            assert!(a.crv_tool.is_none());
        }
        assert_eq!(undos(&a), n);
        assert_eq!(curve(&a, line).cvs.len(), 12);
        // With ChangeShape=No a surface is refused as before.
        let id = s.to_uuid_string();
        typed(
            &mut a,
            &format!("InsertControlPoint\nChangeShape=No\n{id}\n4,1,0\n"),
        );
        assert!(said(&a).ends_with("is not a curve; nothing changed"));
    }

    /// Reference help default: with no option typed, the new control point goes where it
    /// is picked (off the curve, between knots) and the shape changes; a surface takes a row.
    #[test]
    fn insert_control_point_defaults_to_changing_the_shape() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        // Six control points, degree 3.
        typed(
            &mut a,
            "Curve\n0,0,0\n2,4,0\n4,0,0\n6,4,0\n8,0,0\n10,4,0\n\n",
        );
        let c = hd::Id(a.scene.doc.objects[0].id);
        let before = curve(&a, c);
        assert_eq!((before.order, before.cvs.len() / 4), (4, 6));
        let name = c.to_uuid_string();
        typed(&mut a, &format!("InsertControlPoint\n{name}\n5,6,0\n\n"));
        let after = curve(&a, c);
        assert_eq!(after.cvs.len() / 4, 7, "{}", said(&a));
        assert!(
            (0..7).any(|i| dist(cv(&after.cvs, i), [5., 6., 0.]) < 1e-9),
            "one control point at the pick: {}",
            said(&a)
        );
        let s = put(&mut a, sheet());
        let id = s.to_uuid_string();
        typed(&mut a, &format!("InsertControlPoint\n{id}\n4,1,2\n\n"));
        match a.geometry_of(s) {
            Some(Geometry::Brep { faces, .. }) => {
                assert_eq!(faces[0].surface.count, [2, 3], "{}", said(&a));
            }
            g => panic!("{g:?}"),
        }
    }

    /// A click gives the point too, here an end that the object snap finds.
    #[test]
    fn insert_moved_takes_a_click() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\nPoint\n4,3,2\n");
        let c = hd::Id(a.scene.doc.objects[0].id);
        a.scene.selected = vec![0];
        typed(&mut a, "InsertControlPoint\nChangeShape=Yes\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [4., 3., 2.]).unwrap();
        a.click(x, y);
        let made = curve(&a, c);
        assert_eq!(made.cvs.len(), 12, "{}", said(&a));
        let (px, py) = crate::snap::project(a.scene.camera(), cv(&made.cvs, 1)).unwrap();
        assert!((px - x).hypot(py - y) < 1.0);
    }
}
