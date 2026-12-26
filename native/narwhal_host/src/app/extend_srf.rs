// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtendSrf (#1213): an untrimmed surface made longer at the edge picked, by a typed length.
//! The geometry is `narwhal_pure_core::srf_extend`; the prompts run with the curve tools
//! (`curves1`).
//!
//! OURS: `Type` starts at Smooth and `Merge` at Yes; with `Merge=No` the added part is an
//! object of its own on the surface's layer and the surface stays as it is.
use super::{App, Changed};
use crate::authority::NewAttrs;
use crate::document::{Face, Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::srf_extend::{self, Refused, Style};

const NAME: &str = "ExtendSrf";
/// Points along an edge that the picked one is chosen by.
const ALONG: usize = 32;

/// The edge where direction `dir` starts (`end` 0) or ends (1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Edge {
    dir: usize,
    end: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Session {
    style: Style,
    /// `Merge=No`.
    apart: bool,
    pub(super) edge: Option<Edge>,
}

impl Session {
    pub(super) fn shown(&self) -> Vec<String> {
        vec![
            format!("Type={:?}", self.style),
            format!("Merge={}", if self.apart { "No" } else { "Yes" }),
        ]
    }

    /// Sets an option; no value takes the other one.
    pub(super) fn set(&mut self, option: &str, value: Option<&str>) -> Result<(), String> {
        let v = value.map(str::to_ascii_lowercase);
        let is = |name: &str| match &v {
            Some(v) => !v.is_empty() && name.starts_with(v.as_str()),
            None => false,
        };
        if option == "Type" {
            self.style = match self.style {
                _ if is("smooth") => Style::Smooth,
                _ if is("line") => Style::Line,
                _ if v.is_some() => return Err("Type must be Smooth or Line".into()),
                Style::Smooth => Style::Line,
                Style::Line => Style::Smooth,
            };
        } else {
            self.apart = match v {
                None => !self.apart,
                _ if is("yes") => false,
                _ if is("no") => true,
                _ => return Err("Merge must be Yes or No".into()),
            };
        }
        Ok(())
    }

    pub(super) fn prompt(&self, chosen: bool) -> &'static str {
        match (chosen, self.edge) {
            (false, _) => "Select a surface near the edge to extend:",
            (true, None) => "Point near the edge to extend:",
            (true, Some(_)) => "Length to extend by:",
        }
    }
}

/// The four edges, as points of each.
fn edges(s: &NurbsSurface) -> Vec<(Edge, Vec<P3>)> {
    let domain = |d: usize| {
        let k = &s.knots[d];
        [k[s.order[d] - 2], k[s.count[d] - 1]]
    };
    let edge = |(dir, end): (usize, usize)| {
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
        (Edge { dir, end }, grid.concat())
    };
    [(0, 0), (0, 1), (1, 0), (1, 1)].map(edge).into()
}

fn surface_geometry(s: srf_extend::Surface) -> Geometry {
    let surface = NurbsSurface {
        order: s.order,
        count: s.count,
        knots: s.knots,
        cvs: s.cvs,
        rational: s.rational,
    };
    Geometry::Brep {
        faces: vec![Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

impl App {
    /// The untrimmed surface `id` is, or why it is none.
    fn extend_srf_input(&self, id: hd::Id) -> Result<NurbsSurface, String> {
        let name = self.label_of(id);
        if self.scene.doc.locked.contains(&id.0) {
            return Err(format!("'{name}' is locked"));
        }
        match self.geometry_of(id) {
            Some(Geometry::Brep { mut faces, edges })
                if crate::authority::surface_object(&faces, &edges) =>
            {
                Ok(faces.remove(0).surface)
            }
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "'{name}' is not one untrimmed surface; trimmed surfaces, polysurfaces and \
                 solids are not implemented yet"
            )),
        }
    }

    fn extend_srf_say(&mut self, why: &str) -> Changed {
        self.curve_tool_say(format!("{NAME}: {why}; nothing changed"), false)
    }

    /// One surface chosen by name or beforehand: the edge is still to pick.
    pub(super) fn extend_srf_object(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = ids else {
            return self.extend_srf_say("select one surface");
        };
        if let Err(e) = self.extend_srf_input(*id) {
            return self.extend_srf_say(&e);
        }
        self.scene.selected.clear();
        self.extend_srf_chosen(*id, None)
    }

    /// The edge of `id` that `away` finds the nearest.
    fn extend_srf_edge(&mut self, id: hd::Id, away: impl Fn(P3) -> f64) -> Changed {
        let s = match self.extend_srf_input(id) {
            Ok(s) => s,
            Err(e) => return self.extend_srf_say(&e),
        };
        let far = |p: &[P3]| p.iter().map(|p| away(*p)).fold(f64::INFINITY, f64::min);
        let nearest = edges(&s)
            .into_iter()
            .map(|(edge, points)| (edge, far(&points)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        self.extend_srf_chosen(id, nearest.map(|n| n.0))
    }

    /// A click for the surface, or for the edge of the one already chosen.
    pub(super) fn extend_srf_click(&mut self, chosen: Option<hd::Id>, x: f64, y: f64) -> Changed {
        let picked = || {
            let k = self.pick_object(x, y)?;
            Some(hd::Id(self.scene.doc.objects[k as usize].id))
        };
        let (Some(id), Some(cam)) = (chosen.or_else(picked), self.view_camera(x, y).copied())
        else {
            return Changed::default();
        };
        self.extend_srf_edge(id, |p| {
            crate::snap::project(&cam, p).map_or(f64::INFINITY, |(px, py)| (px - x).hypot(py - y))
        })
    }

    /// A typed point near the edge.
    pub(super) fn extend_srf_point(&mut self, id: hd::Id, q: P3) -> Changed {
        self.extend_srf_edge(id, |p| {
            let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        })
    }

    /// The typed length: the surface is extended as ONE Undo record.
    pub(super) fn extend_srf_length(
        &mut self,
        id: hd::Id,
        session: Session,
        text: &str,
    ) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let by = match text.parse::<f64>() {
            Ok(v) if v > 0.0 && v.is_finite() => v,
            _ => {
                return self.curve_tool_say(format!("{NAME}: type a length above 0"), false);
            }
        };
        let name = self.label_of(id);
        let made = self
            .extend_srf_input(id)
            .and_then(|s| extended(s, session, by))
            .and_then(|e| self.extend_srf_store(id, session, e));
        self.scene.rebuild();
        match made {
            Ok(()) => {
                let kept = if session.apart {
                    " with a surface of its own"
                } else {
                    ""
                };
                let line = format!("{NAME}: extended '{name}' by {}{kept}", shown(by));
                self.curve_tool_end(line, true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn extend_srf_store(
        &mut self,
        id: hd::Id,
        session: Session,
        e: srf_extend::Extended,
    ) -> Result<(), String> {
        let label =
            (self.history.authority.as_ref()).map_or(String::new(), |a| a.edit_label.clone());
        self.history.set_label(NAME);
        let done = if session.apart {
            let color = (self.scene.doc.objects.iter().find(|o| o.id == id.0))
                .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
            let layer = self.layer_id_of(id);
            let attrs = vec![NewAttrs {
                layer,
                name: None,
                group: None,
            }];
            self.history.set_new_attrs(attrs, Vec::new());
            let g = vec![surface_geometry(e.added)];
            self.history
                .add_all(&mut self.scene.doc, g, color)
                .map(|_| ())
        } else {
            let object = self.display_name(id).expect("listed");
            let g = surface_geometry(e.whole);
            self.history
                .modify(&mut self.scene.doc, &[object], |old| {
                    *old = g.clone();
                    Ok(())
                })
                .map(|_| ())
        };
        self.history.set_label(&label);
        done
    }
}

fn extended(s: NurbsSurface, session: Session, by: f64) -> Result<srf_extend::Extended, String> {
    let s = srf_extend::Surface {
        order: s.order,
        count: s.count,
        knots: s.knots,
        cvs: s.cvs,
        rational: s.rational,
    };
    let Edge { dir, end } = session.edge.expect("chosen");
    srf_extend::extend(&s, dir, end, by, session.style).map_err(|e| {
        match e {
            Refused::Invalid => "the surface has invalid data",
            Refused::Length => "the length must be above 0",
            Refused::Closed => "the surface is closed there, so it has no edge to extend",
            Refused::Pole => "the edge is a single point",
            Refused::NoDirection => "the surface has no direction at that edge",
            Refused::TooFar => {
                "the surface cannot be carried on that far; use a shorter length or Type=Line"
            }
        }
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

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

    fn surface(a: &App, k: usize) -> NurbsSurface {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    /// The opposite corners.
    fn corners(s: &NurbsSurface) -> [P3; 2] {
        let at = |k: usize| [0, 1, 2].map(|i| s.cvs[k * 4 + i] / s.cvs[k * 4 + 3]);
        [at(0), at(s.cvs.len() / 4 - 1)]
    }

    fn with(s: srf_extend::Surface) -> (App, String) {
        let mut a = app();
        a.ensure_authority().unwrap();
        a.history
            .add(&mut a.scene.doc, surface_geometry(s))
            .unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        let id = a.scene.doc.objects[0].id_string();
        (a, id)
    }

    /// The rectangle from (0, 0) to (4, 3), u along x.
    fn plane() -> (App, String) {
        with(srf_extend::Surface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: vec![
                0., 0., 0., 1., 0., 3., 0., 1., 4., 0., 0., 1., 4., 3., 0., 1.,
            ],
            rational: false,
        })
    }

    /// Each edge by a point near it, in the object's place and as one Undo step.
    #[test]
    fn extend_srf_grows_the_surface_at_the_picked_edge_in_one_undo() {
        needs_opennurbs();
        for (near, want) in [
            ("5,1,0", [[0., 0., 0.], [9., 3., 0.]]),
            ("-1,1,0", [[-5., 0., 0.], [4., 3., 0.]]),
            ("2,-1,0", [[0., -5., 0.], [4., 3., 0.]]),
            ("2,4,0", [[0., 0., 0.], [4., 8., 0.]]),
        ] {
            let (mut a, id) = plane();
            let (before, n) = (surface(&a, 0), steps(&a));
            typed(&mut a, &format!("ExtendSrf\n{id}\n{near}\n"));
            assert_eq!(
                a.curve_tool_prompt().unwrap(),
                "Length to extend by ( Type=Smooth  Merge=Yes ):"
            );
            // Neither a negative length nor a word is taken, and the question stays.
            for bad in ["-5", "0", "far"] {
                typed(&mut a, &format!("{bad}\n"));
                assert_eq!(last(&a), "ExtendSrf: type a length above 0");
                assert_eq!((steps(&a), surface(&a, 0)), (n, before.clone()));
            }
            typed(&mut a, "5\n");
            assert!(a.crv_tool.is_none(), "{}", last(&a));
            assert_eq!(steps(&a), n + 1);
            assert_eq!(a.scene.doc.objects.len(), 1);
            assert_eq!(a.scene.doc.objects[0].id_string(), id, "the same object");
            let s = surface(&a, 0);
            assert_eq!(corners(&s), want, "{near}: {}", last(&a));
            a.refresh_display().unwrap();
            assert_eq!(surface(&a, 0), s, "stored as drawn");
            typed(&mut a, "Undo\n");
            assert_eq!(surface(&a, 0), before);
        }
    }

    /// Smooth stays on the cylinder, Line leaves it along its tangent.
    #[test]
    fn extend_srf_type_is_smooth_or_line() {
        needs_opennurbs();
        let w = std::f64::consts::FRAC_1_SQRT_2;
        for (option, line) in [("", false), ("Type=Line\n", true), ("Type\n", true)] {
            let mut cvs = Vec::new();
            for (x, y, w) in [(2., 0., 1.), (2., 2., w), (0., 2., 1.)] {
                for z in [0., 5.] {
                    cvs.extend([x * w, y * w, z * w, w]);
                }
            }
            let (mut a, _) = with(srf_extend::Surface {
                order: [3, 2],
                count: [3, 2],
                knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
                cvs,
                rational: true,
            });
            a.scene.selected = vec![0];
            typed(&mut a, &format!("ExtendSrf\n{option}0,2,2\n1\n"));
            let s = surface(&a, 0);
            let [_, end] = corners(&s);
            // One unit of arc on radius 2 is half a radian.
            let want = if line {
                [-1.0, 2.0, 5.0]
            } else {
                [-2.0 * 0.5f64.sin(), 2.0 * 0.5f64.cos(), 5.0]
            };
            for k in 0..3 {
                assert!((end[k] - want[k]).abs() < 1e-9, "{option}: {end:?}");
            }
            let [lo, hi] = [s.knots[0][1], s.knots[0][s.count[0] - 1]];
            for i in 0..=100 {
                let u = lo + (hi - lo) * f64::from(i) / 100.0;
                let p = crate::tess::surface_grid(&s, &[u], &[0.5]).unwrap()[0][0];
                let on = (p[0].hypot(p[1]) - 2.0).abs() < 1e-9;
                assert!(on || (line && p[0] < 0.0), "{p:?}");
            }
        }
    }

    /// Merge=No keeps the surface and adds the new part on its layer.
    #[test]
    fn extend_srf_can_leave_the_added_part_on_its_own() {
        needs_opennurbs();
        let (mut a, id) = plane();
        let before = surface(&a, 0);
        let layer = a.layer_id_of(hd::Id(a.scene.doc.objects[0].id));
        // Another layer is current when the part is added.
        let authority = a.history.authority.as_mut().unwrap();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Other".into(),
            ..authority.doc.layers()[0].clone()
        };
        let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        authority.set_current_layer(other).unwrap();
        let n = steps(&a);
        typed(&mut a, &format!("ExtendSrf\n{id}\n5,1,0\nMerge=No\n5\n"));
        assert_eq!((a.scene.doc.objects.len(), steps(&a)), (2, n + 1));
        assert_eq!(surface(&a, 0), before);
        assert_eq!(corners(&surface(&a, 1)), [[4., 0., 0.], [9., 3., 0.]]);
        let new = hd::Id(a.scene.doc.objects[1].id);
        assert_eq!(a.layer_id_of(new), layer);
        assert!(
            last(&a).contains("with a surface of its own"),
            "{}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// One click picks the surface and the edge next to it.
    #[test]
    fn extend_srf_takes_the_edge_that_is_clicked() {
        for (at, want) in [
            ([3.8, 1.4, 0.0], [[0., 0., 0.], [5., 3., 0.]]),
            ([1.9, 0.1, 0.0], [[0., -1., 0.], [4., 3., 0.]]),
        ] {
            let (mut a, _) = plane();
            typed(&mut a, "ExtendSrf\n");
            assert_eq!(
                a.curve_tool_prompt().unwrap(),
                "Select a surface near the edge to extend ( Type=Smooth  Merge=Yes ):"
            );
            let (x, y) = crate::snap::project(a.scene.camera(), at).unwrap();
            a.click(x, y);
            assert!(a.curve_tool_prompt().unwrap().starts_with("Length"));
            // A click is no length.
            a.click(x, y);
            assert!(a.curve_tool_prompt().unwrap().starts_with("Length"));
            typed(&mut a, "1\n");
            assert_eq!(corners(&surface(&a, 0)), want, "{at:?}: {}", last(&a));
        }
    }

    #[test]
    fn extend_srf_refuses_by_name_without_a_change() {
        let (mut a, id) = plane();
        typed(&mut a, "Line\n20,0,0\n30,0,0\n");
        a.scene.selected.clear();
        let line = a.scene.doc.objects[1].id_string();
        let (n, before) = (steps(&a), surface(&a, 0));
        typed(&mut a, &format!("ExtendSrf\n{line}\n"));
        assert!(
            last(&a).contains("is not one untrimmed surface"),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("{id} {line}\n"));
        assert!(last(&a).contains("select one surface"));
        a.scene.doc.locked.insert(a.scene.doc.objects[0].id);
        typed(&mut a, &format!("{id}\n"));
        assert!(last(&a).contains("is locked"), "{}", last(&a));
        a.scene.doc.locked.clear();
        typed(&mut a, "Type=Arc\n");
        assert_eq!(last(&a), "Type must be Smooth or Line");
        typed(&mut a, "Merge=Maybe\n");
        assert_eq!(last(&a), "Merge must be Yes or No");
        // Enter at the length ends the command.
        typed(&mut a, &format!("{id}\n5,1,0\n\n"));
        assert!(a.crv_tool.is_none());
        assert_eq!((steps(&a), surface(&a, 0)), (n, before));
        // An edge that is one point, by the core's refusal.
        let (mut a, _) = with(srf_extend::Surface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
            cvs: vec![
                0., 0., 0., 1., 0., 3., 0., 1., 2., 0., 1., 1., 2., 3., 1., 1., 4., 1., 0., 1., 4.,
                1., 0., 1.,
            ],
            rational: false,
        });
        let n = steps(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "ExtendSrf\n5,1,0\n5\n");
        assert_eq!(
            last(&a),
            "ExtendSrf: the edge is a single point; nothing changed"
        );
        assert_eq!(steps(&a), n);
    }
}
