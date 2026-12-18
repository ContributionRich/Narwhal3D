//! #223 selection slice: expectations are the measured Python host's (Research13
//! #76/#134/#136/#138/#150 and `spike/test_research13_*`), not this crate's source.
use narwhal_command_core::selection::*;
use narwhal_command_core::{TextRef, ABI_VERSION, CAPACITY, MALFORMED, OK};
use std::mem::{size_of, MaybeUninit};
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
        object_size: size_of::<SelectionObject>(),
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
            visible_pixels: 0,
            reserved: 0,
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
    bad[0].flags = 64; // past the defined flag bits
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
fn selvisible_c_abi_reads_visible_pixels_and_crossing_flag() {
    let raw_names = ["S1", "Occ", "M1", "Out"];
    let rows = [
        SelectionObject {
            name: raw_names[0].as_ptr(),
            name_len: raw_names[0].len(),
            kind: OBJECT_BREP,
            flags: OBJECT_IN_CROSSING_WINDOW,
            faces: 1,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            visible_pixels: 7,
            reserved: 0,
        },
        SelectionObject {
            name: raw_names[1].as_ptr(),
            name_len: raw_names[1].len(),
            kind: OBJECT_BREP,
            flags: OBJECT_IN_CROSSING_WINDOW,
            faces: 6,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            visible_pixels: 0,
            reserved: 0,
        },
        SelectionObject {
            name: raw_names[2].as_ptr(),
            name_len: raw_names[2].len(),
            kind: OBJECT_MESH,
            flags: OBJECT_IN_CROSSING_WINDOW,
            faces: 0,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            visible_pixels: 19,
            reserved: 0,
        },
        SelectionObject {
            name: raw_names[3].as_ptr(),
            name_len: raw_names[3].len(),
            kind: OBJECT_MESH,
            flags: 0,
            faces: 0,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            visible_pixels: 10,
            reserved: 0,
        },
    ];
    let mut out = [0u32; 4];
    let mut text = [0u8; 64];
    let mut r = request(SELECT_VISIBLE, &rows, &mut out, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!((&out[..r.rows_len], r.apply), (&[0, 2][..], APPLY_DOCUMENT));
    r.wanted = out.as_ptr();
    r.wanted_count = r.rows_len;
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    assert_eq!(
        (&text[..r.report_len], r.has_report),
        (&b"2 objects added to selection."[..], 1)
    );
}

#[test]
fn ffi_maybe_uninit_capacity_ok_overlap_and_wrap_checks() {
    let raw_names = ["S1", "M1"];
    let rows: Vec<SelectionObject> = raw_names
        .iter()
        .map(|n| SelectionObject {
            name: n.as_ptr(),
            name_len: n.len(),
            kind: OBJECT_MESH,
            flags: OBJECT_IN_CROSSING_WINDOW,
            faces: 0,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
            visible_pixels: 5,
            reserved: 0,
        })
        .collect();

    // 1. MaybeUninit CAPACITY then OK on nc_selection_compute
    let mut uninit_rows = [MaybeUninit::<u32>::uninit(); 1];
    let mut uninit_rep = [MaybeUninit::<u8>::uninit(); 8];
    let mut r = SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command: SELECT_VISIBLE,
        apply: 0,
        objects: rows.as_ptr(),
        object_count: rows.len(),
        before: ptr::null(),
        before_count: 0,
        wanted: ptr::null(),
        wanted_count: 0,
        found: ptr::null(),
        found_count: 0,
        rows: uninit_rows.as_mut_ptr().cast::<u32>(),
        rows_capacity: uninit_rows.len(),
        rows_len: 0,
        report: uninit_rep.as_mut_ptr().cast::<u8>(),
        report_capacity: uninit_rep.len(),
        report_len: 0,
        has_report: 0,
        reserved: 0,
        groups: ptr::null(),
        group_count: 0,
        arguments: ptr::null(),
        argument_count: 0,
        object_size: size_of::<SelectionObject>(),
    };
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, CAPACITY);
    assert_eq!(r.rows_len, 2);

    let mut uninit_rows_ok = [MaybeUninit::<u32>::uninit(); 4];
    r.rows = uninit_rows_ok.as_mut_ptr().cast::<u32>();
    r.rows_capacity = uninit_rows_ok.len();
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!(r.rows_len, 2);
    let written = unsafe {
        [
            uninit_rows_ok[0].assume_init(),
            uninit_rows_ok[1].assume_init(),
        ]
    };
    assert_eq!(written, [0, 1]);

    // 2. MaybeUninit CAPACITY then OK on nc_selection_report
    r.wanted = uninit_rows_ok.as_ptr().cast::<u32>();
    r.wanted_count = r.rows_len;
    assert_eq!(unsafe { nc_selection_report(&mut r) }, CAPACITY);
    assert_eq!(r.report_len, "2 meshes added to selection.".len());

    let mut uninit_rep_ok = [MaybeUninit::<u8>::uninit(); 64];
    r.report = uninit_rep_ok.as_mut_ptr().cast::<u8>();
    r.report_capacity = uninit_rep_ok.len();
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    assert_eq!(r.has_report, 1);
    let msg: Vec<u8> = uninit_rep_ok[..r.report_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(&msg, b"2 meshes added to selection.");

    // 3. Pairwise overlap checks: rows/report aliasing, output aliasing input, output aliasing request
    let mut shared = [0u32; 8];
    let mut r_alias = SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command: SELECT_VISIBLE,
        apply: 0,
        objects: rows.as_ptr(),
        object_count: rows.len(),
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
        report_capacity: 16,
        report_len: 0,
        has_report: 0,
        reserved: 0,
        groups: ptr::null(),
        group_count: 0,
        arguments: ptr::null(),
        argument_count: 0,
        object_size: size_of::<SelectionObject>(),
    };
    assert_eq!(unsafe { nc_selection_compute(&mut r_alias) }, MALFORMED);

    // rows overlaps objects input
    let mut obj_buf = rows.clone();
    let mut text = [0u8; 64];
    let mut r_in_overlap = request(SELECT_VISIBLE, &obj_buf, &mut shared, &mut text);
    r_in_overlap.rows = obj_buf.as_mut_ptr().cast::<u32>();
    r_in_overlap.rows_capacity = 2;
    assert_eq!(
        unsafe { nc_selection_compute(&mut r_in_overlap) },
        MALFORMED
    );

    // report overlaps request
    let mut r_req_overlap = request(SELECT_VISIBLE, &rows, &mut shared, &mut text);
    r_req_overlap.report = (&raw mut r_req_overlap).cast::<u8>();
    r_req_overlap.report_capacity = 8;
    assert_eq!(
        unsafe { nc_selection_compute(&mut r_req_overlap) },
        MALFORMED
    );

    // 4. Address-space wrap and misalignment and non-zero reserved
    let mut r_wrap = request(SELECT_VISIBLE, &rows, &mut shared, &mut text);
    r_wrap.rows = (usize::MAX - 3) as *mut u32;
    r_wrap.rows_capacity = 4;
    assert_eq!(unsafe { nc_selection_compute(&mut r_wrap) }, MALFORMED);

    let mut aligned = [0u32; 8];
    let mut r_align = request(SELECT_VISIBLE, &rows, &mut shared, &mut text);
    r_align.rows = unsafe { aligned.as_mut_ptr().cast::<u8>().add(1).cast::<u32>() };
    r_align.rows_capacity = 2;
    assert_eq!(unsafe { nc_selection_compute(&mut r_align) }, MALFORMED);

    let mut bad_res = rows.clone();
    bad_res[0].reserved = 1;
    let mut r_res = request(SELECT_VISIBLE, &bad_res, &mut shared, &mut text);
    assert_eq!(unsafe { nc_selection_compute(&mut r_res) }, MALFORMED);

    // 5. Wrong object_size (stale caller/layout stride mismatch) -> MALFORMED
    let mut r_obj_size = request(SELECT_VISIBLE, &rows, &mut shared, &mut text);
    r_obj_size.object_size = 80;
    assert_eq!(unsafe { nc_selection_compute(&mut r_obj_size) }, MALFORMED);
    assert_eq!(unsafe { nc_selection_report(&mut r_obj_size) }, MALFORMED);
}
