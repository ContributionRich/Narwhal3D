// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshPatch (#1903), a stepped command (`step_cmds`): a triangle mesh from curves and
//! points, with closed inner curves as holes (`narwhal_pure_core::mesh_patch`). MEASURED
//! (reference help): steps "Select curves and points. Select closed interior curves to be
//! used to create holes in the mesh, or press Enter to create a mesh with no holes";
//! options AngleTolerance ("used to make polyline approximations of curves. If only
//! polylines are selected, this setting has no effect"), StartingSurface, and the hidden
//! TrimBack and MainSegmentCount ("only available when TrimBack=No").
//!
//! Polylines give their own vertices exactly; other curves are sampled so the turn between
//! two samples stays within AngleTolerance. The mesh is ONE Undo step; the input stays.
//!
//! OURS (flagged): AngleTolerance starts at 1 degree; the largest closed curve of the first
//! selection is the outer boundary (none: the convex hull), the other curves are kept as mesh
//! edges; StartingSurface and TrimBack=No (with MainSegmentCount) are not implemented yet and
//! say so; a hole pick that is not a closed curve is refused by name.

use super::step_cmds::State;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_patch::{mesh_patch, thin_by_angle, PatchInput};
use narwhal_pure_core::nearest::Nurbs;

pub(super) const CMD: &str = "MeshPatch";

/// Sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    /// Degrees.
    pub(super) angle: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        Self { angle: 1.0 }
    }
}

pub(super) fn objects_prompt(s: &Sticky) -> String {
    format!(
        "Select curves and points to mesh ( AngleTolerance={}  StartingSurface  TrimBack=Yes ). \
         Press Enter when done",
        narwhal_command_core::text::format_num(s.angle)
    )
}

pub(super) fn prompt(_: &State, s: &Sticky) -> String {
    format!(
        "Select closed interior curves for holes. Press Enter when done \
         ( AngleTolerance={} )",
        narwhal_command_core::text::format_num(s.angle)
    )
}

/// A typed option (`Ok(true)`: taken); Err is the message.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (word.trim(), None),
    };
    let is = |k: &str| key.eq_ignore_ascii_case(k);
    if is("AngleTolerance") {
        let Some(v) = value else {
            return Err(format!("{CMD}: type AngleTolerance=<degrees>"));
        };
        return match v.parse::<f64>() {
            Ok(a) if a > 0.0 && a < 90.0 => {
                s.angle = a;
                Ok(true)
            }
            _ => Err(format!(
                "{CMD}: AngleTolerance is a number of degrees above 0 and below 90"
            )),
        };
    }
    if is("StartingSurface") {
        return Err(format!(
            "{CMD}: StartingSurface (a reference surface shaping the mesh) is not implemented yet"
        ));
    }
    if is("TrimBack") {
        return match value.map(str::to_ascii_lowercase).as_deref() {
            Some("yes") => Ok(true),
            _ => Err(format!(
                "{CMD}: TrimBack=No (the untrimmed base rectangle) is not implemented yet"
            )),
        };
    }
    if is("MainSegmentCount") {
        return Err(format!(
            "{CMD}: MainSegmentCount is only used with TrimBack=No, which is not implemented yet"
        ));
    }
    Ok(false)
}

fn dist(a: P3, b: P3) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// A polyline of the curve: a polyline's own vertices, else samples 32 per span thinned
/// by `thin_by_angle` (the turn since the last kept sample within `angle` degrees).
pub(super) fn polyline_of(c: &NurbsCurve, angle: f64) -> Option<Vec<P3>> {
    let point = |h: &[f64]| {
        let w = if c.rational { h[3] } else { 1.0 };
        [h[0] / w, h[1] / w, h[2] / w]
    };
    if c.order == 2 {
        return Some(c.cvs.chunks(4).map(point).collect());
    }
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = n.domain();
    let mut knots: Vec<f64> = c
        .knots
        .iter()
        .copied()
        .filter(|k| *k >= t0 && *k <= t1)
        .collect();
    knots.dedup();
    let mut dense = Vec::new();
    for w in knots.windows(2) {
        for k in 0..32 {
            dense.push(n.point(w[0] + (w[1] - w[0]) * k as f64 / 32.0));
        }
    }
    dense.push(n.point(t1));
    Some(thin_by_angle(&dense, angle))
}

/// Twice the vector area of a closed polygon (its magnitude: the size of a boundary).
fn loop_size(p: &[P3]) -> f64 {
    let mut s = [0.0; 3];
    for k in 0..p.len() {
        let (a, b) = (p[k], p[(k + 1) % p.len()]);
        s[0] += a[1] * b[2] - a[2] * b[1];
        s[1] += a[2] * b[0] - a[0] * b[2];
        s[2] += a[0] * b[1] - a[1] * b[0];
    }
    (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt()
}

impl App {
    fn patch_curve(&self, name: &str) -> Option<NurbsCurve> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)?;
        match self.geometry_of(hd::Id(o.id)) {
            Some(Geometry::Curve(c)) => Some(c),
            _ => None,
        }
    }

    /// A hole curve picked (or typed).
    pub(super) fn mesh_patch_hole(&mut self, id: String) -> Changed {
        let closed = self
            .patch_curve(&id)
            .is_some_and(|c| super::step_geom::is_closed(&c));
        if !closed {
            let label = (self.scene.doc.objects.iter())
                .find(|o| o.id_string() == id)
                .map(|o| self.label_of(hd::Id(o.id)))
                .unwrap_or(id);
            return self.step_say(format!(
                "{CMD}: '{label}' is not a closed curve; not a hole"
            ));
        }
        let st = self.step_state().expect("running").1;
        if !st.patch_holes.contains(&id) {
            st.patch_holes.push(id);
        }
        self.step_say(String::new())
    }

    /// Enter at the hole step: the mesh.
    pub(super) fn mesh_patch_finish(&mut self) -> Changed {
        let made = self.mesh_patch_run();
        self.step_finish(made)
    }

    fn mesh_patch_run(&mut self) -> Result<String, String> {
        let say = |e: String| format!("{CMD}: {e}");
        self.ensure_authority().map_err(say)?;
        let run = self.shapec.as_ref().expect("running");
        let (picked, holes) = (run.picked.clone(), run.step.patch_holes.clone());
        let angle = self.shapec_sticky.step.mesh_patch.angle;
        let tolerance = self.model_tolerance();
        let mut input = PatchInput::default();
        let mut closed: Vec<Vec<P3>> = Vec::new();
        let mut skipped = 0;
        for name in picked.iter().filter(|n| !holes.contains(n)) {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| &o.id_string() == name);
            let Some(o) = o else { continue };
            match self.geometry_of(hd::Id(o.id)) {
                Some(Geometry::Point(p)) => input.points.push(p),
                Some(Geometry::Points(ps)) => input.points.extend(ps),
                Some(Geometry::Curve(c)) => {
                    let Some(mut p) = polyline_of(&c, angle) else {
                        skipped += 1;
                        continue;
                    };
                    if super::step_geom::is_closed(&c)
                        || (p.len() > 3 && dist(p[0], p[p.len() - 1]) <= tolerance)
                    {
                        p.pop();
                        closed.push(p);
                    } else {
                        input.lines.push((p, false));
                    }
                }
                _ => skipped += 1,
            }
        }
        // The largest closed curve bounds the mesh; the others stay as edges.
        if let Some(k) = (0..closed.len())
            .max_by(|&i, &j| loop_size(&closed[i]).total_cmp(&loop_size(&closed[j])))
        {
            input.boundary = Some(closed.remove(k));
        }
        input.lines.extend(closed.into_iter().map(|p| (p, true)));
        for h in &holes {
            let Some(c) = self.patch_curve(h) else {
                continue;
            };
            let Some(mut p) = polyline_of(&c, angle) else {
                continue;
            };
            p.pop();
            input.holes.push(p);
        }
        let up = self.scene.camera().cplane[3];
        let patch = mesh_patch(&input, up).map_err(|e| say(e.reason().into()))?;
        let faces: Vec<[u32; 4]> = (patch.triangles.iter())
            .map(|t| [t[0], t[1], t[2], t[2]])
            .collect();
        let triangles = faces.len();
        let (archive, shown) = super::curves1::mesh_prims::Mesh {
            vertices: patch.vertices.clone(),
            faces,
        }
        .stored()
        .map_err(say)?;
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let added = self.add_named(CMD, vec![shown], vec![None]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        added.map_err(say)?;
        let mut msg = format!(
            "{CMD}: added 1 mesh of {triangles} triangles and {} vertices",
            patch.vertices.len()
        );
        let h = input.holes.len();
        if h > 0 {
            msg += &format!(", {h} hole{}", if h == 1 { "" } else { "s" });
        }
        if patch.dropped > 0 {
            msg += &format!("; {} point(s) outside the boundary left out", patch.dropped);
        }
        if skipped > 0 {
            msg += &format!("; skipped {skipped} object(s) that are not curves or points");
        }
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn mesh(a: &App) -> Option<(Vec<P3>, Vec<[u32; 3]>)> {
        a.scene.doc.objects.iter().find_map(|o| match &o.geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => Some((vertices.clone(), triangles.clone())),
            _ => None,
        })
    }

    fn area(v: &[P3], t: &[[u32; 3]]) -> f64 {
        t.iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| v[i as usize]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / 2.0
            })
            .sum()
    }

    /// A square polyline, a point lifted inside and a square hole: one mesh whose vertices
    /// are exactly the input's, the ring's area, ONE Undo step; the input stays.
    #[test]
    fn a_square_with_a_peak_and_a_hole() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n6,0,0\n6,6,0\n0,6,0\n0,0,0\n");
        typed(&mut a, "Polyline\n2,2,0\n3,2,0\n3,3,0\n2,3,0\n2,2,0\n");
        typed(&mut a, "Point\n4.5,4.5,1\n");
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        a.scene.selected = vec![0, 2];
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\n{}\n\n", names[1]));
        assert!(
            said(&a).contains("MeshPatch: added 1 mesh of"),
            "{}",
            said(&a)
        );
        assert!(said(&a).contains("1 hole"), "{}", said(&a));
        assert_eq!(undos(&a), before + 1, "ONE Undo step");
        assert_eq!(a.scene.doc.objects.len(), 4, "the input stays");
        let (v, t) = mesh(&a).unwrap();
        assert!((area(&v, &t) - 35.0).abs() < 1e-9, "{}", area(&v, &t));
        assert!(v.contains(&[4.5, 4.5, 1.0]), "the point is a vertex");
        for c in [
            [0.0, 0.0, 0.0],
            [6.0, 6.0, 0.0],
            [2.0, 2.0, 0.0],
            [3.0, 3.0, 0.0],
        ] {
            assert!(v.contains(&c), "{c:?} is a vertex");
        }
        typed(&mut a, "Undo\n");
        assert!(mesh(&a).is_none());
    }

    /// A circle boundary: sampled within AngleTolerance, every vertex on the circle or
    /// inside it; a smaller tolerance gives more samples on the circle.
    #[test]
    fn a_circle_is_sampled_by_the_angle_tolerance() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let run = |a: &mut App, angle: &str| {
            a.scene.selected = vec![0];
            typed(a, &format!("{CMD}\n{angle}\n\n"));
            let (v, t) = mesh(a).unwrap();
            assert!(
                v.iter().all(|p| p[0].hypot(p[1]) < 5.0 + 1e-9),
                "on or in the circle"
            );
            let on = v
                .iter()
                .filter(|p| (p[0].hypot(p[1]) - 5.0).abs() < 1e-9)
                .count();
            let got = area(&v, &t);
            typed(a, "Undo\n");
            (on, got)
        };
        let (coarse, area_c) = run(&mut a, "AngleTolerance=10");
        let (fine, area_f) = run(&mut a, "AngleTolerance=2");
        assert!(fine > coarse, "{fine} > {coarse}");
        let pi25 = std::f64::consts::PI * 25.0;
        assert!(area_c < area_f && area_f < pi25, "{area_c} {area_f}");
        assert!((area_f - pi25).abs() / pi25 < 1e-3, "{area_f}");
    }

    /// Crossing curves and an open hole pick are refused by name; StartingSurface and
    /// TrimBack=No say they are not implemented yet.
    #[test]
    fn refusals_say_why() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,4,0\n0,4,0\n0,0,0\n");
        typed(&mut a, "Line\n-1,2,0\n5,2,0\n");
        let line = a.scene.doc.objects[1].id_string();
        a.scene.selected = vec![0, 1];
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\nStartingSurface\nTrimBack=No\n\n"));
        let t = said(&a);
        assert!(
            t.contains(
                "StartingSurface (a reference surface shaping the mesh) is not implemented yet"
            ),
            "{t}"
        );
        assert!(
            t.contains("TrimBack=No (the untrimmed base rectangle) is not implemented yet"),
            "{t}"
        );
        assert!(t.contains("the curves cross each other"), "{t}");
        assert_eq!(undos(&a), before);
        a.scene.selected = vec![0];
        typed(&mut a, &format!("{CMD}\n{line}\n"));
        assert!(
            said(&a).contains("is not a closed curve; not a hole"),
            "{}",
            said(&a)
        );
    }
}
