// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS (owner decision 2026-12-29): at a free-text NAME prompt a typed single letter
//! or word is the NAME, never an option's activation letter; options there are chosen
//! by clicking, `Option=value`, or the full option word. Letters stay shortcuts at
//! every other prompt (`ui::tests::activation_letters_follow_the_resolver_...`).
use super::tests::{app, last, typed};
use super::*;

fn object_names(a: &App) -> Vec<String> {
    let d = &a.history.authority.as_ref().unwrap().doc;
    d.object_ids()
        .iter()
        .map(|id| d.object(*id).unwrap().attributes.name.clone())
        .collect()
}

fn transcript(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

/// SetObjectName: `A` names the object `A` (it used to toggle AppendCounter).
#[test]
fn setobjectname_takes_a_letter_as_the_name() {
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw4,2,0\n");
    a.scene.selected = vec![0];
    a.sync();
    typed(&mut a, "SetObjectName\n");
    assert_eq!(a.prompt(), "New object name ( AppendCounter=No ):");
    typed(&mut a, "A\n");
    assert_eq!(object_names(&a), vec!["A"], "{}", transcript(&a));
    // The full option word still toggles the option.
    a.scene.selected = vec![0];
    a.sync();
    typed(&mut a, "SetObjectName\nAppendCounter\n");
    assert_eq!(a.prompt(), "New object name ( AppendCounter=Yes ):");
}

/// -Layer: `R` (Rename's letter) and `C` (Current's) make layers named R and C.
#[test]
fn layer_takes_a_letter_as_the_name() {
    let mut a = app();
    for n in ["R", "C", "D"] {
        typed(&mut a, &format!("-Layer\n{n}\n"));
        assert!(
            transcript(&a).contains(&format!("Created layer '{n}'")),
            "{n}: {}",
            transcript(&a)
        );
    }
}

/// RemoveFromGroup: `C` at "Select group or type its name ( Copy )" is the group C.
#[test]
fn removefromgroup_takes_a_letter_as_the_group_name() {
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw4,2,0\nLine\nw0,5,0\nw4,5,0\n");
    a.scene.selected = vec![0, 1];
    a.sync();
    typed(&mut a, "AddToGroup\nC\n");
    assert!(
        transcript(&a).contains("Making a new group called \"C\"."),
        "{}",
        transcript(&a)
    );
    a.scene.selected.clear();
    a.sync();
    typed(&mut a, "RemoveFromGroup\nC\n");
    assert_eq!(
        a.prompt(),
        "Select objects to remove from group ( Copy=No ):",
        "{}",
        last(&a)
    );
}
