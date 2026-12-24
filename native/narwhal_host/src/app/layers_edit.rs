// SPDX-License-Identifier: GPL-3.0-or-later
//! The Layers panel's own editing, as the Python app (`ui.py` layer_search_*,
//! layer_rename_*, layer_panel_press): the search field, the title row's "+" and
//! "...", and the in-place name editor (double-click a name; Enter accepts, Esc
//! cancels, Tab / Insert accept and create the next layer, editing ITS name).
//! The key routing and double-click timing are ui_core's (`layers_panel`).

use super::{App, Changed};
use narwhal_host_chrome::LayerEdit;
use narwhal_ui_core::layers_panel as lp;
use narwhal_ui_core::routing::Key;

/// The Python app's DOUBLE_CLICK_SECONDS.
const DOUBLE_CLICK_SECONDS: f64 = 0.5;

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

pub(super) fn now() -> f64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
        + 1.0
}

fn key_kind(key: Key, text: &str) -> (u32, Option<char>) {
    match key {
        Key::Ret | Key::NumpadEnter => (lp::KEY_ENTER, None),
        Key::Tab => (lp::KEY_TAB, None),
        Key::Insert => (lp::KEY_INSERT, None),
        Key::Esc => (lp::KEY_ESC, None),
        Key::BackSpace => (lp::KEY_BACK, None),
        Key::Del => (lp::KEY_DELETE, None),
        Key::Left => (lp::KEY_LEFT, None),
        Key::Right => (lp::KEY_RIGHT, None),
        Key::Home => (lp::KEY_HOME, None),
        Key::End => (lp::KEY_END, None),
        _ => match text.chars().next() {
            Some(c) if !c.is_control() => (lp::KEY_CHAR, Some(c)),
            _ => (lp::KEY_OTHER, None),
        },
    }
}

impl App {
    /// A key for the layer name editor or the search field (None: neither has it).
    pub(super) fn layers_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let (mut kind, ch) = key_kind(key, text);
        if mods & crate::camera::MOD_CTRL != 0 && key == Key::A {
            kind = lp::KEY_SELECT_ALL;
        }
        let st = &mut self.hud.chrome_state;
        if st.layer_edit.is_some() {
            let out = lp::rename_key_step(true, kind, false);
            return Some(match out.action {
                lp::KEY_ACTION_COMMIT => self.layer_rename_commit(false),
                lp::KEY_ACTION_COMMIT_AND_NEW => self.layer_rename_commit(true),
                lp::KEY_ACTION_CANCEL => {
                    self.hud.chrome_state.layer_edit = None;
                    redraw()
                }
                a => {
                    if let Some(e) = self.hud.chrome_state.layer_edit.as_mut() {
                        e.apply(a, ch);
                    }
                    redraw()
                }
            });
        }
        let out = lp::search_key_step(st.layer_search_focused, kind, false);
        match out.action {
            lp::KEY_ACTION_UNHANDLED => return None,
            lp::KEY_ACTION_BLUR => st.layer_search_focused = false,
            lp::KEY_ACTION_CLEAR_AND_BLUR => {
                st.layer_query.clear();
                st.layer_search_caret = None;
                st.layer_search_focused = false;
            }
            lp::KEY_ACTION_BACKSPACE
            | lp::KEY_ACTION_DELETE
            | lp::KEY_ACTION_MOVE_LEFT
            | lp::KEY_ACTION_MOVE_RIGHT
            | lp::KEY_ACTION_HOME
            | lp::KEY_ACTION_END
            | lp::KEY_ACTION_INSERT => st.layer_search_apply(out.action, ch),
            _ => {}
        }
        // The filter changed: back to the top of the (new) list.
        st.layers_scroll = 0;
        Some(redraw())
    }

    /// A left press on a layer name: a double press starts the in-place rename, a
    /// single one makes the layer current; a press while editing accepts the edit first.
    pub(super) fn layer_name_press(&mut self, row: u64) -> Changed {
        let editing = self.hud.chrome_state.layer_edit.is_some();
        let (t, last_row) = self.layer_click;
        let rows = self.hud.chrome_state.layers.len() as i64 + 1;
        let out = lp::press_step(
            row as i64,
            lp::COL_NAME,
            rows,
            lp::DEFAULT_COLUMN_COUNT as i64,
            now(),
            t,
            last_row,
            DOUBLE_CLICK_SECONDS,
            editing,
        );
        self.layer_click = (out.new_last_click_time, out.new_last_click_row);
        let mut changed = redraw();
        if out.flags & lp::PRESS_FLAG_COMMIT_RENAME_FIRST != 0 {
            changed = self.layer_rename_commit(false);
        }
        if out.action == lp::ACTION_BEGIN_RENAME {
            self.layer_rename_begin(row);
            return changed;
        }
        if let (Some(id), Some(a)) = (self.layer_of(row), self.history.authority.as_mut()) {
            let name = a.doc.layer(id).map(|l| l.name.clone()).unwrap_or_default();
            let done = a.set_current_layer(id);
            // MEASURED (today's _dispatch_layer_action): "Default is the current layer".
            return self.after_layer_edit(done.map(|_| format!("{name} is the current layer")));
        }
        changed
    }

    fn layer_rename_begin(&mut self, row: u64) {
        let st = &mut self.hud.chrome_state;
        if let Some(l) = st.layers.iter().find(|l| l.id == row) {
            st.layer_edit = Some(LayerEdit {
                row,
                text: l.name.clone(),
                all_selected: true,
                caret: None,
            });
            st.layer_search_focused = false;
        }
    }

    /// Accepts the in-place edit as ONE Undo step (an unchanged or empty name is
    /// no edit); with `and_new` also creates a new layer and edits ITS name.
    pub(super) fn layer_rename_commit(&mut self, and_new: bool) -> Changed {
        let Some(e) = self.hud.chrome_state.layer_edit.take() else {
            return redraw();
        };
        let mut msgs: Vec<String> = Vec::new();
        let mut result: Result<(), String> = Ok(());
        if let (Some(id), Some(a)) = (self.layer_of(e.row), self.history.authority.as_mut()) {
            let new = e.text.trim();
            let old = a.doc.layer(id).map(|l| l.name.clone()).unwrap_or_default();
            if !new.is_empty() && new != old {
                match a.rename_layer(id, new) {
                    // MEASURED today's layer_commands.rename_layer message.
                    Ok(()) => msgs.push(format!(
                        "Renamed layer {} to {}",
                        narwhal_command_core::text::repr(&old),
                        narwhal_command_core::text::repr(new)
                    )),
                    Err(err) => result = Err(err),
                }
            }
        }
        let mut fresh = None;
        if and_new && result.is_ok() {
            if let Some(a) = self.history.authority.as_mut() {
                match a.new_layer(narwhal_host_document::Id::NIL) {
                    Ok(n) => {
                        msgs.push(super::created_layer_message(&a.doc, n));
                        fresh = a.doc.layers().iter().position(|l| l.id == n);
                    }
                    Err(err) => result = Err(err),
                }
            }
        }
        let changed = self.after_layer_edit(result.map(|_| msgs.join("; ")));
        if let Some(k) = fresh {
            self.layer_rename_begin(k as u64 + 1);
        }
        changed
    }

    /// The title row's "+": a new top-level layer (ONE Undo step).
    pub(super) fn layer_title_new(&mut self) -> Changed {
        let Some(a) = self.history.authority.as_mut() else {
            return Changed::default();
        };
        let done = a
            .new_layer(narwhal_host_document::Id::NIL)
            .map(|n| super::created_layer_message(&a.doc, n));
        self.after_layer_edit(done)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{last, mono, typed};
    use super::super::App;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;
    use narwhal_host_chrome::Target;
    use narwhal_host_document as hd;

    const W: u32 = 1280;
    const H: u32 = 800;

    fn open(label: &str) -> (App, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("nw-layers-edit-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("layers.3dm");
        hd::testing::write_fixture(&src).unwrap();
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, H);
        a.width = W;
        a.enable_chrome().unwrap();
        a.resize(W, H);
        typed(&mut a, &format!("Open {}\n", src.display()));
        (a, dir)
    }

    /// Clicks the centre of a chrome target (as the window would deliver it).
    fn hit(a: &mut App, t: &Target) {
        a.hud.encode(W, H, &mut mono).unwrap();
        let q = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(t)
            .unwrap_or_else(|| panic!("{t:?} not drawn"));
        a.click((q[0] + q[2]) / 2.0, H as f64 - (q[1] + q[3]) / 2.0);
        a.hud.encode(W, H, &mut mono).unwrap();
    }

    fn names(a: &App) -> Vec<String> {
        let d = &a.history.authority.as_ref().unwrap().doc;
        d.layers().iter().map(|l| l.name.clone()).collect()
    }

    /// P-C2 + P-C3: the title "+" makes a layer, the title "..." opens the CURRENT
    /// layer's menu, and the search field filters the drawn rows (Esc clears it).
    #[test]
    fn title_buttons_and_search_field() {
        let (mut a, dir) = open("title");
        let n = names(&a).len();
        hit(&mut a, &Target::LayerNew);
        hit(&mut a, &Target::LayerNew);
        assert_eq!(names(&a).len(), n + 2, "{}", last(&a));
        let fresh = names(&a)[n + 1].clone();
        assert!(a.hud.choose_popup.is_none());
        hit(&mut a, &Target::LayerTitleMenu);
        let (_, rows) = a
            .hud
            .choose_popup
            .clone()
            .expect("the current layer's menu is open");
        assert_eq!(rows[0], "^Layer");
        let row = a
            .popup_actions
            .as_ref()
            .unwrap()
            .iter()
            .find_map(|x| match x {
                crate::app::ctxmenu::Action::Layer(r, _) => Some(*r),
                _ => None,
            });
        assert_eq!(row, a.hud.chrome_state.current_layer);
        a.close_popups();
        // Search: click the field, type the last layer's name -> only that row drawn.
        hit(&mut a, &Target::LayerSearch);
        assert!(a.hud.chrome_state.layer_search_focused);
        typed(&mut a, &fresh.to_uppercase());
        a.hud.encode(W, H, &mut mono).unwrap();
        let shown = a.hud.chrome_state.shown_layers();
        assert_eq!(shown.len(), 1, "{shown:?}");
        let row = a.hud.chrome_state.layers[shown[0]].id;
        assert_eq!(a.hud.chrome_state.layers[shown[0]].name, fresh);
        let frame = a.hud.chrome.as_ref().unwrap().frame();
        assert!(frame
            .rect_of(&Target::LayerCell { id: row, column: 0 })
            .is_some());
        assert!(
            frame
                .rect_of(&Target::LayerCell { id: 1, column: 0 })
                .is_none(),
            "filtered out"
        );
        // Typing did not reach the command line.
        assert_eq!(names(&a).len(), n + 2);
        // Esc clears and blurs.
        typed(&mut a, "\u{1b}");
        assert!(a.hud.chrome_state.layer_query.is_empty());
        assert!(!a.hud.chrome_state.layer_search_focused);
        assert_eq!(a.hud.chrome_state.shown_layers().len(), n + 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Edge hunt keys #6: the rename field is today's TextField -- Home / End /
    /// Left / Right move a caret (through the real winit key path) and Delete,
    /// BackSpace and typing act at it. Today: "Default", End, BackSpace x2, Home,
    /// Delete -> "efau".
    #[test]
    fn rename_field_caret_keys() {
        use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
        let (mut a, dir) = open("rename_caret");
        let name = Target::LayerCell { id: 1, column: 0 };
        hit(&mut a, &name);
        a.layer_click.0 = super::now();
        hit(&mut a, &name);
        let old = a.hud.chrome_state.layer_edit.clone().unwrap().text;
        let k = |a: &mut App, n: NamedKey, ctrl: bool| {
            let mut m = ModifiersState::empty();
            m.set(ModifiersState::CONTROL, ctrl);
            crate::keys::press_key(a, &WKey::Named(n), None, m, false, false);
        };
        k(&mut a, NamedKey::End, false);
        k(&mut a, NamedKey::Backspace, false);
        k(&mut a, NamedKey::Backspace, false);
        k(&mut a, NamedKey::Home, false);
        k(&mut a, NamedKey::Delete, false);
        let n = old.chars().count();
        let want: String = old.chars().skip(1).take(n - 3).collect();
        let e = a.hud.chrome_state.layer_edit.clone().unwrap();
        assert_eq!(e.text, want);
        assert_eq!(e.shown(), format!("|{want}"));
        // Right, then a typed letter goes in at the caret; End then types at the end.
        k(&mut a, NamedKey::ArrowRight, true);
        crate::keys::press_key(
            &mut a,
            &WKey::Character("Q".into()),
            Some("Q"),
            ModifiersState::empty(),
            false,
            false,
        );
        k(&mut a, NamedKey::End, false);
        crate::keys::press_key(
            &mut a,
            &WKey::Character("z".into()),
            Some("z"),
            ModifiersState::empty(),
            false,
            false,
        );
        let mut c = want.chars();
        let first = c.next().unwrap();
        let rest: String = c.collect();
        assert_eq!(
            a.hud.chrome_state.layer_edit.as_ref().unwrap().text,
            format!("{first}Q{rest}z")
        );
        typed(&mut a, "\u{1b}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The search field is a TextField like the rename editor: Home / End / Left /
    /// Right move a caret (through the real winit key path), Delete, BackSpace and
    /// typing act at it, and the drawn field shows the caret there.
    #[test]
    fn search_field_caret_keys() {
        use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
        let (mut a, dir) = open("search_caret");
        hit(&mut a, &Target::LayerSearch);
        assert!(a.hud.chrome_state.layer_search_focused);
        let k = |a: &mut App, n: NamedKey| {
            crate::keys::press_key(
                a,
                &WKey::Named(n),
                None,
                ModifiersState::empty(),
                false,
                false,
            );
        };
        let ch = |a: &mut App, c: &str| {
            crate::keys::press_key(
                a,
                &WKey::Character(c.into()),
                Some(c),
                ModifiersState::empty(),
                false,
                false,
            );
        };
        for c in ["a", "b", "c", "d"] {
            ch(&mut a, c);
        }
        k(&mut a, NamedKey::End);
        k(&mut a, NamedKey::Backspace);
        k(&mut a, NamedKey::Home);
        k(&mut a, NamedKey::Delete);
        assert_eq!(a.hud.chrome_state.layer_query, "bc");
        assert_eq!(a.hud.chrome_state.layer_search_edit().shown(), "|bc");
        k(&mut a, NamedKey::ArrowRight);
        ch(&mut a, "Q");
        assert_eq!(a.hud.chrome_state.layer_query, "bQc");
        k(&mut a, NamedKey::ArrowLeft);
        k(&mut a, NamedKey::ArrowLeft);
        ch(&mut a, "z");
        assert_eq!(a.hud.chrome_state.layer_query, "zbQc");
        k(&mut a, NamedKey::End);
        ch(&mut a, "y");
        assert_eq!(a.hud.chrome_state.layer_query, "zbQcy");
        // The drawn field shows the caret where it is.
        k(&mut a, NamedKey::Home);
        let bytes = a.hud.encode(W, H, &mut mono).unwrap();
        let needle = b"|zbQcy";
        assert!(
            bytes.windows(needle.len()).any(|w| w == needle),
            "caret drawn at Home"
        );
        // Esc clears the field and its caret.
        typed(&mut a, "\u{1b}");
        assert!(a.hud.chrome_state.layer_query.is_empty());
        assert_eq!(a.hud.chrome_state.layer_search_caret, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P-C4: double-click a name edits it in place, its text selected; Esc cancels;
    /// Tab accepts and starts editing a NEW layer; Enter accepts that.
    #[test]
    fn double_click_rename_in_place() {
        let (mut a, dir) = open("rename");
        let n = names(&a).len();
        let old = names(&a)[0].clone();
        let name = Target::LayerCell { id: 1, column: 0 };
        hit(&mut a, &name);
        assert!(
            a.hud.chrome_state.layer_edit.is_none(),
            "one press only sets current"
        );
        assert_eq!(a.layer_click.1, 1, "{:?} {}", a.layer_click, last(&a));
        // A second press 0.6 s later is two single clicks (no edit).
        a.layer_click.0 = super::now() - 0.6;
        hit(&mut a, &name);
        assert!(
            a.hud.chrome_state.layer_edit.is_none(),
            "too slow for a double-click"
        );
        // Within 0.5 s (a debug build's document refresh between the presses takes
        // longer than a hand does, so the first press's time is set to "just now").
        a.layer_click.0 = super::now();
        hit(&mut a, &name);
        let e = a
            .hud
            .chrome_state
            .layer_edit
            .clone()
            .expect("double-click edits");
        assert_eq!(
            (e.row, e.text.as_str(), e.all_selected),
            (1, old.as_str(), true)
        );
        // A real keyboard sends Shift before a capital (parity pair layers_ops: the
        // native edit appended): a modifier keeps the text selected.
        a.key(narwhal_ui_core::routing::Key::LeftShift, 0, "");
        typed(&mut a, "Walls");
        assert_eq!(
            a.hud.chrome_state.layer_edit.as_ref().unwrap().text,
            "Walls"
        );
        typed(&mut a, "\u{1b}");
        assert!(a.hud.chrome_state.layer_edit.is_none());
        assert_eq!(names(&a)[0], old, "Esc cancels");
        hit(&mut a, &name);
        a.layer_click.0 = super::now();
        hit(&mut a, &name);
        typed(&mut a, "Walls\t");
        assert_eq!(names(&a)[0], "Walls", "{}", last(&a));
        // MEASURED today (layer_commands.rename_layer via ui.py's rename commit).
        let said = format!("Renamed layer '{old}' to 'Walls'");
        assert!(
            a.hud.cmd.transcript().iter().any(|l| l.starts_with(&said)),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(names(&a).len(), n + 1, "Tab creates the next layer");
        let e = a
            .hud
            .chrome_state
            .layer_edit
            .clone()
            .expect("editing the new layer");
        assert_eq!(e.row as usize, n + 1);
        typed(&mut a, "Doors\n");
        assert!(a.hud.chrome_state.layer_edit.is_none());
        assert_eq!(names(&a)[n], "Doors");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod dropdown_tests {
    use super::super::tests::mono;
    use super::super::App;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;
    use narwhal_host_chrome::{DockTab, Target};

    /// P-F5 / P-E2: the category box drops down every category; a row is chosen
    /// directly (no cycling); a press elsewhere closes the list unchanged.
    #[test]
    fn category_dropdowns_choose_directly() {
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        let click = |a: &mut App, t: Target| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let r = a.hud.chrome.as_ref().unwrap().frame().rect_of(&t);
            let r = r.unwrap_or_else(|| panic!("{t:?} not drawn"));
            a.click((r[0] + r[2]) / 2.0, h as f64 - (r[1] + r[3]) / 2.0);
        };
        a.show_dock(DockTab::BugReport);
        assert_eq!(a.hud.chrome_state.report.category, 0);
        click(&mut a, Target::ReportCategory);
        assert!(a.hud.chrome_state.dropdown_open);
        click(&mut a, Target::DropdownItem(3));
        assert!(!a.hud.chrome_state.dropdown_open);
        assert_eq!(
            a.hud.chrome_state.report.category_key(),
            "missing",
            "chosen directly"
        );
        click(&mut a, Target::ReportCategory);
        a.hud.encode(w, h, &mut mono).unwrap();
        for k in 0..4 {
            assert!(a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&Target::DropdownItem(k))
                .is_some());
        }
        click(&mut a, Target::ReportText);
        assert!(
            !a.hud.chrome_state.dropdown_open,
            "a press elsewhere closes it"
        );
        assert_eq!(a.hud.chrome_state.report.category_key(), "missing");
        // Library: All + each category; row 0 is All.
        a.show_dock(DockTab::Library);
        let lib = &mut a.hud.chrome_state.library;
        lib.categories = (0..20)
            .map(|k| (format!("c{k}"), format!("Cat {k}")))
            .collect();
        lib.category = Some(5);
        click(&mut a, Target::LibraryCategory);
        a.hud.encode(w, h, &mut mono).unwrap();
        let f = a.hud.chrome.as_ref().unwrap().frame();
        assert!(
            f.rect_of(&Target::DropdownItem(20)).is_some(),
            "the twentieth category is reachable"
        );
        click(&mut a, Target::DropdownItem(0));
        assert_eq!(a.hud.chrome_state.library.category, None, "All");
    }
}
