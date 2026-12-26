// SPDX-License-Identifier: GPL-3.0-or-later
//! ShrinkTrimmedSrf (#1373): the surfaces under the trimmed faces of the selected objects are
//! cut back to just outside the trims (`Document::object_with_shrunk_surfaces`, openNURBS).
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;

const NAME: &str = "ShrinkTrimmedSrf";

impl App {
    /// Runs this module's command by name.
    pub(super) fn shrink_srf_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-', '!']);
        if !word.eq_ignore_ascii_case(NAME) {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let (message, changed) = match self.shrink_selected() {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("{NAME}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    /// Shrinks the selected objects' surfaces as ONE Undo record. An object without a
    /// surface that reaches past its trims is named and stays as it is.
    fn shrink_selected(&mut self) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let picked: Vec<(hd::Id, bool)> = (self.scene.selected.iter())
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| {
                let faces = matches!(o.geometry, Geometry::Brep { .. } | Geometry::Solid(_));
                (hd::Id(o.id), faces)
            })
            .collect();
        if picked.is_empty() {
            return Err("select trimmed surfaces or polysurfaces first".into());
        }
        let mut lines = Vec::new();
        let mut edits = Vec::new();
        for (id, faces) in picked {
            let name = self.label_of(id);
            if !faces {
                lines.push(format!(
                    "{NAME}: '{name}' is not a surface or polysurface; not changed"
                ));
                continue;
            }
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let shrunk = doc.object_with_shrunk_surfaces(id);
            match shrunk.map_err(|e| format!("'{name}': {}", e.message().trim()))? {
                None => lines.push(format!(
                    "{NAME}: '{name}' has no surface to shrink; not changed"
                )),
                Some((object, n)) => {
                    let what = if n == 1 { "face" } else { "faces" };
                    lines.push(format!("{NAME}: shrank {n} {what} of '{name}'"));
                    edits.push(object);
                }
            }
        }
        if edits.is_empty() {
            return Ok((lines, false));
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        a.step(NAME, |t| {
            edits.into_iter().try_for_each(|o| t.replace_object(o))
        })?;
        self.history.refresh_all(&mut self.scene.doc)?;
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::Face;
    use std::f64::consts::PI;
    use std::sync::Arc;

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// Adds an archived object as it is, selected.
    fn add(a: &mut App, archive: Arc<[u8]>) -> hd::Id {
        a.ensure_authority().unwrap();
        let authority = a.history.authority.as_mut().unwrap();
        let layer = authority.layer().unwrap();
        let object = authority.doc.new_object(archive, layer).unwrap();
        let id = authority.step("Add", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let objects = &a.scene.doc.objects;
        let k = objects.iter().position(|o| o.id == id.0).unwrap();
        a.scene.selected.push(k as u32);
        id
    }

    fn circle(r: f64, z: f64) -> Arc<[u8]> {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let around = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        let mut cvs = Vec::new();
        for (k, [x, y]) in around.into_iter().enumerate() {
            let w = if k % 2 == 1 { w } else { 1.0 };
            cvs.extend([(r * x + 5.0) * w, r * y * w, z * w, w]);
        }
        let knots = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        hd::build::nurbs_curve(3, true, 3, 9, &cvs, &knots).unwrap()
    }

    /// A disc of radius 1 about (5, 0) on a square plane of about 42 x 42.
    fn disc() -> Arc<[u8]> {
        let face = hd::build::planar_face(&circle(1.0, 0.0), &[]).unwrap();
        hd::testing::extended_surfaces(&face, 10.0).unwrap()
    }

    fn faces(a: &App, k: usize) -> Vec<Face> {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } => faces.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// The largest side of the box round a face's surface.
    fn reach(f: &Face) -> f64 {
        let points = f.surface.cvs.chunks(4);
        let points: Vec<[f64; 3]> = points
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        let side = |i: usize| {
            let at = |f: fn(f64, f64) -> f64, from| points.iter().map(|p| p[i]).fold(from, f);
            at(f64::max, -f64::INFINITY) - at(f64::min, f64::INFINITY)
        };
        (0..3).map(side).fold(0.0, f64::max)
    }

    /// The area of a face, drawn finely, and its box.
    fn drawn(f: &Face) -> (f64, [f64; 6]) {
        let mut out = crate::tess::Shaded::default();
        crate::tess::shade_face(f, 1e-3, 0, &mut out);
        let mut area = 0.0;
        let mut lo_hi = [f64::INFINITY; 6];
        for t in &out.triangles {
            let [a, b, c] = t.map(|i| out.positions[i as usize]);
            let (u, v) = (
                [0, 1, 2].map(|k| b[k] - a[k]),
                [0, 1, 2].map(|k| c[k] - a[k]),
            );
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            area += 0.5 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            for p in [a, b, c] {
                for k in 0..3 {
                    lo_hi[k] = lo_hi[k].min(p[k]);
                    lo_hi[3 + k] = lo_hi[3 + k].min(-p[k]);
                }
            }
        }
        (area, lo_hi)
    }

    #[test]
    fn shrink_trimmed_srf_cuts_a_large_plane_back_to_a_disc_in_one_undo() {
        needs_opennurbs();
        let mut a = app();
        let id = add(&mut a, disc());
        let other = add(&mut a, disc());
        a.scene.selected = vec![0, 1];
        let before = faces(&a, 0);
        assert!(reach(&before[0]) > 20.0, "{}", reach(&before[0]));
        let archives = [id, other].map(|k| doc(&a).geometry_archive(k).unwrap());
        let steps = doc(&a).undo_count();
        typed(&mut a, "ShrinkTrimmedSrf\n");
        let said = a.hud.cmd.transcript().join("\n");
        assert_eq!(said.matches(": shrank 1 face of '").count(), 2, "{said}");
        assert_eq!(doc(&a).undo_count(), steps + 1);
        assert_eq!(a.scene.selected.len(), 2, "still selected");
        let after = faces(&a, 0);
        let r = reach(&after[0]);
        assert!(r > 2.0 && r < 2.1, "just outside the disc, not {r}");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].outer_loop, before[0].outer_loop, "the edge");
        assert_eq!(after[0].uv_loops, before[0].uv_loops, "the trims");
        typed(&mut a, "ShrinkTrimmedSrf\n");
        assert!(last(&a).ends_with("has no surface to shrink; not changed"));
        assert_eq!(doc(&a).undo_count(), steps + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).undo_count(), steps);
        for (k, was) in [id, other].iter().zip(archives) {
            assert_eq!(doc(&a).geometry_archive(*k).unwrap(), was);
        }
        assert_eq!(reach(&faces(&a, 0)[0]), reach(&before[0]));
    }

    /// A tube: two rings and two walls, each on a surface that reaches three times its size further.
    #[test]
    fn shrink_trimmed_srf_keeps_the_area_and_a_closed_solid_closed() {
        needs_opennurbs();
        let mut a = app();
        let tube = hd::build::extrusion(&circle(1.0, 0.0), &[&circle(0.5, 0.0)], 3.0).unwrap();
        let id = add(&mut a, hd::testing::extended_surfaces(&tube, 3.0).unwrap());
        let facts = |a: &App| {
            let w = doc(a).what(id).unwrap();
            (w.facts.faces, w.facts.solid)
        };
        assert_eq!(facts(&a), (4, true));
        let before = faces(&a, 0);
        assert!(before.iter().all(|f| reach(f) > 10.0));
        let steps = doc(&a).undo_count();
        typed(&mut a, "ShrinkTrimmedSrf\n");
        assert!(last(&a).contains(": shrank 4 faces of '"), "{}", last(&a));
        assert_eq!(facts(&a), (4, true));
        assert_eq!(doc(&a).undo_count(), steps + 1);
        let after = faces(&a, 0);
        assert_eq!(after.len(), 4);
        let mut areas = Vec::new();
        for (f, was) in after.iter().zip(&before) {
            assert!(reach(f) < 3.1, "{}", reach(f));
            let ((now, lo_hi), (then, old)) = (drawn(f), drawn(was));
            assert!((now - then).abs() < 1e-2, "{now}, was {then}");
            let moved = lo_hi.iter().zip(old).any(|(x, y)| (x - y).abs() > 1e-3);
            assert!(!moved, "{lo_hi:?}, was {old:?}");
            areas.push(now);
        }
        areas.sort_by(f64::total_cmp);
        for (x, y) in areas.iter().zip([0.75, 0.75, 3.0, 6.0]) {
            assert!((x - y * PI).abs() < 1e-2, "{areas:?}");
        }
    }

    #[test]
    fn shrink_trimmed_srf_names_what_it_cannot_shrink() {
        needs_opennurbs();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected.clear();
        // With nothing selected it asks.
        typed(&mut a, "ShrinkTrimmedSrf\n");
        assert_eq!(
            a.prompt(),
            "Select trimmed surfaces or polysurfaces to shrink:"
        );
        a.key(crate::app::Key::Esc, 0, "");
        let id = add(&mut a, disc());
        a.scene.selected = vec![0, 1];
        let steps = doc(&a).undo_count();
        typed(&mut a, "ShrinkTrimmedSrf\n");
        let said = a.hud.cmd.transcript().join("\n");
        let named = "is not a surface or polysurface; not changed";
        assert!(said.contains(named), "{said}");
        assert_eq!(doc(&a).undo_count(), steps + 1, "the other one is shrunk");
        assert!(reach(&faces(&a, 1)[0]) < 2.1 && doc(&a).object(id).is_some());
    }
}
