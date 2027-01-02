// SPDX-License-Identifier: GPL-3.0-or-later
//! SubD S3: the cage <-> ON_SubD shim and the openNURBS limit oracle.
//!
//! The foreign SubDs come from openNURBS itself (`ON_SubD::CreateSubDBox`), not from a
//! cage, so a cage reader that drops or re-derives anything shows as a geometry-hash
//! difference. MEASURED 2027-01-01: no owner .3dm under More_Data holds a SubD (rhino3dm
//! scan of all 21 files), so the owner-file round trip is carried by these references.
//!
//! The limit fixtures (`native/subd_core/tests/fixtures/limit/*.txt`) are openNURBS'
//! limit points and normals at levels 0..=2, for S4: set NARWHAL_WRITE_SUBD_FIXTURES=1 to rewrite them; otherwise they must
//! equal what the shim answers now.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use narwhal_host_document::subd::{
    archive_from_cage, cage_from_archive, geometry_hash, limit, reference_box,
};
use narwhal_subd_core::{subdivide, Cage, EdgeTag, VertexTag};

fn box_corners(x: f64, y: f64, z: f64) -> [[f64; 3]; 8] {
    [
        [0.0, 0.0, 0.0],
        [x, 0.0, 0.0],
        [x, y, 0.0],
        [0.0, y, 0.0],
        [0.0, 0.0, z],
        [x, 0.0, z],
        [x, y, z],
        [0.0, y, z],
    ]
}

/// openNURBS' smooth 1x1x1, smooth 3x2x4 and creased 2x2x2 boxes.
fn references() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "box_1x1x1",
            reference_box(&box_corners(1.0, 1.0, 1.0), [1, 1, 1], 0.0).expect("box"),
        ),
        (
            "box_3x2x4",
            reference_box(&box_corners(3.0, 2.0, 4.0), [3, 2, 4], 0.0).expect("box"),
        ),
        (
            "box_crease_2x2x2",
            reference_box(&box_corners(2.0, 1.0, 1.5), [2, 2, 2], 5.0).expect("box"),
        ),
    ]
}

#[test]
fn foreign_subd_round_trips_through_the_cage_hash_equal() {
    for (name, archive) in references() {
        let read = cage_from_archive(&archive).expect(name);
        let again = read.archive().expect(name);
        assert_eq!(
            geometry_hash(&archive).unwrap(),
            geometry_hash(&again).unwrap(),
            "{name}: cage -> ON_SubD changed the openNURBS geometry"
        );
        let back = cage_from_archive(&again).expect(name);
        assert_eq!(read.cage.content_hash(), back.cage.content_hash(), "{name}");
        let on_ids: Vec<u32> = read.vertex_ids.iter().map(|v| v.1).collect();
        assert_eq!(
            on_ids,
            (1..=on_ids.len() as u32).collect::<Vec<_>>(),
            "{name}"
        );
    }
}

#[test]
fn foreign_box_tags_are_read_as_the_cage_rule() {
    let refs = references();
    let smooth = cage_from_archive(&refs[0].1).unwrap().cage;
    assert_eq!(
        (
            smooth.vertex_count(),
            smooth.edge_count(),
            smooth.face_count()
        ),
        (8, 12, 6)
    );
    assert!(smooth
        .vertex_ids()
        .all(|v| smooth.vertex_tag(v).unwrap() == VertexTag::Smooth));
    let creased = cage_from_archive(&refs[2].1).unwrap().cage;
    let count = |t| {
        creased
            .vertex_ids()
            .filter(|&v| creased.vertex_tag(v).unwrap() == t)
            .count()
    };
    // 2x2x2 faces per side: 8 cube corners, 12 edge midpoints on creases, 6 face centres.
    assert_eq!(
        [
            count(VertexTag::Corner),
            count(VertexTag::Crease),
            count(VertexTag::Smooth)
        ],
        [8, 12, 6]
    );
    let creases = creased
        .edge_ids()
        .filter(|&e| creased.edge_tag(e).unwrap() == EdgeTag::Crease)
        .count();
    assert_eq!(creases, 24);
}

#[test]
fn semi_sharp_creases_are_refused_by_name() {
    let archive = reference_box(&box_corners(1.0, 1.0, 1.0), [1, 1, 1], 2.0).unwrap();
    let err = cage_from_archive(&archive).unwrap_err().to_string();
    assert!(err.contains("semi-sharp"), "{err}");
    let err = limit(&archive, 1).unwrap_err().to_string();
    assert!(err.contains("semi-sharp"), "{err}");
}

#[test]
fn a_cage_is_accepted_only_with_its_own_tags() {
    // Cage -> ON_SubD -> cage keeps a pinned corner on a straight boundary and a dart.
    let pts = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.3],
        [2.0, 1.0, 0.0],
        [0.0, 2.0, 0.0],
        [1.0, 2.0, 0.0],
        [2.0, 2.0, 0.0],
    ];
    let faces = [[0, 1, 4, 3], [1, 2, 5, 4], [3, 4, 7, 6], [4, 5, 8, 7]];
    let mut cage = Cage::from_faces(&pts, &faces).unwrap();
    let v: Vec<_> = cage.vertex_ids().collect();
    cage.set_corner(v[1], true).unwrap();
    let e = cage.edge_between(v[4], v[5]).unwrap();
    cage.set_edge_crease(e, true).unwrap();
    assert_eq!(cage.vertex_tag(v[1]).unwrap(), VertexTag::Corner);
    assert_eq!(cage.vertex_tag(v[4]).unwrap(), VertexTag::Dart);
    let archive = archive_from_cage(&cage).unwrap();
    let back = cage_from_archive(&archive).unwrap().cage;
    assert_eq!(back.content_hash(), cage.content_hash());
    let on = limit(&archive, 0).unwrap();
    assert_eq!(on[0][1].tag, VertexTag::Corner);
    assert_eq!(on[0][4].tag, VertexTag::Dart);
    assert_eq!(
        on[0][1].limit, pts[1],
        "a corner's limit point is its cage point"
    );
}

/// A cage from a subd_core S2 fixture (`v`, `f`, `c` crease, `p` pin lines).
fn s2_cage(name: &str) -> Cage {
    let text = fs::read_to_string(subd_fixtures().join("subdivide").join(name)).expect(name);
    let (mut points, mut faces, mut creases, mut pins) = (vec![], vec![], vec![], vec![]);
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let int = |i: usize| w[i].parse::<usize>().unwrap();
        match w.first().copied() {
            Some("v") => points.push([1, 2, 3].map(|i| w[i].parse::<f64>().unwrap())),
            Some("f") => faces.push((2..2 + int(1)).map(int).collect::<Vec<_>>()),
            Some("c") => creases.push((int(1), int(2))),
            Some("p") => pins.push(int(1)),
            _ => {}
        }
    }
    let mut cage = Cage::from_faces(&points, &faces).unwrap();
    let v: Vec<_> = cage.vertex_ids().collect();
    for (a, b) in creases {
        let e = cage.edge_between(v[a], v[b]).unwrap();
        cage.set_edge_crease(e, true).unwrap();
    }
    for p in pins {
        cage.set_corner(v[p], true).unwrap();
    }
    cage
}

fn subd_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../subd_core/tests/fixtures")
}

/// S2 parity through the shim: openNURBS' level-1 control points of a cage equal
/// subd_core's `subdivide` of the same cage (as a set, 1e-12), tags included.
#[test]
fn opennurbs_level_one_equals_subd_core_subdivide() {
    for name in [
        "box_darts_smoothx.txt",
        "pentagon_prism.txt",
        "l_sheet_concave_corner.txt",
    ] {
        let cage = s2_cage(name);
        let on = limit(&archive_from_cage(&cage).unwrap(), 1).unwrap();
        let ours = subdivide(&cage).unwrap();
        assert_eq!(on[1].len(), ours.vertex_count(), "{name}");
        for v in ours.vertex_ids() {
            let p = ours.point(v).unwrap();
            let tag = ours.vertex_tag(v).unwrap();
            assert!(
                on[1]
                    .iter()
                    .any(|o| o.tag == tag && (0..3).all(|k| (o.control[k] - p[k]).abs() <= 1e-12)),
                "{name}: subd_core vertex {p:?} {tag:?} is not an openNURBS level-1 vertex"
            );
        }
    }
}

fn fixture_text(cage: &Cage, archive: &[u8]) -> String {
    let mut s = String::new();
    let v: Vec<_> = cage.vertex_ids().collect();
    for &id in &v {
        let p = cage.point(id).unwrap();
        writeln!(s, "v {:?} {:?} {:?}", p[0], p[1], p[2]).unwrap();
    }
    let at = |x| v.iter().position(|&y| y == x).unwrap();
    for f in cage.face_ids() {
        let vs = cage.face_vertices(f).unwrap();
        write!(s, "f {}", vs.len()).unwrap();
        for x in vs {
            write!(s, " {}", at(x)).unwrap();
        }
        s.push('\n');
    }
    for e in cage.edge_ids() {
        if cage.edge_tag(e).unwrap() == EdgeTag::Crease && !cage.is_boundary(e).unwrap() {
            let [a, b] = cage.edge_vertices(e).unwrap();
            writeln!(s, "c {} {}", at(a), at(b)).unwrap();
        }
    }
    for &id in &v {
        if cage.is_pinned(id).unwrap() {
            writeln!(s, "p {}", at(id)).unwrap();
        }
    }
    let tag = |t| match t {
        VertexTag::Smooth => 'S',
        VertexTag::Crease => 'C',
        VertexTag::Corner => 'K',
        VertexTag::Dart => 'D',
    };
    for (level, vs) in limit(archive, 2).unwrap().iter().enumerate() {
        for o in vs {
            let [c, l, n] = [o.control, o.limit, o.normal];
            writeln!(
                s,
                "lv {level} {} {} {:?} {:?} {:?} {:?} {:?} {:?} {} {:?} {:?} {:?}",
                o.id,
                tag(o.tag),
                c[0],
                c[1],
                c[2],
                l[0],
                l[1],
                l[2],
                o.sector_face,
                n[0],
                n[1],
                n[2]
            )
            .unwrap();
        }
    }
    s
}

/// The openNURBS limit fixtures for S4: EVs are present in every cage (cube
/// corners are valence 3, the pyramid apex 4 triangles, the pentagon prism 5-gons).
#[test]
fn limit_fixtures_are_the_opennurbs_answers() {
    let mut cases: Vec<(String, Cage)> = references()
        .into_iter()
        .map(|(n, a)| (n.to_string(), cage_from_archive(&a).unwrap().cage))
        .collect();
    for name in [
        "box_darts_smoothx",
        "pentagon_prism",
        "pyramid",
        "l_sheet_concave_corner",
        "grid_pinned",
    ] {
        cases.push((name.to_string(), s2_cage(&format!("{name}.txt"))));
    }
    let dir = subd_fixtures().join("limit");
    let write = std::env::var("NARWHAL_WRITE_SUBD_FIXTURES").as_deref() == Ok("1");
    for (name, cage) in cases {
        let text = fixture_text(&cage, &archive_from_cage(&cage).unwrap());
        let path = dir.join(format!("{name}.txt"));
        if write {
            fs::create_dir_all(&dir).unwrap();
            fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&path).expect("limit fixture"),
            text,
            "{name}: openNURBS no longer answers the fixture"
        );
    }
}
