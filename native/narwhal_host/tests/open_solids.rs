#![cfg(feature = "exact")]
// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening exact solids replays each recipe once and shows the same solids (#1266).
//! Needs the openNURBS reader and OCCT.
#[path = "../benches/open_solids/fixture.rs"]
mod fixture;

use narwhal_host::authority::Authority;
use narwhal_host::document::{Document, Geometry};
use narwhal_host::exact::{self, Source, Work};
use narwhal_host::Scene;
use std::ops::Range;
use std::path::{Path, PathBuf};

fn file(name: &str, solids: Range<usize>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("narwhal-open-solids-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    fixture::write(solids, &path);
    path
}

fn open(path: &Path) -> (Authority, Scene, Work) {
    let before = exact::work_on_this_thread();
    let (authority, shown, lost) = Authority::open_reported(path).unwrap();
    assert!(lost.is_empty(), "{lost:?}");
    let mut scene = Scene::new(Document::default(), 1920.0, 1080.0);
    scene.replace_document(shown);
    let mut work = exact::work_on_this_thread();
    work.replays -= before.replays;
    work.meshes -= before.meshes;
    work.replaying -= before.replaying;
    work.meshing -= before.meshing;
    (authority, scene, work)
}

/// Each test has solids of its own: a recipe checked once in a process is not checked again.
#[test]
fn an_open_replays_each_recipe_once() {
    for (name, solids) in [("once.3dm", 0..16), ("once.narwhal", 300..316)] {
        let path = file(name, solids);
        let (_, scene, work) = open(&path);
        assert_eq!(scene.doc.objects.len(), 16);
        assert_eq!(work.replays, 16, "{name}");
        // Kernel time and display time are told apart, and neither is lost.
        assert!(work.meshes >= 16, "{name}: {work:?}");
        assert!(!work.replaying.is_zero() && !work.meshing.is_zero());
    }
}

/// A later view scale tessellates the masters again and replays nothing.
#[test]
fn zooming_after_an_open_replays_nothing() {
    let (_, mut scene, _) = open(&file("zoom.3dm", 400..408));
    let before = exact::work_on_this_thread();
    for v in &mut scene.views {
        v.camera.zoom_extents([0.0; 3], [2.0, 2.0, 1.0]);
    }
    scene.refresh_wires();
    let after = exact::work_on_this_thread();
    assert_eq!(after.meshes - before.meshes, 8);
    assert_eq!(after.replays, before.replays);
}

/// The opened masters are what a replay of the stored recipes gives, and the display made
/// from them is the display made by replaying.
#[test]
fn the_opened_solids_are_those_of_their_recipes() {
    let solids = 500..516;
    for name in ["same.3dm", "same.narwhal"] {
        let (authority, scene, _) = open(&file(name, solids.clone()));
        assert_eq!(authority.doc.objects().count(), solids.len());
        for (k, o) in solids.clone().zip(authority.doc.objects()) {
            let fresh = exact::replay(&fixture::recipe(k).to_string()).unwrap();
            let want = exact::inspect_brep(&fresh).unwrap();
            let got = exact::inspect_brep(&o.master.as_ref().unwrap().bintools).unwrap();
            let shown = scene.doc.objects.iter().find(|s| s.id == o.id.0).unwrap();
            let Geometry::Solid(source @ Source::Recipe(_)) = &shown.geometry else {
                panic!("solid {k} is not shown from its recipe");
            };
            let facts = scene.exact.facts(&o.id.0, source).unwrap();
            for i in [got, facts.topology.clone().unwrap()] {
                assert_eq!((i.valid, i.airtight), (1, 1), "solid {k}");
                assert_eq!(i.kinds, want.kinds, "solid {k}");
                assert_eq!(i.edge_count, want.edge_count, "solid {k}");
                let off = (i.volume - want.volume).abs();
                assert!(off <= 1e-9 * want.volume, "solid {k}: {off}");
            }
        }
        let mut replayed = scene.doc.clone();
        replayed.masters = Default::default();
        let mut other = Scene::new(Document::default(), 1920.0, 1080.0);
        other.replace_document(replayed);
        assert_eq!(scene.shaded.positions, other.shaded.positions);
        assert_eq!(scene.shaded.triangles, other.shaded.triangles);
        assert_eq!(scene.wires.points, other.wires.points);
    }
}

/// The volumes of the plain solids and the drilled ones, in closed form.
#[test]
fn the_fixture_has_the_volumes_it_should() {
    for (k, want) in [
        (0, 12.0 * 8.0 * 4.0),
        // An L of 12.01 x 8 and 9 x 2, 4 high; its vertical edge loses a quarter circle.
        (
            1,
            (12.01 * 8.0 + 18.0) * 4.0 - (1.0 - std::f64::consts::FRAC_PI_4) * 0.25 * 4.0,
        ),
    ] {
        let bytes = exact::replay(&fixture::recipe(k).to_string()).unwrap();
        let got = exact::inspect_brep(&bytes).unwrap().volume;
        assert!((got - want).abs() <= 1e-9 * want, "solid {k}: {got} {want}");
    }
}
