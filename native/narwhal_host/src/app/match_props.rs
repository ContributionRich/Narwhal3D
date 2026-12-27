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
const MISSING: [&str; 6] = [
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
}
