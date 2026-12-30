//! SPDX-License-Identifier: GPL-3.0-or-later
//! DivideAlongCreases (#1582): each picked untrimmed surface divided exactly at the interior
//! knots of full multiplicity where it turns sharply (`pure_core::crease_split`), its pieces
//! joined into ONE polysurface with shared edges. The object keeps its id and attributes.
//! ONE Undo step for all.
//!
//! * `SplitAtKinks=Yes` -- where the surface turns by more than one degree.
//! * `SplitAtTangents=No` -- also where it could be divided and does not turn.
//!
//! OURS: the wording; surfaces with nothing to divide are named and stay as they are.
//! Trimmed surfaces and polysurfaces are not implemented yet and say so.
use super::*;
use narwhal_pure_core::crease_split::{crease_rows, divide};
use narwhal_pure_core::srf_seam::Surface;

const NAME: &str = "DivideAlongCreases";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    kinks: bool,
    tangents: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            kinks: true,
            tangents: false,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        vec![
            format!("SplitAtKinks={}", yn(self.kinks)),
            format!("SplitAtTangents={}", yn(self.tangents)),
        ]
    }

    /// One option typed; an error names what is wrong.
    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let which = match opt {
            "SplitAtKinks" => &mut self.kinks,
            "SplitAtTangents" => &mut self.tangents,
            _ => return Err(format!("{NAME}: {opt} is not implemented yet")),
        };
        *which = yes(value, *which).ok_or_else(|| format!("{NAME}: {opt} must be Yes or No"))?;
        Ok(())
    }
}

/// Object `id` divided, with its number of faces, or why it stays as it is.
fn divided(doc: &hd::Document, id: hd::Id, s: Session) -> Result<(hd::Object, usize), String> {
    let text = |e: hd::Error| e.message().trim().to_string();
    let faces = match doc.display(id).map_err(text)? {
        hd::display::DisplayGeometry::Surface(s) => vec![s],
        hd::display::DisplayGeometry::Brep { faces, .. } => {
            faces.into_iter().map(|f| f.surface).collect()
        }
        _ => return Err("is not a surface".into()),
    };
    let Ok([surface]) = <[_; 1]>::try_from(faces) else {
        return Err("is a polysurface; dividing it is not implemented yet".into());
    };
    if let Err(e) = doc.surface_snapshot(id) {
        return Err(match e.message().trim() {
            "requires_single_untrimmed_surface" => "is trimmed; dividing it is not implemented yet",
            "surface_display_transposed" => {
                "is held transposed from its surface; dividing it is not implemented yet"
            }
            _ => "has no valid exact surface",
        }
        .into());
    }
    let surface = Surface {
        order: surface.order,
        count: surface.count,
        rational: surface.rational,
        knots: surface.knots,
        cvs: surface.cvs,
    };
    let rows = crease_rows(&surface, s.kinks, s.tangents).ok_or("has no valid exact surface")?;
    let grid = [rows[0].len() + 1, rows[1].len() + 1];
    if grid == [1, 1] {
        return Err("has no place to divide it".into());
    }
    let pieces: Vec<_> = divide(&surface, &rows)
        .into_iter()
        .map(|p| hd::display::NurbsSurface {
            order: p.order,
            count: p.count,
            knots: p.knots,
            cvs: p.cvs,
            rational: p.rational,
        })
        .collect();
    let closed = [surface.closed(0), surface.closed(1)];
    let object = doc.object_with_surface_grid(id, &pieces, grid, closed);
    Ok((object.map_err(text)?, pieces.len()))
}

impl App {
    /// The surfaces were selected before the command: its options are asked next.
    pub(super) fn divide_creases_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn divide_creases_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.divide_creases.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// At the option step: Enter runs.
    pub(super) fn divide_creases_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            let ids = self.crv_tool.as_ref().expect("running").set.clone();
            return self.divide_creases(&ids);
        }
        self.curve_tool_say(
            format!("{NAME}: \"{text}\" is no option; press Enter to divide the surfaces"),
            false,
        )
    }

    /// Divides the surfaces `ids`, each on its own, as ONE Undo step.
    pub(super) fn divide_creases(&mut self, ids: &[hd::Id]) -> Changed {
        let s = self
            .crv_tool
            .as_ref()
            .map(|r| r.divide_creases)
            .unwrap_or_default();
        match self.divide_creases_of(ids, s) {
            Ok((lines, changed)) => self.curve_tool_end(lines.join("\n"), changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn divide_creases_of(
        &mut self,
        ids: &[hd::Id],
        s: Session,
    ) -> Result<(Vec<String>, bool), String> {
        if !s.kinks && !s.tangents {
            return Err("SplitAtKinks and SplitAtTangents are both No".into());
        }
        self.ensure_authority()?;
        let (mut lines, mut edits) = (Vec::new(), Vec::new());
        for &id in ids {
            let name = self.label_of(id);
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            lines.push(match divided(doc, id, s) {
                Ok((object, n)) => {
                    edits.push(object);
                    format!("{NAME}: divided '{name}' into {n} joined faces")
                }
                Err(e) => format!("{NAME}: '{name}' {e}; not changed"),
            });
        }
        if edits.is_empty() {
            return Ok((lines, false));
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        a.step(NAME, |t| {
            edits.into_iter().try_for_each(|o| t.replace_object(o))
        })?;
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::Face;
    use std::sync::Arc;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// Adds an archived object as it is, selected.
    fn add(a: &mut App, archive: Arc<[u8]>) -> hd::Id {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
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

    /// A sheet 4 long in Y from the profile `[x, z, weight]` of order `order`.
    fn sheet(order: i32, knots: &[f64], profile: &[[f64; 3]]) -> Arc<[u8]> {
        let cv: Vec<f64> = (profile.iter())
            .flat_map(|[x, z, w]| [[x * w, 0., z * w, *w], [x * w, 4. * w, z * w, *w]].concat())
            .collect();
        let count = [profile.len() as i32, 2];
        let s = hd::build::nurbs_surface(true, [order, 2], count, &cv, knots, &[0., 4.]).unwrap();
        hd::build::brep_from_surface(&s).unwrap()
    }

    /// Two arcs that meet at a corner over x = 2, then straight on from the second.
    fn folded() -> Arc<[u8]> {
        let profile = [
            [0., 0., 1.],
            [1., 1., 0.8],
            [2., 0., 1.],
            [3., 1., 0.8],
            [4., 1., 1.],
            [6., 1., 1.],
            [8., 1., 1.],
        ];
        sheet(3, &[0., 0., 1., 1., 2., 2., 3., 3.], &profile)
    }

    /// An open tube of radius 1: four quarters that meet smoothly.
    fn tube() -> Arc<[u8]> {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            [1., 0., 1.],
            [1., 1., w],
            [0., 1., 1.],
            [-1., 1., w],
            [-1., 0., 1.],
            [-1., -1., w],
            [0., -1., 1.],
            [1., -1., w],
            [1., 0., 1.],
        ];
        sheet(3, &[0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], &ring)
    }

    fn faces(a: &App, id: hd::Id) -> Vec<Face> {
        match a.geometry_of(id) {
            Some(Geometry::Brep { faces, .. }) => faces.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// The number of edges, and of faces, of the stored form.
    fn edges(a: &App, id: hd::Id) -> (usize, usize) {
        match doc(a).display(id).unwrap() {
            hd::display::DisplayGeometry::Brep { faces, edges } => (edges.len(), faces.len()),
            g => panic!("{g:?}"),
        }
    }

    /// Whether each face looks the other way than its surface.
    fn turned(a: &App, id: hd::Id) -> Vec<bool> {
        match doc(a).display(id).unwrap() {
            hd::display::DisplayGeometry::Brep { faces, .. } => {
                faces.iter().map(|f| f.reversed).collect()
            }
            g => panic!("{g:?}"),
        }
    }

    /// The control points of a face's surface, homogeneous.
    fn cvs(f: &Face) -> Vec<[f64; 4]> {
        let c = f.surface.cvs.chunks(4);
        c.map(|h| [h[0], h[1], h[2], h[3]]).collect()
    }

    #[test]
    fn a_creased_surface_becomes_one_polysurface_in_one_undo() {
        let mut a = app();
        let id = add(&mut a, folded());
        let whole = cvs(&faces(&a, id)[0]);
        let before = doc(&a).geometry_archive(id).unwrap();
        let steps = doc(&a).undo_count();
        typed(&mut a, "DivideAlongCreases\n");
        assert_eq!(
            a.prompt(),
            "Press Enter to divide the surfaces along their creases ( SplitAtKinks=Yes  SplitAtTangents=No ):"
        );
        typed(&mut a, "\n");
        assert!(said(&a).contains("into 2 joined faces"), "{}", said(&a));
        assert_eq!(doc(&a).undo_count(), steps + 1);
        assert_eq!(a.scene.doc.objects.len(), 1, "one object, the same one");
        // Two faces of four sides each that share one edge.
        assert_eq!(edges(&a, id), (7, 2));
        // The pieces are the surface's own control points; the corner row is in both.
        let pieces: Vec<_> = faces(&a, id).iter().map(cvs).collect();
        assert_eq!(pieces[0], whole[..6]);
        assert_eq!(pieces[1], whole[4..]);
        assert_eq!(faces(&a, id)[1].surface.knots[0], [1., 1., 2., 2., 3., 3.]);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).geometry_archive(id).unwrap(), before);
    }

    #[test]
    fn smooth_places_are_divided_only_when_asked() {
        let mut a = app();
        let id = add(&mut a, folded());
        typed(&mut a, "DivideAlongCreases\nSplitAtTangents=Yes\n\n");
        assert_eq!(edges(&a, id), (10, 3), "{}", said(&a));
        // Only the smooth place, not the corner.
        let mut a = app();
        let id = add(&mut a, folded());
        typed(
            &mut a,
            "DivideAlongCreases\nSplitAtKinks=No\nSplitAtTangents=Yes\n\n",
        );
        assert_eq!(edges(&a, id), (7, 2), "{}", said(&a));
        assert_eq!(cvs(&faces(&a, id)[0]).len(), 10);
        // Neither: refused, and no Undo step.
        let mut a = app();
        let id = add(&mut a, folded());
        let steps = doc(&a).undo_count();
        typed(&mut a, "DivideAlongCreases\nSplitAtKinks=No\n\n");
        assert!(said(&a).ends_with("are both No; nothing changed"));
        assert_eq!((edges(&a, id), doc(&a).undo_count()), ((4, 1), steps));
    }

    /// The first and the last quarter share the seam: 4 long edges and 8 quarter circles.
    #[test]
    fn a_tube_stays_closed_and_keeps_its_side() {
        let mut a = app();
        let id = add(&mut a, tube());
        assert_eq!(edges(&a, id), (3, 1), "the seam is one edge");
        typed(&mut a, "Flip\n");
        assert_eq!(turned(&a, id), [true], "{}", said(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "DivideAlongCreases\nSplitAtTangents=Yes\n\n");
        assert_eq!(edges(&a, id), (12, 4), "{}", said(&a));
        assert_eq!(turned(&a, id), [true; 4]);
        // With the corners only there is nothing to divide.
        let mut a = app();
        let id = add(&mut a, tube());
        let steps = doc(&a).undo_count();
        typed(&mut a, "DivideAlongCreases\n\n");
        assert!(said(&a).ends_with("has no place to divide it; not changed"));
        assert_eq!((edges(&a, id), doc(&a).undo_count()), ((3, 1), steps));
    }

    /// A tent of four sides whose tip is a corner of every one: creases both ways.
    #[test]
    fn creases_both_ways_make_four_faces_about_one_corner() {
        let mut a = app();
        let cv: Vec<f64> = (0..9)
            .flat_map(|k| {
                let high = f64::from(u8::from(k / 3 == 1)) + f64::from(u8::from(k % 3 == 1));
                [f64::from(k / 3), f64::from(k % 3), high]
            })
            .collect();
        let knots = [0., 1., 2.];
        let s = hd::build::nurbs_surface(false, [2, 2], [3, 3], &cv, &knots, &knots).unwrap();
        let id = add(&mut a, s);
        typed(&mut a, "DivideAlongCreases\n\n");
        assert_eq!(edges(&a, id), (12, 4), "{}", said(&a));
        assert_eq!(doc(&a).what(id).unwrap().facts.vertices, 9);
    }

    #[test]
    fn what_cannot_be_divided_is_named_and_the_others_are_divided() {
        let mut a = app();
        let circle = {
            let w = std::f64::consts::FRAC_1_SQRT_2;
            let pts = [
                (1., 0.),
                (1., 1.),
                (0., 1.),
                (-1., 1.),
                (-1., 0.),
                (-1., -1.),
                (0., -1.),
                (1., -1.),
                (1., 0.),
            ];
            let mut cv = Vec::new();
            for (k, (x, y)) in pts.into_iter().enumerate() {
                let w = if k % 2 == 1 { w } else { 1.0 };
                cv.extend([x * w, y * w, 0., w]);
            }
            let knots = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
            hd::build::nurbs_curve(3, true, 3, 9, &cv, &knots).unwrap()
        };
        let trimmed = add(&mut a, hd::build::planar_face(&circle, &[]).unwrap());
        let solid = add(&mut a, hd::build::extrusion(&circle, &[], 3.0).unwrap());
        let curve = add(&mut a, circle);
        let good = add(&mut a, folded());
        let other = add(&mut a, folded());
        let was = [trimmed, solid, curve].map(|k| doc(&a).geometry_archive(k).unwrap());
        a.scene.selected = (0..5).collect();
        let steps = doc(&a).undo_count();
        typed(&mut a, "DivideAlongCreases\n\n");
        let text = said(&a);
        for part in [
            "is trimmed; dividing it is not implemented yet; not changed",
            "is a polysurface; dividing it is not implemented yet; not changed",
            "is not a surface; not changed",
        ] {
            assert_eq!(text.matches(part).count(), 1, "{part}:\n{text}");
        }
        assert_eq!(text.matches("into 2 joined faces").count(), 2);
        assert_eq!(doc(&a).undo_count(), steps + 1, "one step for both");
        assert_eq!((edges(&a, good).1, edges(&a, other).1), (2, 2));
        for (k, was) in [trimmed, solid, curve].iter().zip(was) {
            assert_eq!(doc(&a).geometry_archive(*k).unwrap(), was);
        }
    }

    /// Picked after the command, with a wrong word at each step.
    #[test]
    fn surfaces_can_be_picked_and_wrong_words_change_nothing() {
        let mut a = app();
        let id = add(&mut a, folded());
        a.scene.selected.clear();
        typed(&mut a, "DivideAlongCreases\n");
        assert!(a
            .prompt()
            .starts_with("Select surfaces to divide along their creases"));
        typed(&mut a, "SplitAtKinks=Perhaps\n");
        assert!(said(&a).contains("SplitAtKinks must be Yes or No"));
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(edges(&a, id), (4, 1));
        a.scene.selected = vec![0];
        typed(&mut a, "DivideAlongCreases\n7\n");
        assert!(said(&a).contains("\"7\" is no option"), "{}", said(&a));
        assert_eq!(edges(&a, id), (4, 1));
        typed(&mut a, "\n");
        assert_eq!(edges(&a, id), (7, 2));
    }

    /// The divided form is what a saved file holds, with the exact kernel's shape measured
    /// again from it: two faces in the same exact box.
    #[test]
    fn a_divided_surface_survives_a_file_and_the_exact_kernel() {
        let mut a = app();
        let id = add(&mut a, folded());
        let exact = |a: &App| -> Option<(usize, Vec<f64>)> {
            let s = &doc(a).object(id).unwrap().master.as_ref()?.summary;
            let faces = s["face_types"].as_object()?.values();
            let bounds = s["bounds"].as_array()?.iter();
            Some((
                faces.map(|n| n.as_u64().unwrap() as usize).sum(),
                bounds.map(|v| v.as_f64().unwrap()).collect(),
            ))
        };
        if cfg!(feature = "exact") {
            let authority = a.history.authority.as_mut().unwrap();
            authority.doc.adopt_exact_masters();
        }
        let had = exact(&a);
        assert_eq!(had.is_some(), cfg!(feature = "exact"));
        typed(&mut a, "DivideAlongCreases\n\n");
        if let (Some((1, was)), Some((2, now))) = (&had, &exact(&a)) {
            assert_eq!((was.len(), now.len()), (6, 6));
            assert!(was.iter().zip(now).all(|(a, b)| (a - b).abs() < 1e-6));
        } else {
            assert_eq!((had, exact(&a)), (None, None));
        }
        let folder = std::env::temp_dir().join(format!("creases-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["divided.3dm", "divided.narwhal"] {
            let path = folder.join(name);
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let back = if name.ends_with("3dm") {
                hd::Document::open_3dm(&path)
            } else {
                hd::Document::open_narwhal(&path)
            }
            .unwrap();
            assert_eq!(back.what(id).unwrap().facts.faces, 2, "{name}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
