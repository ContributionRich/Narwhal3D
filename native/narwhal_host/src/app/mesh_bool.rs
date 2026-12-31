// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshBooleanUnion, MeshBooleanDifference, MeshBooleanIntersection (#1649-#1651) and
//! WeldVertices (#1652) and Stitch (#1746): mesh commands on mesh objects, so their output is a mesh by
//! definition. Surfaces, polysurfaces and solids are refused by name and pointed to the
//! exact Boolean commands. The geometry is `narwhal_pure_core::mesh_boolean` and
//! `mesh_weld`; boolean results are checked closed before they are stored.
//!
//! Difference and Intersection take two sets: the first set is selected (or preselected),
//! Enter, then the second, Enter. Between the two prompts the first set travels in the
//! resumed command line as an internal token (never typed), so no stale state outlives a
//! cancelled command.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_boolean::{boolean, Closed, Op, Outcome, Refused};
use narwhal_pure_core::mesh_weld::{clusters_within, stitch, weld};

const UNION: &str = "MeshBooleanUnion";
const DIFFERENCE: &str = "MeshBooleanDifference";
const INTERSECTION: &str = "MeshBooleanIntersection";
const WELD: &str = "WeldVertices";
const STITCH: &str = "Stitch";
// #1678-#1680: the geometry and storing are `mesh_cut`.
const SPLIT: &str = "MeshBooleanSplit";
const CRV_SPLIT: &str = "SplitMeshWithCurve";
const SELF_X: &str = "MeshSelfIntersect";
pub(super) const NAMES: [&str; 8] = [
    UNION,
    DIFFERENCE,
    INTERSECTION,
    WELD,
    STITCH,
    SPLIT,
    CRV_SPLIT,
    SELF_X,
];
/// One picked mesh's stored faces, as [`hd::Document::mesh_faces`] reads them.
type MeshData = (hd::Id, Vec<[f64; 3]>, Vec<[u32; 4]>);

/// The internal token carrying the first set (a control character: never typed).
const FIRST: &str = "\u{1}first=";

/// OURS prompts.
fn prompts(name: &str) -> (&'static str, &'static str) {
    match name {
        UNION => ("Select meshes to union:", ""),
        DIFFERENCE => (
            "Select meshes to subtract from:",
            "Select meshes to subtract with:",
        ),
        INTERSECTION => (
            "Select first set of meshes to intersect:",
            "Select second set of meshes to intersect:",
        ),
        SPLIT => ("Select meshes to split:", "Select cutting meshes:"),
        CRV_SPLIT => ("Select meshes to split:", "Select cutting curves:"),
        SELF_X => ("Select meshes to intersect with themselves:", ""),
        STITCH => ("Select meshes to stitch:", ""),
        _ => ("Select meshes to weld:", ""),
    }
}

fn hex(id: hd::Id) -> String {
    id.0.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<hd::Id> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (k, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * k..2 * k + 2], 16).ok()?;
    }
    Some(hd::Id(out))
}

fn done(changed: bool) -> Changed {
    Changed {
        redraw: true,
        upload: true,
        geometry: changed,
    }
}

/// True when `text`, typed at one of this module's selection prompts for the command
/// line `cmd`, is an option word rather than an object name (DeleteInput=..., or
/// Tolerance=... for WeldVertices and Stitch).
pub(super) fn is_option_word(cmd: &str, text: &str) -> bool {
    let word = cmd
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches(['_', '-', '!']);
    let Some(name) = NAMES.into_iter().find(|n| n.eq_ignore_ascii_case(word)) else {
        return false;
    };
    let key = text.split_once('=').map_or("", |(k, _)| k);
    let want = if name == WELD || name == STITCH {
        "Tolerance"
    } else {
        "DeleteInput"
    };
    !text.contains(char::is_whitespace) && key.eq_ignore_ascii_case(want)
}

impl App {
    /// An option typed at a selection prompt (parity B36): it is checked now, remembered,
    /// and carried on the resumed command line; the prompt stays.
    pub(super) fn mesh_bool_prompt_option(&mut self, text: &str) {
        let Some((cmd, prompt)) = self.pick_for.clone() else {
            return;
        };
        let name = cmd.split_whitespace().next().unwrap_or("").to_string();
        let (key, value) = text.split_once('=').unwrap_or((text, ""));
        let ok = if key.eq_ignore_ascii_case("Tolerance") {
            value.parse::<f64>().is_ok_and(|t| t.is_finite() && t > 0.0)
        } else {
            match value.to_ascii_lowercase().as_str() {
                "yes" | "y" => {
                    self.mesh_bool_delete = true;
                    true
                }
                "no" | "n" => {
                    self.mesh_bool_delete = false;
                    true
                }
                _ => false,
            }
        };
        if !ok {
            self.hud.cmd.message(format!("{name}: bad option '{text}'"));
            return;
        }
        self.pick_for = Some((format!("{cmd} {text}"), prompt));
    }

    /// Runs one of this module's commands by its typed line.
    pub(super) fn mesh_bool_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        let name = NAMES.into_iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let mut delete = self.mesh_bool_delete;
        let mut tolerance = None;
        let mut direction: Option<[f64; 3]> = None;
        let mut first: Option<Vec<hd::Id>> = None;
        let mut options = Vec::new();
        for w in words {
            if let Some(ids) = w.strip_prefix(FIRST) {
                first = Some(ids.split(',').filter_map(unhex).collect());
                continue;
            }
            options.push(w.to_string());
            let (key, value) = w.split_once('=').unwrap_or(("", w));
            let bad = || format!("{name}: unknown option '{w}'; nothing changed");
            let r = if name == WELD || name == STITCH {
                let v = value
                    .parse::<f64>()
                    .ok()
                    .filter(|t| t.is_finite() && *t > 0.0);
                match (key.is_empty() || key.eq_ignore_ascii_case("Tolerance"), v) {
                    (true, Some(t)) => {
                        tolerance = Some(t);
                        Ok(())
                    }
                    _ => Err(bad()),
                }
            } else if name == SELF_X {
                Err(bad())
            } else if name == CRV_SPLIT && key.eq_ignore_ascii_case("Direction") {
                // OURS spelling: View (the default, the view direction) or an axis.
                match value.to_ascii_lowercase().as_str() {
                    "view" => {
                        direction = None;
                        Ok(())
                    }
                    "x" => {
                        direction = Some([1.0, 0.0, 0.0]);
                        Ok(())
                    }
                    "y" => {
                        direction = Some([0.0, 1.0, 0.0]);
                        Ok(())
                    }
                    "z" => {
                        direction = Some([0.0, 0.0, 1.0]);
                        Ok(())
                    }
                    _ => Err(format!(
                        "{name}: Direction must be View, X, Y or Z; nothing changed"
                    )),
                }
            } else if key.eq_ignore_ascii_case("DeleteInput") {
                match value.to_ascii_lowercase().as_str() {
                    "yes" | "y" => {
                        delete = true;
                        Ok(())
                    }
                    "no" | "n" => {
                        delete = false;
                        Ok(())
                    }
                    _ => Err(format!(
                        "{name}: DeleteInput must be Yes or No; nothing changed"
                    )),
                }
            } else {
                Err(bad())
            };
            if let Err(e) = r {
                self.hud.cmd.message(e);
                self.sync();
                return Some(done(false));
            }
        }
        if name != WELD && name != STITCH {
            self.mesh_bool_delete = delete;
        }
        let selected = self.scene.selected_ids();
        let (p1, p2) = prompts(name);
        let two_sets = matches!(name, DIFFERENCE | INTERSECTION | SPLIT | CRV_SPLIT);
        let rest = options.join(" ");
        let vertex_picks = name == WELD && !self.sel_parts.is_empty();
        if first.is_none() && selected.is_empty() && !vertex_picks {
            self.pick_for = Some((format!("{name} {rest}"), p1));
            self.sync();
            return Some(done(false));
        }
        if two_sets && first.is_none() {
            let ids: Vec<String> = selected.iter().map(|k| hex(hd::Id(*k))).collect();
            self.scene.selected.clear();
            self.pick_for = Some((format!("{name} {rest} {FIRST}{}", ids.join(",")), p2));
            self.sync();
            return Some(done(false));
        }
        if two_sets && selected.is_empty() {
            self.hud.cmd.message(format!("{name} cancelled"));
            self.sync();
            return Some(done(false));
        }
        let picked: Vec<hd::Id> = selected.into_iter().map(hd::Id).collect();
        let result = match name {
            WELD => self.weld_selected(&picked, tolerance),
            STITCH => self.stitch_selected(&picked, tolerance),
            SELF_X => self.mesh_self_intersect(name, &picked),
            SPLIT => self.mesh_boolean_split(name, &first.unwrap_or_default(), &picked, delete),
            CRV_SPLIT => self.split_mesh_with_curve(
                name,
                &first.unwrap_or_default(),
                &picked,
                direction,
                delete,
            ),
            UNION => self.mesh_boolean(name, Op::Union, &picked, &[], delete),
            DIFFERENCE => self.mesh_boolean(
                name,
                Op::Difference,
                &first.unwrap_or_default(),
                &picked,
                delete,
            ),
            _ => self.mesh_boolean(
                name,
                Op::Intersection,
                &first.unwrap_or_default(),
                &picked,
                delete,
            ),
        };
        let (message, changed) = match result {
            Ok(m) => (format!("{name}: {m}"), true),
            Err(e) => (format!("{name}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(done(changed))
    }

    /// The stored mesh of `id`, or why it cannot take part.
    fn closed_input(&self, id: hd::Id) -> Result<Closed, String> {
        let name = self.label_of(id);
        let is_mesh = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map(|o| matches!(o.geometry, Geometry::Mesh { .. }));
        match is_mesh {
            Some(true) => {}
            Some(false) => {
                return Err(format!(
                    "'{name}' is not a mesh (mesh it first; BooleanUnion, \
                     BooleanDifference and BooleanIntersection work on surfaces and solids \
                     exactly)"
                ))
            }
            None => return Err("an object is no longer in the document".into()),
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (vertices, faces) = doc
            .mesh_faces(id)
            .map_err(|e| format!("'{name}': {}", e.message().trim()))?;
        Ok(Closed { vertices, faces })
    }

    /// One mesh boolean as ONE Undo step: Union of `a`; Difference of each of `a` minus
    /// `b`; Intersection of `a`'s union with `b`'s (OURS). The result takes the
    /// attributes of the first mesh it comes from.
    fn mesh_boolean(
        &mut self,
        name: &str,
        op: Op,
        a: &[hd::Id],
        b: &[hd::Id],
        delete: bool,
    ) -> Result<String, String> {
        self.ensure_authority()?;
        if op == Op::Union && a.len() < 2 {
            return Err("select two or more closed meshes".into());
        }
        let ma = a
            .iter()
            .map(|id| self.closed_input(*id))
            .collect::<Result<Vec<_>, _>>()?;
        let mb = b
            .iter()
            .map(|id| self.closed_input(*id))
            .collect::<Result<Vec<_>, _>>()?;
        let all: Vec<hd::Id> = a.iter().chain(b).copied().collect();
        let refused = |r: Refused| match r {
            Refused::Open(k, why) => format!("'{}' is not closed: {why}", self.label_of(all[k])),
            Refused::NotClosed(why) => {
                format!("the result would not be a closed mesh ({why})")
            }
        };
        // (source, result) pairs.
        let mut made: Vec<(hd::Id, Closed)> = Vec::new();
        let mut used: Vec<hd::Id> = Vec::new();
        let rb: Vec<&Closed> = mb.iter().collect();
        match op {
            Op::Difference => {
                for (id, m) in a.iter().zip(&ma) {
                    match boolean(op, &[m], &rb).map_err(refused)? {
                        Outcome::NoOverlap => {}
                        Outcome::Result(r) => {
                            used.push(*id);
                            made.push((*id, r));
                        }
                    }
                }
                if !made.is_empty() {
                    used.extend(b);
                }
            }
            _ => {
                let ra: Vec<&Closed> = ma.iter().collect();
                if let Outcome::Result(r) = boolean(op, &ra, &rb).map_err(refused)? {
                    used = all.clone();
                    made.push((a[0], r));
                }
            }
        }
        if made.is_empty() {
            return Err("the meshes do not overlap".into());
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut parts = Vec::new();
        let mut summary = Vec::new();
        for (source, m) in &made {
            if m.faces.is_empty() {
                continue;
            }
            let bytes = hd::build::mesh_with_vertex_normals(&m.vertices, &m.faces)
                .map_err(|e| e.message().trim().to_string())?;
            let attributes = &doc.object(*source).ok_or("no such object")?.attributes;
            let mut part = doc
                .new_object(bytes, attributes.layer)
                .map_err(|e| e.message().trim().to_string())?;
            part.attributes = attributes.clone();
            let shells = m.shells();
            summary.push(format!(
                "{} faces{}",
                m.faces.len(),
                if shells > 1 {
                    format!(" in {shells} shells")
                } else {
                    String::new()
                }
            ));
            parts.push(part);
        }
        if parts.is_empty() {
            return Err("nothing would be left".into());
        }
        let keep: Vec<[u8; 16]> = parts.iter().map(|p| p.id.0).collect();
        let n = parts.len();
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(name, |t| {
                if delete {
                    for id in &used {
                        t.delete_object(*id)?;
                    }
                }
                for part in parts {
                    t.add_object(part)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = keep;
        let what = if n == 1 { "mesh" } else { "meshes" };
        Ok(format!("made {n} closed {what} ({})", summary.join(", ")))
    }

    /// WeldVertices: every selected mesh welded at `tolerance` (default the document's
    /// absolute tolerance), as ONE Undo step; no step when nothing welds.
    fn weld_selected(
        &mut self,
        picked: &[hd::Id],
        tolerance: Option<f64>,
    ) -> Result<String, String> {
        self.ensure_authority()?;
        if !self.sel_points.is_empty() {
            return Err(
                "welding control points is not implemented yet; select meshes or \
                        Ctrl+Shift pick mesh vertices"
                    .into(),
            );
        }
        // Ctrl+Shift picked mesh vertices (#1652): only they weld, each within its mesh;
        // the whole-object selection is not used then.
        let mut only: Vec<(hd::Id, Vec<u32>)> = Vec::new();
        for &(obj, kind, index) in &self.sel_parts {
            let o = self
                .part_object(obj)
                .and_then(|k| self.scene.doc.objects.get(k))
                .ok_or("a picked sub-object's object is gone")?;
            if kind != narwhal_host_select::PartKind::Vertex
                || !matches!(o.geometry, Geometry::Mesh { .. })
            {
                return Err(format!(
                    "only mesh vertices are welded; a {} of '{}' is picked",
                    match kind {
                        narwhal_host_select::PartKind::Face => "face",
                        narwhal_host_select::PartKind::Edge => "edge",
                        narwhal_host_select::PartKind::Vertex => "vertex",
                    },
                    self.label_of(hd::Id(o.id))
                ));
            }
            let id = hd::Id(o.id);
            match only.iter_mut().find(|(i, _)| *i == id) {
                Some((_, v)) => v.push(index),
                None => only.push((id, vec![index])),
            }
        }
        let by_vertex = !only.is_empty();
        let picked: Vec<hd::Id> = if by_vertex {
            only.iter().map(|(i, _)| *i).collect()
        } else {
            picked.to_vec()
        };
        let picked = &picked[..];
        let tol = tolerance.unwrap_or_else(|| {
            super::effects_sweeps::refit_tolerance(self.history.authority.as_ref())
        });
        let mut objects = Vec::new();
        let mut merged = 0;
        let mut removed = 0;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        for id in picked {
            let name = self.label_of(*id);
            let is_mesh = self
                .scene
                .doc
                .objects
                .iter()
                .any(|o| o.id == id.0 && matches!(o.geometry, Geometry::Mesh { .. }));
            if !is_mesh {
                return Err(format!(
                    "'{name}' is not a mesh (mesh it first; surfaces and solids are not welded)"
                ));
            }
            let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
            let (v, f) = doc.mesh_faces(*id).map_err(err)?;
            let mask: Option<Vec<bool>> = only.iter().find(|(i, _)| i == id).map(|(_, ks)| {
                let mut m = vec![false; v.len()];
                for &k in ks {
                    if let Some(b) = m.get_mut(k as usize) {
                        *b = true;
                    }
                }
                m
            });
            let Some(w) = weld(&v, &f, tol, mask.as_deref()) else {
                continue;
            };
            if w.faces.is_empty() {
                return Err(format!("no face of '{name}' would be left"));
            }
            merged += w.merged;
            removed += w.removed;
            let bytes = hd::build::mesh_with_vertex_normals(&w.vertices, &w.faces).map_err(err)?;
            let mut o = doc.object(*id).ok_or("no such object")?.clone();
            let fresh = doc.new_object(bytes, o.attributes.layer).map_err(err)?;
            o.geometry = fresh.geometry;
            o.master = None;
            objects.push(o);
        }
        if objects.is_empty() {
            return Err(format!("no vertices within {tol} of one another"));
        }
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(WELD, |t| {
                for o in objects {
                    t.replace_object(o)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = picked.iter().map(|i| i.0).collect();
        // Vertex numbers changed: the picks are spent.
        self.sel_parts.clear();
        let faces = if removed > 0 {
            format!("; removed {removed} collapsed faces")
        } else {
            String::new()
        };
        Ok(format!("merged {merged} vertices{faces}"))
    }

    /// Stitch (#1746): the naked vertices of the selected meshes within `tolerance`
    /// (default the document's absolute tolerance) merge at their average, across meshes
    /// as well as within one, as ONE Undo step. Meshes a cluster joins become one mesh
    /// keeping the first one's attributes; a mesh no cluster touches is left as it is.
    /// Nothing within the tolerance: 0 stitched, no Undo step.
    fn stitch_selected(
        &mut self,
        picked: &[hd::Id],
        tolerance: Option<f64>,
    ) -> Result<String, String> {
        self.ensure_authority()?;
        if picked.is_empty() {
            return Err("select meshes first".into());
        }
        let tol = tolerance.unwrap_or_else(|| {
            super::effects_sweeps::refit_tolerance(self.history.authority.as_ref())
        });
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut meshes: Vec<MeshData> = Vec::new();
        for id in picked {
            let name = self.label_of(*id);
            let is_mesh = self
                .scene
                .doc
                .objects
                .iter()
                .any(|o| o.id == id.0 && matches!(o.geometry, Geometry::Mesh { .. }));
            if !is_mesh {
                return Err(format!(
                    "'{name}' is not a mesh (mesh it first; surfaces and solids are not stitched)"
                ));
            }
            let err = |e: hd::Error| format!("'{name}': {}", e.message().trim());
            let (v, f) = doc.mesh_faces(*id).map_err(err)?;
            meshes.push((*id, v, f));
        }
        // Pool the meshes: a cluster may join vertices of different meshes.
        let mut verts: Vec<[f64; 3]> = Vec::new();
        let mut faces: Vec<[u32; 4]> = Vec::new();
        let mut starts: Vec<usize> = Vec::new();
        let mut owner: Vec<usize> = Vec::new();
        let mut face_owner: Vec<usize> = Vec::new();
        for (k, (_, v, f)) in meshes.iter().enumerate() {
            starts.push(verts.len());
            let at = verts.len() as u32;
            verts.extend(v.iter().copied());
            owner.extend(std::iter::repeat_n(k, v.len()));
            faces.extend(f.iter().map(|q| q.map(|i| i + at)));
            face_owner.extend(std::iter::repeat_n(k, f.len()));
        }
        let naked = |fs: &[[u32; 4]]| narwhal_pure_core::mesh_edit::naked_edges(fs).len();
        let mut only = vec![false; verts.len()];
        for e in narwhal_pure_core::mesh_edit::naked_edges(&faces) {
            for &idx in &e {
                if let Some(m) = only.get_mut(idx as usize) {
                    *m = true;
                }
            }
        }
        let clusters = clusters_within(&verts, tol, &only);
        if clusters.is_empty() {
            return Err(format!(
                "0 vertices stitched; {} naked edges remain",
                naked(&faces)
            ));
        }
        // Meshes one cluster joins belong to one component; the rest stay separate.
        fn root(up: &mut [usize], mut i: usize) -> usize {
            while up[i] != i {
                up[i] = up[up[i]];
                i = up[i];
            }
            i
        }
        let mut up: Vec<usize> = (0..meshes.len()).collect();
        let mut takes_part = vec![false; meshes.len()];
        for c in &clusters {
            let first = owner[c[0]];
            takes_part[first] = true;
            for &i in &c[1..] {
                takes_part[owner[i]] = true;
                let (a, b) = (root(&mut up, first), root(&mut up, owner[i]));
                if a != b {
                    up[a.max(b)] = a.min(b);
                }
            }
        }
        let mut comps: Vec<Vec<usize>> = Vec::new();
        let mut at: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for (k, &taking) in takes_part.iter().enumerate() {
            if !taking {
                continue;
            }
            let r = root(&mut up, k);
            match at.get(&r) {
                Some(&j) => comps[j].push(k),
                None => {
                    at.insert(r, comps.len());
                    comps.push(vec![k]);
                }
            }
        }
        let mut replacements = Vec::new();
        let mut additions = Vec::new();
        let mut deletions: Vec<hd::Id> = Vec::new();
        let mut keep: Vec<[u8; 16]> = Vec::new();
        let mut joins: Vec<String> = Vec::new();
        let (mut merged, mut removed, mut remaining) = (0usize, 0usize, 0usize);
        for comp in &comps {
            let first = meshes[comp[0]].0;
            let first_name = self.label_of(first);
            let mut base: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
            let mut sv: Vec<[f64; 3]> = Vec::new();
            for &k in comp {
                base.insert(k, sv.len() as u32);
                sv.extend(meshes[k].1.iter().copied());
            }
            let sf: Vec<[u32; 4]> = faces
                .iter()
                .zip(&face_owner)
                .filter(|(_, k)| comp.contains(k))
                .map(|(f, &k)| f.map(|i| i - starts[k] as u32 + base[&k]))
                .collect();
            let err = |e: hd::Error| format!("'{first_name}': {}", e.message().trim());
            let st = stitch(&sv, &sf, tol)
                .ok_or_else(|| format!("no naked vertices within {tol} of one another"))?;
            if st.faces.is_empty() {
                return Err(format!("no face of '{first_name}' would be left"));
            }
            merged += st.merged;
            removed += st.removed;
            remaining += st.naked_edges;
            let bytes =
                hd::build::mesh_with_vertex_normals(&st.vertices, &st.faces).map_err(err)?;
            if comp.len() == 1 {
                let id = meshes[comp[0]].0;
                let fresh = doc
                    .new_object(
                        bytes,
                        doc.object(id).ok_or("no such object")?.attributes.layer,
                    )
                    .map_err(err)?;
                let mut o = doc.object(id).ok_or("no such object")?.clone();
                o.geometry = fresh.geometry;
                o.master = None;
                keep.push(o.id.0);
                replacements.push(o);
            } else {
                let attributes = doc
                    .object(first)
                    .ok_or("no such object")?
                    .attributes
                    .clone();
                let mut part = doc.new_object(bytes, attributes.layer).map_err(err)?;
                part.attributes = attributes;
                keep.push(part.id.0);
                joins.push(format!("joined {} into one", count(comp.len(), "mesh")));
                deletions.extend(comp.iter().map(|&k| meshes[k].0));
                additions.push(part);
            }
        }
        for (k, (_, _, f)) in meshes.iter().enumerate() {
            if !takes_part[k] {
                remaining += naked(f);
            }
        }
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(STITCH, |t| {
                for id in &deletions {
                    t.delete_object(*id)?;
                }
                for o in replacements {
                    t.replace_object(o)?;
                }
                for part in additions {
                    t.add_object(part)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = keep;
        // Vertex numbers changed: any picks are spent.
        self.sel_parts.clear();
        let mut msg = format!(
            "stitched {}; {} remain",
            count(merged, "vertex"),
            count(remaining, "naked edge")
        );
        if removed > 0 {
            msg += &format!("; removed {}", count(removed, "collapsed face"));
        }
        for j in joins {
            msg += &format!("; {j}");
        }
        Ok(msg)
    }
}

fn count(n: usize, one: &str) -> String {
    let many = if let Some(stem) = one.strip_suffix("ex") {
        format!("{stem}ices")
    } else if one.ends_with(['s', 'x', 'z']) || one.ends_with("sh") || one.ends_with("ch") {
        format!("{one}es")
    } else {
        format!("{one}s")
    };
    format!("{n} {}", if n == 1 { one.to_string() } else { many })
}

#[cfg(test)]
#[path = "mesh_bool_tests.rs"]
mod tests;
