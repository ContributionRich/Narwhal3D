// SPDX-License-Identifier: GPL-3.0-or-later
//! MergeCoplanarFace (#1503), SplitFace (#1504) and CutVolume (#1505), NEW in the native
//! host (run through `exactcmds`' face and object picking):
//!
//! * MergeCoplanarFace: two picked adjacent faces of one polysurface that lie on one plane
//!   become one face on that plane (geometry_core face edit op 8: OCCT UnifySameDomain with
//!   every other edge kept, so nothing else changes). `MergeAllCoplanar=Yes`: the one
//!   picked face's whole connected same-plane region. Curved faces never merge.
//! * SplitFace: one picked face of a polysurface split in place along its own surface's
//!   isocurve(s) through a picked point (`Direction=U/V/Both`, `Toggle`; geometry_core
//!   `face_split_v1`: the isocurve cut to the face, OCCT Splitter). Every piece keeps the
//!   face's own surface; a closed solid stays closed.
//! * CutVolume: the exact volume of the common part of a closed object and a box
//!   (geometry_core `shape_common_v1`: OCCT Common, measured exactly); the document is
//!   unchanged.
//!
//! All OCCT work runs on the exact worker in a live session; an edit is ONE Undo record.
//!
//! OURS (reported): faces are picked in the viewport (typed faces are not implemented
//! yet); SplitFace draws a polyline on the face by default (reference help), each segment
//! exact on a planar face -- a curved face is refused by name, since pulling a segment onto
//! it would approximate; `IsoCurves` splits at a point instead; `SelectCurves` and
//! `Mode=Pull/Project` are not implemented yet and say so; a SplitFace point is taken where the pick ray meets the
//! picked face's shown triangle and then put on the exact face (its nearest point);
//! CutVolume's box is any closed object of six planar faces, `InfinitePlane` is not
//! implemented yet; meshes are refused by name.
use super::exactcmds::{quiet, Kind, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use serde_json::{json, Value};

/// SplitFace's `Direction` option value.
pub(super) fn direction_name(d: u32) -> &'static str {
    match d {
        0 => "U",
        1 => "V",
        _ => "Both",
    }
}

/// Where the ray `o + t d` meets the plane of the triangle `t3` (None: parallel).
pub(super) fn ray_plane(o: P3, d: P3, t3: [P3; 3]) -> Option<P3> {
    let sub = |a: P3, b: P3| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (e1, e2) = (sub(t3[1], t3[0]), sub(t3[2], t3[0]));
    let n = [
        e1[1] * e2[2] - e1[2] * e2[1],
        e1[2] * e2[0] - e1[0] * e2[2],
        e1[0] * e2[1] - e1[1] * e2[0],
    ];
    let den = dot(n, d);
    if den.abs() < 1e-15 * dot(n, n).sqrt() {
        return None;
    }
    let t = dot(n, sub(t3[0], o)) / den;
    Some([o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t])
}

impl App {
    /// MergeCoplanarFace / SplitFace: preselected faces are picked already.
    pub(super) fn face_pick_start(&mut self, mut r: Running) -> Changed {
        for &(obj, part, index) in &self.sel_parts {
            if part == narwhal_host_select::PartKind::Face {
                r.faces.push((hd::Id(obj.to_le_bytes()), index));
            }
        }
        r.step = Step::Faces;
        self.exc = Some(r);
        if let Some(c) = self.face_pick_advance() {
            return c;
        }
        self.sync();
        quiet()
    }

    /// After a face pick: MergeCoplanarFace runs once it has its faces (two, or one with
    /// MergeAllCoplanar); SplitFace asks for the point. None: keep picking.
    pub(super) fn face_pick_advance(&mut self) -> Option<Changed> {
        let r = self.exc.as_mut()?;
        let name = r.kind.name();
        match r.kind {
            Kind::MergeCoplanarFace => {
                let need = if r.all_coplanar { 1 } else { 2 };
                if r.faces.len() < need {
                    return None;
                }
                if r.faces.len() > need || r.faces.iter().any(|f| f.0 != r.faces[0].0) {
                    r.faces.clear();
                    self.sel_parts.clear();
                    return Some(self.exc_say(format!(
                        "{name}: pick {need} face(s) of one polysurface -- pick again"
                    )));
                }
                Some(self.face_edit_run())
            }
            Kind::Inset => {
                if r.faces.is_empty() {
                    return None;
                }
                if r.faces.len() > 1 {
                    r.faces.clear();
                    self.sel_parts.clear();
                    return Some(self.exc_say(format!("{name}: pick one face -- pick again")));
                }
                let (id, face) = r.faces[0];
                r.step = Step::InsetDistance(id, face);
                self.sync();
                Some(quiet())
            }
            Kind::SplitFace => {
                if r.faces.is_empty() {
                    return None;
                }
                if r.faces.len() > 1 {
                    r.faces.clear();
                    self.sel_parts.clear();
                    return Some(
                        self.exc_say(format!("{name}: pick one face to split -- pick again")),
                    );
                }
                let (id, face) = r.faces[0];
                r.step = Step::SplitPoint(id, face);
                self.sync();
                Some(quiet())
            }
            Kind::FoldFace | Kind::RefitTrim => self.poly_face_picked(),
            _ => None,
        }
    }

    pub(super) fn split_face_point_prompt(&self, r: &Running) -> String {
        if r.split_iso {
            return format!(
                "Point on the face for the isocurves ( Direction={} Toggle SelectCurves ):",
                direction_name(r.direction)
            );
        }
        // Reference help: the default draws a polyline on the face.
        match r.split_points.len() {
            0 => "Start of splitting polyline ( IsoCurves SelectCurves ):".into(),
            1 => "Next point of splitting polyline ( Undo ):".into(),
            _ => "Next point of splitting polyline. Press Enter when done ( Undo ):".into(),
        }
    }

    /// A SplitFace option (`Direction`, `Toggle`; the curve modes are not implemented yet).
    pub(super) fn split_face_option(
        &mut self,
        opt: &str,
        val: Option<&str>,
        text: &str,
    ) -> Changed {
        let is = |o: &str| opt.eq_ignore_ascii_case(o);
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if is("IsoCurves") {
            r.split_iso = true;
            r.split_points.clear();
        } else if is("Undo") && !r.split_iso {
            r.split_points.pop();
        } else if is("Direction") {
            r.direction = match val {
                Some("u") => 0,
                Some("v") => 1,
                Some("both") => 2,
                _ => {
                    return self.exc_say("SplitFace: Direction is U, V or Both".into());
                }
            };
        } else if is("Toggle") {
            r.direction = match r.direction {
                0 => 1,
                1 => 0,
                d => d,
            };
        } else if is("SelectCurves") || is("Mode") {
            return self.exc_say(format!(
                "SplitFace: {opt} is not implemented yet -- split by isocurves (pick a point)"
            ));
        } else {
            return self.exc_say(format!("SplitFace: unknown option {text}"));
        }
        self.sync();
        quiet()
    }

    /// Typed input at SplitFace's point prompt: a point, an option, or Enter (cancel).
    pub(super) fn split_face_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            let drawn = self
                .exc
                .as_ref()
                .filter(|r| !r.split_iso && r.split_points.len() >= 2)
                .map(|r| r.split_points.clone());
            if let Some(points) = drawn {
                return self.split_face_polyline_run(points);
            }
            return self.exc_end("SplitFace cancelled".into(), false);
        }
        let v: Vec<f64> = text
            .split(',')
            .filter_map(|t| t.trim().parse().ok())
            .collect();
        if v.len() == 3 && text.split(',').count() == 3 {
            return self.split_face_point([v[0], v[1], v[2]]);
        }
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim().to_string(), Some(v.trim().to_lowercase())),
            None => (text.to_string(), None),
        };
        if opt.contains(',') || opt.parse::<f64>().is_ok() {
            return self.exc_say(format!("SplitFace: {text} is not a point (x,y,z)"));
        }
        self.split_face_option(&opt, val.as_deref(), text)
    }

    /// A click at SplitFace's point prompt: where the pick ray meets the face's shown
    /// triangle under the cursor.
    pub(super) fn split_face_click(&mut self, x: f64, y: f64) -> Changed {
        let hit = self.face_hit(x, y).and_then(|(_, _, tri)| {
            let (o, d) = self.view_camera(x, y)?.ray(x, y);
            ray_plane(o, d, tri)
        });
        match hit {
            Some(p) => self.split_face_point(p),
            None => self.exc_say("SplitFace: pick a point on the face".into()),
        }
    }

    /// A SplitFace point: with IsoCurves it splits at once, else it is the next vertex of
    /// the drawn polyline.
    fn split_face_point(&mut self, p: P3) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if r.split_iso {
            return self.split_face_run(p);
        }
        r.split_points.push(p);
        self.sync();
        quiet()
    }

    /// The face's exact master bytes and its label, or the ended command's message.
    fn split_face_source(
        &mut self,
        id: hd::Id,
    ) -> Result<(std::sync::Arc<[u8]>, u32, String), Changed> {
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return Err(self.exc_end(
                "SplitFace: no document: edits need the native document".into(),
                false,
            ));
        };
        let source = match a.doc.object(id).and_then(|o| o.master.as_ref()) {
            Some(_) => a.doc.master_source(id, "SplitFace"),
            None => {
                return Err(self.exc_end(
                    format!(
                        "SplitFace: {label} is not a surface or polysurface with an exact master"
                    ),
                    false,
                ))
            }
        };
        match source {
            Ok((bytes, format)) => Ok((bytes, format, label)),
            Err(e) => Err(self.exc_end(format!("SplitFace: {label}: {}", e.message()), false)),
        }
    }

    /// Split the picked face by the drawn polyline (exact segments on a planar face).
    fn split_face_polyline_run(&mut self, points: Vec<P3>) -> Changed {
        let Some(Step::SplitPoint(id, face)) = self.exc.as_ref().map(|r| r.step) else {
            return Changed::default();
        };
        let (bytes, format, label) = match self.split_face_source(id) {
            Ok(s) => s,
            Err(c) => return c,
        };
        self.face_edit_spawn(Kind::SplitFace, move || {
            let split = hd::Document::face_split_polyline(&bytes, face, &points, format)
                .map_err(|e| format!("{label}: {}", e.message()))?;
            let (prepared, faces) = prepared(split)?;
            Ok(FaceEditMade::replaced(
                id,
                prepared,
                format!(
                    "SplitFace: split face {} of {label} by the drawn polyline: {faces} faces",
                    face + 1
                ),
            ))
        })
    }

    fn split_face_run(&mut self, p: P3) -> Changed {
        let Some((Step::SplitPoint(id, face), direction)) =
            self.exc.as_ref().map(|r| (r.step, r.direction))
        else {
            return Changed::default();
        };
        let label = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(
                "SplitFace: no document: edits need the native document".into(),
                false,
            );
        };
        let source = match a.doc.object(id).and_then(|o| o.master.as_ref()) {
            Some(_) => a.doc.master_source(id, "SplitFace"),
            None => {
                return self.exc_end(
                    format!(
                        "SplitFace: {label} is not a surface or polysurface with an exact master"
                    ),
                    false,
                )
            }
        };
        let (bytes, format) = match source {
            Ok(s) => s,
            Err(e) => return self.exc_end(format!("SplitFace: {label}: {}", e.message()), false),
        };
        self.face_edit_spawn(Kind::SplitFace, move || {
            let err = |e: hd::Error| e.message().to_string();
            let split = hd::Document::face_split_iso(&bytes, face, p, direction, format)
                .map_err(|e| format!("{label}: {}", err(e)))?;
            let (prepared, faces) = prepared(split)?;
            Ok(FaceEditMade::replaced(
                id,
                prepared,
                format!(
                    "SplitFace: split face {} of {label} by its {} isocurve{}: {faces} faces",
                    face + 1,
                    direction_name(direction),
                    if direction == 2 { "s" } else { "" }
                ),
            ))
        })
    }

    /// CutVolume: one preselected object is the closed object.
    pub(super) fn cut_volume_start(&mut self, mut r: Running) -> Changed {
        let ids = self.selected_ids();
        r.step = Step::CutObject;
        self.exc = Some(r);
        if let [id] = ids[..] {
            return self.cut_volume_pick(id);
        }
        self.sync();
        quiet()
    }

    pub(super) fn cut_volume_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.exc_end("CutVolume cancelled".into(), false);
        }
        let opt = text.split('=').next().unwrap_or("").trim();
        if opt.eq_ignore_ascii_case("InfinitePlane") || opt.eq_ignore_ascii_case("IP") {
            return self.exc_say("CutVolume: InfinitePlane is not implemented yet".into());
        }
        self.exc_say(format!(
            "CutVolume: {text} -- typed objects are not implemented yet; pick the objects"
        ))
    }

    pub(super) fn cut_volume_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let Some(id) = self.scene.doc.objects.get(k as usize).map(|o| hd::Id(o.id)) else {
            return Changed::default();
        };
        self.cut_volume_pick(id)
    }

    /// The closed object, then the box: checked by their exact summaries.
    fn cut_volume_pick(&mut self, id: hd::Id) -> Changed {
        let Some(step) = self.exc.as_ref().map(|r| r.step) else {
            return Changed::default();
        };
        let label = self.label_of(id);
        if let Some(Geometry::Mesh { .. }) = self.geometry_of(id) {
            return self.exc_say(format!(
                "CutVolume: {label} is a mesh (meshes are not implemented yet) -- pick another"
            ));
        }
        let summary = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.object(id))
            .and_then(|o| o.master.as_ref())
            .map(|m| m.summary.as_ref().clone());
        let Some(s) = summary else {
            return self.exc_say(format!(
                "CutVolume: {label} is not a surface or polysurface with an exact master -- \
                 pick another"
            ));
        };
        if s.get("airtight") != Some(&Value::Bool(true)) {
            return self.exc_say(format!(
                "CutVolume: {label} is not closed -- pick a closed object"
            ));
        }
        match step {
            Step::CutObject => {
                self.exc.as_mut().expect("running").step = Step::CutBox(id);
                self.sync();
                quiet()
            }
            Step::CutBox(first) if first == id => {
                self.exc_say("CutVolume: pick a box other than the first object".into())
            }
            Step::CutBox(first) => {
                if s.get("face_types") != Some(&json!({"PLANE": 6})) {
                    return self.exc_say(format!(
                        "CutVolume: {label} is not a box (a closed object of six planar faces) \
                         -- pick a box"
                    ));
                }
                self.cut_volume_run(first, id)
            }
            _ => Changed::default(),
        }
    }

    fn cut_volume_run(&mut self, object: hd::Id, cutter: hd::Id) -> Changed {
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end("CutVolume: no document".into(), false);
        };
        let unit = super::measure::unit_name(a.doc.units().0);
        let sources = (
            a.doc.master_source(object, "CutVolume"),
            a.doc.master_source(cutter, "CutVolume"),
        );
        let ((x, _), (b, _)) = match sources {
            (Ok(x), Ok(b)) => (x, b),
            (Err(e), _) | (_, Err(e)) => {
                return self.exc_end(format!("CutVolume: {}", e.message()), false)
            }
        };
        self.face_edit_spawn(Kind::CutVolume, move || {
            let report = match hd::Document::common_volume(&x, &b) {
                Ok(v) => format!(
                    "CutVolume: volume = {} cubic {unit}",
                    narwhal_command_core::text::format_g(v)
                ),
                Err(e) => format!("CutVolume: {}", e.message()),
            };
            Ok(FaceEditMade::report_only(report))
        })
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::facecmds::tests::{at_z, face_where, last, select, summary, with_fixture};
    use super::super::tests::typed;
    use super::*;

    extern "C" {
        fn narwhal_geometry_core_face_edit_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    /// Adds geometry_core face-edit fixture `kind` to `a` as a recipe-less master object.
    fn add_fixture(a: &mut App, kind: u32) -> hd::Id {
        let n =
            unsafe { narwhal_geometry_core_face_edit_fixture_v1(kind, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_face_edit_fixture_v1(kind, b.as_mut_ptr(), b.len()) },
            n
        );
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(b)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn faces(a: &App, id: hd::Id) -> u64 {
        summary(a, id)["face_types"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_u64().unwrap())
            .sum()
    }

    fn x_span(s: &serde_json::Map<String, Value>, lo: f64, hi: f64) -> bool {
        let b = &s["bounds"];
        (b[0].as_f64().unwrap() - lo).abs() < 1e-9 && (b[3].as_f64().unwrap() - hi).abs() < 1e-9
    }

    fn preselect(a: &mut App, id: hd::Id, fs: &[u32]) {
        a.sel_parts = fs
            .iter()
            .map(|&f| {
                (
                    u128::from_le_bytes(id.0),
                    narwhal_host_select::PartKind::Face,
                    f,
                )
            })
            .collect();
    }

    /// The two top faces of two abutting unmerged boxes become one; nothing else changes;
    /// ONE Undo record, and Undo brings both back.
    #[test]
    fn merge_coplanar_face_merges_only_the_picked_pair_in_one_undo() {
        let (mut a, id) = with_fixture(0, false);
        let left = face_where(&a, id, |s| at_z(s, 1.0) && x_span(s, 0.0, 1.0));
        let right = face_where(&a, id, |s| at_z(s, 1.0) && x_span(s, 1.0, 2.0));
        preselect(&mut a, id, &[left, right]);
        let undos = doc(&a).undo_count();
        typed(&mut a, "MergeCoplanarFace\n");
        assert_eq!(last(&a), "MergeCoplanarFace: merged faces, 10 faces to 9");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let s = summary(&a, id);
        assert_eq!(s["face_types"], json!({"PLANE": 9}));
        assert_eq!(s["airtight"], Value::Bool(true));
        typed(&mut a, "Undo\n");
        assert_eq!(faces(&a, id), 10);
        // Picked after the command starts: it runs at the second face.
        typed(&mut a, "MergeCoplanarFace\n");
        assert!(
            a.prompt().starts_with("Select first face"),
            "{}",
            a.prompt()
        );
        a.exc_pick_face(id, left + 1);
        assert!(a.face_pick_advance().is_none());
        assert!(
            a.prompt().starts_with("Select adjacent coplanar face"),
            "{}",
            a.prompt()
        );
        a.exc_pick_face(id, right + 1);
        a.face_pick_advance().expect("runs");
        assert_eq!(faces(&a, id), 9);
    }

    /// Faces on two planes are refused with the reason and no Undo record; MergeAllCoplanar
    /// merges the picked face's region only.
    #[test]
    fn merge_coplanar_face_refuses_two_planes_and_merges_a_region() {
        let (mut a, id) = with_fixture(0, false);
        let left = face_where(&a, id, |s| at_z(s, 1.0) && x_span(s, 0.0, 1.0));
        let bottom = face_where(&a, id, |s| at_z(s, 0.0) && x_span(s, 1.0, 2.0));
        preselect(&mut a, id, &[left, bottom]);
        let undos = doc(&a).undo_count();
        typed(&mut a, "MergeCoplanarFace\n");
        assert!(
            last(&a).contains("not two adjacent planar faces on one plane"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos);
        assert_eq!(faces(&a, id), 10);
        a.sel_parts.clear();
        typed(&mut a, "MergeCoplanarFace\nMergeAllCoplanar=Yes\n");
        assert!(
            a.prompt().contains("MergeAllCoplanar=Yes"),
            "{}",
            a.prompt()
        );
        a.exc_pick_face(id, bottom + 1);
        a.face_pick_advance().expect("runs");
        assert_eq!(faces(&a, id), 9, "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos + 1);
    }

    /// The drilled box's top split by its isocurves through a typed point: two pieces (U),
    /// four (Both); the solid stays closed, same volume; ONE Undo record each.
    #[test]
    fn split_face_by_isocurves_through_a_point() {
        for (option, pieces) in [("IsoCurves\n", 2u64), ("IsoCurves\nDirection=Both\n", 4)] {
            let (mut a, id) = with_fixture(2, false);
            let top = face_where(&a, id, |s| at_z(s, 4.0));
            preselect(&mut a, id, &[top]);
            let undos = doc(&a).undo_count();
            let volume = summary(&a, id)["volume"].as_f64().unwrap();
            typed(&mut a, &format!("SplitFace\n{option}"));
            assert!(
                a.prompt().starts_with("Point on the face"),
                "{}",
                a.prompt()
            );
            typed(&mut a, "0.5,0.5,4\n");
            assert!(
                last(&a).starts_with("SplitFace: split face"),
                "{}",
                last(&a)
            );
            assert_eq!(doc(&a).undo_count(), undos + 1);
            let s = summary(&a, id);
            assert_eq!(s["face_types"], json!({"PLANE": 5 + pieces, "CYLINDER": 1}));
            assert_eq!(s["airtight"], Value::Bool(true));
            assert!((s["volume"].as_f64().unwrap() - volume).abs() < 1e-9);
            typed(&mut a, "Undo\n");
            assert_eq!(faces(&a, id), 7);
        }
    }

    /// Reference help: SplitFace's default draws a polyline across the face; Enter splits.
    /// The drilled box's top becomes two planar pieces, still airtight, in ONE Undo; Undo
    /// drops the last point; a curved face is refused by name with no Undo record.
    #[test]
    fn split_face_by_a_drawn_polyline() {
        let (mut a, id) = with_fixture(2, false);
        let top = face_where(&a, id, |s| at_z(s, 4.0));
        preselect(&mut a, id, &[top]);
        let undos = doc(&a).undo_count();
        let volume = summary(&a, id)["volume"].as_f64().unwrap();
        typed(&mut a, "SplitFace\n");
        assert!(
            a.prompt().starts_with("Start of splitting polyline"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "-1,0.5,4\n3,3,4\nUndo\n5,0.5,4\n");
        assert!(
            a.prompt().contains("Press Enter when done"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\n");
        assert!(
            last(&a).starts_with("SplitFace: split face") && last(&a).contains("polyline"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let s = summary(&a, id);
        assert_eq!(s["face_types"], json!({"PLANE": 7, "CYLINDER": 1}));
        assert_eq!(s["airtight"], Value::Bool(true));
        assert!((s["volume"].as_f64().unwrap() - volume).abs() < 1e-9);

        let (mut a, id) = with_fixture(10, false);
        let side = face_where(&a, id, |s| s["face_types"] == json!({"CYLINDER": 1}));
        let undos = doc(&a).undo_count();
        preselect(&mut a, id, &[side]);
        typed(&mut a, "SplitFace\n1,0,0.5\n1,0,2.5\n\n");
        assert!(
            last(&a).contains("curved face by a polyline is not implemented yet"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).undo_count(), undos);
    }

    /// A ruling of a closed cylinder side does not divide it: refused, no Undo record; the
    /// circle (Toggle back to U) does. The curve modes say "not implemented yet".
    #[test]
    fn split_face_refuses_a_ruling_and_names_the_curve_modes() {
        let (mut a, id) = with_fixture(10, false);
        let side = face_where(&a, id, |s| s["face_types"] == json!({"CYLINDER": 1}));
        let undos = doc(&a).undo_count();
        typed(&mut a, "SplitFace\nIsoCurves\nToggle\n");
        assert!(a.prompt().contains("Direction=V"), "{}", a.prompt());
        a.exc_pick_face(id, side + 1);
        a.face_pick_advance().expect("asks for the point");
        typed(&mut a, "SelectCurves\n");
        assert!(
            last(&a).contains("SelectCurves is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, "1,0,1.5\n");
        assert!(
            last(&a).contains("does not divide that face"),
            "{}",
            last(&a)
        );
        // The refused face stays picked: SplitFace again takes it at once.
        assert_eq!(doc(&a).undo_count(), undos);
        typed(&mut a, "SplitFace\nIsoCurves\n");
        assert!(
            a.prompt().starts_with("Point on the face"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "1,0,1.5\n");
        assert_eq!(
            summary(&a, id)["face_types"],
            json!({"PLANE": 2, "CYLINDER": 2})
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
    }

    /// In a live session SplitFace and CutVolume run on the worker: nothing measured on the
    /// UI thread, and the results equal the synchronous ones.
    #[test]
    fn split_face_and_cut_volume_run_on_the_worker() {
        let run = |background: bool| {
            let (mut a, id) = with_fixture(2, background);
            let top = face_where(&a, id, |s| at_z(s, 4.0));
            preselect(&mut a, id, &[top]);
            typed(&mut a, "SplitFace\n-1,0.5,4\n5,0.5,4\n");
            let before = counters();
            typed(&mut a, "\n");
            if background {
                assert!(a.exact_job_running());
                assert_eq!(counters(), before, "no OCCT work on the UI thread");
                wait(&mut a);
            }
            (summary(&a, id), last(&a), doc(&a).undo_count())
        };
        assert_eq!(run(true), run(false));
    }

    /// A radius-1 cylinder on the corner of a 2x1x1 box: the exact quarter-cylinder volume
    /// pi/4; the document is unchanged. Not closed, not a box and no overlap say why.
    #[test]
    fn cut_volume_reports_the_exact_common_volume() {
        let (mut a, boxed) = with_fixture(0, false);
        select(&mut a, boxed);
        typed(&mut a, "MergeAllCoplanarFaces\n");
        assert_eq!(summary(&a, boxed)["face_types"], json!({"PLANE": 6}));
        let cylinder = add_fixture(&mut a, 10);
        let drilled = add_fixture(&mut a, 2);
        let open = add_fixture(&mut a, 1);
        let torus = add_fixture(&mut a, 9);
        let undos = doc(&a).undo_count();
        a.scene.selected.clear();
        typed(&mut a, "CutVolume\n");
        assert!(
            a.prompt().starts_with("Select a closed surface"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "IP\n");
        assert!(
            last(&a).contains("InfinitePlane is not implemented yet"),
            "{}",
            last(&a)
        );
        a.cut_volume_pick(open);
        assert!(last(&a).contains("is not closed"), "{}", last(&a));
        a.cut_volume_pick(cylinder);
        assert_eq!(a.prompt(), "Select cutting box:");
        a.cut_volume_pick(drilled);
        assert!(last(&a).contains("is not a box"), "{}", last(&a));
        a.cut_volume_pick(boxed);
        let text = last(&a);
        let v: f64 = text
            .strip_prefix("CutVolume: volume = ")
            .and_then(|t| t.split(' ').next())
            .and_then(|t| t.parse().ok())
            .unwrap_or_else(|| panic!("{text}"));
        assert!((v - std::f64::consts::FRAC_PI_4).abs() < 1e-6, "{text}");
        assert!(text.ends_with("cubic millimeters"), "{text}");
        assert_eq!(doc(&a).undo_count(), undos, "a report changes nothing");
        assert!(a.exc.is_none());
        typed(&mut a, "CutVolume\n");
        a.cut_volume_pick(torus);
        a.cut_volume_pick(boxed);
        assert_eq!(last(&a), "CutVolume: they have no common volume");
    }

    #[test]
    fn the_three_commands_are_wired() {
        for n in ["MergeCoplanarFace", "SplitFace", "CutVolume"] {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(crate::help_lines::help_line(n).is_some(), "{n}");
        }
        // On the toolbars and menus (MergeCoplanarFace, SplitFace); CutVolume is typed.
        for n in ["mergecoplanarface", "splitface"] {
            assert!(crate::app::HOST_DISPATCH_KEYS.contains(&n), "{n}");
        }
        assert!(!crate::app::HOST_DISPATCH_KEYS.contains(&"cutvolume"));
    }

    #[test]
    fn ray_meets_the_triangle_plane() {
        let t = [[0.0, 0.0, 4.0], [1.0, 0.0, 4.0], [0.0, 1.0, 4.0]];
        let p = ray_plane([0.5, 0.5, 10.0], [0.0, 0.0, -1.0], t).unwrap();
        assert_eq!(p, [0.5, 0.5, 4.0]);
        let p = ray_plane([3.0, 2.0, 10.0], [0.0, 0.6, -0.8], t).unwrap();
        assert!(
            (p[1] - 6.5).abs() < 1e-12 && (p[2] - 4.0).abs() < 1e-12,
            "{p:?}"
        );
        assert!(ray_plane([0.0, 0.0, 10.0], [1.0, 0.0, 0.0], t).is_none());
    }
}
