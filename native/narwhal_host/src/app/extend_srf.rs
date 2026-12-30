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
use narwhal_pure_core::srf_extend::{self, Pull, Refused, Style};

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
    /// Which of the edge's three pull points (#1619) is pulled.
    pull: Pull,
    pub(super) edge: Option<Edge>,
}

impl Session {
    /// Records the picked edge. The pull point stays where it was set (Middle by
    /// default, `Pull=` to choose, or the nearest handle when pulling by click).
    pub(super) fn set_pull_at(&mut self, edge: Option<Edge>) {
        self.edge = edge;
    }

    pub(super) fn shown(&self) -> Vec<String> {
        vec![
            format!("Type={:?}", self.style),
            format!("Merge={}", if self.apart { "No" } else { "Yes" }),
            format!(
                "Pull={}",
                match self.pull {
                    Pull::Middle => "Middle",
                    Pull::CornerStart => "Start",
                    Pull::CornerEnd => "End",
                }
            ),
        ]
    }

    /// Sets an option; no value takes the other one.
    pub(super) fn set(&mut self, option: &str, value: Option<&str>) -> Result<(), String> {
        let v = value.map(str::to_ascii_lowercase);
        let is = |name: &str| match &v {
            Some(v) => !v.is_empty() && name.starts_with(v.as_str()),
            None => false,
        };
        if option == "Pull" {
            self.pull = match self.pull {
                _ if is("middle") => Pull::Middle,
                _ if is("start") => Pull::CornerStart,
                _ if is("end") => Pull::CornerEnd,
                _ if v.is_some() => return Err("Pull must be Middle, Start or End".into()),
                Pull::Middle => Pull::CornerStart,
                Pull::CornerStart => Pull::CornerEnd,
                Pull::CornerEnd => Pull::Middle,
            };
        } else if option == "Type" {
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

/// A trimmed single face whose one outer loop is the surface's natural rectangular
/// boundary (PlanarSrf/Plane faces): extending the underlying surface keeps the shape,
/// so the extended face is stored untrimmed.
fn rectangular_trim(face: &Face) -> bool {
    if !face.inner_loops.is_empty() || face.uv_loops.len() != 1 {
        return false;
    }
    let s = &face.surface;
    let domain = |d: usize| {
        let k = &s.knots[d];
        [k[s.order[d] - 2], k[s.count[d] - 1]]
    };
    let (u, v) = (domain(0), domain(1));
    let tol = 1e-7 * (u[1] - u[0]).abs().max((v[1] - v[0]).abs()).max(1.0);
    let (mut ulo, mut uhi, mut vlo, mut vhi) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    let mut corners = [false; 4];
    let mut any = false;
    for curve in &face.uv_loops[0] {
        for cv in curve.cvs.chunks_exact(4) {
            let (pu, pv) = (cv[0] / cv[3], cv[1] / cv[3]);
            let on = [
                (pu - u[0]).abs(),
                (pu - u[1]).abs(),
                (pv - v[0]).abs(),
                (pv - v[1]).abs(),
            ]
            .iter()
            .fold(f64::INFINITY, |m, d| m.min(*d));
            if on > tol {
                return false;
            }
            any = true;
            ulo = ulo.min(pu);
            uhi = uhi.max(pu);
            vlo = vlo.min(pv);
            vhi = vhi.max(pv);
            // Every domain corner must appear: a loop through the edge midpoints
            // (a diamond) is on the boundary but is not the rectangle.
            for (k, (cu, cvv)) in [(u[0], v[0]), (u[1], v[0]), (u[1], v[1]), (u[0], v[1])]
                .iter()
                .enumerate()
            {
                if (pu - cu).abs() <= tol && (pv - cvv).abs() <= tol {
                    corners[k] = true;
                }
            }
        }
    }
    any && corners.iter().all(|c| *c)
        && (ulo - u[0]).abs() <= tol
        && (uhi - u[1]).abs() <= tol
        && (vlo - v[0]).abs() <= tol
        && (vhi - v[1]).abs() <= tol
}

/// The three pull points on `edge` of `s` (#1619): start corner, middle, end corner,
/// with the outward direction at each (from just inside the surface).
fn pull_points(s: &NurbsSurface, edge: Edge) -> [(P3, P3); 3] {
    let domain = |d: usize| {
        let k = &s.knots[d];
        [k[s.order[d] - 2], k[s.count[d] - 1]]
    };
    let at = |along: f64, inward: f64| -> Option<P3> {
        let across = domain(1 - edge.dir);
        let long = domain(edge.dir);
        let a = across[0] + (across[1] - across[0]) * along;
        let thuis = long[edge.end] + (long[1 - edge.end] - long[edge.end]) * inward;
        let (us, vs) = if edge.dir == 0 {
            (&[thuis][..], &[a][..])
        } else {
            (&[a][..], &[thuis][..])
        };
        crate::tess::surface_grid(s, us, vs)
            .and_then(|g| g.into_iter().next())
            .and_then(|r| r.into_iter().next())
    };
    [0.0, 0.5, 1.0].map(|along| {
        let h = at(along, 0.0).unwrap_or_default();
        let inside = at(along, 0.02).unwrap_or(h);
        let out = [h[0] - inside[0], h[1] - inside[1], h[2] - inside[2]];
        let n = (out[0] * out[0] + out[1] * out[1] + out[2] * out[2]).sqrt();
        let out = if n > 0.0 { out.map(|x| x / n) } else { out };
        (h, out)
    })
}

fn nurbs_of(s: srf_extend::Surface) -> NurbsSurface {
    NurbsSurface {
        order: s.order,
        count: s.count,
        knots: s.knots,
        cvs: s.cvs,
        rational: s.rational,
    }
}

fn surface_geometry(s: srf_extend::Surface) -> Geometry {
    let surface = nurbs_of(s);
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
    /// Whether `id` is a surface the surface branch of Extend takes (#1618).
    pub(super) fn extend_srf_extendable(&self, id: hd::Id) -> bool {
        self.extend_srf_input(id).is_ok()
    }

    /// The untrimmed (or rectangularly trimmed) surface `id` is, or why it is none.
    fn extend_srf_input(&self, id: hd::Id) -> Result<NurbsSurface, String> {
        let name = self.label_of(id);
        if self.scene.doc.locked.contains(&id.0) {
            return Err(format!("'{name}' is locked"));
        }
        match self.geometry_of(id) {
            Some(Geometry::Brep { mut faces, edges })
                if crate::authority::surface_object(&faces, &edges)
                    || (faces.len() == 1 && rectangular_trim(&faces[0])) =>
            {
                Ok(faces.remove(0).surface)
            }
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "'{name}' is not one surface; surfaces with holes or curved outlines, \
                 polysurfaces and solids cannot be extended yet"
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

    /// The pull nearest `q` on `edge`, and how far past the edge `q` pulls it.
    fn extend_srf_pull_at(s: &NurbsSurface, edge: Edge, q: P3) -> Option<(Pull, f64, P3, P3)> {
        let pulls = [Pull::CornerStart, Pull::Middle, Pull::CornerEnd];
        pull_points(s, edge)
            .into_iter()
            .zip(pulls)
            .map(|((h, out), pull)| {
                let d = [q[0] - h[0], q[1] - h[1], q[2] - h[2]];
                let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                (
                    pull,
                    d[0] * out[0] + d[1] * out[1] + d[2] * out[2],
                    h,
                    out,
                    dist,
                )
            })
            .min_by(|a, b| a.4.total_cmp(&b.4))
            .map(|(pull, len, h, out, _)| (pull, len, h, out))
    }

    /// After the edge is chosen, a click past it pulls the nearest of the three
    /// points by the outward distance and extends at once (#1619).
    pub(super) fn extend_srf_click_pull(
        &mut self,
        id: hd::Id,
        mut session: Session,
        q: P3,
    ) -> Changed {
        let (Ok(s), Some(edge)) = (self.extend_srf_input(id), session.edge) else {
            return Changed::default();
        };
        let Some((pull, len, _, _)) = Self::extend_srf_pull_at(&s, edge, q) else {
            return Changed::default();
        };
        if !(len > 0.0 && len.is_finite()) {
            return Changed::default();
        }
        session.pull = pull;
        self.extend_srf_length(id, session, &format!("{len}"))
    }

    /// Display wires of the running ExtendSrf (#1619): the three pull points on the
    /// chosen edge, and the ghost of the part the cursor would pull into being.
    pub(super) fn extend_srf_wires(
        &self,
        id: hd::Id,
        session: Session,
        cursor: Option<P3>,
    ) -> Vec<Vec<P3>> {
        let (Ok(s), Some(edge)) = (self.extend_srf_input(id), session.edge) else {
            return Vec::new();
        };
        let handles = pull_points(&s, edge);
        let size = {
            let (a, b) = (handles[0].0, handles[2].0);
            let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() * 0.04
        };
        let mut out: Vec<Vec<P3>> = vec![handles.iter().map(|h| h.0).collect()];
        for (h, out_dir) in &handles {
            // A small diamond around the handle, in the surface's own directions.
            let along = {
                let e = handles[2].0;
                let d = [
                    e[0] - handles[0].0[0],
                    e[1] - handles[0].0[1],
                    e[2] - handles[0].0[2],
                ];
                let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if n > 0.0 {
                    d.map(|x| x / n)
                } else {
                    *out_dir
                }
            };
            let diamond: Vec<P3> = [along, *out_dir]
                .iter()
                .flat_map(|d| {
                    [
                        [h[0] + d[0] * size, h[1] + d[1] * size, h[2] + d[2] * size],
                        *h,
                        [h[0] - d[0] * size, h[1] - d[1] * size, h[2] - d[2] * size],
                    ]
                })
                .collect();
            out.push(diamond);
        }
        if let Some(q) = cursor {
            if let Some((pull, len, _, _)) = Self::extend_srf_pull_at(&s, edge, q) {
                if len > 0.0 {
                    let mut ghost = session;
                    ghost.pull = pull;
                    if let Ok(e) = extended(s, ghost, len) {
                        out.extend(super::grips::surface_ghost(&nurbs_of(e.added)));
                    }
                }
            }
        }
        out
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
    let Edge { dir, end, .. } = session.edge.expect("chosen");
    srf_extend::extend_pulled(&s, dir, end, by, session.style, session.pull).map_err(|e| {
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
                "Length to extend by ( Type=Smooth  Merge=Yes  Pull=Middle ):"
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
        assert_eq!(
            (a.scene.doc.objects.len(), steps(&a)),
            (2, n + 1),
            "{}",
            last(&a)
        );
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
                "Select a surface near the edge to extend ( Type=Smooth  Merge=Yes  Pull=Middle ):"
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
        assert!(last(&a).contains("is not one surface"), "{}", last(&a));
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

    /// Every dehomogenised control point of `s`.
    fn points(s: &NurbsSurface) -> Vec<P3> {
        s.cvs
            .chunks_exact(4)
            .map(|c| [c[0] / c[3], c[1] / c[3], c[2] / c[3]])
            .collect()
    }

    /// The one smart Extend (#1618): with a surface selected, `Extend` takes the
    /// surface branch; `ExtendSrf` remains the alias name for it.
    #[test]
    fn extend_on_a_selected_surface_takes_the_surface_branch() {
        needs_opennurbs();
        let (mut a, id) = plane();
        a.scene.selected = vec![0];
        let n = steps(&a);
        typed(&mut a, "Extend\n5,1,0\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Length to extend by ( Type=Smooth  Merge=Yes  Pull=Middle ):"
        );
        typed(&mut a, "5\n");
        assert!(a.crv_tool.is_none(), "{}", last(&a));
        assert_eq!(steps(&a), n + 1);
        assert_eq!(corners(&surface(&a, 0)), [[0., 0., 0.], [9., 3., 0.]]);
        let _ = id;
    }

    /// A rectangularly trimmed single face (PlanarSrf-style loops) extends (#1618);
    /// a curved outline is refused by name.
    #[test]
    fn a_rectangularly_trimmed_face_extends_but_a_curved_one_is_refused() {
        needs_opennurbs();
        let line = |a: P3, b: P3| crate::document::NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            rational: false,
        };
        let rect = |z: f64, scale: f64| {
            let c = [
                [0.0, 0.0, z],
                [4.0 * scale, 0.0, z],
                [4.0 * scale, 3.0 * scale, z],
                [0.0, 3.0 * scale, z],
            ];
            (0..4)
                .map(|i| line(c[i], c[(i + 1) % 4]))
                .collect::<Vec<_>>()
        };
        let trimmed = |uv: Vec<crate::document::NurbsCurve>| {
            // Stored untrimmed through the authority (as a recipe-replayed face is
            // shown), then given its trim loops on the display object.
            let (mut a, id) = plane();
            match &mut a.scene.doc.objects[0].geometry {
                Geometry::Brep { faces, .. } => {
                    faces[0].outer_loop = rect(0.0, 1.0);
                    faces[0].uv_loops = vec![uv];
                }
                g => panic!("not a brep: {g:?}"),
            }
            (a, id)
        };
        // The uv rectangle is the domain [0,1]x[0,1].
        let uv_rect = {
            let c = [
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ];
            (0..4).map(|i| line(c[i], c[(i + 1) % 4])).collect()
        };
        let (mut a, id) = trimmed(uv_rect);
        let n = steps(&a);
        typed(&mut a, &format!("ExtendSrf\n{id}\n5,1,0\n5\n"));
        assert!(
            a.crv_tool.is_none(),
            "{} prompt={:?}",
            last(&a),
            a.curve_tool_prompt()
        );
        assert_eq!(steps(&a), n + 1);
        assert_eq!(corners(&surface(&a, 0)), [[0., 0., 0.], [9., 3., 0.]]);
        // A circle in uv: points off the boundary, refused by name, nothing changed.
        let uv_circle = {
            let c = [
                [0.5, 0.0, 0.0],
                [1.0, 0.5, 0.0],
                [0.5, 1.0, 0.0],
                [0.0, 0.5, 0.0],
            ];
            (0..4).map(|i| line(c[i], c[(i + 1) % 4])).collect()
        };
        let (mut a, id) = trimmed(uv_circle);
        let (n, before) = (steps(&a), surface(&a, 0));
        typed(&mut a, &format!("ExtendSrf\n{id}\n"));
        assert!(last(&a).contains("cannot be extended yet"), "{}", last(&a));
        assert_eq!((steps(&a), surface(&a, 0)), (n, before));
    }

    /// Pull=Start (#1619): the corner grows by the length, the far corner stays.
    #[test]
    fn pull_start_tapers_to_the_far_corner() {
        needs_opennurbs();
        let (mut a, id) = plane();
        let n = steps(&a);
        typed(&mut a, &format!("ExtendSrf\n{id}\n5,1,0\nPull=Start\n5\n"));
        assert!(a.crv_tool.is_none(), "{}", last(&a));
        assert_eq!(steps(&a), n + 1);
        let pts = points(&surface(&a, 0));
        assert!(pts.contains(&[9.0, 0.0, 0.0]), "{pts:?}");
        assert!(pts.contains(&[4.0, 3.0, 0.0]), "{pts:?}");
        // Bad Pull values are refused by name and the question stays.
        let (mut a, id) = plane();
        typed(&mut a, &format!("ExtendSrf\n{id}\n5,1,0\n"));
        typed(&mut a, "Pull=Corner\n");
        assert_eq!(last(&a), "Pull must be Middle, Start or End");
    }

    /// Clicking past the chosen edge pulls the nearest handle point (#1619), with the
    /// three handle diamonds and a ghost shown while the cursor is out there.
    #[test]
    fn a_click_past_the_edge_pulls_the_nearest_corner() {
        let (mut a, _) = plane();
        typed(&mut a, "ExtendSrf\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [3.8, 1.4, 0.0]).unwrap();
        a.click(x, y);
        assert!(a.curve_tool_prompt().unwrap().starts_with("Length"));
        // Handles: the edge line and three diamonds.
        assert!(a.curve_tool_wires(None).len() >= 4);
        // The ghost of the pulled part follows the cursor past the corner.
        let ghost = a.curve_tool_wires(Some([9.0, 0.2, 0.0]));
        assert!(ghost.len() > 4, "{} wires", ghost.len());
        let (x, y) = crate::snap::project(a.scene.camera(), [9.0, 0.2, 0.0]).unwrap();
        a.click(x, y);
        assert!(a.crv_tool.is_none(), "{}", last(&a));
        let pts = points(&surface(&a, 0));
        assert!(
            pts.iter()
                .any(|p| (p[0] - 9.0).abs() < 0.6 && p[1].abs() < 0.6),
            "{pts:?}"
        );
    }
}
