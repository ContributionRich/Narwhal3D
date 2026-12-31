// SPDX-License-Identifier: GPL-3.0-or-later
//! SetLinetype (#1753): the selected objects take a linetype by name, as ONE Undo step.
//! Attributes only: geometry is never touched.
//!
//! OURS (flagged): `ByLayer` and `ByParent` set the linetype source; `Continuous` (and
//! every document linetype, matched case-insensitively) sets an object linetype. A name
//! the document does not hold is refused by name; nothing is created.
use crate::authority::Authority;
use narwhal_host_document as hd;

pub(super) const PROMPT: &str = "Linetype name ( ByLayer  ByParent  Continuous ):";

/// The source and linetype a typed answer names.
fn resolve(doc: &hd::Document, text: &str) -> Result<(u8, hd::Id), String> {
    let t = text.trim();
    if t.eq_ignore_ascii_case("ByLayer") {
        return Ok((hd::SOURCE_LAYER, hd::Id::NIL));
    }
    if t.eq_ignore_ascii_case("ByParent") {
        return Ok((hd::SOURCE_PARENT, hd::Id::NIL));
    }
    if t.eq_ignore_ascii_case("Continuous") {
        return Ok((hd::SOURCE_OBJECT, hd::Id::NIL));
    }
    doc.linetypes()
        .iter()
        .find(|l| l.name.eq_ignore_ascii_case(t))
        .map(|l| (hd::SOURCE_OBJECT, l.id))
        .ok_or_else(|| format!("no linetype named {t:?}"))
}

/// Applies the answer to `ids`; nothing changes (and no Undo step) when every object
/// already has it.
pub(super) fn answer(a: &mut Authority, ids: &[hd::Id], line: &str) -> Result<String, String> {
    let (source, lt) = resolve(&a.doc, line)?;
    let todo: Vec<hd::Id> = ids
        .iter()
        .copied()
        .filter(|id| {
            a.doc.object(*id).is_some_and(|o| {
                o.attributes.linetype_source != source || o.attributes.linetype != lt
            })
        })
        .collect();
    if todo.is_empty() {
        return Ok(format!("Linetype already {:?}", line.trim()));
    }
    a.set_object_linetype(&todo, source, lt)
        .map(|n| format!("Set the linetype of {n} object(s) to {:?}", line.trim()))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn attrs(a: &super::super::App, k: usize) -> (u8, hd::Id) {
        let id = hd::Id(a.scene.doc.objects[k].id);
        let o = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap();
        (o.attributes.linetype_source, o.attributes.linetype)
    }

    fn undos(a: &super::super::App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    #[test]
    fn set_linetype_by_name_and_source_one_undo_and_refusal() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,1,0\n4,1,0\n");
        let dashed = a
            .history
            .authority
            .as_mut()
            .unwrap()
            .step("lt", |t| {
                t.add_linetype("Dashed", vec![(1.0, true), (0.5, false)])
            })
            .unwrap();
        a.scene.selected = vec![0, 1];
        let n = undos(&a);
        typed(&mut a, "SetLinetype\ndashed\n");
        assert_eq!(attrs(&a, 0), (hd::SOURCE_OBJECT, dashed));
        assert_eq!(attrs(&a, 1), (hd::SOURCE_OBJECT, dashed));
        assert_eq!(undos(&a), n + 1, "one Undo step for both");
        assert_eq!(a.scene.selected.len(), 2, "selection kept");
        // The same again changes nothing and records nothing.
        typed(&mut a, "SetLinetype\nDashed\n");
        assert_eq!(undos(&a), n + 1);
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("Linetype already \"Dashed\"")));
        // An unknown name is refused; nothing changes.
        typed(&mut a, "SetLinetype\nHidden\n");
        assert_eq!(attrs(&a, 0), (hd::SOURCE_OBJECT, dashed));
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("no linetype named \"Hidden\"")));
        // ByParent / ByLayer / Continuous set the source.
        typed(&mut a, "SetLinetype\nByParent\n");
        assert_eq!(attrs(&a, 0), (hd::SOURCE_PARENT, hd::Id::NIL));
        typed(&mut a, "SetLinetype\nContinuous\n");
        assert_eq!(attrs(&a, 1), (hd::SOURCE_OBJECT, hd::Id::NIL));
        typed(&mut a, "SetLinetype\nByLayer\n");
        assert_eq!(attrs(&a, 0), (hd::SOURCE_LAYER, hd::Id::NIL));
        // Undo returns the previous linetype.
        typed(&mut a, "Undo\n");
        assert_eq!(attrs(&a, 0), (hd::SOURCE_OBJECT, hd::Id::NIL));
    }
}
