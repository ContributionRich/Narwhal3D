//! SPDX-License-Identifier: GPL-3.0-or-later
//! LayerBook (#1546): pages through the layers, one at a time.
//!
//! A page is only a filter on what is displayed (`Authority::page`). The layers of the
//! document are never touched, so there is no Undo step, the document is not modified, and
//! a save or an autosave while the command runs writes the layers as they are.
//!
//! MEASURED (help `LayerBook`): "Layer numbers are counted from 1, and from top to bottom"
//! -- every layer of the Layers panel is a page; a typed number jumps to that layer, a
//! negative one counts from the last (-1 the last; below -(total) the first); "If a number
//! points to a header layer, the layer next to it is selected instead" (a header layer's
//! name ends in `>` and the slide show skips it). `Stop` "Quits the LayerBook at the
//! current layer. Run the LayerBook command again to continue": the page stays shown, and
//! the next LayerBook starts on it. `Advanced` (InitialViews, PrepareToSave, Print) is
//! listed and refused as not implemented yet; addition layers (`+`) page as any layer.
//!
//! OURS: a page shows its layer also when that layer or a parent is off; objects hidden by
//! themselves stay hidden. A number above the total goes to the last layer and 0 to the
//! first. The pages are counted anew at every turn, so an edit from elsewhere (the AI
//! link) is followed. While text is typed the arrow keys move in it.
use super::*;
use narwhal_ui_core::routing::Key;

const NAME: &str = "LayerBook";

pub(super) const PROMPT: &str = "Page through the layers. Press Enter when done:";

pub(super) fn options() -> Vec<String> {
    ["Next", "Previous", "First", "Last", "Stop", "Advanced"]
        .map(String::from)
        .into()
}

/// Every layer, in the order of the Layers panel, with whether it is a header layer.
fn pages(doc: &hd::Document) -> Vec<(hd::Id, bool)> {
    crate::authority::layer_tree(doc)
        .into_iter()
        .map(|(k, _)| &doc.layers()[k])
        .map(|l| (l.id, l.name.trim_end().ends_with('>')))
        .collect()
}

/// The first page that is not a header layer from `start`, stepping by `dir` and wrapping.
fn seek(header: &[bool], start: usize, dir: isize) -> Option<usize> {
    let n = header.len() as isize;
    (0..n)
        .map(|i| (start as isize + dir * i).rem_euclid(n) as usize)
        .find(|&k| !header[k])
}

/// A turn: an option or a typed layer number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Turn<'a> {
    Option(&'a str),
    Number(i64),
}

/// The page a turn leads to from page `at`; `None` at `at`: the page shown is gone (or the
/// command starts). `None`: every layer is a header layer.
fn turned(turn: Turn, at: Option<usize>, header: &[bool]) -> Option<usize> {
    let n = header.len();
    if n == 0 {
        return None;
    }
    match (turn, at) {
        (Turn::Number(k), _) => {
            let start = match k {
                k if k > 0 => (k as usize - 1).min(n - 1),
                k if k < 0 && k.unsigned_abs() as usize <= n => n - k.unsigned_abs() as usize,
                _ => 0,
            };
            seek(header, start, 1)
        }
        (Turn::Option("Next"), Some(k)) => seek(header, k + 1, 1),
        (Turn::Option("Previous"), Some(k)) => seek(header, k + n - 1, -1),
        (Turn::Option("Resume"), Some(k)) => Some(k),
        (Turn::Option("Last" | "Previous"), _) => seek(header, n - 1, -1),
        _ => seek(header, 0, 1),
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
        self.layer_book_go(Turn::Option(option))
    }

    fn layer_book_go(&mut self, turn: Turn) -> Changed {
        let Some(a) = self.history.authority.as_ref() else {
            return self.curve_tool_end(format!("{NAME}: no document"), false);
        };
        if a.doc.objects().next().is_none() {
            return self.curve_tool_end(format!("{NAME}: the document has no objects"), false);
        }
        let pages = pages(&a.doc);
        let header: Vec<bool> = pages.iter().map(|p| p.1).collect();
        let at = pages.iter().position(|p| Some(p.0) == a.page);
        let Some(k) = turned(turn, at, &header) else {
            return self.curve_tool_end(format!("{NAME}: every layer is a header layer"), false);
        };
        let name = a.doc.layer_full_path(pages[k].0).unwrap_or_default();
        if let Err(e) = self.layer_book_show(Some(pages[k].0)) {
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
        if let Ok(k) = text.trim().parse::<i64>() {
            return self.layer_book_go(Turn::Number(k));
        }
        match match_option(text, &options()) {
            Some((o, None)) if o == "Stop" => {
                // The page stays shown; the next LayerBook continues from it.
                self.crv_tool = None;
                let msg = format!("{NAME}: stopped on this layer; run LayerBook again to continue");
                self.hud.cmd.message(msg);
                self.sync();
                quiet()
            }
            Some((o, None)) if o == "Advanced" => self.curve_tool_say(
                format!("{NAME}: Advanced (InitialViews, PrepareToSave, Print) is not implemented yet"),
                false,
            ),
            Some((o, None)) => self.layer_book_turn(&o),
            _ => self.curve_tool_say(
                format!("{NAME}: type a layer number, Next, Previous, First, Last or Stop, or press Enter"),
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

    /// MEASURED "Layer numbers are counted from 1, and from top to bottom": every layer
    /// is a page (Default, A, B, C, C::D), empty ones too; typed numbers jump, negative ones
    /// count from the last, beyond -(total) the first.
    #[test]
    fn layer_book_visits_every_layer_and_takes_numbers() {
        let mut a = book();
        typed(&mut a, "LayerBook\n");
        assert_eq!(
            last(&a),
            "LayerBook: layer \"Default\", 1 of 5; none of its objects can be shown"
        );
        assert_eq!(
            a.prompt(),
            "Page through the layers. Press Enter when done ( Next  Previous  First  Last  Stop  Advanced ):"
        );
        assert!(on(&a).is_empty());
        for (say, name, k) in [
            ("Next", "A", 2),
            ("n", "B", 3),
            ("Next", "C", 4),
            ("Next", "C::D", 5),
            ("Next", "Default", 1),
            ("Previous", "C::D", 5),
            ("First", "Default", 1),
            ("Last", "C::D", 5),
            ("2", "A", 2),
            ("-1", "C::D", 5),
            ("-2", "C", 4),
            ("-5", "Default", 1),
            ("-9", "Default", 1),
            ("9", "C::D", 5),
            ("0", "Default", 1),
        ] {
            typed(&mut a, &format!("{say}\n"));
            let want = format!("LayerBook: layer \"{name}\", {k} of 5");
            assert!(last(&a).starts_with(&want), "{say}: {}", last(&a));
            let leaf = name.rsplit("::").next().unwrap();
            let shown: Vec<String> = match leaf {
                "Default" | "B" => vec![],
                _ => vec![leaf.into()],
            };
            assert_eq!(on(&a), shown, "{say}");
        }
        typed(&mut a, "Next=2\n");
        assert!(last(&a).contains("type a layer number"), "{}", last(&a));
        typed(&mut a, "Advanced\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        assert!(a.crv_tool.is_some());
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// MEASURED: "If a number points to a header layer, the layer next to it is selected
    /// instead", and the slide show skips header layers.
    #[test]
    fn layer_book_skips_header_layers() {
        let mut a = book();
        let auth = a.history.authority.as_mut().unwrap();
        let mut b = auth.doc.layer(hd::Id([2; 16])).unwrap().clone();
        b.name = "B>".into();
        auth.step("Layers", |t| t.set_layer(b)).unwrap();
        a.refresh_display().unwrap();
        typed(&mut a, "LayerBook\n3\n");
        assert_eq!(last(&a), "LayerBook: layer \"C\", 4 of 5");
        typed(&mut a, "2\nNext\n");
        assert_eq!(last(&a), "LayerBook: layer \"C\", 4 of 5");
        typed(&mut a, "Previous\n");
        assert_eq!(last(&a), "LayerBook: layer \"A\", 2 of 5");
        typed(&mut a, "\n");
    }

    /// MEASURED "Stop: Quits the LayerBook at the current layer. Run the LayerBook command
    /// again to continue."
    #[test]
    fn layer_book_stop_keeps_the_page_and_continues() {
        let mut a = book();
        typed(&mut a, "LayerBook\n2\nStop\n");
        assert!(a.crv_tool.is_none());
        assert!(last(&a).contains("stopped"), "{}", last(&a));
        assert_eq!(on(&a), ["A"]);
        assert_eq!(a.scene.doc.objects.len(), 2);
        typed(&mut a, "LayerBook\n");
        assert_eq!(last(&a), "LayerBook: layer \"A\", 2 of 5");
        typed(&mut a, "Next\n\n");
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
        assert_eq!(on(&a), ["A"]);
        a.key(Key::Left, 0, "");
        assert!(on(&a).is_empty());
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
            typed(&mut a, "LayerBook\n4\n");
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
        // A page left by Stop: LayerBook starts on it (layer A).
        a.history.authority.as_mut().unwrap().page = Some(hd::Id([1; 16]));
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
        typed(&mut a, "LayerBook\n4\n");
        let c = doc(&a).object_ids()[2];
        let to = |a: &mut App, layer: u8| {
            let auth = a.history.authority.as_mut().unwrap();
            let ids = auth.doc.object_ids().to_vec();
            auth.step("Move", |t| t.set_object_layer(ids[2], hd::Id([layer; 16])))
                .unwrap();
            a.refresh_display().unwrap();
        };
        assert_eq!(a.scene.doc.objects[0].id, c.0);
        // C's only object goes to B: the page is empty; to A: A's page shows it.
        to(&mut a, 2);
        assert!(a.scene.doc.objects.is_empty());
        to(&mut a, 1);
        typed(&mut a, "2\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
        // A layer deleted from elsewhere: the pages are counted anew.
        let auth = a.history.authority.as_mut().unwrap();
        auth.step("Layers", |t| t.delete_layer(hd::Id([2; 16])))
            .unwrap();
        a.refresh_display().unwrap();
        typed(&mut a, "Last\n");
        assert_eq!(last(&a), "LayerBook: layer \"C::D\", 4 of 4");
    }
}
