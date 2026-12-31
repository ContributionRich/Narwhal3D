// SPDX-License-Identifier: GPL-3.0-or-later
//! ShowEdges / ShowEdgesOff, run by the host itself (`shape_cmds` picks the objects).
//! ShowEdges adds surfaces, polysurfaces, solids and meshes to a persistent edge display
//! and reports their edge counts; ShowEdgesOff turns the display off.
//!
//! The edges of a surface, polysurface or solid are those of its EXACT OCCT shape
//! (`Document::exact_shape_of`): an edge is naked when one face uses it and it is no seam
//! or collapsed edge, non-manifold when more than two faces use it (pure_core
//! `classify_edge_faces`), and is drawn from its exact NURBS curve. The display mesh is
//! never read for this. A mesh's edges are those of its stored faces, with vertices at
//! equal coordinates taken as one (pure_core `classify_mesh_edges`): naked, unwelded or
//! non-manifold; the edges between welded faces are not shown, also with `Show=All`.
//!
//! The display is wires only -- never saved, never selectable -- and is re-made from the
//! document whenever it changes, so it follows every edit; a deleted or hidden object
//! drops out of it.
//!
//! OURS (intended, reported): command line only. The edge analysis panel is not
//! implemented yet, so its Zoom, Mark, edge colour and Add/Remove Objects controls are not
//! offered (typing one says "not implemented yet"); `Show` is the panel's choice of
//! edges, typed at the object prompt (default All) and kept for the session; the wording.
use super::{App, Changed};
use crate::document::Geometry;
use crate::exact::Source;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::show_edges::{
    classify_edge_faces, classify_mesh_edges, EdgeClassification, EdgeFilterMode, MeshEdgeClass,
};
use std::collections::BTreeMap;

const NAME: &str = "ShowEdges";

/// One object's classified edges.
#[derive(Clone, Debug, Default, PartialEq)]
struct Edges {
    /// Exact edges: (class, drawn curve).
    exact: Vec<(EdgeClassification, Vec<P3>)>,
    /// Shown mesh edges: (class, its two ends).
    mesh: Vec<(MeshEdgeClass, Vec<P3>)>,
}

impl Edges {
    fn wires(&self, mode: EdgeFilterMode) -> impl Iterator<Item = &Vec<P3>> {
        let exact = self.exact.iter().filter(move |e| mode.matches(e.0));
        let mesh = self.mesh.iter().filter(move |e| e.0.shown_by(mode));
        exact.map(|e| &e.1).chain(mesh.map(|e| &e.1))
    }
}

/// The persistent edge display.
#[derive(Clone, Debug)]
pub(super) struct ShowEdges {
    pub ids: Vec<hd::Id>,
    pub mode: EdgeFilterMode,
    /// The document revision, objects and mode the wires were made for.
    stamp: Option<(u64, Vec<hd::Id>, EdgeFilterMode)>,
    pub wires: Vec<Vec<P3>>,
}

impl Default for ShowEdges {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            mode: EdgeFilterMode::All,
            stamp: None,
            wires: Vec::new(),
        }
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The exact edges of OCCT BinTools `bytes`: each edge's faces and seam flag from every
/// face's boundary, its curve from `edge_curves`. Collapsed edges have no curve and are
/// not drawn.
fn exact_edges(bytes: Vec<u8>) -> Result<Vec<(EdgeClassification, Vec<P3>)>, String> {
    Ok(exact_edge_curves(bytes)?
        .into_iter()
        .map(|(class, curve)| (class, crate::tess::sample_curve(&curve, 0.0)))
        .collect())
}

/// Every drawn edge of exact BinTools `bytes` with its class and its exact curve.
pub(super) fn exact_edge_curves(
    bytes: Vec<u8>,
) -> Result<Vec<(EdgeClassification, crate::document::NurbsCurve)>, String> {
    let source = Source::Master(bytes);
    let mut uses: BTreeMap<u32, (Vec<u32>, bool)> = BTreeMap::new();
    let mut face = 1;
    while let Some((_, rows)) = crate::exact::face_edges(&source, face, 1e-10)? {
        for (id, flags) in rows {
            let e = uses.entry(id).or_default();
            e.0.push(face);
            e.1 |= flags & 1 != 0;
        }
        face += 1;
    }
    let mut out = Vec::new();
    for (id, curve) in crate::exact::edge_curves_indexed(&source)? {
        let Some((faces, seam)) = uses.get(&id) else {
            continue;
        };
        let (class, _) = classify_edge_faces(faces, *seam, None)
            .map_err(|e| format!("edge {id} cannot be classified ({e:?})"))?;
        out.push((class, curve));
    }
    Ok(out)
}

impl App {
    /// The classified edges of object `id`, or why it has none to show.
    fn show_edges_of(&self, id: hd::Id) -> Result<Edges, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        match self.geometry_of(id) {
            Some(Geometry::Brep { .. } | Geometry::Solid(_)) => {
                let bytes = a
                    .doc
                    .exact_shape_of(id)
                    .map_err(|e| format!("has no exact shape: {}", e.message().trim()))?;
                Ok(Edges {
                    exact: exact_edges(bytes.to_vec())?,
                    ..Default::default()
                })
            }
            Some(Geometry::Mesh { .. }) => {
                let (v, f) = a
                    .doc
                    .mesh_faces(id)
                    .map_err(|e| format!("cannot be read: {}", e.message().trim()))?;
                let edges = classify_mesh_edges(&v, &f).ok_or("has a face on no vertex")?;
                let ends = |e: [u32; 2]| vec![v[e[0] as usize], v[e[1] as usize]];
                Ok(Edges {
                    mesh: edges.into_iter().map(|(e, c)| (c, ends(e))).collect(),
                    ..Default::default()
                })
            }
            _ => Err("is not a surface, polysurface, solid or mesh".into()),
        }
    }

    /// ShowEdges on `names` (document names): each is added to the display, or refused
    /// by name. The message: the edge counts of every object shown.
    pub(super) fn show_edges_add(&mut self, names: &[String]) -> String {
        let mut notes = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                notes.push(format!("{n}: no longer in the document"));
                continue;
            };
            let id = hd::Id(o.id);
            match self.show_edges_of(id) {
                Ok(_) if self.show_edges.ids.contains(&id) => {}
                Ok(_) => self.show_edges.ids.push(id),
                Err(e) => notes.push(format!("'{}' {e}", self.label_of(id))),
            }
        }
        self.show_edges.stamp = None;
        let mut msg = self.show_edges_counts();
        for note in notes {
            msg.push_str(&format!("\n{NAME}: {note}"));
        }
        msg
    }

    /// The counts of the objects shown, as one line.
    fn show_edges_counts(&self) -> String {
        let (mut total, mut naked, mut non, mut unwelded) = (0, 0, 0, 0);
        for id in &self.show_edges.ids {
            let Ok(e) = self.show_edges_of(*id) else {
                continue;
            };
            total += e.exact.len();
            for (c, _) in &e.exact {
                naked += usize::from(*c == EdgeClassification::Naked);
                non += usize::from(*c == EdgeClassification::NonManifold);
            }
            for (c, _) in &e.mesh {
                naked += usize::from(*c == MeshEdgeClass::Naked);
                non += usize::from(*c == MeshEdgeClass::NonManifold);
                unwelded += usize::from(*c == MeshEdgeClass::Unwelded);
            }
        }
        let k = self.show_edges.ids.len();
        if k == 0 {
            return format!("{NAME}: no edges are shown");
        }
        let mut line = format!(
            "{NAME}: {} shown; {}, {}, {}",
            count(k, "object"),
            count(total, "surface edge"),
            count(naked, "naked edge"),
            count(non, "non-manifold edge")
        );
        if unwelded > 0 {
            line.push_str(&format!(", {}", count(unwelded, "unwelded mesh edge")));
        }
        line + &format!(" (Show={})", self.show_edges.mode.as_str())
    }

    /// A typed ShowEdges option; Err is the message.
    pub(super) fn show_edges_option(&mut self, word: &str) -> Result<(), String> {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let value = value.trim().to_ascii_lowercase();
        match name.trim().to_ascii_lowercase().as_str() {
            "show" => {
                let mode = match value.as_str() {
                    "all" | "a" => EdgeFilterMode::All,
                    "naked" | "n" => EdgeFilterMode::Naked,
                    "nonmanifold" | "non" => EdgeFilterMode::NonManifold,
                    // `Show` alone steps to the next choice.
                    "" => match self.show_edges.mode {
                        EdgeFilterMode::All => EdgeFilterMode::Naked,
                        EdgeFilterMode::Naked => EdgeFilterMode::NonManifold,
                        EdgeFilterMode::NonManifold => EdgeFilterMode::All,
                    },
                    _ => return Err(format!("{NAME}: Show must be All, Naked or NonManifold")),
                };
                self.show_edges.mode = mode;
                self.show_edges.stamp = None;
                Ok(())
            }
            "zoom" | "mark" | "edgecolor" | "addobjects" | "removeobjects" => {
                Err(format!("{NAME}: {} is not implemented yet", name.trim()))
            }
            _ => Err(format!("{NAME}: unknown option {word:?}")),
        }
    }

    pub(super) fn show_edges_options(&self) -> String {
        format!("( Show={} )", self.show_edges.mode.as_str())
    }

    /// ShowEdgesOff: the display is turned off.
    pub(super) fn show_edges_off(&mut self) -> Changed {
        self.hud.cmd.set_last("ShowEdgesOff");
        let msg = if self.show_edges.ids.is_empty() {
            "ShowEdgesOff: no edge display is on".to_string()
        } else {
            let k = self.show_edges.ids.len();
            self.show_edges.ids.clear();
            self.show_edges.stamp = None;
            format!("ShowEdgesOff: edge display off for {}", count(k, "object"))
        };
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    /// The display's wires, re-made from the document when it or the mode changed.
    pub(super) fn show_edges_refresh(&mut self) {
        if self.show_edges.ids.is_empty() {
            self.show_edges.wires.clear();
            return;
        }
        let revision = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.revision());
        let ids = self.show_edges.ids.clone();
        let mode = self.show_edges.mode;
        let stamp = Some((revision, ids.clone(), mode));
        if self.show_edges.stamp == stamp {
            return;
        }
        let shown: Vec<[u8; 16]> = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let mut wires = Vec::new();
        for id in ids.into_iter().filter(|id| shown.contains(&id.0)) {
            if let Ok(e) = self.show_edges_of(id) {
                wires.extend(e.wires(mode).cloned());
            }
        }
        self.show_edges.wires = wires;
        self.show_edges.stamp = stamp;
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App) -> Vec<String> {
        a.hud.cmd.transcript().to_vec()
    }
    fn last(a: &App) -> String {
        said(a).last().cloned().unwrap_or_default()
    }

    /// A planar circle: one face, its one edge naked (Naked shows it, NonManifold
    /// nothing); a closed box: 12 edges, none naked. The display stays after the command,
    /// changes nothing in the document, follows a Move and turns off.
    #[test]
    fn show_edges_counts_and_draws_exact_edges() {
        let mut a = app();
        if !cfg!(feature = "exact") {
            typed(&mut a, "Box\n0,0,0\n2,2,0\n3\n");
            a.scene.selected = vec![0];
            typed(&mut a, "ShowEdges\n");
            assert!(
                last(&a).contains("need a native host built with the `exact` feature"),
                "{:?}",
                said(&a)
            );
            return;
        }
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PlanarSrf\n");
        let disc = a.scene.doc.objects.len() - 1;
        typed(&mut a, "Box\n10,0,0\n12,2,0\n3\n");
        let boxed = a.scene.doc.objects.len() - 1;
        let objects = a.scene.doc.objects.clone();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected.clear();
        typed(&mut a, "ShowEdges\n");
        assert_eq!(
            a.prompt(),
            "Select surfaces, polysurfaces, solids or meshes for edge display ( Show=All ). \
             Press Enter when done"
        );
        typed(&mut a, "Zoom\n");
        assert!(said(&a)
            .iter()
            .any(|l| l == "ShowEdges: Zoom is not implemented yet"));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ShowEdges: nothing selected");
        a.scene.selected = vec![disc as u32];
        typed(&mut a, "ShowEdges\n");
        assert_eq!(
            last(&a),
            "ShowEdges: 1 object shown; 1 surface edge, 1 naked edge, 0 non-manifold edges \
             (Show=All)"
        );
        assert!(a.shapec.is_none(), "the command ended; the display stays");
        assert_eq!(a.show_edges.wires.len(), 1);
        // The circle's edge, drawn on the exact curve: every sample at radius 2.
        for p in &a.show_edges.wires[0] {
            assert!(
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() < 1e-9,
                "{p:?}"
            );
        }
        assert!(
            a.show_edges.wires[0].len() > 8,
            "a curve, not a polygon of its CVs"
        );
        a.scene.selected = vec![boxed as u32];
        typed(&mut a, "ShowEdges\n");
        assert_eq!(
            last(&a),
            "ShowEdges: 2 objects shown; 13 surface edges, 1 naked edge, 0 non-manifold edges \
             (Show=All)"
        );
        assert_eq!(a.show_edges.wires.len(), 13);
        a.scene.selected.clear();
        typed(&mut a, "ShowEdges\n");
        typed(&mut a, "Show=Naked\n");
        typed(&mut a, "\n");
        assert_eq!(a.show_edges.wires.len(), 1, "only the disc's border");
        typed(&mut a, "ShowEdges\n");
        typed(&mut a, "Show=NonManifold\n");
        typed(&mut a, "\n");
        assert!(a.show_edges.wires.is_empty());
        assert!(!a.hud.marks.preview.is_empty() || a.show_edges.wires.is_empty());
        assert_eq!(a.scene.doc.objects, objects, "display only");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
        // Show=All again, then the disc moves: its edge follows.
        typed(&mut a, "ShowEdges\nShow=All\n\n");
        a.scene.selected = vec![disc as u32];
        typed(&mut a, "Move\n0,0,0\n0,0,5\n");
        a.sync();
        let up = a
            .show_edges
            .wires
            .iter()
            .filter(|w| w.iter().all(|p| (p[2] - 5.0).abs() < 1e-9));
        assert_eq!(up.count(), 1, "the disc's edge moved with it");
        typed(&mut a, "ShowEdgesOff\n");
        assert_eq!(last(&a), "ShowEdgesOff: edge display off for 2 objects");
        assert!(a.show_edges.wires.is_empty());
        typed(&mut a, "ShowEdgesOff\n");
        assert_eq!(last(&a), "ShowEdgesOff: no edge display is on");
    }

    /// A curve is refused by name; nothing is shown.
    #[test]
    fn show_edges_refuses_a_curve() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ShowEdges\n");
        let t = said(&a);
        assert!(
            t.iter().any(|l| l.contains("\nShowEdges: '")
                && l.ends_with("' is not a surface, polysurface, solid or mesh")),
            "{t:?}"
        );
        assert!(a.show_edges.ids.is_empty());
    }

    /// Two quads side by side, the right one on vertices of its own: 6 naked edges and 1
    /// unwelded; Show=Naked draws the 6 on the stored vertices.
    #[test]
    fn show_edges_of_a_mesh_naked_and_unwelded() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
            [1., 1., 0.],
        ];
        let f = [[0, 1, 2, 3], [4, 5, 6, 7]];
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&v, &f).unwrap());
        let g = Geometry::Mesh {
            vertices: v.to_vec(),
            triangles: crate::app::meshcmds::drawn(&f),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "ShowEdges\n");
        assert_eq!(
            last(&a),
            "ShowEdges: 1 object shown; 0 surface edges, 6 naked edges, 0 non-manifold edges, \
             1 unwelded mesh edge (Show=All)"
        );
        assert_eq!(a.show_edges.wires.len(), 7);
        a.scene.selected.clear();
        typed(&mut a, "ShowEdges\nShow=Naked\n\n");
        assert_eq!(a.show_edges.wires.len(), 6);
        let shared = a
            .show_edges
            .wires
            .iter()
            .any(|w| w.iter().all(|p| p[0] == 1.0));
        assert!(!shared, "the unwelded edge is not naked");
    }
}
