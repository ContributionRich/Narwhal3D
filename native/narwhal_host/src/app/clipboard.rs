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
        if !applies && command != "Paste" {
            // MEASURED today (edge/keys clipboard 07/08): Ctrl+C / Ctrl+X with nothing
            // selected on an idle, empty line print the command's help line, nothing else.
            if let Some(help) = crate::help_lines::help_line(command) {
                self.hud.cmd.message(help);
                self.sync();
                return Some(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
        }
        // MEASURED today: the shortcut runs the command, whose help line shows first.
        applies.then(|| {
            if let Some(help) = crate::help_lines::help_line(command) {
                self.hud.cmd.message(help);
            }
            self.object_clipboard(command)
        })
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
                let (made, lost) = crate::clip::paste(&mut a.doc, &text)?;
                // MEASURED commands.PasteCmd: "Pasted N object(s): <names>".
                let names: Vec<String> = made
                    .iter()
                    .filter_map(|id| a.doc.object(*id))
                    .map(|o| o.attributes.name.clone())
                    .collect();
                self.history.refresh_all(&mut self.scene.doc)?;
                self.scene.rebuild();
                // The pasted objects become the selection (after the rebuild, which
                // clears it).
                let pasted: Vec<u32> = (0..self.scene.doc.objects.len() as u32)
                    .filter(|&k| made.contains(&hd::Id(self.scene.doc.objects[k as usize].id)))
                    .collect();
                self.scene.selected = pasted;
                self.sel_parts.clear();
                let mut m = format!("Pasted {} object(s): {}", made.len(), names.join(", "));
                for line in lost {
                    m.push_str("; ");
                    m.push_str(&line);
                }
                m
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
                // MEASURED commands.CopyToClipboardCmd / CutCmd.
                format!("{verb} {} object(s) to the document clipboard", ids.len())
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

    /// What a copy must keep: properties, layer (by full path), exact geometry (not the
    /// name: Paste makes names unique, and names a nameless object by its type).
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
            "{:?} {:?} {:?} {:?} {}",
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
        let mut source: Vec<String> = doc(&a).groups().iter().map(|g| g.name.clone()).collect();
        let (mut got, want) = (names.clone(), &mut source);
        got.sort();
        want.sort();
        assert_eq!(&got, want, "the fragment's group names are kept");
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

    /// Copies every object of a fixture document (after `source_setup`) and pastes into a
    /// fresh document (after `dest_setup`); returns (source, destination).
    fn paste_over(
        source_setup: impl FnOnce(&mut hd::Document),
        dest_setup: impl FnOnce(&mut hd::Document),
    ) -> (App, App) {
        let mut a = structures();
        a.ensure_authority().unwrap();
        let src = &mut a.history.authority.as_mut().unwrap().doc;
        source_setup(src);
        let ids: Vec<hd::Id> = src.object_ids().to_vec();
        let text = crate::clip::copy(src, &ids).unwrap();
        let mut b = app();
        b.ensure_authority().unwrap();
        dest_setup(&mut b.history.authority.as_mut().unwrap().doc);
        b.clipboard = Box::new(MemoryClipboard(Some(text)));
        typed(&mut b, "Paste\n");
        assert!(last(&b).starts_with("Pasted"), "{}", last(&b));
        (a, b)
    }

    fn name_objects(d: &mut hd::Document) {
        let mut t = d.begin("setup");
        for (k, id) in t.document().object_ids().to_vec().into_iter().enumerate() {
            let mut o = t.document().object(id).cloned().unwrap();
            if o.attributes.mode != hd::MODE_BLOCK_MEMBER {
                o.attributes.name = format!("Obj{k}");
                t.replace_object(o).unwrap();
            }
        }
        t.commit();
    }

    /// Today's Paste matches a layer by NAME anywhere in the document (first match, any
    /// case), not by full path: the object lands on the document's own layer of that name,
    /// and the copy's parent layer is not created.
    #[test]
    fn paste_matches_layers_by_name_anywhere() {
        let mut moved = hd::Id::NIL;
        let (_, b) = paste_over(
            |d| {
                let mut t = d.begin("setup");
                let settings = t.document().layers()[0].clone();
                let bolts = t.add_layer_path("Parts::Bolts", &settings).unwrap();
                moved = t.document().object_ids()[0];
                t.set_object_layer(moved, bolts).unwrap();
                t.commit();
            },
            |d| {
                let mut t = d.begin("setup");
                let settings = t.document().layers()[0].clone();
                t.add_layer_path("Elsewhere::Deep::BOLTS", &settings)
                    .unwrap();
                t.commit();
            },
        );
        let d = doc(&b);
        let here = d.layer_by_path("Elsewhere::Deep::BOLTS").unwrap();
        let on_here: Vec<_> = d.objects().filter(|o| o.attributes.layer == here).collect();
        assert_eq!(on_here.len(), 1, "the object of the Bolts layer");
        let names: Vec<&str> = d.layers().iter().map(|l| l.name.as_str()).collect();
        assert!(!names.contains(&"Parts"), "no parent made: {names:?}");
        assert!(!names.contains(&"Bolts"), "no second Bolts: {names:?}");
    }

    /// A layer this document lacks is created under its parent, which is matched by name
    /// too (a parent that exists anywhere is reused).
    #[test]
    fn paste_creates_a_missing_layer_under_the_matched_parent() {
        let (_, b) = paste_over(
            |d| {
                let mut t = d.begin("setup");
                let settings = t.document().layers()[0].clone();
                let bolts = t.add_layer_path("Parts::Bolts", &settings).unwrap();
                let first = t.document().object_ids()[0];
                t.set_object_layer(first, bolts).unwrap();
                t.commit();
            },
            |d| {
                let mut t = d.begin("setup");
                let settings = t.document().layers()[0].clone();
                t.add_layer_path("Elsewhere::parts", &settings).unwrap();
                t.commit();
            },
        );
        let d = doc(&b);
        let parts = d.layer_by_path("Elsewhere::parts").unwrap();
        let bolts = d
            .layer_by_path("Elsewhere::parts::Bolts")
            .expect("made under it");
        assert_eq!(d.layer(bolts).unwrap().parent, parts);
        assert_eq!(
            d.layers()
                .iter()
                .filter(|l| l.name.eq_ignore_ascii_case("parts"))
                .count(),
            1
        );
    }

    /// A name this document already has is made unique the way today's Paste does:
    /// "<name> Copy", then "<name> Copy 2"; a nameless object takes its type's name;
    /// group names are kept and made unique likewise.
    #[test]
    fn paste_makes_names_unique_as_today() {
        let (a, mut b) = paste_over(name_objects, |_| {});
        let names = |x: &App| -> Vec<String> {
            doc(x)
                .objects()
                .filter(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
                .map(|o| o.attributes.name.clone())
                .collect()
        };
        let first = names(&a);
        assert!(first.iter().all(|n| n.starts_with("Obj")), "{first:?}");
        typed(&mut b, "Paste\n");
        typed(&mut b, "Paste\n");
        let got = names(&b);
        for n in &first {
            assert!(got.contains(n), "{n}");
            assert!(got.contains(&format!("{n} Copy")), "{n} Copy in {got:?}");
            assert!(got.contains(&format!("{n} Copy 2")), "{n} Copy 2");
        }
        let mut seen = std::collections::HashSet::new();
        assert!(got.iter().all(|n| seen.insert(n.to_lowercase())), "{got:?}");
        let g: Vec<String> = doc(&b).groups().iter().map(|g| g.name.clone()).collect();
        let base = doc(&a).groups()[0].name.clone();
        assert!(
            g.contains(&base) && g.contains(&format!("{base} Copy")),
            "{g:?}"
        );
        assert!(g.contains(&format!("{base} Copy 2")), "{g:?}");
    }

    /// A nameless object is named by its geometry type, uniquely ("Point", "Point Copy").
    #[test]
    fn paste_names_nameless_objects_by_type() {
        let (_, b) = paste_over(|_| {}, |_| {});
        let names: Vec<String> = doc(&b)
            .objects()
            .filter(|o| o.attributes.mode != hd::MODE_BLOCK_MEMBER)
            .map(|o| o.attributes.name.clone())
            .collect();
        assert!(
            names.contains(&"InstanceReference".to_string()),
            "{names:?}"
        );
        assert!(names.contains(&"Point".to_string()), "{names:?}");
        assert!(names.contains(&"Point Copy".to_string()), "{names:?}");
        assert!(names.iter().all(|n| !n.is_empty()));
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

    use narwhal_application_core::clipboard_envelope as envelope;

    /// A payload as today's app writes it: the fragment without this host's `.narwhal`.
    fn as_today(text: &str) -> String {
        let mut d = envelope::decode_envelope(text).expect("today's fragment format");
        let o = d.as_object_mut().unwrap();
        assert!(
            o.remove(crate::clip::NATIVE_KEY).is_some(),
            "lossless payload carried"
        );
        let t = |k: &str| o[k].clone();
        envelope::encode_envelope(t("objects"), t("layers"), t("materials"), t("groups")).unwrap()
    }

    /// MEASURED fixture: `narwhal3d/document_clipboard.encode_fragment` (today's code, run
    /// with rhino3dm 8.35 + application_core ABI1 outside the project) over a File3dm with a
    /// recipe cylinder "bolt" on Parts::Bolts (object colour, object material Brass, user
    /// text part=M4) and a circle "ring" on Parts, both in group "Pair". Its records are
    /// rhino3dm archives at archive3dm 60, openNURBS version written as a negative C int.
    const TODAY: &str = include_str!("../../tests/golden/today_clipboard_fragment.txt");

    /// A fragment copied in today's app pastes here with its layers (parents), object
    /// properties, material and group, as ONE Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn pastes_a_fragment_from_todays_app() {
        let raw = envelope::decode_envelope(TODAY).unwrap();
        assert_eq!(
            raw["objects"][0]["geometry"]["archive3dm"], 60,
            "rhino3dm's version"
        );
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(Some(TODAY.to_string())));
        typed(&mut b, "Paste\n");
        assert_eq!(last(&b), "Pasted 2 object(s): bolt, ring");
        let d = doc(&b);
        let by_name = |n: &str| {
            d.objects()
                .find(|o| o.attributes.name == n)
                .unwrap()
                .clone()
        };
        let bolt = by_name("bolt");
        let ring = by_name("ring");
        assert_eq!(
            d.layer_full_path(bolt.attributes.layer).as_deref(),
            Some("Parts::Bolts")
        );
        assert_eq!(
            d.layer_full_path(ring.attributes.layer).as_deref(),
            Some("Parts")
        );
        let parts = d.layer(ring.attributes.layer).unwrap();
        assert_eq!(parts.color, [10, 20, 30, 255]);
        assert_eq!(bolt.attributes.color, [1, 2, 3, 255]);
        assert_eq!(bolt.attributes.color_source, hd::SOURCE_OBJECT);
        assert_eq!(
            bolt.attributes.user_strings,
            [("part".to_string(), "M4".to_string())]
        );
        let m = d
            .object_material(bolt.id, None)
            .unwrap()
            .expect("the object's material");
        assert_eq!((m.name.as_str(), m.diffuse), ("Brass", [200, 150, 40, 255]));
        assert_eq!(bolt.attributes.groups.len(), 1);
        assert_eq!(
            bolt.attributes.groups, ring.attributes.groups,
            "one new group of both"
        );
        assert_eq!(
            bolt.geometry.recipe(),
            Some(r#"{"kind":"cylinder","radius":2,"height":4}"#)
        );
        assert_eq!(ring.geometry.class, "ON_NurbsCurve", "a real NURBS circle");
        assert_eq!(bolt.geometry.class, "ON_Brep");
        typed(&mut b, "Undo\n");
        assert!(all(doc(&b)).is_empty(), "ONE Undo removes the paste");
    }

    /// Without the exact kernel the recipe solid's master cannot be rebuilt: the paste is
    /// refused by name, never brought in as a solid without its geometry.
    #[cfg(not(feature = "exact"))]
    #[test]
    fn todays_solid_without_the_kernel_is_refused_by_name() {
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(Some(TODAY.to_string())));
        typed(&mut b, "Paste\n");
        assert!(
            last(&b).contains("bolt claims an exact master"),
            "{}",
            last(&b)
        );
        assert!(all(doc(&b)).is_empty());
    }

    /// The pasted recipe solid is exact: its master is rebuilt from the recipe (never
    /// faceted): two planes and one cylindrical face.
    #[cfg(feature = "exact")]
    #[test]
    fn todays_recipe_solid_pastes_exact() {
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(Some(TODAY.to_string())));
        typed(&mut b, "Paste\n");
        assert_eq!(last(&b), "Pasted 2 object(s): bolt, ring");
        let d = doc(&b);
        let bolt = d.objects().find(|o| o.attributes.name == "bolt").unwrap();
        let m = bolt.master.as_ref().expect("the master was rebuilt");
        let shown = crate::exact::tessellate(
            "pasted",
            &crate::exact::Source::Master(m.bintools.to_vec()),
            0.01,
        )
        .unwrap();
        let mut t: Vec<_> = shown.faces.iter().map(|f| f.surface_type).collect();
        t.sort();
        assert_eq!(t, [0, 0, 1]);
    }

    /// Native Copy writes today's fragment format; what today's app would read of it (the
    /// format's tables alone) pastes back with every kept property, layer and geometry.
    #[test]
    fn copies_in_todays_format_and_reads_it_back() {
        let mut a = structures();
        // the fragment has no block-definition table: plain objects only
        a.scene.selected = (0..a.scene.doc.objects.len() as u32)
            .filter(|&k| {
                let o = doc(&a)
                    .object(hd::Id(a.scene.doc.objects[k as usize].id))
                    .unwrap();
                o.geometry.instance.is_none()
            })
            .collect();
        assert!(a.scene.selected.len() > 3);
        let mut before: Vec<String> = a
            .scene
            .selected
            .iter()
            .map(|&k| {
                kept(
                    doc(&a),
                    doc(&a)
                        .object(hd::Id(a.scene.doc.objects[k as usize].id))
                        .unwrap(),
                )
            })
            .collect();
        before.sort();
        typed(&mut a, "CopyToClipboard\n");
        let text = a.clipboard.get().unwrap();
        assert!(text.starts_with(envelope::PREFIX), "today's format");
        let today = as_today(&text);
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(Some(today)));
        typed(&mut b, "Paste\n");
        assert!(last(&b).starts_with("Pasted"), "{}", last(&b));
        assert_eq!(all(doc(&b)), before);

        // A block instance cannot be carried by the fragment: the lossless payload alone.
        let k = (0..a.scene.doc.objects.len() as u32)
            .find(|&k| {
                doc(&a)
                    .object(hd::Id(a.scene.doc.objects[k as usize].id))
                    .unwrap()
                    .geometry
                    .instance
                    .is_some()
            })
            .expect("the fixture places a block");
        a.scene.selected = vec![k];
        typed(&mut a, "CopyToClipboard\n");
        assert!(a.clipboard.get().unwrap().starts_with(crate::clip::HEADER));
    }

    /// An exact recipe solid copied here reaches today's format with its recipe and back
    /// exact: the same master bytes, three analytic faces (never facets).
    #[cfg(feature = "exact")]
    #[test]
    fn exact_solids_travel_through_todays_format() {
        use crate::document::Geometry;
        let mut a = app();
        let recipe = r#"{"kind":"cylinder","radius":2,"height":4}"#;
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
        let today = as_today(&a.clipboard.get().unwrap());
        let mut b = app();
        b.clipboard = Box::new(MemoryClipboard(Some(today)));
        typed(&mut b, "Paste\n");
        assert_eq!(last(&b), "Pasted 1 object(s): Brep");
        let o = doc(&b).object(hd::Id(b.scene.doc.objects[0].id)).unwrap();
        assert_eq!(o.geometry.recipe(), Some(recipe));
        let (m, n) = (src.master.unwrap(), o.master.clone().expect("exact master"));
        assert_eq!(m.sha256, n.sha256);
        let tag = |g: &hd::Geometry| {
            g.user_string("Narwhal3D:Representation")
                .map(str::to_string)
        };
        assert_eq!(tag(&o.geometry).as_deref(), Some("analytic-master"));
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
        a.hud.cmd.clear(); // idle Esc keeps typed text, like today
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

    /// Edge hunt (lifecycle/clipboard): Ctrl+C / Ctrl+V / Ctrl+X print today's console
    /// lines -- the command's help line, "... to the document clipboard", and the pasted
    /// objects' names (MEASURED commands.CopyToClipboardCmd / PasteCmd / CutCmd).
    #[test]
    fn shortcuts_say_what_todays_commands_say() {
        use narwhal_ui_core::keymap_policy::MOD_CTRL;
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\nBox\n-6,0,0\n-4,2,0\n2\n");
        a.scene.selected = vec![0];
        let tail = |a: &App, n: usize| {
            let t = a.hud.cmd.transcript();
            t[t.len() - n..].to_vec()
        };
        a.shortcut("C", MOD_CTRL).expect("Ctrl+C");
        assert_eq!(
            tail(&a, 2),
            [
                "CopyToClipboard: Copy selected document objects to the clipboard.",
                "Copied 1 object(s) to the document clipboard"
            ]
        );
        a.shortcut("V", MOD_CTRL).expect("Ctrl+V");
        assert_eq!(
            tail(&a, 2),
            [
                "Paste: Paste a Narwhal3D document fragment from the clipboard.",
                "Pasted 1 object(s): Box1 Copy"
            ]
        );
        let id = doc(&a)
            .objects()
            .find(|o| o.attributes.name == "Box2")
            .unwrap()
            .id;
        let box2 = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| hd::Id(o.id) == id)
            .unwrap();
        a.scene.selected = vec![box2 as u32];
        a.shortcut("X", MOD_CTRL).expect("Ctrl+X");
        assert_eq!(
            tail(&a, 2),
            [
                "Cut: Copy selected document objects to the clipboard, then delete them.",
                "Cut 1 object(s) to the document clipboard"
            ]
        );
        a.shortcut("V", MOD_CTRL).expect("Ctrl+V");
        assert_eq!(last(&a), "Pasted 1 object(s): Box2");
    }
}
