// SPDX-License-Identifier: GPL-3.0-or-later
//! MoveUntrimmedFace (#1872) and MoveUntrimmedEdge (#1871), stepped commands (`step_cmds`):
//! one face or edge of a polysurface moved by two points, the joined faces around it
//! adjusted. MEASURED (reference help): MoveUntrimmedFace "moves an untrimmed polysurface
//! face. The surrounding joined surfaces are adjusted to accommodate the new face
//! orientation"; MoveUntrimmedEdge "moves the edge of an untrimmed polysurface face"; steps
//! "Select a face" / "Select an edge of an untrimmed face", "Pick a point to move from",
//! "Pick a point to move to"; "All adjusted faces must be either planar or easy to stretch";
//! the one option is Copy.
//!
//! The move is geometry_core's certified exact local move (the MoveFace / MoveEdge path,
//! `effects_move_parts::moved_part`): a recipe solid becomes the `local_move` recipe, so it
//! replays exactly after save + reload; ONE Undo step. Before moving, every adjusted face --
//! for a face, the faces sharing an edge with it; for an edge, every face touching its ends
//! -- is measured on its exact surface and must be planar.
//!
//! OURS (flagged): curved adjusted faces ("easy to stretch" extrusions) are refused as not
//! implemented yet; Copy starts at No and Copy=Yes adds the moved copy on the current layer,
//! the original unchanged; a face or edge is picked by a click or typed as the object's
//! name and a point on the part ("name x,y,z"); whether an OCCT face is trimmed is not
//! checked (the local move itself refuses boundaries it cannot rebuild).

use super::effects_move_parts as mp;
use super::step_cmds::{Ask, State};
use super::{App, Changed};
use crate::document::Geometry;
use crate::exact;
use crate::tess::P3;

pub(super) const FACE: &str = "MoveUntrimmedFace";
pub(super) const EDGE: &str = "MoveUntrimmedEdge";

/// Sticky options (both commands).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sticky {
    pub(super) copy: bool,
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

pub(super) fn first_ask(name: &str) -> Ask {
    if name == FACE {
        Ask::Face
    } else {
        Ask::EdgeSrf
    }
}

pub(super) fn prompt(name: &str, st: &State, s: &Sticky) -> String {
    let opts = format!("( Copy={} )", yes(s.copy));
    match st.ask {
        Ask::Face => format!("Select a face to move {opts}"),
        Ask::EdgeSrf => format!("Select an edge of an untrimmed face {opts}"),
        Ask::From => format!("Point to move from {opts}"),
        _ => {
            let _ = name;
            format!("Point to move to {opts}")
        }
    }
}

/// A typed option (`Ok(true)`: taken); Err is the message.
pub(super) fn option(name: &str, word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim().to_ascii_lowercase())),
        None => (word.trim(), None),
    };
    if !key.eq_ignore_ascii_case("Copy") {
        return Ok(false);
    }
    s.copy = match value.as_deref() {
        None => !s.copy,
        Some("yes") => true,
        Some("no") => false,
        Some(_) => return Err(format!("{name}: Copy is Yes or No")),
    };
    Ok(true)
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl App {
    /// The exact solid `name` and its BRep bytes.
    fn untrimmed_solid(&self, name: &str) -> Result<(exact::Source, Vec<u8>), String> {
        let o = (self.scene.doc.objects.iter())
            .find(|o| o.id_string() == name)
            .ok_or_else(|| format!("no object named '{name}'"))?;
        let Geometry::Solid(source) = &o.geometry else {
            let label = self.label_of(narwhal_host_document::Id(o.id));
            return Err(format!("'{label}' is not a polysurface"));
        };
        let bytes = exact::brep_bytes(source)?;
        Ok((source.clone(), bytes))
    }

    /// Typed text at a part step: "name x,y,z", the part of `name` at that point.
    pub(super) fn untrimmed_typed(&mut self, name: &'static str, word: &str) -> Changed {
        let st = self.step_state().expect("running").1;
        if !matches!(st.ask, Ask::Face | Ask::EdgeSrf) {
            return match super::round_hole::typed_point(word) {
                Some(p) => self.untrimmed_point(name, p),
                None => self.step_say(format!("{name}: {word}: type a point, as 1,2,0")),
            };
        }
        let what = if name == FACE { "face" } else { "edge" };
        // "name x,y,z"; or the name, then a point on the part; or a point on the named one.
        let (object, at) = match word.split_once(char::is_whitespace) {
            Some((o, p)) => (
                o.trim().to_string(),
                super::round_hole::typed_point(p.trim()),
            ),
            None => match (super::round_hole::typed_point(word), st.surface.clone()) {
                (Some(p), Some(o)) => (o, Some(p)),
                _ => (word.trim().to_string(), None),
            },
        };
        let Some(at) = at else {
            if let Err(e) = self.untrimmed_solid(&object) {
                return self.step_say(format!("{name}: {e}"));
            }
            self.step_state().expect("running").1.surface = Some(object);
            return self.step_say(format!("{name}: type a point on the {what} to move"));
        };
        let object = object.as_str();
        let part = self.untrimmed_solid(object).and_then(|(_, bytes)| {
            if name == FACE {
                mp::face_at_point(&bytes, at)
            } else {
                mp::edge_at_point(&bytes, at)
            }
        });
        match part {
            Ok(id) => self.untrimmed_part(name, object.to_string(), id),
            Err(e) => self.step_say(format!("{name}: {e}")),
        }
    }

    /// A click: the face or edge under the cursor, or a point.
    pub(super) fn untrimmed_click(&mut self, name: &'static str, x: f64, y: f64) -> Changed {
        let ask = self.step_state().expect("running").1.ask.clone();
        match ask {
            Ask::Face => match self.face_at(x, y) {
                Some((o, id)) => self.untrimmed_part(name, o, id),
                None => self.step_say(format!("{name}: there is no face under the cursor")),
            },
            Ask::EdgeSrf => match self.edge_at(x, y) {
                Some((o, id)) => self.untrimmed_part(name, o, id as u32),
                None => self.step_say(format!("{name}: there is no edge under the cursor")),
            },
            _ => match self.snapped(x, y) {
                Some(p) => self.untrimmed_point(name, p.point),
                None => Changed::default(),
            },
        }
    }

    /// The face or edge picked: refused at once when an adjusted face is curved.
    fn untrimmed_part(&mut self, name: &'static str, object: String, id: u32) -> Changed {
        if let Err(e) = self.untrimmed_adjusted(name, &object, id) {
            return self.step_say(format!("{name}: {e}"));
        }
        let st = self.step_state().expect("running").1;
        st.untrimmed = Some((object, id));
        st.points.clear();
        st.ask = Ask::From;
        self.step_say(String::new())
    }

    /// The faces the move adjusts (1-based), each measured planar on its exact surface.
    pub(super) fn untrimmed_adjusted(
        &self,
        name: &str,
        object: &str,
        id: u32,
    ) -> Result<Vec<u32>, String> {
        let (_, bytes) = self.untrimmed_solid(object)?;
        let faces = mp::subshapes(&bytes, exact::COMPONENT_FACE)?;
        let edges = mp::subshapes(&bytes, exact::COMPONENT_EDGE)?;
        let faces_of = |e: u32| -> Result<Vec<u32>, String> {
            serde_json::from_value(mp::signature(&bytes, 5, e)?)
                .map_err(|e| format!("edge faces could not be read ({e})"))
        };
        let mut adjusted: Vec<u32> = Vec::new();
        if name == FACE {
            if id == 0 || id as usize > faces.len() {
                return Err(format!("face {id} is out of range"));
            }
            for e in 1..=edges.len() as u32 {
                let f = faces_of(e)?;
                if f.contains(&id) {
                    adjusted.extend(f.into_iter().filter(|&k| k != id));
                }
            }
        } else {
            if id == 0 || id as usize > edges.len() {
                return Err(format!("edge {id} is out of range"));
            }
            // Every face touching the edge's ends (its own two faces included).
            let o = (self.scene.doc.objects.iter())
                .find(|o| o.id_string() == object)
                .ok_or("the object is gone")?;
            let line = (self.scene.exact.get(&o.id))
                .and_then(|d| d.edges.get(id as usize - 1).cloned())
                .ok_or("the edge has no exact display")?;
            let (Some(&a), Some(&b)) = (line.first(), line.last()) else {
                return Err("the edge has no ends".into());
            };
            for end in [a, b] {
                let d = mp::part_distances(&bytes, 0, end)?;
                let tol = crate::commands::DOCUMENT_TOLERANCE;
                adjusted.extend((1..).zip(d).filter(|(_, d)| *d <= tol).map(|(k, _)| k));
            }
            adjusted.extend(faces_of(id)?);
        }
        adjusted.sort_unstable();
        adjusted.dedup();
        for &k in &adjusted {
            let face = faces.get(k as usize - 1).ok_or("a face is out of range")?;
            if mp::face_plane(face)?.is_none() {
                return Err(format!(
                    "face {k} is adjusted by this move and is curved; stretching curved faces \
                     is not implemented yet (adjusted faces must be planar)"
                ));
            }
        }
        Ok(adjusted)
    }

    /// The point to move from, then to (which runs the move).
    fn untrimmed_point(&mut self, name: &'static str, p: P3) -> Changed {
        let st = self.step_state().expect("running").1;
        match st.ask {
            Ask::From => {
                st.points = vec![p];
                st.ask = Ask::To;
                self.step_say(String::new())
            }
            Ask::To => {
                let made = self.untrimmed_run(name, p);
                self.step_finish(made)
            }
            _ => self.step_say(format!("{name}: select the part to move")),
        }
    }

    fn untrimmed_run(&mut self, name: &'static str, to: P3) -> Result<String, String> {
        let say = |e: String| format!("{name}: {e}");
        let st = &self.shapec.as_ref().expect("running").step;
        let (object, id) = st.untrimmed.clone().expect("the part");
        let v = sub(to, st.points[0]);
        if v.iter().all(|c| *c == 0.0) {
            return Err(say("the move is zero".into()));
        }
        let (source, bytes) = self.untrimmed_solid(&object).map_err(say)?;
        let moved = mp::moved_part(name, &source, &bytes, name == FACE, id, v).map_err(say)?;
        let copy = self.shapec_sticky.step.untrimmed.copy;
        let label = self.label_of(narwhal_host_document::Id(
            (self.scene.doc.objects.iter())
                .find(|o| o.id_string() == object)
                .map(|o| o.id)
                .unwrap_or_default(),
        ));
        if copy {
            self.add_named(name, vec![moved], vec![None]).map_err(say)?;
        } else {
            self.history
                .modify(&mut self.scene.doc, std::slice::from_ref(&object), |g| {
                    *g = moved.clone();
                    Ok(())
                })
                .map_err(say)?;
        }
        let what = if name == FACE { "face" } else { "edge" };
        let n = |x: f64| narwhal_command_core::text::format_num(x);
        Ok(format!(
            "{name}: {what} {id} of '{label}' moved by {},{},{}{}",
            n(v[0]),
            n(v[1]),
            n(v[2]),
            if copy { " (a copy)" } else { "" }
        ))
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn volume(a: &App, k: usize) -> f64 {
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        let bytes = a.exact_shape(id).unwrap();
        exact::inspect_brep(&bytes).unwrap().volume
    }

    fn bounds(a: &App, k: usize) -> (P3, P3) {
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        let bytes = a.exact_shape(id).unwrap();
        exact::tight_bounds(&exact::Source::Master(bytes.to_vec())).unwrap()
    }

    fn close(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    /// The top face of a unit box moved up by 1: the four side faces stretch, the volume
    /// doubles exactly, ONE Undo step; Undo restores it.
    #[test]
    fn the_top_face_moves_up_and_the_sides_stretch() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let b = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(&mut a, &format!("{FACE}\n{b} 0.5,0.5,1\n0,0,0\n0,0,1\n"));
        assert!(said(&a).contains("moved by 0,0,1"), "{}", said(&a));
        assert_eq!(undos(&a), before + 1, "ONE Undo step");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!((volume(&a, 0) - 2.0).abs() < 1e-9, "{}", volume(&a, 0));
        let (lo, hi) = bounds(&a, 0);
        assert!(
            close(lo, [0.0; 3]) && close(hi, [1.0, 1.0, 2.0]),
            "{lo:?} {hi:?}"
        );
        typed(&mut a, "Undo\n");
        assert!((volume(&a, 0) - 1.0).abs() < 1e-9);
    }

    /// Copy=Yes keeps the original and adds the moved copy.
    #[test]
    fn copy_keeps_the_original() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let b = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("{FACE}\nCopy=Yes\n{b} 1,0.5,0.5\n0,0,0\n1,0,0\n"),
        );
        assert!(said(&a).contains("(a copy)"), "{}", said(&a));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!((volume(&a, 0) - 1.0).abs() < 1e-9);
        assert!((volume(&a, 1) - 2.0).abs() < 1e-9);
    }

    /// An edge of a box moved sideways: the two faces at it tilt, the volume changes as a
    /// prism's (a unit box with its top front edge moved by 0.5 along Y has a trapezoid
    /// section of area (1 + 0.5) / 2: volume 0.75).
    #[test]
    fn an_edge_moves_and_its_faces_tilt() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n1,1,0\n1\n");
        let b = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        // The top edge at y = 0, z = 1 moved to y = 0.5: the front face leans back.
        typed(&mut a, &format!("{EDGE}\n{b} 0.5,0,1\n0,0,0\n0,0.5,0\n"));
        assert!(said(&a).contains("moved by 0,0.5,0"), "{}", said(&a));
        assert_eq!(undos(&a), before + 1);
        assert!((volume(&a, 0) - 0.75).abs() < 1e-9, "{}", volume(&a, 0));
    }

    /// A cylinder's cap next to its curved side face is refused by name; nothing changes.
    #[test]
    fn a_curved_adjusted_face_is_refused() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n1\n2\n");
        let c = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(&mut a, &format!("{FACE}\n{c} 0,0,2\n"));
        assert!(
            said(&a).contains("is curved; stretching curved faces is not implemented yet"),
            "{}",
            said(&a)
        );
        assert_eq!(undos(&a), before);
        typed(&mut a, &format!("{EDGE}\n{c} 0,1,2\n"));
        assert!(said(&a).contains("is curved"), "{}", said(&a));
    }
}
