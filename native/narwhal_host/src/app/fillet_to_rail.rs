// SPDX-License-Identifier: GPL-3.0-or-later
//! FilletSrfToRail (#1639): the fillet between two surfaces that touches the first one along
//! a given curve on it, the rail. `step_cmds` asks for the rail, the surface it lies on and
//! the second surface; the mathematics is `narwhal_pure_core::fillet_to_rail`.
//!
//! Two planar surfaces with straight edges and a straight rail parallel to the line where
//! they meet: every ball has the same radius, which the rail's place decides, so this is the
//! exact fillet of FilletSrf (`srf_fillet::corner_ext`): one rational face the kernel knows as
//! a CYLINDER. Everything else is ONE surface through the arcs of the balls: ruled and exact
//! where the first and the last arc give all others (the same corner after a trim, a cone),
//! else fitted along the rail and named approximate with its measured deviation.
//!
//! The ball may lie on either side of the first surface. Where only one side reaches the
//! second surface that one counts; else the contact nearer to the pick on the second surface,
//! or the smaller ball for a typed name (OURS).
//!
//! Trim=Yes cuts both surfaces at the contact curves and drops the part between them; what is
//! left keeps its layer. A contact curve that does not divide its surface is refused by name,
//! nothing changed. Straight-edged planes are cut only where the fillet is, as by FilletSrf.
//!
//! OURS (flagged): Trim starts as Yes, ExtendToEdges as No: the fillet is as long as the rail.
//! ExtendToEdges=Yes runs it along both surfaces as far as both go; for a fitted fillet it is
//! not implemented yet. Rails with corners and polysurfaces are refused by name.
use super::boolean_bg::{Build, Built};
use super::srf_fillet::{self, Cut, FilletCut};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::exact::Source;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::fillet_to_rail::{self as rail, Arc, Refusal};
use narwhal_pure_core::nearest::Nurbs;
use serde_json::{json, Value};

pub(super) const CMD: &str = "FilletSrfToRail";

pub(super) fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(super) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(super) fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn along(p: P3, d: P3, s: f64) -> P3 {
    [p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]
}
pub(super) fn unit(a: P3) -> Option<P3> {
    let l = len(a);
    (l > 1e-12).then(|| a.map(|v| v / l))
}

/// The options between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub extend: bool,
    pub trim: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            extend: false,
            trim: true,
        }
    }
}

/// `ExtendToEdges` or `Trim`, alone (it changes) or with `=Yes|No`: whether `word` was one.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    let flag = if key.eq_ignore_ascii_case("ExtendToEdges") {
        &mut s.extend
    } else if key.eq_ignore_ascii_case("Trim") {
        &mut s.trim
    } else {
        return Ok(false);
    };
    *flag = match value {
        None => !*flag,
        Some(v) if v.eq_ignore_ascii_case("Yes") => true,
        Some(v) if v.eq_ignore_ascii_case("No") => false,
        Some(_) => return Err(format!("{CMD}: {key} is Yes or No")),
    };
    Ok(true)
}

pub(super) fn options(s: &Sticky) -> String {
    let yes = |b| if b { "Yes" } else { "No" };
    format!("( ExtendToEdges={}  Trim={} )", yes(s.extend), yes(s.trim))
}

/// A picked surface: its exact shape and, if it is a plane with straight edges, that plane.
#[derive(Clone, Debug)]
pub(super) struct Side {
    pub source: Source,
    pub plane: Option<srf_fillet::Face>,
}

/// The two ends of the rail, if it is straight.
pub(super) fn straight(c: &NurbsCurve) -> Option<[P3; 2]> {
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let (a, b) = (*p.first()?, *p.last()?);
    let d = unit(sub(b, a))?;
    let small = 1e-9 * len(sub(b, a)).max(1.0);
    let on = |q: &P3| {
        let t = dot(sub(*q, a), d);
        len(sub(*q, along(a, d, t))) <= small && t >= -small && t <= len(sub(b, a)) + small
    };
    p.iter().all(on).then_some([a, b])
}

fn why(e: Refusal, what: &str) -> String {
    match e {
        Refusal::Unreachable => format!(
            "no ball that touches the first surface at the {what} touches the second surface"
        ),
        Refusal::Degenerate => {
            format!("the surfaces make no corner at the {what} (they touch or face each other)")
        }
        Refusal::TooFine => "the fillet would need too many control points".into(),
        Refusal::Invalid => "a surface or the rail could not be measured".into(),
    }
}

/// The arc of the side that counts: the only one there is, else the one whose contact is
/// nearer to `pick`, else the smaller ball.
fn choose(arcs: [Result<Arc, Refusal>; 2], pick: Option<P3>) -> Result<(f64, Arc), Refusal> {
    match arcs {
        [Ok(a), Ok(b)] => {
            let score = |x: &Arc| pick.map_or(x.radius, |p| len(sub(x.points[2], p)));
            Ok(if score(&a) <= score(&b) {
                (1.0, a)
            } else {
                (-1.0, b)
            })
        }
        [Ok(a), Err(_)] => Ok((1.0, a)),
        [Err(_), Ok(b)] => Ok((-1.0, b)),
        [Err(Refusal::Unreachable), Err(e)] | [Err(e), Err(_)] => Err(e),
    }
}

/// The exact fillet between two planes, where the straight rail `ends` is parallel to both:
/// `None` where it is not.
fn planar(
    ends: [P3; 2],
    a: &srf_fillet::Face,
    b: &srf_fillet::Face,
    pick: Option<P3>,
    s: Sticky,
) -> Option<Result<srf_fillet::Result2, String>> {
    let d = unit(sub(ends[1], ends[0]))?;
    if dot(d, b.n).abs() > 1e-9 {
        return None;
    }
    if !ends.iter().all(|p| a.contains(*p)) {
        return Some(Err("the rail does not lie on the first surface".into()));
    }
    let middle = along(ends[0], sub(ends[1], ends[0]), 0.5);
    let most = 1e4
        * ends
            .iter()
            .chain(&a.pts)
            .chain(&b.pts)
            .fold(1.0f64, |m, p| m.max(len(*p)));
    let mut nearest = |q: P3| Some((along(q, b.n, -dot(sub(q, b.pts[0]), b.n)), b.n));
    // Only a ball that touches the surface itself counts, not its plane beyond the edges.
    let mut side = |n: P3| {
        let r = rail::arc(middle, n, most, &mut nearest)?;
        match srf_fillet::span(b, r.points[2], d) {
            Ok(None) => Err(Refusal::Unreachable),
            _ => Ok(r),
        }
    };
    let arcs = [side(a.n), side(a.n.map(|v| -v))];
    let arc = match choose(arcs, pick) {
        Ok((_, arc)) => arc,
        Err(e) => return Some(Err(why(e, "rail"))),
    };
    let cut = Cut::Fillet(FilletCut {
        radius: arc.radius,
        g2: false,
        extend: false,
        between: (!s.extend).then_some(ends),
    });
    // The contacts lie on the sides to keep. The message names the command already.
    let made = srf_fillet::corner_ext(CMD, a, middle, b, arc.points[2], cut, false);
    let plain = |e: String| {
        let e = e
            .strip_prefix(&format!("{CMD}: "))
            .unwrap_or(&e)
            .to_string();
        e.strip_suffix(". Nothing was changed.")
            .map(str::to_string)
            .unwrap_or(e)
    };
    Some(made.map_err(plain))
}

/// How far a contact curve may be from its surface, and the fit from the arcs.
pub(super) fn fit_tolerance(document: f64) -> f64 {
    // OURS: a tenth of the document's, so that joined edges stay within it.
    (0.1 * document).min(1e-4)
}

/// One face through `rows` of homogeneous control points (`rows[i]` along the rail), degree
/// `rows.len() - 1` across and `degree` along, as `brep_data`. Where the
/// first and the last section are one, the kernel sews them to a seam.
pub(super) fn face(degree: usize, knots: &[f64], rows: &[Vec<[f64; 4]>]) -> Value {
    let across = rows.len() - 1;
    let flat: Vec<f64> = [vec![0.0; across], vec![1.0; across]].concat();
    let point = |h: &[f64; 4]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
    let edge = |h: Vec<[f64; 4]>, k: &[f64], degree: usize| {
        json!({"degree": degree, "poles": h.iter().map(point).collect::<Vec<_>>(),
            "weights": h.iter().map(|h| h[3]).collect::<Vec<_>>(), "knots": k,
            "periodic": false})
    };
    let last = rows[0].len() - 1;
    let section = |i: usize| edge(rows.iter().map(|r| r[i]).collect(), &flat, across);
    let row = |i: usize| edge(rows[i].clone(), knots, degree);
    let edges = [section(0), row(across), section(last), row(0)];
    let trims = json!([[0, false], [1, false], [2, true], [3, true]]);
    let poles: Vec<Vec<P3>> = rows.iter().map(|r| r.iter().map(point).collect()).collect();
    let weights: Vec<Vec<f64>> = rows
        .iter()
        .map(|r| r.iter().map(|h| h[3]).collect())
        .collect();
    json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
        "surface": {"degree_u": across, "degree_v": degree, "poles": poles, "weights": weights,
            "knots_u": flat, "knots_v": knots},
        "reversed": false, "loops": [{"outer": true, "trims": trims}]}]}})
}

/// The faces that cut a surface along its contact curve, row `row` of the fillet: strips
/// across the surface through that curve towards the centres of the balls, `wide` to either
/// side. An open curve's strips go on straight by `beyond` at both ends, so that one that
/// ends on the surface's edge crosses it.
pub(super) fn cutters(
    f: &rail::Fillet,
    row: usize,
    closed: bool,
    wide: f64,
    beyond: f64,
) -> Vec<Value> {
    // The weights of both contact rows are 1: `Arc` has them so.
    let side = |s: f64| -> Vec<[f64; 4]> {
        f.rows[row]
            .iter()
            .zip(&f.centres)
            .map(|(h, c)| {
                let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
                let to = unit(sub(*c, p)).unwrap_or_default();
                let q = along(p, to, s);
                [q[0], q[1], q[2], 1.0]
            })
            .collect()
    };
    let rows = [side(-wide), side(wide)];
    let mut out = vec![face(f.degree, &f.knots, &rows)];
    if closed {
        return out;
    }
    let p = |h: [f64; 4]| [h[0], h[1], h[2]];
    let (last, middle) = (rows[0].len() - 1, |i: usize| {
        let (a, b) = (p(rows[0][i]), p(rows[1][i]));
        along(a, sub(b, a), 0.5)
    });
    for (end, next) in [(0, 1), (last, last - 1)] {
        let Some(d) = unit(sub(middle(end), middle(next))) else {
            continue;
        };
        let strip: Vec<Vec<[f64; 4]>> = rows
            .iter()
            .map(|r| {
                let q = along(p(r[end]), d, beyond);
                vec![r[end], [q[0], q[1], q[2], 1.0]]
            })
            .collect();
        out.push(face(1, &[0.0, 1.0], &strip));
    }
    out
}

/// The surface `bytes` without the part at the corner: cut by `tools`, the piece at `drop`
/// left out.
pub(super) fn trimmed(
    bytes: &[u8],
    tools: Vec<Value>,
    drop: P3,
    which: &str,
) -> Result<Vec<u8>, String> {
    let tools: Vec<Vec<u8>> = tools
        .into_iter()
        .map(|t| crate::exact::brep_bytes(&Source::Recipe(t.to_string())))
        .collect::<Result<_, _>>()?;
    let tools: Vec<&[u8]> = tools.iter().map(Vec::as_slice).collect();
    let mut left = match hd::Document::split_exact(bytes, &tools, drop) {
        Ok(left) => left,
        Err(e) if e.to_string().starts_with("refused") => Vec::new(),
        Err(e) => return Err(e.to_string()),
    };
    match (left.pop(), left.is_empty()) {
        (Some(one), true) => Ok(one),
        _ => Err(format!(
            "the contact curve does not divide the {which} surface in two; use Trim=No"
        )),
    }
}

/// The fillet through the arcs of the balls: its face, its largest deviation where it is
/// approximate, and what is left of both surfaces (`trim`).
struct Fitted {
    face: Value,
    deviation: Option<f64>,
    trimmed: Vec<Vec<u8>>,
}

fn fitted(
    c: &NurbsCurve,
    sides: [&Source; 2],
    pick: Option<P3>,
    trim: bool,
    document: f64,
) -> Result<Fitted, String> {
    let bytes = [
        crate::exact::brep_bytes(sides[0])?,
        crate::exact::brep_bytes(sides[1])?,
    ];
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or("the rail has invalid data")?;
    let (t0, t1) = n.domain();
    let inside = |t: &f64| (t0..=t1).contains(t);
    let mut breaks: Vec<f64> = c.knots.iter().copied().filter(inside).collect();
    breaks.dedup();
    let mut most = 1.0f64;
    for ((s, bytes), which) in sides.iter().zip(&bytes).zip(["first", "second"]) {
        if crate::exact::inspect_brep(bytes)?.face_count != 1 {
            return Err(format!(
                "the {which} surface has more than one face (polysurfaces are not implemented \
                 yet)"
            ));
        }
        let (lo, hi) = crate::exact::tight_bounds(s)?;
        most = most.max(1e2 * len(sub(hi, lo)));
    }
    let frame = |bytes: &[u8], q: P3| {
        let [foot, _, _, n] = crate::exact::nearest_face_frame(bytes, q).ok()??;
        Some((foot, unit(n)?))
    };
    let mut off = 0.0f64;
    let mut at = |t: f64, side: f64| {
        let p = n.point(t);
        let (foot, m) = frame(&bytes[0], p).ok_or(Refusal::Invalid)?;
        off = off.max(len(sub(foot, p)));
        rail::arc(p, m.map(|v| v * side), most, &mut |q| frame(&bytes[1], q))
    };
    let mid = 0.5 * (t0 + t1);
    let both = [at(mid, 1.0), at(mid, -1.0)];
    let chosen = choose(both, pick);
    let made = chosen.map(|(side, middle)| {
        let made = rail::surface(&breaks, fit_tolerance(document), &mut |t| at(t, side));
        (middle, made)
    });
    if off > document {
        return Err("the rail does not lie on the first surface".into());
    }
    let (middle, made) = made.map_err(|e| why(e, "middle of the rail"))?;
    let made = made.map_err(|e| why(e, "whole rail"))?;
    let (a, b) = (n.point(t0), n.point(t1));
    let closed = len(sub(a, b)) <= 1e-9 * len(a).max(1.0);
    let mut left = Vec::new();
    if trim {
        for (k, which) in [(0, "first"), (2, "second")] {
            let tools = cutters(&made, k, closed, 0.1 * middle.radius, 10.0 * document);
            // On the corner's side of the contact, along the surface.
            let p = middle.points[k];
            let drop = along(p, sub(middle.points[1], p), 0.05);
            left.push(trimmed(&bytes[k / 2], tools, drop, which)?);
        }
    }
    Ok(Fitted {
        face: face(made.degree, &made.knots, &made.rows),
        deviation: (made.degree > 1).then_some(made.deviation),
        trimmed: left,
    })
}

/// The whole build (on a worker in a live session); refusals leave everything as it is.
fn built(
    c: &NurbsCurve,
    names: [String; 2],
    sides: [Side; 2],
    pick: Option<P3>,
    s: Sticky,
    document: f64,
    color: [u8; 4],
) -> Result<Built, String> {
    let fail = |e: String| format!("{e}. Nothing was changed.");
    let planes = match (straight(c), &sides[0].plane, &sides[1].plane) {
        (Some(ends), Some(a), Some(b)) => planar(ends, a, b, pick, s),
        _ => None,
    };
    let mut made = Vec::new();
    let mut deviation = None;
    match planes {
        Some(r) => {
            let r = r.map_err(fail)?;
            if s.trim {
                for t in r.trimmed {
                    made.push(super::exact_solid(CMD, t)?);
                }
            }
            made.push(super::exact_solid(CMD, r.face)?);
        }
        None if s.extend => {
            return Err(fail(
                "ExtendToEdges=Yes is not implemented yet except for two planar surfaces with \
                 straight edges and a straight rail parallel to both"
                    .into(),
            ))
        }
        None => {
            let sources = [&sides[0].source, &sides[1].source];
            let r = fitted(c, sources, pick, s.trim, document).map_err(fail)?;
            made.extend(
                r.trimmed
                    .into_iter()
                    .map(|b| Geometry::Solid(Source::Master(b))),
            );
            made.push(super::exact_solid(CMD, r.face)?);
            deviation = r.deviation;
        }
    }
    let text = format!(
        "{CMD}: 1 fillet surface created{}{}",
        if s.trim {
            ", both surfaces trimmed"
        } else {
            ""
        },
        deviation.map_or(String::new(), |d| format!(
            " ({})",
            super::curves1::approx_deviation(d)
        ))
    );
    Ok(Built {
        made,
        remove: if s.trim { names.into() } else { Vec::new() },
        color,
        extra: None,
        suffix: Some(text),
    })
}

impl App {
    /// The surface `id` as a side of the fillet, refused by name.
    pub(super) fn fillet_rail_side(&self, id: &str) -> Result<Side, String> {
        let o = self.scene.doc.objects.iter().find(|o| o.id_string() == id);
        let o = o.ok_or("that object is no longer in the document")?;
        let Geometry::Solid(source) = &o.geometry else {
            let label = self.label_of(hd::Id(o.id));
            return Err(format!("'{label}' is not an exact surface"));
        };
        Ok(Side {
            source: source.clone(),
            plane: srf_fillet::doc_face(&self.scene.doc, CMD, id).ok(),
        })
    }

    /// Both surfaces and the rail are picked: the fillet as ONE Undo step, at once or on a
    /// worker in a live session.
    pub(super) fn fillet_rail_run(
        &mut self,
        c: NurbsCurve,
        names: [String; 2],
        pick: Option<P3>,
        s: Sticky,
    ) -> Changed {
        let sides = match (
            self.fillet_rail_side(&names[0]),
            self.fillet_rail_side(&names[1]),
        ) {
            (Ok(a), Ok(b)) => [a, b],
            (Err(e), _) | (_, Err(e)) => return self.shapec_hole_end(format!("{CMD}: {e}")),
        };
        let find = |id: &String| {
            let mut objects = self.scene.doc.objects.iter();
            objects.find(|o| o.id_string() == *id)
        };
        let color = find(&names[0]).map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        // What is left of a surface stays on its layer; the fillet comes on the current one.
        let layers = match s.trim {
            true => names
                .iter()
                .map(|id| find(id).and_then(|o| self.layer_id_of(hd::Id(o.id))))
                .collect(),
            false => Vec::new(),
        };
        self.step_layers(layers);
        let document = self.model_tolerance();
        let build: Build = Box::new(move || built(&c, names, sides, pick, s, document, color));
        self.shapec_spawn_or_publish(CMD, build)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(pts: &[P3]) -> srf_fillet::Face {
        let mut p = pts.to_vec();
        p.push(pts[0]);
        let a = json!({"kind": "planar_face",
            "loops": [[{"ctype": "polyline", "points": p}]]});
        srf_fillet::face_of("T", "t", &a).unwrap()
    }
    fn curve(order: usize, points: &[P3]) -> NurbsCurve {
        let n = points.len();
        let knots = match order {
            2 => (0..n).map(|i| i as f64).collect(),
            _ => [vec![0.0; order - 1], vec![1.0; order - 1]].concat(),
        };
        NurbsCurve {
            order,
            knots,
            cvs: points
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        }
    }
    fn floor() -> srf_fillet::Face {
        plane(&[[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]])
    }
    /// The wall x = 0 from `low` to `high`.
    fn wall(low: f64, high: f64) -> srf_fillet::Face {
        plane(&[
            [0., 0., low],
            [0., 10., low],
            [0., 10., high],
            [0., 0., high],
        ])
    }
    const RAIL: [P3; 2] = [[2., 0., 0.], [2., 10., 0.]];

    #[test]
    fn the_options_are_yes_or_no_and_shown() {
        let mut s = Sticky::default();
        assert_eq!(options(&s), "( ExtendToEdges=No  Trim=Yes )");
        assert_eq!(option("Trim", &mut s), Ok(true));
        assert_eq!(option("extendtoedges=yes", &mut s), Ok(true));
        assert_eq!(options(&s), "( ExtendToEdges=Yes  Trim=No )");
        assert_eq!(option("Trim=No", &mut s), Ok(true));
        assert_eq!(option("Curve1", &mut s), Ok(false));
        assert!(option("Trim=maybe", &mut s).is_err());
        assert_eq!(options(&s), "( ExtendToEdges=Yes  Trim=No )");
    }

    #[test]
    fn a_rail_is_straight_only_without_a_bend_or_a_way_back() {
        let line = curve(2, &[[0., 0., 0.], [4., 0., 0.]]);
        assert_eq!(straight(&line), Some([[0., 0., 0.], [4., 0., 0.]]));
        assert!(straight(&curve(3, &[[0., 0., 0.], [1., 0., 0.], [4., 0., 0.]])).is_some());
        assert!(straight(&curve(3, &[[0., 0., 0.], [2., 0.1, 0.], [4., 0., 0.]])).is_none());
        assert!(straight(&curve(3, &[[0., 0., 0.], [6., 0., 0.], [4., 0., 0.]])).is_none());
    }

    #[test]
    fn the_side_that_counts_reaches_the_second_surface_near_the_pick() {
        let run = |b: &srf_fillet::Face, pick| {
            let s = Sticky::default();
            planar(RAIL, &floor(), b, pick, s).expect("both parallel")
        };
        let top = |r: srf_fillet::Result2| {
            let p = serde_json::from_value::<Vec<Vec<P3>>>(
                r.face["data"]["faces"][0]["surface"]["poles"].clone(),
            );
            p.unwrap()[2][0]
        };
        // Only above, only below.
        assert!(len(sub(top(run(&wall(0., 9.), None).unwrap()), [0., 0., 2.])) < 1e-9);
        assert!(len(sub(top(run(&wall(-9., 0.), None).unwrap()), [0., 0., -2.])) < 1e-9);
        // Both: the pick says which.
        for z in [2.0, -2.0] {
            let r = run(&wall(-9., 9.), Some([0., 5., 3.0 * z])).unwrap();
            assert!((top(r)[2] - z).abs() < 1e-9);
        }
        // The wall ends below the contact, and one that is not parallel to the rail.
        let e = run(&wall(0., 1.5), None).unwrap_err();
        assert!(e.contains("no ball that touches"), "{e}");
        let slanted = plane(&[[0., 0., 0.], [1., 10., 0.], [1., 10., 9.], [0., 0., 9.]]);
        assert!(planar(RAIL, &floor(), &slanted, None, Sticky::default()).is_none());
        // A rail above the floor.
        let up = RAIL.map(|p| [p[0], p[1], 1.0]);
        let e = planar(up, &floor(), &wall(0., 9.), None, Sticky::default()).unwrap();
        assert!(e.unwrap_err().contains("does not lie on the first surface"));
    }

    #[test]
    fn the_fillet_is_as_long_as_the_rail_or_runs_to_the_edges() {
        let ends = [[2., 7., 0.], [2., 3., 0.]];
        for (extend, want) in [(false, [3.0, 7.0]), (true, [0.0, 10.0])] {
            let s = Sticky { extend, trim: true };
            let r = planar(ends, &floor(), &wall(0., 9.), None, s)
                .unwrap()
                .unwrap();
            let poles: Vec<Vec<P3>> =
                serde_json::from_value(r.face["data"]["faces"][0]["surface"]["poles"].clone())
                    .unwrap();
            let mut y = [poles[0][0][1], poles[0][1][1]];
            y.sort_by(f64::total_cmp);
            assert!(
                (y[0] - want[0]).abs() < 1e-9 && (y[1] - want[1]).abs() < 1e-9,
                "{y:?}"
            );
        }
    }
}

#[cfg(all(test, feature = "exact"))]
pub(super) mod app_tests {
    use super::super::tests::{app, solid, typed};
    use super::*;

    const FLOOR: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[10,0,0],[10,10,0],[0,10,0],[0,0,0]]}]]}"#;
    const WALL: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,10,0],[0,10,10],[0,0,10],[0,0,0]]}]]}"#;
    /// A floor from -10 to 10.
    const WIDE: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0],[10,10,0],[-10,10,0],[-10,-10,0]]}]]}"#;

    pub fn setup(a: &str, b: &str) -> (App, [String; 2]) {
        let mut app = app();
        app.ensure_authority().unwrap();
        let names = [solid(&mut app, a), solid(&mut app, b)];
        (app, names)
    }
    pub fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    pub fn count(a: &App) -> usize {
        a.scene.doc.objects.len()
    }
    /// Draws the curve that `words` make and gives its name.
    pub fn drawn(a: &mut App, words: &str) -> String {
        typed(a, words);
        a.scene.doc.objects.last().unwrap().id_string()
    }
    pub fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
    }
    fn bytes(g: &Geometry) -> Vec<u8> {
        let Geometry::Solid(s) = g else { panic!() };
        crate::exact::brep_bytes(s).unwrap()
    }
    pub fn kinds(g: &Geometry) -> [u64; 11] {
        crate::exact::inspect_brep(&bytes(g)).unwrap().kinds
    }
    pub fn edges(g: &Geometry) -> u64 {
        crate::exact::inspect_brep(&bytes(g)).unwrap().edge_count
    }
    pub fn area(g: &Geometry) -> f64 {
        extern "C" {
            fn narwhal_geometry_core_mass_properties_v1(
                input: *const u8,
                len: usize,
                solid: u32,
                out: *mut f64,
            ) -> i64;
        }
        let b = bytes(g);
        let mut out = [f64::NAN; 17];
        let st = unsafe {
            narwhal_geometry_core_mass_properties_v1(b.as_ptr(), b.len(), 0, out.as_mut_ptr())
        };
        assert_eq!(st, 0);
        out[1]
    }
    /// The nearest point of the exact surface and the normal there.
    fn at(g: &Geometry, p: P3) -> (P3, P3) {
        let [foot, _, _, n] = crate::exact::nearest_face_frame(&bytes(g), p)
            .unwrap()
            .unwrap();
        (foot, unit(n).unwrap())
    }
    /// The surfaces touch at `p` and have the same tangent plane there.
    pub fn tangent(a: &Geometry, b: &Geometry, p: P3, tolerance: f64) {
        let ((p1, n1), (p2, n2)) = (at(a, p), at(b, p));
        assert!(
            len(sub(p1, p)) < tolerance && len(sub(p2, p)) < tolerance,
            "{p:?} {p1:?} {p2:?}"
        );
        assert!(dot(n1, n2).abs() > 1.0 - tolerance, "{n1:?} {n2:?}");
    }

    /// Acceptance: a rail 2 from the edge of two square planes: ONE CYLINDER of radius 2,
    /// tangent to both, both planes cut at the contacts, one Undo step.
    #[test]
    fn two_square_planes_give_a_quarter_cylinder_and_undo_at_once() {
        let (mut a, [floor, wall]) = setup(FLOOR, WALL);
        let rail = drawn(&mut a, "Line\n2,0,0\n2,10,0\n");
        let n = undos(&a);
        typed(
            &mut a,
            &format!("FilletSrfToRail\n{rail}\n{floor}\n{wall}\n"),
        );
        assert!(
            said(
                &a,
                "FilletSrfToRail: 1 fillet surface created, both surfaces trimmed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert!(!said(&a, "approximate"));
        assert_eq!((undos(&a), count(&a)), (n + 1, 4));
        let g: Vec<Geometry> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| o.geometry.clone())
            .collect();
        let k = kinds(&g[3]);
        assert_eq!((k[1], k.iter().sum::<u64>()), (1, 1), "{k:?}");
        assert!((area(&g[3]) - 10.0 * std::f64::consts::PI).abs() < 1e-7);
        let Geometry::Solid(s) = &g[3] else { panic!() };
        let r = crate::exact::nearest_face_radius(s, [1., 5., 1.])
            .unwrap()
            .unwrap();
        assert!((r.radius.unwrap() - 2.0).abs() < 1e-9);
        for (plane, p) in [(&g[1], [2., 5., 0.]), (&g[2], [0., 5., 2.])] {
            assert!((area(plane) - 80.0).abs() < 1e-7);
            tangent(&g[3], plane, p, 1e-9);
        }
        typed(&mut a, "Undo\n");
        assert_eq!((undos(&a), count(&a)), (n, 3));
        assert!((area(&a.scene.doc.objects[0].geometry) - 100.0).abs() < 1e-7);
    }

    /// Acceptance: a rail no ball can serve is refused by name and nothing changes.
    #[test]
    fn an_unreachable_rail_is_refused_and_nothing_changes() {
        let low = WALL.replace("10,10]", "10,1]").replace("0,10]", "0,1]");
        let (mut a, [floor, wall]) = setup(FLOOR, &low);
        for (line, why) in [
            ("Line\n2,0,0\n2,10,0\n", "no ball that touches"),
            ("Line\n2,0,3\n2,10,3\n", "does not lie on the first surface"),
        ] {
            let rail = drawn(&mut a, line);
            let before = (undos(&a), count(&a));
            typed(
                &mut a,
                &format!("FilletSrfToRail\n{rail}\n{floor}\n{wall}\n"),
            );
            assert!(said(&a, why), "{:?}", a.hud.cmd.transcript());
            assert_eq!((undos(&a), count(&a)), before);
        }
    }

    /// The same planes once they are no recipes of polygons any more: still the exact
    /// cylinder, and cut at the contacts by the kernel.
    #[test]
    fn planes_without_a_recipe_give_the_exact_cylinder_too() {
        let source =
            |r: &str| Source::Master(crate::exact::brep_bytes(&Source::Recipe(r.into())).unwrap());
        let side = |r: &str| Side {
            source: source(r),
            plane: None,
        };
        let c = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![2., 0., 0., 1., 2., 10., 0., 1.],
            rational: false,
        };
        let names = || ["a".to_string(), "b".to_string()];
        let s = Sticky::default();
        let b = built(
            &c,
            names(),
            [side(FLOOR), side(WALL)],
            None,
            s,
            1e-3,
            [0; 4],
        )
        .unwrap();
        assert_eq!((b.made.len(), &b.remove[..]), (3, &names()[..]));
        assert_eq!(kinds(&b.made[2])[1], 1, "{:?}", kinds(&b.made[2]));
        assert!((area(&b.made[2]) - 10.0 * std::f64::consts::PI).abs() < 1e-6);
        for (k, p) in [(0, [2., 5., 0.]), (1, [0., 5., 2.])] {
            assert!(
                (area(&b.made[k]) - 80.0).abs() < 1e-6,
                "{}",
                area(&b.made[k])
            );
            tangent(&b.made[2], &b.made[k], p, 1e-7);
        }
        let s = Sticky {
            extend: true,
            trim: true,
        };
        let e = built(
            &c,
            names(),
            [side(FLOOR), side(WALL)],
            None,
            s,
            1e-3,
            [0; 4],
        )
        .err()
        .unwrap();
        assert!(
            e.contains("ExtendToEdges=Yes is not implemented yet"),
            "{e}"
        );
    }

    /// A circle on the floor around a tube: the ring of a torus, closed, within the
    /// tolerance it reports; the floor loses the disc, the tube its foot.
    #[test]
    fn a_ring_around_a_tube_is_fitted_and_both_are_trimmed() {
        let (mut a, _) = setup(WIDE, WALL);
        let floor = a.scene.doc.objects[0].id_string();
        let ring = drawn(&mut a, "Circle\n0,0,0\n3\n");
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == ring);
        a.scene.selected = vec![k.unwrap() as u32];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n10\n");
        let tube = a.scene.doc.objects.last().unwrap().id_string();
        let rail = drawn(&mut a, "Circle\n0,0,0\n5\n");
        let n = (undos(&a), count(&a));
        typed(
            &mut a,
            &format!("FilletSrfToRail\n{rail}\n{floor}\n{tube}\n"),
        );
        assert!(
            said(&a, "both surfaces trimmed (approximate: largest deviation"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), count(&a)), (n.0 + 1, n.1 + 1));
        let k = count(&a);
        let g: Vec<&Geometry> = a.scene.doc.objects[k - 3..]
            .iter()
            .map(|o| &o.geometry)
            .collect();
        let pi = std::f64::consts::PI;
        assert!(
            (area(g[0]) - (400.0 - 25.0 * pi)).abs() < 1e-2,
            "{}",
            area(g[0])
        );
        assert!(
            (area(g[1]) - 2.0 * pi * 3.0 * 8.0).abs() < 1e-2,
            "{}",
            area(g[1])
        );
        // A torus: the arc's length 2 (pi/2) about the axis at the distance of its centroid.
        let want = 2.0 * pi * (5.0 * pi - 4.0);
        assert!((area(g[2]) - want).abs() < 1e-2, "{} {want}", area(g[2]));
        assert_eq!(edges(g[2]), 3, "two rings and one seam");
        // No slit where the ring closes: the floor's four sides and the ring; the tube's two
        // rings and its seam.
        assert_eq!([edges(g[0]), edges(g[1])], [5, 3]);
        for angle in [0.3f64, 2.0, 4.4] {
            let (s, c) = angle.sin_cos();
            tangent(g[2], g[0], [5.0 * c, 5.0 * s, 0.0], 1e-3);
            tangent(g[2], g[1], [3.0 * c, 3.0 * s, 2.0], 1e-3);
        }
    }

    /// A bent rail between two planes; a contact that ends within a surface cannot trim it.
    #[test]
    fn a_bent_rail_is_fitted_and_trims_only_what_it_divides() {
        let (mut a, [floor, wall]) = setup(FLOOR, WALL);
        let rail = drawn(&mut a, "Curve\n2,0,0\n4,5,0\n2,10,0\n\n");
        let run = format!("FilletSrfToRail\n{rail}\n{floor}\n{wall}\n");
        typed(&mut a, &run);
        assert!(
            said(&a, "both surfaces trimmed (approximate"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let g = a.scene.doc.objects.last().unwrap().geometry.clone();
        // The rail's middle is 3 from the wall.
        tangent(&g, &a.scene.doc.objects[1].geometry, [3., 5., 0.], 1e-3);
        tangent(&g, &a.scene.doc.objects[2].geometry, [0., 5., 3.], 1e-3);
        typed(&mut a, "Undo\n");
        let short = drawn(&mut a, "Curve\n2,2,0\n4,5,0\n2,8,0\n\n");
        let run = format!("FilletSrfToRail\n{short}\n{floor}\n{wall}\n");
        let before = (undos(&a), count(&a));
        typed(&mut a, &run);
        assert!(said(
            &a,
            "does not divide the first surface in two; use Trim=No"
        ));
        assert_eq!((undos(&a), count(&a)), before);
        typed(&mut a, &run.replacen('\n', "\nTrim=No\n", 1));
        assert_eq!((undos(&a), count(&a)), (before.0 + 1, before.1 + 1));
        assert!((area(&a.scene.doc.objects[0].geometry) - 100.0).abs() < 1e-7);
    }

    /// What is left of a surface stays on its layer.
    #[test]
    fn trimmed_surfaces_stay_on_their_layers() {
        let (mut a, [floor, wall]) = setup(FLOOR, WALL);
        let id = |a: &App, s: &String| {
            let mut objects = a.scene.doc.objects.iter();
            hd::Id(objects.find(|o| o.id_string() == *s).unwrap().id)
        };
        let wall_id = id(&a, &wall);
        let authority = a.history.authority.as_mut().unwrap();
        let first = authority.doc.layers()[0].clone();
        let walls = hd::Layer {
            id: hd::Id::new_random(),
            name: "Walls".into(),
            ..first
        };
        let layer = authority.step("Layer", |t| t.add_layer(walls)).unwrap();
        authority
            .step("Layer", |t| t.set_object_layer(wall_id, layer))
            .unwrap();
        let rail = drawn(&mut a, "Line\n2,0,0\n2,10,0\n");
        typed(
            &mut a,
            &format!("FilletSrfToRail\n{rail}\n{floor}\n{wall}\n"),
        );
        let on: Vec<bool> = (a.scene.doc.objects.iter())
            .map(|o| a.layer_id_of(hd::Id(o.id)) == Some(layer))
            .collect();
        assert_eq!(
            on,
            [false, false, true, false],
            "{:?}",
            a.hud.cmd.transcript()
        );
    }
}
