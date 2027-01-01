//! Copy / Mirror Copy=Yes: every copy comes from ITS OWN source (exact geometry under the
//! copy transform) and keeps that source's attributes (layer, colour, user text), in ONE
//! Undo record -- checked after save + reload. A mixed solid + curve selection used to
//! give the solid's copy the curve's archive (the copy-source queue skipped solids) and
//! put solid copies on the current layer with default attributes.
use super::tests::{app, solid, typed};
use super::*;
use narwhal_host_document as hd;

fn setup() -> (App, Vec<hd::Id>) {
    let mut a = app();
    a.ensure_authority().unwrap();
    solid(&mut a, r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#);
    typed(&mut a, "Line\n20,0,0\n30,0,0\n");
    let ids: Vec<hd::Id> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
    assert_eq!(ids.len(), 2);
    let au = a.history.authority.as_mut().unwrap();
    for (k, id) in ids.iter().enumerate() {
        let mut l = au.doc.layers()[0].clone();
        l.name = format!("Src{k}");
        l.id = hd::Id::new_random();
        let id = *id;
        au.step("t", |t| {
            let layer = t.add_layer(l)?;
            t.set_object_layer(id, layer)?;
            t.set_object_color(id, 1, [10 * k as u8 + 5, 7, 9, 255])?;
            t.set_object_user_text(id, "who", Some(&format!("src{k}")))
        })
        .unwrap();
    }
    // Both sources in ONE group: each copy set must be a NEW group of its own.
    let objs: Vec<hd::Object> = ids
        .iter()
        .map(|i| au.doc.object(*i).unwrap().clone())
        .collect();
    au.step("g", |t| {
        let g = t.add_group("Group01")?;
        for mut o in objs {
            o.attributes.groups.push(g);
            t.replace_object(o)?;
        }
        Ok(())
    })
    .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.sync();
    (a, ids)
}

fn shape(d: &hd::Document, o: &hd::Object) -> String {
    match &o.master {
        Some(m) => {
            let s = &m.summary;
            format!(
                "{} {:?} {:?} {:?}",
                o.geometry.class,
                s.get("face_types"),
                s.get("bounds"),
                s.get("volume")
            )
        }
        None => format!(
            "{} {}",
            o.geometry.class,
            hd::testing::sha256_hex(&d.geometry_archive(o.id).unwrap())
        ),
    }
}

fn want(d: &hd::Document, src: hd::Id, m: &[f64; 16]) -> String {
    let t = d.transformed_object(src, m).unwrap();
    match &t.master {
        Some(_) => shape(d, &t),
        None => match &t.geometry.payload {
            hd::Payload::Archive(b) => {
                format!("{} {}", t.geometry.class, hd::testing::sha256_hex(b))
            }
            hd::Payload::Source => panic!("no archive"),
        },
    }
}

fn check(a: &mut App, ids: &[hd::Id], m: &[f64; 16], n: usize) {
    let dir = std::env::temp_dir().join(format!("nw-copysrc-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("c.3dm");
    a.history.authority.as_mut().unwrap().save(&p).unwrap();
    let d = hd::Document::open_3dm(&p).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let objs: Vec<&hd::Object> = d.objects().collect();
    assert_eq!(objs.len(), 4, "two sources, two copies");
    for (k, src) in ids.iter().enumerate() {
        let s = d.object(*src).expect("source kept");
        let copies: Vec<&&hd::Object> = objs
            .iter()
            .filter(|o| !ids.contains(&o.id) && o.geometry.class == s.geometry.class)
            .collect();
        assert_eq!(copies.len(), 1, "source {k}: one copy of its own class");
        let c = copies[0];
        if s.geometry.class == "ON_Brep" {
            // A solid copy is replayed from its transformed recipe: same exact shape
            // (bounds, volume) as its source moved, not byte-equal archives.
            let (got, exp) = (
                d.exact_bounds(c.id).unwrap(),
                d.placement_bounds_in(*src, m).unwrap(),
            );
            for i in 0..6 {
                assert!(
                    (got[i] - exp[i]).abs() < 1e-9,
                    "source {k}: bounds {got:?} vs {exp:?}"
                );
            }
            let vol = |id| {
                hd::brep_signed_volume(&d.geometry_archive(id).unwrap())
                    .unwrap()
                    .abs()
            };
            assert!((vol(c.id) - vol(*src)).abs() < 1e-9, "source {k}: volume");
        } else {
            assert_eq!(
                shape(&d, c),
                want(&d, *src, m),
                "source {k}: exact geometry"
            );
        }
        assert_eq!(
            d.layer_full_path(c.attributes.layer),
            Some(format!("Src{k}")),
            "layer {k}"
        );
        assert_eq!(c.attributes.color, s.attributes.color, "colour {k}");
        assert_eq!(c.attributes.color_source, s.attributes.color_source);
        assert_eq!(
            c.attributes.user_strings, s.attributes.user_strings,
            "user text {k}"
        );
    }
    // Groups: the copies form ONE new group, the sources keep theirs.
    let src_groups = &d.object(ids[0]).unwrap().attributes.groups;
    assert_eq!(src_groups.len(), 1);
    assert_eq!(&d.object(ids[1]).unwrap().attributes.groups, src_groups);
    let copy_groups: Vec<&Vec<hd::Id>> = objs
        .iter()
        .filter(|o| !ids.contains(&o.id))
        .map(|o| &o.attributes.groups)
        .collect();
    assert_eq!(copy_groups[0].len(), 1, "a copy is in one group");
    assert_eq!(copy_groups[0], copy_groups[1], "the copies share it");
    assert_ne!(copy_groups[0], src_groups, "a NEW group, not the source's");
    assert_eq!(d.groups().len(), 2);
}

/// Two copies at once (Copy with two targets): one new group per copy set.
#[test]
fn each_copy_set_of_a_group_is_its_own_new_group() {
    let (mut a, ids) = setup();
    a.scene.selected = vec![0, 1];
    typed(&mut a, "Copy\n0,0,0\n0,50,0\n0,100,0\n\n");
    let d = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(d.objects().count(), 6);
    let mut sets: Vec<Vec<hd::Id>> = d
        .objects()
        .filter(|o| !ids.contains(&o.id))
        .map(|o| o.attributes.groups.clone())
        .collect();
    sets.sort();
    sets.dedup();
    assert_eq!(sets.len(), 2, "{sets:?}");
    assert_eq!(d.groups().len(), 3);
}

#[test]
fn copy_of_a_mixed_selection_copies_each_source_with_its_attributes() {
    let (mut a, ids) = setup();
    let before = a.history.authority.as_ref().unwrap().doc.undo_count();
    a.scene.selected = vec![0, 1];
    typed(&mut a, "Copy\n0,0,0\n0,50,0\n\n");
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        before + 1,
        "ONE Undo record"
    );
    check(&mut a, &ids, &geom::translation([0.0, 50.0, 0.0]), 0);
}

#[test]
fn mirror_copy_of_a_mixed_selection_copies_each_source_with_its_attributes() {
    let (mut a, ids) = setup();
    a.scene.selected = vec![0, 1];
    typed(&mut a, "Mirror\nCopy=Yes\n0,-5,0\n1,-5,0\n");
    let mut m = [0.0; 16];
    // Reflection in the plane y = -5 (the view is Perspective: the mirror plane is
    // vertical through the picked line).
    m[0] = 1.0;
    m[5] = -1.0;
    m[7] = -10.0;
    m[10] = 1.0;
    m[15] = 1.0;
    check(&mut a, &ids, &m, 1);
}

/// Reported defect: Alt during a Gumball move drag leaves copies behind; each copy keeps
/// its source's layer, colour and user text, and the copies form one new group.
#[test]
fn gumball_alt_copy_keeps_each_sources_attributes() {
    let (mut a, ids) = setup();
    a.scene.selected = vec![0, 1];
    a.sync();
    let w = a.gumball_widget(a.scene.active).expect("gumball");
    let h = w
        .handles
        .iter()
        .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 1)
        .expect("move arrow");
    let line = &h.hot[0];
    let (x, y) = snap::project(a.scene.camera(), line[line.len() / 2]).unwrap();
    a.press_with(x, y, false, false);
    a.cursor(x + 3.0, y - 3.0);
    let now = std::time::Instant::now();
    a.gumball_alt(true, now);
    a.gumball_alt(false, now);
    a.cursor(x + 30.0, y - 30.0);
    a.release(x + 30.0, y - 30.0);
    let d = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(d.objects().count(), 4, "{:?}", a.hud.cmd.transcript());
    let m = geom::translation([0.0, a.gum_last, 0.0]);
    check(&mut a, &ids, &m, 7);
}
