//! #223 selection slice: expectations are the measured Python host's (Research13
//! #76/#134/#136/#138/#150 and `spike/test_research13_*`), not this crate's source.
use narwhal_command_core::selection::*;
use narwhal_command_core::{TextRef, ABI_VERSION, CAPACITY, MALFORMED, OK};
use std::mem::size_of;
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
    assert_eq!(select(SELECT_CURVES, &f, &[]).unwrap().1, APPLY_DOCUMENT);
    assert!(select(42, &f, &[]).is_none());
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
    let mut r = request(77, &rows, &mut out, &mut text);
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
            APPLY_DOCUMENT,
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
    assert_eq!(
        apply, APPLY_DOCUMENT,
        "applied like SelSrf, no viewport needed"
    );
    assert_eq!(fresh, "1 surface added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_CLOSED_SURFACES).2, fresh);
}

#[test]
fn selopensrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_OPEN_SURFACES);
    // MEASURED: an uncapped extrusion (closed in one direction only) is an open surface
    assert_eq!(got, ["patch", "rect", "openext"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "2 surfaces, 1 extrusion added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_OPEN_SURFACES).2, fresh);
}

#[test]
fn selclosedpolysrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_CLOSED_POLYSURFACES);
    // MEASURED: a capped extrusion is a closed polysurface
    assert_eq!(got, ["box", "ext"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "1 polysurface, 1 extrusion added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_CLOSED_POLYSURFACES).2, fresh);
}

#[test]
fn selopenpolysrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_OPEN_POLYSURFACES);
    assert_eq!(got, ["tube"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "1 polysurface added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_OPEN_POLYSURFACES).2, fresh);
}

#[test]
fn selextrusion_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_EXTRUSIONS);
    assert_eq!(got, ["ext", "openext"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "2 extrusions added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_EXTRUSIONS).2, fresh);
}

#[test]
fn selmesh_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_MESHES);
    assert_eq!(got, ["mesh"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "1 mesh added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_MESHES).2, fresh);
}

#[test]
fn selline_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_LINES);
    assert_eq!(got, ["line"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "1 curve added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_LINES).2, fresh);
}

#[test]
fn selpolyline_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_POLYLINES);
    assert_eq!(got, ["pline"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "1 curve added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_POLYLINES).2, fresh);
}

#[test]
fn selplanarcrv_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_PLANAR_CURVES);
    assert_eq!(got, ["line", "pline", "circle"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "3 curves added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_PLANAR_CURVES).2, fresh);
}

#[test]
fn selplanarsrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_PLANAR_SURFACES);
    assert_eq!(got, ["patch", "rect"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "2 surfaces added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_PLANAR_SURFACES).2, fresh);
}

#[test]
fn seltrimmedsrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_TRIMMED_SURFACES);
    assert_eq!(got, ["patch"]);
    assert_eq!(apply, APPLY_DOCUMENT);
    assert_eq!(fresh, "1 surface added to selection.");
    assert_eq!(again, "No objects added to selection.");
    assert_eq!(abi_filter(SELECT_TRIMMED_SURFACES).2, fresh);
}

#[test]
fn seluntrimmedsrf_filter_takes_only_its_visible_unlocked_objects() {
    let (got, apply, fresh, again) = run_filter(SELECT_UNTRIMMED_SURFACES);
    // OURS: an extrusion's brep form is untrimmed, so the uncapped one is included
    assert_eq!(got, ["sphere", "rect", "openext"]);
    assert_eq!(apply, APPLY_DOCUMENT);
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
