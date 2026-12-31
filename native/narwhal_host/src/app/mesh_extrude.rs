// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtrudeMesh (#1743): an open mesh extruded along a direction into a closed mesh.
//!
//! The faces are copied by an exact translation and every naked edge is joined to its
//! copy by a quad side, so the result is exact (meshes are flat-faced). Options typed on
//! the line: `Distance=<d>` (asked for when missing), `Direction=x,y,z` (OURS default: the
//! area-weighted normal of the mesh) and `Solid=Yes|No` (`No`: the source faces are left
//! out, so the base stays open). A closed mesh has no naked edge to make sides from and is
//! refused. OURS: the whole mesh is extruded (face sub-selection is not implemented yet);
//! the result replaces the source as ONE Undo step and keeps its attributes.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use std::collections::HashMap;

const NAME: &str = "ExtrudeMesh";
type P3 = [f64; 3];

/// `key=value` words after a command name (a bare word is `(word, "")`).
pub(super) fn options(line: &str) -> Vec<(String, String)> {
    line.split_whitespace()
        .skip(1)
        .map(|w| match w.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (w.to_string(), String::new()),
        })
        .collect()
}

/// Whether `key` is a prefix (any case) of the option `full`.
pub(super) fn is_key(key: &str, full: &str) -> bool {
    !key.is_empty()
        && full
            .to_ascii_lowercase()
            .starts_with(&key.to_ascii_lowercase())
}

pub(super) fn yes_no(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "" | "yes" | "y" | "true" | "on" => Some(true),
        "no" | "n" | "false" | "off" => Some(false),
        _ => None,
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn corners(f: &[u32; 4]) -> &[u32] {
    if f[2] == f[3] {
        &f[..3]
    } else {
        &f[..]
    }
}

/// The edges used by one face only, in that face's winding.
pub(super) fn naked_edges(faces: &[[u32; 4]]) -> Vec<[u32; 2]> {
    let mut count: HashMap<[u32; 2], usize> = HashMap::new();
    let mut directed = Vec::new();
    for f in faces {
        let c = corners(f);
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            *count.entry([a.min(b), a.max(b)]).or_default() += 1;
            directed.push([a, b]);
        }
    }
    directed
        .into_iter()
        .filter(|[a, b]| count[&[*a.min(b), *a.max(b)]] == 1)
        .collect()
}

/// The area-weighted normal of the faces (twice the vector area).
pub(super) fn vector_area(v: &[P3], faces: &[[u32; 4]]) -> P3 {
    let mut n = [0.0; 3];
    for f in faces {
        let c = corners(f);
        for i in 1..c.len() - 1 {
            let (a, b, d) = (v[c[0] as usize], v[c[i] as usize], v[c[i + 1] as usize]);
            let x = cross(sub(b, a), sub(d, a));
            n = [n[0] + x[0], n[1] + x[1], n[2] + x[2]];
        }
    }
    n
}

/// The signed volume a closed mesh encloses (positive when its faces point out).
#[cfg(test)]
pub(super) fn volume(v: &[P3], faces: &[[u32; 4]]) -> f64 {
    let mut s = 0.0;
    for f in faces {
        let c = corners(f);
        for i in 1..c.len() - 1 {
            let (a, b, d) = (v[c[0] as usize], v[c[i] as usize], v[c[i + 1] as usize]);
            s += dot(a, cross(b, d));
        }
    }
    s / 6.0
}

fn reversed(f: [u32; 4]) -> [u32; 4] {
    if f[2] == f[3] {
        [f[0], f[2], f[1], f[1]]
    } else {
        [f[0], f[3], f[2], f[1]]
    }
}

/// Why a mesh cannot be extruded.
#[derive(Debug, PartialEq)]
pub enum Refused {
    Closed,
    ZeroOffset,
}

/// The extruded mesh: the source vertices, then their copies moved by `offset`. The faces
/// point out of the closed result (`solid`) or the same way when the base is left open.
pub fn extrude(
    v: &[P3],
    faces: &[[u32; 4]],
    offset: P3,
    solid: bool,
) -> Result<(Vec<P3>, Vec<[u32; 4]>), Refused> {
    let naked = naked_edges(faces);
    if naked.is_empty() {
        return Err(Refused::Closed);
    }
    if dot(offset, offset) == 0.0 {
        return Err(Refused::ZeroOffset);
    }
    let n = v.len() as u32;
    let mut out_v = v.to_vec();
    out_v.extend(
        v.iter()
            .map(|p| [p[0] + offset[0], p[1] + offset[1], p[2] + offset[2]]),
    );
    let mut out_f = Vec::new();
    if solid {
        out_f.extend(faces.iter().map(|f| reversed(*f)));
    }
    out_f.extend(faces.iter().map(|f| f.map(|k| k + n)));
    out_f.extend(naked.iter().map(|[a, b]| [*a, *b, b + n, a + n]));
    // The caps point along the faces' own normal; extruding against it turns everything.
    if dot(vector_area(v, faces), offset) < 0.0 {
        for f in &mut out_f {
            *f = reversed(*f);
        }
    }
    Ok((out_v, out_f))
}

impl App {
    /// Runs ExtrudeMesh typed with its options.
    pub(super) fn extrude_mesh_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let (mut distance, mut direction, mut solid) = (None, None, true);
        for (k, v) in options(line) {
            let bad = || {
                format!(
                    "unknown option '{k}={v}' (Distance=<number>, Direction=x,y,z, Solid=Yes|No)"
                )
            };
            if v.is_empty() && k.parse::<f64>().is_ok() {
                distance = k.parse().ok();
            } else if is_key(&k, "Distance") {
                match v.parse::<f64>() {
                    Ok(d) if d.is_finite() => distance = Some(d),
                    _ => return Some(self.extrude_mesh_say(bad(), false)),
                }
            } else if is_key(&k, "Direction") {
                let p: Vec<f64> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if p.len() != 3 || p.iter().all(|c| *c == 0.0) {
                    return Some(self.extrude_mesh_say(bad(), false));
                }
                direction = Some([p[0], p[1], p[2]]);
            } else if is_key(&k, "Solid") {
                match yes_no(&v) {
                    Some(s) => solid = s,
                    None => return Some(self.extrude_mesh_say(bad(), false)),
                }
            } else {
                return Some(self.extrude_mesh_say(bad(), false));
            }
        }
        if self.selected_ids().is_empty() {
            let msg = format!("{NAME}: select a mesh first; nothing changed");
            return Some(self.extrude_mesh_say(msg, false));
        }
        if let Err(e) = self.extrude_mesh_source() {
            let msg = format!("{NAME}: {e}; nothing changed");
            return Some(self.extrude_mesh_say(msg, false));
        }
        let Some(distance) = distance else {
            self.line_ask = Some(line.trim().to_string());
            self.post_ask("Extrusion distance ( Direction=x,y,z  Solid=Yes|No ):".into());
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        };
        let (msg, changed) = match self.extrude_selected(distance, direction, solid) {
            Ok(m) => (m, true),
            Err(e) => (format!("{NAME}: {e}; nothing changed"), false),
        };
        Some(self.extrude_mesh_say(msg, changed))
    }

    /// A line typed while a command waits for its value: a number completes the command,
    /// an option is added and the value is asked again, Enter or Esc cancels.
    pub(super) fn line_ask_input(&mut self, text: &str) -> Changed {
        let Some(base) = self.line_ask.take() else {
            return Changed::default();
        };
        let text = text.trim();
        let name = base.split_whitespace().next().unwrap_or(NAME).to_string();
        if text.is_empty() {
            return self.extrude_mesh_say(format!("{name} cancelled"), false);
        }
        let line = if text.parse::<f64>().is_ok() {
            format!("{base} Distance={text}")
        } else {
            format!("{base} {text}")
        };
        self.run_name(&line)
    }

    fn extrude_mesh_say(&mut self, msg: String, changed: bool) -> Changed {
        self.hud.cmd.message(msg);
        self.sync();
        Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        }
    }

    /// The one selected mesh, when it is an open mesh.
    fn extrude_mesh_source(&mut self) -> Result<(hd::Id, String), String> {
        self.ensure_authority()?;
        let ids = self.selected_ids();
        let [id] = ids[..] else {
            return Err("select one mesh".into());
        };
        let name = self.label_of(id);
        let is_mesh = self
            .scene
            .doc
            .objects
            .iter()
            .any(|o| o.id == id.0 && matches!(o.geometry, Geometry::Mesh { .. }));
        if !is_mesh {
            return Err(format!("'{name}' is not a mesh"));
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (_, f) = doc
            .mesh_faces(id)
            .map_err(|e| format!("'{name}': {}", e.message().trim()))?;
        if naked_edges(&f).is_empty() {
            return Err(format!("'{name}' is closed (no naked edge to extrude)"));
        }
        Ok((id, name))
    }

    fn extrude_selected(
        &mut self,
        distance: f64,
        direction: Option<P3>,
        solid: bool,
    ) -> Result<String, String> {
        let (id, name) = self.extrude_mesh_source()?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
        let (v, f) = doc.mesh_faces(id).map_err(err)?;
        let d = match direction {
            Some(d) => d,
            None => vector_area(&v, &f),
        };
        let len = dot(d, d).sqrt();
        if len == 0.0 || !len.is_finite() {
            return Err(format!(
                "'{name}' has no normal direction; type Direction=x,y,z"
            ));
        }
        let offset = d.map(|c| c / len * distance);
        let (nv, nf) = extrude(&v, &f, offset, solid).map_err(|r| match r {
            Refused::Closed => format!("'{name}' is closed (no naked edge to extrude)"),
            Refused::ZeroOffset => "the distance must not be zero".to_string(),
        })?;
        let bytes = hd::build::mesh(&nv, &nf).map_err(err)?;
        let attributes = doc.object(id).ok_or("no such object")?.attributes.clone();
        let mut part = doc.new_object(bytes, attributes.layer).map_err(err)?;
        part.attributes = attributes;
        let new = part.id;
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(NAME, |t| {
                t.delete_object(id)?;
                t.add_object(part)?;
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = vec![new.0];
        let kind = if solid { "closed mesh" } else { "mesh" };
        Ok(format!(
            "{NAME}: '{name}' extruded {distance} into a {kind} of {} faces",
            nf.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    const QUAD: [[u32; 4]; 1] = [[0, 1, 2, 3]];

    fn square() -> Vec<P3> {
        vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]]
    }

    #[test]
    fn a_unit_quad_extruded_by_two_is_closed_with_volume_two() {
        let (v, f) = extrude(&square(), &QUAD, [0., 0., 2.], true).unwrap();
        assert_eq!((v.len(), f.len()), (8, 6));
        assert!(naked_edges(&f).is_empty(), "closed");
        assert!((volume(&v, &f) - 2.0).abs() < 1e-15, "{}", volume(&v, &f));
        // Against the faces' normal it still points out.
        let (v, f) = extrude(&square(), &QUAD, [0., 0., -2.], true).unwrap();
        assert!((volume(&v, &f) - 2.0).abs() < 1e-15, "{}", volume(&v, &f));
        // Solid=No leaves the base open.
        let (_, f) = extrude(&square(), &QUAD, [0., 0., 2.], false).unwrap();
        assert_eq!((f.len(), naked_edges(&f).len()), (5, 4));
    }

    #[test]
    fn a_closed_mesh_is_refused() {
        let (v, f) = extrude(&square(), &QUAD, [0., 0., 1.], true).unwrap();
        assert_eq!(extrude(&v, &f, [0., 0., 1.], true), Err(Refused::Closed));
    }

    fn add_quad(a: &mut App) {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&square(), &QUAD).unwrap());
        let g = Geometry::Mesh {
            vertices: square(),
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    #[test]
    fn extrude_mesh_in_the_app_asks_for_the_distance_and_is_one_undo() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add_quad(&mut a);
        a.scene.selected = vec![0];
        let steps = doc(&a).undo_count();
        typed(&mut a, "ExtrudeMesh\n");
        assert!(a.line_ask.is_some(), "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "2\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("into a closed mesh of 6 faces"), "{t}");
        assert_eq!(doc(&a).undo_count(), steps + 1);
        let id = doc(&a).object_ids()[0];
        let (v, f) = doc(&a).mesh_faces(id).unwrap();
        assert!((volume(&v, &f) - 2.0).abs() < 1e-12);
        typed(&mut a, "Undo\n");
        let id = doc(&a).object_ids()[0];
        assert_eq!(doc(&a).mesh_faces(id).unwrap().1.len(), 1);
        // Run again on the closed result: refused, nothing recorded.
        typed(&mut a, "Redo\n");
        a.scene.selected = vec![0];
        let steps = doc(&a).undo_count();
        typed(&mut a, "ExtrudeMesh Distance=1\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("is closed"), "{t}");
        assert_eq!(doc(&a).undo_count(), steps);
    }
}
