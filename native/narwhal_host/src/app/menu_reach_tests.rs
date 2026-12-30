// SPDX-License-Identifier: GPL-3.0-or-later
//! Every command the native host registers is reachable from the menubar: an enabled
//! menu row runs it, or `NOT_ON_MENUS` exempts it with a reason. A command only on the
//! command line is not done (features must be reachable in the app).
use super::tests::app;
use super::*;
use narwhal_host_chrome::content::MenuRow;
use std::collections::BTreeSet;

/// Registered keys deliberately without a menubar row, each with its reason.
const NOT_ON_MENUS: &[(&str, &str)] = &[];

fn enabled_commands(rows: &[MenuRow], out: &mut BTreeSet<String>) {
    for r in rows {
        match r {
            MenuRow::Item {
                command: Some(c),
                enabled: true,
                ..
            } => {
                out.insert(c.clone());
            }
            MenuRow::Submenu { rows, .. } => enabled_commands(rows, out),
            _ => {}
        }
    }
}

/// The registered keys no enabled menubar row runs and no exemption names.
pub(super) fn missing_from_menus(a: &App, exempt: &[(&str, &str)]) -> Vec<String> {
    let mut on_menus = BTreeSet::new();
    for (_, rows) in a.hud.chrome.as_ref().expect("chrome on").menus() {
        enabled_commands(rows, &mut on_menus);
    }
    registered(a)
        .into_iter()
        .filter(|k| !on_menus.contains(k))
        .filter(|k| !exempt.iter().any(|(e, _)| *e == k.as_str()))
        .collect()
}

/// The commands the host runs: its dispatch keys and the native catalog's host commands
/// (what `enable_chrome` registers, without the chrome-only UI actions).
fn registered(a: &App) -> BTreeSet<String> {
    a.runner
        .catalog()
        .entries()
        .iter()
        .filter(|e| {
            matches!(e.executor, Executor::Native(id)
                if crate::commands::NATIVE_HOST_COMMANDS.contains(&id))
        })
        .map(|e| e.key.clone())
        .chain(HOST_DISPATCH_KEYS.iter().map(|k| k.to_string()))
        .filter(|k| !HOST_CHROME_KEYS.contains(&k.as_str()))
        .collect()
}

#[test]
fn every_registered_command_is_on_a_menu() {
    let mut a = app();
    a.enable_chrome().unwrap();
    let missing = missing_from_menus(&a, NOT_ON_MENUS);
    assert!(
        missing.is_empty(),
        "{} registered commands have no menu row or exemption: {missing:?}",
        missing.len()
    );
    for (key, why) in NOT_ON_MENUS {
        assert!(registered(&a).contains(*key), "stale exemption {key}");
        assert!(!why.trim().is_empty(), "exemption {key} needs a reason");
    }
}
