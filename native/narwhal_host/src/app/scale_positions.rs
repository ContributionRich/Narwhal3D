//! SPDX-License-Identifier: GPL-3.0-or-later
//! ScalePositions (#94, NEW in the native host): the distances of the chosen objects to a
//! base point are scaled by a factor, typed or from two reference points. Each object only
//! moves (`narwhal_pure_core::xform_affine::scale_positions`), so it keeps its exact
//! geometry, size and orientation. All moves are ONE Undo record. `Copy=Yes` leaves the
//! originals and adds each moved copy (one Undo record); `Mode=1D` and `2D` are not
//! implemented yet.
//!
//! OURS: the prompts; an object's position is the centre of its exact bounding box; objects
//! sharing a group are one object with one box, as for Align; the factor must be positive,
//! and Enter at the factor cancels, since no factor is offered.
use super::Session;
use crate::app::curves1::align::group_units;
use crate::app::{App, Changed};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::xform_affine::scale_positions;

const NAME: &str = "ScalePositions";
pub(super) const SELECT: &str = "Select objects to scale the positions of:";
pub(super) const BASE: &str = "Base point:";
pub(super) const FACTOR: &str = "Scale factor or first reference point:";
pub(super) const REFERENCE_AT_BASE: &str =
    "ScalePositions: the first reference point is the base point; pick another";

/// The centre of each unit's box: the union of the exact boxes of its objects.
fn centres(
    doc: &hd::Document,
    ids: &[hd::Id],
    units: &[usize],
) -> Result<Vec<P3>, (hd::Id, String)> {
    let count = units.iter().max().map_or(0, |m| m + 1);
    let mut boxes = vec![[[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]]; count];
    for (id, &u) in ids.iter().zip(units) {
        let b = doc.placement_bounds(*id);
        let b = b.map_err(|e| (*id, e.message().trim().to_string()))?;
        for k in 0..3 {
            boxes[u][0][k] = boxes[u][0][k].min(b[k]);
            boxes[u][1][k] = boxes[u][1][k].max(b[k + 3]);
        }
    }
    let middle = |[lo, hi]: [P3; 2]| [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
    Ok(boxes.into_iter().map(middle).collect())
}

impl App {
    /// Moves every chosen object to `factor` times its distance from the base point.
    pub(super) fn scale_positions_by(&mut self, factor: f64) -> Changed {
        let s: &mut Session = self.xf();
        let (ids, base) = (s.set.clone(), s.origin);
        let Some(a) = self.history.authority.as_ref() else {
            return self.curve_tool_end(format!("{NAME}: no document"), false);
        };
        let units = group_units(&a.doc, &ids);
        let centres = match centres(&a.doc, &ids, &units) {
            Ok(c) => c,
            Err((id, e)) => {
                let name = self.label_of(id);
                return self.curve_tool_end(
                    format!("{NAME}: '{name}' has no position ({e}); nothing changed"),
                    false,
                );
            }
        };
        let Some(by) = scale_positions(base, factor, &centres) else {
            return self.curve_tool_say(
                format!("{NAME}: the scale factor must be greater than 0"),
                false,
            );
        };
        let moves: Vec<_> = ids
            .iter()
            .zip(&units)
            .filter(|(_, &u)| by[u] != [0.0; 3])
            .map(|(id, &u)| (*id, crate::geom::translation(by[u])))
            .collect();
        if moves.is_empty() {
            let why = if factor == 1.0 {
                "the factor is 1"
            } else {
                "every object is at the base point"
            };
            return self.curve_tool_end(format!("{NAME}: {why}; nothing changed"), false);
        }
        let copy = self.xf().copy;
        let res = if copy {
            let pairs: Vec<(String, [f64; 16])> = moves
                .iter()
                .filter_map(|(id, m)| Some((self.display_name(*id)?, *m)))
                .collect();
            crate::app::copy_pairs(&mut self.history, &mut self.scene.doc, &pairs)
                .map(|_| pairs.len())
        } else {
            self.xf_each(&moves)
        };
        self.scene.rebuild();
        let verb = if copy { "copied" } else { "moved" };
        match res {
            Ok(n) => self.curve_tool_end(
                format!(
                    "{NAME}: {verb} {n} object(s), factor {}",
                    super::shown(factor)
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use narwhal_host_document as hd;

    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn ids(a: &App) -> Vec<hd::Id> {
        a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect()
    }
    fn bounds(a: &App, id: hd::Id) -> [f64; 6] {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.placement_bounds(id).unwrap()
    }
    fn all(a: &App, ids: &[hd::Id]) -> Vec<[f64; 6]> {
        ids.iter().map(|id| bounds(a, *id)).collect()
    }
    /// Every box is the wanted one within 1e-9.
    #[track_caller]
    fn same(got: &[[f64; 6]], want: &[[f64; 6]]) {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            let off = g.iter().zip(w).map(|(g, w)| (g - w).abs());
            assert!(off.fold(0.0, f64::max) < 1e-9, "{g:?} is not {w:?}");
        }
    }

    /// A 2 x 2 x 2 box about (5,1,1), a circle of radius 1 about (-3,0,0), a point (0,4,0).
    fn three(a: &mut App) -> Vec<hd::Id> {
        typed(a, "Box\n4,0,0\n6,2,0\n2\nCircle\n-3,0,0\n1\nPoint\n0,4,0\n");
        ids(a)
    }

    /// By hand from the base (1,0,0): the box centre goes 4,1,1 on, the circle's -4,0,0 and
    /// the point -1,4,0. Sizes stay, it is one Undo step, and a saved file has it all.
    #[test]
    fn scale_positions_moves_each_object_whole() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let o = three(&mut a);
        let (before, n) = (all(&a, &o), undos(&a));
        same(&before[..1], &[[4., 0., 0., 6., 2., 2.]]);
        typed(&mut a, "SelAll\nScalePositions\n1,0,0\n2\n");
        let moved = [
            [8., 1., 1., 10., 3., 3.],
            [-8., -1., 0., -6., 1., 0.],
            [-1., 8., 0., -1., 8., 0.],
        ];
        same(&all(&a, &o), &moved);
        assert_eq!(undos(&a), n + 1);
        let said = log(&a);
        assert!(
            said.contains("ScalePositions: moved 3 object(s), factor 2"),
            "{said}"
        );

        let dir = std::env::temp_dir().join(format!("nw-scale-positions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("moved.3dm");
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        doc.save_3dm_copy(&file).unwrap();
        let read = hd::Document::open_3dm(&file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let read: Vec<_> = o
            .iter()
            .map(|id| read.placement_bounds(*id).unwrap())
            .collect();
        same(&read, &moved);

        typed(&mut a, "Undo\n");
        same(&all(&a, &o), &before);
        typed(&mut a, "Redo\n");
        same(&all(&a, &o), &moved);
    }

    /// B56: Copy=Yes leaves the originals where they were and adds the moved copies in ONE
    /// Undo step; Mode=1D is named as not implemented yet.
    #[test]
    fn scale_positions_copy_keeps_the_originals() {
        let mut a = app();
        let o = three(&mut a);
        let (before, n) = (all(&a, &o), undos(&a));
        typed(
            &mut a,
            "SelAll\nScalePositions\nCopy=Yes\nMode=1D\n1,0,0\n2\n",
        );
        assert!(
            log(&a).contains("ScalePositions: Mode=1D is not implemented yet"),
            "{}",
            log(&a)
        );
        same(&all(&a, &o), &before);
        let copies: Vec<hd::Id> = ids(&a).into_iter().filter(|id| !o.contains(id)).collect();
        assert_eq!(copies.len(), 3, "{}", log(&a));
        same(
            &all(&a, &copies),
            &[
                [8., 1., 1., 10., 3., 3.],
                [-8., -1., 0., -6., 1., 0.],
                [-1., 8., 0., -1., 8., 0.],
            ],
        );
        assert_eq!(undos(&a), n + 1);
        assert!(
            log(&a).contains("ScalePositions: copied 3 object(s), factor 2"),
            "{}",
            log(&a)
        );
    }

    /// The factor is the second reference distance over the first: 3 over 2.
    #[test]
    fn scale_positions_takes_two_reference_points() {
        let mut a = app();
        typed(&mut a, "Point\n4,0,0\nPoint\n0,0,-2\n");
        let o = ids(&a);
        typed(&mut a, "SelAll\nScalePositions\n0,0,0\n0,2,0\n3,0,0\n");
        same(
            &all(&a, &o),
            &[[6., 0., 0., 6., 0., 0.], [0., 0., -3., 0., 0., -3.]],
        );
    }

    /// Two grouped points about (3,0,0) keep their distance; the third is on its own.
    #[test]
    fn scale_positions_moves_a_group_as_one() {
        let mut a = app();
        typed(&mut a, "Point\n2,0,0\nPoint\n4,0,0\nPoint\n0,1,0\n");
        let o = ids(&a);
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Group\n");
        typed(&mut a, "SelAll\nScalePositions\n0,0,0\n3\n");
        same(
            &all(&a, &o),
            &[
                [8., 0., 0., 8., 0., 0.],
                [10., 0., 0., 10., 0., 0.],
                [0., 3., 0., 0., 3., 0.],
            ],
        );
    }

    /// Nothing to do, a factor that is none and Esc: no change and no Undo step.
    #[test]
    fn scale_positions_refuses_by_name() {
        let mut a = app();
        let o = three(&mut a);
        let (before, n) = (all(&a, &o), undos(&a));
        for (answers, why) in [
            ("1,0,0\n1\n", "the factor is 1; nothing changed"),
            ("1,0,0\n0\n", "the scale factor must be greater than 0"),
            ("1,0,0\n-2\n", "the scale factor must be greater than 0"),
            (
                "1,0,0\n1,0,0\n2,0,0\n",
                "the first reference point is the base point",
            ),
            (
                "1,0,0\n2,0,0\n1,0,0\n",
                "the scale factor must be greater than 0",
            ),
            ("1,0,0\n\n", ""),
        ] {
            let from = a.hud.cmd.transcript().len();
            typed(&mut a, &format!("SelAll\nScalePositions\n{answers}"));
            let said = a.hud.cmd.transcript()[from..].join("\n");
            assert!(said.contains(why), "{answers:?}: {said}");
            if why.is_empty() {
                assert!(
                    a.crv_tool.is_none() && !said.contains("factor is 1"),
                    "{said}"
                );
            }
            a.key(crate::app::Key::Esc, 0, "");
            assert!(a.crv_tool.is_none(), "{answers:?}");
            assert_eq!((all(&a, &o), undos(&a)), (before.clone(), n), "{answers:?}");
        }
        a.scene.selected = vec![2];
        a.sync();
        typed(&mut a, "ScalePositions\n0,4,0\n5\n");
        let said = log(&a);
        assert!(
            said.contains("every object is at the base point; nothing changed"),
            "{said}"
        );
        assert_eq!((all(&a, &o), undos(&a)), (before, n));
    }

    /// A cylinder of the exact kernel is moved, not rebuilt: same faces, same volume.
    #[cfg(feature = "exact")]
    #[test]
    fn scale_positions_keeps_an_exact_solid() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":1,"height":2}"#).unwrap();
        let solid = crate::document::Geometry::Solid(crate::exact::Source::Master(bytes));
        a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        let o = ids(&a);
        let master = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            let m = doc.object(o[0]).unwrap().master.clone().expect("master");
            serde_json::Value::Object((*m.summary).clone())
        };
        let before = master(&a);
        let b = bounds(&a, o[0]);
        // Its centre is (0,0,1): from (-3,0,1) it goes 3 on.
        typed(&mut a, "SelAll\nScalePositions\n-3,0,1\n2\n");
        same(
            &all(&a, &o),
            &[[b[0] + 3., b[1], b[2], b[3] + 3., b[4], b[5]]],
        );
        let after = master(&a);
        assert_eq!(after["face_types"], before["face_types"], "{after}");
        assert_eq!(after["airtight"], true, "{after}");
        let volume = |v: &serde_json::Value| v["volume"].as_f64().unwrap();
        assert!((volume(&after) - volume(&before)).abs() < 1e-9, "{after}");
    }
}
