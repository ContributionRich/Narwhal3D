//! Ellipse per-step option lists, Diameter + Vertical, and previews that draw exactly
//! the ellipse the next pick creates.
use narwhal_command_core::ellipse::EllipseGeometry;
use narwhal_command_core::engine::{CommandId, Input, Payload, Session, Transition};
use narwhal_command_core::protocol::{CPlane, Context};

fn ctx() -> Context<'static> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection: &[],
    }
}

fn feed(s: Session, line: &str) -> (Session, narwhal_command_core::engine::Reply) {
    s.feed(next(), 0, Input::Text(line), &ctx()).unwrap()
}

fn next() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn ellipse_of(r: &narwhal_command_core::engine::Reply) -> EllipseGeometry {
    assert_eq!(r.transition, Transition::Effect);
    match r.effect.as_ref().expect("effect").payload {
        Payload::CreateEllipse(g) => g,
        ref other => panic!("not an ellipse: {other:?}"),
    }
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-12)
}

#[test]
fn every_step_lists_its_own_options() {
    let (s, r) = Session::new(CommandId::Ellipse, 0, &ctx());
    let first = "( Deformable  Vertical  Corner  Diameter  FromFoci  AroundCurve ):";
    assert_eq!(r.prompt, format!("Ellipse center {first}"));
    let (s, r) = feed(s, "0,0,0");
    assert_eq!(r.prompt, "End of first axis ( Corner ):");
    let (_, r) = feed(s, "3,0,0");
    assert_eq!(r.prompt, "End of second axis:");

    // MarkFoci only in FromFoci, at every prompt, and it remembers its value there.
    let (s, _) = Session::new(CommandId::Ellipse, 0, &ctx());
    let (s, r) = feed(s, "FromFoci");
    assert_eq!(r.prompt, "First focus ( MarkFoci=No ):");
    let (s, r) = feed(s, "MarkFoci");
    assert_eq!(r.prompt, "First focus ( MarkFoci=Yes ):");
    let (s, r) = feed(s, "-4,0,0");
    assert_eq!(r.prompt, "Second focus ( MarkFoci=Yes ):");
    let (_, r) = feed(s, "4,0,0");
    assert_eq!(r.prompt, "Point on ellipse ( MarkFoci=Yes ):");

    // Deformable is listed bare and still refused by name.
    let (s, _) = Session::new(CommandId::Ellipse, 0, &ctx());
    let (_, r) = feed(s, "Deformable");
    assert_eq!(
        r.message,
        "Ellipse: the Deformable option is not implemented yet"
    );
    assert_eq!(r.prompt, format!("Ellipse center {first}"));

    let (s, _) = Session::new(CommandId::Ellipse, 0, &ctx());
    let (s, r) = feed(s, "Corner");
    assert_eq!(r.prompt, format!("First corner {first}"));
    let (_, r) = feed(s, "0,0,0");
    assert_eq!(r.prompt, "Other corner:");
}

#[test]
fn diameter_vertical_stands_on_the_construction_plane() {
    let (s, _) = Session::new(CommandId::Ellipse, 0, &ctx());
    let (s, r) = feed(s, "Diameter");
    assert_eq!(r.prompt, "Start of first axis ( Vertical ):");
    let (s, r) = feed(s, "Vertical");
    assert_eq!(
        r.message,
        "Ellipse: Vertical -- the ellipse stands on the construction plane"
    );
    assert_eq!(r.prompt, "Start of first axis ( Vertical ):");
    let (s, r) = feed(s, "-4,0,0");
    assert_eq!(r.prompt, "End of first axis:");
    let (s, _) = feed(s, "4,0,0");
    // Preview: the standing ellipse the cursor makes (b = 2 along z), not a flat one.
    let w = s.dynamic_preview(Some([0.0, 2.0, 0.0])).expect("preview");
    assert!(
        w[0].iter().any(|p| close(*p, [0.0, 0.0, 2.0])),
        "{:?}",
        w[0]
    );
    assert!(w[0].iter().all(|p| p[1].abs() < 1e-12));
    let (_, r) = feed(s, "0,2,0");
    let g = ellipse_of(&r);
    assert!(close(g.center, [0.0; 3]));
    assert!(close(g.axis1, [4.0, 0.0, 0.0]));
    assert!(close(g.axis2, [0.0, 0.0, 2.0]));

    // Plain Diameter still lies on the plane.
    let (s, _) = Session::new(CommandId::Ellipse, 0, &ctx());
    let (s, _) = feed(s, "Diameter");
    let (s, _) = feed(s, "-4,0,0");
    let (s, _) = feed(s, "4,0,0");
    let (_, r) = feed(s, "0,2,0");
    assert!(close(ellipse_of(&r).axis2, [0.0, 2.0, 0.0]));
}

#[test]
fn corner_preview_is_the_ellipse_the_rectangle_makes() {
    let (s, _) = Session::new(CommandId::Ellipse, 0, &ctx());
    let (s, _) = feed(s, "Corner");
    let (s, _) = feed(s, "0,0,0");
    let cursor = [6.0, 4.0, 0.0];
    let w = s.dynamic_preview(Some(cursor)).expect("preview");
    assert_eq!(w.len(), 1);
    let (_, r) = s.feed(next(), 0, Input::Point(cursor), &ctx()).unwrap();
    let g = ellipse_of(&r);
    assert!(close(g.center, [3.0, 2.0, 0.0]));
    // Every preview point lies on the created ellipse ((x-3)/3)^2 + ((y-2)/2)^2 = 1,
    // and the preview reaches its axis ends.
    for p in &w[0] {
        let (u, v) = ((p[0] - 3.0) / 3.0, (p[1] - 2.0) / 2.0);
        let e = u * u + v * v;
        assert!((e - 1.0).abs() < 1e-12, "{p:?}");
    }
    assert!(w[0].iter().any(|p| close(*p, g.axis1)));
}
