//! `nc_layer_plan`: the eight layer commands, through the C export the host calls.
//! Every fixture is built so a plan that ignores the rule under test differs.
use narwhal_command_core::layer_commands::*;
use narwhal_command_core::{CAPACITY, MALFORMED};

/// Layers: 0 Default, 1 Parent, 2 Child (of 1), 3 Grandchild (of 2), 4 Locked (locked),
/// 5 Off (off). Default is current unless the request says otherwise.
fn table() -> String {
    [
        "L\tDefault\x09-1\t1",
        "L\tParent\x09-1\t1",
        "L\tChild\t1\t1",
        "L\tGrandchild\t2\t1",
        "L\tLocked\x09-1\t3",
        "L\tOff\x09-1\t0",
    ]
    .join("\n")
}

fn raw(input: &str, out: &mut [u8]) -> isize {
    unsafe { nc_layer_plan(input.as_ptr(), input.len(), out.as_mut_ptr(), out.len()) }
}

/// `objects` = (layer, flags, role); `answers` = typed answers. Returns the reply lines.
fn run(
    op: u32,
    options: u32,
    current: usize,
    objects: &[(usize, u32, u32)],
    answers: &[&str],
) -> Vec<String> {
    let mut input = format!("{op}\t{options}\t{current}\n{}", table());
    for (layer, flags, role) in objects {
        input += &format!("\nO\t{layer}\t{flags}\t{role}");
    }
    for a in answers {
        input += &format!("\nA\t{a}");
    }
    let mut out = vec![0u8; 4096];
    let n = raw(&input, &mut out);
    assert!(n > 0, "status {n} for {input:?}");
    String::from_utf8(out[..n as usize].to_vec())
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn lines(text: &[&str]) -> Vec<String> {
    text.iter().map(|s| s.to_string()).collect()
}

#[test]
fn change_to_current_moves_only_objects_on_other_layers() {
    // rows 0 and 2 chosen; row 0 already on the current layer 2; row 1 not chosen
    let got = run(
        OP_CHANGE_TO_CURRENT,
        0,
        2,
        &[(2, 0, 1), (1, 0, 0), (5, 0, 1)],
        &[],
    );
    assert_eq!(
        got,
        lines(&[
            "ok",
            "M\t2\t2",
            "R\tChangeToCurrentLayer: 1 object changed to layer Child (1 already there)"
        ])
    );
    // all already there: no document change, so no Undo record
    let plan = plan(&Request {
        op: OP_CHANGE_TO_CURRENT,
        options: 0,
        current: 0,
        layers: &[Layer {
            name: "Default".into(),
            parent: None,
            on: true,
            locked: false,
        }],
        objects: &[Object {
            layer: 0,
            hidden: false,
            locked: false,
            chosen: true,
            picked: false,
        }],
        typed: None,
    })
    .unwrap();
    assert!(!plan.changes());
    assert_eq!(
        run(OP_CHANGE_TO_CURRENT, 0, 0, &[], &[]),
        lines(&["refuse", "R\tChangeToCurrentLayer: no objects selected"])
    );
}

#[test]
fn copy_to_layer_copies_every_chosen_object_and_refuses_locked_targets() {
    let got = run(
        OP_COPY_TO_LAYER,
        0,
        0,
        &[(0, 0, 1), (1, 0, 0), (2, 0, 1)],
        &["child"],
    );
    assert_eq!(
        got,
        lines(&[
            "ok",
            "C\t0\t2",
            "C\t2\t2",
            "R\tCopyToLayer: 2 objects copied to layer Child"
        ])
    );
    // same layer as the source is a plain duplicate
    assert_eq!(
        run(OP_COPY_TO_LAYER, 0, 0, &[(0, 0, 1)], &["Default"])[1],
        "C\t0\t0"
    );
    // SetCurrent makes the target current; not when it already is
    assert!(run(
        OP_COPY_TO_LAYER,
        SET_CURRENT,
        0,
        &[(0, 0, 1)],
        &["\"Child\""]
    )
    .contains(&"K\t2".into()));
    assert!(
        !run(OP_COPY_TO_LAYER, SET_CURRENT, 2, &[(0, 0, 1)], &["Child"])
            .iter()
            .any(|l| l.starts_with('K'))
    );
    // target by picked object (SelectObject)
    assert_eq!(
        run(OP_COPY_TO_LAYER, 0, 0, &[(0, 0, 1), (3, 0, 2)], &[])[1],
        "C\t0\t3"
    );
    assert_eq!(
        run(OP_COPY_TO_LAYER, 0, 0, &[(0, 0, 1)], &["Locked"]),
        lines(&["refuse", "R\tCopyToLayer: layer Locked is locked"])
    );
    assert_eq!(
        run(OP_COPY_TO_LAYER, 0, 0, &[(0, 0, 1)], &["Nope"]),
        lines(&["refuse", "R\tCopyToLayer: there is no layer named \"Nope\""])
    );
}

#[test]
fn copy_to_new_layer_creates_it_and_copies_onto_it() {
    let got = run(
        OP_COPY_TO_LAYER,
        NEW_LAYER | SET_CURRENT,
        0,
        &[(1, 0, 1)],
        &["Fresh"],
    );
    assert_eq!(
        got,
        lines(&[
            "ok",
            "N\x09-1\tFresh",
            "C\t0\x09-1",
            "K\x09-1",
            "R\tCopyToLayer: 1 object copied to layer Fresh"
        ])
    );
    assert_eq!(
        run(OP_COPY_TO_LAYER, NEW_LAYER, 0, &[(1, 0, 1)], &["CHILD"])[0],
        "refuse"
    );
}

#[test]
fn match_layer_takes_the_picked_objects_layer_and_refuses_a_chosen_target() {
    let got = run(
        OP_MATCH_LAYER,
        0,
        0,
        &[(0, 0, 1), (5, 0, 2), (5, 0, 1), (1, 0, 1)],
        &[],
    );
    assert_eq!(
        got,
        lines(&[
            "ok",
            "M\t0\t5",
            "M\t3\t5",
            "R\tMatchLayer: 2 objects changed to layer Off (1 already there)"
        ])
    );
    assert_eq!(run(OP_MATCH_LAYER, 0, 0, &[(0, 0, 1)], &[])[0], "refuse");
}

#[test]
fn match_layer_target_inside_the_set_re_prompts() {
    // row 1 is both chosen and picked: a correctable answer, so the host asks again
    assert_eq!(
        run(OP_MATCH_LAYER, 0, 0, &[(0, 0, 1), (5, 0, 3)], &[]),
        lines(&[
            "retry",
            "R\tMatchLayer: the target object is one of the objects to change \
             -- pick an object on another layer"
        ])
    );
}

#[test]
fn set_layer_to_object_makes_the_picked_layer_current_even_when_off_or_locked() {
    assert_eq!(
        run(OP_SET_LAYER_TO_OBJECT, 0, 0, &[(0, 0, 0), (4, 0, 2)], &[]),
        lines(&["ok", "K\t4", "R\tSetLayerToObject: Locked is now current"])
    );
    assert_eq!(
        run(OP_SET_LAYER_TO_OBJECT, 0, 5, &[(5, 0, 2)], &[]),
        lines(&["ok", "R\tSetLayerToObject: Off is already current"])
    );
}

#[test]
fn one_layer_on_keeps_the_parent_chain_on_and_makes_it_current() {
    let got = run(OP_ONE_LAYER_ON, 0, 0, &[], &["Grandchild"]);
    // Parent, Child, Grandchild stay on; Default and Locked go off; Off stays off
    assert_eq!(
        got,
        lines(&[
            "ok",
            "V\t0\t0",
            "V\t4\t0",
            "K\t3",
            "R\tOneLayerOn: only Grandchild is on"
        ])
    );
    // the off layer is turned on when chosen (by picking an object on it)
    let got = run(OP_ONE_LAYER_ON, 0, 0, &[(5, 0, 2)], &[]);
    assert!(got.contains(&"V\t5\t1".into()) && got.contains(&"K\t5".into()));
    assert_eq!(run(OP_ONE_LAYER_ON, 0, 0, &[], &[])[0], "refuse");
}

#[test]
fn one_layer_off_turns_off_exactly_one_layer_and_refuses_the_current() {
    assert_eq!(
        run(OP_ONE_LAYER_OFF, 0, 0, &[(2, 0, 2)], &[]),
        lines(&["ok", "V\t2\t0", "R\tOneLayerOff: Child is off"])
    );
    assert_eq!(
        run(OP_ONE_LAYER_OFF, 0, 2, &[(2, 0, 2)], &[]),
        lines(&[
            "refuse",
            "R\tOneLayerOff: Child is the current layer and cannot be turned off"
        ])
    );
}

#[test]
fn dup_layer_copies_every_object_on_the_layer_onto_a_new_layer() {
    // rows 0 and 2 on Child (row 2 hidden+locked, still copied); row 1 elsewhere
    let got = run(
        OP_DUP_LAYER,
        0,
        0,
        &[(2, 0, 0), (1, 0, 0), (2, 3, 0)],
        &["Child"],
    );
    assert_eq!(
        got,
        lines(&[
            "ok",
            "N\t2\tChild 001",
            "C\t0\x09-1",
            "C\t2\x09-1",
            "R\tDupLayer: Child duplicated as Child 001 with 2 objects"
        ])
    );
    let got = run(
        OP_DUP_LAYER,
        SET_CURRENT,
        0,
        &[],
        &["Child", "Copy of child"],
    );
    assert_eq!(got[1], "N\t2\tCopy of child");
    assert!(got.contains(&"K\x09-1".into()));
    assert_eq!(
        run(OP_DUP_LAYER, 0, 0, &[], &["Child", "parent"]),
        lines(&[
            "retry",
            "R\tDupLayer: a layer named \"parent\" already exists -- type another name"
        ])
    );
    // an unknown source layer is not correctable at the name prompt: still a refusal
    assert_eq!(run(OP_DUP_LAYER, 0, 0, &[], &["Nope", "x"])[0], "refuse");
}

#[test]
fn dup_layer_default_name_skips_used_numbers() {
    let layers = vec![
        Layer {
            name: "A".into(),
            parent: None,
            on: true,
            locked: false,
        },
        Layer {
            name: "a 001".into(),
            parent: None,
            on: true,
            locked: false,
        },
    ];
    let request = Request {
        op: OP_DUP_LAYER,
        options: 0,
        current: 0,
        layers: &layers,
        objects: &[],
        typed: Some("A"),
    };
    assert_eq!(
        plan(&request).unwrap().new_layer,
        Some((Some(0), "A 002".into()))
    );
}

#[test]
fn sel_layer_number_selects_visible_unlocked_objects_by_table_index() {
    // index 2 is Child: row 0 yes, row 1 hidden, row 2 locked, row 3 other layer
    let got = run(
        OP_SEL_LAYER_NUMBER,
        0,
        0,
        &[(2, 0, 0), (2, 1, 0), (2, 2, 0), (3, 0, 0)],
        &["2"],
    );
    assert_eq!(
        got,
        lines(&[
            "ok",
            "S\t0",
            "R\tSelLayerNumber: 1 object selected on Child"
        ])
    );
    assert_eq!(
        run(OP_SEL_LAYER_NUMBER, 0, 0, &[], &["6"]),
        lines(&[
            "refuse",
            "R\tSelLayerNumber: there is no layer number 6 (numbers run 0 to 5)"
        ])
    );
    assert_eq!(run(OP_SEL_LAYER_NUMBER, 0, 0, &[], &["x"])[0], "refuse");
    let plan = plan(&Request {
        op: OP_SEL_LAYER_NUMBER,
        options: 0,
        current: 0,
        layers: &[Layer {
            name: "A".into(),
            parent: None,
            on: true,
            locked: false,
        }],
        objects: &[Object {
            layer: 0,
            hidden: false,
            locked: false,
            chosen: false,
            picked: false,
        }],
        typed: Some("0"),
    })
    .unwrap();
    assert!(!plan.changes(), "selection is not a document change");
}

#[test]
fn malformed_and_short_requests_write_nothing() {
    let mut out = [0u8; 8];
    for bad in [
        "",
        "9\t0\t0\nL\tA\x09-1\t1",                         // unknown op
        "1\t0\t1\nL\tA\x09-1\t1",                         // current out of range
        "1\t0\t0\nL\tA\t5\t1",                            // parent out of range
        "1\t0\t0\nL\tA\x09-1\t1\nO\t1\t0\t1",             // object layer out of range
        "1\t0\t0\nL\tA\x09-1\t1\nO\t0\t0\t2\nO\t0\t0\t2", // two picked
        "1\t0\t0\nL\tA\x09-1\t1\nX\t1",                   // unknown record
        "1\t4\t0\nL\tA\x09-1\t1",                         // unknown option bit
    ] {
        assert_eq!(raw(bad, &mut out), -(MALFORMED as isize), "{bad:?}");
    }
    assert_eq!(
        raw("1\t0\t0\nL\tA\x09-1\t1", &mut out),
        -(CAPACITY as isize)
    );
    assert_eq!(out, [0u8; 8]);
}

#[test]
fn a_current_layer_change_alone_is_a_document_change() {
    let layers = vec![
        Layer {
            name: "A".into(),
            parent: None,
            on: true,
            locked: false,
        },
        Layer {
            name: "B".into(),
            parent: None,
            on: true,
            locked: false,
        },
    ];
    let objects = [Object {
        layer: 1,
        hidden: false,
        locked: false,
        chosen: false,
        picked: true,
    }];
    let request = Request {
        op: OP_SET_LAYER_TO_OBJECT,
        options: 0,
        current: 0,
        layers: &layers,
        objects: &objects,
        typed: None,
    };
    let plan = plan(&request).unwrap();
    assert_eq!(plan.current, Some(Target::Existing(1)));
    assert!(
        plan.changes(),
        "making a layer current must record one Undo step"
    );
}
