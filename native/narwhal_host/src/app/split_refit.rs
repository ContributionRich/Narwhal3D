// SPDX-License-Identifier: GPL-3.0-or-later
//! SplitRefitSurface (#1890), a stepped command (`step_cmds`): one untrimmed surface and a
//! curve across it; the surface is replaced by two untrimmed surfaces that meet along the
//! curve. MEASURED (reference help): "splits a surface using a curve, and refits the two
//! parts so that the edges from the split operation become untrimmed edges of two
//! surfaces"; "The curve must traverse the surface in either the U or V direction"; "The
//! command-line reports the max deviation"; DeleteInput=No "creates the output on the
//! current layer. Otherwise, the output is created on the layer of the input object"; the
//! Degree "cannot be set smaller than the default degree".
//!
//! Exact where the curve is one of the surface's own isocurves: the surface is divided at
//! that parameter (`pure_core::split_refit`, knot insertion then the control net divided),
//! both pieces exact and untrimmed, and the largest distance measured from the curve to the
//! new edge is reported. ONE Undo step.
//!
//! OURS (flagged): a curve across the surface that is not an isocurve needs the reference's
//! approximate refit, which is not implemented yet and says so -- nothing is approximated.
//! DeleteInput starts at Yes. CreateBeziers, ShowGrips, EditKnots, Midpoints and Automatic
//! are not implemented yet and say so; a Degree above the surface's own is not implemented
//! yet (the pieces keep its degree). Trimmed surfaces and polysurfaces are refused by name.

use super::step_cmds::{Ask, State};
use super::{App, Changed};
use crate::document::{Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::split_refit::{classify, split_at, Along, SplitRefusal};
use narwhal_pure_core::srf_seam::Surface;

pub(super) const CMD: &str = "SplitRefitSurface";

/// Samples along the curve for the isocurve test.
const SAMPLES: usize = 33;

/// Sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) delete_input: bool,
    /// The typed Degree (None: the surface's own).
    pub(super) degree: Option<usize>,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            delete_input: true,
            degree: None,
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

pub(super) fn prompt(st: &State, s: &Sticky) -> String {
    let what = if st.ask == Ask::Surface {
        "Select the surface to split"
    } else {
        "Select the splitting curve"
    };
    let degree = s
        .degree
        .map_or_else(|| "Default".to_string(), |d| d.to_string());
    format!(
        "{what} ( DeleteInput={}  Degree={degree}  CreateBeziers  ShowGrips  EditKnots )",
        yes(s.delete_input)
    )
}

/// A typed option (`Ok(true)`: taken); Err is the message.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (word.trim(), None),
    };
    let is = |k: &str| key.eq_ignore_ascii_case(k);
    if is("DeleteInput") {
        s.delete_input = match value.map(|v| v.to_ascii_lowercase()) {
            None => !s.delete_input,
            Some(v) if v == "yes" => true,
            Some(v) if v == "no" => false,
            Some(_) => return Err(format!("{CMD}: DeleteInput is Yes or No")),
        };
        return Ok(true);
    }
    if is("Degree") {
        s.degree = match value {
            Some(v) if v.eq_ignore_ascii_case("Default") => None,
            Some(v) => match v.parse::<usize>() {
                Ok(d) if (1..=11).contains(&d) => Some(d),
                _ => return Err(format!("{CMD}: type a degree from 1 to 11, as Degree=3")),
            },
            None => return Err(format!("{CMD}: type Degree=<number>")),
        };
        return Ok(true);
    }
    for k in [
        "CreateBeziers",
        "ShowGrips",
        "EditKnots",
        "Midpoints",
        "Automatic",
    ] {
        if is(k) {
            return Err(format!("{CMD}: {k} is not implemented yet"));
        }
    }
    Ok(false)
}

/// A number for the transcript, to nine decimals.
pub(super) fn number(v: f64) -> String {
    let v = (v * 1e9).round() / 1e9;
    narwhal_pure_core::coords_message::py_format_g(if v == 0.0 { 0.0 } else { v })
}

fn said(e: hd::Error) -> String {
    e.message().trim().to_string()
}

impl App {
    /// The one untrimmed surface of object `id`, or why not.
    fn split_refit_surface(&self, id: &str) -> Result<(hd::Id, Surface), String> {
        let o = (self.scene.doc.objects.iter())
            .find(|o| o.id_string() == id)
            .ok_or("the object is no longer in the document")?;
        let hid = hd::Id(o.id);
        let label = self.label_of(hid);
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let faces = match doc.display(hid).map_err(said)? {
            hd::display::DisplayGeometry::Surface(s) => vec![s],
            hd::display::DisplayGeometry::Brep { faces, .. } => {
                faces.into_iter().map(|f| f.surface).collect()
            }
            hd::display::DisplayGeometry::Mesh { .. } => {
                return Err(format!("'{label}' is a mesh; select a surface"))
            }
            _ => return Err(format!("'{label}' is not a surface")),
        };
        let Ok([s]) = <[_; 1]>::try_from(faces) else {
            return Err(format!(
                "'{label}' is a polysurface; splitting it is not implemented yet"
            ));
        };
        if let Err(e) = doc.surface_snapshot(hid) {
            return Err(match e.message().trim() {
                "requires_single_untrimmed_surface" => {
                    format!("'{label}' is trimmed; splitting it is not implemented yet")
                }
                _ => format!("'{label}' has no exact surface form here"),
            });
        }
        Ok((
            hid,
            Surface {
                order: s.order,
                count: s.count,
                rational: s.rational,
                knots: s.knots,
                cvs: s.cvs,
            },
        ))
    }

    /// An object picked at a SplitRefitSurface step.
    pub(super) fn split_refit_pick(&mut self, id: String) -> Changed {
        let ask = self.step_state().expect("running").1.ask.clone();
        if ask == Ask::Surface {
            if let Err(e) = self.split_refit_surface(&id) {
                return self.step_say(format!("{CMD}: {e}"));
            }
            let st = self.step_state().expect("running").1;
            st.surface = Some(id);
            st.ask = Ask::Curve;
            return self.step_say(String::new());
        }
        let surface = self
            .step_state()
            .expect("running")
            .1
            .surface
            .clone()
            .expect("the surface");
        let made = self.split_refit_run(&surface, &id);
        self.step_finish(made)
    }

    fn split_refit_run(&mut self, surface: &str, curve: &str) -> Result<String, String> {
        let say = |e: String| format!("{CMD}: {e}");
        let (sid, s) = self.split_refit_surface(surface).map_err(say)?;
        let Some(o) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == curve)
        else {
            return Err(say("the curve is no longer in the document".into()));
        };
        let label = self.label_of(hd::Id(o.id));
        let Geometry::Curve(c) = &o.geometry else {
            return Err(say(format!("'{label}' is not a curve")));
        };
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
            .ok_or_else(|| say(format!("'{label}' has invalid curve data")))?;
        let tol = self.model_tolerance();
        let (t0, t1) = n.domain();
        let points: Vec<P3> = (0..SAMPLES)
            .map(|k| n.point(t0 + (t1 - t0) * k as f64 / (SAMPLES - 1) as f64))
            .collect();
        let mut uv = Vec::with_capacity(SAMPLES);
        let mut off = 0usize;
        for p in &points {
            let c = narwhal_pure_core::nearest::closest_on_nurbs_surface(
                s.order,
                s.count,
                s.knots.clone(),
                &s.cvs,
                s.rational,
                *p,
                tol * 1e-3,
            )
            .map_err(|_| say("the surface has no closest point".into()))?;
            if c.distance > tol {
                off += 1;
            }
            uv.push([c.u, c.v]);
        }
        if off == SAMPLES {
            return Err(say(format!("'{label}' does not cross the surface")));
        }
        if off > 0 {
            return Err(say(format!(
                "'{label}' leaves the surface; the curve must lie on it across it (a curve \
                 near it is not projected)"
            )));
        }
        let (dir, t, deviation) = match classify(&s, &uv, &points, tol) {
            Along::Iso { dir, t, deviation } => (dir, t, deviation),
            Along::Short => {
                return Err(say(format!(
                    "'{label}' stops short of an edge; the curve must cross the surface from \
                     edge to edge"
                )))
            }
            Along::NotIso => {
                return Err(say(format!(
                    "'{label}' is not an isocurve of the surface; the approximate refit along \
                     other curves is not implemented yet"
                )))
            }
        };
        let own = s.order[dir] - 1;
        match self.shapec_sticky.step.split_refit.degree {
            Some(d) if d < own => {
                return Err(say(format!(
                    "Degree={d} is below the surface's degree {own} in that direction"
                )))
            }
            Some(d) if d > own => {
                return Err(say(format!(
                    "Degree={d} above the surface's degree {own} is not implemented yet"
                )))
            }
            _ => {}
        }
        let pieces = split_at(&s, dir, t).map_err(|e| {
            say(match e {
                SplitRefusal::AtEdge => "the curve is on the surface's edge".into(),
                SplitRefusal::Invalid => "the surface data is not valid".into(),
            })
        })?;
        let made = pieces
            .into_iter()
            .map(|p| {
                super::effects_curves::surface_made(NurbsSurface {
                    order: p.order,
                    count: p.count,
                    knots: p.knots,
                    cvs: p.cvs,
                    rational: p.rational,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(say)?;
        let delete = self.shapec_sticky.step.split_refit.delete_input;
        let (remove, layer) = if delete {
            (vec![surface.to_string()], self.layer_id_of(sid))
        } else {
            (Vec::new(), None)
        };
        self.commit_exact(CMD, &remove, made, layer, Vec::new())
            .map_err(say)?;
        Ok(format!(
            "{CMD}: 2 untrimmed surfaces along the {} isocurve; max deviation {}",
            ["U", "V"][dir],
            super::split_refit::number(deviation)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn surfaces(a: &App) -> Vec<(String, Surface)> {
        let ids: Vec<String> = (a.scene.doc.objects.iter())
            .filter(|o| !matches!(o.geometry, Geometry::Curve(_)))
            .map(|o| o.id_string())
            .collect();
        ids.into_iter()
            .map(|id| {
                let s = a.split_refit_surface(&id).expect("an untrimmed surface").1;
                (id, s)
            })
            .collect()
    }

    fn corners(s: &Surface) -> Vec<[f64; 3]> {
        let d = |k| narwhal_pure_core::split_refit::domain(s, k);
        let (u, v) = (d(0), d(1));
        [(u.0, v.0), (u.1, v.0), (u.1, v.1), (u.0, v.1)]
            .iter()
            .map(|(a, b)| {
                let p = narwhal_pure_core::split_refit::point(s, *a, *b).unwrap();
                p.map(|x| (x * 1e9).round() / 1e9)
            })
            .collect()
    }

    fn plane(a: &mut App) -> String {
        typed(a, "Plane\n0,0,0\n10,4,0\n");
        surfaces(a)[0].0.clone()
    }

    /// A plane split at an isocurve: two exact untrimmed rectangles that meet at x = 3,
    /// ONE Undo step; Undo brings the plane back.
    #[test]
    fn a_plane_splits_into_two_exact_rectangles() {
        let mut a = app();
        let p = plane(&mut a);
        typed(&mut a, "Line\n3,0,0\n3,4,0\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\n{p}\n{line}\n"));
        assert!(
            last(&a).starts_with(&format!("{CMD}: 2 untrimmed surfaces")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(last(&a).ends_with("max deviation 0"), "{}", last(&a));
        assert_eq!(undos(&a), before + 1, "ONE Undo step");
        let s = surfaces(&a);
        assert_eq!(s.len(), 2, "the plane is replaced by two");
        assert!(s.iter().all(|(id, _)| *id != p));
        let mut xs: Vec<Vec<f64>> = s
            .iter()
            .map(|(_, s)| {
                let mut x: Vec<f64> = corners(s).iter().map(|c| c[0]).collect();
                x.sort_by(f64::total_cmp);
                x.dedup();
                x
            })
            .collect();
        xs.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(xs, vec![vec![0.0, 3.0], vec![3.0, 10.0]]);
        typed(&mut a, "Undo\n");
        let s = surfaces(&a);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].0, p);
    }

    #[test]
    fn delete_input_no_keeps_the_surface() {
        let mut a = app();
        let p = plane(&mut a);
        typed(&mut a, "Line\n0,1,0\n10,1,0\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("{CMD}\nDeleteInput=No\n{p}\n{line}\n"));
        assert_eq!(surfaces(&a).len(), 3, "{}", last(&a));
    }

    /// A curve off the surface, a diagonal and half an isocurve are refused by name and
    /// nothing changes.
    #[test]
    fn curves_that_do_not_split_exactly_are_refused() {
        for (line, want) in [
            ("3,0,5\n3,4,5", "does not cross the surface"),
            ("0,0,0\n10,4,0", "is not an isocurve of the surface"),
            ("3,0,0\n3,2,0", "stops short of an edge"),
        ] {
            let mut a = app();
            let p = plane(&mut a);
            typed(&mut a, &format!("Line\n{line}\n"));
            let l = a.scene.doc.objects.last().unwrap().id_string();
            let before = undos(&a);
            typed(&mut a, &format!("{CMD}\n{p}\n{l}\n"));
            assert!(last(&a).contains(want), "{line}: {}", last(&a));
            assert!(last(&a).ends_with("nothing changed"), "{}", last(&a));
            assert_eq!(undos(&a), before);
            assert_eq!(surfaces(&a).len(), 1);
        }
    }

    #[test]
    fn options_not_implemented_say_so() {
        let mut s = Sticky::default();
        for k in ["CreateBeziers", "ShowGrips", "EditKnots"] {
            assert!(option(k, &mut s)
                .unwrap_err()
                .contains("not implemented yet"));
        }
        assert_eq!(option("Degree=3", &mut s), Ok(true));
        assert_eq!(s.degree, Some(3));
        let mut a = app();
        let p = plane(&mut a);
        typed(&mut a, "Line\n3,0,0\n3,4,0\n");
        let l = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("{CMD}\nDegree=3\n{p}\n{l}\n"));
        assert!(last(&a).contains("is not implemented yet"), "{}", last(&a));
        assert_eq!(surfaces(&a).len(), 1);
    }
}
