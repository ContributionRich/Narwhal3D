// SPDX-License-Identifier: GPL-3.0-or-later
//! Convert, run by the host itself (NEW in the native host; `shape_cmds` routes its object
//! pick and option line here): each picked curve is replaced by (or, DeleteInput=No,
//! joined by) a polyline of exact line segments through points ON the curve. Changing the
//! curve's structure to lines is the command's purpose, so the result is a named
//! approximation and the report gives its largest measured deviation and segment count.
//!
//! The segments: every span of the curve (between distinct knots) is split in half until
//! each segment's chord is within Tolerance of the curve at 16 evenly spaced interior
//! samples, within AngleTolerance of the curve tangent at both ends (0: no angle limit) and
//! no longer than MaxLength (0: no limit); MinLength (0: no limit) stops the splitting of
//! shorter segments. A degree-1 curve therefore converts exactly onto its own corners.
//!
//! Output=Arcs (reference help: "converts the curve to arc segments; sections that are
//! nearly straight are converted to straight-line segments"): each span is split in half
//! until the exact circular arc through the piece's ends and its middle point (on the
//! curve) is within Tolerance of the curve at 16 interior samples, and within
//! AngleTolerance of its tangents at both ends; a piece whose middle point is within
//! 1e-3 Tolerance of its chord is a line. The result is ONE exact degree-2 rational
//! curve of the arcs and lines, joined at double knots (no polyline).
//!
//! OURS (intended, reported): SimplifyInput=Yes, OutputLayer and SubCrv are
//! not implemented yet; DeleteInput starts at Yes, AngleTolerance at 0, MinLength and
//! MaxLength at 0, all kept for the next run; Tolerance starts each run at the document
//! tolerance. All curves of a run are ONE Undo record; a non-curve refuses the run by name.
use super::curves1::approx_deviation;
use super::App;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;

/// Options kept between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    /// Output=Arcs (else Lines).
    pub arcs: bool,
    pub delete_input: bool,
    /// Degrees; 0 is no limit.
    pub angle: f64,
    pub min_length: f64,
    pub max_length: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            arcs: false,
            delete_input: true,
            angle: 0.0,
            min_length: 0.0,
            max_length: 0.0,
        }
    }
}

fn py_g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

/// The option list shown in both prompts.
pub(super) fn options(s: &Sticky, tolerance: f64) -> String {
    format!(
        "( Output={}  SimplifyInput=No  DeleteInput={}  AngleTolerance={}  Tolerance={}  \
         MinLength={}  MaxLength={} )",
        if s.arcs { "Arcs" } else { "Lines" },
        if s.delete_input { "Yes" } else { "No" },
        py_g(s.angle),
        py_g(tolerance),
        py_g(s.min_length),
        py_g(s.max_length)
    )
}

/// Applies one option word, or says why not.
pub(super) fn set_option(
    word: &str,
    s: &mut Sticky,
    tolerance: &mut Option<f64>,
) -> Result<(), String> {
    let (name, value) = match word.split_once('=') {
        Some((n, v)) => (n.trim(), v.trim()),
        None => (word, ""),
    };
    let lower = value.to_ascii_lowercase();
    let non_negative = |what: &str| match value.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err(format!("{what} must be zero or a positive number")),
    };
    match name.to_ascii_lowercase().as_str() {
        "output" => match lower.as_str() {
            "lines" | "" => s.arcs = false,
            "arcs" => s.arcs = true,
            _ => return Err("Output is Lines or Arcs".into()),
        },
        "simplifyinput" => match lower.as_str() {
            "no" | "n" => {}
            _ => return Err("SimplifyInput=Yes is not implemented yet".into()),
        },
        "deleteinput" => match lower.as_str() {
            "" => s.delete_input = !s.delete_input,
            "yes" | "y" => s.delete_input = true,
            "no" | "n" => s.delete_input = false,
            _ => return Err("DeleteInput is Yes or No".into()),
        },
        "angletolerance" => match non_negative("AngleTolerance")? {
            v if v < 90.0 => s.angle = v,
            _ => return Err("AngleTolerance must be below 90 degrees".into()),
        },
        "tolerance" => match value.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => *tolerance = Some(v),
            _ => return Err("Tolerance must be a positive number".into()),
        },
        "minlength" => s.min_length = non_negative("MinLength")?,
        "maxlength" => s.max_length = non_negative("MaxLength")?,
        "outputlayer" => return Err("OutputLayer is not implemented yet".into()),
        "subcrv" => return Err("SubCrv is not implemented yet".into()),
        _ => return Err(format!("\"{word}\" is not an option")),
    }
    Ok(())
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The distance of `q` from the segment `a`-`b`.
fn seg_dist(q: P3, a: P3, b: P3) -> f64 {
    let d = sub(b, a);
    let l2 = dot(d, d);
    let t = if l2 > 0.0 {
        (dot(sub(q, a), d) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    norm(sub(q, [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t]))
}

/// The angle (degrees) between `u` and `v`; 0 when either has no length.
fn angle(u: P3, v: P3) -> f64 {
    let (lu, lv) = (norm(u), norm(v));
    if lu <= 0.0 || lv <= 0.0 {
        return 0.0;
    }
    (dot(u, v) / (lu * lv)).clamp(-1.0, 1.0).acos().to_degrees()
}

/// Interior samples per segment for the deviation measure.
const SAMPLES: usize = 16;
/// Halvings of one span at most.
const MAX_DEPTH: u32 = 24;

/// The converted polyline's points (on the curve) and its largest measured deviation.
pub(super) fn to_lines(c: &Nurbs, tolerance: f64, s: &Sticky) -> Result<(Vec<P3>, f64), String> {
    let (t0, t1) = c.domain();
    let (_, knots) = c.degree_and_knots();
    let mut breaks: Vec<f64> = vec![t0];
    for &k in knots {
        if k > *breaks.last().unwrap() && k < t1 {
            breaks.push(k);
        }
    }
    breaks.push(t1);
    let mut pts = vec![c.point(t0)];
    let mut worst = 0.0_f64;
    for w in breaks.windows(2) {
        let mut stack = vec![(w[0], w[1], 0u32)];
        // Depth-first, left half first: the points come out in order.
        while let Some((a, b, depth)) = stack.pop() {
            let (pa, pb) = (c.point(a), c.point(b));
            let chord = sub(pb, pa);
            let dev = (1..=SAMPLES)
                .map(|i| {
                    let t = a + (b - a) * i as f64 / (SAMPLES + 1) as f64;
                    seg_dist(c.point(t), pa, pb)
                })
                .fold(0.0, f64::max);
            let bent = s.angle > 0.0 && {
                let ta = c.point_and_tangent(a)[1];
                let tb = c.point_and_tangent(b)[1];
                angle(ta, chord) > s.angle || angle(tb, chord) > s.angle
            };
            let long = s.max_length > 0.0 && norm(chord) > s.max_length;
            let short = s.min_length > 0.0 && norm(chord) <= s.min_length;
            let ok = dev <= tolerance && !bent && !long;
            if ok || short || depth >= MAX_DEPTH {
                if !ok && !short {
                    return Err(format!("no polyline within {} was found", py_g(tolerance)));
                }
                worst = worst.max(dev);
                pts.push(pb);
            } else {
                let m = 0.5 * (a + b);
                stack.push((m, b, depth + 1));
                stack.push((a, m, depth + 1));
            }
        }
    }
    // A closed curve gives a closed polyline: its end is its start, exactly.
    let first = pts[0];
    if let Some(last) = pts.last_mut() {
        if norm(sub(*last, first)) <= 1e-6 * tolerance {
            *last = first;
        }
    }
    Ok((pts, worst))
}

/// One piece of an Output=Arcs result: its end, and the exact arc's middle control point
/// with its weight (a line: the chord's midpoint, weight 1).
struct Piece {
    mid: P3,
    weight: f64,
    end: P3,
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: P3, k: f64) -> P3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

/// The circle through `a`, `m`, `b`: its centre and radius, and the arc's middle control
/// point and weight for the arc from `a` through `m` to `b`. `None`: no circle (straight)
/// or an arc of 160 degrees or more (split further).
fn arc3(a: P3, m: P3, b: P3) -> Option<(P3, f64, P3, f64)> {
    let (u, v) = (sub(a, m), sub(b, m));
    let n = cross(u, v);
    let nn = dot(n, n);
    if nn <= 1e-30 * dot(u, u) * dot(v, v) {
        return None;
    }
    // Circumcentre of the triangle a, m, b.
    let c = add(
        m,
        scale(
            add(scale(cross(n, u), dot(v, v)), scale(cross(v, n), dot(u, u))),
            0.5 / nn,
        ),
    );
    let r = norm(sub(a, c));
    let h = scale(add(a, b), 0.5);
    let toward = sub(h, c);
    // The arc's middle is on the side of the chord where `m` is.
    let side = dot(sub(m, h), toward);
    let dir = if norm(toward) <= 1e-12 * r {
        let d = sub(m, c);
        scale(d, 1.0 / norm(d))
    } else if side >= 0.0 {
        scale(toward, 1.0 / norm(toward))
    } else {
        scale(toward, -1.0 / norm(toward))
    };
    let mid = add(c, scale(dir, r));
    let half = angle(sub(a, c), sub(mid, c));
    if half.is_nan() || half >= 80.0 {
        return None;
    }
    let w = half.to_radians().cos();
    Some((c, r, add(c, scale(dir, r / w)), w))
}

/// Output=Arcs: the exact arcs and lines through points ON the curve, as one degree-2
/// rational curve, with the number of arcs, of lines and the largest measured deviation.
pub(super) fn to_arcs(
    c: &Nurbs,
    tolerance: f64,
    s: &Sticky,
) -> Result<(crate::document::NurbsCurve, usize, usize, f64), String> {
    let (t0, t1) = c.domain();
    let (_, knots) = c.degree_and_knots();
    let mut breaks: Vec<f64> = vec![t0];
    for &k in knots {
        if k > *breaks.last().unwrap() && k < t1 {
            breaks.push(k);
        }
    }
    breaks.push(t1);
    let start = c.point(t0);
    let mut pieces: Vec<Piece> = Vec::new();
    let (mut arcs, mut lines, mut worst) = (0, 0, 0.0_f64);
    for w in breaks.windows(2) {
        let mut stack = vec![(w[0], w[1], 0u32)];
        while let Some((ta, tb, depth)) = stack.pop() {
            let (pa, pb) = (c.point(ta), c.point(tb));
            let pm = c.point(0.5 * (ta + tb));
            let chord = sub(pb, pa);
            let samples =
                (1..=SAMPLES).map(|i| c.point(ta + (tb - ta) * i as f64 / (SAMPLES + 1) as f64));
            let straight = seg_dist(pm, pa, pb) <= 1e-3 * tolerance;
            let fit = if straight { None } else { arc3(pa, pm, pb) };
            let (dev, ends, piece) = match fit {
                Some((centre, r, mid, weight)) => {
                    let dev = samples
                        .map(|q| (norm(sub(q, centre)) - r).abs())
                        .fold(0.0, f64::max);
                    // The arc's tangents at its ends run toward the middle control point.
                    let ends = [sub(mid, pa), sub(pb, mid)];
                    (
                        dev,
                        ends,
                        Piece {
                            mid,
                            weight,
                            end: pb,
                        },
                    )
                }
                None if straight => {
                    let dev = samples.map(|q| seg_dist(q, pa, pb)).fold(0.0, f64::max);
                    let mid = scale(add(pa, pb), 0.5);
                    (
                        dev,
                        [chord, chord],
                        Piece {
                            mid,
                            weight: 1.0,
                            end: pb,
                        },
                    )
                }
                None => (
                    f64::INFINITY,
                    [chord, chord],
                    Piece {
                        mid: pm,
                        weight: 1.0,
                        end: pb,
                    },
                ),
            };
            let bent = s.angle > 0.0 && {
                let ta_ = c.point_and_tangent(ta)[1];
                let tb_ = c.point_and_tangent(tb)[1];
                angle(ta_, ends[0]) > s.angle || angle(tb_, ends[1]) > s.angle
            };
            let long = s.max_length > 0.0 && norm(chord) > s.max_length;
            let short = s.min_length > 0.0 && norm(chord) <= s.min_length && dev.is_finite();
            let ok = dev <= tolerance && !bent && !long;
            if ok || short || depth >= MAX_DEPTH {
                if !ok && !short {
                    return Err(format!("no arcs within {} were found", py_g(tolerance)));
                }
                worst = worst.max(dev);
                if piece.weight == 1.0 && fit.is_none() {
                    lines += 1;
                } else {
                    arcs += 1;
                }
                pieces.push(piece);
            } else {
                let m = 0.5 * (ta + tb);
                stack.push((m, tb, depth + 1));
                stack.push((ta, m, depth + 1));
            }
        }
    }
    // A closed curve stays closed exactly.
    if let Some(last) = pieces.last_mut() {
        if norm(sub(last.end, start)) <= 1e-6 * tolerance {
            last.end = start;
        }
    }
    let mut cvs = Vec::with_capacity(4 * (2 * pieces.len() + 1));
    let mut push = |p: P3, w: f64| cvs.extend_from_slice(&[p[0] * w, p[1] * w, p[2] * w, w]);
    push(start, 1.0);
    let mut knots = vec![0.0, 0.0];
    for (k, p) in pieces.iter().enumerate() {
        push(p.mid, p.weight);
        push(p.end, 1.0);
        let t = (k + 1) as f64;
        knots.extend([t, t]);
    }
    let curve = crate::document::NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    };
    Ok((curve, arcs, lines, worst))
}

impl App {
    /// Converts the curves `names` (display names) to polylines. `Ok`: the report lines.
    pub(super) fn convert_curves(
        &mut self,
        names: &[String],
        s: Sticky,
        tolerance: f64,
    ) -> Result<Vec<String>, String> {
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        let mut lines = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                return Err(format!("no object named '{n}'"));
            };
            let id = o.id;
            let label = self.label_of(hd::Id(id));
            let Geometry::Curve(c) = &o.geometry else {
                return Err(format!("'{label}' is not a curve"));
            };
            let nurbs = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .ok_or_else(|| format!("'{label}' could not be measured"))?;
            if s.arcs {
                let (curve, arcs, straight, dev) =
                    to_arcs(&nurbs, tolerance, &s).map_err(|e| format!("'{label}': {e}"))?;
                let plural =
                    |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
                lines.push(format!(
                    "Convert: {label}: {} and {}; {}",
                    plural(arcs, "arc segment"),
                    plural(straight, "line segment"),
                    approx_deviation(dev)
                ));
                made.push((id, Geometry::Curve(curve)));
                continue;
            }
            let (pts, dev) =
                to_lines(&nurbs, tolerance, &s).map_err(|e| format!("'{label}': {e}"))?;
            lines.push(format!(
                "Convert: {label}: {} line segment{}; {}",
                pts.len() - 1,
                if pts.len() == 2 { "" } else { "s" },
                approx_deviation(dev)
            ));
            made.push((id, Geometry::Curve(crate::geom::polyline(&pts))));
        }
        if s.delete_input {
            let keep = self.selection_names();
            let done = self
                .history
                .modify_each(&mut self.scene.doc, names, |id, g| {
                    let planned = made.iter().find(|(i, _)| i == id).expect("planned");
                    *g = planned.1.clone();
                    Ok(())
                });
            self.scene.rebuild();
            self.select_names(&keep);
            done?;
        } else {
            let layers = made
                .iter()
                .map(|(id, _)| self.layer_id_of(hd::Id(*id)))
                .collect();
            let geometry = made.into_iter().map(|(_, g)| g).collect();
            self.add_named("Polyline", geometry, layers)?;
            self.scene.selected.clear();
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::NurbsCurve;

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
    }
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    /// The corner points of a degree-1 curve.
    fn corners(c: &NurbsCurve) -> Vec<P3> {
        assert_eq!(c.order, 2, "a polyline");
        c.cvs
            .chunks(4)
            .map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
            .collect()
    }

    /// A circle of radius 5 at tolerance 0.01: every corner ON the circle, every segment
    /// within the tolerance of the arc it replaces (the sagitta), closed; ONE Undo record
    /// keeps the identity and restores the exact circle.
    #[test]
    fn a_circle_becomes_a_polyline_within_tolerance_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let whole = curve(&a, 0);
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "Convert\n");
        assert!(
            said(&a, "DeleteInput=Yes  AngleTolerance=0  Tolerance=0.01"),
            "{}",
            log(&a)
        );
        typed(&mut a, "\n");
        assert!(a.shapec.is_none(), "{}", log(&a));
        assert!(
            said(&a, "line segments; approximate: largest deviation "),
            "{}",
            log(&a)
        );
        assert_eq!(a.scene.doc.objects[0].id, id, "identity kept");
        let p = corners(&curve(&a, 0));
        assert!(p.len() > 8, "{}", p.len());
        assert_eq!(p.first(), p.last(), "closed");
        for w in p.windows(2) {
            let r = (w[0][0].powi(2) + w[0][1].powi(2)).sqrt();
            assert!((r - 5.0).abs() < 1e-9, "on the circle: {r}");
            let half = 0.5 * norm(sub(w[1], w[0]));
            let sagitta = 5.0 - (25.0 - half * half).sqrt();
            // The deviation is measured at samples: allow 1 % between them.
            assert!(sagitta <= 0.0101, "{sagitta}");
        }
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), whole);
    }

    /// A polyline converts exactly onto its own corners; MaxLength splits long segments;
    /// DeleteInput=No keeps the input and adds the result in ONE Undo record.
    #[test]
    fn a_polyline_keeps_its_corners_and_max_length_splits() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n");
        let src = curve(&a, 0);
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "Convert\nDeleteInput=No\n\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", log(&a));
        assert_eq!(curve(&a, 0), src, "the input stays");
        assert_eq!(
            corners(&curve(&a, 1)),
            vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0]]
        );
        assert!(
            said(&a, "2 line segments; approximate: largest deviation 0"),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n + 1);
        a.scene.selected = vec![0];
        typed(&mut a, "Convert\nMaxLength=1.5\n\n");
        let p = corners(&curve(&a, 2));
        assert_eq!(p.len(), 4 + 2 + 1, "{p:?}");
        assert!(p.windows(2).all(|w| norm(sub(w[1], w[0])) <= 1.5));
    }

    /// AngleTolerance limits the turn at each corner; a tighter tolerance makes more segments.
    #[test]
    fn angle_and_tolerance_control_the_segments() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let c = curve(&a, 0);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let loose = to_lines(&n, 1.0, &Sticky::default()).unwrap().0.len();
        let tight = to_lines(&n, 0.001, &Sticky::default()).unwrap().0.len();
        assert!(tight > loose, "{tight} {loose}");
        let s = Sticky {
            angle: 2.0,
            ..Sticky::default()
        };
        let (p, _) = to_lines(&n, 1.0, &s).unwrap();
        for w in p.windows(3) {
            let turn = angle(sub(w[1], w[0]), sub(w[2], w[1]));
            assert!(turn <= 4.0 + 1e-9, "{turn}");
        }
    }

    /// Unimplemented and bad options are reported and the command keeps running; a
    /// non-curve refuses the whole run by name, nothing changed.
    #[test]
    fn refusals_change_nothing() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        typed(&mut a, "Point\n1,1,0\n");
        let n = undos(&a);
        let whole = curve(&a, 0);
        a.scene.selected = vec![0, 1];
        typed(
            &mut a,
            "Convert\nOutput=Round\nSimplifyInput=Yes\nTolerance=0\nFoo\n",
        );
        assert!(said(&a, "Output is Lines or Arcs"), "{}", log(&a));
        assert!(said(&a, "SimplifyInput=Yes is not implemented yet"));
        assert!(said(&a, "Tolerance must be a positive number"));
        assert!(said(&a, "\"Foo\" is not an option"));
        assert!(a.shapec.is_some());
        typed(&mut a, "\n");
        assert!(said(&a, "is not a curve; nothing changed"), "{}", log(&a));
        assert_eq!(undos(&a), n);
        assert_eq!(curve(&a, 0), whole);
    }

    /// Reference help: Output=Arcs converts to arc segments, nearly straight sections to
    /// lines. A circle is four exact quarter arcs (every point of the result at radius 5);
    /// a polyline stays lines; one Undo record.
    #[test]
    fn output_arcs_makes_exact_arcs_and_lines() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "Convert\nOutput=Arcs\n");
        assert!(said(&a, "( Output=Arcs  SimplifyInput=No"), "{}", log(&a));
        typed(&mut a, "\n");
        assert!(
            said(&a, "4 arc segments and 0 line segments"),
            "{}",
            log(&a)
        );
        let c = curve(&a, 0);
        assert_eq!((c.order, c.rational, c.cvs.len() / 4), (3, true, 9));
        let nurbs = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = nurbs.domain();
        for i in 0..=400 {
            let p = nurbs.point(t0 + (t1 - t0) * i as f64 / 400.0);
            let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((r - 5.0).abs() < 1e-9, "exact arc: radius {r}");
        }
        assert_eq!(undos(&a), n + 1);
        // A polyline (Output=Arcs is kept for the next run): its straight spans stay lines.
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n");
        let k = a.scene.doc.objects.len() - 1;
        a.scene.selected = vec![k as u32];
        typed(&mut a, "Convert\n\n");
        assert!(
            said(&a, "0 arc segments and 2 line segments"),
            "{}",
            log(&a)
        );
        let c = curve(&a, k);
        let nurbs = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        assert_eq!(nurbs.point(nurbs.domain().1), [4.0, 3.0, 0.0]);
    }

    /// A free-form curve converts to arcs within the tolerance at every sample.
    #[test]
    fn output_arcs_follows_a_free_form_curve_within_tolerance() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n3,4,0\n6,-2,0\n10,3,0\n\n");
        let src = curve(&a, 0);
        let input = Nurbs::new(src.order, &src.knots, &src.cvs, src.rational).unwrap();
        let s = Sticky {
            arcs: true,
            ..Sticky::default()
        };
        let (out, arcs, _, dev) = to_arcs(&input, 0.01, &s).unwrap();
        assert!(arcs > 2 && dev <= 0.01, "{arcs} {dev}");
        let got = Nurbs::new(out.order, &out.knots, &out.cvs, out.rational).unwrap();
        let (g0, g1) = got.domain();
        let (i0, i1) = input.domain();
        assert_eq!(got.point(g0), input.point(i0));
        let end = got.point(g1);
        assert!(norm(sub(end, input.point(i1))) < 1e-12);
        // Every point of the arcs is near the curve (dense nearest search).
        let dense: Vec<P3> = (0..=4000)
            .map(|i| input.point(i0 + (i1 - i0) * i as f64 / 4000.0))
            .collect();
        for i in 0..=300 {
            let p = got.point(g0 + (g1 - g0) * i as f64 / 300.0);
            let d = dense
                .iter()
                .map(|q| norm(sub(*q, p)))
                .fold(f64::MAX, f64::min);
            assert!(d < 0.02, "{d}");
        }
    }
}
