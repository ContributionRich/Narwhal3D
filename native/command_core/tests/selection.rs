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
fn selection_ffi_handles_maybe_uninit_capacity_and_ok() {
    use std::mem::MaybeUninit;

    let rows_in = [
        SelectionObject {
            name: b"TJ".as_ptr(),
            name_len: 2,
            kind: OBJECT_BREP,
            flags: OBJECT_NON_MANIFOLD,
            faces: 3,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
        },
        SelectionObject {
            name: b"Box".as_ptr(),
            name_len: 3,
            kind: OBJECT_BREP,
            flags: 0,
            faces: 6,
            layer: 0,
            groups: ptr::null(),
            group_count: 0,
            user_text: ptr::null(),
            user_text_count: 0,
            fingerprint: ptr::null(),
            fingerprint_len: 0,
        },
    ];

    // CAPACITY on MaybeUninit outputs leaves buffers untouched and reports lengths.
    let mut uninit_rows: [MaybeUninit<u32>; 0] = [];
    let mut uninit_rep: [MaybeUninit<u8>; 4] = [MaybeUninit::uninit(); 4];
    let mut r = SelectionRequest {
        version: ABI_VERSION,
        size: size_of::<SelectionRequest>() as u32,
        command: SELECT_NON_MANIFOLD,
        apply: 99,
        objects: rows_in.as_ptr(),
        object_count: rows_in.len(),
        before: ptr::null(),
        before_count: 0,
        wanted: ptr::null(),
        wanted_count: 0,
        found: ptr::null(),
        found_count: 0,
        rows: uninit_rows.as_mut_ptr().cast::<u32>(),
        rows_capacity: 0,
        rows_len: 0,
        report: uninit_rep.as_mut_ptr().cast::<u8>(),
        report_capacity: uninit_rep.len(),
        report_len: 99,
        has_report: 99,
        reserved: 0,
        groups: ptr::null(),
        group_count: 0,
        arguments: ptr::null(),
        argument_count: 0,
    };
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, CAPACITY);
    assert_eq!((r.rows_len, r.report_len, r.apply), (1, 0, 99));

    // OK on MaybeUninit outputs initializes the returned slices cleanly.
    let mut ok_rows: [MaybeUninit<u32>; 2] = [MaybeUninit::uninit(); 2];
    let mut ok_rep: [MaybeUninit<u8>; 64] = [MaybeUninit::uninit(); 64];
    r.rows = ok_rows.as_mut_ptr().cast::<u32>();
    r.rows_capacity = ok_rows.len();
    r.report = ok_rep.as_mut_ptr().cast::<u8>();
    r.report_capacity = ok_rep.len();
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, OK);
    assert_eq!((r.rows_len, r.apply, r.has_report), (1, APPLY_DOCUMENT, 0));
    let selected_idx = unsafe { ok_rows[0].assume_init() };
    assert_eq!(selected_idx, 0);

    let wanted = [selected_idx];
    r.wanted = wanted.as_ptr();
    r.wanted_count = wanted.len();
    // CAPACITY on nc_selection_report with MaybeUninit report buffer
    let mut tiny_rep: [MaybeUninit<u8>; 4] = [MaybeUninit::uninit(); 4];
    r.report = tiny_rep.as_mut_ptr().cast::<u8>();
    r.report_capacity = tiny_rep.len();
    assert_eq!(unsafe { nc_selection_report(&mut r) }, CAPACITY);
    let need = r.report_len;
    assert_eq!(need, "1 polysurface added to selection.".len());

    // OK on nc_selection_report with MaybeUninit report buffer
    r.report = ok_rep.as_mut_ptr().cast::<u8>();
    r.report_capacity = ok_rep.len();
    assert_eq!(unsafe { nc_selection_report(&mut r) }, OK);
    assert_eq!((r.has_report, r.report_len), (1, need));
    let msg_bytes: Vec<u8> = ok_rep[..r.report_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(msg_bytes, b"1 polysurface added to selection.");
}

#[test]
fn selection_ffi_rejects_overlap_alignment_and_address_wrap() {
    let name = b"A";
    let row = SelectionObject {
        name: name.as_ptr(),
        name_len: name.len(),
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
    let rows = [row];
    let mut buf = [0u8; 256];
    let (mut out_rows, mut out_rep) = ([0u32; 4], [0u8; 64]);

    // 1. Overlapping rows and report buffers -> MALFORMED
    let mut r = request(SELECT_ALL, &rows, &mut out_rows, &mut out_rep);
    r.rows = buf.as_mut_ptr().cast::<u32>();
    r.rows_capacity = 4;
    r.report = buf[4..].as_mut_ptr();
    r.report_capacity = 32;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // 2. Output buffer overlapping input slice -> MALFORMED
    let mut shared_names = *b"AB";
    let overlap_rows = [SelectionObject {
        name: shared_names.as_ptr(),
        name_len: 2,
        ..row
    }];
    let mut r = request(SELECT_ALL, &overlap_rows, &mut out_rows, &mut out_rep);
    r.report = shared_names.as_mut_ptr();
    r.report_capacity = 2;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // 3. Output buffer overlapping request -> MALFORMED
    let mut r = request(SELECT_ALL, &rows, &mut out_rows, &mut out_rep);
    r.report = (&raw mut r).cast::<u8>();
    r.report_capacity = 8;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // 4. Misaligned rows pointer -> MALFORMED
    let mut r = request(SELECT_ALL, &rows, &mut out_rows, &mut out_rep);
    let misaligned_addr = (buf.as_ptr() as usize) | 1;
    r.rows = misaligned_addr as *mut u32;
    r.rows_capacity = 4;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // 5. Address-space wrap on input / output span -> MALFORMED
    let mut r = request(SELECT_ALL, &rows, &mut out_rows, &mut out_rep);
    r.rows = (usize::MAX - 3) as *mut u32;
    r.rows_capacity = 2; // 8 bytes -> wraps past usize::MAX
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let mut r = request(SELECT_ALL, &rows, &mut out_rows, &mut out_rep);
    r.report = usize::MAX as *mut u8;
    r.report_capacity = 2; // wraps past usize::MAX
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    let wrap_rows = [SelectionObject {
        name: usize::MAX as *const u8,
        name_len: 2,
        ..row
    }];
    let mut r = request(SELECT_ALL, &wrap_rows, &mut out_rows, &mut out_rep);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);

    // 6. Both report and rows capacities checked before mutating either buffer:
    // SELECT_WORD "All" produces both 1 row and a non-empty report; with report fitting
    // and rows_capacity=0, CAPACITY is returned and neither buffer is written.
    let all_arg = [TextRef {
        text: b"All".as_ptr(),
        len: 3,
    }];
    let mut sentinel = [0xAAu8; 64];
    let mut r = request(SELECT_WORD, &rows, &mut out_rows, &mut sentinel);
    r.arguments = all_arg.as_ptr();
    r.argument_count = 1;
    r.rows_capacity = 0;
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, CAPACITY);
    assert_eq!(r.rows_len, 1);
    assert_eq!(r.report_len, "1 curve added to selection.".len());
    assert_eq!(sentinel, [0xAAu8; 64]);

    let empty_arg = [TextRef {
        text: b"".as_ptr(),
        len: 0,
    }];
    let mut r = request(SELECT_NAME, &rows, &mut out_rows, &mut sentinel);
    r.arguments = empty_arg.as_ptr();
    r.argument_count = 1;
    r.report_capacity = 4; // too small for "SelName: no object name or pattern given"
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, CAPACITY);
    assert_eq!(sentinel, [0xAAu8; 64]);

    // 7. Null fingerprint with non-zero length -> MALFORMED
    let bad_fps = [SelectionObject {
        fingerprint: ptr::null(),
        fingerprint_len: 5,
        ..row
    }];
    let mut r = request(SELECT_ALL, &bad_fps, &mut out_rows, &mut out_rep);
    assert_eq!(unsafe { nc_selection_compute(&mut r) }, MALFORMED);
}
