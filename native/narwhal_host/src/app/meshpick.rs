// SPDX-License-Identifier: GPL-3.0-or-later
//! The mesh commands that pick parts of a mesh: DupMeshEdge (#1387), ExtractMeshFaces
//! (#1389), SwapMeshEdge (#1392), FillMeshHole, CollapseMeshVertex (#1594) and
//! CollapseMeshEdge (#1595). A child module of `curves1`, sharing its running-tool
//! state. Edges and faces are those openNURBS stores (`Document::mesh_faces`); the stored
//! mesh is rewritten with `Document::mesh_archive_with_faces`, so its other data stays.
//! Each command is ONE Undo record.
//!
//! OURS (intended, reported): an edge is picked as the one nearest the cursor on screen
//! within the curve pick radius, whatever lies in front of it; a face as the first one the
//! cursor's ray meets. A picked edge or face picked again is dropped.
use super::{match_option, prompt, quiet, yes, Kind};
use crate::app::{App, Changed};
use crate::authority::NewAttrs;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit::{self, CollapseRefused, Face, SwapRefused};
use narwhal_pure_core::mesh_holes::Open;

// DeleteFaces (#1484): a child module, so it shares the mesh-part session.
#[path = "delete_faces.rs"]
mod delete_faces;
// InsertPoint (#1789) and PatchSingleFace (#1791): the same.
#[path = "one_face.rs"]
mod one_face;

/// OURS default (the reference documents no number): 20 degrees.
const BREAK_ANGLE: f64 = 20.0;

/// A running mesh-part command.
pub(super) struct Session {
    kind: Kind,
    /// DupMeshEdge, SwapMeshEdge: the picked edges, `[low, high]` vertex indices.
    edges: Vec<(hd::Id, [u32; 2])>,
    /// ExtractMeshFaces: the picked faces.
    faces: Vec<(hd::Id, usize)>,
    /// DeleteFaces (#1484): the picked faces of exact solids and polysurfaces (0-based).
    pub(super) solid_faces: Vec<(hd::Id, u32)>,
    break_angle: f64,
    /// DupMeshEdge `Output=Lines`.
    lines: bool,
    /// ExtractMeshFaces `MakeCopy`.
    make_copy: bool,
    /// DupMeshEdge: `BreakAngle` asked for its value.
    asking_angle: bool,
    /// FillMeshHole `JoinMesh`: the new faces go into the mesh (OURS default Yes), else
    /// they are a new mesh.
    join: bool,
    /// ExtractConnectedMeshFaces (#1665): its options, kept for the session on the app.
    pub(super) connected: super::mesh_extract_cmds::Connected,
    /// SplitMeshEdge (#1592): the picked edge waiting for its split location.
    split: Option<(hd::Id, [u32; 2])>,
    /// ExtractMeshPart (MEASURED help, -ExtractMeshPart): `BorderOnly` (line segments of the
    /// part's boundary), `ExtractWholeDisjointParts` and `ExtractToNonManifoldEdges`.
    border: bool,
    whole: bool,
    to_non_manifold: bool,
    /// ExtractConnectedMeshFaces `MeasureAngle` (MEASURED help: "Select two mesh faces to
    /// specify the angle"): `Some` while picking, with the faces picked so far.
    measuring: Option<Vec<(hd::Id, usize)>>,
    /// ExtrudeMesh `EdgeLoop`: the next boundary edge picked takes its whole loop.
    edge_loop: bool,
    /// UnweldVertex (#1914): the picked vertices and `ModifyNormals` (OURS default Yes,
    /// the first the help lists).
    pub(super) vertices: Vec<(hd::Id, u32)>,
    modify_normals: bool,
    /// InsertPoint (reference help): the mesh whose edges take the picks, its faces as
    /// polygons, and the chain before each pick still in the document (for `Undo`).
    pub(super) chain: Option<(hd::Id, narwhal_pure_core::mesh_edge_chain::Chain)>,
    pub(super) chain_undo: Vec<(hd::Id, narwhal_pure_core::mesh_edge_chain::Chain)>,
}

impl Session {
    pub(super) fn new(kind: Kind) -> Self {
        Self {
            kind,
            edges: Vec::new(),
            faces: Vec::new(),
            solid_faces: Vec::new(),
            break_angle: BREAK_ANGLE,
            lines: false,
            make_copy: false,
            asking_angle: false,
            join: true,
            split: None,
            edge_loop: false,
            connected: Default::default(),
            // OURS defaults (the help gives none): the part stops at unwelded edges, as
            // the command's description says.
            border: false,
            whole: false,
            to_non_manifold: false,
            measuring: None,
            vertices: Vec::new(),
            modify_normals: true,
            chain: None,
            chain_undo: Vec::new(),
        }
    }

    pub(super) fn has_vertices(&self) -> bool {
        !self.vertices.is_empty()
    }

    pub(super) fn prompt(&self) -> String {
        if self.asking_angle {
            return format!("Break angle in degrees <{}>:", fmt(self.break_angle));
        }
        match self.measuring.as_ref().map(Vec::len) {
            Some(0) => return "Select the first face to measure the angle:".into(),
            Some(_) => return "Select the second face:".into(),
            None => {}
        }
        // MEASURED step texts ("select a mesh edge", "select mesh faces; Enter"), OURS words.
        let base = match self.kind {
            Kind::DupMeshEdge => "Select mesh edges to duplicate. Press Enter when done:",
            Kind::ExtractMeshFaces => "Select mesh faces to extract. Press Enter when done:",
            // OURS prompts (#1665, #1677).
            // OURS prompt (#1686).
            Kind::ExtractConnectedMeshFaces | Kind::SelConnectedMeshFaces => "Select a mesh face:",
            // OURS prompt (#1931).
            Kind::SelMeshPart => "Select a mesh face of the part to select:",
            Kind::DeleteMeshFaces => "Select mesh faces to delete. Press Enter when done:",
            // DERIVED (help steps: pick an edge; Enter accepts), OURS words (#1911).
            Kind::SelEdgeLoop => "Select mesh edges of loops. Press Enter when done:",
            // OURS prompt (#1671).
            Kind::ExtractMeshPart => "Select a mesh face of the part to extract:",
            // OURS prompt (#1484).
            Kind::DeleteFaces => "Select faces to delete. Press Enter when done:",
            // DERIVED (help steps), OURS wording.
            // MEASURED (live): the reference prompt.
            Kind::FillMeshHole => "Select mesh edge on hole boundary:",
            // MEASURED steps (help SplitMeshEdge), OURS words.
            Kind::SplitMeshEdge if self.split.is_some() => "Location of the split on the edge:",
            Kind::SplitMeshEdge => "Select mesh edge to split. Press Enter when done:",
            // OURS prompts (#1789, #1791).
            // DERIVED (reference help steps: pick points on edges), OURS words.
            Kind::InsertPoint => "Pick points on mesh edges or faces. Press Enter when done:",
            Kind::PatchSingleFace => "Select a naked edge of the hole:",
            // DERIVED (help steps), OURS words (#1594, #1595).
            Kind::CollapseMeshVertex => "Select mesh vertex to collapse:",
            Kind::CollapseMeshEdge => "Select mesh edge to collapse:",
            // OURS prompts (#1673, #1682, #1683).
            Kind::CollapseMeshFace => "Select mesh faces to collapse. Press Enter when done:",
            // OURS prompt (#1790).
            Kind::MergeFaces => "Select mesh faces to merge. Press Enter when done:",
            Kind::UnweldEdge => "Select mesh edges to unweld. Press Enter when done:",
            // DERIVED (help step "Select mesh or SubD vertices"), OURS words.
            Kind::UnweldVertex => "Select mesh vertices to unweld. Press Enter when done:",
            Kind::WeldEdge => "Select unwelded mesh edges to weld. Press Enter when done:",
            // MEASURED (extrudemesh.htm step).
            Kind::ExtrudeMesh => {
                "Select mesh faces or boundary edges to extrude. Press Enter when done:"
            }
            _ => "Select mesh edge to swap:",
        };
        prompt(base, &self.options())
    }

    fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        match self.kind {
            Kind::DupMeshEdge if !self.asking_angle => vec![
                format!("BreakAngle={}", fmt(self.break_angle)),
                "All".into(),
                format!("Output={}", if self.lines { "Lines" } else { "Polylines" }),
            ],
            Kind::ExtractMeshFaces => vec![format!("MakeCopy={}", yn(self.make_copy))],
            // MakeCopy as the reference names it; DeleteInput=No is still typed.
            Kind::ExtractMeshPart => {
                let mut v = vec![
                    format!("MakeCopy={}", yn(self.make_copy)),
                    format!("BorderOnly={}", yn(self.border)),
                    format!("ExtractWholeDisjointParts={}", yn(self.whole)),
                ];
                if !self.whole {
                    v.push(format!(
                        "ExtractToNonManifoldEdges={}",
                        yn(self.to_non_manifold)
                    ));
                }
                v
            }
            Kind::FillMeshHole => vec![format!("JoinMesh={}", yn(self.join))],
            // Reference help: Undo removes the last picked point.
            Kind::InsertPoint if !self.chain_undo.is_empty() => vec!["Undo".into()],
            // MEASURED (extrudemesh.htm): EdgeLoop.
            Kind::ExtrudeMesh => vec!["EdgeLoop".into()],
            Kind::UnweldVertex => vec![format!("ModifyNormals={}", yn(self.modify_normals))],
            Kind::ExtractConnectedMeshFaces => self.connected.options(),
            // The angle only: selecting deletes nothing.
            Kind::SelConnectedMeshFaces => self.connected.options().into_iter().take(1).collect(),
            _ => Vec::new(),
        }
    }
}

fn fmt(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

impl App {
    fn mesh_ask(&mut self) -> Changed {
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn mesh_session(&mut self) -> &mut Session {
        self.crv_tool
            .as_mut()
            .and_then(|r| r.mesh.as_deref_mut())
            .expect("a mesh-part session")
    }

    /// The unlocked meshes on screen with their stored vertices and faces.
    pub(super) fn pickable_meshes(&self) -> Vec<(hd::Id, Vec<P3>, Vec<Face>)> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        self.scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Mesh { .. }))
            .filter(|o| !self.scene.doc.locked.contains(&o.id))
            .filter_map(|o| {
                let id = hd::Id(o.id);
                let (v, f) = a.doc.mesh_faces(id).ok()?;
                Some((id, v, f))
            })
            .collect()
    }

    /// The mesh edge drawn nearest to window pixel (x, y), within the curve pick radius.
    fn mesh_edge_at(&self, x: f64, y: f64) -> Option<(hd::Id, [u32; 2])> {
        let cam = self.view_camera(x, y)?;
        let mut best: Option<(f64, hd::Id, [u32; 2])> = None;
        for (id, v, f) in self.pickable_meshes() {
            let screen: Vec<Option<[f64; 2]>> = v
                .iter()
                .map(|p| crate::snap::project(cam, *p).map(|(a, b)| [a, b]))
                .collect();
            let edges: Vec<[u32; 2]> = mesh_edit::edges(&f).into_keys().collect();
            if let Some((k, d)) = mesh_edit::nearest_edge(&screen, &edges, [x, y]) {
                if d <= crate::pick::CURVE_PICK_PX && best.is_none_or(|b| d < b.0) {
                    best = Some((d, id, edges[k]));
                }
            }
        }
        best.map(|(_, id, e)| (id, e))
    }

    /// The mesh face the ray under window pixel (x, y) meets first.
    pub(super) fn mesh_face_at(&self, x: f64, y: f64) -> Option<(hd::Id, usize)> {
        let (origin, dir) = self.view_camera(x, y)?.ray(x, y);
        self.pickable_meshes()
            .into_iter()
            .filter_map(|(id, v, f)| {
                mesh_edit::ray_face(&v, &f, origin, dir).map(|(k, t)| (t, id, k))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id, k)| (id, k))
    }

    pub(super) fn mesh_pick_click(&mut self, x: f64, y: f64) -> Changed {
        let kind = self.mesh_session().kind;
        if self.mesh_session().asking_angle {
            return quiet();
        }
        if let (Kind::SplitMeshEdge, Some((id, e))) = (kind, self.mesh_session().split) {
            let Some(ray) = self.view_camera(x, y).map(|c| c.ray(x, y)) else {
                return quiet();
            };
            return self.split_mesh_edge_at(id, e, SplitAt::Ray(ray.0, ray.1));
        }
        if kind == Kind::InsertPoint {
            return self.insert_point_click(x, y);
        }
        if kind == Kind::DeleteFaces {
            return self.delete_faces_click(x, y);
        }
        if kind == Kind::ExtrudeMesh {
            return self.extrude_mesh_click(x, y);
        }
        if kind == Kind::DeleteMeshFaces {
            return match self.mesh_face_at(x, y) {
                Some((id, k)) => self.delete_faces_pick_mesh(id, k),
                None => self.curve_tool_say(
                    "DeleteMeshFaces: there is no mesh face under the cursor".into(),
                    false,
                ),
            };
        }
        if kind == Kind::SelMeshPart {
            return match self.mesh_face_at(x, y) {
                Some((id, k)) => self.sel_mesh_part(id, k),
                None => self.curve_tool_say(
                    "SelMeshPart: there is no mesh face under the cursor".into(),
                    false,
                ),
            };
        }
        if kind == Kind::SelConnectedMeshFaces {
            return match self.mesh_face_at(x, y) {
                Some((id, k)) => self.sel_connected_mesh_faces(id, k),
                None => self.curve_tool_say(
                    "SelConnectedMeshFaces: there is no mesh face under the cursor".into(),
                    false,
                ),
            };
        }
        if kind == Kind::ExtractConnectedMeshFaces && self.mesh_session().measuring.is_some() {
            return self.measure_angle_click(x, y);
        }
        if kind == Kind::ExtractConnectedMeshFaces {
            return match self.mesh_face_at(x, y) {
                Some((id, k)) => self.extract_connected_faces(id, k),
                None => self.curve_tool_say(
                    "ExtractConnectedMeshFaces: there is no mesh face under the cursor".into(),
                    false,
                ),
            };
        }
        if kind == Kind::UnweldVertex {
            let Some(hit) = self.mesh_vertex_at(x, y) else {
                return quiet();
            };
            let s = self.mesh_session();
            match s.vertices.iter().position(|v| *v == hit) {
                Some(k) => {
                    s.vertices.remove(k);
                }
                None => s.vertices.push(hit),
            }
            let n = s.vertices.len();
            let word = if n == 1 { "vertex" } else { "vertices" };
            return self.curve_tool_say(format!("{n} {word} picked"), false);
        }
        if kind == Kind::CollapseMeshVertex {
            return match self.mesh_vertex_at(x, y) {
                Some((id, k)) => self.collapse_mesh_vertex(id, k),
                None => quiet(),
            };
        }
        if kind == Kind::ExtractMeshPart {
            let Some((id, k)) = self.mesh_face_at(x, y) else {
                return quiet();
            };
            let s = self.mesh_session();
            let (whole, stop, border) = (s.whole, s.to_non_manifold, s.border);
            let piece = self
                .pickable_meshes()
                .into_iter()
                .find(|m| m.0 == id)
                .map(|(_, v, f)| {
                    if whole {
                        mesh_edit::connected_piece(&v, &f, k)
                    } else {
                        mesh_edit::welded_part(&f, k, stop)
                    }
                })
                .unwrap_or_default();
            if border {
                return self.border_of_faces("ExtractMeshPart", &[(id, piece)], true);
            }
            self.mesh_session().faces = piece.into_iter().map(|i| (id, i)).collect();
            return self.extract_mesh_faces();
        }
        if matches!(
            kind,
            Kind::ExtractMeshFaces | Kind::CollapseMeshFace | Kind::MergeFaces
        ) {
            let Some(hit) = self.mesh_face_at(x, y) else {
                return quiet();
            };
            let s = self.mesh_session();
            match s.faces.iter().position(|f| *f == hit) {
                Some(k) => {
                    s.faces.remove(k);
                }
                None => s.faces.push(hit),
            }
            let n = s.faces.len();
            return self.curve_tool_say(format!("{} picked", count(n, "face")), false);
        }
        let Some(hit) = self.mesh_edge_at(x, y) else {
            return quiet();
        };
        if kind == Kind::SelEdgeLoop {
            return self.sel_edge_loop_pick(hit.0, hit.1);
        }
        if kind == Kind::SwapMeshEdge {
            return self.swap_mesh_edge(hit.0, hit.1);
        }
        if kind == Kind::PatchSingleFace {
            return self.patch_single_face(hit.0, hit.1);
        }
        if kind == Kind::FillMeshHole {
            return self.fill_mesh_hole(hit.0, hit.1);
        }
        if kind == Kind::SplitMeshEdge {
            self.mesh_session().split = Some(hit);
            return self.mesh_ask();
        }
        if kind == Kind::CollapseMeshEdge {
            return self.collapse_mesh_edge(hit.0, hit.1, x, y);
        }
        let s = self.mesh_session();
        match s.edges.iter().position(|e| *e == hit) {
            Some(k) => {
                s.edges.remove(k);
            }
            None => s.edges.push(hit),
        }
        let n = s.edges.len();
        self.curve_tool_say(format!("{} picked", count(n, "edge")), false)
    }

    pub(super) fn mesh_pick_input(&mut self, text: &str) -> Changed {
        let s = self.mesh_session();
        let name = match s.kind {
            Kind::DupMeshEdge => "DupMeshEdge",
            Kind::ExtractMeshFaces => "ExtractMeshFaces",
            Kind::ExtractMeshPart => "ExtractMeshPart",
            Kind::DeleteFaces => "DeleteFaces",
            Kind::DeleteMeshFaces => "DeleteMeshFaces",
            Kind::ExtractConnectedMeshFaces => "ExtractConnectedMeshFaces",
            Kind::SelConnectedMeshFaces => "SelConnectedMeshFaces",
            Kind::SelEdgeLoop => "SelEdgeLoop",
            Kind::SelMeshPart => "SelMeshPart",
            Kind::FillMeshHole => "FillMeshHole",
            Kind::SplitMeshEdge => "SplitMeshEdge",
            Kind::InsertPoint => "InsertPoint",
            Kind::PatchSingleFace => "PatchSingleFace",
            Kind::CollapseMeshVertex => "CollapseMeshVertex",
            Kind::CollapseMeshEdge => "CollapseMeshEdge",
            Kind::CollapseMeshFace => "CollapseMeshFace",
            Kind::MergeFaces => "MergeFaces",
            Kind::UnweldEdge => "UnweldEdge",
            Kind::UnweldVertex => "UnweldVertex",
            Kind::WeldEdge => "WeldEdge",
            Kind::ExtrudeMesh => "ExtrudeMesh",
            _ => "SwapMeshEdge",
        };
        if let (Kind::SplitMeshEdge, Some((id, e))) = (s.kind, s.split) {
            if let Some(p) = super::typed_point(text) {
                return self.split_mesh_edge_at(id, e, SplitAt::Point(p));
            }
        }
        if s.kind == Kind::InsertPoint {
            if let Some(p) = super::typed_point(text) {
                return self.insert_point_typed(p);
            }
            if !s.chain_undo.is_empty() && text.eq_ignore_ascii_case("Undo") {
                return self.insert_point_undo();
            }
        }
        if s.asking_angle {
            s.asking_angle = false;
            if text.is_empty() {
                return self.mesh_ask();
            }
            return match text.parse::<f64>() {
                Ok(v) if v.is_finite() && (0.0..=180.0).contains(&v) => {
                    s.break_angle = v;
                    self.curve_tool_say(format!("{name}: BreakAngle={}", fmt(v)), false)
                }
                _ => self.curve_tool_say(
                    format!("{name}: BreakAngle must be a number of degrees from 0 to 180"),
                    false,
                ),
            };
        }
        if let Some((opt, value)) = match_option(text, &s.options()) {
            return self.mesh_pick_option(name, &opt, value);
        }
        if !text.is_empty() {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        // Enter.
        match s.kind {
            Kind::DupMeshEdge if !s.edges.is_empty() => self.dup_mesh_edges(),
            Kind::ExtractMeshFaces if !s.faces.is_empty() => self.extract_mesh_faces(),
            Kind::DeleteFaces if !s.faces.is_empty() || !s.solid_faces.is_empty() => {
                self.delete_picked_faces()
            }
            Kind::DeleteMeshFaces if !s.faces.is_empty() => self.delete_picked_mesh_faces(),
            Kind::SplitMeshEdge => self.curve_tool_end(String::new(), false),
            Kind::ExtrudeMesh if !s.faces.is_empty() || !s.edges.is_empty() => {
                let parts = crate::app::mesh_extrude::Parts {
                    id: s
                        .faces
                        .first()
                        .map(|f| f.0)
                        .or(s.edges.first().map(|e| e.0)),
                    faces: s.faces.iter().map(|f| f.1).collect(),
                    edges: s.edges.iter().map(|e| e.1).collect(),
                };
                self.extrude_mesh_picked(parts)
            }
            Kind::SelEdgeLoop => self.sel_edge_loop_done(),
            Kind::CollapseMeshFace if !s.faces.is_empty() => {
                let faces = s.faces.clone();
                self.collapse_picked_faces(&faces)
            }
            Kind::MergeFaces if !s.faces.is_empty() => {
                let faces = s.faces.clone();
                self.merge_picked_faces(&faces)
            }
            Kind::UnweldEdge if !s.edges.is_empty() => {
                let edges = s.edges.clone();
                self.unweld_picked_edges(&edges)
            }
            Kind::UnweldVertex if !s.vertices.is_empty() => {
                let (picks, normals) = (s.vertices.clone(), s.modify_normals);
                self.unweld_picked_vertices(&picks, normals)
            }
            Kind::WeldEdge if !s.edges.is_empty() => {
                let edges = s.edges.clone();
                self.weld_picked_edges(&edges)
            }
            _ => self.curve_tool_cancel(),
        }
    }

    fn mesh_pick_option(&mut self, name: &str, opt: &str, value: Option<String>) -> Changed {
        let s = self.mesh_session();
        match opt {
            "BreakAngle" => match value {
                None => {
                    s.asking_angle = true;
                    self.mesh_ask()
                }
                Some(v) => {
                    s.asking_angle = true;
                    self.mesh_pick_input(&v)
                }
            },
            "Output" => {
                let lines = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None => !s.lines,
                    Some("lines" | "l") => true,
                    Some("polylines" | "p") => false,
                    Some(_) => {
                        return self.curve_tool_say(
                            format!("{name}: Output must be Polylines or Lines"),
                            false,
                        )
                    }
                };
                s.lines = lines;
                self.mesh_ask()
            }
            "EdgeLoop" => {
                s.edge_loop = true;
                self.curve_tool_say(
                    "ExtrudeMesh: pick an edge on the boundary to select its loop".into(),
                    false,
                )
            }
            "ModifyNormals" if s.kind == Kind::UnweldVertex => match yes(value, s.modify_normals) {
                Some(b) => {
                    s.modify_normals = b;
                    self.mesh_ask()
                }
                None => {
                    self.curve_tool_say(format!("{name}: ModifyNormals must be Yes or No"), false)
                }
            },
            "JoinMesh" => match yes(value, s.join) {
                Some(b) => {
                    s.join = b;
                    self.mesh_ask()
                }
                None => self.curve_tool_say(format!("{name}: JoinMesh must be Yes or No"), false),
            },
            "DeleteInput" if s.kind == Kind::ExtractMeshPart => match yes(value, !s.make_copy) {
                Some(b) => {
                    s.make_copy = !b;
                    self.mesh_ask()
                }
                None => {
                    self.curve_tool_say(format!("{name}: DeleteInput must be Yes or No"), false)
                }
            },
            "MakeCopy" if s.kind != Kind::ExtractConnectedMeshFaces => {
                match yes(value, s.make_copy) {
                    Some(b) => {
                        s.make_copy = b;
                        self.mesh_ask()
                    }
                    None => {
                        self.curve_tool_say(format!("{name}: MakeCopy must be Yes or No"), false)
                    }
                }
            }
            "BorderOnly" | "ExtractWholeDisjointParts" | "ExtractToNonManifoldEdges"
                if s.kind == Kind::ExtractMeshPart =>
            {
                let at = match opt {
                    "BorderOnly" => &mut s.border,
                    "ExtractWholeDisjointParts" => &mut s.whole,
                    _ => &mut s.to_non_manifold,
                };
                match yes(value, *at) {
                    Some(b) => {
                        *at = b;
                        self.mesh_ask()
                    }
                    None => self.curve_tool_say(format!("{name}: {opt} must be Yes or No"), false),
                }
            }
            "MeasureAngle" => {
                s.measuring = Some(Vec::new());
                self.mesh_ask()
            }
            "AngleTolerance" | "DeleteInput" | "MakeCopy" | "Mode" | "BorderOnly" => {
                match s.connected.set(opt, value) {
                    Ok(()) => {
                        self.mesh_extract.connected = s.connected;
                        self.mesh_ask()
                    }
                    Err(e) => self.curve_tool_say(e, false),
                }
            }
            _ => self.all_naked_edges(),
        }
    }

    /// DupMeshEdge `All`: every naked and unwelded edge of the preselected meshes and of
    /// the meshes with a picked edge.
    fn all_naked_edges(&mut self) -> Changed {
        let mut ids: Vec<hd::Id> = self.selected_ids();
        ids.extend(self.mesh_session().edges.iter().map(|e| e.0));
        let meshes: Vec<_> = self
            .pickable_meshes()
            .into_iter()
            .filter(|(id, _, _)| ids.contains(id))
            .collect();
        if meshes.is_empty() {
            return self.curve_tool_say(
                "DupMeshEdge: All needs a mesh: preselect one, or pick one of its edges first"
                    .into(),
                false,
            );
        }
        let mut found = 0;
        for (id, _, f) in meshes {
            for e in mesh_edit::naked_edges(&f) {
                let s = self.mesh_session();
                if !s.edges.contains(&(id, e)) {
                    s.edges.push((id, e));
                    found += 1;
                }
            }
        }
        let n = self.mesh_session().edges.len();
        self.curve_tool_say(
            format!(
                "DupMeshEdge: All added {}; {} picked",
                count(found, "naked edge"),
                count(n, "edge")
            ),
            false,
        )
    }

    /// The picked edges as polylines (joined, broken at BreakAngle and where three or more
    /// meet) or as lines, on the mesh vertices; new objects, ONE Undo record.
    fn dup_mesh_edges(&mut self) -> Changed {
        let s = self.mesh_session();
        let (picked, lines, angle) = (s.edges.clone(), s.lines, s.break_angle);
        let meshes = self.pickable_meshes();
        let mut curves: Vec<Geometry> = Vec::new();
        for (id, v, _) in &meshes {
            let mine: Vec<[u32; 2]> = picked
                .iter()
                .filter(|(k, _)| k == id)
                .map(|(_, e)| *e)
                .collect();
            if mine.is_empty() {
                continue;
            }
            let runs = if lines {
                mine.iter().map(|e| e.to_vec()).collect()
            } else {
                mesh_edit::chain(v, &mine, angle)
            };
            for run in runs {
                let pts: Vec<P3> = run.iter().map(|&k| v[k as usize]).collect();
                curves.push(Geometry::Curve(crate::geom::polyline(&pts)));
            }
        }
        let n = curves.len();
        let base = if lines { "Line" } else { "Polyline" };
        if n == 0 {
            return self.curve_tool_end("DupMeshEdge: the picked meshes are gone".into(), false);
        }
        if let Err(e) = self.add_named(base, curves, vec![None; n]) {
            return self.curve_tool_end(format!("DupMeshEdge: {e}"), false);
        }
        let what = if lines { "line" } else { "polyline" };
        self.curve_tool_end(format!("Created {}", count(n, what)), true)
    }

    /// ExtractConnectedMeshFaces `MeasureAngle`: two faces of one mesh; the angle between
    /// their normals becomes AngleTolerance.
    fn measure_angle_click(&mut self, x: f64, y: f64) -> Changed {
        const NAME: &str = "ExtractConnectedMeshFaces";
        let Some(hit) = self.mesh_face_at(x, y) else {
            let said = format!("{NAME}: there is no mesh face under the cursor");
            return self.curve_tool_say(said, false);
        };
        let picked = self.mesh_session().measuring.as_mut().expect("measuring");
        picked.push(hit);
        if picked.len() < 2 {
            return self.mesh_ask();
        }
        let (a, b) = (picked[0], picked[1]);
        self.mesh_session().measuring = None;
        let angle = (a.0 == b.0)
            .then(|| self.pickable_meshes().into_iter().find(|m| m.0 == a.0))
            .flatten()
            .and_then(|(_, v, f)| narwhal_pure_core::mesh_extract::face_angle(&v, &f, a.1, b.1));
        let Some(angle) = angle else {
            let said = format!("{NAME}: pick two faces of one mesh that have normals");
            return self.curve_tool_say(said, false);
        };
        let s = self.mesh_session();
        s.connected.set_angle(angle);
        self.mesh_extract.connected = s.connected;
        self.curve_tool_say(format!("{NAME}: AngleTolerance={}", fmt(angle)), false)
    }

    /// BorderOnly: the outline of the faces `picked` of each mesh as polylines (`lines`: a
    /// line for each edge) through the mesh vertices; the meshes are not changed. ONE Undo
    /// record; the tool ends.
    pub(super) fn border_of_faces(
        &mut self,
        command: &str,
        picked: &[(hd::Id, Vec<usize>)],
        lines: bool,
    ) -> Changed {
        let mut curves: Vec<Geometry> = Vec::new();
        for (id, v, f) in self.pickable_meshes() {
            let take: Vec<usize> = picked
                .iter()
                .filter(|(k, _)| *k == id)
                .flat_map(|(_, i)| i.iter().copied())
                .collect();
            if take.is_empty() {
                continue;
            }
            for run in narwhal_pure_core::mesh_extract::border(&v, &f, &take) {
                let pts: Vec<P3> = run.iter().map(|&k| v[k as usize]).collect();
                if lines {
                    for w in pts.windows(2) {
                        curves.push(Geometry::Curve(crate::geom::polyline(w)));
                    }
                } else {
                    curves.push(Geometry::Curve(crate::geom::polyline(&pts)));
                }
            }
        }
        let n = curves.len();
        if n == 0 {
            return self.curve_tool_end(format!("{command}: the faces have no border"), false);
        }
        let base = if lines { "Line" } else { "Polyline" };
        if let Err(e) = self.add_named(base, curves, vec![None; n]) {
            return self.curve_tool_end(format!("{command}: {e}"), false);
        }
        let what = if lines { "line" } else { "polyline" };
        self.curve_tool_end(format!("{command}: created {}", count(n, what)), true)
    }

    /// ExtractMeshFaces: the picked faces.
    fn extract_mesh_faces(&mut self) -> Changed {
        let s = self.mesh_session();
        let copy = s.make_copy;
        let cmd = if s.kind == Kind::ExtractMeshPart {
            "ExtractMeshPart"
        } else {
            "ExtractMeshFaces"
        };
        let picked: Vec<(hd::Id, Vec<usize>)> =
            s.faces.iter().map(|&(id, i)| (id, vec![i])).collect();
        self.take_mesh_faces(cmd, &picked, copy, Vec::new())
    }

    /// The faces `picked` of each mesh as a new mesh on its source's layer; the source loses
    /// them unless `copy`. Quads stay quads. ONE Undo record; the tool ends, saying what
    /// happened and then `notes`.
    pub(super) fn take_mesh_faces(
        &mut self,
        command: &str,
        picked: &[(hd::Id, Vec<usize>)],
        copy: bool,
        notes: Vec<String>,
    ) -> Changed {
        let part = command == "ExtractMeshPart";
        let mut lines = Vec::new();
        let mut parents: Vec<(hd::Id, std::sync::Arc<[u8]>, Geometry)> = Vec::new();
        let mut new: Vec<(hd::Id, std::sync::Arc<[u8]>, Geometry)> = Vec::new();
        for (id, v, f) in self.pickable_meshes() {
            let mut take: Vec<usize> = picked
                .iter()
                .filter(|(k, _)| *k == id)
                .flat_map(|(_, i)| i.iter().copied())
                .filter(|&i| i < f.len())
                .collect();
            take.sort_unstable();
            take.dedup();
            if take.is_empty() {
                continue;
            }
            let name = self.label_of(id);
            let doc = &self.history.authority.as_ref().expect("read").doc;
            let taken: Vec<Face> = take.iter().map(|&i| f[i]).collect();
            let rest: Vec<Face> = (0..f.len())
                .filter(|i| take.binary_search(i).is_err())
                .map(|i| f[i])
                .collect();
            if rest.is_empty() && !copy && part {
                lines.push(format!(
                    "'{name}' is one piece, so it is the extracted part already; not changed"
                ));
                continue;
            }
            if rest.is_empty() && !copy {
                lines.push(format!(
                    "every face of '{name}' is picked, so it is the extracted mesh already; \
                     not changed"
                ));
                continue;
            }
            let shown = |faces: &[Face]| {
                let (v, f) = mesh_edit::compact(&v, faces);
                Geometry::Mesh {
                    vertices: v,
                    triangles: crate::app::meshcmds::drawn(&f),
                }
            };
            let out = match doc.mesh_archive_with_faces(id, &taken) {
                Ok(a) => a,
                Err(e) => {
                    lines.push(format!("'{name}': {}; not changed", e.message().trim()));
                    continue;
                }
            };
            if !copy {
                match doc.mesh_archive_with_faces(id, &rest) {
                    Ok(a) => parents.push((id, a, shown(&rest))),
                    Err(e) => {
                        lines.push(format!("'{name}': {}; not changed", e.message().trim()));
                        continue;
                    }
                }
            }
            lines.push(format!(
                "{} {} of '{name}'",
                if copy { "copied" } else { "extracted" },
                count(taken.len(), "face")
            ));
            new.push((id, out, shown(&taken)));
        }
        let lines: Vec<String> = lines
            .iter()
            .map(|l| format!("{command}: {l}"))
            .chain(notes)
            .collect();
        if new.is_empty() {
            return self.curve_tool_end(lines.join("\n"), false);
        }
        let layers: Vec<Option<hd::Id>> = new.iter().map(|n| self.layer_id_of(n.0)).collect();
        let color = |id: hd::Id| self.scene.doc.objects.iter().find(|o| o.id == id.0);
        let color = color(new[0].0).map_or([0; 4], |o| o.color);
        let names: Vec<String> = parents
            .iter()
            .filter_map(|p| self.display_name(p.0))
            .collect();
        let a = self.history.authority.as_mut().expect("read");
        a.pending_edits = parents.iter().map(|p| (p.0 .0, p.1.clone())).collect();
        a.pending_archives = new.iter().map(|n| n.1.clone()).collect();
        a.pending_attrs = layers
            .into_iter()
            .map(|layer| NewAttrs {
                layer,
                ..Default::default()
            })
            .collect();
        let shown: Vec<Geometry> = new.into_iter().map(|n| n.2).collect();
        let r = self.history.modify_and_add(
            &mut self.scene.doc,
            &names,
            |id, g| {
                if let Some(p) = parents.iter().find(|p| p.0 .0 == *id) {
                    g.clone_from(&p.2);
                }
                Ok(())
            },
            shown,
            color,
        );
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        match r {
            Ok(_) => self.curve_tool_end(lines.join("\n"), true),
            Err(e) => self.curve_tool_end(format!("{command}: {e}; nothing changed"), false),
        }
    }

    /// FillMeshHole on a picked edge: triangles on the hole whose border it is, added to
    /// the mesh (`JoinMesh=Yes`) or as a new mesh on its layer; ONE Undo record. An edge on
    /// no hole, or a hole that cannot be filled, is said and the command keeps asking.
    fn fill_mesh_hole(&mut self, id: hd::Id, e: [u32; 2]) -> Changed {
        const NAME: &str = "FillMeshHole";
        let join = self.mesh_session().join;
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((v, f)) = doc.mesh_faces(id) else {
            return self.curve_tool_say(format!("{NAME}: '{name}' cannot be read"), false);
        };
        let triangles = crate::app::meshcmds::drawn(&f);
        let new = match narwhal_pure_core::mesh_holes::fill_hole(&v, &triangles, e) {
            Ok(Some(Ok(new))) => new,
            Ok(None) => {
                // MEASURED (live): this message, and the command keeps asking.
                return self.curve_tool_say("Edge must be on boundary of mesh.".into(), false);
            }
            Ok(Some(Err(Open::Overlap))) => {
                let msg = format!(
                    "{NAME}: new faces on that border would overlap others (an outline is no \
                     hole); pick another"
                );
                return self.curve_tool_say(msg, false);
            }
            Ok(Some(Err(Open::TooLong))) => {
                let msg = format!(
                    "{NAME}: that hole has more than {} edges; not filled",
                    narwhal_pure_core::mesh_holes::MAX_EDGES
                );
                return self.curve_tool_say(msg, false);
            }
            Err(_) => {
                let msg = format!(
                    "{NAME}: the faces beside that hole disagree or share an edge with two \
                     others; try UnifyMeshNormals"
                );
                return self.curve_tool_say(msg, false);
            }
        };
        let added: Vec<Face> = new.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
        let faces: Vec<Face> = if join {
            f.iter().chain(&added).copied().collect()
        } else {
            added.clone()
        };
        let archive = match doc.mesh_archive_with_faces(id, &faces) {
            Ok(a) => a,
            Err(e) => {
                let msg = format!("{NAME}: '{name}': {}", e.message().trim());
                return self.curve_tool_end(msg, false);
            }
        };
        // MEASURED (live): filling into the mesh ends with no message. OURS: JoinMesh=No
        // says what it made, and the fill shares the rim's vertices.
        let said = if join {
            String::new()
        } else {
            format!(
                "{NAME}: filled a hole of '{name}' with {} as a new mesh",
                count(added.len(), "face")
            )
        };
        let r = if join {
            let shown = Geometry::Mesh {
                vertices: v,
                triangles: crate::app::meshcmds::drawn(&faces),
            };
            let names: Vec<String> = self.display_name(id).into_iter().collect();
            self.history.authority.as_mut().expect("read").pending_edits = vec![(id.0, archive)];
            self.history
                .modify_each(&mut self.scene.doc, &names, |_, g| {
                    g.clone_from(&shown);
                    Ok(())
                })
                .map(drop)
        } else {
            let (v, f) = mesh_edit::compact(&v, &faces);
            let shown = Geometry::Mesh {
                vertices: v,
                triangles: crate::app::meshcmds::drawn(&f),
            };
            let layer = self.layer_id_of(id);
            let color = self.scene.doc.objects.iter().find(|o| o.id == id.0);
            let color = color.map_or([0; 4], |o| o.color);
            let a = self.history.authority.as_mut().expect("read");
            a.pending_archives = vec![archive].into();
            a.pending_attrs = vec![NewAttrs {
                layer,
                ..Default::default()
            }]
            .into();
            self.history
                .replace(&mut self.scene.doc, &[], vec![shown], color)
                .map(drop)
        };
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        match r {
            Ok(()) => self.curve_tool_end(said, true),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    /// SwapMeshEdge on a picked edge: the other diagonal of its two triangles, as ONE Undo
    /// record; the command ends.
    fn swap_mesh_edge(&mut self, id: hd::Id, e: [u32; 2]) -> Changed {
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((v, f)) = doc.mesh_faces(id) else {
            return self.curve_tool_say(format!("SwapMeshEdge: '{name}' cannot be read"), false);
        };
        let swapped = match mesh_edit::swap_edge(&v, &f, e[0], e[1]) {
            Ok(s) => s,
            Err(why) => {
                let why = match why {
                    SwapRefused::NotShared => "the edge is not shared by two faces",
                    SwapRefused::Quad => "one of its faces is a quad; only triangles swap",
                    SwapRefused::Duplicate => "the other diagonal is an edge already",
                    SwapRefused::Folds => {
                        "the two triangles do not form a convex quad; swapping would fold them"
                    }
                };
                return self.curve_tool_say(format!("SwapMeshEdge: {why}; pick another"), false);
            }
        };
        let archive = match doc.mesh_archive_with_faces(id, &swapped) {
            Ok(a) => a,
            Err(e) => {
                let msg = format!("SwapMeshEdge: '{name}': {}", e.message().trim());
                return self.curve_tool_end(msg, false);
            }
        };
        let shown = Geometry::Mesh {
            vertices: v,
            triangles: crate::app::meshcmds::drawn(&swapped),
        };
        let names: Vec<String> = self.display_name(id).into_iter().collect();
        self.history.authority.as_mut().expect("read").pending_edits = vec![(id.0, archive)];
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |_, g| {
                g.clone_from(&shown);
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        self.scene.rebuild();
        match r {
            Ok(_) => {
                self.curve_tool_end(format!("SwapMeshEdge: swapped an edge of '{name}'"), true)
            }
            Err(e) => self.curve_tool_end(format!("SwapMeshEdge: {e}; nothing changed"), false),
        }
    }

    /// The mesh vertex drawn nearest to window pixel (x, y), within the curve pick radius
    /// (#1594). OURS: only vertices some face uses.
    fn mesh_vertex_at(&self, x: f64, y: f64) -> Option<(hd::Id, u32)> {
        let cam = self.view_camera(x, y)?;
        let mut best: Option<(f64, hd::Id, u32)> = None;
        for (id, v, f) in self.pickable_meshes() {
            let mut used: Vec<u32> = f.iter().flatten().copied().collect();
            used.sort_unstable();
            used.dedup();
            for k in used {
                let Some((sx, sy)) = crate::snap::project(cam, v[k as usize]) else {
                    continue;
                };
                let d = (sx - x).hypot(sy - y);
                if d <= crate::pick::CURVE_PICK_PX && best.is_none_or(|b| d < b.0) {
                    best = Some((d, id, k));
                }
            }
        }
        best.map(|(_, id, k)| (id, k))
    }

    /// CollapseMeshVertex (#1594): vertex `k` merges into the vertex at the other end of its
    /// shortest edge.
    fn collapse_mesh_vertex(&mut self, id: hd::Id, k: u32) -> Changed {
        const NAME: &str = "CollapseMeshVertex";
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((v, f)) = doc.mesh_faces(id) else {
            let name = self.label_of(id);
            return self.curve_tool_say(format!("{NAME}: '{name}' cannot be read"), false);
        };
        match mesh_edit::nearest_neighbour(&v, &f, k) {
            Some(to) => self.collapse_mesh(NAME, id, k, to),
            None => self.curve_tool_say(
                format!("{NAME}: the vertex has no edge; pick another"),
                false,
            ),
        }
    }

    /// CollapseMeshEdge (#1595): the edge's two ends become the one nearer the pick.
    /// OURS: that end stays where it is (collapsing to the midpoint is not implemented yet).
    fn collapse_mesh_edge(&mut self, id: hd::Id, e: [u32; 2], x: f64, y: f64) -> Changed {
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((v, _)) = doc.mesh_faces(id) else {
            let name = self.label_of(id);
            return self
                .curve_tool_say(format!("CollapseMeshEdge: '{name}' cannot be read"), false);
        };
        let away = |k: u32| {
            self.view_camera(x, y)
                .and_then(|cam| crate::snap::project(cam, v[k as usize]))
                .map_or(f64::INFINITY, |(sx, sy)| (sx - x).hypot(sy - y))
        };
        let (keep, gone) = if away(e[1]) < away(e[0]) {
            (e[1], e[0])
        } else {
            (e[0], e[1])
        };
        self.collapse_mesh("CollapseMeshEdge", id, gone, keep)
    }

    /// Vertex `from` merged into `to` as ONE Undo record; the command ends. A refusal says
    /// why and keeps asking.
    fn collapse_mesh(&mut self, name: &str, id: hd::Id, from: u32, to: u32) -> Changed {
        let label = self.label_of(id);
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((v, f)) = doc.mesh_faces(id) else {
            return self.curve_tool_say(format!("{name}: '{label}' cannot be read"), false);
        };
        let faces = match mesh_edit::collapse(&f, from, to) {
            Ok(faces) => faces,
            Err(why) => {
                let why = match why {
                    CollapseRefused::NotAnEdge => "the two vertices share no edge",
                    CollapseRefused::NonManifold => "it would leave three faces on one edge",
                    CollapseRefused::NoFaceLeft => "it would leave the mesh no face",
                };
                return self.curve_tool_say(format!("{name}: {why}; pick another"), false);
            }
        };
        let archive = match doc.mesh_archive_with_faces(id, &faces) {
            Ok(a) => a,
            Err(e) => {
                let msg = format!("{name}: '{label}': {}", e.message().trim());
                return self.curve_tool_end(msg, false);
            }
        };
        // The stored mesh drops the vertex no face uses; the drawn one does too.
        let (vertices, drawn) = mesh_edit::compact(&v, &faces);
        let shown = Geometry::Mesh {
            vertices,
            triangles: crate::app::meshcmds::drawn(&drawn),
        };
        let removed = f.len() - faces.len();
        let names: Vec<String> = self.display_name(id).into_iter().collect();
        self.history.authority.as_mut().expect("read").pending_edits = vec![(id.0, archive)];
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |_, g| {
                g.clone_from(&shown);
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        self.scene.rebuild();
        match r {
            Ok(_) => self.curve_tool_end(
                format!(
                    "{name}: collapsed a vertex of '{label}'; {} removed",
                    count(removed, "face")
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("{name}: {e}; nothing changed"), false),
        }
    }

    /// The picked edges and the outlines of the picked faces, drawn while the command runs.
    pub(super) fn mesh_pick_wires(&self) -> Vec<Vec<P3>> {
        let Some(s) = self.crv_tool.as_ref().and_then(|r| r.mesh.as_deref()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, v, f) in self.pickable_meshes() {
            for (_, e) in s.split.iter().filter(|(k, _)| *k == id) {
                out.push(vec![v[e[0] as usize], v[e[1] as usize]]);
            }
            for (_, e) in s.edges.iter().filter(|(k, _)| *k == id) {
                out.push(vec![v[e[0] as usize], v[e[1] as usize]]);
            }
            for (_, i) in s.faces.iter().filter(|(k, _)| *k == id) {
                if let Some(face) = f.get(*i) {
                    let mut ring: Vec<P3> = mesh_edit::corners(face)
                        .iter()
                        .map(|&k| v[k as usize])
                        .collect();
                    ring.push(ring[0]);
                    out.push(ring);
                }
            }
        }
        out
    }
}

/// Where SplitMeshEdge cuts its edge: the point of the edge nearest a typed point, or
/// nearest the cursor's ray.
#[derive(Clone, Copy, Debug)]
enum SplitAt {
    Point(P3),
    Ray(P3, P3),
}

/// OURS: a split closer to an end than this fraction of the edge is refused.
const SPLIT_END: f64 = 1e-6;

/// The parameter `t` of the point of segment `a`-`b` nearest `at` (unclamped): `(1 - t) a
/// + t b`.
fn split_parameter(a: P3, b: P3, at: SplitAt) -> Option<f64> {
    let sub = |p: P3, q: P3| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let dot = |p: P3, q: P3| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let e = sub(b, a);
    let ee = dot(e, e);
    if ee <= 0.0 {
        return None;
    }
    let t = match at {
        SplitAt::Point(p) => dot(sub(p, a), e) / ee,
        SplitAt::Ray(o, d) => {
            // Closest points of the edge's line and the ray's line.
            let (dd, ed, w) = (dot(d, d), dot(e, d), sub(a, o));
            let den = ee * dd - ed * ed;
            if den.abs() <= 1e-12 * ee * dd {
                return None;
            }
            (ed * dot(w, d) - dd * dot(w, e)) / den
        }
    };
    t.is_finite().then_some(t)
}

impl App {
    /// SplitMeshEdge: a vertex on the picked edge at `at`, every face using the edge cut
    /// through it, as ONE Undo record; the command asks for the next edge.
    fn split_mesh_edge_at(&mut self, id: hd::Id, e: [u32; 2], at: SplitAt) -> Changed {
        const CMD: &str = "SplitMeshEdge";
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((mut v, f)) = doc.mesh_faces(id) else {
            self.mesh_session().split = None;
            return self.curve_tool_say(format!("{CMD}: '{name}' cannot be read"), false);
        };
        let (Some(&a), Some(&b)) = (v.get(e[0] as usize), v.get(e[1] as usize)) else {
            self.mesh_session().split = None;
            return self.curve_tool_say(format!("{CMD}: the edge is gone; pick another"), false);
        };
        let t = match split_parameter(a, b, at) {
            Some(t) if t > SPLIT_END && t < 1.0 - SPLIT_END => t,
            _ => {
                return self.curve_tool_say(
                    format!("{CMD}: the location is not inside the edge; pick another"),
                    false,
                )
            }
        };
        let m = v.len() as u32;
        let Some(faces) = mesh_edit::split_edge(&f, e[0], e[1], m) else {
            self.mesh_session().split = None;
            return self.curve_tool_say(format!("{CMD}: no face uses that edge"), false);
        };
        let archive = match doc.mesh_archive_with_edge_vertex(id, e, t, &faces) {
            Ok(x) => x,
            Err(err) => {
                self.mesh_session().split = None;
                let msg = format!("{CMD}: '{name}': {}; not changed", err.message().trim());
                return self.curve_tool_say(msg, false);
            }
        };
        v.push([0, 1, 2].map(|k| (1.0 - t) * a[k] + t * b[k]));
        let shown = Geometry::Mesh {
            vertices: v,
            triangles: crate::app::meshcmds::drawn(&faces),
        };
        let names: Vec<String> = self.display_name(id).into_iter().collect();
        self.history.authority.as_mut().expect("read").pending_edits = vec![(id.0, archive)];
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |_, g| {
                g.clone_from(&shown);
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        self.scene.rebuild();
        self.mesh_session().split = None;
        match r {
            Ok(_) => self.curve_tool_say(format!("{CMD}: split an edge of '{name}'"), true),
            Err(err) => self.curve_tool_end(format!("{CMD}: {err}; nothing changed"), false),
        }
    }
}

impl App {
    /// ExtrudeMesh (B38.22): a click picks the face under the cursor or, off every face,
    /// the boundary edge nearest it (EdgeLoop: the edge's whole loop). Picked again drops
    /// it. OURS: the parts come from one mesh.
    fn extrude_mesh_click(&mut self, x: f64, y: f64) -> Changed {
        use crate::app::mesh_extrude::{edge_loop, is_naked};
        let face = self.mesh_face_at(x, y);
        let edge = self.mesh_edge_at(x, y);
        let meshes = self.pickable_meshes();
        let faces_of = |id: hd::Id| meshes.iter().find(|m| m.0 == id).map(|m| m.2.clone());
        // An edge on the boundary wins over the face it lies on.
        let naked = edge.filter(|(id, e)| faces_of(*id).is_some_and(|f| is_naked(&f, *e)));
        let s = self.mesh_session();
        let owner = s
            .faces
            .first()
            .map(|f| f.0)
            .or(s.edges.first().map(|e| e.0));
        let picked_id = naked.map(|e| e.0).or(face.map(|f| f.0));
        let Some(id) = picked_id else {
            return self.curve_tool_say(
                "ExtrudeMesh: there is no mesh face or boundary edge under the cursor".into(),
                false,
            );
        };
        if owner.is_some_and(|o| o != id) {
            return self.curve_tool_say(
                "ExtrudeMesh: pick faces and edges of one mesh at a time".into(),
                false,
            );
        }
        let s = self.mesh_session();
        if let Some((id, e)) = naked {
            let looped = std::mem::take(&mut s.edge_loop);
            let all = if looped {
                edge_loop(&faces_of(id).unwrap_or_default(), e)
            } else {
                vec![e]
            };
            for e in all {
                match s.edges.iter().position(|p| *p == (id, e)) {
                    Some(k) if !looped => {
                        s.edges.remove(k);
                    }
                    Some(_) => {}
                    None => s.edges.push((id, e)),
                }
            }
        } else if let Some(hit) = face {
            match s.faces.iter().position(|f| *f == hit) {
                Some(k) => {
                    s.faces.remove(k);
                }
                None => s.faces.push(hit),
            }
        }
        let (nf, ne) = (s.faces.len(), s.edges.len());
        self.curve_tool_say(
            format!("{} and {} picked", count(nf, "face"), count(ne, "edge")),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::Geometry;
    use crate::snap;
    use narwhal_host_document as hd;
    use narwhal_pure_core::mesh_edit::{edges, Face};

    pub(super) const CORNERS: [[f64; 3]; 8] = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 3., 0.],
        [0., 3., 0.],
        [0., 0., 4.],
        [2., 0., 4.],
        [2., 3., 4.],
        [0., 3., 4.],
    ];
    /// A box with its normals outward; face 1 is the top quad.
    pub(super) const FACES: [Face; 8] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 7],
        [2, 7, 6, 6],
        [3, 0, 4, 4],
        [3, 4, 7, 7],
    ];

    pub(super) fn add(a: &mut App, vertices: &[[f64; 3]], faces: &[Face]) -> hd::Id {
        a.ensure_authority().unwrap();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(vertices, faces).unwrap());
        let g = Geometry::Mesh {
            vertices: vertices.to_vec(),
            triangles: crate::app::meshcmds::drawn(faces),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    pub(super) fn stored(a: &App, id: hd::Id) -> (Vec<[f64; 3]>, Vec<Face>) {
        a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .mesh_faces(id)
            .unwrap()
    }

    pub(super) fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    pub(super) fn click_at(a: &mut App, p: [f64; 3]) {
        let (x, y) = snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    }

    fn curves(a: &App) -> Vec<Vec<[f64; 3]>> {
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(
                    c.cvs
                        .chunks(4)
                        .map(|q| [q[0] / q[3], q[1] / q[3], q[2] / q[3]])
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    /// #1387: one picked edge is one segment on its two vertices; one Undo removes it.
    #[test]
    fn dup_mesh_edge_copies_a_picked_edge_as_one_segment() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        add(&mut a, &CORNERS, &FACES);
        a.scene.selected.clear();
        typed(&mut a, "DupMeshEdge\n");
        assert_eq!(
            a.prompt(),
            "Select mesh edges to duplicate. Press Enter when done ( BreakAngle=20  All  \
             Output=Polylines ):"
        );
        // Far from every edge on screen: nothing is picked.
        let before = a.hud.cmd.transcript().len();
        let (x, y) = snap::project(a.scene.camera(), CORNERS[0]).unwrap();
        a.click(x - 20.0, y + 20.0);
        assert_eq!(a.hud.cmd.transcript().len(), before, "{}", last(&a));
        // The top front edge, 4 to 5.
        click_at(&mut a, [1.0, 0.0, 4.0]);
        assert_eq!(last(&a), "1 edge picked");
        typed(&mut a, "\n");
        assert_eq!(last(&a), "Created 1 polyline");
        assert_eq!(curves(&a), vec![vec![CORNERS[4], CORNERS[5]]]);
        typed(&mut a, "Undo\n");
        assert!(curves(&a).is_empty());
    }

    /// #1387 `All`: an open box's naked rim is one closed loop of four segments when the
    /// corners turn less than BreakAngle, four lines at the default 20 degrees.
    #[test]
    fn dup_mesh_edge_all_on_an_open_box() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        add(&mut a, &CORNERS, &FACES[1..]);
        a.scene.selected = vec![0];
        typed(&mut a, "DupMeshEdge\nBreakAngle=90\nAll\n");
        assert_eq!(
            last(&a),
            "DupMeshEdge: All added 4 naked edges; 4 edges picked"
        );
        typed(&mut a, "\n");
        let c = curves(&a);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(
            (c[0].len(), c[0].first(), c[0].first() == c[0].last()),
            (5, Some(&c[0][0]), true)
        );
        for p in &c[0] {
            assert_eq!(p[2], 0.0);
        }
        let mut b = app();
        add(&mut b, &CORNERS, &FACES[1..]);
        b.scene.selected = vec![0];
        typed(&mut b, "DupMeshEdge\nAll\nOutput=Lines\n\n");
        assert_eq!(last(&b), "Created 4 lines");
        // A closed box has no naked edge.
        let mut c = app();
        add(&mut c, &CORNERS, &FACES);
        c.scene.selected = vec![0];
        typed(&mut c, "DupMeshEdge\nAll\n");
        assert_eq!(
            last(&c),
            "DupMeshEdge: All added 0 naked edges; 0 edges picked"
        );
    }

    /// #1389: the picked top quad becomes a mesh of its own (one quad, four vertices); the
    /// box keeps seven faces; one Undo restores the box. MakeCopy keeps all eight.
    #[test]
    fn extract_mesh_faces_moves_or_copies_the_picked_face() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        for copy in [false, true] {
            let mut a = app();
            let id = add(&mut a, &CORNERS, &FACES);
            // A wide square under the box: the ray meets the box's top first.
            let s = 100.0;
            let below = [
                [-s, -s, -10.0],
                [s, -s, -10.0],
                [s, s, -10.0],
                [-s, s, -10.0],
            ];
            let ground = [[0, 1, 2, 2], [0, 2, 3, 3]];
            let other = add(&mut a, &below, &ground);
            a.scene.selected.clear();
            typed(&mut a, "ExtractMeshFaces\n");
            if copy {
                typed(&mut a, "MakeCopy=Yes\n");
            }
            click_at(&mut a, [1.0, 1.5, 4.0]);
            assert_eq!(last(&a), "1 face picked");
            typed(&mut a, "\n");
            assert!(last(&a).contains("1 face of"), "{}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), 3);
            assert_eq!(
                stored(&a, other).1,
                ground.to_vec(),
                "the square below is not picked"
            );
            let new = hd::Id(a.scene.doc.objects[2].id);
            let (v, f) = stored(&a, new);
            assert_eq!(f, vec![[0, 1, 2, 3]], "the quad stays a quad");
            assert_eq!(v, CORNERS[4..].to_vec());
            let kept = stored(&a, id).1;
            if copy {
                assert_eq!(kept, FACES.to_vec());
            } else {
                assert_eq!(kept.len(), 7);
                assert!(!kept.contains(&[4, 5, 6, 7]));
            }
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 2);
            assert_eq!(stored(&a, id).1, FACES.to_vec());
        }
    }

    /// #1671: a mesh of two separate boxes, 12 triangles each: one pick on the first box
    /// leaves two meshes of 12 triangles, the extracted one on the exact corners; one Undo
    /// restores the single mesh. DeleteInput=No copies the part; a one-piece mesh is refused.
    #[test]
    fn extract_mesh_part_separates_the_picked_piece() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let quads = [
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ];
        let tris = |o: u32| -> Vec<Face> {
            quads
                .iter()
                .flat_map(|q: &[u32; 4]| {
                    [
                        [q[0] + o, q[1] + o, q[2] + o, q[2] + o],
                        [q[0] + o, q[2] + o, q[3] + o, q[3] + o],
                    ]
                })
                .collect()
        };
        let mut v = CORNERS.to_vec();
        v.extend(CORNERS.iter().map(|p| [p[0] + 10.0, p[1], p[2]]));
        let mut f = tris(0);
        f.extend(tris(8));
        for delete in [true, false] {
            let mut a = app();
            let id = add(&mut a, &v, &f);
            a.scene.selected.clear();
            typed(&mut a, "ExtractMeshPart\n");
            assert_eq!(
                a.prompt(),
                "Select a mesh face of the part to extract ( MakeCopy=No  BorderOnly=No  \
                 ExtractWholeDisjointParts=No  ExtractToNonManifoldEdges=No ):"
            );
            if !delete {
                typed(&mut a, "MakeCopy=Yes\n");
            }
            click_at(&mut a, [1.0, 1.5, 4.0]);
            assert!(last(&a).starts_with("ExtractMeshPart: "), "{}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), 2);
            let new = hd::Id(a.scene.doc.objects[1].id);
            let (nv, nf) = stored(&a, new);
            assert_eq!(nf.len(), 12);
            assert!(nv.iter().all(|p| CORNERS.contains(p)), "{nv:?}");
            let kept = stored(&a, id);
            if delete {
                assert_eq!(kept.1.len(), 12);
                assert!(kept
                    .1
                    .iter()
                    .all(|q| q.iter().all(|&k| kept.0[k as usize][0] >= 10.0)));
            } else {
                assert_eq!(kept.1, f);
            }
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 1);
            assert_eq!(stored(&a, id).1, f);
        }
        let mut b = app();
        add(&mut b, &CORNERS, &FACES);
        typed(&mut b, "ExtractMeshPart\n");
        click_at(&mut b, [1.0, 1.5, 4.0]);
        assert!(
            last(&b).ends_with("is one piece, so it is the extracted part already; not changed"),
            "{}",
            last(&b)
        );
        assert_eq!(b.scene.doc.objects.len(), 1);
    }

    /// #1392: the diagonal of a square's two triangles flips; area and facing stay; a
    /// boundary edge is refused and the command keeps asking.
    #[test]
    fn swap_mesh_edge_flips_the_shared_diagonal() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let square = [[0., 0., 0.], [4., 0., 0.], [4., 4., 0.], [0., 4., 0.]];
        let id = add(&mut a, &square, &[[0, 1, 2, 2], [0, 2, 3, 3]]);
        a.scene.selected.clear();
        typed(&mut a, "SwapMeshEdge\n");
        click_at(&mut a, [2.0, 0.0, 0.0]);
        assert_eq!(
            last(&a),
            "SwapMeshEdge: the edge is not shared by two faces; pick another"
        );
        assert_eq!(a.prompt(), "Select mesh edge to swap:");
        click_at(&mut a, [1.0, 1.0, 0.0]);
        assert!(
            last(&a).starts_with("SwapMeshEdge: swapped an edge of"),
            "{}",
            last(&a)
        );
        let (v, f) = stored(&a, id);
        assert_eq!(v, square.to_vec());
        let e = edges(&f);
        assert!(e.contains_key(&[1, 3]) && !e.contains_key(&[0, 2]), "{f:?}");
        for face in &f {
            let p = |k: u32| v[k as usize];
            let (u, w) = (
                [p(face[1])[0] - p(face[0])[0], p(face[1])[1] - p(face[0])[1]],
                [p(face[2])[0] - p(face[0])[0], p(face[2])[1] - p(face[0])[1]],
            );
            assert!(u[0] * w[1] - u[1] * w[0] > 0.0, "{face:?} faces down");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id).1, vec![[0, 1, 2, 2], [0, 2, 3, 3]]);
    }

    /// A 3 by 3 plate of quads without its middle one.
    fn plate() -> (Vec<[f64; 3]>, Vec<Face>) {
        let v = (0..16)
            .map(|i| [(i % 4) as f64, (i / 4) as f64, 0.0])
            .collect();
        let f = [0, 1, 2, 4, 6, 8, 9, 10]
            .map(|i| [i, i + 1, i + 5, i + 4])
            .to_vec();
        (v, f)
    }

    /// FillMeshHole: the picked hole edge fills that hole with two triangles in the mesh;
    /// an inner edge and the outline are refused and it keeps asking; one Undo; with
    /// JoinMesh=No the faces are a new mesh and the plate stays.
    #[test]
    fn fill_mesh_hole_fills_the_picked_hole_only() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let (v, f) = plate();
        let id = add(&mut a, &v, &f);
        a.scene.selected.clear();
        typed(&mut a, "FillMeshHole\n");
        assert_eq!(
            a.prompt(),
            "Select mesh edge on hole boundary ( JoinMesh=Yes ):"
        );
        click_at(&mut a, [0.5, 1.0, 0.0]);
        assert_eq!(last(&a), "Edge must be on boundary of mesh.");
        assert!(a.crv_tool.is_some(), "it keeps asking");
        click_at(&mut a, [1.5, 0.0, 0.0]);
        assert!(last(&a).contains("would overlap others"), "{}", last(&a));
        assert_eq!(stored(&a, id).1, f);
        let said = a.hud.cmd.transcript().len();
        click_at(&mut a, [1.0, 1.5, 0.0]);
        assert!(
            a.hud.cmd.transcript()[said..]
                .iter()
                .all(|l| !l.starts_with("FillMeshHole")),
            "no message: {:?}",
            &a.hud.cmd.transcript()[said..]
        );
        let (sv, sf) = stored(&a, id);
        assert_eq!((sv.len(), sf.len()), (16, 10));
        let mut area = 0.0;
        for t in &sf[8..] {
            assert_eq!(t[2], t[3], "a triangle");
            let p = |k: usize| sv[t[k] as usize];
            assert!(t[..3].iter().all(|&k| {
                let q = sv[k as usize];
                (1.0..=2.0).contains(&q[0]) && (1.0..=2.0).contains(&q[1])
            }));
            let (u, w) = (
                [p(1)[0] - p(0)[0], p(1)[1] - p(0)[1]],
                [p(2)[0] - p(0)[0], p(2)[1] - p(0)[1]],
            );
            let z = u[0] * w[1] - u[1] * w[0];
            assert!(z > 0.0, "{t:?} faces as the plate does");
            area += z / 2.0;
        }
        assert_eq!(area, 1.0);
        assert!(a.crv_tool.is_none(), "one hole, then done");
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id).1, f);
        let objects = a.scene.doc.objects.len();
        typed(&mut a, "FillMeshHole\n");
        typed(&mut a, "JoinMesh=No\n");
        click_at(&mut a, [2.0, 1.5, 0.0]);
        assert!(
            last(&a).ends_with("with 2 faces as a new mesh"),
            "{}",
            last(&a)
        );
        assert_eq!(stored(&a, id).1, f, "the plate stays");
        assert_eq!(a.scene.doc.objects.len(), objects + 1);
        let new = hd::Id(a.scene.doc.objects.last().unwrap().id);
        let (nv, nf) = stored(&a, new);
        assert_eq!((nv.len(), nf.len()), (4, 2));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), objects);
    }

    /// #1592: a split goes on the picked edge at the typed or clicked location; both
    /// faces of a shared edge are cut, one of a boundary edge; each split is ONE Undo
    /// record; an end of the edge is refused and the command keeps asking.
    #[test]
    fn split_mesh_edge_cuts_the_faces_through_a_new_vertex() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let square = [[0., 0., 0.], [4., 0., 0.], [4., 4., 0.], [0., 4., 0.]];
        let faces = vec![[0, 1, 2, 2], [0, 2, 3, 3]];
        let id = add(&mut a, &square, &faces);
        a.scene.selected.clear();
        typed(&mut a, "SplitMeshEdge\n");
        assert_eq!(
            a.prompt(),
            "Select mesh edge to split. Press Enter when done:"
        );
        click_at(&mut a, [1.0, 1.0, 0.0]);
        assert_eq!(a.prompt(), "Location of the split on the edge:");
        typed(&mut a, "0,0,0\n");
        assert!(last(&a).contains("not inside the edge"), "{}", last(&a));
        typed(&mut a, "3,3,0\n");
        assert!(
            last(&a).starts_with("SplitMeshEdge: split an edge of"),
            "{}",
            last(&a)
        );
        let (v, f) = stored(&a, id);
        assert_eq!(v.len(), 5);
        assert!(
            (0..3).all(|k| (v[4][k] - [3.0, 3.0, 0.0][k]).abs() < 1e-6),
            "{v:?}"
        );
        assert_eq!(f.len(), 4);
        let e = edges(&f);
        assert!(!e.contains_key(&[0, 2]) && e[&[0, 4]].len() == 2 && e[&[2, 4]].len() == 2);
        // Every new face still faces up (the winding is kept).
        for face in &f {
            let p = |k: u32| v[k as usize];
            let (u, w) = (
                [p(face[1])[0] - p(face[0])[0], p(face[1])[1] - p(face[0])[1]],
                [p(face[2])[0] - p(face[0])[0], p(face[2])[1] - p(face[0])[1]],
            );
            assert!(u[0] * w[1] - u[1] * w[0] > 0.0, "{face:?} faces down");
        }
        // The command goes on: a boundary edge split by a click on it.
        assert_eq!(
            a.prompt(),
            "Select mesh edge to split. Press Enter when done:"
        );
        click_at(&mut a, [2.0, 0.0, 0.0]);
        click_at(&mut a, [2.0, 0.0, 0.0]);
        let (v, f) = stored(&a, id);
        assert_eq!((v.len(), f.len()), (6, 5), "{}", last(&a));
        assert!(
            (v[5][0] - 2.0).abs() < 1e-6 && v[5][1].abs() < 1e-6,
            "{v:?}"
        );
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        // One Undo per split.
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id).1.len(), 4);
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id), (square.to_vec(), faces));
    }

    /// #1594: the centre of a 2 x 2 quad grid merges into its nearest neighbour; no vertex
    /// moves, one goes, two quads become triangles; one Undo restores the grid. A lone
    /// triangle's vertex is refused and the command keeps asking.
    #[test]
    fn collapse_mesh_vertex_merges_into_the_nearest_neighbour() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        // The centre (4) is nearest to vertex 1 (0.5 away; the others are 1 away).
        let v: Vec<[f64; 3]> = (0..9)
            .map(|k| [(k % 3) as f64, (k / 3) as f64, 0.0])
            .map(|p| if p == [1., 0., 0.] { [1., 0.5, 0.] } else { p })
            .collect();
        let grid: Vec<Face> = vec![[0, 1, 4, 3], [1, 2, 5, 4], [3, 4, 7, 6], [4, 5, 8, 7]];
        let id = add(&mut a, &v, &grid);
        a.scene.selected.clear();
        typed(&mut a, "CollapseMeshVertex\n");
        assert_eq!(a.prompt(), "Select mesh vertex to collapse:");
        let steps = a.history.authority.as_ref().unwrap().doc.undo_count();
        click_at(&mut a, v[4]);
        let said = last(&a);
        assert!(
            said.starts_with("CollapseMeshVertex: collapsed a vertex of '")
                && said.ends_with("'; 0 faces removed"),
            "{said}"
        );
        let (nv, nf) = stored(&a, id);
        let mut want = v.clone();
        want.remove(4);
        assert_eq!(nv, want, "no vertex moves");
        // Into vertex 1 (the nearest), the indices past 4 one lower.
        assert_eq!(
            nf,
            vec![[0, 1, 3, 3], [1, 2, 4, 4], [3, 1, 6, 5], [1, 4, 7, 6]]
        );
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            steps + 1
        );
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id), (v, grid));

        let mut b = app();
        let tri = [[0., 0., 0.], [4., 0., 0.], [0., 4., 0.]];
        add(&mut b, &tri, &[[0, 1, 2, 2]]);
        b.scene.selected.clear();
        typed(&mut b, "CollapseMeshVertex\n");
        click_at(&mut b, tri[0]);
        assert_eq!(
            last(&b),
            "CollapseMeshVertex: it would leave the mesh no face; pick another"
        );
        assert_eq!(b.prompt(), "Select mesh vertex to collapse:");
    }

    /// #1595: a boundary edge of two triangles collapses into its end nearer the pick; the
    /// triangle on it goes; one Undo restores the pair.
    #[test]
    fn collapse_mesh_edge_keeps_the_end_nearer_the_pick() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let square = [[0., 0., 0.], [4., 0., 0.], [4., 4., 0.], [0., 4., 0.]];
        let pair: Vec<Face> = vec![[0, 1, 2, 2], [0, 2, 3, 3]];
        for (at, kept) in [([3.0, 0.0, 0.0], 1), ([1.0, 0.0, 0.0], 0)] {
            let mut a = app();
            let id = add(&mut a, &square, &pair);
            a.scene.selected.clear();
            typed(&mut a, "CollapseMeshEdge\n");
            assert_eq!(a.prompt(), "Select mesh edge to collapse:");
            click_at(&mut a, at);
            let said = last(&a);
            assert!(
                said.starts_with("CollapseMeshEdge: collapsed a vertex of '")
                    && said.ends_with("'; 1 face removed"),
                "{said}"
            );
            let (v, f) = stored(&a, id);
            assert_eq!(f.len(), 1);
            assert!(v.contains(&square[kept]), "{v:?}");
            assert!(!v.contains(&square[1 - kept]), "{v:?}");
            typed(&mut a, "Undo\n");
            assert_eq!(stored(&a, id), (square.to_vec(), pair.clone()));
        }
    }
}
