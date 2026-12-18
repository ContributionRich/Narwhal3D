//! Integration & C-ABI contract tests for `handle_curve_session_v1` (#692).
//!
//! Covers:
//! - Literal geometric controls (`Open` endpoints, `Close` C1 vs `Sharp` G0 kink angle),
//! - Incomplete-pair refusal (3 picks + Enter -> zero build effects/objects),
//! - Local pick `Undo`, `AutoClose`, `PersistentClose`, CPlane parsing, and `Cancel`,
//! - Version=1/size-tagged C-ABI `MaybeUninit` soundness (`CAPACITY` retry + `OK`),
//! - Null/alignment/self-overlap/pairwise-overlap/bounds/revision/claim/resolve checks,
//! - Offline consumer preflight, fresh IDs, Undo/Redo, and atomic final-result rollback
//!   preserving unrelated observer edits.
//!
//! Note: actual-host Blender/rhino3dm SDK geometry, Undo, and save/reload checks remain
//! explicitly pending production activation and are not claimed by these offline tests.

use narwhal_command_core::handle_curve_session_v1::*;
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, INPUT_CANCEL, INPUT_ENTER, INPUT_POINT,
    INPUT_TEXT, LIMIT, MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED,
    OUT_OF_ORDER, SESSIONS, VERSION_MISMATCH,
};
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::handlecurve::{HandleCurveError, DEFAULT_AUTO_CLOSE_TOL};
use narwhal_pure_core::handlecurve_spec::{
    eval_span_deriv, eval_span_point, AnchorHandle, ControlNetSpec, SeamMode, SpecError,
};
use std::collections::BTreeMap;
use std::f64::consts::FRAC_PI_2;
use std::mem::{size_of, MaybeUninit};
use std::sync::Mutex;

static REGISTRY_TEST_LOCK: Mutex<()> = Mutex::new(());

struct SessionScope(Vec<HandleCurveSessionHandleV1>);

impl SessionScope {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn track(&mut self, handle: HandleCurveSessionHandleV1) {
        self.0.push(handle);
    }

    fn destroy_all(&mut self) {
        for h in self.0.drain(..) {
            assert_eq!(hc_session_destroy_v1(h), OK);
        }
    }

    fn forget(&mut self, handle: HandleCurveSessionHandleV1) {
        self.0.retain(|h| *h != handle);
    }
}

impl Drop for SessionScope {
    fn drop(&mut self) {
        for h in self.0.drain(..) {
            let _ = hc_session_destroy_v1(h);
        }
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

fn feed_seq(
    mut session: HandleCurveSessionV1,
    rev: u64,
    inputs: &[SessionInputV1<'_>],
    ctx: &Context<'_>,
) -> (HandleCurveSessionV1, ReplyV1, u64) {
    let mut req = 1u64;
    let mut last_reply = None;
    for inp in inputs {
        let (next, reply) = session.feed(req, rev, *inp, ctx).expect("feed succeeds");
        session = next;
        last_reply = Some(reply);
        req += 1;
    }
    (session, last_reply.expect("at least one input"), req - 1)
}

#[derive(Clone, Debug, PartialEq)]
struct StoredCurve {
    id: u64,
    label: String,
    layer: String,
    spec: ControlNetSpec,
}

#[derive(Clone, Debug, PartialEq)]
struct UndoEntry {
    label: String,
    added: StoredCurve,
}

struct OfflineDocumentStore {
    revision: u64,
    next_id: u64,
    active_layer: String,
    valid_layers: Vec<String>,
    objects: BTreeMap<u64, StoredCurve>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    observer_edits: Vec<String>,
    fail_on_final_commit: Option<String>,
    concurrent_observer_before_commit: Option<(String, StoredCurve)>,
}

impl OfflineDocumentStore {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            next_id: 100,
            active_layer: "Default".to_string(),
            valid_layers: vec!["Default".to_string(), "Curves".to_string()],
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            observer_edits: Vec::new(),
            fail_on_final_commit: None,
            concurrent_observer_before_commit: None,
        }
    }

    fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        self.objects.remove(&entry.added.id);
        self.redo_stack.push(entry);
        self.revision += 1;
        true
    }

    fn redo(&mut self) -> bool {
        let Some(entry) = self.redo_stack.pop() else {
            return false;
        };
        let curve = entry.added.clone();
        self.objects.insert(curve.id, curve);
        self.undo_stack.push(entry);
        self.revision += 1;
        true
    }
}

impl HandleCurveConsumerV1 for OfflineDocumentStore {
    fn apply_packet(&mut self, packet: &HandleCurvePacketV1) -> Result<(u64, String), String> {
        // Preflight the entire action before allocating or modifying document state.
        if packet.version != ABI_VERSION || packet.family_op != OP_BUILD_HANDLE_CURVE_V1 {
            return Err("unsupported packet version or operation".to_string());
        }
        if packet.document_revision != self.revision {
            return Err(format!(
                "stale packet revision {} (document is at {})",
                packet.document_revision, self.revision
            ));
        }
        if !self.valid_layers.contains(&self.active_layer) {
            return Err(format!("missing target layer {}", self.active_layer));
        }
        let spec = packet
            .build_exact_control_net()
            .map_err(|e| format!("HandleCurve: {e}"))?;
        let plan = packet
            .plan_exact_curve()
            .map_err(|e| format!("HandleCurve: {e:?}"))?;
        let spec_flat: Vec<f64> = spec
            .controls
            .iter()
            .flat_map(|c| c.iter().copied())
            .collect();
        if spec_flat != plan.controls || spec.knots != plan.knots {
            return Err("exact control-net mismatch".to_string());
        }

        // Stage allocation locally so a final-commit error rolls back only this action.
        let id = self.next_id;
        let label = format!("HandleCurve {}", id - 99);
        let staged = StoredCurve {
            id,
            label: label.clone(),
            layer: self.active_layer.clone(),
            spec,
        };
        let mut staged_objects = self.objects.clone();
        staged_objects.insert(id, staged.clone());

        if let Some((note, obs_curve)) = self.concurrent_observer_before_commit.take() {
            // Simulate an observer commit landing between preflight and final commit.
            self.observer_edits.push(note);
            self.objects.insert(obs_curve.id, obs_curve);
            self.revision += 1;
        }

        if packet.document_revision != self.revision {
            return Err(format!(
                "stale packet revision {} before commit (document is at {})",
                packet.document_revision, self.revision
            ));
        }

        if let Some(reason) = &self.fail_on_final_commit {
            // Roll back this action's staged allocation while preserving existing objects
            // and any unrelated observer edits already recorded on the store.
            return Err(reason.clone());
        }

        self.next_id += 1;
        self.objects = staged_objects;
        self.undo_stack.push(UndoEntry {
            label: label.clone(),
            added: staged,
        });
        self.redo_stack.clear();
        self.revision += 1;
        Ok((self.revision, label))
    }
}

fn prompt_tokens(prompt: &str) -> Vec<&str> {
    let (_, rest) = prompt.split_once('(').unwrap();
    let (inner, _) = rest.rsplit_once(')').unwrap();
    inner.split_whitespace().collect()
}

#[test]
fn open_two_pairs_produce_exact_cubic_endpoints_and_single_undo() {
    let ctx = Context::default();
    let (s, r0) = HandleCurveSessionV1::new(10, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    assert_eq!(r0.transition, TransitionV1::Prompt);
    assert!(r0.prompt.starts_with("Curve point ("));
    let toks0 = prompt_tokens(&r0.prompt);
    assert!(toks0.contains(&"AutoClose=No"));
    assert!(toks0.contains(&"PersistentClose=No"));
    assert!(toks0.contains(&"Undo"));
    assert!(!toks0.contains(&"Close"));
    assert!(!toks0.contains(&"Sharp"));

    let inputs = [
        SessionInputV1::Point([0.0, 0.0, 0.0]),
        SessionInputV1::Point([1.0, 0.0, 0.0]),
        SessionInputV1::Point([3.0, 0.0, 0.0]),
        SessionInputV1::Point([4.0, 0.0, 0.0]),
        SessionInputV1::Enter,
    ];
    let (s, eff_reply, req_id) = feed_seq(s, 10, &inputs, &ctx);
    assert_eq!(eff_reply.transition, TransitionV1::Effect);
    assert_eq!(eff_reply.family_op, OP_BUILD_HANDLE_CURVE_V1);
    assert_eq!(eff_reply.seam_mode, Some(SeamMode::Open));
    assert_eq!(eff_reply.pair_count, 2);

    let mut store = OfflineDocumentStore::new(10);
    let (done_s, done_reply) =
        execute_claimed_packet_v1(&s, req_id, eff_reply.effect_id, 10, &mut store).unwrap();
    assert_eq!(done_reply.transition, TransitionV1::Done);
    assert_eq!(done_reply.message, "Created HandleCurve 1 (C1 cubic NURBS)");
    assert!(done_s.is_finished());

    assert_eq!(store.objects.len(), 1);
    assert_eq!(store.undo_stack.len(), 1);
    let curve = store.objects.get(&100).expect("fresh ID 100").clone();
    assert_eq!(curve.spec.degree, 3);
    assert!(!curve.spec.is_closed);
    assert!(!curve.spec.is_periodic);
    assert_eq!(
        curve.spec.controls,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
        ]
    );
    assert_eq!(curve.spec.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    let p_start = eval_span_point(&curve.spec, 0, 0.0).unwrap();
    let p_end = eval_span_point(&curve.spec, 0, 1.0).unwrap();
    assert!(dist3(p_start, [0.0, 0.0, 0.0]) <= 1e-12);
    assert!(dist3(p_end, [3.0, 0.0, 0.0]) <= 1e-12);

    // Undo / Redo restores exact same ID and geometry.
    assert!(store.undo());
    assert!(store.objects.is_empty());
    assert!(store.redo());
    assert_eq!(store.objects.get(&100), Some(&curve));
}

#[test]
fn three_picks_enter_refuses_incomplete_pair_with_zero_effects() {
    let ctx = Context::default();
    let (s, _) = HandleCurveSessionV1::new(5, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let inputs = [
        SessionInputV1::Point([0.0, 0.0, 0.0]),
        SessionInputV1::Point([1.0, 0.0, 0.0]),
        SessionInputV1::Point([3.0, 0.0, 0.0]),
        SessionInputV1::Enter,
    ];
    let (s, reply, _) = feed_seq(s, 5, &inputs, &ctx);
    assert_eq!(reply.transition, TransitionV1::Refused);
    assert_eq!(reply.effect_id, 0);
    assert_eq!(reply.family_op, OP_NONE_V1);
    assert!(reply.terminal);
    assert_eq!(
        reply.message,
        "HandleCurve: pick a handle for every curve point"
    );
    assert!(s.is_finished());
    assert_eq!(
        s.feed(99, 5, SessionInputV1::Enter, &ctx).unwrap_err(),
        SessionErrorV1::Closed
    );
}

#[test]
fn undo_removes_only_last_pick_and_preserves_remaining_state() {
    let ctx = Context::default();
    let (s, _) = HandleCurveSessionV1::new(1, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let (s, r1) = s
        .feed(1, 1, SessionInputV1::Point([0.0, 0.0, 0.0]), &ctx)
        .unwrap();
    assert!(r1.prompt.starts_with("Handle location ("));
    let (s, r2) = s
        .feed(2, 1, SessionInputV1::Point([1.0, 0.0, 0.0]), &ctx)
        .unwrap();
    assert!(r2.prompt.starts_with("Next curve point ("));
    let (s, r3) = s
        .feed(3, 1, SessionInputV1::Point([3.0, 0.0, 0.0]), &ctx)
        .unwrap();
    assert!(r3.prompt.starts_with("Handle location ("));
    assert_eq!(s.snapshot().pairs.len(), 1);
    assert_eq!(s.snapshot().pending_anchor, Some([3.0, 0.0, 0.0]));

    // Undo #1 removes only the 3rd pick (pending anchor (3,0,0)), keeping pair 0.
    let (s, u1) = s.feed(4, 1, SessionInputV1::Text("Undo"), &ctx).unwrap();
    assert_eq!(u1.transition, TransitionV1::Prompt);
    assert_eq!(u1.message, "HandleCurve: reversed last pick");
    assert!(u1.prompt.starts_with("Next curve point ("));
    assert_eq!(s.snapshot().pairs.len(), 1);
    assert_eq!(s.snapshot().pending_anchor, None);

    // Undo #2 removes only the 2nd pick (handle (1,0,0)), leaving anchor (0,0,0) pending.
    let (s, u2) = s.feed(5, 1, SessionInputV1::Text("Undo"), &ctx).unwrap();
    assert!(u2.prompt.starts_with("Handle location ("));
    assert_eq!(s.snapshot().pairs.len(), 0);
    assert_eq!(s.snapshot().pending_anchor, Some([0.0, 0.0, 0.0]));

    // Undo #3 removes the 1st pick (anchor (0,0,0)).
    let (s, u3) = s.feed(6, 1, SessionInputV1::Text("Undo"), &ctx).unwrap();
    assert!(u3.prompt.starts_with("Curve point ("));
    assert_eq!(s.snapshot().pairs.len(), 0);
    assert_eq!(s.snapshot().pending_anchor, None);

    // Undo #4 on empty session reports nothing to undo and stays active.
    let (s, u4) = s.feed(7, 1, SessionInputV1::Text("Undo"), &ctx).unwrap();
    assert_eq!(u4.message, "HandleCurve: nothing to undo");
    assert!(!s.is_finished());

    // Session can still complete normally after Undo.
    let mut next_s = s;
    let mut last = None;
    for (req, inp) in (8u64..).zip([
        SessionInputV1::Point([0.0, 0.0, 0.0]),
        SessionInputV1::Point([1.0, 0.0, 0.0]),
        SessionInputV1::Point([3.0, 0.0, 0.0]),
        SessionInputV1::Point([4.0, 0.0, 0.0]),
        SessionInputV1::Enter,
    ]) {
        let (ns, r) = next_s.feed(req, 1, inp, &ctx).unwrap();
        next_s = ns;
        last = Some(r);
    }
    let eff = last.unwrap();
    assert_eq!(eff.transition, TransitionV1::Effect);
    assert_eq!(eff.seam_mode, Some(SeamMode::Open));
    assert_eq!(eff.pair_count, 2);
}

#[test]
fn close_and_sharp_preserve_distinct_seam_codes_and_c1_vs_g0_geometry() {
    let ctx = Context::default();
    let teardrop = [
        SessionInputV1::Point([0.0, 0.0, 0.0]),
        SessionInputV1::Point([1.0, 2.0, 0.0]),
        SessionInputV1::Point([4.0, 0.0, 0.0]),
        SessionInputV1::Point([4.0, -2.0, 0.0]),
    ];

    // 1. Close -> seam code 1 (SmoothClosed), C1 smooth seam.
    let (s0, _) = HandleCurveSessionV1::new(20, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let mut close_inputs = teardrop.to_vec();
    close_inputs.push(SessionInputV1::Text("Close"));
    let (s_close, r_close, req_c) = feed_seq(s0, 20, &close_inputs, &ctx);
    assert_eq!(r_close.transition, TransitionV1::Effect);
    assert_eq!(r_close.seam_mode, Some(SeamMode::SmoothClosed));
    let (s_close_claimed, pkt_close) = s_close.claim(req_c, r_close.effect_id, 20).unwrap();
    assert_eq!(pkt_close.seam_mode, SeamMode::SmoothClosed);
    let net_close = pkt_close.build_exact_control_net().unwrap();
    assert!(net_close.is_closed && !net_close.is_periodic);
    let d0_close = eval_span_deriv(&net_close, 0, 0.0).unwrap();
    let d1_close = eval_span_deriv(&net_close, net_close.span_count - 1, 1.0).unwrap();
    assert!(
        dist3(d0_close, d1_close) < 1e-12,
        "Close must be C1 at seam"
    );
    let (_, done_c) = s_close_claimed
        .resolve(
            req_c,
            r_close.effect_id,
            EffectOutcomeV1::Applied {
                revision: 21,
                label: "HC_Close",
            },
        )
        .unwrap();
    assert_eq!(done_c.message, "Created HC_Close (C1 cubic NURBS)");

    // 2. Sharp -> seam code 2 (SharpClosed), G0 kink (pi/2 rad) at seam on teardrop.
    let (s1, _) = HandleCurveSessionV1::new(20, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let mut sharp_inputs = teardrop.to_vec();
    sharp_inputs.push(SessionInputV1::Text("Sharp"));
    let (s_sharp, r_sharp, req_s) = feed_seq(s1, 20, &sharp_inputs, &ctx);
    assert_eq!(r_sharp.transition, TransitionV1::Effect);
    assert_eq!(r_sharp.seam_mode, Some(SeamMode::SharpClosed));
    let (s_sharp_claimed, pkt_sharp) = s_sharp.claim(req_s, r_sharp.effect_id, 20).unwrap();
    assert_eq!(pkt_sharp.seam_mode, SeamMode::SharpClosed);
    let net_sharp = pkt_sharp.build_exact_control_net().unwrap();
    assert!(net_sharp.is_closed && !net_sharp.is_periodic);
    // Seam closes at A0 = (0,0,0), incoming handle C5 = (4/3, -2/3, 0).
    assert!(dist3(net_sharp.controls[0], [0.0, 0.0, 0.0]) < 1e-12);
    assert!(dist3(net_sharp.controls[6], [0.0, 0.0, 0.0]) < 1e-12);
    assert!(dist3(net_sharp.controls[5], [4.0 / 3.0, -2.0 / 3.0, 0.0]) < 1e-12);
    // Derivatives at seam: P'(0^+) = 6*(1,2,0) = (6,12,0), P'(1^-) = 6*((-4/3),(2/3),0) = (-8,4,0) -> orthogonal!
    let d0_sharp = eval_span_deriv(&net_sharp, 0, 0.0).unwrap();
    let d1_sharp = eval_span_deriv(&net_sharp, net_sharp.span_count - 1, 1.0).unwrap();
    let cos_theta =
        (dot3(d0_sharp, d1_sharp) / (norm3(d0_sharp) * norm3(d1_sharp))).clamp(-1.0, 1.0);
    let theta = cos_theta.dacos();
    assert!(
        (theta - FRAC_PI_2).abs() < 1e-12,
        "kink angle theta={theta}"
    );
    // Interior anchor A1 remains C1.
    let jl = eval_span_deriv(&net_sharp, 0, 1.0).unwrap();
    let jr = eval_span_deriv(&net_sharp, 1, 0.0).unwrap();
    assert!(dist3(jl, jr) < 1e-12, "interior anchor must stay C1");
    let (_, done_s) = s_sharp_claimed
        .resolve(
            req_s,
            r_sharp.effect_id,
            EffectOutcomeV1::Applied {
                revision: 21,
                label: "HC_Sharp",
            },
        )
        .unwrap();
    assert_eq!(
        done_s.message,
        "Created HC_Sharp (sharp closed cubic NURBS)"
    );
}

#[test]
fn early_close_sharp_and_degenerate_sharp_refuse_non_terminatingly() {
    let ctx = Context::default();
    let (s, _) = HandleCurveSessionV1::new(1, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let (s, r) = s.feed(1, 1, SessionInputV1::Text("Sharp"), &ctx).unwrap();
    assert_eq!(r.transition, TransitionV1::Refused);
    assert!(!r.terminal);
    assert!(r.message.contains("at least 2"));

    // Pending anchor on Close preserves picks and recovers.
    let (s, _) = s
        .feed(2, 1, SessionInputV1::Point([0.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s, _) = s
        .feed(3, 1, SessionInputV1::Point([1.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s, _) = s
        .feed(4, 1, SessionInputV1::Point([3.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s, r) = s.feed(5, 1, SessionInputV1::Text("Close"), &ctx).unwrap();
    assert_eq!(r.transition, TransitionV1::Refused);
    assert!(!r.terminal);
    assert!(r.message.contains("pick a handle"));
    assert_eq!(s.snapshot().pairs.len(), 1);
    assert_eq!(s.snapshot().pending_anchor, Some([3.0, 0.0, 0.0]));

    // Degenerate closing span on Sharp preserves picks and recovers.
    let (s, _) = s
        .feed(6, 1, SessionInputV1::Point([4.0, -1.0, 0.0]), &ctx)
        .unwrap();
    let (s, _) = s
        .feed(7, 1, SessionInputV1::Point([0.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s, _) = s
        .feed(8, 1, SessionInputV1::Point([0.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s, r_deg) = s.feed(9, 1, SessionInputV1::Text("Sharp"), &ctx).unwrap();
    assert_eq!(r_deg.transition, TransitionV1::Refused);
    assert!(!r_deg.terminal);
    assert_eq!(r_deg.message, "HandleCurve: closing span is degenerate");
    assert_eq!(s.snapshot().pairs.len(), 3);
    // Recover by adding one more pair and committing Sharp.
    let (s, _) = s
        .feed(10, 1, SessionInputV1::Point([2.0, -2.0, 0.0]), &ctx)
        .unwrap();
    let (s, _) = s
        .feed(11, 1, SessionInputV1::Point([1.0, -2.0, 0.0]), &ctx)
        .unwrap();
    let (_, r_ok) = s.feed(12, 1, SessionInputV1::Text("Sharp"), &ctx).unwrap();
    assert_eq!(r_ok.transition, TransitionV1::Effect);
    assert_eq!(r_ok.seam_mode, Some(SeamMode::SharpClosed));
}

#[test]
fn autoclose_persistent_close_cplane_and_cancel_behave_per_spec() {
    assert!(handle_curve_descriptor().validate().is_ok());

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
    let (s, _) = HandleCurveSessionV1::new(1, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let (s, _) = s
        .feed(1, 1, SessionInputV1::Text("PersistentClose=Yes"), &ctx)
        .unwrap();
    let (s, _) = s.feed(2, 1, SessionInputV1::Text("0,0"), &ctx).unwrap();
    let (s, _) = s.feed(3, 1, SessionInputV1::Text("@1,0"), &ctx).unwrap();
    let (s, _) = s.feed(4, 1, SessionInputV1::Text("3,2"), &ctx).unwrap();
    let (s, _) = s.feed(5, 1, SessionInputV1::Text("@1,0"), &ctx).unwrap();
    // PersistentClose preview should now be SmoothClosed (code 1).
    assert_eq!(s.snapshot().preview_seam, SEAM_SMOOTH_CLOSED_V1 as u8);
    assert_eq!(
        s.snapshot().pairs[0],
        narwhal_pure_core::handlecurve_spec::AnchorHandle {
            anchor: [10.0, 20.0, 30.0],
            handle: [10.0, 21.0, 30.0],
        }
    );
    let (s_enter, r_enter) = s.feed(6, 1, SessionInputV1::Enter, &ctx).unwrap();
    assert_eq!(r_enter.transition, TransitionV1::Effect);
    assert_eq!(r_enter.seam_mode, Some(SeamMode::SmoothClosed));
    let _ = s_enter;

    // AutoClose closes without keeping the closing pick.
    let (sa, _) = HandleCurveSessionV1::new(1, true, false, 0.01).unwrap();
    let (sa, r_auto, _) = feed_seq(
        sa,
        1,
        &[
            SessionInputV1::Point([0.0, 0.0, 0.0]),
            SessionInputV1::Point([1.0, 0.0, 0.0]),
            SessionInputV1::Point([3.0, 2.0, 0.0]),
            SessionInputV1::Point([4.0, 2.0, 0.0]),
            SessionInputV1::Point([0.002, 0.0, 0.0]),
        ],
        &Context::default(),
    );
    assert_eq!(r_auto.transition, TransitionV1::Effect);
    assert_eq!(r_auto.seam_mode, Some(SeamMode::SmoothClosed));
    assert_eq!(r_auto.pair_count, 2);
    let _ = sa;

    // Cancel terminates cleanly with zero effects.
    let (sc, _) = HandleCurveSessionV1::new(1, false, false, 0.01).unwrap();
    let (sc, _) = sc
        .feed(
            1,
            1,
            SessionInputV1::Point([0.0, 0.0, 0.0]),
            &Context::default(),
        )
        .unwrap();
    let (sc, r_can) = sc
        .feed(2, 1, SessionInputV1::Cancel, &Context::default())
        .unwrap();
    assert_eq!(r_can.transition, TransitionV1::Cancelled);
    assert_eq!(r_can.message, "HandleCurve cancelled");
    assert!(sc.is_finished());
}

#[test]
fn consumer_preflight_stale_revision_and_atomic_rollback_preserve_observer_edits() {
    let ctx = Context::default();
    let (s, _) = HandleCurveSessionV1::new(10, false, false, DEFAULT_AUTO_CLOSE_TOL).unwrap();
    let (s, eff, req_id) = feed_seq(
        s,
        10,
        &[
            SessionInputV1::Point([0.0, 0.0, 0.0]),
            SessionInputV1::Point([1.0, 0.0, 0.0]),
            SessionInputV1::Point([3.0, 0.0, 0.0]),
            SessionInputV1::Point([4.0, 0.0, 0.0]),
            SessionInputV1::Enter,
        ],
        &ctx,
    );

    // 1. Stale document revision moved before claim -> claim refuses STALE.
    assert_eq!(
        s.claim(req_id, eff.effect_id, 11).unwrap_err(),
        SessionErrorV1::Stale
    );

    // 2. Final-result error in consumer rolls back its own allocation without reverting
    //    pre-existing live objects or unrelated observer edits.
    let live_curve = StoredCurve {
        id: 50,
        label: "Existing Curve".to_string(),
        layer: "Default".to_string(),
        spec: narwhal_pure_core::handlecurve_spec::build_control_net(
            &[
                AnchorHandle {
                    anchor: [0.0, 1.0, 0.0],
                    handle: [1.0, 1.0, 0.0],
                },
                AnchorHandle {
                    anchor: [3.0, 1.0, 0.0],
                    handle: [4.0, 1.0, 0.0],
                },
            ],
            SeamMode::Open,
        )
        .unwrap(),
    };
    let mut store = OfflineDocumentStore::new(10);
    store.objects.insert(live_curve.id, live_curve.clone());
    store
        .observer_edits
        .push("Observer: layer color changed".to_string());
    store.fail_on_final_commit = Some("simulated OCCT commit error".to_string());

    let (failed_s, failed_reply) =
        execute_claimed_packet_v1(&s, req_id, eff.effect_id, 10, &mut store).unwrap();
    assert_eq!(failed_reply.transition, TransitionV1::Failed);
    assert_eq!(failed_reply.message, "Error: simulated OCCT commit error");
    assert!(failed_s.is_finished());
    assert_eq!(store.objects.len(), 1, "staged object rolled back");
    assert_eq!(
        store.objects.get(&50),
        Some(&live_curve),
        "pre-existing live object preserved"
    );
    assert_eq!(store.next_id, 100, "failed action consumes no IDs");
    assert!(store.undo_stack.is_empty(), "failed action adds no undo");
    assert_eq!(store.revision, 10, "document revision unchanged");
    assert_eq!(
        store.observer_edits,
        vec!["Observer: layer color changed".to_string()],
        "unrelated observer edit preserved"
    );

    // 3. Concurrent observer edit advancing revision between preflight and final commit
    //    must fail the transaction while preserving both live and observer objects.
    let mut concurrent_store = OfflineDocumentStore::new(10);
    concurrent_store
        .objects
        .insert(live_curve.id, live_curve.clone());
    let observer_curve = StoredCurve {
        id: 51,
        label: "Observer Curve".to_string(),
        layer: "Curves".to_string(),
        spec: live_curve.spec.clone(),
    };
    concurrent_store.concurrent_observer_before_commit = Some((
        "Observer: added external curve".to_string(),
        observer_curve.clone(),
    ));
    let (stale_s, stale_reply) =
        execute_claimed_packet_v1(&s, req_id, eff.effect_id, 10, &mut concurrent_store).unwrap();
    assert_eq!(stale_reply.transition, TransitionV1::Failed);
    assert!(stale_reply.message.contains("stale packet revision"));
    assert!(stale_s.is_finished());
    assert_eq!(concurrent_store.revision, 11);
    assert_eq!(concurrent_store.next_id, 100);
    assert_eq!(concurrent_store.objects.get(&50), Some(&live_curve));
    assert_eq!(concurrent_store.objects.get(&51), Some(&observer_curve));
    assert_eq!(
        concurrent_store.observer_edits,
        vec!["Observer: added external curve".to_string()]
    );
    assert!(concurrent_store.undo_stack.is_empty());

    // 4. If resolve rejects invalid metadata returned by a consumer after apply_packet mutated
    //    the store, ExecutionErrorV1 preserves `claimed_session` so recovery resolves cleanly.
    struct BadMetadataConsumer(OfflineDocumentStore);
    impl HandleCurveConsumerV1 for BadMetadataConsumer {
        fn apply_packet(&mut self, packet: &HandleCurvePacketV1) -> Result<(u64, String), String> {
            let (rev, _) = self.0.apply_packet(packet)?;
            Ok((rev, "   ".to_string()))
        }
    }
    let mut bad_consumer = BadMetadataConsumer(OfflineDocumentStore::new(10));
    let exec_err = execute_claimed_packet_v1(&s, req_id, eff.effect_id, 10, &mut bad_consumer)
        .expect_err("blank label must be rejected by resolve");
    assert_eq!(exec_err.error, SessionErrorV1::Malformed);
    assert_eq!(bad_consumer.0.objects.len(), 1);
    let claimed_s = exec_err
        .claimed_session
        .expect("claimed session must be preserved after apply_packet");
    // Raw padded label exceeding MAX_TEXT_V1 must also be rejected before strip().
    let too_long_padded = format!("{} {} ", " ".repeat(10), "A".repeat(MAX_TEXT_V1));
    assert_eq!(
        claimed_s
            .resolve(
                req_id,
                eff.effect_id,
                EffectOutcomeV1::Applied {
                    revision: 11,
                    label: &too_long_padded,
                },
            )
            .unwrap_err(),
        SessionErrorV1::Malformed
    );
    let (recovered_s, recovered_reply) = claimed_s
        .resolve(
            req_id,
            eff.effect_id,
            EffectOutcomeV1::Applied {
                revision: 11,
                label: "HandleCurve Recovered",
            },
        )
        .unwrap();
    assert_eq!(recovered_reply.transition, TransitionV1::Done);
    assert_eq!(
        recovered_reply.message,
        "Created HandleCurve Recovered (C1 cubic NURBS)"
    );
    assert!(recovered_s.is_finished());
}

#[test]
fn c_abi_maybe_uninit_capacity_retry_and_ok_for_session_and_packet() {
    let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut scope = SessionScope::new();
    let cfg = HandleCurveSessionConfigV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveSessionConfigV1>() as u32,
        auto_close: 0,
        persistent_close: 0,
        reserved_u8: [0; 2],
        reserved: 0,
        document_revision: 41,
        auto_close_tol: 0.01,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };

    // 1. Create with MaybeUninit outputs and too-small prompt buffer -> CAPACITY, no session leaked.
    let before_count = hc_session_count_v1();
    let mut handle_uninit = MaybeUninit::<HandleCurveSessionHandleV1>::uninit();
    let mut reply_uninit = MaybeUninit::<HandleCurveReplyRecordV1>::uninit();
    let mut prompt_len_uninit = MaybeUninit::<usize>::uninit();
    let mut msg_len_uninit = MaybeUninit::<usize>::uninit();
    let mut tiny_prompt = [MaybeUninit::<u8>::uninit(); 4];
    let mut tiny_msg = [MaybeUninit::<u8>::uninit(); 4];

    let rc = unsafe {
        hc_session_create_v1(
            &cfg,
            handle_uninit.as_mut_ptr(),
            reply_uninit.as_mut_ptr(),
            tiny_prompt.as_mut_ptr().cast::<u8>(),
            tiny_prompt.len(),
            prompt_len_uninit.as_mut_ptr(),
            tiny_msg.as_mut_ptr().cast::<u8>(),
            tiny_msg.len(),
            msg_len_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc, CAPACITY);
    assert_eq!(hc_session_count_v1(), before_count);
    let needed_prompt = unsafe { prompt_len_uninit.assume_init() };
    let needed_msg = unsafe { msg_len_uninit.assume_init() };
    assert!(needed_prompt > 4);
    assert_eq!(needed_msg, 0);

    // Retry create with exact capacity using fresh MaybeUninit outputs -> OK.
    let mut prompt_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); needed_prompt];
    let mut msg_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); 256];
    let rc = unsafe {
        hc_session_create_v1(
            &cfg,
            handle_uninit.as_mut_ptr(),
            reply_uninit.as_mut_ptr(),
            prompt_buf.as_mut_ptr().cast::<u8>(),
            prompt_buf.len(),
            prompt_len_uninit.as_mut_ptr(),
            msg_buf.as_mut_ptr().cast::<u8>(),
            msg_buf.len(),
            msg_len_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc, OK);
    let handle = unsafe { handle_uninit.assume_init() };
    scope.track(handle);
    let r0 = unsafe { reply_uninit.assume_init() };
    assert_eq!(r0.transition, TRANSITION_PROMPT_V1);
    assert_eq!(r0.action, RETURNED_ACTION_PROMPT_V1);
    assert_eq!(hc_session_count_v1(), before_count + 1);

    // Feed 2 pairs + Sharp; test feed CAPACITY retry does NOT advance request watermark.
    let feed_pt =
        |req: u64, pt: [f64; 3], cap: usize| -> (i32, Option<HandleCurveReplyRecordV1>, usize) {
            let inp = HandleCurveInputRecordV1 {
                version: ABI_VERSION,
                size: size_of::<HandleCurveInputRecordV1>() as u32,
                kind: INPUT_POINT,
                reserved: 0,
                request_id: req,
                document_revision: 41,
                point: pt,
                text: std::ptr::null(),
                text_len: 0,
                model_unit: std::ptr::null(),
                model_unit_len: 0,
                cplane_origin: [0.0; 3],
                cplane_xaxis: [1.0, 0.0, 0.0],
                cplane_yaxis: [0.0, 1.0, 0.0],
                cplane_zaxis: [0.0, 0.0, 1.0],
            };
            let mut r_uninit = MaybeUninit::<HandleCurveReplyRecordV1>::uninit();
            let mut p_len = MaybeUninit::<usize>::uninit();
            let mut m_len = MaybeUninit::<usize>::uninit();
            let mut p_vec: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); cap];
            let mut m_vec: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); cap];
            let st = unsafe {
                hc_session_feed_v1(
                    handle,
                    &inp,
                    r_uninit.as_mut_ptr(),
                    if cap == 0 {
                        std::ptr::null_mut()
                    } else {
                        p_vec.as_mut_ptr().cast::<u8>()
                    },
                    cap,
                    p_len.as_mut_ptr(),
                    if cap == 0 {
                        std::ptr::null_mut()
                    } else {
                        m_vec.as_mut_ptr().cast::<u8>()
                    },
                    cap,
                    m_len.as_mut_ptr(),
                )
            };
            if st == OK {
                (st, Some(unsafe { r_uninit.assume_init() }), unsafe {
                    p_len.assume_init()
                })
            } else if st == CAPACITY {
                (st, None, unsafe { p_len.assume_init() })
            } else {
                (st, None, 0)
            }
        };

    let (st_cap, _, req_cap) = feed_pt(1, [0.0, 0.0, 0.0], 2);
    assert_eq!(st_cap, CAPACITY);
    assert!(req_cap > 2);
    // Retry SAME request_id=1 with sufficient buffer -> OK (state did not advance on CAPACITY).
    let (st_ok, r1, _) = feed_pt(1, [0.0, 0.0, 0.0], 256);
    assert_eq!(st_ok, OK);
    assert_eq!(r1.unwrap().request_id, 1);

    assert_eq!(feed_pt(2, [1.0, 2.0, 0.0], 256).0, OK);
    assert_eq!(feed_pt(3, [4.0, 0.0, 0.0], 256).0, OK);
    assert_eq!(feed_pt(4, [4.0, -2.0, 0.0], 256).0, OK);

    // State snapshot MaybeUninit CAPACITY + OK.
    let mut state_uninit = MaybeUninit::<HandleCurveStateSnapshotRecordV1>::uninit();
    let mut pair_count_uninit = MaybeUninit::<u32>::uninit();
    let mut one_pair = [MaybeUninit::<HandleCurveAnchorPairV1>::uninit(); 1];
    let st_state_cap = unsafe {
        hc_session_state_v1(
            handle,
            state_uninit.as_mut_ptr(),
            one_pair.as_mut_ptr().cast::<HandleCurveAnchorPairV1>(),
            1,
            pair_count_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(st_state_cap, CAPACITY);
    assert_eq!(unsafe { pair_count_uninit.assume_init() }, 2);

    let mut two_pairs = [MaybeUninit::<HandleCurveAnchorPairV1>::uninit(); 2];
    let st_state_ok = unsafe {
        hc_session_state_v1(
            handle,
            state_uninit.as_mut_ptr(),
            two_pairs.as_mut_ptr().cast::<HandleCurveAnchorPairV1>(),
            2,
            pair_count_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(st_state_ok, OK);
    let snap = unsafe { state_uninit.assume_init() };
    assert_eq!(snap.pair_count, 2);
    assert_eq!(snap.can_close, 1);

    // Feed Sharp (req 5) -> Effect with seam_mode == 2.
    let sharp_bytes = b"Sharp";
    let sharp_inp = HandleCurveInputRecordV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveInputRecordV1>() as u32,
        kind: INPUT_TEXT,
        reserved: 0,
        request_id: 5,
        document_revision: 41,
        point: [0.0; 3],
        text: sharp_bytes.as_ptr(),
        text_len: sharp_bytes.len(),
        model_unit: std::ptr::null(),
        model_unit_len: 0,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    let rc_sharp = unsafe {
        hc_session_feed_v1(
            handle,
            &sharp_inp,
            reply_uninit.as_mut_ptr(),
            prompt_buf.as_mut_ptr().cast::<u8>(),
            prompt_buf.len(),
            prompt_len_uninit.as_mut_ptr(),
            msg_buf.as_mut_ptr().cast::<u8>(),
            msg_buf.len(),
            msg_len_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc_sharp, OK);
    let r_sharp = unsafe { reply_uninit.assume_init() };
    assert_eq!(r_sharp.transition, TRANSITION_EFFECT_V1);
    assert_eq!(r_sharp.seam_mode, SEAM_SHARP_CLOSED_V1);

    // Claim packet MaybeUninit CAPACITY -> must NOT consume claim, retry OK succeeds!
    let claim_req = HandleCurveClaimRequestV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveClaimRequestV1>() as u32,
        reserved: 0,
        reserved2: 0,
        request_id: 5,
        effect_id: r_sharp.effect_id,
        document_revision: 41,
    };
    let mut pkt_uninit = MaybeUninit::<HandleCurvePacketHeaderV1>::uninit();
    let mut pkt_count_uninit = MaybeUninit::<u32>::uninit();
    let rc_claim_cap = unsafe {
        hc_session_claim_packet_v1(
            handle,
            &claim_req,
            pkt_uninit.as_mut_ptr(),
            one_pair.as_mut_ptr().cast::<HandleCurveAnchorPairV1>(),
            1,
            pkt_count_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc_claim_cap, CAPACITY);
    assert_eq!(unsafe { pkt_count_uninit.assume_init() }, 2);

    let mut claim_pairs = [MaybeUninit::<HandleCurveAnchorPairV1>::uninit(); 2];
    let rc_claim_ok = unsafe {
        hc_session_claim_packet_v1(
            handle,
            &claim_req,
            pkt_uninit.as_mut_ptr(),
            claim_pairs.as_mut_ptr().cast::<HandleCurveAnchorPairV1>(),
            2,
            pkt_count_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc_claim_ok, OK);
    let pkt = unsafe { pkt_uninit.assume_init() };
    assert_eq!(pkt.version, ABI_VERSION);
    assert_eq!(pkt.size, size_of::<HandleCurvePacketHeaderV1>() as u32);
    assert_eq!(pkt.family_op, OP_BUILD_HANDLE_CURVE_V1);
    assert_eq!(pkt.seam_mode, SEAM_SHARP_CLOSED_V1);
    assert_eq!(pkt.pair_count, 2);
    let p0 = unsafe { claim_pairs[0].assume_init() };
    let p1 = unsafe { claim_pairs[1].assume_init() };
    assert_eq!(p0.anchor, [0.0, 0.0, 0.0]);
    assert_eq!(p0.handle, [1.0, 2.0, 0.0]);
    assert_eq!(p1.anchor, [4.0, 0.0, 0.0]);
    assert_eq!(p1.handle, [4.0, -2.0, 0.0]);

    // Second claim is DUPLICATE.
    let rc_dup = unsafe {
        hc_session_claim_packet_v1(
            handle,
            &claim_req,
            pkt_uninit.as_mut_ptr(),
            two_pairs.as_mut_ptr().cast::<HandleCurveAnchorPairV1>(),
            2,
            pkt_count_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc_dup, DUPLICATE);

    // Resolve Applied -> OK, then second resolve -> DUPLICATE, then destroy -> OK & STALE.
    let label = b"Curve 01";
    let res = HandleCurveEffectResultV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveEffectResultV1>() as u32,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        request_id: 5,
        effect_id: r_sharp.effect_id,
        document_revision: 42,
        text: label.as_ptr(),
        text_len: label.len(),
    };
    assert_eq!(
        unsafe {
            hc_session_resolve_v1(
                handle,
                &res,
                reply_uninit.as_mut_ptr(),
                prompt_buf.as_mut_ptr().cast::<u8>(),
                prompt_buf.len(),
                prompt_len_uninit.as_mut_ptr(),
                msg_buf.as_mut_ptr().cast::<u8>(),
                msg_buf.len(),
                msg_len_uninit.as_mut_ptr(),
            )
        },
        OK
    );
    let r_done = unsafe { reply_uninit.assume_init() };
    assert_eq!(r_done.transition, TRANSITION_DONE_V1);
    let mlen = unsafe { msg_len_uninit.assume_init() };
    let msg_bytes: Vec<u8> = msg_buf[..mlen]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(
        std::str::from_utf8(&msg_bytes).unwrap(),
        "Created Curve 01 (sharp closed cubic NURBS)"
    );
    assert_eq!(
        unsafe {
            hc_session_resolve_v1(
                handle,
                &res,
                reply_uninit.as_mut_ptr(),
                prompt_buf.as_mut_ptr().cast::<u8>(),
                prompt_buf.len(),
                prompt_len_uninit.as_mut_ptr(),
                msg_buf.as_mut_ptr().cast::<u8>(),
                msg_buf.len(),
                msg_len_uninit.as_mut_ptr(),
            )
        },
        DUPLICATE
    );
    let mismatched_res = HandleCurveEffectResultV1 {
        request_id: 99,
        ..res
    };
    assert_eq!(
        unsafe {
            hc_session_resolve_v1(
                handle,
                &mismatched_res,
                reply_uninit.as_mut_ptr(),
                prompt_buf.as_mut_ptr().cast::<u8>(),
                prompt_buf.len(),
                prompt_len_uninit.as_mut_ptr(),
                msg_buf.as_mut_ptr().cast::<u8>(),
                msg_buf.len(),
                msg_len_uninit.as_mut_ptr(),
            )
        },
        STALE_V1
    );
    // Feeding a finished (Done) session returns CLOSED.
    let done_inp = HandleCurveInputRecordV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveInputRecordV1>() as u32,
        kind: INPUT_ENTER,
        reserved: 0,
        request_id: 6,
        document_revision: 42,
        point: [0.0; 3],
        text: std::ptr::null(),
        text_len: 0,
        model_unit: std::ptr::null(),
        model_unit_len: 0,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &done_inp,
                reply_uninit.as_mut_ptr(),
                prompt_buf.as_mut_ptr().cast::<u8>(),
                prompt_buf.len(),
                prompt_len_uninit.as_mut_ptr(),
                msg_buf.as_mut_ptr().cast::<u8>(),
                msg_buf.len(),
                msg_len_uninit.as_mut_ptr(),
            )
        },
        CLOSED
    );
    scope.forget(handle);
    assert_eq!(hc_session_destroy_v1(handle), OK);
    assert_eq!(hc_session_destroy_v1(handle), STALE_V1);
    assert_eq!(hc_session_count_v1(), before_count);
}

#[test]
fn c_abi_rejects_null_misaligned_overlapping_bad_version_and_protocol_errors() {
    let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut scope = SessionScope::new();
    let mut handle = HandleCurveSessionHandleV1::default();
    let mut reply = MaybeUninit::<HandleCurveReplyRecordV1>::uninit();
    let mut p_len = 0usize;
    let mut m_len = 0usize;
    let mut p_buf = [0u8; 256];
    let mut m_buf = [0u8; 256];

    // 1. Bad version / size / reserved / null / overlap on create.
    let bad_ver = HandleCurveSessionConfigV1 {
        version: 2,
        size: size_of::<HandleCurveSessionConfigV1>() as u32,
        auto_close: 0,
        persistent_close: 0,
        reserved_u8: [0; 2],
        reserved: 0,
        document_revision: 0,
        auto_close_tol: 0.01,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &bad_ver,
                &mut handle,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        VERSION_MISMATCH
    );
    let mut bad_size = bad_ver;
    bad_size.version = ABI_VERSION;
    bad_size.size -= 1;
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &bad_size,
                &mut handle,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );
    // Self-overlap: prompt and message point to same buffer.
    let good_cfg = HandleCurveSessionConfigV1 {
        size: size_of::<HandleCurveSessionConfigV1>() as u32,
        ..bad_size
    };
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &good_cfg,
                &mut handle,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );
    // Misaligned out_session pointer.
    let mut raw_bytes = [0u64; 4];
    let misaligned_session =
        unsafe { raw_bytes.as_mut_ptr().cast::<u8>().add(1) }.cast::<HandleCurveSessionHandleV1>();
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &good_cfg,
                misaligned_session,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );
    // Null out_reply.
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &good_cfg,
                &mut handle,
                std::ptr::null_mut(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );

    // Create valid session to test request ordering, busy, stale, overlap on claim/feed.
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &good_cfg,
                &mut handle,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    scope.track(handle);

    // Input text buffer overlapping out_message -> MALFORMED.
    m_buf[..5].copy_from_slice(b"0,0,0");
    let overlap_inp = HandleCurveInputRecordV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveInputRecordV1>() as u32,
        kind: INPUT_TEXT,
        reserved: 0,
        request_id: 1,
        document_revision: 0,
        point: [0.0; 3],
        text: m_buf.as_ptr(),
        text_len: 5,
        model_unit: std::ptr::null(),
        model_unit_len: 0,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &overlap_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );

    // Feed valid points at rev 5, then test stale rev 4, duplicate req, out-of-order req.
    let mut pt_inp = HandleCurveInputRecordV1 {
        kind: INPUT_POINT,
        text: std::ptr::null(),
        text_len: 0,
        request_id: 1,
        document_revision: 5,
        point: [0.0, 0.0, 0.0],
        ..overlap_inp
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    pt_inp.request_id = 1;
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        DUPLICATE
    );
    pt_inp.request_id = 2;
    pt_inp.document_revision = 4;
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        STALE_V1
    );
    pt_inp.document_revision = 5;
    pt_inp.point = [1.0, 0.0, 0.0];
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    pt_inp.request_id = 1;
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OUT_OF_ORDER
    );

    // Complete pair 2 and issue Enter -> Effect -> BUSY on Cancel -> destroy abandons effect.
    pt_inp.request_id = 3;
    pt_inp.point = [3.0, 0.0, 0.0];
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    pt_inp.request_id = 4;
    pt_inp.point = [4.0, 0.0, 0.0];
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &pt_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    let enter_inp = HandleCurveInputRecordV1 {
        kind: INPUT_ENTER,
        request_id: 5,
        point: [0.0; 3],
        ..pt_inp
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &enter_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    let cancel_inp = HandleCurveInputRecordV1 {
        kind: INPUT_CANCEL,
        request_id: 6,
        ..enter_inp
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &cancel_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        BUSY
    );

    // Invalid Applied revision (must be > 5) and invalid Cancelled text (must be empty).
    let eff_id = unsafe { reply.assume_init() }.effect_id;
    let bad_applied = HandleCurveEffectResultV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveEffectResultV1>() as u32,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        request_id: 5,
        effect_id: eff_id,
        document_revision: 5,
        text: b"C1".as_ptr(),
        text_len: 2,
    };
    assert_eq!(
        unsafe {
            hc_session_resolve_v1(
                handle,
                &bad_applied,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );
    let bad_cancel = HandleCurveEffectResultV1 {
        outcome: OUTCOME_CANCELLED,
        text: b"nonempty".as_ptr(),
        text_len: 8,
        ..bad_applied
    };
    assert_eq!(
        unsafe {
            hc_session_resolve_v1(
                handle,
                &bad_cancel,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );

    // Also test valid Failed acknowledgement at base revision 5.
    let fail_res = HandleCurveEffectResultV1 {
        outcome: OUTCOME_FAILED,
        text: b"kernel refused".as_ptr(),
        text_len: 14,
        ..bad_applied
    };
    assert_eq!(
        unsafe {
            hc_session_resolve_v1(
                handle,
                &fail_res,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    assert_eq!(
        unsafe { reply.assume_init() }.transition,
        TRANSITION_FAILED_V1
    );

    scope.destroy_all();
}

#[test]
fn c_abi_enforces_session_table_limit_and_pair_bound() {
    let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut scope = SessionScope::new();
    let cfg = HandleCurveSessionConfigV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveSessionConfigV1>() as u32,
        auto_close: 0,
        persistent_close: 0,
        reserved_u8: [0; 2],
        reserved: 0,
        document_revision: 1,
        auto_close_tol: 0.01,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    let mut reply = MaybeUninit::<HandleCurveReplyRecordV1>::uninit();
    let mut p_len = 0usize;
    let mut m_len = 0usize;
    let mut p_buf = [0u8; 256];
    let mut m_buf = [0u8; 256];

    for _ in 0..SESSIONS {
        let mut h = HandleCurveSessionHandleV1::default();
        let rc = unsafe {
            hc_session_create_v1(
                &cfg,
                &mut h,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        };
        assert_eq!(rc, OK);
        scope.track(h);
    }
    let mut overflow_h = HandleCurveSessionHandleV1::default();
    let rc_lim = unsafe {
        hc_session_create_v1(
            &cfg,
            &mut overflow_h,
            reply.as_mut_ptr(),
            p_buf.as_mut_ptr(),
            p_buf.len(),
            &mut p_len,
            m_buf.as_mut_ptr(),
            m_buf.len(),
            &mut m_len,
        )
    };
    assert_eq!(rc_lim, LIMIT);
    scope.destroy_all();

    // Exercise the MAX_PAIRS_V1 (50,000) bound directly on HandleCurvePacketV1.
    assert_eq!(MAX_PAIRS_V1, 50_000);
    let make_pairs = |n: usize| -> Vec<AnchorHandle> {
        (0..n)
            .map(|i| {
                let x = i as f64 * 2.0;
                AnchorHandle {
                    anchor: [x, 0.0, 0.0],
                    handle: [x + 1.0, 0.0, 0.0],
                }
            })
            .collect()
    };
    let pkt_at_limit = HandleCurvePacketV1 {
        version: ABI_VERSION,
        family_op: OP_BUILD_HANDLE_CURVE_V1,
        seam_mode: SeamMode::Open,
        request_id: 1,
        effect_id: 1,
        document_revision: 1,
        auto_close: false,
        persistent_close: false,
        auto_close_tol: DEFAULT_AUTO_CLOSE_TOL,
        pairs: make_pairs(MAX_PAIRS_V1),
    };
    let net_at_limit = pkt_at_limit
        .build_exact_control_net()
        .expect("50,000 pairs must succeed");
    assert_eq!(net_at_limit.span_count, MAX_PAIRS_V1 - 1);
    assert!(pkt_at_limit.plan_exact_curve().is_ok());

    let mut pkt_over_limit = pkt_at_limit;
    pkt_over_limit.pairs.push(AnchorHandle {
        anchor: [100_000.0, 0.0, 0.0],
        handle: [100_001.0, 0.0, 0.0],
    });
    assert_eq!(
        pkt_over_limit.build_exact_control_net().unwrap_err(),
        SpecError::TooManyPairs
    );
    assert_eq!(
        pkt_over_limit.plan_exact_curve().unwrap_err(),
        HandleCurveError::InvalidCount
    );
}

#[test]
fn c_abi_honors_model_unit_and_rejects_malformed_model_unit() {
    let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut scope = SessionScope::new();
    let cfg = HandleCurveSessionConfigV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveSessionConfigV1>() as u32,
        auto_close: 0,
        persistent_close: 0,
        reserved_u8: [0; 2],
        reserved: 0,
        document_revision: 1,
        auto_close_tol: 0.01,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    let mut handle = HandleCurveSessionHandleV1::default();
    let mut reply = MaybeUninit::<HandleCurveReplyRecordV1>::uninit();
    let mut p_len = 0usize;
    let mut m_len = 0usize;
    let mut p_buf = [0u8; 256];
    let mut m_buf = [0u8; 256];
    assert_eq!(
        unsafe {
            hc_session_create_v1(
                &cfg,
                &mut handle,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    scope.track(handle);

    // Invalid model units (empty non-null, NUL-containing, or overlapping out_message) -> MALFORMED.
    let empty_unit = b"";
    let bad_empty_inp = HandleCurveInputRecordV1 {
        version: ABI_VERSION,
        size: size_of::<HandleCurveInputRecordV1>() as u32,
        kind: INPUT_TEXT,
        reserved: 0,
        request_id: 1,
        document_revision: 1,
        point: [0.0; 3],
        text: b"1in,0".as_ptr(),
        text_len: 5,
        model_unit: empty_unit.as_ptr(),
        model_unit_len: 0,
        cplane_origin: [0.0; 3],
        cplane_xaxis: [1.0, 0.0, 0.0],
        cplane_yaxis: [0.0, 1.0, 0.0],
        cplane_zaxis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &bad_empty_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );
    let nul_unit = b"Inches\0";
    let bad_nul_inp = HandleCurveInputRecordV1 {
        model_unit: nul_unit.as_ptr(),
        model_unit_len: nul_unit.len(),
        ..bad_empty_inp
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &bad_nul_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );
    m_buf[..6].copy_from_slice(b"Inches");
    let overlap_unit_inp = HandleCurveInputRecordV1 {
        model_unit: m_buf.as_ptr(),
        model_unit_len: 6,
        ..bad_empty_inp
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &overlap_unit_inp,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        MALFORMED
    );

    // Valid "Inches" unit: "1in,0" must resolve to [1.0, 0.0, 0.0] (not 25.4).
    let inches = b"Inches";
    let in_anchor = HandleCurveInputRecordV1 {
        request_id: 1,
        text: b"1in,0".as_ptr(),
        text_len: 5,
        model_unit: inches.as_ptr(),
        model_unit_len: inches.len(),
        ..bad_empty_inp
    };
    assert_eq!(
        unsafe {
            hc_session_feed_v1(
                handle,
                &in_anchor,
                reply.as_mut_ptr(),
                p_buf.as_mut_ptr(),
                p_buf.len(),
                &mut p_len,
                m_buf.as_mut_ptr(),
                m_buf.len(),
                &mut m_len,
            )
        },
        OK
    );
    let mut state = MaybeUninit::<HandleCurveStateSnapshotRecordV1>::uninit();
    let mut pair_count = MaybeUninit::<u32>::uninit();
    assert_eq!(
        unsafe {
            hc_session_state_v1(
                handle,
                state.as_mut_ptr(),
                std::ptr::null_mut(),
                0,
                pair_count.as_mut_ptr(),
            )
        },
        OK
    );
    let snap = unsafe { state.assume_init() };
    assert_eq!(snap.has_pending_anchor, 1);
    assert!(dist3(snap.pending_anchor, [1.0, 0.0, 0.0]) < 1e-12);
    scope.destroy_all();
}
