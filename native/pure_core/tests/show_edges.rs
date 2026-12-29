//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration, exact-topology, Zoom/Mark, refusal, and transactional C ABI
//! tests for `narwhal_pure_core::show_edges`.

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::show_edges::{
    analyze_brep_objects, classify_edge_faces, narwhal_pure_core_show_edges_classify_v1,
    DisplayProxyMesh, EdgeClassification, EdgeCounts, EdgeFilterMode, ExactBrepObjectSpec,
    ExactEdgeSpec, Point3, ShowEdgesCountsV1, ShowEdgesError, ZoomTarget, EDGE_CLASS_INTERIOR,
    EDGE_CLASS_NAKED, EDGE_CLASS_NON_MANIFOLD, MAX_TOTAL_RECORDS, STATUS_CAPACITY,
    STATUS_INVALID_INPUT, STATUS_OK, STATUS_POINTER_ERROR,
};
use std::f64::consts::TAU;
use std::mem::MaybeUninit;
use std::ptr;

fn obj_id(tag: u8) -> [u8; 16] {
    [tag; 16]
}

fn box_edge(edge_id: u32, face_trims: Vec<u32>, a: Point3, b: Point3) -> ExactEdgeSpec {
    ExactEdgeSpec {
        edge_id,
        face_trims,
        is_seam: false,
        overlay_polyline: vec![a, b],
    }
}

/// Build an exact 6-face closed box `[0, 1]^3`:
/// faces: 0=-Z, 1=+Z, 2=-Y, 3=+Y, 4=-X, 5=+X.
fn closed_box_spec(id: [u8; 16], offset_x: f64) -> ExactBrepObjectSpec {
    let p000 = [offset_x, 0.0, 0.0];
    let p100 = [offset_x + 1.0, 0.0, 0.0];
    let p110 = [offset_x + 1.0, 1.0, 0.0];
    let p010 = [offset_x, 1.0, 0.0];
    let p001 = [offset_x, 0.0, 1.0];
    let p101 = [offset_x + 1.0, 0.0, 1.0];
    let p111 = [offset_x + 1.0, 1.0, 1.0];
    let p011 = [offset_x, 1.0, 1.0];

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 6,
        master_edges: vec![
            // Bottom (-Z = 0)
            box_edge(0, vec![0, 2], p000, p100),
            box_edge(1, vec![0, 5], p100, p110),
            box_edge(2, vec![0, 3], p110, p010),
            box_edge(3, vec![0, 4], p010, p000),
            // Top (+Z = 1)
            box_edge(4, vec![1, 2], p001, p101),
            box_edge(5, vec![1, 5], p101, p111),
            box_edge(6, vec![1, 3], p111, p011),
            box_edge(7, vec![1, 4], p011, p001),
            // Verticals
            box_edge(8, vec![2, 4], p000, p001),
            box_edge(9, vec![2, 5], p100, p101),
            box_edge(10, vec![3, 5], p110, p111),
            box_edge(11, vec![3, 4], p010, p011),
        ],
        display_proxy: None,
    }
}

/// Build an exact 5-face open box (top face `+Z` removed):
/// faces: 0=-Z, 1=-Y, 2=+Y, 3=-X, 4=+X.
fn open_box_spec(id: [u8; 16]) -> ExactBrepObjectSpec {
    let p000 = [0.0, 0.0, 0.0];
    let p100 = [1.0, 0.0, 0.0];
    let p110 = [1.0, 1.0, 0.0];
    let p010 = [0.0, 1.0, 0.0];
    let p001 = [0.0, 0.0, 1.0];
    let p101 = [1.0, 0.0, 1.0];
    let p111 = [1.0, 1.0, 1.0];
    let p011 = [0.0, 1.0, 1.0];

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 5,
        master_edges: vec![
            // Bottom (-Z = 0)
            box_edge(0, vec![0, 1], p000, p100),
            box_edge(1, vec![0, 4], p100, p110),
            box_edge(2, vec![0, 2], p110, p010),
            box_edge(3, vec![0, 3], p010, p000),
            // Top rim (naked: 1 face each)
            box_edge(4, vec![1], p001, p101),
            box_edge(5, vec![4], p101, p111),
            box_edge(6, vec![2], p111, p011),
            box_edge(7, vec![3], p011, p001),
            // Verticals
            box_edge(8, vec![1, 3], p000, p001),
            box_edge(9, vec![1, 4], p100, p101),
            box_edge(10, vec![2, 4], p110, p111),
            box_edge(11, vec![2, 3], p010, p011),
        ],
        display_proxy: None,
    }
}

/// Build an exact 3-face closed cylinder (0=bottom cap, 1=top cap, 2=lateral surface)
/// with a dense faceted display proxy mesh (64 segments -> hundreds of proxy mesh edges).
fn exact_cylinder_with_dense_proxy(id: [u8; 16], seam_via_flag_only: bool) -> ExactBrepObjectSpec {
    let segs = 64usize;
    let mut bottom_ring = Vec::with_capacity(segs + 1);
    let mut top_ring = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let angle = TAU * (i as f64) / (segs as f64);
        let (s, c) = angle.dsin_cos();
        bottom_ring.push([c, s, 0.0]);
        top_ring.push([c, s, 2.0]);
    }

    // Dense faceted display proxy mesh with unwelded cap/side vertices so a naive
    // mesh-edge counter would find hundreds of boundary and triangle edges.
    let mut proxy_vertices = Vec::new();
    let mut proxy_triangles = Vec::new();
    for i in 0..segs {
        let base = proxy_vertices.len() as u32;
        let p00 = bottom_ring[i];
        let p10 = bottom_ring[i + 1];
        let p01 = top_ring[i];
        let p11 = top_ring[i + 1];
        proxy_vertices.extend_from_slice(&[p00, p10, p11, p01]);
        proxy_triangles.push([base, base + 1, base + 2]);
        proxy_triangles.push([base, base + 2, base + 3]);

        // Bottom cap fan triangle (unwelded)
        let cb = proxy_vertices.len() as u32;
        proxy_vertices.extend_from_slice(&[[0.0, 0.0, 0.0], p10, p00]);
        proxy_triangles.push([cb, cb + 1, cb + 2]);

        // Top cap fan triangle (unwelded)
        let ct = proxy_vertices.len() as u32;
        proxy_vertices.extend_from_slice(&[[0.0, 0.0, 2.0], p01, p11]);
        proxy_triangles.push([ct, ct + 1, ct + 2]);
    }

    let seam_edge = if seam_via_flag_only {
        ExactEdgeSpec {
            edge_id: 2,
            face_trims: vec![2],
            is_seam: true,
            overlay_polyline: vec![[1.0, 0.0, 0.0], [1.0, 0.0, 2.0]],
        }
    } else {
        ExactEdgeSpec {
            edge_id: 2,
            face_trims: vec![2, 2],
            is_seam: false,
            overlay_polyline: vec![[1.0, 0.0, 0.0], [1.0, 0.0, 2.0]],
        }
    };

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 3,
        master_edges: vec![
            ExactEdgeSpec {
                edge_id: 0,
                face_trims: vec![0, 2],
                is_seam: false,
                overlay_polyline: bottom_ring,
            },
            ExactEdgeSpec {
                edge_id: 1,
                face_trims: vec![1, 2],
                is_seam: false,
                overlay_polyline: top_ring,
            },
            seam_edge,
        ],
        display_proxy: Some(DisplayProxyMesh {
            vertices: proxy_vertices,
            triangles: proxy_triangles,
        }),
    }
}

#[test]
fn closed_box_has_zero_naked_and_zero_non_manifold_edges() {
    let report = analyze_brep_objects(&[closed_box_spec(obj_id(1), 0.0)]).expect("closed box");
    assert_eq!(
        report.counts,
        EdgeCounts {
            total_edges: 12,
            interior_edges: 12,
            naked_edges: 0,
            non_manifold_edges: 0,
        }
    );
    assert_eq!(report.summary(), "0 naked edges, 0 non-manifold edges");
    assert_eq!(report.filtered_indices(EdgeFilterMode::All).len(), 12);
    assert!(report.filtered_indices(EdgeFilterMode::Naked).is_empty());
    assert!(report
        .filtered_indices(EdgeFilterMode::NonManifold)
        .is_empty());
}

#[test]
fn open_box_five_faces_has_four_naked_edges() {
    let report = analyze_brep_objects(&[open_box_spec(obj_id(2))]).expect("open box");
    assert_eq!(
        report.counts,
        EdgeCounts {
            total_edges: 12,
            interior_edges: 8,
            naked_edges: 4,
            non_manifold_edges: 0,
        }
    );
    assert_eq!(report.summary(), "4 naked edges, 0 non-manifold edges");

    let naked = report.filtered_indices(EdgeFilterMode::Naked);
    assert_eq!(naked.len(), 4);
    for idx in naked {
        assert_eq!(report.edges[idx].classification, EdgeClassification::Naked);
        assert_eq!(report.edges[idx].distinct_face_count, 1);
        assert_eq!(report.edges[idx].start[2], 1.0);
        assert_eq!(report.edges[idx].end[2], 1.0);
    }
}

#[test]
fn exact_three_face_cylinder_ignores_dense_proxy_mesh_and_reports_three_edges_zero_naked() {
    for seam_via_flag in [false, true] {
        let cyl = exact_cylinder_with_dense_proxy(obj_id(3), seam_via_flag);
        // Confirm the attached display proxy actually contains hundreds of triangles.
        let proxy_tris = cyl.display_proxy.as_ref().map(|m| m.triangles.len());
        assert_eq!(proxy_tris, Some(256));

        let report = analyze_brep_objects(&[cyl]).expect("3-face cylinder");
        assert_eq!(
            report.counts,
            EdgeCounts {
                total_edges: 3,
                interior_edges: 3,
                naked_edges: 0,
                non_manifold_edges: 0,
            }
        );
        assert_eq!(report.edges.len(), 3);
        assert_eq!(report.summary(), "0 naked edges, 0 non-manifold edges");
        assert!(report.edges[2].is_seam);
        assert_eq!(report.edges[2].classification, EdgeClassification::Interior);
    }
}

#[test]
fn two_boxes_sharing_a_face_joined_count_non_manifold_edges() {
    // Box A [0,1]^3 + Box B [1,2]x[0,1]^2 joined with shared interior face at x=1.
    // Faces (11 total):
    // 0: shared wall x=1
    // 1..=5: Box A's 5 outer faces (-X, -Y, +Y, -Z, +Z)
    // 6..=10: Box B's 5 outer faces (+X, -Y, +Y, -Z, +Z)
    let p000 = [0.0, 0.0, 0.0];
    let p100 = [1.0, 0.0, 0.0];
    let p200 = [2.0, 0.0, 0.0];
    let p010 = [0.0, 1.0, 0.0];
    let p110 = [1.0, 1.0, 0.0];
    let p210 = [2.0, 1.0, 0.0];
    let p001 = [0.0, 0.0, 1.0];
    let p101 = [1.0, 0.0, 1.0];
    let p201 = [2.0, 0.0, 1.0];
    let p011 = [0.0, 1.0, 1.0];
    let p111 = [1.0, 1.0, 1.0];
    let p211 = [2.0, 1.0, 1.0];

    let joined = ExactBrepObjectSpec {
        object_id: obj_id(4),
        master_face_count: 11,
        master_edges: vec![
            // Box A left face (-X=1)
            box_edge(0, vec![1, 4], p000, p010),
            box_edge(1, vec![1, 5], p001, p011),
            box_edge(2, vec![1, 2], p000, p001),
            box_edge(3, vec![1, 3], p010, p011),
            // Box A span edges
            box_edge(4, vec![2, 4], p000, p100),
            box_edge(5, vec![3, 4], p010, p110),
            box_edge(6, vec![2, 5], p001, p101),
            box_edge(7, vec![3, 5], p011, p111),
            // Shared wall at x=1 -> 4 non-manifold edges (3 distinct faces each)
            box_edge(8, vec![0, 4, 9], p100, p110),
            box_edge(9, vec![0, 5, 10], p101, p111),
            box_edge(10, vec![0, 2, 7], p100, p101),
            box_edge(11, vec![0, 3, 8], p110, p111),
            // Box B span edges
            box_edge(12, vec![7, 9], p100, p200),
            box_edge(13, vec![8, 9], p110, p210),
            box_edge(14, vec![7, 10], p101, p201),
            box_edge(15, vec![8, 10], p111, p211),
            // Box B right face (+X=6)
            box_edge(16, vec![6, 9], p200, p210),
            box_edge(17, vec![6, 10], p201, p211),
            box_edge(18, vec![6, 7], p200, p201),
            box_edge(19, vec![6, 8], p210, p211),
        ],
        display_proxy: None,
    };

    let report = analyze_brep_objects(&[joined]).expect("joined boxes");
    assert_eq!(
        report.counts,
        EdgeCounts {
            total_edges: 20,
            interior_edges: 16,
            naked_edges: 0,
            non_manifold_edges: 4,
        }
    );
    assert_eq!(report.summary(), "0 naked edges, 4 non-manifold edges");
    assert_eq!(
        report.filtered_indices(EdgeFilterMode::NonManifold),
        vec![8, 9, 10, 11]
    );
    for idx in [8usize, 9, 10, 11] {
        assert_eq!(report.edges[idx].distinct_face_count, 3);
    }
}

#[test]
fn zoom_navigation_and_mark_endpoints_work_across_filters() {
    let report = analyze_brep_objects(&[open_box_spec(obj_id(5))]).expect("open box");

    // Naked filter has 4 edges on z = 1.0:
    // #0: (0,0,1)->(1,0,1), #1: (1,0,1)->(1,1,1), #2: (1,1,1)->(0,1,1), #3: (0,1,1)->(0,0,1)
    let all = report
        .zoom(EdgeFilterMode::Naked, ZoomTarget::All, None)
        .expect("zoom all naked");
    assert_eq!(all.matched_count, 4);
    assert_eq!(all.bbox_min, [0.0, 0.0, 1.0]);
    assert_eq!(all.bbox_max, [1.0, 1.0, 1.0]);

    let cur = report
        .zoom(EdgeFilterMode::Naked, ZoomTarget::Current, None)
        .expect("zoom current");
    assert_eq!(cur.cursor, Some(0));
    assert_eq!(cur.bbox_min, [0.0, 0.0, 1.0]);
    assert_eq!(cur.bbox_max, [1.0, 0.0, 1.0]);

    let next1 = report
        .zoom(EdgeFilterMode::Naked, ZoomTarget::Next, cur.cursor)
        .expect("zoom next 1");
    assert_eq!(next1.cursor, Some(1));
    assert_eq!(next1.bbox_min, [1.0, 0.0, 1.0]);
    assert_eq!(next1.bbox_max, [1.0, 1.0, 1.0]);

    // Wrap backward from 0 -> 3.
    let prev_wrap = report
        .zoom(EdgeFilterMode::Naked, ZoomTarget::Previous, Some(0))
        .expect("zoom prev wrap");
    assert_eq!(prev_wrap.cursor, Some(3));
    assert_eq!(prev_wrap.bbox_min, [0.0, 0.0, 1.0]);
    assert_eq!(prev_wrap.bbox_max, [0.0, 1.0, 1.0]);

    // Wrap forward from 3 -> 0.
    let next_wrap = report
        .zoom(EdgeFilterMode::Naked, ZoomTarget::Next, prev_wrap.cursor)
        .expect("zoom next wrap");
    assert_eq!(next_wrap.cursor, Some(0));

    // Empty NonManifold filter returns None for zoom and empty for mark.
    assert_eq!(
        report.zoom(EdgeFilterMode::NonManifold, ZoomTarget::All, None),
        None
    );
    assert!(report
        .mark_endpoints(EdgeFilterMode::NonManifold)
        .is_empty());

    // Mark endpoints under Naked returns 8 points (start + end for each of 4 naked edges).
    let marks = report.mark_endpoints(EdgeFilterMode::Naked);
    assert_eq!(marks.len(), 8);
    assert_eq!(marks[0].position, [0.0, 0.0, 1.0]);
    assert_eq!(marks[1].position, [1.0, 0.0, 1.0]);
    assert_eq!(marks[6].position, [0.0, 1.0, 1.0]);
    assert_eq!(marks[7].position, [0.0, 0.0, 1.0]);
}

#[test]
fn invalid_inputs_and_bounds_are_refused() {
    assert_eq!(
        classify_edge_faces(&[], false, None),
        Err(ShowEdgesError::EdgeHasNoFaces)
    );
    assert_eq!(
        classify_edge_faces(&[2], false, Some(2)),
        Err(ShowEdgesError::FaceIndexOutOfRange)
    );

    let mut nil_obj = closed_box_spec([0u8; 16], 0.0);
    assert_eq!(
        analyze_brep_objects(&[nil_obj.clone()]),
        Err(ShowEdgesError::NilObjectId)
    );
    nil_obj.object_id = obj_id(9);

    // Non-finite coordinate refused
    let mut bad_coord = nil_obj.clone();
    bad_coord.master_edges[0].overlay_polyline[0][0] = f64::NAN;
    assert_eq!(
        analyze_brep_objects(&[bad_coord]),
        Err(ShowEdgesError::NonFiniteCoordinate)
    );

    // Single-point polyline refused
    let mut short_poly = nil_obj;
    short_poly.master_edges[0].overlay_polyline.truncate(1);
    assert_eq!(
        analyze_brep_objects(&[short_poly]),
        Err(ShowEdgesError::InvalidPolyline)
    );
}

#[test]
fn c_abi_two_pass_maybe_uninit_and_pointer_guards() {
    // 4 edges:
    // 0: faces [0, 1], seam=0 -> Interior
    // 1: faces [0], seam=0    -> Naked
    // 2: faces [0], seam=1    -> Interior (seam)
    // 3: faces [0, 1, 2], seam=0 -> NonManifold
    let trim_counts = [2u32, 1, 1, 3];
    let seams = [0u8, 0, 1, 0];
    let faces = [0u32, 1, 0, 0, 0, 1, 2];

    // Pass 1: MaybeUninit counts, null output classes -> STATUS_CAPACITY
    let mut counts_uninit = MaybeUninit::<ShowEdgesCountsV1>::uninit();
    let status1 = unsafe {
        narwhal_pure_core_show_edges_classify_v1(
            trim_counts.as_ptr(),
            seams.as_ptr(),
            trim_counts.len(),
            faces.as_ptr(),
            faces.len(),
            ptr::null_mut(),
            0,
            counts_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(status1, STATUS_CAPACITY);
    let counts = unsafe { counts_uninit.assume_init() };
    assert_eq!(
        counts,
        ShowEdgesCountsV1 {
            total_edges: 4,
            interior_edges: 2,
            naked_edges: 1,
            non_manifold_edges: 1,
        }
    );

    // Pass 2: MaybeUninit outputs -> STATUS_OK
    let mut out_classes: [MaybeUninit<u8>; 4] = [MaybeUninit::uninit(); 4];
    let mut counts2_uninit = MaybeUninit::<ShowEdgesCountsV1>::uninit();
    let status2 = unsafe {
        narwhal_pure_core_show_edges_classify_v1(
            trim_counts.as_ptr(),
            seams.as_ptr(),
            trim_counts.len(),
            faces.as_ptr(),
            faces.len(),
            out_classes.as_mut_ptr().cast::<u8>(),
            out_classes.len(),
            counts2_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(status2, STATUS_OK);
    let counts2 = unsafe { counts2_uninit.assume_init() };
    assert_eq!(counts2, counts);
    let classes: Vec<u8> = out_classes
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(
        classes,
        vec![
            EDGE_CLASS_INTERIOR,
            EDGE_CLASS_NAKED,
            EDGE_CLASS_INTERIOR,
            EDGE_CLASS_NON_MANIFOLD
        ]
    );

    // Null out_counts -> STATUS_POINTER_ERROR
    let mut scratch = [0xAAu8; 4];
    assert_eq!(
        unsafe {
            narwhal_pure_core_show_edges_classify_v1(
                trim_counts.as_ptr(),
                seams.as_ptr(),
                trim_counts.len(),
                faces.as_ptr(),
                faces.len(),
                scratch.as_mut_ptr(),
                scratch.len(),
                ptr::null_mut(),
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(scratch, [0xAAu8; 4]);

    // Overlap between input `seams` and output `out_classes` -> STATUS_POINTER_ERROR
    let mut shared = [0u8, 0, 1, 0];
    let mut sentinel_counts = ShowEdgesCountsV1 {
        total_edges: 99,
        interior_edges: 99,
        naked_edges: 99,
        non_manifold_edges: 99,
    };
    assert_eq!(
        unsafe {
            narwhal_pure_core_show_edges_classify_v1(
                trim_counts.as_ptr(),
                shared.as_ptr(),
                trim_counts.len(),
                faces.as_ptr(),
                faces.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut sentinel_counts,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(sentinel_counts.total_edges, 99);

    // Overlap between `out_classes` and `out_counts` -> STATUS_POINTER_ERROR
    let mut overlap_counts = ShowEdgesCountsV1::default();
    assert_eq!(
        unsafe {
            narwhal_pure_core_show_edges_classify_v1(
                trim_counts.as_ptr(),
                seams.as_ptr(),
                trim_counts.len(),
                faces.as_ptr(),
                faces.len(),
                (&mut overlap_counts as *mut ShowEdgesCountsV1).cast::<u8>(),
                4,
                &mut overlap_counts,
            )
        },
        STATUS_POINTER_ERROR
    );

    // Combined MAX_TOTAL_RECORDS bound check -> STATUS_INVALID_INPUT without write
    assert_eq!(
        unsafe {
            narwhal_pure_core_show_edges_classify_v1(
                trim_counts.as_ptr(),
                seams.as_ptr(),
                MAX_TOTAL_RECORDS,
                faces.as_ptr(),
                faces.len(),
                scratch.as_mut_ptr(),
                scratch.len(),
                &mut sentinel_counts,
            )
        },
        STATUS_INVALID_INPUT
    );
    assert_eq!(sentinel_counts.total_edges, 99);

    // Empty edge_count = 0 with null output -> STATUS_OK
    let mut empty_counts = MaybeUninit::<ShowEdgesCountsV1>::uninit();
    assert_eq!(
        unsafe {
            narwhal_pure_core_show_edges_classify_v1(
                ptr::null(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                empty_counts.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(
        unsafe { empty_counts.assume_init() },
        ShowEdgesCountsV1::default()
    );
}

/// A square of two quads sharing an edge, the right one on vertices of its own: the
/// shared edge is unwelded, the outline naked; welded, the shared edge is not shown. A
/// third face on the shared edge makes it non-manifold.
#[test]
fn mesh_edges_naked_unwelded_and_non_manifold() {
    use narwhal_pure_core::show_edges::{classify_mesh_edges, EdgeFilterMode, MeshEdgeClass};
    let v = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [1., 0., 0.],
        [2., 0., 0.],
        [2., 1., 0.],
        [1., 1., 0.],
        [1., 0., 1.],
    ];
    let split = classify_mesh_edges(&v, &[[0, 1, 2, 3], [4, 5, 6, 7]]).unwrap();
    let of =
        |c: MeshEdgeClass, e: &[([u32; 2], MeshEdgeClass)]| e.iter().filter(|x| x.1 == c).count();
    assert_eq!(of(MeshEdgeClass::Naked, &split), 6);
    assert_eq!(of(MeshEdgeClass::Unwelded, &split), 1);
    assert_eq!(split.len(), 7);
    assert!(
        split.contains(&([1, 2], MeshEdgeClass::Unwelded)),
        "{split:?}"
    );
    let welded = classify_mesh_edges(&v, &[[0, 1, 2, 3], [1, 5, 6, 2]]).unwrap();
    assert_eq!(welded.len(), 6);
    assert!(welded.iter().all(|e| e.1 == MeshEdgeClass::Naked));
    let fin = classify_mesh_edges(&v, &[[0, 1, 2, 3], [1, 5, 6, 2], [1, 2, 8, 8]]).unwrap();
    assert_eq!(of(MeshEdgeClass::NonManifold, &fin), 1);
    assert!(fin.contains(&([1, 2], MeshEdgeClass::NonManifold)));
    assert!(MeshEdgeClass::Unwelded.shown_by(EdgeFilterMode::All));
    assert!(!MeshEdgeClass::Unwelded.shown_by(EdgeFilterMode::Naked));
    assert!(MeshEdgeClass::NonManifold.shown_by(EdgeFilterMode::NonManifold));
    assert_eq!(classify_mesh_edges(&v, &[[0, 1, 99, 99]]), None);
}
