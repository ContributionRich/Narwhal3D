// SPDX-License-Identifier: GPL-3.0-or-later
//! SphereTangentToThreeSurfaces (#1866), a stepped command (`step_cmds`): three surfaces
//! (faces of exact solids or polysurfaces) are picked near the tangency points, and an
//! exact spherical surface of the given radius tangent to all three is added. MEASURED,
//! reference help: "creates a spherical surface of a given radius tangent to the three
//! selected surfaces ... It requires that the surfaces are selected relatively close to
//! the points of tangency"; "There does not always exist such a sphere"; options Radius
//! and Trim.
//!
//! The centre is solved on the exact faces (`crate::exact::sphere_tangent`); the result is
//! the exact `sphere` recipe's one spherical face, never a mesh. Where no such sphere
//! exists near the picks, the command says why and adds nothing. ONE Undo step.
//!
//! OURS (flagged): Radius=1 at first; each sphere sits on the side of each face the other
//! two picks lie on; Trim=Yes (the corner patch bounded by arcs) is not implemented yet and
//! says so, so Trim starts at No.

use super::step_cmds::{Ask, State};
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;

pub(super) const CMD: &str = "SphereTangentToThreeSurfaces";

/// Sticky options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub(super) radius: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        Self { radius: 1.0 }
    }
}

fn number(v: f64) -> String {
    super::draft_angle::number(v)
}

pub(super) fn prompt(st: &State, s: &Sticky) -> String {
    let which = ["first", "second", "third"];
    if st.sphere_pending.is_some() {
        return format!(
            "Point near the tangency on the {} surface",
            which[st.sphere_picks.len().min(2)]
        );
    }
    format!(
        "Select the {} surface near the tangency point ( Radius={} Trim=No )",
        which[st.sphere_picks.len().min(2)],
        number(s.radius)
    )
}

/// A typed option (`Ok(true)`: taken, ask again); Err is the message.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = word.split_once('=').unwrap_or((word, ""));
    let value = value.trim();
    if key.trim().eq_ignore_ascii_case("Radius") {
        return match value.parse::<f64>() {
            Ok(r) if r > 0.0 && r.is_finite() => {
                s.radius = r;
                Ok(true)
            }
            _ => Err(format!("{CMD}: type a radius above 0, as Radius=2")),
        };
    }
    if key.trim().eq_ignore_ascii_case("Trim") {
        return match value.to_ascii_lowercase().as_str() {
            "no" | "" => Ok(true),
            "yes" => Err(format!(
                "{CMD}: Trim=Yes (the corner patch) is not implemented yet; the whole sphere is made"
            )),
            _ => Err(format!("{CMD}: type Trim=Yes or Trim=No")),
        };
    }
    Ok(false)
}

impl App {
    /// A surface picked at `p`: after the third, the sphere is made.
    pub(super) fn sphere_tangent_pick(&mut self, id: String, p: Option<P3>) -> Changed {
        if let Err(e) = self.sphere_tangent_shape(&id) {
            return self.step_say(format!("{CMD}: {e}"));
        }
        let Some(p) = p else {
            // Typed by name: its point comes next.
            self.step_state().expect("running").1.sphere_pending = Some(id);
            return self.step_say(String::new());
        };
        let st = self.step_state().expect("running").1;
        st.sphere_picks.push((id, p));
        if st.sphere_picks.len() < 3 {
            st.ask = Ask::Face;
            return self.step_say(String::new());
        }
        let picks = std::mem::take(&mut st.sphere_picks);
        let made = self.sphere_tangent_make(&picks);
        self.step_finish(made)
    }

    fn sphere_tangent_shape(&self, id: &str) -> Result<std::sync::Arc<[u8]>, String> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == id)
            .ok_or("the object is no longer in the document")?;
        match o.geometry {
            Geometry::Solid(_) => self.exact_shape(hd::Id(o.id)),
            Geometry::Mesh { .. } => Err(format!(
                "'{}' is a mesh; select a surface",
                self.label_of(hd::Id(o.id))
            )),
            Geometry::Brep { .. } => Err(format!(
                "'{}' has no exact form here; this surface form is not implemented yet",
                self.label_of(hd::Id(o.id))
            )),
            _ => Err(format!(
                "'{}' is not a surface",
                self.label_of(hd::Id(o.id))
            )),
        }
    }

    /// The sphere added as ONE Undo step, or why not (nothing changed).
    fn sphere_tangent_make(&mut self, picks: &[(String, P3)]) -> Result<String, String> {
        let say = |e: String| format!("{CMD}: {e}");
        let shapes = picks
            .iter()
            .map(|(id, _)| self.sphere_tangent_shape(id))
            .collect::<Result<Vec<_>, _>>()
            .map_err(say)?;
        let r = self.shapec_sticky.step.sphere.radius;
        let [c, ..] = crate::exact::sphere_tangent(
            [&shapes[0], &shapes[1], &shapes[2]],
            [picks[0].1, picks[1].1, picks[2].1],
            r,
        )
        .map_err(say)?;
        let sphere = serde_json::json!({"kind": "sphere", "radius": r,
            "xform": [1, 0, 0, c[0], 0, 1, 0, c[1], 0, 0, 1, c[2], 0, 0, 0, 1]});
        // The sphere's one spherical face: a surface, as the reference makes.
        let recipe = serde_json::json!({"kind": "face", "a": sphere, "index": 1});
        let made = super::exact_solid(CMD, recipe)?;
        self.history
            .replace(
                &mut self.scene.doc,
                &[],
                vec![made],
                crate::edit::DEFAULT_COLOR,
            )
            .map_err(say)?;
        Ok(format!(
            "{CMD}: 1 sphere of radius {} at {},{},{}",
            number(r),
            number(c[0]),
            number(c[1]),
            number(c[2])
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Three faces at a box corner, radius 1: the sphere sits at (1,1,1) from the corner,
    /// an exact spherical surface touching each face, ONE Undo step; Undo removes it.
    #[test]
    fn box_corner_gives_unit_sphere() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n2,3,4\n6,7,4\n4\n");
        let b = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(
            &mut a,
            &format!("{CMD}\nRadius=1\n{b} 2,3.5,4.7\n{b} 2.6,3,4.4\n{b} 2.3,3.8,4\n"),
        );
        assert_eq!(last(&a), format!("{CMD}: 1 sphere of radius 1 at 3,4,5"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(undos(&a), before + 1, "ONE Undo step");
        let id = hd::Id(a.scene.doc.objects[1].id);
        let d = &a.history.authority.as_ref().unwrap().doc;
        let summary = d
            .object(id)
            .unwrap()
            .master
            .as_ref()
            .unwrap()
            .summary
            .clone();
        assert_eq!(
            summary["face_types"],
            serde_json::json!({"SPHERE": 1}),
            "{summary:?}"
        );
        assert_eq!(
            summary["airtight"],
            serde_json::Value::Bool(false),
            "a surface"
        );
        // Drawn where it is: every display vertex of the sphere is 1 from (3,4,5).
        let owner = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == id.0)
            .unwrap() as u32;
        let mut seen = 0;
        for s in a
            .scene
            .shaded
            .face_spans
            .iter()
            .filter(|s| s.owner == owner)
        {
            for p in &a.scene.shaded.positions[s.start as usize..(s.start + s.len) as usize] {
                let d = ((p[0] - 3.0).powi(2) + (p[1] - 4.0).powi(2) + (p[2] - 5.0).powi(2)).sqrt();
                assert!((d - 1.0).abs() < 1e-6, "{p:?}");
                seen += 1;
            }
        }
        assert!(seen > 0, "the sphere is drawn");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Three parallel faces: no sphere, said, nothing added.
    #[test]
    fn parallel_faces_say_no_sphere() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
        let b = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\n{b} 1,1,4\n{b} 2,2,0\n{b} 3,1,4\n"));
        let said = last(&a);
        assert!(said.contains("do not meet"), "{said}");
        assert!(said.ends_with("nothing changed"), "{said}");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(undos(&a), before);
    }

    /// Options: a bad radius and Trim=Yes are said; Esc leaves the document alone.
    #[test]
    fn options_and_escape() {
        let mut s = Sticky::default();
        assert_eq!(option("Radius=2.5", &mut s), Ok(true));
        assert_eq!(s.radius, 2.5);
        assert!(option("Radius=0", &mut s).is_err());
        assert!(option("Trim=Yes", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert_eq!(option("Trim=No", &mut s), Ok(true));
        assert_eq!(option("Other", &mut s), Ok(false));
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
        let b = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\n{b} 0,1,1\n"));
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(undos(&a), before);
    }
}
