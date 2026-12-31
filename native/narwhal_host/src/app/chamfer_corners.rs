//! SPDX-License-Identifier: GPL-3.0-or-later
//! ChamferCorners (#1840): every corner of each picked polyline gets an exact straight
//! chamfer, `Distance1` back along the segment coming in and `Distance2` on along the
//! segment going out (in the curve's direction). The result is one polyline, open or
//! closed as the input was; every new vertex lies on an input segment, so a planar curve
//! stays in its plane.
//!
//! A corner whose distances do not fit on its segments (with the neighbouring chamfers)
//! is refused by name and stays sharp; the other corners are still chamfered.
//!
//! OURS: both distances default to 1; a vertex where the curve goes straight on is not a
//! corner; curves with curved segments (degree above 1) are refused as not implemented
//! yet; the wording; one Undo step for the run, none when nothing changes.
use super::*;

/// The two distances, asked in turn after the curves are picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    pub d1: f64,
    pub d2: f64,
    /// 0: asking Distance1, 1: asking Distance2.
    pub step: u8,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            d1: 1.0,
            d2: 1.0,
            step: 0,
        }
    }
}

impl Session {
    pub fn prompt(&self, picked: bool) -> &'static str {
        match (picked, self.step) {
            (false, _) => "Select polylines to chamfer:",
            (true, 0) => "First chamfer distance (Enter keeps Distance1):",
            _ => "Second chamfer distance (Enter keeps Distance2):",
        }
    }

    pub fn options(&self) -> Vec<String> {
        let g = narwhal_pure_core::coords_message::py_format_g;
        vec![
            format!("Distance1={}", g(self.d1)),
            format!("Distance2={}", g(self.d2)),
        ]
    }

    /// `Distance1=<d>` or `Distance2=<d>`.
    pub fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let d = value
            .as_deref()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|d| d.is_finite() && *d > 0.0)
            .ok_or("ChamferCorners: the distance must be a number above zero")?;
        if opt.eq_ignore_ascii_case("Distance1") {
            self.d1 = d;
        } else if opt.eq_ignore_ascii_case("Distance2") {
            self.d2 = d;
        } else {
            return Err(format!("ChamferCorners: unknown option {opt}"));
        }
        Ok(())
    }
}

/// The result of chamfering one polyline.
#[derive(Debug, PartialEq)]
pub(super) struct Chamfered {
    pub points: Vec<P3>,
    /// The corners that did not fit, as their vertex.
    pub refused: Vec<P3>,
    pub done: usize,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn norm(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn along(p: P3, d: P3, s: f64) -> P3 {
    [p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]
}

/// Chamfers the corners of the polyline `pts` (closed when its ends coincide).
pub(super) fn chamfer(pts: &[P3], d1: f64, d2: f64) -> Chamfered {
    let eps = 1e-12;
    let closed = pts.len() > 3 && norm(sub(pts[0], pts[pts.len() - 1])) <= eps;
    let v: Vec<P3> = if closed {
        pts[..pts.len() - 1].to_vec()
    } else {
        pts.to_vec()
    };
    let n = v.len();
    let seg = |i: usize| (v[i], v[(i + 1) % n]); // segment i: v[i] -> v[i+1]
    let len = |i: usize| norm(sub(seg(i).1, seg(i).0));
    let corners: Vec<usize> = if closed {
        (0..n).collect()
    } else {
        (1..n - 1).collect()
    };
    // used[i] = [taken at the start of segment i, taken at its end]
    let mut used = vec![[0.0f64; 2]; n];
    let mut ok = vec![false; n];
    let mut refused = Vec::new();
    for &i in &corners {
        let (inc, out) = ((i + n - 1) % n, i % n);
        let (li, lo) = (len(inc), len(out));
        let (ui, uo) = (sub(v[i], v[inc]), sub(v[(i + 1) % n], v[i]));
        if li <= eps || lo <= eps {
            continue;
        }
        let (ui, uo) = (
            [ui[0] / li, ui[1] / li, ui[2] / li],
            [uo[0] / lo, uo[1] / lo, uo[2] / lo],
        );
        let cross = [
            ui[1] * uo[2] - ui[2] * uo[1],
            ui[2] * uo[0] - ui[0] * uo[2],
            ui[0] * uo[1] - ui[1] * uo[0],
        ];
        if norm(cross) <= 1e-12 && ui[0] * uo[0] + ui[1] * uo[1] + ui[2] * uo[2] > 0.0 {
            continue; // straight on: not a corner
        }
        let fits =
            d1 + used[inc][0] <= li * (1.0 + 1e-12) && d2 + used[out][1] <= lo * (1.0 + 1e-12);
        if fits {
            used[inc][1] = d1;
            used[out][0] = d2;
            ok[i] = true;
        } else {
            refused.push(v[i]);
        }
    }
    let mut points: Vec<P3> = Vec::new();
    let push = |p: P3, points: &mut Vec<P3>| {
        if points.last().is_none_or(|q| norm(sub(*q, p)) > eps) {
            points.push(p);
        }
    };
    for i in 0..n {
        if ok[i] {
            let (inc, out) = ((i + n - 1) % n, i);
            let ui = sub(v[i], v[inc]);
            let uo = sub(v[(i + 1) % n], v[i]);
            push(along(v[i], ui, -d1 / len(inc)), &mut points);
            push(along(v[i], uo, d2 / len(out)), &mut points);
        } else {
            push(v[i], &mut points);
        }
    }
    if closed {
        let first = points[0];
        if norm(sub(*points.last().unwrap(), first)) > eps {
            points.push(first);
        }
    }
    let done = ok.iter().filter(|&&b| b).count();
    Chamfered {
        points,
        refused,
        done,
    }
}

/// The vertices of a degree-1 curve whose weights are all equal, or `None`.
fn vertices(c: &NurbsCurve) -> Option<Vec<P3>> {
    if c.order != 2 || c.cvs.len() < 8 {
        return None;
    }
    let w0 = c.cvs[3];
    let pts: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| (h[3] == w0 && w0 != 0.0).then(|| [h[0] / h[3], h[1] / h[3], h[2] / h[3]]))
        .collect::<Option<_>>()?;
    Some(pts)
}

impl App {
    /// The object step answered.
    pub(super) fn chamfer_corners_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        self.scene.selected.clear();
        let r = self.crv_tool.as_mut().expect("running");
        r.set = ids;
        r.chamfer.step = 0;
        self.ask_curve_tool();
        quiet()
    }

    /// A typed distance (Enter keeps the one shown).
    pub(super) fn chamfer_corners_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let d = if text.is_empty() {
            if r.chamfer.step == 0 {
                r.chamfer.d1
            } else {
                r.chamfer.d2
            }
        } else {
            match text.parse::<f64>() {
                Ok(d) if d.is_finite() && d > 0.0 => d,
                Ok(_) => {
                    return self.curve_tool_say(
                        "ChamferCorners: the distance must be above zero".into(),
                        false,
                    )
                }
                Err(_) => return self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
            }
        };
        if r.chamfer.step == 0 {
            r.chamfer.d1 = d;
            r.chamfer.step = 1;
            self.ask_curve_tool();
            return quiet();
        }
        r.chamfer.d2 = d;
        let (ids, s) = (r.set.clone(), r.chamfer);
        self.chamfer_corners(&ids, s.d1, s.d2)
    }

    pub(super) fn chamfer_corners(&mut self, ids: &[hd::Id], d1: f64, d2: f64) -> Changed {
        const NAME: &str = "ChamferCorners";
        let g = narwhal_pure_core::coords_message::py_format_g;
        let (mut lines, mut skipped, mut corners) = (Vec::new(), 0, 0);
        let (mut names, mut new) = (Vec::new(), std::collections::HashMap::new());
        for &id in ids {
            let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
                skipped += 1;
                continue;
            };
            let label = self.label_of(id);
            let Some(pts) = vertices(&c) else {
                lines.push(format!(
                    "{NAME}: '{label}' has curved segments; chamfering them is not \
                     implemented yet; left as it is"
                ));
                continue;
            };
            let out = chamfer(&pts, d1, d2);
            for p in &out.refused {
                lines.push(format!(
                    "{NAME}: the corner at {},{},{} of '{label}' is left sharp: the \
                     distances do not fit on its segments",
                    g(p[0]),
                    g(p[1]),
                    g(p[2])
                ));
            }
            if out.done == 0 {
                continue;
            }
            corners += out.done;
            names.push(self.display_name(id).expect("listed"));
            new.insert(id.0, crate::geom::polyline(&out.points));
        }
        if skipped > 0 {
            lines.push(format!(
                "{NAME}: skipped {skipped} object(s) that are not curves"
            ));
        }
        if new.is_empty() {
            lines.push(format!("{NAME}: no corner chamfered; nothing changed"));
            return self.curve_tool_end(lines.join("\n"), false);
        }
        let edit = |id: &[u8; 16], g: &mut Geometry| {
            *g = Geometry::Curve(new.get(id).ok_or("the curve is gone")?.clone());
            Ok(())
        };
        let done = self.history.modify_each(&mut self.scene.doc, &names, edit);
        self.scene.rebuild();
        if let Err(e) = done {
            return self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false);
        }
        lines.push(format!(
            "{NAME}: chamfered {corners} corner(s) of {} curve(s)",
            new.len()
        ));
        self.curve_tool_end(lines.join("\n"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn length(p: &[P3]) -> f64 {
        p.windows(2).map(|w| norm(sub(w[1], w[0]))).sum()
    }

    fn curve(a: &App) -> NurbsCurve {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// A 10 x 10 square chamfered by 1 is 8 segments long 32 + 4 sqrt(2), closed, flat;
    /// one Undo gives the square back.
    #[test]
    fn chamfer_corners_of_a_square_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n10,0,0\n10,10,0\n0,10,0\nClose\n");
        let before = curve(&a);
        assert_eq!(before.cvs.len() / 4, 5, "a closed square");
        let id = a.scene.doc.objects[0].id_string();
        let steps = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0];
        typed(&mut a, "ChamferCorners\n1\n1\n");
        let _ = id;
        let c = curve(&a);
        let pts = vertices(&c).expect("a polyline");
        assert_eq!(pts.len(), 9, "8 segments, closed: {pts:?}");
        assert_eq!(pts[0], pts[8]);
        let want = 32.0 + 4.0 * 2f64.sqrt();
        assert!((length(&pts) - want).abs() < 1e-12, "{}", length(&pts));
        assert!(pts.iter().all(|p| p[2] == 0.0));
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.undo_count(), steps + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a), before);
    }

    /// A distance too long for a segment refuses that corner by name; the rest of the
    /// corners are still chamfered.
    #[test]
    fn chamfer_corners_refuses_a_corner_that_does_not_fit() {
        // An open Z: segments 10, 1, 10. Distance 2 fits the first corner only on its
        // incoming side; the 1-long middle segment cannot take 2.
        let out = chamfer(
            &[[0., 0., 0.], [10., 0., 0.], [10., 1., 0.], [20., 1., 0.]],
            2.0,
            0.5,
        );
        assert_eq!(out.done, 1, "{out:?}");
        assert_eq!(out.refused, vec![[10., 1., 0.]]);
        assert_eq!(
            out.points,
            vec![
                [0., 0., 0.],
                [8., 0., 0.],
                [10., 0.5, 0.],
                [10., 1., 0.],
                [20., 1., 0.]
            ]
        );
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n10,0,0\n10,1,0\n20,1,0\n\n");
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("ChamferCorners\n{id}\n2\n0.5\n"));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("the corner at 10,1,0 of"), "{t}");
        assert!(t.contains("is left sharp"), "{t}");
        assert!(t.contains("chamfered 1 corner(s) of 1 curve(s)"), "{t}");
    }

    /// A curve with arcs is refused as not implemented yet and left unchanged.
    #[test]
    fn chamfer_corners_refuses_curved_segments() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n3\n");
        let before = curve(&a);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("ChamferCorners\n{id}\n\n\n"));
        assert_eq!(curve(&a), before);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("not implemented yet"), "{t}");
    }
}
