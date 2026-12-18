//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `match_curve_direction_v1` (#701).
//!
//! Exercises the real `Session` producer, typed `MatchCurveDirectionPacketV1`, `ExactCurveConsumerV1`
//! atomic preflight/rollback contract, and C-ABI `MaybeUninit` / overlap / capacity entry points.

use narwhal_command_core::match_curve_direction_v1::*;
use narwhal_command_core::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, LIMIT, MALFORMED, OK, OUT_OF_ORDER, STALE,
    VERSION_MISMATCH,
};
use narwhal_pure_core::detmath::DetMath;
use std::collections::BTreeMap;
use std::mem::{size_of, MaybeUninit};

const DOC_A: [u8; 16] = [0x11; 16];
const DOC_B: [u8; 16] = [0x22; 16];
const SESSION_1: u64 = 101;
const SESSION_2: u64 = 202;

fn oid(tag: u8) -> ObjectIdV1 {
    let mut id = [0u8; 16];
    id[0] = tag;
    id[15] = tag;
    id
}

fn corr(session_id: u64, request_id: u64, doc: DocumentIdV1, rev: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: doc,
        document_revision: rev,
    }
}

fn sample_line(from: Point3, to: Point3) -> Vec<Point3> {
    (0..=8)
        .map(|i| {
            let t = f64::from(i) / 8.0;
            [
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
                from[2] + (to[2] - from[2]) * t,
            ]
        })
        .collect()
}

fn sample_circle(ccw: bool, cx: f64, radius: f64) -> Vec<Point3> {
    (0..32)
        .map(|i| {
            let a = std::f64::consts::TAU * f64::from(i) / 32.0;
            let a = if ccw { a } else { -a };
            [cx + radius * a.dcos(), radius * a.dsin(), 0.0]
        })
        .collect()
}

#[derive(Clone, Debug)]
struct ExactCurveRecord {
    id: ObjectIdV1,
    revision: u64,
    name: String,
    kind: GeometryKindV1,
    closed: bool,
    points: Vec<Point3>,
    is_display_proxy: bool,
    has_master: bool,
    flip_refusal: Option<String>,
}

#[derive(Clone, Debug)]
struct UndoEntry {
    command: String,
    objects: BTreeMap<ObjectIdV1, ExactCurveRecord>,
    revision: u64,
}

struct ExactDoc {
    revision: u64,
    objects: BTreeMap<ObjectIdV1, ExactCurveRecord>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    staged_allocations: usize,
    active_staged_ids: Vec<ObjectIdV1>,
    fail_on_target_id: Option<ObjectIdV1>,
    unrelated_observer_tag: String,
}

impl ExactDoc {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            staged_allocations: 0,
            active_staged_ids: Vec::new(),
            fail_on_target_id: None,
            unrelated_observer_tag: "initial".into(),
        }
    }

    fn insert_open_line(&mut self, id: ObjectIdV1, name: &str, from: Point3, to: Point3) {
        self.objects.insert(
            id,
            ExactCurveRecord {
                id,
                revision: self.revision,
                name: name.to_owned(),
                kind: GeometryKindV1::Curve,
                closed: false,
                points: sample_line(from, to),
                is_display_proxy: false,
                has_master: false,
                flip_refusal: None,
            },
        );
    }

    fn insert_circle(&mut self, id: ObjectIdV1, name: &str, ccw: bool, cx: f64, radius: f64) {
        self.objects.insert(
            id,
            ExactCurveRecord {
                id,
                revision: self.revision,
                name: name.to_owned(),
                kind: GeometryKindV1::Curve,
                closed: true,
                points: sample_circle(ccw, cx, radius),
                is_display_proxy: false,
                has_master: false,
                flip_refusal: None,
            },
        );
    }

    fn endpoints(&self, id: ObjectIdV1) -> (Point3, Point3) {
        let rec = self.objects.get(&id).expect("curve must exist");
        (*rec.points.first().unwrap(), *rec.points.last().unwrap())
    }

    fn resolve_candidate(&self, name: &str) -> CurveCandidateV1 {
        let found = self
            .objects
            .values()
            .find(|r| r.name.eq_ignore_ascii_case(name));
        match found {
            Some(r) => CurveCandidateV1 {
                object_id: r.id,
                revision: r.revision,
                name: r.name.clone(),
                found: true,
                geometry_kind: r.kind,
                is_display_proxy: r.is_display_proxy,
                has_master: r.has_master,
                flip_refusal: r.flip_refusal.clone(),
                samples: (r.kind == GeometryKindV1::Curve && !r.is_display_proxy).then(|| {
                    CurveSampleSetV1 {
                        closed: r.closed,
                        points: r.points.clone(),
                    }
                }),
            },
            None => CurveCandidateV1 {
                object_id: [0u8; 16],
                revision: 0,
                name: name.to_owned(),
                found: false,
                geometry_kind: GeometryKindV1::Other,
                is_display_proxy: false,
                has_master: false,
                flip_refusal: None,
                samples: None,
            },
        }
    }

    fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(UndoEntry {
            command: entry.command,
            objects: self.objects.clone(),
            revision: self.revision,
        });
        self.objects = entry.objects;
        self.revision += 1;
        true
    }

    fn redo(&mut self) -> bool {
        let Some(entry) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(UndoEntry {
            command: entry.command,
            objects: self.objects.clone(),
            revision: self.revision,
        });
        self.objects = entry.objects;
        self.revision += 1;
        true
    }
}

struct StagedCurveFlip {
    id: ObjectIdV1,
    reversed_points: Vec<Point3>,
}

impl ExactCurveConsumerV1 for ExactDoc {
    type StagedToken = StagedCurveFlip;

    fn document_revision(&self) -> u64 {
        self.revision
    }

    fn preflight_stage_reverse(
        &mut self,
        object_id: ObjectIdV1,
        expected_revision: u64,
        expected_name: &str,
    ) -> Result<Self::StagedToken, String> {
        if self.fail_on_target_id == Some(object_id) {
            return Err(format!(
                "{expected_name}: injected final-target consumer failure"
            ));
        }
        let rec = self
            .objects
            .get(&object_id)
            .ok_or_else(|| format!("{expected_name}: object id missing"))?;
        if rec.revision != expected_revision {
            return Err(format!(
                "{expected_name}: stale revision (expected {expected_revision}, got {})",
                rec.revision
            ));
        }
        if rec.is_display_proxy || rec.kind != GeometryKindV1::Curve {
            return Err(format!("{expected_name}: not an exact curve"));
        }
        if rec.has_master {
            return Err(format!("{expected_name}: {MSG_MASTER_REFUSAL_SUFFIX}"));
        }
        self.staged_allocations += 1;
        self.active_staged_ids.push(object_id);
        let mut reversed_points = rec.points.clone();
        if rec.closed {
            // Preserve start seam while reversing loop orientation.
            if reversed_points.len() > 1 {
                reversed_points[1..].reverse();
            }
        } else {
            reversed_points.reverse();
        }
        Ok(StagedCurveFlip {
            id: object_id,
            reversed_points,
        })
    }

    fn rollback_staged(&mut self, staged: Vec<Self::StagedToken>) {
        for item in staged {
            self.active_staged_ids.retain(|id| *id != item.id);
            self.staged_allocations = self.staged_allocations.saturating_sub(1);
        }
    }

    fn commit_staged(
        &mut self,
        command_name: &str,
        staged: Vec<Self::StagedToken>,
    ) -> Result<(u64, Vec<ObjectIdV1>), String> {
        if staged.is_empty() {
            return Ok((self.revision, Vec::new()));
        }
        self.undo_stack.push(UndoEntry {
            command: command_name.to_owned(),
            objects: self.objects.clone(),
            revision: self.revision,
        });
        self.redo_stack.clear();
        self.revision += 1;
        let mut reversed_ids = Vec::with_capacity(staged.len());
        for item in staged {
            let rec = self
                .objects
                .get_mut(&item.id)
                .ok_or_else(|| "staged object vanished before commit".to_owned())?;
            rec.points = item.reversed_points;
            rec.revision = self.revision;
            reversed_ids.push(item.id);
        }
        self.active_staged_ids.clear();
        self.staged_allocations = 0;
        Ok((self.revision, reversed_ids))
    }
}

fn drive_interactive(
    doc: &mut ExactDoc,
    reference_name: &str,
    target_names: &[&str],
) -> StepReplyV1 {
    let mut req = 1u64;
    let (mut session, begin_reply) = Session::begin(BeginInputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, req, DOC_A, doc.revision),
        options: MatchCrvDirOptionsV1::default(),
    })
    .expect("begin session");
    assert_eq!(
        begin_reply.outcome,
        StepOutcomeV1::Prompt {
            step: StepKindV1::SelectReference,
            prompt: "Select curve to match:".into(),
            message: None,
            clear_selection: false,
        }
    );

    req += 1;
    let ref_reply = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, req, DOC_A, doc.revision),
            value: InputValueV1::Text {
                text: reference_name.to_owned(),
            },
        })
        .expect("feed reference");
    assert_eq!(
        ref_reply.outcome,
        StepOutcomeV1::Prompt {
            step: StepKindV1::SelectTargets,
            prompt: "Select curves to change:".into(),
            message: None,
            clear_selection: true,
        }
    );

    for (idx, name) in target_names.iter().enumerate() {
        req += 1;
        let step = session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: corr(SESSION_1, req, DOC_A, doc.revision),
                value: InputValueV1::Text {
                    text: (*name).to_owned(),
                },
            })
            .expect("feed target name");
        assert_eq!(
            step.outcome,
            StepOutcomeV1::Prompt {
                step: StepKindV1::SelectTargets,
                prompt: "Select curves to change:".into(),
                message: Some(format!(
                    "{name} added ({} so far) -- press Enter when done",
                    idx + 1
                )),
                clear_selection: false,
            }
        );
    }

    req += 1;
    let confirm = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, req, DOC_A, doc.revision),
            value: InputValueV1::Enter {
                selection: Vec::new(),
            },
        })
        .expect("confirm targets");

    let svc_req = match confirm.outcome {
        StepOutcomeV1::AwaitResolution { request } => request,
        other => panic!("expected AwaitResolution, got {other:?}"),
    };
    assert_eq!(svc_req.reference_name, reference_name);
    let expected_names: Vec<String> = target_names.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(svc_req.target_names, expected_names);

    let ref_candidate = doc.resolve_candidate(&svc_req.reference_name);
    let tgt_candidates: Vec<CurveCandidateV1> = svc_req
        .target_names
        .iter()
        .map(|n| doc.resolve_candidate(n))
        .collect();

    req += 1;
    let resolved_reply = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, req, DOC_A, doc.revision),
            value: InputValueV1::CurvesResolved {
                service_correlation: svc_req.service_correlation,
                reference: ref_candidate,
                targets: tgt_candidates,
            },
        })
        .expect("feed resolved curves");

    match resolved_reply.outcome {
        StepOutcomeV1::AwaitEffect {
            effect_id,
            base_revision,
            ..
        } => {
            let claimed = session
                .claim(req, effect_id, base_revision)
                .expect("claim packet");
            let outcome = apply_packet_atomically(&claimed, doc);
            session.resolve(outcome).expect("resolve effect")
        }
        _ => resolved_reply,
    }
}

#[test]
fn literal_open_target_reverses_with_single_undo_and_redo() {
    let mut doc = ExactDoc::new(10);
    let ref_id = oid(1);
    let tgt_id = oid(2);
    doc.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc.insert_open_line(tgt_id, "Tgt", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);

    let final_reply = drive_interactive(&mut doc, "Ref", &["Tgt"]);
    assert_eq!(
        final_reply.outcome,
        StepOutcomeV1::Completed {
            message: "MatchCrvDir: 1 curve reversed, 0 already matching".into(),
        }
    );
    assert_eq!(doc.endpoints(ref_id), ([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]));
    assert_eq!(doc.endpoints(tgt_id), ([0.0, 2.0, 0.0], [4.0, 2.0, 0.0]));
    assert_eq!(doc.undo_stack.len(), 1);
    assert_eq!(doc.revision, 11);
    assert!(doc.objects.contains_key(&tgt_id));

    assert!(doc.undo());
    assert_eq!(doc.endpoints(tgt_id), ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]));
    assert_eq!(doc.undo_stack.len(), 0);
    assert_eq!(doc.redo_stack.len(), 1);
    let _saved_rev = doc.redo_stack.first().map(|e| e.revision);

    assert!(doc.redo());
    assert_eq!(doc.endpoints(tgt_id), ([0.0, 2.0, 0.0], [4.0, 2.0, 0.0]));
    assert!(doc.objects.contains_key(&tgt_id));
}

#[test]
fn reference_in_targets_is_skipped_and_parallel_target_is_noop() {
    // Case 1: reference included alongside opposing target -> reference skipped, target reversed.
    let mut doc = ExactDoc::new(5);
    let ref_id = oid(1);
    let opp_id = oid(2);
    doc.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc.insert_open_line(opp_id, "Opp", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);

    let reply = drive_interactive(&mut doc, "Ref", &["Opp", "ref"]);
    assert_eq!(
        reply.outcome,
        StepOutcomeV1::Completed {
            message: "MatchCrvDir: 1 curve reversed, 0 already matching".into(),
        }
    );
    assert_eq!(doc.endpoints(ref_id), ([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]));
    assert_eq!(doc.endpoints(opp_id), ([0.0, 2.0, 0.0], [4.0, 2.0, 0.0]));

    // Case 2: only the reference in targets -> skipped, no Undo history.
    let mut doc_only_ref = ExactDoc::new(5);
    doc_only_ref.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    let reply_only = drive_interactive(&mut doc_only_ref, "Ref", &["Ref"]);
    assert_eq!(
        reply_only.outcome,
        StepOutcomeV1::NoChange {
            message: MSG_NO_CURVES_TO_CHANGE.into(),
        }
    );
    assert_eq!(doc_only_ref.undo_stack.len(), 0);
    assert_eq!(doc_only_ref.revision, 5);

    // Case 3: already parallel target -> no-op, no Undo history.
    let mut doc_par = ExactDoc::new(5);
    let par_id = oid(3);
    doc_par.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc_par.insert_open_line(par_id, "Par", [0.0, 2.0, 0.0], [4.0, 2.0, 0.0]);
    let reply_par = drive_interactive(&mut doc_par, "Ref", &["Par"]);
    assert_eq!(
        reply_par.outcome,
        StepOutcomeV1::NoChange {
            message: "MatchCrvDir: 0 curves reversed, 1 already matching".into(),
        }
    );
    assert_eq!(
        doc_par.endpoints(par_id),
        ([0.0, 2.0, 0.0], [4.0, 2.0, 0.0])
    );
    assert_eq!(doc_par.undo_stack.len(), 0);
    assert_eq!(doc_par.revision, 5);
}

#[test]
fn closed_circles_reverse_by_orientation_and_near_closed_open_curves_use_mid_tangent() {
    let mut doc = ExactDoc::new(2);
    let ref_c = oid(10);
    let cw_c = oid(11);
    let ccw_c = oid(12);
    doc.insert_circle(ref_c, "RefC", true, 0.0, 2.0);
    doc.insert_circle(cw_c, "Clockwise", false, 10.0, 2.0);
    doc.insert_circle(ccw_c, "Same", true, 20.0, 2.0);

    let signed_area = |pts: &[Point3]| -> f64 {
        let n = pts.len();
        (0..n)
            .map(|i| {
                let a = pts[i];
                let b = pts[(i + 1) % n];
                a[0] * b[1] - b[0] * a[1]
            })
            .sum::<f64>()
            * 0.5
    };
    assert!(signed_area(&doc.objects[&cw_c].points) < 0.0);
    let reply = drive_interactive(&mut doc, "RefC", &["Clockwise", "Same"]);
    assert_eq!(
        reply.outcome,
        StepOutcomeV1::Completed {
            message: "MatchCrvDir: 1 curve reversed, 1 already matching".into(),
        }
    );
    assert!(signed_area(&doc.objects[&cw_c].points) > 0.0);
    assert!(signed_area(&doc.objects[&ccw_c].points) > 0.0);

    // Near-closed open "C" loops whose chords vanish fall back to mid-tangent in curve_direction.
    let c_up: Vec<Point3> = (0..=16)
        .map(|i| {
            let a = -std::f64::consts::PI + std::f64::consts::TAU * f64::from(i) / 16.0;
            [a.dcos(), a.dsin(), 0.0]
        })
        .collect();
    let c_down: Vec<Point3> = c_up.iter().rev().copied().collect();
    let mut doc2 = ExactDoc::new(1);
    doc2.objects.insert(
        oid(20),
        ExactCurveRecord {
            id: oid(20),
            revision: 1,
            name: "CUp".into(),
            kind: GeometryKindV1::Curve,
            closed: false,
            points: c_up.clone(),
            is_display_proxy: false,
            has_master: false,
            flip_refusal: None,
        },
    );
    doc2.objects.insert(
        oid(21),
        ExactCurveRecord {
            id: oid(21),
            revision: 1,
            name: "CDown".into(),
            kind: GeometryKindV1::Curve,
            closed: false,
            points: c_down,
            is_display_proxy: false,
            has_master: false,
            flip_refusal: None,
        },
    );
    let reply2 = drive_interactive(&mut doc2, "CUp", &["CDown"]);
    assert_eq!(
        reply2.outcome,
        StepOutcomeV1::Completed {
            message: "MatchCrvDir: 1 curve reversed, 0 already matching".into(),
        }
    );
    assert_eq!(doc2.objects[&oid(21)].points, c_up);
}

#[test]
fn late_invalid_target_refuses_whole_batch_without_changing_first_target_orientation() {
    // Non-curve late target after valid reverse candidate.
    let mut doc_surface = ExactDoc::new(7);
    let ref_id = oid(1);
    let t1_id = oid(2);
    let surf_id = oid(3);
    doc_surface.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc_surface.insert_open_line(t1_id, "T1", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    doc_surface.objects.insert(
        surf_id,
        ExactCurveRecord {
            id: surf_id,
            revision: 7,
            name: "Wall".into(),
            kind: GeometryKindV1::Surface,
            closed: false,
            points: Vec::new(),
            is_display_proxy: false,
            has_master: false,
            flip_refusal: None,
        },
    );

    let reply_surf = drive_interactive(&mut doc_surface, "Ref", &["T1", "Wall"]);
    assert_eq!(
        doc_surface.endpoints(t1_id),
        ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
        "late invalid target must leave first valid target orientation unchanged"
    );
    assert_eq!(doc_surface.undo_stack.len(), 0);
    assert_eq!(doc_surface.revision, 7);
    assert_eq!(
        reply_surf.outcome,
        StepOutcomeV1::Refused {
            diagnostic: "MatchCrvDir: nothing changed -- 1 refused\nWall: is not a curve -- MatchCrvDir applies to curves".into(),
        }
    );

    // Open/closed mix late target after valid reverse candidate.
    let mut doc_mix = ExactDoc::new(7);
    let loop_id = oid(4);
    doc_mix.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc_mix.insert_open_line(t1_id, "T1", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    doc_mix.insert_circle(loop_id, "Loop", true, 20.0, 2.0);

    let reply_mix = drive_interactive(&mut doc_mix, "Ref", &["T1", "Loop"]);
    assert_eq!(
        doc_mix.endpoints(t1_id),
        ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
        "open/closed mix must leave first valid target orientation unchanged"
    );
    assert_eq!(doc_mix.undo_stack.len(), 0);
    assert_eq!(
        reply_mix.outcome,
        StepOutcomeV1::Refused {
            diagnostic: "MatchCrvDir: nothing changed -- 1 refused\nLoop: an open curve cannot be matched with a closed curve".into(),
        }
    );
}

#[test]
fn master_bearing_display_proxy_and_curve_refusals_change_nothing() {
    let ref_id = oid(1);
    let t1_id = oid(2);
    let t2_id = oid(3);

    // Master-bearing target retains named refusal and blocks reversal of T1.
    let mut doc = ExactDoc::new(3);
    doc.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc.insert_open_line(t1_id, "T1", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    doc.insert_open_line(t2_id, "MasterCrv", [0.0, 3.0, 0.0], [4.0, 3.0, 0.0]);
    doc.objects.get_mut(&t2_id).unwrap().has_master = true;
    let reply = drive_interactive(&mut doc, "Ref", &["T1", "MasterCrv"]);
    assert_eq!(doc.endpoints(t1_id), ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]));
    assert_eq!(doc.undo_stack.len(), 0);
    assert_eq!(
        reply.outcome,
        StepOutcomeV1::Refused {
            diagnostic: format!(
                "MatchCrvDir: nothing changed -- 1 refused\nMasterCrv: {MSG_MASTER_REFUSAL_SUFFIX}"
            ),
        }
    );

    // Display proxy target and reference are refused by name.
    let mut doc_proxy = ExactDoc::new(3);
    doc_proxy.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc_proxy.insert_open_line(t1_id, "T1", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    doc_proxy.insert_open_line(t2_id, "Proxy", [0.0, 3.0, 0.0], [4.0, 3.0, 0.0]);
    doc_proxy.objects.get_mut(&t2_id).unwrap().is_display_proxy = true;
    let reply_proxy = drive_interactive(&mut doc_proxy, "Ref", &["T1", "Proxy"]);
    assert_eq!(
        doc_proxy.endpoints(t1_id),
        ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0])
    );
    assert_eq!(
        reply_proxy.outcome,
        StepOutcomeV1::Refused {
            diagnostic: "MatchCrvDir: nothing changed -- 1 refused\nProxy: is a display proxy -- MatchCrvDir requires exact curve geometry".into(),
        }
    );

    doc_proxy.objects.get_mut(&ref_id).unwrap().kind = GeometryKindV1::DisplayProxy;
    let reply_ref_proxy = drive_interactive(&mut doc_proxy, "Ref", &["T1"]);
    assert_eq!(
        reply_ref_proxy.outcome,
        StepOutcomeV1::Refused {
            diagnostic: "MatchCrvDir: Ref is a display proxy -- exact curve geometry is required"
                .into(),
        }
    );

    // Missing reference, non-curve reference, closed-no-plane, zero-direction.
    let mut doc_err = ExactDoc::new(1);
    doc_err.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc_err.insert_open_line(t1_id, "T1", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    assert_eq!(
        drive_interactive(&mut doc_err, "Missing", &["T1"]).outcome,
        StepOutcomeV1::Refused {
            diagnostic: "MatchCrvDir: Missing: no object by that name".into(),
        }
    );
    let dot_id = oid(4);
    doc_err.objects.insert(
        dot_id,
        ExactCurveRecord {
            id: dot_id,
            revision: 1,
            name: "Dot".into(),
            kind: GeometryKindV1::Curve,
            closed: false,
            points: vec![[1.0, 1.0, 1.0]; 5],
            is_display_proxy: false,
            has_master: false,
            flip_refusal: None,
        },
    );
    let dot_reply = drive_interactive(&mut doc_err, "Ref", &["T1", "Dot"]);
    assert_eq!(doc_err.endpoints(t1_id), ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]));
    assert!(matches!(
        dot_reply.outcome,
        StepOutcomeV1::Refused { diagnostic } if diagnostic.contains("Dot: has no direction")
    ));
}

#[test]
fn consumer_preflight_rolls_back_own_staging_without_reverting_unrelated_observer_edits() {
    let mut doc = ExactDoc::new(20);
    let ref_id = oid(1);
    let t1_id = oid(2);
    let t2_id = oid(3);
    doc.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc.insert_open_line(t1_id, "T1", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    doc.insert_open_line(t2_id, "T2", [4.0, 4.0, 0.0], [0.0, 4.0, 0.0]);

    let (mut session, _) = Session::begin(BeginInputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1, DOC_A, 20),
        options: MatchCrvDirOptionsV1::default(),
    })
    .unwrap();
    let reply = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2, DOC_A, 20),
            value: InputValueV1::ResolvedBatch {
                reference: doc.resolve_candidate("Ref"),
                targets: vec![doc.resolve_candidate("T1"), doc.resolve_candidate("T2")],
            },
        })
        .unwrap();
    let (effect_id, base_rev) = match reply.outcome {
        StepOutcomeV1::AwaitEffect {
            effect_id,
            base_revision,
            ..
        } => (effect_id, base_revision),
        other => panic!("expected AwaitEffect, got {other:?}"),
    };
    let packet = session.claim(2, effect_id, base_rev).unwrap();

    // Unrelated observer edit happens outside this action, and final target fails consumer preflight.
    doc.unrelated_observer_tag = "observer-edited".into();
    doc.fail_on_target_id = Some(t2_id);
    let outcome = apply_packet_atomically(&packet, &mut doc);
    assert!(matches!(
        outcome,
        EffectOutcomeV1::Failed {
            revision: 20,
            ref reason,
            ..
        } if reason.contains("T2: injected final-target consumer failure")
    ));
    // T1's staging was rolled back; T1 & T2 remain untouched; observer edit is preserved!
    assert_eq!(doc.staged_allocations, 0);
    assert!(doc.active_staged_ids.is_empty());
    assert_eq!(doc.endpoints(t1_id), ([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]));
    assert_eq!(doc.endpoints(t2_id), ([4.0, 4.0, 0.0], [0.0, 4.0, 0.0]));
    assert_eq!(doc.unrelated_observer_tag, "observer-edited");
    assert_eq!(doc.undo_stack.len(), 0);
    assert_eq!(doc.revision, 20);

    let resolved = session.resolve(outcome).unwrap();
    assert_eq!(
        resolved.outcome,
        StepOutcomeV1::Failed {
            message: "Error: T2: injected final-target consumer failure".into(),
        }
    );
    assert!(session.is_closed());
}

#[test]
fn stale_identity_or_moved_revision_never_re_resolves_by_name() {
    let mut doc = ExactDoc::new(5);
    let ref_id = oid(1);
    let orig_id = oid(2);
    let impostor_id = oid(9);
    doc.insert_open_line(ref_id, "Ref", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    doc.insert_open_line(orig_id, "Target", [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);

    let (mut session, _) = Session::begin(BeginInputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1, DOC_A, 5),
        options: MatchCrvDirOptionsV1::default(),
    })
    .unwrap();
    let reply = session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2, DOC_A, 5),
            value: InputValueV1::ResolvedBatch {
                reference: doc.resolve_candidate("Ref"),
                targets: vec![doc.resolve_candidate("Target")],
            },
        })
        .unwrap();
    let StepOutcomeV1::AwaitEffect {
        effect_id,
        base_revision,
        ..
    } = reply.outcome
    else {
        panic!("expected AwaitEffect");
    };
    let packet = session.claim(2, effect_id, base_revision).unwrap();

    // Original object deleted and a different object created with the same name "Target".
    doc.objects.remove(&orig_id);
    doc.insert_open_line(impostor_id, "Target", [4.0, 5.0, 0.0], [0.0, 5.0, 0.0]);

    let outcome = apply_packet_atomically(&packet, &mut doc);
    assert!(matches!(
        outcome,
        EffectOutcomeV1::Failed { revision: 5, .. }
    ));
    assert_eq!(
        doc.endpoints(impostor_id),
        ([4.0, 5.0, 0.0], [0.0, 5.0, 0.0]),
        "impostor with recycled name must never be touched"
    );
}

#[test]
fn protocol_watermarks_options_cancel_and_packet_encoding_are_enforced() {
    // Empty Enter / Cancel / option refusals / duplicate & out-of-order request rejection.
    let (mut s1, _) = Session::begin(BeginInputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_1, 1, DOC_A, 1),
        options: MatchCrvDirOptionsV1::default(),
    })
    .unwrap();
    let (s2, _) = Session::begin(BeginInputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(SESSION_2, 1, DOC_B, 9),
        options: MatchCrvDirOptionsV1::default(),
    })
    .unwrap();

    // Empty Enter at SelectReference stays open with "Nothing selected".
    let r = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 2, DOC_A, 1),
            value: InputValueV1::Enter {
                selection: Vec::new(),
            },
        })
        .unwrap();
    assert_eq!(
        r.outcome,
        StepOutcomeV1::Prompt {
            step: StepKindV1::SelectReference,
            prompt: PROMPT_SELECT_REFERENCE.into(),
            message: Some(MSG_NOTHING_SELECTED.into()),
            clear_selection: false,
        }
    );

    // Declared/unknown option is refused by name without advancing step or watermark of s2.
    let opt = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 3, DOC_A, 1),
            value: InputValueV1::Option {
                name: "FlipMode".into(),
            },
        })
        .unwrap();
    assert_eq!(
        opt.outcome,
        StepOutcomeV1::Prompt {
            step: StepKindV1::SelectReference,
            prompt: PROMPT_SELECT_REFERENCE.into(),
            message: Some("MatchCrvDir: the FlipMode option is not implemented yet".into()),
            clear_selection: false,
        }
    );
    assert_eq!(s2.last_request_id(), 1);

    // Rejected stale / duplicate / version=2 / non-finite events leave watermark at 3.
    assert_eq!(
        s1.feed(EventV1 {
            schema_version: 2,
            correlation: corr(SESSION_1, 4, DOC_A, 1),
            value: InputValueV1::Cancel,
        })
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(s1.last_request_id(), 3);
    assert_eq!(
        s1.feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 3, DOC_A, 1),
            value: InputValueV1::Cancel,
        })
        .unwrap_err()
        .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        s1.feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 5, DOC_A, 1),
            value: InputValueV1::Cancel,
        })
        .unwrap_err()
        .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        s1.feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 4, DOC_A, 0),
            value: InputValueV1::Cancel,
        })
        .unwrap_err()
        .code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(s1.last_request_id(), 3);

    // Non-finite sample fails closed without advancing watermark.
    let bad_cand = CurveCandidateV1 {
        object_id: oid(1),
        revision: 1,
        name: "Bad".into(),
        found: true,
        geometry_kind: GeometryKindV1::Curve,
        is_display_proxy: false,
        has_master: false,
        flip_refusal: None,
        samples: Some(CurveSampleSetV1 {
            closed: false,
            points: vec![[0.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0], [2.0, 0.0, 0.0]],
        }),
    };
    assert_eq!(
        s1.feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 4, DOC_A, 1),
            value: InputValueV1::ResolvedBatch {
                reference: bad_cand.clone(),
                targets: vec![bad_cand],
            },
        })
        .unwrap_err()
        .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s1.last_request_id(), 3);

    // Cancel at request 4 still succeeds cleanly.
    let cancelled = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_1, 4, DOC_A, 1),
            value: InputValueV1::Cancel,
        })
        .unwrap();
    assert_eq!(
        cancelled.outcome,
        StepOutcomeV1::Cancelled {
            message: MSG_CANCELLED.into(),
        }
    );
    assert!(s1.is_closed());
    assert!(!s2.is_closed());

    // Packet round-trip encode/decode + tamper checks.
    let packet = MatchCurveDirectionPacketV1 {
        schema_version: SCHEMA_VERSION_V1,
        family: FAMILY_MATCH_CURVE_DIRECTION_V1,
        operation: OP_MATCH_CURVE_DIRECTION_V1,
        options: MatchCrvDirOptionsV1::default(),
        session_id: SESSION_2,
        request_id: 2,
        effect_id: 1,
        document_id: DOC_B,
        base_revision: 9,
        reference: OperandIdentityV1 {
            object_id: oid(1),
            revision: 9,
            name: "Ref".into(),
        },
        ordered_targets: vec![
            TargetPlanEntryV1 {
                operand: OperandIdentityV1 {
                    object_id: oid(2),
                    revision: 9,
                    name: "T1".into(),
                },
                decision: TargetDecisionKindV1::Reverse,
            },
            TargetPlanEntryV1 {
                operand: OperandIdentityV1 {
                    object_id: oid(1),
                    revision: 9,
                    name: "Ref".into(),
                },
                decision: TargetDecisionKindV1::SkippedReference,
            },
        ],
        reverse_targets: vec![OperandIdentityV1 {
            object_id: oid(2),
            revision: 9,
            name: "T1".into(),
        }],
        reverse_count: 1,
        matching_count: 0,
        skipped_reference_count: 1,
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
    };
    let encoded = packet.encode().unwrap();
    assert_eq!(
        MatchCurveDirectionPacketV1::decode(&encoded).unwrap(),
        packet
    );
    let mut bad_magic = encoded.clone();
    bad_magic[0] = b'X';
    assert_eq!(
        MatchCurveDirectionPacketV1::decode(&bad_magic)
            .unwrap_err()
            .code,
        ErrorCodeV1::Malformed
    );
    let mut bad_ver = encoded.clone();
    bad_ver[4] = 2;
    assert_eq!(
        MatchCurveDirectionPacketV1::decode(&bad_ver)
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedVersion
    );
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert_eq!(
        MatchCurveDirectionPacketV1::decode(&trailing)
            .unwrap_err()
            .code,
        ErrorCodeV1::Malformed
    );
}

#[test]
fn c_abi_maybe_uninit_capacity_negotiation_and_pointer_guards() {
    assert_eq!(nc_match_crv_dir_v1_abi_version(), ABI_VERSION);

    let bad_ver_cfg = McdConfigV1 {
        version: 2,
        size: size_of::<McdConfigV1>() as u32,
        family: FAMILY_MATCH_CURVE_DIRECTION_V1,
        operation: OP_MATCH_CURVE_DIRECTION_V1,
        session_id: 777,
        document_revision: 12,
        document_id: DOC_A,
        options_reserved: 0,
        reserved: 0,
    };
    let mut dummy_handle = MaybeUninit::<McdSessionHandleV1>::uninit();
    let mut dummy_reply = MaybeUninit::<McdReplyV1>::uninit();
    let mut dummy_plen = MaybeUninit::<usize>::uninit();
    let mut dummy_mlen = MaybeUninit::<usize>::uninit();
    let dummy_out = McdReplyOutV1 {
        reply: dummy_reply.as_mut_ptr(),
        prompt: std::ptr::null_mut(),
        prompt_capacity: 0,
        prompt_len: dummy_plen.as_mut_ptr(),
        message: std::ptr::null_mut(),
        message_capacity: 0,
        message_len: dummy_mlen.as_mut_ptr(),
    };
    assert_eq!(
        unsafe {
            nc_match_crv_dir_v1_session_create(&bad_ver_cfg, dummy_handle.as_mut_ptr(), &dummy_out)
        },
        VERSION_MISMATCH
    );

    let cfg = McdConfigV1 {
        version: ABI_VERSION,
        size: size_of::<McdConfigV1>() as u32,
        family: FAMILY_MATCH_CURVE_DIRECTION_V1,
        operation: OP_MATCH_CURVE_DIRECTION_V1,
        session_id: 777,
        document_revision: 12,
        document_id: DOC_A,
        options_reserved: 0,
        reserved: 0,
    };

    // 1. CAPACITY negotiation with MaybeUninit outputs (must NOT allocate a session).
    let mut handle_uninit = MaybeUninit::<McdSessionHandleV1>::uninit();
    let mut reply_uninit = MaybeUninit::<McdReplyV1>::uninit();
    let mut prompt_len_uninit = MaybeUninit::<usize>::uninit();
    let mut msg_len_uninit = MaybeUninit::<usize>::uninit();
    let mut small_prompt = [MaybeUninit::<u8>::uninit(); 4];
    let out_small = McdReplyOutV1 {
        reply: reply_uninit.as_mut_ptr(),
        prompt: small_prompt.as_mut_ptr().cast::<u8>(),
        prompt_capacity: small_prompt.len(),
        prompt_len: prompt_len_uninit.as_mut_ptr(),
        message: std::ptr::null_mut(),
        message_capacity: 0,
        message_len: msg_len_uninit.as_mut_ptr(),
    };
    let rc_cap =
        unsafe { nc_match_crv_dir_v1_session_create(&cfg, handle_uninit.as_mut_ptr(), &out_small) };
    assert_eq!(rc_cap, CAPACITY);
    assert_eq!(
        unsafe { prompt_len_uninit.assume_init() },
        PROMPT_SELECT_REFERENCE.len()
    );
    assert_eq!(unsafe { msg_len_uninit.assume_init() }, 0);

    // 2. Retry with adequate MaybeUninit buffers -> OK.
    let mut prompt_buf = [MaybeUninit::<u8>::uninit(); 128];
    let mut msg_buf = [MaybeUninit::<u8>::uninit(); 512];
    let out_ok = McdReplyOutV1 {
        reply: reply_uninit.as_mut_ptr(),
        prompt: prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_capacity: prompt_buf.len(),
        prompt_len: prompt_len_uninit.as_mut_ptr(),
        message: msg_buf.as_mut_ptr().cast::<u8>(),
        message_capacity: msg_buf.len(),
        message_len: msg_len_uninit.as_mut_ptr(),
    };
    let rc_ok =
        unsafe { nc_match_crv_dir_v1_session_create(&cfg, handle_uninit.as_mut_ptr(), &out_ok) };
    assert_eq!(rc_ok, OK);
    let handle = unsafe { handle_uninit.assume_init() };
    let reply = unsafe { reply_uninit.assume_init() };
    let plen = unsafe { prompt_len_uninit.assume_init() };
    let prompt_bytes =
        unsafe { std::slice::from_raw_parts(prompt_buf.as_ptr().cast::<u8>(), plen) };
    assert_eq!(reply.transition, MCD_TRANSITION_PROMPT);
    assert_eq!(prompt_bytes, PROMPT_SELECT_REFERENCE.as_bytes());

    // 3. Overlap, misalignment, and null pointer guards fail closed with MALFORMED.
    let bad_overlap_out = McdReplyOutV1 {
        reply: reply_uninit.as_mut_ptr(),
        prompt: msg_buf.as_mut_ptr().cast::<u8>(),
        prompt_capacity: 64,
        prompt_len: prompt_len_uninit.as_mut_ptr(),
        message: unsafe { msg_buf.as_mut_ptr().cast::<u8>().add(8) },
        message_capacity: 64,
        message_len: msg_len_uninit.as_mut_ptr(),
    };
    let mut unused_handle = MaybeUninit::<McdSessionHandleV1>::uninit();
    assert_eq!(
        unsafe {
            nc_match_crv_dir_v1_session_create(&cfg, unused_handle.as_mut_ptr(), &bad_overlap_out)
        },
        MALFORMED
    );
    let unaligned_ptr =
        unsafe { msg_buf.as_mut_ptr().cast::<u8>().add(1) }.cast::<McdSessionHandleV1>();
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_session_create(&cfg, unaligned_ptr, &out_ok) },
        MALFORMED
    );
    assert_eq!(
        unsafe {
            nc_match_crv_dir_v1_session_create(
                std::ptr::null(),
                unused_handle.as_mut_ptr(),
                &out_ok,
            )
        },
        MALFORMED
    );

    // 4. Feed resolved curves across C ABI -> AwaitEffect -> claim_packet CAPACITY & OK.
    let ref_pts = sample_line([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
    let tgt_pts = sample_line([4.0, 2.0, 0.0], [0.0, 2.0, 0.0]);
    let ref_name = b"Ref";
    let tgt_name = b"Tgt";
    let ref_fact = McdCurveFactV1 {
        version: ABI_VERSION,
        size: size_of::<McdCurveFactV1>() as u32,
        object_id: oid(1),
        revision: 12,
        name: ref_name.as_ptr(),
        name_len: ref_name.len(),
        geometry_kind: GeometryKindV1::Curve as u32,
        flags: MCD_FACT_FOUND,
        flip_refusal: std::ptr::null(),
        flip_refusal_len: 0,
        samples: ref_pts.as_ptr(),
        sample_count: ref_pts.len(),
    };
    let tgt_fact = McdCurveFactV1 {
        version: ABI_VERSION,
        size: size_of::<McdCurveFactV1>() as u32,
        object_id: oid(2),
        revision: 12,
        name: tgt_name.as_ptr(),
        name_len: tgt_name.len(),
        geometry_kind: GeometryKindV1::Curve as u32,
        flags: MCD_FACT_FOUND,
        flip_refusal: std::ptr::null(),
        flip_refusal_len: 0,
        samples: tgt_pts.as_ptr(),
        sample_count: tgt_pts.len(),
    };
    let batch = McdResolvedBatchInputV1 {
        version: ABI_VERSION,
        size: size_of::<McdResolvedBatchInputV1>() as u32,
        request_id: 2,
        document_revision: 12,
        service_request_id: 0,
        is_service_reply: 0,
        reserved: 0,
        reference: ref_fact,
        targets: &tgt_fact,
        targets_len: 1,
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_feed_resolved(handle, &batch, &out_ok) },
        OK
    );
    let eff_reply = unsafe { reply_uninit.assume_init() };
    assert_eq!(eff_reply.transition, MCD_TRANSITION_AWAIT_EFFECT);
    let effect_id = eff_reply.effect_id;

    // Cancel while AwaitEffect -> BUSY; out-of-order request -> OUT_OF_ORDER; over-limit selection -> LIMIT.
    let cancel_inp = McdTextInputV1 {
        version: ABI_VERSION,
        size: size_of::<McdTextInputV1>() as u32,
        request_id: 3,
        document_revision: 12,
        kind: MCD_INPUT_CANCEL,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        selection: std::ptr::null(),
        selection_len: 0,
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_feed_text(handle, &cancel_inp, &out_ok) },
        BUSY
    );
    let ooo_inp = McdTextInputV1 {
        request_id: 99,
        ..cancel_inp
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_feed_text(handle, &ooo_inp, &out_ok) },
        OUT_OF_ORDER
    );
    let over_limit_inp = McdTextInputV1 {
        kind: MCD_INPUT_ENTER,
        selection_len: MAX_TARGETS_V1 + 1,
        selection: std::ptr::NonNull::<McdTextRefV1>::dangling().as_ptr(),
        ..cancel_inp
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_feed_text(handle, &over_limit_inp, &out_ok) },
        LIMIT
    );

    // Claim with too-small MaybeUninit packet buffer -> CAPACITY, effect stays unclaimed!
    let claim_req = McdClaimRequestV1 {
        version: ABI_VERSION,
        size: size_of::<McdClaimRequestV1>() as u32,
        request_id: 2,
        effect_id,
        document_revision: 12,
        reserved: 0,
        pad: 0,
    };
    let mut summary_uninit = MaybeUninit::<McdPacketHeaderV1>::uninit();
    let mut pkt_len_uninit = MaybeUninit::<usize>::uninit();
    let mut tiny_pkt = [MaybeUninit::<u8>::uninit(); 16];
    let rc_pkt_cap = unsafe {
        nc_match_crv_dir_v1_claim_packet(
            handle,
            &claim_req,
            summary_uninit.as_mut_ptr(),
            tiny_pkt.as_mut_ptr().cast::<u8>(),
            tiny_pkt.len(),
            pkt_len_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc_pkt_cap, CAPACITY);
    let needed = unsafe { pkt_len_uninit.assume_init() };
    assert!(needed > tiny_pkt.len());

    // Self-overlap between summary and packet buffer -> MALFORMED.
    assert_eq!(
        unsafe {
            nc_match_crv_dir_v1_claim_packet(
                handle,
                &claim_req,
                summary_uninit.as_mut_ptr(),
                summary_uninit.as_mut_ptr().cast::<u8>(),
                size_of::<McdPacketHeaderV1>(),
                pkt_len_uninit.as_mut_ptr(),
            )
        },
        MALFORMED
    );

    // Wrong revision -> STALE, still unclaimed.
    let stale_req = McdClaimRequestV1 {
        document_revision: 99,
        ..claim_req
    };
    assert_eq!(
        unsafe {
            nc_match_crv_dir_v1_claim_packet(
                handle,
                &stale_req,
                summary_uninit.as_mut_ptr(),
                tiny_pkt.as_mut_ptr().cast::<u8>(),
                tiny_pkt.len(),
                pkt_len_uninit.as_mut_ptr(),
            )
        },
        STALE
    );

    // Retry claim with MaybeUninit buffer of `needed` capacity -> OK!
    let mut pkt_buf = vec![MaybeUninit::<u8>::uninit(); needed];
    let rc_pkt_ok = unsafe {
        nc_match_crv_dir_v1_claim_packet(
            handle,
            &claim_req,
            summary_uninit.as_mut_ptr(),
            pkt_buf.as_mut_ptr().cast::<u8>(),
            pkt_buf.len(),
            pkt_len_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc_pkt_ok, OK);
    let summary = unsafe { summary_uninit.assume_init() };
    let actual_len = unsafe { pkt_len_uninit.assume_init() };
    assert_eq!(actual_len, needed);
    assert_eq!(summary.reverse_count, 1);
    assert_eq!(summary.packet_bytes_len as usize, needed);
    let raw_bytes =
        unsafe { std::slice::from_raw_parts(pkt_buf.as_ptr().cast::<u8>(), actual_len) };
    let decoded = MatchCurveDirectionPacketV1::decode(raw_bytes).unwrap();
    assert_eq!(decoded.reverse_targets[0].object_id, oid(2));

    // Duplicate claim -> DUPLICATE.
    assert_eq!(
        unsafe {
            nc_match_crv_dir_v1_claim_packet(
                handle,
                &claim_req,
                summary_uninit.as_mut_ptr(),
                pkt_buf.as_mut_ptr().cast::<u8>(),
                pkt_buf.len(),
                pkt_len_uninit.as_mut_ptr(),
            )
        },
        DUPLICATE
    );

    // Resolve APPLIED with unadvanced revision -> STALE; with revision 13 -> OK & COMPLETED.
    let reversed = [oid(2)];
    let bad_outcome = McdEffectOutcomeV1 {
        version: ABI_VERSION,
        size: size_of::<McdEffectOutcomeV1>() as u32,
        request_id: 2,
        effect_id,
        document_revision: 12,
        outcome: MCD_OUTCOME_APPLIED,
        reserved: 0,
        reversed_ids: reversed.as_ptr(),
        reversed_ids_len: reversed.len(),
        reason: std::ptr::null(),
        reason_len: 0,
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_resolve(handle, &bad_outcome, &out_ok) },
        STALE
    );
    let good_outcome = McdEffectOutcomeV1 {
        document_revision: 13,
        ..bad_outcome
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_resolve(handle, &good_outcome, &out_ok) },
        OK
    );
    let done_reply = unsafe { reply_uninit.assume_init() };
    let mlen = unsafe { msg_len_uninit.assume_init() };
    let msg_bytes = unsafe { std::slice::from_raw_parts(msg_buf.as_ptr().cast::<u8>(), mlen) };
    assert_eq!(done_reply.transition, MCD_TRANSITION_COMPLETED);
    assert_eq!(
        std::str::from_utf8(msg_bytes).unwrap(),
        "MatchCrvDir: 1 curve reversed, 0 already matching"
    );

    // Duplicate resolve on closed session -> CLOSED.
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_resolve(handle, &good_outcome, &out_ok) },
        CLOSED
    );

    assert_eq!(nc_match_crv_dir_v1_session_destroy(handle), OK);
    assert_eq!(nc_match_crv_dir_v1_session_destroy(handle), STALE);

    // Verify FAILED acknowledgement at base_revision across C ABI.
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_session_create(&cfg, handle_uninit.as_mut_ptr(), &out_ok) },
        OK
    );
    let h_fail = unsafe { handle_uninit.assume_init() };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_feed_resolved(h_fail, &batch, &out_ok) },
        OK
    );
    let fail_eff_id = unsafe { reply_uninit.assume_init() }.effect_id;
    let err_msg = b"exact curve reversal refused";
    let fail_outcome = McdEffectOutcomeV1 {
        version: ABI_VERSION,
        size: size_of::<McdEffectOutcomeV1>() as u32,
        request_id: 2,
        effect_id: fail_eff_id,
        document_revision: 12,
        outcome: MCD_OUTCOME_FAILED,
        reserved: 0,
        reversed_ids: std::ptr::null(),
        reversed_ids_len: 0,
        reason: err_msg.as_ptr(),
        reason_len: err_msg.len(),
    };
    assert_eq!(
        unsafe { nc_match_crv_dir_v1_resolve(h_fail, &fail_outcome, &out_ok) },
        OK
    );
    let fail_reply = unsafe { reply_uninit.assume_init() };
    let fail_mlen = unsafe { msg_len_uninit.assume_init() };
    let fail_msg = unsafe { std::slice::from_raw_parts(msg_buf.as_ptr().cast::<u8>(), fail_mlen) };
    assert_eq!(fail_reply.transition, MCD_TRANSITION_FAILED);
    assert_eq!(
        std::str::from_utf8(fail_msg).unwrap(),
        "Error: exact curve reversal refused"
    );
    assert_eq!(nc_match_crv_dir_v1_session_destroy(h_fail), OK);
}
