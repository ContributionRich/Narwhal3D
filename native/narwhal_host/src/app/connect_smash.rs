// SPDX-License-Identifier: GPL-3.0-or-later
//! Connect (#1435) and Smash (#1432), run with the curve tools (`curves1`).
//!
//! * Connect: two surfaces, each picked near the edge to extend (or trim back); both end
//!   exactly on the line where their planes cross, in ONE Undo step. The geometry is
//!   `narwhal_pure_core::connect_srf` (planar untrimmed 2 x 2 patches; anything else is
//!   refused by name: curved and trimmed surfaces are not implemented yet).
//! * Smash: each selected untrimmed surface laid flat on the world XY plane as a NEW
//!   surface (the input stays). A planar surface is moved flat by an exact rigid motion of
//!   its control points; a curved one goes through `narwhal_pure_core::smash` -- an
//!   APPROXIMATION whose measured area and edge-length change is reported every time.
//!
//! OURS (reported): prompts; the flat copy starts at the world origin; Smash's Explode,
//! Labels and KeepProperties options, trimmed surfaces and polysurfaces say "not
//! implemented yet"; one Undo step per run.
use super::{App, Changed};
use crate::document::{Face, Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::{connect_srf, smash, srf_extend};

/// Connect's picks so far.
#[derive(Clone, Debug, Default)]
pub(super) struct Connect {
    /// A surface named but its edge not yet given (typed input).
    pub(super) chosen: Option<hd::Id>,
    /// (surface, (direction, end)) per picked edge.
    pub(super) picks: Vec<(hd::Id, (usize, usize))>,
}

impl Connect {
    pub(super) fn prompt(&self) -> &'static str {
        match (self.chosen, self.picks.len()) {
            (Some(_), _) => "Point near the edge to connect:",
            (None, 0) => "Select first surface near the edge to connect:",
            _ => "Select second surface near the edge to connect:",
        }
    }
}

/// Smash's options as shown; only their defaults are implemented.
pub(super) const SMASH_OPTIONS: [&str; 3] = ["Explode=No", "Labels=No", "KeepProperties=No"];

fn as_core(s: NurbsSurface) -> srf_extend::Surface {
    srf_extend::Surface {
        order: s.order,
        count: s.count,
        knots: s.knots,
        cvs: s.cvs,
        rational: s.rational,
    }
}

/// An untrimmed one-face brep, as the viewport shows it. The document keeps it as a bare
/// surface, whose display (`authority::from_display`) has `planar: false`; the copy the
/// viewport is given has to say the same, or it differs from the document's own display.
fn surface_geometry(s: srf_extend::Surface) -> Geometry {
    Geometry::Brep {
        faces: vec![Face {
            surface: NurbsSurface {
                order: s.order,
                count: s.count,
                knots: s.knots,
                cvs: s.cvs,
                rational: s.rational,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

fn connect_refusal(r: connect_srf::Refused) -> &'static str {
    use connect_srf::Refused::*;
    match r {
        NotPlanarPatch => {
            "only flat four-sided untrimmed surfaces connect; curved or trimmed surfaces \
             are not implemented yet"
        }
        Coplanar => "the surfaces lie in one plane, so their extensions overlap instead of meeting in a line",
        Parallel => "the surfaces are parallel and never meet",
        NeverMeets => "the picked edge runs parallel to the other surface and never reaches it",
        Behind => "the other surface lies behind the far edge, so nothing would be left",
    }
}

/// The edge segments of a 2 x 2 patch: (edge, ends).
fn quad_edges(c: &[P3; 4]) -> [((usize, usize), [P3; 2]); 4] {
    [
        ((0, 0), [c[0], c[1]]),
        ((0, 1), [c[2], c[3]]),
        ((1, 0), [c[0], c[2]]),
        ((1, 1), [c[1], c[3]]),
    ]
}

fn segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l = dx * dx + dy * dy;
    let t = if l > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

fn segment_distance3(p: P3, a: P3, b: P3) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let l = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    let t = if l > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1] + (p[2] - a[2]) * d[2]) / l).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let q = [
        a[0] + t * d[0] - p[0],
        a[1] + t * d[1] - p[1],
        a[2] + t * d[2] - p[2],
    ];
    (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt()
}

/// A rigid motion taking the plane of `c` (planar corners, unit normal `n`) onto world XY:
/// `p -> ((p - c[0]).x, (p - c[0]).y, 0)`.
fn flat_frame(c0: P3, x: P3, n: P3) -> impl Fn(P3) -> P3 {
    let y = [
        n[1] * x[2] - n[2] * x[1],
        n[2] * x[0] - n[0] * x[2],
        n[0] * x[1] - n[1] * x[0],
    ];
    move |p: P3| {
        let d = [p[0] - c0[0], p[1] - c0[1], p[2] - c0[2]];
        [
            d[0] * x[0] + d[1] * x[1] + d[2] * x[2],
            d[0] * y[0] + d[1] * y[1] + d[2] * y[2],
            0.0,
        ]
    }
}

/// The surface's plane when every control point lies in one: (origin, x axis, normal).
fn plane_of(s: &srf_extend::Surface) -> Option<(P3, P3, P3)> {
    let pts: Vec<P3> = s
        .cvs
        .chunks(4)
        .map(|c| [c[0] / c[3], c[1] / c[3], c[2] / c[3]])
        .collect();
    let o = pts[0];
    let sub = |a: P3| [a[0] - o[0], a[1] - o[1], a[2] - o[2]];
    let len = |a: P3| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let size = pts.iter().map(|p| len(sub(*p))).fold(0.0, f64::max);
    let x = pts
        .iter()
        .map(|p| sub(*p))
        .max_by(|a, b| len(*a).total_cmp(&len(*b)))?;
    let mut best = ([0.0; 3], 0.0);
    for p in &pts {
        let d = sub(*p);
        let c = [
            x[1] * d[2] - x[2] * d[1],
            x[2] * d[0] - x[0] * d[2],
            x[0] * d[1] - x[1] * d[0],
        ];
        if len(c) > best.1 {
            best = (c, len(c));
        }
    }
    if best.1 <= 1e-12 * size * size {
        return None;
    }
    let n = best.0.map(|v| v / best.1);
    let off = |p: &P3| {
        let d = sub(*p);
        (d[0] * n[0] + d[1] * n[1] + d[2] * n[2]).abs()
    };
    if pts.iter().any(|p| off(p) > 1e-10 * size.max(1.0)) {
        return None;
    }
    Some((o, x.map(|v| v / len(x)), n))
}

impl App {
    fn untrimmed_surface(&self, id: hd::Id, name: &str) -> Result<srf_extend::Surface, String> {
        let label = self.label_of(id);
        if self.scene.doc.locked.contains(&id.0) {
            return Err(format!("'{label}' is locked"));
        }
        match self.geometry_of(id) {
            Some(Geometry::Brep { mut faces, edges })
                if crate::authority::surface_object(&faces, &edges) =>
            {
                Ok(as_core(faces.remove(0).surface))
            }
            None => Err(format!("No object named '{label}'")),
            _ => Err(format!(
                "'{label}' is not one untrimmed surface; {name} of trimmed surfaces, \
                 polysurfaces and solids is not implemented yet"
            )),
        }
    }

    fn connect_say(&mut self, why: &str) -> Changed {
        self.curve_tool_say(format!("Connect: {why}"), false)
    }

    /// Connect: surface `id` chosen by name (its edge comes next as a point).
    pub(super) fn connect_object(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = ids else {
            return self.connect_say("select one surface at a time");
        };
        if let Err(e) = self.untrimmed_surface(*id, "Connect") {
            return self.connect_say(&e);
        }
        self.scene.selected.clear();
        self.crv_tool.as_mut().expect("running").connect.chosen = Some(*id);
        self.ask_curve_tool();
        super::exactcmds::quiet()
    }

    fn connect_edge(&mut self, id: hd::Id, away: impl Fn(P3, P3) -> f64) -> Changed {
        let s = match self.untrimmed_surface(id, "Connect") {
            Ok(s) => s,
            Err(e) => return self.connect_say(&e),
        };
        let corners = match connect_srf::planar_corners(&s) {
            Ok((c, _)) => c,
            Err(r) => return self.connect_say(connect_refusal(r)),
        };
        let edge = quad_edges(&corners)
            .into_iter()
            .min_by(|a, b| away(a.1[0], a.1[1]).total_cmp(&away(b.1[0], b.1[1])))
            .map(|e| e.0)
            .expect("four edges");
        let r = self.crv_tool.as_mut().expect("running");
        r.connect.chosen = None;
        if r.connect.picks.first().is_some_and(|p| p.0 == id) {
            return self.connect_say("pick an edge of the OTHER surface");
        }
        r.connect.picks.push((id, edge));
        if r.connect.picks.len() == 2 {
            let picks = r.connect.picks.clone();
            return self.connect_run(&picks);
        }
        self.ask_curve_tool();
        super::exactcmds::quiet()
    }

    pub(super) fn connect_click(&mut self, x: f64, y: f64) -> Changed {
        let chosen = self.crv_tool.as_ref().and_then(|r| r.connect.chosen);
        let picked = || {
            let k = self.pick_object(x, y)?;
            Some(hd::Id(self.scene.doc.objects[k as usize].id))
        };
        let (Some(id), Some(cam)) = (chosen.or_else(picked), self.view_camera(x, y).copied())
        else {
            return Changed::default();
        };
        self.connect_edge(id, |a, b| {
            match (crate::snap::project(&cam, a), crate::snap::project(&cam, b)) {
                (Some(pa), Some(pb)) => segment_distance([x, y], [pa.0, pa.1], [pb.0, pb.1]),
                _ => f64::INFINITY,
            }
        })
    }

    pub(super) fn connect_point(&mut self, q: P3) -> Changed {
        let Some(id) = self.crv_tool.as_ref().and_then(|r| r.connect.chosen) else {
            return super::exactcmds::quiet();
        };
        self.connect_edge(id, |a, b| segment_distance3(q, a, b))
    }

    fn connect_run(&mut self, picks: &[(hd::Id, (usize, usize))]) -> Changed {
        let [(a, ea), (b, eb)] = [picks[0], picks[1]];
        let made = (|| {
            let sa = self.untrimmed_surface(a, "Connect")?;
            let sb = self.untrimmed_surface(b, "Connect")?;
            connect_srf::connect(&sa, ea, &sb, eb).map_err(|r| connect_refusal(r).to_string())
        })();
        let (na, nb) = match made {
            Ok(m) => m,
            Err(e) => return self.curve_tool_end(format!("Connect: {e}; nothing changed"), false),
        };
        let names = [self.display_name(a), self.display_name(b)];
        let [Some(name_a), Some(name_b)] = names else {
            return self.curve_tool_end("Connect: the surfaces are gone".into(), false);
        };
        let (ga, gb) = (surface_geometry(na), surface_geometry(nb));
        let label =
            (self.history.authority.as_ref()).map_or(String::new(), |au| au.edit_label.clone());
        self.history.set_label("Connect");
        let done = self
            .history
            .modify_each(&mut self.scene.doc, &[name_a, name_b], |id, old| {
                *old = if *id == a.0 { ga.clone() } else { gb.clone() };
                Ok(())
            });
        self.history.set_label(&label);
        self.scene.rebuild();
        match done {
            Ok(_) => self.curve_tool_end(
                "Connect: the surfaces meet on their planes' line".into(),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("Connect: {e}; nothing changed"), false),
        }
    }

    pub(super) fn smash_option(&mut self, opt: &str) -> Changed {
        self.curve_tool_say(
            format!(
                "Smash: {opt} is not implemented yet (only Explode=No Labels=No KeepProperties=No)"
            ),
            false,
        )
    }

    /// Smash the surfaces `ids`: one Undo step adding a flat copy of each.
    pub(super) fn smash_run(&mut self, ids: &[hd::Id]) -> Changed {
        if ids.is_empty() {
            return self.curve_tool_end("Smash cancelled".into(), false);
        }
        let mut flat = Vec::new();
        let mut notes = Vec::new();
        for &id in ids {
            let label = self.label_of(id);
            let s = match self.untrimmed_surface(id, "Smash") {
                Ok(s) => s,
                Err(e) => {
                    notes.push(e);
                    continue;
                }
            };
            if let Some((o, x, n)) = plane_of(&s) {
                let to = flat_frame(o, x, n);
                let mut f = s.clone();
                for c in f.cvs.chunks_mut(4) {
                    let p = to([c[0] / c[3], c[1] / c[3], c[2] / c[3]]);
                    c[0] = p[0] * c[3];
                    c[1] = p[1] * c[3];
                    c[2] = 0.0;
                }
                flat.push((id, surface_geometry(f)));
                notes.push(format!("'{label}' is planar: laid flat exactly"));
                continue;
            }
            match smash::smash(&s) {
                Ok(f) => {
                    notes.push(format!(
                        "'{label}' flattened APPROXIMATELY: area changed by {}%, edge \
                         lengths by up to {}%",
                        shown(f.area_error() * 100.0),
                        shown(f.edge_error * 100.0)
                    ));
                    flat.push((id, surface_geometry(f.surface)));
                }
                Err(e) => notes.push(format!("'{label}' could not be flattened ({e:?})")),
            }
        }
        if flat.is_empty() {
            return self.curve_tool_end(
                format!("Smash: nothing changed: {}", notes.join("; ")),
                false,
            );
        }
        let label =
            (self.history.authority.as_ref()).map_or(String::new(), |au| au.edit_label.clone());
        self.history.set_label("Smash");
        let attrs = flat
            .iter()
            .map(|(id, _)| crate::authority::NewAttrs {
                layer: self.layer_id_of(*id),
                name: None,
                group: None,
            })
            .collect();
        self.history.set_new_attrs(attrs, Vec::new());
        let color = (self.scene.doc.objects.iter().find(|o| o.id == flat[0].0 .0))
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        let n = flat.len();
        let done = self.history.add_all(
            &mut self.scene.doc,
            flat.into_iter().map(|f| f.1).collect(),
            color,
        );
        self.history.set_label(&label);
        self.scene.rebuild();
        match done {
            Ok(_) => self.curve_tool_end(
                format!("Smash: created {n} flat surface(s): {}", notes.join("; ")),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("Smash: {e}; nothing changed"), false),
        }
    }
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

    fn patch(c: [P3; 4]) -> srf_extend::Surface {
        srf_extend::Surface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: c.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            rational: false,
        }
    }

    fn with(surfaces: Vec<srf_extend::Surface>) -> (App, Vec<String>) {
        let mut a = app();
        a.ensure_authority().unwrap();
        for s in surfaces {
            a.history
                .add(&mut a.scene.doc, surface_geometry(s))
                .unwrap();
        }
        a.scene.rebuild();
        a.scene.selected.clear();
        let ids = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        (a, ids)
    }

    fn corners(a: &App, k: usize) -> Vec<P3> {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } => faces[0]
                .surface
                .cvs
                .chunks(4)
                .map(|c| [c[0] / c[3], c[1] / c[3], c[2] / c[3]])
                .collect(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    /// The viewport shows what the document holds: each object's display equals the one
    /// drawn afresh from the document (a stale `planar` flag on an untrimmed face drew a
    /// Connect result differently until the next full redraw).
    fn shows_the_document(a: &App) {
        let d = &a.history.authority.as_ref().unwrap().doc;
        let fresh = crate::authority::display_cache(d).unwrap();
        for o in &a.scene.doc.objects {
            let want = fresh
                .objects
                .iter()
                .find(|f| f.id == o.id)
                .expect("in the document");
            assert_eq!(&o.geometry, &want.geometry, "{} differs", o.id_string());
        }
    }

    #[test]
    fn connect_and_smash_results_display_as_the_document_holds_them() {
        needs_opennurbs();
        let floor = patch([[0., 0., 0.], [0., 3., 0.], [4., 0., 0.], [4., 3., 0.]]);
        let wall = patch([[6., 0., 1.], [6., 3., 1.], [6., 0., 5.], [6., 3., 5.]]);
        let (mut a, ids) = with(vec![floor, wall]);
        typed(
            &mut a,
            &format!("Connect\n{}\n4.1,1,0\n{}\n6,1,1.2\n", ids[0], ids[1]),
        );
        assert_eq!(last(&a), "Connect: the surfaces meet on their planes' line");
        shows_the_document(&a);
        typed(&mut a, &format!("Smash\n{}\n", ids[1]));
        assert!(last(&a).starts_with("Smash: created 1"), "{}", last(&a));
        shows_the_document(&a);
    }

    #[test]
    fn connect_meets_a_floor_and_a_wall_on_their_line_in_one_undo() {
        needs_opennurbs();
        let floor = patch([[0., 0., 0.], [0., 3., 0.], [4., 0., 0.], [4., 3., 0.]]);
        let wall = patch([[6., 0., 1.], [6., 3., 1.], [6., 0., 5.], [6., 3., 5.]]);
        let (mut a, ids) = with(vec![floor, wall]);
        let n = steps(&a);
        let before = (corners(&a, 0), corners(&a, 1));
        typed(&mut a, "Connect\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select first surface near the edge to connect:"
        );
        typed(&mut a, &format!("{}\n4.1,1,0\n", ids[0]));
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select second surface near the edge to connect:"
        );
        typed(&mut a, &format!("{}\n6,1,1.2\n", ids[1]));
        assert!(a.crv_tool.is_none(), "{}", last(&a));
        assert_eq!(last(&a), "Connect: the surfaces meet on their planes' line");
        assert_eq!(steps(&a), n + 1, "one Undo step for both");
        assert_eq!(
            corners(&a, 0),
            vec![[0., 0., 0.], [0., 3., 0.], [6., 0., 0.], [6., 3., 0.]]
        );
        assert_eq!(
            corners(&a, 1),
            vec![[6., 0., 0.], [6., 3., 0.], [6., 0., 5.], [6., 3., 5.]]
        );
        typed(&mut a, "Undo\n");
        assert_eq!((corners(&a, 0), corners(&a, 1)), before);
    }

    #[test]
    fn connect_refuses_coplanar_and_curved_surfaces_by_name() {
        needs_opennurbs();
        let floor = patch([[0., 0., 0.], [0., 3., 0.], [4., 0., 0.], [4., 3., 0.]]);
        let beside = patch([[5., 0., 0.], [5., 3., 0.], [9., 0., 0.], [9., 3., 0.]]);
        let (mut a, ids) = with(vec![floor, beside]);
        let n = steps(&a);
        typed(
            &mut a,
            &format!("Connect\n{}\n4,1,0\n{}\n5,1,0\n", ids[0], ids[1]),
        );
        assert!(
            last(&a).starts_with("Connect: the surfaces lie in one plane"),
            "{}",
            last(&a)
        );
        assert_eq!(steps(&a), n, "nothing recorded");
        let mut bent = patch([[0., 0., 0.], [0., 3., 0.], [4., 0., 0.], [4., 3., 0.]]);
        bent.cvs[14] = 1.0;
        let (mut a, ids) = with(vec![bent]);
        typed(&mut a, &format!("Connect\n{}\n4,1,0\n", ids[0]));
        assert!(
            last(&a).contains("curved or trimmed surfaces are not implemented yet"),
            "{}",
            last(&a)
        );
    }

    #[test]
    fn smash_lays_a_tilted_plane_flat_exactly_and_keeps_the_input() {
        needs_opennurbs();
        // A 4 x 3 rectangle standing in the plane x = 2.
        let wall = patch([[2., 0., 0.], [2., 0., 3.], [2., 4., 0.], [2., 4., 3.]]);
        let (mut a, ids) = with(vec![wall]);
        let n = steps(&a);
        typed(&mut a, &format!("Smash\n{}\n", ids[0]));
        assert!(
            last(&a).starts_with("Smash: created 1 flat surface(s): "),
            "{}",
            last(&a)
        );
        assert!(last(&a).contains("laid flat exactly"), "{}", last(&a));
        assert_eq!(steps(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 2, "the input stays");
        let c = corners(&a, 1);
        assert!(c.iter().all(|p| p[2] == 0.0), "{c:?}");
        let d = |p: P3, q: P3| (p[0] - q[0]).hypot(p[1] - q[1]);
        assert!((d(c[0], c[2]) - 4.0).abs() < 1e-12 && (d(c[0], c[1]) - 3.0).abs() < 1e-12);
        assert!(
            (d(c[0], c[3]) - 5.0).abs() < 1e-12,
            "still a rectangle: {c:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn smash_reports_a_curved_surface_as_approximate_and_refuses_options() {
        needs_opennurbs();
        // A bent strip: degree 2 in U through (0,0,0) (2,0,2) (4,0,0), straight in V.
        let mut cvs = Vec::new();
        for (x, z) in [(0., 0.), (2., 2.), (4., 0.)] {
            for y in [0., 3.] {
                cvs.extend([x, y, z, 1.0]);
            }
        }
        let strip = srf_extend::Surface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
            cvs,
            rational: false,
        };
        let (mut a, ids) = with(vec![strip]);
        typed(&mut a, "Smash\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select surfaces to smash. Press Enter when done ( Explode=No  Labels=No  KeepProperties=No ):"
        );
        typed(&mut a, "Labels=Yes\n");
        assert!(
            last(&a).contains("Labels is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("{}\n", ids[0]));
        assert!(
            last(&a).contains("flattened APPROXIMATELY: area changed by "),
            "{}",
            last(&a)
        );
        let c = corners(&a, 1);
        assert!(c.iter().all(|p| p[2] == 0.0));
    }
}
