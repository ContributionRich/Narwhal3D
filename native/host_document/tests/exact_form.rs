// SPDX-License-Identifier: GPL-3.0-or-later
//! object_from_master writes the EXACT openNURBS document form of a master first (the
//! app's onbrep.exact_brep), as the app does, and the app's own Open admits it.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::DisplayGeometry;
use narwhal_host_document::{
    brep_signed_volume, geometry_core_available, geometry_facts, Document, Master,
    DOCUMENT_FORM_KEY, REPRESENTATION_KEY,
};
use serde_json::Value;
use std::sync::Arc;

extern "C" {
    fn narwhal_geometry_core_recipe_replay_v1(
        input: *const u8,
        length: usize,
        flags: u32,
        out: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
}

fn replay(recipe: &str) -> Arc<[u8]> {
    unsafe {
        let n = narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        );
        assert!(n > 0, "replay {recipe}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            narwhal_geometry_core_recipe_replay_v1(
                recipe.as_ptr(),
                recipe.len(),
                0,
                b.as_mut_ptr(),
                b.len(),
                std::ptr::null_mut(),
                0
            ),
            n
        );
        b.into()
    }
}

/// (name, recipe, master face types, exact faces, planar exact faces)
const CASES: [(&str, &str, &str, usize, usize); 4] = [
    (
        "box",
        r#"{"kind":"box","dx":20,"dy":10,"dz":5}"#,
        r#"{"PLANE":6}"#,
        6,
        6,
    ),
    (
        "cylinder",
        r#"{"kind":"cylinder","radius":3,"height":10}"#,
        r#"{"CYLINDER":1,"PLANE":2}"#,
        3,
        2,
    ),
    (
        "drilled",
        r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":20,"dy":20,"dz":6},"b":{"kind":"cylinder","radius":3,"height":10,"xform":[1,0,0,10,0,1,0,10,0,0,1,-2,0,0,0,1]}}"#,
        r#"{"CYLINDER":1,"PLANE":6}"#,
        7,
        6,
    ),
    (
        "fillet",
        r#"{"kind":"fillet","size":1.0,"a":{"kind":"box","dx":10,"dy":8,"dz":6}}"#,
        r#"{"CYLINDER":12,"PLANE":6,"SPHERE":8}"#,
        26,
        6,
    ),
];

#[test]
fn masters_get_the_exact_document_form_the_app_writes() {
    if !require_opennurbs() || !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        return;
    }
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let mut ids = Vec::new();
    for (name, recipe, types, faces, planar) in CASES {
        let master = Master::measure(replay(recipe)).unwrap();
        let want: Value = serde_json::from_str(types).unwrap();
        assert_eq!(
            master.summary["face_types"], want,
            "{name}: the master is analytic"
        );
        assert_eq!(master.summary["airtight"], Value::Bool(true), "{name}");
        let volume = master.summary["volume"].as_f64().unwrap();
        let (object, declined) = doc
            .object_from_master_reported(master, layer, Some(recipe))
            .unwrap();
        assert_eq!(declined, None, "{name}: the exact form was declined");
        assert_eq!(
            object.geometry.user_string(DOCUMENT_FORM_KEY),
            Some("exact"),
            "{name}"
        );
        assert_eq!(
            object.geometry.user_string(REPRESENTATION_KEY),
            Some("analytic-master"),
            "{name}"
        );
        let id = object.id;
        let mut tx = doc.begin("Add");
        tx.add_object(object).unwrap();
        tx.commit();
        let archive = doc.geometry_archive(id).unwrap();
        let (_, count, solid) = geometry_facts(&archive).unwrap();
        assert!(solid, "{name}: the exact polysurface is closed");
        assert_eq!(
            count as usize, faces,
            "{name}: one openNURBS face per OCCT face, never facets"
        );
        let DisplayGeometry::Brep { faces: shown, .. } = doc.display(id).unwrap() else {
            panic!("{name}: not a brep")
        };
        assert_eq!(
            shown.iter().filter(|f| f.planar).count(),
            planar,
            "{name}: curved faces stay curved"
        );
        let v = brep_signed_volume(&archive).unwrap();
        assert!(
            ((v - volume) / volume).abs() < 1e-9,
            "{name}: exact form volume {v} vs master {volume}"
        );
        ids.push((name, id, faces));
    }
    let s = Scratch::new("exact-form");
    let out = s.file("exact.narwhal");
    doc.save_narwhal(&out).unwrap();
    let again = Document::open_narwhal(&out).unwrap();
    for (name, id, _) in &ids {
        assert!(again.object(*id).unwrap().master.is_some(), "{name}");
    }
    let (Some(python), Some(root)) = (
        std::env::var_os("NARWHAL_HOSTDOC_APP_PYTHON"),
        std::env::var_os("NARWHAL_HOSTDOC_APP_ROOT"),
    ) else {
        eprintln!("skipped the app check: NARWHAL_HOSTDOC_APP_PYTHON / _APP_ROOT not set");
        return;
    };
    // The app's Open + honesty_problem on our file, then the app's OWN choice for each
    // master (bridge._proxy_from_occt): form, reason and face count must equal ours.
    let script = r#"
import sys, json
from narwhal3d import narwhal_document, kernel, bridge
model = narwhal_document.load_model(sys.argv[1])
narwhal_document.commit_masters(model)
for item in model.file.Objects:
    g = item.Geometry
    problem = kernel.honesty_problem(g)
    assert problem is None, problem
    shape = kernel.master_of(g)
    assert shape is not None, "no master bound"
    app = bridge._proxy_from_occt(shape)
    form, reason = bridge.last_document_form()
    print("APP", json.dumps({"id": str(item.Attributes.Id), "form": form, "reason": reason,
                             "faces": len(app.Faces), "solid": bool(app.IsSolid),
                             "ours": g.GetUserString(kernel.DOCUMENT_FORM_KEY), "our_faces": len(g.Faces)}))
"#;
    let result = std::process::Command::new(python)
        .args(["-B", "-c", script])
        .arg(&out)
        .env("PYTHONPATH", root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&result.stdout).to_string()
        + &String::from_utf8_lossy(&result.stderr);
    assert!(
        result.status.success(),
        "the app's Open refused it:\n{text}"
    );
    let rows: Vec<Value> = text
        .lines()
        .filter_map(|l| l.strip_prefix("APP "))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), ids.len(), "{text}");
    for row in rows {
        assert_eq!(row["form"], "exact", "the app chose {row}");
        assert_eq!(row["reason"], Value::Null, "{row}");
        assert_eq!(row["ours"], "exact", "{row}");
        assert_eq!(
            row["faces"], row["our_faces"],
            "same exact form as the app: {row}"
        );
        assert_eq!(row["solid"], Value::Bool(true), "{row}");
    }
}

/// #1241: round-trip a document containing all three curved solids. The saved
/// manifest's face-type summary alone is not evidence that the actual geometry survived.
/// Re-measure the reopened OCCT bytes and inspect the persisted openNURBS Brep itself.
fn analytic_roundtrip() -> Option<(Document, Vec<(narwhal_host_document::Id, f64)>)> {
    if !require_opennurbs() || !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        return None;
    }
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    let mut witnesses = Vec::new();
    for (name, recipe, _, _, _) in &CASES[1..] {
        let master = Master::measure(replay(recipe)).unwrap();
        let volume = master.summary["volume"].as_f64().unwrap();
        let (object, declined) = doc
            .object_from_master_reported(master, layer, Some(recipe))
            .unwrap();
        assert_eq!(declined, None, "{name}: exact form declined before save");
        witnesses.push((object.id, volume));
        let mut tx = doc.begin("Add analytic solid");
        tx.add_object(object).unwrap();
        tx.commit();
    }
    let s = Scratch::new("analytic-solids-roundtrip");
    let out = s.file("solids.narwhal");
    doc.save_narwhal(&out).unwrap();
    let reopened = Document::open_narwhal(&out).unwrap();
    assert_eq!(reopened.objects().count(), 3, "all three solids reopen");
    Some((reopened, witnesses))
}

/// The `planar` field in a decoded Brep comes from openNURBS ON_BrepFace::IsPlanar,
/// not a render triangle or a cached master summary. Check the actual archived faces.
fn check_reopened_faces(index: usize) {
    let Some((doc, witnesses)) = analytic_roundtrip() else {
        return;
    };
    let (name, _, types, faces, planar) = CASES[index + 1];
    let (id, _) = witnesses[index];
    let object = doc.object(id).unwrap();
    let saved = object.master.as_ref().unwrap();
    let measured = Master::measure(saved.bintools.clone()).unwrap();
    let want: Value = serde_json::from_str(types).unwrap();
    assert_eq!(
        measured.summary["face_types"], want,
        "{name}: reopened master types"
    );
    assert_eq!(
        measured.summary["airtight"],
        Value::Bool(true),
        "{name}: reopened master"
    );
    assert_eq!(
        saved.summary["face_types"], want,
        "{name}: saved summary agrees"
    );
    let archive = doc.geometry_archive(id).unwrap();
    let (_, count, closed) = geometry_facts(&archive).unwrap();
    assert_eq!(
        count as usize, faces,
        "{name}: reopened stored Brep face count, never facets"
    );
    assert!(closed, "{name}: reopened Brep is closed");
    let DisplayGeometry::Brep { faces: opened, .. } = doc.display(id).unwrap() else {
        panic!("{name}: reopened geometry is not a Brep")
    };
    assert_eq!(
        opened.iter().filter(|face| face.planar).count(),
        planar,
        "{name}: reopened Brep has the expected analytic planar faces"
    );
}

#[test]
fn analytic_roundtrip_cylinder_face_types() {
    check_reopened_faces(0);
}

#[test]
fn analytic_roundtrip_drilled_box_face_types() {
    check_reopened_faces(1);
}

#[test]
fn analytic_roundtrip_fillet_face_types() {
    check_reopened_faces(2);
}

#[test]
fn analytic_roundtrip_fillet_volume() {
    let Some((doc, witnesses)) = analytic_roundtrip() else {
        return;
    };
    let (id, before) = witnesses[2];
    let saved = doc.object(id).unwrap().master.as_ref().unwrap();
    let measured = Master::measure(saved.bintools.clone()).unwrap();
    let master_volume = measured.summary["volume"].as_f64().unwrap();
    assert!(
        ((master_volume - before) / before).abs() < 1e-9,
        "fillet: reopened master volume {master_volume} versus {before}"
    );
    let stored_volume = brep_signed_volume(&doc.geometry_archive(id).unwrap()).unwrap();
    assert!(
        ((stored_volume - before) / before).abs() < 1e-9,
        "fillet: reopened Brep volume {stored_volume} versus {before}"
    );
}

/// A description openNURBS rejects falls back with the helper's own reason: the same
/// message the app's brep_writer subprocess gives (compared where the app's helper is
/// present, NARWHAL_HOSTDOC_APP_ROOT/narwhal3d/kernel/bin).
#[test]
fn an_invalid_exact_form_is_refused_with_the_helpers_reason() {
    if !require_opennurbs() || !geometry_core_available() {
        return;
    }
    let master = replay(CASES[0].1);
    let text = narwhal_host_document::testing::brep_description(&master).unwrap();
    assert!(narwhal_host_document::testing::exact_form_from_description(&text).is_ok());
    // move the first edge's first control point 5 units away from its vertex
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let at = lines.iter().position(|l| l.starts_with("edges ")).unwrap() + 1;
    let mut words: Vec<String> = lines[at].split(' ').map(str::to_owned).collect();
    let x: f64 = words[6].parse().unwrap();
    words[6] = format!("{}", x + 5.0);
    lines[at] = words.join(" ");
    let bad = lines.join("\n") + "\n";
    let reason = narwhal_host_document::testing::exact_form_from_description(&bad).unwrap_err();
    assert!(
        reason.starts_with("brep_writer: the brep is NOT valid:"),
        "{reason}"
    );
    let Some(root) = std::env::var_os("NARWHAL_HOSTDOC_APP_ROOT") else {
        return;
    };
    let first = std::env::split_paths(&root).next().unwrap();
    let helper = first.join("narwhal3d/kernel/bin/brep_writer-linux-x86_64");
    if !helper.is_file() {
        return;
    }
    use std::io::Write;
    let mut child = std::process::Command::new(helper)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(bad.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        reason,
        "the app records the same reason"
    );
}
