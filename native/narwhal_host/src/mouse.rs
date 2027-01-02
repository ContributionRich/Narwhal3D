// SPDX-License-Identifier: GPL-3.0-or-later
//! Mouse selection: feeds what the viewport draws to `host_select` (window /
//! crossing rectangles, #1031 press-is-a-pick, the "Choose object" menu, Shift add /
//! Ctrl remove, groups). Reads display data only; never edits the document.

use crate::camera::Camera;
use crate::document::Geometry;
use crate::pick_index::{Bounds, Window};
use crate::Scene;
use narwhal_host_select as hs;

/// The pane a camera draws into, as `host_select` sees it.
pub fn view(cam: &Camera) -> hs::View {
    hs::View {
        matrix: cam.view_projection(),
        x0: cam.x0,
        y0: cam.y0,
        width: cam.width,
        height: cam.height,
    }
}

/// A short row label for the "Choose object" menu (OURS: the kind, then the index).
pub fn label(g: &Geometry, k: usize) -> String {
    let kind = match g {
        Geometry::Curve(_) => "Curve",
        Geometry::Brep { faces, .. } if faces.len() == 1 => "Surface",
        Geometry::Brep { .. } => "Polysurface",
        Geometry::Mesh { .. } => "Mesh",
        Geometry::SubD(_) => "SubD",
        Geometry::Point(_) => "Point",
        Geometry::Points(_) => "Point cloud",
        Geometry::Solid(_) => "Solid",
        Geometry::Instance(_) => "Block instance",
        Geometry::Annotation { .. } => "Annotation",
    };
    format!("{kind} {}", k + 1)
}

/// What a gesture needs of the scene. Pixels are window pixels, y down.
#[derive(Clone, Copy)]
pub enum Gesture<'a> {
    /// Everything, sub-objects included.
    Whole,
    /// A click at a pixel; `true`: on sub-objects (Ctrl+Shift).
    Click(&'a Camera, [f64; 2], bool),
    /// A rectangle between two pixels.
    Rectangle(&'a Camera, [f64; 2], [f64; 2], hs::DragMode),
}

/// How much of one object goes into the scene.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Nothing,
    /// Its box's two extreme corners, where they give the same answer as its display.
    Box(Bounds),
    All,
}

impl Shown {
    fn corners(&self) -> Vec<[f64; 3]> {
        match self {
            Self::Box(b) => vec![b.lo, b.hi],
            _ => Vec::new(),
        }
    }
}

/// Every drawn object as a selectable one, ids = object index. `hidden[k]` objects are
/// neither drawn nor picked; `groups[k]` is the object's document group.
pub fn scene(s: &Scene, wireframe: bool, groups: &[Option<u64>]) -> hs::Scene {
    scene_for(s, wireframe, groups, Gesture::Whole)
}

/// [`scene`] with only what `gesture` needs (the same hits as from the whole scene).
/// Every object keeps its row, since ids and groups are by position, but one drawing
/// nothing near the gesture gets no display data and no parts: it is neither hit nor in
/// front of a hit.
pub fn scene_for(
    s: &Scene,
    wireframe: bool,
    groups: &[Option<u64>],
    gesture: Gesture,
) -> hs::Scene {
    // The widest aperture, and OURS 4 pixels for parts sampled apart from the view's own
    // mesh and wires.
    const MARGIN: f64 = hs::SUBOBJECT_PICK_PX + 4.0;
    let (near, rectangle, parts) = match gesture {
        Gesture::Whole => (None, None, true),
        Gesture::Click(c, at, parts) => (Some(Window::new(c, at, at, MARGIN)), None, parts),
        Gesture::Rectangle(c, a, b, mode) => (
            Some(Window::new(c, a, b, 0.0)),
            Some((Window::inside(c, a, b), mode)),
            false,
        ),
    };
    let (lines, faces) = (s.wires.boxes(), s.shaded.boxes());
    let shown: Vec<Shown> = (0..s.doc.objects.len())
        .map(|k| {
            let (Some(near), Some(lines), Some(faces)) = (&near, lines, faces) else {
                return Shown::All;
            };
            let mut all = Bounds::EMPTY;
            match &s.doc.objects[k].geometry {
                Geometry::Point(p) => all.add(*p),
                Geometry::Points(ps) => ps.iter().for_each(|p| all.add(*p)),
                Geometry::Annotation {
                    text: Some((at, _)),
                    ..
                } => all.add(*at),
                _ => {}
            }
            let boxes = [lines.owners.get(k), faces.owners.get(k)];
            boxes.into_iter().flatten().for_each(|b| all.join(b));
            if !near.may_touch(&all) {
                return Shown::Nothing;
            }
            match &rectangle {
                // Window asks only whether the object's box is inside.
                Some((_, hs::DragMode::Window)) => Shown::Box(all),
                // All of it is inside, so any one point of it is a hit.
                Some((inside, _)) if inside.contains(&all) => Shown::Box(all),
                _ => Shown::All,
            }
        })
        .collect();
    let whole = |k: u32| shown.get(k as usize) == Some(&Shown::All);
    let mut objects: Vec<hs::Object> = s
        .doc
        .objects
        .iter()
        .enumerate()
        .map(|(k, o)| hs::Object {
            id: k as u128,
            label: match shown[k] {
                Shown::All => label(&o.geometry, k),
                _ => String::new(),
            },
            group: groups.get(k).copied().flatten(),
            locked: s.doc.locked.contains(&o.id),
            hidden: false,
            display: hs::Display {
                points: match &o.geometry {
                    _ if shown[k] != Shown::All => shown[k].corners(),
                    Geometry::Point(p) => vec![*p],
                    Geometry::Points(ps) => ps.clone(),
                    // An annotation is picked at its text anchor too.
                    Geometry::Annotation {
                        text: Some((at, _)),
                        ..
                    } => vec![*at],
                    _ => Vec::new(),
                },
                ..Default::default()
            },
            parts: Vec::new(),
        })
        .collect();
    let w = &s.wires;
    for (i, &k) in w.owner.iter().enumerate() {
        let (a, b) = (w.offsets[i] as usize, w.offsets[i + 1] as usize);
        if let Some(o) = objects.get_mut(k as usize).filter(|_| whole(k)) {
            o.display.polylines.push(w.points[a..b].to_vec());
        }
    }
    let sh = &s.shaded;
    let mut copy = |k: u32, range: std::ops::Range<usize>| {
        if let Some(o) = objects.get_mut(k as usize).filter(|_| whole(k)) {
            let corners = |t: &[u32; 3]| t.map(|i| sh.positions[i as usize]);
            o.display
                .triangles
                .extend(sh.triangles[range].iter().map(corners));
        }
    };
    match faces {
        Some(b) => b.runs.iter().for_each(|(k, r)| copy(*k, r.clone())),
        None => (0..sh.triangles.len()).for_each(|t| copy(sh.owner[t], t..t + 1)),
    }
    if !parts {
        return hs::Scene { objects, wireframe };
    }
    // Exact solids: their OCCT faces, edges and vertices are sub-objects (Ctrl+Shift).
    // Face, edge and vertex indices are the OCCT topology order (TopExp::MapShapes, as
    // host_scene reports it; a drawn edge carries its own index).
    for (k, o) in s.doc.objects.iter().enumerate() {
        let (Geometry::Solid(_), Some(d)) = (&o.geometry, s.exact.get(&o.id)) else {
            continue;
        };
        if shown[k] != Shown::All {
            continue;
        }
        let parts = &mut objects[k].parts;
        for (i, f) in d.faces.iter().enumerate() {
            parts.push(hs::Part {
                kind: hs::PartKind::Face,
                index: i as u32,
                display: hs::Display {
                    triangles: f
                        .triangles
                        .iter()
                        .map(|t| t.map(|v| f.vertices[v as usize]))
                        .collect(),
                    ..Default::default()
                },
            });
        }
        // Numbered as OCCT numbers them (TopExp::MapShapes), which is what the exact
        // local operations address.
        for (i, e) in d.edges.iter().enumerate() {
            parts.push(hs::Part {
                kind: hs::PartKind::Edge,
                index: d.edge_ids.get(i).copied().unwrap_or(i as u32),
                display: hs::Display {
                    polylines: vec![e.clone()],
                    ..Default::default()
                },
            });
        }
        for (i, &v) in d.vertices.iter().enumerate() {
            parts.push(hs::Part {
                kind: hs::PartKind::Vertex,
                index: i as u32,
                display: hs::Display {
                    points: vec![v],
                    ..Default::default()
                },
            });
        }
    }
    // openNURBS polysurfaces (no OCCT master): each brep face is a sub-object with its
    // own display mesh (the mesh the view draws, split per face), each edge its curve,
    // and each distinct edge end a vertex. Indices are the decoded brep's face and edge
    // order, which re-tessellation does not change.
    let ppu = s.max_ppu();
    let tol = crate::exact::TOLERANCE_PX / ppu.max(1e-12);
    for (k, o) in s.doc.objects.iter().enumerate() {
        let Geometry::Brep { faces, edges } = &o.geometry else {
            continue;
        };
        if shown[k] != Shown::All {
            continue;
        }
        let parts = &mut objects[k].parts;
        for (i, f) in faces.iter().enumerate() {
            let mut sh = crate::tess::Shaded::default();
            crate::tess::shade_face(f, tol, 0, &mut sh);
            parts.push(hs::Part {
                kind: hs::PartKind::Face,
                index: i as u32,
                display: hs::Display {
                    triangles: sh
                        .triangles
                        .iter()
                        .map(|t| t.map(|v| sh.positions[v as usize]))
                        .collect(),
                    ..Default::default()
                },
            });
        }
        let mut ends: Vec<[f64; 3]> = Vec::new();
        for (i, e) in edges.iter().enumerate() {
            let pts = crate::tess::sample_curve(e, ppu);
            for p in [pts.first(), pts.last()].into_iter().flatten() {
                if !ends
                    .iter()
                    .any(|q| (0..3).all(|j| (q[j] - p[j]).abs() < 1e-9))
                {
                    ends.push(*p);
                }
            }
            parts.push(hs::Part {
                kind: hs::PartKind::Edge,
                index: i as u32,
                display: hs::Display {
                    polylines: vec![pts],
                    ..Default::default()
                },
            });
        }
        for (i, v) in ends.into_iter().enumerate() {
            parts.push(hs::Part {
                kind: hs::PartKind::Vertex,
                index: i as u32,
                display: hs::Display {
                    points: vec![v],
                    ..Default::default()
                },
            });
        }
    }
    // Meshes (#1652): each vertex some triangle uses is a Vertex sub-object, numbered
    // as the stored mesh numbers its vertices (the drawn mesh keeps that order), which
    // is what the mesh commands (WeldVertices) address. Edge sub-objects of meshes
    // (#1912) come from the stored faces and are added by `App::add_mesh_edge_parts`.
    for (k, o) in s.doc.objects.iter().enumerate() {
        let Geometry::Mesh {
            vertices,
            triangles,
        } = &o.geometry
        else {
            continue;
        };
        if shown[k] != Shown::All {
            continue;
        }
        let mut used: Vec<u32> = triangles.iter().flatten().copied().collect();
        used.sort_unstable();
        used.dedup();
        let parts = &mut objects[k].parts;
        for i in used {
            let Some(&v) = vertices.get(i as usize) else {
                continue;
            };
            parts.push(hs::Part {
                kind: hs::PartKind::Vertex,
                index: i,
                display: hs::Display {
                    points: vec![v],
                    ..Default::default()
                },
            });
        }
    }
    hs::Scene { objects, wireframe }
}
