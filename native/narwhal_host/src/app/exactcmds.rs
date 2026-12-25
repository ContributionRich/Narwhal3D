// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact-solid commands the host runs itself (NEW in the native host): ExtractSrf.
//!
//! * ExtractSrf: the picked faces of exact solids and polysurfaces become their own
//!   single-face surfaces. Every face is the source's own OCCT face (geometry_core
//!   `delete_faces_v1` removing all the OTHER faces: never refit, healed or tessellated),
//!   so a cylinder's side stays one CYLINDER face. With `Copy=No` the source becomes the
//!   open polysurface of the remaining faces (an exact open shell, never reported as a
//!   solid). ONE Undo record.
//!
//! OURS (intended, reported): the prompt wording; ExtractSrf `Copy=No` and
//! `OutputLayer=Input` defaults; a face of an object with a recipe is its exact `face` recipe
//! replayed (and carries it); a recipe-less master has every other face removed; the
//! remainder keeps no recipe (no recipe kind removes faces); when the removed faces split
//! it so the rest is no single valid shell, each remaining face stays its own surface.

use super::{App, Changed};
use crate::document::Geometry;
use narwhal_command_core::protocol::StepKind;
use narwhal_host_document as hd;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    ExtractSrf,
}

const NAMES: [(&str, Kind); 1] = [("ExtractSrf", Kind::ExtractSrf)];

/// The command names this module runs (for `HOST_RUN_COMMANDS`).
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    NAMES.iter().map(|(n, _)| *n).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Faces,
}

pub(super) struct Running {
    kind: Kind,
    step: Step,
    /// ExtractSrf: (object, 0-based face) picked.
    faces: Vec<(hd::Id, u32)>,
    copy: bool,
    output_input: bool,
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        geometry: true,
    }
}

fn face_count(m: &hd::Master) -> u64 {
    m.summary
        .get("face_types")
        .and_then(Value::as_object)
        .map_or(0, |f| f.values().filter_map(Value::as_u64).sum())
}

impl App {
    pub(super) fn exc_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let (name, kind) = NAMES
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let mut r = Running {
            kind,
            step: Step::Faces,
            faces: Vec::new(),
            copy: false,
            output_input: true,
        };
        match kind {
            Kind::ExtractSrf => {
                for &(obj, part, index) in &self.sel_parts {
                    if part == narwhal_host_select::PartKind::Face {
                        r.faces.push((hd::Id(obj.to_le_bytes()), index));
                    }
                }
                if !r.faces.is_empty() {
                    // Preselected faces run at once (as every preselected command).
                    self.exc = Some(r);
                    return Some(self.exc_execute());
                }
            }
        }
        self.exc = Some(r);
        self.sync();
        Some(quiet())
    }

    pub(super) fn exc_prompt(&self) -> Option<String> {
        let r = self.exc.as_ref()?;
        let yn = |b: bool| if b { "Yes" } else { "No" };
        Some(match r.step {
            Step::Faces => format!(
                "Select surfaces to extract. Press Enter when done ( Copy={} OutputLayer={} ):",
                yn(r.copy),
                if r.output_input { "Input" } else { "Current" }
            ),
        })
    }

    pub(super) fn exc_step_kind(&self) -> Option<StepKind> {
        match self.exc.as_ref()?.step {
            Step::Faces => None,
        }
    }

    fn exc_end(&mut self, msg: String, changed: bool) -> Changed {
        self.exc = None;
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn exc_cancel(&mut self) -> Changed {
        let name = match self.exc.as_ref().map(|r| r.kind) {
            Some(Kind::ExtractSrf) | None => "ExtractSrf",
        };
        self.exc_end(format!("{name} cancelled"), false)
    }

    fn exc_say(&mut self, msg: String) -> Changed {
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    /// Picks a face for ExtractSrf (`id`, 1-based face as `face_at` numbers them):
    /// a second pick of the same face removes it again.
    pub(super) fn exc_pick_face(&mut self, id: hd::Id, face1: u32) {
        let Some(r) = self.exc.as_mut() else { return };
        let f = (id, face1.saturating_sub(1));
        match r.faces.iter().position(|x| *x == f) {
            Some(k) => {
                r.faces.remove(k);
            }
            None => r.faces.push(f),
        }
        let part = (
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            f.1,
        );
        match self.sel_parts.iter().position(|p| *p == part) {
            Some(k) => {
                self.sel_parts.remove(k);
            }
            None => self.sel_parts.push(part),
        }
    }

    pub(super) fn exc_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(step) = self.exc.as_ref().map(|r| r.step) else {
            return Changed::default();
        };
        match step {
            Step::Faces => {
                let hit = self.face_at(x, y).and_then(|(name, i)| {
                    let o = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .find(|o| o.id_string() == name)?;
                    Some((hd::Id(o.id), i))
                });
                match hit {
                    Some((id, i)) => {
                        self.exc_pick_face(id, i);
                        self.sync();
                        quiet()
                    }
                    None => self.exc_say(
                        "ExtractSrf: there is no face of a solid or polysurface under the cursor"
                            .into(),
                    ),
                }
            }
        }
    }

    pub(super) fn exc_input(&mut self, line: &str) -> Changed {
        let text = line.trim();
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        match r.step {
            Step::Faces => {
                if text.is_empty() {
                    if r.faces.is_empty() {
                        return self.exc_end("ExtractSrf cancelled".into(), false);
                    }
                    return self.exc_execute();
                }
                let (opt, val) = match text.split_once('=') {
                    Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
                    None => (text.to_string(), None),
                };
                if opt.eq_ignore_ascii_case("Copy") {
                    r.copy = match val.as_deref() {
                        Some("yes") => true,
                        Some("no") => false,
                        _ => !r.copy,
                    };
                } else if opt.eq_ignore_ascii_case("OutputLayer") {
                    r.output_input = match val.as_deref() {
                        Some("input") => true,
                        Some("current") => false,
                        _ => !r.output_input,
                    };
                } else {
                    return self.exc_say(format!("ExtractSrf: unknown option {text}"));
                }
                self.sync();
                quiet()
            }
        }
    }

    /// ExtractSrf on the picked faces, ONE Undo record.
    fn exc_execute(&mut self) -> Changed {
        let Some(r) = self.exc.as_ref() else {
            return Changed::default();
        };
        let (faces, copy, input) = (r.faces.clone(), r.copy, r.output_input);
        let (msg, changed) = match self.extract_surfaces(&faces, copy, input) {
            Ok(n) => (format!("ExtractSrf: extracted {n} surface(s)"), true),
            Err(e) => (format!("ExtractSrf: {e}"), false),
        };
        if changed {
            self.sel_parts.clear();
        }
        self.exc_end(msg, changed)
    }

    /// The exact single-face surface objects and remainders for `faces`; returns how
    /// many faces were extracted. Nothing changes on any refusal.
    pub(super) fn extract_surfaces(
        &mut self,
        faces: &[(hd::Id, u32)],
        copy: bool,
        input_layer: bool,
    ) -> Result<usize, String> {
        let mut per: Vec<(hd::Id, Vec<u32>)> = Vec::new();
        for &(id, f) in faces {
            match per.iter_mut().find(|(i, _)| *i == id) {
                Some((_, v)) => {
                    if !v.contains(&f) {
                        v.push(f)
                    }
                }
                None => per.push((id, vec![f])),
            }
        }
        if per.is_empty() {
            return Err("pick faces first".into());
        }
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("no document: edits need the native document")?;
        let current = a.layer()?;
        let mut replace = Vec::new();
        let mut delete = Vec::new();
        let mut add = Vec::new();
        let mut made = 0;
        for (id, picked) in &per {
            let source = a.doc.object(*id).ok_or("the picked object is gone")?;
            let label = if source.attributes.name.is_empty() {
                "the object".to_string()
            } else {
                source.attributes.name.clone()
            };
            let master = source.master.as_ref().ok_or_else(|| {
                format!("{label} has no exact master (extracting its faces is not implemented yet)")
            })?;
            let total = face_count(master) as u32;
            if total <= 1 {
                return Err(format!(
                    "{label} is a single surface -- there is no face to extract from it"
                ));
            }
            if let Some(bad) = picked.iter().find(|f| **f >= total) {
                return Err(format!("{label} has no face {}", bad + 1));
            }
            let layer = if input_layer {
                source.attributes.layer
            } else {
                current
            };
            let recipe = source.geometry.recipe().map(str::to_string);
            // One face as its own exact master: with a recipe, the exact `face` recipe
            // replayed (the source's own OCCT face); without one, the master with every
            // OTHER face removed.
            let single = |f: u32| -> Result<(hd::Master, Option<String>), String> {
                let from_recipe = recipe.as_deref().and_then(|r| {
                    let fr = format!(r#"{{"kind":"face","a":{r},"index":{}}}"#, f + 1);
                    let bytes = crate::exact::replay(&fr).ok()?;
                    let m = hd::Master::measure(bytes.into()).ok()?;
                    (face_count(&m) == 1).then_some((m, fr))
                });
                if let Some((m, fr)) = from_recipe {
                    return Ok((m, Some(fr)));
                }
                let others: Vec<u32> = (0..total).filter(|k| *k != f).collect();
                let one = a
                    .doc
                    .object_without_faces(*id, &others)
                    .map_err(|e| e.message().to_string())?;
                Ok((
                    one.master.ok_or("the extracted face lost its master")?,
                    None,
                ))
            };
            for &f in picked {
                let (m, face_recipe) = single(f)?;
                let mut o = a
                    .doc
                    .object_from_master(m, layer, face_recipe.as_deref())
                    .map_err(|e| e.message().to_string())?;
                o.attributes.groups.clear();
                o.attributes.name.clear();
                add.push(o);
                made += 1;
            }
            if !copy {
                if picked.len() as u32 == total {
                    delete.push(*id);
                } else {
                    match a.doc.object_without_faces(*id, picked) {
                        Ok(rest) => replace.push(rest),
                        Err(_) => {
                            // OURS: the remaining faces are not one valid shell (the
                            // removed faces split it, as a cylinder's side parting its
                            // two discs): each remaining face stays its own exact surface.
                            delete.push(*id);
                            for f in (0..total).filter(|k| !picked.contains(k)) {
                                let (m, _) = single(f)?;
                                let mut o = a
                                    .doc
                                    .object_from_master(m, source.attributes.layer, None)
                                    .map_err(|e| e.message().to_string())?;
                                o.attributes = source.attributes.clone();
                                add.push(o);
                            }
                        }
                    }
                }
            }
        }
        let a = self.history.authority.as_mut().expect("checked");
        let mut tx = a.doc.begin("ExtractSrf");
        let done = (|| {
            for o in replace {
                tx.replace_object(o)?;
            }
            for id in delete {
                tx.delete_object(id)?;
            }
            for o in add {
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use serde_json::json;

    fn solid(a: &mut App, recipe: &str) -> hd::Id {
        a.ensure_authority().unwrap();
        let g = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }
    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    fn summary(a: &App, id: hd::Id) -> serde_json::Map<String, Value> {
        doc(a)
            .object(id)
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .summary
            .as_ref()
            .clone()
    }
    fn others(a: &App, id: hd::Id) -> Vec<hd::Id> {
        a.scene
            .doc
            .objects
            .iter()
            .map(|o| hd::Id(o.id))
            .filter(|i| *i != id)
            .collect()
    }
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }
    /// The 0-based face of `id` whose summary bounds are the plane z == `z`.
    fn face_at_z(a: &App, id: hd::Id, z: f64) -> u32 {
        let total = face_count(doc(a).object(id).unwrap().master.as_ref().unwrap()) as u32;
        (0..total)
            .find(|f| {
                let rest: Vec<u32> = (0..total).filter(|k| k != f).collect();
                let o = doc(a).object_without_faces(id, &rest).unwrap();
                let b = &o.master.unwrap().summary["bounds"];
                (b[2].as_f64().unwrap() - z).abs() < 1e-9
                    && (b[5].as_f64().unwrap() - z).abs() < 1e-9
            })
            .expect("a face there")
    }

    #[test]
    fn every_command_is_host_run() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
        }
    }

    /// One box face: a 1-face PLANE surface plus a 5-face OPEN polysurface, one Undo
    /// record; Undo gives the airtight 6-face solid back.
    #[test]
    fn extract_one_box_face_exactly() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let top = face_at_z(&a, id, 4.0);
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            top,
        )];
        let n = doc(&a).undo_count();
        typed(&mut a, "ExtractSrf\n");
        assert_eq!(
            last(&a),
            "ExtractSrf: extracted 1 surface(s)",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(doc(&a).undo_count(), n + 1);
        let rest = summary(&a, id);
        assert_eq!(rest["face_types"], json!({"PLANE": 5}));
        assert_eq!(rest["airtight"], Value::Bool(false));
        let new = others(&a, id);
        assert_eq!(new.len(), 1);
        let f = summary(&a, new[0]);
        assert_eq!(f["face_types"], json!({"PLANE": 1}));
        let b = f["bounds"].as_array().unwrap();
        assert!((b[2].as_f64().unwrap() - 4.0).abs() < 1e-9, "{b:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let back = summary(&a, id);
        assert_eq!(back["face_types"], json!({"PLANE": 6}));
        assert_eq!(back["airtight"], Value::Bool(true));
    }

    /// Copy=Yes keeps the solid airtight; the picked face is added beside it.
    #[test]
    fn extract_copy_keeps_the_solid() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let bottom = face_at_z(&a, id, 0.0);
        typed(&mut a, "ExtractSrf\nCopy=Yes\n");
        assert!(a.prompt().contains("Copy=Yes"), "{}", a.prompt());
        a.exc_pick_face(id, bottom + 1);
        typed(&mut a, "\n");
        assert_eq!(summary(&a, id)["airtight"], Value::Bool(true));
        assert_eq!(summary(&a, id)["face_types"], json!({"PLANE": 6}));
        assert_eq!(others(&a, id).len(), 1);
    }

    /// A cylinder's side comes out as ONE analytic CYLINDER face (never facets), with the
    /// exact `face` recipe that replays to it.
    #[test]
    fn extract_cylinder_side_stays_analytic() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let total = face_count(doc(&a).object(id).unwrap().master.as_ref().unwrap()) as u32;
        assert_eq!(total, 3);
        let side = (0..total)
            .find(|f| {
                let rest: Vec<u32> = (0..total).filter(|k| k != f).collect();
                let o = doc(&a).object_without_faces(id, &rest).unwrap();
                o.master.unwrap().summary["face_types"] == json!({"CYLINDER": 1})
            })
            .unwrap();
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            side,
        )];
        typed(&mut a, "ExtractSrf\n");
        let new: Vec<_> = others(&a, id)
            .into_iter()
            .filter(|n| summary(&a, *n)["face_types"] == json!({"CYLINDER": 1}))
            .collect();
        assert_eq!(new.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(
            doc(&a).object(id).is_none(),
            "the source is replaced by its parts"
        );
        // The two discs no longer form one shell: each stays its own exact disc.
        let rest: Vec<_> = others(&a, new[0]);
        assert_eq!(rest.len(), 2);
        for r in rest {
            assert_eq!(summary(&a, r)["face_types"], json!({"PLANE": 1}));
        }
        let r = doc(&a)
            .object(new[0])
            .unwrap()
            .geometry
            .recipe()
            .map(str::to_string);
        assert!(
            r.as_deref().is_some_and(|r| r.contains(r#""kind":"face""#)),
            "{r:?}"
        );
    }

    /// A single-face surface has nothing to extract: refused, nothing changes.
    #[test]
    fn extract_refuses_the_only_face() {
        let mut a = app();
        let id = solid(&mut a, r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#);
        let top = face_at_z(&a, id, 4.0);
        a.sel_parts = vec![(
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Face,
            top,
        )];
        typed(&mut a, "ExtractSrf\n");
        let face = others(&a, id)[0];
        let n = doc(&a).undo_count();
        a.sel_parts = vec![(
            u128::from_le_bytes(face.0),
            narwhal_host_select::PartKind::Face,
            0,
        )];
        typed(&mut a, "ExtractSrf\n");
        assert!(last(&a).contains("single surface"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), n);
    }
}
