// SPDX-License-Identifier: GPL-3.0-or-later
//! No prompt stays silently pending behind another command. MEASURED on the owner's
//! desktop: a leftover AutoSave recovery file left the startup offer waiting behind the
//! welcome, so Box ran beside it and every later shortcut (Delete) said "busy". Each
//! waiting flag `busy()` reports is retired when a toolbar command starts.
use super::load_open_tests::scratch;
use super::tests::{four_views, last, typed};
use super::*;
use crate::keys::{self, Press};
use narwhal_host_document::autosave::{pending_recoveries, AutosaveSettings};
use std::time::{Duration, Instant};
use winit::keyboard::{Key as WKey, KeyCode, NamedKey};

/// An AutoSave recovery file a crashed session left behind.
fn leftover_recovery(tag: &str) -> AutosaveSettings {
    let dir = scratch(tag)
        .parent()
        .unwrap()
        .join(format!("autosave-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = AutosaveSettings::resolve(None, &dir, Some("0.000001"));
    let mut a = super::tests::app();
    a.autosave_settings = Some(settings.clone());
    a.autosave_tick(Instant::now()).unwrap();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    std::thread::sleep(Duration::from_millis(5));
    assert!(a.autosave_tick(Instant::now()).unwrap());
    a.autosave.as_mut().unwrap().2.wait().unwrap();
    drop(a);
    assert_eq!(pending_recoveries(&settings.folder).unwrap().len(), 1);
    settings
}

/// Click-selects the box (made at 0..4 x 0..4 x 0..4) in Top, presses Delete through
/// the window's key path and asserts it is gone.
fn select_and_delete(a: &mut App, what: &str) {
    a.scene.active = 0;
    a.scene.selected.clear();
    a.sync();
    let cam = a.scene.views[0].camera;
    let (x, y) = snap::project(&cam, [4.0, 2.0, 4.0]).unwrap();
    a.cursor(x, y);
    a.press_with(x, y, false, false);
    a.release(x, y);
    assert_eq!(
        a.scene.selected,
        vec![0],
        "{what}: box click-selected ({:?})",
        last(a)
    );
    assert_eq!(a.busy(), None, "{what}: nothing waits");
    let del = Press::new(WKey::Named(NamedKey::Delete), KeyCode::Delete);
    keys::press(a, &del);
    assert!(
        a.scene.doc.objects.is_empty(),
        "{what}: Delete did not delete ({:?})",
        last(a)
    );
}

#[test]
fn recovery_offer_at_startup_then_toolbar_box_select_and_delete() {
    let settings = leftover_recovery("e2e");
    let mut a = four_views();
    a.scene.active = 0;
    a.autosave_settings = Some(settings.clone());
    assert!(a.offer_recovery(&settings));
    // Something else wrote the line while the welcome covered it; the welcome closes and
    // the offer is shown again on the visible command line.
    a.hud.cmd.message("Welcome");
    let _ = a.welcome_closed();
    assert!(last(&a).contains("Reopen it? (Yes/No)"), "{}", last(&a));
    // The Box toolbar button.
    a.run_toolbar("Box", &[], false);
    assert!(
        a.hud.cmd.transcript().iter().any(|l| l
            .starts_with("Unsaved work from an earlier session was kept:")
            && l.ends_with("(1 recovery file(s)) -- Open it to continue")),
        "today's recovery notice: {:?}",
        a.hud.cmd.transcript()
    );
    typed(&mut a, "0,0,0\n4,4,0\n4\n");
    assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
    select_and_delete(&mut a, "recovery then Box");
    assert_eq!(
        pending_recoveries(&settings.folder).unwrap().len(),
        1,
        "the recovery file is kept"
    );
    std::fs::remove_dir_all(&settings.folder).ok();
}

#[test]
fn a_typed_command_moves_on_from_the_recovery_offer() {
    let settings = leftover_recovery("typed");
    let mut a = four_views();
    a.autosave_settings = Some(settings.clone());
    assert!(a.offer_recovery(&settings));
    typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
    assert_eq!(
        a.scene.doc.objects.len(),
        1,
        "Box ran, recovery not reopened"
    );
    select_and_delete(&mut a, "typed Box");
    std::fs::remove_dir_all(&settings.folder).ok();
}

#[test]
fn a_viewport_pick_moves_on_from_the_recovery_offer() {
    let settings = leftover_recovery("pick");
    let mut a = four_views();
    typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
    a.autosave_settings = Some(settings.clone());
    assert!(a.offer_recovery(&settings));
    select_and_delete(&mut a, "pick");
    std::fs::remove_dir_all(&settings.folder).ok();
}

/// Sets one waiting flag, starts Box from the toolbar, cancels it, then Delete must
/// delete a click-selected box.
fn toolbar_retires(what: &str, set: impl FnOnce(&mut App)) {
    let mut a = four_views();
    a.scene.active = 0;
    typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.scene.selected.clear();
    a.sync();
    set(&mut a);
    assert!(a.busy().is_some(), "{what}: the flag is waiting");
    a.run_toolbar("Box", &[], false);
    assert_eq!(a.runner.active_name(), Some("Box"), "{what}: Box started");
    a.key(Key::Esc, 0, "");
    assert_eq!(a.busy(), None, "{what}: still waiting after Box");
    select_and_delete(&mut a, what);
}

#[test]
fn toolbar_command_retires_doc_prompts() {
    toolbar_retires("doc_prompt Units", |a| typed(a, "Units\n"));
    toolbar_retires("doc_prompt States", |a| typed(a, "NamedSelections\n"));
    toolbar_retires("doc_prompt Unsaved", |a| typed(a, "New\n"));
}

#[test]
fn toolbar_command_retires_prop_prompt() {
    toolbar_retires("prop_prompt", |a| a.prop_prompt = Some("SetObjectName"));
}

#[test]
fn toolbar_command_retires_renaming() {
    toolbar_retires("renaming", |a| {
        a.renaming = Some(narwhal_host_document::Id::NIL)
    });
}

#[test]
fn toolbar_command_retires_inserting() {
    let file = scratch("leak-insert.3dm");
    narwhal_host_document::testing::write_fixture(&file).unwrap();
    toolbar_retires("inserting", |a| {
        a.begin_insert(file.clone()).unwrap();
    });
}

#[test]
fn toolbar_command_retires_picturing() {
    let file = scratch("leak-picture.png");
    std::fs::write(
        &file,
        crate::document::encode_png(2, 1, &[255, 0, 255, 255, 255, 0, 255, 255]).unwrap(),
    )
    .unwrap();
    toolbar_retires("picturing", |a| {
        a.begin_picture(file.clone()).unwrap();
    });
}

#[test]
fn toolbar_command_retires_picture_wait() {
    toolbar_retires("picture_wait", |a| a.picture_wait = true);
}

#[test]
fn toolbar_command_retires_annotating() {
    toolbar_retires("annotating", |a| {
        a.annotation_command("Leader").unwrap();
    });
}

#[test]
fn toolbar_command_retires_tooling() {
    toolbar_retires("tooling", |a| {
        a.tool_command("Distance").unwrap();
    });
}

#[test]
fn toolbar_command_retires_gum_typed() {
    toolbar_retires("gum_typed", |a| {
        a.gum_typed = Some((
            narwhal_host_gumball::Mode::Move,
            0,
            narwhal_host_gumball::Frame {
                origin: [0.0; 3],
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            },
        ))
    });
}

#[test]
fn toolbar_command_retires_gum_strength() {
    toolbar_retires("gum_strength", |a| a.gum_menu.strength_prompt = true);
}

#[test]
fn toolbar_command_retires_sel_rect_cmd() {
    toolbar_retires("sel_rect_cmd", |a| {
        a.sel_rect_cmd = Some((RectSelect::Window, None))
    });
}

#[test]
fn toolbar_command_retires_pick_for() {
    toolbar_retires("pick_for", |a| {
        a.pick_for = Some(("Move".into(), "Select objects to move"))
    });
}

/// The key log names which prompt holds a shortcut (`busy()`), not just "a prompt".
#[test]
fn busy_names_the_waiting_prompt() {
    let mut a = four_views();
    assert_eq!(a.busy(), None);
    a.picture_wait = true;
    assert_eq!(a.busy().as_deref(), Some("a prompt (picture_wait)"));
    a.picture_wait = false;
    a.pick_for = Some(("Move".into(), "Select objects to move"));
    assert_eq!(a.busy().as_deref(), Some("a prompt (pick_for)"));
}

/// MEASURED file_commands.recovery_notice / write_recovery: today names only the newest
/// recovery file, with the count of all of them, and prunes the folder to the kept number
/// (`autosave_keep`, default 10) when the next recovery copy is written -- never at
/// startup. The owner's real folder held 19.
#[test]
fn many_leftover_recoveries_offer_the_newest_with_the_count_then_prune_on_write() {
    let settings = leftover_recovery("many");
    let first = pending_recoveries(&settings.folder).unwrap().remove(0).file;
    let base = std::time::SystemTime::now() - Duration::from_secs(10_000);
    for k in 0..18u64 {
        let copy = settings.folder.join(format!("older-{k:02}.narwhal"));
        std::fs::copy(&first, &copy).unwrap();
        let f = std::fs::File::options().write(true).open(&copy).unwrap();
        f.set_modified(base + Duration::from_secs(k)).unwrap();
    }
    assert_eq!(pending_recoveries(&settings.folder).unwrap().len(), 19);
    let mut a = four_views();
    a.autosave_settings = Some(settings.clone());
    assert!(a.offer_recovery(&settings));
    a.run_toolbar("Box", &[], false);
    let notice = a
        .hud
        .cmd
        .transcript()
        .iter()
        .find(|l| l.starts_with("Unsaved work from an earlier session was kept:"))
        .cloned()
        .unwrap_or_default();
    assert!(
        notice.contains(&first.display().to_string()) && notice.contains("(19 recovery file(s))"),
        "{notice}"
    );
    a.key(Key::Esc, 0, "");
    assert_eq!(
        pending_recoveries(&settings.folder).unwrap().len(),
        19,
        "not pruned at startup"
    );
    // The next recovery copy prunes to the kept number.
    a.autosave_tick(Instant::now()).unwrap();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    std::thread::sleep(Duration::from_millis(5));
    assert!(a.autosave_tick(Instant::now()).unwrap());
    a.autosave.as_mut().unwrap().2.wait().unwrap();
    let left = pending_recoveries(&settings.folder).unwrap();
    assert_eq!(left.len(), settings.keep, "pruned to autosave_keep");
    assert!(
        left.iter().any(|r| r.file == first),
        "the newest leftover is kept"
    );
    a.shutdown();
    std::fs::remove_dir_all(&settings.folder).ok();
}
