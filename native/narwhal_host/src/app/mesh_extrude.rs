// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtrudeMesh (#1743): an open mesh extruded along a direction into a closed mesh.
//!
//! The faces are copied by an exact translation and every naked edge is joined to its
//! copy by a quad side, so the result is exact (meshes are flat-faced). Options typed on
//! the line: `Distance=<d>` (asked for when missing), `Direction=x,y,z` (OURS default: the
//! area-weighted normal of the mesh) and `Solid=Yes|No` (`No`: the source faces are left
//! out, so the base stays open). A closed mesh has no naked edge to make sides from and is
//! refused. With nothing selected the command picks mesh faces and boundary edges
//! (B38.22, MEASURED "Select mesh faces or boundary edges to extrude"; `EdgeLoop` picks a
//! whole boundary loop): faces move along their area-weighted normal with quad walls, edges
//! grow outward in the faces' plane (OURS defaults; Basis/Direction/SetBasePoint and a
//! picked distance are not implemented yet). The result replaces the source as ONE Undo step and keeps its attributes.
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

/// Picked parts of one mesh (B38.22, MEASURED extrudemesh.htm "Select mesh faces or
/// boundary edges to extrude"): face indices and naked edges (`[low, high]`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts {
    pub id: Option<hd::Id>,
    pub faces: Vec<usize>,
    pub edges: Vec<[u32; 2]>,
}

/// The naked edges of `faces` as `[low, high]`, for picking.
pub(super) fn is_naked(faces: &[[u32; 4]], e: [u32; 2]) -> bool {
    naked_edges(faces)
        .iter()
        .any(|[a, b]| [*a.min(b), *a.max(b)] == [e[0].min(e[1]), e[0].max(e[1])])
}

/// The naked-edge loop through `e` (EdgeLoop, MEASURED "Pick an edge on the boundary to
/// select an edge loop"), as `[low, high]` edges.
pub(super) fn edge_loop(faces: &[[u32; 4]], e: [u32; 2]) -> Vec<[u32; 2]> {
    let naked = naked_edges(faces);
    let key = |a: u32, b: u32| [a.min(b), a.max(b)];
    let Some(start) = naked.iter().find(|[a, b]| key(*a, *b) == key(e[0], e[1])) else {
        return Vec::new();
    };
    let mut out = vec![key(start[0], start[1])];
    let mut at = start[1];
    while at != start[0] && out.len() <= naked.len() {
        let Some(next) = naked
            .iter()
            .find(|[a, b]| *a == at && !out.contains(&key(*a, *b)))
        else {
            break;
        };
        out.push(key(next[0], next[1]));
        at = next[1];
    }
    out
}

/// The outward direction in the faces' plane across the picked naked edges (OURS default
/// for boundary edges, DERIVED from the UVN `V` direction "along the extending direction of
/// the faces"): the sum of `edge x face normal`.
pub(super) fn edge_outward(v: &[P3], faces: &[[u32; 4]], edges: &[[u32; 2]]) -> P3 {
    let mut d = [0.0; 3];
    for [a, b] in naked_edges(faces) {
        if !edges.contains(&[a.min(b), a.max(b)]) {
            continue;
        }
        let Some(f) = faces.iter().find(|f| {
            let c = corners(f);
            (0..c.len()).any(|i| c[i] == a && c[(i + 1) % c.len()] == b)
        }) else {
            continue;
        };
        let n = vector_area(v, std::slice::from_ref(f));
        let x = cross(sub(v[b as usize], v[a as usize]), n);
        let l = dot(x, x).sqrt();
        if l > 0.0 {
            d = [d[0] + x[0] / l, d[1] + x[1] / l, d[2] + x[2] / l];
        }
    }
    d
}

/// Extrudes picked faces by `face_offset` and picked naked edges by `edge_offset`. The
/// picked faces move to copies of their vertices and are joined to the faces left behind by
/// quad walls along the region's boundary; each picked naked edge grows a quad. Every new
/// vertex is an exact translation, so the result stays exact.
pub fn extrude_parts(
    v: &[P3],
    faces: &[[u32; 4]],
    picked_faces: &[usize],
    picked_edges: &[[u32; 2]],
    face_offset: P3,
    edge_offset: impl Fn(u32) -> P3,
) -> Result<(Vec<P3>, Vec<[u32; 4]>), Refused> {
    let mut out_v = v.to_vec();
    let copy = |map: &mut HashMap<u32, u32>, k: u32, d: P3, out_v: &mut Vec<P3>| -> u32 {
        *map.entry(k).or_insert_with(|| {
            let p = v[k as usize];
            out_v.push([p[0] + d[0], p[1] + d[1], p[2] + d[2]]);
            (out_v.len() - 1) as u32
        })
    };
    let zero = |d: P3| dot(d, d) == 0.0 || !dot(d, d).is_finite();
    if (!picked_faces.is_empty() && zero(face_offset))
        || picked_edges.iter().flatten().any(|&k| zero(edge_offset(k)))
    {
        return Err(Refused::ZeroOffset);
    }
    let mut fmap = HashMap::new();
    let mut out_f: Vec<[u32; 4]> = Vec::new();
    let region: Vec<[u32; 4]> = picked_faces.iter().map(|&k| faces[k]).collect();
    for (k, f) in faces.iter().enumerate() {
        if !picked_faces.contains(&k) {
            out_f.push(*f);
        }
    }
    for f in &region {
        out_f.push(f.map(|k| copy(&mut fmap, k, face_offset, &mut out_v)));
    }
    for [a, b] in naked_edges(&region) {
        let (a2, b2) = (fmap[&a], fmap[&b]);
        out_f.push([a, b, b2, a2]);
    }
    let mut emap = HashMap::new();
    for [a, b] in naked_edges(faces) {
        if !picked_edges.contains(&[a.min(b), a.max(b)]) {
            continue;
        }
        let a2 = copy(&mut emap, a, edge_offset(a), &mut out_v);
        let b2 = copy(&mut emap, b, edge_offset(b), &mut out_v);
        out_f.push([b, a, a2, b2]);
    }
    Ok((out_v, out_f))
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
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
        let parts = self.extrude_mesh_parts.take();
        if parts.is_none() && self.selected_ids().is_empty() {
            // MEASURED (extrudemesh.htm): "Select mesh faces or boundary edges to extrude.
            // To extrude a whole mesh, select the mesh before starting the command."
            self.extrude_mesh_base = line.trim().to_string();
            return self.curve_tool_command(NAME);
        }
        if parts.is_none() {
            if let Err(e) = self.extrude_mesh_source() {
                let msg = format!("{NAME}: {e}; nothing changed");
                return Some(self.extrude_mesh_say(msg, false));
            }
        }
        let Some(distance) = distance else {
            self.extrude_mesh_parts = parts;
            self.line_ask = Some(line.trim().to_string());
            self.post_ask("Extrusion distance ( Direction=x,y,z  Solid=Yes|No ):".into());
            return Some(Changed {
                redraw: true,
                ..Default::default()
            });
        };
        let done = match parts {
            Some(p) => self.extrude_picked_parts(&p, distance, direction),
            None => self.extrude_selected(distance, direction, solid),
        };
        let (msg, changed) = match done {
            Ok(m) => (m, true),
            Err(e) => (format!("{NAME}: {e}; nothing changed"), false),
        };
        Some(self.extrude_mesh_say(msg, changed))
    }

    /// Enter in the face/edge pick: the picked parts wait for the distance.
    pub(super) fn extrude_mesh_picked(&mut self, parts: Parts) -> Changed {
        self.crv_tool = None;
        self.extrude_mesh_parts = Some(parts);
        let base = std::mem::take(&mut self.extrude_mesh_base);
        let base = if base.is_empty() {
            NAME.to_string()
        } else {
            base
        };
        self.run_name(&base)
    }

    fn extrude_picked_parts(
        &mut self,
        p: &Parts,
        distance: f64,
        direction: Option<P3>,
    ) -> Result<String, String> {
        self.ensure_authority()?;
        let id = p.id.ok_or("nothing picked")?;
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
        let (v, f) = doc.mesh_faces(id).map_err(err)?;
        let unit = |d: P3| -> Result<P3, String> {
            let len = dot(d, d).sqrt();
            if len == 0.0 || !len.is_finite() {
                return Err(format!(
                    "'{name}' has no extrusion direction; type Direction=x,y,z"
                ));
            }
            Ok(d.map(|c| c / len * distance))
        };
        let region: Vec<[u32; 4]> = p.faces.iter().map(|&k| f[k]).collect();
        let fo = if p.faces.is_empty() {
            [0.0; 3]
        } else {
            unit(direction.unwrap_or(vector_area(&v, &region)))?
        };
        // Each boundary vertex moves along the outward direction of its picked edges, so
        // a whole loop grows outward (a single shared direction would cancel round it).
        let mut eo: HashMap<u32, P3> = HashMap::new();
        for &e in &p.edges {
            for k in e {
                if eo.contains_key(&k) {
                    continue;
                }
                let d = match direction {
                    Some(d) => d,
                    None => {
                        let mine: Vec<[u32; 2]> =
                            p.edges.iter().copied().filter(|x| x.contains(&k)).collect();
                        edge_outward(&v, &f, &mine)
                    }
                };
                eo.insert(k, unit(d)?);
            }
        }
        let (nv, nf) = extrude_parts(&v, &f, &p.faces, &p.edges, fo, |k| eo[&k])
            .map_err(|_| "the distance must not be zero".to_string())?;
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
        Ok(format!(
            "{NAME}: '{name}' {} extruded {distance}; the mesh has {} faces",
            [
                (!p.faces.is_empty()).then(|| count(p.faces.len(), "face")),
                (!p.edges.is_empty()).then(|| count(p.edges.len(), "edge")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" and "),
            nf.len()
        ))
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
            self.extrude_mesh_parts = None;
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

    /// Three unit squares in a row along x, faces pointing +z.
    fn strip() -> (Vec<P3>, Vec<[u32; 4]>) {
        let mut v = Vec::new();
        for x in [0., 1., 2., 3.] {
            v.push([x, 0., 0.]);
            v.push([x, 1., 0.]);
        }
        let f = (0..3)
            .map(|k| [2 * k, 2 * k + 2, 2 * k + 3, 2 * k + 1])
            .collect();
        (v, f)
    }

    #[test]
    fn a_picked_face_moves_out_with_four_walls_and_its_neighbours_stay() {
        let (v, f) = strip();
        let (nv, nf) = extrude_parts(&v, &f, &[1], &[], [0., 0., 2.], |_| [0.; 3]).unwrap();
        assert_eq!((nv.len(), nf.len()), (12, 3 - 1 + 1 + 4));
        // The moved face is the old one exactly 2 up.
        let moved = nf[2];
        for (k, &i) in moved.iter().enumerate() {
            let o = v[f[1][k] as usize];
            assert_eq!(nv[i as usize], [o[0], o[1], 2.0]);
        }
        // Its neighbours keep their vertices; the four walls close round it, so the naked boundary
        // is the strip's own eight edges.
        assert_eq!((nf[0], nf[1]), (f[0], f[2]));
        assert_eq!(naked_edges(&nf).len(), naked_edges(&f).len());
        // Every wall faces out of the raised face: the y = 0 wall points -y.
        let wall = nf
            .iter()
            .skip(3)
            .find(|q| q.iter().all(|&i| nv[i as usize][1] == 0.0))
            .unwrap();
        assert!(vector_area(&nv, std::slice::from_ref(wall))[1] < 0.0);
    }

    #[test]
    fn a_picked_boundary_edge_grows_one_quad_outward() {
        let (v, f) = strip();
        let e = [0, 1];
        assert!(is_naked(&f, e) && !is_naked(&f, [2, 3]));
        let d = edge_outward(&v, &f, &[e]);
        assert!(d[0] < 0.0 && d[1].abs() < 1e-15, "{d:?}");
        let (nv, nf) = extrude_parts(&v, &f, &[], &[e], [0.; 3], |_| [-2., 0., 0.]).unwrap();
        assert_eq!((nv.len(), nf.len()), (10, 4));
        assert!(nv[8..].iter().all(|p| p[0] == -2.0));
        // The new quad is wound with its neighbour: the old edge is no longer naked.
        assert!(!is_naked(&nf, e));
        assert!(vector_area(&nv, &nf[3..])[2] > 0.0);
        assert_eq!(edge_loop(&f, e).len(), 8);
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

#[cfg(test)]
mod pick_tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn click_at(a: &mut App, p: P3) {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    }

    fn add_strip(a: &mut App) -> hd::Id {
        let mut v = Vec::new();
        for x in [0., 1., 2., 3.] {
            v.push([10.0 * x, 0., 0.]);
            v.push([10.0 * x, 10., 0.]);
        }
        let f: Vec<[u32; 4]> = (0..3)
            .map(|k| [2 * k, 2 * k + 2, 2 * k + 3, 2 * k + 1])
            .collect();
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&v, &f).unwrap());
        let g = Geometry::Mesh {
            vertices: v.clone(),
            triangles: crate::app::meshcmds::drawn(&f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn mesh(a: &App) -> (Vec<P3>, Vec<[u32; 4]>) {
        let d = &a.history.authority.as_ref().unwrap().doc;
        d.mesh_faces(d.object_ids()[0]).unwrap()
    }

    #[test]
    fn extrude_mesh_with_nothing_selected_picks_faces_then_asks_the_distance() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add_strip(&mut a);
        a.scene.selected.clear();
        let steps = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "ExtrudeMesh\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(a.crv_tool.is_some(), "{t}");
        click_at(&mut a, [15.0, 5.0, 0.0]);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("1 face and 0 edges picked"), "{t}");
        typed(&mut a, "\n");
        assert!(a.line_ask.is_some(), "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "2\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("1 face extruded 2; the mesh has 7 faces"), "{t}");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            steps + 1
        );
        let (v, f) = mesh(&a);
        assert_eq!(f.len(), 7);
        assert_eq!(
            v.iter().filter(|p| p[2] == 2.0).count(),
            4,
            "moved exactly 2 along the normal"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(mesh(&a).1.len(), 3);
    }

    #[test]
    fn extrude_mesh_picks_a_boundary_edge_loop() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add_strip(&mut a);
        a.scene.selected.clear();
        typed(&mut a, "ExtrudeMesh\n");
        typed(&mut a, "EdgeLoop\n");
        click_at(&mut a, [0.0, 5.0, 0.0]);
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("0 faces and 8 edges picked"), "{t}");
        typed(&mut a, "\n");
        typed(&mut a, "1\n");
        let (v, f) = mesh(&a);
        assert_eq!(f.len(), 3 + 8, "{:?}", a.hud.cmd.transcript());
        assert_eq!(v.len(), 16);
    }
}
