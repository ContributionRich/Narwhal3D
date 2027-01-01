// SPDX-License-Identifier: GPL-3.0-or-later
//! LinetypeDisplay / PrintDisplay through the real host (#1787, #1788).
use super::super::tests::{app, last, typed};
use super::*;

/// A host with one line on a dashed linetype of its own (by object, as SetLinetype in
/// Properties makes it), and the line's owner.
fn dashed_line() -> (App, hd::Id, u32) {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n10,0,0\n");
    let auth = a.history.authority.as_mut().unwrap();
    let id = *auth.doc.object_ids().last().unwrap();
    let mut tx = auth.doc.begin("linetype fixture");
    let lt = tx
        .add_linetype("Dashed", vec![(2.0, true), (1.0, false)])
        .unwrap();
    tx.commit();
    auth.set_object_linetype(&[id], hd::SOURCE_OBJECT, lt)
        .unwrap();
    a.sync();
    let owner = a
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == id.0)
        .unwrap() as u32;
    (a, id, owner)
}

fn style(a: &App, object: u32) -> OwnerStyle {
    a.scene.wire_styles.of(object)
}

#[test]
fn a_dashed_curve_draws_dashed_and_solid_with_linetypes_off() {
    let (mut a, _, owner) = dashed_line();
    let st = style(&a, owner);
    assert!(st.pattern > 0, "the dashed line draws its pattern");
    let p = &a.scene.wire_styles.patterns[st.pattern as usize - 1];
    assert!((p[0] as f64 - 2.0 * lt::PX_PER_MM).abs() < 1e-3, "{p:?}");
    typed(&mut a, "LinetypeDisplay\n");
    assert_eq!(style(&a, owner).pattern, 0, "{}", last(&a));
    assert!(last(&a).contains("Linetype display off"), "{}", last(&a));
    typed(&mut a, "LinetypeDisplay\n");
    assert!(style(&a, owner).pattern > 0, "{}", last(&a));
    typed(&mut a, "LinetypeDisplay State=Off\n");
    assert_eq!(style(&a, owner).pattern, 0);
}

#[test]
fn by_layer_and_continuous_resolve() {
    let (mut a, id, owner) = dashed_line();
    let auth = a.history.authority.as_mut().unwrap();
    let layer = auth.doc.object(id).unwrap().attributes.layer;
    let lt = auth.doc.linetypes()[0].id;
    // By object Continuous: solid.
    auth.set_object_linetype(&[id], hd::SOURCE_OBJECT, hd::Id::NIL)
        .unwrap();
    a.sync();
    assert_eq!(style(&a, owner).pattern, 0);
    // By layer, the layer dashed: dashed.
    let auth = a.history.authority.as_mut().unwrap();
    let mut tx = auth.doc.begin("layer linetype");
    tx.set_layer_linetype(layer, Some(lt)).unwrap();
    tx.commit();
    auth.set_object_linetype(&[id], hd::SOURCE_LAYER, hd::Id::NIL)
        .unwrap();
    a.sync();
    assert!(style(&a, owner).pattern > 0);
    // By parent with no parent (a top-level object) follows its layer.
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_linetype(&[id], hd::SOURCE_PARENT, hd::Id::NIL)
        .unwrap();
    a.sync();
    assert!(style(&a, owner).pattern > 0);
}

#[test]
fn print_display_widens_a_1mm_curve_and_off_restores_it() {
    let (mut a, id, owner) = dashed_line();
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_print_width(&[id], hd::SOURCE_OBJECT, 1.0)
        .unwrap();
    a.sync();
    assert_eq!(style(&a, owner).half_width_px, 0.0, "off by default");
    typed(&mut a, "PrintDisplay\n");
    let w = style(&a, owner).half_width_px as f64;
    assert!((w - 0.5 * lt::PX_PER_MM).abs() < 1e-3, "{w}: {}", last(&a));
    typed(&mut a, "PrintDisplay State=On Thickness=2\n");
    let w2 = style(&a, owner).half_width_px as f64;
    assert!((w2 - 2.0 * w).abs() < 1e-3, "{w2}");
    typed(&mut a, "PrintDisplay State=Off\n");
    assert_eq!(style(&a, owner).half_width_px, 0.0);
    // A bad option changes nothing.
    typed(&mut a, "PrintDisplay Thickness=0\n");
    assert!(last(&a).contains("nothing changed"), "{}", last(&a));
    assert_eq!(style(&a, owner).half_width_px, 0.0);
}

/// MEASURED help options: Scale (Thickness still accepted), Color=Print|Display,
/// Viewport=Model|Layout, Scope=Document|Global, DetailBorder. What this app cannot do is
/// refused by name and changes nothing.
#[test]
fn print_display_scale_color_viewport_scope() {
    let (mut a, id, owner) = dashed_line();
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_print_width(&[id], hd::SOURCE_OBJECT, 1.0)
        .unwrap();
    a.sync();
    typed(&mut a, "PrintDisplay State=On Scale=1\n");
    let w = style(&a, owner).half_width_px as f64;
    assert!(w > 0.0, "{}", last(&a));
    assert_eq!(last(&a), "Print display on (Color=Print, Scale=1)");
    typed(
        &mut a,
        "PrintDisplay State=On Scale=3 Color=Display Viewport=Model Scope=Document\n",
    );
    let w3 = style(&a, owner).half_width_px as f64;
    assert!((w3 - 3.0 * w).abs() < 1e-3, "{w3}: {}", last(&a));
    typed(&mut a, "PrintDisplay State=On Thickness=2\n");
    assert!((style(&a, owner).half_width_px as f64 - 2.0 * w).abs() < 1e-3);
    for (bad, says) in [
        ("Viewport=Layout", "Viewport=Layout is not implemented yet"),
        ("Scope=Global", "Scope=Global is not implemented yet"),
        (
            "DetailBorder=AlwaysVisible",
            "DetailBorder option is not implemented yet",
        ),
        ("Color=Red", "Color must be Print or Display"),
        ("Scale=x", "Scale must be a number"),
    ] {
        typed(&mut a, &format!("PrintDisplay State=Off Scale=5 {bad}\n"));
        assert!(
            last(&a).contains(says) && last(&a).contains("nothing changed"),
            "{bad}: {}",
            last(&a)
        );
        assert!(
            (style(&a, owner).half_width_px as f64 - 2.0 * w).abs() < 1e-3,
            "{bad}"
        );
    }
}

/// Color=Print (the default) draws an object in its print colour while print display is
/// on -- its own, or its layer's -- and Color=Display keeps the display colour.
#[test]
fn print_display_color_print_draws_the_print_colour() {
    let (mut a, id, owner) = dashed_line();
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_print_color(&[id], hd::SOURCE_OBJECT, [200, 10, 20, 255])
        .unwrap();
    a.sync();
    assert_eq!(
        style(&a, owner).print_color,
        None,
        "off: the display colour"
    );
    typed(&mut a, "PrintDisplay State=On\n");
    assert_eq!(
        style(&a, owner).print_color,
        Some([200, 10, 20]),
        "{}",
        last(&a)
    );
    assert!(last(&a).contains("Color=Print"), "{}", last(&a));
    typed(&mut a, "PrintDisplay Color=Display State=On\n");
    assert_eq!(style(&a, owner).print_color, None, "{}", last(&a));
    typed(&mut a, "PrintDisplay Color=Print State=On\n");
    // By layer: the layer's print colour (unset: the layer colour).
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_print_color(&[id], hd::SOURCE_LAYER, [0, 0, 0, 255])
        .unwrap();
    a.sync();
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let l = doc
        .layer(doc.object(id).unwrap().attributes.layer)
        .unwrap()
        .print_color();
    assert_eq!(style(&a, owner).print_color, Some([l[0], l[1], l[2]]));
    typed(&mut a, "PrintDisplay Color=Grey\n");
    assert!(
        last(&a).contains("Color must be Print or Display"),
        "{}",
        last(&a)
    );
}

/// The print colour reaches the drawn wire vertices.
#[test]
fn print_display_color_reaches_the_wire_vertices() {
    let (mut a, id, owner) = dashed_line();
    let auth = a.history.authority.as_mut().unwrap();
    auth.set_object_print_color(&[id], hd::SOURCE_OBJECT, [255, 0, 0, 255])
        .unwrap();
    typed(&mut a, "PrintDisplay State=On\n");
    let c = crate::render::owner_wire_colors_for_tests(&a.scene, owner);
    assert!(!c.is_empty());
    assert!(
        c.iter().all(|c| c[0] == 1.0 && c[1] == 0.0 && c[2] == 0.0),
        "{c:?}"
    );
}

#[test]
fn display_toggles_record_no_undo_and_undo_keeps_them() {
    let (mut a, _, owner) = dashed_line();
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let state = doc.edit_state();
    typed(&mut a, "LinetypeDisplay\n");
    typed(&mut a, "PrintDisplay\n");
    let doc = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(doc.edit_state(), state, "no Undo step");
    assert!(doc.is_modified(), "saved with the document");
    // Undo undoes the linetype assignment and then the linetype table edit (which
    // restores the document's tables), never the toggles.
    typed(&mut a, "Undo\n");
    typed(&mut a, "Undo\n");
    assert!(
        a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .linetypes()
            .is_empty(),
        "{}",
        last(&a)
    );
    let t = a.history.authority.as_ref().unwrap().doc.display_toggles();
    assert!(!t.linetypes && t.print_widths, "{t:?}");
    assert_eq!(style(&a, owner).pattern, 0);
}

#[test]
fn the_toggles_survive_save_and_reopen() {
    let d = std::env::temp_dir().join(format!("nw-ltdisplay-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    for name in ["t.3dm", "t.narwhal"] {
        let (mut a, ..) = dashed_line();
        typed(&mut a, "LinetypeDisplay State=Off\n");
        typed(&mut a, "PrintDisplay State=On Thickness=3 Color=Display\n");
        let path = d.join(name);
        typed(&mut a, &format!("SaveAs {}\n", path.display()));
        let mut b = app();
        typed(&mut b, &format!("Open {}\n", path.display()));
        let t = b.history.authority.as_ref().unwrap().doc.display_toggles();
        assert!(!t.linetypes && t.print_widths, "{name}: {t:?} {}", last(&b));
        assert_eq!(t.print_thickness, 3.0, "{name}");
        assert!(!t.print_colors, "{name}: Color=Display kept");
        let owner = 0;
        assert_eq!(
            style(&b, owner).pattern,
            0,
            "{name}: drawn solid after reopen"
        );
    }
    std::fs::remove_dir_all(&d).unwrap();
}
