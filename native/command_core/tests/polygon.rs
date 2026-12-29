//! Independent input/transition traces and C ABI contract tests for the native
//! `Polygon` command family (#321).
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Payload, Session, Transition,
};
use narwhal_command_core::polygon::{FLAG_EDGE, FLAG_FLIP, FLAG_INSCRIBED, FLAG_STAR, MAX_SIDES};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_effect_points, nc_session_feed,
    nc_session_polygon_state, nc_session_resolve, ContextRecord, EffectResult, InputRecord,
    PointsRecord, PolygonStateRecord, ReplyRecord, SessionConfig, SessionHandle, ABI_VERSION,
    INPUT_CANCEL, INPUT_ENTER, INPUT_POINT, INPUT_TEXT, MALFORMED, OK, OUTCOME_APPLIED, STALE,
    UNSUPPORTED,
};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn tilted_cplane() -> CPlane {
    // Orthonormal tilted CPlane: origin=(11,-7,4), x=(1,2,2)/3, y=(2,1,-2)/3, z=(-2,2,-1)/3.
    let x = [1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0];
    let y = [2.0 / 3.0, 1.0 / 3.0, -2.0 / 3.0];
    let z = [-2.0 / 3.0, 2.0 / 3.0, -1.0 / 3.0];
    CPlane {
        origin: [11.0, -7.0, 4.0],
        x,
        y,
        z,
    }
}

fn ctx_for(cplane: CPlane) -> Context<'static> {
    Context {
        cplane,
        model_unit: "Millimeters",
        selection: &[],
    }
}

const DEFAULT_PROMPT_CENTER: &str = "Center of inscribed polygon ( NumSides=5  Mode=Inscribed  Edge  Star  Vertical  AroundCurve ):";

#[test]
fn polygon_default_inscribed_prompt_and_effect_trace() {
    let ctx = ctx_for(CPlane::WORLD_TOP);
    let (s, r0) = Session::new(CommandId::Polygon, 0, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    assert_eq!(r0.prompt, DEFAULT_PROMPT_CENTER);
    assert_eq!(r0.message, "");

    // Center at (2, 3, 0)
    let (s, r1) = s.feed(1, 0, Input::Text("2,3"), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert_eq!(
        r1.prompt,
        "Corner of polygon ( NumSides=5  Mode=Inscribed ):"
    );
    assert_eq!(r1.message, "");

    // Corner at (10, 3, 0) -> planar radius 8, +x=(1,0,0), +y=(0,1,0)
    let (s, r2) = s.feed(2, 0, Input::Text("10,3"), &ctx).unwrap();
    assert_eq!(r2.transition, Transition::Effect);
    let eff = r2.effect.as_ref().expect("polygon effect");
    assert_eq!(eff.kind(), EffectKind::CreatePolygon);
    match eff.payload {
        Payload::CreatePolygon {
            center,
            x,
            y,
            radius,
            sides,
            inscribed,
        } => {
            assert!(dist3(center, [2.0, 3.0, 0.0]) < 1e-12);
            assert!(dist3(x, [1.0, 0.0, 0.0]) < 1e-12);
            assert!(dist3(y, [0.0, 1.0, 0.0]) < 1e-12);
            assert!((radius - 8.0).abs() < 1e-12);
            assert_eq!(sides, 5);
            assert!(inscribed);
        }
        ref other => panic!("unexpected payload: {other:?}"),
    }

    let (s, done) = s
        .resolve(
            2,
            eff.id,
            narwhal_command_core::engine::Outcome::Applied {
                revision: 1,
                text: "Polygon 01",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Created Polygon 01 (5 sides, r=8)");
    assert!(s.finished());
}

#[test]
fn polygon_numsides_bare_inline_pending_and_invalid_retries() {
    let ctx = ctx_for(CPlane::WORLD_TOP);

    // 1. Bare number at step 0 updates draft NumSides without advancing step.
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, r) = s.feed(1, 0, Input::Text("8"), &ctx).unwrap();
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "NumSides=8");
    assert!(r.prompt.contains("NumSides=8"));
    let snap = s.polygon_state().unwrap();
    assert_eq!(snap.num_sides, 8);
    assert_eq!(snap.step_index, 0);
    assert_eq!(snap.point_count, 0);

    // 2. Inline and abbreviated forms (`NumSides=6`, `NumS=7`) and pending sub-prompt.
    let (s, r) = s.feed(2, 0, Input::Text("NumS=7"), &ctx).unwrap();
    assert_eq!(r.message, "NumSides=7");
    let (s, r) = s.feed(3, 0, Input::Text("NumSides"), &ctx).unwrap();
    assert_eq!(r.prompt, "NumSides <7>:");
    assert_eq!(s.polygon_state().unwrap().pending_option, 1);

    // Invalid pending values keep the pending sub-prompt active and do not poison draft.
    for bad in ["2", "0", "-3", "3.5", "nan", "inf", "10001", "abc"] {
        let (s2, rb) = s.feed(4, 0, Input::Text(bad), &ctx).unwrap();
        assert_eq!(rb.transition, Transition::Prompt, "bad={bad}");
        assert!(!rb.message.is_empty(), "bad={bad}");
        assert_eq!(s2.polygon_state().unwrap().pending_option, 1, "bad={bad}");
        assert_eq!(s2.polygon_state().unwrap().num_sides, 7, "bad={bad}");
    }
    // Valid value clears pending sub-prompt.
    let (s, r) = s.feed(4, 0, Input::Text("9"), &ctx).unwrap();
    assert_eq!(r.message, "NumSides=9");
    assert_eq!(s.polygon_state().unwrap().pending_option, 0);
    assert_eq!(s.polygon_state().unwrap().num_sides, 9);

    // Pending `Mode` reports 1-based option index 10 (not 1/NumSides), and `Circ`/`Fl` abbreviations match.
    let (s_mode, rm) = s.feed(5, 0, Input::Text("Mode"), &ctx).unwrap();
    assert_eq!(s_mode.polygon_state().unwrap().pending_option, 10);
    assert!(rm.prompt.starts_with("Mode"));
    let (s_circ, rc) = s.feed(5, 0, Input::Text("Circ"), &ctx).unwrap();
    assert_eq!(
        rc.message,
        "Polygon: Circumscribed -- the radius reaches the midpoints of the sides"
    );
    assert_eq!(s_circ.polygon_state().unwrap().flags & FLAG_INSCRIBED, 0);
    let (s_flip, rf) = s_circ.feed(6, 0, Input::Text("Fl"), &ctx).unwrap();
    assert_eq!(rf.message, "Flip=Yes");
    assert_ne!(s_flip.polygon_state().unwrap().flags & FLAG_FLIP, 0);

    // 3. Invalid bare & inline counts at step 0 do not poison draft or progress.
    for bad in ["2", "0", "-3", "3.5", "nan", "inf", "10001"] {
        let (s_bare, rb) = s.feed(5, 0, Input::Text(bad), &ctx).unwrap();
        assert_eq!(rb.transition, Transition::Prompt);
        assert!(!rb.message.is_empty());
        assert_eq!(s_bare.polygon_state().unwrap().num_sides, 9);
        assert_eq!(s_bare.polygon_state().unwrap().step_index, 0);

        let inline = format!("NumSides={bad}");
        let (s_in, ri) = s.feed(5, 0, Input::Text(&inline), &ctx).unwrap();
        assert_eq!(ri.transition, Transition::Prompt);
        assert!(!ri.message.is_empty());
        assert_eq!(s_in.polygon_state().unwrap().num_sides, 9);
    }

    // 4. Max boundary (10_000) is accepted, 10_001 refused with limit message.
    let (s, r) = s
        .feed(5, 0, Input::Text(&format!("NumSides={MAX_SIDES}")), &ctx)
        .unwrap();
    assert_eq!(r.message, format!("NumSides={MAX_SIDES}"));
    let (_, r) = s
        .feed(
            6,
            0,
            Input::Text(&format!("NumSides={}", MAX_SIDES + 1)),
            &ctx,
        )
        .unwrap();
    assert_eq!(
        r.message,
        format!("Polygon: interactive side-count limit is {MAX_SIDES}")
    );
}

#[test]
fn polygon_mode_inscribed_circumscribed_and_tilted_cplane_frame() {
    let plane = tilted_cplane();
    let ctx = ctx_for(plane);

    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, r) = s
        .feed(1, 0, Input::Text("Mode=Circumscribed"), &ctx)
        .unwrap();
    assert_eq!(
        r.message,
        "Polygon: Circumscribed -- the radius reaches the midpoints of the sides"
    );
    assert!(r.prompt.starts_with("Center of circumscribed polygon "));
    assert!(r.prompt.contains("Mode=Circumscribed"));
    assert_eq!(s.polygon_state().unwrap().flags & FLAG_INSCRIBED, 0);

    // Pick center at CPlane (2, 3, 1), corner at CPlane (5, 7, 3) -> du=3, dv=4, planar r=5.
    let (s, r) = s.feed(2, 0, Input::Text("2,3,1"), &ctx).unwrap();
    assert_eq!(
        r.prompt,
        "Midpoint of polygon edge ( NumSides=5  Mode=Circumscribed ):"
    );
    // Can also change NumSides explicitly after center.
    let (s, r) = s.feed(3, 0, Input::Text("NumSides=8"), &ctx).unwrap();
    assert_eq!(r.message, "NumSides=8");

    // Picked world point for (5, 7, 3) in tilted CPlane.
    let corner_world = plane.to_world(5.0, 7.0, 3.0);
    let (_, r) = s.feed(4, 0, Input::Point(corner_world), &ctx).unwrap();
    assert_eq!(r.transition, Transition::Effect);
    let eff = r.effect.unwrap();
    match eff.payload {
        Payload::CreatePolygon {
            center,
            x,
            y,
            radius,
            sides,
            inscribed,
        } => {
            let expected_center = plane.to_world(2.0, 3.0, 1.0);
            let expected_x = plane.vector_to_world(3.0 / 5.0, 4.0 / 5.0, 0.0);
            let expected_y = plane.vector_to_world(-4.0 / 5.0, 3.0 / 5.0, 0.0);
            assert!(dist3(center, expected_center) < 1e-12);
            assert!(dist3(x, expected_x) < 1e-12);
            assert!(dist3(y, expected_y) < 1e-12);
            // Planar radius is 5.0 (NOT spatial sqrt(3^2 + 4^2 + 2^2) = sqrt(29)).
            assert!((radius - 5.0).abs() < 1e-12);
            assert_eq!(sides, 8);
            assert!(!inscribed);
        }
        other => panic!("unexpected payload: {other:?}"),
    }
}

#[test]
fn polygon_edge_mode_flip_and_tilted_cplane_vertices() {
    let plane = tilted_cplane();
    let ctx = ctx_for(plane);

    for flip in [false, true] {
        let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
        let (s, r) = s.feed(1, 0, Input::Text("NumSides=4"), &ctx).unwrap();
        assert_eq!(r.message, "NumSides=4");
        let (s, r) = s.feed(2, 0, Input::Text("Edge"), &ctx).unwrap();
        assert_eq!(
            r.message,
            "Polygon: Edge mode -- pick the two ends of one side"
        );
        assert_eq!(
            r.prompt,
            "Start of edge ( NumSides=4  Flip=No  Vertical  AroundCurve ):"
        );
        assert_ne!(s.polygon_state().unwrap().flags & FLAG_EDGE, 0);

        let (s, r) = s.feed(3, 0, Input::Text("2,3,1"), &ctx).unwrap();
        assert_eq!(r.prompt, "End of edge ( NumSides=4  Flip=No ):");
        // Edge refused after first point.
        let (s, r_late) = s.feed(4, 0, Input::Text("Edge"), &ctx).unwrap();
        assert_eq!(
            r_late.message,
            "Polygon: Edge is chosen before the first point"
        );

        let mut req = 5;
        let s = if flip {
            let (s, rf) = s.feed(req, 0, Input::Text("Flip=Yes"), &ctx).unwrap();
            req += 1;
            assert_eq!(rf.message, "Flip=Yes");
            assert_ne!(s.polygon_state().unwrap().flags & FLAG_FLIP, 0);
            s
        } else {
            s
        };

        // End of edge at (5, 3, 4) -> edge length 3 along +u, preserving start elevation w=1.
        let (s, r) = s
            .feed(req, 0, Input::Point(plane.to_world(5.0, 3.0, 4.0)), &ctx)
            .unwrap();
        assert_eq!(r.transition, Transition::Effect);
        let eff = r.effect.unwrap();
        assert_eq!(eff.kind(), EffectKind::CreatePolygonPolyline);
        match eff.payload {
            Payload::CreatePolygonPolyline {
                ref points,
                sides,
                star,
            } => {
                assert_eq!(sides, 4);
                assert!(!star);
                assert_eq!(points.len(), 5);
                // Closed square in tilted CPlane at w=1.
                let dy = if flip { -3.0 } else { 3.0 };
                let expected = [
                    plane.to_world(2.0, 3.0, 1.0),
                    plane.to_world(5.0, 3.0, 1.0),
                    plane.to_world(5.0, 3.0 + dy, 1.0),
                    plane.to_world(2.0, 3.0 + dy, 1.0),
                    plane.to_world(2.0, 3.0, 1.0),
                ];
                for (actual, want) in points.iter().zip(expected.iter()) {
                    assert!(
                        dist3(*actual, *want) < 1e-11,
                        "actual={actual:?} want={want:?}"
                    );
                }
            }
            ref other => panic!("unexpected payload: {other:?}"),
        }
        let (_, done) = s
            .resolve(
                req,
                eff.id,
                narwhal_command_core::engine::Outcome::Applied {
                    revision: 1,
                    text: "Polygon 01",
                },
            )
            .unwrap();
        assert_eq!(done.message, "Created Polygon 01 (4 sides, by edge)");
    }
}

#[test]
fn polygon_star_mode_automatic_and_typed_inner_radius() {
    let ctx = ctx_for(CPlane::WORLD_TOP);

    // 1. 5-point star with Enter automatic inner radius: r2 = r1 * cos(2*pi/5) / cos(pi/5).
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, r) = s.feed(1, 0, Input::Text("Star"), &ctx).unwrap();
    assert_eq!(r.message, "");
    assert_eq!(
        r.prompt,
        "Center of star ( NumSides=5  Vertical  AroundCurve ):"
    );
    assert_ne!(s.polygon_state().unwrap().flags & FLAG_STAR, 0);

    let (s, r) = s.feed(2, 0, Input::Text("0,0"), &ctx).unwrap();
    assert_eq!(r.prompt, "Corner of star ( NumSides=5 ):");
    let (s, r) = s.feed(3, 0, Input::Text("10,0"), &ctx).unwrap();
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.prompt,
        "Second star radius. Press Enter for automatic ( NumSides=5 ):"
    );
    assert_eq!(s.polygon_state().unwrap().step_index, 2);

    let (s, r) = s.feed(4, 0, Input::Enter, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Effect);
    let eff = r.effect.unwrap();
    let expected_r2 = 10.0 * (2.0 * PI / 5.0).dcos() / (PI / 5.0).dcos();
    match eff.payload {
        Payload::CreatePolygonPolyline {
            ref points,
            sides,
            star,
        } => {
            assert_eq!(sides, 5);
            assert!(star);
            assert_eq!(points.len(), 11);
            // Vertex 0 is outer (10, 0, 0); vertex 1 is inner at angle pi/5, radius expected_r2.
            assert!(dist3(points[0], [10.0, 0.0, 0.0]) < 1e-12);
            let want_v1 = [
                expected_r2 * (PI / 5.0).dcos(),
                expected_r2 * (PI / 5.0).dsin(),
                0.0,
            ];
            assert!(dist3(points[1], want_v1) < 1e-12);
            assert!(dist3(points[0], points[10]) < 1e-12);
        }
        ref other => panic!("unexpected payload: {other:?}"),
    }
    let (_, done) = s
        .resolve(
            4,
            eff.id,
            narwhal_command_core::engine::Outcome::Applied {
                revision: 1,
                text: "Polygon 01",
            },
        )
        .unwrap();
    assert_eq!(done.message, "Created Polygon 01 (5-point star)");

    // 2. 4-point star: Enter cancels (automatic requires >= 5 sides), typed radius works.
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, _) = s.feed(1, 0, Input::Text("4"), &ctx).unwrap();
    let (s, _) = s.feed(2, 0, Input::Text("Star"), &ctx).unwrap();
    let (s, _) = s.feed(3, 0, Input::Text("0,0"), &ctx).unwrap();
    let (s, _) = s.feed(4, 0, Input::Text("10,0"), &ctx).unwrap();
    let (_, r_cancel) = s.feed(5, 0, Input::Enter, &ctx).unwrap();
    assert_eq!(r_cancel.transition, Transition::Cancelled);
    assert_eq!(r_cancel.message, "Polygon cancelled");

    let (_, r_typed) = s.feed(5, 0, Input::Text("3"), &ctx).unwrap();
    assert_eq!(r_typed.transition, Transition::Effect);
    if let Payload::CreatePolygonPolyline { points, sides, .. } = r_typed.effect.unwrap().payload {
        assert_eq!(sides, 4);
        assert_eq!(points.len(), 9);
        let r_inner = dist3(points[1], [0.0, 0.0, 0.0]);
        assert!((r_inner - 3.0).abs() < 1e-12);
    } else {
        panic!("expected star polyline");
    }
}

#[test]
fn polygon_automatic_toggle_draws_the_regular_star_or_refuses_by_name() {
    let ctx = ctx_for(CPlane::WORLD_TOP);
    let expected_r2 = 10.0 * (2.0 * PI / 6.0).dcos() / (PI / 6.0).dcos();

    // Default centre flow + Automatic=Yes + 6 sides -> the regular star, no extra prompt.
    for star_mode in [false, true] {
        let (mut s, _) = Session::new(CommandId::Polygon, 0, &ctx);
        let mut feeds = vec!["Automatic", "6"];
        if star_mode {
            feeds.insert(0, "Star");
        }
        feeds.extend(["0,0", "10,0"]);
        let mut last = None;
        for (serial, text) in (1..).zip(feeds) {
            let (next, r) = s.feed(serial, 0, Input::Text(text), &ctx).unwrap();
            s = next;
            last = Some(r);
        }
        let r = last.unwrap();
        assert_eq!(r.transition, Transition::Effect, "star_mode={star_mode}");
        match r.effect.unwrap().payload {
            Payload::CreatePolygonPolyline {
                ref points,
                sides,
                star,
            } => {
                assert!(star);
                assert_eq!((sides, points.len()), (6, 13));
                assert!(dist3(points[0], [10.0, 0.0, 0.0]) < 1e-12);
                let inner = [
                    expected_r2 * (PI / 6.0).dcos(),
                    expected_r2 * (PI / 6.0).dsin(),
                    0.0,
                ];
                assert!(dist3(points[1], inner) < 1e-12);
            }
            ref other => panic!("unexpected payload: {other:?}"),
        }
    }

    // Below 5 sides the help gives Automatic no effect: the regular polygon.
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, _) = s.feed(1, 0, Input::Text("Automatic"), &ctx).unwrap();
    let (s, _) = s.feed(2, 0, Input::Text("4"), &ctx).unwrap();
    let (s, _) = s.feed(3, 0, Input::Text("0,0"), &ctx).unwrap();
    let (_, r) = s.feed(4, 0, Input::Text("10,0"), &ctx).unwrap();
    assert_eq!(r.effect.unwrap().kind(), EffectKind::CreatePolygon);

    // Circumscribed / Edge + Automatic are refused by name, never drawn plain.
    for (mode, a, b) in [("Circumscribed", "0,0", "10,0"), ("Edge", "0,0", "10,0")] {
        let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
        let (s, _) = s.feed(1, 0, Input::Text(mode), &ctx).unwrap();
        let (s, _) = s.feed(2, 0, Input::Text("Automatic"), &ctx).unwrap();
        let (s, _) = s.feed(3, 0, Input::Text(a), &ctx).unwrap();
        let (_, r) = s.feed(4, 0, Input::Text(b), &ctx).unwrap();
        assert!(r.effect.is_none());
        assert_eq!(
            r.message,
            format!("Polygon: Automatic is not implemented for {mode} polygons yet; the polygon was not created")
        );
    }
}

#[test]
fn polygon_enter_escape_cancel_unimplemented_options_and_zero_radius_refusal() {
    let ctx = ctx_for(CPlane::WORLD_TOP);

    // Unimplemented modes refuse by name and stay active.
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, rv) = s.feed(1, 0, Input::Text("Vertical"), &ctx).unwrap();
    assert_eq!(rv.transition, Transition::Prompt);
    assert_eq!(
        rv.message,
        "Polygon: the Vertical option is not implemented yet"
    );
    let (s, ra) = s.feed(2, 0, Input::Text("AroundCurve"), &ctx).unwrap();
    assert_eq!(ra.transition, Transition::Prompt);
    assert_eq!(
        ra.message,
        "Polygon: the AroundCurve option is not implemented yet"
    );

    // Enter at step 0 cancels cleanly with no effect.
    let (_, r) = s.feed(3, 0, Input::Enter, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Polygon cancelled");
    assert!(r.effect.is_none());

    // Escape at step 1 cancels cleanly with no effect.
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, _) = s.feed(1, 0, Input::Text("2,3"), &ctx).unwrap();
    let (_, r) = s.feed(2, 0, Input::Cancel, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Polygon cancelled");
    assert!(r.effect.is_none());

    // Zero planar radius ends with refusal message, no effect.
    let (s, _) = Session::new(CommandId::Polygon, 0, &ctx);
    let (s, _) = s.feed(1, 0, Input::Text("2,3"), &ctx).unwrap();
    let (_, r) = s.feed(2, 0, Input::Text("2,3"), &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Polygon: radius must be positive in the construction plane"
    );
    assert!(r.effect.is_none());
}

#[test]
fn polygon_c_abi_session_and_state_snapshot_contract() {
    let mut prompt = [0u8; 512];
    let mut message = [0u8; 512];
    let make_reply = |p: &mut [u8], m: &mut [u8]| ReplyRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ReplyRecord>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        effect_kind: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        point: [0.0; 3],
        prompt: p.as_mut_ptr(),
        prompt_capacity: p.len(),
        prompt_len: 0,
        message: m.as_mut_ptr(),
        message_capacity: m.len(),
        message_len: 0,
    };

    let unit = b"Millimeters";
    let cplane = tilted_cplane();
    let ctx = ContextRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ContextRecord>() as u32,
        origin: cplane.origin,
        xaxis: cplane.x,
        yaxis: cplane.y,
        zaxis: cplane.z,
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: std::ptr::null(),
        selection_len: 0,
    };
    let config = SessionConfig {
        version: ABI_VERSION,
        size: std::mem::size_of::<SessionConfig>() as u32,
        command: CommandId::Polygon as u32,
        reserved: 0,
        document_revision: 0,
        context: &ctx,
    };
    let mut reply = make_reply(&mut prompt, &mut message);
    let created = unsafe { nc_session_create(&config, &mut reply) };
    assert_eq!(created.status, OK);
    let session = created.session;

    // Query polygon state via C ABI.
    let mut state = PolygonStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PolygonStateRecord>() as u32,
        step_index: 99,
        pending_option: 99,
        num_sides: 0,
        flags: 0,
        point_count: 99,
        reserved: 0,
        points: [[0.0; 3]; 2],
    };
    assert_eq!(unsafe { nc_session_polygon_state(session, &mut state) }, OK);
    assert_eq!(state.step_index, 0);
    assert_eq!(state.pending_option, 0);
    assert_eq!(state.num_sides, 5);
    assert_eq!(state.flags, FLAG_INSCRIBED);
    assert_eq!(state.point_count, 0);

    // Feed center "2,3"
    let center_txt = b"2,3";
    let inp1 = InputRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<InputRecord>() as u32,
        request: 1,
        document_revision: 0,
        kind: INPUT_TEXT,
        reserved: 0,
        point: [0.0; 3],
        text: center_txt.as_ptr(),
        text_len: center_txt.len(),
        context: &ctx,
    };
    assert_eq!(unsafe { nc_session_feed(session, &inp1, &mut reply) }, OK);
    assert_eq!(unsafe { nc_session_polygon_state(session, &mut state) }, OK);
    assert_eq!(state.step_index, 1);
    assert_eq!(state.point_count, 1);
    assert!(dist3(state.points[0], cplane.to_world(2.0, 3.0, 0.0)) < 1e-12);

    // Feed corner "5,7" -> CreatePolygon effect with 4 points.
    let corner_txt = b"5,7";
    let inp2 = InputRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<InputRecord>() as u32,
        request: 2,
        document_revision: 0,
        kind: INPUT_TEXT,
        reserved: 0,
        point: [0.0; 3],
        text: corner_txt.as_ptr(),
        text_len: corner_txt.len(),
        context: &ctx,
    };
    assert_eq!(unsafe { nc_session_feed(session, &inp2, &mut reply) }, OK);
    assert_eq!(reply.transition, Transition::Effect as u32);
    assert_eq!(reply.effect_kind, EffectKind::CreatePolygon as u32);

    let mut pts = [[0.0; 3]; 4];
    let mut pts_rec = PointsRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PointsRecord>() as u32,
        request: 2,
        effect: reply.effect,
        count: 0,
        reserved: 0,
        points: pts.as_mut_ptr(),
        points_capacity: pts.len(),
    };
    assert_eq!(
        unsafe { nc_session_effect_points(session, &mut pts_rec) },
        OK
    );
    assert_eq!(pts_rec.count, 4);
    assert!((pts[3][0] - 5.0).abs() < 1e-12); // radius = hypot(3, 4) = 5
    assert_eq!(pts[3][1], 5.0); // sides = 5
    assert_eq!(pts[3][2], 1.0); // inscribed = true

    // Resolve APPLIED.
    let name = b"Polygon 01";
    let res = EffectResult {
        version: ABI_VERSION,
        size: std::mem::size_of::<EffectResult>() as u32,
        request: 2,
        effect: reply.effect,
        document_revision: 1,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: name.as_ptr(),
        text_len: name.len(),
    };
    assert_eq!(unsafe { nc_session_resolve(session, &res, &mut reply) }, OK);
    assert_eq!(reply.transition, Transition::Done as u32);

    // Malformed and stale state queries fail closed.
    assert_eq!(
        unsafe { nc_session_polygon_state(session, std::ptr::null_mut()) },
        MALFORMED
    );
    assert_eq!(nc_session_destroy(session), OK);
    assert_eq!(
        unsafe { nc_session_polygon_state(session, &mut state) },
        STALE
    );

    // Non-polygon session refuses polygon_state with UNSUPPORTED.
    let pt_cfg = SessionConfig {
        command: CommandId::Point as u32,
        ..config
    };
    let pt_created = unsafe { nc_session_create(&pt_cfg, &mut reply) };
    assert_eq!(pt_created.status, OK);
    assert_eq!(
        unsafe { nc_session_polygon_state(pt_created.session, &mut state) },
        UNSUPPORTED
    );
    assert_eq!(nc_session_destroy(pt_created.session), OK);
    let _ = (
        INPUT_CANCEL,
        INPUT_ENTER,
        INPUT_POINT,
        Error::Unsupported,
        SessionHandle::default(),
    );
}
