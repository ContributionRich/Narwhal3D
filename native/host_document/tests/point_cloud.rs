// SPDX-License-Identifier: GPL-3.0-or-later
//! Point clouds (ON_PointCloud) as a document object: built with colours and normals,
//! kept exactly through .3dm and .narwhal save + reopen, transformed exactly, displayed as
//! their points, and added / undone as one step.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::DisplayGeometry;
use narwhal_host_document::{build, Document};

fn cloud() -> build::PointCloudParts {
    build::PointCloudParts {
        points: vec![[0.1, 0.2, 0.3], [1.0 / 3.0, -2.5, 7.0], [1e6, 1e-9, -0.0]],
        colors: Some(vec![[255, 0, 0], [0, 128, 0], [1, 2, 3]]),
        normals: Some(vec![[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.6, 0.8, 0.0]]),
    }
}

fn built(p: &build::PointCloudParts) -> std::sync::Arc<[u8]> {
    build::point_cloud(&p.points, p.colors.as_deref(), p.normals.as_deref()).unwrap()
}

#[test]
fn a_point_cloud_survives_3dm_and_narwhal_save_and_reopen_exactly() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("ptcloud");
    let want = cloud();
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let object = doc.new_object(built(&want), layer).unwrap();
    let id = object.id;
    let mut tx = doc.begin("PointCloud");
    tx.add_object(object).unwrap();
    tx.commit();
    assert_eq!(doc.object(id).unwrap().geometry.class, "ON_PointCloud");
    assert_eq!(
        doc.display(id).unwrap(),
        DisplayGeometry::Points(want.points.clone())
    );
    let a = s.file("c.3dm");
    doc.save_3dm(&a).unwrap();
    let again = Document::open_3dm(&a).unwrap();
    let got = build::point_cloud_parts(&again.geometry_archive(id).unwrap()).unwrap();
    assert_eq!(got, want, ".3dm");
    let n = s.file("c.narwhal");
    doc.save_narwhal(&n).unwrap();
    let again = Document::open_narwhal(&n).unwrap();
    let got = build::point_cloud_parts(&again.geometry_archive(id).unwrap()).unwrap();
    assert_eq!(got, want, ".narwhal");
    // without colours or normals: none invented
    let plain = build::point_cloud(&want.points, None, None).unwrap();
    let p = build::point_cloud_parts(&plain).unwrap();
    assert_eq!((p.colors, p.normals), (None, None));
    assert!(build::point_cloud(&[], None, None).is_err());
}

#[test]
fn a_point_cloud_moves_exactly_and_its_add_undoes() {
    if !require_opennurbs() {
        return;
    }
    let want = cloud();
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let object = doc.new_object(built(&want), layer).unwrap();
    let id = object.id;
    let mut tx = doc.begin("PointCloud");
    tx.add_object(object).unwrap();
    tx.commit();
    let mut m = [0.0; 16];
    (m[0], m[5], m[10], m[15]) = (1.0, 1.0, 1.0, 1.0);
    (m[3], m[7], m[11]) = (10.0, -20.0, 0.5);
    let moved = doc.transformed_object(id, &m).unwrap();
    let narwhal_host_document::Payload::Archive(bytes) = &moved.geometry.payload else {
        panic!("a transformed object carries its archive")
    };
    let got = build::point_cloud_parts(bytes).unwrap();
    let shifted: Vec<_> = want
        .points
        .iter()
        .map(|p| [p[0] + 10.0, p[1] - 20.0, p[2] + 0.5])
        .collect();
    assert_eq!(got.points, shifted);
    assert_eq!(got.colors, want.colors);
    assert_eq!(got.normals, want.normals, "a translation keeps the normals");
    assert!(doc.can_undo());
    assert_eq!(doc.undo_name(), Some("PointCloud"));
    doc.undo().unwrap();
    assert!(doc.object(id).is_none(), "Undo removes the added cloud");
}
