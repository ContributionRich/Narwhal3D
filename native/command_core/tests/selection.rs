//! #223 selection slice: expectations are the measured Python host's (Research13
//! #76/#134/#136/#138/#150 and `spike/test_research13_*`), not this crate's source.
use narwhal_command_core::selection::*;
use narwhal_command_core::{TextRef, ABI_VERSION, CAPACITY, MALFORMED, OK};
use std::mem::{align_of, size_of, MaybeUninit};
use std::ptr;

fn obj(name: &str, kind: u32, flags: u32, faces: u32) -> ObjectFacts {
    ObjectFacts {
        name: name.into(),
        kind,
        flags,
        faces,
        groups: Vec::new(),
        user_text: Vec::new(),
        layer: 0,
        fingerprint: None,
        visible_pixels: 0,
        color_source: SOURCE_UNKNOWN,
        material_source: SOURCE_UNKNOWN,
        object_color: None,
        layer_color: None,
        object_material_color: None,
        layer_material_color: None,
        parent: None,
    }
}

/// L1, L2 visible lines; H hidden; K locked (`spike/test_research13_selection.py`).
fn fixture() -> Vec<ObjectFacts> {
    vec![
        obj("L1", OBJECT_CURVE, 0, 0),
        obj("L2", OBJECT_CURVE, 0, 0),
        obj("H", OBJECT_CURVE, OBJECT_HIDDEN, 0),
        obj("K", OBJECT_CURVE, OBJECT_LOCKED, 0),
    ]
}

fn names(objects: &[ObjectFacts], command: u32, selected: &[&str]) -> Vec<String> {
    let (rows, _) = select(command, objects, selected).unwrap();
    rows.iter().map(|&i| objects[i].name.clone()).collect()
}

#[test]
fn selall_and_invert_take_only_visible_unlocked_objects() {
    let f = fixture();
    assert_eq!(names(&f, SELECT_ALL, &[]), ["L1", "L2"]);
    assert_eq!(names(&f, SELECT_INVERT, &[]), ["L1", "L2"]);
    assert_eq!(names(&f, SELECT_INVERT, &["L2"]), ["L1"]);
    assert_eq!(
        names(&f, SELECT_INVERT, &["H"]),
        ["L1", "L2"],
        "a selected hidden object is dropped"
    );
    assert!(names(&f, SELECT_NONE, &["L1"]).is_empty());
    assert_eq!(select(SELECT_ALL, &f, &[]).unwrap().1, APPLY_VIEWPORT);
}

#[test]
fn selall_dedupes_names_in_document_order() {
    let f = vec![
        obj("A", OBJECT_POINT, 0, 0),
        obj("B", OBJECT_POINT, 0, 0),
        obj("A", OBJECT_POINT, 0, 0),
    ];
    assert_eq!(select(SELECT_ALL, &f, &[]).unwrap().0, [0, 1]);
}

#[test]
fn type_filters_classify_like_rhino3dm_and_skip_hidden_and_locked_objects() {
    let f = vec![
        obj("line", OBJECT_CURVE, 0, 0),
        obj("circle", OBJECT_CURVE, OBJECT_CLOSED, 0),
        obj("odd", OBJECT_CURVE, OBJECT_CLOSED_UNKNOWN, 0),
        obj("srf", OBJECT_BREP, 0, 1),
        obj("box", OBJECT_BREP, OBJECT_HIDDEN, 6),
        obj("bad", OBJECT_BREP, 0, 0),
        obj("pt", OBJECT_POINT, OBJECT_LOCKED, 0),
        obj("ext", OBJECT_EXTRUSION, 0, 0),
    ];
    assert_eq!(names(&f, SELECT_CURVES, &[]), ["line", "circle", "odd"]);
    assert_eq!(names(&f, SELECT_CLOSED_CURVES, &[]), ["circle"]);
    assert_eq!(names(&f, SELECT_OPEN_CURVES, &[]), ["line"]);
    assert_eq!(names(&f, SELECT_SURFACES, &[]), ["srf"]);
    // MEASURED (help, Lock / Hide): locked and hidden objects cannot be selected. The
    // Python host selected them; this is the deliberate correction.
    assert!(
        names(&f, SELECT_POLYSURFACES, &[]).is_empty(),
        "the hidden box is not selected"
    );
    assert!(
        names(&f, SELECT_POINTS, &[]).is_empty(),
        "the locked point is not selected"
    );
    assert_eq!(select(SELECT_CURVES, &f, &[]).unwrap().1, APPLY_ADD);
    assert!(select(1000, &f, &[]).is_none());
}

/// MEASURED: a type filter reports "N ... added to selection.", and it adds: SelCrv
/// after SelSrf keeps the surface (the kept selection rides as `before` rows).
#[test]
fn a_type_filter_adds_to_the_current_selection() {
    let f = vec![
        obj("line", OBJECT_CURVE, 0, 0),
        obj("srf", OBJECT_BREP, 0, 1),
    ];
    let (rows, apply) = select(SELECT_CURVES, &f, &["srf"]).unwrap();
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(rows, [0, 2], "the curve, then the kept surface");
    let found = ["line", "srf"];
    assert_eq!(
        report(SELECT_CURVES, &f, &["srf"], &rows, &found).as_deref(),
        Some("1 curve added to selection.")
    );
}

#[test]
fn the_report_counts_only_what_was_added_with_the_measured_nouns() {
    // spike/test_research13_commands.py "136 / 150 Sel* filter reports"
    let f = vec![
        obj("L", OBJECT_CURVE, 0, 0),
        obj("C", OBJECT_CURVE, OBJECT_CLOSED, 0),
        obj("S", OBJECT_BREP, 0, 1),
    ];
    let run = |command, before: &[&str]| {
        let (rows, _) = select(command, &f, before).unwrap();
        report(command, &f, before, &rows, &[]).unwrap()
    };
    assert_eq!(run(SELECT_CURVES, &[]), "2 curves added to selection.");
    assert_eq!(run(SELECT_POINTS, &[]), "No objects added to selection.");
    assert_eq!(run(SELECT_SURFACES, &[]), "1 surface added to selection.");
    assert_eq!(
        run(SELECT_CURVES, &["l"]),
        "1 curve added to selection.",
        "case-insensitive prior"
    );
    // SelAll/Invert report what the host's apply found, mixed kinds as "objects"
    assert_eq!(
        report(SELECT_ALL, &f, &[], &[], &["L", "S"]).unwrap(),
        "2 objects added to selection."
    );
    assert_eq!(
        report(SELECT_ALL, &f, &[], &[0, 1, 2], &["zzz"]).unwrap(),
        "No objects added to selection."
    );
    assert_eq!(report(SELECT_NONE, &f, &[], &[], &[]), None);
    let meshes = vec![obj("m1", OBJECT_MESH, 0, 0), obj("m2", OBJECT_MESH, 0, 0)];
    assert_eq!(
        report(SELECT_INVERT, &meshes, &[], &[], &["m1", "m2"]).unwrap(),
        "2 meshes added to selection."
    );
}

fn request(
    command: u32,
    rows: &[SelectionObject],
    out: &mut [u32],
    text: &mut [u8],
) -> SelectionRequest {
    SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command,
        apply: 0,
        objects: rows.as_ptr(),
        object_count: rows.len(),
        before: ptr::null(),
        before_count: 0,
        wanted: ptr::null(),
        wanted_count: 0,
        found: ptr::null(),
        found_count: 0,
        rows: out.as_mut_ptr(),
        rows_capacity: out.len(),
        rows_len: 0,
        report: text.as_mut_ptr(),
        report_capacity: text.len(),
        report_len: 0,
        has_report: 0,
        reserved: 0,
        groups: ptr::null(),
        group_count: 0,
        arguments: ptr::null(),
        argument_count: 0,
    }
}

#[test]
fn the_c_abi_returns_rows_and_the_report() {
    let names = ["L1", "H", "L2"];
    let rows: Vec<SelectionObject> = names
        .iter()
        .enumerate()
        .map(|(i, n)| SelectionObject {
            name: n.as_ptr(),
            name_len: n.len(),
            kind: OBJECT_CURVE,
            flags: if i == 1 { OBJECT_HIDDEN } else { 0 },
            faces: 0,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
        })
        .collect();
    let (mut out, mut text) = ([9u32; 4], [0u8; 64]);
    let mut r = request(SELECT_ALL, &rows, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!((&out[..r.rows_len], r.apply), (&[0, 2][..], APPLY_VIEWPORT));
    let found = [TextRef {
        text: b"L1".as_ptr(),
        len: 2,
    }];
    r.found = found.as_ptr();
    r.found_count = 1;
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    assert_eq!(
        (&text[..r.report_len], r.has_report),
        (&b"1 curve added to selection."[..], 1)
    );
    // capacity: the required length is reported
    let (mut small, mut t2) = ([0u32; 1], [0u8; 4]);
    let mut r = request(SELECT_ALL, &rows, &mut small, &mut t2);
    assert_eq!(
        (unsafe { nc_selection_compute(&mut r) }, r.rows_len),
        (CAPACITY, 2)
    );
    r.found = found.as_ptr();
    r.found_count = 1;
    assert_eq!(unsafe { nc_selection_report(&mut r) }, CAPACITY);
    // malformed: unknown command, bad flags, out-of-range wanted row, null record
    let mut r = request(9999, &rows, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);
    let mut bad = rows.clone();
    bad[0].flags = OBJECT_FLAGS + 1; // past the defined flag bits
    let mut r = request(SELECT_ALL, &bad, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);
    let wanted = [7u32];
    let mut r = request(SELECT_CURVES, &rows, &mut out, &mut text);
    r.wanted = wanted.as_ptr();
    r.wanted_count = 1;
    assert_eq!(unsafe { nc_selection_report(&mut r) }, MALFORMED);
    assert_eq!(unsafe { nc_selection_compute(ptr::null_mut()) }, MALFORMED);
}

fn prop(name: &str, flags: u32, groups: &[u32], user: &[(&str, &str)]) -> ObjectFacts {
    ObjectFacts {
        groups: groups.to_vec(),
        user_text: user
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..obj(name, OBJECT_CURVE, flags, 0)
    }
}

fn picked(
    objects: &[ObjectFacts],
    before: &[&str],
    r: Result<Vec<usize>, String>,
) -> Result<Vec<String>, String> {
    r.map(|rows| {
        rows.iter()
            .map(|&i| {
                objects
                    .get(i)
                    .map_or_else(|| before[i - objects.len()].to_string(), |o| o.name.clone())
            })
            .collect()
    })
}

/// Expectations derived from the retired `property_select.py` (Python semantics):
/// Normal mode only, document order, current selection kept first.
#[test]
fn selname_matches_fnmatch_patterns_case_insensitively_on_normal_objects() {
    let f = vec![
        prop("Box1", 0, &[], &[]),
        prop("box2", 0, &[], &[]),
        prop("Boxer", OBJECT_HIDDEN, &[], &[]),
        prop("Box3", OBJECT_ABNORMAL, &[], &[]),
        prop("Box1", 0, &[], &[]),
        prop("Cone", 0, &[], &[]),
        prop("[x]", 0, &[], &[]),
    ];
    let run = |p: &str, before: &[&str]| {
        picked(
            &f,
            before,
            select_property(SELECT_NAME, &f, before, &[], &[p]).unwrap(),
        )
    };
    assert_eq!(
        run("box?", &[]),
        Ok(vec!["Box1".into(), "box2".into(), "Box1".into()]),
        "duplicates stay"
    );
    assert_eq!(run("*O*", &[]).unwrap().len(), 4);
    assert_eq!(run("box[12]", &[]).unwrap().len(), 3);
    assert_eq!(run("box[!1]", &[]), Ok(vec!["box2".into()]));
    assert_eq!(run("[[]x]", &[]), Ok(vec!["[x]".into()]));
    assert_eq!(
        run("cone", &["Box1"]),
        Ok(vec!["Box1".into(), "Cone".into()]),
        "current selection first"
    );
    assert_eq!(
        run("box1", &["BOX1"]),
        Ok(vec!["BOX1".into()]),
        "already selected is not re-added"
    );
    assert_eq!(
        run("", &[]),
        Err("SelName: no object name or pattern given".into())
    );
    assert_eq!(
        run("Boxer", &[]),
        Err("SelName: no visible, unlocked object matching 'Boxer'".into())
    );
}

#[test]
fn selgroup_is_exact_case_sensitive_and_refuses_missing_or_ambiguous_groups() {
    let groups = ["Parts", "parts", "Twice", "Twice"];
    let f = vec![
        prop("A", 0, &[0], &[]),
        prop("B", OBJECT_LOCKED, &[0], &[]),
        prop("C", 0, &[0, 1], &[]),
        prop("A", 0, &[0], &[]),
        prop("D", 0, &[1], &[]),
    ];
    let run = |g: &str| {
        picked(
            &f,
            &[],
            select_property(SELECT_GROUP, &f, &[], &groups, &[g]).unwrap(),
        )
    };
    assert_eq!(
        run("Parts"),
        Ok(vec!["A".into(), "C".into()]),
        "members once, never other groups"
    );
    assert_eq!(run("parts"), Ok(vec!["C".into(), "D".into()]));
    assert_eq!(
        run("PARTS"),
        Err("SelGroup: group 'PARTS' was not found".into())
    );
    assert_eq!(
        run("Twice"),
        Err("SelGroup: group name 'Twice' is ambiguous (2 matches)".into())
    );
    assert_eq!(run(""), Err("SelGroup: no group name given".into()));
    let hidden = vec![prop("H", OBJECT_HIDDEN, &[0], &[])];
    let r = select_property(SELECT_GROUP, &hidden, &[], &groups, &["Parts"]).unwrap();
    assert_eq!(
        r,
        Err("SelGroup: group 'Parts' has no visible, unlocked members".into())
    );
}

#[test]
fn user_text_commands_match_wildcards_on_the_same_row() {
    let f = vec![
        prop("P", 0, &[], &[("Material", "Steel"), ("Finish", "Matte")]),
        prop("Q", 0, &[], &[("material", "Wood")]),
        prop("R", OBJECT_HIDDEN, &[], &[("Material", "Steel")]),
        prop("S", 0, &[], &[("a*b", "x")]),
    ];
    let run = |c, args: &[&str]| picked(&f, &[], select_property(c, &f, &[], &[], args).unwrap());
    assert_eq!(run(SELECT_KEY, &["MAT*"]), Ok(vec!["P".into(), "Q".into()]));
    assert_eq!(run(SELECT_VALUE, &["st??l"]), Ok(vec!["P".into()]));
    assert_eq!(
        run(SELECT_KEY_VALUE, &["Material", "Matte"]),
        Err("No objects added to selection.".into()),
        "never ORed across rows"
    );
    assert_eq!(
        run(SELECT_KEY_VALUE, &["Finish", "Matte"]),
        Ok(vec!["P".into()])
    );
    assert_eq!(
        run(SELECT_KEY, &["a~*b"]),
        Ok(vec!["S".into()]),
        "~ quotes the next wildcard"
    );
    assert_eq!(
        run(SELECT_KEY, &["acb"]),
        Err("No objects added to selection.".into())
    );
    assert_eq!(
        run(SELECT_KEY, &[""]),
        Err("SelKey: a pattern is required".into())
    );
    assert_eq!(
        run(SELECT_KEY_VALUE, &["Material"]),
        Err("SelKeyValue: key and value are required".into())
    );
    // the report counts the added rows only
    let rows = select_property(SELECT_KEY, &f, &["P"], &[], &["mat*"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_KEY, &f, &["P"], &rows, &[]).unwrap(),
        "1 curve added to selection."
    );
}

fn more(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    table: &[&str],
    args: &[&str],
) -> (Vec<String>, u32, Option<String>) {
    let (rows, apply, line) = select_more(command, objects, before, table, args).unwrap();
    let names = rows
        .iter()
        .map(|&i| match i {
            i if i < objects.len() => objects[i].name.clone(),
            i if i < objects.len() + before.len() => before[i - objects.len()].to_string(),
            i => args[i - objects.len() - before.len()].to_string(),
        })
        .collect();
    (names, apply, line)
}

fn on_layer(name: &str, layer: u32, flags: u32) -> ObjectFacts {
    ObjectFacts {
        layer,
        ..obj(name, OBJECT_CURVE, flags, 0)
    }
}

/// Expectations are the retired Python SelLayer/SelLast/SelPrev/SelDup/Select rules.
/// Reference help: -SelLayer takes a sublayer path "A::B" and "A::*"; a plain name
/// still matches the leaf name of a sublayer.
#[test]
fn sellayer_accepts_sublayer_paths() {
    let table = ["Default", "A", "A::B", "C::B"];
    let f = vec![
        on_layer("x", 2, 0),
        on_layer("y", 3, 0),
        on_layer("z", 1, 0),
    ];
    let r = more(SELECT_LAYER, &f, &[], &table, &["A::B"]);
    assert_eq!(r.0, vec!["x".to_string()]);
    assert_eq!(r.2.unwrap(), "SelLayer: 1 object selected on A::B");
    let r = more(SELECT_LAYER, &f, &[], &table, &["a::*"]);
    assert_eq!(r.0, vec!["x".to_string()]);
    let r = more(SELECT_LAYER, &f, &[], &table, &["B"]);
    assert_eq!(r.0, vec!["x".to_string(), "y".to_string()]);
    let r = more(SELECT_LAYER, &f, &[], &table, &["A"]);
    assert_eq!(r.0, vec!["z".to_string()]);
}

#[test]
fn sellayer_matches_layer_patterns_and_reports_the_layers() {
    let table = ["Default", "Parts A", "parts b", ""];
    let f = vec![
        on_layer("A", 1, 0),
        on_layer("B", 2, OBJECT_LOCKED),
        on_layer("C", 0, 0),
        on_layer("H", 2, OBJECT_HIDDEN),
    ];
    // Correction (MEASURED, help Lock; Hide inference): locked B and hidden H are on
    // the layer but never selected, and the count is what was selected.
    let r = more(SELECT_LAYER, &f, &[], &table, &["\"parts*\""]);
    assert_eq!(
        r,
        (
            vec!["A".into()],
            APPLY_DOCUMENT,
            Some("SelLayer: 1 object selected on Parts A, parts b".into())
        )
    );
    assert_eq!(
        more(SELECT_LAYER, &f, &[], &table, &[" default "])
            .2
            .unwrap(),
        "SelLayer: 1 object selected on Default"
    );
    assert_eq!(
        more(SELECT_LAYER, &f, &[], &table, &["x"]).2.unwrap(),
        "SelLayer: no layer matching 'x' (the document has: Default, Parts A, parts b, ?)"
    );
    assert_eq!(
        more(SELECT_LAYER, &f, &[], &table, &["  "]).2.unwrap(),
        "SelLayer: no layer name given"
    );
}

#[test]
fn sellast_and_selprev_add_or_replace_from_the_host_history() {
    let f = vec![obj("L1", OBJECT_CURVE, 0, 0), obj("S", OBJECT_BREP, 0, 1)];
    assert_eq!(
        more(SELECT_LAST, &f, &["L1"], &[], &["0", "S"]),
        (
            vec!["L1".into(), "S".into()],
            APPLY_ADD,
            Some("1 surface added to selection.".into())
        )
    );
    assert_eq!(
        more(SELECT_LAST, &f, &["L1"], &[], &["1", "S"]),
        (
            vec!["S".into()],
            APPLY_DOCUMENT,
            Some("1 surface added to selection.".into())
        )
    );
    assert_eq!(
        more(SELECT_LAST, &f, &["S"], &[], &["0", "s"]),
        (
            vec!["S".into()],
            APPLY_ADD,
            Some("No objects added to selection.".into())
        ),
        "an already selected name is not re-added"
    );
    assert!(more(SELECT_LAST, &f, &[], &[], &["0"])
        .2
        .unwrap()
        .starts_with("SelLast: nothing has been created"));
    assert!(more(SELECT_PREVIOUS, &f, &[], &[], &[])
        .2
        .unwrap()
        .starts_with("SelPrev: there is no previous selection"));
    assert_eq!(
        more(SELECT_PREVIOUS, &f, &["L1"], &[], &["1"]),
        (
            vec![],
            APPLY_DOCUMENT,
            Some("No objects added to selection.".into())
        )
    );
}

#[test]
fn seldup_selects_every_copy_after_the_first_and_skips_hidden_ones() {
    let dup = |name: &str, fp: Option<&str>, flags| ObjectFacts {
        fingerprint: fp.map(str::to_owned),
        ..obj(name, OBJECT_CURVE, flags, 0)
    };
    let f = vec![
        dup("A", Some("x"), 0),
        dup("B", Some("y"), 0),
        dup("A2", Some("x"), 0),
        dup("H", Some("y"), OBJECT_HIDDEN),
        dup("A3", Some("x"), 0),
        dup("U", None, 0),
    ];
    assert_eq!(
        more(SELECT_DUPLICATES, &f, &[], &[], &[]),
        (
            vec!["A2".into(), "A3".into()],
            APPLY_DOCUMENT,
            Some("Found 2 duplicates. 2 objects added to selection.".into())
        )
    );
    assert_eq!(
        more(SELECT_DUPLICATES, &f[..2], &[], &[], &[]).2.unwrap(),
        "No duplicates found. Nothing added to the selection."
    );
    assert_eq!(
        more(SELECT_DUPLICATES, &f[..3], &[], &[], &[]).2.unwrap(),
        "Found 1 duplicate. 1 object added to selection."
    );
    // A locked copy is never selected; a locked original still marks its copy.
    let g = vec![
        dup("K", Some("z"), OBJECT_LOCKED),
        dup("Z1", Some("z"), 0),
        dup("Z2", Some("z"), OBJECT_LOCKED),
    ];
    assert_eq!(
        more(SELECT_DUPLICATES, &g, &[], &[], &[]),
        (
            vec!["Z1".into()],
            APPLY_DOCUMENT,
            Some("Found 1 duplicate. 1 object added to selection.".into())
        )
    );
}

/// SelDupAll (#1394): SelDup's groups with their first member.
#[test]
fn seldupall_selects_every_member_of_a_group_but_hidden_and_locked_ones() {
    let dup = |name: &str, fp: Option<&str>, flags| ObjectFacts {
        fingerprint: fp.map(str::to_owned),
        ..obj(name, OBJECT_CURVE, flags, 0)
    };
    let f = vec![
        dup("A", Some("x"), 0),
        dup("B", Some("y"), 0),
        dup("A2", Some("x"), 0),
        dup("H", Some("y"), OBJECT_HIDDEN),
        dup("A3", Some("x"), 0),
        dup("K", Some("x"), OBJECT_LOCKED),
        dup("U", None, 0),
        dup("U2", None, 0),
        dup("Z", Some("z"), 0),
        dup("L", Some("z"), OBJECT_LOCKED),
    ];
    // Z's only copy is locked: Z is one of two identical objects all the same.
    assert_eq!(
        more(SELECT_ALL_DUPLICATES, &f, &[], &[], &[]),
        (
            vec!["A".into(), "A2".into(), "A3".into(), "Z".into()],
            APPLY_DOCUMENT,
            Some("Found 4 duplicates. 4 objects added to selection.".into())
        )
    );
    assert_eq!(
        more(SELECT_ALL_DUPLICATES, &f[..2], &[], &[], &[]),
        (
            Vec::new(),
            APPLY_DOCUMENT,
            Some("No duplicates found. Nothing added to the selection.".into())
        )
    );
}

#[test]
fn select_answers_all_none_names_and_enter() {
    let f = vec![
        obj("L1", OBJECT_CURVE, 0, 0),
        obj("L2", OBJECT_CURVE, 0, 0),
        obj("K", OBJECT_CURVE, OBJECT_LOCKED, 0),
    ];
    assert_eq!(
        more(SELECT_WORD, &f, &["L1"], &[], &["All"]),
        (
            vec!["L1".into(), "L2".into()],
            APPLY_DOCUMENT,
            Some("1 curve added to selection.".into())
        )
    );
    assert_eq!(
        more(SELECT_WORD, &f, &["L1"], &[], &["none"]),
        (vec![], APPLY_DOCUMENT, None)
    );
    assert_eq!(
        more(SELECT_WORD, &f, &[], &[], &["l2"]),
        (
            vec!["l2".into()],
            APPLY_DOCUMENT,
            Some("1 curve added to selection.".into())
        ),
        "the name as typed"
    );
    assert_eq!(
        more(SELECT_WORD, &f, &[], &[], &["zz"]).2.unwrap(),
        "No object named 'zz'"
    );
    assert_eq!(
        more(SELECT_WORD, &f, &[], &[], &[" "]),
        (vec![], APPLY_NONE, None),
        "Enter ends the prompt"
    );
}

// ---- SelID (#358): expectations written by hand from the issue's acceptance list.
const ID_A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const ID_B: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
const ID_C: &str = "b3c8e5a1-1111-4222-8333-444455556666";

fn with_id(name: &str, flags: u32, id: &str) -> ObjectFacts {
    ObjectFacts {
        fingerprint: Some(id.to_string()),
        ..obj(name, OBJECT_CURVE, flags, 0)
    }
}

fn id_fixture() -> Vec<ObjectFacts> {
    vec![
        with_id("First", 0, ID_A),
        with_id("Second", 0, ID_B),
        with_id("Third", 0, ID_C),
        with_id(
            "Hidden",
            OBJECT_HIDDEN,
            "11111111-2222-3333-4444-555555555555",
        ),
        with_id(
            "Locked",
            OBJECT_LOCKED,
            "99999999-8888-7777-6666-555555555555",
        ),
    ]
}

fn sel_id(typed: &str, before: &[&str]) -> Result<Vec<String>, String> {
    let f = id_fixture();
    picked(
        &f,
        before,
        select_property(SELECT_ID, &f, before, &[], &[typed]).unwrap(),
    )
}

#[test]
fn selid_selects_exactly_the_object_with_that_id_in_any_case_with_or_without_braces() {
    let upper_braced = format!("{{{}}}", ID_B.to_uppercase());
    assert_eq!(sel_id(&upper_braced, &[]), Ok(vec!["Second".into()]));
    assert_eq!(sel_id(&ID_B.to_uppercase(), &[]), Ok(vec!["Second".into()]));
    assert_eq!(
        sel_id(&format!("  {{{ID_B}}} "), &[]),
        Ok(vec!["Second".into()])
    );
    // Combines with the current selection exactly as SelName: it stays first, no repeat.
    assert_eq!(
        sel_id(ID_B, &["Third"]),
        Ok(vec!["Third".into(), "Second".into()])
    );
    assert_eq!(sel_id(ID_B, &["SECOND"]), Ok(vec!["SECOND".into()]));
}

#[test]
fn selid_refuses_unknown_malformed_empty_hidden_and_locked_by_name() {
    assert_eq!(
        sel_id("0f8fad5b-d9cb-469f-a165-70867728ffff", &["Third"]),
        Err("SelID: no object with ID '0f8fad5b-d9cb-469f-a165-70867728ffff'".into())
    );
    for bad in [
        "nope",
        "0f8fad5b",
        "{0f8fad5b-d9cb-469f-a165-70867728950e",
        "0f8fad5bd9cb469fa16570867728950e",
        "0f8fad5b-d9cb-469f-a165-70867728950g",
    ] {
        let line = sel_id(bad, &[]).unwrap_err();
        assert!(
            line.starts_with("SelID: ") && line.contains("is not an object ID"),
            "{bad}: {line}"
        );
    }
    assert_eq!(sel_id("  ", &[]), Err("SelID: no object ID given".into()));
    for hidden in [
        "11111111-2222-3333-4444-555555555555",
        "99999999-8888-7777-6666-555555555555",
    ] {
        assert_eq!(
            sel_id(hidden, &[]),
            Err(format!(
                "SelID: the object with ID '{hidden}' is hidden or locked and cannot be selected"
            ))
        );
    }
}

// ---- #1002-#1019 type filters. A shared document whose every row is a near-miss for
// some filter: each filter's expected list is only right if its predicate is.
fn shapes() -> Vec<ObjectFacts> {
    vec![
        obj("sphere", OBJECT_BREP, OBJECT_CLOSED, 1),
        obj("patch", OBJECT_BREP, OBJECT_PLANAR | OBJECT_TRIMMED, 1),
        obj("rect", OBJECT_BREP, OBJECT_PLANAR, 1),
        obj("box", OBJECT_BREP, OBJECT_CLOSED | OBJECT_PLANAR, 6),
        obj("tube", OBJECT_BREP, 0, 3),
        obj(
            "badsrf",
            OBJECT_BREP,
            OBJECT_CLOSED_UNKNOWN | OBJECT_SHAPE_UNKNOWN,
            1,
        ),
        obj("badpoly", OBJECT_BREP, OBJECT_CLOSED_UNKNOWN, 4),
        obj("hidsrf", OBJECT_BREP, OBJECT_HIDDEN | OBJECT_CLOSED, 1),
        obj("lockbox", OBJECT_BREP, OBJECT_LOCKED | OBJECT_CLOSED, 6),
        // capped cylinder extrusion: brep form 3 faces, solid
        obj("ext", OBJECT_EXTRUSION, OBJECT_CLOSED, 3),
        // uncapped cylinder extrusion: one untrimmed face, closed in one direction only
        obj("openext", OBJECT_EXTRUSION, 0, 1),
        obj("hidext", OBJECT_EXTRUSION, OBJECT_HIDDEN, 0),
        obj("mesh", OBJECT_MESH, 0, 0),
        obj("lockmesh", OBJECT_MESH, OBJECT_LOCKED, 0),
        obj(
            "line",
            OBJECT_CURVE,
            OBJECT_LINEAR | OBJECT_POLYLINE | OBJECT_PLANAR,
            0,
        ),
        obj("pline", OBJECT_CURVE, OBJECT_POLYLINE | OBJECT_PLANAR, 0),
        obj("circle", OBJECT_CURVE, OBJECT_CLOSED | OBJECT_PLANAR, 0),
        obj("helix", OBJECT_CURVE, 0, 0),
        obj(
            "oddcrv",
            OBJECT_CURVE,
            OBJECT_SHAPE_UNKNOWN | OBJECT_PLANAR,
            0,
        ),
        obj(
            "lockline",
            OBJECT_CURVE,
            OBJECT_LOCKED | OBJECT_LINEAR | OBJECT_POLYLINE | OBJECT_PLANAR,
            0,
        ),
        obj("pt", OBJECT_POINT, OBJECT_PLANAR, 0),
        // a stray shape fact on a non-curve, non-brep row must not make it a line
        obj(
            "other",
            OBJECT_OTHER,
            OBJECT_LINEAR | OBJECT_POLYLINE | OBJECT_PLANAR | OBJECT_TRIMMED,
            0,
        ),
    ]
}

/// Rows, apply mode, the report with nothing selected, and the report when every
/// row was already selected (interaction: the line counts only what was ADDED).
fn run_filter(command: u32) -> (Vec<String>, u32, String, String) {
    let f = shapes();
    let (rows, apply) = select(command, &f, &[]).unwrap();
    let fresh = report(command, &f, &[], &rows, &[]).unwrap();
    let all: Vec<&str> = f.iter().map(|o| o.name.as_str()).collect();
    let again = report(command, &f, &all, &rows, &[]).unwrap();
    let got = rows.iter().map(|&i| f[i].name.clone()).collect();
    (got, apply, fresh, again)
}

/// The same filter through the C ABI the host calls: compute, then report.
fn abi_filter(command: u32) -> (Vec<String>, u32, String) {
    let f = shapes();
    let rows: Vec<SelectionObject> = f
        .iter()
        .map(|o| SelectionObject {
            name: o.name.as_ptr(),
            name_len: o.name.len(),
            kind: o.kind,
            flags: o.flags,
            faces: o.faces,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
        })
        .collect();
    let (mut out, mut text) = ([0u32; 32], [0u8; 128]);
    let mut r = request(command, &rows, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!(r.has_report, 0, "a type filter never refuses");
    let wanted: Vec<u32> = out[..r.rows_len].to_vec();
    let apply = r.apply;
    r.wanted = wanted.as_ptr();
    r.wanted_count = wanted.len();
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    let line = String::from_utf8(text[..r.report_len].to_vec()).unwrap();
    let got = wanted.iter().map(|&i| f[i as usize].name.clone()).collect();
    (got, apply, line)
}

#[test]
fn brep_closed_and_shape_facts_do_not_leak_into_the_curve_filters() {
    // a solid's IsSolid rides OBJECT_CLOSED, but SelClosedCrv is curves only
    assert_eq!(names(&shapes(), SELECT_CLOSED_CURVES, &[]), ["circle"]);
    assert_eq!(
        names(&shapes(), SELECT_OPEN_CURVES, &[]),
        ["line", "pline", "helix", "oddcrv"]
    );
    // sphere, patch, rect, badsrf (no IsSolid needed) and the uncapped extrusion
    assert_eq!(names(&shapes(), SELECT_SURFACES, &[]).len(), 5);
    // the new flag bits pass the C ABI's validation (one past them does not: above)
    assert_eq!(
        abi_filter(SELECT_CLOSED_CURVES),
        (
            vec!["circle".to_owned()],
            APPLY_ADD,
            "1 curve added to selection.".to_owned()
        )
    );
}

#[test]
fn selclosedsrf_takes_visible_unlocked_single_face_solids_only() {
    // not the closed polysurface (box), the closed curve, the closed extrusion, an
    // unreadable IsSolid (badsrf) or the hidden sphere
    let (got, apply, fresh, again) = run_filter(SELECT_CLOSED_SURFACES);
    assert_eq!(got, ["sphere"]);
    assert_eq!(apply, APPLY_ADD, "added like SelSrf, no viewport needed");
    assert_eq!(fresh, "1 surface added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_CLOSED_SURFACES).2, fresh);
}

#[test]
fn selopensrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_OPEN_SURFACES);
    // MEASURED: an uncapped extrusion (closed in one direction only) is an open surface
    assert_eq!(got, ["patch", "rect", "openext"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "2 surfaces, 1 extrusion added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_OPEN_SURFACES).2, fresh);
}

#[test]
fn selclosedpolysrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_CLOSED_POLYSURFACES);
    // MEASURED: a capped extrusion is a closed polysurface
    assert_eq!(got, ["box", "ext"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 polysurface, 1 extrusion added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_CLOSED_POLYSURFACES).2, fresh);
}

#[test]
fn selopenpolysrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_OPEN_POLYSURFACES);
    assert_eq!(got, ["tube"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 polysurface added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_OPEN_POLYSURFACES).2, fresh);
}

#[test]
fn selextrusion_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_EXTRUSIONS);
    assert_eq!(got, ["ext", "openext"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "2 extrusions added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_EXTRUSIONS).2, fresh);
}

#[test]
fn selmesh_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_MESHES);
    assert_eq!(got, ["mesh"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 mesh added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_MESHES).2, fresh);
}

/// #1684, #1685: a mesh is closed, has a naked edge, or is neither; no other kind is taken.
#[test]
fn open_and_closed_mesh_filters_take_only_their_visible_unlocked_meshes() {
    let f = [
        obj("shut", OBJECT_MESH, OBJECT_CLOSED, 0),
        obj("open", OBJECT_MESH, 0, 0),
        obj("fan", OBJECT_MESH, OBJECT_CLOSED_UNKNOWN, 0),
        obj("shut_locked", OBJECT_MESH, OBJECT_CLOSED | OBJECT_LOCKED, 0),
        obj("open_locked", OBJECT_MESH, OBJECT_LOCKED, 0),
        obj("shut_hidden", OBJECT_MESH, OBJECT_CLOSED | OBJECT_HIDDEN, 0),
        obj("open_hidden", OBJECT_MESH, OBJECT_HIDDEN, 0),
        obj("solid", OBJECT_BREP, OBJECT_CLOSED, 6),
        obj("sheet", OBJECT_BREP, 0, 1),
        obj("line", OBJECT_CURVE, 0, 0),
        obj("circle", OBJECT_CURVE, OBJECT_CLOSED, 0),
    ];
    for (command, want) in [(SELECT_OPEN_MESHES, 1), (SELECT_CLOSED_MESHES, 0)] {
        let (rows, apply) = select(command, &f, &["line"]).unwrap();
        assert_eq!(
            rows,
            [want, f.len()],
            "command {command}: line stays selected"
        );
        assert_eq!(apply, APPLY_ADD);
        assert_eq!(
            report(command, &f, &["line"], &rows, &[]).unwrap(),
            "1 mesh added to selection."
        );
    }
    let (got, apply, line) = abi_filter(SELECT_OPEN_MESHES);
    assert_eq!((got, apply), (vec!["mesh".to_owned()], APPLY_ADD));
    assert_eq!(line, "1 mesh added to selection.");
    assert!(abi_filter(SELECT_CLOSED_MESHES).0.is_empty());
}

/// #1733, #1734, #1735: the rows the host flagged, visible and unlocked, are added.
#[test]
fn dimension_dot_and_hatch_filters_take_only_flagged_visible_unlocked_objects() {
    let f = [
        obj("a", OBJECT_OTHER, OBJECT_MATCHED, 0),
        obj("text", OBJECT_OTHER, 0, 0),
        obj("line", OBJECT_CURVE, 0, 0),
        obj("locked", OBJECT_OTHER, OBJECT_MATCHED | OBJECT_LOCKED, 0),
        obj("hidden", OBJECT_OTHER, OBJECT_MATCHED | OBJECT_HIDDEN, 0),
        obj("b", OBJECT_OTHER, OBJECT_MATCHED, 0),
    ];
    for command in [SELECT_DIMENSIONS, SELECT_TEXT_DOTS, SELECT_HATCHES] {
        assert!(is_type_filter(command) && is_host_matched(command));
        let (rows, apply) = select(command, &f, &["line"]).unwrap();
        assert_eq!(rows, [0, 5, f.len()], "command {command}");
        assert_eq!(apply, APPLY_ADD, "line stays selected");
        assert_eq!(
            report(command, &f, &["line"], &rows, &[]).unwrap(),
            "2 objects added to selection."
        );
    }
    assert!(!is_host_matched(SELECT_OPEN_MESHES));
}

#[test]
fn selline_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_LINES);
    assert_eq!(got, ["line"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 curve added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_LINES).2, fresh);
}

#[test]
fn selpolyline_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_POLYLINES);
    assert_eq!(got, ["pline"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 curve added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_POLYLINES).2, fresh);
}

#[test]
fn selplanarcrv_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_PLANAR_CURVES);
    assert_eq!(got, ["line", "pline", "circle"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "3 curves added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_PLANAR_CURVES).2, fresh);
}

#[test]
fn selplanarsrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_PLANAR_SURFACES);
    assert_eq!(got, ["patch", "rect"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "2 surfaces added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_PLANAR_SURFACES).2, fresh);
}

#[test]
fn seltrimmedsrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_TRIMMED_SURFACES);
    assert_eq!(got, ["patch"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 surface added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_TRIMMED_SURFACES).2, fresh);
}

#[test]
fn seluntrimmedsrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_UNTRIMMED_SURFACES);
    // OURS: an extrusion's brep form is untrimmed, so the uncapped one is included
    assert_eq!(got, ["sphere", "rect", "openext"]);
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "2 surfaces, 1 extrusion added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_UNTRIMMED_SURFACES).2, fresh);
}

/// MEASURED (reference session, 2026-12-17): a capped cylinder extrusion, a sphere and
/// an uncapped cylinder extrusion, each filter run from an empty selection.
#[test]
fn surface_filters_classify_extrusions_by_their_brep_form_as_measured() {
    let f = vec![
        obj("capped", OBJECT_EXTRUSION, OBJECT_CLOSED, 3),
        obj("sphere", OBJECT_BREP, OBJECT_CLOSED, 1),
        obj("uncapped", OBJECT_EXTRUSION, 0, 1),
    ];
    let run = |command| {
        let (rows, _) = select(command, &f, &[]).unwrap();
        let got: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
        (got, report(command, &f, &[], &rows, &[]).unwrap())
    };
    let none = "No objects added to selection.";
    for (command, want, line) in [
        (
            SELECT_CLOSED_SURFACES,
            vec!["sphere"],
            "1 surface added to selection.",
        ),
        (
            SELECT_OPEN_SURFACES,
            vec!["uncapped"],
            "1 extrusion added to selection.",
        ),
        (
            SELECT_CLOSED_POLYSURFACES,
            vec!["capped"],
            "1 extrusion added to selection.",
        ),
        (SELECT_OPEN_POLYSURFACES, vec![], none),
        (
            SELECT_SURFACES,
            vec!["sphere", "uncapped"],
            "1 surface, 1 extrusion added to selection.",
        ),
        (
            SELECT_POLYSURFACES,
            vec!["capped"],
            "1 extrusion added to selection.",
        ),
    ] {
        assert_eq!(run(command), (want, line.to_owned()), "command {command}");
    }
}

// ---- SelShortCrv (#1016) / SelSmall (#1017) ----

fn sized(name: &str, kind: u32, flags: u32, measure: Option<&str>) -> ObjectFacts {
    ObjectFacts {
        fingerprint: measure.map(str::to_owned),
        ..obj(name, kind, flags, 0)
    }
}

fn threshold(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    args: &[&str],
) -> Result<Vec<String>, String> {
    picked(
        objects,
        before,
        select_property(command, objects, before, &[], args).unwrap(),
    )
}

#[test]
fn selshortcrv_takes_curves_at_or_under_the_limit_by_arc_length() {
    let f = vec![
        sized("short", OBJECT_CURVE, 0, Some("0.9")),
        // MEASURED: a curve exactly at the typed limit IS selected.
        sized("exact", OBJECT_CURVE, 0, Some("1.0")),
        sized("long", OBJECT_CURVE, 0, Some("1.1")),
        // a half circle of radius 1: chord 2, arc pi -- the arc length decides
        sized("arc", OBJECT_CURVE, 0, Some("3.141592653589793")),
        sized("hidden", OBJECT_CURVE, OBJECT_HIDDEN, Some("0.1")),
        sized("locked", OBJECT_CURVE, OBJECT_LOCKED, Some("0.1")),
        sized("unreadable", OBJECT_CURVE, 0, None),
        sized("pt", OBJECT_POINT, 0, Some("0")),
        sized("srf", OBJECT_BREP, 0, Some("0.1")),
    ];
    assert_eq!(
        threshold(SELECT_SHORT_CURVES, &f, &[], &["1"]).unwrap(),
        ["short", "exact"]
    );
    assert_eq!(
        threshold(SELECT_SHORT_CURVES, &f, &[], &["3"]).unwrap(),
        ["short", "exact", "long"]
    );
    assert_eq!(
        threshold(SELECT_SHORT_CURVES, &f, &[], &["3.2"]).unwrap(),
        ["short", "exact", "long", "arc"]
    );
    // the current selection is kept, and an already-selected match is not repeated
    assert_eq!(
        threshold(SELECT_SHORT_CURVES, &f, &["short"], &["1"]).unwrap(),
        ["short", "exact"]
    );
    assert_eq!(
        threshold(SELECT_SHORT_CURVES, &f, &[], &["0.5"]),
        Err("No objects added to selection.".into())
    );
    assert!(threshold(SELECT_SHORT_CURVES, &f, &[], &["0"]).is_err());
    assert!(threshold(SELECT_SHORT_CURVES, &f, &[], &["x"]).is_err());
    let rows = select_property(SELECT_SHORT_CURVES, &f, &[], &[], &["1"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_SHORT_CURVES, &f, &[], &rows, &[]).unwrap(),
        "2 curves added to selection."
    );
}

#[test]
fn selsmall_sizes_by_diagonal_and_omits_points_unless_told_not_to() {
    let f = vec![
        ObjectFacts {
            faces: 1,
            ..sized("small", OBJECT_BREP, 0, Some("0.5"))
        },
        sized("big", OBJECT_BREP, 0, Some("2")),
        sized("edge", OBJECT_MESH, 0, Some("1")),
        sized("crv", OBJECT_CURVE, 0, Some("0.2")),
        sized("pt", OBJECT_POINT, 0, Some("0")),
        sized("hid", OBJECT_EXTRUSION, OBJECT_HIDDEN, Some("0.1")),
    ];
    assert_eq!(
        threshold(SELECT_SMALL, &f, &[], &["1", "Yes"]).unwrap(),
        ["small", "edge", "crv"]
    );
    assert_eq!(
        threshold(SELECT_SMALL, &f, &[], &["1", "No"]).unwrap(),
        ["small", "edge", "crv", "pt"]
    );
    assert_eq!(
        threshold(SELECT_SMALL, &f, &[], &["0.4", "Yes"]).unwrap(),
        ["crv"]
    );
    let rows = select_property(SELECT_SMALL, &f, &[], &[], &["1", "No"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_SMALL, &f, &[], &rows, &[]).unwrap(),
        "1 surface, 1 mesh, 1 curve, 1 point added to selection."
    );
}

fn step(command: u32, state: Threshold, text: &str) -> ThresholdStep {
    threshold_step(command, state, text).unwrap()
}

#[test]
fn threshold_prompts_show_the_remembered_answers_in_the_measured_text() {
    let d = Threshold::DEFAULT;
    assert_eq!(
        threshold_prompt(SELECT_SHORT_CURVES, d).unwrap(),
        "Maximum length of curve to select <0.001>:"
    );
    assert_eq!(
        threshold_prompt(SELECT_SMALL, d).unwrap(),
        "Maximum length of bounding box diagonal <0.001> ( OmitPoints=Yes ):"
    );
    let one = Threshold {
        limit: 1.0,
        omit_points: false,
    };
    assert_eq!(
        threshold_prompt(SELECT_SHORT_CURVES, one).unwrap(),
        "Maximum length of curve to select <1>:"
    );
    assert_eq!(
        threshold_prompt(
            SELECT_SMALL,
            Threshold {
                limit: 1.001,
                ..one
            }
        )
        .unwrap(),
        "Maximum length of bounding box diagonal <1.001> ( OmitPoints=No ):"
    );
    assert_eq!(threshold_prompt(SELECT_CURVES, d), None);
}

#[test]
fn threshold_session_enter_number_option_and_refusals() {
    let d = Threshold::DEFAULT;
    // Enter accepts the shown default; a typed number completes with it
    assert_eq!(step(SELECT_SHORT_CURVES, d, ""), ThresholdStep::Done(d));
    assert_eq!(
        step(SELECT_SHORT_CURVES, d, " 2.5 "),
        ThresholdStep::Done(Threshold { limit: 2.5, ..d })
    );
    // a non-positive, non-finite or unknown entry re-prompts with the answers unchanged
    for bad in ["0", "-1", "inf", "NaN", "abc"] {
        match step(SELECT_SHORT_CURVES, d, bad) {
            ThresholdStep::Prompt { state, message } => {
                assert_eq!(state, d, "{bad}");
                assert!(message.is_some(), "{bad}");
            }
            done => panic!("{bad} completed: {done:?}"),
        }
    }
    // SelShortCrv has no options: OmitPoints is unknown there
    assert!(matches!(
        step(SELECT_SHORT_CURVES, d, "o"),
        ThresholdStep::Prompt {
            message: Some(_),
            ..
        }
    ));
    // SelSmall: the option toggles by a prefix, or is set by name=value, and stays at the prompt
    let off = Threshold {
        omit_points: false,
        ..d
    };
    assert_eq!(
        step(SELECT_SMALL, d, "o"),
        ThresholdStep::Prompt {
            state: off,
            message: None
        }
    );
    assert_eq!(
        step(SELECT_SMALL, off, "OmitPoints"),
        ThresholdStep::Prompt {
            state: d,
            message: None
        }
    );
    assert_eq!(
        step(SELECT_SMALL, d, "omitpoints=No"),
        ThresholdStep::Prompt {
            state: off,
            message: None
        }
    );
    assert_eq!(
        step(SELECT_SMALL, off, "Omit = y"),
        ThresholdStep::Prompt {
            state: d,
            message: None
        }
    );
    assert!(
        matches!(step(SELECT_SMALL, d, "o=maybe"), ThresholdStep::Prompt { state, message: Some(_) } if state == d)
    );
    // the toggled option is carried into completion
    assert_eq!(
        step(SELECT_SMALL, off, "3"),
        ThresholdStep::Done(Threshold {
            limit: 3.0,
            omit_points: false
        })
    );
    assert_eq!(threshold_step(SELECT_CURVES, d, ""), None);
}

fn threshold_abi(
    command: u32,
    input: u32,
    line: &str,
    limit: f64,
    omit: u32,
) -> (i32, ThresholdRequest, String, String) {
    let (mut prompt, mut message) = ([0u8; 256], [0u8; 256]);
    let mut r = ThresholdRequest {
        version: ABI_VERSION,
        size: size_of::<ThresholdRequest>() as u32,
        command,
        input,
        text: line.as_ptr(),
        text_len: line.len(),
        limit,
        omit_points: omit,
        done: 0,
        prompt: prompt.as_mut_ptr(),
        prompt_capacity: prompt.len(),
        prompt_len: 0,
        message: message.as_mut_ptr(),
        message_capacity: message.len(),
        message_len: 0,
        has_message: 0,
        reserved: 0,
    };
    let status = unsafe { nc_selection_threshold(&mut r) };
    let p = String::from_utf8(prompt[..r.prompt_len.min(256)].to_vec()).unwrap();
    let m = String::from_utf8(message[..r.message_len.min(256)].to_vec()).unwrap();
    (status, r, p, m)
}

#[test]
fn threshold_c_abi_renders_defaults_and_advances() {
    assert_eq!(size_of::<ThresholdRequest>(), 104);
    // limit 0 = never answered: the measured defaults
    let (s, r, p, _) = threshold_abi(SELECT_SMALL, THRESHOLD_PROMPT_ONLY, "", 0.0, 0);
    assert_eq!((s, r.done, r.limit, r.omit_points), (OK, 0, 0.001, 1));
    assert_eq!(
        p,
        "Maximum length of bounding box diagonal <0.001> ( OmitPoints=Yes ):"
    );
    let (s, r, p, _) = threshold_abi(SELECT_SMALL, THRESHOLD_LINE, "o", 0.5, 1);
    assert_eq!((s, r.done, r.limit, r.omit_points), (OK, 0, 0.5, 0));
    assert_eq!(
        p,
        "Maximum length of bounding box diagonal <0.5> ( OmitPoints=No ):"
    );
    let (s, r, _, _) = threshold_abi(SELECT_SHORT_CURVES, THRESHOLD_LINE, "", 1.0, 0);
    assert_eq!((s, r.done, r.limit), (OK, 1, 1.0));
    let (s, r, _, m) = threshold_abi(SELECT_SHORT_CURVES, THRESHOLD_LINE, "-2", 1.0, 0);
    assert_eq!((s, r.done, r.limit, r.has_message), (OK, 0, 1.0, 1));
    assert!(!m.is_empty());
    assert_eq!(
        threshold_abi(SELECT_CURVES, THRESHOLD_PROMPT_ONLY, "", 1.0, 0).0,
        MALFORMED
    );
    assert_eq!(threshold_abi(SELECT_SMALL, 7, "", 1.0, 0).0, MALFORMED);
    assert_eq!(
        threshold_abi(SELECT_SMALL, THRESHOLD_LINE, "", f64::NAN, 0).0,
        MALFORMED
    );
    assert_eq!(
        threshold_abi(SELECT_SMALL, THRESHOLD_LINE, "", 1.0, 2).0,
        MALFORMED
    );
}

#[test]
fn selbadobjects_selects_visible_unlocked_invalid_brep_curve_and_mesh() {
    let f = vec![
        obj("GoodBox", OBJECT_BREP, 0, 6),
        obj("GoodCrv", OBJECT_CURVE, OBJECT_CLOSED, 0),
        obj("GoodMesh", OBJECT_MESH, 0, 0),
        obj("BadBrep", OBJECT_BREP, OBJECT_INVALID, 6),
        obj("BadSrf", OBJECT_BREP, OBJECT_INVALID, 1),
        obj("BadCrv", OBJECT_CURVE, OBJECT_INVALID | OBJECT_CLOSED, 0),
        obj("BadMesh", OBJECT_MESH, OBJECT_INVALID, 0),
        obj("HidBad", OBJECT_BREP, OBJECT_INVALID | OBJECT_HIDDEN, 6),
        obj("LockBad", OBJECT_CURVE, OBJECT_INVALID | OBJECT_LOCKED, 0),
    ];
    let (rows, apply) = select(SELECT_BAD_OBJECTS, &f, &[]).unwrap();
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(rows, vec![3, 4, 5, 6]);
    assert_eq!(
        names(&f, SELECT_BAD_OBJECTS, &[]),
        ["BadBrep", "BadSrf", "BadCrv", "BadMesh"]
    );
    assert_eq!(
        report(SELECT_BAD_OBJECTS, &f, &[], &rows, &[]).unwrap(),
        "4 objects added to selection."
    );
    assert_eq!(
        report(
            SELECT_BAD_OBJECTS,
            &f,
            &["BadBrep", "BadSrf", "BadCrv", "BadMesh"],
            &rows,
            &[]
        )
        .unwrap(),
        "No objects added to selection."
    );
    // Single-kind nouns on SelBadObjects
    assert_eq!(
        report(SELECT_BAD_OBJECTS, &f, &[], &[3], &[]).unwrap(),
        "1 polysurface added to selection."
    );
    assert_eq!(
        report(SELECT_BAD_OBJECTS, &f, &[], &[5], &[]).unwrap(),
        "1 curve added to selection."
    );
    assert_eq!(
        report(SELECT_BAD_OBJECTS, &f, &[], &[6], &[]).unwrap(),
        "1 mesh added to selection."
    );
    // Only valid objects -> selects none
    let valid_only = &f[..3];
    let (none_rows, _) = select(SELECT_BAD_OBJECTS, valid_only, &[]).unwrap();
    assert!(none_rows.is_empty());
    assert_eq!(
        report(SELECT_BAD_OBJECTS, valid_only, &[], &none_rows, &[]).unwrap(),
        "No objects added to selection."
    );
}

#[test]
fn selbadobjects_c_abi_round_trip() {
    let labels = ["GoodBox", "BadBrep", "HidBad"];
    let kinds = [OBJECT_BREP, OBJECT_BREP, OBJECT_BREP];
    let flags = [0, OBJECT_INVALID, OBJECT_INVALID | OBJECT_HIDDEN];
    let rows_in: Vec<SelectionObject> = (0..3)
        .map(|i| SelectionObject {
            name: labels[i].as_ptr(),
            name_len: labels[i].len(),
            kind: kinds[i],
            flags: flags[i],
            faces: 6,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
        })
        .collect();
    let mut out = [0u32; 4];
    let mut text = [0u8; 64];
    let mut r = request(SELECT_BAD_OBJECTS, &rows_in, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!(r.apply, APPLY_DOCUMENT);
    assert_eq!(r.rows_len, 1);
    assert_eq!(out[0], 1);
    assert_eq!(r.has_report, 0);

    let wanted = [out[0]];
    r.wanted = wanted.as_ptr();
    r.wanted_count = wanted.len();
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    assert_eq!(r.has_report, 1);
    assert_eq!(&text[..r.report_len], b"1 polysurface added to selection.");
}

#[test]
fn selnonmanifold_selects_non_manifold_polysurfaces_and_meshes_only() {
    let mut grouped = obj("grouped_nm", OBJECT_BREP, OBJECT_NON_MANIFOLD, 3);
    grouped.groups = vec![0];
    let f = vec![
        obj("tjunction", OBJECT_BREP, OBJECT_NON_MANIFOLD, 3),
        obj("nm_mesh", OBJECT_MESH, OBJECT_NON_MANIFOLD, 0),
        grouped,
        obj("box", OBJECT_BREP, 0, 6),
        obj("open_poly", OBJECT_BREP, 0, 3),
        obj("srf", OBJECT_BREP, 0, 1),
        obj("man_mesh", OBJECT_MESH, 0, 0),
        obj("crv", OBJECT_CURVE, OBJECT_NON_MANIFOLD, 0),
        obj("pt", OBJECT_POINT, OBJECT_NON_MANIFOLD, 0),
        obj("ext", OBJECT_EXTRUSION, OBJECT_NON_MANIFOLD, 0),
        obj("inst_ref", OBJECT_OTHER, OBJECT_NON_MANIFOLD, 0),
        obj(
            "hidden_nm",
            OBJECT_BREP,
            OBJECT_HIDDEN | OBJECT_NON_MANIFOLD,
            3,
        ),
        obj(
            "locked_nm",
            OBJECT_MESH,
            OBJECT_LOCKED | OBJECT_NON_MANIFOLD,
            0,
        ),
        obj(
            "inst_def",
            OBJECT_BREP,
            OBJECT_ABNORMAL | OBJECT_NON_MANIFOLD,
            3,
        ),
    ];
    let (rows, apply) = select(SELECT_NON_MANIFOLD, &f, &[]).unwrap();
    assert_eq!(apply, APPLY_DOCUMENT);
    let selected_names: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
    assert_eq!(selected_names, ["tjunction", "nm_mesh", "grouped_nm"]);
    assert_eq!(
        report(SELECT_NON_MANIFOLD, &f, &[], &rows, &[]).unwrap(),
        "3 objects added to selection."
    );
    let poly_only = vec![
        obj("tj1", OBJECT_BREP, OBJECT_NON_MANIFOLD, 3),
        obj("tj2", OBJECT_BREP, OBJECT_NON_MANIFOLD, 4),
        obj("box", OBJECT_BREP, 0, 6),
    ];
    let (pr, _) = select(SELECT_NON_MANIFOLD, &poly_only, &[]).unwrap();
    assert_eq!(
        report(SELECT_NON_MANIFOLD, &poly_only, &[], &pr, &[]).unwrap(),
        "2 polysurfaces added to selection."
    );
    let mesh_only = vec![obj("m", OBJECT_MESH, OBJECT_NON_MANIFOLD, 0)];
    let (mr, _) = select(SELECT_NON_MANIFOLD, &mesh_only, &[]).unwrap();
    assert_eq!(
        report(SELECT_NON_MANIFOLD, &mesh_only, &[], &mr, &[]).unwrap(),
        "1 mesh added to selection."
    );
    assert_eq!(
        report(SELECT_NON_MANIFOLD, &poly_only[2..], &[], &[], &[]).unwrap(),
        "No objects added to selection."
    );
}

#[test]
fn selnonmanifold_reports_unreadable_objects_by_name_and_never_treats_them_as_manifold() {
    let f = vec![
        obj("nm_mesh", OBJECT_MESH, OBJECT_NON_MANIFOLD, 0),
        obj("tri_solid", OBJECT_BREP, OBJECT_SHAPE_UNKNOWN, 12),
        obj(
            "tri_flagged_both",
            OBJECT_BREP,
            OBJECT_SHAPE_UNKNOWN | OBJECT_NON_MANIFOLD,
            12,
        ),
        obj(
            "hidden_unreadable",
            OBJECT_BREP,
            OBJECT_HIDDEN | OBJECT_SHAPE_UNKNOWN,
            12,
        ),
    ];
    let (rows, apply) = select(SELECT_NON_MANIFOLD, &f, &[]).unwrap();
    assert_eq!(apply, APPLY_DOCUMENT);
    let selected_names: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
    assert_eq!(selected_names, ["nm_mesh"]);
    assert_eq!(
        report(SELECT_NON_MANIFOLD, &f, &[], &rows, &[]).unwrap(),
        "1 mesh added to selection. SelNonManifold: 2 unreadable objects could not be checked (tri_solid, tri_flagged_both)."
    );

    let only_unreadable = vec![obj("TriProxy", OBJECT_BREP, OBJECT_SHAPE_UNKNOWN, 12)];
    let (none_rows, _) = select(SELECT_NON_MANIFOLD, &only_unreadable, &[]).unwrap();
    assert!(none_rows.is_empty());
    assert_eq!(
        report(SELECT_NON_MANIFOLD, &only_unreadable, &[], &none_rows, &[]).unwrap(),
        "No objects added to selection. SelNonManifold: 1 unreadable object could not be checked (TriProxy)."
    );

    // Verify the same unreadable report comes through the C ABI.
    let abi_rows = [SelectionObject {
        name: b"TriProxy".as_ptr(),
        name_len: 8,
        kind: OBJECT_BREP,
        flags: OBJECT_SHAPE_UNKNOWN,
        faces: 12,
        layer: 0,
        groups: ptr::null(),
        group_count: 0,
        user_text: ptr::null(),
        user_text_count: 0,
        fingerprint: ptr::null(),
        fingerprint_len: 0,
    }];
    let (mut out, mut text) = ([0u32; 4], [0u8; 256]);
    let mut r = request(SELECT_NON_MANIFOLD, &abi_rows, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!((r.rows_len, r.apply), (0, APPLY_DOCUMENT));
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    assert_eq!(
        std::str::from_utf8(&text[..r.report_len]).unwrap(),
        "No objects added to selection. SelNonManifold: 1 unreadable object could not be checked (TriProxy)."
    );
}

#[test]
fn c_abi_maybe_uninit_capacity_and_ok_leave_buffers_untouched_on_capacity() {
    let names = ["A", "B", "C"];
    let fp = b"fp1";
    let rows_in: Vec<SelectionObject> = names
        .iter()
        .map(|n| SelectionObject {
            name: n.as_ptr(),
            name_len: n.len(),
            kind: OBJECT_CURVE,
            flags: 0,
            faces: 0,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: fp.as_ptr(),
            fingerprint_len: fp.len(),
        })
        .collect();

    // 1) report fits, rows too small -> CAPACITY, both buffers untouched
    let mut rows_small = [MaybeUninit::new(0x1122_3344u32); 1];
    let mut report_sentinel = [MaybeUninit::new(0xA5u8); 128];
    let mut r = SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command: SELECT_DUPLICATES,
        apply: 99,
        objects: rows_in.as_ptr(),
        object_count: rows_in.len(),
        before: ptr::null(),
        before_count: 0,
        wanted: ptr::null(),
        wanted_count: 0,
        found: ptr::null(),
        found_count: 0,
        rows: rows_small.as_mut_ptr().cast::<u32>(),
        rows_capacity: rows_small.len(),
        rows_len: 0,
        report: report_sentinel.as_mut_ptr().cast::<u8>(),
        report_capacity: report_sentinel.len(),
        report_len: 0,
        has_report: 0,
        reserved: 0,
        groups: ptr::null(),
        group_count: 0,
        arguments: ptr::null(),
        argument_count: 0,
    };
    let expected_report = b"Found 2 duplicates. 2 objects added to selection.";
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, CAPACITY);
    assert_eq!(r.rows_len, 2);
    assert_eq!(r.report_len, expected_report.len());
    assert_eq!(r.has_report, 0);
    assert_eq!(r.apply, 99);
    assert_eq!(unsafe { rows_small[0].assume_init() }, 0x1122_3344);
    assert!(report_sentinel
        .iter()
        .all(|b| unsafe { b.assume_init() } == 0xA5));

    // 2) rows fits, report too small -> CAPACITY, both buffers untouched, exact sizes reported
    let mut rows_sentinel = [MaybeUninit::new(0xDEAD_BEEFu32); 4];
    let mut report_small = [MaybeUninit::new(0x5Au8); 4];
    r.rows = rows_sentinel.as_mut_ptr().cast::<u32>();
    r.rows_capacity = rows_sentinel.len();
    r.rows_len = 0;
    r.report = report_small.as_mut_ptr().cast::<u8>();
    r.report_capacity = report_small.len();
    r.report_len = 0;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, CAPACITY);
    assert_eq!(r.rows_len, 2);
    assert_eq!(r.report_len, expected_report.len());
    assert_eq!(r.has_report, 0);
    assert!(rows_sentinel
        .iter()
        .all(|w| unsafe { w.assume_init() } == 0xDEAD_BEEF));
    assert!(report_small
        .iter()
        .all(|b| unsafe { b.assume_init() } == 0x5A));

    // 3) Both uninitialized MaybeUninit buffers sized from reported lengths -> OK
    let mut rows_ok = vec![MaybeUninit::<u32>::uninit(); r.rows_len];
    let mut report_ok = vec![MaybeUninit::<u8>::uninit(); r.report_len];
    r.rows = rows_ok.as_mut_ptr().cast::<u32>();
    r.rows_capacity = rows_ok.len();
    r.report = report_ok.as_mut_ptr().cast::<u8>();
    r.report_capacity = report_ok.len();
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!(r.apply, APPLY_DOCUMENT);
    assert_eq!(r.rows_len, 2);
    assert_eq!(r.has_report, 1);
    let selected_rows: Vec<u32> = rows_ok[..r.rows_len]
        .iter()
        .map(|w| unsafe { w.assume_init() })
        .collect();
    assert_eq!(selected_rows, [1, 2]);
    let report_bytes: Vec<u8> = report_ok[..r.report_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(report_bytes.as_slice(), expected_report);
}

#[test]
fn c_abi_rejects_null_unaligned_wrap_overflow_and_overlapping_spans() {
    let label = "L1";
    let base_obj = SelectionObject {
        name: label.as_ptr(),
        name_len: label.len(),
        kind: OBJECT_CURVE,
        flags: 0,
        faces: 0,
        layer: 0,
        groups: ptr::null(),
        group_count: 0,
        user_text: ptr::null(),
        user_text_count: 0,
        fingerprint: ptr::null(),
        fingerprint_len: 0,
    };
    let objs = [base_obj];
    let mut out = [0u32; 4];
    let mut text = [0u8; 64];

    // Reliably unaligned request pointer (start from SelectionRequest-aligned storage, +1 byte)
    if align_of::<SelectionRequest>() > 1 {
        let mut aligned_req = [MaybeUninit::<SelectionRequest>::uninit(); 2];
        let unaligned_ptr =
            unsafe { aligned_req.as_mut_ptr().cast::<u8>().add(1) }.cast::<SelectionRequest>();
        assert_eq!(unsafe { nc_selection_compute(unaligned_ptr) }, MALFORMED);
        assert_eq!(unsafe { nc_selection_report(unaligned_ptr) }, MALFORMED);
    }

    // Aligned address-space wrap request pointer (isolates checked_add from alignment check)
    let aligned_wrap_req =
        (usize::MAX & !(align_of::<SelectionRequest>() - 1)) as *mut SelectionRequest;
    assert_eq!(unsafe { nc_selection_compute(aligned_wrap_req) }, MALFORMED);

    // Null rows with nonzero capacity, reliably unaligned rows, aligned wrap rows, overflow rows_capacity
    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows = ptr::null_mut();
    r.rows_capacity = 1;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let mut aligned_u32 = [0u32; 4];
    let unaligned_u32 = unsafe { aligned_u32.as_mut_ptr().cast::<u8>().add(1) }.cast::<u32>();
    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows = unaligned_u32;
    r.rows_capacity = 1;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows = (usize::MAX & !(align_of::<u32>() - 1)) as *mut u32;
    r.rows_capacity = 4;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows_capacity = (isize::MAX as usize / size_of::<u32>()) + 1;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // Null/wrap/overflow report capacity
    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.report = ptr::null_mut();
    r.report_capacity = 1;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.report = (usize::MAX - 2) as *mut u8;
    r.report_capacity = 8;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // Null fingerprint with nonzero length, and excessive input slice length
    let mut bad_fp = objs;
    bad_fp[0].fingerprint_len = 4;
    let mut r = request(SELECT_ALL, &bad_fp, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.object_count = (1 << 20) + 1;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // Overlapping rows and report
    let mut shared = [0u32; 8];
    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows = shared.as_mut_ptr();
    r.rows_capacity = 4;
    r.report = shared.as_mut_ptr().cast::<u8>();
    r.report_capacity = 16;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // Overlapping rows and input objects buffer
    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows = objs.as_ptr() as *mut u32;
    r.rows_capacity = 2;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // Overlapping report and input name bytes
    let mut buf = *b"L1\0\0";
    let overlap_obj = [SelectionObject {
        name: buf.as_ptr(),
        name_len: 2,
        ..base_obj
    }];
    let mut r = request(SELECT_ALL, &overlap_obj, &mut out, &mut text);
    r.report = buf.as_mut_ptr();
    r.report_capacity = buf.len();
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // Overlapping request and rows
    let mut r = request(SELECT_ALL, &objs, &mut out, &mut text);
    r.rows = (&mut r as *mut SelectionRequest).cast::<u32>();
    r.rows_capacity = 1;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);
}

// ---- SelColor (#1004): raw color facts resolved natively in selection.rs.

#[allow(clippy::too_many_arguments)]
fn colored_facts(
    name: &str,
    kind: u32,
    flags: u32,
    groups: &[u32],
    color_source: u32,
    object_color: Option<[u8; 4]>,
    layer_color: Option<[u8; 4]>,
    object_material_color: Option<[u8; 4]>,
    parent: Option<usize>,
) -> ObjectFacts {
    ObjectFacts {
        groups: groups.to_vec(),
        color_source,
        object_color,
        layer_color,
        material_source: SOURCE_OBJECT,
        object_material_color,
        parent,
        ..obj(name, kind, flags, 0)
    }
}

#[test]
fn selcolor_resolves_every_color_source_and_never_falls_back_on_missing_facts() {
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let green = [0, 255, 0, 255];
    let gold = [255, 200, 0, 255];
    let objects = vec![
        // 0: ColorFromLayer uses layer_color (even when object_color differs)
        colored_facts(
            "ByLayer",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_LAYER,
            Some(blue),
            Some(red),
            Some(green),
            None,
        ),
        // 1: ColorFromObject uses object_color (even when layer_color differs)
        colored_facts(
            "ByObject",
            OBJECT_POINT,
            0,
            &[],
            SOURCE_OBJECT,
            Some(red),
            Some(blue),
            Some(green),
            None,
        ),
        // 2: ColorFromMaterial uses the material (even when object & layer differ)
        colored_facts(
            "ByMaterial",
            OBJECT_BREP,
            0,
            &[],
            COLOR_SOURCE_MATERIAL,
            Some(blue),
            Some(green),
            Some(gold),
            None,
        ),
        // 3: ColorFromParent outside a block instance resolves to layer_color
        colored_facts(
            "ByParentTopLevel",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_PARENT,
            Some(blue),
            Some(red),
            None,
            None,
        ),
        // 4: Block instance on Red layer (not directly selectable, acts as parent)
        colored_facts(
            "BlockInst",
            OBJECT_OTHER,
            OBJECT_ABNORMAL,
            &[],
            SOURCE_LAYER,
            Some(blue),
            Some(red),
            None,
            None,
        ),
        // 5: Object inside BlockInst with ColorFromParent and BLUE layer_color:
        // must resolve to BlockInst's color (RED), NOT its own layer_color (BLUE)!
        colored_facts(
            "MemberByParent",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE | OBJECT_ABNORMAL,
            &[],
            SOURCE_PARENT,
            Some(green),
            Some(blue),
            None,
            Some(4),
        ),
        // 6: Nested block instance inheriting from BlockInst (4)
        colored_facts(
            "NestedInst",
            OBJECT_OTHER,
            OBJECT_IN_INSTANCE | OBJECT_ABNORMAL,
            &[],
            SOURCE_PARENT,
            Some(blue),
            Some(green),
            None,
            Some(4),
        ),
        // 7: Object inside NestedInst inheriting transitively from BlockInst -> Red
        colored_facts(
            "NestedMember",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE | OBJECT_ABNORMAL,
            &[],
            SOURCE_PARENT,
            Some(blue),
            Some(green),
            None,
            Some(6),
        ),
        // 8..12: Missing/unreadable facts must return None, never substitute object_color!
        colored_facts(
            "MissingLayer",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_LAYER,
            Some(red),
            None,
            None,
            None,
        ),
        colored_facts(
            "MissingObject",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_OBJECT,
            None,
            Some(red),
            None,
            None,
        ),
        colored_facts(
            "MissingMaterial",
            OBJECT_CURVE,
            0,
            &[],
            COLOR_SOURCE_MATERIAL,
            Some(red),
            Some(red),
            None,
            None,
        ),
        colored_facts(
            "InInstanceMissingParent",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE,
            &[],
            SOURCE_PARENT,
            Some(red),
            Some(red),
            None,
            None,
        ),
        colored_facts(
            "UnknownSource",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_UNKNOWN,
            Some(red),
            Some(red),
            Some(red),
            None,
        ),
        // 13..18: Parent using ObjectColor, MaterialColor, and unresolved parent layer.
        colored_facts(
            "ObjInst",
            OBJECT_OTHER,
            OBJECT_ABNORMAL,
            &[],
            SOURCE_OBJECT,
            Some(green),
            Some(blue),
            None,
            None,
        ),
        colored_facts(
            "MemberOfObjInst",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE | OBJECT_ABNORMAL,
            &[],
            SOURCE_PARENT,
            Some(red),
            Some(blue),
            None,
            Some(13),
        ),
        colored_facts(
            "MatInst",
            OBJECT_OTHER,
            OBJECT_ABNORMAL,
            &[],
            COLOR_SOURCE_MATERIAL,
            Some(blue),
            Some(blue),
            Some(gold),
            None,
        ),
        colored_facts(
            "MemberOfMatInst",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE | OBJECT_ABNORMAL,
            &[],
            SOURCE_PARENT,
            Some(red),
            Some(blue),
            None,
            Some(15),
        ),
        colored_facts(
            "UnresolvedInst",
            OBJECT_OTHER,
            OBJECT_ABNORMAL,
            &[],
            SOURCE_LAYER,
            Some(red),
            None,
            None,
            None,
        ),
        colored_facts(
            "MemberOfUnresolvedInst",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE | OBJECT_ABNORMAL,
            &[],
            SOURCE_PARENT,
            Some(red),
            Some(blue),
            None,
            Some(17),
        ),
    ];

    assert_eq!(objects[0].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[1].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[2].resolved_display_color(&objects), Some(gold));
    assert_eq!(objects[3].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[4].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[5].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[6].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[7].resolved_display_color(&objects), Some(red));
    assert_eq!(objects[8].resolved_display_color(&objects), None);
    assert_eq!(objects[9].resolved_display_color(&objects), None);
    assert_eq!(objects[10].resolved_display_color(&objects), None);
    assert_eq!(objects[11].resolved_display_color(&objects), None);
    assert_eq!(objects[12].resolved_display_color(&objects), None);
    assert_eq!(objects[13].resolved_display_color(&objects), Some(green));
    assert_eq!(objects[14].resolved_display_color(&objects), Some(green));
    assert_eq!(objects[15].resolved_display_color(&objects), Some(gold));
    assert_eq!(objects[16].resolved_display_color(&objects), Some(gold));
    assert_eq!(objects[17].resolved_display_color(&objects), None);
    assert_eq!(objects[18].resolved_display_color(&objects), None);

    // Cycle protection on parent links: returns None instead of recursing forever.
    let cycle = vec![
        colored_facts(
            "A",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE,
            &[],
            SOURCE_PARENT,
            Some(red),
            Some(red),
            None,
            Some(1),
        ),
        colored_facts(
            "B",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE,
            &[],
            SOURCE_PARENT,
            Some(red),
            Some(red),
            None,
            Some(0),
        ),
    ];
    assert_eq!(cycle[0].resolved_display_color(&cycle), None);
}

#[test]
fn selcolor_selects_visible_unlocked_non_instance_by_resolved_color() {
    let red = Some([255, 0, 0, 255]);
    let blue = Some([0, 0, 255, 255]);
    let gold = Some([255, 200, 0, 255]);
    let semi_red = Some([255, 0, 0, 128]);
    let objects = vec![
        colored_facts(
            "LayerRed",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_LAYER,
            blue,
            red,
            None,
            None,
        ),
        colored_facts(
            "ObjRed",
            OBJECT_POINT,
            0,
            &[],
            SOURCE_OBJECT,
            red,
            blue,
            None,
            None,
        ),
        colored_facts(
            "MatGold",
            OBJECT_BREP,
            0,
            &[],
            COLOR_SOURCE_MATERIAL,
            blue,
            blue,
            gold,
            None,
        ),
        colored_facts(
            "LayerBlue",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_LAYER,
            red,
            blue,
            None,
            None,
        ),
        colored_facts(
            "HiddenRed",
            OBJECT_CURVE,
            OBJECT_HIDDEN,
            &[],
            SOURCE_LAYER,
            None,
            red,
            None,
            None,
        ),
        colored_facts(
            "LockedRed",
            OBJECT_CURVE,
            OBJECT_LOCKED,
            &[],
            SOURCE_LAYER,
            None,
            red,
            None,
            None,
        ),
        colored_facts(
            "InstanceRed",
            OBJECT_OTHER,
            OBJECT_ABNORMAL,
            &[],
            SOURCE_LAYER,
            None,
            red,
            None,
            None,
        ),
        // A grouped object is selected like any other (the other filters do the same).
        colored_facts(
            "GroupedRed",
            OBJECT_CURVE,
            0,
            &[0],
            SOURCE_LAYER,
            None,
            red,
            None,
            None,
        ),
        colored_facts(
            "SemiRed",
            OBJECT_MESH,
            0,
            &[],
            SOURCE_OBJECT,
            semi_red,
            None,
            None,
            None,
        ),
        // Missing layer color must NOT fall back to object_color (red)!
        colored_facts(
            "UnreadableLayer",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_LAYER,
            red,
            None,
            None,
            None,
        ),
        // Missing material color must NOT fall back to object_color (red)!
        colored_facts(
            "UnreadableMat",
            OBJECT_CURVE,
            0,
            &[],
            COLOR_SOURCE_MATERIAL,
            red,
            red,
            None,
            None,
        ),
        // Unknown color source must NOT fall back to object_color (red)!
        colored_facts(
            "UnreadableSrc",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_UNKNOWN,
            red,
            red,
            red,
            None,
        ),
        // OBJECT_IN_INSTANCE or parent: Some(...) alone excludes the object without OBJECT_ABNORMAL.
        colored_facts(
            "InInstanceFlagOnly",
            OBJECT_CURVE,
            OBJECT_IN_INSTANCE,
            &[],
            SOURCE_LAYER,
            None,
            red,
            None,
            None,
        ),
        colored_facts(
            "InInstanceParentOnly",
            OBJECT_CURVE,
            0,
            &[],
            SOURCE_PARENT,
            None,
            blue,
            None,
            Some(0),
        ),
    ];
    let run = |typed: &str, before: &[&str]| {
        picked(
            &objects,
            before,
            select_property(SELECT_COLOR, &objects, before, &[], &[typed]).unwrap(),
        )
    };
    // Acceptance: by-layer red and by-object red selected; by-layer blue, hidden, locked,
    // instance, semi-transparent (when alpha=255), and unreadable facts are not.
    assert_eq!(
        run("255,0,0,255", &[]),
        Ok(vec![
            "LayerRed".into(),
            "ObjRed".into(),
            "GroupedRed".into()
        ])
    );
    assert_eq!(run("255,200,0,255", &[]), Ok(vec!["MatGold".into()]));
    // RGB query matches any alpha.
    assert_eq!(
        run(" 255 , 0 , 0 ", &[]),
        Ok(vec![
            "LayerRed".into(),
            "ObjRed".into(),
            "GroupedRed".into(),
            "SemiRed".into()
        ])
    );
    assert_eq!(
        run("#ff0000", &[]),
        Ok(vec![
            "LayerRed".into(),
            "ObjRed".into(),
            "GroupedRed".into(),
            "SemiRed".into()
        ])
    );
    assert_eq!(run("#FF000080", &[]), Ok(vec!["SemiRed".into()]));
    assert_eq!(run("255 0 0 128", &[]), Ok(vec!["SemiRed".into()]));

    // Combines with existing selection first, no duplicates (case-insensitive).
    assert_eq!(
        run("0,0,255", &["ObjRed"]),
        Ok(vec!["ObjRed".into(), "LayerBlue".into()])
    );
    assert_eq!(
        run("255,0,0,255", &["layerred"]),
        Ok(vec![
            "layerred".into(),
            "ObjRed".into(),
            "GroupedRed".into()
        ])
    );

    // Report counts newly added objects only.
    let rows = select_property(SELECT_COLOR, &objects, &["LayerRed"], &[], &["255,0,0,255"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_COLOR, &objects, &["LayerRed"], &rows, &[]).unwrap(),
        "2 objects added to selection."
    );
    let rows = select_property(SELECT_COLOR, &objects, &[], &[], &["255,0,0,255"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_COLOR, &objects, &[], &rows, &[]).unwrap(),
        "3 objects added to selection."
    );

    // Non-matching color and invalid inputs refuse cleanly.
    assert_eq!(
        run("0,255,0", &["LayerBlue"]),
        Err("No objects added to selection.".into())
    );
    assert_eq!(run("  ", &[]), Err("SelColor: no color given".into()));
    for bad in [
        "red",
        "255,0",
        "255,0,0,0,1",
        "256,0,0",
        "-1,0,0",
        "255.0,0,0",
        "#12345",
        "#gggggg",
    ] {
        let err = run(bad, &[]).unwrap_err();
        assert!(err.starts_with("SelColor: "), "{bad}: {err}");
    }
}

/// A color taken from a material: which material is it? One color per slot, so that a
/// wrong choice shows.
#[test]
fn selcolor_resolves_every_material_source_through_nested_instances() {
    let own = [10, 0, 0, 255];
    let on_layer = [20, 0, 0, 255];
    let row = |name: &str, flags: u32, material_source: u32, parent: Option<usize>| ObjectFacts {
        color_source: COLOR_SOURCE_MATERIAL,
        material_source,
        object_color: Some([1, 1, 1, 255]),
        layer_color: Some([2, 2, 2, 255]),
        object_material_color: Some(own),
        layer_material_color: Some(on_layer),
        parent,
        ..obj(name, OBJECT_CURVE, flags, 0)
    };
    let inside = OBJECT_IN_INSTANCE;
    let gold = [255, 200, 0, 255];
    let green = [0, 90, 0, 255];
    let mut objects = vec![
        row("FromLayer", 0, SOURCE_LAYER, None),
        row("FromObject", 0, SOURCE_OBJECT, None),
        // Outside every block there is no parent: the layer's material.
        row("FromParentTopLevel", 0, SOURCE_PARENT, None),
        // A block whose material is its own, a block in it, and a member of that one.
        row("Outer", 0, SOURCE_OBJECT, None),
        row("Inner", inside, SOURCE_PARENT, Some(3)),
        row("Member", inside, SOURCE_PARENT, Some(4)),
        // A block that takes its layer's material, and its member.
        row("LayerBlock", 0, SOURCE_LAYER, None),
        row("LayerMember", inside, SOURCE_PARENT, Some(6)),
        // The color comes from the parent, the parent's from its material.
        row("ColorMember", inside, SOURCE_OBJECT, Some(4)),
        row("UnknownParent", inside, SOURCE_PARENT, None),
        row("UnknownSource", 0, SOURCE_UNKNOWN, None),
        row("NoMaterial", 0, SOURCE_OBJECT, None),
        row("LoopA", inside, SOURCE_PARENT, Some(13)),
        row("LoopB", inside, SOURCE_PARENT, Some(12)),
        // A color source is not a material source.
        row("NotAMaterialSource", 0, COLOR_SOURCE_MATERIAL, None),
    ];
    objects[3].object_material_color = Some(gold);
    objects[6].layer_material_color = Some(green);
    objects[8].color_source = SOURCE_PARENT;
    objects[11].object_material_color = None;
    let expected = [
        Some(on_layer),
        Some(own),
        Some(on_layer),
        Some(gold),
        Some(gold),
        Some(gold),
        Some(green),
        Some(green),
        Some(gold),
        None,
        None,
        None,
        None,
        None,
        None,
    ];
    for (o, want) in objects.iter().zip(expected) {
        assert_eq!(o.resolved_display_color(&objects), want, "{}", o.name);
    }
}

// ---- SelVisible (#1020)

fn vis_obj(name: &str, kind: u32, flags: u32, faces: u32, visible_pixels: u32) -> ObjectFacts {
    ObjectFacts {
        visible_pixels,
        ..obj(name, kind, flags, faces)
    }
}

#[test]
fn selvisible_selects_unoccluded_surfaces_and_meshes_in_crossing_window() {
    let cw = OBJECT_IN_CROSSING_WINDOW;
    let f = vec![
        vis_obj("Srf", OBJECT_BREP, cw, 1, 24),
        vis_obj("Polysrf", OBJECT_BREP, cw, 6, 1),
        vis_obj("Ext", OBJECT_EXTRUSION, cw, 0, 5),
        vis_obj("Mesh", OBJECT_MESH, cw, 0, 100),
        // Excluded: occluded (visible_pixels == 0)
        vis_obj("OccludedSrf", OBJECT_BREP, cw, 1, 0),
        vis_obj("OccludedMesh", OBJECT_MESH, cw, 0, 0),
        // Excluded: outside crossing window even with visible_pixels > 0
        vis_obj("OutsideSrf", OBJECT_BREP, 0, 1, 40),
        vis_obj("OutsideMesh", OBJECT_MESH, 0, 0, 40),
        // Excluded: curves, points, and other non-surface/non-mesh types
        vis_obj("Crv", OBJECT_CURVE, cw, 0, 15),
        vis_obj("Pt", OBJECT_POINT, cw, 0, 10),
        vis_obj("Other", OBJECT_OTHER, cw, 0, 10),
        // Excluded: hidden or locked
        vis_obj("HiddenSrf", OBJECT_BREP, cw | OBJECT_HIDDEN, 1, 10),
        vis_obj("LockedMesh", OBJECT_MESH, cw | OBJECT_LOCKED, 0, 10),
    ];
    let (rows, apply) = select(SELECT_VISIBLE, &f, &[]).unwrap();
    assert_eq!(apply, APPLY_DOCUMENT);
    let selected: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
    assert_eq!(selected, ["Srf", "Polysrf", "Ext", "Mesh"]);
    assert_eq!(
        report(SELECT_VISIBLE, &f, &[], &rows, &[]).as_deref(),
        Some("4 objects added to selection.")
    );
    assert_eq!(
        report(SELECT_VISIBLE, &f, &["srf", "polysrf", "ext"], &rows, &[]).as_deref(),
        Some("1 mesh added to selection.")
    );
    // Single-surface and empty reports
    let only_srf = vec![vis_obj("S1", OBJECT_BREP, cw, 1, 3)];
    let (s_rows, _) = select(SELECT_VISIBLE, &only_srf, &[]).unwrap();
    assert_eq!(
        report(SELECT_VISIBLE, &only_srf, &[], &s_rows, &[]).as_deref(),
        Some("1 surface added to selection.")
    );
    let all_occluded = vec![vis_obj("Occ", OBJECT_MESH, cw, 0, 0)];
    let (occ_rows, _) = select(SELECT_VISIBLE, &all_occluded, &[]).unwrap();
    assert!(occ_rows.is_empty());
    assert_eq!(
        report(SELECT_VISIBLE, &all_occluded, &[], &occ_rows, &[]).as_deref(),
        Some("No objects added to selection.")
    );
}

#[test]
fn selcontrols_adds_visible_unlocked_cages_only() {
    let cage = OBJECT_CAGE_CONTROL;
    let f = vec![
        obj("Captive", OBJECT_CURVE, 0, 0),
        obj("Cage", OBJECT_CURVE, cage, 0),
        obj("Box", OBJECT_BREP, 0, 6),
        obj("HiddenCage", OBJECT_CURVE, cage | OBJECT_HIDDEN, 0),
        obj("LockedCage", OBJECT_CURVE, cage | OBJECT_LOCKED, 0),
        obj("Cage2", OBJECT_CURVE, cage, 0),
    ];
    let (rows, apply) = select(SELECT_CONTROLS, &f, &[]).unwrap();
    assert_eq!(apply, APPLY_DOCUMENT);
    let names: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
    assert_eq!(names, ["Cage", "Cage2"]);
    // No cage: nothing, and the report says so.
    let none = vec![obj("Crv", OBJECT_CURVE, 0, 0)];
    let (rows, _) = select(SELECT_CONTROLS, &none, &[]).unwrap();
    assert!(rows.is_empty());
    assert_eq!(
        report(SELECT_CONTROLS, &none, &[], &rows, &[]).as_deref(),
        Some("No objects added to selection.")
    );
}

#[test]
fn selnonplanarcrv_filter_takes_only_non_planar_curves() {
    let (got, apply, fresh, again) = run_filter(SELECT_NON_PLANAR_CURVES);
    assert_eq!(
        got,
        ["helix"],
        "unknown shapes and planar curves are left out"
    );
    assert_eq!(apply, APPLY_ADD);
    assert_eq!(fresh, "1 curve added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_NON_PLANAR_CURVES).2, fresh);
}

#[test]
fn selcircle_and_selarc_take_the_host_matched_curves_only() {
    for command in [SELECT_CIRCLES, SELECT_ARCS] {
        let mut f = shapes();
        for o in f.iter_mut() {
            if o.name == "circle" || o.name == "lockline" || o.name == "mesh" {
                o.flags |= OBJECT_MATCHED;
            }
        }
        let (rows, apply) = select(command, &f, &[]).unwrap();
        let got: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
        assert_eq!(got, ["circle"], "curves the host matched, unlocked");
        assert_eq!(apply, APPLY_ADD);
        assert!(select(command, &shapes(), &[]).unwrap().0.is_empty());
    }
}

#[test]
fn seldegree_option_prompt_takes_a_degree_of_one_or_more() {
    let mut p = OptionPrompt::new(SELECT_DEGREE).unwrap();
    assert_eq!(
        p.prompt(),
        "Degree of curves and surfaces to select ( Curves=Yes Surfaces=Yes ):"
    );
    for bad in ["0", "-2", "2.5"] {
        assert_eq!(
            p.step(bad),
            OptionStep::Prompt(Some(
                "The degree must be a whole number of 1 or more.".into()
            )),
            "{bad} is refused"
        );
    }
    assert_eq!(p.step(""), OptionStep::Cancel);
    assert_eq!(p.step("s"), OptionStep::Prompt(None));
    assert!(!p.value("Surfaces") && p.value("Curves"));
    assert_eq!(p.step("Curves=No"), OptionStep::Prompt(None));
    assert!(
        matches!(p.step("3"), OptionStep::Prompt(Some(_))),
        "both No refuses"
    );
    assert_eq!(p.step("Surfaces=yes"), OptionStep::Prompt(None));
    assert_eq!(p.step("3"), OptionStep::Done(Some(3)));
    assert!(matches!(p.step("Bogus"), OptionStep::Prompt(Some(_))));
}

#[test]
fn selellipse_option_prompt_toggles_include_circles() {
    let mut p = OptionPrompt::new(SELECT_ELLIPSES).unwrap();
    assert_eq!(p.prompt(), "Press Enter to select ( IncludeCircles=No ):");
    assert!(!p.value("IncludeCircles"));
    assert_eq!(p.step("inc"), OptionStep::Prompt(None));
    assert!(p.value("IncludeCircles"));
    assert_eq!(p.step(""), OptionStep::Done(None));
    assert!(OptionPrompt::new(SELECT_SINGLE_SPAN).is_none());
}

#[test]
fn new_curve_class_filters_take_the_host_matched_objects_only() {
    for command in [
        SELECT_ELLIPSES,
        SELECT_PERIODIC,
        SELECT_RATIONAL,
        SELECT_SINGLE_SPAN,
        SELECT_DEGREE,
    ] {
        let mut f = shapes();
        for o in f.iter_mut() {
            if matches!(o.name.as_str(), "circle" | "sphere" | "lockbox" | "hidsrf") {
                o.flags |= OBJECT_MATCHED;
            }
        }
        let (rows, apply) = select(command, &f, &[]).unwrap();
        let got: Vec<&str> = rows.iter().map(|&i| f[i].name.as_str()).collect();
        assert_eq!(got, ["sphere", "circle"], "matched, visible and unlocked");
        assert_eq!(apply, APPLY_ADD);
        assert!(select(command, &shapes(), &[]).unwrap().0.is_empty());
    }
}

/// #1831, #1832, #1833, #1855: the rows the host flagged, visible and unlocked, are added.
#[test]
fn solid_annotation_non_planar_and_kinked_filters_take_only_flagged_rows() {
    let f = [
        obj("a", OBJECT_BREP, OBJECT_MATCHED, 6),
        obj("open", OBJECT_BREP, 0, 1),
        obj("locked", OBJECT_CURVE, OBJECT_MATCHED | OBJECT_LOCKED, 0),
        obj("hidden", OBJECT_MESH, OBJECT_MATCHED | OBJECT_HIDDEN, 0),
        obj("b", OBJECT_OTHER, OBJECT_MATCHED, 0),
    ];
    for command in [
        SELECT_SOLIDS,
        SELECT_ANNOTATIONS,
        SELECT_NON_PLANAR_SURFACES,
        SELECT_KINKED,
    ] {
        assert!(command >= 76, "new ids start at 76");
        assert!(is_type_filter(command) && is_host_matched(command));
        let (rows, apply) = select(command, &f, &[]).unwrap();
        assert_eq!(rows, [0, 4], "command {command}");
        assert_eq!(apply, APPLY_ADD);
        assert_eq!(
            report(command, &f, &[], &rows, &[]).unwrap(),
            "1 polysurface, 1 object added to selection."
        );
    }
}

/// #1923-#1925: the SubD filters add the rows the host flagged, visible and unlocked, and
/// the report counts them as SubDs.
#[test]
fn subd_filters_take_only_flagged_rows_and_count_subds() {
    let f = [
        obj("a", OBJECT_SUBD, OBJECT_MATCHED, 0),
        obj("mesh", OBJECT_MESH, 0, 0),
        obj("locked", OBJECT_SUBD, OBJECT_MATCHED | OBJECT_LOCKED, 0),
        obj("hidden", OBJECT_SUBD, OBJECT_MATCHED | OBJECT_HIDDEN, 0),
        obj("b", OBJECT_SUBD, OBJECT_MATCHED, 0),
    ];
    for command in [SELECT_SUBDS, SELECT_OPEN_SUBDS, SELECT_CLOSED_SUBDS] {
        assert!(command >= 92, "new ids start at 92");
        assert!(is_type_filter(command) && is_host_matched(command));
        let (rows, apply) = select(command, &f, &[]).unwrap();
        assert_eq!(rows, [0, 4], "command {command}");
        assert_eq!(apply, APPLY_ADD);
        assert_eq!(
            report(command, &f, &[], &rows, &[]).unwrap(),
            "2 SubDs added to selection."
        );
        assert_eq!(
            report(command, &f, &[], &[0], &[]).unwrap(),
            "1 SubD added to selection."
        );
    }
}
