//! Executable Properties acceptance through the actual host, without a window.
use super::*;
use crate::{app::tests::typed, document::Document, render::Mode, Scene};

fn host(tag: &str) -> (App, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("nw-properties-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("input.3dm");
    hd::testing::write_fixture(&src).unwrap();
    let mut app = App::new(
        Scene::new(Document::default(), 10.0, 10.0),
        Mode::Shaded,
        800,
    );
    app.width = 1280;
    app.enable_chrome().unwrap();
    app.resize(1280, 800);
    typed(&mut app, &format!("Open {}\n", src.display()));
    assert!(
        app.history.authority.is_some(),
        "real openNURBS reader required"
    );
    (app, dir)
}

// The exact cylinder needs the OCCT kernel: it runs in the `exact` host suite.
#[cfg(feature = "exact")]
#[test]
fn properties_exact_cylinder_ignores_proxy_and_cached_summary() {
    let (mut app, dir) = host("exact");
    typed(&mut app, "Cylinder\n0,0,0\n2\n5\n");
    let authority = app.history.authority.as_ref().unwrap();
    let id = *authority.doc.object_ids().last().unwrap();
    let mut object = authority.doc.object(id).unwrap().clone();
    assert!(object.master.is_some(), "native exact cylinder required");
    // A deliberately false cached classification must not become the panel's oracle.
    object.master.as_mut().unwrap().summary = std::sync::Arc::new(
        serde_json::json!({
            "face_types": {"PLANE": 999}, "airtight": false
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    let doc = &mut app.history.authority.as_mut().unwrap().doc;
    let mut tx = doc.begin("Stale cached summary fixture");
    tx.replace_object(object).unwrap();
    tx.commit();
    let index = app
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == id.0)
        .unwrap();
    app.scene.selected = vec![u32::try_from(index).unwrap()];
    app.sync();
    assert_eq!(
        app.hud.chrome_state.selection[0].exact_summary,
        "3 faces: Plane 2, Cylinder 1, closed"
    );
    assert!(!app.hud.chrome_state.selection[0].type_name.is_empty());
    app.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::Properties;
    let bytes = app
        .hud
        .encode(1280, 800, &mut |t: &str, _: f64| t.len() as f64 * 7.0)
        .unwrap();
    assert!(bytes
        .windows(b"3 faces: Plane 2, Cylinder 1, closed".len())
        .any(|w| w == b"3 faces: Plane 2, Cylinder 1, closed"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn properties_rename_survives_real_3dm_reopen() {
    let (mut app, dir) = host("rename");
    app.scene.selected = vec![0];
    let id = hd::Id(app.scene.doc.objects[0].id);
    app.sync();
    app.edit_property(PropField::Name, None);
    typed(&mut app, "NamedBolt\n");
    assert_eq!(app.hud.chrome_state.selection[0].name, "NamedBolt");
    let path = dir.join("saved.3dm");
    app.history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .save_3dm(&path)
        .unwrap();
    let reopened = hd::Document::open_3dm(&path).unwrap();
    assert_eq!(reopened.object(id).unwrap().attributes.name, "NamedBolt");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn properties_color_changes_scene_and_undo_restores_one_step() {
    let (mut app, dir) = host("color");
    app.scene.selected = vec![0];
    app.sync();
    let id = hd::Id(app.scene.doc.objects[0].id);
    let before = app
        .history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .object(id)
        .unwrap()
        .attributes
        .clone();
    let old_scene_color = app.scene.doc.objects[0].color;
    let count = app.history.authority.as_ref().unwrap().doc.undo_count();
    app.prop_choices = vec![Choice::Color(1, [17, 43, 211])];
    app.pick_property(0);
    app.sync();
    assert_eq!(
        app.history.authority.as_ref().unwrap().doc.undo_count(),
        count + 1
    );
    assert_eq!(app.hud.chrome_state.selection[0].color, [17, 43, 211]);
    assert_ne!(app.scene.doc.objects[0].color, old_scene_color);
    typed(&mut app, "Undo\n");
    assert_eq!(
        app.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .attributes,
        before
    );
    assert_eq!(app.scene.doc.objects[0].color, old_scene_color);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn properties_empty_selection_replaces_selected_values_with_document_info() {
    let (mut app, dir) = host("empty");
    app.scene.selected = vec![0];
    app.sync();
    assert_eq!(app.hud.chrome_state.selection.len(), 1);
    app.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::Properties;
    app.scene.selected.clear();
    app.sync();
    assert!(app.hud.chrome_state.selection.is_empty());
    assert_eq!(
        app.hud.chrome_state.document_info,
        format!(
            "Document: {} objects, units {}",
            app.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object_ids()
                .len(),
            app.history.authority.as_ref().unwrap().doc.units().0
        )
    );
    let bytes = app
        .hud
        .encode(1280, 800, &mut |t: &str, _: f64| t.len() as f64 * 7.0)
        .unwrap();
    assert!(bytes.windows(b"Document:".len()).any(|w| w == b"Document:"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn properties_mixed_layers_show_varies_and_edit_as_one_undo() {
    let (mut app, dir) = host("layers");
    assert!(app.scene.doc.objects.len() >= 2);
    app.scene.selected = vec![0, 1];
    app.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::Properties;
    let ids = app.selected_ids();
    let authority = app.history.authority.as_mut().unwrap();
    let layer = authority.new_layer(hd::Id::NIL).unwrap();
    authority
        .set_properties(&ids[..1], None, Some(layer))
        .unwrap();
    app.sync();
    assert_ne!(
        app.hud.chrome_state.selection[0].layer,
        app.hud.chrome_state.selection[1].layer
    );
    let bytes = app
        .hud
        .encode(1280, 800, &mut |t: &str, _: f64| t.len() as f64 * 7.0)
        .unwrap();
    assert!(bytes.windows(b"(varies)".len()).any(|w| w == b"(varies)"));
    let before: Vec<_> = ids
        .iter()
        .map(|id| {
            app.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .object(*id)
                .unwrap()
                .attributes
                .layer
        })
        .collect();
    let count = app.history.authority.as_ref().unwrap().doc.undo_count();
    let name = app
        .history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .layer(layer)
        .unwrap()
        .name
        .clone();
    app.edit_property(PropField::Layer, None);
    typed(&mut app, &format!("{name}\n"));
    let doc = &app.history.authority.as_ref().unwrap().doc;
    assert!(ids
        .iter()
        .all(|id| doc.object(*id).unwrap().attributes.layer == layer));
    assert_eq!(doc.undo_count(), count + 1);
    assert!(app
        .hud
        .chrome_state
        .selection
        .iter()
        .all(|o| o.layer == name));
    typed(&mut app, "Undo\n");
    let doc = &app.history.authority.as_ref().unwrap().doc;
    assert_eq!(
        ids.iter()
            .map(|id| doc.object(*id).unwrap().attributes.layer)
            .collect::<Vec<_>>(),
        before
    );
    std::fs::remove_dir_all(dir).unwrap();
}
