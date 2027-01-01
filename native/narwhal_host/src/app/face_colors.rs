// SPDX-License-Identifier: GPL-3.0-or-later
//! RemovePerFaceColors (#1795): takes the face colours out of the selected polysurfaces,
//! surfaces, SubDs and meshes, as ONE Undo step. Only the colours go: geometry, attributes,
//! creation recipe and user text stay. The host draws every object in its object or layer
//! colour, so the colours are in the document and its files, not in the picture.
use super::{App, Changed};
use narwhal_host_document::{self as hd, FaceColors};

const NAME: &str = "RemovePerFaceColors";

impl App {
    /// Runs RemovePerFaceColors when `word` names it.
    pub(super) fn remove_face_colors_command(&mut self, word: &str) -> Option<Changed> {
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let said = match self.remove_face_colors() {
            Ok(lines) => lines
                .iter()
                .map(|l| format!("{NAME}: {l}"))
                .collect::<Vec<_>>()
                .join("\n"),
            Err(e) => format!("{NAME}: {e}; nothing changed"),
        };
        self.hud.cmd.message(said);
        self.sync();
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }

    /// A line for each selected object: what went, or why nothing did.
    fn remove_face_colors(&mut self) -> Result<Vec<String>, String> {
        self.ensure_authority()?;
        let ids = self.selected_ids();
        if ids.is_empty() {
            return Err("select objects first".into());
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (mut lines, mut new) = (Vec::new(), Vec::new());
        for id in ids {
            let name = self.label_of(id);
            let block = doc
                .object(id)
                .is_some_and(|o| o.geometry.instance.is_some());
            if block {
                lines.push(format!(
                    "'{name}' is a block; face colors inside blocks are not implemented yet; \
                     not changed"
                ));
                continue;
            }
            lines.push(match doc.without_face_colors(id) {
                Ok(FaceColors::None) => format!("'{name}' has no face colors; not changed"),
                Ok(FaceColors::Removed { faces, object }) => {
                    new.push(*object);
                    let s = if faces == 1 { "" } else { "s" };
                    format!("removed the colors of {faces} face{s} of '{name}'")
                }
                Ok(FaceColors::Blended) => format!(
                    "'{name}' has vertex colors that blend across its faces, not face colors; \
                     not changed"
                ),
                Err(e) => format!("'{name}': {}; not changed", e.message().trim()),
            });
        }
        if !new.is_empty() {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let mut t = a.doc.begin(NAME);
            for object in new {
                if let Err(e) = t.replace_object(object) {
                    t.cancel();
                    return Err(hd::Error::message(&e).trim().to_string());
                }
            }
            t.commit();
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use narwhal_host_document as hd;
    use std::sync::Arc;

    const NONE: u32 = u32::MAX;
    const RED: u32 = 0xFF0000;
    const GREEN: u32 = 0x00FF00;
    const OBJECT: [u8; 4] = [10, 20, 200, 255];

    fn cube(x: f64) -> Arc<[u8]> {
        let p = |a, b, c| [x + a, b, c];
        hd::build::brep_box([
            p(0., 0., 0.),
            p(1., 0., 0.),
            p(1., 1., 0.),
            p(0., 1., 0.),
            p(0., 0., 1.),
            p(1., 0., 1.),
            p(1., 1., 1.),
            p(0., 1., 1.),
        ])
        .unwrap()
    }

    /// Two separate triangles, and two sharing an edge.
    fn mesh(shared: bool) -> Arc<[u8]> {
        let mut v = vec![[0., 0., 5.], [1., 0., 5.], [1., 1., 5.], [0., 1., 5.]];
        if shared {
            return hd::build::mesh(&v, &[[0, 1, 2, 2], [0, 2, 3, 3]]).unwrap();
        }
        v.extend([v[0], v[2]]);
        hd::build::mesh(&v, &[[0, 1, 2, 2], [4, 5, 3, 3]]).unwrap()
    }

    /// Adds `archives` in their own object colour, all selected.
    fn add(a: &mut App, archives: &[Arc<[u8]>]) -> Vec<hd::Id> {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        a.ensure_authority().unwrap();
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        let layer = doc.current_layer();
        let objects: Vec<hd::Object> = archives
            .iter()
            .map(|b| {
                let mut o = doc.new_object(b.clone(), layer).unwrap();
                o.attributes.color_source = 1;
                o.attributes.color = OBJECT;
                o
            })
            .collect();
        let ids = objects.iter().map(|o| o.id).collect();
        let mut t = doc.begin("add");
        for o in objects {
            t.add_object(o).unwrap();
        }
        assert!(t.commit());
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        typed(a, "SelAll\n");
        ids
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    fn faces(a: &App, id: hd::Id) -> Vec<u32> {
        hd::testing::face_colors(&doc(a).geometry_archive(id).unwrap()).unwrap()
    }
    fn vertices(a: &App, id: hd::Id) -> Vec<u32> {
        hd::testing::mesh_paint(&doc(a).geometry_archive(id).unwrap())
            .unwrap()
            .0
    }
    fn run(a: &mut App) -> String {
        let from = a.hud.cmd.transcript().len();
        typed(a, "RemovePerFaceColors\n");
        a.hud.cmd.transcript()[from..].join("\n")
    }
    fn drawn(a: &App) -> Vec<(crate::document::Geometry, [u8; 4])> {
        let o = &a.scene.doc.objects;
        o.iter().map(|o| (o.geometry.clone(), o.color)).collect()
    }

    /// A solid with two coloured faces and a mesh coloured by face lose their colours in ONE
    /// Undo step; name, user text, geometry and object colour stay, and a saved copy agrees.
    #[test]
    fn remove_per_face_colors_clears_solids_and_meshes_in_one_undo() {
        let two = [NONE, RED, NONE, NONE, GREEN, NONE];
        let solid = hd::testing::set_face_colors(&cube(0.), &two).unwrap();
        let painted = hd::testing::set_face_colors(&mesh(false), &[RED, GREEN]).unwrap();
        let mut a = app();
        let ids = add(&mut a, &[solid, painted]);
        {
            let d = &mut a.history.authority.as_mut().unwrap().doc;
            let mut o = d
                .with_geometry_user_string(ids[0], "note", Some("keep"))
                .unwrap();
            o.attributes.name = "Part".into();
            let mut t = d.begin("text");
            t.replace_object(o).unwrap();
            assert!(t.commit());
        }
        assert_eq!(faces(&a, ids[0]), two);
        let object = |a: &App| doc(a).object(ids[0]).unwrap().clone();
        let (before, shown, undos) = (object(&a), drawn(&a), doc(&a).undo_count());
        let shape = |a: &App| {
            let (v, f) = doc(a).mesh_faces(ids[1]).unwrap();
            (v, f)
        };
        let mesh_before = shape(&a);

        let said = run(&mut a);
        assert!(said.contains("removed the colors of 2 faces of"), "{said}");
        assert_eq!(said.matches("removed the colors").count(), 2, "{said}");
        assert_eq!(faces(&a, ids[0]), [NONE; 6]);
        assert!(vertices(&a, ids[1]).is_empty());
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let after = object(&a);
        assert_eq!(after.attributes, before.attributes);
        assert_eq!(after.geometry.user_strings, before.geometry.user_strings);
        assert_eq!(shape(&a), mesh_before);
        // Drawn as before, in the object's own colour.
        assert_eq!(drawn(&a), shown);
        assert!(drawn(&a).iter().all(|(_, c)| *c == OBJECT));

        // A saved copy has none either.
        let path = std::env::temp_dir().join(format!("face-colors-{}.3dm", std::process::id()));
        let authority = a.history.authority.as_mut().unwrap();
        authority.doc.save_3dm_copy(&path).unwrap();
        let read = hd::Document::open_3dm(&path);
        std::fs::remove_file(&path).unwrap();
        let read = read.unwrap();
        let stored = read.geometry_archive(ids[0]).unwrap();
        assert_eq!(hd::testing::face_colors(&stored).unwrap(), [NONE; 6]);
        let stored = read.geometry_archive(ids[1]).unwrap();
        assert!(hd::testing::mesh_paint(&stored).unwrap().0.is_empty());

        typed(&mut a, "Undo\n");
        assert_eq!(faces(&a, ids[0]), two);
        assert_eq!(vertices(&a, ids[1]), [255, 255, 255, 0, 0, 0]);
        assert_eq!(drawn(&a), shown);
        typed(&mut a, "Redo\n");
        assert_eq!(faces(&a, ids[0]), [NONE; 6]);
        assert!(vertices(&a, ids[1]).is_empty());
    }

    /// Objects without face colours are named, change nothing and leave no Undo step. A
    /// mesh whose colours blend across its faces keeps them.
    #[test]
    fn remove_per_face_colors_leaves_the_rest_alone() {
        let blended = hd::testing::mesh_painted(&mesh(true)).unwrap();
        let mut a = app();
        let ids = add(&mut a, &[cube(0.), mesh(false), blended]);
        let undos = doc(&a).undo_count();
        let said = run(&mut a);
        assert_eq!(said.matches("has no face colors; not changed").count(), 2);
        assert!(
            said.contains("has vertex colors that blend across its faces, not face colors"),
            "{said}"
        );
        assert_eq!(doc(&a).undo_count(), undos);
        assert_eq!(vertices(&a, ids[2]), [0, 1, 2, 3]);
        // Nothing selected: the prompt asks, and Esc leaves it.
        typed(&mut a, "SelNone\nRemovePerFaceColors\n");
        assert_eq!(a.prompt(), "Select objects to remove face colors from:");
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(doc(&a).undo_count(), undos);
    }

    /// Only the selected solid loses its colours, and one coloured face counts as one.
    #[test]
    fn remove_per_face_colors_takes_only_the_selection() {
        let one = [NONE, NONE, RED, NONE, NONE, NONE];
        let paint = |x| hd::testing::set_face_colors(&cube(x), &one).unwrap();
        let mut a = app();
        let ids = add(&mut a, &[paint(0.), paint(3.)]);
        a.scene.selected = vec![1];
        a.sync();
        let said = run(&mut a);
        assert!(said.contains("removed the colors of 1 face of"), "{said}");
        assert_eq!(faces(&a, ids[0]), one);
        assert_eq!(faces(&a, ids[1]), [NONE; 6]);
    }

    /// A block is refused by name and stays as it is.
    #[test]
    fn remove_per_face_colors_refuses_a_block() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let path = std::env::temp_dir().join(format!("face-block-{}.3dm", std::process::id()));
        hd::testing::write_structures_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        std::fs::remove_file(&path).unwrap();
        let k = (a.scene.doc.objects.iter())
            .position(|o| matches!(o.geometry, crate::document::Geometry::Instance(_)))
            .expect("a block");
        a.scene.selected = vec![k as u32];
        a.sync();
        let said = run(&mut a);
        assert!(
            said.contains("face colors inside blocks are not implemented yet; not changed"),
            "{said}"
        );
        assert_eq!(doc(&a).undo_count(), 0);
    }

    /// Mesh > Mesh Edit has its own enabled row, which starts the command.
    #[test]
    fn remove_per_face_colors_is_on_the_mesh_menu() {
        use narwhal_host_chrome::content::MenuRow;
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, mesh) = menus.iter().find(|(name, _)| name == "Mesh").unwrap();
        let edit = mesh.iter().find_map(|row| match row {
            MenuRow::Submenu { label, rows, .. } if label == "Mesh Edit" => Some(rows),
            _ => None,
        });
        let row = edit.unwrap().iter().find_map(|row| match row {
            MenuRow::Item {
                label,
                command: Some(command),
                enabled,
                ..
            } if command == "removeperfacecolors" => Some((label.clone(), *enabled)),
            _ => None,
        });
        assert_eq!(row, Some(("Remove Per-Face Colors".to_string(), true)));
        a.run_chrome_command("removeperfacecolors");
        assert!(a.prompt().starts_with("Select objects"), "{}", a.prompt());
    }
}
