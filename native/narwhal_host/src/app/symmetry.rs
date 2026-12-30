// SPDX-License-Identifier: GPL-3.0-or-later
//! Symmetry (#1383): a curve or surface joined to its mirror image at the end or edge picked.
//! The geometry is `narwhal_pure_core::symmetry`; the prompts run with the curve tools
//! (`curves1`).
//!
//! OURS: the plane stands on the construction plane along the picked line, the result takes
//! the object's place, and `Continuity` starts at Tangent.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::symmetry::{self, Plane, Refused, Report};

const NAME: &str = "Symmetry";
/// Points along a surface edge that the picked one is chosen by.
const ALONG: usize = 32;

/// Where the object is joined: direction 0 of a curve, 0 or 1 of a surface, and its start
/// (0) or end (1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    dir: usize,
    end: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Session {
    /// `Continuity=Position`.
    corner: bool,
    pub(super) place: Option<Place>,
}

impl Session {
    pub(super) fn shown(&self) -> Vec<String> {
        let c = if self.corner { "Position" } else { "Tangent" };
        vec![format!("Continuity={c}")]
    }

    /// Sets `Continuity`; no value takes the other one.
    pub(super) fn set(&mut self, value: Option<&str>) -> Result<(), String> {
        let v = value.map(str::to_ascii_lowercase);
        let is = |name: &str| {
            v.as_deref()
                .is_some_and(|v| !v.is_empty() && name.starts_with(v))
        };
        self.corner = match v {
            None => !self.corner,
            Some(_) if is("position") => true,
            Some(_) if is("tangent") => false,
            Some(_) => return Err("Continuity must be Position or Tangent".into()),
        };
        Ok(())
    }

    pub(super) fn prompt(&self, chosen: bool, points: usize) -> &'static str {
        match (chosen, self.place, points) {
            (false, ..) => "Select a curve near an end, or a surface near an edge:",
            (true, None, _) => "Point near the end or edge to join at:",
            (_, _, 0) => "Start of symmetry plane:",
            _ => "End of symmetry plane:",
        }
    }
}

/// The ends of a curve or the edges of an untrimmed surface, as points of each.
fn places(g: &Geometry) -> Vec<(Place, Vec<P3>)> {
    match g {
        Geometry::Curve(c) => {
            let Some(n) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
                return Vec::new();
            };
            let (t0, t1) = n.domain();
            [(0, t0), (1, t1)]
                .map(|(end, t)| (Place { dir: 0, end }, vec![n.point(t)]))
                .into()
        }
        Geometry::Brep { faces, .. } => {
            let s = &faces[0].surface;
            let domain = |d: usize| {
                let k = &s.knots[d];
                [k[s.order[d] - 2], k[s.count[d] - 1]]
            };
            let edge = |dir: usize, end: usize| {
                let [a, b] = domain(1 - dir);
                let along: Vec<f64> = (0..=ALONG)
                    .map(|k| a + (b - a) * k as f64 / ALONG as f64)
                    .collect();
                let at = [domain(dir)[end]];
                let (us, vs) = if dir == 0 {
                    (&at[..], &along[..])
                } else {
                    (&along[..], &at[..])
                };
                let grid = crate::tess::surface_grid(s, us, vs).unwrap_or_default();
                (Place { dir, end }, grid.concat())
            };
            vec![edge(0, 0), edge(0, 1), edge(1, 0), edge(1, 1)]
        }
        _ => Vec::new(),
    }
}

impl App {
    /// The curve or untrimmed surface `id` is, or why it is none.
    fn symmetry_input(&self, id: hd::Id) -> Result<Geometry, String> {
        let name = self.label_of(id);
        if self.scene.doc.locked.contains(&id.0) {
            return Err(format!("'{name}' is locked"));
        }
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if super::curves1::is_closed(&c) => {
                Err(format!("'{name}' is closed, so it has no end to join at"))
            }
            Some(g @ Geometry::Curve(_)) => Ok(g),
            Some(Geometry::Brep { faces, edges })
                if crate::authority::surface_object(&faces, &edges) =>
            {
                Ok(Geometry::Brep { faces, edges })
            }
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "'{name}' is not a curve or one untrimmed surface; trimmed surfaces, \
                 polysurfaces and solids are not implemented yet"
            )),
        }
    }

    fn symmetry_say(&mut self, why: &str) -> Changed {
        self.curve_tool_say(format!("{NAME}: {why}; nothing changed"), false)
    }

    /// One object chosen by name or beforehand: the end or edge is still to pick.
    pub(super) fn symmetry_object(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = ids else {
            return self.symmetry_say("select one curve or surface");
        };
        if let Err(e) = self.symmetry_input(*id) {
            return self.symmetry_say(&e);
        }
        self.scene.selected.clear();
        self.symmetry_chosen(*id, None)
    }

    /// One object selected before the command. MEASURED (help): a curve selected first is
    /// joined at its start, so no end is asked for; a surface still needs its edge.
    pub(super) fn symmetry_preselected(&mut self, ids: &[hd::Id]) -> Changed {
        let curve = match ids {
            [id] if matches!(self.symmetry_input(*id), Ok(Geometry::Curve(_))) => Some(*id),
            _ => None,
        };
        let Some(id) = curve else {
            return self.symmetry_object(ids);
        };
        self.scene.selected.clear();
        self.symmetry_chosen(id, Some(Place { dir: 0, end: 0 }))
    }

    /// The end or edge of `id` that `away` finds the nearest.
    fn symmetry_place(&mut self, id: hd::Id, away: impl Fn(P3) -> f64) -> Changed {
        let g = match self.symmetry_input(id) {
            Ok(g) => g,
            Err(e) => return self.symmetry_say(&e),
        };
        let far = |p: &[P3]| p.iter().map(|p| away(*p)).fold(f64::INFINITY, f64::min);
        let nearest = places(&g)
            .into_iter()
            .map(|(place, points)| (place, far(&points)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        self.symmetry_chosen(id, nearest.map(|n| n.0))
    }

    /// A click for the object, or for the end or edge of the one already chosen.
    pub(super) fn symmetry_click(&mut self, chosen: Option<hd::Id>, x: f64, y: f64) -> Changed {
        let picked = || {
            let k = self.pick_object(x, y)?;
            Some(hd::Id(self.scene.doc.objects[k as usize].id))
        };
        let (Some(id), Some(cam)) = (chosen.or_else(picked), self.view_camera(x, y).copied())
        else {
            return Changed::default();
        };
        self.symmetry_place(id, |p| {
            crate::snap::project(&cam, p).map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
        })
    }

    /// A point: near the end or edge, then the two ends of the line the plane stands on.
    pub(super) fn symmetry_point(
        &mut self,
        id: hd::Id,
        session: Session,
        points: &[P3],
        q: P3,
    ) -> Option<Changed> {
        if session.place.is_none() {
            return Some(self.symmetry_place(id, |p| {
                let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
                (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
            }));
        }
        let start = *points.first()?;
        let [_, _, _, up] = self.scene.camera().cplane;
        Some(match Plane::through(start, q, up) {
            Some(plane) => self.symmetry_run(id, session, &plane),
            None => self.symmetry_say("those points give no plane"),
        })
    }

    /// The object in place of which its joined halves are put, as ONE Undo record.
    fn symmetry_run(&mut self, id: hd::Id, session: Session, plane: &Plane) -> Changed {
        let name = self.label_of(id);
        let place = session.place.expect("chosen");
        let made = self
            .symmetry_input(id)
            .and_then(|g| self.symmetry_made(&g, place, !session.corner, plane));
        let (g, report) = match made {
            Ok(m) => m,
            Err(e) => return self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        };
        let object = self.display_name(id).expect("listed");
        let label =
            (self.history.authority.as_ref()).map_or(String::new(), |a| a.edit_label.clone());
        self.history.set_label(NAME);
        let r = self.history.modify(&mut self.scene.doc, &[object], |old| {
            *old = g.clone();
            Ok(())
        });
        self.history.set_label(&label);
        self.scene.rebuild();
        if let Err(e) = r {
            return self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false);
        }
        let mut line = format!("{NAME}: joined '{name}' to its mirror image");
        if report.cut {
            line += "; cut at the plane first";
        }
        if report.moved > 0.0 {
            line += &format!(
                "; control points next to the join moved by up to {} to make it smooth",
                shown(report.moved)
            );
        }
        self.curve_tool_end(line, true)
    }

    fn symmetry_made(
        &self,
        g: &Geometry,
        place: Place,
        smooth: bool,
        plane: &Plane,
    ) -> Result<(Geometry, Report), String> {
        let tolerance = self.model_tolerance();
        let made = match g {
            Geometry::Curve(c) => symmetry::curve(
                c.order, &c.knots, &c.cvs, c.rational, place.end, plane, smooth, tolerance,
            )
            .map(|(order, knots, cvs, report)| {
                let c = NurbsCurve {
                    order,
                    knots,
                    cvs,
                    rational: c.rational,
                };
                (Geometry::Curve(c), report)
            }),
            Geometry::Brep { faces, .. } => {
                let s = &faces[0].surface;
                let s = symmetry::Surface {
                    order: s.order,
                    count: s.count,
                    knots: s.knots.clone(),
                    cvs: s.cvs.clone(),
                    rational: s.rational,
                };
                symmetry::surface(&s, place.dir, place.end, plane, smooth, tolerance).map(
                    |(s, report)| {
                        let mut face = faces[0].clone();
                        face.planar = false;
                        face.surface = NurbsSurface {
                            order: s.order,
                            count: s.count,
                            knots: s.knots,
                            cvs: s.cvs,
                            rational: s.rational,
                        };
                        let (faces, edges) = (vec![face], Vec::new());
                        (Geometry::Brep { faces, edges }, report)
                    },
                )
            }
            _ => Err(Refused::Invalid),
        };
        made.map_err(|e| match e {
            Refused::Invalid => "the object has invalid data".into(),
            Refused::Short(d) => format!(
                "the curve does not reach the symmetry plane; its end is {} from it",
                shown(d)
            ),
            Refused::Crosses(n) => format!(
                "the curve crosses the symmetry plane {n} time(s) besides its end, so it has no \
                 one half"
            ),
            Refused::InPlane => "part of the curve lies in the symmetry plane".into(),
            Refused::EdgeAway(d) => format!(
                "the surface edge is not on the symmetry plane but up to {} from it",
                shown(d)
            ),
            Refused::Along => {
                "it runs along the symmetry plane or to both sides of it there, so the join \
                 cannot be made smooth; Continuity=Position joins it as it is"
                    .into()
            }
            Refused::Weights => "the weights next to the edge differ along it, so the join \
                                 cannot be made smooth; Continuity=Position joins it as it is"
                .into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::Face;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    fn curve(a: &App) -> NurbsCurve {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn surface(a: &App) -> NurbsSurface {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    /// One line from (0, 0) to (6, 3), and its name.
    fn line() -> (App, String) {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n6,3,0\n");
        a.scene.selected.clear();
        let id = a.scene.doc.objects[0].id_string();
        (a, id)
    }

    /// Cut at x = 4, mirrored, smooth or not, in the object's place and as one Undo step.
    #[test]
    fn symmetry_joins_a_curve_to_its_mirror_image_in_one_undo() {
        needs_opennurbs();
        for (option, smooth) in [("", true), ("Continuity=Position\n", false)] {
            let (mut a, id) = line();
            let (before, n) = (curve(&a), steps(&a));
            typed(&mut a, &format!("Symmetry\n{option}{id}\n6,3,0\n4,0,0\n"));
            assert!(a.crv_tool.is_some(), "asks for the second point");
            typed(&mut a, "4,9,0\n");
            assert!(a.crv_tool.is_none());
            assert_eq!(steps(&a), n + 1, "{}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), 1);
            assert_eq!(a.scene.doc.objects[0].id_string(), id, "the same object");
            let c = curve(&a);
            assert_eq!(c.order, if smooth { 3 } else { 2 });
            let k = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
            let (t0, t1) = k.domain();
            for i in 0..=50 {
                let t = (t1 - t0) * f64::from(i) / 100.0;
                let (p, q) = (k.point(t0 + t), k.point(t1 - t));
                assert!((8.0 - p[0] - q[0]).abs() < 1e-12, "{p:?} {q:?}");
                assert!((p[1] - q[1]).abs() < 1e-12 && p[2] == q[2]);
            }
            assert_eq!(k.point(t0), [0.0; 3], "the far end stays");
            let m = (t0 + t1) / 2.0;
            let [l, r] = [m - 1e-9, m + 1e-9].map(|t| k.point_and_tangent(t)[1]);
            let cross = l[0] * r[1] - l[1] * r[0];
            assert_eq!(cross.abs() < 1e-6, smooth, "{l:?} {r:?}");
            assert!(last(&a).contains("cut at the plane first"), "{}", last(&a));
            assert_eq!(
                last(&a).contains("moved by up to 1 "),
                smooth,
                "{}",
                last(&a)
            );
            a.refresh_display().unwrap();
            assert_eq!(curve(&a), c, "stored as drawn");
            typed(&mut a, "Undo\n");
            assert_eq!(curve(&a), before);
        }
    }

    /// A click near an end picks the curve and that end.
    #[test]
    fn symmetry_takes_the_end_that_is_clicked() {
        for (at, far) in [([5.0, 2.5, 0.0], [0., 0.]), ([1.0, 0.5, 0.0], [6., 3.])] {
            let (mut a, _) = line();
            typed(&mut a, "Symmetry\n");
            assert_eq!(
                a.curve_tool_prompt().unwrap(),
                "Select a curve near an end, or a surface near an edge \
                 ( Continuity=Tangent ):"
            );
            let (x, y) = crate::snap::project(a.scene.camera(), at).unwrap();
            a.click(x, y);
            typed(&mut a, "3,0,0\n3,1,0\n");
            let c = curve(&a);
            let ends = [&c.cvs[..2], &c.cvs[c.cvs.len() - 4..c.cvs.len() - 2]];
            assert!(ends.contains(&&far[..]), "{at:?}: {}", last(&a));
            assert!(ends.contains(&&[6.0 - far[0], far[1]][..]), "{ends:?}");
        }
    }

    /// A bent sheet with its edge at the end of u on x = 4.
    fn sheet() -> (App, String) {
        let points = [
            [0., 0., 0.],
            [0., 3., 1.],
            [2., 0., 2.],
            [2., 4., 0.],
            [4., 1., 1.],
            [4., 5., 1.],
        ];
        let surface = NurbsSurface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        };
        let face = Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let mut a = app();
        a.ensure_authority().unwrap();
        let (faces, edges) = (vec![face], Vec::new());
        a.history
            .add(&mut a.scene.doc, Geometry::Brep { faces, edges })
            .unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        let id = a.scene.doc.objects[0].id_string();
        (a, id)
    }

    /// A curve selected before the command is joined at its start, with no end asked for;
    /// one named after the command still asks.
    #[test]
    fn symmetry_joins_a_preselected_curve_at_its_start() {
        needs_opennurbs();
        let (mut a, id) = line();
        a.scene.selected = vec![0];
        typed(&mut a, "Symmetry\n");
        let prompt = a.curve_tool_prompt().unwrap();
        assert!(prompt.starts_with("Start of symmetry plane"), "{prompt}");
        typed(&mut a, "0,0,0\n0,1,0\n");
        let c = curve(&a);
        let ends = [&c.cvs[..2], &c.cvs[c.cvs.len() - 4..c.cvs.len() - 2]];
        assert!(ends.contains(&&[6.0, 3.0][..]), "{}", last(&a));
        assert!(ends.contains(&&[-6.0, 3.0][..]), "{ends:?}");
        typed(&mut a, "Undo\n");
        a.scene.selected.clear();
        typed(&mut a, &format!("Symmetry\n{id}\n"));
        let prompt = a.curve_tool_prompt().unwrap();
        assert!(prompt.starts_with("Point near the end or edge"), "{prompt}");
    }

    #[test]
    fn symmetry_joins_a_surface_at_the_edge_near_the_point() {
        needs_opennurbs();
        let (mut a, _) = sheet();
        let before = surface(&a);
        // Selected first.
        a.scene.selected = vec![0];
        typed(&mut a, "Symmetry\n4,3,1\n4,0,0\n4,1,0\n");
        let s = surface(&a);
        assert_eq!((s.order, s.count), ([3, 2], [5, 2]), "{}", last(&a));
        assert!(last(&a).contains("moved by up to 1.4142"), "{}", last(&a));
        for (p, q) in s.cvs.chunks(8).zip(s.cvs.chunks(8).rev()) {
            for j in [0, 4] {
                assert_eq!([8.0 - p[j], p[j + 1], p[j + 2]], q[j..j + 3]);
            }
        }
        a.refresh_display().unwrap();
        assert_eq!(surface(&a), s, "stored as drawn");
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a), before);
        // Another edge is not on that plane.
        typed(&mut a, "Symmetry\n");
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{id}\n0,1,0\n4,0,0\n4,1,0\n"));
        assert!(
            last(&a).contains("not on the symmetry plane but up to 4 from it"),
            "{}",
            last(&a)
        );
        assert_eq!(surface(&a), before);
    }

    #[test]
    fn symmetry_refuses_by_name_without_a_change() {
        let (mut a, id) = line();
        typed(&mut a, "Point\n9,9,0\nCircle\n20,0,0\n1\n");
        a.scene.selected.clear();
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        let (n, before) = (steps(&a), curve(&a));
        typed(&mut a, &format!("Symmetry\n{}\n", ids[1]));
        assert!(last(&a).contains("is not a curve or one untrimmed surface"));
        typed(&mut a, &format!("{}\n", ids[2]));
        assert!(last(&a).contains("is closed"), "{}", last(&a));
        typed(&mut a, &format!("{} {}\n", ids[0], ids[2]));
        assert!(last(&a).contains("select one curve or surface"));
        a.scene.doc.locked.insert(a.scene.doc.objects[0].id);
        typed(&mut a, &format!("{id}\n"));
        assert!(last(&a).contains("is locked"), "{}", last(&a));
        a.scene.doc.locked.clear();
        typed(&mut a, &format!("{id}\nContinuity=Curvature\n"));
        assert_eq!(last(&a), "Continuity must be Position or Tangent");
        typed(&mut a, "Continuity\n");
        assert!(a.curve_tool_prompt().unwrap().contains("Position"));
        // Two points in one place give no plane; the second is asked for again.
        typed(&mut a, "6,3,0\n9,0,0\n9,0,0\n");
        assert!(last(&a).contains("give no plane"), "{}", last(&a));
        typed(&mut a, "9,1,0\n");
        assert!(last(&a).contains("its end is 3 from it"), "{}", last(&a));
        assert!(a.crv_tool.is_none());
        assert_eq!((steps(&a), curve(&a)), (n, before));
    }
}
