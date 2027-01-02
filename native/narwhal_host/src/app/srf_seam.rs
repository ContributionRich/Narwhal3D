//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SrfSeam` (#1372): the seam of a closed surface moved to a picked location.
//!
//! The object is a single untrimmed surface. Its exact NURBS form is reparameterised by
//! `narwhal_pure_core::srf_seam` (knot insertion and control point rotation) so that the
//! seam passes through the surface point nearest the pick, and the object is replaced
//! in one Undo step.
//!
//! Reference help: the options U, V and Both choose which seam moves. Both is the
//! default; a direction the surface is not closed in is refused by name.
//!
//! OURS:
//! - Both (the default) on a surface closed in U and in V (a torus) moves both seams;
//!   on a surface closed in one direction it moves that seam.
//! - A surface of revolution or other analytic surface is stored as its exact NURBS form
//!   afterwards.
//! - Trimmed surfaces, polysurfaces and OCCT solids are refused by name.

use super::quiet;
use crate::app::{App, Changed};
use crate::document::{Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::{closest_on_nurbs_surface, ClosestSurface};
use narwhal_pure_core::srf_seam::{move_seam, Surface};

/// Chords of the preview isocurve.
const PREVIEW_CHORDS: usize = 96;

/// The chosen surface.
pub(super) struct Session {
    id: hd::Id,
    name: String,
    surface: NurbsSurface,
    /// Closed in U, V.
    closed: [bool; 2],
    /// The directions whose seam moves (options U / V / Both); always a subset of
    /// `closed`.
    moving: [bool; 2],
}

fn exact(s: &NurbsSurface) -> Surface {
    Surface {
        order: s.order,
        count: s.count,
        rational: s.rational,
        knots: s.knots.clone(),
        cvs: s.cvs.clone(),
    }
}

fn nearest(s: &NurbsSurface, q: P3, tol: f64) -> Option<ClosestSurface> {
    closest_on_nurbs_surface(
        s.order,
        s.count,
        s.knots.clone(),
        &s.cvs,
        s.rational,
        q,
        tol,
    )
    .ok()
}

impl Session {
    /// The prompt options (reference help: U, V, Both).
    pub(super) fn options(&self) -> Vec<String> {
        vec!["U".into(), "V".into(), "Both".into()]
    }

    /// The isocurves where the seams would go for the cursor at `q` (display only).
    pub(super) fn preview(&self, q: P3) -> Vec<Vec<P3>> {
        let Some(hit) = nearest(&self.surface, q, 1e-6) else {
            return Vec::new();
        };
        let surface = exact(&self.surface);
        let at = [hit.u, hit.v];
        (0..2)
            .filter(|d| self.moving[*d])
            .map(|d| {
                let (a, b) = surface.domain(1 - d);
                (0..=PREVIEW_CHORDS)
                    .filter_map(|i| {
                        let t = a + (b - a) * i as f64 / PREVIEW_CHORDS as f64;
                        let (u, v) = if d == 0 { (at[0], t) } else { (t, at[1]) };
                        crate::app::dir::surface_frame(&self.surface, u, v).map(|f| f.0)
                    })
                    .collect()
            })
            .collect()
    }
}

impl App {
    /// The chosen object as a closed surface, or why it is refused.
    fn srf_seam_session(&self, id: hd::Id) -> Result<Session, String> {
        let name = self.label_of(id);
        let refuse = |why: &str| format!("SrfSeam: {name}: {why}; nothing changed");
        let surface = match self.geometry_of(id) {
            Some(Geometry::Brep { faces, .. }) if faces.len() == 1 => faces[0].surface.clone(),
            Some(Geometry::Brep { .. }) => {
                return Err(refuse(
                    "is a polysurface; SrfSeam on it is not implemented yet",
                ))
            }
            Some(Geometry::Solid(_)) => {
                return Err(refuse(
                    "is an OCCT solid; SrfSeam on it is not implemented yet",
                ))
            }
            _ => return Err(refuse("is not a surface")),
        };
        let a = self.history.authority.as_ref().ok_or("no document")?;
        if a.doc.object(id).is_some_and(|o| o.master.is_some()) {
            return Err(refuse(
                "has an analytic master; SrfSeam on it is not implemented yet",
            ));
        }
        if let Err(e) = a.doc.surface_snapshot(id) {
            return Err(refuse(match e.message().trim() {
                "requires_single_untrimmed_surface" => {
                    "is not a single untrimmed surface; SrfSeam on it is not implemented yet"
                }
                "surface_display_transposed" => {
                    "is held transposed from its surface; SrfSeam on it is not implemented yet"
                }
                _ => "has no valid exact surface",
            }));
        }
        let exact = exact(&surface);
        let closed = [exact.closed(0), exact.closed(1)];
        if closed == [false; 2] {
            return Err(refuse("is not a closed surface"));
        }
        Ok(Session {
            id,
            name,
            surface,
            closed,
            moving: closed,
        })
    }

    /// Option U, V or Both at the seam location step.
    pub(super) fn srf_seam_option(&mut self, opt: &str) -> Changed {
        let s = self
            .crv_tool
            .as_mut()
            .and_then(|r| r.srf.as_mut())
            .expect("surface chosen");
        let want = match opt.to_ascii_lowercase().as_str() {
            "u" => [true, false],
            "v" => [false, true],
            "both" => s.closed,
            _ => {
                let msg = format!("SrfSeam: unknown option {opt}");
                return self.curve_tool_say(msg, false);
            }
        };
        if let Some(d) = (0..2).find(|d| want[*d] && !s.closed[*d]) {
            let msg = format!(
                "SrfSeam: {}: is not closed in {}; the seam direction is unchanged",
                s.name,
                ["U", "V"][d]
            );
            return self.curve_tool_say(msg, false);
        }
        s.moving = want;
        self.ask_curve_tool();
        quiet()
    }

    /// The surface is chosen: asks for the new seam location.
    pub(super) fn srf_seam_begin(&mut self, id: hd::Id) -> Changed {
        match self.srf_seam_session(id) {
            Ok(s) => {
                self.crv_tool.as_mut().expect("running").srf = Some(Box::new(s));
                self.scene.selected.clear();
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_end(e, false),
        }
    }

    /// The seam location is picked: the surface is replaced in one Undo step. A location
    /// that is refused is reported and asked again.
    pub(super) fn srf_seam_at(&mut self, q: P3) -> Changed {
        let s = self
            .crv_tool
            .as_mut()
            .and_then(|r| r.srf.take())
            .expect("surface chosen");
        match self.srf_seam_apply(&s, q) {
            Ok(true) => self.curve_tool_end(format!("SrfSeam: {}: seam moved", s.name), true),
            Ok(false) => self.curve_tool_end(
                format!(
                    "SrfSeam: {}: the seam is already there; nothing changed",
                    s.name
                ),
                false,
            ),
            Err(e) => {
                let msg = format!("SrfSeam: {}: {e}; nothing changed", s.name);
                self.crv_tool.as_mut().expect("running").srf = Some(s);
                self.curve_tool_say(msg, false)
            }
        }
    }

    fn srf_seam_apply(&mut self, s: &Session, q: P3) -> Result<bool, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let hit = nearest(&s.surface, q, a.doc.units().1)
            .ok_or("no surface point was found for that location")?;
        if hit.ambiguous {
            return Err("that location has no single nearest point on the surface".into());
        }
        let mut surface = exact(&s.surface);
        let mut moved = false;
        for (dir, t) in [hit.u, hit.v].into_iter().enumerate() {
            if !s.moving[dir] {
                continue;
            }
            if let Some(next) =
                move_seam(&surface, dir, t).map_err(|_| "the seam could not be moved")?
            {
                surface = next;
                moved = true;
            }
        }
        if !moved {
            return Ok(false);
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let object = a
            .doc
            .object_with_surface(
                s.id,
                &hd::display::NurbsSurface {
                    order: surface.order,
                    count: surface.count,
                    knots: surface.knots,
                    cvs: surface.cvs,
                    rational: surface.rational,
                },
            )
            .map_err(|e| e.message().trim().to_string())?;
        a.step("SrfSeam", |t| t.replace_object(object))?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::{Geometry, NurbsSurface};
    use crate::tess::P3;
    use narwhal_host_document as hd;

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
            || a.prompts_seen.iter().any(|l| l.starts_with(line))
    }

    fn text(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// The nine control points of an exact rational circle of radius `r` (homogeneous
    /// `[x w, y w, w]`) and its knots.
    fn circle(r: f64) -> (Vec<[f64; 3]>, Vec<f64>) {
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            [1.0, 0.0, 1.0],
            [1.0, 1.0, h],
            [0.0, 1.0, 1.0],
            [-1.0, 1.0, h],
            [-1.0, 0.0, 1.0],
            [-1.0, -1.0, h],
            [0.0, -1.0, 1.0],
            [1.0, -1.0, h],
            [1.0, 0.0, 1.0],
        ];
        (
            pts.iter()
                .map(|p| [r * p[0] * p[2], r * p[1] * p[2], p[2]])
                .collect(),
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        )
    }

    /// A surface archive added to the document, as a bare surface or a one-face brep.
    fn add(a: &mut App, surface: &[u8], brep: bool) -> [u8; 16] {
        let bytes = if brep {
            hd::build::brep_from_surface(surface).unwrap()
        } else {
            surface.into()
        };
        a.ensure_authority().unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let layer = auth.doc.layers()[0].id;
        let object = auth.doc.new_object(bytes, layer).unwrap();
        let id = object.id;
        auth.step("Test", |t| t.add_object(object)).unwrap();
        a.refresh_display().unwrap();
        id.0
    }

    /// The radius 3, height 5 cylinder about +Z.
    fn cylinder(a: &mut App, brep: bool) -> [u8; 16] {
        let (ring, ku) = circle(3.0);
        let cv: Vec<f64> = ring
            .iter()
            .flat_map(|p| {
                [0.0, 5.0]
                    .into_iter()
                    .flat_map(|z| [p[0], p[1], z * p[2], p[2]])
            })
            .collect();
        let s = hd::build::nurbs_surface(true, [3, 2], [9, 2], &cv, &ku, &[0.0, 5.0]).unwrap();
        add(a, &s, brep)
    }

    /// The torus with tube radius 1 about a circle of radius 4.
    fn torus(a: &mut App) -> [u8; 16] {
        let (tube, k) = circle(1.0);
        let (ring, _) = circle(1.0);
        let mut cv = Vec::new();
        for r in &ring {
            for t in &tube {
                // Homogeneous product: the tube point (radial 4 + t.x, height t.y)
                // carried round the ring.
                let radial = 4.0 * t[2] + t[0];
                cv.extend([radial * r[0], radial * r[1], t[1] * r[2], r[2] * t[2]]);
            }
        }
        let s = hd::build::nurbs_surface(true, [3, 3], [9, 9], &cv, &k, &k).unwrap();
        add(a, &s, true)
    }

    fn surface(a: &App, id: [u8; 16]) -> NurbsSurface {
        match &a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id)
            .unwrap()
            .geometry
        {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    fn at(s: &NurbsSurface, u: f64, v: f64) -> P3 {
        crate::app::dir::surface_frame(s, u, v).unwrap().0
    }

    fn start(s: &NurbsSurface, dir: usize) -> f64 {
        s.knots[dir][s.order[dir] - 2]
    }

    fn dist(a: P3, b: P3) -> f64 {
        (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
    }

    fn name(a: &App, id: [u8; 16]) -> String {
        a.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id)
            .unwrap()
            .id_string()
    }

    fn pick_at(p: P3) -> String {
        format!("{},{},{}", p[0], p[1], p[2])
    }

    /// The area of the surface itself: 8-point Gauss quadrature of `|du x dv|` on every
    /// knot span (exact geometry, no facets).
    fn area(a: &App, id: [u8; 16]) -> f64 {
        const G: [(f64, f64); 4] = [
            (0.183_434_642_495_649_8, 0.362_683_783_378_362),
            (0.525_532_409_916_329, 0.313_706_645_877_887_3),
            (0.796_666_477_413_626_7, 0.222_381_034_453_374_5),
            (0.960_289_856_497_536_3, 0.101_228_536_290_376_26),
        ];
        let s = surface(a, id);
        // (node, weight) over every span of one direction.
        let nodes = |d: usize| -> Vec<(f64, f64)> {
            s.knots[d][s.order[d] - 2..s.count[d]]
                .windows(2)
                .filter(|w| w[1] > w[0])
                .flat_map(|w| {
                    let (mid, half) = (0.5 * (w[0] + w[1]), 0.5 * (w[1] - w[0]));
                    G.iter().flat_map(move |(x, g)| {
                        [(mid - half * x, half * g), (mid + half * x, half * g)]
                    })
                })
                .collect()
        };
        let mut total = 0.0;
        for (u, wu) in nodes(0) {
            for (v, wv) in nodes(1) {
                let n = crate::app::dir::surface_frame(&s, u, v).unwrap().1;
                total += wu * wv * dist(n, [0.0; 3]);
            }
        }
        total
    }

    fn class(a: &App, id: [u8; 16]) -> String {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.object(hd::Id(id)).unwrap().geometry.class.clone()
    }

    #[test]
    fn a_cylinder_keeps_its_shape_and_its_seam_passes_through_the_pick() {
        needs_opennurbs();
        for brep in [true, false] {
            let mut a = app();
            let id = cylinder(&mut a, brep);
            let (before, was_area, was_class) = (surface(&a, id), area(&a, id), class(&a, id));
            let pick = [3.0 * 2.0f64.cos(), 3.0 * 2.0f64.sin(), 2.0];
            assert!(dist(at(&before, start(&before, 0), 2.0), pick) > 1.0);

            typed(&mut a, "SrfSeam\n");
            assert!(said(&a, "Select surface to adjust seam:"), "{}", text(&a));
            let n = name(&a, id);
            typed(&mut a, &format!("{}\n", n));
            assert!(said(&a, "New seam location"), "{}", text(&a));
            assert_eq!(a.curve_tool_wires(Some(pick)).len(), 1, "isocurve preview");
            typed(&mut a, &format!("{}\n", pick_at(pick)));
            assert!(a.crv_tool.is_none(), "{}", text(&a));
            assert!(text(&a).contains("seam moved"), "{}", text(&a));

            let after = surface(&a, id);
            let u0 = start(&after, 0);
            assert!(dist(at(&after, u0, 2.0), pick) < 1e-9, "seam position");
            assert!((area(&a, id) - was_area).abs() < 1e-6 * was_area);
            assert!((was_area - 30.0 * std::f64::consts::PI).abs() < 1e-3);
            // Still an exact rational cylinder of radius 3 and height 5.
            assert_eq!((after.order, after.rational), ([3, 2], true), "face type");
            assert_eq!(class(&a, id), was_class);
            let (a0, a1) = (after.knots[0][1], after.knots[0][after.count[0] - 1]);
            for i in 0..=64 {
                for z in [0.0, 1.25, 5.0] {
                    let p = at(&after, a0 + (a1 - a0) * i as f64 / 64.0, z);
                    assert!((p[0].hypot(p[1]) - 3.0).abs() < 1e-12, "{p:?}");
                    assert!((p[2] - z).abs() < 1e-12, "{p:?}");
                }
            }

            // One Undo restores the original seam, Redo moves it again.
            typed(&mut a, "Undo\n");
            assert_eq!(surface(&a, id), before);
            assert_eq!(a.scene.doc.objects.len(), 1);
            typed(&mut a, "Redo\n");
            assert_eq!(surface(&a, id), after);

            // The moved seam is what is saved and opened again.
            let path = std::env::temp_dir()
                .join(format!("narwhal-srfseam-{}-{brep}.3dm", std::process::id()));
            a.history
                .authority
                .as_mut()
                .unwrap()
                .doc
                .save_3dm(&path)
                .unwrap();
            let reopened = hd::Document::open_3dm(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let saved = match reopened.display(hd::Id(id)).unwrap() {
                hd::display::DisplayGeometry::Surface(s) => s,
                hd::display::DisplayGeometry::Brep { faces, .. } => faces[0].surface.clone(),
                g => panic!("{g:?}"),
            };
            assert_eq!(saved.cvs, after.cvs);
            assert_eq!(saved.knots, after.knots);
        }
    }

    #[test]
    fn both_seams_of_a_torus_pass_through_the_pick() {
        needs_opennurbs();
        let mut a = app();
        let id = torus(&mut a);
        let before = surface(&a, id);
        let was = area(&a, id);
        // Ring angle 1, tube angle 2.
        let r = 4.0 + 2.0f64.cos();
        let pick = [r * 1.0f64.cos(), r * 1.0f64.sin(), 2.0f64.sin()];
        // Preselected: the object step is skipped.
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "SrfSeam\n");
        assert!(said(&a, "New seam location"), "{}", text(&a));
        assert_eq!(a.curve_tool_wires(Some(pick)).len(), 2);
        typed(&mut a, &format!("{}\n", pick_at(pick)));
        assert!(text(&a).contains("seam moved"), "{}", text(&a));
        let after = surface(&a, id);
        assert!(dist(at(&after, start(&after, 0), start(&after, 1)), pick) < 1e-7);
        assert!((area(&a, id) - was).abs() < 1e-6 * was);
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, id), before);
    }

    /// Options U and V move only that seam of a torus; a direction the surface is not
    /// closed in is refused by name and the step is asked again.
    #[test]
    fn options_u_and_v_move_only_that_seam() {
        needs_opennurbs();
        let r = 4.0 + 2.0f64.cos();
        let pick = [r * 1.0f64.cos(), r * 1.0f64.sin(), 2.0f64.sin()];
        for (opt, dir) in [("U", 0usize), ("V", 1usize)] {
            let mut a = app();
            let id = torus(&mut a);
            let before = surface(&a, id);
            let n = name(&a, id);
            typed(&mut a, &format!("SrfSeam\n{n}\n"));
            assert!(said(&a, "New seam location"), "{}", text(&a));
            typed(&mut a, &format!("{opt}\n"));
            assert_eq!(a.curve_tool_wires(Some(pick)).len(), 1, "one isocurve");
            typed(&mut a, &format!("{}\n", pick_at(pick)));
            assert!(text(&a).contains("seam moved"), "{}", text(&a));
            let after = surface(&a, id);
            // The other direction keeps its knots: its seam did not move.
            let other = 1 - dir;
            assert_eq!(after.knots[other], before.knots[other], "{opt}");
            assert_ne!(after.knots[dir], before.knots[dir], "{opt}");
            // The moved seam passes through the pick; the other parameter is unchanged.
            let hit = super::nearest(&before, pick, 1e-9).unwrap();
            let (u, v) = if dir == 0 {
                (start(&after, 0), hit.v)
            } else {
                (hit.u, start(&after, 1))
            };
            assert!(dist(at(&after, u, v), pick) < 1e-7, "{opt}");
        }

        // A cylinder is closed in U only: V is refused and the location asked again.
        let mut a = app();
        let id = cylinder(&mut a, true);
        let n = name(&a, id);
        typed(&mut a, &format!("SrfSeam\n{n}\nV\n"));
        assert!(text(&a).contains("is not closed in V"), "{}", text(&a));
        assert!(a.crv_tool.is_some());
        typed(&mut a, "Both\n0,3,1\n");
        assert!(text(&a).contains("seam moved"), "{}", text(&a));
    }

    #[test]
    fn a_reversed_face_stays_reversed() {
        needs_opennurbs();
        let mut a = app();
        let id = cylinder(&mut a, true);
        let auth = a.history.authority.as_mut().unwrap();
        let mut object = auth.doc.object(hd::Id(id)).unwrap().clone();
        object.geometry.payload =
            hd::Payload::Archive(auth.doc.flipped_brep_archive(hd::Id(id)).unwrap());
        auth.step("Flip", |t| t.replace_object(object)).unwrap();
        a.refresh_display().unwrap();
        let reversed = |a: &App| match a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .display(hd::Id(id))
            .unwrap()
        {
            hd::display::DisplayGeometry::Brep { faces, .. } => faces[0].reversed,
            g => panic!("{g:?}"),
        };
        assert!(reversed(&a));
        let n = name(&a, id);
        typed(&mut a, &format!("SrfSeam\n{}\n0,3,1\n", n));
        assert!(text(&a).contains("seam moved"), "{}", text(&a));
        assert!(reversed(&a));
    }

    /// Refusals name the object, end the command and leave the document and its Undo
    /// history as they were.
    #[test]
    fn open_surfaces_curves_and_polysurfaces_are_refused() {
        needs_opennurbs();
        let mut a = app();
        let plane = hd::build::nurbs_surface(
            false,
            [2, 2],
            [2, 2],
            &[0., 0., 0., 0., 5., 0., 5., 0., 0., 5., 5., 0.],
            &[0.0, 5.0],
            &[0.0, 5.0],
        )
        .unwrap();
        let plane = add(&mut a, &plane, true);
        typed(&mut a, "Circle\n20,0,0\n2\n");
        typed(&mut a, "Box\n30,0,0\n32,2,0\n2\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{}", text(&a));
        let ids: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        let shown = a.scene.doc.objects.clone();
        let undo = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .undo_name()
            .map(str::to_string);
        let why = [
            (plane, "is not a closed surface"),
            (ids[1], "is not a surface"),
            // The exact build makes the Box an OCCT solid; both are refused by name.
            (
                ids[2],
                if cfg!(feature = "exact") {
                    "is an OCCT solid"
                } else {
                    "is a polysurface"
                },
            ),
        ];
        for (id, why) in why {
            let n = name(&a, id);
            typed(&mut a, &format!("SrfSeam\n{}\n", n));
            let expected = format!("SrfSeam: {}: {why}", a.label_of(hd::Id(id)));
            assert!(said(&a, &expected), "{expected}: {}", text(&a));
            assert!(a.crv_tool.is_none());
        }
        assert_eq!(a.scene.doc.objects, shown);
        let now = a.history.authority.as_ref().unwrap().doc.undo_name();
        assert_eq!(now, undo.as_deref());
    }

    /// A pick on the present seam changes nothing, and a pick with no single nearest point
    /// (on the axis) is asked again.
    #[test]
    fn a_pick_on_the_seam_or_on_the_axis_changes_nothing() {
        needs_opennurbs();
        let mut a = app();
        let id = cylinder(&mut a, true);
        let before = surface(&a, id);
        let n = name(&a, id);
        typed(&mut a, &format!("SrfSeam\n{}\n0,0,2\n", n));
        assert!(text(&a).contains("no single nearest point"), "{}", text(&a));
        assert!(a.crv_tool.is_some(), "asked again");
        typed(&mut a, "3,0,2\n");
        assert!(a.crv_tool.is_none());
        assert!(
            text(&a).contains("the seam is already there"),
            "{}",
            text(&a)
        );
        assert_eq!(surface(&a, id), before);
    }
}
