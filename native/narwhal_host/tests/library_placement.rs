// SPDX-License-Identifier: GPL-3.0-or-later
//! Library placement as the Python insert does it: the asset's box includes meshes, and an
//! asset in other units is scaled into the document's before the base is placed.
#![cfg(all(has_opennurbs, feature = "exact"))]
use narwhal_host::authority::Authority;
use narwhal_host_document as hd;
use std::path::{Path, PathBuf};

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "nw-libplace-{tag}-{}-{}",
            std::process::id(),
            hd::Id::new_random().to_uuid_string()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A .3dm holding one triangle mesh with x 10..12, y 20..24, z 5..6 in `units`.
fn mesh_asset(dir: &Path, units: u32) -> PathBuf {
    let obj = dir.join("tri.obj");
    std::fs::write(
        &obj,
        "v 10 20 5\nv 12 20 5\nv 12 24 6\nv 10 24 6\nf 1 2 3\nf 1 3 4\n",
    )
    .unwrap();
    let mut a = Authority::new().unwrap();
    let layer = a.doc.layers()[0].id;
    let mut t = a.doc.begin("Units");
    t.set_units(units, false).unwrap();
    t.commit();
    let mut t = a.doc.begin("Mesh");
    t.import_mesh_file(&obj, layer).unwrap();
    t.commit();
    let ids: Vec<hd::Id> = a.doc.object_ids().to_vec();
    let out = dir.join("asset.3dm");
    a.doc.export_3dm(&ids, &out).unwrap();
    out
}

fn union(a: &Authority) -> [f64; 6] {
    let mut u = [
        f64::INFINITY,
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for id in a.doc.object_ids() {
        let b = a.doc.placement_bounds(*id).unwrap();
        for k in 0..3 {
            u[k] = u[k].min(b[k]);
            u[k + 3] = u[k + 3].max(b[k + 3]);
        }
    }
    u
}

const WORLD: [[f64; 3]; 4] = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

#[test]
fn a_mesh_asset_is_placed_by_its_vertex_box() {
    if !hd::opennurbs_available() {
        return;
    }
    let s = Scratch::new("mesh");
    let doc_units = hd::Document::new().unwrap().units().0;
    let asset = mesh_asset(&s.0, doc_units);
    let mut a = Authority::new().unwrap();
    assert_eq!(a.import_placed(&asset, None, WORLD).unwrap(), 1);
    let b = union(&a);
    // bottom-centre of the box (11, 22, 5) lands on the plane origin
    assert!(close(b[0], -1.0) && close(b[3], 1.0), "{b:?}");
    assert!(close(b[1], -2.0) && close(b[4], 2.0), "{b:?}");
    assert!(close(b[2], 0.0) && close(b[5], 1.0), "{b:?}");
    assert_eq!(a.doc.undo_count(), 1, "one Undo step");
}

#[test]
fn an_asset_in_other_units_is_scaled_into_the_documents() {
    if !hd::opennurbs_available() {
        return;
    }
    let s = Scratch::new("units");
    let doc_units = hd::Document::new().unwrap().units().0;
    let from = if doc_units == hd::UNITS_INCHES {
        hd::UNITS_MILLIMETERS
    } else {
        hd::UNITS_INCHES
    };
    let factor = hd::Document::unit_scale(from, doc_units).unwrap();
    assert!((factor - 1.0).abs() > 1e-3);
    let asset = mesh_asset(&s.0, from);
    let mut a = Authority::new().unwrap();
    a.import_placed(&asset, Some([100.0, 0.0, 0.0]), WORLD)
        .unwrap();
    let b = union(&a);
    assert!(close(b[3] - b[0], 2.0 * factor), "{b:?}");
    assert!(close(b[4] - b[1], 4.0 * factor), "{b:?}");
    assert!(close(b[5] - b[2], 1.0 * factor), "{b:?}");
    // the scaled base (not the source base) sits on the drop point
    assert!(close((b[0] + b[3]) / 2.0, 100.0), "{b:?}");
    assert!(close(b[2], 0.0), "{b:?}");
    assert_eq!(a.doc.undo_count(), 1, "one Undo step");
}
