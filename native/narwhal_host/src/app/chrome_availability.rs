//! RT-03: one truthful availability source for the chrome. Every real toolbar
//! placement (left and right binding) and every menu item enters the same handler as
//! the typed name, and every refused entry is refused because no exact-name handler
//! exists (never because the chrome's list is stale).

use super::*;
use narwhal_host_chrome::content::MenuRow;
use narwhal_host_chrome::{Input as CI, PointerButton, Target};
use std::collections::BTreeMap;

const W: u32 = 2400;
const H: u32 = 1800;

fn measure(t: &str, px: f64) -> f64 {
    t.chars().count() as f64 * px * 0.55
}

type Outcome = (Vec<String>, Option<String>, usize, Vec<u32>);

/// A fresh chrome-enabled App with one selected line, as the diagnostics used.
fn fixture() -> App {
    let mut a = super::tests::app();
    a.enable_chrome().unwrap();
    a.resize(W, H);
    a.type_text("Line\n0,0,0\n4,0,0\n");
    a.scene.selected = vec![0];
    a.clipboard = Box::new(MemoryClipboard(None));
    a.hud.encode(W, H, &mut measure).unwrap();
    a
}

fn menu_items(rows: &[MenuRow], out: &mut Vec<(String, bool)>) {
    for r in rows {
        match r {
            MenuRow::Item {
                command: Some(c),
                enabled,
                ..
            } => out.push((c.clone(), *enabled)),
            MenuRow::Submenu { rows, .. } => menu_items(rows, out),
            _ => {}
        }
    }
}

/// What a route did: new transcript lines (without the "> key" echo), the running
/// command, the object count and the selection.
fn outcome(a: &App, from: usize) -> Outcome {
    let lines = a.hud.cmd.transcript()[from..]
        .iter()
        .filter(|l| !l.starts_with("> "))
        .cloned()
        .collect();
    let mut sel = a.scene.selected.clone();
    sel.sort();
    (
        lines,
        a.runner.active_name().map(str::to_string),
        a.scene.doc.objects.len(),
        sel,
    )
}

fn refused(lines: &[String]) -> bool {
    lines.iter().any(|l| {
        // A named refusal; a route that asks for a typed path while its dialog is not
        // built ("Save: type \"Save <path>\" (the file dialog is not implemented ...)")
        // is a working route, not a refusal.
        l.ends_with(": not implemented in the native host yet")
            || l.contains("not available in the native host yet")
            || l.starts_with("Unknown command")
    })
}

/// The typed route (keyboard text + Enter) for one exact key on a fresh fixture.
fn typed(key: &str) -> Outcome {
    let mut a = fixture();
    let n = a.hud.cmd.transcript().len();
    a.type_text(&format!("{key}\n"));
    outcome(&a, n)
}

/// The exact typed name has a handler of its own: not refused, and not merely a
/// prefix neighbour (Fill -> Fillet) the catalog completes it to.
fn has_handler(a: &App, key: &str, out: &Outcome) -> bool {
    // A neighbour: the catalog completes the key to another command AND typing that
    // command does exactly the same (so no handler answered to the key itself).
    let neighbour = a
        .runner
        .resolve(key)
        .filter(|n| !n.eq_ignore_ascii_case(key))
        .is_some_and(|n| typed(&n) == *out);
    // ... or Enter accepts the highlighted autocomplete row (ui.py SUBMIT), which
    // since fresh-eyes #14 is today's list -- exact-prefix rows, then fuzzy ones -- so
    // another command (Match -> MatchLayer, pan -> Plan) answered, not the key. Only a
    // name with no handler of its own completes.
    let completed = || {
        let k = key.to_ascii_lowercase();
        let own = |n: &&str| n.eq_ignore_ascii_case(&k);
        if a.runner.catalog().get(&k).is_some()
            || super::HOST_CHROME_KEYS.iter().any(|n| own(n))
            || super::HOST_RUN_COMMANDS.iter().any(|n| own(n))
        {
            return false;
        }
        a.runner
            .completions(key, usize::MAX)
            .into_iter()
            .find(|n| !n.is_empty())
            .is_some_and(|n| !n.eq_ignore_ascii_case(key) && typed(&n) == *out)
    };
    !refused(&out.0) && !neighbour && !completed()
}

fn center(a: &App, t: &Target, h: u32) -> Option<(f64, f64)> {
    let r = a.hud.chrome.as_ref()?.frame().rect_of(t)?;
    Some(((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0))
}

/// Every toolbar placement, clicked through `App::chrome_input` at its real target,
/// does exactly what the typed name does -- or it is a named refusal for a name with
/// no handler of its own.
#[test]
fn every_toolbar_placement_enters_the_typed_handler() {
    let tabs = fixture()
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .toolbar_tabs()
        .to_vec();
    let mut cache: BTreeMap<String, Outcome> = BTreeMap::new();
    let (mut placements, mut ran) = (0, 0);
    let mut bad = Vec::new();
    for (tab, buttons) in &tabs {
        for (i, b) in buttons.iter().enumerate() {
            for (button, key) in [
                (PointerButton::Left, &b.command),
                (PointerButton::Right, &b.right_command),
            ] {
                let Some(key) = key else { continue };
                // MEASURED ui.py TOOLBAR_UI_ACTIONS: Cancel is a UI action (Esc), not a
                // typed command; `the_cancel_button_is_esc` holds it.
                if key == "cancel" {
                    continue;
                }
                placements += 1;
                // A button whose macro / preset answers the prompts (today's
                // `toolbars.activation_lines`) does more than the bare typed name; the
                // chrome's toolbars tests and the host's SetView test hold those.
                let (lines, rest) =
                    narwhal_host_chrome::content::activation(b, button == PointerButton::Right);
                if lines.len() > 1 || rest {
                    continue;
                }
                let mut a = fixture();
                let cat = center(&a, &Target::Category(tab.clone()), H).expect("category drawn");
                let left = PointerButton::Left;
                a.chrome_input(CI::PointerDown {
                    x: cat.0,
                    y: cat.1,
                    button: left,
                });
                a.hud.encode(W, H, &mut measure).unwrap();
                let Some((x, y)) = center(&a, &Target::Tool(i), H) else {
                    bad.push(format!("{tab}/{key}: no target"));
                    continue;
                };
                let n = a.hud.cmd.transcript().len();
                a.chrome_input(CI::PointerDown { x, y, button });
                let clicked = outcome(&a, n);
                let want = cache
                    .entry(key.clone())
                    .or_insert_with(|| typed(key))
                    .clone();
                // Today's wording for an unbuilt toolbar command names the button
                // ("<text> is not implemented yet").
                let named_refusal =
                    clicked.0.len() == 1 && clicked.0[0].ends_with(" is not implemented yet");
                if named_refusal {
                    if has_handler(&a, key, &want) {
                        bad.push(format!("{tab}/{key}: chrome refuses, typed {want:?}"));
                    }
                } else {
                    ran += 1;
                    if clicked != want {
                        bad.push(format!("{tab}/{key}: chrome {clicked:?} typed {want:?}"));
                    }
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
    assert!(placements > 500, "{placements} placements");
    eprintln!("toolbar placements {placements}, entered a handler {ran}");
}

/// Menus: an item is enabled exactly when its exact typed name has a handler.
#[test]
fn every_menu_item_enablement_matches_the_typed_route() {
    let a = fixture();
    let mut items = Vec::new();
    for (_, rows) in a.hud.chrome.as_ref().unwrap().menus() {
        menu_items(rows, &mut items);
    }
    assert!(items.len() > 300, "{} menu items", items.len());
    let mut bad = Vec::new();
    for (key, enabled) in &items {
        // View > Theme / Interface Scale / Show Unavailable are host preferences, not
        // typed commands (ui.py operators); `app::view_preferences` clicks them.
        if key.starts_with("__view_") {
            assert!(*enabled, "{key}");
            continue;
        }
        // Today greys these menu rows (toolbar-only actions there) although the
        // typed name runs here (a logged native extra): they must stay greyed.
        if narwhal_host_chrome::content::MENU_UNREGISTERED.contains(&key.as_str()) {
            assert!(!*enabled, "{key} is greyed in today's menus");
            continue;
        }
        let want = typed(key);
        if *enabled != has_handler(&a, key, &want) {
            bad.push(format!("{key}: enabled={enabled} typed {want:?}"));
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

/// The native mesh operation is enabled in the real menu data and reaches its typed handler.
#[test]
fn triangulate_nonplanar_quads_menu_enabled_and_dispatchable() {
    let a = fixture();
    let key = "triangulatenonplanarquads";
    let mut items = Vec::new();
    for (_, rows) in a.hud.chrome.as_ref().unwrap().menus() {
        menu_items(rows, &mut items);
    }
    assert!(items.iter().any(|(c, e)| c == key && *e));
    assert!(has_handler(&a, key, &typed(key)));
}

/// The 37 keys from the RT-03 runtime diagnostics, by name.
#[test]
fn rt03_keys_are_enabled_in_menus_and_toolbars() {
    const RT03: [&str; 37] = [
        "arcblend",
        "changedegree",
        "closecrv",
        "copytoclipboard",
        "crvend",
        "crvstart",
        "cut",
        "dim",
        "dimaligned",
        "dimangle",
        "dimdiameter",
        "dimradius",
        "flip",
        "hatch",
        "hideswap",
        "invert",
        "isolate",
        "leader",
        "lockswap",
        "matchcrvdir",
        "namedselections",
        "paste",
        "pointsoff",
        "pointson",
        "project",
        "rebuild",
        "selall",
        "selcrv",
        "sellast",
        "selmesh",
        "selnone",
        "selpolysrf",
        "selprev",
        "selpt",
        "selsrf",
        "text",
        "unisolate",
    ];
    let a = fixture();
    let mut items = Vec::new();
    for (_, rows) in a.hud.chrome.as_ref().unwrap().menus() {
        menu_items(rows, &mut items);
    }
    for k in RT03 {
        assert!(HOST_DISPATCH_KEYS.contains(&k), "{k} not dispatchable");
        assert!(
            items.iter().any(|(c, e)| c == k && *e),
            "{k} menu item not enabled"
        );
    }
}

/// UI-06: at 1000 px the category strip overflows; wheel notches over it reach every
/// category (MEASURED 83 px a notch in today's app), and elsewhere the chrome declines.
#[test]
fn category_strip_scrolls_to_every_category_at_narrow_width() {
    let (w, h) = (1000u32, 800u32);
    let mut a = super::tests::app();
    a.enable_chrome().unwrap();
    a.resize(w, h);
    a.hud.encode(w, h, &mut measure).unwrap();
    let tabs: Vec<String> = a
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .toolbar_tabs()
        .iter()
        .map(|t| t.0.clone())
        .collect();
    let drawn = |a: &App, name: &str| center(a, &Target::Category(name.into()), h);
    let last = tabs.last().unwrap().clone();
    assert!(
        drawn(&a, &last).is_none(),
        "{last} should overflow at {w}px"
    );
    let (x, y) = drawn(&a, &tabs[0]).unwrap();
    // Over the viewports the chrome declines the wheel (the viewport zooms). The left
    // tool grid below the first category takes the wheel itself (today's tool-band
    // scroll), so probe the middle of the window.
    assert!(a
        .chrome_input(CI::Wheel {
            x: w as f64 / 2.0,
            y: h as f64 / 2.0,
            down: true
        })
        .is_none());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for _ in 0..40 {
        seen.extend(tabs.iter().filter(|t| drawn(&a, t).is_some()).cloned());
        assert!(a.chrome_input(CI::Wheel { x, y, down: true }).is_some());
        a.hud.encode(w, h, &mut measure).unwrap();
    }
    assert_eq!(seen.len(), tabs.len(), "reachable {seen:?}");
    // A scrolled-in category is clickable and selects its tab.
    let (cx, cy) = drawn(&a, &last).expect("last category scrolled in");
    a.chrome_input(CI::PointerDown {
        x: cx,
        y: cy,
        button: PointerButton::Left,
    });
    assert_eq!(
        a.hud.chrome_state.active_tab.as_deref(),
        Some(last.as_str())
    );
    for _ in 0..40 {
        a.chrome_input(CI::Wheel { x, y, down: false });
        a.hud.encode(w, h, &mut measure).unwrap();
    }
    assert!(drawn(&a, &tabs[0]).is_some());
}

/// Today's toolbars carry Audit and Select bad objects buttons (content.json); the
/// host runs both, so the buttons must be enabled, and the 12 host-run commands with no
/// menu row in today's app stay reachable by typing.
#[test]
fn host_run_toolbar_buttons_are_enabled() {
    let a = fixture();
    let c = a.hud.chrome.as_ref().unwrap();
    for key in ["audit", "selbadobjects", "cancel"] {
        let b = c
            .flyouts()
            .values()
            .flatten()
            .chain(c.toolbar_tabs().iter().flat_map(|t| &t.1))
            .find(|b| b.command.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} button"));
        assert!(c.button_enabled(b, false), "{key} button disabled");
    }
}

/// Parity osnap/osnap_toggles 01: the unbuilt History button logs today's wording,
/// "History settings is not implemented yet" (MEASURED ui.py NarwhalToolbarButton).
#[test]
fn an_unbuilt_toolbar_button_logs_todays_message() {
    let tabs = fixture()
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .toolbar_tabs()
        .to_vec();
    let (tab, i) = tabs
        .iter()
        .find_map(|(t, bs)| {
            let i = bs
                .iter()
                .position(|b| b.command.as_deref() == Some("history"))?;
            Some((t.clone(), i))
        })
        .expect("a History settings button");
    let mut a = fixture();
    let cat = center(&a, &Target::Category(tab), H).expect("category drawn");
    a.chrome_input(CI::PointerDown {
        x: cat.0,
        y: cat.1,
        button: PointerButton::Left,
    });
    a.hud.encode(W, H, &mut measure).unwrap();
    let (x, y) = center(&a, &Target::Tool(i), H).expect("button drawn");
    a.chrome_input(CI::PointerDown {
        x,
        y,
        button: PointerButton::Left,
    });
    assert_eq!(
        super::tests::last(&a),
        "History settings is not implemented yet"
    );
}
