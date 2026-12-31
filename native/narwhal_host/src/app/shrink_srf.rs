// SPDX-License-Identifier: GPL-3.0-or-later
//! ShrinkTrimmedSrf (#1373): the surfaces under the trimmed faces of the selected objects are
//! cut back to just outside the trims (`Document::object_with_shrunk_surfaces`, openNURBS).
//!
//! ShrinkTrimmedSrfToEdge (#1636): they are cut exactly at the parameter bounds of the outer
//! trims, in U, in V or in both (`Direction`, at the selection prompt or on the command line;
//! objects selected beforehand are shrunk at once, in both unless the line says otherwise).
//! Trims, edges and the faces' types stay.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;

const NAME: &str = "ShrinkTrimmedSrf";
const TO_EDGE: &str = "ShrinkTrimmedSrfToEdge";

const DIRECTIONS: [(&str, [bool; 2]); 3] = [
    ("Both", [true, true]),
    ("U", [true, false]),
    ("V", [false, true]),
];

/// The index in [`DIRECTIONS`] that the words after the command name give; the last one counts.
fn direction(words: &str) -> Result<usize, String> {
    words.split_whitespace().try_fold(0, |_, w| {
        let (option, value) = w.split_once('=').unwrap_or((w, ""));
        if !option.eq_ignore_ascii_case("Direction") {
            return Err(format!("unknown option '{w}' (Direction=U|V|Both)"));
        }
        (DIRECTIONS.iter())
            .position(|(n, _)| n.eq_ignore_ascii_case(value))
            .ok_or_else(|| "Direction must be U, V or Both".into())
    })
}

/// The words after ShrinkTrimmedSrfToEdge when `line` runs it.
fn to_edge_words(line: &str) -> Option<&str> {
    let line = line.trim().trim_start_matches(['_', '-', '!']);
    let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    word.eq_ignore_ascii_case(TO_EDGE).then_some(rest)
}

/// The option shown at the selection prompt of `line`'s command, if it has one.
pub(super) fn prompt_option(line: &str) -> Option<String> {
    let k = direction(to_edge_words(line)?).unwrap_or(0);
    Some(format!("Direction={}", DIRECTIONS[k].0))
}

impl App {
    /// Runs one of this module's commands by name.
    pub(super) fn shrink_srf_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        let (name, result) = if let Some(words) = to_edge_words(line) {
            let run = |k: usize| self.shrink_selected(TO_EDGE, Some(DIRECTIONS[k]));
            (TO_EDGE, direction(words).and_then(run))
        } else if (word.trim_start_matches(['_', '-', '!'])).eq_ignore_ascii_case(NAME) {
            (NAME, self.shrink_selected(NAME, None))
        } else {
            return None;
        };
        self.hud.cmd.set_last(name);
        let (message, changed) = match result {
            Ok((lines, changed)) => (lines.join("\n"), changed),
            Err(e) => (format!("{name}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    /// The Direction option typed or clicked at the selection prompt of `command`: the command
    /// line with it, or what is wrong with it. `None`: `text` is something else.
    pub(super) fn shrink_prompt_input(
        &self,
        command: &str,
        text: &str,
    ) -> Option<Result<String, String>> {
        let now = direction(to_edge_words(command)?).unwrap_or(0);
        let option = text.split('=').next()?.trim();
        if !option.eq_ignore_ascii_case("Direction") {
            return None;
        }
        let k = match text.split_once('=') {
            Some((_, value)) => direction(&format!("Direction={}", value.trim())),
            None => Ok((now + 1) % DIRECTIONS.len()),
        };
        Some(
            k.map(|k| format!("{TO_EDGE} Direction={}", DIRECTIONS[k].0))
                .map_err(|e| format!("{TO_EDGE}: {e}")),
        )
    }

    /// Shrinks the selected objects' surfaces as ONE Undo record, to their edges in the
    /// direction `to_edge`, or to just outside them. An object without a surface that reaches
    /// past its trims is named and stays as it is.
    fn shrink_selected(
        &mut self,
        name: &'static str,
        to_edge: Option<(&str, [bool; 2])>,
    ) -> Result<(Vec<String>, bool), String> {
        let command = name;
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
                    "{command}: '{name}' is not a surface or polysurface; not changed"
                ));
                continue;
            }
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let shrunk = match to_edge {
                Some((_, uv)) => doc.object_with_surfaces_shrunk_to_edges(id, uv),
                None => doc.object_with_shrunk_surfaces(id),
            };
            match shrunk.map_err(|e| format!("'{name}': {}", e.message().trim()))? {
                None => {
                    let what = match to_edge {
                        Some(("Both", _)) => "nothing to shrink".into(),
                        Some((way, _)) => format!("nothing to shrink in {way}"),
                        None => "no surface to shrink".to_string(),
                    };
                    lines.push(format!("{command}: '{name}' has {what}; not changed"));
                }
                Some((object, n)) => {
                    let what = if n == 1 { "face" } else { "faces" };
                    let way = match to_edge {
                        Some(("Both", _)) => " to the edges".into(),
                        Some((way, _)) => format!(" to the edges in {way}"),
                        None => String::new(),
                    };
                    lines.push(format!("{command}: shrank {n} {what} of '{name}'{way}"));
                    edits.push(object);
                }
            }
        }
        if edits.is_empty() {
            return Ok((lines, false));
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        a.step(command, |t| {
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

    /// A 2 x 2 square about (1, 1) on a plane of 10 x 10.
    fn square() -> Arc<[u8]> {
        let corners = [[0., 0.], [2., 0.], [2., 2.], [0., 2.], [0., 0.]];
        let cvs: Vec<f64> = corners.iter().flat_map(|[x, y]| [*x, *y, 0., 1.]).collect();
        let edge = hd::build::nurbs_curve(3, true, 2, 5, &cvs, &[0., 1., 2., 3., 4.]).unwrap();
        let face = hd::build::planar_face(&edge, &[]).unwrap();
        hd::testing::extended_surfaces(&face, 2.0).unwrap()
    }

    /// The domain of a face's surface and the bounds of its trims, in U and in V.
    fn domains(f: &Face) -> [[[f64; 2]; 2]; 2] {
        let knots = &f.surface.knots;
        let of = |k: usize| {
            // Straight trims: their control points are their ends.
            let points = f.uv_loops[0].iter().flat_map(|c| c.cvs.chunks(4));
            let trims = points.map(|h| h[k] / h[3]);
            let reach = [
                trims.clone().fold(f64::INFINITY, f64::min),
                trims.fold(-f64::INFINITY, f64::max),
            ];
            [[knots[k][0], *knots[k].last().unwrap()], reach]
        };
        [of(0), of(1)]
    }

    fn same(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
    }

    /// The issue's first case, through the prompt: U is cut to the square, V stays, the face
    /// does not change, and it is one Undo step. V is cut the same way.
    #[test]
    fn shrink_to_edge_cuts_only_the_chosen_direction_in_one_undo() {
        needs_opennurbs();
        for (k, word) in [(0, "U"), (1, "V")] {
            let mut a = app();
            let id = add(&mut a, square());
            let before = faces(&a, 0);
            let old = domains(&before[0]);
            assert!(
                old.iter().all(|[d, _]| (d[1] - d[0] - 10.0).abs() < 1e-9),
                "{old:?}"
            );
            let was = doc(&a).geometry_archive(id).unwrap();
            let steps = doc(&a).undo_count();
            a.scene.selected.clear();
            typed(&mut a, "ShrinkTrimmedSrfToEdge\n");
            let ask = |way: &str| {
                format!("Select trimmed surfaces to shrink to their edges ( Direction={way} ):")
            };
            assert_eq!(a.prompt(), ask("Both"));
            typed(&mut a, "Direction=Z\n");
            assert!(
                last(&a).ends_with("Direction must be U, V or Both"),
                "{}",
                last(&a)
            );
            typed(&mut a, "Direction\n");
            assert_eq!(a.prompt(), ask("U"));
            typed(&mut a, &format!("direction={}\n", word.to_lowercase()));
            assert_eq!(a.prompt(), ask(word));
            a.scene.selected = vec![0];
            typed(&mut a, "\n");
            let said = format!("' to the edges in {word}");
            assert!(last(&a).contains(": shrank 1 face of '") && last(&a).ends_with(&said));
            assert_eq!(doc(&a).undo_count(), steps + 1);
            let after = faces(&a, 0);
            let new = domains(&after[0]);
            assert!(same(new[k][0], new[k][1]), "{new:?}");
            assert_eq!(new[1 - k], old[1 - k], "the other direction");
            assert_eq!(after[0].outer_loop, before[0].outer_loop, "the edge");
            assert_eq!(after[0].uv_loops, before[0].uv_loops, "the trims");
            assert!((drawn(&after[0]).0 - 4.0).abs() < 1e-9);
            typed(&mut a, "Undo\n");
            assert_eq!(doc(&a).undo_count(), steps);
            assert_eq!(doc(&a).geometry_archive(id).unwrap(), was);
        }
    }

    /// Selected beforehand it runs at once in both directions, to the rim itself (which
    /// ShrinkTrimmedSrf leaves a margin round); then nothing is left to shrink.
    #[test]
    fn shrink_to_edge_goes_to_the_rim_and_then_has_nothing_to_shrink() {
        needs_opennurbs();
        let mut a = app();
        add(&mut a, disc());
        let steps = doc(&a).undo_count();
        typed(&mut a, "ShrinkTrimmedSrfToEdge Direction=Up\n");
        let said = "ShrinkTrimmedSrfToEdge: Direction must be U, V or Both; nothing changed";
        assert_eq!(last(&a), said);
        typed(&mut a, "ShrinkTrimmedSrfToEdge Way=U\n");
        assert!(last(&a).contains("unknown option 'Way=U'"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), steps);
        typed(&mut a, "ShrinkTrimmedSrf\n");
        assert!(reach(&faces(&a, 0)[0]) > 2.01);
        typed(&mut a, "ShrinkTrimmedSrfToEdge\n");
        assert!(last(&a).ends_with("' to the edges"), "{}", last(&a));
        assert!((reach(&faces(&a, 0)[0]) - 2.0).abs() < 1e-9);
        assert_eq!(doc(&a).undo_count(), steps + 2);
        typed(&mut a, "ShrinkTrimmedSrfToEdge\n");
        assert!(last(&a).ends_with("has nothing to shrink; not changed"));
        typed(&mut a, "ShrinkTrimmedSrfToEdge Direction=V\n");
        assert!(last(&a).ends_with("has nothing to shrink in V; not changed"));
        assert_eq!(doc(&a).undo_count(), steps + 2);
    }
}
