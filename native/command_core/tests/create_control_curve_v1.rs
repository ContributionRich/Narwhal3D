//! Integration tests and literal witnesses for `create_control_curve_v1` (#632).
//!
//! Exercises the real `Session`, binary wire packet `encode_v1`/`decode_v1`,
//! C-ABI `nc_curve_v1_*` endpoints (with `MaybeUninit`, alignment, and overlap
//! checks), and the transactional `ExactDocumentConsumerV1` preflight/Undo/Redo
//! contract. Expected geometry values are derived independently from the
//! quadratic Bernstein polynomial and uniform periodic B-spline formulas.

use narwhal_command_core::create_control_curve_v1::*;
use narwhal_command_core::protocol::CPlane;
use narwhal_command_core::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, MALFORMED, OK, OUT_OF_ORDER, STALE,
    VERSION_MISMATCH,
};
use std::mem::{align_of, size_of, MaybeUninit};
use std::ptr::{self, addr_of_mut};
use std::sync::Mutex;

static ABI_TEST_LOCK: Mutex<()> = Mutex::new(());

#[repr(align(16))]
struct AlignedScratch([u8; 64]);

const DOC_A: ObjectIdV1 = [0x11; 16];
const DOC_B: ObjectIdV1 = [0x22; 16];
const LAYER_MAIN: ObjectIdV1 = [0xA1; 16];
const GROUP_1: ObjectIdV1 = [0xB1; 16];
const BIND_1: ObjectIdV1 = [0xC1; 16];

fn approx_pt(got: Point3, want: Point3, tol: f64, label: &str) {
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

/// Independent quadratic Bernstein formula: B(t) = (1-t)^2 P0 + 2(1-t)t P1 + t^2 P2.
fn quadratic_bernstein(p0: Point3, p1: Point3, p2: Point3, t: f64) -> Point3 {
    let u = 1.0 - t;
    let b0 = u * u;
    let b1 = 2.0 * u * t;
    let b2 = t * t;
    [
        b0 * p0[0] + b1 * p1[0] + b2 * p2[0],
        b0 * p0[1] + b1 * p1[1] + b2 * p2[1],
        b0 * p0[2] + b1 * p1[2] + b2 * p2[2],
    ]
}

fn default_config(session_id: u64, sticky_degree: u32) -> SessionConfigV1 {
    SessionConfigV1 {
        schema_version: SCHEMA_VERSION_V1,
        session_id,
        document_id: DOC_A,
        document_revision: 10,
        document_tolerance: DEFAULT_DOCUMENT_TOLERANCE_V1,
        sticky_degree,
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
    }
}

fn text_req(request_id: u64, rev: u64, text: &str, suspend_autoclose: bool) -> InputRequestV1 {
    InputRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        request_id,
        document_revision: rev,
        kind: InputKindV1::Text {
            text: text.into(),
            suspend_autoclose,
        },
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
    }
}

fn point_req(request_id: u64, rev: u64, point: Point3, suspend_autoclose: bool) -> InputRequestV1 {
    InputRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        request_id,
        document_revision: rev,
        kind: InputKindV1::Point {
            point,
            suspend_autoclose,
        },
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
    }
}

fn enter_req(request_id: u64, rev: u64) -> InputRequestV1 {
    InputRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        request_id,
        document_revision: rev,
        kind: InputKindV1::Enter,
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
    }
}

fn cancel_req(request_id: u64, rev: u64) -> InputRequestV1 {
    InputRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        request_id,
        document_revision: rev,
        kind: InputKindV1::Cancel,
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters".into(),
    }
}

#[test]
fn quadratic_bernstein_witness_and_full_abi_roundtrip() {
    let _guard = ABI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let unit = b"Millimeters";
    let cfg = CurveSessionConfigV1 {
        version: ABI_VERSION,
        size: size_of::<CurveSessionConfigV1>() as u32,
        reserved: 0,
        sticky_degree: 3,
        document_revision: 10,
        document_tolerance: DEFAULT_DOCUMENT_TOLERANCE_V1,
        document_id: DOC_A,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
    };

    let mut prompt_buf = [MaybeUninit::<u8>::uninit(); 256];
    let mut msg_buf = [MaybeUninit::<u8>::uninit(); 256];
    let mut reply_uninit = MaybeUninit::<CurveReplyV1>::uninit();
    unsafe {
        let p = reply_uninit.as_mut_ptr();
        addr_of_mut!((*p).version).write(ABI_VERSION);
        addr_of_mut!((*p).size).write(size_of::<CurveReplyV1>() as u32);
        addr_of_mut!((*p).reserved).write(0);
        addr_of_mut!((*p).prompt).write(prompt_buf.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*p).prompt_capacity).write(prompt_buf.len());
        addr_of_mut!((*p).message).write(msg_buf.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*p).message_capacity).write(msg_buf.len());
    }
    let mut handle_uninit = MaybeUninit::<CurveSessionHandleV1>::uninit();
    let rc = unsafe {
        nc_curve_v1_session_create(&cfg, reply_uninit.as_mut_ptr(), handle_uninit.as_mut_ptr())
    };
    assert_eq!(rc, OK);
    let handle = unsafe { handle_uninit.assume_init() };
    let r0 = unsafe { reply_uninit.assume_init() };
    assert_eq!(r0.transition, TRANSITION_PROMPT_V1);
    assert_eq!(r0.close_exposed, 0);
    assert_eq!(r0.requested_degree, 3);
    assert_eq!(r0.published_sticky_degree, 0);
    let p0_bytes: Vec<u8> = prompt_buf[..r0.prompt_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(
        std::str::from_utf8(&p0_bytes).unwrap(),
        "Start of curve ( Degree=3  Undo ):"
    );

    let feed_text_abi = |req: u64, text: &str| -> CurveReplyV1 {
        let mut r = MaybeUninit::<CurveReplyV1>::uninit();
        let mut pb = [MaybeUninit::<u8>::uninit(); 256];
        let mut mb = [MaybeUninit::<u8>::uninit(); 256];
        unsafe {
            let p = r.as_mut_ptr();
            addr_of_mut!((*p).version).write(ABI_VERSION);
            addr_of_mut!((*p).size).write(size_of::<CurveReplyV1>() as u32);
            addr_of_mut!((*p).reserved).write(0);
            addr_of_mut!((*p).prompt).write(pb.as_mut_ptr().cast::<u8>());
            addr_of_mut!((*p).prompt_capacity).write(pb.len());
            addr_of_mut!((*p).message).write(mb.as_mut_ptr().cast::<u8>());
            addr_of_mut!((*p).message_capacity).write(mb.len());
        }
        let inp = CurveInputRecordV1 {
            version: ABI_VERSION,
            size: size_of::<CurveInputRecordV1>() as u32,
            request: req,
            document_revision: 10,
            kind: INPUT_TEXT_V1,
            flags: 0,
            point: [0.0; 3],
            text: text.as_ptr(),
            text_len: text.len(),
            cplane_origin: [0.0; 3],
            cplane_xaxis: [1.0, 0.0, 0.0],
            cplane_yaxis: [0.0, 1.0, 0.0],
            cplane_zaxis: [0.0, 0.0, 1.0],
            model_unit: unit.as_ptr(),
            model_unit_len: unit.len(),
        };
        let status = unsafe { nc_curve_v1_session_feed(handle, &inp, r.as_mut_ptr()) };
        assert_eq!(status, OK);
        unsafe { r.assume_init() }
    };

    // Request Degree=2 and pick (0,0,0), (2,4,0), (4,0,0), then Enter.
    let r1 = feed_text_abi(1, "Degree=2");
    assert_eq!(r1.transition, TRANSITION_PROMPT_V1);
    assert_eq!(r1.requested_degree, 2);
    assert_eq!(r1.published_sticky_degree, 0);

    let r2 = feed_text_abi(2, "0,0,0");
    assert_eq!(r2.point_count, 1);
    assert_eq!(r2.close_exposed, 0);

    let r3 = feed_text_abi(3, "2,4,0");
    assert_eq!(r3.point_count, 2);
    assert_eq!(r3.close_exposed, 0);

    let r4 = feed_text_abi(4, "4,0,0");
    assert_eq!(r4.point_count, 3);
    assert_eq!(r4.close_exposed, 1);

    let r5 = feed_text_abi(5, "");
    assert_eq!(r5.transition, TRANSITION_EFFECT_V1);
    assert_eq!(r5.construction, CONSTRUCTION_OPEN_V1);
    assert_eq!(r5.requested_degree, 2);
    assert_eq!(r5.effective_degree, 2);
    assert_eq!(r5.point_count, 3);

    // Serialize packet with CAPACITY negotiation using MaybeUninit: retry must not consume/advance.
    let mut pkt_len = MaybeUninit::<usize>::uninit();
    let mut tiny_buf = [MaybeUninit::<u8>::uninit(); 16];
    let rc_short = unsafe {
        nc_curve_v1_session_serialize_packet(
            handle,
            5,
            r5.effect,
            tiny_buf.as_mut_ptr().cast::<u8>(),
            tiny_buf.len(),
            pkt_len.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, CAPACITY);
    let required_len = unsafe { pkt_len.assume_init() };
    assert_eq!(
        required_len,
        PACKET_HEADER_SIZE_V1 + 3 * POINT_WIRE_BYTES_V1
    );

    // Retry serialization with exact capacity and MaybeUninit output buffer.
    let mut wire_uninit = vec![MaybeUninit::<u8>::uninit(); required_len];
    let mut pkt_len2 = MaybeUninit::<usize>::uninit();
    let rc_ser = unsafe {
        nc_curve_v1_session_serialize_packet(
            handle,
            5,
            r5.effect,
            wire_uninit.as_mut_ptr().cast::<u8>(),
            wire_uninit.len(),
            pkt_len2.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ser, OK);
    assert_eq!(unsafe { pkt_len2.assume_init() }, required_len);
    let wire_bytes: Vec<u8> = wire_uninit
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();

    // Decode the wire packet and feed it to the exact consumer.
    let decoded = CreateControlCurvePacketV1::decode_v1(&wire_bytes).expect("valid wire packet");
    assert_eq!(decoded.family_id, FAMILY_CONTROL_CURVE_V1);
    assert_eq!(decoded.op_id, OP_CREATE_CONTROL_CURVE_V1);
    assert_eq!(decoded.construction, CurveConstructionV1::Open);
    assert_eq!(decoded.requested_degree, 2);
    assert_eq!(decoded.effective_degree, 2);
    assert_eq!(
        decoded.control_points,
        vec![[0.0, 0.0, 0.0], [2.0, 4.0, 0.0], [4.0, 0.0, 0.0]]
    );

    // Claim via C ABI (after serialization retry, confirming serialization did not consume!).
    let mut pts_uninit = [MaybeUninit::<[f64; 3]>::uninit(); 3];
    let mut claim_uninit = MaybeUninit::<CurvePacketClaimV1>::uninit();
    unsafe {
        let p = claim_uninit.as_mut_ptr();
        addr_of_mut!((*p).version).write(ABI_VERSION);
        addr_of_mut!((*p).size).write(size_of::<CurvePacketClaimV1>() as u32);
        addr_of_mut!((*p).reserved).write(0);
        addr_of_mut!((*p).request).write(5);
        addr_of_mut!((*p).effect).write(r5.effect);
        addr_of_mut!((*p).document_revision).write(10);
        addr_of_mut!((*p).points).write(pts_uninit.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*p).points_capacity).write(pts_uninit.len());
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_claim_packet(handle, claim_uninit.as_mut_ptr()) },
        OK
    );
    let claimed = unsafe { claim_uninit.assume_init() };
    assert_eq!(claimed.requested_degree, 2);
    assert_eq!(claimed.effective_degree, 2);
    assert_eq!(claimed.point_count, 3);

    // Consumer builds exact NURBS curve and commits.
    let mut consumer = ExactDocumentConsumerV1::new(DOC_A, 10);
    let applied = consumer
        .apply_packet(
            &decoded,
            LAYER_MAIN,
            vec![GROUP_1],
            vec![("Role".into(), "Profile".into())],
            vec![BIND_1],
            CAPABILITY_ALL_V1,
            false,
        )
        .expect("consumer apply");
    assert_eq!(applied.display_name, "Curve1");
    assert_eq!(applied.new_revision, 11);
    assert_eq!(applied.published_sticky_degree, 2);

    let obj = consumer.objects.first().unwrap();
    assert_eq!(obj.geometry.degree, 2);
    assert!(!obj.geometry.is_closed);
    assert!(!obj.geometry.is_periodic);

    // Independent quadratic Bernstein witness: endpoints (0,0,0), (4,0,0) and midpoint (2,2,0).
    let p0 = [0.0, 0.0, 0.0];
    let p1 = [2.0, 4.0, 0.0];
    let p2 = [4.0, 0.0, 0.0];
    approx_pt(
        obj.geometry.evaluate(0.0).unwrap(),
        quadratic_bernstein(p0, p1, p2, 0.0),
        1e-12,
        "t=0 start",
    );
    approx_pt(
        obj.geometry.evaluate(0.5).unwrap(),
        [2.0, 2.0, 0.0],
        1e-12,
        "t=0.5 literal midpoint",
    );
    approx_pt(
        obj.geometry.evaluate(0.5).unwrap(),
        quadratic_bernstein(p0, p1, p2, 0.5),
        1e-12,
        "t=0.5 bernstein",
    );
    approx_pt(
        obj.geometry.evaluate(1.0).unwrap(),
        quadratic_bernstein(p0, p1, p2, 1.0),
        1e-12,
        "t=1 end",
    );

    // Resolve APPLIED through C ABI and observe sticky degree 2 published.
    let res_rec = CurveEffectResultV1 {
        version: ABI_VERSION,
        size: size_of::<CurveEffectResultV1>() as u32,
        request: 5,
        effect: r5.effect,
        document_revision: applied.new_revision,
        outcome: OUTCOME_APPLIED_V1,
        reserved: 0,
        text: applied.display_name.as_ptr(),
        text_len: applied.display_name.len(),
    };
    let mut done_reply = MaybeUninit::<CurveReplyV1>::uninit();
    let mut dp = [MaybeUninit::<u8>::uninit(); 128];
    let mut dm = [MaybeUninit::<u8>::uninit(); 128];
    unsafe {
        let p = done_reply.as_mut_ptr();
        addr_of_mut!((*p).version).write(ABI_VERSION);
        addr_of_mut!((*p).size).write(size_of::<CurveReplyV1>() as u32);
        addr_of_mut!((*p).reserved).write(0);
        addr_of_mut!((*p).prompt).write(dp.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*p).prompt_capacity).write(dp.len());
        addr_of_mut!((*p).message).write(dm.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*p).message_capacity).write(dm.len());
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_resolve(handle, &res_rec, done_reply.as_mut_ptr()) },
        OK
    );
    let done = unsafe { done_reply.assume_init() };
    assert_eq!(done.transition, TRANSITION_DONE_V1);
    assert_eq!(done.published_sticky_degree, 2);
    let msg_bytes: Vec<u8> = dm[..done.message_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(std::str::from_utf8(&msg_bytes).unwrap(), "Created Curve1");

    assert_eq!(nc_curve_v1_session_destroy(handle), OK);
}

#[test]
fn quadratic_midpoint_and_degree_both_fail_under_degree_1_serialization() {
    let (s, _) = Session::begin(default_config(91, 3)).unwrap();
    let (s, _) = s.feed(text_req(1, 10, "Degree=2", false)).unwrap();
    let (s, _) = s.feed(point_req(2, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(3, 10, [2.0, 4.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(4, 10, [4.0, 0.0, 0.0], false)).unwrap();
    let (_, r_eff) = s.feed(enter_req(5, 10)).unwrap();
    let wire = r_eff.effect.unwrap().encode_v1().unwrap();
    let decoded = CreateControlCurvePacketV1::decode_v1(&wire).unwrap();
    let (curve, _) = build_exact_control_curve(&decoded).unwrap();
    approx_pt(
        curve.evaluate(0.5).unwrap(),
        [2.0, 2.0, 0.0],
        1e-12,
        "quadratic midpoint",
    );
    assert_eq!(curve.degree, 2);
}

#[test]
fn three_pick_close_gating_and_local_undo_with_zero_document_history() {
    let mut consumer = ExactDocumentConsumerV1::new(DOC_A, 10);
    let (s, r0) = Session::begin(default_config(1, 3)).unwrap();
    assert_eq!(r0.prompt, "Start of curve ( Degree=3  Undo ):");
    assert!(!r0.close_exposed);

    // Local Undo at 0 points stays prompting with exact message.
    let (s, r_u0) = s.feed(text_req(1, 10, "Undo", false)).unwrap();
    assert_eq!(r_u0.transition, TransitionV1::Prompt);
    assert_eq!(r_u0.message, "Curve: there is no point to undo");
    assert!(!r_u0.close_exposed);
    assert!(r_u0.effect.is_none());

    // Close below 3 points: hidden from prompt, abbreviation "C" does not close, exact "Close" refuses cleanly.
    let (s, r1) = s.feed(point_req(2, 10, [0.0, 0.0, 0.0], false)).unwrap();
    assert_eq!(r1.prompt, "Next point ( Degree=3  Undo ):");
    assert!(!r1.close_exposed);

    let (s, r_c1) = s.feed(text_req(3, 10, "Close", false)).unwrap();
    assert_eq!(r_c1.transition, TransitionV1::Prompt);
    assert_eq!(r_c1.message, "Curve: Close needs at least three points");
    assert!(!r_c1.close_exposed);

    let (s, r2) = s.feed(point_req(4, 10, [2.0, 4.0, 0.0], false)).unwrap();
    assert_eq!(
        r2.prompt,
        "Next point. Press Enter when done ( Degree=3  Undo ):"
    );
    assert!(!r2.close_exposed);

    // 3rd point exposes Close.
    let (s, r3) = s.feed(point_req(5, 10, [4.0, 0.0, 0.0], false)).unwrap();
    assert_eq!(
        r3.prompt,
        "Next point. Press Enter when done ( Degree=3  Close  Undo ):"
    );
    assert!(r3.close_exposed);
    assert_eq!(r3.point_count, 3);

    // Local Undo back to 2 hides Close again and emits no effect / creates NO document history.
    let (s, r_undo) = s.feed(text_req(6, 10, "Undo", false)).unwrap();
    assert_eq!(r_undo.transition, TransitionV1::Prompt);
    assert_eq!(r_undo.message, "Curve: removed the last point (2 left)");
    assert!(!r_undo.close_exposed);
    assert_eq!(
        r_undo.prompt,
        "Next point. Press Enter when done ( Degree=3  Undo ):"
    );
    assert_eq!(r_undo.point_count, 2);
    assert!(r_undo.effect.is_none());
    assert!(!s.snapshot().has_pending_effect);
    assert_eq!(consumer.undo_depth(), 0);
    assert_eq!(consumer.revision, 10);

    // Re-add 3rd point, then Close emits periodic closed curve with 3 unique points; applying produces 1 history step.
    let (s, r3b) = s.feed(point_req(7, 10, [4.0, 2.0, 0.0], false)).unwrap();
    assert!(r3b.close_exposed);
    let (_, r_close) = s.feed(text_req(8, 10, "Close", false)).unwrap();
    assert_eq!(r_close.transition, TransitionV1::Effect);
    let pkt = r_close.effect.unwrap();
    assert_eq!(pkt.construction, CurveConstructionV1::PeriodicClosed);
    assert_eq!(pkt.control_points.len(), 3);
    let res = consumer
        .apply_packet(
            &pkt,
            LAYER_MAIN,
            vec![],
            vec![],
            vec![],
            CAPABILITY_ALL_V1,
            false,
        )
        .unwrap();
    assert_eq!(res.new_revision, 11);
    assert_eq!(consumer.undo_depth(), 1);
    assert_eq!(consumer.objects.len(), 1);
}

#[test]
fn cancel_and_failed_apply_do_not_replace_last_committed_degree() {
    // Sticky degree starts at 3; user switches to Degree=2 then cancels.
    let (s, _) = Session::begin(default_config(10, 3)).unwrap();
    let (s, r_deg) = s.feed(text_req(1, 10, "Degree=2", false)).unwrap();
    assert_eq!(r_deg.requested_degree, 2);
    assert_eq!(r_deg.published_sticky_degree, None);

    let (s, _) = s.feed(point_req(2, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (s_cancel, r_cancel) = s.feed(cancel_req(3, 10)).unwrap();
    assert_eq!(r_cancel.transition, TransitionV1::Cancelled);
    assert_eq!(r_cancel.message, "Curve cancelled");
    assert_eq!(r_cancel.published_sticky_degree, None);
    assert_eq!(s_cancel.snapshot().published_sticky_degree, None);

    // Enter with < 2 points fails without publishing sticky degree.
    let (s2, _) = Session::begin(default_config(11, 3)).unwrap();
    let (s2, _) = s2.feed(text_req(1, 10, "Degree=2", false)).unwrap();
    let (s2, _) = s2.feed(point_req(2, 10, [1.0, 0.0, 0.0], false)).unwrap();
    let (_, r_short) = s2.feed(enter_req(3, 10)).unwrap();
    assert_eq!(r_short.transition, TransitionV1::Failed);
    assert_eq!(r_short.message, "Need at least 2 points");
    assert_eq!(r_short.published_sticky_degree, None);

    // Effect emitted with Degree=2, then resolved as Failed / Cancelled -> does NOT publish Degree=2.
    let (s3, _) = Session::begin(default_config(12, 3)).unwrap();
    let (s3, _) = s3.feed(text_req(1, 10, "Degree=2", false)).unwrap();
    let (s3, _) = s3.feed(point_req(2, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (s3, _) = s3.feed(point_req(3, 10, [5.0, 0.0, 0.0], false)).unwrap();
    let (s3, r_eff) = s3.feed(enter_req(4, 10)).unwrap();
    let eff = r_eff.effect.unwrap();
    let (_, r_fail) = s3
        .resolve(
            4,
            eff.effect_id,
            EffectOutcomeV1::Failed {
                revision: 10,
                reason: "host build refused".into(),
            },
        )
        .unwrap();
    assert_eq!(r_fail.transition, TransitionV1::Failed);
    assert_eq!(r_fail.published_sticky_degree, None);
}

#[test]
fn periodic_autoclose_and_alt_suspended_autoclose() {
    let p0 = [0.0, 0.0, 0.0];
    let p1 = [4.0, 0.0, 0.0];
    let p2 = [2.0, 3.0, 0.0];

    // 1. Autoclose enabled: 4th pick within document tolerance (0.005 <= 0.01) closes periodically.
    let (s, _) = Session::begin(default_config(20, 3)).unwrap();
    let (s, _) = s.feed(text_req(1, 10, "Degree=2", false)).unwrap();
    let (s, _) = s.feed(point_req(2, 10, p0, false)).unwrap();
    let (s, _) = s.feed(point_req(3, 10, p1, false)).unwrap();
    let (s, _) = s.feed(point_req(4, 10, p2, false)).unwrap();
    let (_, r_auto) = s.feed(point_req(5, 10, [0.005, 0.0, 0.0], false)).unwrap();
    assert_eq!(r_auto.transition, TransitionV1::Effect);
    let pkt = r_auto.effect.unwrap();
    assert_eq!(pkt.construction, CurveConstructionV1::PeriodicClosed);
    // Unique ordered controls (no duplicate closing point).
    assert_eq!(pkt.control_points, vec![p0, p1, p2]);
    let (curve, _) = build_exact_control_curve(&pkt).unwrap();
    assert!(curve.is_closed);
    assert!(curve.is_periodic);
    // Periodic wrapped CV count = n + deg = 5, uniform unclamped knots = 5 + 2 + 1 = 8.
    assert_eq!(curve.control_points.len(), 5);
    assert_eq!(curve.knots, vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    let seam_start = curve.evaluate(curve.domain.0).unwrap();
    let seam_end = curve.evaluate(curve.domain.1).unwrap();
    approx_pt(seam_start, seam_end, 1e-12, "periodic seam closure");
    // Independent interior witnesses on uniform quadratic B-spline spans [2,3] and [3,4]:
    // weights at span midpoint t=0.5 are (1/8, 3/4, 1/8).
    approx_pt(
        curve.evaluate(2.5).unwrap(),
        [3.25, 0.375, 0.0],
        1e-12,
        "periodic interior u=2.5",
    );
    approx_pt(
        curve.evaluate(3.5).unwrap(),
        [2.0, 2.25, 0.0],
        1e-12,
        "periodic interior u=3.5",
    );

    // 2. Alt-suspended autoclose: exact start pick does NOT autoclose; appends 4th point and Enter builds Open.
    let (s, _) = Session::begin(default_config(21, 3)).unwrap();
    let (s, _) = s.feed(text_req(1, 10, "Degree=2", false)).unwrap();
    let (s, _) = s.feed(point_req(2, 10, p0, false)).unwrap();
    let (s, _) = s.feed(point_req(3, 10, p1, false)).unwrap();
    let (s, _) = s.feed(point_req(4, 10, p2, false)).unwrap();
    let (s, r_alt) = s.feed(point_req(5, 10, p0, true)).unwrap();
    assert_eq!(r_alt.transition, TransitionV1::Prompt);
    assert_eq!(r_alt.point_count, 4);
    let (_, r_open) = s.feed(enter_req(6, 10)).unwrap();
    assert_eq!(r_open.transition, TransitionV1::Effect);
    let open_pkt = r_open.effect.unwrap();
    assert_eq!(open_pkt.construction, CurveConstructionV1::Open);
    assert_eq!(open_pkt.control_points, vec![p0, p1, p2, p0]);
    let (open_curve, _) = build_exact_control_curve(&open_pkt).unwrap();
    assert!(open_curve.is_closed);
    assert!(!open_curve.is_periodic);

    // Clamped open curve with distinct endpoints reports open; constant clamped curve reports open.
    let distinct_pkt = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        2,
        0.01,
        DOC_A,
        10,
        22,
        1,
        1,
        vec![p0, p1, p2],
    )
    .unwrap();
    let (distinct_curve, _) = build_exact_control_curve(&distinct_pkt).unwrap();
    assert!(!distinct_curve.is_closed);
    assert!(!distinct_curve.is_periodic);
    let const_pkt = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        2,
        0.01,
        DOC_A,
        10,
        23,
        1,
        1,
        vec![p0, p0],
    )
    .unwrap();
    let (const_curve, _) = build_exact_control_curve(&const_pkt).unwrap();
    assert!(!const_curve.is_closed);
    assert!(!const_curve.is_periodic);

    // 3. Direct packet validation rejects all-coincident periodic control points.
    let bad_periodic = CreateControlCurvePacketV1::build(
        CurveConstructionV1::PeriodicClosed,
        2,
        0.01,
        DOC_A,
        10,
        24,
        1,
        1,
        vec![p0, p0, p0],
    );
    assert!(matches!(
        bad_periodic,
        Err(PacketErrorV1::DegeneratePeriodic(_))
    ));

    // 4. Alt-pick near start (within document_tolerance) followed by Close preserves all 4 user picks.
    let alt_near = [0.005, 0.004, 0.0];
    let (s, _) = Session::begin(default_config(25, 3)).unwrap();
    let (s, _) = s.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(2, 10, [2.0, 0.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(3, 10, [0.0, 2.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(4, 10, alt_near, true)).unwrap();
    let (_, r_close_alt) = s.feed(text_req(5, 10, "Close", false)).unwrap();
    assert_eq!(r_close_alt.transition, TransitionV1::Effect);
    let alt_pkt = r_close_alt.effect.unwrap();
    assert_eq!(alt_pkt.construction, CurveConstructionV1::PeriodicClosed);
    assert_eq!(
        alt_pkt.control_points,
        vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0], alt_near]
    );
}

#[test]
fn packet_and_session_validation_refuses_bad_version_bounds_stale_duplicate_and_busy() {
    // Wire codec refusals.
    let valid_pkt = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        2,
        0.01,
        DOC_A,
        10,
        1,
        1,
        1,
        vec![[0.0, 0.0, 0.0], [2.0, 4.0, 0.0], [4.0, 0.0, 0.0]],
    )
    .unwrap();
    let wire = valid_pkt.encode_v1().unwrap();
    assert_eq!(wire.len(), PACKET_HEADER_SIZE_V1 + 3 * POINT_WIRE_BYTES_V1);

    // Version mismatch.
    let mut bad_ver = wire.clone();
    bad_ver[..4].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        CreateControlCurvePacketV1::decode_v1(&bad_ver),
        Err(PacketErrorV1::UnsupportedVersion(2))
    ));

    // Nonzero reserved bits.
    let mut bad_res = wire.clone();
    bad_res[20..24].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        CreateControlCurvePacketV1::decode_v1(&bad_res),
        Err(PacketErrorV1::MalformedHeader(_))
    ));

    // Truncated bytes.
    assert!(matches!(
        CreateControlCurvePacketV1::decode_v1(&wire[..wire.len() - 8]),
        Err(PacketErrorV1::TruncatedOrTrailingBytes)
    ));

    // Non-finite control point refused.
    assert!(matches!(
        CreateControlCurvePacketV1::build(
            CurveConstructionV1::Open,
            2,
            0.01,
            DOC_A,
            10,
            1,
            1,
            1,
            vec![[0.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0]],
        ),
        Err(PacketErrorV1::NonFiniteValue(_))
    ));

    // Session state machine refusals: Duplicate, OutOfOrder, Stale, Busy, Duplicate Claim, Closed.
    let (s, _) = Session::begin(default_config(30, 3)).unwrap();
    let (s, _) = s.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    assert_eq!(
        s.feed(point_req(1, 10, [1.0, 0.0, 0.0], false))
            .unwrap_err(),
        SessionErrorV1::Duplicate
    );
    let (s, _) = s.feed(point_req(3, 10, [2.0, 0.0, 0.0], false)).unwrap();
    assert_eq!(
        s.feed(point_req(2, 10, [1.0, 0.0, 0.0], false))
            .unwrap_err(),
        SessionErrorV1::OutOfOrder
    );
    assert_eq!(
        s.feed(point_req(4, 9, [3.0, 0.0, 0.0], false)).unwrap_err(),
        SessionErrorV1::Stale
    );
    // Non-finite point leaves session intact.
    assert_eq!(
        s.feed(point_req(4, 10, [f64::INFINITY, 0.0, 0.0], false))
            .unwrap_err(),
        SessionErrorV1::Malformed
    );
    // Request 4 still works after rejected malformed request 4.
    let (s, r_eff) = s.feed(enter_req(4, 10)).unwrap();
    let eff = r_eff.effect.unwrap();
    // Busy while effect pending (even Cancel).
    assert_eq!(s.feed(cancel_req(5, 10)).unwrap_err(), SessionErrorV1::Busy);
    // Stale revision claim refused without consuming claim.
    assert_eq!(
        s.claim_packet(4, eff.effect_id, 9).unwrap_err(),
        SessionErrorV1::Stale
    );
    let (s, _) = s.claim_packet(4, eff.effect_id, 10).unwrap();
    // Duplicate claim refused.
    assert_eq!(
        s.claim_packet(4, eff.effect_id, 10).unwrap_err(),
        SessionErrorV1::Duplicate
    );
    let (s, _) = s
        .resolve(
            4,
            eff.effect_id,
            EffectOutcomeV1::Cancelled { revision: 10 },
        )
        .unwrap();
    assert_eq!(
        s.feed(enter_req(5, 10)).unwrap_err(),
        SessionErrorV1::Closed
    );
}

#[test]
fn ffi_maybeuninit_capacity_alignment_and_overlap_contracts() {
    let _guard = ABI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let unit = b"Millimeters";
    let cfg = CurveSessionConfigV1 {
        version: ABI_VERSION,
        size: size_of::<CurveSessionConfigV1>() as u32,
        reserved: 0,
        sticky_degree: 2,
        document_revision: 5,
        document_tolerance: 0.01,
        document_id: DOC_A,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
    };

    // 1. Guaranteed misaligned out_session pointer -> MALFORMED.
    let mut aligned_scratch = AlignedScratch([0u8; 64]);
    let mis_session =
        unsafe { aligned_scratch.0.as_mut_ptr().add(1) }.cast::<CurveSessionHandleV1>();
    assert_eq!(align_of::<CurveSessionHandleV1>(), 4);
    let mut reply = MaybeUninit::<CurveReplyV1>::uninit();
    let mut pb = [MaybeUninit::<u8>::uninit(); 256];
    let mut mb = [MaybeUninit::<u8>::uninit(); 256];
    unsafe {
        let p = reply.as_mut_ptr();
        addr_of_mut!((*p).version).write(ABI_VERSION);
        addr_of_mut!((*p).size).write(size_of::<CurveReplyV1>() as u32);
        addr_of_mut!((*p).reserved).write(0);
        addr_of_mut!((*p).prompt).write(pb.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*p).prompt_capacity).write(pb.len());
        addr_of_mut!((*p).message).write(mb.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*p).message_capacity).write(mb.len());
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_create(&cfg, reply.as_mut_ptr(), mis_session) },
        MALFORMED
    );

    // 2. Pairwise overlap: prompt and message point to the same buffer -> MALFORMED.
    let mut handle = MaybeUninit::<CurveSessionHandleV1>::uninit();
    unsafe {
        addr_of_mut!((*reply.as_mut_ptr()).message).write(pb.as_mut_ptr().cast::<u8>());
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_create(&cfg, reply.as_mut_ptr(), handle.as_mut_ptr()) },
        MALFORMED
    );
    unsafe {
        addr_of_mut!((*reply.as_mut_ptr()).message).write(mb.as_mut_ptr().cast::<u8>());
    }

    // 3. CAPACITY on reply prompt leaves no live session, then retry succeeds with OK.
    unsafe {
        addr_of_mut!((*reply.as_mut_ptr()).prompt_capacity).write(4);
    }
    let before_count = nc_curve_v1_session_count();
    assert_eq!(
        unsafe { nc_curve_v1_session_create(&cfg, reply.as_mut_ptr(), handle.as_mut_ptr()) },
        CAPACITY
    );
    assert_eq!(nc_curve_v1_session_count(), before_count);
    let needed = unsafe { std::ptr::addr_of!((*reply.as_ptr()).prompt_len).read() };
    assert!(needed > 4);

    unsafe {
        addr_of_mut!((*reply.as_mut_ptr()).prompt_capacity).write(pb.len());
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_create(&cfg, reply.as_mut_ptr(), handle.as_mut_ptr()) },
        OK
    );
    let session = unsafe { handle.assume_init() };

    // Feed 2 points.
    for (req, pt) in [(1u64, [0.0, 0.0, 0.0]), (2u64, [3.0, 0.0, 0.0])] {
        let inp = CurveInputRecordV1 {
            version: ABI_VERSION,
            size: size_of::<CurveInputRecordV1>() as u32,
            request: req,
            document_revision: 5,
            kind: INPUT_POINT_V1,
            flags: 0,
            point: pt,
            text: ptr::null(),
            text_len: 0,
            cplane_origin: [0.0; 3],
            cplane_xaxis: [1.0, 0.0, 0.0],
            cplane_yaxis: [0.0, 1.0, 0.0],
            cplane_zaxis: [0.0, 0.0, 1.0],
            model_unit: unit.as_ptr(),
            model_unit_len: unit.len(),
        };
        assert_eq!(
            unsafe { nc_curve_v1_session_feed(session, &inp, reply.as_mut_ptr()) },
            OK
        );
    }

    // 4. Snapshot MaybeUninit CAPACITY -> OK.
    let mut snap = MaybeUninit::<CurveSessionSnapshotV1>::uninit();
    let mut snap_pts_short = [MaybeUninit::<[f64; 3]>::uninit(); 1];
    unsafe {
        let s = snap.as_mut_ptr();
        addr_of_mut!((*s).version).write(ABI_VERSION);
        addr_of_mut!((*s).size).write(size_of::<CurveSessionSnapshotV1>() as u32);
        addr_of_mut!((*s).reserved).write(0);
        addr_of_mut!((*s).points).write(snap_pts_short.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*s).points_capacity).write(1);
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_state(session, snap.as_mut_ptr()) },
        CAPACITY
    );
    assert_eq!(
        unsafe { std::ptr::addr_of!((*snap.as_ptr()).point_count).read() },
        2
    );

    let mut snap_pts_ok = [MaybeUninit::<[f64; 3]>::uninit(); 2];
    unsafe {
        let s = snap.as_mut_ptr();
        addr_of_mut!((*s).points).write(snap_pts_ok.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*s).points_capacity).write(2);
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_state(session, snap.as_mut_ptr()) },
        OK
    );
    let snap_val = unsafe { snap.assume_init() };
    assert_eq!(snap_val.point_count, 2);
    assert_eq!(snap_val.requested_degree, 2);
    assert_eq!(unsafe { snap_pts_ok[0].assume_init() }, [0.0, 0.0, 0.0]);
    assert_eq!(unsafe { snap_pts_ok[1].assume_init() }, [3.0, 0.0, 0.0]);

    // 5. Enter emits effect; test serialize overlap & misaligned out_len -> MALFORMED, CAPACITY -> OK.
    let enter_inp = CurveInputRecordV1 {
        version: ABI_VERSION,
        size: size_of::<CurveInputRecordV1>() as u32,
        request: 3,
        document_revision: 5,
        kind: INPUT_ENTER_V1,
        flags: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
    };
    assert_eq!(
        unsafe { nc_curve_v1_session_feed(session, &enter_inp, reply.as_mut_ptr()) },
        OK
    );
    let (eff_transition, eff_degree, eff_id) = {
        let eff_reply = unsafe { reply.assume_init_ref() };
        (
            eff_reply.transition,
            eff_reply.effective_degree,
            eff_reply.effect,
        )
    };
    assert_eq!(eff_transition, TRANSITION_EFFECT_V1);
    assert_eq!(eff_degree, 1);

    // Claim CAPACITY -> OK with MaybeUninit points buffer.
    let mut short_pts = [MaybeUninit::<[f64; 3]>::uninit(); 1];
    let mut claim_short = MaybeUninit::<CurvePacketClaimV1>::uninit();
    unsafe {
        let c = claim_short.as_mut_ptr();
        addr_of_mut!((*c).version).write(ABI_VERSION);
        addr_of_mut!((*c).size).write(size_of::<CurvePacketClaimV1>() as u32);
        addr_of_mut!((*c).reserved).write(0);
        addr_of_mut!((*c).request).write(3);
        addr_of_mut!((*c).effect).write(eff_id);
        addr_of_mut!((*c).document_revision).write(5);
        addr_of_mut!((*c).points).write(short_pts.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*c).points_capacity).write(1);
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_claim_packet(session, claim_short.as_mut_ptr()) },
        CAPACITY
    );
    assert_eq!(
        unsafe { std::ptr::addr_of!((*claim_short.as_ptr()).point_count).read() },
        2
    );

    // Busy while effect pending (using fresh request id 4 so BUSY is tested independently of DUPLICATE),
    // then claim OK, duplicate claim -> DUPLICATE, valid serialize -> CAPACITY then OK, and error checks.
    let busy_inp = CurveInputRecordV1 {
        request: 4,
        ..enter_inp
    };
    assert_eq!(
        unsafe { nc_curve_v1_session_feed(session, &busy_inp, reply.as_mut_ptr()) },
        BUSY
    );
    let mut ok_pts = [MaybeUninit::<[f64; 3]>::uninit(); 2];
    unsafe {
        let c = claim_short.as_mut_ptr();
        addr_of_mut!((*c).points).write(ok_pts.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*c).points_capacity).write(2);
    }
    assert_eq!(
        unsafe { nc_curve_v1_session_claim_packet(session, claim_short.as_mut_ptr()) },
        OK
    );
    assert_eq!(
        unsafe { nc_curve_v1_session_claim_packet(session, claim_short.as_mut_ptr()) },
        DUPLICATE
    );

    #[repr(align(16))]
    struct AlignedSer([MaybeUninit<u8>; 256]);
    let mut ser_buf = AlignedSer([MaybeUninit::<u8>::uninit(); 256]);
    let mut ser_len = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            nc_curve_v1_session_serialize_packet(
                session,
                3,
                eff_id,
                ser_buf.0.as_mut_ptr().cast::<u8>(),
                1,
                ser_len.as_mut_ptr(),
            )
        },
        CAPACITY
    );
    let needed_ser = unsafe { ser_len.assume_init() };
    assert_eq!(needed_ser, PACKET_HEADER_SIZE_V1 + 2 * 24);
    assert_eq!(
        unsafe {
            nc_curve_v1_session_serialize_packet(
                session,
                3,
                eff_id,
                ser_buf.0.as_mut_ptr().cast::<u8>(),
                ser_buf.0.len(),
                ser_len.as_mut_ptr(),
            )
        },
        OK
    );
    let actual_ser_len = unsafe { ser_len.assume_init() };
    assert_eq!(actual_ser_len, needed_ser);
    let ser_bytes: Vec<u8> = ser_buf.0[..actual_ser_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let decoded = CreateControlCurvePacketV1::decode_v1(&ser_bytes).unwrap();
    assert_eq!(decoded.effect_id, eff_id);
    assert_eq!(
        decoded.control_points,
        vec![[0.0, 0.0, 0.0], [3.0, 0.0, 0.0]]
    );

    let mis_usize = unsafe { aligned_scratch.0.as_mut_ptr().add(1) }.cast::<usize>();
    assert_eq!(
        unsafe {
            nc_curve_v1_session_serialize_packet(
                session,
                3,
                eff_id,
                ser_buf.0.as_mut_ptr().cast::<u8>(),
                ser_buf.0.len(),
                mis_usize,
            )
        },
        MALFORMED
    );
    // Guaranteed aligned overlap between out_buf and out_len -> MALFORMED.
    assert_eq!(
        unsafe {
            nc_curve_v1_session_serialize_packet(
                session,
                3,
                eff_id,
                ser_buf.0.as_mut_ptr().cast::<u8>(),
                ser_buf.0.len(),
                ser_buf.0.as_mut_ptr().cast::<usize>(),
            )
        },
        MALFORMED
    );

    // Stale / OutOfOrder / Closed checks via ABI.
    assert_eq!(nc_curve_v1_abi_version(), ABI_VERSION);
    let res_cancel = CurveEffectResultV1 {
        version: ABI_VERSION,
        size: size_of::<CurveEffectResultV1>() as u32,
        request: 3,
        effect: eff_id,
        document_revision: 5,
        outcome: OUTCOME_CANCELLED_V1,
        reserved: 0,
        text: ptr::null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe { nc_curve_v1_session_resolve(session, &res_cancel, reply.as_mut_ptr()) },
        OK
    );
    let closed_inp = CurveInputRecordV1 {
        request: 5,
        ..enter_inp
    };
    assert_eq!(
        unsafe { nc_curve_v1_session_feed(session, &closed_inp, reply.as_mut_ptr()) },
        CLOSED
    );

    // Null/misaligned/version mismatch checks.
    assert_eq!(
        unsafe { nc_curve_v1_session_create(ptr::null(), reply.as_mut_ptr(), handle.as_mut_ptr()) },
        MALFORMED
    );
    let bad_ver_cfg = CurveSessionConfigV1 { version: 99, ..cfg };
    assert_eq!(
        unsafe {
            nc_curve_v1_session_create(&bad_ver_cfg, reply.as_mut_ptr(), handle.as_mut_ptr())
        },
        VERSION_MISMATCH
    );

    assert_eq!(nc_curve_v1_session_destroy(session), OK);
    assert_eq!(nc_curve_v1_session_destroy(session), STALE);

    // Unused OUT_OF_ORDER exercised via ABI feed on a fresh session.
    assert_eq!(
        unsafe { nc_curve_v1_session_create(&cfg, reply.as_mut_ptr(), handle.as_mut_ptr()) },
        OK
    );
    let s2 = unsafe { handle.assume_init() };
    let inp3 = CurveInputRecordV1 {
        request: 3,
        ..enter_inp
    };
    let inp2 = CurveInputRecordV1 {
        request: 2,
        ..enter_inp
    };
    // Request 3 on 0 points closes session, so test on point first.
    let pt_inp3 = CurveInputRecordV1 {
        kind: INPUT_POINT_V1,
        point: [1.0, 0.0, 0.0],
        ..inp3
    };
    assert_eq!(
        unsafe { nc_curve_v1_session_feed(s2, &pt_inp3, reply.as_mut_ptr()) },
        OK
    );
    assert_eq!(
        unsafe { nc_curve_v1_session_feed(s2, &inp2, reply.as_mut_ptr()) },
        OUT_OF_ORDER
    );
    assert_eq!(nc_curve_v1_session_destroy(s2), OK);
}

#[test]
fn consumer_preflight_rollback_undo_redo_and_concurrent_sessions() {
    // Concurrent independent sessions do not share points, degree, or watermarks.
    let (sa, _) = Session::begin(default_config(101, 2)).unwrap();
    let (sb, _) = Session::begin(SessionConfigV1 {
        document_id: DOC_B,
        ..default_config(102, 3)
    })
    .unwrap();
    assert_eq!(sa.snapshot().requested_degree, 2);
    assert_eq!(sb.snapshot().requested_degree, 3);

    let (sa, _) = sa.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (sa, _) = sa.feed(point_req(2, 10, [2.0, 4.0, 0.0], false)).unwrap();
    let (sa, _) = sa.feed(point_req(3, 10, [4.0, 0.0, 0.0], false)).unwrap();
    assert_eq!(sb.snapshot().point_count, 0);

    let (_, ra_eff) = sa.feed(enter_req(4, 10)).unwrap();
    let pkt_open = ra_eff.effect.unwrap();

    let (sb, _) = sb.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (sb, _) = sb.feed(point_req(2, 10, [5.0, 0.0, 0.0], false)).unwrap();
    let (sb, _) = sb.feed(point_req(3, 10, [5.0, 5.0, 0.0], false)).unwrap();
    let (_, rb_eff) = sb.feed(text_req(4, 10, "Close", false)).unwrap();
    let pkt_closed = rb_eff.effect.unwrap();

    // Consumer tests: missing capability refuses by name with zero changes.
    let mut doc = ExactDocumentConsumerV1::new(DOC_A, 10);
    doc.record_observer_edit("unrelated_layer_rename");
    let err_cap = doc
        .apply_packet(
            &CreateControlCurvePacketV1 {
                document_id: DOC_A,
                ..pkt_closed.clone()
            },
            LAYER_MAIN,
            vec![],
            vec![],
            vec![],
            CAPABILITY_EXACT_CONTROL_CURVE_V1, // missing periodic capability
            false,
        )
        .unwrap_err();
    assert!(matches!(err_cap, ConsumerErrorV1::MissingCapability(_)));
    assert_eq!(doc.objects.len(), 0);
    assert_eq!(doc.undo_depth(), 0);

    // Commit open quadratic curve (Curve1).
    let res1 = doc
        .apply_packet(
            &pkt_open,
            LAYER_MAIN,
            vec![GROUP_1],
            vec![("Tag".into(), "A".into())],
            vec![BIND_1],
            CAPABILITY_ALL_V1,
            false,
        )
        .unwrap();
    assert_eq!(res1.new_revision, 11);
    assert_eq!(doc.undo_depth(), 1);
    assert_eq!(doc.objects.len(), 1);
    assert_eq!(doc.sticky_curve_degree, 2);

    // Simulated final-result failure on a second action rolls back ONLY this action's allocations,
    // preserving Curve1 and unrelated observer edits.
    let pkt_second = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        3,
        0.01,
        DOC_A,
        11,
        103,
        1,
        1,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 2.0, 0.0],
            [3.0, 2.0, 0.0],
            [4.0, 0.0, 0.0],
        ],
    )
    .unwrap();
    let err_pub = doc
        .apply_packet(
            &pkt_second,
            LAYER_MAIN,
            vec![],
            vec![],
            vec![],
            CAPABILITY_ALL_V1,
            true,
        )
        .unwrap_err();
    assert!(matches!(err_pub, ConsumerErrorV1::PublicationFailed(_)));
    assert_eq!(doc.revision, 11);
    assert_eq!(doc.objects.len(), 1);
    assert_eq!(doc.sticky_curve_degree, 2);
    assert_eq!(doc.undo_depth(), 1);
    assert_eq!(
        doc.observer_edits,
        vec!["unrelated_layer_rename".to_string()]
    );

    // Revalidate stable ID + revision; stale revision is refused.
    assert!(doc.revalidate_object(res1.object_id, 11).is_ok());
    assert!(matches!(
        doc.revalidate_object(res1.object_id, 10),
        Err(ConsumerErrorV1::StaleOperandRef(_))
    ));

    // Undo advances live revision monotonically and never recycles object IDs or revisits old revisions.
    let saved_obj = doc.objects.first().unwrap().clone();
    assert_eq!(doc.undo().unwrap(), "Curve");
    assert_eq!(doc.revision, 12);
    assert_eq!(doc.objects.len(), 0);
    assert_eq!(doc.sticky_curve_degree, 3);
    assert_eq!(doc.redo_depth(), 1);

    // An old packet claimed against revision 11 fails preflight after Undo.
    assert!(matches!(
        doc.apply_packet(
            &pkt_second,
            LAYER_MAIN,
            vec![],
            vec![],
            vec![],
            CAPABILITY_ALL_V1,
            false,
        ),
        Err(ConsumerErrorV1::StaleRevision {
            expected: 12,
            got: 11
        })
    ));

    // Redo restores the exact same result ID, geometry, and metadata while advancing live revision.
    assert_eq!(doc.redo().unwrap(), "Curve");
    assert_eq!(doc.revision, 13);
    assert_eq!(doc.sticky_curve_degree, 2);
    assert_eq!(doc.objects.first().unwrap(), &saved_obj);

    // Branching after Undo allocates a fresh object ID (never recycles Curve1's ID).
    assert_eq!(doc.undo().unwrap(), "Curve");
    assert_eq!(doc.revision, 14);
    let pkt_branch = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        2,
        0.01,
        DOC_A,
        14,
        104,
        1,
        1,
        vec![[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
    )
    .unwrap();
    let res_branch = doc
        .apply_packet(
            &pkt_branch,
            LAYER_MAIN,
            vec![],
            vec![],
            vec![],
            CAPABILITY_ALL_V1,
            false,
        )
        .unwrap();
    assert_ne!(res_branch.object_id, saved_obj.id);
    assert_eq!(res_branch.display_name, "Curve2");
}

#[test]
fn review_edge_cases_degree_fallback_hidden_close_alt_seam_claim_order_and_limits() {
    // 1. Invalid saved sticky_degree (9) falls back to Degree=3.
    let (s, r0) = Session::begin(default_config(300, 9)).unwrap();
    assert_eq!(r0.requested_degree, 3);
    assert_eq!(r0.prompt, "Start of curve ( Degree=3  Undo ):");

    // 2. Hidden Close cannot be matched by abbreviation ("C" or "C=1") below 3 picks.
    let (s, _) = s.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(2, 10, [2.0, 4.0, 0.0], false)).unwrap();
    let (s, r_c_eq) = s.feed(text_req(3, 10, "C=1", false)).unwrap();
    assert_eq!(r_c_eq.transition, TransitionV1::Prompt);
    assert!(!r_c_eq.message.contains("does not take a value"));
    let (s, r_c_abbr) = s.feed(text_req(4, 10, "C", false)).unwrap();
    assert_eq!(r_c_abbr.transition, TransitionV1::Prompt);
    assert!(!r_c_abbr.message.contains("Close needs"));

    // 3. All-coincident picks + Close refuses cleanly at prompt; valid non-coincident Alt-pick near start
    //    followed by Close preserves all 4 points and emits PeriodicClosed.
    let (sc, _) = Session::begin(default_config(299, 3)).unwrap();
    let (sc, _) = sc.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (sc, _) = sc.feed(point_req(2, 10, [0.0, 0.0, 0.0], true)).unwrap();
    let (sc, _) = sc.feed(point_req(3, 10, [0.0, 0.0, 0.0], true)).unwrap();
    let (_, r_coinc) = sc.feed(text_req(4, 10, "Close", false)).unwrap();
    assert_eq!(r_coinc.transition, TransitionV1::Prompt);
    assert!(r_coinc.message.contains("must not all coincide"));

    let (s, _) = s.feed(point_req(5, 10, [4.0, 0.0, 0.0], false)).unwrap();
    let (s, _) = s.feed(point_req(6, 10, [0.005, 0.004, 0.0], true)).unwrap();
    let (s, r_eff) = s.feed(text_req(7, 10, "Close", false)).unwrap();
    assert_eq!(r_eff.transition, TransitionV1::Effect);
    assert_eq!(r_eff.point_count, 4);

    // 4. snapshot().close_exposed and current_prompt() are hidden while pending effect.
    assert!(!s.close_exposed());
    assert!(!s.snapshot().close_exposed);
    assert!(s.current_prompt().is_empty());

    // 5. Applied before claim is rejected (OutOfOrder) without closing session; succeeds after claim.
    let eff = r_eff.effect.unwrap();
    assert_eq!(
        s.resolve(
            7,
            eff.effect_id,
            EffectOutcomeV1::Applied {
                revision: 11,
                display_name: "Curve1".into()
            }
        )
        .unwrap_err(),
        SessionErrorV1::OutOfOrder
    );
    let (s, _) = s.claim_packet(7, eff.effect_id, 10).unwrap();
    let (s_done, r_done) = s
        .resolve(
            7,
            eff.effect_id,
            EffectOutcomeV1::Applied {
                revision: 11,
                display_name: "Curve1".into(),
            },
        )
        .unwrap();
    assert_eq!(r_done.transition, TransitionV1::Done);
    assert!(!s_done.close_exposed());

    // 6. Stale-document Failed outcome with newer live revision (>= base) completes cleanly.
    let (sf, _) = Session::begin(default_config(301, 3)).unwrap();
    let (sf, _) = sf.feed(point_req(1, 10, [0.0, 0.0, 0.0], false)).unwrap();
    let (sf, _) = sf.feed(point_req(2, 10, [4.0, 0.0, 0.0], false)).unwrap();
    let (sf, rf_eff) = sf.feed(enter_req(3, 10)).unwrap();
    let eff_f = rf_eff.effect.unwrap();
    let (_, rf_done) = sf
        .resolve(
            3,
            eff_f.effect_id,
            EffectOutcomeV1::Failed {
                revision: 12,
                reason: "document advanced concurrently".into(),
            },
        )
        .unwrap();
    assert_eq!(rf_done.transition, TransitionV1::Failed);

    // 7. ExactNurbsCurveV1::evaluate rejects reversed/non-finite domains without panicking.
    let (mut bad_dom_curve, _) = build_exact_control_curve(&eff).unwrap();
    bad_dom_curve.domain = (5.0, 1.0);
    assert_eq!(bad_dom_curve.evaluate(2.0), None);
    bad_dom_curve.domain = (f64::NAN, 1.0);
    assert_eq!(bad_dom_curve.evaluate(0.5), None);

    // 8. Consumer revision exhaustion check: u64::MAX - 1 -> u64::MAX succeeds, u64::MAX refuses.
    let mut max_doc = ExactDocumentConsumerV1::new(DOC_A, u64::MAX - 1);
    let pkt_last = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        2,
        0.01,
        DOC_A,
        u64::MAX - 1,
        401,
        1,
        1,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
    )
    .unwrap();
    assert_eq!(
        max_doc
            .apply_packet(
                &pkt_last,
                LAYER_MAIN,
                vec![],
                vec![],
                vec![],
                CAPABILITY_ALL_V1,
                false,
            )
            .unwrap()
            .new_revision,
        u64::MAX
    );
    let pkt_overflow = CreateControlCurvePacketV1::build(
        CurveConstructionV1::Open,
        2,
        0.01,
        DOC_A,
        u64::MAX,
        402,
        1,
        1,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
    )
    .unwrap();
    assert!(matches!(
        max_doc.apply_packet(
            &pkt_overflow,
            LAYER_MAIN,
            vec![],
            vec![],
            vec![],
            CAPABILITY_ALL_V1,
            false,
        ),
        Err(ConsumerErrorV1::InvalidPacket(_))
    ));
}

#[test]
fn non_world_cplane_typed_coordinates_resolve_to_world() {
    // Front-like CPlane: origin (10, 20, 30), x=(1,0,0), y=(0,0,1), z=(0,-1,0).
    let front = CPlane {
        origin: [10.0, 20.0, 30.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [0.0, -1.0, 0.0],
    };
    let (s, _) = Session::begin(SessionConfigV1 {
        cplane: front,
        ..default_config(200, 3)
    })
    .unwrap();
    let req = |id, text: &str| InputRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        request_id: id,
        document_revision: 10,
        kind: InputKindV1::Text {
            text: text.into(),
            suspend_autoclose: false,
        },
        cplane: front,
        model_unit: "Millimeters".into(),
    };
    let (s, _) = s.feed(req(1, "Degree=2")).unwrap();
    let (s, _) = s.feed(req(2, "0,0")).unwrap();
    let (s, _) = s.feed(req(3, "2,4")).unwrap();
    let (s, _) = s.feed(req(4, "4,0")).unwrap();
    let (_, r_eff) = s.feed(req(5, "")).unwrap();
    let pkt = r_eff.effect.unwrap();
    assert_eq!(
        pkt.control_points,
        vec![[10.0, 20.0, 30.0], [12.0, 20.0, 34.0], [14.0, 20.0, 30.0]]
    );
    let (curve, _) = build_exact_control_curve(&pkt).unwrap();
    approx_pt(
        curve.evaluate(0.5).unwrap(),
        [12.0, 20.0, 32.0],
        1e-12,
        "cplane quadratic midpoint",
    );

    // Parallel or non-orthonormal CPlane axes are rejected in Session::begin and feed.
    let parallel = CPlane {
        origin: [0.0; 3],
        x: [1.0, 0.0, 0.0],
        y: [1.0, 0.0, 0.0],
        z: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        Session::begin(SessionConfigV1 {
            cplane: parallel,
            ..default_config(201, 3)
        })
        .unwrap_err(),
        SessionErrorV1::Malformed
    );
    let (s_cp, _) = Session::begin(default_config(202, 3)).unwrap();
    assert_eq!(
        s_cp.feed(InputRequestV1 {
            cplane: parallel,
            ..text_req(1, 10, "1,0,0", false)
        })
        .unwrap_err(),
        SessionErrorV1::Malformed
    );
}
