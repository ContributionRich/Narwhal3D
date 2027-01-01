// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCurveToSurface (#1887): curves adjusted so that they lie on a surface within a
//! tolerance. `step_cmds` picks the curves, then the surface; the mathematics is
//! `narwhal_pure_core::fit_to_surface`. The curves themselves change, with their names, layers
//! and degrees kept, in ONE Undo step, and stay selected.
//!
//! Deformation=Free pulls each curve to the nearest points of the surface and adds control
//! points where its own are too few; Deformation=Rigid moves and turns it as a whole. The
//! message gives the largest distance measured to the surface and how far the curves moved.
//!
//! Nothing changes unless every curve meets the tolerance; those that do not are named with
//! the distance that was reached. OURS: Free comes first; the Tolerance of the document
//! counts until one is typed; a curve that reaches past the border of the surface is refused,
//! not pulled onto the border. Of a trimmed surface only the part inside its borders counts.
//! Polysurfaces and solids are not implemented yet and say so.
use super::apply_crv::curve_net;
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::fit_to_surface::{free, rigid, Fitted, Refusal, Surface};
use narwhal_pure_core::mapped_fit::Net;
use std::collections::BTreeMap;

pub(super) const CMD: &str = "FitCurveToSurface";

/// The options between runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sticky {
    /// None: the tolerance of the document.
    tolerance: Option<f64>,
    rigid: bool,
}

pub(super) fn prompt(objects: bool, s: &Sticky, document: f64) -> String {
    format!(
        "{} ( Tolerance={}  Deformation={} ){}",
        match objects {
            true => "Select curves to fit to a surface",
            false => "Select the surface to fit them to",
        },
        py_format_g(s.tolerance.unwrap_or(document)),
        if s.rigid { "Rigid" } else { "Free" },
        if objects {
            ". Press Enter when done"
        } else {
            ""
        },
    )
}

/// `Tolerance=<number>`, `Deformation=Rigid|Free` or `Deformation` alone (it changes):
/// whether `word` was one.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    if key.eq_ignore_ascii_case("Tolerance") {
        let t = value.and_then(|v| v.parse::<f64>().ok());
        let t = t.filter(|t| t.is_finite() && *t > 0.0);
        s.tolerance = Some(t.ok_or(format!("{CMD}: Tolerance must be a positive number"))?);
    } else if key.eq_ignore_ascii_case("Deformation") {
        s.rigid = match value {
            None => !s.rigid,
            Some(v) if v.eq_ignore_ascii_case("Rigid") => true,
            Some(v) if v.eq_ignore_ascii_case("Free") => false,
            Some(_) => return Err(format!("{CMD}: Deformation is Rigid or Free")),
        };
    } else {
        return Ok(false);
    }
    Ok(true)
}

fn why(e: Refusal, tolerance: f64, rigid: bool) -> String {
    match e {
        Refusal::Invalid => "has invalid data".into(),
        Refusal::Beyond(by) => {
            format!("reaches {} past the border of the surface", py_format_g(by))
        }
        Refusal::Unmet(off) => format!(
            "cannot meet Tolerance={} {}: the closest it came is {}",
            py_format_g(tolerance),
            if rigid {
                "without bending"
            } else {
                "everywhere"
            },
            py_format_g(off)
        ),
        Refusal::TooFine => "would need too many control points".into(),
    }
}

fn curves(n: usize) -> String {
    format!("{n} curve{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// The surface was picked: the run, or why it cannot be this one.
    pub(super) fn fit_crv_to_srf(&mut self, picked: &[String], surface: &str) -> Changed {
        let target = self.fit_crv_target(surface);
        let target = match target {
            Ok(t) => t,
            Err(e) => return self.step_say(format!("{CMD}: {e}")),
        };
        match self.fit_crv_to_srf_run(picked, &target) {
            Ok((msg, changed)) => {
                let doc = &self.scene.doc;
                let kept = doc
                    .objects
                    .iter()
                    .filter(|o| picked.contains(&o.id_string()));
                self.scene.keep_after_rebuild = kept.map(|o| o.id).collect();
                self.shapec_end(format!("{CMD}: {msg}"), changed)
            }
            Err(e) => self.shapec_end(format!("{CMD}: {e}; nothing changed"), false),
        }
    }

    /// The one face of the surface, as the document has it, with its trims.
    fn fit_crv_target(&self, surface: &str) -> Result<Surface, String> {
        let mut objects = self.scene.doc.objects.iter();
        let o = objects
            .find(|o| o.id_string() == surface)
            .ok_or("the surface is no longer in the document")?;
        let id = hd::Id(o.id);
        let label = self.label_of(id);
        let no = || format!("'{label}' is not a surface");
        if !matches!(o.geometry, Geometry::Brep { .. } | Geometry::Solid(_)) {
            return Err(no());
        }
        let d = &self.history.authority.as_ref().ok_or("no document")?.doc;
        if d.object(id)
            .is_some_and(|o| o.geometry.user_string(hd::DOCUMENT_FORM_KEY) == Some("triangulated"))
        {
            return Err(format!(
                "'{label}' has no exact form in this build; its triangles are not used"
            ));
        }
        let shown = d.display(id).map_err(|e| e.message().to_string())?;
        let Some(Geometry::Brep { faces, .. }) = crate::authority::from_display(shown) else {
            return Err(no());
        };
        let [face] = &faces[..] else {
            return Err(format!(
                "'{label}' has {} faces; polysurfaces and solids are not implemented yet",
                faces.len()
            ));
        };
        let s = &face.surface;
        let net = Net {
            order: s.order,
            count: s.count,
            knots: s.knots.clone(),
            cvs: s.cvs.clone(),
        };
        let loops = face.uv_loops.iter();
        let loops: Vec<Vec<Net>> = loops.map(|l| l.iter().map(curve_net).collect()).collect();
        Surface::new(&net)
            .and_then(|s| s.trimmed(&loops))
            .ok_or_else(|| format!("'{label}' has invalid data"))
    }

    /// The message, and whether anything changed.
    fn fit_crv_to_srf_run(
        &mut self,
        picked: &[String],
        surface: &Surface,
    ) -> Result<(String, bool), String> {
        let s = self.shapec_sticky.step.to_surface;
        let tolerance = s.tolerance.unwrap_or_else(|| self.model_tolerance());
        let (mut made, mut names) = (BTreeMap::<[u8; 16], Fitted>::new(), Vec::new());
        let (mut already, mut other, mut refused) = (0, Vec::new(), Vec::new());
        for o in &self.scene.doc.objects {
            if !picked.contains(&o.id_string()) {
                continue;
            }
            let label = self.label_of(hd::Id(o.id));
            let Geometry::Curve(c) = &o.geometry else {
                other.push(format!("'{label}' is not a curve"));
                continue;
            };
            let fit = if s.rigid { rigid } else { free };
            match fit(&curve_net(c), surface, tolerance) {
                Ok(f) if f.already => already += 1,
                Ok(f) => {
                    names.push(o.id_string());
                    made.insert(o.id, f);
                }
                Err(e) => refused.push(format!("'{label}' {}", why(e, tolerance, s.rigid))),
            }
        }
        if !refused.is_empty() {
            return Err(refused.join("; "));
        }
        if made.is_empty() && already == 0 {
            return Err(match other.is_empty() {
                true => "nothing was selected".into(),
                false => other.join("; "),
            });
        }
        let most = |f: fn(&Fitted) -> f64| py_format_g(made.values().map(f).fold(0.0, f64::max));
        let mut parts = Vec::new();
        if !made.is_empty() {
            parts.push(format!(
                "{} fitted to the surface (largest deviation {}, moved by up to {})",
                curves(made.len()),
                most(|f| f.deviation),
                most(|f| f.moved)
            ));
        }
        if already > 0 {
            parts.push(format!(
                "{} already on the surface within {}, unchanged",
                curves(already),
                py_format_g(tolerance)
            ));
        }
        if !other.is_empty() {
            parts.push(format!("left out: {}", other.join("; ")));
        }
        if !made.is_empty() {
            self.history
                .modify_each(&mut self.scene.doc, &names, |id, g| {
                    if let (Geometry::Curve(c), Some(f)) = (g, made.get(id)) {
                        c.knots = f.net.knots[0].clone();
                        c.cvs = f.net.cvs.clone();
                    }
                    Ok(())
                })?;
        }
        Ok((parts.join("; "), !made.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::{Face, NurbsCurve, NurbsSurface};
    use crate::tess::P3;
    use narwhal_pure_core::nearest::Nurbs;

    /// The last message that is no prompt.
    fn said(a: &App) -> String {
        let said = a.hud.cmd.transcript();
        let last = said.iter().rev().find(|l| l.starts_with(CMD));
        last.cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn add(a: &mut App, g: Geometry) -> String {
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        n
    }

    fn surface(order: [usize; 2], knots: [Vec<f64>; 2], cvs: Vec<f64>) -> Geometry {
        let count = [0, 1].map(|d| knots[d].len() + 2 - order[d]);
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order,
                    count,
                    knots,
                    rational: cvs.chunks(4).any(|h| h[3] != 1.0),
                    cvs,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    /// z = 7 over [0, 10] x [0, 5].
    fn plane() -> Geometry {
        let at = |x: f64, y: f64| [x, y, 7.0, 1.0];
        let cvs = [at(0., 0.), at(0., 5.), at(10., 0.), at(10., 5.)].concat();
        surface([2, 2], [vec![0., 1.], vec![0., 1.]], cvs)
    }

    /// A quarter of the cylinder of radius 2 about the z axis, 3 high.
    fn quarter() -> Geometry {
        let h = 0.5f64.sqrt();
        let ring = [(2., 0., 1.), (2., 2., h), (0., 2., 1.)];
        let cvs = ring.iter().flat_map(|(x, y, w)| {
            [0.0, 3.0]
                .into_iter()
                .flat_map(move |z| [x * w, y * w, z * w, *w])
        });
        surface([3, 2], [vec![0., 0., 1., 1.], vec![0., 1.]], cvs.collect())
    }

    /// A cubic of two spans, `z` the height of its control points.
    fn cubic(z: f64) -> Geometry {
        let p = [[1., 1.], [2., 4.], [4., 1.], [6., 4.], [8., 2.]];
        Geometry::Curve(NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 2., 2., 2.],
            cvs: p.iter().flat_map(|p| [p[0], p[1], z, 1.0]).collect(),
            rational: false,
        })
    }

    fn line(a: P3, b: P3) -> Geometry {
        Geometry::Curve(crate::geom::polyline(&[a, b]))
    }

    fn curve(a: &App, k: usize) -> &NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c,
            g => panic!("{g:?}"),
        }
    }

    fn points(c: &NurbsCurve) -> Vec<P3> {
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (a, b) = n.domain();
        let at = |i: i32| n.point(a + (b - a) * f64::from(i) / 500.0);
        (0..=500).map(at).collect()
    }

    /// Runs the command with these options on the objects `on` and the surface.
    fn fit(a: &mut App, options: &str, on: &[u32], surface: &str) {
        a.scene.selected = on.to_vec();
        typed(a, &format!("{CMD}\n{options}{surface}\n"));
    }

    /// Acceptance: a curve 0.01 above a plane ends on it with its degree, name and place in
    /// the document, in one Undo step, and stays selected.
    #[test]
    fn a_curve_above_a_plane_ends_on_it_with_its_degree() {
        let mut a = app();
        let s = add(&mut a, plane());
        let n = add(&mut a, cubic(7.01));
        let (before, was) = (undos(&a), curve(&a, 1).clone());
        fit(&mut a, "", &[1], &s);
        let c = curve(&a, 1);
        assert_eq!((c.order, &c.knots, c.rational), (4, &was.knots, false));
        for (p, q) in points(c).iter().zip(points(&was)) {
            assert!((p[2] - 7.0).abs() < 1e-9, "{p:?}");
            assert!((p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9);
        }
        let text = said(&a);
        assert!(text.contains("1 curve fitted to the surface (largest deviation "));
        assert!(text.ends_with("moved by up to 0.01)"), "{text}");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(a.scene.doc.objects[1].id_string(), n);
        assert_eq!(a.scene.selected, [1]);
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 1).cvs, was.cvs);
    }

    /// Acceptance: a tolerance that cannot be met is reported by name and nothing changes,
    /// not even the curve that could be fitted.
    #[test]
    fn a_tolerance_that_cannot_be_met_is_reported_and_nothing_changes() {
        let mut a = app();
        let s = add(&mut a, quarter());
        // Around the cylinder, straight: no motion bends it.
        add(&mut a, line([2.1, 0.5, 1.0], [0.5, 2.1, 1.0]));
        // Along it.
        add(&mut a, line([1.5, 1.5, 0.5], [1.5, 1.5, 2.5]));
        let (before, was) = (undos(&a), [curve(&a, 1).clone(), curve(&a, 2).clone()]);
        let label = a.label_of(hd::Id(a.scene.doc.objects[1].id));
        fit(&mut a, "Deformation=Rigid\nTolerance=0.001\n", &[1, 2], &s);
        let text = said(&a);
        let start = format!(
            "{CMD}: '{label}' cannot meet Tolerance=0.001 without bending: the closest it came is "
        );
        let off = text.strip_prefix(&start).expect(&text);
        let off: f64 = off
            .strip_suffix("; nothing changed")
            .unwrap()
            .parse()
            .unwrap();
        assert!(off > 0.001 && off < 0.5, "{text}");
        assert_eq!(undos(&a), before);
        assert_eq!([curve(&a, 1).clone(), curve(&a, 2).clone()], was);
        assert!(a.shapec.is_none());
        // Free, both can; the options of the last run are still there.
        fit(&mut a, "Deformation=Free\n", &[1, 2], &s);
        assert!(said(&a).contains("2 curves fitted"), "{}", said(&a));
        assert_eq!(undos(&a), before + 1);
        for k in [1, 2] {
            assert_eq!(curve(&a, k).order, 2);
            for p in points(curve(&a, k)) {
                assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() <= 0.001);
            }
        }
    }

    /// Rigid keeps the length of a line where Free takes its nearest points.
    #[test]
    fn rigid_turns_a_line_onto_a_plane_and_free_shortens_it() {
        for (word, long) in [("Rigid", 5.0), ("Free", 4.0)] {
            let mut a = app();
            let s = add(&mut a, plane());
            add(&mut a, line([2., 2., 8.], [6., 2., 11.]));
            fit(&mut a, &format!("Deformation={word}\n"), &[1], &s);
            let p = points(curve(&a, 1));
            let d: P3 = std::array::from_fn(|k| p[500][k] - p[0][k]);
            let is = d.iter().map(|x| x * x).sum::<f64>().sqrt();
            assert!((is - long).abs() < 1e-6, "{word}: {is}");
            assert!(p.iter().all(|p| (p[2] - 7.0).abs() < 1e-3), "{word}");
        }
    }

    /// The Tolerance of the document counts until one is typed, and it decides how many control
    /// points a curve gets; one that lies on the surface already is left alone.
    #[test]
    fn the_tolerance_decides_how_close_a_curve_gets() {
        let count = |tolerance: Option<f64>| {
            let mut a = app();
            let s = add(&mut a, quarter());
            add(&mut a, line([2.1, 0.5, 1.0], [0.5, 2.1, 1.0]));
            let typed = tolerance.map_or(String::new(), |t| format!("Tolerance={t}\n"));
            fit(&mut a, &typed, &[1], &s);
            let t = tolerance.unwrap_or(a.model_tolerance());
            for p in points(curve(&a, 1)) {
                assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() <= t);
            }
            let n = curve(&a, 1).cvs.len() / 4;
            (n, a.model_tolerance())
        };
        let (n, t) = count(None);
        assert_eq!(count(Some(t)).0, n);
        assert!(count(Some(0.01 * t)).0 > 2 * n);
        let mut a = app();
        let s = add(&mut a, plane());
        add(&mut a, line([2., 2., 7.], [6., 2., 7.]));
        let before = undos(&a);
        fit(&mut a, "", &[1], &s);
        let want = format!(
            "{CMD}: 1 curve already on the surface within {}, unchanged",
            py_format_g(t)
        );
        assert_eq!((said(&a), undos(&a)), (want, before));
    }

    /// A plane and curves as their commands make them: the circle is pulled down exactly, a
    /// line that leaves the plane is refused.
    #[test]
    fn drawn_curves_land_on_a_drawn_plane() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n9,9,0\n");
        let s = a.scene.doc.objects[0].id_string();
        typed(&mut a, "Circle\n4,4,1\n2\n");
        fit(&mut a, "", &[1], &s);
        assert!(said(&a).contains("1 curve fitted"), "{}", said(&a));
        for p in points(curve(&a, 1)) {
            let r = ((p[0] - 4.0).powi(2) + (p[1] - 4.0).powi(2)).sqrt();
            assert!((r - 2.0).abs() < 1e-9 && p[2].abs() < 1e-9, "{p:?}");
        }
        typed(&mut a, "Line\n4,4,1\n4,12,1\n");
        fit(&mut a, "", &[2], &s);
        assert!(said(&a).contains("past the border"), "{}", said(&a));
    }

    /// A line that leaves a disc made from a circle is refused, though the plane of the disc
    /// goes on under it. PlanarSrf needs the exact kernel.
    #[cfg(feature = "exact")]
    #[test]
    fn a_line_past_the_edge_of_a_drawn_disc_is_refused() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n3\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PlanarSrf\n");
        let is_surface = |g: &Geometry| matches!(g, Geometry::Brep { .. } | Geometry::Solid(_));
        let disc = a.scene.doc.objects.iter().find(|o| is_surface(&o.geometry));
        let s = disc.expect("a disc").id_string();
        for (to, want) in [
            ("2,0,1", "1 curve fitted"),
            ("2.9,2.9,1", "past the border"),
        ] {
            typed(&mut a, &format!("Line\n-2,0,1\n{to}\n"));
            let ends = |g: &Geometry| matches!(g, Geometry::Curve(c) if c.cvs.len() == 8);
            let all = &a.scene.doc.objects;
            let k = all.iter().rposition(|o| ends(&o.geometry)).unwrap() as u32;
            fit(&mut a, "", &[k], &s);
            assert!(said(&a).contains(want), "{to}: {}", said(&a));
        }
    }

    /// A solid is named and refused, and another surface can be picked.
    #[test]
    fn a_surface_of_more_faces_is_not_implemented_yet() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n9,9,0\n1\n");
        let s = a.scene.doc.objects[0].id_string();
        add(&mut a, line([1., 1., 2.], [3., 1., 2.]));
        let before = undos(&a);
        fit(&mut a, "", &[1], &s);
        assert!(said(&a).ends_with("not implemented yet"), "{}", said(&a));
        assert!(a.prompt().starts_with("Select the surface"));
        assert_eq!(undos(&a), before);
    }

    #[test]
    fn a_curve_past_the_border_and_objects_that_are_no_curves_are_named() {
        let mut a = app();
        let s = add(&mut a, plane());
        add(&mut a, line([2., 2., 8.], [13., 2., 8.]));
        add(&mut a, Geometry::Point([1., 1., 8.]));
        let before = undos(&a);
        fit(&mut a, "", &[1], &s);
        assert!(said(&a).contains("past the border of the surface; nothing changed"));
        fit(&mut a, "", &[2], &s);
        assert!(said(&a).ends_with("is not a curve; nothing changed"));
        assert_eq!(undos(&a), before);
        add(&mut a, line([2., 2., 8.], [3., 2., 8.]));
        fit(&mut a, "", &[2, 3], &s);
        let text = said(&a);
        assert!(
            text.contains("1 curve fitted") && text.contains("left out: "),
            "{text}"
        );
    }

    /// The prompts with their options, wrong values, and a surface that cannot be it: another
    /// can be picked.
    #[test]
    fn it_asks_for_curves_and_a_surface_and_keeps_its_options() {
        let mut a = app();
        let s = add(&mut a, plane());
        let l = add(&mut a, line([2., 2., 8.], [6., 2., 8.]));
        a.scene.selected.clear();
        typed(&mut a, &format!("{CMD}\n"));
        let t = py_format_g(a.model_tolerance());
        assert_eq!(
            a.prompt(),
            format!(
                "Select curves to fit to a surface ( Tolerance={t}  Deformation=Free ). Press \
                 Enter when done"
            )
        );
        for (word, why) in [
            ("Tolerance=0", "Tolerance must be a positive number"),
            ("Tolerance=x", "Tolerance must be a positive number"),
            ("Deformation=Soft", "Deformation is Rigid or Free"),
        ] {
            typed(&mut a, &format!("{word}\n"));
            assert_eq!(said(&a), format!("{CMD}: {why}"));
        }
        typed(&mut a, "Tolerance=0.02\nDeformation\n");
        let at = super::super::snap::project(a.scene.camera(), [5., 2., 8.]).unwrap();
        a.click_with(at.0, at.1, false, false);
        typed(&mut a, "\n");
        assert_eq!(
            a.prompt(),
            "Select the surface to fit them to ( Tolerance=0.02  Deformation=Rigid )"
        );
        let before = undos(&a);
        typed(&mut a, &format!("{l}\n"));
        assert!(said(&a).ends_with("is not a surface"), "{}", said(&a));
        assert_eq!(undos(&a), before);
        typed(&mut a, &format!("{s}\n"));
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, &format!("{CMD}\n"));
        assert!(a.prompt().contains("( Tolerance=0.02  Deformation=Rigid )"));
    }

    /// Acceptance: the help line, and the row Curve > Modify > Fit to Surface, on and leading
    /// here.
    #[test]
    fn the_command_has_a_help_line_and_a_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item { label, enabled, .. } if label == "Fit to Surface" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line(CMD).is_some());
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let curve = &menus.iter().find(|(n, _)| n == "Curve").unwrap().1;
        assert_eq!(row(curve), Some(true));
        a.run_chrome_command("fitcurvetosurface");
        assert!(a.prompt().starts_with("Select curves to fit to a surface"));
    }
}
