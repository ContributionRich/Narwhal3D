//! The retired Python arc-length inversion (`arclength._invert`), frozen.
//!
//! Each row of `fixtures/arclength_record_frozen_linux.txt` is a curve's `Encode()` record,
//! its prepared span table as the host computes it (domain, interior knots, prefix sums,
//! total and whether the total is analytic), a tolerance and twenty lengths, with the
//! retired route's answer on rhino3dm 8.35.0 Linux x86_64: the parameter's bits, or OUT
//! where it raised ValueError (a length outside the curve). The lengths include the ends,
//! lengths within the tolerance of them (the end branch the old Rust export handed back)
//! and lengths just outside. The curves are ArcCurves (arcs and circles; odd, reversed
//! and trimmed domains; radii 1e-4 to 1e6), LineCurves, PolylineCurves, PolyCurves of
//! arcs, lines, rational and plain NURBS and polylines (nested, reversed, re-domained),
//! NURBS curves, each with a user string and read from a .3dm. Captured twice,
//! byte-identical.

use narwhal_pure_core::arclength::{narwhal_pure_core_parameters_at_lengths_record, DONE, OUTSIDE};

fn f(s: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(s, 16).unwrap())
}

fn list(s: &str) -> Vec<f64> {
    if s == "-" {
        vec![]
    } else {
        s.split(',').map(f).collect()
    }
}

fn decode_hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn retired_route_answers_match_bit_for_bit() {
    let text = include_str!("fixtures/arclength_record_frozen_linux.txt");
    let header = |key: &str| {
        list(
            text.lines()
                .find_map(|l| l.strip_prefix(key))
                .expect("header"),
        )
    };
    let (nodes, weights) = (header("# nodes="), header("# weights="));
    assert_eq!((nodes.len(), weights.len()), (24, 24));
    let mut classes = std::collections::BTreeMap::new();
    let (mut wrong, mut outside, mut lengths_seen) = (Vec::new(), 0, 0);
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = line.split('\t').collect();
        assert_eq!(c.len(), 13, "{line}");
        let record = decode_hex(c[3]);
        let (knots, cum, lengths) = (list(c[6]), list(c[7]), list(c[11]));
        let want: Vec<&str> = c[12].split(',').collect();
        let mut out = vec![0.0; lengths.len()];
        let mut status = vec![9u8; lengths.len()];
        let code = unsafe {
            narwhal_pure_core_parameters_at_lengths_record(
                record.as_ptr(),
                record.len(),
                f(c[4]),
                f(c[5]),
                knots.as_ptr(),
                knots.len(),
                cum.as_ptr(),
                f(c[8]),
                c[9].parse().unwrap(),
                nodes.as_ptr(),
                weights.as_ptr(),
                nodes.len(),
                f(c[10]),
                lengths.as_ptr(),
                lengths.len(),
                out.as_mut_ptr(),
                status.as_mut_ptr(),
            )
        };
        let ok = code == 0
            && want.iter().zip(&out).zip(&status).all(|((w, t), s)| {
                if *w == "OUT" {
                    *s == OUTSIDE
                } else {
                    *s == DONE && t.to_bits() == f(w).to_bits()
                }
            });
        if !ok {
            wrong.push(format!("{} {} {} (status {code})", c[0], c[1], c[2]));
        }
        outside += want.iter().filter(|w| **w == "OUT").count();
        lengths_seen += want.len();
        *classes.entry(c[2]).or_insert(0) += 1;
    }
    assert!(wrong.is_empty(), "rows differ: {wrong:?}");
    eprintln!("{classes:?} {lengths_seen} lengths, {outside} outside");
    assert!(
        classes.len() == 5 && outside > 0 && lengths_seen > 4000,
        "{classes:?}"
    );
}
