//! Executable Properties acceptance through the actual host, without a window.
use super::*;
#[cfg(feature = "exact")]
use crate::app::tests::last;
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
    // Today's geometry block, from the exact kernel (not the stale cached summary).
    let geometry = app.hud.chrome_state.selection[0].geometry.clone();
    let row = |k: &str| {
        geometry
            .iter()
            .find(|(l, _)| l == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("{k} in {geometry:?}"))
            .to_string()
    };
    assert_eq!(row("Faces"), "3");
    assert_eq!(row("Face types"), "PLANE 2, CYLINDER 1");
    assert_eq!(row("Airtight"), "yes");
    assert_eq!(
        row("Description"),
        "closed solid polysurface with 3 surfaces."
    );
    assert_eq!(row("Source"), "analytic master (OCCT)");
    assert_eq!(app.hud.chrome_state.selection[0].type_name, "polysurface");
    app.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::Properties;
    let bytes = app
        .hud
        .encode(1280, 800, &mut |t: &str, _: f64| t.len() as f64 * 7.0)
        .unwrap();
    assert!(bytes
        .windows(b"Face types".len())
        .any(|w| w == b"Face types"));
    // The kernel is asked only when the selection or the document changes: a frame
    // with neither re-reads nothing (the panel froze the app when it re-ran per frame).
    app.hud.chrome_state.selection[0].geometry = vec![("sentinel".into(), "kept".into())];
    app.sync();
    assert_eq!(
        app.hud.chrome_state.selection[0].geometry,
        vec![("sentinel".to_string(), "kept".to_string())],
        "unchanged selection and revision: no re-read"
    );
    let doc = &mut app.history.authority.as_mut().unwrap().doc;
    let mut object = doc.object(id).unwrap().clone();
    object.attributes.name = "Touched".into();
    let mut tx = doc.begin("Touch");
    tx.replace_object(object).unwrap();
    tx.commit();
    app.sync();
    assert!(
        app.hud.chrome_state.selection[0]
            .geometry
            .iter()
            .any(|(k, _)| k == "Faces"),
        "a new revision re-reads"
    );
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
    // Today's app draws "No object selected" here, not the raw document line.
    assert!(bytes
        .windows(b"No object selected".len())
        .any(|w| w == b"No object selected"));
    assert!(!bytes.windows(b"Document:".len()).any(|w| w == b"Document:"));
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
    assert!(bytes.windows(b"varies".len()).any(|w| w == b"varies"));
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

/// P-B3 / P-B4: one selected curve shows No print and Linetype scale rows and a
/// Details button; pressing it (a real chrome click) measures the exact curve; the rows
/// go stale and are dropped when the geometry changes, and a no-print width reads Yes.
#[test]
fn properties_details_button_measures_and_refreshes() {
    use narwhal_host_chrome::Target;
    let (mut app, dir) = host("details");
    // Tall enough for today's full curve rows (the panel does not scroll, as today's).
    app.resize(1280, 1000);
    let mut mono = |t: &str, _: f64| t.len() as f64 * 7.0;
    typed(&mut app, "Line\n0,0,0\n3,4,0\n");
    let id = *app
        .history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .object_ids()
        .last()
        .unwrap();
    let k = app
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == id.0)
        .unwrap();
    app.scene.selected = vec![k as u32];
    app.sync();
    app.show_dock(narwhal_host_chrome::DockTab::Properties);
    let press = |app: &mut App, mono: &mut dyn FnMut(&str, f64) -> f64| {
        app.hud.encode(1280, 1000, mono).unwrap();
        let r = app
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&Target::PropertiesDetails);
        let r = r.expect("the Details button is drawn for one object");
        app.click((r[0] + r[2]) / 2.0, 1000.0 - (r[1] + r[3]) / 2.0);
    };
    let sel = &app.hud.chrome_state.selection[0];
    assert_eq!(sel.no_print, "No");
    assert_eq!(sel.linetype_scale, "1.0", "the decoded default scale");
    assert!(
        app.hud.chrome_state.properties_details.is_empty(),
        "deferred until asked"
    );
    press(&mut app, &mut mono);
    let rows = app.hud.chrome_state.properties_details.clone();
    let get = |rows: &[(String, String)], l: &str| {
        rows.iter()
            .find(|(k, _)| k == l)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(get(&rows, "Length"), "5 millimeters", "{rows:?}");
    assert!(get(&rows, "Volume").starts_with("not measured"), "{rows:?}");
    // The exact bounds (as BoundingBox measures them: OCCT's box, its 1e-7 gap kept).
    assert!(get(&rows, "Size").starts_with("3 x 4 x "), "{rows:?}");
    // The button gives way to the rows.
    app.hud.encode(1280, 1000, &mut mono).unwrap();
    assert!(app
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .frame()
        .rect_of(&Target::PropertiesDetails)
        .is_none());
    // A geometry change drops the stale rows; measuring again sees the new curve.
    typed(&mut app, "Scale\n0,0,0\n2\n");
    let k = app
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == id.0)
        .unwrap();
    app.scene.selected = vec![k as u32];
    app.sync();
    assert!(
        app.hud.chrome_state.properties_details.is_empty(),
        "stale details dropped"
    );
    press(&mut app, &mut mono);
    assert_eq!(
        get(&app.hud.chrome_state.properties_details, "Length"),
        "10 millimeters"
    );
    // No print: a print width below 0 (openNURBS PlotWeight) reads Yes.
    {
        let a = app.history.authority.as_mut().unwrap();
        let mut o = a.doc.object(id).unwrap().clone();
        o.attributes.print_width = -1.0;
        let mut tx = a.doc.begin("no print fixture");
        tx.replace_object(o).unwrap();
        tx.commit();
    }
    app.sync();
    assert_eq!(app.hud.chrome_state.selection[0].no_print, "Yes");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Today's curve and point rows (bridge._curve_details / object_details), read from the
/// openNURBS What report of the document object, never the display wire.
#[test]
fn properties_curve_and_point_rows_are_todays() {
    let (mut app, dir) = host("curves");
    let rows_of = |app: &mut App, typed_text: &str| {
        typed(app, typed_text);
        let n = app.scene.doc.objects.len();
        app.scene.selected = vec![(n - 1) as u32];
        app.sync();
        app.hud.chrome_state.selection[0].geometry.clone()
    };
    let get = |rows: &[(String, String)], k: &str| {
        rows.iter()
            .find(|(l, _)| l == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("{k} in {rows:?}"))
    };
    let c = rows_of(&mut app, "Circle\n1,2,0\n5\n");
    assert_eq!(get(&c, "Type"), "curve");
    assert_eq!(get(&c, "Shape"), "circle");
    assert_eq!(get(&c, "Center"), "(1, 2, 0)");
    assert_eq!(get(&c, "Radius"), "5");
    assert_eq!(get(&c, "Closed"), "yes");
    assert!(
        get(&c, "Control points").starts_with("rational, count="),
        "{c:?}"
    );
    let l = rows_of(&mut app, "Line\n0,0,0\n10,5,0\n");
    assert_eq!(get(&l, "Shape"), "line");
    assert_eq!(get(&l, "Degree"), "1");
    assert_eq!(get(&l, "Control points"), "non-rational, count=2");
    assert!(!l.iter().any(|(k, _)| k == "Radius"), "{l:?}");
    let p = rows_of(&mut app, "Point\n1,2,3\n");
    assert_eq!(get(&p, "Type"), "point");
    assert_eq!(get(&p, "Description"), "Point at (1, 2, 3).");
    std::fs::remove_dir_all(dir).unwrap();
}

/// MEASURED today's Open (narwhal3d model.NarwhalModel.open on this fixture): unnamed
/// objects get app names past the file's own numbers, a duplicate name gets " (2)", the
/// file's names are written back on save, and an opened extrusion becomes an exact OCCT
/// master that Properties describes and a boolean consumes exactly.
#[cfg(feature = "exact")]
#[test]
fn opened_3dm_is_named_and_adopted_like_today() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../host_document/tests/fixtures/open_parity/mixed.3dm");
    let dir = std::env::temp_dir().join(format!("nw-open-parity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("mixed.3dm");
    std::fs::copy(&fixture, &src).unwrap();
    let mut app = App::new(
        Scene::new(Document::default(), 10.0, 10.0),
        Mode::Shaded,
        800,
    );
    app.width = 1280;
    app.enable_chrome().unwrap();
    app.resize(1280, 800);
    typed(&mut app, &format!("Open {}\n", src.display()));
    let doc = &app.history.authority.as_ref().unwrap().doc;
    let names: Vec<String> = doc.objects().map(|o| o.attributes.name.clone()).collect();
    // MEASURED: today's assign_app_names on mixed.3dm.
    assert_eq!(
        names,
        ["Line3", "Line4", "dup", "dup (2)", "Extrusion1", "Mesh1"]
    );
    let ext = doc
        .objects()
        .find(|o| o.geometry.class == "ON_Extrusion")
        .unwrap();
    assert!(ext.master.is_some(), "the opened extrusion is adopted");
    // The file's object itself is left as read (an unedited save rewrites nothing).
    assert_eq!(ext.geometry.user_string(hd::REPRESENTATION_KEY), None);
    let ext_id = ext.id;
    // Properties: today's rows for the adopted extrusion.
    let k = app
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == ext_id.0)
        .unwrap();
    app.scene.selected = vec![k as u32];
    app.sync();
    let rows = app.hud.chrome_state.selection[0].geometry.clone();
    let get = |k: &str| {
        rows.iter()
            .find(|(l, _)| l == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("{k} in {rows:?}"))
    };
    assert_eq!(get("Face types"), "PLANE 2, CYLINDER 1");
    assert_eq!(get("Source"), "analytic master (OCCT)");
    assert_eq!(
        get("Representation"),
        "analytic (exportable as surfaces; drawn via a display mesh)"
    );
    assert_eq!(get("End caps"), "start and end capped");
    // A boolean on the opened extrusion stays exact.
    let ext_name = app.scene.doc.objects[k].id_string();
    // (Box is not yet an exact solid on this branch; a Cylinder is.)
    typed(&mut app, "Cylinder\n0,0,6\n1\n4\n");
    let bx = app.scene.doc.objects.last().unwrap().id_string();
    typed(&mut app, &format!("BooleanUnion\n{ext_name}\n{bx}\n\n"));
    assert!(last(&app).starts_with("Created "), "{}", last(&app));
    let made = app.scene.doc.objects.last().unwrap().clone();
    assert!(
        matches!(made.geometry, crate::document::Geometry::Solid(_)),
        "{:?}",
        made.geometry
    );
    // The file's own names are written back on save (blank, the shared duplicate).
    typed(&mut app, "Undo\n");
    typed(&mut app, "Undo\n");
    let out = dir.join("saved.3dm");
    app.history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .save_3dm(&out)
        .unwrap();
    let reread = hd::Document::open_3dm(&out).unwrap();
    let names: Vec<String> = reread
        .objects()
        .map(|o| o.attributes.name.clone())
        .collect();
    assert_eq!(names, ["Line3", "", "dup", "dup", "", ""]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// MEASURED today's Properties for a Picture (today_lib picture mode, a 40x20 PNG at
/// 0,0,0 to 10,10,0): a one-face picture frame with no master and no recipe.
// Face/edge counts need the exact kernel (`props::solid_rows`).
#[cfg(feature = "exact")]
#[test]
fn properties_picture_rows_are_todays() {
    let (mut app, dir) = host("picture");
    let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../host_document/tests/fixtures/open_parity/picture.png");
    typed(
        &mut app,
        &format!("Picture\n{}\n0,0,0\n10,10,0\n", png.display()),
    );
    let n = app.scene.doc.objects.len();
    assert!(n > 0, "{}", last(&app));
    app.scene.selected = vec![(n - 1) as u32];
    app.sync();
    let sel = &app.hud.chrome_state.selection[0];
    let rows = sel.geometry.clone();
    let get = |k: &str| {
        rows.iter()
            .find(|(l, _)| l == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("{k} in {rows:?}"))
    };
    for (k, v) in [
        ("Type", "surface"),
        ("Description", "surface"),
        ("Faces", "1"),
        ("Edges", "4"),
        ("Vertices", "4"),
        ("Airtight", "no"),
        ("Representation", "representation unknown"),
        ("Source", "its own faces (no master, no recipe)"),
    ] {
        assert_eq!(get(k), v, "{k}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// MEASURED today (kernel.looks_tessellated and bridge._faces_are_mesh_facets on this
/// fixture: True, True): a brep made from a mesh of 36 WARPED quads -- bilinear, none
/// planar -- is declined by name and keeps no master.
#[cfg(feature = "exact")]
#[test]
fn opened_mesh_brep_is_declined_like_today() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../host_document/tests/fixtures/open_parity/warped_mesh_brep.3dm");
    let mut app = App::new(
        Scene::new(Document::default(), 10.0, 10.0),
        Mode::Shaded,
        800,
    );
    typed(&mut app, &format!("Open {}\n", src.display()));
    let doc = &app.history.authority.as_ref().unwrap().doc;
    let o = doc.objects().next().unwrap();
    assert!(o.master.is_none(), "a tessellation is never adopted");
    let said = app.hud.cmd.transcript().join("\n");
    assert!(
        said.contains("a 36-face brep that measures as a tessellation was left as it is"),
        "{said}"
    );
}

/// An adopted extrusion exports exactly: STEP holds its CYLINDRICAL_SURFACE, the .3dm
/// copy holds the file's own object unchanged, and STL/OBJ mesh it.
#[cfg(feature = "exact")]
#[test]
fn opened_extrusion_exports_exactly() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../host_document/tests/fixtures/open_parity/mixed.3dm");
    let dir = std::env::temp_dir().join(format!("nw-open-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = App::new(
        Scene::new(Document::default(), 10.0, 10.0),
        Mode::Shaded,
        800,
    );
    typed(&mut app, &format!("Open {}\n", fixture.display()));
    let file = hd::Document::open_3dm(&fixture).unwrap();
    let ext = file
        .objects()
        .find(|o| o.geometry.class == "ON_Extrusion")
        .unwrap()
        .clone();
    let k = app
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == ext.id.0)
        .unwrap();
    app.scene.selected = vec![k as u32];
    app.sync();
    let step = dir.join("ext.step");
    typed(&mut app, &format!("Export {}\n", step.display()));
    let text = std::fs::read_to_string(&step).unwrap_or_else(|e| panic!("{e}: {}", last(&app)));
    assert!(text.contains("CYLINDRICAL_SURFACE"), "{}", last(&app));
    assert!(!text.contains("B_SPLINE_SURFACE"), "exact, not NURBS");
    for ext_name in ["stl", "obj"] {
        let p = dir.join(format!("ext.{ext_name}"));
        typed(&mut app, &format!("Export {}\n", p.display()));
        assert!(
            std::fs::metadata(&p)
                .map(|m| m.len() > 100)
                .unwrap_or(false),
            "{}",
            last(&app)
        );
    }
    let copy = dir.join("ext.3dm");
    typed(&mut app, &format!("Export {}\n", copy.display()));
    let back = hd::Document::open_3dm(&copy).unwrap();
    let o = back.object(ext.id).expect("exported");
    assert_eq!(
        o.geometry, ext.geometry,
        "the file's own extrusion, no snapshot"
    );
    assert_eq!(
        o.attributes.name, "",
        "the file's own (empty) name, not Extrusion1"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
