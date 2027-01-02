// SPDX-License-Identifier: GPL-3.0-or-later
//! SetUserText `AttachTo=Object` (#68, #199): text on the geometry itself is saved and comes
//! back from both file formats, for every kind of object the host stores.
use super::tests::{app, typed};
use super::App;
use narwhal_host_document as hd;
use std::path::PathBuf;

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn select(a: &mut App, id: hd::Id) {
    let at = a.scene.doc.objects.iter().position(|o| o.id == id.0);
    a.scene.selected = vec![at.expect("shown") as u32];
    a.sync();
}

/// The user's entries on an object's geometry, without the app's own.
fn texts(d: &hd::Document, id: hd::Id) -> Vec<(String, String)> {
    let mut v = d.object(id).unwrap().geometry.user_strings.clone();
    v.retain(|(k, _)| !narwhal_pure_core::user_text_policy::is_reserved_internal_key(k));
    v
}

fn one(k: &str, v: &str) -> Vec<(String, String)> {
    vec![(k.into(), v.into())]
}

struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("narwhal-objtext-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Saves as `.narwhal` and as a `.3dm` copy, opens each in a fresh app and returns both.
fn reopened(a: &mut App, dir: &Dir) -> Vec<(&'static str, App)> {
    ["narwhal", "3dm"]
        .into_iter()
        .map(|ext| {
            let file = dir.0.join(format!("a.{ext}"));
            let authority = a.history.authority.as_mut().unwrap();
            authority.save_or_copy(&file).unwrap();
            let mut b = app();
            typed(&mut b, &format!("Open {}\n", file.display()));
            assert!(last(&b).starts_with("Opened"), "{ext}: {}", last(&b));
            (ext, b)
        })
        .collect()
}

/// Every kind of object, each made by its own command.
fn one_of_each(a: &mut App) {
    for keys in [
        "Line\n0,0,0\n5,0,0\n",
        "Point\n0,1,0\n",
        "Circle\n10,0,0\n2\n",
        "Curve\n0,10,0\n1,11,0\n2,10,0\n3,11,0\n\n",
        "Plane\n20,0,0\n23,2,0\n",
        "MeshBox\nXCount=1\nYCount=1\nZCount=1\n30,0,0\n32,2,0\n2\n",
        "Text\n40,1,0\nabc\n",
        "Leader\n50,0,0\n51,1,0\n52,1,0\n\nnote\n",
        "Dim\n60,0,0\n63,0,0\n61,1,0\n",
        "EvaluatePt\nLabel=On\nStyle=Dot\n1,2,3\n\n",
    ] {
        typed(a, keys);
    }
    let named = |a: &App, n: &str| {
        let o = doc(a).objects().find(|o| o.attributes.name.starts_with(n));
        o.unwrap_or_else(|| panic!("no {n}")).id
    };
    let circle = named(a, "Circle");
    select(a, circle);
    typed(a, "Hatch\n\n");
    if cfg!(feature = "exact") {
        typed(a, "Box\n70,0,0\n72,2,0\n3\n");
        typed(a, "Sphere\n80,0,0\n2\n");
    }
    // A point cloud and a block instance.
    typed(a, "Point\n90,0,0\nPoint\n91,0,0\n");
    let n = a.scene.doc.objects.len() as u32;
    a.scene.selected = vec![n - 2, n - 1];
    a.sync();
    typed(a, "PointCloud\n");
    let line = named(a, "Line");
    let authority = a.history.authority.as_mut().unwrap();
    authority
        .step("block", |t| t.create_block("Part", [0.; 3], &[line]))
        .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.sync();
}

#[test]
fn object_text_is_saved_and_reopened_for_every_kind_of_object() {
    let dir = Dir::new("kinds");
    let mut a = app();
    one_of_each(&mut a);
    // The line now lives in the block definition; only its instance can be picked.
    let ids: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
    assert_eq!(ids.len() + 1, doc(&a).objects().count());
    let classes: Vec<String> = {
        let c = ids.iter().map(|i| doc(&a).object(*i).unwrap());
        c.map(|o| o.geometry.class.clone()).collect()
    };
    for kind in [
        "ON_Point",
        "ON_NurbsCurve",
        "ON_Brep",
        "ON_Mesh",
        "ON_Text",
        "ON_Leader",
        "ON_DimLinear",
        "ON_TextDot",
        "ON_Hatch",
        "ON_PointCloud",
        "ON_InstanceRef",
    ] {
        assert!(classes.iter().any(|c| c == kind), "{kind}");
    }
    let before: Vec<_> = ids
        .iter()
        .map(|i| (doc(&a).display(*i), doc(&a).object(*i).unwrap().clone()))
        .collect();
    for (i, id) in ids.iter().enumerate() {
        let n = doc(&a).undo_count();
        select(&mut a, *id);
        typed(
            &mut a,
            &format!("SetUserText\nAttachTo=Object\nMat\nSteel {i}\n"),
        );
        assert!(last(&a).ends_with("geometry"), "{i}: {}", last(&a));
        assert_eq!(doc(&a).undo_count(), n + 1);
        // Nothing but the text changed: shape, exact master and attributes are the same.
        let (shape, old) = &before[i];
        let now = doc(&a).object(*id).unwrap();
        assert_eq!(format!("{:?}", doc(&a).display(*id)), format!("{shape:?}"));
        assert_eq!(
            (&now.attributes, &now.master),
            (&old.attributes, &old.master)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).object(*id).unwrap(), old, "{i}: undone");
        typed(&mut a, "Redo\n");
    }
    for (ext, b) in &mut reopened(&mut a, &dir) {
        for (i, id) in ids.iter().enumerate() {
            let class = &doc(&a).object(*id).unwrap().geometry.class;
            let want = one("Mat", &format!("Steel {i}"));
            assert_eq!(texts(doc(b), *id), want, "{class} in .{ext}");
            select(b, *id);
            typed(b, "GetUserText\nAttachTo=Object\nmat\n");
            assert_eq!(last(b), format!("GetUserText: mat = Steel {i}"));
        }
    }
}

/// What one key holds in the file after it was set, changed, spelled another way, removed,
/// undone and redone; each state is saved and reopened in both formats.
#[test]
fn each_change_of_object_text_reaches_the_file() {
    let dir = Dir::new("edits");
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    let id = doc(&a).objects().next().unwrap().id;
    let set = |a: &mut App, key: &str, value: &str| {
        select(a, id);
        typed(
            a,
            &format!("SetUserText\nAttachTo=Object\n{key}\n{value}\n"),
        );
        last(a)
    };
    let check = |a: &mut App, want: &[(String, String)]| {
        assert_eq!(texts(doc(a), id), want);
        for (ext, b) in reopened(a, &dir) {
            assert_eq!(texts(doc(&b), id), want, ".{ext}");
        }
    };
    set(&mut a, "Mat", "Steel");
    check(&mut a, &one("Mat", "Steel"));
    set(&mut a, "Mat", "Oak, 20 \u{b5}m");
    check(&mut a, &one("Mat", "Oak, 20 \u{b5}m"));
    // A new spelling takes the old one's place: a file holds one entry for both.
    set(&mut a, "MAT", "Oak, 20 \u{b5}m");
    check(&mut a, &one("MAT", "Oak, 20 \u{b5}m"));
    set(&mut a, "Part", "A1");
    let both = [one("MAT", "Oak, 20 \u{b5}m"), one("Part", "A1")].concat();
    check(&mut a, &both);
    let n = doc(&a).undo_count();
    assert!(set(&mut a, "mat", "\"\"").contains(": removed 'mat' from"));
    assert_eq!(doc(&a).undo_count(), n + 1);
    check(&mut a, &one("Part", "A1"));
    typed(&mut a, "Undo\n");
    check(&mut a, &both);
    typed(&mut a, "Redo\n");
    check(&mut a, &one("Part", "A1"));
    // Removed by the spelling it has.
    assert!(set(&mut a, "Part", "\"\"").contains(": removed 'Part' from"));
    check(&mut a, &[]);
    typed(&mut a, "Undo\n");
    // Removing what is not there, or the same value again, is no Undo step.
    let n = doc(&a).undo_count();
    assert!(set(&mut a, "Mat", "\"\"").ends_with("is unchanged"));
    assert!(set(&mut a, "Part", "A1").ends_with("is unchanged"));
    assert_eq!(doc(&a).undo_count(), n);
}

/// Text on the object and on its attributes are two lists; Move and Copy carry both on.
#[test]
fn moved_and_copied_objects_keep_their_object_text() {
    let dir = Dir::new("copies");
    let mut a = app();
    one_of_each(&mut a);
    let ids: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
    for id in &ids {
        select(&mut a, *id);
        typed(&mut a, "SetUserText\nMat\nattribute\n");
        select(&mut a, *id);
        typed(&mut a, "SetUserText\nAttachTo=Object\nMat\ngeometry\n");
    }
    for id in &ids {
        select(&mut a, *id);
        typed(&mut a, "Move\n0,0,0\n0,0,5\n");
        select(&mut a, *id);
        typed(&mut a, "Copy\n0,0,0\n0,50,0\n\n");
    }
    assert_eq!(a.scene.doc.objects.len(), ids.len() * 2);
    let all: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
    for (ext, b) in reopened(&mut a, &dir) {
        for id in &all {
            let o = doc(&b).object(*id).unwrap();
            let class = &o.geometry.class;
            assert_eq!(
                texts(doc(&b), *id),
                one("Mat", "geometry"),
                "{class} .{ext}"
            );
            let attributes = &o.attributes.user_strings;
            assert_eq!(attributes, &one("Mat", "attribute"), "{class} .{ext}");
        }
    }
}

/// A refused or failed edit changes nothing: a locked object, a locked layer, the app's own
/// keys, and a step that fails after the text was written.
#[test]
fn refused_and_failed_object_text_changes_nothing() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    let id = doc(&a).objects().next().unwrap().id;
    let name = doc(&a).object(id).unwrap().attributes.name.clone();
    let set = |a: &mut App, name: &str, key: &str| {
        a.scene.selected.clear();
        a.sync();
        let keys = format!("SetUserText\nAttachTo=Object\n{name}\n{key}\nSteel\n");
        typed(a, &keys);
        last(a)
    };
    let before = (doc(&a).object(id).unwrap().clone(), doc(&a).undo_count());
    for key in [
        "Narwhal3D:Recipe",
        "narwhal3d:kernelshape",
        "Narwhal3D:DocumentForm",
        "NarwhalAI.tag",
    ] {
        let m = set(&mut a, &name, key);
        assert!(m.contains("is reserved for internal"), "{key}: {m}");
        select(&mut a, id);
        typed(&mut a, &format!("GetUserText\nAttachTo=Object\n{key}\n"));
        assert!(last(&a).ends_with("is reserved for internal metadata"));
    }
    assert!(set(&mut a, "NoSuch", "Mat").contains("no object named 'NoSuch'"));
    // The write itself is rolled back when a later part of the step fails.
    let authority = a.history.authority.as_mut().unwrap();
    let failed = authority.step("SetUserText", |t| {
        t.set_geometry_user_text(id, "Mat", Some("Steel"))?;
        assert_eq!(
            t.document().object(id).unwrap().geometry.user_string("Mat"),
            Some("Steel")
        );
        t.set_geometry_user_text(hd::Id::new_random(), "Mat", Some("Steel"))
    });
    assert_eq!(failed.unwrap_err(), "no such object");
    let now = (doc(&a).object(id).unwrap().clone(), doc(&a).undo_count());
    assert!(now == before);
    for (ids, layer) in [(true, false), (false, true)] {
        let authority = a.history.authority.as_mut().unwrap();
        authority
            .step("lock", |t| {
                let mut o = t.document().object(id).unwrap().clone();
                o.attributes.mode = if ids { 2 } else { 0 };
                let mut l = t.document().layer(o.attributes.layer).unwrap().clone();
                l.locked = layer;
                t.set_layer(l)?;
                t.replace_object(o)
            })
            .unwrap();
        let n = doc(&a).undo_count();
        let m = set(&mut a, &name, "Mat");
        assert!(m.ends_with("is locked"), "{m}");
        assert!(texts(doc(&a), id).is_empty());
        assert_eq!(doc(&a).undo_count(), n);
    }
}

/// GetUserText reads the list it is asked for, and leaves the app's own entries out.
#[test]
fn get_user_text_reads_the_object_or_the_attributes() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    let id = doc(&a).objects().next().unwrap().id;
    let ask = |a: &mut App, keys: &str| {
        select(a, id);
        typed(a, keys);
        last(a)
    };
    ask(&mut a, "SetUserText\nPart\nA1\n");
    let none = format!("GetUserText: {} has no user text", id.to_uuid_string());
    assert_eq!(ask(&mut a, "GetUserText\nAttachTo=Object\n\n"), none);
    ask(&mut a, "SetUserText\nAttachTo=Object\nMat\nSteel\n");
    a.history
        .authority
        .as_mut()
        .unwrap()
        .step("tag", |t| {
            t.set_geometry_user_text(id, "NarwhalAI.tag", Some("1"))
        })
        .unwrap();
    assert_eq!(ask(&mut a, "GetUserText\n\n"), "Part = A1");
    let n = doc(&a).undo_count();
    let from = a.hud.cmd.transcript().len();
    assert_eq!(
        ask(&mut a, "GetUserText\nAttachTo=Object\n\n"),
        "Mat = Steel"
    );
    let said = a.hud.cmd.transcript()[from..].join("\n");
    assert!(!said.contains("NarwhalAI"), "{said}");
    let other = ask(&mut a, "GetUserText\nAttachTo=Object\nPart\n");
    assert_eq!(other, "GetUserText: Part = None");
    assert_eq!(doc(&a).undo_count(), n, "a question is no Undo step");
}

/// An object edited in place stays the same object: its geometry is made anew and the text
/// on it goes along, while the app's own entries are those of the new geometry.
#[test]
fn an_object_edited_in_place_keeps_its_object_text() {
    const CURVE: &str = "Curve\n0,10,0\n1,11,0\n2,10,0\n3,12,0\n5,10,0\n\n";
    const BOX: &str = "Box\n0,0,0\n2,2,0\n3\n";
    let mut cases = vec![
        (
            "Polyline\n0,0,0\n4,0,0\n4,3,0\n0,0.1,0\n\n",
            "CloseCrv\nTolerance=0\n#\n",
        ),
        ("Line\n0,0,0\n5,0,0\n", "DeleteSubCrv\n#\n1,0,0\n2,0,0\n"),
        ("Circle\n0,0,0\n2\n", "Flip\n"),
        ("Circle\n0,0,0\n2\n", "InsertLineIntoCrv\n#\n2,0,0\n0,2,0\n"),
        (CURVE, "ChangeDegree\n5\n"),
        ("Polyline\n0,0,0\n1,0,0\n5,3,0\n\n", "MakeUniform\n"),
        (CURVE, "SetPt\nSetX=No\nSetY=No\n1,1,2\n"),
        (CURVE, "Scale1D\n0,0,0\n1,0,0\n2\n"),
        ("Line\n0,0,0\n5,0,0\n", "Bend\n0,0,0\n5,0,0\n45\n"),
    ];
    if cfg!(feature = "exact") {
        cases.extend([
            (BOX, "Scale1D\n0,0,0\n1,0,0\n2\n"),
            (BOX, "Scale\n0,0,0\n2\n"),
            (BOX, "MoveFace\n#\n1,1,3\n0,0,0\n0,0,1\n"),
            (BOX, "MoveEdge\n#\n1,0,3\n0,0,0\n0,0,1\n"),
        ]);
    }
    let mut lost = Vec::new();
    for (make, edit) in cases {
        let mut a = app();
        typed(&mut a, make);
        let id = doc(&a).objects().next().unwrap().id;
        select(&mut a, id);
        typed(&mut a, "SetUserText\nAttachTo=Object\nMat\nSteel\n");
        let before = doc(&a).object(id).unwrap().geometry.clone();
        let n = doc(&a).undo_count();
        if !edit.contains('#') {
            select(&mut a, id);
        } else {
            a.scene.selected.clear();
            a.sync();
        }
        typed(&mut a, &edit.replace('#', &id.to_uuid_string()));
        assert_eq!(doc(&a).undo_count(), n + 1, "{edit}: {}", last(&a));
        let now = doc(&a).object(id).expect("the same object");
        assert!(now.geometry != before, "{edit}");
        if texts(doc(&a), id) != one("Mat", "Steel") {
            lost.push(edit);
        }
    }
    assert!(lost.is_empty(), "{lost:?}");
}

/// So do the edits of an exact solid's faces, edges and control points (exact kernel), and
/// the recipe that would rebuild the old shape is not among what goes along.
#[test]
#[cfg(feature = "exact")]
fn an_exact_shape_with_changed_parts_keeps_its_object_text() {
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n2,2,0\n3\nCircle\n9,0,0\n2\n");
    let circle = doc(&a).objects().nth(1).unwrap().id;
    select(&mut a, circle);
    typed(&mut a, "PlanarSrf\n");
    let ids: Vec<hd::Id> = doc(&a).objects().map(|o| o.id).collect();
    let (solid, face) = (ids[0], ids[2]);
    for id in [solid, face] {
        select(&mut a, id);
        typed(&mut a, "SetUserText\nAttachTo=Object\nMat\nSteel\n");
    }
    let d = doc(&a);
    assert!(d.object(solid).unwrap().geometry.recipe().is_some());
    let up = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 1., 0., 0., 0., 1.,
    ];
    // What the face commands (PushPull, JoinEdge...) put in the solid's place.
    let bytes = d
        .object(face)
        .unwrap()
        .master
        .as_ref()
        .unwrap()
        .bintools
        .clone();
    let other = hd::Document::prepare_master_object(hd::Master::measure(bytes).unwrap(), None);
    let made = [
        d.place_replacement(solid, other.unwrap()).unwrap(),
        d.object_without_faces(solid, &[0]).unwrap(),
        d.object_with_transformed_parts(solid, 1, &[5], &up)
            .unwrap(),
        d.object_with_moved_points(face, &[[0., 0., 0., 0., 1.]])
            .unwrap(),
    ];
    for o in made {
        assert_eq!(o.geometry.user_string("Mat"), Some("Steel"));
        assert!(o.geometry.recipe().is_none());
        // It is in the geometry, not only in the list beside it.
        let again = d
            .object_with_geometry_user_string(&o, "Other", Some("1"))
            .unwrap();
        assert_eq!(again.geometry.user_string("Mat"), Some("Steel"));
    }
}

/// A solid the document holds as display triangles is refused by name: its exact master has
/// no geometry of its own to write on (exact kernel).
#[test]
#[cfg(feature = "exact")]
fn a_solid_held_as_triangles_is_refused() {
    let mut a = app();
    typed(&mut a, "Sphere\n0,0,0\n2\n");
    let id = doc(&a).objects().next().unwrap().id;
    let h = a.history.authority.as_mut().unwrap();
    let object = h.doc.object(id).unwrap();
    let master = hd::Master::measure(object.master.as_ref().unwrap().bintools.clone()).unwrap();
    let layer = object.attributes.layer;
    let o = hd::testing::object_from_master_triangulated(&h.doc, master, layer, None).unwrap();
    let id = o.id;
    h.step("Triangles", |t| {
        t.delete_object(hd::Id(a.scene.doc.objects[0].id))?;
        t.add_object(o)
    })
    .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    let before = (doc(&a).object(id).unwrap().clone(), doc(&a).undo_count());
    select(&mut a, id);
    typed(&mut a, "SetUserText\nAttachTo=Object\nMat\nSteel\n");
    let m = last(&a);
    assert!(
        m.contains("mutating proxy user text alone is refused"),
        "{m}"
    );
    let now = (doc(&a).object(id).unwrap().clone(), doc(&a).undo_count());
    assert!(now == before);
}
