// SPDX-License-Identifier: GPL-3.0-or-later
//! The block instance commands (#2012-#2017) through the command line.
use super::super::tests::{app, typed};
use super::*;
use crate::document::Geometry;

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}
fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}
fn undos(a: &App) -> usize {
    doc(a).undo_count()
}
fn refresh(a: &mut App) {
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.sync();
}
fn put(a: &mut App, g: Geometry) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    a.sync();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}
fn line(a: &mut App, x: f64) -> hd::Id {
    put(
        a,
        Geometry::Curve(crate::edit::line_curve([x, 0.0, 0.0], [x + 1.0, 0.0, 0.0])),
    )
}
fn at(x: f64, y: f64) -> [f64; 16] {
    [
        1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}
/// A definition `name` of one line, and instances placed by `xforms`.
fn block(a: &mut App, name: &str, xforms: &[[f64; 16]]) -> (hd::Id, Vec<hd::Id>) {
    let member = line(a, 0.0);
    let h = a.history.authority.as_mut().unwrap();
    let (def, first) = h
        .step("Block", |t| t.create_block(name, [0.0; 3], &[member]))
        .unwrap();
    let layer = h.layer().unwrap();
    let mut ids = vec![first];
    h.step("Insert", |t| {
        t.set_instance(first, def, &xforms[0])?;
        for x in &xforms[1..] {
            ids.push(t.insert(def, x, layer)?);
        }
        Ok(())
    })
    .unwrap();
    refresh(a);
    (def, ids)
}
fn choose(a: &mut App, ids: &[hd::Id]) {
    let pos = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
    a.scene.selected = ids.iter().map(|id| pos(id).unwrap() as u32).collect();
    a.sync();
}
fn def_of(a: &App, id: hd::Id) -> hd::Id {
    doc(a)
        .object(id)
        .unwrap()
        .geometry
        .instance
        .as_ref()
        .unwrap()
        .definition
}
fn xform_of(a: &App, id: hd::Id) -> [f64; 16] {
    doc(a)
        .object(id)
        .unwrap()
        .geometry
        .instance
        .as_ref()
        .unwrap()
        .xform
}
fn set_mode(a: &mut App, id: hd::Id, mode: u8) {
    let h = a.history.authority.as_mut().unwrap();
    let mut o = h.doc.object(id).unwrap().clone();
    o.attributes.mode = mode;
    h.step("Mode", |t| t.replace_object(o)).unwrap();
    refresh(a);
}
fn mirrored_x(x: f64) -> [f64; 16] {
    let mut m = at(x, 0.0);
    m[0] = -1.0;
    m
}

/// #2012: of 2 instances and 3 other objects, the 2 are added to the earlier selection;
/// hidden and locked instances (and those on hidden or locked layers) are skipped; no
/// Undo step.
#[test]
fn sel_block_instance_adds_the_selectable_instances() {
    let mut a = app();
    let (_, ids) = block(&mut a, "A", &[at(5.0, 0.0), at(9.0, 0.0)]);
    let others = [line(&mut a, 20.0), line(&mut a, 30.0), line(&mut a, 40.0)];
    choose(&mut a, &others[..1]);
    let before = undos(&a);
    typed(&mut a, "SelBlockInstance\n");
    assert_eq!(last(&a), "2 block instances added to selection.");
    let mut got = a.selected_ids();
    got.sort();
    let mut want = vec![ids[0], ids[1], others[0]];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(undos(&a), before);
    // Hidden and locked instances, and a locked layer.
    let (_, more) = block(&mut a, "B", &[at(0.0, 5.0), at(0.0, 9.0), at(0.0, 12.0)]);
    set_mode(&mut a, ids[0], hd::MODE_HIDDEN);
    set_mode(&mut a, ids[1], hd::MODE_LOCKED);
    let h = a.history.authority.as_mut().unwrap();
    let layer = h.new_layer(hd::Id::NIL).unwrap();
    let hidden = h.new_layer(hd::Id::NIL).unwrap();
    h.step("Layer", |t| {
        t.set_object_layer(more[1], layer)?;
        t.set_object_layer(more[2], hidden)
    })
    .unwrap();
    h.set_layer_flags(layer, None, Some(true)).unwrap();
    h.set_layer_flags(hidden, Some(false), None).unwrap();
    refresh(&mut a);
    a.scene.selected.clear();
    let before = undos(&a);
    typed(&mut a, "SelBlockInstance\n");
    assert_eq!(a.selected_ids(), vec![more[0]], "{}", last(&a));
    // The hidden ones are not even drawn; the projection itself leaves them out.
    assert_eq!(project(doc(&a)).unwrap().selectable(), vec![more[0]]);
    assert_eq!(undos(&a), before);
    typed(&mut a, "SelBlockInstance\n");
    assert_eq!(last(&a), "No block instances added to selection.");
}

/// #2013: a typed name selects its instances only; an unknown name and Esc change
/// nothing.
#[test]
fn sel_block_instance_named_selects_one_definition() {
    let mut a = app();
    let (_, a_ids) = block(&mut a, "A", &[at(5.0, 0.0), at(9.0, 0.0)]);
    let (_, b_ids) = block(&mut a, "B", &[at(0.0, 5.0)]);
    a.scene.selected.clear();
    let before = undos(&a);
    typed(&mut a, "SelBlockInstanceNamed\n");
    assert_eq!(a.prompt(), "Block definition name:");
    typed(&mut a, "a\n");
    let mut got = a.selected_ids();
    got.sort();
    let mut want = a_ids.clone();
    want.sort();
    assert_eq!(got, want, "{}", last(&a));
    a.scene.selected.clear();
    typed(&mut a, "SelBlockInstanceNamed\nC\n");
    assert_eq!(
        last(&a),
        "SelBlockInstanceNamed: there is no block definition named \"C\". Nothing changed."
    );
    assert!(a.selected_ids().is_empty());
    typed(&mut a, "SelBlockInstanceNamed\n");
    a.key(crate::app::Key::Esc, 0, "");
    assert!(a.blockc.pending.is_none());
    assert!(a.selected_ids().is_empty());
    typed(&mut a, "SelBlockInstanceNamed\nB\n");
    assert_eq!(a.selected_ids(), b_ids);
    assert_eq!(undos(&a), before);
}

/// #2014: of a mirrored, a twice-mirrored and an unmirrored instance only the first;
/// hidden and locked ones are skipped.
#[test]
fn sel_mirrored_blocks_selects_the_mirrored_one() {
    let mut a = app();
    let mut twice = at(5.0, 0.0);
    twice[0] = -1.0;
    twice[5] = -1.0;
    let (_, ids) = block(
        &mut a,
        "A",
        &[
            mirrored_x(0.0),
            twice,
            at(9.0, 0.0),
            mirrored_x(20.0),
            mirrored_x(30.0),
        ],
    );
    set_mode(&mut a, ids[3], hd::MODE_HIDDEN);
    set_mode(&mut a, ids[4], hd::MODE_LOCKED);
    a.scene.selected.clear();
    let before = undos(&a);
    typed(&mut a, "SelMirroredBlocks\n");
    assert_eq!(a.selected_ids(), vec![ids[0]], "{}", last(&a));
    assert_eq!(undos(&a), before);
}

/// #2015: 2 of 3 instances move to a copy; ids and transforms kept; different
/// definitions refused; one Undo; save and reopen keeps the definition.
#[test]
fn create_unique_block_moves_the_selected_instances_to_a_copy() {
    let mut a = app();
    let (def, ids) = block(&mut a, "A", &[at(5.0, 0.0), at(9.0, 0.0), at(0.0, 7.0)]);
    let (_, other) = block(&mut a, "B", &[at(0.0, 20.0)]);
    let xforms: Vec<_> = ids.iter().map(|i| xform_of(&a, *i)).collect();
    let before = undos(&a);
    choose(&mut a, &[ids[0], other[0]]);
    typed(&mut a, "CreateUniqueBlock\n");
    assert!(
        last(&a).contains("different block definitions"),
        "{}",
        last(&a)
    );
    assert_eq!(undos(&a), before);
    choose(&mut a, &ids[..2]);
    typed(&mut a, "CreateUniqueBlock\n");
    assert_eq!(a.prompt(), "Unique block definition name <A_1>:");
    typed(&mut a, "\n");
    assert_eq!(undos(&a), before + 1, "{}", last(&a));
    let copy = def_of(&a, ids[0]);
    assert_ne!(copy, def);
    assert_eq!(doc(&a).block(copy).unwrap().name, "A_1");
    assert_eq!((def_of(&a, ids[1]), def_of(&a, ids[2])), (copy, def));
    let now: Vec<_> = ids.iter().map(|i| xform_of(&a, *i)).collect();
    assert_eq!(now, xforms);
    let (src, dup) = (doc(&a).block(def).unwrap(), doc(&a).block(copy).unwrap());
    let (s, d) = (
        doc(&a).object(src.members[0]).unwrap(),
        doc(&a).object(dup.members[0]).unwrap(),
    );
    assert_eq!(s.geometry.class, d.geometry.class);
    assert_eq!(
        doc(&a).display(s.id).unwrap(),
        doc(&a).display(d.id).unwrap(),
        "an exact copy"
    );
    let path = std::env::temp_dir().join(format!("nw-unique-{}.3dm", std::process::id()));
    a.history.authority.as_mut().unwrap().save(&path).unwrap();
    let again = hd::Document::open_3dm(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(again.block(copy).unwrap().name, "A_1");
    typed(&mut a, "Undo\n");
    assert_eq!(def_of(&a, ids[0]), def);
    assert!(doc(&a).block(copy).is_none());
}

/// #2016: the selected instance shows the new definition, transform kept; All=No
/// leaves the others, All=Yes includes them; a replacement by itself records nothing.
#[test]
fn replace_block_swaps_the_definition() {
    let mut a = app();
    let (old, ids) = block(&mut a, "A", &[at(5.0, 0.0), at(9.0, 0.0)]);
    let (new, b) = block(&mut a, "B", &[at(0.0, 20.0)]);
    let x0 = xform_of(&a, ids[0]);
    let before = undos(&a);
    choose(&mut a, &ids[..1]);
    typed(&mut a, "ReplaceBlock\n");
    assert_eq!(
        a.prompt(),
        "Select replacement block instance ( All=No  SelectFromBlockDefinitionList  BlockDefinitionName ):"
    );
    typed(&mut a, "SelectFromBlockDefinitionList\n");
    assert!(a
        .hud
        .cmd
        .transcript()
        .iter()
        .any(|l| l.contains("is not implemented yet")));
    typed(&mut a, &format!("{}\n", b[0].to_uuid_string()));
    assert_eq!(undos(&a), before + 1, "{}", last(&a));
    assert_eq!((def_of(&a, ids[0]), def_of(&a, ids[1])), (new, old));
    assert_eq!(xform_of(&a, ids[0]), x0);
    typed(&mut a, "Undo\n");
    assert_eq!(def_of(&a, ids[0]), old);
    // All=Yes, by name.
    choose(&mut a, &ids[..1]);
    typed(&mut a, "ReplaceBlock\nAll=Yes\nBlockDefinitionName\nB\n");
    assert_eq!(
        (def_of(&a, ids[0]), def_of(&a, ids[1])),
        (new, new),
        "{}",
        last(&a)
    );
    let path = std::env::temp_dir().join(format!("nw-replace-{}.3dm", std::process::id()));
    a.history.authority.as_mut().unwrap().save(&path).unwrap();
    let again = hd::Document::open_3dm(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        again
            .object(ids[1])
            .unwrap()
            .geometry
            .instance
            .as_ref()
            .unwrap()
            .definition,
        new
    );
    // Itself: nothing changes, no Undo step.
    let n = undos(&a);
    choose(&mut a, &ids[..1]);
    typed(&mut a, "ReplaceBlock\nBlockDefinitionName\nB\n");
    assert_eq!(undos(&a), n, "{:?}", a.hud.cmd.transcript());
    assert!(
        a.hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("nothing changed")),
        "{:?}",
        a.hud.cmd.transcript()
    );
}

/// #2016: a replacement that would nest a definition in itself is refused.
#[test]
fn replace_block_refuses_a_nesting_cycle() {
    let mut a = app();
    let (inner, ids) = block(&mut a, "A", &[at(5.0, 0.0)]);
    // Outer holds an instance of A; pointing that member at Outer nests Outer in itself.
    let h = a.history.authority.as_mut().unwrap();
    let (outer, _) = h
        .step("Block", |t| t.create_block("Outer", [0.0; 3], &[ids[0]]))
        .unwrap();
    refresh(&mut a);
    let p = project(doc(&a)).unwrap();
    assert!(p.replace_nests(ids[0], outer));
    assert!(!p.replace_nests(ids[0], inner));
}

/// #2017: Mode=One on a rotated (2,3,4) instance gives scale 1 with the insertion point
/// and rotation kept; Mode=Auto on (2,2,5) gives (2,2,2); mirrored stays mirrored;
/// non-instances are skipped and counted; an unchanged run records no Undo step.
#[test]
fn block_reset_scale_resets_the_scale() {
    let mut a = app();
    let (c, s) = (0.5f64, (3.0f64).sqrt() / 2.0);
    let rs = |sx: f64, sy: f64, sz: f64, tx: f64| {
        [
            c * sx,
            -s * sy,
            0.0,
            tx,
            s * sx,
            c * sy,
            0.0,
            1.0,
            0.0,
            0.0,
            sz,
            2.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ]
    };
    let (_, ids) = block(
        &mut a,
        "A",
        &[
            rs(2.0, 3.0, 4.0, 3.0),
            rs(2.0, 2.0, 5.0, 6.0),
            rs(-2.0, 3.0, 4.0, 9.0),
        ],
    );
    let stray = line(&mut a, 40.0);
    let before = undos(&a);
    // Preselected: no options asked, the remembered mode (Auto by default) is used.
    choose(&mut a, &ids[1..2]);
    typed(&mut a, "BlockResetScale\n");
    let got = xform_of(&a, ids[1]);
    let want = rs(2.0, 2.0, 2.0, 6.0);
    assert!(
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
        "{got:?} {}",
        last(&a)
    );
    assert_eq!(undos(&a), before + 1);
    // Mode=One by the prompt, a non-instance among the picks.
    a.scene.selected.clear();
    typed(&mut a, "BlockResetScale\nMode=One\n");
    for id in [ids[0], ids[2], stray] {
        typed(&mut a, &format!("{}\n", id.to_uuid_string()));
    }
    typed(&mut a, "\n");
    assert!(
        last(&a).contains("1 object(s) that are not block instances skipped"),
        "{}",
        last(&a)
    );
    assert_eq!(undos(&a), before + 2);
    let got = xform_of(&a, ids[0]);
    let want = rs(1.0, 1.0, 1.0, 3.0);
    assert!(
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
        "{got:?}"
    );
    let m = affine(&xform_of(&a, ids[2])).unwrap();
    assert!(m.is_mirrored(), "mirroring kept");
    // Already at unit scale: nothing recorded.
    choose(&mut a, &ids[..1]);
    typed(&mut a, "BlockResetScale\n");
    assert_eq!(undos(&a), before + 2, "{}", last(&a));
    typed(&mut a, "Undo\n");
    let got = xform_of(&a, ids[0]);
    assert_eq!(got, rs(2.0, 3.0, 4.0, 3.0));
}

/// Acceptance: every command runs from the command line, has a help line and its
/// toolbar or menu row is enabled.
#[test]
fn the_commands_are_reachable() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    for n in NAMES {
        assert!(crate::app::HOST_RUN_COMMANDS.contains(n), "{n}");
        assert!(
            crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
            "{n}"
        );
        assert!(crate::help_lines::HELP.iter().any(|(k, _)| k == n), "{n}");
    }
    fn find(rows: &[MenuRow], key: &str) -> bool {
        rows.iter().any(|r| match r {
            MenuRow::Item {
                command: Some(c),
                enabled,
                ..
            } => c == key && *enabled,
            MenuRow::Submenu { rows, .. } => find(rows, key),
            _ => false,
        })
    }
    let c = a.hud.chrome.as_ref().unwrap();
    assert!(c
        .menus()
        .iter()
        .any(|(_, rows)| find(rows, "selblockinstance")));
    for n in NAMES {
        let key = n.to_lowercase();
        let buttons: Vec<_> = c
            .flyouts()
            .values()
            .flatten()
            .chain(c.toolbar_tabs().iter().flat_map(|t| &t.1))
            .filter(|b| {
                b.command.as_deref() == Some(key.as_str())
                    || b.right_command.as_deref() == Some(key.as_str())
            })
            .collect();
        assert!(!buttons.is_empty(), "{key} button");
        for b in buttons {
            let right = b.command.as_deref() != Some(key.as_str());
            assert!(c.button_enabled(b, right), "{key} button disabled");
        }
    }
}

/// #2015: the copy of a solid member is exact: the same face types and volume, measured
/// by OCCT on its own master.
#[cfg(feature = "exact")]
#[test]
fn create_unique_block_copies_a_solid_exactly() {
    use crate::exact::Source;
    let mut a = app();
    let recipe =
        r#"{"kind":"cylinder","radius":2,"height":5,"xform":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}"#;
    let member = put(&mut a, Geometry::Solid(Source::Recipe(recipe.into())));
    let h = a.history.authority.as_mut().unwrap();
    let (def, first) = h
        .step("Block", |t| t.create_block("Can", [0.0; 3], &[member]))
        .unwrap();
    refresh(&mut a);
    choose(&mut a, &[first]);
    typed(&mut a, "CreateUniqueBlock\nTin\n");
    let copy = def_of(&a, first);
    assert_ne!(copy, def, "{}", last(&a));
    let measure = |d: hd::Id| {
        let id = doc(&a).block(d).unwrap().members[0];
        let m = doc(&a).object(id).unwrap().master.clone().unwrap();
        (
            m.summary.get("face_types").cloned(),
            m.summary.get("volume").cloned(),
        )
    };
    let (faces, volume) = measure(copy);
    assert_eq!((faces.clone(), volume.clone()), measure(def));
    assert!(faces.is_some() && volume.is_some());
    assert_eq!(doc(&a).block(copy).unwrap().name, "Tin");
}
