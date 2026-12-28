//! Circle's live preview is the circle the commit builds, in the active CPlane and by
//! the active mode (not a world-XY centre+radius ring).
use narwhal_command_core::engine::{CommandId, Input, Session};
use narwhal_command_core::protocol::{CPlane, Context};

const FRONT: CPlane = CPlane {
    origin: [0.0, 0.0, 0.0],
    x: [1.0, 0.0, 0.0],
    y: [0.0, 0.0, 1.0],
    z: [0.0, -1.0, 0.0],
};

fn ctx() -> Context<'static> {
    Context {
        cplane: FRONT,
        model_unit: "Millimeters",
        selection: &[],
    }
}

fn run(inputs: Vec<Input>) -> Session {
    let (mut s, _) = Session::new(CommandId::Circle, 0, &ctx());
    for (k, i) in inputs.into_iter().enumerate() {
        s = s.feed(k as u64 + 1, 0, i, &ctx()).unwrap().0;
    }
    s
}

fn assert_ring(ring: &[[f64; 3]], c: [f64; 3], r: f64, what: &str) {
    assert!(ring.len() > 8, "{what}: {ring:?}");
    for p in ring {
        let v = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        let d2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
        assert!((d2 - r * r).abs() < 1e-8, "{what}: radius at {p:?}");
        assert!(p[1].abs() < 1e-9, "{what}: off the Front CPlane at {p:?}");
    }
}

#[test]
fn centre_radius_preview_lies_in_the_cplane_through_the_cursor() {
    let s = run(vec![Input::Point([0.0, 0.0, 0.0])]);
    let w = s.dynamic_preview(Some([3.0, 0.0, 4.0])).expect("preview");
    assert_ring(&w[0], [0.0; 3], 5.0, "centre+radius");
    assert_eq!(w[1], vec![[0.0; 3], [3.0, 0.0, 4.0]], "radius line");
}

#[test]
fn two_point_preview_is_the_diameter_circle() {
    let s = run(vec![
        Input::Text("2Point".into()),
        Input::Point([0.0, 0.0, 0.0]),
    ]);
    let w = s.dynamic_preview(Some([0.0, 0.0, 6.0])).expect("preview");
    assert_eq!(w.len(), 1);
    assert_ring(&w[0], [0.0, 0.0, 3.0], 3.0, "2Point");
}

#[test]
fn three_point_preview_passes_through_all_three() {
    let s = run(vec![
        Input::Text("3Point".into()),
        Input::Point([-5.0, 0.0, 0.0]),
        Input::Point([5.0, 0.0, 0.0]),
    ]);
    let w = s.dynamic_preview(Some([0.0, 0.0, 5.0])).expect("preview");
    assert_ring(&w[0], [0.0; 3], 5.0, "3Point");
}
