//! Integration tests, literal geometry witnesses, FFI soundness (`MaybeUninit`),
//! consumer preflight/rollback, and refusal contracts for `curve_through_points_v1` (#702).

use narwhal_command_core::controller::{Action, Outcome as ControllerOutcome};
use narwhal_command_core::curve_through_points_v1::{
    build_exact_curve, descriptor, nc_ctp_abi_version, nc_ctp_session_claim, nc_ctp_session_count,
    nc_ctp_session_create, nc_ctp_session_destroy, nc_ctp_session_feed, nc_ctp_session_packet,
    nc_ctp_session_resolve, reply_to_controller_step, ControllerBridgeV1, CtpClaim,
    CtpEffectResult, CtpInput, CtpOperandInput, CtpPacketOut, CtpReply, CtpSessionConfig,
    CurveBuildResultV1, CurveThroughPointsPacketV1, CurveTypeV1, DocObjectV1, DocumentSnapshotV1,
    InputV1, KnotStyleV1, ObjectIdV1, ObjectKindV1, OutcomeV1, PointOperandV1, Session,
    TransitionV1, CTP_CURVE_CONTROL_POINT, CTP_CURVE_INTERPOLATED, CTP_INPUT_CANCEL,
    CTP_INPUT_CONFIRM_OPERANDS, CTP_INPUT_ENTER, CTP_INPUT_PICK_OPERAND, CTP_INPUT_TEXT,
    CTP_INPUT_UNKNOWN_NAMES, CTP_KNOTS_CHORD, CTP_KNOTS_UNIFORM, CTP_TRANSITION_CANCELLED,
    CTP_TRANSITION_DONE, CTP_TRANSITION_EFFECT, CTP_TRANSITION_FAILED, CTP_TRANSITION_PROMPT,
    FAMILY_OP_CURVE_THROUGH_PT, MAX_INPUT_POINTS, MAX_INTERP_POINTS, MAX_SESSIONS, SCHEMA_VERSION,
};
use narwhal_command_core::engine::Error;
use narwhal_command_core::protocol::Context;
use narwhal_command_core::{
    SessionHandle, ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, LIMIT, MALFORMED, OK,
    OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED, OUT_OF_ORDER, STALE, UNSUPPORTED,
    VERSION_MISMATCH,
};
use std::mem::{size_of, MaybeUninit};
use std::sync::Mutex;

static ABI_LOCK: Mutex<()> = Mutex::new(());

fn id(byte: u8) -> ObjectIdV1 {
    [byte; 16]
}

fn pt_op(byte: u8, name: &str, loc: [f64; 3]) -> PointOperandV1 {
    PointOperandV1 {
        id: id(byte),
        revision: 1,
        name: name.to_owned(),
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        location: loc,
    }
}

fn c_op(
    byte: u8,
    name: &[u8],
    kind: ObjectKindV1,
    is_display_proxy: bool,
    location: [f64; 3],
) -> CtpOperandInput {
    CtpOperandInput {
        version: ABI_VERSION,
        size: size_of::<CtpOperandInput>() as u32,
        id: id(byte),
        revision: 1,
        kind: kind as u32,
        is_display_proxy: u32::from(is_display_proxy),
        location,
        name: name.as_ptr(),
        name_len: name.len(),
    }
}

fn default_cfg() -> CtpSessionConfig {
    CtpSessionConfig {
        version: ABI_VERSION,
        size: size_of::<CtpSessionConfig>() as u32,
        family_op: FAMILY_OP_CURVE_THROUGH_PT,
        reserved: 0,
        document_revision: 10,
        preselection: std::ptr::null(),
        preselection_len: 0,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
        model_unit: std::ptr::null(),
        model_unit_len: 0,
    }
}

fn init_reply(prompt: &mut [u8], message: &mut [u8]) -> CtpReply {
    CtpReply {
        version: ABI_VERSION,
        size: size_of::<CtpReply>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        family_op: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        prompt: prompt.as_mut_ptr(),
        prompt_capacity: prompt.len(),
        prompt_len: 0,
        message: message.as_mut_ptr(),
        message_capacity: message.len(),
        message_len: 0,
    }
}

fn reply_str(buf: &[u8], len: usize) -> &str {
    std::str::from_utf8(&buf[..len]).expect("UTF-8 reply text")
}

fn approx_eq3(a: [f64; 3], b: [f64; 3], tol: f64) {
    for i in 0..3 {
        assert!(
            (a[i] - b[i]).abs() <= tol,
            "coordinate {i} mismatch: got {:?}, expected {:?}",
            a,
            b
        );
    }
}

#[test]
fn descriptor_and_prompt_transitions_match_curvethroughpt_contract() {
    let desc = descriptor();
    assert_eq!(desc.name, "CurveThroughPt");
    assert_eq!(desc.preselect_names, 1);
    assert!(desc.cancel_on_empty_set);
    let opt_names: Vec<&str> = desc.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(opt_names, ["Degree", "CurveType", "Knots"]);

    let ctx = Context::default();
    let (s0, r0) = Session::create(5, &[], &ctx).unwrap();
    assert_eq!(r0.transition, TransitionV1::Prompt);
    assert_eq!(
        r0.prompt,
        "Select points ( Degree=3  CurveType=ControlPoint  Knots=Chord ):"
    );
    assert_eq!(r0.effect, 0);

    // Inline option Degree=2
    let (s1, r1) = s0
        .feed(1, 5, InputV1::Text("Degree=2".into()), &ctx)
        .unwrap();
    assert_eq!(r1.transition, TransitionV1::Prompt);
    assert_eq!(r1.message, "Degree=2");
    assert_eq!(
        r1.prompt,
        "Select points ( Degree=2  CurveType=ControlPoint  Knots=Chord ):"
    );

    // Bare CurveType sub-prompt, Enter leaves unchanged, then pick Interpolated
    let (s2, r2) = s1
        .feed(2, 5, InputV1::Text("CurveType".into()), &ctx)
        .unwrap();
    assert_eq!(r2.transition, TransitionV1::Prompt);
    assert_eq!(
        r2.prompt,
        "CurveType <ControlPoint> ( ControlPoint  Interpolated ):"
    );

    let (s3, r3) = s2.feed(3, 5, InputV1::Enter, &ctx).unwrap();
    assert_eq!(r3.message, "CurveType unchanged");
    assert_eq!(
        r3.prompt,
        "Select points ( Degree=2  CurveType=ControlPoint  Knots=Chord ):"
    );

    let (s4, r4) = s3
        .feed(4, 5, InputV1::Text("CurveType=Interpolated".into()), &ctx)
        .unwrap();
    assert_eq!(r4.message, "CurveType=Interpolated");
    assert_eq!(
        r4.prompt,
        "Select points ( Degree=2  CurveType=Interpolated  Knots=Chord ):"
    );

    let (s5, r5) = s4
        .feed(5, 5, InputV1::Text("Knots=Uniform".into()), &ctx)
        .unwrap();
    assert_eq!(r5.message, "Knots=Uniform");
    assert_eq!(
        r5.prompt,
        "Select points ( Degree=2  CurveType=Interpolated  Knots=Uniform ):"
    );

    // UnknownNames keeps prompt loop alive and names the missing objects
    let (s6, r6) = s5
        .feed(6, 5, InputV1::UnknownNames(vec!["ghost1".into()]), &ctx)
        .unwrap();
    assert_eq!(r6.transition, TransitionV1::Prompt);
    assert_eq!(r6.message, "CurveThroughPt: no point object named 'ghost1'");

    // Enter with empty selection cancels
    let (_s7, r7) = s6.feed(7, 5, InputV1::Enter, &ctx).unwrap();
    assert_eq!(r7.transition, TransitionV1::Cancelled);
    assert_eq!(r7.message, "CurveThroughPt cancelled");
    assert_eq!(r7.effect, 0);
}

#[test]
fn control_point_literal_witness_dedup_and_bernstein_midpoint_via_c_abi() {
    let _guard = ABI_LOCK.lock().unwrap();
    assert_eq!(nc_ctp_abi_version(), SCHEMA_VERSION);

    let mut prompt = [0u8; 512];
    let mut message = [0u8; 512];
    let mut handle = SessionHandle::default();
    let cfg = default_cfg();
    let mut reply = init_reply(&mut prompt, &mut message);
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut handle, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_PROMPT);
    assert_eq!(
        reply_str(&prompt, reply.prompt_len),
        "Select points ( Degree=3  CurveType=ControlPoint  Knots=Chord ):"
    );

    // Set Degree=2 via C ABI
    let deg_text = b"Degree=2";
    let inp1 = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 1,
        document_revision: 10,
        kind: CTP_INPUT_TEXT,
        reserved: 0,
        text: deg_text.as_ptr(),
        text_len: deg_text.len(),
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &inp1, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_PROMPT);
    assert_eq!(reply_str(&message, reply.message_len), "Degree=2");

    // Feed 4 point objects: (0,0,0), (1,2,0), (1,2,0), (4,0,0)
    let ops = [
        c_op(1, b"pt0", ObjectKindV1::Point, false, [0.0, 0.0, 0.0]),
        c_op(2, b"pt1", ObjectKindV1::Point, false, [1.0, 2.0, 0.0]),
        c_op(3, b"pt2_dup", ObjectKindV1::Point, false, [1.0, 2.0, 0.0]),
        c_op(4, b"pt3", ObjectKindV1::Point, false, [4.0, 0.0, 0.0]),
    ];
    let inp2 = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 2,
        document_revision: 10,
        kind: CTP_INPUT_CONFIRM_OPERANDS,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        operands: ops.as_ptr(),
        operands_len: ops.len(),
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &inp2, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_EFFECT);
    assert_eq!(reply.family_op, FAMILY_OP_CURVE_THROUGH_PT);
    assert_ne!(reply.effect, 0);
    assert_eq!(reply.effect_revision, 10);
    let effect_id = reply.effect;

    // Claim the effect
    let mut claim = CtpClaim {
        version: ABI_VERSION,
        size: size_of::<CtpClaim>() as u32,
        request: 2,
        effect: effect_id,
        document_revision: 10,
        reserved: 0,
        family_op: 0,
        effect_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
    };
    assert_eq!(unsafe { nc_ctp_session_claim(handle, &mut claim) }, OK);
    assert_eq!(claim.family_op, FAMILY_OP_CURVE_THROUGH_PT);
    assert_eq!(claim.effect_revision, 10);
    assert_eq!(claim.curve_type, CTP_CURVE_CONTROL_POINT);
    assert_eq!(claim.knot_style, CTP_KNOTS_CHORD);
    assert_eq!(claim.degree, 2);
    assert_eq!(claim.point_count, 3);

    // Duplicate claim must return DUPLICATE
    assert_eq!(
        unsafe { nc_ctp_session_claim(handle, &mut claim) },
        DUPLICATE
    );

    // Read typed packet (and verify idempotent repeated read)
    let mut out_ids = [[0u8; 16]; 3];
    let mut out_pts = [[0.0f64; 3]; 3];
    let mut pkt_out = CtpPacketOut {
        version: ABI_VERSION,
        size: size_of::<CtpPacketOut>() as u32,
        request: 2,
        effect: effect_id,
        reserved: 0,
        family_op: 0,
        flags: 0,
        document_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
        input_ids: out_ids.as_mut_ptr(),
        input_ids_capacity: 3,
        points: out_pts.as_mut_ptr(),
        points_capacity: 3,
    };
    assert_eq!(unsafe { nc_ctp_session_packet(handle, &mut pkt_out) }, OK);
    assert_eq!(pkt_out.point_count, 3);
    assert_eq!(pkt_out.degree, 2);
    assert_eq!(pkt_out.curve_type, CTP_CURVE_CONTROL_POINT);
    assert_eq!(pkt_out.knot_style, CTP_KNOTS_CHORD);
    assert_eq!(out_ids, [id(1), id(2), id(4)]);
    assert_eq!(out_pts, [[0.0, 0.0, 0.0], [1.0, 2.0, 0.0], [4.0, 0.0, 0.0]]);

    // Serialization retry must not advance state or consume result
    assert_eq!(unsafe { nc_ctp_session_packet(handle, &mut pkt_out) }, OK);
    assert_eq!(pkt_out.point_count, 3);

    // Build exact curve via consumer contract & verify Bernstein midpoint (1.5, 1.0, 0.0)
    let packet = CurveThroughPointsPacketV1 {
        schema_version: ABI_VERSION,
        struct_size: size_of::<CtpPacketOut>() as u32,
        family_op: pkt_out.family_op,
        flags: pkt_out.flags,
        document_revision: pkt_out.document_revision,
        request_id: pkt_out.request,
        effect_id: pkt_out.effect,
        curve_type: CurveTypeV1::from_raw(pkt_out.curve_type).unwrap(),
        knot_style: KnotStyleV1::from_raw(pkt_out.knot_style).unwrap(),
        degree: pkt_out.degree,
        input_ids: out_ids.to_vec(),
        points: out_pts.to_vec(),
    };

    let layer_id = id(0xAA);
    let mut doc = DocumentSnapshotV1::new(10);
    doc.objects.push(DocObjectV1 {
        id: id(1),
        name: "pt0".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id,
        group_ids: vec![],
        point_location: Some([0.0, 0.0, 0.0]),
        curve: None,
    });
    doc.objects.push(DocObjectV1 {
        id: id(2),
        name: "pt1".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id,
        group_ids: vec![],
        point_location: Some([1.0, 2.0, 0.0]),
        curve: None,
    });
    doc.objects.push(DocObjectV1 {
        id: id(3),
        name: "pt2_dup".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id,
        group_ids: vec![],
        point_location: Some([1.0, 2.0, 0.0]),
        curve: None,
    });
    doc.objects.push(DocObjectV1 {
        id: id(4),
        name: "pt3".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id,
        group_ids: vec![],
        point_location: Some([4.0, 0.0, 0.0]),
        curve: None,
    });

    let (curve_id, display_name, new_rev) = doc
        .apply_packet_with_preflight(&packet, layer_id, &[], None)
        .unwrap();
    assert_eq!(new_rev, 11);
    assert_eq!(doc.objects.len(), 5);
    assert!(![id(1), id(2), id(3), id(4)].contains(&curve_id));
    let created = doc.object_by_id(curve_id).unwrap();
    assert_eq!(created.kind, ObjectKindV1::Curve);
    let curve = created.curve.as_ref().unwrap();
    assert_eq!(curve.degree, 2);
    assert_eq!(
        curve.control_points,
        [[0.0, 0.0, 0.0], [1.0, 2.0, 0.0], [4.0, 0.0, 0.0]]
    );
    assert_eq!(curve.knots, [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);

    // Closed-form quadratic Bernstein midpoint: (0.25)*P0 + (0.5)*P1 + (0.25)*P2 = (1.5, 1.0, 0.0)
    let midpoint = curve.evaluate(0.5).unwrap();
    approx_eq3(midpoint, [1.5, 1.0, 0.0], 1e-12);

    // Original points remain unchanged
    assert_eq!(
        doc.object_by_id(id(1)).unwrap().point_location,
        Some([0.0, 0.0, 0.0])
    );
    assert_eq!(
        doc.object_by_id(id(2)).unwrap().point_location,
        Some([1.0, 2.0, 0.0])
    );
    assert_eq!(
        doc.object_by_id(id(3)).unwrap().point_location,
        Some([1.0, 2.0, 0.0])
    );
    assert_eq!(
        doc.object_by_id(id(4)).unwrap().point_location,
        Some([4.0, 0.0, 0.0])
    );

    // Acknowledge APPLIED
    let res = CtpEffectResult {
        version: ABI_VERSION,
        size: size_of::<CtpEffectResult>() as u32,
        request: 2,
        effect: effect_id,
        document_revision: new_rev,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: display_name.as_ptr(),
        text_len: display_name.len(),
    };
    assert_eq!(
        unsafe { nc_ctp_session_resolve(handle, &res, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_DONE);
    assert_eq!(reply.document_revision, 11);
    assert_eq!(
        reply_str(&message, reply.message_len),
        format!("Created {display_name} from 3 distinct points")
    );
    assert_eq!(nc_ctp_session_destroy(handle), OK);
}

#[test]
fn interpolated_witness_passes_through_interior_point_not_control() {
    let ctx = Context::default();
    let (s0, _) = Session::create(20, &[], &ctx).unwrap();
    let (s1, r1) = s0
        .feed(1, 20, InputV1::Text("CurveType=Interpolated".into()), &ctx)
        .unwrap();
    assert_eq!(r1.message, "CurveType=Interpolated");

    // Same 3 distinct points (with duplicate (1,2,0) removed by producer)
    let ops = vec![
        pt_op(10, "p0", [0.0, 0.0, 0.0]),
        pt_op(11, "p1", [1.0, 2.0, 0.0]),
        pt_op(12, "p1_dup", [1.0, 2.0, 0.0]),
        pt_op(13, "p2", [4.0, 0.0, 0.0]),
    ];
    let (s2, r2) = s1.feed(2, 20, InputV1::ConfirmOperands(ops), &ctx).unwrap();
    assert_eq!(r2.transition, TransitionV1::Effect);
    let packet = r2.packet.unwrap();
    assert_eq!(packet.curve_type, CurveTypeV1::Interpolated);
    assert_eq!(packet.knot_style, KnotStyleV1::Chord);
    assert_eq!(packet.degree, 3);
    assert_eq!(packet.points.len(), 3);
    assert_eq!(packet.input_ids, [id(10), id(11), id(13)]);

    let (_s3, claimed) = s2.claim(2, r2.effect, 20).unwrap();
    let built = build_exact_curve(&claimed).unwrap();
    assert_eq!(built.curve_type, CurveTypeV1::Interpolated);
    assert_eq!(built.control_points.len(), 3);
    // Interior control point must NOT equal (1, 2, 0)
    assert!(
        (built.control_points[1][1] - 2.0).abs() > 0.5,
        "interpolated curve treated (1,2,0) as control instead of fit point: {:?}",
        built.control_points
    );

    // Chord parameter for middle point: d01 = sqrt(1 + 4) = sqrt(5), d12 = sqrt(9 + 4) = sqrt(13)
    let d01 = 5.0_f64.sqrt();
    let d12 = 13.0_f64.sqrt();
    let u_mid = d01 / (d01 + d12);
    approx_eq3(built.evaluate(0.0).unwrap(), [0.0, 0.0, 0.0], 1e-12);
    approx_eq3(built.evaluate(u_mid).unwrap(), [1.0, 2.0, 0.0], 1e-12);
    approx_eq3(built.evaluate(1.0).unwrap(), [4.0, 0.0, 0.0], 1e-12);
}

#[test]
fn canonical_neg_zero_deduplication_preserves_first_occurrence() {
    let ctx = Context::default();
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let ops = vec![
        pt_op(1, "p_neg", [-0.0, 0.0, -0.0]),
        pt_op(2, "p_pos", [0.0, -0.0, 0.0]),
        pt_op(3, "p_end", [3.0, 0.0, 0.0]),
    ];
    let (_s1, r1) = s0.feed(1, 1, InputV1::ConfirmOperands(ops), &ctx).unwrap();
    assert_eq!(r1.transition, TransitionV1::Effect);
    let pkt = r1.packet.unwrap();
    assert_eq!(pkt.input_ids, [id(1), id(3)]);
    assert_eq!(pkt.points, [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0]]);
    assert!(pkt.points[0][0].is_sign_positive() && pkt.points[0][2].is_sign_positive());
}

#[test]
fn degree_2_5_non_point_final_operand_display_proxy_and_under_two_points_refuse_before_allocation()
{
    let ctx = Context::default();

    // 1. Degree=2.5 refuses before allocation
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let (s1, r1) = s0
        .feed(1, 1, InputV1::Text("Degree=2.5".into()), &ctx)
        .unwrap();
    assert_eq!(r1.transition, TransitionV1::Prompt);
    let ops_valid = vec![
        pt_op(1, "a", [0.0, 0.0, 0.0]),
        pt_op(2, "b", [1.0, 0.0, 0.0]),
    ];
    let (s2, r2) = s1
        .feed(2, 1, InputV1::ConfirmOperands(ops_valid), &ctx)
        .unwrap();
    assert_eq!(r2.transition, TransitionV1::Failed);
    assert_eq!(r2.effect, 0);
    assert!(r2.packet.is_none());
    assert_eq!(
        r2.message,
        "CurveThroughPt: Degree must be a whole number greater than zero"
    );
    assert_eq!(s2.claim(2, 1, 1).unwrap_err(), Error::Closed);

    // 2. Non-point final operand refuses by name before allocation
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let ops_non_pt = vec![
        pt_op(1, "p0", [0.0, 0.0, 0.0]),
        pt_op(2, "p1", [1.0, 1.0, 0.0]),
        PointOperandV1 {
            id: id(9),
            revision: 1,
            name: "final_curve".into(),
            kind: ObjectKindV1::Curve,
            is_display_proxy: false,
            location: [2.0, 0.0, 0.0],
        },
    ];
    let (_s1, r1) = s0
        .feed(1, 1, InputV1::ConfirmOperands(ops_non_pt), &ctx)
        .unwrap();
    assert_eq!(r1.transition, TransitionV1::Failed);
    assert_eq!(r1.effect, 0);
    assert_eq!(
        r1.message,
        "CurveThroughPt: 'final_curve' is not a point object"
    );

    // 3. Display proxy refuses by name before allocation (both flag and kind)
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let ops_proxy = vec![
        pt_op(1, "p0", [0.0, 0.0, 0.0]),
        PointOperandV1 {
            id: id(8),
            revision: 1,
            name: "proxy_pt".into(),
            kind: ObjectKindV1::Point,
            is_display_proxy: true,
            location: [1.0, 0.0, 0.0],
        },
    ];
    let (_s1, r1) = s0
        .feed(1, 1, InputV1::ConfirmOperands(ops_proxy), &ctx)
        .unwrap();
    assert_eq!(r1.transition, TransitionV1::Failed);
    assert_eq!(r1.effect, 0);
    assert_eq!(
        r1.message,
        "CurveThroughPt: 'proxy_pt' is a display proxy, not an exact point object"
    );

    // 4. Fewer than two distinct points refuses before allocation
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let ops_dup_only = vec![
        pt_op(1, "p0", [2.0, 3.0, 0.0]),
        pt_op(2, "p1", [2.0, 3.0, 0.0]),
    ];
    let (_s1, r1) = s0
        .feed(1, 1, InputV1::ConfirmOperands(ops_dup_only), &ctx)
        .unwrap();
    assert_eq!(r1.transition, TransitionV1::Failed);
    assert_eq!(r1.effect, 0);
    assert_eq!(
        r1.message,
        "CurveThroughPt: at least two distinct point objects are required"
    );
}

#[test]
fn pick_loop_retains_on_display_proxy_and_controller_drives_turn() {
    let ctx = Context::default();
    let mut bridge = ControllerBridgeV1::new();
    assert_eq!(bridge.start(), Action::Begin);

    let (s0, r0) = Session::create(1, &[], &ctx).unwrap();
    let step0 = reply_to_controller_step(&r0).unwrap();
    assert_eq!(
        bridge
            .report(ControllerOutcome::Step(step0), Some("Pick p0"))
            .unwrap(),
        Action::Log(r0.prompt)
    );
    assert_eq!(
        bridge.report(ControllerOutcome::Ack, None).unwrap(),
        Action::Feed("Pick p0".into())
    );

    // Pick first point
    let (s1, r1) = s0
        .feed(
            1,
            1,
            InputV1::PickOperand(pt_op(1, "p0", [0.0, 0.0, 0.0])),
            &ctx,
        )
        .unwrap();
    assert_eq!(r1.transition, TransitionV1::Prompt);
    assert_eq!(s1.distinct_point_count(), 1);

    // Picking a display proxy refuses by name without polluting collected operands
    let (s2, r2) = s1
        .feed(
            2,
            1,
            InputV1::PickOperand(PointOperandV1 {
                id: id(99),
                revision: 1,
                name: "viewport_proxy".into(),
                kind: ObjectKindV1::DisplayProxy,
                is_display_proxy: true,
                location: [5.0, 5.0, 0.0],
            }),
            &ctx,
        )
        .unwrap();
    assert_eq!(r2.transition, TransitionV1::Prompt);
    assert_eq!(
        r2.message,
        "CurveThroughPt: 'viewport_proxy' is a display proxy, not an exact point object"
    );
    assert_eq!(s2.collected_operands().len(), 1);

    // Pick second point and confirm via Enter
    let (s3, _) = s2
        .feed(
            3,
            1,
            InputV1::PickOperand(pt_op(2, "p1", [3.0, 4.0, 0.0])),
            &ctx,
        )
        .unwrap();
    let (s4, r4) = s3.feed(4, 1, InputV1::Enter, &ctx).unwrap();
    assert_eq!(r4.transition, TransitionV1::Effect);
    assert_eq!(r4.packet.as_ref().unwrap().points.len(), 2);
    assert!(reply_to_controller_step(&r4).is_none());

    // Applied before claim must be refused (OutOfOrder)
    assert_eq!(
        s4.resolve(
            4,
            r4.effect,
            OutcomeV1::Applied {
                revision: 2,
                text: "Curve 1",
            },
        )
        .unwrap_err(),
        Error::OutOfOrder
    );

    let (s4_claimed, _claimed_pkt) = s4.claim(4, r4.effect, 1).unwrap();
    let (_s5, r5) = s4_claimed
        .resolve(
            4,
            r4.effect,
            OutcomeV1::Applied {
                revision: 2,
                text: "Curve 1",
            },
        )
        .unwrap();
    let step_done = reply_to_controller_step(&r5).unwrap();
    assert!(step_done.done);
    assert_eq!(
        bridge
            .report(ControllerOutcome::Step(step_done), None)
            .unwrap(),
        Action::Log("Created Curve 1 from 2 distinct points".into())
    );
    assert_eq!(
        bridge.report(ControllerOutcome::Ack, None).unwrap(),
        Action::Repeat("CurveThroughPt".into())
    );
    assert_eq!(
        bridge.report(ControllerOutcome::Ack, None).unwrap(),
        Action::Done
    );
}

#[test]
fn consumer_preflight_revalidation_and_atomic_rollback_preserve_observer_edits() {
    let layer = id(0xAA);
    let mut doc = DocumentSnapshotV1::new(10);
    doc.observer_edits
        .push("unrelated_observer_tag_edit".into());
    doc.objects.push(DocObjectV1 {
        id: id(1),
        name: "p0".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id: layer,
        group_ids: vec![],
        point_location: Some([0.0, 0.0, 0.0]),
        curve: None,
    });
    doc.objects.push(DocObjectV1 {
        id: id(2),
        name: "p1".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id: layer,
        group_ids: vec![],
        point_location: Some([1.0, 2.0, 0.0]),
        curve: None,
    });
    doc.objects.push(DocObjectV1 {
        id: id(3),
        name: "p2".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id: layer,
        group_ids: vec![],
        point_location: Some([4.0, 0.0, 0.0]),
        curve: None,
    });

    let pkt = CurveThroughPointsPacketV1 {
        schema_version: ABI_VERSION,
        struct_size: size_of::<CtpPacketOut>() as u32,
        family_op: FAMILY_OP_CURVE_THROUGH_PT,
        flags: 0,
        document_revision: 10,
        request_id: 1,
        effect_id: 1,
        curve_type: CurveTypeV1::ControlPoint,
        knot_style: KnotStyleV1::Chord,
        degree: 2,
        input_ids: vec![id(1), id(2), id(3)],
        points: vec![[0.0, 0.0, 0.0], [1.0, 2.0, 0.0], [4.0, 0.0, 0.0]],
    };

    // 1. Final-result publication failure rolls back ONLY this action's allocation,
    //    never reverting unrelated observer_edits.
    let before = doc.clone();
    let err = doc
        .apply_packet_with_preflight(&pkt, layer, &[], Some("layer publication refused"))
        .unwrap_err();
    assert_eq!(err, "layer publication refused");
    assert_eq!(doc, before);
    assert_eq!(doc.observer_edits, ["unrelated_observer_tag_edit"]);
    assert_eq!(doc.next_curve_seq, 1);

    // 2. Even degree with Interpolated refuses at preflight with zero changes
    let mut bad_interp = pkt.clone();
    bad_interp.curve_type = CurveTypeV1::Interpolated;
    bad_interp.degree = 2;
    let err = doc
        .apply_packet_with_preflight(&bad_interp, layer, &[], None)
        .unwrap_err();
    assert!(err.contains("ODD"));
    assert_eq!(doc, before);

    // 3. Stale revision / moved point refuses by stable ID (never re-resolving by name)
    let mut moved_doc = doc.clone();
    moved_doc.objects[1].point_location = Some([9.0, 9.0, 0.0]);
    let err = moved_doc
        .apply_packet_with_preflight(&pkt, layer, &[], None)
        .unwrap_err();
    assert!(err.contains("moved"));
    assert_eq!(moved_doc.objects.len(), 3);
    assert_eq!(moved_doc.revision, 10);

    // Missing stable ID refuses even if another object shares the same name
    let mut renamed_doc = doc.clone();
    renamed_doc.objects[1].id = id(0xEE);
    let err = renamed_doc
        .apply_packet_with_preflight(&pkt, layer, &[], None)
        .unwrap_err();
    assert!(err.contains("no longer exists"));
}

#[test]
fn ffi_maybe_uninit_capacity_ok_and_serialization_retry_are_sound() {
    let _guard = ABI_LOCK.lock().unwrap();
    let base_count = nc_ctp_session_count();

    let cfg = default_cfg();
    // Test CAPACITY on create with uninitialized SessionHandle and tiny prompt buffer
    let mut uninit_handle = MaybeUninit::<SessionHandle>::uninit();
    let mut tiny_prompt = [0u8; 4];
    let mut tiny_msg = [0u8; 4];
    let mut reply = init_reply(&mut tiny_prompt, &mut tiny_msg);
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, uninit_handle.as_mut_ptr(), &mut reply) },
        CAPACITY
    );
    assert!(reply.prompt_len > 4);
    assert_eq!(nc_ctp_session_count(), base_count);

    // Retry create with exact required capacity and MaybeUninit<SessionHandle>
    let mut prompt = vec![0u8; reply.prompt_len];
    let mut message = vec![0u8; 256];
    let mut reply = init_reply(&mut prompt, &mut message);
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, uninit_handle.as_mut_ptr(), &mut reply) },
        OK
    );
    let handle = unsafe { uninit_handle.assume_init() };
    assert_eq!(nc_ctp_session_count(), base_count + 1);

    // Feed ConfirmOperands with CAPACITY on reply -> must NOT advance request/state or allocate effect
    let ops = [
        c_op(1, b"p0", ObjectKindV1::Point, false, [0.0, 0.0, 0.0]),
        c_op(2, b"p1", ObjectKindV1::Point, false, [1.0, 2.0, 0.0]),
        c_op(3, b"p2", ObjectKindV1::Point, false, [4.0, 0.0, 0.0]),
    ];
    let inp = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 1,
        document_revision: 10,
        kind: CTP_INPUT_CONFIRM_OPERANDS,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        operands: ops.as_ptr(),
        operands_len: ops.len(),
    };
    assert_eq!(unsafe { nc_ctp_session_feed(handle, &inp, &mut reply) }, OK);
    let effect_id = reply.effect;
    assert_eq!(effect_id, 1);

    // nc_ctp_session_packet CAPACITY test with MaybeUninit output arrays (capacity=2 < 3)
    let mut maybe_ids = [
        MaybeUninit::<[u8; 16]>::uninit(),
        MaybeUninit::<[u8; 16]>::uninit(),
        MaybeUninit::<[u8; 16]>::uninit(),
    ];
    let mut maybe_pts = [
        MaybeUninit::<[f64; 3]>::uninit(),
        MaybeUninit::<[f64; 3]>::uninit(),
        MaybeUninit::<[f64; 3]>::uninit(),
    ];
    let mut uninit_pkt = MaybeUninit::<CtpPacketOut>::uninit();
    unsafe {
        let p = uninit_pkt.as_mut_ptr();
        std::ptr::addr_of_mut!((*p).version).write(ABI_VERSION);
        std::ptr::addr_of_mut!((*p).size).write(size_of::<CtpPacketOut>() as u32);
        std::ptr::addr_of_mut!((*p).request).write(1);
        std::ptr::addr_of_mut!((*p).effect).write(effect_id);
        std::ptr::addr_of_mut!((*p).reserved).write(0);
        std::ptr::addr_of_mut!((*p).input_ids).write(maybe_ids.as_mut_ptr().cast());
        std::ptr::addr_of_mut!((*p).input_ids_capacity).write(2);
        std::ptr::addr_of_mut!((*p).points).write(maybe_pts.as_mut_ptr().cast());
        std::ptr::addr_of_mut!((*p).points_capacity).write(2);
    }
    assert_eq!(
        unsafe { nc_ctp_session_packet(handle, uninit_pkt.as_mut_ptr()) },
        CAPACITY
    );
    let needed = unsafe { std::ptr::read(std::ptr::addr_of!((*uninit_pkt.as_ptr()).point_count)) };
    assert_eq!(needed, 3);

    // Retry with capacity=3 -> OK and initializes all 3 slots + header fields
    unsafe {
        let p = uninit_pkt.as_mut_ptr();
        std::ptr::addr_of_mut!((*p).input_ids_capacity).write(3);
        std::ptr::addr_of_mut!((*p).points_capacity).write(3);
    }
    assert_eq!(
        unsafe { nc_ctp_session_packet(handle, uninit_pkt.as_mut_ptr()) },
        OK
    );
    let pkt = unsafe { uninit_pkt.assume_init() };
    assert_eq!(pkt.family_op, FAMILY_OP_CURVE_THROUGH_PT);
    assert_eq!(pkt.point_count, 3);
    let init_ids = unsafe {
        [
            maybe_ids[0].assume_init(),
            maybe_ids[1].assume_init(),
            maybe_ids[2].assume_init(),
        ]
    };
    let init_pts = unsafe {
        [
            maybe_pts[0].assume_init(),
            maybe_pts[1].assume_init(),
            maybe_pts[2].assume_init(),
        ]
    };
    assert_eq!(init_ids, [id(1), id(2), id(3)]);
    assert_eq!(
        init_pts,
        [[0.0, 0.0, 0.0], [1.0, 2.0, 0.0], [4.0, 0.0, 0.0]]
    );

    // While pending, Cancel returns BUSY
    let cancel_inp = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 2,
        document_revision: 10,
        kind: CTP_INPUT_CANCEL,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &cancel_inp, &mut reply) },
        BUSY
    );

    // Resolve CANCELLED
    let res_cancel = CtpEffectResult {
        version: ABI_VERSION,
        size: size_of::<CtpEffectResult>() as u32,
        request: 1,
        effect: effect_id,
        document_revision: 10,
        outcome: OUTCOME_CANCELLED,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_resolve(handle, &res_cancel, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_CANCELLED);

    // After finish, feed returns CLOSED and destroy makes handle STALE
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &cancel_inp, &mut reply) },
        CLOSED
    );
    assert_eq!(nc_ctp_session_destroy(handle), OK);
    assert_eq!(nc_ctp_session_destroy(handle), STALE);
}

#[test]
fn ffi_validation_rejects_null_misaligned_overlap_version_bounds_and_order() {
    let _guard = ABI_LOCK.lock().unwrap();
    let mut prompt = [0u8; 256];
    let mut message = [0u8; 256];
    let mut handle = SessionHandle::default();
    let mut reply = init_reply(&mut prompt, &mut message);

    // Null config / reply
    assert_eq!(
        unsafe { nc_ctp_session_create(std::ptr::null(), &mut handle, &mut reply) },
        MALFORMED
    );
    let cfg = default_cfg();
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, std::ptr::null_mut(), &mut reply) },
        MALFORMED
    );
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut handle, std::ptr::null_mut()) },
        MALFORMED
    );

    // Misaligned handle pointer (start from SessionHandle-aligned backing storage)
    let mut aligned_handles = [SessionHandle::default(); 4];
    let mis_handle = unsafe {
        aligned_handles
            .as_mut_ptr()
            .cast::<u8>()
            .add(1)
            .cast::<SessionHandle>()
    };
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, mis_handle, &mut reply) },
        MALFORMED
    );

    // Self-overlapping prompt and message buffers in CtpReply
    let mut shared = [0u8; 64];
    let mut overlap_reply = CtpReply {
        version: ABI_VERSION,
        size: size_of::<CtpReply>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        family_op: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        prompt: shared.as_mut_ptr(),
        prompt_capacity: 32,
        prompt_len: 0,
        message: unsafe { shared.as_mut_ptr().add(16) },
        message_capacity: 32,
        message_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut handle, &mut overlap_reply) },
        MALFORMED
    );

    // Version mismatch, size mismatch, reserved nonzero, unsupported family_op
    let mut bad_cfg = cfg;
    bad_cfg.version = 99;
    assert_eq!(
        unsafe { nc_ctp_session_create(&bad_cfg, &mut handle, &mut reply) },
        VERSION_MISMATCH
    );
    bad_cfg = cfg;
    bad_cfg.size = 4;
    assert_eq!(
        unsafe { nc_ctp_session_create(&bad_cfg, &mut handle, &mut reply) },
        MALFORMED
    );
    bad_cfg = cfg;
    bad_cfg.reserved = 1;
    assert_eq!(
        unsafe { nc_ctp_session_create(&bad_cfg, &mut handle, &mut reply) },
        MALFORMED
    );
    bad_cfg = cfg;
    bad_cfg.family_op = 99;
    assert_eq!(
        unsafe { nc_ctp_session_create(&bad_cfg, &mut handle, &mut reply) },
        UNSUPPORTED
    );
    bad_cfg = cfg;
    bad_cfg.cplane_origin[0] = f64::NAN;
    assert_eq!(
        unsafe { nc_ctp_session_create(&bad_cfg, &mut handle, &mut reply) },
        MALFORMED
    );

    // Create valid session for order/revision/overlap tests
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut handle, &mut reply) },
        OK
    );

    // Stale revision
    let stale_inp = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 1,
        document_revision: 9,
        kind: CTP_INPUT_TEXT,
        reserved: 0,
        text: b"Degree=2".as_ptr(),
        text_len: 8,
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &stale_inp, &mut reply) },
        STALE
    );

    // Feed request=2, then repeat request=2 (DUPLICATE), then request=1 (OUT_OF_ORDER)
    let ok_inp = CtpInput {
        request: 2,
        document_revision: 10,
        ..stale_inp
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &ok_inp, &mut reply) },
        OK
    );
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &ok_inp, &mut reply) },
        DUPLICATE
    );
    let old_inp = CtpInput {
        request: 1,
        ..ok_inp
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &old_inp, &mut reply) },
        OUT_OF_ORDER
    );

    // Input-vs-output overlap (text aliases message buffer)
    let overlap_inp = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 3,
        document_revision: 10,
        kind: CTP_INPUT_TEXT,
        reserved: 0,
        text: message.as_ptr(),
        text_len: 8,
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &overlap_inp, &mut reply) },
        MALFORMED
    );

    // Confirm operands -> effect -> FAILED outcome must keep base revision
    let ops = [
        c_op(1, b"p0", ObjectKindV1::Point, false, [0.0, 0.0, 0.0]),
        c_op(2, b"p1", ObjectKindV1::Point, false, [2.0, 0.0, 0.0]),
    ];
    let confirm = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 3,
        document_revision: 10,
        kind: CTP_INPUT_CONFIRM_OPERANDS,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        operands: ops.as_ptr(),
        operands_len: ops.len(),
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &confirm, &mut reply) },
        OK
    );
    let eff = reply.effect;

    // Claim at wrong revision -> STALE (and leaves claim available for true revision!)
    let mut bad_claim = CtpClaim {
        version: ABI_VERSION,
        size: size_of::<CtpClaim>() as u32,
        request: 3,
        effect: eff,
        document_revision: 11,
        reserved: 0,
        family_op: 0,
        effect_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_claim(handle, &mut bad_claim) },
        STALE
    );
    bad_claim.document_revision = 10;
    assert_eq!(unsafe { nc_ctp_session_claim(handle, &mut bad_claim) }, OK);

    // Pairwise overlap in CtpPacketOut (f64-aligned storage so MALFORMED tests overlap, not alignment)
    let mut overlap_buf = [0.0f64; 16];
    let mut pkt_overlap = CtpPacketOut {
        version: ABI_VERSION,
        size: size_of::<CtpPacketOut>() as u32,
        request: 3,
        effect: eff,
        reserved: 0,
        family_op: 0,
        flags: 0,
        document_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
        input_ids: overlap_buf.as_mut_ptr().cast(),
        input_ids_capacity: 2,
        points: unsafe { overlap_buf.as_mut_ptr().cast::<u8>().add(16).cast() },
        points_capacity: 2,
    };
    assert_eq!(
        unsafe { nc_ctp_session_packet(handle, &mut pkt_overlap) },
        MALFORMED
    );

    // FAILED outcome with moved revision -> MALFORMED; with base revision -> OK
    let reason = b"kernel refused";
    let bad_fail = CtpEffectResult {
        version: ABI_VERSION,
        size: size_of::<CtpEffectResult>() as u32,
        request: 3,
        effect: eff,
        document_revision: 11,
        outcome: OUTCOME_FAILED,
        reserved: 0,
        text: reason.as_ptr(),
        text_len: reason.len(),
    };
    assert_eq!(
        unsafe { nc_ctp_session_resolve(handle, &bad_fail, &mut reply) },
        MALFORMED
    );
    let ok_fail = CtpEffectResult {
        document_revision: 10,
        ..bad_fail
    };
    assert_eq!(
        unsafe { nc_ctp_session_resolve(handle, &ok_fail, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_FAILED);
    assert_eq!(
        reply_str(&message, reply.message_len),
        "Error: kernel refused"
    );
    assert_eq!(nc_ctp_session_destroy(handle), OK);
}

#[test]
fn bounds_and_session_limit_are_enforced() {
    let _guard = ABI_LOCK.lock().unwrap();
    let ctx = Context::default();
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    assert_eq!(
        s0.feed(
            1,
            1,
            InputV1::ConfirmOperands(vec![pt_op(1, "p", [0.0; 3]); MAX_INPUT_POINTS + 1]),
            &ctx,
        )
        .unwrap_err(),
        Error::Malformed
    );

    let cfg = default_cfg();
    let mut prompt = [0u8; 256];
    let mut message = [0u8; 256];
    let mut reply = init_reply(&mut prompt, &mut message);
    let mut handles = Vec::new();
    while handles.len() < MAX_SESSIONS {
        let mut h = SessionHandle::default();
        let status = unsafe { nc_ctp_session_create(&cfg, &mut h, &mut reply) };
        if status == LIMIT {
            break;
        }
        assert_eq!(status, OK);
        handles.push(h);
    }
    let mut extra = SessionHandle::default();
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut extra, &mut reply) },
        LIMIT
    );
    for h in handles {
        assert_eq!(nc_ctp_session_destroy(h), OK);
    }
}

#[test]
fn c_abi_pick_loop_interpolated_uniform_unknown_names_and_enter() {
    let _guard = ABI_LOCK.lock().unwrap();
    let mut prompt = [0u8; 512];
    let mut message = [0u8; 512];
    let mut reply = init_reply(&mut prompt, &mut message);
    let mut handle = SessionHandle::default();
    let cfg = default_cfg();
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut handle, &mut reply) },
        OK
    );

    let interp = b"CurveType=Interpolated";
    let inp_i = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 1,
        document_revision: 10,
        kind: CTP_INPUT_TEXT,
        reserved: 0,
        text: interp.as_ptr(),
        text_len: interp.len(),
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &inp_i, &mut reply) },
        OK
    );
    let knots = b"Knots=Uniform";
    let inp_k = CtpInput {
        request: 2,
        text: knots.as_ptr(),
        text_len: knots.len(),
        ..inp_i
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &inp_k, &mut reply) },
        OK
    );
    let unk = b"missing_pt";
    let inp_u = CtpInput {
        request: 3,
        kind: CTP_INPUT_UNKNOWN_NAMES,
        text: unk.as_ptr(),
        text_len: unk.len(),
        ..inp_i
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &inp_u, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_PROMPT);

    let p_a = c_op(10, b"a", ObjectKindV1::Point, false, [0.0, 0.0, 0.0]);
    let p_b = c_op(11, b"b", ObjectKindV1::Point, false, [1.0, 2.0, 0.0]);
    let p_c = c_op(12, b"c", ObjectKindV1::Point, false, [4.0, 0.0, 0.0]);
    for (req, op) in [(4u64, &p_a), (5u64, &p_b), (6u64, &p_c)] {
        let pick = CtpInput {
            version: ABI_VERSION,
            size: size_of::<CtpInput>() as u32,
            request: req,
            document_revision: 10,
            kind: CTP_INPUT_PICK_OPERAND,
            reserved: 0,
            text: std::ptr::null(),
            text_len: 0,
            operands: op,
            operands_len: 1,
        };
        assert_eq!(
            unsafe { nc_ctp_session_feed(handle, &pick, &mut reply) },
            OK
        );
        assert_eq!(reply.transition, CTP_TRANSITION_PROMPT);
    }

    let enter = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 7,
        document_revision: 10,
        kind: CTP_INPUT_ENTER,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(handle, &enter, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_EFFECT);

    let mut claim = CtpClaim {
        version: ABI_VERSION,
        size: size_of::<CtpClaim>() as u32,
        request: 7,
        effect: reply.effect,
        document_revision: 10,
        reserved: 0,
        family_op: 0,
        effect_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
    };
    assert_eq!(unsafe { nc_ctp_session_claim(handle, &mut claim) }, OK);
    assert_eq!(claim.curve_type, CTP_CURVE_INTERPOLATED);
    assert_eq!(claim.knot_style, CTP_KNOTS_UNIFORM);
    assert_eq!(claim.point_count, 3);
    assert_eq!(nc_ctp_session_destroy(handle), OK);
}

#[test]
fn create_with_preselection_and_feed_capacity_retry_do_not_advance_state() {
    let _guard = ABI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut prompt = [0u8; 512];
    let mut message = [0u8; 512];
    let mut reply = init_reply(&mut prompt, &mut message);

    // 1. Preselection with valid distinct points emits Effect immediately at create
    let pre = [
        c_op(1, b"pre0", ObjectKindV1::Point, false, [0.0, 0.0, 0.0]),
        c_op(2, b"pre1", ObjectKindV1::Point, false, [1.0, 2.0, 0.0]),
        c_op(3, b"pre1_dup", ObjectKindV1::Point, false, [1.0, 2.0, 0.0]),
        c_op(4, b"pre2", ObjectKindV1::Point, false, [4.0, 0.0, 0.0]),
    ];
    let mut cfg = default_cfg();
    cfg.preselection = pre.as_ptr();
    cfg.preselection_len = pre.len();
    let mut h_pre = SessionHandle::default();
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg, &mut h_pre, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_EFFECT);
    assert_eq!(reply.effect, 1);
    let mut claim = CtpClaim {
        version: ABI_VERSION,
        size: size_of::<CtpClaim>() as u32,
        request: 0,
        effect: reply.effect,
        document_revision: 10,
        reserved: 0,
        family_op: 0,
        effect_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
    };
    assert_eq!(unsafe { nc_ctp_session_claim(h_pre, &mut claim) }, OK);
    assert_eq!(claim.point_count, 3);

    // Retrieve preselection packet (request_id == 0), validate, publish, and acknowledge
    let mut pre_ids = [[0u8; 16]; 3];
    let mut pre_pts = [[0.0f64; 3]; 3];
    let mut pre_pkt = CtpPacketOut {
        version: ABI_VERSION,
        size: size_of::<CtpPacketOut>() as u32,
        request: 0,
        effect: reply.effect,
        reserved: 0,
        family_op: 0,
        flags: 0,
        document_revision: 0,
        curve_type: 0,
        knot_style: 0,
        degree: 0,
        point_count: 0,
        input_ids: pre_ids.as_mut_ptr(),
        input_ids_capacity: 3,
        points: pre_pts.as_mut_ptr(),
        points_capacity: 3,
    };
    assert_eq!(unsafe { nc_ctp_session_packet(h_pre, &mut pre_pkt) }, OK);
    let packet = CurveThroughPointsPacketV1 {
        schema_version: ABI_VERSION,
        struct_size: size_of::<CtpPacketOut>() as u32,
        family_op: pre_pkt.family_op,
        flags: pre_pkt.flags,
        document_revision: pre_pkt.document_revision,
        request_id: pre_pkt.request,
        effect_id: pre_pkt.effect,
        curve_type: CurveTypeV1::from_raw(pre_pkt.curve_type).unwrap(),
        knot_style: KnotStyleV1::from_raw(pre_pkt.knot_style).unwrap(),
        degree: pre_pkt.degree,
        input_ids: pre_ids.to_vec(),
        points: pre_pts.to_vec(),
    };
    packet.validate().unwrap();
    let layer = id(0xBB);
    let mut doc = DocumentSnapshotV1::new(10);
    for (b, name, loc) in [
        (1u8, "pre0", [0.0, 0.0, 0.0]),
        (2u8, "pre1", [1.0, 2.0, 0.0]),
        (4u8, "pre2", [4.0, 0.0, 0.0]),
    ] {
        doc.objects.push(DocObjectV1 {
            id: id(b),
            name: name.into(),
            revision: 1,
            kind: ObjectKindV1::Point,
            is_display_proxy: false,
            layer_id: layer,
            group_ids: vec![],
            point_location: Some(loc),
            curve: None,
        });
    }
    let (_cid, cname, new_rev) = doc
        .apply_packet_with_preflight(&packet, layer, &[], None)
        .unwrap();
    let pre_res = CtpEffectResult {
        version: ABI_VERSION,
        size: size_of::<CtpEffectResult>() as u32,
        request: 0,
        effect: reply.effect,
        document_revision: new_rev,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: cname.as_ptr(),
        text_len: cname.len(),
    };
    assert_eq!(
        unsafe { nc_ctp_session_resolve(h_pre, &pre_res, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, CTP_TRANSITION_DONE);
    assert_eq!(nc_ctp_session_destroy(h_pre), OK);

    // 2. Feed CAPACITY does not advance request watermark or session state
    let cfg_empty = default_cfg();
    let mut h = SessionHandle::default();
    assert_eq!(
        unsafe { nc_ctp_session_create(&cfg_empty, &mut h, &mut reply) },
        OK
    );
    let mut tiny_prompt = [0u8; 2];
    let mut tiny_msg = [0u8; 2];
    let mut small_reply = init_reply(&mut tiny_prompt, &mut tiny_msg);
    let opt = b"Degree=2";
    let inp = CtpInput {
        version: ABI_VERSION,
        size: size_of::<CtpInput>() as u32,
        request: 1,
        document_revision: 11,
        kind: CTP_INPUT_TEXT,
        reserved: 0,
        text: opt.as_ptr(),
        text_len: opt.len(),
        operands: std::ptr::null(),
        operands_len: 0,
    };
    assert_eq!(
        unsafe { nc_ctp_session_feed(h, &inp, &mut small_reply) },
        CAPACITY
    );
    // Retrying with the exact same request=1 and sufficient buffers must return OK (not DUPLICATE)
    assert_eq!(unsafe { nc_ctp_session_feed(h, &inp, &mut reply) }, OK);
    assert_eq!(reply.transition, CTP_TRANSITION_PROMPT);
    assert_eq!(reply_str(&message, reply.message_len), "Degree=2");
    assert_eq!(nc_ctp_session_destroy(h), OK);
}

#[test]
fn edge_cases_empty_confirm_unresolved_text_interp_limits_overflow_and_exhaustion() {
    let ctx = Context::default();

    // 1. ConfirmOperands(vec![]) cancels cleanly, matching Enter with empty selection
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let (_s1, r_empty) = s0
        .feed(1, 1, InputV1::ConfirmOperands(Vec::new()), &ctx)
        .unwrap();
    assert_eq!(r_empty.transition, TransitionV1::Cancelled);
    assert_eq!(r_empty.message, "CurveThroughPt cancelled");

    // 2. Non-option Text at Select points prompts for operand resolution instead of emitting a doomed packet
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let (s1, r1) = s0.feed(1, 1, InputV1::Text("p0".into()), &ctx).unwrap();
    assert_eq!(r1.transition, TransitionV1::Prompt);
    assert!(r1.message.contains("PickOperand/ConfirmOperands"));
    let (_s2, r2) = s1.feed(2, 1, InputV1::Enter, &ctx).unwrap();
    assert_eq!(r2.transition, TransitionV1::Cancelled);

    // 3. Interpolated enforces MAX_INTERP_POINTS (2048) before emitting an effect
    let (s0, _) = Session::create(1, &[], &ctx).unwrap();
    let (s1, _) = s0
        .feed(1, 1, InputV1::Text("CurveType=Interpolated".into()), &ctx)
        .unwrap();
    let many: Vec<PointOperandV1> = (0..=MAX_INTERP_POINTS)
        .map(|i| {
            pt_op(
                ((i % 250) + 1) as u8,
                &format!("p{i}"),
                [i as f64, 0.0, 0.0],
            )
        })
        .collect();
    let (_s2, r_too_many) = s1.feed(2, 1, InputV1::ConfirmOperands(many), &ctx).unwrap();
    assert_eq!(r_too_many.transition, TransitionV1::Failed);
    assert_eq!(r_too_many.effect, 0);
    assert!(r_too_many.message.contains("2048"));

    // 4. Reversed or non-finite knot bounds in CurveBuildResultV1::evaluate return None without panicking
    let bad_knots = CurveBuildResultV1 {
        degree: 1,
        control_points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
        knots: vec![0.0, 1.0, 0.0, 1.0],
        curve_type: CurveTypeV1::ControlPoint,
        knot_style: KnotStyleV1::Chord,
    };
    assert!(bad_knots.evaluate(0.5).is_none());

    // 5. Non-finite interpolation control overflow (0, 1e308, -1e308 with Uniform, Degree=3) is rejected
    let overflow_pkt = CurveThroughPointsPacketV1 {
        schema_version: narwhal_command_core::ABI_VERSION,
        struct_size: size_of::<CtpPacketOut>() as u32,
        family_op: FAMILY_OP_CURVE_THROUGH_PT,
        flags: 0,
        document_revision: 1,
        request_id: 1,
        effect_id: 1,
        curve_type: CurveTypeV1::Interpolated,
        knot_style: KnotStyleV1::Uniform,
        degree: 3,
        input_ids: vec![id(1), id(2), id(3)],
        points: vec![[0.0, 0.0, 0.0], [1e308, 0.0, 0.0], [-1e308, 0.0, 0.0]],
    };
    assert!(build_exact_curve(&overflow_pkt)
        .unwrap_err()
        .contains("non-finite"));

    // 6. Revision exhaustion and curve-ID sequence exhaustion fail cleanly without mutation
    let layer = id(0xCC);
    let mut doc = DocumentSnapshotV1::new(u64::MAX);
    doc.objects.push(DocObjectV1 {
        id: id(1),
        name: "p0".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id: layer,
        group_ids: vec![],
        point_location: Some([0.0, 0.0, 0.0]),
        curve: None,
    });
    doc.objects.push(DocObjectV1 {
        id: id(2),
        name: "p1".into(),
        revision: 1,
        kind: ObjectKindV1::Point,
        is_display_proxy: false,
        layer_id: layer,
        group_ids: vec![],
        point_location: Some([1.0, 0.0, 0.0]),
        curve: None,
    });
    let pkt_rev_max = CurveThroughPointsPacketV1 {
        schema_version: narwhal_command_core::ABI_VERSION,
        struct_size: size_of::<CtpPacketOut>() as u32,
        family_op: FAMILY_OP_CURVE_THROUGH_PT,
        flags: 0,
        document_revision: u64::MAX,
        request_id: 1,
        effect_id: 1,
        curve_type: CurveTypeV1::ControlPoint,
        knot_style: KnotStyleV1::Chord,
        degree: 1,
        input_ids: vec![id(1), id(2)],
        points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
    };
    assert!(doc
        .apply_packet_with_preflight(&pkt_rev_max, layer, &[], None)
        .unwrap_err()
        .contains("revision exhausted"));
    assert_eq!(doc.objects.len(), 2);

    doc.revision = 10;
    doc.next_curve_seq = u64::MAX;
    let pkt_id_max = CurveThroughPointsPacketV1 {
        document_revision: 10,
        ..pkt_rev_max
    };
    assert!(doc
        .apply_packet_with_preflight(&pkt_id_max, layer, &[], None)
        .unwrap_err()
        .contains("sequence exhausted"));
    assert_eq!(doc.objects.len(), 2);
}
