//! Parity with the retired Python Extend: every output curve and refusal of
//! `extend.extend_curve`, and every `_length_to_boundary` length, on lines, polylines, arcs,
//! a free-form NURBS curve and polycurves ending in a line or an arc, for Type
//! Natural/Line/Arc/Smooth, Join Merge/Yes/No, both ends (`oracle_data.rs`, MEASURED).

use super::*;
use crate::curve_input::{CURVE_CLOSED, CURVE_KIND_ARC, CURVE_KIND_POLYLINE};
use crate::curve_output::FLAG_SOURCE;

pub struct C {
    pub degree: u32,
    pub rational: bool,
    pub knots: &'static [f64],
    pub cvs: &'static [f64],
}

pub struct F {
    pub whole: C,
    pub kind: u32,
    pub closed: bool,
    pub segments: &'static [(C, u32)],
}

pub enum Len {
    By(f64),
}

pub struct Case {
    pub curve: &'static str,
    pub end: &'static str,
    pub style: &'static str,
    pub join: &'static str,
    pub length: Len,
    pub result: Result<(&'static str, &'static [(&'static str, C)]), &'static str>,
}

pub struct B {
    pub curve: &'static str,
    pub end: &'static str,
    pub style: &'static str,
    pub bounds: &'static [&'static str],
    pub length: Result<f64, &'static str>,
}

use super::oracle_data::{BOUNDARY_CASES, CASES, FED};

const TOL: f64 = 0.001;

fn hint(kind: u32) -> u32 {
    match kind {
        1 => CURVE_KIND_POLYLINE,
        2 => CURVE_KIND_ARC,
        _ => 0,
    }
}

fn data(name: &str, c: &C, flags: u32) -> CurveData {
    CurveData::new(name, flags, c.degree, u32::from(c.rational), c.knots, c.cvs).unwrap()
}

fn fed(name: &str) -> Fed {
    let (_, f) = FED.iter().find(|(n, _)| *n == name).unwrap();
    let flags = hint(f.kind) | if f.closed { CURVE_CLOSED } else { 0 };
    let seg = |i: usize| f.segments.get(i).map(|(c, k)| data(name, c, hint(*k)));
    Fed {
        whole: data(name, &f.whole, flags),
        first: seg(0),
        last: seg(1),
    }
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| (x - y).abs() <= 1e-12 * x.abs().max(1.0))
}

fn kind_of(class: &str) -> u32 {
    match class {
        "LineCurve" => KIND_LINE,
        "PolylineCurve" => KIND_POLYLINE,
        _ => KIND_NURBS,
    }
}

/// `out` is the exact curve of class `class` with data `c` (a line/polyline by its points).
fn same(out: &OutputCurve, class: &str, c: &C) -> bool {
    if out.kind != kind_of(class) || out.flags & FLAG_SOURCE != 0 {
        return false;
    }
    if out.kind == KIND_NURBS {
        return out.degree() == c.degree
            && out.rational() == c.rational
            && close(out.knots(), c.knots)
            && close(out.cvs(), c.cvs);
    }
    close(out.cvs(), c.cvs)
}

fn run_case(case: &Case) -> Result<Vec<OutputCurve>, String> {
    let Len::By(length) = case.length;
    let end = if case.end == "Start" {
        END_START
    } else {
        END_END
    };
    extend_curve(
        &fed(case.curve),
        end,
        length,
        style_of(case.style),
        join_of(case.join),
        TOL,
        0,
    )
}

fn check_case(case: &Case) -> Result<(), String> {
    let got = run_case(case);
    let label = format!("{} {} {} {}", case.curve, case.end, case.style, case.join);
    match (&case.result, got) {
        (Err(want), Err(got)) if *want == got => Ok(()),
        (Ok((class, segs)), Ok(out)) => {
            let good = match *class {
                "PolyCurve" => {
                    let src_first = out.first().is_some_and(|o| o.flags & FLAG_SOURCE != 0);
                    let (ext, (ext_class, ext_c)) = if src_first {
                        (&out[1], segs.last().map(|(k, c)| (*k, c)).unwrap())
                    } else {
                        (&out[0], segs.first().map(|(k, c)| (*k, c)).unwrap())
                    };
                    out.len() == 2
                        && out.iter().all(|o| o.join == JOIN_JOINED)
                        && out.iter().filter(|o| o.flags & FLAG_SOURCE != 0).count() == 1
                        && same(ext, ext_class, ext_c)
                }
                _ => {
                    let want_join = if case.join == "No" {
                        JOIN_NEW
                    } else {
                        JOIN_MERGE
                    };
                    out.len() == 1
                        && segs.len() == 1
                        && out[0].join == want_join
                        && same(&out[0], class, &segs[0].1)
                }
            };
            good.then_some(())
                .ok_or(format!("{label}: outputs differ: {out:?}"))
        }
        (want, got) => Err(format!(
            "{label}: wanted {:?}, got {:?}",
            want.as_ref().map(|(c, _)| *c),
            got.map(|o| o.len())
        )),
    }
}

#[test]
fn every_extension_matches_the_python_extend_exactly() {
    let failures: Vec<String> = CASES.iter().filter_map(|c| check_case(c).err()).collect();
    assert!(
        failures.is_empty(),
        "{} of {}:\n{}",
        failures.len(),
        CASES.len(),
        failures.join("\n")
    );
    // The data covers every output class and both joined orders.
    for class in ["LineCurve", "PolylineCurve", "NurbsCurve", "PolyCurve"] {
        assert!(
            CASES
                .iter()
                .any(|c| matches!(c.result, Ok((k, _)) if k == class)),
            "{class}"
        );
    }
}

#[test]
fn every_boundary_length_matches_the_python_extend() {
    let mut failures = Vec::new();
    for b in BOUNDARY_CASES {
        let bounds: Vec<Fed> = b.bounds.iter().map(|n| fed(n)).collect();
        let end = if b.end == "Start" { END_START } else { END_END };
        let got = length_to_boundary(&fed(b.curve), end, style_of(b.style), &bounds, TOL);
        let ok = match (&b.length, &got) {
            (Ok(want), Ok(got)) => (want - got).abs() <= 1e-12 * want.abs().max(1.0),
            (Err(want), Err(got)) => want == got,
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "{} {} {} {:?}: want {:?} got {got:?}",
                b.curve, b.end, b.style, b.bounds, b.length
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(BOUNDARY_CASES.iter().filter(|b| b.length.is_ok()).count() >= 60);
}

/// One dynamic-preview oracle case: the retired `ExtendCmd.preview_curves` for a cursor at
/// `cursor`, as `(length, class, degree, rational, knots, cvs)` of the extension, or nothing.
pub struct P {
    pub curve: &'static str,
    pub end: &'static str,
    pub style: &'static str,
    pub cursor: [f64; 3],
    pub result: Option<(f64, &'static str, u32, bool, &'static [f64], &'static [f64])>,
}

#[test]
fn every_dynamic_preview_matches_the_python_preview_exactly() {
    use super::preview_oracle::PREVIEW_CASES;
    // The session's default tolerance (the probe passed 0.01 too).
    let tol = 0.01;
    let mut failures = Vec::new();
    for p in PREVIEW_CASES {
        let end = if p.end == "Start" { END_START } else { END_END };
        let got = dynamic_preview(&fed(p.curve), end, style_of(p.style), p.cursor, tol);
        let label = format!("{} {} {} {:?}", p.curve, p.end, p.style, p.cursor);
        let ok = match (&p.result, got.as_slice()) {
            (None, []) => true,
            (Some((_, class, degree, rational, knots, cvs)), [out]) => {
                out.join == JOIN_NEW
                    && same(
                        out,
                        class,
                        &C {
                            degree: *degree,
                            rational: *rational,
                            knots,
                            cvs,
                        },
                    )
            }
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "{label}: want {:?} got {got:?}",
                p.result.map(|r| r.0)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {}:\n{}",
        failures.len(),
        PREVIEW_CASES.len(),
        failures.join("\n")
    );
    // Lines and arcs, both ends, every Type that previews, and refused picks.
    for style in ["Natural", "Line", "Arc"] {
        for end in ["Start", "End"] {
            assert!(
                PREVIEW_CASES
                    .iter()
                    .any(|p| p.style == style && p.end == end && p.result.is_some()),
                "{style} {end}"
            );
        }
    }
    for class in ["LineCurve", "NurbsCurve"] {
        assert!(PREVIEW_CASES
            .iter()
            .any(|p| matches!(p.result, Some((_, k, ..)) if k == class)));
    }
    assert!(PREVIEW_CASES
        .iter()
        .any(|p| p.style == "Smooth" && p.result.is_none()));
}
