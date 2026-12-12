//! Independent literal controls for the display-only BRep subobject snapshot (#827).
//!
//! Expected values are derived from the issue's literal controls, not from the
//! implementation output.

use narwhal_ui_core::ui_subobject_preview_snapshot::{
    brep_preview_wireframe, subobject_highlight_keys, subobject_snapshot, vertex_square,
    PartGeometry, Point2, Point3, ScenePart, SubobjectKey, SubobjectKind, UiError,
};

const REVISION: u64 = 7;

fn key(part: u64, kind: SubobjectKind, index: u64) -> SubobjectKey {
    SubobjectKey::new(part, kind, index)
}

fn point(x: f64, y: f64, z: f64) -> Point3 {
    Point3::new(x, y, z)
}

fn line(points: &[(f64, f64, f64)]) -> Vec<Point3> {
    points.iter().map(|&(x, y, z)| point(x, y, z)).collect()
}

fn part(id: u64, geometry: PartGeometry) -> ScenePart {
    ScenePart::new(id, REVISION, geometry)
}

fn identity_projector(_: Point3) -> Option<Point2> {
    Some(Point2::new(0.0, 0.0))
}

fn snapshot(
    parts: &[ScenePart],
    selected: &[SubobjectKey],
    frozen: Option<SubobjectKey>,
    delta: [f64; 3],
) -> Result<narwhal_ui_core::ui_subobject_preview_snapshot::SubobjectSnapshot, UiError> {
    subobject_snapshot(
        parts,
        selected,
        &[],
        frozen,
        delta,
        &identity_projector,
        REVISION,
    )
}

#[test]
fn selected_edge_translates_fully_neighbor_tapers_and_unrelated_edge_stays() {
    let geometry = PartGeometry {
        vertices: Vec::new(),
        edges: vec![
            (
                10,
                line(&[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0)]),
            ),
            (
                11,
                line(&[(2.0, 0.0, 0.0), (3.0, 0.0, 0.0), (4.0, 0.0, 0.0)]),
            ),
            (12, line(&[(5.0, 0.0, 0.0), (6.0, 0.0, 0.0)])),
        ],
        faces: Vec::new(),
    };
    let parts = [part(1, geometry)];
    let frozen = key(1, SubobjectKind::Edge, 10);
    let result = snapshot(&parts, &[], Some(frozen), [0.0, 0.0, 2.0]).unwrap();
    assert_eq!(result.preview_polylines.len(), 3);
    assert_eq!(
        result.preview_polylines[0],
        vec![
            point(0.0, 0.0, 2.0),
            point(1.0, 0.0, 2.0),
            point(2.0, 0.0, 2.0)
        ]
    );
    assert_eq!(
        result.preview_polylines[1],
        vec![
            point(2.0, 0.0, 2.0),
            point(3.0, 0.0, 1.0),
            point(4.0, 0.0, 0.0)
        ]
    );
    assert_eq!(
        result.preview_polylines[2],
        vec![point(5.0, 0.0, 0.0), point(6.0, 0.0, 0.0)]
    );
}

#[test]
fn selected_vertex_taper_over_four_samples_is_literal() {
    let geometry = PartGeometry {
        vertices: vec![(7, point(0.0, 0.0, 0.0))],
        edges: vec![(
            20,
            line(&[
                (0.0, 0.0, 0.0),
                (1.0, 0.0, 0.0),
                (2.0, 0.0, 0.0),
                (3.0, 0.0, 0.0),
            ]),
        )],
        faces: Vec::new(),
    };
    let parts = [part(1, geometry)];
    let frozen = key(1, SubobjectKind::Vertex, 7);
    let result = snapshot(&parts, &[], Some(frozen), [0.0, 3.0, 0.0]).unwrap();
    assert_eq!(
        result.preview_polylines[0],
        vec![
            point(0.0, 3.0, 0.0),
            point(1.0, 2.0, 0.0),
            point(2.0, 1.0, 0.0),
            point(3.0, 0.0, 0.0),
        ]
    );
}

#[test]
fn selected_face_edge_translates_fully_only_when_both_endpoints_are_on_the_face() {
    let geometry = PartGeometry {
        vertices: Vec::new(),
        edges: vec![
            (50, line(&[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)])),
            (51, line(&[(1.0, 0.0, 0.0), (2.0, 0.0, 0.0)])),
        ],
        faces: vec![(
            40,
            vec![[
                point(0.0, 0.0, 0.0),
                point(1.0, 0.0, 0.0),
                point(1.0, 1.0, 0.0),
            ]],
        )],
    };
    let parts = [part(1, geometry)];
    let frozen = key(1, SubobjectKind::Face, 40);
    let result = snapshot(&parts, &[], Some(frozen), [0.0, 0.0, 5.0]).unwrap();
    assert_eq!(
        result.preview_polylines[0],
        vec![point(0.0, 0.0, 5.0), point(1.0, 0.0, 5.0)]
    );
    assert_eq!(
        result.preview_polylines[1],
        vec![point(1.0, 0.0, 5.0), point(2.0, 0.0, 0.0)]
    );
}

#[test]
fn projected_selected_vertex_is_the_fixed_pixel_square() {
    let geometry = PartGeometry {
        vertices: vec![(7, point(0.0, 0.0, 0.0))],
        edges: Vec::new(),
        faces: Vec::new(),
    };
    let parts = [part(1, geometry)];
    let selected = [key(1, SubobjectKind::Vertex, 7)];
    let projector = |p: Point3| (p == point(0.0, 0.0, 0.0)).then(|| Point2::new(10.0, 20.0));
    let result = subobject_snapshot(
        &parts,
        &selected,
        &[],
        None,
        [0.0, 0.0, 0.0],
        &projector,
        REVISION,
    )
    .unwrap();
    assert_eq!(result.vertex_dots, vec![Point2::new(10.0, 20.0)]);
    assert_eq!(
        result.vertex_squares(),
        vec![[
            [
                Point2::new(6.0, 16.0),
                Point2::new(14.0, 16.0),
                Point2::new(14.0, 24.0)
            ],
            [
                Point2::new(6.0, 16.0),
                Point2::new(14.0, 24.0),
                Point2::new(6.0, 24.0)
            ],
        ]]
    );
}

#[test]
fn invalid_projected_triangle_drops_as_a_whole() {
    let hidden = point(9.0, 9.0, 9.0);
    let geometry = PartGeometry {
        vertices: Vec::new(),
        edges: Vec::new(),
        faces: vec![(
            30,
            vec![
                [hidden, point(1.0, 0.0, 0.0), point(0.0, 1.0, 0.0)],
                [
                    point(0.0, 0.0, 0.0),
                    point(1.0, 0.0, 0.0),
                    point(0.0, 1.0, 0.0),
                ],
            ],
        )],
    };
    let parts = [part(1, geometry)];
    let selected = [key(1, SubobjectKind::Face, 30)];
    let projector = |p: Point3| (p != hidden).then(|| Point2::new(p.x + 1.0, p.y + 2.0));
    let result =
        subobject_snapshot(&parts, &selected, &[], None, [0.0; 3], &projector, REVISION).unwrap();
    assert_eq!(
        result.face_triangles,
        vec![[
            Point2::new(1.0, 2.0),
            Point2::new(2.0, 2.0),
            Point2::new(1.0, 3.0)
        ]]
    );
}

#[test]
fn source_tolerance_is_max_of_floor_and_span_scaled() {
    // span = 100 -> tolerance 1e-5: a 2e-6 offset counts as moved.
    let scaled = PartGeometry {
        vertices: vec![(1, point(0.0, 0.0, 0.0)), (3, point(100.0, 0.0, 0.0))],
        edges: vec![(
            2,
            line(&[(0.000002, 0.0, 0.0), (0.5, 0.0, 0.0), (1.0, 0.0, 0.0)]),
        )],
        faces: Vec::new(),
    };
    let parts = [part(1, scaled)];
    let frozen = key(1, SubobjectKind::Vertex, 1);
    let result = snapshot(&parts, &[], Some(frozen), [0.0, 1.0, 0.0]).unwrap();
    assert_eq!(
        result.preview_polylines[0],
        vec![
            point(0.000002, 1.0, 0.0),
            point(0.5, 0.5, 0.0),
            point(1.0, 0.0, 0.0),
        ]
    );

    // span = 0 -> tolerance floor 1e-8: a 5e-9 offset still counts as moved.
    let floor = PartGeometry {
        vertices: vec![(1, point(0.0, 0.0, 0.0))],
        edges: vec![(
            2,
            line(&[(0.000000005, 0.0, 0.0), (0.5, 0.0, 0.0), (1.0, 0.0, 0.0)]),
        )],
        faces: Vec::new(),
    };
    let parts = [part(1, floor)];
    let result = snapshot(&parts, &[], Some(frozen), [0.0, 1.0, 0.0]).unwrap();
    assert_eq!(
        result.preview_polylines[0],
        vec![
            point(0.000000005, 1.0, 0.0),
            point(0.5, 0.5, 0.0),
            point(1.0, 0.0, 0.0),
        ]
    );
}

#[test]
fn missing_stale_and_duplicate_ids_refuse_by_name_never_substitute() {
    let geometry = PartGeometry {
        vertices: vec![(7, point(0.0, 0.0, 0.0))],
        edges: vec![(10, line(&[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]))],
        faces: Vec::new(),
    };
    let parts = [part(1, geometry.clone())];
    let missing_part = [key(99, SubobjectKind::Vertex, 7)];
    assert_eq!(
        snapshot(&parts, &missing_part, None, [0.0; 3]),
        Err(UiError::MissingPart { part: 99 })
    );
    let missing_subobject = [key(1, SubobjectKind::Edge, 99)];
    assert_eq!(
        snapshot(&parts, &missing_subobject, None, [0.0; 3]),
        Err(UiError::MissingSubobject {
            key: key(1, SubobjectKind::Edge, 99)
        })
    );
    let stale = [ScenePart::new(1, REVISION + 1, geometry.clone())];
    assert_eq!(
        snapshot(&stale, &[key(1, SubobjectKind::Vertex, 7)], None, [0.0; 3]),
        Err(UiError::StaleRevision {
            part: 1,
            expected: REVISION,
            actual: REVISION + 1,
        })
    );
    let duplicate_parts = [part(1, geometry.clone()), part(1, geometry.clone())];
    assert_eq!(
        snapshot(&duplicate_parts, &[], None, [0.0; 3]),
        Err(UiError::DuplicatePartId { part: 1 })
    );
    let mut duplicate_edge = geometry;
    duplicate_edge.edges.push((10, line(&[(0.0, 0.0, 0.0)])));
    assert_eq!(
        brep_preview_wireframe(
            &part(1, duplicate_edge),
            key(1, SubobjectKind::Edge, 10),
            [0.0; 3]
        ),
        Err(UiError::DuplicateSubobjectId {
            part: 1,
            kind: SubobjectKind::Edge,
            index: 10,
        })
    );
}

#[test]
fn nonfinite_required_inputs_refuse_by_name() {
    let geometry = PartGeometry {
        vertices: vec![(7, point(0.0, 0.0, 0.0))],
        edges: Vec::new(),
        faces: Vec::new(),
    };
    let parts = [part(1, geometry)];
    assert_eq!(
        snapshot(&parts, &[], None, [f64::NAN, 0.0, 0.0]),
        Err(UiError::NonFiniteInput { field: "delta" })
    );
    let infinite = PartGeometry {
        vertices: vec![(7, point(f64::INFINITY, 0.0, 0.0))],
        edges: Vec::new(),
        faces: Vec::new(),
    };
    assert_eq!(
        brep_preview_wireframe(
            &part(1, infinite),
            key(1, SubobjectKind::Vertex, 7),
            [0.0; 3]
        ),
        Err(UiError::NonFiniteInput { field: "vertex" })
    );
    let projector = |_: Point3| Some(Point2::new(f64::NAN, 0.0));
    assert_eq!(
        subobject_snapshot(
            &parts,
            &[key(1, SubobjectKind::Vertex, 7)],
            &[],
            None,
            [0.0; 3],
            &projector,
            REVISION
        ),
        Err(UiError::NonFiniteInput {
            field: "projected point"
        })
    );
}

#[test]
fn empty_part_and_projection_miss_are_valid_empty_results() {
    let empty = [part(1, PartGeometry::default())];
    let result = snapshot(&empty, &[], None, [1.0, 2.0, 3.0]).unwrap();
    assert!(result.is_empty());
    assert_eq!(result.revision, REVISION);

    let geometry = PartGeometry {
        vertices: vec![(7, point(0.0, 0.0, 0.0))],
        edges: Vec::new(),
        faces: Vec::new(),
    };
    let parts = [part(1, geometry)];
    let miss = |_: Point3| None;
    let result = subobject_snapshot(
        &parts,
        &[key(1, SubobjectKind::Vertex, 7)],
        &[],
        None,
        [0.0; 3],
        &miss,
        REVISION,
    )
    .unwrap();
    assert!(result.is_empty());
}

#[test]
fn highlight_keys_union_selected_command_and_frozen_drag() {
    let edge = key(1, SubobjectKind::Edge, 10);
    let face = key(2, SubobjectKind::Face, 4);
    let keys = subobject_highlight_keys(&[edge], &[face], Some(edge));
    assert_eq!(keys.into_iter().collect::<Vec<_>>(), vec![edge, face]);
}

#[test]
fn pixel_square_is_independent_of_world_taper_weights() {
    assert_eq!(
        vertex_square(Point2::new(10.0, 20.0)),
        [
            [
                Point2::new(6.0, 16.0),
                Point2::new(14.0, 16.0),
                Point2::new(14.0, 24.0)
            ],
            [
                Point2::new(6.0, 16.0),
                Point2::new(14.0, 24.0),
                Point2::new(6.0, 24.0)
            ],
        ]
    );
}
