// SPDX-License-Identifier: GPL-3.0-or-later
//! The Properties panel API: each attribute edit is one Undo record and saves; the What
//! report says type, degree, control points, closed/periodic, extents, exact or mesh.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{records, write_fixture, write_structures_fixture};
use narwhal_host_document::{Document, Id, Representation};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

type Edit<'a> =
    dyn Fn(&mut narwhal_host_document::Transaction<'_>) -> narwhal_host_document::Result<()> + 'a;

#[test]
fn what_reports_type_degree_points_closure_extents_and_exactness() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("props-what");
    let f = s.file("f.3dm");
    write_fixture(&f).unwrap();
    let doc = Document::open_3dm(&f).unwrap();
    let w = |tag| doc.what(oid(tag)).unwrap();
    let circle = w(1);
    assert_eq!(
        (
            circle.type_name,
            circle.facts.degree,
            circle.facts.control_points
        ),
        ("closed curve", [2, -1], [9, -1])
    );
    assert_eq!(
        (
            circle.facts.closed[0],
            circle.facts.periodic[0],
            circle.representation.clone()
        ),
        (true, false, Representation::Exact)
    );
    let e = circle.facts.extents;
    assert!(
        (e[0] + 5.0).abs() < 1e-12 && (e[3] - 5.0).abs() < 1e-12 && (e[4] - 5.0).abs() < 1e-12,
        "{e:?}"
    );
    let cubic = w(2);
    assert_eq!(
        (
            cubic.type_name,
            cubic.facts.degree[0],
            cubic.facts.control_points[0],
            cubic.facts.closed[0]
        ),
        ("curve", 3, 6, false)
    );
    let surface = w(3);
    assert_eq!(
        (
            surface.type_name,
            surface.facts.degree,
            surface.facts.control_points
        ),
        ("surface", [2, 2], [4, 4])
    );
    let cylinder = w(4);
    assert_eq!(
        (
            cylinder.type_name,
            cylinder.facts.faces,
            cylinder.facts.solid
        ),
        ("closed polysurface", 3, true)
    );
    assert_eq!(cylinder.representation, Representation::Exact);
    assert_eq!(
        w(5).representation,
        Representation::MissingMaster,
        "a stand-in without its master is not the geometry"
    );
    let mesh = w(6);
    assert_eq!(
        (
            mesh.type_name,
            mesh.facts.faces,
            mesh.facts.vertices,
            mesh.representation
        ),
        ("mesh", 2, 4, Representation::Mesh)
    );
    assert_eq!((w(7).type_name, w(7).facts.vertices), ("point cloud", 2));
    let ext = w(8);
    assert_eq!(
        (ext.type_name, ext.representation),
        ("closed extrusion", Representation::Exact)
    );
    let st = s.file("st.3dm");
    write_structures_fixture(&st).unwrap();
    let structures = Document::open_3dm(&st).unwrap();
    assert_eq!(
        structures.what(oid(4)).unwrap().representation,
        Representation::Instance
    );
}

#[test]
fn property_edits_are_one_record_each_save_and_undo() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("props-edit");
    let src = s.file("st.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let dashed = doc.linetypes()[0].id;
    let template = doc.layers()[0].clone();
    let mut tx = doc.begin("Layer");
    let other_layer = tx.add_layer_path("Other", &template).unwrap();
    let red = tx.add_material("Blue", [0, 0, 255, 255]).unwrap();
    tx.commit();
    let id = oid(1);
    // A mode for every viewport, one for viewport 5, and hidden in the layout detail 6.
    let hidden = Id::parse_uuid(narwhal_host_document::HIDDEN_IN_DETAIL).unwrap();
    let modes = [(Id::NIL, oid(21)), (oid(5), oid(22)), (oid(6), hidden)];
    let start = doc.undo_count();
    let edits: Vec<Box<Edit<'_>>> = vec![
        Box::new(|tx| tx.set_object_name(id, "Bolt")),
        Box::new(move |tx| tx.set_object_layer(id, other_layer)),
        Box::new(|tx| tx.set_object_color(id, 1, [10, 20, 30, 255])),
        Box::new(move |tx| tx.set_object_linetype(id, 1, dashed)),
        Box::new(move |tx| tx.set_object_material(id, 1, red)),
        Box::new(|tx| tx.set_object_print_color(id, 1, [200, 100, 50, 255])),
        Box::new(|tx| tx.set_object_print_width(id, 1, 0.35)),
        Box::new(|tx| tx.set_object_linetype_scale(id, 2.5)),
        Box::new(|tx| tx.set_object_user_text(id, "Part", Some("M6"))),
        Box::new(move |tx| tx.set_object_display_modes(id, modes.to_vec())),
    ];
    for (k, edit) in edits.iter().enumerate() {
        let mut tx = doc.begin("Properties");
        edit(&mut tx).unwrap();
        assert!(tx.commit(), "edit {k} changed something");
        assert_eq!(doc.undo_count(), start + k + 1, "edit {k} is one record");
    }
    let check = |d: &Document| {
        let a = &d.object(id).unwrap().attributes;
        assert_eq!(
            (a.name.as_str(), a.layer, a.color_source, a.color),
            ("Bolt", other_layer, 1, [10, 20, 30, 255])
        );
        assert_eq!(
            (a.linetype_source, a.linetype, a.material_source, a.material),
            (1, dashed, 1, red)
        );
        assert_eq!(
            (
                a.print_color_source,
                a.print_color,
                a.print_width_source,
                a.print_width
            ),
            (1, [200, 100, 50, 255], 1, 0.35)
        );
        assert_eq!(
            a.linetype_scale, 2.5,
            "linetype scale survives save + reopen"
        );
        assert_eq!(a.display_modes, modes, "in this order");
        assert!(a
            .user_strings
            .contains(&("Part".to_string(), "M6".to_string())));
    };
    check(&doc);
    let out = s.file("edited.3dm");
    doc.save_3dm(&out).unwrap();
    check(&Document::open_3dm(&out).unwrap());
    // Read from a file with display modes, set anew: only the new one is saved.
    let mut again = Document::open_3dm(&out).unwrap();
    let mut tx = again.begin("Properties");
    tx.set_object_display_modes(id, modes[..1].to_vec())
        .unwrap();
    tx.commit();
    again.save_3dm(&s.file("again.3dm")).unwrap();
    let again = Document::open_3dm(&s.file("again.3dm")).unwrap();
    assert_eq!(
        again.object(id).unwrap().attributes.display_modes,
        modes[..1]
    );
    // refusals change nothing
    let mut tx = doc.begin("Properties");
    assert!(tx.set_object_layer(id, Id::new_random()).is_err());
    assert!(tx.set_object_linetype(id, 1, Id::new_random()).is_err());
    assert!(tx.set_object_material(id, 1, Id::new_random()).is_err());
    assert!(tx.set_object_color(id, 7, [0; 4]).is_err());
    assert!(tx.set_object_print_width(id, 2, 0.1).is_err());
    assert!(tx.set_object_linetype_scale(id, 0.0).is_err());
    let twice = vec![(oid(5), oid(21)), (oid(5), oid(22))];
    assert!(tx.set_object_display_modes(id, twice).is_err());
    assert!(tx.set_object_print_width(id, 1, f64::NAN).is_err());
    assert!(!tx.commit());
    for _ in 0..edits.len() + 1 {
        doc.undo().unwrap();
    }
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(
        records(&undone).unwrap(),
        records(&src).unwrap(),
        "every edit undoes exactly"
    );
}
