// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping planes and lights: added as one Undo record, edited, moved, saved and
//! reopened in .3dm and .narwhal with every field kept.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::display::{
    ClippingPlane, DisplayGeometry, Light, Participation, LIGHT_LINEAR, LIGHT_POINT,
    LIGHT_RECTANGULAR, LIGHT_SPOT,
};
use narwhal_host_document::{Document, Id};

fn plane() -> ClippingPlane {
    ClippingPlane {
        plane: [
            [1.0, 2.0, 3.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0],
        ],
        extents: [-4.0, 5.0, -2.0, 3.0],
        enabled: true,
        viewports: vec![Id([7; 16]), Id([9; 16])],
        // Custom depth is kept through save and reopen (ON_ClippingPlane Depth).
        depth_enabled: true,
        depth: 2.5,
        // Objects Clipped lists are kept too (ON_ClippingPlane participation lists).
        participation: Participation {
            enabled: true,
            exclusion: false,
            objects: vec![Id([3; 16]), Id([4; 16])],
            layers: vec![0, 2],
        },
    }
}

fn spot() -> Light {
    Light {
        style: LIGHT_SPOT,
        on: true,
        location: [1.0, 2.0, 10.0],
        direction: [0.0, 0.0, -10.0],
        length: [0.0; 3],
        width: [0.0; 3],
        spot_angle: 0.5,
        color: [255, 200, 100, 255],
        intensity: 0.75,
        name: String::new(),
    }
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
}

fn same_plane(a: &ClippingPlane, b: &ClippingPlane) {
    for k in 0..4 {
        assert!(close(&a.plane[k], &b.plane[k]), "{a:?} vs {b:?}");
    }
    assert!(close(&a.extents, &b.extents), "{a:?} vs {b:?}");
    assert_eq!(a.enabled, b.enabled);
    assert_eq!(a.viewports, b.viewports);
    assert_eq!((a.depth_enabled, a.depth), (b.depth_enabled, b.depth));
    assert_eq!(a.participation, b.participation);
}

fn same_light(a: &Light, b: &Light) {
    assert_eq!(a.style, b.style);
    assert_eq!(a.on, b.on);
    assert!(close(&a.location, &b.location), "{a:?} vs {b:?}");
    assert!(close(&a.direction, &b.direction), "{a:?} vs {b:?}");
    assert!((a.spot_angle - b.spot_angle).abs() < 1e-9);
    assert!(close(&a.length, &b.length), "{a:?} vs {b:?}");
    assert!(close(&a.width, &b.width), "{a:?} vs {b:?}");
    assert_eq!(a.color, b.color);
    assert!((a.intensity - b.intensity).abs() < 1e-9);
}

fn made() -> (Document, Id, Id, Id) {
    let mut doc = Document::new().unwrap();
    let doc_layer = doc.current_layer();
    let mut t = doc.begin("ClippingPlane");
    let c = t.add_clipping_plane(&plane(), doc_layer).unwrap();
    assert!(t.commit());
    let mut t = doc.begin("Spotlight");
    let s = t.add_light(&spot(), doc_layer).unwrap();
    assert!(t.commit());
    let mut t = doc.begin("PointLight");
    let p = t
        .add_light(
            &Light {
                style: LIGHT_POINT,
                on: false,
                location: [-3.0, 0.0, 4.0],
                ..spot()
            },
            doc_layer,
        )
        .unwrap();
    assert!(t.commit());
    (doc, c, s, p)
}

#[test]
fn made_objects_read_back_exactly() {
    if !require_opennurbs() {
        return;
    }
    let (doc, c, s, p) = made();
    assert_eq!(
        doc.object(c).unwrap().geometry.class,
        "ON_ClippingPlaneSurface"
    );
    assert_eq!(doc.object(s).unwrap().geometry.class, "ON_Light");
    same_plane(&doc.clipping_plane(c).unwrap(), &plane());
    same_light(&doc.light(s).unwrap(), &spot());
    assert!(!doc.light(p).unwrap().on);
    assert_eq!(doc.light(p).unwrap().style, LIGHT_POINT);
    assert!(doc.light(c).is_none() && doc.clipping_plane(s).is_none());
    // The visible side is opposite the normal (openNURBS ON_ClippingPlaneInfo).
    let cp = doc.clipping_plane(c).unwrap();
    assert!(cp.clips([0.0, 0.0, 0.0])); // y = 0 < 2: the normal (-y) side
    assert!(!cp.clips([0.0, 5.0, 0.0]));
}

#[test]
fn round_trip_3dm_and_narwhal() {
    if !require_opennurbs() {
        return;
    }
    let (mut doc, c, s, p) = made();
    let dir = Scratch::new("cliplight");
    for name in ["a.3dm", "a.narwhal"] {
        let path = dir.file(name);
        if name.ends_with("3dm") {
            doc.save_3dm(&path).unwrap();
        } else {
            doc.save_narwhal(&path).unwrap();
        }
        let back = if name.ends_with("3dm") {
            Document::open_3dm(&path).unwrap()
        } else {
            Document::open_narwhal(&path).unwrap()
        };
        same_plane(&back.clipping_plane(c).expect(name), &plane());
        same_light(&back.light(s).expect(name), &spot());
        assert!(!back.light(p).expect(name).on, "{name}");
        assert_eq!(back.clipping_planes().len(), 1, "{name}");
        assert_eq!(back.lights().len(), 2, "{name}");
        // Saved again unchanged (kept objects), the light table still holds them.
        let again = dir.file(&format!("again-{name}"));
        let mut back = back;
        if name.ends_with("3dm") {
            back.save_3dm(&again).unwrap();
            assert_eq!(Document::open_3dm(&again).unwrap().lights().len(), 2);
        } else {
            back.save_narwhal(&again).unwrap();
            assert_eq!(Document::open_narwhal(&again).unwrap().lights().len(), 2);
        }
    }
}

#[test]
fn edits_moves_and_undo() {
    if !require_opennurbs() {
        return;
    }
    let (mut doc, c, s, _) = made();
    // Disable: one Undo record.
    let mut off = doc.clipping_plane(c).unwrap();
    off.enabled = false;
    let o = doc.object_with_clipping_plane(c, &off).unwrap();
    let mut t = doc.begin("DisableClippingPlane");
    t.replace_object(o).unwrap();
    assert!(t.commit());
    assert!(!doc.clipping_plane(c).unwrap().enabled);
    doc.undo().unwrap();
    assert!(doc.clipping_plane(c).unwrap().enabled);
    // A move carries the plane and the light.
    let m = [
        1.0, 0.0, 0.0, 10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let moved = doc.transformed_object(c, &m).unwrap();
    let ml = doc.transformed_object(s, &m).unwrap();
    let mut t = doc.begin("Move");
    t.replace_object(moved).unwrap();
    t.replace_object(ml).unwrap();
    assert!(t.commit());
    assert!(close(
        &doc.clipping_plane(c).unwrap().plane[0],
        &[11.0, 2.0, 3.0]
    ));
    assert!(close(&doc.light(s).unwrap().location, &[11.0, 2.0, 10.0]));
    doc.undo().unwrap();
    assert!(close(&doc.light(s).unwrap().location, &[1.0, 2.0, 10.0]));
    // Undo of the add removes it.
    doc.undo().unwrap();
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert!(doc.clipping_planes().is_empty() && doc.lights().is_empty());
    assert!(matches!(
        narwhal_host_document::display::decode(
            &narwhal_host_document::display::light_archive(&spot(), None).unwrap()
        )
        .unwrap(),
        DisplayGeometry::Light(_)
    ));
}

#[test]
fn what_names_them() {
    if !require_opennurbs() {
        return;
    }
    let (doc, c, s, p) = made();
    assert_eq!(doc.what(c).unwrap().type_name, "clipping plane");
    assert_eq!(doc.what(s).unwrap().type_name, "spot light");
    assert_eq!(doc.what(p).unwrap().type_name, "point light");
}

/// Custom depth keeps only a slab `depth` thick behind the plane visible: the plane's own
/// side and everything beyond the depth are clipped (help: commands/clippingplane).
#[test]
fn custom_depth_clips_beyond_the_depth() {
    let mut c = plane(); // normal -y through y = 2, depth 2.5
    let clipped = |c: &ClippingPlane, y: f64| {
        c.equations()
            .iter()
            .any(|e| e[0] * 1.0 + e[1] * y + e[2] * 3.0 + e[3] > 0.0)
    };
    assert!(clipped(&c, 1.0), "the normal side is clipped");
    assert!(
        !clipped(&c, 3.0) && !clipped(&c, 4.4),
        "inside the slab stays"
    );
    assert!(clipped(&c, 4.6), "beyond the depth is clipped");
    c.depth_enabled = false;
    assert_eq!(c.equations().len(), 1);
    assert!(
        !clipped(&c, 40.0),
        "no custom depth: all of the far side stays"
    );
}

/// Objects Clipped (help: commands/clippingplane): All clips everything; Include Selected
/// only the listed objects or layers; Exclude Selected all but them.
#[test]
fn objects_clipped_lists_choose_what_is_clipped() {
    let mut p = Participation::default();
    let (listed, other) = (Id([3; 16]), Id([5; 16]));
    assert!(p.clips(other, 1), "All");
    p.enabled = true;
    p.objects = vec![listed];
    p.layers = vec![2];
    assert!(
        p.clips(listed, 1) && p.clips(other, 2),
        "include: listed id or layer"
    );
    assert!(!p.clips(other, 1), "include: the rest is not clipped");
    p.exclusion = true;
    assert!(
        !p.clips(listed, 1) && !p.clips(other, 2),
        "exclude: listed spared"
    );
    assert!(p.clips(other, 1), "exclude: the rest is clipped");
}

/// A clipping plane's Label (MEASURED help: commands/clippingplane, Label None / Dot /
/// Text) is the openNURBS attribute ClippingPlaneLabelStyle: set, saved and reopened in
/// .3dm and .narwhal, and saved again unchanged; an unknown style is refused.
#[test]
fn label_style_survives_save_and_reopen() {
    if !require_opennurbs() {
        return;
    }
    let (mut doc, c, _, _) = made();
    assert_eq!(
        doc.object(c).unwrap().attributes.clip_label,
        0,
        "None by default"
    );
    let mut t = doc.begin("Label");
    t.set_object_name(c, "SEC").unwrap();
    t.set_object_clip_label(c, 2).unwrap();
    assert!(t.commit());
    let mut t = doc.begin("Label");
    assert!(t.set_object_clip_label(c, 3).is_err());
    drop(t);
    let dir = Scratch::new("cliplabel");
    for style in [1u8, 2] {
        let mut t = doc.begin("Label");
        t.set_object_clip_label(c, style).unwrap();
        assert!(t.commit());
        for name in ["a.3dm", "a.narwhal"] {
            let path = dir.file(&format!("{style}-{name}"));
            let three = name.ends_with("3dm");
            if three {
                doc.save_3dm(&path).unwrap();
            } else {
                doc.save_narwhal(&path).unwrap();
            }
            let open = |p: &std::path::Path| {
                if three {
                    Document::open_3dm(p).unwrap()
                } else {
                    Document::open_narwhal(p).unwrap()
                }
            };
            let mut back = open(&path);
            let a = &back.object(c).expect(name).attributes;
            assert_eq!((a.clip_label, a.name.as_str()), (style, "SEC"), "{name}");
            let again = dir.file(&format!("again-{style}-{name}"));
            if three {
                back.save_3dm(&again).unwrap();
            } else {
                back.save_narwhal(&again).unwrap();
            }
            assert_eq!(open(&again).object(c).unwrap().attributes.clip_label, style);
        }
    }
}

/// Section Style (MEASURED help: commands/clippingplane "Section Style: By Layer / Custom";
/// properties/object "Section Style: By Layer / By Parent / By Clipping Plane / Custom";
/// popup sectionstyle: Pattern (None / solid / hatch), colours, Boundary Show) is the
/// openNURBS ON_3dmObjectAttributes SectionAttributesSource + CustomSectionStyle: set on
/// the plane and on another object, saved and reopened in .3dm and .narwhal, saved again
/// unchanged, and removed again; unknown values are refused.
#[test]
fn section_style_survives_save_and_reopen() {
    use narwhal_host_document::SectionStyle;
    if !require_opennurbs() {
        return;
    }
    let (mut doc, c, other, _) = made();
    let a = &doc.object(c).unwrap().attributes;
    assert_eq!(
        (a.section_source, a.section_style.clone()),
        (0, None),
        "By Layer, none"
    );
    let solid = SectionStyle {
        fill: 2,
        fill_color: Some([200, 30, 40, 255]),
        boundary_visible: false,
        boundary_color: Some([1, 2, 3, 255]),
        boundary_width_scale: 1.5,
        hatch: false,
    };
    let viewport = SectionStyle::default();
    let mut t = doc.begin("Section Style");
    t.set_object_section_style(c, 1, Some(solid.clone()))
        .unwrap();
    t.set_object_section_style(other, 3, Some(viewport.clone()))
        .unwrap();
    assert!(t.commit());
    let mut t = doc.begin("Section Style");
    assert!(t.set_object_section_style(c, 4, None).is_err());
    let bad = SectionStyle {
        fill: 3,
        ..SectionStyle::default()
    };
    assert!(t.set_object_section_style(c, 1, Some(bad)).is_err());
    drop(t);
    let dir = Scratch::new("sectionstyle");
    let open = |p: &std::path::Path| {
        if p.extension().is_some_and(|e| e == "3dm") {
            Document::open_3dm(p).unwrap()
        } else {
            Document::open_narwhal(p).unwrap()
        }
    };
    let save = |d: &mut Document, p: &std::path::Path| {
        if p.extension().is_some_and(|e| e == "3dm") {
            d.save_3dm(p).unwrap()
        } else {
            d.save_narwhal(p).unwrap()
        }
    };
    for name in ["a.3dm", "a.narwhal"] {
        let path = dir.file(name);
        save(&mut doc, &path);
        let mut back = open(&path);
        let got = |d: &Document, id| {
            let a = &d.object(id).unwrap().attributes;
            (a.section_source, a.section_style.clone())
        };
        assert_eq!(
            got(&back, c),
            (1, Some(solid.clone())),
            "{name}: the plane's"
        );
        // MEASURED openNURBS ON_3dmObjectAttributes::Write: a custom style equal to the
        // default is not written -- it reads back as none (the default style).
        assert_eq!(got(&back, other), (3, None), "{name}: By Clipping Plane");
        let again = dir.file(&format!("again-{name}"));
        save(&mut back, &again);
        let mut twice = open(&again);
        assert_eq!(
            got(&twice, c),
            (1, Some(solid.clone())),
            "{name}: saved again"
        );
        let mut t = twice.begin("Section Style");
        t.set_object_section_style(c, 0, None).unwrap();
        assert!(t.commit());
        let gone = dir.file(&format!("gone-{name}"));
        save(&mut twice, &gone);
        assert_eq!(got(&open(&gone), c), (0, None), "{name}: removed");
    }
}

/// Linear and rectangular lights keep their sides through both files.
#[test]
fn lights_with_an_extent_round_trip() {
    if !require_opennurbs() {
        return;
    }
    let linear = Light {
        style: LIGHT_LINEAR,
        length: [0.0, 4.0, 1.0],
        ..spot()
    };
    let rectangular = Light {
        style: LIGHT_RECTANGULAR,
        length: [3.0, 0.0, 0.0],
        width: [0.0, 2.0, 0.0],
        direction: [1.0, 0.0, -2.0],
        ..linear.clone()
    };
    let mut doc = Document::new().unwrap();
    let layer = doc.current_layer();
    let mut t = doc.begin("lights");
    let ids = [&linear, &rectangular].map(|l| t.add_light(l, layer).unwrap());
    assert!(t.commit());
    let dir = Scratch::new("arealight");
    let (a, b) = (dir.file("a.3dm"), dir.file("a.narwhal"));
    doc.save_3dm(&a).unwrap();
    doc.save_narwhal(&b).unwrap();
    for back in [
        Document::open_3dm(&a).unwrap(),
        Document::open_narwhal(&b).unwrap(),
    ] {
        for (id, l) in ids.iter().zip([&linear, &rectangular]) {
            same_light(&back.light(*id).unwrap(), l);
        }
    }
}
