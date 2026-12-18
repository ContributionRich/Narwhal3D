// SPDX-License-Identifier: GPL-3.0-or-later
//! Document effects of command_core's curve commands: Fillet and Chamfer between two curves.
//! command_core owns the steps, options, refusals and the exact solvers; the host
//! applies the exact output (new NURBS curves, or exact sub-curves of the fed curve) as ONE
//! Undo record. A result the native host cannot hold yet (a joined curve of several
//! segments) is refused by name and changes nothing.
use super::App;
use crate::commands::Effect;
use crate::document::{Geometry, NurbsCurve};
use narwhal_command_core::curve_output::OutputCurve;
use narwhal_command_core::fillet;
use narwhal_host_document as hd;
use narwhal_pure_core::curve_join::{assemble, Member};
use narwhal_pure_core::curve_offset::Nc;
use std::sync::Arc;

/// Whether [`App::curve_effect`] applies `effect`.
pub(super) fn handles(effect: &Effect) -> bool {
    matches!(effect, Effect::Corner { .. } | Effect::Join(_))
}

/// An output curve's exact NURBS form as a document curve.
fn curve_of(c: &OutputCurve) -> Result<Geometry, String> {
    let d = c.data.as_ref().ok_or("an output curve without data")?;
    Ok(Geometry::Curve(NurbsCurve {
        order: d.degree + 1,
        knots: d.knots.clone(),
        cvs: d.cvs.clone(),
        rational: d.rational,
    }))
}

/// A new object for one Undo record: what the display draws, and its exact archive
/// (a curve's own NURBS, or a polycurve of exact segments).
struct Made {
    shown: Geometry,
    archive: Arc<[u8]>,
}

fn nurbs(c: &NurbsCurve) -> Result<Made, String> {
    let shown = Geometry::Curve(c.clone());
    let archive = crate::authority::encode(&shown)?;
    Ok(Made { shown, archive })
}

/// One curve, or ONE polycurve of `parts` in order (each segment kept exact).
fn joined(parts: &[NurbsCurve]) -> Result<Made, String> {
    match parts {
        [] => Err("no curve to make".into()),
        [c] => nurbs(c),
        _ => {
            let segments = parts
                .iter()
                .map(|c| crate::authority::encode(&Geometry::Curve(c.clone())))
                .collect::<Result<Vec<_>, _>>()?;
            let refs: Vec<&[u8]> = segments.iter().map(|a| &a[..]).collect();
            let archive = hd::build::poly_curve(&refs).map_err(|e| e.message().to_string())?;
            let shown = match hd::display::decode(&archive).map_err(|e| e.message().to_string())? {
                hd::display::DisplayGeometry::Curve(c) => Geometry::Curve(NurbsCurve {
                    order: c.order,
                    knots: c.knots,
                    cvs: c.cvs,
                    rational: c.rational,
                }),
                _ => return Err("a polycurve that does not display as a curve".into()),
            };
            Ok(Made { shown, archive })
        }
    }
}

fn data_of(c: &OutputCurve) -> Result<NurbsCurve, String> {
    let Geometry::Curve(n) = curve_of(c)? else {
        unreachable!()
    };
    Ok(n)
}

/// One group's object: its single curve, or one polycurve of its pieces in order (the
/// app's `_TwoCurveCmd._native_apply`).
fn group(curves: &[OutputCurve], group: u32, what: &str) -> Result<Made, String> {
    let parts = curves
        .iter()
        .filter(|c| c.group == group)
        .map(data_of)
        .collect::<Result<Vec<_>, _>>()?;
    if parts.is_empty() {
        return Err(format!(
            "{what}: command_core gave no curve for a changed input"
        ));
    }
    joined(&parts).map_err(|e| format!("{what}: the pieces could not be joined ({e})"))
}

fn nc_of(c: &NurbsCurve) -> Nc {
    Nc {
        kind: narwhal_pure_core::curve_offset::KIND_NURBS,
        degree: c.order - 1,
        rational: c.rational,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
    }
}

fn curve_of_nc(c: &Nc) -> NurbsCurve {
    NurbsCurve {
        order: c.degree + 1,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    }
}

/// A clamped curve's end points (its first and last control points).
fn ends(c: &NurbsCurve) -> ([f64; 3], [f64; 3]) {
    let p = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let n = c.cvs.len();
    (p(&c.cvs[..4]), p(&c.cvs[n - 4..]))
}

/// Join's chains (pure_core `joinchain`): per chain its members (index, reversed).
fn chains(curves: &[NurbsCurve], tol: f64) -> Result<Vec<Vec<(usize, bool)>>, String> {
    let n = curves.len();
    let (mut starts, mut stops) = (Vec::with_capacity(3 * n), Vec::with_capacity(3 * n));
    for c in curves {
        let (a, b) = ends(c);
        starts.extend(a);
        stops.extend(b);
    }
    let (mut off, mut len, mut closed) = (vec![0i64; n], vec![0i64; n], vec![0u8; n]);
    let mut xyz = [
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
        vec![0f64; n],
    ];
    let (mut seg, mut rev) = (vec![0i64; n], vec![0u8; n]);
    let (mut nc, mut nm) = (0i64, 0i64);
    let [sx, sy, sz, ex, ey, ez] = &mut xyz;
    // SAFETY: every buffer holds `n` elements and starts/stops `3 n`, as the ABI requires.
    let rc = unsafe {
        narwhal_pure_core::joinchain::joinchain_packed(
            n as i64,
            starts.as_ptr(),
            stops.as_ptr(),
            tol,
            off.as_mut_ptr(),
            len.as_mut_ptr(),
            closed.as_mut_ptr(),
            sx.as_mut_ptr(),
            sy.as_mut_ptr(),
            sz.as_mut_ptr(),
            ex.as_mut_ptr(),
            ey.as_mut_ptr(),
            ez.as_mut_ptr(),
            seg.as_mut_ptr(),
            rev.as_mut_ptr(),
            &mut nc,
            &mut nm,
        )
    };
    if rc != 0 {
        return Err(format!("Join: chaining failed ({rc})"));
    }
    Ok((0..nc as usize)
        .map(|k| {
            let (o, l) = (off[k] as usize, len[k] as usize);
            (o..o + l).map(|m| (seg[m] as usize, rev[m] != 0)).collect()
        })
        .collect())
}

impl App {
    /// Applies a curve command's effect as one Undo record; refusals change nothing.
    pub(super) fn curve_effect(&mut self, effect: Effect) -> Result<(String, bool), String> {
        match effect {
            Effect::Corner { chamfer, request } => self.corner(chamfer, request),
            Effect::Join(names) => self.join(names),
            _ => Err("not a curve effect".into()),
        }
    }

    /// Removes `remove` and adds `made` (each with its exact archive) as ONE Undo record.
    fn publish(
        &mut self,
        remove: &[String],
        made: Vec<Made>,
        color: [u8; 4],
    ) -> Result<Vec<String>, String> {
        let (shown, archives): (Vec<_>, Vec<_>) =
            made.into_iter().map(|m| (m.shown, m.archive)).unzip();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let out = self
            .history
            .replace(&mut self.scene.doc, remove, shown, color);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        out
    }

    /// Join: the named curves end to end within the document tolerance, each chain of two
    /// or more becoming ONE curve (a polyline when every member is straight, else a
    /// polycurve of the exact segments), in one Undo record. Anything that is not a curve
    /// is refused by name and nothing changes.
    fn join(&mut self, names: Vec<String>) -> Result<(String, bool), String> {
        let tol = self
            .history
            .authority
            .as_ref()
            .map_or(0.001, |a| a.doc.units().1);
        let mut curves = Vec::new();
        for name in &names {
            match self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id_string() == name)
            {
                Some(o) => match &o.geometry {
                    Geometry::Curve(c) => curves.push(c.clone()),
                    _ => {
                        return Err(format!(
                            "Join: {name} is not a curve; joining surfaces is not \
                             implemented in the native host yet"
                        ))
                    }
                },
                None => return Err(format!("Join: no object {name}")),
            }
        }
        let mut remove = Vec::new();
        let mut made = Vec::new();
        let mut joined_count = 0;
        for chain in chains(&curves, tol)? {
            if chain.len() < 2 {
                continue;
            }
            let members: Vec<Member> = chain
                .iter()
                .map(|&(k, reverse)| Member {
                    segments: vec![nc_of(&curves[k])],
                    reverse,
                })
                .collect();
            let object = assemble(&members, tol)
                .ok_or("Join: the curves could not be joined exactly; nothing changed")?;
            let parts: Vec<NurbsCurve> = object.iter().map(curve_of_nc).collect();
            made.push(joined(&parts)?);
            joined_count += chain.len();
            remove.extend(chain.iter().map(|&(k, _)| names[k].clone()));
        }
        if made.is_empty() {
            return Err(format!(
                "Join: those curves do not touch end-to-end (within {tol})"
            ));
        }
        let color = self.color_of(&names[0]);
        let n = made.len();
        let new = self.publish(&remove, made, color)?;
        Ok((
            format!("Joined {joined_count} curves into {n}: {}", new.join("; ")),
            true,
        ))
    }

    fn color_of(&self, name: &str) -> [u8; 4] {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color)
    }

    /// Fillet / Chamfer: replace or delete each input as command_core says and add the
    /// corner curve, all in one record. APPLIED text: the corner's name when one was added,
    /// else the first replacement's (the app's `_TwoCurveCmd._native_apply`).
    fn corner(
        &mut self,
        chamfer: bool,
        r: fillet::CornerRequest,
    ) -> Result<(String, bool), String> {
        let what = if chamfer { "Chamfer" } else { "Fillet" };
        let mut remove = Vec::new();
        let mut made = Vec::new();
        for (k, action) in r.actions.iter().enumerate() {
            let Some(name) = r.names.get(k) else { continue };
            match *action {
                fillet::REPLACE => {
                    made.push(group(&r.curves, k as u32, what)?);
                    remove.push(name.clone());
                }
                fillet::DELETE => remove.push(name.clone()),
                _ => {}
            }
        }
        if r.flags & fillet::ADD_CORNER != 0 {
            made.push(group(&r.curves, 2, what)?);
        }
        if made.is_empty() && remove.is_empty() {
            return Ok((String::new(), false));
        }
        let color = r
            .names
            .first()
            .map_or(crate::edit::DEFAULT_COLOR, |n| self.color_of(n));
        let names = self.publish(&remove, made, color)?;
        let shown = if r.flags & fillet::ADD_CORNER != 0 {
            names.last().cloned()
        } else {
            names.first().cloned()
        };
        Ok((shown.unwrap_or_default(), true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use crate::document::Geometry;
    use crate::tess::P3;

    /// The curve's control points (dehomogenized) and weights.
    fn curve(a: &super::App, k: usize) -> (Vec<P3>, Vec<f64>) {
        let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
            panic!("not a curve: {:?}", a.scene.doc.objects[k].geometry)
        };
        (
            c.cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect(),
            c.cvs.chunks_exact(4).map(|h| h[3]).collect(),
        )
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    fn ends(a: &super::App, k: usize) -> (P3, P3) {
        let (p, _) = curve(a, k);
        (p[0], *p.last().unwrap())
    }

    fn names(a: &super::App) -> Vec<String> {
        a.scene.doc.objects.iter().map(|o| o.id_string()).collect()
    }

    /// Two lines meeting at the origin: along -x from (10,0,0), then up to (0,10,0).
    fn corner() -> (super::App, String, String) {
        let mut a = app();
        typed(&mut a, "Line\n10,0,0\n0,0,0\n");
        typed(&mut a, "Line\n0,0,0\n0,10,0\n");
        let n = names(&a);
        (a, n[0].clone(), n[1].clone())
    }

    #[test]
    fn fillet_trims_both_lines_and_adds_an_exact_arc_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let arc = (0..3)
            .find(|k| curve(&a, *k).1.iter().any(|w| (w - 1.0).abs() > 1e-12))
            .expect("a rational arc");
        let (s, e) = ends(&a, arc);
        assert!(
            (near(s, [2.0, 0.0, 0.0]) && near(e, [0.0, 2.0, 0.0]))
                || (near(e, [2.0, 0.0, 0.0]) && near(s, [0.0, 2.0, 0.0])),
            "{s:?} {e:?}"
        );
        let (cvs, w) = curve(&a, arc);
        assert_eq!(cvs.len(), 3, "one exact quarter arc: 3 control points");
        assert!((w[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        // the lines now stop at the arc
        let lines: Vec<(P3, P3)> = (0..3).filter(|k| *k != arc).map(|k| ends(&a, k)).collect();
        assert!(lines
            .iter()
            .any(|(p, q)| near(*p, [10.0, 0.0, 0.0]) && near(*q, [2.0, 0.0, 0.0])));
        assert!(lines
            .iter()
            .any(|(p, q)| near(*p, [0.0, 2.0, 0.0]) && near(*q, [0.0, 10.0, 0.0])));
        assert_eq!(a.prompt(), "Command:");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    #[test]
    fn chamfer_cuts_both_lines_and_adds_the_exact_chamfer_line() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Chamfer\nDistances\n1\n3\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let segment = (0..3).map(|k| ends(&a, k)).find(|(p, q)| {
            (near(*p, [1.0, 0.0, 0.0]) && near(*q, [0.0, 3.0, 0.0]))
                || (near(*q, [1.0, 0.0, 0.0]) && near(*p, [0.0, 3.0, 0.0]))
        });
        assert!(
            segment.is_some(),
            "{:?}",
            (0..3).map(|k| ends(&a, k)).collect::<Vec<_>>()
        );
    }

    /// The authority's class and What line of display object `k`.
    fn class_and_what(a: &super::App, k: usize) -> (String, String) {
        let auth = a.history.authority.as_ref().unwrap();
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        (
            auth.doc.object(id).unwrap().geometry.class.clone(),
            auth.what(id).unwrap(),
        )
    }

    #[test]
    fn fillet_join_makes_one_exact_polycurve_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\nJoin=Yes\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (class, what) = class_and_what(&a, 0);
        assert_eq!(class, "ON_PolyCurve", "{what}");
        assert!(what.starts_with("polycurve"), "{what}");
        let (p, w) = curve(&a, 0);
        assert!(w
            .iter()
            .any(|w| (w - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12));
        let ends = (p[0], *p.last().unwrap());
        assert!(
            (near(ends.0, [10.0, 0.0, 0.0]) && near(ends.1, [0.0, 10.0, 0.0]))
                || (near(ends.1, [10.0, 0.0, 0.0]) && near(ends.0, [0.0, 10.0, 0.0])),
            "{ends:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    #[test]
    fn join_lines_and_an_arc_into_one_polycurve_that_saves_exactly() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "SelAll\nJoin\n");
        assert!(last(&a).contains("Joined 3 curves into 1"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        let (class, _) = class_and_what(&a, 0);
        assert_eq!(class, "ON_PolyCurve");
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let dir = std::env::temp_dir().join(format!("nh-join-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("j.3dm");
        let auth = a.history.authority.as_mut().unwrap();
        let before = auth.doc.geometry_archive(id).unwrap();
        auth.doc.save_3dm(&path).unwrap();
        let again = narwhal_host_document::Document::open_3dm(&path).unwrap();
        assert_eq!(again.object(id).unwrap().geometry.class, "ON_PolyCurve");
        assert_eq!(&*again.geometry_archive(id).unwrap(), &*before);
        let _ = std::fs::remove_dir_all(&dir);
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.scene.doc.objects.len(),
            3,
            "one Undo restores the three curves"
        );
    }

    #[test]
    fn join_two_lines_is_one_polyline_and_apart_is_refused() {
        let (mut a, _, _) = corner();
        typed(&mut a, "SelAll\nJoin\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        let (p, _) = curve(&a, 0);
        assert_eq!(p.len(), 3, "one polyline through the shared corner");
        // a member drawn the other way is reversed into the chain
        let mut r = app();
        typed(&mut r, "Line\n0,0,0\n1,0,0\n");
        typed(&mut r, "Line\n2,0,0\n1,0,0\n");
        typed(&mut r, "SelAll\nJoin\n");
        let (p, _) = curve(&r, 0);
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(
            near(p[0], [0.0, 0.0, 0.0]) && near(p[2], [2.0, 0.0, 0.0]),
            "{p:?}"
        );
        let mut b = app();
        typed(&mut b, "Line\n0,0,0\n1,0,0\n");
        typed(&mut b, "Line\n5,0,0\n6,0,0\n");
        typed(&mut b, "SelAll\nJoin\n");
        assert!(last(&b).contains("do not touch"), "{}", last(&b));
        assert_eq!(b.scene.doc.objects.len(), 2);
    }

    #[test]
    fn scale2d_scale1d_and_rotate3d_transform_exactly() {
        let mut a = app();
        typed(&mut a, "Line\n1,0,1\n2,0,1\n");
        let l = names(&a)[0].clone();
        typed(&mut a, &format!("Scale2D\n{l}\n\n0,0,0\n2\n"));
        assert_eq!(
            ends(&a, 0),
            ([2.0, 0.0, 1.0], [4.0, 0.0, 1.0]),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("Scale1D\n{l}\n\n0,0,0\n0.5\n1,0,0\n"));
        assert_eq!(
            ends(&a, 0),
            ([1.0, 0.0, 1.0], [2.0, 0.0, 1.0]),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("Rotate3D\n{l}\n\n0,0,0\n0,0,1\n90\n"));
        let (p, q) = ends(&a, 0);
        assert!(
            near(p, [0.0, 1.0, 1.0]) && near(q, [0.0, 2.0, 1.0]),
            "{p:?} {q:?} {}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(ends(&a, 0), ([1.0, 0.0, 1.0], [2.0, 0.0, 1.0]));
    }
}
