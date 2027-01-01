// SPDX-License-Identifier: GPL-3.0-or-later
//! MatchProperties (#1465), run by the host itself in the `shape_cmds` session: the
//! objects to change, then the object to match; the chosen attributes of the matched
//! object are copied onto each, as ONE Undo step. Geometry is never touched.
//!
//! OURS (flagged): the attributes the document holds are toggles, all on by default --
//! Name, Layer, Color (with its source), Linetype (with its source and pattern scale),
//! PrintColor, PrintWidth, Material and UserText (the matched object's keys are set on
//! each target; the target's other keys stay). Section style, hyperlink, custom render
//! mesh, shadows and isocurve density are not implemented yet: naming one says so.
//!
//! MatchAnnotation (#1862), in the same session: the annotations to change, then the
//! annotation to match (MEASURED commands/matchannotation.htm: those two steps, no
//! options). Each text, leader and dimension takes the matched one's annotation style
//! and own text height (its arrows and other sizes come with the style); points and text
//! stay. ONE Undo step; nothing to change records none. OURS: other objects among the
//! changed ones are skipped and counted; a source that is no text, leader or dimension
//! is refused by name.
use super::App;
use narwhal_host_document as hd;

/// The toggles, in prompt order.
pub(super) const TOGGLES: [&str; 8] = [
    "Name",
    "Layer",
    "Color",
    "Linetype",
    "PrintColor",
    "PrintWidth",
    "Material",
    "UserText",
];

/// Properties the document does not hold yet.
const MISSING: &[&str] = &[
    "SectionStyle",
    "Hyperlink",
    "RenderMesh",
    "CastShadows",
    "ReceiveShadows",
    "IsocurveDensity",
];

pub(super) type Sticky = [bool; 8];

pub(super) fn options(s: &Sticky) -> String {
    let rows: Vec<String> = TOGGLES
        .iter()
        .zip(s)
        .map(|(n, on)| format!("{n}={}", if *on { "Yes" } else { "No" }))
        .collect();
    format!("( {} )", rows.join("  "))
}

/// One typed option word (`Name`, `Name=No`); `Ok(false)`: not an option.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word.trim(), None),
    };
    if let Some(m) = MISSING.iter().find(|m| m.eq_ignore_ascii_case(key)) {
        return Err(format!("MatchProperties: {m} is not implemented yet"));
    }
    let Some(k) = TOGGLES.iter().position(|t| t.eq_ignore_ascii_case(key)) else {
        return Ok(false);
    };
    s[k] = match value {
        None => !s[k],
        Some(v) if v.eq_ignore_ascii_case("Yes") => true,
        Some(v) if v.eq_ignore_ascii_case("No") => false,
        Some(v) => return Err(format!("MatchProperties: {key}={v}: Yes or No")),
    };
    Ok(true)
}

impl App {
    /// Copies the chosen attributes of `source` onto every one of `targets` (object
    /// names) as ONE Undo step.
    pub(super) fn match_properties_apply(
        &mut self,
        targets: &[String],
        source: &str,
        on: Sticky,
    ) -> Result<String, String> {
        let id_of = |a: &App, n: &str| {
            a.scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == n)
                .map(|o| hd::Id(o.id))
        };
        let src = id_of(self, source).ok_or("the object to match is gone")?;
        let ids: Vec<hd::Id> = targets
            .iter()
            .filter_map(|n| id_of(self, n))
            .filter(|id| *id != src)
            .collect();
        if ids.is_empty() {
            return Err("nothing to change".into());
        }
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or_else(|| "no document".to_string())?;
        let s = a
            .doc
            .object(src)
            .ok_or("the object to match is gone")?
            .attributes
            .clone();
        a.step("MatchProperties", |t| {
            for &id in &ids {
                if on[0] {
                    t.set_object_name(id, &s.name)?;
                }
                if on[1] {
                    t.set_object_layer(id, s.layer)?;
                }
                if on[2] {
                    t.set_object_color(id, s.color_source, s.color)?;
                }
                if on[3] {
                    t.set_object_linetype(id, s.linetype_source, s.linetype)?;
                    t.set_object_linetype_scale(id, s.linetype_scale)?;
                }
                if on[4] {
                    t.set_object_print_color(id, s.print_color_source, s.print_color)?;
                }
                if on[5] {
                    t.set_object_print_width(id, s.print_width_source, s.print_width)?;
                }
                if on[6] {
                    t.set_object_material(id, s.material_source, s.material)?;
                }
                if on[7] {
                    for (k, v) in &s.user_strings {
                        t.set_object_user_text(id, k, Some(v))?;
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        let k = ids.len();
        Ok(format!(
            "MatchProperties: {k} object{} matched",
            if k == 1 { "" } else { "s" }
        ))
    }
}

/// MatchAnnotation's targets and source: a text, leader or dimension (no dot, no hatch).
fn matchable_annotation(doc: &hd::Document, id: hd::Id) -> bool {
    doc.object(id)
        .is_some_and(|o| o.geometry.class != "ON_TextDot")
        && doc
            .annotation_info(id)
            .is_ok_and(|i| i.kind != hd::annotation::AnnotationKind::Hatch)
}

impl App {
    /// MatchAnnotation's pick filter: is scene object `k` a text, leader or dimension?
    pub(super) fn match_annotation_pickable(&self, k: u32) -> bool {
        let Some(o) = self.scene.doc.objects.get(k as usize) else {
            return false;
        };
        (self.history.authority.as_ref())
            .is_some_and(|a| matchable_annotation(&a.doc, hd::Id(o.id)))
    }

    /// MatchAnnotation: every annotation of `targets` takes the style and own text height
    /// of `source`, as ONE Undo step.
    pub(super) fn match_annotation_apply(
        &mut self,
        targets: &[String],
        source: &str,
    ) -> Result<String, String> {
        let id_of = |a: &App, n: &str| {
            a.scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == n)
                .map(|o| hd::Id(o.id))
        };
        let src = id_of(self, source).ok_or("the annotation to match is gone")?;
        let ids: Vec<hd::Id> = targets
            .iter()
            .filter_map(|n| id_of(self, n))
            .filter(|id| *id != src)
            .collect();
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or_else(|| "no document".to_string())?;
        let is_annotation = |id: hd::Id| matchable_annotation(&a.doc, id);
        if !is_annotation(src) {
            return Err("the object to match is not a text, leader or dimension".into());
        }
        let (annotations, skipped): (Vec<hd::Id>, Vec<hd::Id>) =
            ids.into_iter().partition(|id| is_annotation(*id));
        let mut changed = 0;
        if !annotations.is_empty() {
            let mut tx = a.doc.begin("MatchAnnotation");
            for &id in &annotations {
                match tx.match_annotation(id, src) {
                    Ok(true) => changed += 1,
                    Ok(false) => {}
                    Err(e) => return Err(e.message().to_string()),
                }
            }
            if changed > 0 {
                tx.commit();
            }
        }
        let mut msg = match changed {
            0 => "MatchAnnotation: nothing to change".to_string(),
            1 => "MatchAnnotation: 1 annotation matched".to_string(),
            k => format!("MatchAnnotation: {k} annotations matched"),
        };
        if !skipped.is_empty() {
            let k = skipped.len();
            msg.push_str(&format!(
                "; {k} object{} skipped (not an annotation)",
                if k == 1 { "" } else { "s" }
            ));
        }
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::Geometry;

    fn put(a: &mut App, g: Geometry) -> String {
        a.ensure_authority().unwrap();
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        n
    }

    fn attrs(a: &App, n: &str) -> hd::Attributes {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == n)
            .unwrap();
        let d = &a.history.authority.as_ref().unwrap().doc;
        d.object(hd::Id(o.id)).unwrap().attributes.clone()
    }

    fn geom(a: &App, n: &str) -> String {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == n)
            .unwrap();
        format!("{:?}", o.geometry)
    }

    fn layer(a: &mut App, name: &str) -> hd::Id {
        let id = hd::Id::new_random();
        let l = hd::Layer {
            id,
            name: name.into(),
            parent: hd::Id::NIL,
            color: [0, 0, 0, 255],
            visible: true,
            locked: false,
            plot_color: None,
            plot_weight: 0.0,
        };
        let au = a.history.authority.as_mut().unwrap();
        au.step("t", |t| t.add_layer(l).map(|_| ())).unwrap();
        id
    }

    /// A red on L1, B blue on L2 named x: match A to B -> A blue, on L2, named x, with
    /// B's user text; A's geometry unchanged; Undo restores A in ONE step.
    fn setup(a: &mut App) -> (String, String, hd::Id, hd::Id) {
        let ga = Geometry::Point([1.0, 2.0, 3.0]);
        let na = put(a, ga);
        let nb = put(a, Geometry::Point([5.0, 5.0, 5.0]));
        let (l1, l2) = (layer(a, "L1"), layer(a, "L2"));
        let (ia, ib) = (
            hd::Id(a.scene.doc.objects[0].id),
            hd::Id(a.scene.doc.objects[1].id),
        );
        let au = a.history.authority.as_mut().unwrap();
        au.step("t", |t| {
            t.set_object_layer(ia, l1)?;
            t.set_object_color(ia, 1, [255, 0, 0, 255])?;
            t.set_object_layer(ib, l2)?;
            t.set_object_color(ib, 1, [0, 0, 255, 255])?;
            t.set_object_name(ib, "x")?;
            t.set_object_user_text(ib, "k", Some("v"))
        })
        .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        (na, nb, l1, l2)
    }

    #[test]
    fn match_all_copies_every_attribute_in_one_undo() {
        let mut a = app();
        let (na, nb, l1, l2) = setup(&mut a);
        let before = geom(&a, &na);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "MatchProperties\n");
        a.shapec_pick_solid_for_test(1);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("MatchProperties: 1 object matched"), "{t}");
        let at = attrs(&a, &na);
        assert_eq!(
            (at.layer, at.color, at.name.as_str()),
            (l2, [0, 0, 255, 255], "x")
        );
        assert_eq!(at.user_strings, vec![("k".to_string(), "v".to_string())]);
        assert_eq!(geom(&a, &na), before);
        assert_eq!(attrs(&a, &nb).name, "x");
        typed(&mut a, "Undo\n");
        let at = attrs(&a, &na);
        assert_eq!(
            (at.layer, at.color, at.name.as_str()),
            (l1, [255, 0, 0, 255], "")
        );
        assert!(at.user_strings.is_empty());
    }

    #[test]
    fn layer_toggle_off_keeps_the_layer_and_still_matches_colour() {
        let mut a = app();
        let (na, _, l1, _) = setup(&mut a);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "MatchProperties\n");
        typed(&mut a, "Layer\n");
        assert!(a.hud.cmd.transcript().last().unwrap().contains("Layer=No"));
        a.shapec_pick_solid_for_test(1);
        let at = attrs(&a, &na);
        assert_eq!((at.layer, at.color), (l1, [0, 0, 255, 255]));
    }

    #[test]
    fn unheld_properties_are_refused_by_name() {
        let mut s: Sticky = [true; 8];
        let e = option("Hyperlink", &mut s).unwrap_err();
        assert!(e.contains("not implemented yet"), "{e}");
        assert_eq!(option("Material=No", &mut s), Ok(true));
        assert!(!s[6]);
        assert_eq!(option("Banana", &mut s), Ok(false));
    }

    /// MatchAnnotation (#1862): on the structures fixture (styles Mech, current, and
    /// Arch) a Mech dimension matched to an Arch one takes Arch and its text height,
    /// its points and text unchanged, in ONE Undo step that Undo takes back; a text takes
    /// another text's own height; a curve among the targets is skipped and counted; a
    /// curve as the source is refused by name and changes nothing.
    #[test]
    fn match_annotation_takes_style_and_height_and_keeps_points() {
        use super::super::annot::info;
        assert!(hd::opennurbs_available(), "this test must not skip");
        let dir = std::env::temp_dir().join(format!("nw-matchann-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("styles.3dm");
        hd::testing::write_structures_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        std::fs::remove_dir_all(&dir).ok();
        let newest = |a: &App| hd::Id(a.scene.doc.objects.last().unwrap().id);
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let style = |a: &App, n: &str| a.annotation_style_named(n).unwrap();
        typed(&mut a, "DimAligned\n0,100,0\n3,104,0\n0,105,0\n");
        let d1 = newest(&a);
        typed(&mut a, "SetCurrentAnnotationStyle\nArch\n");
        typed(&mut a, "DimAligned\n0,120,0\n6,120,0\n0,122,0\n");
        let d2 = newest(&a);
        typed(&mut a, "Line\n50,0,0\n60,0,0\n");
        let line = newest(&a);
        let before = info(&a, d1);
        assert_eq!(before.dim_style, style(&a, "Mech"));
        let want = info(&a, d2);
        assert_eq!(want.dim_style, style(&a, "Arch"));
        assert_ne!(
            before.text_height, want.text_height,
            "the styles differ in height"
        );
        let pos = |a: &App, id: hd::Id| {
            a.scene
                .doc
                .objects
                .iter()
                .position(|o| o.id == id.0)
                .unwrap() as u32
        };
        let n = undos(&a);
        a.scene.selected = vec![pos(&a, d1), pos(&a, line)];
        a.sync();
        typed(&mut a, "MatchAnnotation\n");
        // The select prompt takes only annotations: the curve is blocked from picks
        // (clicks and windows alike), the dimensions are not.
        assert!(!a.pick_admits(pos(&a, line) as usize));
        assert!(a.pick_blocked().contains(&line.0));
        assert!(a.pick_admits(pos(&a, d2) as usize));
        a.shapec_pick_solid_for_test(pos(&a, d2));
        // Outside the command the curve is pickable again.
        assert!(a.pick_admits(pos(&a, line) as usize));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains(
                "MatchAnnotation: 1 annotation matched; 1 object skipped (not an annotation)"
            ),
            "{t}"
        );
        assert_eq!(undos(&a), n + 1, "one Undo step");
        let after = info(&a, d1);
        assert_eq!(after.dim_style, want.dim_style);
        assert_eq!(after.text_height, want.text_height);
        assert_eq!(after.points, before.points, "the points stay");
        assert_eq!(after.text, before.text);
        typed(&mut a, "Undo\n");
        let back = info(&a, d1);
        assert_eq!(
            (back.dim_style, back.text_height),
            (before.dim_style, before.text_height)
        );

        // A text's own height comes along.
        typed(&mut a, "Text\nHeight=2.5\n0,140,0\nAb\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let t1 = newest(&a);
        typed(&mut a, "Text\nHeight=0.75\n0,150,0\nCd\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let t2 = newest(&a);
        a.scene.selected = vec![pos(&a, t2)];
        a.sync();
        typed(&mut a, "MatchAnnotation\n");
        a.shapec_pick_solid_for_test(pos(&a, t1));
        assert_eq!(info(&a, t2).text_height_override, Some(2.5));
        assert_eq!(info(&a, t2).text, "Cd");
        // Again: already matched, nothing to change, no Undo step.
        let n = undos(&a);
        a.scene.selected = vec![pos(&a, t2)];
        a.sync();
        typed(&mut a, "MatchAnnotation\n");
        a.shapec_pick_solid_for_test(pos(&a, t1));
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("nothing to change"));
        assert_eq!(undos(&a), n);

        // A curve as the source: refused by name, nothing changes.
        let was = info(&a, d1);
        a.scene.selected = vec![pos(&a, d1)];
        a.sync();
        typed(&mut a, "MatchAnnotation\n");
        a.shapec_pick_solid_for_test(pos(&a, line));
        assert!(
            a.hud.cmd.transcript().last().unwrap().contains(
                "MatchAnnotation: the object to match is not a text, leader or dimension"
            ),
            "{:?}",
            a.hud.cmd.transcript().last()
        );
        assert_eq!(info(&a, d1), was);
        assert_eq!(undos(&a), n);
    }
}
