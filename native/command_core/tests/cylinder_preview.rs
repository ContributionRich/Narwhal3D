//! Cylinder's live preview keeps a PICKED radius while the height follows the cursor
//! (MEASURED `preview.preview_cylinder`: Python's DISTANCE step holds the picked radius as
//! its float, so the base circle stops growing once the radius is clicked). Parity pair
//! creation/cylinder_mouse 02: native's base circle followed the height cursor instead.
use narwhal_command_core::engine::{CommandId, Input, Session};
use narwhal_command_core::protocol::{CPlane, Context};

fn ctx() -> Context<'static> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection: &[],
    }
}

#[test]
fn a_picked_radius_stays_while_the_height_is_picked() {
    let (mut s, _) = Session::new(CommandId::Cylinder, 0, &ctx());
    for (k, p) in [[0.0, 0.0, 0.0], [3.0, 4.0, 0.0]].into_iter().enumerate() {
        s = s.feed(k as u64 + 1, 0, Input::Point(p), &ctx()).unwrap().0;
    }
    // The height cursor 10 away: the base circle must keep radius 5.
    let wires = s.dynamic_preview(Some([10.0, 0.0, 0.0])).expect("preview");
    let base = &wires[0];
    assert!(base.len() > 8);
    for p in base {
        let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
        assert!(
            (r - 5.0).abs() < 1e-9 && p[2].abs() < 1e-12,
            "base point {p:?}"
        );
    }
    // The top circle is lifted by the cursor distance along the CPlane normal.
    assert!(wires[1].iter().all(|p| (p[2] - 10.0).abs() < 1e-9));
}
