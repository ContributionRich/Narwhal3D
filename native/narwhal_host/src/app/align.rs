//! Align (#94, NEW in the native host): objects moved by their bounding boxes so their
//! bottoms, tops, left or right sides, or centres line up, in the active view's CPlane
//! (`AlignTo=CPlane`) or World XY (`AlignTo=World`).
//!
//! Each object is measured EXACTLY in the alignment frame (`placement_bounds_in`: OCCT on
//! the exact shape moved into the frame, never a display mesh), `pure_core::align` gives
//! the in-plane offsets, and every move goes through the document's exact transform (the
//! master and recipe move with the object) as ONE Undo record. Nothing moves along the
//! frame's z axis.
//!
//! Objects sharing a group align as ONE object (one box, one offset), as the help says.
//! OURS: the prompts' wording; `AlignTo` defaults to CPlane. The point and grip options (ToCurve, ToLine, ToFitPlane, ToPlane, 3Points) are
//! refused by name: they are not implemented yet.
use super::{edited, quiet, Kind, Running};
use crate::app::{App, Changed};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::align::{align_offsets, AlignMode};

/// The point and grip options, refused by name.
const NOT_YET: &[&str] = &["ToCurve", "ToLine", "ToFitPlane", "ToPlane", "3Points"];

pub(super) fn options(chosen: bool, mode: Option<AlignMode>, world: bool) -> Vec<String> {
    if !chosen || mode.is_some() {
        return Vec::new();
    }
    let mut v = vec![format!(
        "AlignTo={}",
        if world { "World" } else { "CPlane" }
    )];
    v.extend(AlignMode::ALL.iter().map(|(n, _)| n.to_string()));
    v.extend(NOT_YET.iter().map(|n| n.to_string()));
    v
}

pub(super) fn prompt(chosen: bool, mode: Option<AlignMode>) -> &'static str {
    match (chosen, mode) {
        (false, _) => "Select objects to align:",
        (true, None) => "Alignment:",
        (true, Some(AlignMode::Bottom)) => {
            "Bottom location. Press Enter to use the overall bounding box:"
        }
        (true, Some(AlignMode::Top)) => {
            "Top location. Press Enter to use the overall bounding box:"
        }
        (true, Some(AlignMode::Left)) => {
            "Left location. Press Enter to use the overall bounding box:"
        }
        (true, Some(AlignMode::Right)) => {
            "Right location. Press Enter to use the overall bounding box:"
        }
        (true, Some(_)) => "Center location. Press Enter to use the overall bounding box:",
    }
}

/// The alignment frame `[origin, x, y, z]`: the CPlane, or World.
fn frame(a: &App, world: bool) -> [P3; 4] {
    if world {
        [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
    } else {
        a.scene.camera().cplane
    }
}

/// Row-major world-to-frame rigid transform.
#[rustfmt::skip]
fn to_frame([o, x, y, z]: [P3; 4]) -> [f64; 16] {
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    [
        x[0], x[1], x[2], -dot(x, o),
        y[0], y[1], y[2], -dot(y, o),
        z[0], z[1], z[2], -dot(z, o),
        0.0, 0.0, 0.0, 1.0,
    ]
}

impl App {
    pub(super) fn align_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r: &mut Running = self.crv_tool.as_mut().expect("running");
        debug_assert_eq!(r.kind, Kind::Align);
        if opt == "AlignTo" {
            r.align_world = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("world") => true,
                Some("cplane") => false,
                None => !r.align_world,
                Some(v) => {
                    let m = format!("AlignTo: answer CPlane or World, not \"{v}\"");
                    return self.curve_tool_say(m, false);
                }
            };
            self.sync();
            return quiet();
        }
        if NOT_YET.contains(&opt) {
            return self.curve_tool_say(format!("Align {opt} is not implemented yet"), false);
        }
        let Some((_, m)) = AlignMode::ALL.iter().find(|(n, _)| *n == opt) else {
            return quiet();
        };
        r.align_mode = Some(*m);
        self.sync();
        quiet()
    }

    /// Aligns the chosen objects to the picked location `at` (world), or with `None` to
    /// the overall bounding box. Ends the command.
    pub(super) fn align_run(&mut self, at: Option<P3>) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, mode, world) = (r.set.clone(), r.align_mode.expect("chosen"), r.align_world);
        let f = frame(self, world);
        let m = to_frame(f);
        let a = self.history.authority.as_ref().expect("ensured");
        let mut bounds = Vec::with_capacity(ids.len());
        for id in &ids {
            match a.doc.placement_bounds_in(*id, &m) {
                Ok(b) => bounds.push(b),
                Err(e) => {
                    let msg = format!("Align: {}: {}", self.label_of(*id), e.message());
                    return self.curve_tool_end(msg, false);
                }
            }
        }
        let target = at.map(|q| {
            let d = [q[0] - f[0][0], q[1] - f[0][1], q[2] - f[0][2]];
            let dot = |a: P3| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
            [dot(f[1]), dot(f[2])]
        });
        // MEASURED help: "Groups are considered a single object" -- objects sharing a
        // group are one box and move by one offset.
        let units = group_units(&a.doc, &ids);
        let count = units.iter().max().map_or(0, |m| m + 1);
        let mut unit_bounds = vec![
            [
                f64::INFINITY,
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY
            ];
            count
        ];
        for (b, &u) in bounds.iter().zip(&units) {
            for k in 0..3 {
                unit_bounds[u][k] = unit_bounds[u][k].min(b[k]);
                unit_bounds[u][k + 3] = unit_bounds[u][k + 3].max(b[k + 3]);
            }
        }
        let Some(unit_offsets) = align_offsets(&unit_bounds, mode, target) else {
            return self.curve_tool_end("Align: invalid bounding box or location".into(), false);
        };
        let offsets: Vec<[f64; 2]> = units.iter().map(|&u| unit_offsets[u]).collect();
        let moves: Vec<(hd::Id, P3)> = ids
            .iter()
            .zip(&offsets)
            .filter(|(_, o)| **o != [0.0; 2])
            .map(|(id, [dx, dy])| (*id, [0, 1, 2].map(|k| dx * f[1][k] + dy * f[2][k])))
            .collect();
        if moves.is_empty() {
            return self.curve_tool_end(
                format!("Align {}: the objects are already aligned", mode.name()),
                false,
            );
        }
        let names: Vec<String> = moves
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms = moves
                .iter()
                .map(|(id, d)| (id.0, crate::geom::translation(*d)))
                .collect();
        }
        let res = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let d = moves.iter().find(|(k, _)| k.0 == *id).map(|(_, d)| *d);
                crate::geom::translate(g, d.unwrap_or([0.0; 3]))
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms.clear();
        }
        self.scene.rebuild();
        if let Err(e) = res {
            return self.curve_tool_end(format!("Align: {e}"), false);
        }
        let n = moves.len();
        let msg = format!("Aligned {} object(s) ({}; moved {n})", count, mode.name());
        let _ = self.curve_tool_end(msg, true);
        edited()
    }
}

/// Per id its alignment unit (0..): ids sharing any group are one unit, in first-seen
/// order; an ungrouped object is its own unit.
pub(super) fn group_units(doc: &hd::Document, ids: &[hd::Id]) -> Vec<usize> {
    let groups: Vec<Vec<hd::Id>> = ids
        .iter()
        .map(|id| {
            doc.object(*id)
                .map(|o| o.attributes.groups.clone())
                .unwrap_or_default()
        })
        .collect();
    // Union-find over the selection: two ids join when they share a group.
    let mut parent: Vec<usize> = (0..ids.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for i in 0..ids.len() {
        for j in 0..i {
            if groups[i].iter().any(|g| groups[j].contains(g)) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                parent[ri] = rj;
            }
        }
    }
    let mut unit_of_root = std::collections::HashMap::new();
    (0..ids.len())
        .map(|i| {
            let r = root(&mut parent, i);
            let next = unit_of_root.len();
            *unit_of_root.entry(r).or_insert(next)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{app, typed};
    use crate::app::App;
    use crate::document::Geometry;
    use narwhal_host_document as hd;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
            || a.prompts_seen.iter().any(|l| l.starts_with(line))
    }

    /// The ids of the objects, in the order they were made (taken before any edit: a
    /// modified object moves in the display list).
    fn ids(a: &App) -> Vec<[u8; 16]> {
        a.scene.doc.objects.iter().map(|o| o.id).collect()
    }

    /// The authoritative (exact) bounds of object `id`.
    fn bounds(a: &App, id: [u8; 16]) -> [f64; 6] {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.exact_bounds(hd::Id(id)).unwrap()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// Top aligns by the curve's TRUE top, not its control hull: the parabola through
    /// (0,0) (1,4) (2,0) peaks at y=2, so it rises 3 to meet the line at y=5 (by its
    /// hull it would rise 1). One Undo restores it, and the exact document moved too.
    #[test]
    fn top_uses_the_exact_bounds_and_is_one_undo() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n1,4,0\n2,0,0\n\n");
        typed(&mut a, "Line\n10,5,0\n12,5,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let o = ids(&a);
        assert!(near(bounds(&a, o[0])[4], 2.0), "{:?}", bounds(&a, o[0]));
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Align\n");
        assert!(said(&a, "Alignment ( AlignTo=CPlane  Bottom  Concentric  HorizCenter  Left  Right  Top  VertCenter  ToCurve  ToLine  ToFitPlane  ToPlane  3Points ):"));
        typed(&mut a, "Top\n");
        assert!(said(
            &a,
            "Top location. Press Enter to use the overall bounding box:"
        ));
        typed(&mut a, "\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Top; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let b = bounds(&a, o[0]);
        assert!(
            near(b[4], 5.0) && near(b[1], 3.0) && near(b[0], 0.0),
            "{b:?}"
        );
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|x| x.id == o[0])
            .unwrap();
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => assert!(near(c.cvs[1], 3.0), "{c:?}"),
            g => panic!("{g:?}"),
        }
        typed(&mut a, "Undo\n");
        assert!(near(bounds(&a, o[0])[4], 2.0), "{:?}", bounds(&a, o[0]));
        assert!(near(bounds(&a, o[1])[4], 5.0));
    }

    /// MEASURED help: a group is ONE object -- its members keep their relative layout and
    /// the group's overall box is what aligns.
    #[test]
    fn a_group_aligns_as_one_object() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        typed(&mut a, "Circle\n6,3,0\n2\n");
        typed(&mut a, "Circle\n20,0,0\n1\n");
        let o = ids(&a);
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Group\n");
        typed(&mut a, "SelCrv\nAlign\nl\n\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Left; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        // The group's left edge (-1) is the overall left: neither member moves.
        assert!(near(bounds(&a, o[0])[0], -1.0) && near(bounds(&a, o[1])[0], 4.0));
        assert!(near(bounds(&a, o[2])[0], -1.0), "{:?}", bounds(&a, o[2]));
    }

    /// A picked (typed) location is the target; only the aligned coordinate changes.
    #[test]
    fn a_location_moves_every_object_to_it() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        typed(&mut a, "Circle\n6,3,0\n2\n");
        let o = ids(&a);
        typed(&mut a, "SelCrv\nAlign\nl\n-4,9,0\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Left; moved 2)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let (b0, b1) = (bounds(&a, o[0]), bounds(&a, o[1]));
        assert!(near(b0[0], -4.0) && near(b0[1], -1.0), "{b0:?}");
        assert!(near(b1[0], -4.0) && near(b1[1], 1.0), "{b1:?}");
        // Concentric to the overall box: both centres meet at its centre.
        typed(&mut a, "SelCrv\nAlign\nConcentric\n\n");
        let (b0, b1) = (bounds(&a, o[0]), bounds(&a, o[1]));
        let c = |b: [f64; 6]| [(b[0] + b[3]) / 2.0, (b[1] + b[4]) / 2.0];
        assert!(
            near(c(b0)[0], c(b1)[0]) && near(c(b0)[1], c(b1)[1]),
            "{b0:?} {b1:?}"
        );
        assert!(near(c(b0)[0], -2.0) && near(c(b0)[1], 2.0), "{b0:?}");
    }

    /// In a rotated CPlane each object is measured tightly IN that plane: a unit circle
    /// spans x' -1..1 in a CPlane turned 45 degrees (its world box's corners would say
    /// -1.414..1.414), so Left brings the line to x' = -1. AlignTo=World uses world x.
    #[test]
    fn a_rotated_cplane_measures_tight_bounds_in_the_plane() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let s = std::f64::consts::FRAC_1_SQRT_2;
        // A line at x' = 5 along the rotated y axis.
        typed(
            &mut a,
            &format!(
                "Line\n{},{},0\n{},{},0\n",
                5.0 * s,
                5.0 * s,
                5.0 * s - s,
                5.0 * s + s
            ),
        );
        let o = ids(&a);
        a.scene.camera_mut().cplane = [[0.0; 3], [s, s, 0.0], [-s, s, 0.0], [0.0, 0.0, 1.0]];
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Align\nLeft\n\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Left; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let b = bounds(&a, o[1]);
        // The line now lies on x' = -1: its world x + y = -sqrt2.
        let x_of_centre = s * ((b[0] + b[3]) / 2.0 + (b[1] + b[4]) / 2.0);
        assert!(near(x_of_centre, -1.0), "{b:?}");
        typed(&mut a, "Undo\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Align\nAlignTo=World\n");
        assert!(said(&a, "Alignment ( AlignTo=World"));
        typed(&mut a, "Left\n\n");
        let b = bounds(&a, o[1]);
        assert!(near(b[0], -1.0), "{b:?}");
    }

    /// The point and grip options are refused by name; Enter at Alignment cancels.
    #[test]
    fn grip_options_are_refused_by_name() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        typed(&mut a, "SelCrv\nAlign\nToCurve\n");
        assert!(said(&a, "Align ToCurve is not implemented yet"));
        typed(&mut a, "\n");
        assert!(said(&a, "Cancelled"));
        let o = ids(&a);
        let b = bounds(&a, o[0]);
        assert!(near(b[0], -1.0), "{b:?}");
    }

    /// A solid's OCCT master moves with it (exact cylinder, still {CYLINDER:1, PLANE:2})
    /// as ONE Undo record for the whole alignment.
    #[cfg(feature = "exact")]
    #[test]
    fn a_solid_master_moves_exactly_in_one_undo() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":2,"height":4}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        typed(&mut a, "Box\n5,0,0\n8,2,0\n4\n");
        let o = ids(&a);
        assert_eq!(o.len(), 2, "{:?}", a.hud.cmd.transcript());
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Align\nRight\n\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Right; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let m = doc
            .object(hd::Id(o[0]))
            .unwrap()
            .master
            .clone()
            .expect("master");
        let b = &m.summary["bounds"];
        assert!(near(b[0].as_f64().unwrap(), 4.0), "{b:?}");
        assert!(near(b[3].as_f64().unwrap(), 8.0), "{b:?}");
        assert_eq!(
            m.summary["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 2})
        );
        typed(&mut a, "Undo\n");
        assert!(near(bounds(&a, o[0])[0], -2.0), "{:?}", bounds(&a, o[0]));
        // The box's exact brep archive moves exactly (never re-encoded from the display).
        let class = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            doc.object(hd::Id(o[1])).unwrap().geometry.class.clone()
        };
        let before = class(&a);
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Align\nLeft\n\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Left; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(class(&a), before);
        let b = bounds(&a, o[1]);
        assert!(
            near(b[0], -2.0) && near(b[3], 1.0) && near(b[4], 2.0),
            "{b:?}"
        );
    }

    /// A raw openNURBS brep from a project (no master, no recipe) moves only through the
    /// transform hand-off to the authority: its display form cannot be re-encoded.
    #[test]
    fn a_raw_brep_from_a_file_moves_in_one_undo() {
        // A box spanning x 5..8, y 0..2, z 0..4, saved as a plain brep in a project (no .3dm master adoption).
        let corners =
            [0.0, 4.0].map(|z| [[5.0, 0.0, z], [8.0, 0.0, z], [8.0, 2.0, z], [5.0, 2.0, z]]);
        let corners: [[f64; 3]; 8] = std::array::from_fn(|k| corners[k / 4][k % 4]);
        let mut file = hd::Document::new().unwrap();
        let layer = file.layers()[0].id;
        let bytes = hd::build::brep_box(corners).unwrap();
        let object = file.new_object(bytes, layer).unwrap();
        let mut t = file.begin("Box");
        t.add_object(object).unwrap();
        t.commit();
        let dir = std::env::temp_dir().join(format!("nw-align-raw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("raw.narwhal");
        file.save_narwhal(&path).unwrap();
        let (authority, doc) = crate::authority::Authority::open(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let scene = crate::app::Scene::new(doc, 800.0, 600.0);
        let mut a = App::open(authority, scene, crate::app::Mode::Shaded, 600);

        typed(&mut a, "Circle\n0,0,0\n1\n");
        let o = ids(&a);
        assert_eq!(o.len(), 2, "{:?}", a.hud.cmd.transcript());
        let raw = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            doc.object(hd::Id(o[0])).unwrap().master.is_none()
        };
        assert!(raw(&a));
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "Align\nLeft\n\n");
        assert!(
            said(&a, "Aligned 2 object(s) (Left; moved 1)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        assert!(raw(&a));
        let b = bounds(&a, o[0]);
        assert!(
            near(b[0], -1.0) && near(b[3], 2.0) && near(b[4], 2.0) && near(b[5], 4.0),
            "{b:?}"
        );
        typed(&mut a, "Undo\n");
        assert!(near(bounds(&a, o[0])[0], 5.0), "{:?}", bounds(&a, o[0]));
    }
}
