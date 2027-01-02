//! Solid primitives' display-only previews (MEASURED `preview.preview_<cmd>` packets).

use narwhal_command_core::engine::{CommandId, Input, Session};
use narwhal_command_core::protocol::Context;

fn session(cmd: CommandId, lines: &[&str]) -> Session {
    let ctx = Context::default();
    let (mut s, _) = Session::new(cmd, 0, &ctx);
    for (i, l) in lines.iter().enumerate() {
        s = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap().0;
    }
    s
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

#[test]
fn sphere_preview_rings_follow_the_cursor_radius() {
    let s = session(CommandId::Sphere, &["1,2,3"]);
    let wires = s.primitive_preview([4.0, 2.0, 3.0]).unwrap();
    assert!(wires.len() >= 3, "{}", wires.len());
    for p in wires.iter().flatten() {
        assert!((dist(*p, [1.0, 2.0, 3.0]) - 3.0).abs() < 1e-9, "{p:?}");
    }
}

#[test]
fn cone_preview_reaches_the_apex_height() {
    let s = session(CommandId::Cone, &["0,0,0", "2"]);
    let wires = s.primitive_preview([0.0, 0.0, 5.0]).unwrap();
    let top = wires
        .iter()
        .flatten()
        .map(|p| p[2])
        .fold(f64::MIN, f64::max);
    assert!((top - 5.0).abs() < 1e-9, "{top}");
    let base_r = wires
        .iter()
        .flatten()
        .filter(|p| p[2].abs() < 1e-12)
        .map(|p| dist(*p, [0.0; 3]))
        .fold(0.0, f64::max);
    assert!((base_r - 2.0).abs() < 1e-9, "{base_r}");
}

/// Reported bug: with the base radius PICKED (a point, not a typed number) the height
/// step re-derived the radius from the cursor, so the whole cone scaled with it.
#[test]
fn cone_picked_radius_stays_fixed_while_only_the_height_follows() {
    for cmd in [
        CommandId::Cone,
        CommandId::TruncatedCone,
        CommandId::Cylinder,
    ] {
        let s = session(cmd, &["0,0,0", "2,0,0"]);
        for h in [3.0, 7.0, 0.5] {
            let wires = s.primitive_preview([0.0, 0.0, h]).unwrap();
            let top = wires
                .iter()
                .flatten()
                .map(|p| p[2])
                .fold(f64::MIN, f64::max);
            assert!((top - h).abs() < 1e-9, "{cmd:?} h={h}: top {top}");
            let base_r = wires
                .iter()
                .flatten()
                .filter(|p| p[2].abs() < 1e-12)
                .map(|p| dist(*p, [0.0; 3]))
                .fold(0.0, f64::max);
            assert!(
                (base_r - 2.0).abs() < 1e-9,
                "{cmd:?} h={h}: base r {base_r}"
            );
        }
    }
}

#[test]
fn cylinder_preview_is_base_top_and_four_sides() {
    let s = session(CommandId::Cylinder, &["0,0,0", "2"]);
    let wires = s.primitive_preview([0.0, 0.0, 3.0]).unwrap();
    assert_eq!(wires.len(), 6);
    assert!(wires[1].iter().all(|p| (p[2] - 3.0).abs() < 1e-12));
    assert!(wires[0]
        .iter()
        .all(|p| (dist(*p, [0.0; 3]) - 2.0).abs() < 1e-9));
    let s = session(CommandId::Cylinder, &["0,0,0"]);
    let wires = s.primitive_preview([3.0, 4.0, 0.0]).unwrap();
    assert_eq!(wires.len(), 2);
    assert_eq!(wires[1], vec![[0.0; 3], [3.0, 4.0, 0.0]]);
}

#[test]
fn every_primitive_draws_a_preview_after_its_first_point() {
    for (cmd, lines, cursor) in [
        (CommandId::Torus, vec!["0,0,0"], [5.0, 0.0, 0.0]),
        (CommandId::Torus, vec!["0,0,0", "5"], [6.0, 0.0, 0.0]),
        (CommandId::Tube, vec!["0,0,0", "3"], [4.0, 0.0, 0.0]),
        (
            CommandId::TruncatedCone,
            vec!["0,0,0", "2"],
            [0.0, 0.0, 4.0],
        ),
        (
            CommandId::Ellipsoid,
            vec!["0,0,0", "2,0,0"],
            [0.0, 3.0, 0.0],
        ),
        (CommandId::Pyramid, vec!["0,0,0"], [2.0, 0.0, 0.0]),
    ] {
        let s = session(cmd, &lines);
        let wires = s.primitive_preview(cursor).unwrap();
        assert!(
            wires.iter().map(Vec::len).sum::<usize>() >= 4,
            "{cmd:?} {lines:?}: {wires:?}"
        );
    }
    // No dedicated preview: the host's rubber band.
    let s = session(CommandId::TruncatedPyramid, &["0,0,0"]);
    assert_eq!(s.primitive_preview([1.0, 0.0, 0.0]), None);
}
