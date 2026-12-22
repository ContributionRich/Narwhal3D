// SPDX-License-Identifier: GPL-3.0-or-later
//! CopyToClipboard / Cut / Paste on objects (see `crate::clip`). Typed, or Ctrl+C /
//! Ctrl+X / Ctrl+V with an idle, empty command line: with text on the line (or ordinary
//! text on the clipboard) the keys stay the command line's.
use super::{App, Changed};
use narwhal_host_document as hd;

const WORDS: [&str; 3] = ["CopyToClipboard", "Cut", "Paste"];

impl App {
    /// The shortcut's object clipboard action, when it applies (else the line's keys).
    pub(super) fn clipboard_shortcut(&mut self, command: &str, idle_line: bool) -> Option<Changed> {
        if !idle_line || !WORDS.contains(&command) {
            return None;
        }
        let applies = if command == "Paste" {
            self.clipboard
                .get()
                .is_some_and(|t| crate::clip::is_objects(&t))
        } else {
            !self.scene.selected.is_empty()
        };
        applies.then(|| self.object_clipboard(command))
    }

    /// A typed clipboard command (`None`: not one).
    pub(super) fn clipboard_command(&mut self, word: &str) -> Option<Changed> {
        let w = WORDS.iter().find(|w| w.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(w);
        Some(self.object_clipboard(w))
    }

    fn object_clipboard(&mut self, command: &str) -> Changed {
        let msg = match self.run_clipboard(command) {
            Ok(m) => m,
            Err(e) => format!("{command}: {e}"),
        };
        self.hud.cmd.message(msg);
        self.sync();
        // The scene is already rebuilt (a caller's rebuild would drop the selection).
        Changed {
            redraw: true,
            geometry: false,
            upload: true,
        }
    }

    fn run_clipboard(&mut self, command: &str) -> Result<String, String> {
        self.ensure_authority()?;
        let ids: Vec<hd::Id> = self
            .scene
            .selected
            .iter()
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| hd::Id(o.id))
            .collect();
        let a = self.history.authority.as_mut().expect("set above");
        let done = match command {
            "Paste" => {
                let text = self.clipboard.get().unwrap_or_default();
                if !crate::clip::is_objects(&text) {
                    return Err("the clipboard holds no objects".into());
                }
                let made = crate::clip::paste(&mut a.doc, &text)?;
                self.history.refresh_all(&mut self.scene.doc)?;
                self.scene.rebuild();
                // The pasted objects become the selection (after the rebuild, which
                // clears it).
                let pasted: Vec<u32> = (0..self.scene.doc.objects.len() as u32)
                    .filter(|&k| made.contains(&hd::Id(self.scene.doc.objects[k as usize].id)))
                    .collect();
                self.scene.selected = pasted;
                self.sel_parts.clear();
                format!("Pasted {} object(s)", made.len())
            }
            _ => {
                let text = crate::clip::copy(&a.doc, &ids)?;
                if command == "Cut" {
                    crate::clip::delete(&mut a.doc, &ids)?;
                    self.history.refresh_all(&mut self.scene.doc)?;
                    self.scene.selected.clear();
                    self.sel_parts.clear();
                    self.scene.rebuild();
                }
                self.clipboard.set(text);
                let verb = if command == "Cut" { "Cut" } else { "Copied" };
                format!("{verb} {} object(s) to the clipboard", ids.len())
            }
        };
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::app::MemoryClipboard;

    fn structures() -> App {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nw-clip-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("s.3dm");
        hd::testing::write_structures_fixture(&src).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", src.display()));
        std::fs::remove_dir_all(&dir).ok();
        a
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// What a copy must keep: properties, layer (by full path), exact geometry.
    fn kept(d: &hd::Document, o: &hd::Object) -> String {
        let at = &o.attributes;
        let g = &o.geometry;
        let shape = if g.instance.is_some() {
            "instance".to_string()
        } else {
            let bytes = d.geometry_archive(o.id).expect("the geometry");
            format!(
                "{} {:?} {}",
                g.class,
                g.user_strings,
                hd::testing::sha256_hex(&bytes)
            )
        };
        format!(
            "{} {:?} {:?} {:?} {:?} {}",
            at.name,
            at.color,
            at.user_strings,
            d.layer_full_path(at.layer),
            o.master.as_ref().map(|m| &m.sha256),
            shape
        )
    }

    fn all(d: &hd::Document) -> Vec<String> {
        let mut v: Vec<String> = d
            .objects()
            .filter(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
            .map(|o| kept(d, o))
            .collect();
        v.sort();
        v
    }

    /// Copy in one document, paste in another (the text payload is what crosses between
    /// instances): every object comes back with its properties, layer and geometry, the
    /// copied groups as new groups, as ONE Undo step.
    #[test]
    fn copy_and_paste_between_documents() {
        let mut a = structures();
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
        let mut before: Vec<String> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| kept(doc(&a), doc(&a).object(hd::Id(o.id)).unwrap()))
            .collect();
        before.sort();
        typed(&mut a, "CopyToClipboard\n");
        assert!(last(&a).starts_with("Copied"), "{}", last(&a));
        assert!(!a.is_dirty(), "copying changes nothing");
        let text = a.clipboard.get().unwrap();
        assert!(crate::clip::is_objects(&text));
        let grouped = doc(&a)
            .groups()
            .iter()
            .filter(|g| !doc(&a).group_members(g.id).is_empty())
            .count();
        assert!(grouped > 0, "the fixture groups objects");

        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(Some(text)));
        typed(&mut b, "Paste\n");
        assert!(last(&b).starts_with("Pasted"), "{}", last(&b));
        assert_eq!(all(doc(&b)), before);
        assert_eq!(
            b.scene.selected.len(),
            b.scene.doc.objects.len(),
            "pasted: selected"
        );
        let names: Vec<String> = doc(&b).groups().iter().map(|g| g.name.clone()).collect();
        assert_eq!(names.len(), grouped, "{names:?}");
        assert!(
            names.iter().all(|n| n.starts_with("Group")),
            "new groups: {names:?}"
        );
        for g in doc(&b).groups() {
            assert!(
                !doc(&b).group_members(g.id).is_empty(),
                "the copies are its members"
            );
        }
        typed(&mut b, "Undo\n");
        assert!(all(doc(&b)).is_empty(), "ONE Undo removes the paste");
        assert!(doc(&b).groups().is_empty());

        // Pasting into the same document: copies with new ids, no layer duplicated.
        let layers = doc(&a).layers().len();
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Paste\n");
        assert_eq!(a.scene.doc.objects.len(), 2 * n);
        assert_eq!(doc(&a).layers().len(), layers);
    }

    /// Cut removes the objects as one Undo step and the paste brings them back.
    #[test]
    fn cut_is_one_undo_and_pastes_back() {
        let mut a = structures();
        let n = a.scene.doc.objects.len();
        a.scene.selected = vec![0];
        let one = kept(
            doc(&a),
            doc(&a).object(hd::Id(a.scene.doc.objects[0].id)).unwrap(),
        );
        typed(&mut a, "Cut\n");
        assert_eq!(a.scene.doc.objects.len(), n - 1);
        typed(&mut a, "Paste\n");
        assert_eq!(a.scene.doc.objects.len(), n, "{}", last(&a));
        let k = a.scene.selected[0] as usize;
        let back = doc(&a).object(hd::Id(a.scene.doc.objects[k].id)).unwrap();
        assert_eq!(kept(doc(&a), back), one);
        typed(&mut a, "Undo\nUndo\n");
        assert_eq!(a.scene.doc.objects.len(), n, "Undo Paste, Undo Cut");
        // Nothing selected: refused by name.
        a.scene.selected.clear();
        typed(&mut a, "CopyToClipboard\n");
        assert!(last(&a).contains("select objects first"), "{}", last(&a));
    }

    /// An exact OCCT solid (master only) copies to another document with its master
    /// byte-identical and its representation kept: still exact, never a facet stand-in.
    #[cfg(feature = "exact")]
    #[test]
    fn exact_masters_travel_unchanged() {
        use crate::document::Geometry;
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":2,"height":4}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        a.scene.selected = vec![0];
        typed(&mut a, "CopyToClipboard\n");
        let src = doc(&a)
            .object(hd::Id(a.scene.doc.objects[0].id))
            .unwrap()
            .clone();
        let m = src.master.clone().expect("a master");
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(a.clipboard.get()));
        typed(&mut b, "Paste\n");
        assert_eq!(b.scene.doc.objects.len(), 1, "{}", last(&b));
        let o = doc(&b).object(hd::Id(b.scene.doc.objects[0].id)).unwrap();
        let n = o.master.as_ref().expect("the master travelled");
        assert_eq!(n.sha256, m.sha256);
        assert_eq!(n.bintools, m.bintools);
        // The master key is re-keyed on paste; the representation stays exact.
        let tag = |g: &hd::Geometry| {
            g.user_string("Narwhal3D:Representation")
                .map(str::to_string)
        };
        assert_eq!(tag(&o.geometry).as_deref(), Some("analytic-master"));
        assert_eq!(tag(&o.geometry), tag(&src.geometry));
        assert!(matches!(
            b.scene.doc.objects[0].geometry,
            Geometry::Solid(crate::exact::Source::Master(_))
        ));
    }

    /// A recipe-backed cylinder retains its recipe, exact master and three analytic
    /// faces through cross-document Paste and both document formats.
    #[cfg(feature = "exact")]
    #[test]
    fn exact_recipes_and_faces_travel_and_reopen() {
        use crate::document::Geometry;
        let mut a = app();
        let recipe = r#"{"kind":"cylinder","radius":2,"height":4}"#;
        let bytes = crate::exact::replay(recipe).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(recipe.into())),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        a.scene.selected = vec![0];
        typed(&mut a, "CopyToClipboard\n");
        let src = doc(&a)
            .object(hd::Id(a.scene.doc.objects[0].id))
            .unwrap()
            .clone();
        let m = src.master.clone().expect("a master");
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(a.clipboard.get()));
        typed(&mut b, "Paste\n");
        assert_eq!(b.scene.doc.objects.len(), 1, "{}", last(&b));
        let o = doc(&b).object(hd::Id(b.scene.doc.objects[0].id)).unwrap();
        let n = o.master.as_ref().expect("the master travelled");
        assert_eq!(n.sha256, m.sha256);
        assert_eq!(n.bintools, m.bintools);
        assert_eq!(n.bintools.as_ref(), bytes);
        assert_eq!(o.geometry.recipe(), Some(recipe));
        assert_eq!(o.geometry.recipe(), src.geometry.recipe());
        let display = crate::exact::tessellate(
            "pasted",
            &crate::exact::Source::Master(n.bintools.to_vec()),
            0.01,
        )
        .unwrap();
        let mut types: Vec<_> = display.faces.iter().map(|f| f.surface_type).collect();
        types.sort();
        assert_eq!(
            types,
            [0, 0, 1],
            "two planes and one exact cylindrical face"
        );
        let pasted_id = o.id;
        let dir = std::env::temp_dir().join(format!("h1137-solid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for extension in ["3dm", "narwhal"] {
            let path = dir.join(format!("pasted.{extension}"));
            b.history.authority.as_mut().unwrap().save(&path).unwrap();
            let (reopened, _, lost) = crate::authority::Authority::open_reported(&path).unwrap();
            assert!(lost.is_empty(), "{lost:?}");
            let saved = reopened.doc.object(pasted_id).unwrap();
            assert_eq!(saved.geometry.recipe(), Some(recipe));
            let master = saved.master.as_ref().expect("reopened analytic master");
            let d = crate::exact::tessellate(
                "reopened",
                &crate::exact::Source::Master(master.bintools.to_vec()),
                0.01,
            )
            .unwrap();
            let mut t: Vec<_> = d.faces.iter().map(|f| f.surface_type).collect();
            t.sort();
            assert_eq!(t, [0, 0, 1]);
        }
        std::fs::remove_dir_all(dir).unwrap();
        let o = doc(&b).object(pasted_id).unwrap();
        // The master key is re-keyed on paste; the representation stays exact.
        let tag = |g: &hd::Geometry| {
            g.user_string("Narwhal3D:Representation")
                .map(str::to_string)
        };
        assert_eq!(tag(&o.geometry).as_deref(), Some("analytic-master"));
        assert_eq!(tag(&o.geometry), tag(&src.geometry));
        assert!(matches!(
            b.scene.doc.objects[0].geometry,
            Geometry::Solid(crate::exact::Source::Recipe(_))
        ));
    }

    /// The keys: with an idle empty line Ctrl+C/Ctrl+V act on objects; with text on the
    /// line, or ordinary text on the clipboard, they stay the command line's.
    #[test]
    fn shortcuts_copy_objects_only_from_an_idle_empty_line() {
        use narwhal_ui_core::keymap_policy::MOD_CTRL;
        let mut a = structures();
        a.scene.selected = vec![0];
        typed(&mut a, "Lin");
        assert!(a.shortcut("C", MOD_CTRL).is_none(), "the line's copy");
        typed(&mut a, "\u{1b}");
        a.clipboard.set("plain".into());
        assert!(
            a.shortcut("V", MOD_CTRL).is_none(),
            "ordinary text: the line's paste"
        );
        assert!(a.shortcut("C", MOD_CTRL).is_some());
        assert!(crate::clip::is_objects(&a.clipboard.get().unwrap()));
        let n = a.scene.doc.objects.len();
        assert!(a.shortcut("V", MOD_CTRL).is_some());
        assert_eq!(a.scene.doc.objects.len(), n + 1);
    }
}
