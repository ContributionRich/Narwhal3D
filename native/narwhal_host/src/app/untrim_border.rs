// SPDX-License-Identifier: GPL-3.0-or-later
//! UntrimBorder (#1635, NEW in the native host): the outer boundary of a trimmed surface
//! gives way to the natural boundary of the surface under it (a plane's: the rectangle
//! around the face), on the source's own surface; its holes stay. One edge of that boundary
//! is picked, or preselected (then the command runs at once).
//! Preselected surfaces (no edge) all lose their outer trim at once, in one Undo record; a
//! polysurface is refused by name there (pick the edge of the face you mean).
//!
//! * A face of a polysurface comes out of it first, as with ExtractSrf: the rest stays an
//!   open polysurface under its own id, the untrimmed face is a new surface on its layer.
//! * `KeepTrimObjects=Yes` also adds the removed boundary as exact curves.
//! * The edge of a hole is refused by name (UntrimHoles removes holes), and so are a seam
//!   and a boundary that is natural already.
//!
//! OURS: an edge two trimmed faces share does not say which of them is meant, so it is
//! refused with advice (another edge of the face, or ExtractSrf first); where only one of
//! the two is trimmed there, that one is taken.
//!
//! The OCCT work (geometry_core edge borders and face edit ops 9 and 10) runs on the exact
//! worker in a live session; the result is ONE Undo record.
use super::*;

const OP_UNTRIM_OUTER: u32 = 11;
const OP_OUTER_EDGES: u32 = 12;
const NAME: &str = "UntrimBorder";

impl App {
    /// A single preselected edge runs at once.
    pub(in crate::app) fn untrim_border_start(&mut self, mut r: Running) -> Changed {
        r.step = Step::Edges;
        self.exc = Some(r);
        let edges: Vec<(hd::Id, u32)> = (self.sel_parts.iter())
            .filter(|p| p.1 == narwhal_host_select::PartKind::Edge)
            .map(|&(obj, _, index)| (hd::Id(obj.to_le_bytes()), index))
            .collect();
        if let [(id, edge)] = edges[..] {
            return self.untrim_border_pick(id, edge);
        }
        // Help: "untrims all exterior trims of the selected surfaces" -- preselected
        // surfaces run at once, their holes kept, in ONE Undo record.
        let ids = self.selected_ids();
        if edges.is_empty() && !ids.is_empty() {
            return self.untrim_border_surfaces(&ids);
        }
        self.sync();
        quiet()
    }

    pub(in crate::app) fn untrim_border_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if text.is_empty() {
            return self.exc_end(format!("{NAME} cancelled"), false);
        }
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim(), Some(v.trim().to_lowercase())),
            None => (text, None),
        };
        if !opt.eq_ignore_ascii_case("KeepTrimObjects") {
            return self.exc_say(format!(
                "{NAME}: {text} -- typed edges are not implemented yet; pick the boundary edge"
            ));
        }
        r.keep_trims = match val.as_deref() {
            Some("yes") => true,
            Some("no") => false,
            None => !r.keep_trims,
            Some(_) => return self.exc_say(format!("{NAME}: KeepTrimObjects is Yes or No")),
        };
        self.sync();
        quiet()
    }

    /// The preselected surfaces `ids`: each one's outer trim gives way to its natural
    /// boundary. A polysurface is refused by name (its faces are untrimmed by edge).
    fn untrim_border_surfaces(&mut self, ids: &[hd::Id]) -> Changed {
        let Some(keep) = self.exc.as_ref().map(|r| r.keep_trims) else {
            return Changed::default();
        };
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(
                format!("{NAME}: no document: edits need the native document"),
                false,
            );
        };
        let mut work = Vec::new();
        for &id in ids {
            let label = self.label_of(id);
            let Some(master) = a.doc.object(id).and_then(|o| o.master.as_ref()) else {
                return self.exc_end(
                    format!("{NAME}: {label} is not a surface with an exact master"),
                    false,
                );
            };
            if face_count(master) != 1 {
                return self.exc_end(
                    format!(
                        "{NAME}: {label} is a polysurface -- select surfaces, or pick an \
                         outer boundary edge of the face you mean"
                    ),
                    false,
                );
            }
            match a.doc.master_source(id, NAME) {
                Ok((bytes, format)) => work.push((id, label, bytes, format)),
                Err(e) => return self.exc_end(format!("{NAME}: {label}: {}", e.message()), false),
            }
        }
        self.face_edit_spawn(Kind::UntrimBorder, move || surfaces_made(&work, keep))
    }

    /// Edge `edge` (0-based OCCT edge order) of object `id` picked.
    pub(in crate::app) fn untrim_border_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let Some(keep) = self.exc.as_ref().map(|r| r.keep_trims) else {
            return Changed::default();
        };
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(
                format!("{NAME}: no document: edits need the native document"),
                false,
            );
        };
        let Some(master) = a.doc.object(id).and_then(|o| o.master.as_ref()) else {
            return self.exc_say(format!(
                "{NAME}: {label} is not a surface with an exact master -- pick another edge"
            ));
        };
        let total = face_count(master) as u32;
        let (bytes, format) = match a.doc.master_source(id, NAME) {
            Ok(s) => s,
            Err(e) => return self.exc_say(format!("{NAME}: {label}: {}", e.message())),
        };
        self.face_edit_spawn(Kind::UntrimBorder, move || {
            made(id, &label, &bytes, format, total, edge, keep)
        })
    }
}

/// Every single-face surface in `work` with its outer trim removed; one refusal names the
/// surface and ends the whole command with nothing changed.
fn surfaces_made(
    work: &[(hd::Id, String, Arc<[u8]>, u32)],
    keep: bool,
) -> Result<FaceEditMade, String> {
    let err = |e: hd::Error| e.message().to_string();
    let mut made = FaceEditMade::default();
    for (id, label, bytes, format) in work {
        let grown = hd::Document::face_edited(bytes, OP_UNTRIM_OUTER, &[0], 0.0, *format)
            .map_err(|e| format!("{label}: {}", err(e)))?;
        made.replace.push((*id, prepared(grown)?.0));
        if keep {
            let rim = hd::Document::face_edited(bytes, OP_OUTER_EDGES, &[0], 0.0, *format);
            let rim = joined_curves(&rim.map_err(err)?)?;
            made.curves.extend(rim.into_iter().map(|c| (*id, c)));
        }
    }
    let kept = match made.curves.len() {
        0 => String::new(),
        n => format!(", kept them as {n} curve(s)"),
    };
    made.report = format!(
        "{NAME}: removed the outer trim of {} surface(s){kept}",
        work.len()
    );
    Ok(made)
}

/// The trimmed face whose outer boundary edge `edge` belongs to, and that face untrimmed.
fn untrimmed(bytes: &[u8], format: u32, edge: u32) -> Result<(u32, Vec<u8>), String> {
    let err = |e: hd::Error| e.message().to_string();
    let borders = hd::Document::edge_borders(bytes, edge).map_err(err)?;
    if borders.iter().any(|b| !b.outer) {
        return Err(
            "that is the edge of a hole -- pick an edge of the outer boundary (UntrimHoles \
             removes holes)"
                .into(),
        );
    }
    if borders.iter().all(|b| b.seam) {
        return Err("that edge is the seam of its surface, not its boundary".into());
    }
    let mut grown = Vec::new();
    let mut why = String::new();
    for b in borders.iter().filter(|b| !b.seam) {
        match hd::Document::face_edited(bytes, OP_UNTRIM_OUTER, &[b.face], 0.0, format) {
            Ok(face) => grown.push((b.face, face)),
            Err(e) => why = err(e),
        }
    }
    if grown.len() > 1 {
        return Err(
            "two trimmed faces share that edge -- pick another edge of the face you mean, or \
             take it out with ExtractSrf first"
                .into(),
        );
    }
    grown.pop().ok_or(why)
}

fn made(
    id: hd::Id,
    label: &str,
    bytes: &[u8],
    format: u32,
    total: u32,
    edge: u32,
    keep: bool,
) -> Result<FaceEditMade, String> {
    let err = |e: hd::Error| e.message().to_string();
    let (face, grown) = untrimmed(bytes, format, edge)?;
    let surface = prepared(grown)?.0;
    let mut curves = Vec::new();
    if keep {
        let rim = hd::Document::face_edited(bytes, OP_OUTER_EDGES, &[face], 0.0, format);
        curves = joined_curves(&rim.map_err(err)?)?
            .into_iter()
            .map(|c| (id, c))
            .collect();
    }
    let kept = match curves.len() {
        0 => String::new(),
        n => format!(", kept it as {n} curve(s)"),
    };
    let (replace, add, report) = if total == 1 {
        let report = format!("{NAME}: removed the outer trim of {label}{kept}");
        (vec![(id, surface)], Vec::new(), report)
    } else {
        let rest = hd::Document::faces_removed(bytes, &[face], format).map_err(|_| {
            format!("taking that face out would split {label} -- not implemented yet")
        })?;
        let report = format!(
            "{NAME}: took face {} out of {label} and removed its outer trim{kept}",
            face + 1
        );
        (vec![(id, prepared(rest)?.0)], vec![(id, surface)], report)
    };
    Ok(FaceEditMade {
        replace,
        delete: Vec::new(),
        add,
        curves,
        report,
        ..FaceEditMade::default()
    })
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::super::boolean_bg_tests::{doc, wait};
    use super::super::super::tests::typed;
    use super::super::tests::{last, summary, with_fixture};
    use super::*;
    use narwhal_host_select::PartKind;
    use serde_json::json;

    fn edges(kind: u32, count: u32, want: &str) -> Vec<u32> {
        (0..count)
            .filter(|&e| {
                let (mut a, id) = with_fixture(kind, false);
                typed(&mut a, "UntrimBorder\n");
                a.untrim_border_pick(id, e);
                last(&a).contains(want)
            })
            .collect()
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        let of = |g: &Geometry| match g {
            Geometry::Curve(c) => Some(c.clone()),
            _ => None,
        };
        (a.scene.doc.objects.iter())
            .filter_map(|o| of(&o.geometry))
            .collect()
    }

    extern "C" {
        fn narwhal_geometry_core_surface_properties_v1(
            input: *const u8,
            length: usize,
            epsilon: f64,
            output: *mut f64,
        ) -> i32;
    }

    fn area(a: &App, id: hd::Id) -> f64 {
        let b = doc(a).object(id).unwrap().master.clone().unwrap().bintools;
        let mut out = [0.0; 5];
        let p = out.as_mut_ptr();
        let s =
            unsafe { narwhal_geometry_core_surface_properties_v1(b.as_ptr(), b.len(), 1e-9, p) };
        assert_eq!(s, 0);
        out[0]
    }

    fn state(a: &App) -> Vec<([u8; 16], usize)> {
        doc(a)
            .objects()
            .map(|o| (o.id.0, o.master.as_ref().map_or(0, |m| m.bintools.len())))
            .collect()
    }

    /// The issue's case: a disk with a square hole gives the square around the disk with the
    /// hole as it was; the kept trim is the exact circle; one Undo step.
    #[test]
    fn untrim_border_of_a_disk_keeps_its_square_hole_in_one_undo() {
        let rim = edges(18, 5, "removed the outer trim");
        assert_eq!(rim.len(), 1, "{rim:?}");
        for keep in [false, true] {
            let (mut a, id) = with_fixture(18, false);
            let (undos, before) = (doc(&a).undo_count(), state(&a));
            typed(&mut a, "UntrimBorder\n");
            assert_eq!(
                a.prompt(),
                "Select outer boundary edge to untrim ( KeepTrimObjects=No ):"
            );
            if keep {
                typed(&mut a, "KeepTrimObjects=Maybe\n");
                assert!(last(&a).contains("is Yes or No"), "{}", last(&a));
                typed(&mut a, "KeepTrimObjects\n");
                assert!(a.prompt().contains("KeepTrimObjects=Yes"), "{}", a.prompt());
            }
            a.untrim_border_pick(id, rim[0]);
            assert_eq!(last(&a).contains("kept it as 1 curve(s)"), keep);
            assert!(a.exc.is_none(), "the command ended");
            let s = summary(&a, id);
            assert_eq!(s["face_types"], json!({"PLANE": 1}));
            assert_eq!(s["bounds"], json!([-1.0, -1.0, 0.0, 1.0, 1.0, 0.0]));
            assert!((area(&a, id) - 3.75).abs() < 1e-9, "{}", area(&a, id));
            let c = curves(&a);
            assert_eq!(c.len(), usize::from(keep));
            for c in &c {
                assert!(c.rational && c.order == 3);
                let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, true);
                let n = n.unwrap();
                let (t0, t1) = n.domain();
                for k in 0..=8 {
                    let p = n.point(t0 + (t1 - t0) * f64::from(k) / 8.0);
                    assert!((p[0] * p[0] + p[1] * p[1] - 1.0).abs() < 1e-12, "{p:?}");
                }
            }
            assert_eq!(doc(&a).undo_count(), undos + 1, "one Undo step");
            typed(&mut a, "Undo\n");
            assert_eq!(state(&a), before);
        }
    }

    #[test]
    fn untrim_border_refuses_hole_edges_seams_and_natural_boundaries() {
        assert_eq!(edges(18, 5, "edge of a hole").len(), 4);
        // The square with a round hole: its four sides are natural already.
        assert_eq!(edges(1, 5, "already has the natural boundary").len(), 4);
        assert_eq!(edges(1, 5, "UntrimHoles").len(), 1);
        assert_eq!(edges(10, 3, "the seam of its surface").len(), 1);
        let (mut a, id) = with_fixture(18, false);
        let (undos, before) = (doc(&a).undo_count(), state(&a));
        let hole = edges(18, 5, "edge of a hole")[0];
        typed(&mut a, "UntrimBorder\n");
        a.untrim_border_pick(id, hole);
        assert!(a.exc.is_none());
        assert_eq!((doc(&a).undo_count(), state(&a)), (undos, before));
    }

    /// A cylinder's rim belongs to its cap and its side; only the cap is trimmed there.
    #[test]
    fn untrim_border_takes_a_cap_out_of_a_solid() {
        let rims = edges(10, 3, "took face");
        assert_eq!(rims.len(), 2, "{rims:?}");
        let (mut a, id) = with_fixture(10, false);
        let (undos, before) = (doc(&a).undo_count(), state(&a));
        typed(&mut a, "UntrimBorder\nKeepTrimObjects=Yes\n");
        a.untrim_border_pick(id, rims[0]);
        assert_eq!(
            summary(&a, id)["face_types"],
            json!({"PLANE": 1, "CYLINDER": 1}),
            "the rest keeps its id"
        );
        let added: Vec<hd::Id> = doc(&a)
            .objects()
            .filter(|o| o.master.is_some() && o.id != id)
            .map(|o| o.id)
            .collect();
        assert_eq!(added.len(), 1);
        let s = summary(&a, added[0]);
        assert_eq!(s["face_types"], json!({"PLANE": 1}));
        assert!((area(&a, added[0]) - 4.0).abs() < 1e-9);
        assert_eq!(curves(&a).len(), 1);
        assert_eq!(doc(&a).undo_count(), undos + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(state(&a), before);
    }

    /// Two trimmed faces on one edge: refused there, each taken by its own edges.
    #[test]
    fn untrim_border_asks_for_an_edge_of_one_face() {
        assert_eq!(edges(19, 5, "two trimmed faces share that edge").len(), 1);
        assert_eq!(edges(19, 5, "took face").len(), 4);
    }

    /// Help: "untrims all exterior trims of the selected surfaces" -- both preselected disks
    /// become squares, their square holes kept, in one Undo step.
    #[test]
    fn preselected_surfaces_all_lose_their_outer_trim_in_one_undo() {
        let (mut a, first) = with_fixture(18, false);
        let n = unsafe { narwhal_geometry_core_face_edit_fixture_v1(18, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        unsafe { narwhal_geometry_core_face_edit_fixture_v1(18, b.as_mut_ptr(), b.len()) };
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(b)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        let second = hd::Id(a.scene.doc.objects.last().unwrap().id);
        a.scene.selected = vec![0, 1];
        let (undos, before) = (doc(&a).undo_count(), state(&a));
        typed(&mut a, "UntrimBorder\n");
        assert!(
            last(&a).contains("removed the outer trim of 2 surface(s)"),
            "{}",
            last(&a)
        );
        for id in [first, second] {
            assert_eq!(summary(&a, id)["face_types"], json!({"PLANE": 1}));
            assert!((area(&a, id) - 3.75).abs() < 1e-9, "{}", area(&a, id));
        }
        assert_eq!(doc(&a).undo_count(), undos + 1, "one Undo step");
        typed(&mut a, "Undo\n");
        assert_eq!(state(&a), before);
    }

    extern "C" {
        fn narwhal_geometry_core_face_edit_fixture_v1(kind: u32, out: *mut u8, cap: usize) -> i64;
    }

    #[test]
    fn a_preselected_edge_untrims_at_once_and_enter_or_esc_cancel() {
        let rim = edges(18, 5, "removed the outer trim")[0];
        let (mut a, id) = with_fixture(18, true);
        let part = (u128::from_le_bytes(id.0), PartKind::Edge, rim);
        a.sel_parts = vec![part];
        typed(&mut a, "UntrimBorder\n");
        wait(&mut a);
        assert!(last(&a).contains("removed the outer trim"), "{}", last(&a));
        assert!((area(&a, id) - 3.75).abs() < 1e-9);
        let undos = doc(&a).undo_count();
        a.sel_parts.clear();
        typed(&mut a, "UntrimBorder\n\n");
        assert_eq!(last(&a), "UntrimBorder cancelled");
        typed(&mut a, "UntrimBorder\n");
        a.exc_cancel();
        assert_eq!(last(&a), "UntrimBorder cancelled");
        assert!(a.exc.is_none());
        assert_eq!(doc(&a).undo_count(), undos);
    }
}
