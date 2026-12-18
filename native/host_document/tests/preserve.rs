// SPDX-License-Identifier: GPL-3.0-or-later
//! Legacy and mixed documents survive end to end: open -> edit one object -> Undo -> save ->
//! reopen gives the opened document back exactly (UUIDs, attributes, layers, groups,
//! materials, linetypes, blocks and instances, document text, units, exact geometry bytes,
//! exact masters), and the edit kept changes only the edited object. A plain .3dm never
//! receives display triangles as an exact master's geometry. Records openNURBS can only carry
//! (not decode) are written back intact and reported.
//!
//! Always run: the in-repo fixtures (geometry, structures with nested blocks and instances,
//! the audit fixture with broken references) and a mixed document (a drilled exact solid with
//! a hole, a master whose document form is the triangulated stand-in) as .3dm and .narwhal.
//! With NARWHAL_HOSTDOC_PRESERVE_CORPUS set: every `<sha256>.3dm` / `<sha256>.narwhal` in it,
//! hash-checked first (copies of historic files; the originals are never touched).
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{records, sha256_hex};
use narwhal_host_document::{
    geometry_core_available, Document, Id, Master, Payload, DOCUMENT_FORM_KEY, REPRESENTATION_KEY,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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

const DRILLED: &str = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":20,"dy":20,"dz":6},"b":{"kind":"cylinder","radius":3,"height":10,"xform":[1,0,0,10,0,1,0,10,0,0,1,-2,0,0,0,1]}}"#;

const BOX: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;

fn box_id() -> Id {
    let mut b = [0u8; 16];
    b[15] = 5;
    Id(b)
}

fn replay(recipe: &str) -> Arc<[u8]> {
    let call = |out: *mut u8, cap: usize| unsafe {
        narwhal_geometry_core_recipe_replay_v1(
            recipe.as_ptr(),
            recipe.len(),
            0,
            out,
            cap,
            std::ptr::null_mut(),
            0,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    assert!(n > 0, "replay {recipe}: {n}");
    let mut b = vec![0u8; n as usize];
    assert_eq!(call(b.as_mut_ptr(), b.len()), n);
    b.into()
}

fn ready() -> bool {
    if !require_opennurbs() {
        return false;
    }
    if !geometry_core_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "geometry_core required"
        );
        eprintln!("skipped: geometry_core not linked");
        return false;
    }
    true
}

fn narwhal(p: &Path) -> bool {
    p.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("narwhal"))
}

fn open(p: &Path) -> Result<Document, String> {
    if narwhal(p) {
        Document::open_narwhal(p)
    } else {
        Document::open_3dm(p)
    }
    .map_err(|e| e.message().to_string())
}

fn save(doc: &mut Document, p: &Path) -> Result<(), String> {
    if narwhal(p) {
        doc.save_narwhal(p)
    } else {
        doc.save_3dm(p)
    }
    .map_err(|e| e.message().to_string())
}

/// One object as it must survive: attributes, geometry class, user strings, exact bytes,
/// master bytes and summary.
#[derive(Clone, Debug, PartialEq)]
struct ObjectSnap {
    attributes: String,
    class: String,
    user_strings: Vec<(String, String)>,
    archive: Vec<u8>,
    master: Option<(Vec<u8>, String)>,
}

/// Everything a document must keep, compared as values.
#[derive(Debug, PartialEq)]
struct Snap {
    order: Vec<Id>,
    objects: BTreeMap<Id, ObjectSnap>,
    tables: Vec<String>,
}

fn snap(doc: &Document) -> Result<Snap, String> {
    let mut objects = BTreeMap::new();
    for o in doc.objects() {
        let mut a = o.attributes.clone();
        a.base = Payload::Source;
        objects.insert(
            o.id,
            ObjectSnap {
                attributes: format!("{a:?}"),
                class: o.geometry.class.clone(),
                user_strings: o.geometry.user_strings.clone(),
                archive: doc
                    .geometry_archive(o.id)
                    .map_err(|e| e.message().to_string())?
                    .to_vec(),
                master: o
                    .master
                    .as_ref()
                    .map(|m| (m.bintools.to_vec(), format!("{:?}", m.summary))),
            },
        );
    }
    Ok(Snap {
        order: doc.object_ids().to_vec(),
        objects,
        tables: vec![
            format!("{:?}", doc.layers()),
            format!("{:?}", doc.groups()),
            format!("{:?}", doc.materials()),
            format!("{:?}", doc.linetypes()),
            format!("{:?}", doc.blocks()),
            // MEASURED: openNURBS gives dimension styles fresh ids on every read (the records
            // comparison keys them by order for the same reason): compare them by order.
            format!(
                "{:?}",
                doc.dim_styles()
                    .iter()
                    .map(|d| (&d.name, d.text_height, d.arrow_size))
                    .collect::<Vec<_>>()
            ),
            format!(
                "{:?}",
                doc.dim_styles()
                    .iter()
                    .position(|d| d.id == doc.current_dim_style())
            ),
            format!("{:?}", doc.hatch_patterns()),
            format!("{:?}", doc.document_user_text()),
            format!("{:?}", doc.units()),
            format!("{:?}", doc.named_views()),
            format!("{:?}", doc.named_cplanes()),
            format!("{:?}", doc.current_layer()),
        ],
    })
}

/// The first difference between two snapshots, by name.
fn diff(what: &str, a: &Snap, b: &Snap) -> Option<String> {
    if a.order != b.order {
        return Some(format!("{what}: object order or UUIDs differ"));
    }
    for (i, (x, y)) in a.tables.iter().zip(&b.tables).enumerate() {
        if x != y {
            let at = x
                .bytes()
                .zip(y.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(0);
            let near = |t: &str| {
                t.get(at.saturating_sub(60)..(at + 60).min(t.len()))
                    .unwrap_or("")
                    .to_string()
            };
            return Some(format!(
                "{what}: document table {i} differs: {:?} vs {:?}",
                near(x),
                near(y)
            ));
        }
    }
    for (id, x) in &a.objects {
        let y = &b.objects[id];
        if x != y {
            let field = if x.attributes != y.attributes {
                "attributes"
            } else if x.class != y.class {
                "geometry class"
            } else if x.user_strings != y.user_strings {
                "geometry user strings"
            } else if x.master != y.master {
                "exact master"
            } else {
                "geometry bytes"
            };
            let at = x.archive.iter().zip(&y.archive).position(|(a, b)| a != b);
            let around =
                |v: &[u8]| at.map(|i| v[i.saturating_sub(8)..(i + 24).min(v.len())].to_vec());
            return Some(format!(
                "{what}: object {} ({}, {} vs {} bytes, first difference at {at:?}: {:?} vs {:?}) {field} differ",
                id.to_uuid_string(),
                x.class,
                x.archive.len(),
                y.archive.len(),
                around(&x.archive),
                around(&y.archive)
            ));
        }
    }
    None
}

const MOVE_X: [f64; 16] = [
    1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// What one file's cycle found.
#[derive(Debug, Default)]
struct Outcome {
    problems: Vec<String>,
    edited: Option<Id>,
    /// openNURBS records carried without decoding (kind, class), written back intact.
    carried: Vec<String>,
    /// objects the opened .3dm already held only as a triangulated stand-in (reported)
    legacy_stand_ins: usize,
}

/// open -> save == open; open -> edit one -> Undo -> save == open; edit kept -> save changes
/// only the edited object; no .3dm object holds a triangulated stand-in.
fn cycle(src: &Path, s: &Scratch, tag: &str) -> Outcome {
    let mut out = Outcome::default();
    let ext = if narwhal(src) { "narwhal" } else { "3dm" };
    let file = |n: &str| s.file(&format!("{tag}-{n}.{ext}"));
    let mut p = |m: String| out.problems.push(m);
    let opened = match open(src).and_then(|d| snap(&d)) {
        Ok(v) => v,
        Err(e) => {
            p(format!("open: {e}"));
            return out;
        }
    };
    // 1. an unedited save gives the opened document back. A .3dm written by an older
    // openNURBS is re-stamped with the current archive version inside object user data
    // (MEASURED: a 70 -> 80 version field, same length), so its geometry is compared by the
    // canonical records here; every later save is compared byte for byte with this one.
    let base = file("base");
    let reference = match open(src)
        .and_then(|mut d| save(&mut d, &base))
        .and_then(|_| open(&base))
        .and_then(|d| snap(&d))
    {
        Err(e) => {
            p(format!("save/reopen: {e}"));
            return out;
        }
        Ok(again) => again,
    };
    let unversioned = |s: &Snap| Snap {
        order: s.order.clone(),
        objects: s
            .objects
            .iter()
            .map(|(k, v)| {
                let mut v = v.clone();
                v.archive.clear();
                (*k, v)
            })
            .collect(),
        tables: s.tables.clone(),
    };
    if narwhal(src) {
        if let Some(d) = diff("save", &opened, &reference) {
            p(d);
        }
    } else {
        if let Some(d) = diff("save", &unversioned(&opened), &unversioned(&reference)) {
            p(d);
        }
        // Record for record against the reference openNURBS re-save of the same file (the
        // native save shadow's rule): a re-save itself re-stamps old user data and rewrites
        // material records, so the source file is not the reference. Where no reference
        // interpreter is named, the value comparison above stands alone.
        if let Ok(python) = std::env::var("NARWHAL_HOSTDOC_RHINO3DM_PYTHON") {
            let theirs = file("reference");
            let ok = std::process::Command::new(&python)
                .args(["-I", "-c", "import sys, rhino3dm; m = rhino3dm.File3dm.Read(sys.argv[1]); sys.exit(0 if m.Write(sys.argv[2], 8) else 1)"])
                .arg(src)
                .arg(&theirs)
                .status()
                .is_ok_and(|s| s.success());
            match (ok, records(&theirs), records(&base)) {
                (true, Ok(a), Ok(b)) => {
                    for (k, v) in &a.tables {
                        if b.tables.get(k) != Some(v) {
                            p(format!(
                                "save: record {} {} differs from the reference re-save",
                                k.0,
                                k.1.to_uuid_string()
                            ));
                        }
                    }
                    if a.tables.len() != b.tables.len() || a.settings != b.settings {
                        p("save: records differ from the reference re-save".into());
                    }
                }
                (ok, a, b) => p(format!(
                    "reference re-save: {ok} {:?} {:?}",
                    a.err(),
                    b.err()
                )),
            }
        }
    }
    let opened = reference;
    // 2. edit one object, Undo, save: the opened document again
    let mut doc = match open(src) {
        Ok(d) => d,
        Err(e) => {
            p(format!("open: {e}"));
            return out;
        }
    };
    let mut edited = None;
    for id in doc.object_ids().to_vec() {
        if let Ok(moved) = doc.transformed_object(id, &MOVE_X) {
            let mut tx = doc.begin("Move");
            if tx.replace_object(moved).is_ok() && tx.commit() {
                edited = Some(id);
                break;
            }
        }
    }
    out.edited = edited;
    let undone = file("undo");
    if let Some(id) = edited {
        if let Err(e) = doc.undo() {
            p(format!("undo: {e}"));
        }
        match save(&mut doc, &undone)
            .and_then(|_| open(&undone))
            .and_then(|d| snap(&d))
        {
            Err(e) => p(format!("undo save/reopen: {e}")),
            Ok(again) => {
                if let Some(d) = diff("edit+undo", &opened, &again) {
                    p(d);
                }
            }
        }
        if !narwhal(src) {
            match (records(&base), records(&undone)) {
                (Ok(a), Ok(b)) if a == b => {}
                (Ok(_), Ok(_)) => p("edit+undo: saved records differ from an unedited save".into()),
                (a, b) => p(format!("records: {:?} {:?}", a.err(), b.err())),
            }
        }
        // 3. the edit kept: only the edited object changes, by exactly +1 in x
        if let Err(e) = doc.redo() {
            p(format!("redo: {e}"));
        }
        let kept = file("edit");
        match save(&mut doc, &kept)
            .and_then(|_| open(&kept))
            .and_then(|d| snap(&d))
        {
            Err(e) => p(format!("edit save/reopen: {e}")),
            Ok(mut again) => {
                let (Some(before), Some(after)) =
                    (opened.objects.get(&id), again.objects.remove(&id))
                else {
                    p("edit: the edited object lost its UUID".into());
                    return out;
                };
                if before.attributes != after.attributes {
                    p("edit: the edited object's attributes changed".into());
                }
                if before.archive == after.archive && before.master == after.master {
                    p("edit: the edit was not saved".into());
                }
                let mut rest = Snap {
                    order: opened.order.clone(),
                    objects: opened.objects.clone(),
                    tables: opened.tables.clone(),
                };
                rest.objects.remove(&id);
                if let Some(d) = diff("edit", &rest, &again) {
                    p(d);
                }
            }
        }
    }
    // 4. a .3dm never holds a triangulated stand-in as an object's geometry
    if !narwhal(src) {
        let stand_in = |o: &ObjectSnap| {
            o.user_strings
                .iter()
                .any(|(k, v)| k == DOCUMENT_FORM_KEY && v == "triangulated")
        };
        if let Ok(saved) = open(&base).and_then(|d| snap(&d)) {
            for (id, o) in &saved.objects {
                if stand_in(o) && !opened.objects.get(id).is_some_and(stand_in) {
                    p(format!(
                        "{}: display triangles saved as geometry",
                        id.to_uuid_string()
                    ));
                }
            }
        }
        // stand-ins a legacy .3dm already held (their master was never in the file)
        out.legacy_stand_ins = opened.objects.values().filter(|o| stand_in(o)).count();
        if let Ok(r) = records(&base) {
            for ((kind, _), v) in r.tables.iter().filter(|(_, v)| v.starts_with(b"CRC:")) {
                let n = u32::from_le_bytes(v[4..8].try_into().unwrap()) as usize;
                out.carried
                    .push(format!("{kind}:{}", String::from_utf8_lossy(&v[8..8 + n])));
            }
        }
    }
    out
}

/// The fixture plus a drilled exact solid (a face with a hole) and a master whose document
/// form is the triangulated stand-in, saved as `name`.
fn mixed(s: &Scratch, name: &str) -> (PathBuf, Id, Id) {
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let layer = doc.current_layer();
    // the fixture box claims an exact master: give it the one it claims (as occt_masters does)
    let mut boxed = doc.object(box_id()).unwrap().clone();
    boxed.master = Some(Master::measure(replay(BOX)).unwrap());
    let drilled = doc
        .object_from_master(
            Master::measure(replay(DRILLED)).unwrap(),
            layer,
            Some(DRILLED),
        )
        .unwrap();
    let stand_in = narwhal_host_document::testing::object_from_master_triangulated(
        &doc,
        Master::measure(replay(DRILLED)).unwrap(),
        layer,
        None,
    )
    .unwrap();
    let (a, b) = (drilled.id, stand_in.id);
    let mut tx = doc.begin("Mixed");
    tx.replace_object(boxed).unwrap();
    tx.add_object(drilled).unwrap();
    tx.add_object(stand_in).unwrap();
    tx.commit();
    let out = s.file(name);
    save(&mut doc, &out).unwrap();
    (out, a, b)
}

fn check(o: &Outcome, what: &str) {
    assert!(o.problems.is_empty(), "{what}: {:#?}", o.problems);
    assert!(o.edited.is_some(), "{what}: no object could be edited");
}

#[test]
fn repo_fixtures_survive_edit_undo_save_reopen() {
    if !ready() {
        return;
    }
    let s = Scratch::new("pv1");
    type Writer = fn(&Path) -> narwhal_host_document::Result<()>;
    let writers: [(&str, Writer); 3] = [
        ("geometry", narwhal_host_document::testing::write_fixture),
        (
            "structures",
            narwhal_host_document::testing::write_structures_fixture,
        ),
        ("audit", narwhal_host_document::testing::write_audit_fixture),
    ];
    for (name, write) in writers {
        let src = s.file(&format!("{name}.3dm"));
        write(&src).unwrap();
        let o = cycle(&src, &s, name);
        check(&o, name);
        eprintln!("{name}: carried intact without decoding: {:?}", o.carried);
    }
}

#[test]
fn a_mixed_narwhal_keeps_masters_holes_and_its_stand_in() {
    if !ready() {
        return;
    }
    let s = Scratch::new("pv2");
    let (src, drilled, stand_in) = mixed(&s, "mixed.narwhal");
    check(&cycle(&src, &s, "mixed"), "mixed.narwhal");
    let doc = Document::open_narwhal(&src).unwrap();
    let summary = &doc
        .object(drilled)
        .unwrap()
        .master
        .as_ref()
        .unwrap()
        .summary;
    assert_eq!(
        summary["face_types"],
        serde_json::json!({"PLANE": 6, "CYLINDER": 1}),
        "the drilled solid keeps its exact hole"
    );
    assert_eq!(
        doc.what(drilled).unwrap().facts.faces,
        7,
        "7 exact faces, not triangles"
    );
    // in a .narwhal the stand-in is display only: the master beside it is the geometry
    let o = doc.object(stand_in).unwrap();
    assert_eq!(
        o.geometry.user_string(DOCUMENT_FORM_KEY),
        Some("triangulated")
    );
    assert!(o.master.is_some());
}

#[test]
fn a_plain_3dm_never_receives_display_triangles_as_geometry() {
    if !ready() {
        return;
    }
    let s = Scratch::new("pv3");
    let (src, drilled, stand_in) = mixed(&s, "mixed.3dm");
    check(&cycle(&src, &s, "mixed"), "mixed.3dm");
    let doc = Document::open_3dm(&src).unwrap();
    for id in [drilled, stand_in] {
        let o = doc.object(id).unwrap();
        assert_eq!(o.geometry.user_string(DOCUMENT_FORM_KEY), Some("exact"));
        assert_eq!(
            doc.what(id).unwrap().facts.faces,
            7,
            "the exact drilled solid"
        );
        assert_eq!(
            o.geometry.user_string(REPRESENTATION_KEY),
            Some("analytic-master"),
            "its other geometry user strings are kept"
        );
    }
}

#[test]
fn historic_corpus_survives_edit_undo_save_reopen() {
    if !ready() {
        return;
    }
    let Some(dir) = std::env::var_os("NARWHAL_HOSTDOC_PRESERVE_CORPUS") else {
        eprintln!("skipped: NARWHAL_HOSTDOC_PRESERVE_CORPUS not set");
        return;
    };
    let s = Scratch::new("pvc");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("3dm") || x.eq_ignore_ascii_case("narwhal"))
        })
        .collect();
    files.sort();
    let (mut failed, mut unedited, mut legacy, mut carried) = (Vec::new(), 0, 0, BTreeMap::new());
    for f in &files {
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(f).unwrap();
        assert_eq!(
            sha256_hex(&bytes),
            stem,
            "{}: not the hashed copy",
            f.display()
        );
        let o = cycle(f, &s, &stem[..12]);
        if o.edited.is_none() {
            unedited += 1;
        }
        legacy += o.legacy_stand_ins;
        for c in o.carried {
            *carried.entry(c).or_insert(0usize) += 1;
        }
        if !o.problems.is_empty() {
            failed.push(format!("{}: {:?}", &stem[..12], o.problems));
        }
    }
    eprintln!(
        "preserve corpus: {} files, {} failed, {unedited} had no movable object, {legacy} legacy stand-ins kept as read; carried intact without decoding: {carried:?}",
        files.len(),
        failed.len()
    );
    for f in &failed {
        eprintln!("  {f}");
    }
    assert!(failed.is_empty());
}
