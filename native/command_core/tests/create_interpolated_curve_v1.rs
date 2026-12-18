//! Integration tests for `create_interpolated_curve_v1` (#691).
//!
//! Exercises the real C ABI producer (`nc_interpcrv_*`), packet serialization/deserialization,
//! independent exact NURBS evaluation against `narwhal_pure_core::interpolate`, prompt/option
//! state transitions (`Close`, `Undo`, `autoclose`, `Alt`), strict `MaybeUninit` FFI soundness,
//! bounds/refusals, and consumer preflight + rollback atomicity.

use narwhal_command_core::create_interpolated_curve_v1::*;
use narwhal_command_core::{
    BUSY, CAPACITY, CLOSED, DUPLICATE, INPUT_CANCEL, INPUT_ENTER, INPUT_POINT, INPUT_TEXT, LIMIT,
    MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED, OUT_OF_ORDER, STALE,
    UNSUPPORTED, VERSION_MISMATCH,
};
use narwhal_pure_core::interpolate::{
    narwhal_pure_core_interpolate, narwhal_pure_core_interpolate_periodic,
};
use std::collections::BTreeMap;
use std::mem::{size_of, MaybeUninit};
use std::ptr;

// ---------------------------------------------------------------------------
// Independent exact NURBS evaluator & point-on-curve witness
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct ExactNurbsCurve {
    degree: usize,
    periodic: bool,
    controls: Vec<[f64; 3]>,
    knots: Vec<f64>,
    domain: (f64, f64),
    recipe_tag: &'static str,
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Independent De Boor B-spline evaluator (no shared code with `narwhal_pure_core` or `command_core`).
fn eval_bspline(curve: &ExactNurbsCurve, u: f64) -> [f64; 3] {
    let p = curve.degree;
    let n_ctrl = curve.controls.len();
    let k = &curve.knots;
    let t_min = k[p];
    let t_max = k[n_ctrl];
    let u = u.clamp(t_min, t_max);

    let span = if (u - t_max).abs() <= 1e-15 || u >= t_max {
        let mut s = n_ctrl - 1;
        while s > p && (k[s] - k[s + 1]).abs() <= 1e-15 {
            s -= 1;
        }
        s
    } else {
        let mut lo = p;
        let mut hi = n_ctrl;
        let mut mid = (lo + hi) / 2;
        while u < k[mid] || u >= k[mid + 1] {
            if u < k[mid] {
                hi = mid;
            } else {
                lo = mid;
            }
            mid = (lo + hi) / 2;
        }
        mid
    };

    let mut d: Vec<[f64; 3]> = (0..=p).map(|j| curve.controls[span - p + j]).collect();
    for r in 1..=p {
        for j in (r..=p).rev() {
            let left = k[span - p + j];
            let right = k[span + 1 + j - r];
            let denom = right - left;
            let alpha = if denom.abs() > 0.0 {
                (u - left) / denom
            } else {
                0.0
            };
            let prev = d[j - 1];
            let curr = d[j];
            d[j] = [
                (1.0 - alpha) * prev[0] + alpha * curr[0],
                (1.0 - alpha) * prev[1] + alpha * curr[1],
                (1.0 - alpha) * prev[2] + alpha * curr[2],
            ];
        }
    }
    d[p]
}

/// Independent dense + golden-section nearest-point witness across the curve domain.
fn min_distance_to_curve(curve: &ExactNurbsCurve, target: [f64; 3]) -> (f64, f64) {
    let (t0, t1) = curve.domain;
    let samples = 400usize;
    let mut best_idx = 0usize;
    let mut best_u = t0;
    let mut best_d = f64::INFINITY;
    for i in 0..=samples {
        let u = t0 + (t1 - t0) * (i as f64 / samples as f64);
        let d = dist3(eval_bspline(curve, u), target);
        if d < best_d {
            best_d = d;
            best_u = u;
            best_idx = i;
        }
    }
    let mut a = if best_idx == 0 {
        t0
    } else {
        t0 + (t1 - t0) * ((best_idx - 1) as f64 / samples as f64)
    };
    let mut b = if best_idx == samples {
        t1
    } else {
        t0 + (t1 - t0) * ((best_idx + 1) as f64 / samples as f64)
    };
    let phi = (5.0_f64.sqrt() - 1.0) * 0.5;
    let mut c = b - phi * (b - a);
    let mut d = a + phi * (b - a);
    let mut fc = dist3(eval_bspline(curve, c), target);
    let mut fd = dist3(eval_bspline(curve, d), target);
    for _ in 0..80 {
        if fc < fd {
            b = d;
            d = c;
            fd = fc;
            c = b - phi * (b - a);
            fc = dist3(eval_bspline(curve, c), target);
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + phi * (b - a);
            fd = dist3(eval_bspline(curve, d), target);
        }
    }
    let u_mid = 0.5 * (a + b);
    let d_mid = dist3(eval_bspline(curve, u_mid), target);
    if d_mid < best_d {
        (d_mid, u_mid)
    } else {
        (best_d, best_u)
    }
}

/// Exact curve builder driven ONLY by the decoded `CreateInterpolatedCurvePacketV1`.
/// Uses the qualified `narwhal_pure_core::interpolate` implementation for interpolation ops,
/// and clamped cubic control-point curve construction for `ControlPointCurve`.
fn build_exact_curve_from_packet(
    packet: &CreateInterpolatedCurvePacketV1,
) -> Result<ExactNurbsCurve, String> {
    let n = packet.points.len();
    let flat_pts: Vec<f64> = packet.points.iter().flat_map(|p| *p).collect();
    match packet.op {
        CurveBuildOpV1::InterpolateOpen => {
            let deg = packet.degree as i64;
            let mut ctrl_buf = vec![0.0_f64; n * 3];
            let mut knot_buf = vec![0.0_f64; n + (deg as usize) + 1];
            let mut out_deg = 0u64;
            let mut out_vals = 0u64;
            let mut out_knots = 0u64;
            let rc = unsafe {
                narwhal_pure_core_interpolate(
                    flat_pts.as_ptr(),
                    n,
                    deg,
                    1, // Chord parameterization (DEFAULT_KNOT_STYLE)
                    ctrl_buf.as_mut_ptr(),
                    ctrl_buf.len(),
                    knot_buf.as_mut_ptr(),
                    knot_buf.len(),
                    &mut out_deg,
                    &mut out_vals,
                    &mut out_knots,
                )
            };
            if rc != 0 {
                return Err(format!("narwhal_pure_core_interpolate failed with {rc}"));
            }
            let controls: Vec<[f64; 3]> = ctrl_buf[..(out_vals as usize) * 3]
                .chunks_exact(3)
                .map(|c| [c[0], c[1], c[2]])
                .collect();
            let knots = knot_buf[..out_knots as usize].to_vec();
            let p = out_deg as usize;
            let domain = (knots[p], knots[controls.len()]);
            Ok(ExactNurbsCurve {
                degree: p,
                periodic: false,
                controls,
                knots,
                domain,
                recipe_tag: "interpolated_open_cubic",
            })
        }
        CurveBuildOpV1::InterpolatePeriodic => {
            let mut ctrl_buf = vec![0.0_f64; (n + 3) * 3];
            let mut knot_buf = vec![0.0_f64; n + 7];
            let mut out_ctrl_count = 0u64;
            let mut out_knot_count = 0u64;
            let rc = unsafe {
                narwhal_pure_core_interpolate_periodic(
                    flat_pts.as_ptr(),
                    n,
                    1, // Chord parameterization
                    ctrl_buf.as_mut_ptr(),
                    ctrl_buf.len(),
                    knot_buf.as_mut_ptr(),
                    knot_buf.len(),
                    &mut out_ctrl_count,
                    &mut out_knot_count,
                )
            };
            if rc != 0 {
                return Err(format!(
                    "narwhal_pure_core_interpolate_periodic failed with {rc}"
                ));
            }
            let controls: Vec<[f64; 3]> = ctrl_buf[..out_ctrl_count as usize * 3]
                .chunks_exact(3)
                .map(|c| [c[0], c[1], c[2]])
                .collect();
            let knots = knot_buf[..out_knot_count as usize].to_vec();
            let p = 3usize;
            let domain = (knots[p], knots[controls.len()]);
            Ok(ExactNurbsCurve {
                degree: p,
                periodic: true,
                controls,
                knots,
                domain,
                recipe_tag: "interpolated_periodic_cubic",
            })
        }
        CurveBuildOpV1::ControlPointCurve => {
            // Clamped cubic B-spline using packet points directly as control points.
            let p = (packet.degree as usize).min(n - 1);
            let mut knots = vec![0.0; p + 1];
            let interior = n - p - 1;
            for j in 1..=interior {
                knots.push(j as f64 / (interior + 1) as f64);
            }
            knots.extend(std::iter::repeat_n(1.0, p + 1));
            let domain = (knots[p], knots[n]);
            Ok(ExactNurbsCurve {
                degree: p,
                periodic: false,
                controls: packet.points.clone(),
                knots,
                domain,
                recipe_tag: "control_point_cubic",
            })
        }
    }
}

// ---------------------------------------------------------------------------
// C ABI test helpers
// ---------------------------------------------------------------------------

fn default_config(revision: u64, tolerance: f64) -> NcInterpCrvConfig {
    NcInterpCrvConfig {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvConfig>() as u32,
        reserved: 0,
        flags: 0,
        document_revision: revision,
        tolerance,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
        model_unit: ptr::null(),
        model_unit_len: 0,
    }
}

fn point_input(
    request: u64,
    revision: u64,
    pt: [f64; 3],
    suspend_autoclose: bool,
) -> NcInterpCrvInput {
    NcInterpCrvInput {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvInput>() as u32,
        request,
        document_revision: revision,
        kind: INPUT_POINT,
        flags: if suspend_autoclose {
            INPUT_FLAG_SUSPEND_AUTOCLOSE_V1
        } else {
            0
        },
        reserved: 0,
        pad: 0,
        point: pt,
        text: ptr::null(),
        text_len: 0,
    }
}

fn enter_input(request: u64, revision: u64) -> NcInterpCrvInput {
    NcInterpCrvInput {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvInput>() as u32,
        request,
        document_revision: revision,
        kind: INPUT_ENTER,
        flags: 0,
        reserved: 0,
        pad: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
    }
}

fn cancel_input(request: u64, revision: u64) -> NcInterpCrvInput {
    NcInterpCrvInput {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvInput>() as u32,
        request,
        document_revision: revision,
        kind: INPUT_CANCEL,
        flags: 0,
        reserved: 0,
        pad: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
    }
}

fn text_input(
    request: u64,
    revision: u64,
    bytes: &[u8],
    suspend_autoclose: bool,
) -> NcInterpCrvInput {
    NcInterpCrvInput {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvInput>() as u32,
        request,
        document_revision: revision,
        kind: INPUT_TEXT,
        flags: if suspend_autoclose {
            INPUT_FLAG_SUSPEND_AUTOCLOSE_V1
        } else {
            0
        },
        reserved: 0,
        pad: 0,
        point: [0.0; 3],
        text: if bytes.is_empty() {
            ptr::null()
        } else {
            bytes.as_ptr()
        },
        text_len: bytes.len(),
    }
}

struct AbiDriver {
    session: NcInterpCrvSession,
    revision: u64,
    next_request: u64,
}

impl AbiDriver {
    fn new(revision: u64, tolerance: f64) -> (Self, String) {
        let cfg = default_config(revision, tolerance);
        let mut sess = MaybeUninit::<NcInterpCrvSession>::uninit();
        let mut reply = MaybeUninit::<NcInterpCrvReply>::uninit();
        let mut prompt = [MaybeUninit::<u8>::uninit(); 256];
        let mut msg = [MaybeUninit::<u8>::uninit(); 256];
        let rc = unsafe {
            nc_interpcrv_session_create(
                &cfg,
                sess.as_mut_ptr(),
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        };
        assert_eq!(rc, OK);
        let sess = unsafe { sess.assume_init() };
        let reply = unsafe { reply.assume_init() };
        let prompt_str = unsafe {
            let slice = std::slice::from_raw_parts(prompt.as_ptr().cast::<u8>(), reply.prompt_len);
            std::str::from_utf8(slice).unwrap().to_owned()
        };
        (
            Self {
                session: sess,
                revision,
                next_request: 1,
            },
            prompt_str,
        )
    }

    fn feed(&mut self, mut input: NcInterpCrvInput) -> (NcInterpCrvReply, String, String) {
        input.request = self.next_request;
        let mut reply = MaybeUninit::<NcInterpCrvReply>::uninit();
        let mut prompt = [MaybeUninit::<u8>::uninit(); 256];
        let mut msg = [MaybeUninit::<u8>::uninit(); 256];
        let rc = unsafe {
            nc_interpcrv_session_feed(
                self.session,
                &input,
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        };
        assert_eq!(rc, OK);
        self.next_request += 1;
        let reply = unsafe { reply.assume_init() };
        let prompt_str = unsafe {
            let slice = std::slice::from_raw_parts(prompt.as_ptr().cast::<u8>(), reply.prompt_len);
            std::str::from_utf8(slice).unwrap().to_owned()
        };
        let msg_str = unsafe {
            let slice = std::slice::from_raw_parts(msg.as_ptr().cast::<u8>(), reply.message_len);
            std::str::from_utf8(slice).unwrap().to_owned()
        };
        (reply, prompt_str, msg_str)
    }

    fn claim_and_serialize(
        &self,
        reply: &NcInterpCrvReply,
    ) -> (NcInterpCrvClaim, CreateInterpolatedCurvePacketV1) {
        assert_eq!(reply.transition, TransitionV1::Effect as u32);
        let claim_req = NcInterpCrvClaimRequest {
            version: SCHEMA_VERSION_V1,
            size: size_of::<NcInterpCrvClaimRequest>() as u32,
            reserved: 0,
            pad: 0,
            request: reply.request,
            effect: reply.effect,
            document_revision: self.revision,
        };
        let mut claim = MaybeUninit::<NcInterpCrvClaim>::uninit();
        let rc =
            unsafe { nc_interpcrv_session_claim(self.session, &claim_req, claim.as_mut_ptr()) };
        assert_eq!(rc, OK);
        let claim = unsafe { claim.assume_init() };

        // Two-pass serialization with MaybeUninit metadata and retry check.
        let query = NcInterpCrvPacketQuery {
            version: SCHEMA_VERSION_V1,
            size: size_of::<NcInterpCrvPacketQuery>() as u32,
            reserved: 0,
            pad: 0,
            request: reply.request,
            effect: reply.effect,
        };
        let mut meta = MaybeUninit::<NcInterpCrvPacketMeta>::uninit();
        let rc_cap = unsafe {
            nc_interpcrv_packet_serialize(
                self.session,
                &query,
                ptr::null_mut(),
                0,
                meta.as_mut_ptr(),
            )
        };
        assert_eq!(rc_cap, CAPACITY);
        let meta = unsafe { meta.assume_init() };
        assert!(meta.required_bytes >= PACKET_HEADER_BYTES_V1);

        let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); meta.required_bytes];
        let mut meta2 = MaybeUninit::<NcInterpCrvPacketMeta>::uninit();
        let rc_ok = unsafe {
            nc_interpcrv_packet_serialize(
                self.session,
                &query,
                buf.as_mut_ptr().cast(),
                buf.len(),
                meta2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let meta2 = unsafe { meta2.assume_init() };
        assert_eq!(meta2, meta);

        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
        let packet = CreateInterpolatedCurvePacketV1::decode_bytes(bytes)
            .expect("serialized packet decodes cleanly");
        (claim, packet)
    }

    fn resolve_applied(
        &mut self,
        reply: &NcInterpCrvReply,
        name: &str,
    ) -> (NcInterpCrvReply, String) {
        self.revision += 1;
        let res = NcInterpCrvEffectResult {
            version: SCHEMA_VERSION_V1,
            size: size_of::<NcInterpCrvEffectResult>() as u32,
            request: reply.request,
            effect: reply.effect,
            document_revision: self.revision,
            outcome: OUTCOME_APPLIED,
            reserved: 0,
            text: name.as_ptr(),
            text_len: name.len(),
        };
        let mut out_reply = MaybeUninit::<NcInterpCrvReply>::uninit();
        let mut prompt = [MaybeUninit::<u8>::uninit(); 128];
        let mut msg = [MaybeUninit::<u8>::uninit(); 256];
        let rc = unsafe {
            nc_interpcrv_session_resolve(
                self.session,
                &res,
                out_reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        };
        assert_eq!(rc, OK);
        let out_reply = unsafe { out_reply.assume_init() };
        let msg_str = unsafe {
            let slice =
                std::slice::from_raw_parts(msg.as_ptr().cast::<u8>(), out_reply.message_len);
            std::str::from_utf8(slice).unwrap().to_owned()
        };
        (out_reply, msg_str)
    }
}

impl Drop for AbiDriver {
    fn drop(&mut self) {
        let _ = nc_interpcrv_session_destroy(self.session);
    }
}

// ---------------------------------------------------------------------------
// 1. Literal witnesses (#691)
// ---------------------------------------------------------------------------

#[test]
fn literal_witness_open_four_points_lie_on_curve_within_1e_9() {
    let (mut drv, initial_prompt) = AbiDriver::new(10, DEFAULT_TOLERANCE_V1);
    assert_eq!(initial_prompt, "Start of curve ( Undo ):");

    let picks = [
        [0.0, 0.0, 0.0],
        [1.0, 2.0, 0.0],
        [3.0, -1.0, 0.0],
        [4.0, 0.0, 0.0],
    ];
    let expected_prompts = [
        "Next point ( Undo ):",
        "Next point. Press Enter when done ( Undo ):",
        "Next point. Press Enter when done ( Close  Undo ):",
        "Next point. Press Enter when done ( Close  Undo ):",
    ];

    for (idx, &pt) in picks.iter().enumerate() {
        let (reply, prompt, msg) = drv.feed(point_input(0, 10, pt, false));
        assert_eq!(reply.transition, TransitionV1::Prompt as u32);
        assert_eq!(msg, "");
        assert_eq!(prompt, expected_prompts[idx]);
    }

    let (eff_reply, _, _) = drv.feed(enter_input(0, 10));
    let (claim, packet) = drv.claim_and_serialize(&eff_reply);
    assert_eq!(claim.degree, 3);
    assert_eq!(claim.point_count, 4);
    assert_eq!(claim.first_point, picks[0]);
    assert_eq!(claim.last_point, picks[3]);
    assert_eq!(packet.schema_version, 1);
    assert_eq!(packet.family_id, PACKET_FAMILY_ID_V1);
    assert_eq!(packet.degree, 3);
    assert!(!packet.is_periodic());
    assert!(!packet.is_autoclosed());
    assert_eq!(packet.tolerance, DEFAULT_TOLERANCE_V1);
    assert_eq!(packet.points, picks);

    // Build exact NURBS curve via qualified interpolation implementation and evaluate independently.
    let curve = build_exact_curve_from_packet(&packet).expect("exact curve build");
    let start_pt = eval_bspline(&curve, curve.domain.0);
    let end_pt = eval_bspline(&curve, curve.domain.1);
    assert!(
        dist3(start_pt, picks[0]) <= 1e-12,
        "start endpoint mismatch: {start_pt:?}"
    );
    assert!(
        dist3(end_pt, picks[3]) <= 1e-12,
        "end endpoint mismatch: {end_pt:?}"
    );
    let mut misses = Vec::new();
    for (i, &pick) in picks.iter().enumerate() {
        let (min_d, u_hit) = min_distance_to_curve(&curve, pick);
        if min_d > 1e-9 {
            misses.push(format!(
                "pick {i} {pick:?} missed curve by {min_d:.6} at u={u_hit:.6} (op={:?})",
                packet.op
            ));
        }
    }
    assert!(
        misses.is_empty(),
        "interior/picked points must lie on curve within 1e-9: {misses:?}"
    );

    let (done_reply, done_msg) = drv.resolve_applied(&eff_reply, "InterpCrv1");
    assert_eq!(done_reply.transition, TransitionV1::Done as u32);
    assert_eq!(done_reply.document_revision, 11);
    assert_eq!(done_msg, "Created InterpCrv1");
}

#[test]
fn three_unique_picks_close_produces_periodic_curve_and_undo_from_three_to_two_hides_close() {
    let (mut drv, p0) = AbiDriver::new(5, DEFAULT_TOLERANCE_V1);
    assert_eq!(p0, "Start of curve ( Undo ):");

    let p_a = [0.0, 0.0, 0.0];
    let p_b = [4.0, 0.0, 0.0];
    let p_c = [2.0, 3.0, 0.0];

    let (_, pr1, _) = drv.feed(point_input(0, 5, p_a, false));
    assert_eq!(pr1, "Next point ( Undo ):");
    let (_, pr2, _) = drv.feed(point_input(0, 5, p_b, false));
    assert_eq!(pr2, "Next point. Press Enter when done ( Undo ):");
    assert!(!pr2.contains("Close"));

    // Third point reveals Close.
    let (_, pr3, _) = drv.feed(point_input(0, 5, p_c, false));
    assert_eq!(pr3, "Next point. Press Enter when done ( Close  Undo ):");
    assert!(pr3.contains("Close"));

    // Undo from 3 -> 2 hides Close without touching document revision.
    let (undo_reply, pr_after_undo, undo_msg) = drv.feed(text_input(0, 5, b"Undo", false));
    assert_eq!(undo_reply.transition, TransitionV1::Prompt as u32);
    assert_eq!(undo_reply.document_revision, 5);
    assert_eq!(undo_msg, "InterpCrv: removed the last point (2 left)");
    assert_eq!(pr_after_undo, "Next point. Press Enter when done ( Undo ):");
    assert!(!pr_after_undo.contains("Close"));

    // Explicit Close at 2 points refuses without ending session.
    let (close_refusal, pr_still_two, close_msg) = drv.feed(text_input(0, 5, b"Close", false));
    assert_eq!(close_refusal.transition, TransitionV1::Prompt as u32);
    assert_eq!(close_msg, "InterpCrv: Close needs at least three points");
    assert_eq!(pr_still_two, "Next point. Press Enter when done ( Undo ):");

    // Re-pick third point and trigger explicit Close -> closed periodic curve.
    let (_, pr3_again, _) = drv.feed(point_input(0, 5, p_c, false));
    assert_eq!(
        pr3_again,
        "Next point. Press Enter when done ( Close  Undo ):"
    );
    let (eff_reply, _, _) = drv.feed(text_input(0, 5, b"Close", false));
    let (_claim, packet) = drv.claim_and_serialize(&eff_reply);
    assert_eq!(packet.op, CurveBuildOpV1::InterpolatePeriodic);
    assert!(packet.is_periodic());
    assert!(!packet.is_autoclosed());
    assert_eq!(packet.points, vec![p_a, p_b, p_c]);

    let curve = build_exact_curve_from_packet(&packet).expect("periodic curve build");
    assert!(curve.periodic);
    // Periodic wrap invariance: seam endpoints coincide and first 3 controls wrap last 3.
    let s0 = eval_bspline(&curve, curve.domain.0);
    let s1 = eval_bspline(&curve, curve.domain.1);
    assert!(
        dist3(s0, s1) <= 1e-12,
        "periodic seam gap: {s0:?} vs {s1:?}"
    );
    assert_eq!(
        curve.controls[..3],
        curve.controls[curve.controls.len() - 3..]
    );
    for (i, &pick) in [p_a, p_b, p_c].iter().enumerate() {
        let (min_d, _) = min_distance_to_curve(&curve, pick);
        assert!(min_d <= 1e-9, "periodic pick {i} missed by {min_d:.3e}");
    }
}

#[test]
fn autoclose_and_alt_suspension_semantics() {
    let tol = 0.05;
    let p_a = [0.0, 0.0, 0.0];
    let p_b = [3.0, 0.0, 0.0];
    let p_c = [1.5, 2.5, 0.0];
    let near_a = [0.02, -0.01, 0.0]; // dist = sqrt(0.0005) ~= 0.02236 <= 0.05

    // Case A: Alt suspends autoclose at 4th pick, NOT explicit Close.
    let (mut drv, _) = AbiDriver::new(1, tol);
    drv.feed(point_input(0, 1, p_a, false));
    drv.feed(point_input(0, 1, p_b, false));
    drv.feed(point_input(0, 1, p_c, false));
    // With Alt held (suspend_autoclose=true), picking near_a does NOT autoclose.
    let (r_alt, pr_alt, _) = drv.feed(point_input(0, 1, near_a, true));
    assert_eq!(r_alt.transition, TransitionV1::Prompt as u32);
    assert_eq!(pr_alt, "Next point. Press Enter when done ( Close  Undo ):");
    // Explicit Close STILL closes even if suspend_autoclose flag is set on the feed!
    let (eff_close, _, _) = drv.feed(text_input(0, 1, b"Close", true));
    let (_, pkt_close) = drv.claim_and_serialize(&eff_close);
    assert_eq!(pkt_close.op, CurveBuildOpV1::InterpolatePeriodic);
    assert!(pkt_close.is_periodic());
    assert!(!pkt_close.is_autoclosed());
    assert_eq!(pkt_close.points, vec![p_a, p_b, p_c, near_a]);

    // Case B: Without Alt, picking near_a at 4th pick triggers autoclose with unique 3 picks.
    let (mut drv2, _) = AbiDriver::new(2, tol);
    drv2.feed(point_input(0, 2, p_a, false));
    drv2.feed(point_input(0, 2, p_b, false));
    drv2.feed(point_input(0, 2, p_c, false));
    let (eff_auto, _, _) = drv2.feed(point_input(0, 2, near_a, false));
    let (_, pkt_auto) = drv2.claim_and_serialize(&eff_auto);
    assert_eq!(pkt_auto.op, CurveBuildOpV1::InterpolatePeriodic);
    assert!(pkt_auto.is_periodic());
    assert!(pkt_auto.is_autoclosed());
    assert_eq!(pkt_auto.points, vec![p_a, p_b, p_c]);

    // Case C: Picking A twice with Alt held then explicit Close fully normalizes repeated trailing A.
    let (mut drv3, _) = AbiDriver::new(3, tol);
    drv3.feed(point_input(0, 3, p_a, false));
    drv3.feed(point_input(0, 3, p_b, false));
    drv3.feed(point_input(0, 3, p_c, false));
    drv3.feed(point_input(0, 3, p_a, true));
    drv3.feed(point_input(0, 3, p_a, true));
    let (eff_norm, _, _) = drv3.feed(text_input(0, 3, b"Close", false));
    let (_, pkt_norm) = drv3.claim_and_serialize(&eff_norm);
    assert_eq!(pkt_norm.op, CurveBuildOpV1::InterpolatePeriodic);
    assert_eq!(pkt_norm.points, vec![p_a, p_b, p_c]);
    assert!(build_exact_curve_from_packet(&pkt_norm).is_ok());
}

// ---------------------------------------------------------------------------
// 2. Session refusals, Undo edge cases, Cancel, and bounds
// ---------------------------------------------------------------------------

#[test]
fn undo_at_zero_enter_under_two_cancel_and_text_coordinates() {
    let (mut drv, _) = AbiDriver::new(3, DEFAULT_TOLERANCE_V1);
    let (r_u0, _, msg_u0) = drv.feed(text_input(0, 3, b"Undo", false));
    assert_eq!(r_u0.transition, TransitionV1::Prompt as u32);
    assert_eq!(msg_u0, "InterpCrv: there is no point to undo");

    // Invalid coordinate re-prompts without cancelling.
    let (r_bad, _, msg_bad) = drv.feed(text_input(0, 3, b"not_a_point", false));
    assert_eq!(r_bad.transition, TransitionV1::Prompt as u32);
    assert!(!msg_bad.is_empty());

    // Text coordinate input works cleanly.
    let (r_pt1, pr1, _) = drv.feed(text_input(0, 3, b"1,2,3", false));
    assert_eq!(r_pt1.transition, TransitionV1::Prompt as u32);
    assert_eq!(pr1, "Next point ( Undo ):");

    // Enter with only 1 point finishes with "Need at least 2 points" and no effect.
    let (r_done, _, msg_done) = drv.feed(enter_input(0, 3));
    assert_eq!(r_done.transition, TransitionV1::Done as u32);
    assert_eq!(r_done.effect, 0);
    assert_eq!(msg_done, "Need at least 2 points");

    // Cancel on a fresh session finishes with Cancelled and no effect.
    let (mut drv2, _) = AbiDriver::new(4, DEFAULT_TOLERANCE_V1);
    drv2.feed(point_input(0, 4, [0.0, 0.0, 0.0], false));
    let (r_can, _, msg_can) = drv2.feed(cancel_input(0, 4));
    assert_eq!(r_can.transition, TransitionV1::Cancelled as u32);
    assert_eq!(r_can.effect, 0);
    assert_eq!(msg_can, "InterpCrv cancelled");
}

#[test]
fn packet_schema_bounds_validation_and_corrupted_bytes_rejected() {
    let valid_pts = vec![[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]];
    let pkt = CreateInterpolatedCurvePacketV1::new(
        CurveBuildOpV1::InterpolateOpen,
        false,
        false,
        1e-3,
        7,
        3,
        1,
        valid_pts,
    )
    .expect("valid open packet");
    let raw = pkt.encode_bytes().expect("encode");
    assert_eq!(raw.len(), PACKET_HEADER_BYTES_V1 + 2 * 24);
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&raw).unwrap(),
        pkt
    );

    // Wrong version -> VERSION_MISMATCH.
    let mut bad_ver = raw.clone();
    bad_ver[0..4].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_ver),
        Err(VERSION_MISMATCH)
    );

    // Wrong total_size -> MALFORMED.
    let mut bad_size = raw.clone();
    bad_size[8..12].copy_from_slice(&(raw.len() as u32 + 4).to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_size),
        Err(MALFORMED)
    );

    // Nonzero reserved bits -> MALFORMED.
    let mut bad_res = raw.clone();
    bad_res[24..28].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_res),
        Err(MALFORMED)
    );

    // Non-finite point -> MALFORMED.
    let mut bad_nan = raw.clone();
    bad_nan[PACKET_HEADER_BYTES_V1..PACKET_HEADER_BYTES_V1 + 8]
        .copy_from_slice(&f64::NAN.to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_nan),
        Err(MALFORMED)
    );

    // Exceeding MAX_POINTS_V1 -> LIMIT.
    let too_many = vec![[1.0, 2.0, 3.0]; MAX_POINTS_V1 + 1];
    assert_eq!(
        CreateInterpolatedCurvePacketV1::new(
            CurveBuildOpV1::InterpolateOpen,
            false,
            false,
            1e-3,
            1,
            1,
            1,
            too_many
        ),
        Err(LIMIT)
    );

    // Degree != 3 -> UNSUPPORTED.
    let mut bad_deg = raw.clone();
    bad_deg[28..32].copy_from_slice(&5u32.to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_deg),
        Err(UNSUPPORTED)
    );

    // Wrong family id -> MALFORMED.
    let mut bad_fam = raw.clone();
    bad_fam[12..16].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_fam),
        Err(MALFORMED)
    );

    // AUTOCLOSED flag without PERIODIC flag -> MALFORMED.
    let mut bad_autoclose = raw;
    bad_autoclose[20..24].copy_from_slice(&PACKET_FLAG_AUTOCLOSED_V1.to_le_bytes());
    assert_eq!(
        CreateInterpolatedCurvePacketV1::decode_bytes(&bad_autoclose),
        Err(MALFORMED)
    );

    // Periodic packet with unnormalized closing seam (first == last) -> MALFORMED.
    let unnormalized = CreateInterpolatedCurvePacketV1::new(
        CurveBuildOpV1::InterpolatePeriodic,
        true,
        false,
        1e-3,
        7,
        3,
        1,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
        ],
    );
    assert_eq!(unnormalized, Err(MALFORMED));
}

#[test]
fn abi_lifetime_revision_duplicate_claim_serialization_retry_and_outcomes() {
    let (mut drv, _) = AbiDriver::new(100, DEFAULT_TOLERANCE_V1);

    // Out-of-order and stale revision feeds do not advance state.
    let mut bad_reply = MaybeUninit::<NcInterpCrvReply>::uninit();
    let mut buf = [0u8; 128];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                drv.session,
                &point_input(2, 100, [0.0, 0.0, 0.0], false),
                bad_reply.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        OUT_OF_ORDER
    );
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                drv.session,
                &point_input(1, 99, [0.0, 0.0, 0.0], false),
                bad_reply.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        STALE
    );

    // Valid picks still start cleanly at request 1.
    drv.feed(point_input(0, 100, [0.0, 0.0, 0.0], false));
    drv.feed(point_input(0, 100, [2.0, 0.0, 0.0], false));
    let (eff, _, _) = drv.feed(enter_input(0, 100));

    // Feeding while effect is awaiting -> BUSY.
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                drv.session,
                &enter_input(4, 100),
                bad_reply.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        BUSY
    );

    // Stale revision claim -> STALE; valid claim succeeds; duplicate claim -> DUPLICATE.
    let mut claim_out = MaybeUninit::<NcInterpCrvClaim>::uninit();
    let stale_claim = NcInterpCrvClaimRequest {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvClaimRequest>() as u32,
        reserved: 0,
        pad: 0,
        request: eff.request,
        effect: eff.effect,
        document_revision: 101,
    };
    assert_eq!(
        unsafe { nc_interpcrv_session_claim(drv.session, &stale_claim, claim_out.as_mut_ptr()) },
        STALE
    );

    // Serialization retry BEFORE and AFTER claim yields identical bytes without consuming effect.
    let query = NcInterpCrvPacketQuery {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvPacketQuery>() as u32,
        reserved: 0,
        pad: 0,
        request: eff.request,
        effect: eff.effect,
    };
    let mut meta = MaybeUninit::<NcInterpCrvPacketMeta>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_packet_serialize(
                drv.session,
                &query,
                ptr::null_mut(),
                0,
                meta.as_mut_ptr(),
            )
        },
        CAPACITY
    );
    let meta_val = unsafe { meta.assume_init() };
    let mut pkt_bytes_a = vec![0u8; meta_val.required_bytes];
    assert_eq!(
        unsafe {
            nc_interpcrv_packet_serialize(
                drv.session,
                &query,
                pkt_bytes_a.as_mut_ptr(),
                pkt_bytes_a.len(),
                meta.as_mut_ptr(),
            )
        },
        OK
    );

    let (claim, pkt_after_claim) = drv.claim_and_serialize(&eff);
    assert_eq!(claim.point_count, 2);
    assert_eq!(pkt_after_claim.encode_bytes().unwrap(), pkt_bytes_a);

    // Second claim -> DUPLICATE.
    let ok_claim_req = NcInterpCrvClaimRequest {
        document_revision: 100,
        ..stale_claim
    };
    assert_eq!(
        unsafe { nc_interpcrv_session_claim(drv.session, &ok_claim_req, claim_out.as_mut_ptr()) },
        DUPLICATE
    );

    // Outcome::Applied before claim on a fresh session -> OUT_OF_ORDER without finishing.
    let (mut drv_unclaimed, _) = AbiDriver::new(10, DEFAULT_TOLERANCE_V1);
    drv_unclaimed.feed(point_input(0, 10, [0.0, 0.0, 0.0], false));
    drv_unclaimed.feed(point_input(0, 10, [3.0, 0.0, 0.0], false));
    let (eff_unclaimed, _, _) = drv_unclaimed.feed(enter_input(0, 10));
    let obj_name = b"InterpCrv1";
    let early_applied = NcInterpCrvEffectResult {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvEffectResult>() as u32,
        request: eff_unclaimed.request,
        effect: eff_unclaimed.effect,
        document_revision: 11,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: obj_name.as_ptr(),
        text_len: obj_name.len(),
    };
    let mut early_reply = MaybeUninit::<NcInterpCrvReply>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_resolve(
                drv_unclaimed.session,
                &early_applied,
                early_reply.as_mut_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
            )
        },
        OUT_OF_ORDER
    );
    let _ = drv_unclaimed.claim_and_serialize(&eff_unclaimed);
    let (done_u, msg_u) = drv_unclaimed.resolve_applied(&eff_unclaimed, "InterpCrv1");
    assert_eq!(done_u.transition, TransitionV1::Done as u32);
    assert_eq!(msg_u, "Created InterpCrv1");

    // Resolve with OUTCOME_FAILED (revision unchanged) -> TransitionV1::Failed.
    let fail_reason = b"layer locked";
    let fail_res = NcInterpCrvEffectResult {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvEffectResult>() as u32,
        request: eff.request,
        effect: eff.effect,
        document_revision: 100,
        outcome: OUTCOME_FAILED,
        reserved: 0,
        text: fail_reason.as_ptr(),
        text_len: fail_reason.len(),
    };
    let mut out_reply = MaybeUninit::<NcInterpCrvReply>::uninit();
    let mut msg_buf = [MaybeUninit::<u8>::uninit(); 128];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_resolve(
                drv.session,
                &fail_res,
                out_reply.as_mut_ptr(),
                ptr::null_mut(),
                0,
                msg_buf.as_mut_ptr().cast(),
                msg_buf.len(),
            )
        },
        OK
    );
    let r = unsafe { out_reply.assume_init() };
    assert_eq!(r.transition, TransitionV1::Failed as u32);
    let msg_str = unsafe {
        std::str::from_utf8(std::slice::from_raw_parts(
            msg_buf.as_ptr().cast::<u8>(),
            r.message_len,
        ))
        .unwrap()
    };
    assert_eq!(msg_str, "Error: layer locked");

    // Any subsequent feed or resolve on finished session -> CLOSED / DUPLICATE.
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                drv.session,
                &enter_input(4, 100),
                bad_reply.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        CLOSED
    );

    // Outcome CANCELLED path check on a second session.
    let (mut drv2, _) = AbiDriver::new(20, DEFAULT_TOLERANCE_V1);
    drv2.feed(point_input(0, 20, [0.0, 0.0, 0.0], false));
    drv2.feed(point_input(0, 20, [1.0, 0.0, 0.0], false));
    let (eff2, _, _) = drv2.feed(enter_input(0, 20));
    let cancel_res = NcInterpCrvEffectResult {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvEffectResult>() as u32,
        request: eff2.request,
        effect: eff2.effect,
        document_revision: 20,
        outcome: OUTCOME_CANCELLED,
        reserved: 0,
        text: ptr::null(),
        text_len: 0,
    };
    let mut out_reply2 = MaybeUninit::<NcInterpCrvReply>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_resolve(
                drv2.session,
                &cancel_res,
                out_reply2.as_mut_ptr(),
                ptr::null_mut(),
                0,
                msg_buf.as_mut_ptr().cast(),
                msg_buf.len(),
            )
        },
        OK
    );
    let r2 = unsafe { out_reply2.assume_init() };
    assert_eq!(r2.transition, TransitionV1::Cancelled as u32);
}

// ---------------------------------------------------------------------------
// 3. Strict C-ABI / FFI Soundness: MaybeUninit, alignment, and aliasing
// ---------------------------------------------------------------------------

#[test]
fn ffi_maybeuninit_capacity_ok_alignment_and_overlap_guards() {
    let cfg = default_config(1, DEFAULT_TOLERANCE_V1);

    // Two-pass CAPACITY then OK on create with MaybeUninit outputs.
    let mut sess = MaybeUninit::<NcInterpCrvSession>::uninit();
    let mut reply = MaybeUninit::<NcInterpCrvReply>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &cfg,
                sess.as_mut_ptr(),
                reply.as_mut_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
            )
        },
        CAPACITY
    );
    let rep_cap = unsafe { reply.assume_init() };
    assert_eq!(rep_cap.prompt_len, "Start of curve ( Undo ):".len());

    let mut prompt_buf = vec![MaybeUninit::<u8>::uninit(); rep_cap.prompt_len];
    let mut reply2 = MaybeUninit::<NcInterpCrvReply>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &cfg,
                sess.as_mut_ptr(),
                reply2.as_mut_ptr(),
                prompt_buf.as_mut_ptr().cast(),
                prompt_buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        OK
    );
    let handle = unsafe { sess.assume_init() };

    // Feed 2 points, test preview_points MaybeUninit CAPACITY then OK.
    let mut feed_rep = MaybeUninit::<NcInterpCrvReply>::uninit();
    let mut p_buf = [MaybeUninit::<u8>::uninit(); 128];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &point_input(1, 1, [0.0, 0.0, 0.0], false),
                feed_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        OK
    );
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &point_input(2, 1, [3.0, 4.0, 0.0], false),
                feed_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        OK
    );

    let mut count = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_preview_points(handle, ptr::null_mut(), 0, count.as_mut_ptr())
        },
        CAPACITY
    );
    let count_val = unsafe { count.assume_init() };
    assert_eq!(count_val, 2);

    let mut pts_buf = [MaybeUninit::<[f64; 3]>::uninit(); 2];
    let mut count2 = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_preview_points(
                handle,
                pts_buf.as_mut_ptr().cast(),
                pts_buf.len(),
                count2.as_mut_ptr(),
            )
        },
        OK
    );
    let got_pts = unsafe { [pts_buf[0].assume_init(), pts_buf[1].assume_init()] };
    assert_eq!(got_pts, [[0.0, 0.0, 0.0], [3.0, 4.0, 0.0]]);

    // Guaranteed misaligned output pointer must return MALFORMED without writing.
    #[repr(C)]
    struct AlignedReplyStorage([MaybeUninit<NcInterpCrvReply>; 2]);
    let mut aligned_storage = AlignedReplyStorage([MaybeUninit::uninit(), MaybeUninit::uninit()]);
    let unaligned_reply = unsafe {
        aligned_storage
            .0
            .as_mut_ptr()
            .cast::<u8>()
            .add(1)
            .cast::<NcInterpCrvReply>()
    };
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &enter_input(3, 1),
                unaligned_reply,
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        MALFORMED
    );

    // Pairwise overlapping out_prompt and out_message must return MALFORMED.
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &enter_input(3, 1),
                feed_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                32,
                p_buf.as_mut_ptr().cast::<u8>().add(8),
                32,
            )
        },
        MALFORMED
    );

    // Overlapping out_meta and out_bytes in packet_serialize -> MALFORMED.
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &enter_input(3, 1),
                feed_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                ptr::null_mut(),
                0,
            )
        },
        OK
    );
    let eff = unsafe { feed_rep.assume_init() };
    let query = NcInterpCrvPacketQuery {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvPacketQuery>() as u32,
        reserved: 0,
        pad: 0,
        request: eff.request,
        effect: eff.effect,
    };
    let mut meta_box = MaybeUninit::<NcInterpCrvPacketMeta>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_packet_serialize(
                handle,
                &query,
                meta_box.as_mut_ptr().cast::<u8>(),
                size_of::<NcInterpCrvPacketMeta>(),
                meta_box.as_mut_ptr(),
            )
        },
        MALFORMED
    );

    // Input-vs-output overlap assertions with MaybeUninit output storage:
    // 1. nc_interpcrv_session_create: config overlapping MaybeUninit out_prompt,
    //    and cfg.model_unit overlapping MaybeUninit out_prompt / out_message.
    let mut create_sess = MaybeUninit::<NcInterpCrvSession>::uninit();
    let mut create_rep = MaybeUninit::<NcInterpCrvReply>::uninit();
    let mut create_msg = [MaybeUninit::<u8>::uninit(); 64];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &cfg,
                create_sess.as_mut_ptr(),
                create_rep.as_mut_ptr(),
                (&raw const cfg).cast_mut().cast::<u8>(),
                size_of::<NcInterpCrvConfig>(),
                create_msg.as_mut_ptr().cast(),
                create_msg.len(),
            )
        },
        MALFORMED
    );
    let mut unit_overlap_buf = [MaybeUninit::<u8>::uninit(); 64];
    for (dst, &b) in unit_overlap_buf.iter_mut().zip(b"Inches".iter()) {
        dst.write(b);
    }
    let cfg_unit_overlap = NcInterpCrvConfig {
        model_unit: unit_overlap_buf.as_ptr().cast(),
        model_unit_len: 6,
        ..cfg
    };
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &cfg_unit_overlap,
                create_sess.as_mut_ptr(),
                create_rep.as_mut_ptr(),
                unit_overlap_buf.as_mut_ptr().cast(),
                unit_overlap_buf.len(),
                create_msg.as_mut_ptr().cast(),
                create_msg.len(),
            )
        },
        MALFORMED
    );
    let mut create_prompt = [MaybeUninit::<u8>::uninit(); 64];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &cfg_unit_overlap,
                create_sess.as_mut_ptr(),
                create_rep.as_mut_ptr(),
                create_prompt.as_mut_ptr().cast(),
                create_prompt.len(),
                unit_overlap_buf.as_mut_ptr().cast(),
                unit_overlap_buf.len(),
            )
        },
        MALFORMED
    );

    // 2. nc_interpcrv_session_feed: input overlapping MaybeUninit out_prompt,
    //    and inp.text overlapping MaybeUninit out_prompt / out_message.
    let feed_inp_overlap = enter_input(4, 1);
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &feed_inp_overlap,
                feed_rep.as_mut_ptr(),
                (&raw const feed_inp_overlap).cast_mut().cast::<u8>(),
                size_of::<NcInterpCrvInput>(),
                ptr::null_mut(),
                0,
            )
        },
        MALFORMED
    );
    let mut text_overlap_buf = [MaybeUninit::<u8>::uninit(); 64];
    for (dst, &b) in text_overlap_buf.iter_mut().zip(b"1,2,0".iter()) {
        dst.write(b);
    }
    let feed_text_inp = NcInterpCrvInput {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvInput>() as u32,
        request: 4,
        document_revision: 1,
        kind: INPUT_TEXT,
        flags: 0,
        reserved: 0,
        pad: 0,
        point: [0.0; 3],
        text: text_overlap_buf.as_ptr().cast(),
        text_len: 5,
    };
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &feed_text_inp,
                feed_rep.as_mut_ptr(),
                text_overlap_buf.as_mut_ptr().cast(),
                text_overlap_buf.len(),
                create_msg.as_mut_ptr().cast(),
                create_msg.len(),
            )
        },
        MALFORMED
    );
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &feed_text_inp,
                feed_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                text_overlap_buf.as_mut_ptr().cast(),
                text_overlap_buf.len(),
            )
        },
        MALFORMED
    );

    // 3. nc_interpcrv_session_resolve: result overlapping MaybeUninit out_message,
    //    and res.text overlapping MaybeUninit out_prompt / out_message.
    let mut res_overlap_buf = [MaybeUninit::<u8>::uninit(); 64];
    for (dst, &b) in res_overlap_buf.iter_mut().zip(b"InterpCrv1".iter()) {
        dst.write(b);
    }
    let res_overlap = NcInterpCrvEffectResult {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvEffectResult>() as u32,
        request: eff.request,
        effect: eff.effect,
        document_revision: 2,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: res_overlap_buf.as_ptr().cast(),
        text_len: 10,
    };
    let mut res_rep = MaybeUninit::<NcInterpCrvReply>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_resolve(
                handle,
                &res_overlap,
                res_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                (&raw const res_overlap).cast_mut().cast::<u8>(),
                size_of::<NcInterpCrvEffectResult>(),
            )
        },
        MALFORMED
    );
    assert_eq!(
        unsafe {
            nc_interpcrv_session_resolve(
                handle,
                &res_overlap,
                res_rep.as_mut_ptr(),
                res_overlap_buf.as_mut_ptr().cast(),
                res_overlap_buf.len(),
                create_msg.as_mut_ptr().cast(),
                create_msg.len(),
            )
        },
        MALFORMED
    );
    assert_eq!(
        unsafe {
            nc_interpcrv_session_resolve(
                handle,
                &res_overlap,
                res_rep.as_mut_ptr(),
                p_buf.as_mut_ptr().cast(),
                p_buf.len(),
                res_overlap_buf.as_mut_ptr().cast(),
                res_overlap_buf.len(),
            )
        },
        MALFORMED
    );

    assert_eq!(nc_interpcrv_session_destroy(handle), OK);
    assert_eq!(nc_interpcrv_session_destroy(handle), STALE);
}

// ---------------------------------------------------------------------------
// 4. Consumer preflight, Undo/Redo ID stability, and rollback atomicity
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct DocObject {
    id: u64,
    name: String,
    layer: String,
    groups: Vec<String>,
    curve: ExactNurbsCurve,
}

#[derive(Clone, Debug, PartialEq)]
struct HistoryRecord {
    label: String,
    before_objects: BTreeMap<u64, DocObject>,
    after_objects: BTreeMap<u64, DocObject>,
    created_id: u64,
}

struct TestDocument {
    revision: u64,
    next_id: u64,
    active_layer: String,
    active_layer_valid: bool,
    exact_capability_available: bool,
    objects: BTreeMap<u64, DocObject>,
    observer_notes: Vec<String>,
    undo_stack: Vec<HistoryRecord>,
    redo_stack: Vec<HistoryRecord>,
}

impl TestDocument {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            next_id: 1,
            active_layer: "Default".into(),
            active_layer_valid: true,
            exact_capability_available: true,
            objects: BTreeMap::new(),
            observer_notes: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Preflight, allocate fresh ID, build exact NURBS curve, optionally inject a failure
    /// at the final publication step (testing rollback without reverting observer edits).
    fn apply_packet(
        &mut self,
        packet: &CreateInterpolatedCurvePacketV1,
        inject_final_error: bool,
        unrelated_observer_edit: Option<&str>,
    ) -> Result<(u64, String), String> {
        let plan = preflight_packet(
            packet,
            self.revision,
            self.active_layer_valid,
            self.exact_capability_available,
        )
        .map_err(|e| format!("{e:?}"))?;

        let before_objects = self.objects.clone();
        let before_rev = self.revision;
        let saved_next_id = self.next_id;

        // Build exact curve BEFORE incrementing allocator so solver errors leave next_id unchanged.
        let curve = build_exact_curve_from_packet(packet)?;
        let new_id = self.next_id;
        self.next_id += 1;
        let name = format!("InterpCrv{new_id}");
        self.objects.insert(
            new_id,
            DocObject {
                id: new_id,
                name: name.clone(),
                layer: self.active_layer.clone(),
                groups: Vec::new(),
                curve,
            },
        );

        // Simulate an unrelated concurrent observer edit during publication.
        if let Some(note) = unrelated_observer_edit {
            self.observer_notes.push(note.to_owned());
        }

        if inject_final_error {
            // Roll back ONLY this action's own allocations/consumption; preserve observer_notes.
            self.objects = before_objects;
            self.next_id = saved_next_id;
            self.revision = before_rev;
            return Err("injected final publication error".into());
        }

        self.revision += 1;
        let after_objects = self.objects.clone();
        self.undo_stack.push(HistoryRecord {
            label: plan.history_label.to_owned(),
            before_objects,
            after_objects,
            created_id: new_id,
        });
        self.redo_stack.clear();
        Ok((new_id, name))
    }

    fn undo(&mut self) -> bool {
        let Some(rec) = self.undo_stack.pop() else {
            return false;
        };
        self.objects = rec.before_objects.clone();
        self.revision += 1;
        self.redo_stack.push(rec);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(rec) = self.redo_stack.pop() else {
            return false;
        };
        self.objects = rec.after_objects.clone();
        self.revision += 1;
        self.undo_stack.push(rec);
        true
    }
}

#[test]
fn consumer_preflight_undo_redo_and_rollback_atomicity() {
    let mut doc = TestDocument::new(50);
    let (mut drv, _) = AbiDriver::new(50, DEFAULT_TOLERANCE_V1);
    drv.feed(point_input(0, 50, [0.0, 0.0, 0.0], false));
    drv.feed(point_input(0, 50, [1.0, 2.0, 0.0], false));
    drv.feed(point_input(0, 50, [3.0, -1.0, 0.0], false));
    drv.feed(point_input(0, 50, [4.0, 0.0, 0.0], false));
    let (eff, _, _) = drv.feed(enter_input(0, 50));
    let (_, packet) = drv.claim_and_serialize(&eff);

    // 1. Missing exact capability -> refused before any allocation or history.
    doc.exact_capability_available = false;
    let err_cap = doc.apply_packet(&packet, false, None).unwrap_err();
    assert!(err_cap.contains("MissingExactCapability"));
    assert_eq!(doc.objects.len(), 0);
    assert_eq!(doc.undo_stack.len(), 0);
    assert_eq!(doc.next_id, 1);
    doc.exact_capability_available = true;

    // 2. Stale document revision -> refused before any allocation or history.
    doc.revision = 51;
    let err_stale = doc.apply_packet(&packet, false, None).unwrap_err();
    assert!(err_stale.contains("StaleRevision"));
    assert_eq!(doc.objects.len(), 0);
    assert_eq!(doc.undo_stack.len(), 0);
    doc.revision = 50;

    // 3. ControlPointCurve op is refused by consumer preflight.
    let mut bad_op_pkt = packet.clone();
    bad_op_pkt.op = CurveBuildOpV1::ControlPointCurve;
    let err_op = doc.apply_packet(&bad_op_pkt, false, None).unwrap_err();
    assert!(err_op.contains("UnsupportedOperation"));
    assert_eq!(doc.objects.len(), 0);

    // 4. Error on final result rolls back action allocations WITHOUT reverting unrelated observer edit.
    let err_final = doc
        .apply_packet(&packet, true, Some("observer: layer color updated"))
        .unwrap_err();
    assert!(err_final.contains("injected final publication error"));
    assert_eq!(doc.objects.len(), 0);
    assert_eq!(doc.next_id, 1);
    assert_eq!(doc.revision, 50);
    assert_eq!(doc.undo_stack.len(), 0);
    assert_eq!(
        doc.observer_notes,
        vec!["observer: layer color updated".to_string()]
    );

    // 5. Successful apply -> single Undo record, fresh ID, Undo restores empty doc, Redo restores same ID.
    let (created_id, created_name) = doc.apply_packet(&packet, false, None).unwrap();
    assert_eq!(created_id, 1);
    assert_eq!(created_name, "InterpCrv1");
    assert_eq!(doc.revision, 51);
    assert_eq!(doc.undo_stack.len(), 1);
    assert_eq!(doc.undo_stack[0].label, "InterpCrv");
    let obj = doc.objects.get(&created_id).unwrap().clone();
    assert_eq!(obj.layer, "Default");
    assert_eq!(obj.curve.recipe_tag, "interpolated_open_cubic");

    let (done_reply, done_msg) = drv.resolve_applied(&eff, &created_name);
    assert_eq!(done_reply.transition, TransitionV1::Done as u32);
    assert_eq!(done_msg, "Created InterpCrv1");

    assert!(doc.undo());
    assert!(doc.objects.is_empty());
    assert_eq!(doc.revision, 52);

    assert!(doc.redo());
    let restored = doc.objects.get(&created_id).unwrap();
    assert_eq!(restored, &obj);
    assert_eq!(doc.revision, 53);

    // 6. Solver error on duplicate open picks leaves mock allocator (next_id) unchanged.
    let dup_pkt = CreateInterpolatedCurvePacketV1::new(
        CurveBuildOpV1::InterpolateOpen,
        false,
        false,
        DEFAULT_TOLERANCE_V1,
        doc.revision,
        1,
        1,
        vec![[1.0, 1.0, 0.0], [1.0, 1.0, 0.0]],
    )
    .unwrap();
    let saved_id = doc.next_id;
    assert!(doc.apply_packet(&dup_pkt, false, None).is_err());
    assert_eq!(doc.next_id, saved_id);

    // 7. Monotonic revision across Undo + branch apply rejects delayed packet from prior branch.
    let branch_rev_before = doc.revision;
    let (mut drv_b1, _) = AbiDriver::new(branch_rev_before, DEFAULT_TOLERANCE_V1);
    drv_b1.feed(point_input(0, branch_rev_before, [0.0, 0.0, 0.0], false));
    drv_b1.feed(point_input(0, branch_rev_before, [2.0, 1.0, 0.0], false));
    let (eff_b1, _, _) = drv_b1.feed(enter_input(0, branch_rev_before));
    let (_, delayed_pkt) = drv_b1.claim_and_serialize(&eff_b1);
    assert!(doc.undo());
    let rev_after_undo = doc.revision;
    let (mut drv_b2, _) = AbiDriver::new(rev_after_undo, DEFAULT_TOLERANCE_V1);
    drv_b2.feed(point_input(0, rev_after_undo, [0.0, 0.0, 0.0], false));
    drv_b2.feed(point_input(0, rev_after_undo, [5.0, 0.0, 0.0], false));
    let (eff_b2, _, _) = drv_b2.feed(enter_input(0, rev_after_undo));
    let (_, alt_pkt) = drv_b2.claim_and_serialize(&eff_b2);
    doc.apply_packet(&alt_pkt, false, None).unwrap();
    let stale_branch_err = doc.apply_packet(&delayed_pkt, false, None).unwrap_err();
    assert!(stale_branch_err.contains("StaleRevision"));
}

#[test]
fn cplane_text_coordinate_parsing_and_destroyed_handle_stale() {
    let front_cfg = NcInterpCrvConfig {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvConfig>() as u32,
        reserved: 0,
        flags: 0,
        document_revision: 12,
        tolerance: DEFAULT_TOLERANCE_V1,
        cplane_origin: [10.0, 20.0, 30.0],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 0.0, 1.0],
        cplane_zaxis: [0.0, -1.0, 0.0],
        model_unit: ptr::null(),
        model_unit_len: 0,
    };
    let mut sess = MaybeUninit::<NcInterpCrvSession>::uninit();
    let mut reply = MaybeUninit::<NcInterpCrvReply>::uninit();
    let mut prompt = [MaybeUninit::<u8>::uninit(); 256];
    let mut msg = [MaybeUninit::<u8>::uninit(); 256];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &front_cfg,
                sess.as_mut_ptr(),
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        },
        OK
    );
    let handle = unsafe { sess.assume_init() };
    let mut feed_ok = |req: u64, inp: NcInterpCrvInput| -> NcInterpCrvReply {
        let mut r = MaybeUninit::<NcInterpCrvReply>::uninit();
        let rc = unsafe {
            nc_interpcrv_session_feed(
                handle,
                &NcInterpCrvInput {
                    request: req,
                    ..inp
                },
                r.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        };
        assert_eq!(rc, OK);
        unsafe { r.assume_init() }
    };

    // Local (2, 3, 0) on Front CPlane at origin (10, 20, 30) -> world (12, 20, 33).
    feed_ok(1, text_input(1, 12, b"2,3,0", false));
    // Relative r1,0,0 from previous world point -> world (13, 20, 33).
    feed_ok(2, text_input(2, 12, b"r1,0,0", false));
    let eff = feed_ok(3, enter_input(3, 12));
    assert_eq!(eff.transition, TransitionV1::Effect as u32);

    let mut claim = MaybeUninit::<NcInterpCrvClaim>::uninit();
    let claim_req = NcInterpCrvClaimRequest {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvClaimRequest>() as u32,
        reserved: 0,
        pad: 0,
        request: eff.request,
        effect: eff.effect,
        document_revision: 12,
    };
    assert_eq!(
        unsafe { nc_interpcrv_session_claim(handle, &claim_req, claim.as_mut_ptr()) },
        OK
    );
    let claim = unsafe { claim.assume_init() };
    assert_eq!(claim.first_point, [12.0, 20.0, 33.0]);
    assert_eq!(claim.last_point, [13.0, 20.0, 33.0]);

    assert_eq!(nc_interpcrv_session_destroy(handle), OK);
    assert_eq!(nc_interpcrv_session_destroy(handle), STALE);
}

#[test]
fn non_millimeter_model_unit_and_non_finite_cplane_transform_refusal() {
    let unit = b"Inches";
    let inches_cfg = NcInterpCrvConfig {
        version: SCHEMA_VERSION_V1,
        size: size_of::<NcInterpCrvConfig>() as u32,
        reserved: 0,
        flags: 0,
        document_revision: 1,
        tolerance: DEFAULT_TOLERANCE_V1,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
    };
    let mut sess = MaybeUninit::<NcInterpCrvSession>::uninit();
    let mut reply = MaybeUninit::<NcInterpCrvReply>::uninit();
    let mut prompt = [MaybeUninit::<u8>::uninit(); 256];
    let mut msg = [MaybeUninit::<u8>::uninit(); 256];
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &inches_cfg,
                sess.as_mut_ptr(),
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        },
        OK
    );
    let handle = unsafe { sess.assume_init() };
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle,
                &text_input(1, 1, b"25.4mm,0,0", false),
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        },
        OK
    );
    let mut pt_out = [MaybeUninit::<[f64; 3]>::uninit(); 1];
    let mut count = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_preview_points(
                handle,
                pt_out.as_mut_ptr().cast(),
                pt_out.len(),
                count.as_mut_ptr(),
            )
        },
        OK
    );
    let pt = unsafe { pt_out[0].assume_init() };
    assert!((pt[0] - 1.0).abs() <= 1e-12 && pt[1].abs() <= 1e-12 && pt[2].abs() <= 1e-12);
    assert_eq!(nc_interpcrv_session_destroy(handle), OK);

    // Non-finite world-space transform after CPlane addition is rejected without adding a pick.
    let huge_cfg = NcInterpCrvConfig {
        cplane_origin: [1e308, 0.0, 0.0],
        model_unit: ptr::null(),
        model_unit_len: 0,
        ..inches_cfg
    };
    let mut sess2 = MaybeUninit::<NcInterpCrvSession>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_create(
                &huge_cfg,
                sess2.as_mut_ptr(),
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        },
        OK
    );
    let handle2 = unsafe { sess2.assume_init() };
    assert_eq!(
        unsafe {
            nc_interpcrv_session_feed(
                handle2,
                &text_input(1, 1, b"1e308,0,0", false),
                reply.as_mut_ptr(),
                prompt.as_mut_ptr().cast(),
                prompt.len(),
                msg.as_mut_ptr().cast(),
                msg.len(),
            )
        },
        OK
    );
    let mut count2 = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            nc_interpcrv_session_preview_points(handle2, ptr::null_mut(), 0, count2.as_mut_ptr())
        },
        OK
    );
    assert_eq!(unsafe { count2.assume_init() }, 0);
    assert_eq!(nc_interpcrv_session_destroy(handle2), OK);
}
