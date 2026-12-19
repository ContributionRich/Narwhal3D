// SPDX-License-Identifier: GPL-3.0-or-later
//! Mouse selection: feeds what the viewport draws to `host_select` (window /
//! crossing rectangles, #1031 press-is-a-pick, the "Choose object" menu, Shift add /
//! Ctrl remove, groups). Reads display data only; never edits the document.

use crate::camera::Camera;
use crate::document::Geometry;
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
        Geometry::Point(_) => "Point",
        Geometry::Solid(_) => "Solid",
        Geometry::Instance(_) => "Block instance",
        Geometry::Annotation { .. } => "Annotation",
    };
    format!("{kind} {}", k + 1)
}

/// Every drawn object as a selectable one, ids = object index. `hidden[k]` objects are
/// neither drawn nor picked; `groups[k]` is the object's document group.
pub fn scene(s: &Scene, wireframe: bool, groups: &[Option<u64>]) -> hs::Scene {
    let mut objects: Vec<hs::Object> = s
        .doc
        .objects
        .iter()
        .enumerate()
        .map(|(k, o)| hs::Object {
            id: k as u128,
            label: label(&o.geometry, k),
            group: groups.get(k).copied().flatten(),
            locked: s.doc.locked.contains(&o.id),
            hidden: false,
            display: hs::Display {
                points: match &o.geometry {
                    Geometry::Point(p) => vec![*p],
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
        if let Some(o) = objects.get_mut(k as usize) {
            o.display.polylines.push(w.points[a..b].to_vec());
        }
    }
    let sh = &s.shaded;
    for (t, &k) in sh.triangles.iter().zip(&sh.owner) {
        if let Some(o) = objects.get_mut(k as usize) {
            o.display
                .triangles
                .push(t.map(|i| sh.positions[i as usize]));
        }
    }
    // Exact solids: their OCCT faces, edges and vertices are sub-objects (Ctrl+Shift).
    // Face, edge and vertex indices are the OCCT topology order (TopExp::MapShapes, as
    // host_scene reports it; a drawn edge carries its own index).
    for (k, o) in s.doc.objects.iter().enumerate() {
        let (Geometry::Solid(_), Some(d)) = (&o.geometry, s.exact.get(&o.id)) else {
            continue;
        };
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
    hs::Scene { objects, wireframe }
}
