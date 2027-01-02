// SPDX-License-Identifier: GPL-3.0-or-later
//! Rescue3dmFile (#2019) as typed, on exported files damaged on purpose.
use super::*;
use crate::app::file_dialogs::tests::{chooser_app, scratch};
use crate::app::tests::{app, last, typed};
use narwhal_host_document as hd;
use std::path::PathBuf;

const OBJECT_RECORD: [u8; 4] = 0x2000_8070u32.to_le_bytes();

struct Files(PathBuf);
impl Files {
    fn new(label: &str) -> Self {
        Files(scratch(&format!("rescue {label}")))
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    /// `bytes` as a file of its own.
    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.at(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }
    /// A line, a point, a mesh box and a circle on a red layer, exported.
    fn sample(&self) -> Vec<u8> {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\nPoint\n1,1,1\n");
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,3,0\n4\n",
        );
        typed(
            &mut a,
            "-Layer\nRed\n-Layer\nCurrent\nRed\nCircle\n3,3,0\n2\n",
        );
        typed(
            &mut a,
            &format!("SelAll\nExport {}\n", self.at("good.3dm").display()),
        );
        std::fs::read(self.at("good.3dm")).unwrap_or_else(|_| panic!("{}", last(&a)))
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

/// Where each object record starts, and where the last one ends.
fn records(b: &[u8]) -> Vec<usize> {
    let mut at = b.windows(4).position(|w| w == OBJECT_RECORD).unwrap();
    let mut out = vec![at];
    while b[at..at + 4] == OBJECT_RECORD {
        at += 12 + u64::from_le_bytes(b[at + 4..at + 12].try_into().unwrap()) as usize;
        out.push(at);
    }
    out
}

fn find(b: &[u8], what: &[u8]) -> usize {
    b.windows(what.len()).position(|w| w == what).unwrap()
}

/// The byte at `place` in the class data of the object record at `from`.
fn inside(b: &[u8], from: usize, place: usize) -> usize {
    let data = 0x0002_FFFCu32.to_le_bytes();
    from + b[from..].windows(4).position(|w| w == data).unwrap() + 12 + place
}

/// Each object's name, geometry (every byte of it) and layer.
fn contents(a: &App) -> Vec<(String, Vec<u8>, String)> {
    let d = doc(a);
    (d.object_ids().iter())
        .map(|id| {
            let o = d.object(*id).unwrap();
            let layer = d.layer_full_path(o.attributes.layer).unwrap();
            let geometry = d.geometry_archive(*id).unwrap();
            (o.attributes.name.clone(), geometry.to_vec(), layer)
        })
        .collect()
}

/// What Import makes of the healthy file.
fn imported(f: &Files) -> Vec<(String, Vec<u8>, String)> {
    let mut a = app();
    typed(&mut a, &format!("Import {}\n", f.at("good.3dm").display()));
    let all = contents(&a);
    assert_eq!(all.len(), 4, "{}", last(&a));
    all
}

fn rescue(a: &mut App, file: &Path) -> String {
    typed(a, &format!("Rescue3dmFile {}\n", file.display()));
    last(a)
}

fn has(text: &str, parts: &[&str]) {
    for p in parts {
        assert!(text.contains(p), "{p:?} not in {text:?}");
    }
}

/// Refused: the message names the file, and nothing changed.
fn refused(a: &mut App, file: &Path, why: &str) {
    let state = |a: &App| (doc(a).undo_count(), contents(a), doc(a).is_modified());
    let before = state(a);
    let said = rescue(a, file);
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    has(&said, &["Rescue3dmFile: ", &name, why, "nothing was added"]);
    assert!(state(a) == before, "{said}");
}

#[test]
fn a_file_cut_off_after_its_second_object_yields_the_first_two() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("cut");
    let good = f.sample();
    let whole = imported(&f);
    let third = records(&good)[2];
    for (end, lost) in [
        (third, "skipped 0 object(s)"),
        (third + 40, "skipped 1 object(s) (1 damaged record)"),
    ] {
        let cut = f.write("cut.3dm", &good[..end]);
        let mut a = app();
        typed(&mut a, "Point\n9,9,9\n");
        let steps = doc(&a).undo_count();
        let before = contents(&a);
        let said = rescue(&mut a, &cut);
        has(
            &said,
            &["recovered 2 object(s)", "cut.3dm", lost, "ends too early"],
        );
        let now = contents(&a);
        assert_eq!(now.len(), 3);
        // the same two objects, every byte, and their layers
        let pick = |v: &[(String, Vec<u8>, String)]| -> Vec<(Vec<u8>, String)> {
            v.iter().map(|o| (o.1.clone(), o.2.clone())).collect()
        };
        assert!(pick(&now[1..]) == pick(&whole[..2]), "{said}");
        assert_eq!(a.scene.selected.len(), 2, "what arrived is selected");
        // one Undo step takes them all away; the file is as it was
        assert_eq!(doc(&a).undo_count(), steps + 1);
        typed(&mut a, "Undo\n");
        assert!(contents(&a) == before);
        assert!(std::fs::read(&cut).unwrap() == good[..end]);
    }
}

#[test]
fn one_damaged_object_is_counted_and_the_others_arrive() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("one");
    let good = f.sample();
    let whole = imported(&f);
    let at = records(&good);
    // a number in the third object's own data, its attributes, its frame, its length
    let third = at[2]..at[3];
    let attributes = 0x0200_8072u32.to_le_bytes();
    let attributes = third.start
        + (good[third.clone()].windows(4))
            .position(|w| w == attributes)
            .unwrap();
    for (byte, why) in [
        (inside(&good, third.start, 40), "1 wrong checksum"),
        (attributes + 12 + 6, "1 wrong checksum"),
        (attributes + 5, "1 damaged record"),
        (third.start + 5, "1 damaged record"),
    ] {
        let mut b = good.clone();
        b[byte] ^= 0x15;
        let bad = f.write("bad.3dm", &b);
        let mut a = app();
        let said = rescue(&mut a, &bad);
        has(&said, &["recovered 3 object(s)", " 1 object(s)", why]);
        let least = byte == third.start + 5;
        assert_eq!(said.contains("at least"), least, "{said}");
        let now = contents(&a);
        let kept: Vec<&Vec<u8>> = now.iter().map(|o| &o.1).collect();
        assert!(
            kept == [&whole[0].1, &whole[1].1, &whole[3].1],
            "{byte}: {said}"
        );
        assert_eq!(now[2].2, "Red");
        assert!(std::fs::read(&bad).unwrap() == b);
    }
}

/// A healthy file: all of it, and no warning.
#[test]
fn a_healthy_file_arrives_whole() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("whole");
    f.sample();
    let whole = imported(&f);
    let mut a = app();
    typed(
        &mut a,
        &format!("Rescue3dmFile\n\"{}\"\n", f.at("good.3dm").display()),
    );
    let said = last(&a);
    has(&said, &["recovered 4 object(s)", "skipped 0 object(s)"]);
    for w in ["too early", "units", "damaged", "checksum", "at least"] {
        assert!(!said.contains(w), "{said}");
    }
    assert!(contents(&a) == whole);
}

#[test]
fn what_has_nothing_to_recover_is_refused_by_name() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("none");
    let good = f.sample();
    let mut a = app();
    typed(&mut a, "Point\n9,9,9\n");
    let text = f.write("text.3dm", b"this is a text, not a model");
    refused(&mut a, &text, "signature");
    let empty = f.write("empty.3dm", b"");
    refused(&mut a, &empty, "empty");
    let header = f.write("header.3dm", &good[..32]);
    refused(&mut a, &header, "no object in it can be read");
    let before = f.write("before.3dm", &good[..records(&good)[0]]);
    refused(&mut a, &before, "no object in it can be read");
    refused(&mut a, &f.at("missing.3dm"), "no such file");
    refused(&mut a, &f.0.clone(), "not a file");
    // every object damaged
    let mut b = good.clone();
    for at in &records(&good)[..4] {
        b[inside(&good, *at, 10)] ^= 0x15;
    }
    let all = f.write("all.3dm", &b);
    refused(&mut a, &all, "skipped 4 object(s) (");
    // the largest file that is read
    let why = a.rescue(&f.at("good.3dm"), good.len() - 1).unwrap_err();
    has(&why, &["too large", &good.len().to_string()]);
    assert!(a.rescue(&f.at("good.3dm"), good.len()).is_ok());
}

/// Damage outside the objects costs none of them and is told.
#[test]
fn damaged_tables_are_named() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("tables");
    let good = f.sample();
    let whole = imported(&f);
    let find = |tcode: u32| {
        let t = tcode.to_le_bytes();
        good.windows(4).position(|w| w == t).unwrap()
    };
    let mut said = Vec::new();
    for byte in [
        find(0x1000_0011) + 6,  // the layer table's length
        find(0x2000_8031) + 20, // the units
        find(0x1000_0015) + 6,  // the settings table's length
    ] {
        let mut b = good.clone();
        b[byte] ^= 0x15;
        let bad = f.write("bad.3dm", &b);
        let mut a = app();
        typed(&mut a, "-Layer\nMine\n-Layer\nCurrent\nMine\n");
        let t = rescue(&mut a, &bad);
        has(&t, &["recovered 4 object(s)", "skipped 0 object(s)"]);
        let now = contents(&a);
        assert!(
            now.iter().map(|o| &o.1).eq(whole.iter().map(|o| &o.1)),
            "{t}"
        );
        let on = now.iter().map(|o| o.2.as_str());
        if said.is_empty() {
            assert!(on.eq(["Mine"; 4]), "no layer left: the current one");
        } else {
            assert!(on.eq(whole.iter().map(|o| o.2.as_str())));
        }
        said.push(t);
    }
    has(
        &said[0],
        &[
            "these tables of it are damaged: Layer",
            "4 object(s) lost their layer and are on the current layer",
        ],
    );
    // only the layer "Red": its circle goes to the current layer
    let from = find(0x1000_0011);
    let red: Vec<u8> = "Red\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let name = good[from..].windows(8).position(|w| w == red).unwrap();
    let mut b = good.clone();
    b[from + name] ^= 1;
    let bad = f.write("bad.3dm", &b);
    let mut a = app();
    typed(&mut a, "-Layer\nMine\n-Layer\nCurrent\nMine\n");
    let t = rescue(&mut a, &bad);
    has(&t, &["recovered 4 object(s)", "damaged: Layer"]);
    has(&t, &["1 object(s) lost their layer and are on the current"]);
    let now = contents(&a);
    let on: Vec<&str> = now.iter().map(|o| o.2.as_str()).collect();
    let first = whole[0].2.as_str();
    assert_eq!(on, [first, first, first, "Mine"], "{t}");
    assert!(now[3].1 == whole[3].1);
    let layers = doc(&a).layers().len();
    assert_eq!(layers, doc(&app()).layers().len() + 1, "no other layer");
    has(&said[1], &["units cannot be read", "damaged: Settings"]);
    has(&said[2], &["units cannot be read", "damaged: Settings"]);
}

/// A lost layer's objects go to the current layer itself, not to one of the same name, and
/// bring no layer with them.
#[test]
fn the_current_layer_is_found_among_others_of_its_name() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("names");
    let mut b = f.sample();
    let mark = 0x1000_0011u32.to_le_bytes();
    let length = find(&b, &mark) + 6;
    b[length] ^= 0x15;
    let bad = f.write("bad.3dm", &b);
    for current in ["Other::Inner", "Mine::Inner", "Base"] {
        let mut a = app();
        let first = doc(&a).layers()[0].name.clone();
        typed(&mut a, &format!("-Layer\nRename\n{first}->Base\n"));
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        let like = d.layers()[0].clone();
        let mut t = d.begin("Layers");
        for l in ["Other::Inner", "Mine::Inner"] {
            t.add_layer_path(l, &like).unwrap();
        }
        let id = t.document().layer_by_path(current).unwrap();
        t.set_current_layer(id).unwrap();
        t.commit();
        let layers = doc(&a).layers().to_vec();
        let inner = layers.iter().filter(|l| l.name == "Inner").count();
        assert_eq!(inner, 2, "{:?}", layers);
        let said = rescue(&mut a, &bad);
        let on: Vec<String> = contents(&a).into_iter().map(|o| o.2).collect();
        assert_eq!(on, [current; 4], "{said}");
        assert!(doc(&a).layers() == layers, "{said}");
    }
}

/// The Inches file Import is tested with: scaled, its groups and materials kept, its block
/// left out by name.
#[test]
fn layers_units_and_groups_arrive_as_import_brings_them() {
    if !hd::opennurbs_available() {
        return;
    }
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import_3dm/reference.3dm");
    let mut a = app();
    typed(&mut a, &format!("Import {}\n", file.display()));
    let import = last(&a);
    let details = import.split_once("reference.3dm").unwrap().1;
    let whole = contents(&a);
    let mut a = app();
    let said = rescue(&mut a, &file);
    has(
        &said,
        &["recovered 5 object(s)", details, "scaled from Inches"],
    );
    assert_eq!(contents(&a).len(), whole.len());
    assert_eq!(doc(&a).undo_count(), 1);
}

#[test]
fn the_chooser_and_the_question() {
    let f = Files::new("ask");
    let file = f.write("bad.3dm", b"no model");
    let (mut a, asked) = chooser_app(vec![None, Some(file)]);
    typed(&mut a, "Rescue3dmFile\n");
    has(&last(&a), &["Rescue3dmFile cancelled"]);
    typed(&mut a, "Rescue3dmFile\n");
    has(&last(&a), &["bad.3dm", "nothing was added"]);
    let asked = asked.borrow();
    assert_eq!(asked.len(), 2);
    assert!(asked[0].open && asked[0].title == "Rescue 3DM File");
    assert_eq!(asked[0].filters[0].1, ["3dm", "3dmbak"]);
    // no chooser: the command line asks, and Enter or Esc leaves it
    let mut a = app();
    for enter in [true, false] {
        typed(&mut a, "Rescue3dmFile\n");
        assert!(a.doc_prompt.is_some());
        if enter {
            typed(&mut a, "\n");
        } else {
            a.doc_prompt_cancel();
        }
        assert!(a.doc_prompt.is_none());
        has(&last(&a), &["Rescue3dmFile cancelled"]);
    }
}

#[test]
fn it_is_in_the_tables_and_enabled_in_the_menu_and_the_toolbar() {
    use narwhal_host_chrome::content::MenuRow;
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
    assert!(crate::help_lines::help_line(NAME).is_some());
    fn find(rows: &[MenuRow], out: &mut Vec<bool>) {
        for r in rows {
            match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "rescue3dmfile" => out.push(*enabled),
                MenuRow::Submenu { rows, .. } => find(rows, out),
                _ => {}
            }
        }
    }
    let mut a = app();
    a.enable_chrome().unwrap();
    let mut found = Vec::new();
    for (_, rows) in a.hud.chrome.as_ref().unwrap().menus() {
        find(rows, &mut found);
    }
    assert_eq!(found, [true]);
}
