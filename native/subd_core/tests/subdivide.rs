//! Subdivision parity with openNURBS `ON_SubD`.
//!
//! Each `tests/fixtures/subdivide/*.txt` holds a cage (`v`, `f`, `c` crease
//! edge, `p` pinned vertex), an operation (`op global N` or `op local faces..`)
//! and the vertices openNURBS produced for it (`out_v x y z tag`, tag S/C/K/D)
//! with its `out_counts vertices edges faces`. The expected lines were written
//! once by a throwaway C++ program linked against the pinned openNURBS build
//! (`ON_SubD::GlobalSubdivide` / `ON_SubD::LocalSubdivide`, tags set by the
//! `ON_SubDVertex::SuggestedVertexTag` rule). The fixtures carry darts,
//! SmoothX edges, crease chains, cube corners, pinned straight and concave
//! boundary corners, triangles and pentagons: a smooth-only cube cannot expose
//! a wrong tagged-end rule.

mod common;

use std::fs;
use std::path::Path;

use narwhal_subd_core::{
    subdivide, subdivide_faces, subdivide_levels, Cage, FaceId, SubdivideError, VertexTag,
};

struct Fixture {
    cage: Cage,
    global: Option<u32>,
    local: Vec<FaceId>,
    local_faces: Vec<usize>,
    expected: Vec<([f64; 3], char)>,
    counts: [usize; 3],
}

fn load(name: &str) -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/subdivide")
        .join(name);
    let text = fs::read_to_string(&path).expect("fixture");
    let (mut points, mut faces, mut creases, mut pins) = (vec![], vec![], vec![], vec![]);
    let (mut global, mut local_faces, mut expected, mut counts) = (None, vec![], vec![], [0; 3]);
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let key = words.next().unwrap_or("");
        let rest: Vec<&str> = words.collect();
        let num = |i: usize| rest[i].parse::<f64>().expect("number");
        let int = |i: usize| rest[i].parse::<usize>().expect("index");
        match key {
            "v" => points.push([num(0), num(1), num(2)]),
            "f" => faces.push((1..=int(0)).map(int).collect::<Vec<_>>()),
            "c" => creases.push((int(0), int(1))),
            "p" => pins.push(int(0)),
            "op" if rest[0] == "global" => global = Some(int(1) as u32),
            "op" => local_faces = (1..rest.len()).map(int).collect(),
            "out_v" => expected.push(([num(0), num(1), num(2)], rest[3].chars().next().unwrap())),
            "out_counts" => counts = [int(0), int(1), int(2)],
            _ => {}
        }
    }
    let mut cage = Cage::from_faces(&points, &faces).expect("fixture cage");
    for (a, b) in creases {
        let e = common::edge(&cage, a, b);
        cage.set_edge_crease(e, true).expect("crease");
    }
    for p in pins {
        let v = common::vertex(&cage, p);
        cage.set_corner(v, true).expect("pin");
    }
    let ids: Vec<FaceId> = cage.face_ids().collect();
    let local = local_faces.iter().map(|&i| ids[i]).collect();
    Fixture {
        cage,
        global,
        local,
        local_faces,
        expected,
        counts,
    }
}

fn run(fx: &Fixture) -> Cage {
    match fx.global {
        Some(n) => subdivide_levels(&fx.cage, n).expect("subdivide"),
        None => subdivide_faces(&fx.cage, &fx.local).expect("subdivide faces"),
    }
}

fn tag_char(t: VertexTag) -> char {
    match t {
        VertexTag::Smooth => 'S',
        VertexTag::Crease => 'C',
        VertexTag::Corner => 'K',
        VertexTag::Dart => 'D',
    }
}

/// Every openNURBS vertex has exactly one Rust vertex at the same place
/// (within 1e-12) with the same tag, and the counts agree.
fn assert_matches_opennurbs(name: &str) {
    let fx = load(name);
    let out = run(&fx);
    assert_eq!(
        [out.vertex_count(), out.edge_count(), out.face_count()],
        fx.counts,
        "{name}: vertex/edge/face counts"
    );
    let ours: Vec<([f64; 3], char)> = out
        .vertex_ids()
        .map(|v| (out.point(v).unwrap(), tag_char(out.vertex_tag(v).unwrap())))
        .collect();
    let mut used = vec![false; ours.len()];
    for (p, tag) in &fx.expected {
        let hit = ours
            .iter()
            .enumerate()
            .position(|(i, (q, _))| !used[i] && (0..3).all(|k| (p[k] - q[k]).abs() <= 1e-12));
        let Some(i) = hit else {
            panic!("{name}: openNURBS vertex {p:?} ({tag}) has no Rust counterpart");
        };
        used[i] = true;
        assert_eq!(ours[i].1, *tag, "{name}: tag of vertex at {p:?}");
    }
}

#[test]
fn box_level_1_matches_opennurbs() {
    assert_matches_opennurbs("box_level1.txt");
}

#[test]
fn box_level_2_matches_opennurbs() {
    assert_matches_opennurbs("box_level2.txt");
}

#[test]
fn darts_and_smooth_x_edges_match_opennurbs() {
    assert_matches_opennurbs("box_darts_smoothx.txt");
}

#[test]
fn crease_chain_sectors_match_opennurbs() {
    assert_matches_opennurbs("box_crease_loop.txt");
}

#[test]
fn three_crease_cube_corner_matches_opennurbs() {
    assert_matches_opennurbs("box_corner.txt");
}

#[test]
fn pinned_boundary_corners_match_opennurbs() {
    assert_matches_opennurbs("grid_pinned.txt");
}

#[test]
fn pinned_concave_corner_matches_opennurbs() {
    assert_matches_opennurbs("l_sheet_concave_corner.txt");
}

#[test]
fn triangles_match_opennurbs() {
    assert_matches_opennurbs("pyramid.txt");
}

#[test]
fn pentagons_match_opennurbs() {
    assert_matches_opennurbs("pentagon_prism.txt");
}

#[test]
fn local_subdivide_on_a_box_matches_opennurbs() {
    assert_matches_opennurbs("box_local_two_faces.txt");
}

#[test]
fn local_subdivide_on_a_sheet_matches_opennurbs() {
    assert_matches_opennurbs("grid_local.txt");
}

#[test]
fn face_subset_leaves_the_outside_untouched() {
    let fx = load("grid_local.txt");
    let out = run(&fx);
    let before: Vec<_> = fx.cage.vertex_ids().collect();
    let after: Vec<_> = out.vertex_ids().collect();
    let marked: Vec<usize> = fx.local_faces.clone();
    let faces: Vec<_> = fx.cage.face_ids().collect();
    // A vertex moves only if all of its edges lie on marked faces.
    let mut moved = 0;
    for (i, &v) in before.iter().enumerate() {
        let inside = fx.cage.vertex_edges(v).unwrap().iter().all(|&e| {
            fx.cage
                .edge_halfedges(e)
                .unwrap()
                .iter()
                .any(|h| marked.iter().any(|&m| faces[m] == h.face))
        });
        let (p, q) = (fx.cage.point(v).unwrap(), out.point(after[i]).unwrap());
        if inside {
            moved += usize::from(p != q);
        } else {
            assert_eq!(p, q, "outside vertex {i} moved");
        }
    }
    assert!(moved > 0, "the subdivided region must move");
    // Unmarked faces keep their corners in order (midpoints only inserted).
    let out_faces: Vec<Vec<[f64; 3]>> = out
        .face_ids()
        .map(|f| {
            out.face_vertices(f)
                .unwrap()
                .iter()
                .map(|&v| out.point(v).unwrap())
                .collect()
        })
        .collect();
    for (k, &f) in faces.iter().enumerate() {
        if marked.contains(&k) {
            continue;
        }
        let corners: Vec<[f64; 3]> = fx
            .cage
            .face_vertices(f)
            .unwrap()
            .iter()
            .map(|&v| fx.cage.point(v).unwrap())
            .collect();
        assert!(
            out_faces.iter().any(|o| {
                let kept: Vec<_> = o.iter().filter(|p| corners.contains(p)).collect();
                kept.len() == corners.len()
                    && (0..corners.len()).any(|s| {
                        (0..corners.len()).all(|j| *kept[j] == corners[(j + s) % corners.len()])
                    })
            }),
            "unmarked face {k} lost its corners"
        );
    }
    assert_eq!(out.face_count(), fx.cage.face_count() - 4 + 16);
}

#[test]
fn subdivision_keeps_creases_pins_and_validity() {
    let fx = load("box_corner.txt");
    let out = subdivide(&fx.cage).unwrap();
    out.validate().unwrap();
    let corner = common::vertex(&out, 0);
    assert_eq!(
        out.point(corner).unwrap(),
        fx.cage.point(common::vertex(&fx.cage, 0)).unwrap()
    );
    assert_eq!(out.vertex_tag(corner).unwrap(), VertexTag::Corner);
    let creases = out
        .edge_ids()
        .filter(|&e| out.edge_tag(e).unwrap() == narwhal_subd_core::EdgeTag::Crease)
        .count();
    assert_eq!(creases, 6, "three creases split into six");

    let pinned = load("grid_pinned.txt");
    let out = subdivide(&pinned.cage).unwrap();
    let pins = out
        .vertex_ids()
        .filter(|&v| out.is_pinned(v).unwrap())
        .count();
    assert_eq!(pins, 4);
}

#[test]
fn refusals_are_named() {
    assert_eq!(
        subdivide(&Cage::new()).unwrap_err(),
        SubdivideError::EmptyCage
    );
    let cube = common::cube();
    assert_eq!(
        subdivide_faces(&cube, &[]).unwrap_err(),
        SubdivideError::NoFacesSelected
    );
    // A pinned interior vertex with no crease has no corner sector.
    let mut cube = common::cube();
    cube.set_corner(common::vertex(&cube, 0), true).unwrap();
    let err = subdivide(&cube).unwrap_err();
    assert!(matches!(err, SubdivideError::CornerSectorUnbounded { .. }));
    assert!(err.to_string().contains("not bounded by two creases"));
    // A stale face id is refused.
    let mut cube = common::cube();
    let f = cube.face_ids().next().unwrap();
    cube.remove_faces(&[f]).unwrap();
    assert!(matches!(
        subdivide_faces(&cube, &[f]).unwrap_err(),
        SubdivideError::Cage(_)
    ));
}
