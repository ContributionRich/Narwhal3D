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
    let mut again = Document::open_narwhal(&out).unwrap();
    for (name, id, _) in &ids {
        assert!(again.object(*id).unwrap().master.is_some(), "{name}");
    }
    // Reopened, every object is still an honest analytic master (a master is bound and
    // the tag says so), stored in the exact form; re-deriving the document form from the
    // REOPENED master chooses exact again, with no reason, and the same closed faces.
    let layer = again.layers()[0].id;
    for (name, id, faces) in &ids {
        let object = again.object(*id).unwrap();
        let master = object.master.clone().expect("no master bound");
        assert_eq!(
            object.geometry.user_string(REPRESENTATION_KEY),
            Some("analytic-master"),
            "{name}: honest tag"
        );
        assert_eq!(
            object.geometry.user_string(DOCUMENT_FORM_KEY),
            Some("exact"),
            "{name}: stored form"
        );
        let (_, stored, stored_solid) =
            geometry_facts(&again.geometry_archive(*id).unwrap()).unwrap();
        assert_eq!(stored as usize, *faces, "{name}: stored exact faces");
        assert!(stored_solid, "{name}: stored form closed");
        let (chosen, reason) = again
            .object_from_master_reported(master, layer, None)
            .unwrap();
        assert_eq!(reason, None, "{name}: the reopened master declined exact");
        assert_eq!(
            chosen.geometry.user_string(DOCUMENT_FORM_KEY),
            Some("exact")
        );
        let mut tx = again.begin("Add");
        let cid = chosen.id;
        tx.add_object(chosen).unwrap();
        tx.commit();
        let (_, count, solid) = geometry_facts(&again.geometry_archive(cid).unwrap()).unwrap();
        assert_eq!(count, stored, "{name}: same exact form as stored");
        assert!(solid, "{name}");
    }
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
