//! SPDX-License-Identifier: GPL-3.0-or-later
//! LayerBook (#1546): pages through the layers that have objects, one at a time.
//!
//! A page is only a filter on what is displayed (`Authority::page`). The layers of the
//! document are never touched, so there is no Undo step, the document is not modified, and
//! a save or an autosave while the command runs writes the layers as they are.
//!
//! OURS: a page shows its layer also when that layer or a parent is off; objects hidden by
//! themselves stay hidden. The pages are counted anew at every turn, so an edit from
//! elsewhere (the AI link) is followed. While text is typed the arrow keys move in it.
use super::*;
use narwhal_ui_core::routing::Key;

const NAME: &str = "LayerBook";

pub(super) const PROMPT: &str = "Page through the layers. Press Enter when done:";

pub(super) fn options() -> Vec<String> {
    ["Next", "Previous", "First", "Last"]
        .map(String::from)
        .into()
}

/// The layers that have objects, in the order of the Layers panel.
fn pages(doc: &hd::Document) -> Vec<hd::Id> {
    let used: std::collections::HashSet<hd::Id> = doc
        .objects()
        .filter(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
        .map(|o| o.attributes.layer)
        .collect();
    crate::authority::layer_tree(doc)
        .into_iter()
        .map(|(k, _)| doc.layers()[k].id)
        .filter(|id| used.contains(id))
        .collect()
}

/// The page `option` leads to from page `at` of `n`; `None`: the page shown is gone.
fn turned(option: &str, at: Option<usize>, n: usize) -> usize {
    match (option, at) {
        ("Next", Some(k)) => (k + 1) % n,
        ("Previous", Some(k)) => (k + n - 1) % n,
        ("Last", _) | ("Previous", None) => n - 1,
        _ => 0,
    }
}

impl App {
    /// Displays only the objects on `page` (`None`: as the layers say). Objects that stay on
    /// screen stay selected.
    fn layer_book_show(&mut self, page: Option<hd::Id>) -> Result<(), String> {
        let ids = self.scene.selected_ids();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let before = std::mem::replace(&mut a.page, page);
        if let Err(e) = self.history.refresh_all(&mut self.scene.doc) {
            if let Some(a) = self.history.authority.as_mut() {
                a.page = before;
            }
            return Err(e);
        }
        self.scene.rebuild();
        self.scene.reselect(&ids);
        let shown: std::collections::HashSet<[u8; 16]> =
            self.scene.doc.objects.iter().map(|o| o.id).collect();
        self.sel_points.retain(|(id, _)| shown.contains(id));
        Ok(())
    }

    /// Turns to a page and reports it. Without a page to show the command ends.
    pub(super) fn layer_book_turn(&mut self, option: &str) -> Changed {
        let Some(a) = self.history.authority.as_ref() else {
            return self.curve_tool_end(format!("{NAME}: no document"), false);
        };
        let pages = pages(&a.doc);
        if pages.is_empty() {
            return self.curve_tool_end(format!("{NAME}: the document has no objects"), false);
        }
        let at = pages.iter().position(|p| Some(*p) == a.page);
        let k = turned(option, at, pages.len());
        let name = a.doc.layer_full_path(pages[k]).unwrap_or_default();
        if let Err(e) = self.layer_book_show(Some(pages[k])) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let hidden = match self.scene.doc.objects.is_empty() {
            true => "; none of its objects can be shown",
            false => "",
        };
        let msg = format!(
            "{NAME}: layer \"{name}\", {} of {}{hidden}",
            k + 1,
            pages.len()
        );
        let c = self.curve_tool_say(msg, false);
        self.sync();
        Changed { upload: true, ..c }
    }

    /// The command ends, in whatever way: everything is displayed as the layers say.
    pub(super) fn layer_book_close(&mut self) -> bool {
        let paged = |a: &crate::authority::Authority| a.page.is_some();
        if !self.history.authority.as_ref().is_some_and(paged) {
            return false;
        }
        if let Err(e) = self.layer_book_show(None) {
            self.hud.cmd.message(format!("{NAME}: {e}"));
        }
        true
    }

    pub(super) fn layer_book_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_end(format!("{NAME}: the layers are shown as before"), false);
        }
        match match_option(text, &options()) {
            Some((o, None)) => self.layer_book_turn(&o),
            _ => self.curve_tool_say(
                format!("{NAME}: type Next, Previous, First or Last, or press Enter"),
                false,
            ),
        }
    }

    /// The Right and Left arrow keys turn the page.
    pub(in crate::app) fn layer_book_key(&mut self, key: Key, mods: u32) -> Option<Changed> {
        let running = self.crv_tool.as_ref()?.kind == Kind::LayerBook;
        let typing = !self.hud.cmd.text().is_empty() || !self.hud.cmd.preedit().is_empty();
        if !running || typing || mods != 0 {
            return None;
        }
        match key {
            Key::Right => Some(self.layer_book_turn("Next")),
            Key::Left => Some(self.layer_book_turn("Previous")),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap()
    }

    /// The names of the layers whose objects are displayed.
    fn on(a: &App) -> Vec<String> {
        let mut v: Vec<String> = (a.scene.doc.objects.iter())
            .map(|o| doc(a).object(hd::Id(o.id)).unwrap().attributes.layer)
            .map(|l| doc(a).layer(l).unwrap().name.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    }

    fn flags(d: &hd::Document) -> Vec<(String, bool, bool)> {
        (d.layers().iter())
            .map(|l| (l.name.clone(), l.visible, l.locked))
            .collect()
    }

    /// Layers A, B (empty), C and C::D below the first one, which has no objects either:
    /// two lines on A, one on C and one on D. The Layers panel lists D below C, though the
    /// document has it before C.
    fn book() -> App {
        let mut a = app();
        typed(
            &mut a,
            "Line\n0,0,0\n1,0,0\nLine\n0,1,0\n1,1,0\nLine\n0,2,0\n1,2,0\nLine\n0,3,0\n1,3,0\n",
        );
        let auth = a.history.authority.as_mut().unwrap();
        let ids = auth.doc.object_ids().to_vec();
        let base = auth.doc.layers()[0].clone();
        let [la, lb, lc, ld] = [1u8, 2, 3, 4].map(|k| hd::Id([k; 16]));
        auth.step("Layers", |t| {
            for (id, name) in [(la, "A"), (ld, "D"), (lb, "B"), (lc, "C")] {
                t.add_layer(hd::Layer {
                    id,
                    name: name.into(),
                    ..base.clone()
                })?;
            }
            let mut d = t.document().layer(ld).expect("added").clone();
            d.parent = lc;
            t.set_layer(d)?;
            for (o, l) in ids.iter().zip([la, la, lc, ld]) {
                t.set_object_layer(*o, l)?;
            }
            Ok(())
        })
        .unwrap();
        a.refresh_display().unwrap();
        a
    }

    fn set(a: &mut App, name: &str, visible: bool, locked: bool) {
        let auth = a.history.authority.as_mut().unwrap();
        let id = auth
            .doc
            .layers()
            .iter()
            .find(|l| l.name == name)
            .unwrap()
            .id;
        auth.set_layer_flags(id, Some(visible), Some(locked))
            .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
    }

    /// Acceptance 1: A, C, D and A again; the empty layers have no page.
    #[test]
    fn layer_book_visits_the_layers_with_objects() {
        let mut a = book();
        typed(&mut a, "LayerBook\n");
        assert_eq!(last(&a), "LayerBook: layer \"A\", 1 of 3");
        assert_eq!(
            a.prompt(),
            "Page through the layers. Press Enter when done ( Next  Previous  First  Last ):"
        );
        assert_eq!((on(&a), a.scene.doc.objects.len()), (vec!["A".into()], 2));
        for (say, name, k) in [
            ("Next", "C", 2),
            ("n", "C::D", 3),
            ("Next", "A", 1),
            ("Previous", "C::D", 3),
            ("Previous", "C", 2),
            ("Last", "C::D", 3),
            ("First", "A", 1),
        ] {
            typed(&mut a, &format!("{say}\n"));
            assert_eq!(last(&a), format!("LayerBook: layer \"{name}\", {k} of 3"));
            assert_eq!(on(&a), [name.rsplit("::").next().unwrap()], "{say}");
        }
        for bad in ["5", "Next=2"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(last(&a).contains("type Next, Previous"), "{}", last(&a));
        }
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// The arrow keys do the same, except in typed text.
    #[test]
    fn layer_book_turns_with_the_arrow_keys() {
        let mut a = book();
        typed(&mut a, "LayerBook\n");
        let c = a.key(Key::Right, 0, "");
        assert!(c.redraw && c.upload);
        assert_eq!(on(&a), ["C"]);
        a.key(Key::Left, 0, "");
        assert_eq!(on(&a), ["A"]);
        a.key(Key::Left, 0, "");
        assert_eq!(on(&a), ["D"]);
        typed(&mut a, "La");
        a.key(Key::Left, 0, "");
        assert_eq!((on(&a), a.hud.cmd.text()), (vec!["D".into()], "La".into()));
        a.key(Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 4);
        // Without the command the keys turn nothing.
        a.key(Key::Right, 0, "");
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// Acceptance 2: every saved state, the current layer, the Undo history and the modified
    /// flag stay, after Enter and after Esc. A page shows a layer whose parent is off, and a
    /// locked layer stays locked on its page.
    #[test]
    fn layer_book_leaves_the_document_alone() {
        let dir = std::env::temp_dir().join(format!("nw_layer_book_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for esc in [false, true] {
            let mut a = book();
            set(&mut a, "C", false, false);
            set(&mut a, "D", true, true);
            let auth = a.history.authority.as_mut().unwrap();
            auth.doc.save_3dm(&dir.join("flags.3dm")).unwrap();
            let before = (
                flags(doc(&a)),
                doc(&a).current_layer(),
                doc(&a).undo_count(),
                doc(&a).is_modified(),
            );
            assert!(!before.3);
            assert_eq!(on(&a), ["A"]);
            typed(&mut a, "LayerBook\nNext\n");
            assert_eq!(on(&a), ["C"]);
            typed(&mut a, "Next\n");
            assert_eq!(on(&a), ["D"]);
            assert_eq!(a.scene.doc.locked.len(), 1);
            match esc {
                true => drop(a.key(Key::Esc, 0, "")),
                false => typed(&mut a, "\n"),
            }
            assert!(a.crv_tool.is_none());
            assert_eq!(on(&a), ["A"]);
            let after = (
                flags(doc(&a)),
                doc(&a).current_layer(),
                doc(&a).undo_count(),
                doc(&a).is_modified(),
            );
            assert_eq!(after, before);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Acceptance 3: a save and an autosave on a page write the layers as they are.
    #[test]
    fn layer_book_saves_the_original_visibility() {
        use narwhal_host_document::autosave::{pending_recoveries, AutosaveSettings};
        let dir = std::env::temp_dir().join(format!("nw_layer_book_s_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut a = book();
        let settings = AutosaveSettings::resolve(None, &dir, Some("0.000001"));
        a.autosave_settings = Some(settings.clone());
        a.autosave_tick(std::time::Instant::now()).unwrap();
        set(&mut a, "C", false, false);
        let want = flags(doc(&a));
        typed(&mut a, "LayerBook\nLast\n");
        assert_eq!(on(&a), ["D"]);
        let later = std::time::Instant::now() + std::time::Duration::from_secs(1);
        assert!(a.autosave_tick(later).unwrap());
        a.autosave.as_mut().unwrap().2.wait().unwrap();
        let copy = pending_recoveries(&settings.folder).unwrap().remove(0);
        let path = dir.join("page.3dm");
        let auth = a.history.authority.as_mut().unwrap();
        auth.doc.save_3dm(&path).unwrap();
        assert_eq!(on(&a), ["D"]);
        for read in [
            hd::Document::open_3dm(&path).unwrap(),
            hd::Document::open_narwhal(&copy.file).unwrap(),
        ] {
            assert_eq!(flags(&read), want);
        }
        a.autosave_finish().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What goes off the screen is no longer selected, objects and control points alike.
    #[test]
    fn layer_book_clears_the_selection_of_hidden_objects() {
        let mut a = book();
        let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        a.scene.selected = vec![1, 2];
        a.points_on = ids.clone();
        a.sel_points = vec![(ids[0], 1), (ids[3], 0)];
        typed(&mut a, "LayerBook\n");
        assert_eq!(a.scene.selected_ids(), [ids[1]]);
        assert_eq!(a.sel_points, [(ids[0], 1)]);
        typed(&mut a, "Next\n");
        assert!(a.scene.selected.is_empty() && a.sel_points.is_empty());
        typed(&mut a, "\n");
        assert!(a.scene.selected.is_empty());
    }

    /// No objects: refused. One layer: every turn stays on it. An object hidden by itself
    /// stays hidden, and its page says so.
    #[test]
    fn layer_book_with_no_and_with_one_layer() {
        let mut a = app();
        typed(&mut a, "LayerBook\n");
        assert_eq!(last(&a), "LayerBook: the document has no objects");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Line\n0,0,0\n1,0,0\nLayerBook\n");
        for say in ["Next", "Previous", "Last", "First"] {
            typed(&mut a, &format!("{say}\n"));
            assert!(last(&a).ends_with("1 of 1"), "{}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), 1);
        }
        typed(&mut a, "\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Hide\nLayerBook\n");
        assert!(
            last(&a).ends_with("1 of 1; none of its objects can be shown"),
            "{}",
            last(&a)
        );
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// An edit from elsewhere while a page is shown is displayed on that page only, and the
    /// next turn counts the pages anew.
    #[test]
    fn layer_book_follows_edits_from_elsewhere() {
        let mut a = book();
        typed(&mut a, "LayerBook\nNext\n");
        let c = doc(&a).object_ids()[2];
        let to = |a: &mut App, layer: u8| {
            let auth = a.history.authority.as_mut().unwrap();
            let ids = auth.doc.object_ids().to_vec();
            auth.step("Move", |t| t.set_object_layer(ids[2], hd::Id([layer; 16])))
                .unwrap();
            a.refresh_display().unwrap();
        };
        assert_eq!(a.scene.doc.objects[0].id, c.0);
        // C's only object goes to B: the page is empty, and Next starts over with A.
        to(&mut a, 2);
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "Next\n");
        assert_eq!(last(&a), "LayerBook: layer \"A\", 1 of 3");
        to(&mut a, 1);
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "Previous\n");
        assert_eq!(last(&a), "LayerBook: layer \"C::D\", 2 of 2");
    }
}
