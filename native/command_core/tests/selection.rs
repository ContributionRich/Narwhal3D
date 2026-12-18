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
        display_color: None,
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
            display_color: [0; 4],
            has_display_color: 0,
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
    bad[0].flags = 32; // past the defined flag bits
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

// ---- SelColor (#1004): select visible, unlocked, ungrouped, non-instance objects by display color.

fn colored(
    name: &str,
    kind: u32,
    flags: u32,
    groups: &[u32],
    color: Option<[u8; 4]>,
) -> ObjectFacts {
    ObjectFacts {
        groups: groups.to_vec(),
        display_color: color,
        ..obj(name, kind, flags, 0)
    }
}

#[test]
fn selcolor_selects_visible_unlocked_ungrouped_non_instance_by_resolved_color() {
    let red = Some([255, 0, 0, 255]);
    let blue = Some([0, 0, 255, 255]);
    let semi_red = Some([255, 0, 0, 128]);
    let objects = vec![
        // by-layer red and by-object red (host resolves display_color before calling selection.rs)
        colored("LayerRed", OBJECT_CURVE, 0, &[], red),
        colored("ObjRed", OBJECT_POINT, 0, &[], red),
        colored("LayerBlue", OBJECT_CURVE, 0, &[], blue),
        colored("HiddenRed", OBJECT_CURVE, OBJECT_HIDDEN, &[], red),
        colored("LockedRed", OBJECT_CURVE, OBJECT_LOCKED, &[], red),
        colored("InstanceRed", OBJECT_OTHER, OBJECT_ABNORMAL, &[], red),
        colored("GroupedRed", OBJECT_CURVE, 0, &[0], red),
        colored("SemiRed", OBJECT_MESH, 0, &[], semi_red),
        colored("Unreadable", OBJECT_CURVE, 0, &[], None),
    ];
    let run = |typed: &str, before: &[&str]| {
        picked(
            &objects,
            before,
            select_property(SELECT_COLOR, &objects, before, &[], &[typed]).unwrap(),
        )
    };
    // Acceptance: by-layer red and by-object red selected; by-layer blue, hidden, locked,
    // instance, grouped, semi-transparent (when alpha=255), and unreadable are not.
    assert_eq!(
        run("255,0,0,255", &[]),
        Ok(vec!["LayerRed".into(), "ObjRed".into()])
    );
    // RGB query matches any alpha.
    assert_eq!(
        run(" 255 , 0 , 0 ", &[]),
        Ok(vec!["LayerRed".into(), "ObjRed".into(), "SemiRed".into()])
    );
    assert_eq!(
        run("#ff0000", &[]),
        Ok(vec!["LayerRed".into(), "ObjRed".into(), "SemiRed".into()])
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
        Ok(vec!["layerred".into(), "ObjRed".into()])
    );

    // Report counts newly added objects only.
    let rows = select_property(SELECT_COLOR, &objects, &["LayerRed"], &[], &["255,0,0,255"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_COLOR, &objects, &["LayerRed"], &rows, &[]).unwrap(),
        "1 point added to selection."
    );
    let rows = select_property(SELECT_COLOR, &objects, &[], &[], &["255,0,0,255"])
        .unwrap()
        .unwrap();
    assert_eq!(
        report(SELECT_COLOR, &objects, &[], &rows, &[]).unwrap(),
        "2 objects added to selection."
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

#[test]
fn selcolor_c_abi_handles_maybe_uninit_buffers_capacity_ok_and_malformed() {
    use std::mem::MaybeUninit;

    let names = ["LayerRed", "LayerBlue", "GroupedRed"];
    let group_ids = [0u32];
    let rows = [
        SelectionObject {
            name: names[0].as_ptr(),
            name_len: names[0].len(),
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
            display_color: [255, 0, 0, 255],
            has_display_color: 1,
        },
        SelectionObject {
            name: names[1].as_ptr(),
            name_len: names[1].len(),
            kind: OBJECT_CURVE,
            flags: 0,
            faces: 0,
            layer: 1,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            display_color: [0, 0, 255, 255],
            has_display_color: 1,
        },
        SelectionObject {
            name: names[2].as_ptr(),
            name_len: names[2].len(),
            kind: OBJECT_CURVE,
            flags: 0,
            faces: 0,
            layer: 0,
            groups: group_ids.as_ptr(),
            group_count: 1,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            display_color: [255, 0, 0, 255],
            has_display_color: 1,
        },
    ];
    let arg = TextRef {
        text: b"255,0,0".as_ptr(),
        len: 7,
    };

    // Uninitialized output buffers: CAPACITY with zero capacity reports required length.
    let mut cap_req = SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command: SELECT_COLOR,
        apply: 0,
        objects: rows.as_ptr(),
        object_count: rows.len(),
        before: ptr::null(),
        before_count: 0,
        wanted: ptr::null(),
        wanted_count: 0,
        found: ptr::null(),
        found_count: 0,
        rows: ptr::null_mut(),
        rows_capacity: 0,
        rows_len: 0,
        report: ptr::null_mut(),
        report_capacity: 0,
        report_len: 0,
        has_report: 0,
        reserved: 0,
        groups: ptr::null(),
        group_count: 0,
        arguments: &arg,
        argument_count: 1,
    };
    assert_eq!(unsafe { nc_selection_compute(&mut cap_req) }, CAPACITY);
    assert_eq!(cap_req.rows_len, 1);

    // Uninitialized output buffers: OK writes only initialized elements.
    let mut out_rows = [MaybeUninit::<u32>::uninit(); 4];
    let mut out_report = [MaybeUninit::<u8>::uninit(); 64];
    let mut req = SelectionRequest {
        rows: out_rows.as_mut_ptr().cast::<u32>(),
        rows_capacity: out_rows.len(),
        report: out_report.as_mut_ptr().cast::<u8>(),
        report_capacity: out_report.len(),
        ..cap_req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut req) }, OK);
    assert_eq!((req.rows_len, req.apply), (1, APPLY_ADD));
    assert_eq!(unsafe { out_rows[0].assume_init() }, 0);

    let wanted = [unsafe { out_rows[0].assume_init() }];
    req.wanted = wanted.as_ptr();
    req.wanted_count = wanted.len();
    assert_eq!(unsafe { nc_selection_report(&mut req) }, OK);
    let msg =
        unsafe { std::slice::from_raw_parts(out_report.as_ptr().cast::<u8>(), req.report_len) };
    assert_eq!(msg, b"1 curve added to selection.");

    // Malformed `has_display_color > 1` is rejected.
    let mut bad = rows.to_vec();
    bad[0].has_display_color = 2;
    let mut bad_req = SelectionRequest {
        objects: bad.as_ptr(),
        ..req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut bad_req) }, MALFORMED);

    // Unaligned rows output pointer is rejected when writing rows.
    let mut aligned_buf = [0u32; 4];
    let unaligned_ptr = unsafe { aligned_buf.as_mut_ptr().cast::<u8>().add(1) }.cast::<u32>();
    let mut align_req = SelectionRequest {
        rows: unaligned_ptr,
        rows_capacity: 2,
        ..req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut align_req) }, MALFORMED);
}

#[test]
fn selection_c_abi_rejects_overlap_wrap_and_keeps_outputs_atomic() {
    let layer_name = b"Default";
    let layer_ref = [TextRef {
        text: layer_name.as_ptr(),
        len: layer_name.len(),
    }];
    let arg_ref = [TextRef {
        text: layer_name.as_ptr(),
        len: layer_name.len(),
    }];
    let obj_name = b"L1";
    let obj_rows = [SelectionObject {
        name: obj_name.as_ptr(),
        name_len: obj_name.len(),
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
        display_color: [255, 0, 0, 255],
        has_display_color: 1,
    }];

    // 1. Output-vs-output overlap (`rows` overlaps `report`) is rejected as MALFORMED.
    let mut shared = [0xAAu32; 32];
    let mut req = SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command: SELECT_LAYER,
        apply: 0,
        objects: obj_rows.as_ptr(),
        object_count: obj_rows.len(),
        before: ptr::null(),
        before_count: 0,
        wanted: ptr::null(),
        wanted_count: 0,
        found: ptr::null(),
        found_count: 0,
        rows: shared.as_mut_ptr(),
        rows_capacity: 4,
        rows_len: 0,
        report: shared.as_mut_ptr().cast::<u8>(),
        report_capacity: 64,
        report_len: 0,
        has_report: 0,
        reserved: 0,
        groups: layer_ref.as_ptr(),
        group_count: layer_ref.len(),
        arguments: arg_ref.as_ptr(),
        argument_count: arg_ref.len(),
    };
    assert_eq!(unsafe { nc_selection_compute(&mut req) }, MALFORMED);

    // 2. Input-vs-output overlap (`report` overlaps `obj_name` or `objects`) is rejected.
    let mut out_rows = [0xCCu32; 4];
    let mut out_report = [0x5Au8; 64];
    let mut in_out_req = SelectionRequest {
        rows: out_rows.as_mut_ptr(),
        rows_capacity: out_rows.len(),
        report: obj_rows.as_ptr().cast_mut().cast::<u8>(),
        report_capacity: 16,
        ..req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut in_out_req) }, MALFORMED);

    let mut inner_overlap = SelectionRequest {
        rows: out_rows.as_mut_ptr(),
        rows_capacity: out_rows.len(),
        report: obj_name.as_ptr().cast_mut(),
        report_capacity: obj_name.len(),
        ..req
    };
    assert_eq!(
        unsafe { nc_selection_compute(&mut inner_overlap) },
        MALFORMED
    );

    // Also verify nc_selection_report rejects input-vs-output overlap.
    let found = [TextRef {
        text: out_report.as_ptr(),
        len: 2,
    }];
    let mut rep_overlap = SelectionRequest {
        command: SELECT_COLOR,
        rows: ptr::null_mut(),
        rows_capacity: 0,
        report: out_report.as_mut_ptr(),
        report_capacity: out_report.len(),
        found: found.as_ptr(),
        found_count: found.len(),
        ..req
    };
    assert_eq!(unsafe { nc_selection_report(&mut rep_overlap) }, MALFORMED);

    // 3. Atomicity: SELECT_LAYER produces both `rows` (len 1) and `report`.
    // When `rows_capacity` is 0 (CAPACITY), `r.report` and `r.has_report` stay untouched.
    let mut cap_rows_req = SelectionRequest {
        rows: ptr::null_mut(),
        rows_capacity: 0,
        report: out_report.as_mut_ptr(),
        report_capacity: out_report.len(),
        ..req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut cap_rows_req) }, CAPACITY);
    assert_eq!(cap_rows_req.rows_len, 1);
    assert!(cap_rows_req.report_len > 0);
    assert_eq!(cap_rows_req.has_report, 0);
    assert!(out_report.iter().all(|&b| b == 0x5A));

    // When `rows` is unaligned (MALFORMED), `r.report` stays untouched.
    let mut aligned_buf = [0u32; 4];
    let unaligned_ptr = unsafe { aligned_buf.as_mut_ptr().cast::<u8>().add(1) }.cast::<u32>();
    let mut bad_rows_req = SelectionRequest {
        rows: unaligned_ptr,
        rows_capacity: 2,
        report: out_report.as_mut_ptr(),
        report_capacity: out_report.len(),
        ..req
    };
    assert_eq!(
        unsafe { nc_selection_compute(&mut bad_rows_req) },
        MALFORMED
    );
    assert_eq!(bad_rows_req.has_report, 0);
    assert!(out_report.iter().all(|&b| b == 0x5A));

    // 4. Address-space wrap (4-byte aligned near top of address space) and oversized inner byte length.
    let mut wrap_req = SelectionRequest {
        rows: (usize::MAX - 3) as *mut u32,
        rows_capacity: 4,
        report: out_report.as_mut_ptr(),
        report_capacity: out_report.len(),
        ..req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut wrap_req) }, MALFORMED);

    let mut huge_obj = obj_rows;
    huge_obj[0].name_len = usize::MAX;
    let mut huge_req = SelectionRequest {
        objects: huge_obj.as_ptr(),
        rows: out_rows.as_mut_ptr(),
        rows_capacity: out_rows.len(),
        report: out_report.as_mut_ptr(),
        report_capacity: out_report.len(),
        ..req
    };
    assert_eq!(unsafe { nc_selection_compute(&mut huge_req) }, MALFORMED);
}
