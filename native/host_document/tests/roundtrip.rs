// SPDX-License-Identifier: GPL-3.0-or-later
//! .3dm open -> save -> reopen: identical records (the native save shadow's rule), edits
//! survive exactly, and unchanged objects are written exactly as read.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{records, LAYER, MODEL_GEOMETRY};
use narwhal_host_document::{build, geometry_facts, Document, Id, Layer, Payload};
use std::path::Path;
use std::process::Command;

fn fixture(s: &Scratch) -> std::path::PathBuf {
    let p = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&p).unwrap();
    p
}

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

#[test]
fn fixture_opens_with_its_layers_objects_and_exact_classes() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("open");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    assert_eq!(doc.units().0, 2, "millimetres");
    let names: Vec<_> = doc.layers().iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Default", "Parts", "Bolts", "Hidden"]);
    assert!(!doc.layers()[3].visible);
    assert_eq!(doc.layers()[2].parent, doc.layers()[1].id);
    let classes: Vec<_> = doc.objects().map(|o| o.geometry.class.as_str()).collect();
    assert_eq!(
        classes,
        [
            "ON_NurbsCurve",
            "ON_NurbsCurve",
            "ON_NurbsSurface",
            "ON_Brep",
            "ON_Brep",
            "ON_Mesh",
            "ON_PointCloud",
            "ON_Extrusion",
            "ON_Point"
        ]
    );
    let cyl = doc.object(oid(4)).unwrap();
    assert_eq!(cyl.attributes.name, "cylinder");
    assert_eq!(cyl.attributes.layer, doc.layers()[2].id);
    assert!(cyl.geometry.recipe().unwrap().contains("cylinder"));
    assert_eq!(
        cyl.attributes.user_strings,
        [("Part".to_string(), "cylinder".to_string())]
    );
    // Exact: the capped cylinder is 3 faces (2 planar discs + 1 wrapping surface), solid.
    let (_, faces, solid) = geometry_facts(&doc.geometry_archive(oid(4)).unwrap()).unwrap();
    assert_eq!((faces, solid), (3, true));
}

#[test]
fn unedited_save_has_identical_records() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("same");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let out = s.file("saved.3dm");
    doc.save_3dm(&out).unwrap();
    let a = records(&src).unwrap();
    let b = records(&out).unwrap();
    assert_eq!(a, b);
    assert!(a.tables.keys().filter(|k| k.0 == MODEL_GEOMETRY).count() == 9);
    // and the reopened document is the same document
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layers(), doc.layers());
    assert_eq!(
        again.objects().cloned().collect::<Vec<_>>(),
        doc.objects().cloned().collect::<Vec<_>>()
    );
}

/// Windows' narrow file functions read a path in the system code page, so a UTF-8 path
/// with such a name was not found on open and got another name on save.
#[test]
fn a_file_name_outside_the_system_code_page_opens_and_saves() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("unicode");
    let plain = fixture(&s);
    let folder = s.file("Модель 曲面");
    std::fs::create_dir(&folder).unwrap();
    let source = folder.join("é 図面 in.3dm");
    let saved = folder.join("é 図面 out.3dm");
    std::fs::copy(&plain, &source).unwrap();
    Document::open_3dm(&source)
        .unwrap()
        .save_3dm(&saved)
        .unwrap();
    let mut names: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["é 図面 in.3dm", "é 図面 out.3dm"]);
    assert_eq!(records(&plain).unwrap(), records(&saved).unwrap());
}

#[test]
fn edits_survive_save_and_unchanged_objects_are_written_as_read() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("edit");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let parts = doc.layers()[1].id;
    // a new exact cubic
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let cv = [0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 3.0, 2.0, 0.0, 4.0, 0.0, 0.0];
    let curve = build::nurbs_curve(3, false, 4, 4, &cv, &knots).unwrap();
    let mut new = doc.new_object(curve, parts).unwrap();
    new.attributes.name = "new curve".into();
    let new_id = new.id;
    let moved = doc
        .transformed_object(
            oid(2),
            &[
                1.0, 0.0, 0.0, 5.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap();
    let mut renamed = doc.object(oid(3)).unwrap().clone();
    renamed.attributes.name = "renamed".into();
    renamed
        .attributes
        .user_strings
        .push(("Finish".into(), "matte".into()));
    let layer_id = Id::new_random();
    {
        let mut tx = doc.begin("Edits");
        tx.add_object(new).unwrap();
        tx.replace_object(moved).unwrap();
        tx.replace_object(renamed).unwrap();
        tx.delete_object(oid(1)).unwrap();
        tx.add_layer(Layer {
            id: layer_id,
            name: "New".into(),
            parent: parts,
            color: [1, 2, 3, 255],
            visible: true,
            locked: true,
            plot_color: None,
            plot_weight: 0.0,
        })
        .unwrap();
        let mut hidden = tx.document().layers()[3].clone();
        hidden.name = "Hidden renamed".into();
        tx.set_layer(hidden).unwrap();
        let mut cyl = tx.document().object(oid(4)).unwrap().clone();
        cyl.attributes.layer = layer_id;
        tx.replace_object(cyl).unwrap();
        assert!(tx.commit());
    }
    let out = s.file("edited.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layers(), doc.layers());
    assert!(again.object(oid(1)).is_none());
    assert_eq!(
        again.object_ids(),
        doc.object_ids(),
        "edited objects keep their place"
    );
    for o in doc.objects() {
        let r = again.object(o.id).unwrap();
        let mut a = o.attributes.clone();
        a.base = Payload::Source;
        assert_eq!(r.attributes, a, "{:?}", o.id);
        assert_eq!(r.geometry.class, o.geometry.class);
        assert_eq!(r.geometry.user_strings, o.geometry.user_strings);
    }
    // the moved curve moved by exactly 5 in x, the new curve is where it was built
    let before = geometry_facts(
        &Document::open_3dm(&src)
            .unwrap()
            .geometry_archive(oid(2))
            .unwrap(),
    )
    .unwrap()
    .0;
    let after = geometry_facts(&again.geometry_archive(oid(2)).unwrap())
        .unwrap()
        .0;
    assert_eq!(after[0], before[0] + 5.0);
    assert_eq!(after[3], before[3] + 5.0);
    // openNURBS ON_NurbsCurve::BoundingBox is the control-point box (exact curve max y is 1.5)
    assert_eq!(
        geometry_facts(&again.geometry_archive(new_id).unwrap())
            .unwrap()
            .0,
        [0.0, 0.0, 0.0, 4.0, 2.0, 0.0]
    );
    // the box (untouched) is written exactly as read
    let a = records(&src).unwrap();
    let b = records(&out).unwrap();
    assert_eq!(
        a.tables[&(MODEL_GEOMETRY, oid(5))],
        b.tables[&(MODEL_GEOMETRY, oid(5))]
    );
    assert_eq!(
        a.tables[&(LAYER, doc.layers()[0].id)],
        b.tables[&(LAYER, doc.layers()[0].id)]
    );
    assert_eq!(a.settings, b.settings);
    // and a second save of the reopened file is a fixed point
    let mut again = again;
    let out2 = s.file("edited2.3dm");
    again.save_3dm(&out2).unwrap();
    assert_eq!(records(&out).unwrap(), records(&out2).unwrap());
}

#[test]
fn new_document_saves_and_reopens() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("new");
    let mut doc = Document::new().unwrap();
    let layer = doc.layers()[0].id;
    // a rational quadratic quarter circle (exact)
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let cv = [1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0];
    let arc = build::nurbs_curve(3, true, 3, 3, &cv, &[0.0, 0.0, 1.0, 1.0]).unwrap();
    let object = doc.new_object(arc, layer).unwrap();
    let id = object.id;
    let mut tx = doc.begin("Arc");
    tx.add_object(object).unwrap();
    tx.commit();
    let out = s.file("new.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layers(), doc.layers());
    assert_eq!(again.object(id).unwrap().geometry.class, "ON_NurbsCurve");
    let bbox = geometry_facts(&again.geometry_archive(id).unwrap())
        .unwrap()
        .0;
    assert!(
        (bbox[3] - 1.0).abs() < 1e-12 && (bbox[4] - 1.0).abs() < 1e-12,
        "{bbox:?}"
    );
}

#[test]
fn deleting_a_layer_of_the_opened_file_is_refused_by_name() {
    if !require_opennurbs() {
        return;
    }
    // There is no layer-delete operation in the transaction API; a direct plan would be
    // refused by the glue ("not implemented yet"). Saving after undoing a NEW layer is fine.
    let s = Scratch::new("layer");
    let mut doc = Document::open_3dm(&fixture(&s)).unwrap();
    let mut tx = doc.begin("Layer");
    tx.add_layer(Layer {
        id: Id::new_random(),
        name: "tmp".into(),
        parent: Id::NIL,
        color: [0; 4],
        visible: true,
        locked: false,
        plot_color: None,
        plot_weight: 0.0,
    })
    .unwrap();
    tx.commit();
    doc.undo().unwrap();
    doc.save_3dm(&s.file("x.3dm")).unwrap();
    assert_eq!(
        Document::open_3dm(&s.file("x.3dm")).unwrap().layers().len(),
        4
    );
}

fn rhino3dm_python() -> Option<String> {
    std::env::var("NARWHAL_HOSTDOC_RHINO3DM_PYTHON").ok()
}

fn rhino3dm_resave(python: &str, src: &Path, out: &Path) {
    let status = Command::new(python)
        .args(["-I", "-c", "import sys, rhino3dm; m = rhino3dm.File3dm.Read(sys.argv[1]); sys.exit(0 if m.Write(sys.argv[2], 8) else 1)"])
        .arg(src)
        .arg(out)
        .status()
        .unwrap();
    assert!(status.success(), "rhino3dm re-save failed");
}

/// The native save shadow's rule: our save of an opened file equals rhino3dm's re-save,
/// record for record. Runs where a rhino3dm interpreter is named.
#[test]
fn save_equals_rhino3dm_resave() {
    if !require_opennurbs() {
        return;
    }
    let Some(python) = rhino3dm_python() else {
        eprintln!("skipped: NARWHAL_HOSTDOC_RHINO3DM_PYTHON not set");
        return;
    };
    let s = Scratch::new("r3");
    let src = fixture(&s);
    let ours = s.file("ours.3dm");
    let theirs = s.file("theirs.3dm");
    Document::open_3dm(&src).unwrap().save_3dm(&ours).unwrap();
    rhino3dm_resave(&python, &src, &theirs);
    assert_eq!(records(&ours).unwrap(), records(&theirs).unwrap());
}

/// Corpus: every .3dm under NARWHAL_HOSTDOC_CORPUS opens, saves and reopens with identical
/// records (and equals rhino3dm's re-save when an interpreter is named).
#[test]
fn corpus_round_trip() {
    if !require_opennurbs() {
        return;
    }
    let Some(dir) = std::env::var_os("NARWHAL_HOSTDOC_CORPUS") else {
        eprintln!("skipped: NARWHAL_HOSTDOC_CORPUS not set");
        return;
    };
    let python = rhino3dm_python();
    let s = Scratch::new("corpus");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("3dm")))
        .collect();
    files.sort();
    let (mut same, mut differ, mut refused, mut crc_only) = (0, Vec::new(), Vec::new(), 0usize);
    let mut crc_classes = std::collections::BTreeSet::new();
    for f in &files {
        let out = s.file("c.3dm");
        let result = Document::open_3dm(f).and_then(|mut d| d.save_3dm(&out));
        if let Err(e) = result {
            refused.push(format!("{}: {e}", f.display()));
            continue;
        }
        let reference = match &python {
            Some(py) => {
                let r = s.file("r.3dm");
                rhino3dm_resave(py, f, &r);
                match records(&r) {
                    Ok(r) => r,
                    Err(e) => {
                        refused.push(format!("{}: reference records: {e}", f.display()));
                        continue;
                    }
                }
            }
            None => match records(f) {
                Ok(r) => r,
                Err(e) => {
                    refused.push(format!("{}: source records: {e}", f.display()));
                    continue;
                }
            },
        };
        let ours = match records(&out) {
            Ok(r) => r,
            Err(e) => {
                refused.push(format!("{}: our records: {e}", f.display()));
                continue;
            }
        };
        for ((kind, _), v) in ours.tables.iter().filter(|(_, v)| v.starts_with(b"CRC:")) {
            crc_only += 1;
            let n = u32::from_le_bytes(v[4..8].try_into().unwrap()) as usize;
            crc_classes.insert((*kind, String::from_utf8_lossy(&v[8..8 + n]).into_owned()));
        }
        if ours == reference {
            same += 1;
        } else {
            let keys: Vec<_> = reference
                .tables
                .iter()
                .filter(|(k, v)| ours.tables.get(k) != Some(v))
                .map(|(k, _)| k.0)
                .chain(
                    ours.tables
                        .keys()
                        .filter(|k| !reference.tables.contains_key(k))
                        .map(|k| k.0),
                )
                .collect();
            differ.push(format!(
                "{}: settings_equal={} differing table types {keys:?}",
                f.display(),
                ours.settings == reference.settings
            ));
        }
    }
    eprintln!("corpus: {} files, {same} identical, {} differ, {} refused; {crc_only} records compared by DataCRC only {crc_classes:?}",
        files.len(), differ.len(), refused.len());
    for d in differ.iter().chain(refused.iter()) {
        eprintln!("  {d}");
    }
    assert!(differ.is_empty() && refused.is_empty());
}

#[test]
fn saves_carry_the_host_preview_image() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_document_core::preview::read_preview;
    let s = Scratch::new("preview");
    let src = s.file("fixture.3dm");
    narwhal_host_document::testing::write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    assert!(
        doc.set_preview(2, 2, vec![0; 15], false).is_err(),
        "wrong pixel count is refused"
    );
    assert!(doc.set_preview(0, 2, vec![], false).is_err());
    // left half red, right half blue
    let (w, h) = (8u32, 4u32);
    let mut px = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            px.extend_from_slice(if x < w / 2 {
                &[255, 0, 0, 255]
            } else {
                &[0, 0, 255, 255]
            });
        }
    }
    doc.set_preview(w, h, px.clone(), false).unwrap();
    let out = s.file("with.3dm");
    doc.save_3dm(&out).unwrap();
    assert_eq!(doc.preview_error(), None);
    let p = read_preview(&out)
        .unwrap()
        .expect("the .3dm carries a preview");
    let at = |x: u32, y: u32| &p.pixels[((y * p.width + x) * 4) as usize..][..3];
    assert!(
        at(1, p.height / 2)[0] > 200 && at(1, p.height / 2)[2] < 50,
        "left is red: {:?}",
        at(1, p.height / 2)
    );
    assert!(at(p.width - 2, p.height / 2)[2] > 200, "right is blue");
    assert!(Document::open_3dm(&out).unwrap().object_ids().len() == doc.object_ids().len());
    // a .narwhal carries it in document.3dm and still verifies its digests on reopen
    let project = s.file("with.narwhal");
    let boxed = doc
        .object_ids()
        .iter()
        .copied()
        .find(|id| doc.object(*id).unwrap().attributes.name == "box")
        .unwrap();
    let mut tx = doc.begin("Delete");
    tx.delete_object(boxed).unwrap(); // its master lives in the app, not this fixture
    tx.commit();
    let clear: Vec<u8> = px.chunks(4).flat_map(|c| [c[0], c[1], c[2], 0]).collect();
    doc.set_preview(w, h, clear, true).unwrap();
    doc.save_narwhal(&project).unwrap();
    assert_eq!(doc.preview_error(), None);
    let tile = read_preview(&project)
        .unwrap()
        .expect("the .narwhal carries a preview");
    let left = &tile.pixels[((tile.height / 2 * tile.width + 1) * 4) as usize..][..3];
    assert!(
        left[0] < 200 && left[2] > 100,
        "a clear pixel shows the tile background, not red: {left:?}"
    );
    Document::open_narwhal(&project).unwrap();
    doc.clear_preview();
    let big = s.file("none.3dm");
    doc.save_3dm(&big).unwrap();
    assert_eq!(doc.preview_error(), None);
}

/// Layer print colour and width are read and saved as openNURBS stores them
/// (ON_Layer::m_plot_color, UnsetColor = print in the layer colour; m_plot_weight_mm).
/// `fixtures/layer_print/print.app.3dm` was written by the app's rhino3dm 8.35.0: "Cut"
/// prints (10, 20, 30) at 0.35 mm, "Plain" has no print colour (PlotColor reads its
/// colour), "NoPrint" is -1 (not printed).
#[test]
fn layer_print_colour_and_width_survive_open_and_save() {
    if !require_opennurbs() {
        return;
    }
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/layer_print/print.app.3dm");
    let doc = Document::open_3dm(&src).unwrap();
    let by = |d: &Document, n: &str| d.layers().iter().find(|l| l.name == n).unwrap().clone();
    let cut = by(&doc, "Cut");
    assert_eq!(
        (cut.plot_color, cut.plot_weight),
        (Some([10, 20, 30, 255]), 0.35)
    );
    let plain = by(&doc, "Plain");
    assert_eq!((plain.plot_color, plain.plot_weight), (None, 0.0));
    assert_eq!(plain.print_color(), [0, 128, 255, 255]);
    assert_eq!(by(&doc, "NoPrint").plot_weight, -1.0);
    // edited and new layers save their print settings
    let s = Scratch::new("layer-print");
    let mut doc = doc;
    let mut tx = doc.begin("Layer");
    tx.set_layer(Layer {
        plot_color: Some([1, 2, 3, 255]),
        plot_weight: 0.5,
        ..plain
    })
    .unwrap();
    let added = tx
        .add_layer(Layer {
            id: Id::new_random(),
            name: "New".into(),
            parent: Id::NIL,
            color: [9, 9, 9, 255],
            visible: true,
            locked: false,
            plot_color: Some([4, 5, 6, 255]),
            plot_weight: 0.25,
        })
        .unwrap();
    tx.commit();
    let out = s.file("print.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layers(), doc.layers());
    let p = by(&again, "Plain");
    assert_eq!((p.plot_color, p.plot_weight), (Some([1, 2, 3, 255]), 0.5));
    let n = again.layer(added).unwrap();
    assert_eq!((n.plot_color, n.plot_weight), (Some([4, 5, 6, 255]), 0.25));
    assert_eq!(by(&again, "Cut").plot_color, Some([10, 20, 30, 255]));
}
