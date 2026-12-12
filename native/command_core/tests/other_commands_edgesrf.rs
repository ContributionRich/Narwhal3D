//! #716 `EdgeSrf` V1 session: offline admission, ordering and plan tests.
//!
//! Every expectation here is a DERIVED control from the documented V1 contract
//! and the READ compatibility source (`EdgeSrfCmd`, `make_edge_srf`); no
//! reference-application experiment is claimed.
use narwhal_command_core::other_commands::edgesrf::v1::*;

fn edge(id: u64, owner: &str) -> EdgeRecordV1 {
    EdgeRecordV1 {
        occurrence: EdgeOccurrenceV1(id),
        curve: ExactCurveV1 {
            owner: owner.into(),
            part: ExactCurvePartV1::Whole,
            fingerprint: format!("fp-{owner}"),
        },
        closed: false,
        start: [0.0, 0.0, 0.0],
        end: [1.0, 0.0, 0.0],
    }
}

fn begin(preselected: Vec<EdgeRecordV1>) -> Session {
    Session::begin(InputV1 { preselected })
        .expect("snapshot is admissible")
        .0
}

fn confirm(session: &mut Session) -> PlanV1 {
    match session.feed(EventV1::Confirm) {
        Ok(StepV1::AwaitingService(plan)) => plan,
        other => panic!("expected a pending request, got {other:?}"),
    }
}

#[test]
fn two_three_and_four_edges_are_admitted_in_pick_order() {
    for count in 2..=4usize {
        let mut session = begin(Vec::new());
        for id in 1..=count as u64 {
            assert_eq!(
                session.feed(EventV1::Pick(edge(id, &format!("curve{id}")))),
                Ok(StepV1::Collecting {
                    accepted: id as usize
                })
            );
        }
        let plan = confirm(&mut session);
        assert_eq!(plan.request().request(), 1);
        assert_eq!(plan.boundary().len(), count);
        assert_eq!(plan.request().boundary(), plan.boundary());
        let occurrences: Vec<u64> = plan
            .boundary()
            .iter()
            .map(|boundary| boundary.occurrence.0)
            .collect();
        assert_eq!(occurrences, (1..=count as u64).collect::<Vec<_>>());
        for (index, boundary) in plan.boundary().iter().enumerate() {
            let id = index as u64 + 1;
            assert_eq!(boundary.curve.owner, format!("curve{id}"));
            assert_eq!(boundary.curve.fingerprint, format!("fp-curve{id}"));
        }
    }
}

#[test]
fn the_preselection_seeds_the_collection_in_its_given_order() {
    let (session, step) = Session::begin(InputV1 {
        preselected: vec![edge(9, "c"), edge(4, "a"), edge(7, "b")],
    })
    .unwrap();
    assert_eq!(step, StepV1::Collecting { accepted: 3 });
    let mut session = session;
    let plan = confirm(&mut session);
    let occurrences: Vec<u64> = plan
        .boundary()
        .iter()
        .map(|boundary| boundary.occurrence.0)
        .collect();
    assert_eq!(occurrences, [9, 4, 7]);
    let owners: Vec<&str> = plan
        .boundary()
        .iter()
        .map(|boundary| boundary.curve.owner.as_str())
        .collect();
    assert_eq!(owners, ["c", "a", "b"]);
}

#[test]
fn exact_curve_parts_and_fingerprints_survive_into_the_request() {
    let mut segment = edge(1, "poly");
    segment.curve.part = ExactCurvePartV1::Segment { index: 2 };
    let mut topology = edge(2, "brep");
    topology.curve.part = ExactCurvePartV1::Edge { topology_id: 5 };
    let mut session = begin(vec![segment.clone(), topology.clone()]);
    let plan = confirm(&mut session);
    assert_eq!(plan.boundary()[0].curve, segment.curve);
    assert_eq!(plan.boundary()[1].curve, topology.curve);
}

#[test]
fn a_created_reply_finishes_with_the_plan_and_surface() {
    let mut session = begin(vec![edge(7, "a"), edge(3, "b")]);
    let plan = confirm(&mut session);
    let step = session.feed(EventV1::ServiceReply(ServiceReplyV1::Created {
        request: plan.request().request(),
        surface: SurfaceIdV1("Surface 01".into()),
    }));
    assert_eq!(
        step,
        Ok(StepV1::Created {
            plan: plan.clone(),
            surface: SurfaceIdV1("Surface 01".into()),
        })
    );
    assert_eq!(session.feed(EventV1::Cancel), Err(ErrorV1::Finished));
}

#[test]
fn a_refused_reply_finishes_with_the_plan_and_reason() {
    let mut session = begin(vec![edge(1, "a"), edge(2, "b")]);
    let plan = confirm(&mut session);
    let step = session.feed(EventV1::ServiceReply(ServiceReplyV1::Refused {
        request: plan.request().request(),
        reason: "the curves do not close into a loop, so they bound no surface".into(),
    }));
    assert_eq!(
        step,
        Ok(StepV1::Refused {
            plan,
            reason: "the curves do not close into a loop, so they bound no surface".into(),
        })
    );
}

#[test]
fn confirm_with_no_edges_cancels() {
    let mut session = begin(Vec::new());
    assert_eq!(
        session.feed(EventV1::Confirm),
        Ok(StepV1::Cancelled { accepted: 0 })
    );
    assert_eq!(session.feed(EventV1::Confirm), Err(ErrorV1::Finished));
}

#[test]
fn one_edge_is_refused_but_can_still_be_completed() {
    let mut session = begin(vec![edge(1, "a")]);
    assert_eq!(
        session.feed(EventV1::Confirm),
        Err(ErrorV1::TooFewBoundaries { count: 1 })
    );
    assert_eq!(
        session.feed(EventV1::Pick(edge(2, "b"))),
        Ok(StepV1::Collecting { accepted: 2 })
    );
    let plan = confirm(&mut session);
    assert_eq!(plan.boundary().len(), 2);
}

#[test]
fn a_fifth_edge_is_refused_without_changing_state() {
    let mut session = begin((1..=4).map(|id| edge(id, "c")).collect());
    assert_eq!(
        session.feed(EventV1::Pick(edge(5, "c"))),
        Err(ErrorV1::TooManyBoundaries { count: 5 })
    );
    let plan = confirm(&mut session);
    assert_eq!(plan.boundary().len(), 4);
}

#[test]
fn begin_refuses_more_than_four_preselected_edges() {
    let result = Session::begin(InputV1 {
        preselected: (1..=5).map(|id| edge(id, "c")).collect(),
    });
    assert_eq!(result.unwrap_err(), ErrorV1::TooManyBoundaries { count: 5 });
}

#[test]
fn begin_and_pick_refuse_duplicate_occurrences() {
    let result = Session::begin(InputV1 {
        preselected: vec![edge(4, "a"), edge(4, "b")],
    });
    assert_eq!(
        result.unwrap_err(),
        ErrorV1::DuplicateOccurrence(EdgeOccurrenceV1(4))
    );
    let mut session = begin(vec![edge(4, "a")]);
    assert_eq!(
        session.feed(EventV1::Pick(edge(4, "b"))),
        Err(ErrorV1::DuplicateOccurrence(EdgeOccurrenceV1(4)))
    );
}

#[test]
fn closed_edges_are_refused() {
    let mut record = edge(1, "a");
    record.closed = true;
    assert_eq!(
        Session::begin(InputV1 {
            preselected: vec![record.clone()],
        })
        .unwrap_err(),
        ErrorV1::ClosedEdge(EdgeOccurrenceV1(1))
    );
    let mut session = begin(Vec::new());
    assert_eq!(
        session.feed(EventV1::Pick(record)),
        Err(ErrorV1::ClosedEdge(EdgeOccurrenceV1(1)))
    );
}

#[test]
fn malformed_edges_are_refused() {
    assert_eq!(
        Session::begin(InputV1 {
            preselected: vec![edge(1, "")],
        })
        .unwrap_err(),
        ErrorV1::MalformedEdge
    );
    let mut record = edge(2, "a");
    record.end = [f64::NAN, 0.0, 0.0];
    let mut session = begin(Vec::new());
    assert_eq!(
        session.feed(EventV1::Pick(record)),
        Err(ErrorV1::MalformedEdge)
    );
    assert_eq!(
        session.feed(EventV1::Confirm),
        Ok(StepV1::Cancelled { accepted: 0 })
    );
}

#[test]
fn replies_must_match_the_pending_request() {
    let mut session = begin(vec![edge(1, "a"), edge(2, "b")]);
    let plan = confirm(&mut session);
    let wrong = plan.request().request() + 1;
    assert_eq!(
        session.feed(EventV1::ServiceReply(ServiceReplyV1::Refused {
            request: wrong,
            reason: "no".into(),
        })),
        Err(ErrorV1::StaleReply {
            expected: Some(1),
            got: 2,
        })
    );
    // The pending request is unchanged and still accepts its own reply.
    assert!(matches!(
        session.feed(EventV1::ServiceReply(ServiceReplyV1::Refused {
            request: plan.request().request(),
            reason: "no".into(),
        })),
        Ok(StepV1::Refused { .. })
    ));
}

#[test]
fn a_reply_with_no_request_is_stale() {
    let mut session = begin(Vec::new());
    assert_eq!(
        session.feed(EventV1::ServiceReply(ServiceReplyV1::Refused {
            request: 9,
            reason: "x".into(),
        })),
        Err(ErrorV1::StaleReply {
            expected: None,
            got: 9,
        })
    );
}

#[test]
fn only_the_matching_reply_is_accepted_while_pending() {
    let mut session = begin(vec![edge(1, "a"), edge(2, "b")]);
    confirm(&mut session);
    assert_eq!(session.feed(EventV1::Cancel), Err(ErrorV1::Busy));
    assert_eq!(session.feed(EventV1::Confirm), Err(ErrorV1::Busy));
    assert_eq!(
        session.feed(EventV1::Pick(edge(3, "c"))),
        Err(ErrorV1::Busy)
    );
}

#[test]
fn cancel_before_a_request_finishes_the_session() {
    let mut session = begin(vec![edge(1, "a")]);
    assert_eq!(
        session.feed(EventV1::Cancel),
        Ok(StepV1::Cancelled { accepted: 1 })
    );
    assert_eq!(
        session.feed(EventV1::Pick(edge(2, "b"))),
        Err(ErrorV1::Finished)
    );
}

#[test]
fn a_created_reply_without_a_surface_identity_is_refused() {
    let mut session = begin(vec![edge(1, "a"), edge(2, "b")]);
    let plan = confirm(&mut session);
    assert_eq!(
        session.feed(EventV1::ServiceReply(ServiceReplyV1::Created {
            request: plan.request().request(),
            surface: SurfaceIdV1(String::new()),
        })),
        Err(ErrorV1::MalformedReply)
    );
    // The request is still pending.
    assert!(matches!(
        session.feed(EventV1::ServiceReply(ServiceReplyV1::Refused {
            request: plan.request().request(),
            reason: "open".into(),
        })),
        Ok(StepV1::Refused { .. })
    ));
}
