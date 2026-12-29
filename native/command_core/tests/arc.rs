//! Independent input/transition traces and C ABI contract tests for native `Arc` (#322).
//!
//! Every expected world point and message is derived independently by hand / closed-form
//! circle geometry, never captured from the implementation under test.
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context, Value};
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_effect_points, nc_session_feed,
    nc_session_preview_points, PointsRecord, ReplyRecord, SessionConfig, ABI_VERSION, CAPACITY,
    CLOSED, MALFORMED, OK,
};
use std::f64::consts::FRAC_1_SQRT_2;
use std::ptr;

fn approx_pt(got: [f64; 3], want: [f64; 3], tol: f64, label: &str) {
    for i in 0..3 {
        assert!(
            (got[i] - want[i]).abs() <= tol,
            "{label}: axis {i} got {} want {} (diff {})",
            got[i],
            want[i],
            (got[i] - want[i]).abs()
        );
    }
}

fn feed_text(
    session: Session,
    req: u64,
    rev: u64,
    text: &str,
    ctx: &Context,
) -> (Session, narwhal_command_core::engine::Reply) {
    session
        .feed(req, rev, Input::Text(text), ctx)
        .unwrap_or_else(|e| panic!("feed {text:?} failed: {e:?}"))
}

#[test]
fn arc_center_default_prompts_typed_angle_and_picked_end() {
    let ctx = Context::default();
    let (s, r0) = Session::new(CommandId::Arc, 10, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    // MEASURED (reference): the first prompt lists exactly these.
    assert_eq!(
        r0.prompt,
        "Center of arc ( Deformable=No  StartPoint  Tangent  Extension ):"
    );
    let (_, r_ext) = feed_text(s.clone(), 1, 10, "Extension", &ctx);
    assert_eq!(
        r_ext.message,
        "Arc: the Extension option is not implemented yet"
    );
    assert_eq!(r_ext.prompt, r0.prompt);
    // The other flow options are offered from the start-of-arc step.
    let (_, r_start) = feed_text(s.clone(), 1, 10, "1,1,0", &ctx);
    for opt in [
        "Center",
        "Midpoint",
        "Deformable=No",
        "StartPoint",
        "Direction",
        "ThroughPoint",
        "Tangent",
        "Radius",
        "Counterclockwise=No",
        "Clockwise=No",
    ] {
        assert!(
            r_start.prompt.contains(opt),
            "missing {opt} in {:?}",
            r_start.prompt
        );
    }

    // Center=(1,1,0), Start=(4,1,0), Angle=90 -> CCW quarter arc of radius 3.
    let (s, r1) = feed_text(s, 1, 10, "1,1,0", &ctx);
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(r1.prompt.starts_with("Start of arc ("));
    assert_eq!(s.preview_points().unwrap(), vec![[1.0, 1.0, 0.0]]);

    let (s, r2) = feed_text(s, 2, 10, "4,1,0", &ctx);
    assert_eq!(r2.transition, Transition::Prompt);
    assert!(r2.prompt.starts_with("End point or angle ("));
    assert_eq!(
        s.preview_points().unwrap(),
        vec![[1.0, 1.0, 0.0], [4.0, 1.0, 0.0]]
    );

    let (s, r3) = feed_text(s, 3, 10, "90", &ctx);
    assert_eq!(r3.transition, Transition::Effect);
    let eff = r3.effect.as_ref().unwrap();
    assert_eq!(eff.kind(), EffectKind::CreateArc);
    let Payload::CreateArc(start, mid, end) = eff.payload else {
        panic!("expected CreateArc payload");
    };
    approx_pt(start, [4.0, 1.0, 0.0], 1e-12, "ccw start");
    approx_pt(
        mid,
        [1.0 + 3.0 * FRAC_1_SQRT_2, 1.0 + 3.0 * FRAC_1_SQRT_2, 0.0],
        1e-12,
        "ccw mid",
    );
    approx_pt(end, [1.0, 4.0, 0.0], 1e-12, "ccw end");
    assert_eq!(s.effect_points(3, eff.id).unwrap(), vec![start, mid, end]);

    let (s, done) = s
        .resolve(
            3,
            eff.id,
            Outcome::Applied {
                revision: 11,
                text: "Arc1",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Created Arc1");
    assert!(s.finished());

    // Negative angle -90 -> CW quarter arc (4,1,0) -> (1,-2,0).
    let (s, _) = Session::new(CommandId::Arc, 11, &ctx);
    let (s, _) = feed_text(s, 1, 11, "1,1,0", &ctx);
    let (s, _) = feed_text(s, 2, 11, "4,1,0", &ctx);
    let (_, r3) = feed_text(s, 3, 11, "-90", &ctx);
    let Payload::CreateArc(start, mid, end) = r3.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [4.0, 1.0, 0.0], 1e-12, "cw start");
    approx_pt(
        mid,
        [1.0 + 3.0 * FRAC_1_SQRT_2, 1.0 - 3.0 * FRAC_1_SQRT_2, 0.0],
        1e-12,
        "cw mid",
    );
    approx_pt(end, [1.0, -2.0, 0.0], 1e-12, "cw end");

    // Picked end point off-circle (1,5,0) fixes end angle 90 deg at radius 3.
    let (s, _) = Session::new(CommandId::Arc, 11, &ctx);
    let (s, _) = s.feed(1, 11, Input::Point([1.0, 1.0, 0.0]), &ctx).unwrap();
    let (s, _) = s.feed(2, 11, Input::Point([4.0, 1.0, 0.0]), &ctx).unwrap();
    let (_, r3) = s.feed(3, 11, Input::Point([1.0, 5.0, 0.0]), &ctx).unwrap();
    let Payload::CreateArc(start, mid, end) = r3.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [4.0, 1.0, 0.0], 1e-12, "picked start");
    approx_pt(
        mid,
        [1.0 + 3.0 * FRAC_1_SQRT_2, 1.0 + 3.0 * FRAC_1_SQRT_2, 0.0],
        1e-12,
        "picked mid",
    );
    approx_pt(end, [1.0, 4.0, 0.0], 1e-12, "picked end");
}

#[test]
fn arc_non_world_cplane_typed_and_picked() {
    // Shifted YZ CPlane: origin (10,20,30), x=(0,1,0), y=(0,0,1), z=(1,0,0).
    let yz = CPlane {
        origin: [10.0, 20.0, 30.0],
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [1.0, 0.0, 0.0],
    };
    let ctx = Context {
        cplane: yz,
        model_unit: "Millimeters",
        selection: &[],
    };
    // Typed CPlane coordinates: center=(0,0,0), start=(5,0,0), angle=90.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "0,0,0", &ctx);
    let (s, _) = feed_text(s, 2, 1, "5,0,0", &ctx);
    assert_eq!(
        s.preview_points().unwrap(),
        vec![[10.0, 20.0, 30.0], [10.0, 25.0, 30.0]]
    );
    let (_, r3) = feed_text(s, 3, 1, "90", &ctx);
    let Payload::CreateArc(start, mid, end) = r3.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [10.0, 25.0, 30.0], 1e-12, "cplane typed start");
    approx_pt(
        mid,
        [10.0, 20.0 + 5.0 * FRAC_1_SQRT_2, 30.0 + 5.0 * FRAC_1_SQRT_2],
        1e-12,
        "cplane typed mid",
    );
    approx_pt(end, [10.0, 20.0, 35.0], 1e-12, "cplane typed end");

    // Picked world points on the same non-world CPlane (radius 4, 180 deg).
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = s
        .feed(1, 1, Input::Point([10.0, 20.0, 30.0]), &ctx)
        .unwrap();
    let (s, _) = s
        .feed(2, 1, Input::Point([10.0, 24.0, 30.0]), &ctx)
        .unwrap();
    let (_, r3) = s
        .feed(3, 1, Input::Point([10.0, 14.0, 30.0]), &ctx)
        .unwrap();
    let Payload::CreateArc(start, mid, end) = r3.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [10.0, 24.0, 30.0], 1e-12, "cplane picked start");
    approx_pt(mid, [10.0, 20.0, 34.0], 1e-12, "cplane picked mid");
    approx_pt(end, [10.0, 16.0, 30.0], 1e-12, "cplane picked end");
}

#[test]
fn arc_startpoint_and_throughpoint_trace() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);

    // ThroughPoint before StartPoint is refused.
    let (s, r) = feed_text(s, 1, 1, "ThroughPoint", &ctx);
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.message,
        "Arc: ThroughPoint follows StartPoint; choose StartPoint first"
    );

    // Switch to StartPoint.
    let (s, r) = feed_text(s, 2, 1, "StartPoint", &ctx);
    assert_eq!(r.message, "Arc: StartPoint mode");
    assert!(r.prompt.starts_with("Start of arc ("));

    // ThroughPoint after StartPoint at step 0 succeeds.
    let (s, r) = feed_text(s, 3, 1, "ThroughPoint", &ctx);
    assert_eq!(
        r.message,
        "Arc: ThroughPoint -- pick the end, then a point the arc passes through"
    );

    let (s, r) = feed_text(s, 4, 1, "0,0,0", &ctx);
    assert!(r.prompt.starts_with("End of arc ("));

    // ThroughPoint at step 1 (before end) still succeeds.
    let (s, r) = feed_text(s, 5, 1, "ThroughPoint", &ctx);
    assert_eq!(
        r.message,
        "Arc: ThroughPoint -- pick the end, then a point the arc passes through"
    );

    let (s, r) = feed_text(s, 6, 1, "4,0,4", &ctx);
    assert!(r.prompt.starts_with("Point on arc ("));

    // ThroughPoint at step 2 (after end) is refused.
    let (s, r) = feed_text(s, 7, 1, "ThroughPoint", &ctx);
    assert_eq!(
        r.message,
        "Arc: ThroughPoint is chosen before the end of the arc"
    );

    // A bare number at Point on arc is NOT an angle in StartPoint flow; re-prompts.
    let (s, r) = feed_text(s, 8, 1, "90", &ctx);
    assert_eq!(r.transition, Transition::Prompt);
    assert!(r.prompt.starts_with("Point on arc ("));

    let (_, r) = feed_text(s, 9, 1, "2,2,2", &ctx);
    assert_eq!(r.transition, Transition::Effect);
    let Payload::CreateArc(start, on_arc, end) = r.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [0.0, 0.0, 0.0], 1e-12, "3pt start");
    approx_pt(on_arc, [2.0, 2.0, 2.0], 1e-12, "3pt on_arc");
    approx_pt(end, [4.0, 0.0, 4.0], 1e-12, "3pt end");

    // Collinear points cancel cleanly with no effect.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "StartPoint", &ctx);
    let (s, _) = feed_text(s, 2, 1, "0,0,0", &ctx);
    let (s, _) = feed_text(s, 3, 1, "4,0,0", &ctx);
    let (s, r) = feed_text(s, 4, 1, "2,0,0", &ctx);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Arc: the three points are collinear and cannot define an arc"
    );
    assert!(s.finished());
}

#[test]
fn arc_direction_mode_exact_geometry_and_refusals() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, r) = feed_text(s, 1, 1, "Direction", &ctx);
    assert_eq!(r.message, "Arc: Direction mode");
    assert!(r.prompt.starts_with("Start of arc ("));

    let (s, r) = feed_text(s, 2, 1, "0,0,0", &ctx);
    assert!(r.prompt.starts_with("Direction at start ("));

    let (s, r) = feed_text(s, 3, 1, "0,1,0", &ctx);
    assert!(r.prompt.starts_with("End of arc ("));

    // Start (0,0,0), tangent +Y, End (2,0,0) -> semicircle center (1,0,0) radius 1, mid (1,1,0).
    let (_, r) = feed_text(s, 4, 1, "2,0,0", &ctx);
    assert_eq!(r.transition, Transition::Effect);
    let Payload::CreateArc(start, mid, end) = r.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [0.0, 0.0, 0.0], 1e-12, "dir start");
    approx_pt(mid, [1.0, 1.0, 0.0], 1e-12, "dir mid");
    approx_pt(end, [2.0, 0.0, 0.0], 1e-12, "dir end");

    // End on start direction -> refused.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "Direction", &ctx);
    let (s, _) = feed_text(s, 2, 1, "0,0,0", &ctx);
    let (s, _) = feed_text(s, 3, 1, "0,1,0", &ctx);
    let (_, r) = feed_text(s, 4, 1, "0,5,0", &ctx);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Arc: the end lies on the start direction, so the arc would be a line"
    );

    // Direction == Start -> refused.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "Direction", &ctx);
    let (s, _) = feed_text(s, 2, 1, "1,2,0", &ctx);
    let (s, _) = feed_text(s, 3, 1, "1,2,0", &ctx);
    let (_, r) = feed_text(s, 4, 1, "3,2,0", &ctx);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Arc: the direction and the end must differ from the start"
    );
}

#[test]
fn arc_midpoint_mode_exact_geometry_and_refusals() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, r) = feed_text(s, 1, 1, "Midpoint", &ctx);
    assert_eq!(r.message, "Arc: Midpoint mode");
    assert!(r.prompt.starts_with("Midpoint of arc ("));

    let (s, r) = feed_text(s, 2, 1, "0,1,0", &ctx);
    assert!(r.prompt.starts_with("End of arc ("));

    let (s, r) = feed_text(s, 3, 1, "1,0,0", &ctx);
    assert!(r.prompt.starts_with("Point on arc ("));

    // Unit circle upper semicircle: mid=(0,1,0), end=(1,0,0), on_arc=(cos 30, sin 30, 0).
    let (_, r) = s
        .feed(4, 1, Input::Point([0.8660254037844386, 0.5, 0.0]), &ctx)
        .unwrap();
    assert_eq!(r.transition, Transition::Effect);
    let Payload::CreateArc(start, mid, end) = r.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [-1.0, 0.0, 0.0], 1e-12, "mid start");
    approx_pt(mid, [0.0, 1.0, 0.0], 1e-12, "mid mid");
    approx_pt(end, [1.0, 0.0, 0.0], 1e-12, "mid end");

    // End opposite midpoint -> whole circle refusal.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "Midpoint", &ctx);
    let (s, _) = feed_text(s, 2, 1, "0,1,0", &ctx);
    let (s, _) = feed_text(s, 3, 1, "0,-1,0", &ctx);
    let (_, r) = feed_text(s, 4, 1, "1,0,0", &ctx);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Arc: the end is opposite the midpoint, so the arc would be a whole circle"
    );

    // Point on arc outside [start, end] -> refusal.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "Midpoint", &ctx);
    let (s, _) = feed_text(s, 2, 1, "0,1,0", &ctx);
    let (s, _) = feed_text(s, 3, 1, "1,0,0", &ctx);
    let (_, r) = feed_text(s, 4, 1, "0,-1,0", &ctx);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Arc: the point on arc must lie between the start and the end of the arc"
    );
}

#[test]
fn arc_options_invalid_retry_enter_escape_and_tangent_handoff() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);

    // Toggle options and value option.
    // BH-0004: Deformable is refused by name and stays No (never confirmed as applied).
    let (s, r) = feed_text(s, 1, 1, "Deformable", &ctx);
    assert_eq!(
        r.message,
        "Arc: the Deformable option is not implemented yet"
    );
    assert!(r.prompt.contains("Deformable=No"));
    // The direction toggles are mutually exclusive.
    let (s, r) = feed_text(s, 2, 1, "Counterclockwise", &ctx);
    assert_eq!(r.message, "Counterclockwise=Yes");
    let (s, r) = feed_text(s, 3, 1, "Clockwise", &ctx);
    assert_eq!(r.message, "Clockwise=Yes");
    let opt = |s: &Session, n: &str| s.protocol().option_value(n).cloned();
    assert_eq!(opt(&s, "Counterclockwise"), Some(Value::Bool(false)));
    assert_eq!(opt(&s, "Clockwise"), Some(Value::Bool(true)));
    // Radius belongs to Tangent: stored for the hand-off, and the reply says so.
    let (s, r) = feed_text(s, 4, 1, "Radius=5", &ctx);
    assert_eq!(
        r.message,
        "Radius=5 (used by Tangent; choose Tangent to draw a tangent arc)"
    );
    assert_eq!(opt(&s, "Radius"), Some(Value::Number(5.0)));
    let (s, r) = feed_text(s, 5, 1, "Radius", &ctx);
    assert_eq!(r.prompt, "Radius <5>:");
    let (s, r) = s.feed(6, 1, Input::Enter, &ctx).unwrap();
    assert_eq!(r.message, "Radius unchanged");
    assert!(r.prompt.starts_with("Center of arc ("));

    // Tangent before first point -> Unsupported (leaves session unchanged).
    assert_eq!(
        s.feed(7, 1, Input::Text("Tangent"), &ctx),
        Err(Error::Unsupported)
    );

    // Invalid point re-prompts without advancing.
    let (s, r) = feed_text(s, 7, 1, "not_a_point", &ctx);
    assert_eq!(r.transition, Transition::Prompt);
    assert!(r.prompt.starts_with("Center of arc ("));

    // Place center, then mode switches refuse without advancing.
    let (s, _) = feed_text(s, 8, 1, "0,0,0", &ctx);
    let (s, r) = feed_text(s, 9, 1, "StartPoint", &ctx);
    assert_eq!(
        r.message,
        "Arc: StartPoint is chosen before the first point"
    );
    let (s, r) = feed_text(s, 10, 1, "Tangent", &ctx);
    assert_eq!(r.message, "Arc: Tangent is chosen before the first point");

    // Place start, then invalid angles (0, 360, -360) re-prompt step 2.
    let (s, _) = feed_text(s, 11, 1, "2,0,0", &ctx);
    for (req, bad) in [(12, "0"), (13, "360"), (14, "-360")] {
        let (next, r) = feed_text(s.clone(), req, 1, bad, &ctx);
        assert_eq!(r.transition, Transition::Prompt);
        assert_eq!(
            r.message,
            "Arc: the angle must be between -360 and 360 degrees, not 0"
        );
        assert!(r.prompt.starts_with("End point or angle ("));
        let _ = next;
    }

    // Enter cancels with no effect.
    let (s_enter, r) = s.feed(15, 1, Input::Enter, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Arc cancelled");
    assert!(s_enter.finished());

    // Escape cancels with no effect.
    let (s_esc, r) = s.feed(15, 1, Input::Cancel, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Arc cancelled");
    assert!(s_esc.finished());
}

#[test]
fn arc_c_abi_preview_points_and_effect_points() {
    let config = SessionConfig {
        version: ABI_VERSION,
        size: std::mem::size_of::<SessionConfig>() as u32,
        command: CommandId::Arc as u32,
        reserved: 0,
        document_revision: 7,
        context: ptr::null(),
    };
    let mut prompt_buf = [0u8; 512];
    let mut msg_buf = [0u8; 512];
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
    let mut reply = make_reply(&mut prompt_buf, &mut msg_buf);
    let created = unsafe { nc_session_create(&config, &mut reply) };
    assert_eq!(created.status, OK);
    let handle = created.session;

    let feed = |req: u64, text: &str| {
        let mut p = [0u8; 512];
        let mut m = [0u8; 512];
        let mut r = make_reply(&mut p, &mut m);
        let input = narwhal_command_core::InputRecord {
            version: ABI_VERSION,
            size: std::mem::size_of::<narwhal_command_core::InputRecord>() as u32,
            request: req,
            document_revision: 7,
            kind: 3, // NC_INPUT_TEXT
            reserved: 0,
            point: [0.0; 3],
            text: text.as_ptr(),
            text_len: text.len(),
            context: ptr::null(),
        };
        assert_eq!(unsafe { nc_session_feed(handle, &input, &mut r) }, OK);
        r
    };

    feed(1, "1,2,0");
    feed(2, "4,2,0");

    // Preview points capacity retry + exact readback.
    let mut query = PointsRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PointsRecord>() as u32,
        request: 0,
        effect: 0,
        count: 0,
        reserved: 0,
        points: ptr::null_mut(),
        points_capacity: 0,
    };
    assert_eq!(
        unsafe { nc_session_preview_points(handle, &mut query) },
        CAPACITY
    );
    assert_eq!(query.count, 2);

    let mut out = [[0.0; 3]; 2];
    query.points = out.as_mut_ptr();
    query.points_capacity = 2;
    assert_eq!(unsafe { nc_session_preview_points(handle, &mut query) }, OK);
    assert_eq!(out, [[1.0, 2.0, 0.0], [4.0, 2.0, 0.0]]);

    // Nonzero request on preview_points is refused as MALFORMED.
    query.request = 1;
    assert_eq!(
        unsafe { nc_session_preview_points(handle, &mut query) },
        MALFORMED
    );

    // Finish with 90 deg -> CreateArc effect with 3 points.
    let r3 = feed(3, "90");
    assert_eq!(r3.transition, Transition::Effect as u32);
    assert_eq!(r3.effect_kind, EffectKind::CreateArc as u32);
    let mut arc_pts = [[0.0; 3]; 3];
    let mut eff_pts = PointsRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PointsRecord>() as u32,
        request: 3,
        effect: r3.effect,
        count: 0,
        reserved: 0,
        points: arc_pts.as_mut_ptr(),
        points_capacity: 3,
    };
    assert_eq!(
        unsafe { nc_session_effect_points(handle, &mut eff_pts) },
        OK
    );
    assert_eq!(eff_pts.count, 3);
    approx_pt(arc_pts[0], [4.0, 2.0, 0.0], 1e-12, "abi start");
    approx_pt(arc_pts[2], [1.0, 5.0, 0.0], 1e-12, "abi end");

    // Cancel a fresh session -> preview_points returns CLOSED.
    let mut reply2 = make_reply(&mut prompt_buf, &mut msg_buf);
    let c2 = unsafe { nc_session_create(&config, &mut reply2) };
    assert_eq!(c2.status, OK);
    let mut p = [0u8; 512];
    let mut m = [0u8; 512];
    let mut rc = make_reply(&mut p, &mut m);
    let cancel = narwhal_command_core::InputRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<narwhal_command_core::InputRecord>() as u32,
        request: 1,
        document_revision: 7,
        kind: 2, // NC_INPUT_CANCEL
        reserved: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(c2.session, &cancel, &mut rc) }, OK);
    query.request = 0;
    assert_eq!(
        unsafe { nc_session_preview_points(c2.session, &mut query) },
        CLOSED
    );

    assert_eq!(nc_session_destroy(handle), OK);
    assert_eq!(nc_session_destroy(c2.session), OK);
}

/// BH-0004: `Clockwise` reverses the Center flow's sweep, for a typed angle and for a
/// picked end point. Expected points are closed-form, centre (1,1,0), radius 3.
#[test]
fn arc_center_clockwise_reverses_the_sweep() {
    let ctx = Context::default();
    let h = 3.0 * FRAC_1_SQRT_2;

    // Typed 90 with Clockwise: (4,1) -> (1,-2) through the lower-right quadrant.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, r) = feed_text(s, 1, 1, "Clockwise", &ctx);
    assert_eq!(r.message, "Clockwise=Yes");
    let (s, _) = feed_text(s, 2, 1, "1,1,0", &ctx);
    let (s, _) = feed_text(s, 3, 1, "4,1,0", &ctx);
    let (_, r) = feed_text(s, 4, 1, "90", &ctx);
    let Payload::CreateArc(start, mid, end) = r.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [4.0, 1.0, 0.0], 1e-12, "cw typed start");
    approx_pt(mid, [1.0 + h, 1.0 - h, 0.0], 1e-12, "cw typed mid");
    approx_pt(end, [1.0, -2.0, 0.0], 1e-12, "cw typed end");

    // Picked end at 90 deg CCW with Clockwise: the 270 deg clockwise way round,
    // whose midpoint (at -135 deg) is (1-h, 1-h).
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "Clockwise", &ctx);
    let (s, _) = s.feed(2, 1, Input::Point([1.0, 1.0, 0.0]), &ctx).unwrap();
    let (s, _) = s.feed(3, 1, Input::Point([4.0, 1.0, 0.0]), &ctx).unwrap();
    let (_, r) = s.feed(4, 1, Input::Point([1.0, 5.0, 0.0]), &ctx).unwrap();
    let Payload::CreateArc(start, mid, end) = r.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(start, [4.0, 1.0, 0.0], 1e-12, "cw picked start");
    approx_pt(mid, [1.0 - h, 1.0 - h, 0.0], 1e-12, "cw picked mid");
    approx_pt(end, [1.0, 4.0, 0.0], 1e-12, "cw picked end");

    // Counterclockwise after Clockwise restores the default CCW quarter.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "Clockwise", &ctx);
    let (s, r) = feed_text(s, 2, 1, "Counterclockwise", &ctx);
    assert_eq!(r.message, "Counterclockwise=Yes");
    assert_eq!(
        s.protocol().option_value("Clockwise"),
        Some(&Value::Bool(false))
    );
    let (s, _) = feed_text(s, 3, 1, "1,1,0", &ctx);
    let (s, _) = feed_text(s, 4, 1, "4,1,0", &ctx);
    let (_, r) = feed_text(s, 5, 1, "90", &ctx);
    let Payload::CreateArc(_, mid, end) = r.effect.unwrap().payload else {
        panic!("expected CreateArc");
    };
    approx_pt(mid, [1.0 + h, 1.0 + h, 0.0], 1e-12, "ccw mid");
    approx_pt(end, [1.0, 4.0, 0.0], 1e-12, "ccw end");

    // In a point-defined flow the toggle is refused by name and stays No.
    let (s, _) = Session::new(CommandId::Arc, 1, &ctx);
    let (s, _) = feed_text(s, 1, 1, "StartPoint", &ctx);
    let (s, r) = feed_text(s, 2, 1, "Clockwise", &ctx);
    assert_eq!(
        r.message,
        "Arc: Clockwise applies to the Center flow; this flow's direction is set by its points"
    );
    assert_eq!(
        s.protocol().option_value("Clockwise"),
        Some(&Value::Bool(false))
    );
}
