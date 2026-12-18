//! Join's chain assembly in Rust (`curve_join`), with the cases of the retired Python
//! `bridge._build_polyline_chain` / `_build_polycurve_chain` (spike/test_join.py): lines
//! become one polyline, a mixed chain one joined curve whose consecutive straight members
//! merge into one polyline segment, reversed members run backwards, nothing is refit.
use narwhal_pure_core::curve_join::{assemble, narwhal_pure_core_join_chain_v1, Member};
use narwhal_pure_core::curve_offset::{serialize, Nc, KIND_NURBS, KIND_POLYLINE, P3};

fn poly(pts: &[P3]) -> Nc {
    Nc {
        kind: KIND_POLYLINE,
        degree: 1,
        rational: false,
        knots: (0..pts.len()).map(|i| i as f64).collect(),
        cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
    }
}

/// A degree-1 line stored as a NURBS (as `make_line` does): straight by its data.
fn nurbs_line(a: P3, b: P3) -> Nc {
    Nc {
        kind: KIND_NURBS,
        ..poly(&[a, b])
    }
}

fn bezier(pts: [P3; 4]) -> Nc {
    Nc {
        kind: KIND_NURBS,
        degree: 3,
        rational: false,
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
    }
}

fn m(segments: Vec<Nc>, reverse: bool) -> Member {
    Member { segments, reverse }
}

fn points(c: &Nc) -> Vec<P3> {
    c.cvs.chunks(4).map(|p| [p[0], p[1], p[2]]).collect()
}

#[test]
fn lines_join_into_one_polyline_with_shared_joints_and_reversal() {
    let a = m(vec![nurbs_line([0.0; 3], [5.0, 0.0, 0.0])], false);
    // B is stored backwards and within tolerance of A's end.
    let b = m(vec![poly(&[[5.0, 5.0, 0.0], [5.0, 0.0, 0.0005]])], true);
    let out = assemble(&[a, b], 1e-3).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, KIND_POLYLINE);
    assert_eq!(
        points(&out[0]),
        vec![[0.0; 3], [5.0, 0.0, 0.0], [5.0, 5.0, 0.0]]
    );
    // Out of tolerance the joint keeps both vertices.
    let a = m(vec![nurbs_line([0.0; 3], [5.0, 0.0, 0.0])], false);
    let b = m(vec![poly(&[[5.0, 0.0, 0.01], [5.0, 5.0, 0.0]])], false);
    assert_eq!(points(&assemble(&[a, b], 1e-3).unwrap()[0]).len(), 4);
}

#[test]
fn a_mixed_chain_merges_consecutive_straight_members_and_keeps_curves_exact() {
    let curve = bezier([
        [5.0, 5.0, 0.0],
        [6.0, 7.0, 0.0],
        [8.0, 7.0, 0.0],
        [9.0, 5.0, 0.0],
    ]);
    let out = assemble(
        &[
            m(vec![nurbs_line([0.0; 3], [5.0, 0.0, 0.0])], false),
            m(vec![nurbs_line([5.0, 0.0, 0.0], [5.0, 5.0, 0.0])], false),
            m(vec![curve.clone()], false),
        ],
        1e-3,
    )
    .unwrap();
    assert_eq!(
        out.len(),
        2,
        "Research13 #78: one polyline segment and the curve"
    );
    assert_eq!(out[0].kind, KIND_POLYLINE);
    assert_eq!(points(&out[0]).len(), 3);
    assert_eq!(out[1], curve, "the free curve is kept bit for bit");
    // A single straight member next to a curve stays itself; a reversed curve runs backwards.
    let line = nurbs_line([9.0, 5.0, 0.0], [12.0, 5.0, 0.0]);
    let out = assemble(
        &[m(vec![curve.clone()], true), m(vec![line.clone()], true)],
        1e-3,
    )
    .unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(points(&out[0])[0], [9.0, 5.0, 0.0]);
    assert_eq!(points(&out[1]), vec![[12.0, 5.0, 0.0], [9.0, 5.0, 0.0]]);
}

#[test]
fn a_polycurve_member_is_flattened_into_its_segments() {
    let curve = bezier([
        [5.0, 0.0, 0.0],
        [6.0, 2.0, 0.0],
        [8.0, 2.0, 0.0],
        [9.0, 0.0, 0.0],
    ]);
    let tail = nurbs_line([9.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
    let out = assemble(
        &[
            m(vec![nurbs_line([0.0; 3], [5.0, 0.0, 0.0])], false),
            m(vec![curve.clone(), tail.clone()], false),
        ],
        1e-3,
    )
    .unwrap();
    assert_eq!(out.len(), 3, "RemoveNesting: line, curve, line");
    assert_eq!(out[1], curve);
    assert_eq!(out[2], tail);
}

#[test]
fn the_abi_builds_the_chain_and_refuses_malformed_input() {
    let a = nurbs_line([0.0; 3], [1.0, 0.0, 0.0]);
    let b = nurbs_line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]);
    let mut input = vec![2.0];
    for c in [&a, &b] {
        input.extend([0.0, 1.0]);
        let s = serialize(&[vec![c.clone()]]);
        input.extend(&s[2..]);
    }
    let mut out = vec![0.0; 64];
    let mut len = 0u64;
    let call = |input: &[f64], out: &mut Vec<f64>, len: &mut u64| unsafe {
        narwhal_pure_core_join_chain_v1(
            input.as_ptr(),
            input.len(),
            1e-3,
            out.as_mut_ptr(),
            out.len(),
            len,
        )
    };
    assert_eq!(call(&input, &mut out, &mut len), 0);
    let expected = serialize(&[vec![poly(&[[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]])]]);
    assert_eq!(&out[..len as usize], &expected[..]);
    let mut small = vec![0.0; 2];
    assert_eq!(call(&input, &mut small, &mut len), 4);
    assert_eq!(len as usize, expected.len());
    let mut bad = input.clone();
    bad.push(0.0);
    assert_eq!(call(&bad, &mut out, &mut len), -1);
    bad = input.clone();
    bad[6] = 7.0; // knot count no longer matches
    assert_eq!(call(&bad, &mut out, &mut len), -1);
}
