// SPDX-License-Identifier: GPL-3.0-or-later
//! Behaviour parity batch: selection after structure commands, prompts and remembered
//! options, measured against the reference behaviour.
use super::tests::{app, last, typed};
use super::*;

fn esc(a: &mut App) {
    a.key(Key::Esc, 0, "");
}

fn two_lines(a: &mut App) {
    typed(a, "Line\n0,0,0\n3,0,0\n");
    typed(a, "Line\n0,1,0\n3,1,0\n");
}

fn groups(a: &App) -> usize {
    let auth = a.history.authority.as_ref().unwrap();
    auth.doc.objects().map(|o| o.attributes.groups.len()).sum()
}

/// UngroupAll with nothing selected asks for objects (MEASURED prompt), removes every
/// nesting level of the picked objects' groups, and leaves them unselected.
#[test]
fn ungroup_all_asks_for_objects_and_leaves_them_unselected() {
    let mut a = app();
    two_lines(&mut a);
    typed(&mut a, "SelAll\nGroup\nSelAll\nGroup\nSelNone\n");
    assert_eq!(groups(&a), 4, "two nested groups on two objects");
    typed(&mut a, "UngroupAll\n");
    assert_eq!(a.prompt(), "Select objects to ungroup:");
    let name = a.scene.doc.objects[0].id_string();
    typed(&mut a, &format!("{name}\n\n"));
    assert_eq!(groups(&a), 0, "{}", last(&a));
    assert!(
        a.scene.selected.is_empty(),
        "picked objects are not kept selected"
    );
    typed(&mut a, "Undo\n");
    assert_eq!(groups(&a), 4, "one Undo step");
}

/// Explode of one preselected polyline: the MEASURED message, and its parts selected;
/// picked at the prompt, the parts are not selected.
#[test]
fn explode_selects_the_parts_of_a_preselected_curve_only() {
    let mut a = app();
    typed(&mut a, "Polyline\n0,0,0\n1,0,0\n1,1,0\n\n");
    typed(&mut a, "SelAll\nExplode\n");
    assert_eq!(last(&a), "Exploded a curve into 2 segments.");
    assert_eq!(a.scene.doc.objects.len(), 2);
    assert_eq!(a.scene.selected, vec![0, 1], "parts selected");
    typed(&mut a, "Undo\nSelNone\nExplode\n");
    assert_eq!(a.prompt(), "Select objects to explode:");
    let name = a.scene.doc.objects[0].id_string();
    typed(&mut a, &format!("{name}\n\n"));
    assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(&a));
    assert!(a.scene.selected.is_empty(), "picked: parts not selected");
}

/// Rotate remembers Copy=Yes after a committed rotation; Scale keeps its own Copy=No.
#[test]
fn rotate_remembers_copy_and_scale_does_not_share_it() {
    let mut a = app();
    two_lines(&mut a);
    // Copy=Yes asks for another angle until Enter (c-par-b26).
    typed(&mut a, "SelAll\nRotate\nCopy=Yes\n0,0,0\n90\n\n");
    assert_eq!(a.scene.doc.objects.len(), 4, "{}", last(&a));
    typed(&mut a, "SelAll\nRotate\n");
    assert!(a.prompt().contains("Copy=Yes"), "{}", a.prompt());
    esc(&mut a);
    typed(&mut a, "SelAll\nScale\n");
    assert!(a.prompt().contains("Copy=No"), "{}", a.prompt());
    esc(&mut a);
}

/// BooleanIntersection with a preselected first set: the MEASURED second-set prompt;
/// Enter intersects the single set, and the result is NOT selected.
#[cfg(feature = "exact")]
#[test]
fn boolean_intersection_of_a_single_set_leaves_the_result_unselected() {
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n2,2,0\n2\nBox\n1,1,1\n3,3,0\n2\n");
    typed(&mut a, "SelAll\nBooleanIntersection\n");
    assert_eq!(
        a.prompt(),
        "Select second set of surfaces or polysurfaces. Press Enter to find the common \
         intersection of a single set ( DeleteInput=Yes ):"
    );
    typed(&mut a, "\n");
    assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
    assert!(a.scene.selected.is_empty(), "result not selected");
}

/// Trim and Split: the first prompt has no "Press Enter when done" (MEASURED).
#[test]
fn trim_and_split_first_prompts() {
    let mut a = app();
    typed(&mut a, "Trim\n");
    assert_eq!(
        a.prompt(),
        "Select cutting objects ( ExtendCuttingLines=No  ApparentIntersections=Yes  Line ):"
    );
    esc(&mut a);
    typed(&mut a, "Split\n");
    assert!(
        a.prompt().starts_with("Select objects to split ( "),
        "{}",
        a.prompt()
    );
    esc(&mut a);
    typed(&mut a, "Line\n0,0,0\n1,0,0\nSelAll\nScale\n0,0,0\n");
    assert!(
        a.prompt()
            .starts_with("Scale factor or first reference point <1> ("),
        "{}",
        a.prompt()
    );
}
