//! Independent modeling-quality fixture suite beyond primitive and face
//! counts. Evaluates requested features, assembly gaps/intersections,
//! manufacturing validity, and strict separation of geometric validity from
//! visual recognizability using redistributable offline fixture specifications.

use narwhal_automation::conversation::{Binding, Config, Conversation};
use narwhal_automation::modeling_quality::{
    self, CylinderFeature, FixtureCatalog, FixtureCategory, ObjectKind, ObservedCurveComparison,
    ObservedObject, PairwiseRelation, QualityFailure, QualityFixture, RelationExpectation,
    VisualEvidenceClaim, VisualEvidenceSource, VisualStatus, aabb_distance, evaluate,
    verify_expectation,
};
use narwhal_automation::provider::Provider;
use serde_json::Value;
use std::collections::BTreeSet;

const FIXTURES_JSON: &str = include_str!("fixtures/modeling_quality_v1.json");

fn load_catalog() -> FixtureCatalog {
    serde_json::from_str(FIXTURES_JSON).expect("valid modeling_quality_v1.json catalog")
}

fn fixture_by_id<'a>(catalog: &'a FixtureCatalog, id: &str) -> &'a QualityFixture {
    catalog
        .fixtures
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("missing fixture `{id}`"))
}

#[test]
fn redistributable_fixture_catalog_matches_independent_expectations() {
    let catalog = load_catalog();
    assert_eq!(catalog.version, 1);
    assert!(!catalog.provenance.trim().is_empty());
    assert!(catalog.fixtures.len() >= 20);

    let mut seen_ids = BTreeSet::new();
    let mut categories = BTreeSet::new();
    let mut positive_count = 0usize;
    let mut failure_count = 0usize;

    for fixture in &catalog.fixtures {
        assert!(
            seen_ids.insert(fixture.id.as_str()),
            "duplicate fixture id {}",
            fixture.id
        );
        categories.insert(format!("{:?}", fixture.category));
        let score = verify_expectation(fixture).unwrap();
        if fixture.expected.overall_passed {
            positive_count += 1;
            assert!(score.failures.is_empty());
        } else {
            failure_count += 1;
            assert!(!score.failures.is_empty());
        }
    }

    for required in [
        FixtureCategory::ClockFace,
        FixtureCategory::Planar2d,
        FixtureCategory::VolumetricAssembly,
        FixtureCategory::ShellAndBoolean,
        FixtureCategory::CurveRefit,
        FixtureCategory::VisualSeparation,
    ] {
        assert!(categories.contains(&format!("{required:?}")));
    }
    assert!(positive_count >= 4);
    assert!(failure_count >= 15);
}

#[test]
fn multi_object_clock_assembly_checks_bore_ring_and_disallows_unified_solid_claim() {
    let catalog = load_catalog();
    let mut multi_clock = fixture_by_id(&catalog, "clock_wrong_thickness").clone();
    multi_clock.id = "clock_multi_object_valid".into();
    multi_clock.observed.objects[0].bounds[1][2] = 12.0;
    multi_clock.observed.objects[0].cylinders[0].z_high = 12.0;
    for obj in &mut multi_clock.observed.objects[1..] {
        obj.bounds[0][2] = 12.0;
        obj.bounds[1][2] = 14.0;
        obj.cylinders[0].z_low = 12.0;
        obj.cylinders[0].z_high = 14.0;
    }
    multi_clock.expected.features_complete = true;
    multi_clock.expected.overall_passed = true;
    multi_clock.expected.expected_failures.clear();

    let score = verify_expectation(&multi_clock).unwrap();
    assert!(score.features_complete);
    assert!(score.manufacturing_valid);
    assert!(!score.visual_recognizability.accepted);

    // Mislabeled as one unified solid despite 13 separate objects.
    let mut mislabeled = multi_clock.clone();
    mislabeled.observed.claimed_unified_solid = true;
    let score = evaluate(&mislabeled);
    assert!(!score.manufacturing_valid);
    assert_eq!(
        score.failures,
        vec![QualityFailure::AssemblyClaimedAsUnifiedSolid]
    );

    // Removing the bore from the whale-shaped plate (0 cylinders on plate) still detects missing bore.
    let mut no_bore = multi_clock;
    no_bore.observed.objects[0].cylinders.clear();
    let score = evaluate(&no_bore);
    assert!(!score.features_complete);
    assert_eq!(score.failures, vec![QualityFailure::MissingThroughBore]);
}

#[test]
fn non_authoritative_visual_sources_never_accept_whale_or_taco() {
    let catalog = load_catalog();
    let base = fixture_by_id(&catalog, "whale_assembly_touching_valid_geometry").clone();

    for source in [
        VisualEvidenceSource::None,
        VisualEvidenceSource::CannedProse,
        VisualEvidenceSource::FaceCountMetric,
        VisualEvidenceSource::PrimitiveCountMetric,
        VisualEvidenceSource::ObjectNameLabel,
    ] {
        for claimed_accepted in [false, true] {
            let mut f = base.clone();
            f.requirements.require_visual_recognizability = true;
            f.observed.visual_claim = VisualEvidenceClaim {
                source,
                claimed_accepted,
                prose_or_label: Some("Whale assembly with 24 faces".into()),
                provider_run_label: None,
            };
            let score = evaluate(&f);
            assert!(
                score.geometric_valid && score.manufacturing_valid && score.assembly_valid,
                "geometry axes must remain independent of visual claim ({source:?})"
            );
            assert!(
                !score.visual_recognizability.accepted,
                "non-authoritative visual source {source:?} (claimed={claimed_accepted}) must never accept"
            );
            assert!(!score.visual_recognizability.separately_labeled_evidence);
            assert!(!score.visual_recognizability.authoritative_geometry_proof);
            assert!(!score.overall_passed);
            if source == VisualEvidenceSource::None {
                assert_eq!(
                    score.failures,
                    vec![QualityFailure::VisualRecognizabilityUnverified]
                );
            } else if claimed_accepted {
                assert_eq!(
                    score.failures,
                    vec![QualityFailure::CannedOrMetricVisualAcceptanceRejected]
                );
                assert_eq!(
                    score.visual_recognizability.status,
                    VisualStatus::RejectedCannedOrMetric
                );
            } else {
                assert_eq!(
                    score.failures,
                    vec![QualityFailure::VisualRecognizabilityUnverified]
                );
            }
        }
    }
}

#[test]
fn separately_labeled_visual_evidence_requires_run_label_and_never_proves_geometry() {
    let catalog = load_catalog();
    let valid_taco = fixture_by_id(&catalog, "taco_with_labeled_live_provider_visual");
    let valid_score = verify_expectation(valid_taco).unwrap();
    assert!(valid_score.visual_recognizability.accepted);
    assert!(
        valid_score
            .visual_recognizability
            .separately_labeled_evidence
    );
    assert!(
        !valid_score
            .visual_recognizability
            .authoritative_geometry_proof
    );
    assert_eq!(
        valid_score.visual_recognizability.status,
        VisualStatus::SeparatelyLabeledAccepted
    );

    // Missing or control-char provider run label is rejected.
    for bad_label in [
        None,
        Some("   ".to_string()),
        Some("bad\nlabel".to_string()),
    ] {
        let mut bad = valid_taco.clone();
        bad.observed.visual_claim.provider_run_label = bad_label;
        let score = evaluate(&bad);
        assert!(!score.visual_recognizability.accepted);
        assert_eq!(
            score.visual_recognizability.status,
            VisualStatus::InvalidLabel
        );
        assert!(
            score
                .failures
                .contains(&QualityFailure::InvalidVisualEvidenceLabel)
        );
    }

    // Human visual review rejection fails visual_recognizability without corrupting geometry validity.
    let mut rejected = valid_taco.clone();
    rejected.observed.visual_claim = VisualEvidenceClaim {
        source: VisualEvidenceSource::HumanVisualReview,
        claimed_accepted: false,
        prose_or_label: Some("Looks like a pipe with a ball inside, not a taco".into()),
        provider_run_label: Some("human_review_pass_1".into()),
    };
    let score = evaluate(&rejected);
    assert!(score.geometric_valid && score.manufacturing_valid);
    assert!(!score.visual_recognizability.accepted);
    assert!(score.visual_recognizability.separately_labeled_evidence);
    assert_eq!(
        score.visual_recognizability.status,
        VisualStatus::SeparatelyLabeledRejected
    );
    assert_eq!(
        score.failures,
        vec![QualityFailure::VisualRecognizabilityRejected]
    );

    // Open shell with separately labeled live-provider approval still fails manufacturing validity.
    let open_taco = fixture_by_id(&catalog, "open_taco_with_labeled_live_provider_visual");
    let open_score = verify_expectation(open_taco).unwrap();
    assert!(open_score.visual_recognizability.accepted);
    assert!(!open_score.manufacturing_valid);
    assert!(!open_score.overall_passed);
}

#[test]
fn assembly_connectivity_intersections_and_invalid_references_fail_closed() {
    let catalog = load_catalog();
    let mut whale = fixture_by_id(&catalog, "whale_assembly_touching_valid_geometry").clone();

    // Add a 4th disconnected flipper with no MustMeet relation.
    whale.observed.objects.push(ObservedObject {
        id: "floating_flipper".into(),
        kind: ObjectKind::Solid,
        exact: true,
        airtight: true,
        solid: true,
        planar: None,
        closed: None,
        profile_usable_for_solid: None,
        volume: Some(800.0),
        face_count: 1,
        bounds: [[0.0, 50.0, 0.0], [10.0, 60.0, 5.0]],
        cylinders: vec![],
        control_point_count: None,
        base_z_high: None,
    });
    let score = evaluate(&whale);
    assert!(!score.assembly_valid);
    assert_eq!(
        score.failures,
        vec![QualityFailure::DisconnectedAssemblyPart]
    );

    // Reference to unknown object ID fails closed.
    whale.observed.pairwise_relations.push(PairwiseRelation {
        left: "body".into(),
        right: "nonexistent".into(),
        relation: RelationExpectation::MustMeet,
        measured_distance: 0.0,
        intersects: false,
    });
    let score = evaluate(&whale);
    assert!(
        score
            .failures
            .contains(&QualityFailure::InvalidAssemblyReference)
    );

    // Direct AABB helper invariants.
    let a = [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]];
    let overlapping = [[5.0, 5.0, 5.0], [15.0, 15.0, 15.0]];
    assert_eq!(aabb_distance(&a, &overlapping), 0.0);
}

#[test]
fn malformed_specs_curve_claims_and_bounds_fail_closed() {
    let catalog = load_catalog();
    let mut curve = fixture_by_id(&catalog, "curve_remake_valid").clone();

    // Claiming sampled distance is a certified global maximum is rejected.
    curve
        .observed
        .curve_comparison
        .as_mut()
        .unwrap()
        .certified_global_maximum = true;
    let score = evaluate(&curve);
    assert!(!score.features_complete);
    assert_eq!(
        score.failures,
        vec![QualityFailure::InvalidCertifiedGlobalClaim]
    );

    // Not reducing control points fails when reduction is required.
    curve.observed.objects[0].control_point_count = Some(96);
    curve.observed.curve_comparison = Some(ObservedCurveComparison {
        source_points: 96,
        candidate_points: 96,
        maximum_sampled_distance: 0.1,
        certified_global_maximum: false,
        candidate_object_id: None,
    });
    let score = evaluate(&curve);
    assert_eq!(
        score.failures,
        vec![QualityFailure::CurvePointCountNotReduced]
    );

    // Missing comparison fails.
    curve.observed.curve_comparison = None;
    let score = evaluate(&curve);
    assert_eq!(score.failures, vec![QualityFailure::MissingCurveComparison]);

    // Inverted bounds fail geometry validity.
    let mut bad_bounds = fixture_by_id(&catalog, "explicit_2d_valid_outline").clone();
    bad_bounds.observed.objects[0].bounds = [[10.0, 0.0, 0.0], [5.0, 10.0, 0.0]];
    let score = evaluate(&bad_bounds);
    assert!(!score.geometric_valid);
    assert_eq!(score.failures, vec![QualityFailure::InvalidBounds]);

    // Unsupported unit or non-positive tolerance fails spec validation.
    let mut bad_unit = fixture_by_id(&catalog, "explicit_2d_valid_outline").clone();
    bad_unit.units = "None".into();
    assert_eq!(
        evaluate(&bad_unit).failures,
        vec![QualityFailure::InvalidFixtureSpec]
    );

    let mut bad_cyl = fixture_by_id(&catalog, "clock_valid").clone();
    bad_cyl.observed.objects[0].cylinders.push(CylinderFeature {
        center: [0.0, 0.0],
        radius: 0.0,
        z_low: 0.0,
        z_high: 12.0,
        is_through_void: false,
    });
    assert_eq!(
        evaluate(&bad_cyl).failures,
        vec![QualityFailure::InvalidFixtureSpec]
    );
    assert_eq!(modeling_quality::evaluate(&bad_cyl).geometry_score_bps, 0);
}

#[test]
fn clock_and_curve_edge_cases_enforce_plate_ownership_and_bounds() {
    let catalog = load_catalog();

    // 1. Curve-only output fails when solid bodies are required, while curve + valid solid passes.
    let mut curve_only = fixture_by_id(&catalog, "explicit_2d_valid_outline").clone();
    curve_only.requirements.require_2d_planar = false;
    curve_only.requirements.require_solid_bodies = true;
    curve_only.requirements.allow_multi_object_assembly = true;
    let score = evaluate(&curve_only);
    assert!(!score.manufacturing_valid);
    assert_eq!(
        score.failures,
        vec![QualityFailure::MissingRequiredSolidBody]
    );
    curve_only.observed.objects.push(ObservedObject {
        id: "solid_part".into(),
        kind: ObjectKind::Solid,
        exact: true,
        airtight: true,
        solid: true,
        planar: None,
        closed: None,
        profile_usable_for_solid: None,
        volume: Some(1000.0),
        face_count: 6,
        bounds: [[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]],
        cylinders: vec![],
        control_point_count: None,
        base_z_high: None,
    });
    assert!(evaluate(&curve_only).overall_passed);

    // 2. Decorative raised cylinders of a different radius/height do not hide an intact 12-marker ring.
    let mut clock_deco = fixture_by_id(&catalog, "clock_valid").clone();
    for i in 0..9 {
        clock_deco.observed.objects[0]
            .cylinders
            .push(CylinderFeature {
                center: [10.0 + (i as f64), 0.0],
                radius: 0.75,
                z_low: 12.0,
                z_high: 13.0,
                is_through_void: false,
            });
    }
    assert!(evaluate(&clock_deco).overall_passed);

    // 3. Over 20 identical-sized marker candidates report MarkerSearchBudgetExceeded, not missing markers.
    let mut clock_over_budget = fixture_by_id(&catalog, "clock_valid").clone();
    for i in 0..9 {
        clock_over_budget.observed.objects[0]
            .cylinders
            .push(CylinderFeature {
                center: [5.0 + (i as f64) * 0.5, 0.0],
                radius: 2.0,
                z_low: 12.0,
                z_high: 14.0,
                is_through_void: false,
            });
    }
    assert_eq!(
        evaluate(&clock_over_budget).failures,
        vec![QualityFailure::MarkerSearchBudgetExceeded]
    );

    // 4. Separate sleeve bore cannot satisfy a solid plate missing its own through-bore.
    let mut clock_sleeve = fixture_by_id(&catalog, "clock_missing_bore").clone();
    clock_sleeve.requirements.allow_multi_object_assembly = true;
    clock_sleeve.observed.objects.push(ObservedObject {
        id: "sleeve".into(),
        kind: ObjectKind::Solid,
        exact: true,
        airtight: true,
        solid: true,
        planar: None,
        closed: None,
        profile_usable_for_solid: None,
        volume: Some(100.0),
        face_count: 4,
        bounds: [[-4.0, -4.0, 0.0], [4.0, 4.0, 12.0]],
        cylinders: vec![CylinderFeature {
            center: [0.0, 0.0],
            radius: 2.5,
            z_low: 0.0,
            z_high: 12.0,
            is_through_void: true,
        }],
        control_point_count: None,
        base_z_high: None,
    });
    assert_eq!(
        evaluate(&clock_sleeve).failures,
        vec![QualityFailure::MissingThroughBore]
    );

    // 5. Fused markers on a 39 mm radius ring with 2 mm marker radii exceed the 40 mm circular plate footprint.
    let mut outside = fixture_by_id(&catalog, "clock_valid").clone();
    outside.observed.objects[0].bounds = [[-41.0, -41.0, 0.0], [41.0, 41.0, 14.0]];
    for (i, cyl) in outside.observed.objects[0].cylinders[2..]
        .iter_mut()
        .enumerate()
    {
        let a = (i as f64) * std::f64::consts::PI / 6.0;
        cyl.center = [39.0 * a.cos(), 39.0 * a.sin()];
    }
    assert_eq!(
        evaluate(&outside).failures,
        vec![QualityFailure::MissingOrMisalignedMarkers]
    );

    // 6. Two uniform marker rings: the ring aligned with the bore wins regardless of order.
    let mut two_rings = fixture_by_id(&catalog, "clock_valid").clone();
    two_rings
        .requirements
        .clock_spec
        .as_mut()
        .unwrap()
        .marker_count = 4;
    // Keep outer plate + bore, then put an unaligned 4-marker ring at (5, 0) BEFORE the bore-aligned 4-marker ring at (0, 0).
    two_rings.observed.objects[0].cylinders.truncate(2);
    for center in [[5.0, 0.0], [0.0, 0.0]] {
        for i in 0..4 {
            let a = (i as f64) * std::f64::consts::FRAC_PI_2;
            two_rings.observed.objects[0]
                .cylinders
                .push(CylinderFeature {
                    center: [center[0] + 10.0 * a.cos(), center[1] + 10.0 * a.sin()],
                    radius: 2.0,
                    z_low: 12.0,
                    z_high: 14.0,
                    is_through_void: false,
                });
        }
    }
    assert!(evaluate(&two_rings).overall_passed);

    // 7. Omitted pairwise relations when clearance/gap is required fail closed.
    let mut omitted_rel = fixture_by_id(&catalog, "assembly_unintended_intersection").clone();
    omitted_rel.observed.pairwise_relations.clear();
    assert_eq!(
        evaluate(&omitted_rel).failures,
        vec![QualityFailure::MissingAssemblyPairwiseEvidence]
    );

    // 8. Curve comparison candidate count mismatch with observed curve fails closed.
    let mut mismatch_curve = fixture_by_id(&catalog, "curve_remake_valid").clone();
    mismatch_curve.observed.objects[0].control_point_count = Some(96);
    assert_eq!(
        evaluate(&mismatch_curve).failures,
        vec![QualityFailure::CurvePointCountMismatch]
    );

    // 9. Separate marker inside a noncircular plate's AABB without physical contact (concave cutout) fails.
    let mut concave_floating = fixture_by_id(&catalog, "clock_wrong_thickness").clone();
    concave_floating.observed.objects[0].bounds[1][2] = 12.0;
    concave_floating.observed.objects[0].cylinders[0].z_high = 12.0;
    for obj in &mut concave_floating.observed.objects[1..] {
        obj.bounds[0][2] = 12.0;
        obj.bounds[1][2] = 14.0;
        obj.cylinders[0].z_low = 12.0;
        obj.cylinders[0].z_high = 14.0;
    }
    // Remove MustMeet contact for m11 even though m11 still lies inside whale_plate's AABB.
    concave_floating
        .observed
        .pairwise_relations
        .retain(|r| r.right != "m11");
    assert_eq!(
        evaluate(&concave_floating).failures,
        vec![QualityFailure::MissingOrMisalignedMarkers]
    );

    // 10. Order-independent ring detection: decorative r=1.986 before 11x r=2.0 + 1x r=1.995 still passes.
    let mut order_independent = fixture_by_id(&catalog, "clock_valid").clone();
    let plate_cyls = &mut order_independent.observed.objects[0].cylinders;
    // Set last marker (index 13) to r=1.995 and insert decorative r=1.986 right after bore (index 2).
    plate_cyls[13].radius = 1.995;
    plate_cyls.insert(
        2,
        CylinderFeature {
            center: [5.0, 5.0],
            radius: 1.986,
            z_low: 12.0,
            z_high: 14.0,
            is_through_void: false,
        },
    );
    assert!(evaluate(&order_independent).overall_passed);

    // 11. Three-object clearance check rejects omitted pairwise evidence, preserves MustMeet, and honors requirements exemptions.
    let mut three_parts = fixture_by_id(&catalog, "assembly_unintended_intersection").clone();
    three_parts.observed.pairwise_relations = vec![PairwiseRelation {
        left: "housing".into(),
        right: "pin".into(),
        relation: RelationExpectation::MustNotIntersect,
        measured_distance: 1.0,
        intersects: false,
    }];
    three_parts.observed.objects.push(ObservedObject {
        id: "cover".into(),
        kind: ObjectKind::Solid,
        exact: true,
        airtight: true,
        solid: true,
        planar: None,
        closed: None,
        profile_usable_for_solid: None,
        volume: Some(500.0),
        face_count: 6,
        bounds: [[30.0, 0.0, 0.0], [40.0, 10.0, 10.0]],
        cylinders: vec![],
        control_point_count: None,
        base_z_high: None,
    });
    // Missing (housing, cover) and (pin, cover) must fail.
    assert_eq!(
        evaluate(&three_parts).failures,
        vec![QualityFailure::MissingAssemblyPairwiseEvidence]
    );

    // Conflicting duplicate rows for the same unordered pair (housing, pin) and (pin, housing) fail closed.
    let mut conflicting_pairs = three_parts.clone();
    conflicting_pairs.observed.pairwise_relations = vec![
        PairwiseRelation {
            left: "housing".into(),
            right: "pin".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 1.0,
            intersects: false,
        },
        PairwiseRelation {
            left: "pin".into(),
            right: "housing".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 2.0,
            intersects: false,
        },
        PairwiseRelation {
            left: "housing".into(),
            right: "cover".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 10.0,
            intersects: false,
        },
        PairwiseRelation {
            left: "pin".into(),
            right: "cover".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 18.0,
            intersects: false,
        },
    ];
    assert_eq!(
        evaluate(&conflicting_pairs).failures,
        vec![QualityFailure::InvalidAssemblyReference]
    );

    // max_assembly_gap with only MustNotIntersect (no MustMeet joint) fails MissingAssemblyPairwiseEvidence.
    let mut no_joint = fixture_by_id(&catalog, "whale_assembly_touching_valid_geometry").clone();
    no_joint.requirements.require_all_parts_connected = false;
    no_joint.observed.pairwise_relations = vec![PairwiseRelation {
        left: "body".into(),
        right: "fluke_left".into(),
        relation: RelationExpectation::MustNotIntersect,
        measured_distance: 1.0,
        intersects: false,
    }];
    assert_eq!(
        evaluate(&no_joint).failures,
        vec![QualityFailure::MissingAssemblyPairwiseEvidence]
    );

    // Preserving intentional MustMeet on (housing, pin) while measuring (housing, cover) and (pin, cover) passes.
    let mut with_must_meet = three_parts.clone();
    with_must_meet.observed.pairwise_relations = vec![
        PairwiseRelation {
            left: "housing".into(),
            right: "pin".into(),
            relation: RelationExpectation::MustMeet,
            measured_distance: 0.0,
            intersects: true,
        },
        PairwiseRelation {
            left: "housing".into(),
            right: "cover".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 10.0,
            intersects: false,
        },
        PairwiseRelation {
            left: "pin".into(),
            right: "cover".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 18.0,
            intersects: false,
        },
    ];
    assert!(evaluate(&with_must_meet).overall_passed);

    // Separate requirements exemption for (housing, pin) while omitting its clearance measurement also passes once (housing, cover) and (pin, cover) are measured.
    let mut with_exempt = three_parts;
    with_exempt.requirements.clearance_exempt_pairs = vec![["housing".into(), "pin".into()]];
    with_exempt.observed.pairwise_relations = vec![
        PairwiseRelation {
            left: "housing".into(),
            right: "cover".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 10.0,
            intersects: false,
        },
        PairwiseRelation {
            left: "pin".into(),
            right: "cover".into(),
            relation: RelationExpectation::MustNotIntersect,
            measured_distance: 18.0,
            intersects: false,
        },
    ];
    assert!(evaluate(&with_exempt).overall_passed);

    // 12. Fused noncircular whale plate with base_z_high=12.0 passes despite overall z=14.0 bounds.
    let mut fused_whale = fixture_by_id(&catalog, "clock_wrong_thickness").clone();
    fused_whale.observed.objects.truncate(1);
    fused_whale.observed.pairwise_relations.clear();
    fused_whale.observed.objects[0].bounds[1][2] = 14.0;
    fused_whale.observed.objects[0].base_z_high = Some(12.0);
    fused_whale.observed.objects[0].cylinders[0].z_high = 12.0;
    for i in 0..12 {
        let a = (i as f64) * std::f64::consts::PI / 6.0;
        fused_whale.observed.objects[0]
            .cylinders
            .push(CylinderFeature {
                center: [26.0 * a.cos(), 26.0 * a.sin()],
                radius: 2.0,
                z_low: 12.0,
                z_high: 14.0,
                is_through_void: false,
            });
    }
    assert!(evaluate(&fused_whale).overall_passed);

    // 13. BudgetExceeded takes precedence over an off-center fallback ring.
    let mut budget_and_offcenter = fixture_by_id(&catalog, "clock_valid").clone();
    budget_and_offcenter
        .requirements
        .clock_spec
        .as_mut()
        .unwrap()
        .marker_count = 4;
    budget_and_offcenter.observed.objects[0]
        .cylinders
        .truncate(2);
    // Small r=1.5 ring off-center at (5, 0)
    for i in 0..4 {
        let a = (i as f64) * std::f64::consts::FRAC_PI_2;
        budget_and_offcenter.observed.objects[0]
            .cylinders
            .push(CylinderFeature {
                center: [5.0 + 10.0 * a.cos(), 10.0 * a.sin()],
                radius: 1.5,
                z_low: 12.0,
                z_high: 14.0,
                is_through_void: false,
            });
    }
    // Over-budget r=2.0 group (21 candidates)
    for i in 0..21 {
        let a = (i as f64) * 0.25;
        budget_and_offcenter.observed.objects[0]
            .cylinders
            .push(CylinderFeature {
                center: [26.0 * a.cos(), 26.0 * a.sin()],
                radius: 2.0,
                z_low: 12.0,
                z_high: 14.0,
                is_through_void: false,
            });
    }
    assert_eq!(
        evaluate(&budget_and_offcenter).failures,
        vec![QualityFailure::MarkerSearchBudgetExceeded]
    );

    // 14. Zero candidate control points and unrelated multi-curve targets fail CurvePointCountMismatch.
    let mut zero_curve = fixture_by_id(&catalog, "curve_remake_valid").clone();
    zero_curve.observed.objects[0].control_point_count = Some(0);
    zero_curve
        .observed
        .curve_comparison
        .as_mut()
        .unwrap()
        .candidate_points = 0;
    assert_eq!(
        evaluate(&zero_curve).failures,
        vec![QualityFailure::CurvePointCountMismatch]
    );

    let mut multi_curve = fixture_by_id(&catalog, "curve_remake_valid").clone();
    multi_curve.requirements.allow_multi_object_assembly = true;
    multi_curve
        .requirements
        .curve_fit_spec
        .as_mut()
        .unwrap()
        .target_object_id = Some("target_curve".into());
    multi_curve.observed.objects[0].id = "unrelated_curve".into();
    multi_curve
        .observed
        .curve_comparison
        .as_mut()
        .unwrap()
        .candidate_object_id = Some("unrelated_curve".into());
    assert_eq!(
        evaluate(&multi_curve).failures,
        vec![QualityFailure::CurvePointCountMismatch]
    );

    // 15. require_solid_bodies=true enforces solid requirement even when require_manufacturing_valid=false.
    let mut curve_needs_solid = fixture_by_id(&catalog, "explicit_2d_valid_outline").clone();
    curve_needs_solid.requirements.require_2d_planar = false;
    curve_needs_solid.requirements.require_manufacturing_valid = false;
    curve_needs_solid.requirements.require_solid_bodies = true;
    assert_eq!(
        evaluate(&curve_needs_solid).failures,
        vec![QualityFailure::MissingRequiredSolidBody]
    );
}

#[test]
fn workflow_instructions_forbid_metric_or_prose_visual_acceptance() {
    let binding = Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "doc".into(),
        allow_reads: true,
    };
    let mut conv = Conversation::new(1, binding.clone()).unwrap();
    let ready = conv
        .begin(
            binding,
            Some("Make a 3D whale".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let system = ready["body"]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("Face counts, primitive counts, object names, and canned prose never prove visual recognizability"));
    assert!(
        system.contains("Images are visual evidence only, never proof of manufacturing validity.")
    );
    assert!(system.contains("An assembly is not a unified manufacturing solid."));
}

fn review_fixture(id: &str) -> QualityFixture {
    let c: FixtureCatalog =
        serde_json::from_str(include_str!("fixtures/modeling_quality_v1.json")).unwrap();
    c.fixtures.into_iter().find(|f| f.id == id).unwrap()
}
#[test]
fn raised_markers_must_not_plug_required_through_bore() {
    let base = review_fixture("clock_valid");
    assert!(evaluate(&base).overall_passed);
    let mut f = base.clone();
    for (i, c) in f.observed.objects[0].cylinders[2..].iter_mut().enumerate() {
        let a = i as f64 * std::f64::consts::PI / 6.0;
        c.center = [10.0 * a.cos(), 10.0 * a.sin()];
        c.radius = 12.0;
    }
    // Every raised disk covers the origin: distance 10 < radius 12.
    // Their union closes the requested central bore above the plate.
    let score = evaluate(&f);
    assert!(!score.features_complete, "blocked bore accepted: {score:?}");
    assert_eq!(score.failures, vec![QualityFailure::MissingThroughBore]);
    assert!(score.geometric_valid && score.manufacturing_valid && score.assembly_valid);

    // Separate cylindrical material also obstructs the opening, even if it is
    // not a selected marker or supported by a supplied plate-contact relation.
    // A bore of radius 2.5 and blocker of radius 2 have external tangency at 4.5.
    for (x, blocked) in [(0.0, true), (4.0, true), (4.5, false), (5.0, false)] {
        let mut f = base.clone();
        f.requirements.allow_multi_object_assembly = true;
        let mut blocker = f.observed.objects[0].clone();
        blocker.id = "raised_material".into();
        blocker.bounds = [[x - 2.0, -2.0, 12.0], [x + 2.0, 2.0, 14.0]];
        blocker.cylinders = vec![blocker.cylinders[2].clone()];
        blocker.cylinders[0].center = [x, 0.0];
        f.observed.objects.push(blocker);
        let score = evaluate(&f);
        assert_eq!(score.features_complete, !blocked, "x={x}: {score:?}");
        assert_eq!(score.overall_passed, !blocked, "x={x}: {score:?}");
    }
}
#[test]
fn cylindrical_evidence_must_fit_owning_object_bounds() {
    let base = review_fixture("clock_valid");
    assert!(evaluate(&base).overall_passed);
    let mut f = base.clone();
    for c in &mut f.observed.objects[0].cylinders[2..] {
        c.z_high = 1000.0;
    }
    // Owner bounds still stop at z=14, contradicting every raised feature.
    let score = evaluate(&f);
    assert!(
        !score.overall_passed,
        "impossible observation accepted: {score:?}"
    );
    assert_eq!(score.failures, vec![QualityFailure::InvalidFixtureSpec]);
    assert!(!score.geometric_valid && !score.manufacturing_valid);

    for axis in 0..2 {
        for side in [-1.0, 1.0] {
            let mut f = base.clone();
            // Center is inside the owner, but the radius-2 envelope is not.
            f.observed.objects[0].cylinders[2].center[axis] = side * 39.0;
            assert_eq!(
                evaluate(&f).failures,
                vec![QualityFailure::InvalidFixtureSpec]
            );
        }
    }
    for (low, high, radius) in [
        (-1.0, 14.0, 2.0),
        (12.0, 12.0, 2.0),
        (12.0, f64::INFINITY, 2.0),
        (12.0, 14.0, f64::NAN),
        (12.0, 14.0, f64::MAX),
    ] {
        let mut f = base.clone();
        let c = &mut f.observed.objects[0].cylinders[2];
        c.z_low = low;
        c.z_high = high;
        c.radius = radius;
        assert_eq!(
            evaluate(&f).failures,
            vec![QualityFailure::InvalidFixtureSpec]
        );
    }
    // Necessary envelope checks use the fixture's existing tolerance; no new
    // tolerance or fixture-name special case is introduced.
    let mut near_boundary = base;
    near_boundary.observed.objects[0].cylinders[0].radius += near_boundary.tolerance * 0.5;
    assert!(evaluate(&near_boundary).overall_passed);
}
