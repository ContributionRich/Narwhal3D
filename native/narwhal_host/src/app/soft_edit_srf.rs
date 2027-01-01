//! SPDX-License-Identifier: GPL-3.0-or-later
//! SoftEditSrf (#1867): a picked place on an untrimmed surface is moved to a picked point,
//! and the move fades out smoothly along the surface, over `U_Distance` along U and
//! `V_Distance` along V (`narwhal_pure_core::soft_edit_surface`). `FixEdges` keeps the edges
//! (`FixBoundaries` is taken for it too), and `DirConstraint` keeps the move on the line
//! through the place along the surface's normal, its U or its V direction there. Places are
//! picked and moved until Enter, and the whole run is ONE Undo step; Esc leaves the surface
//! as it was.
//!
//! Only control points move, so degree, knots and weights stay, and the picked place lands
//! exactly on the point, or with a `DirConstraint` on the point of the line nearest to it.
//!
//! OURS: how the distance along the surface is measured (see there); the first distances
//! offered are both a quarter of the longer middle line of the surface; `Distance` sets both
//! at once; `FixEdges` is `No` at first, as `FixEnds` of `SoftEditCrv` is; the place is the
//! picked one itself, not snapped to the closest edit point yet; the preview by isocurves;
//! the wording.
use super::bend::New;
use super::end_bulge::{srf_point, srf_wires, surface_geometry};
use super::*;
use crate::app::dir::surface_derivs;
use crate::document::{Face, NurbsSurface};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::cplane::cross;
use narwhal_pure_core::nearest::closest_on_nurbs_surface;
use narwhal_pure_core::nurbs_record::SurfaceRecord;
use narwhal_pure_core::soft_edit_surface::{length, Refusal, SoftEdit};

/// The line that `DirConstraint` keeps a move on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Along {
    #[default]
    Any,
    Normal,
    U,
    V,
}

const ALONG: [(&str, Along); 4] = [
    ("None", Along::Any),
    ("SrfNormal", Along::Normal),
    ("UTangent", Along::U),
    ("VTangent", Along::V),
];

/// A picked place, ready to be moved.
struct Place {
    at: [f64; 2],
    from: P3,
    /// The unit direction that DirConstraint leaves.
    line: Option<P3>,
    edit: SoftEdit,
}

impl Place {
    /// Where the place goes for a picked point.
    fn target(&self, q: P3) -> P3 {
        let Some(u) = self.line else {
            return q;
        };
        let d = sub(q, self.from);
        let t: f64 = (0..3).map(|k| d[k] * u[k]).sum();
        std::array::from_fn(|k| self.from[k] + t * u[k])
    }
}

/// The options, the surface after the edits so far and the place in hand.
#[derive(Default)]
pub(super) struct Session {
    copy: bool,
    hold: bool,
    along: Along,
    /// The typed distances along U and V, else `quarter`.
    distance: [Option<f64>; 2],
    quarter: f64,
    work: Option<NurbsSurface>,
    edits: usize,
    place: Option<Place>,
}

impl Session {
    pub(super) fn wants_place(&self) -> bool {
        self.place.is_none()
    }

    fn distances(&self) -> [f64; 2] {
        self.distance.map(|d| d.unwrap_or(self.quarter))
    }

    /// The distances as the messages tell them.
    fn told(&self) -> String {
        let [u, v] = self.distances();
        if u == v {
            return py_format_g(u);
        }
        format!("{} in U and {} in V", py_format_g(u), py_format_g(v))
    }

    pub(super) fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let [u, v] = self.distances();
        let along = ALONG.iter().find(|a| a.1 == self.along);
        vec![
            format!("U_Distance={}", py_format_g(u)),
            format!("V_Distance={}", py_format_g(v)),
            format!("FixEdges={}", yn(self.hold)),
            format!("DirConstraint={}", along.map_or("", |a| a.0)),
            format!("Copy={}", yn(self.copy)),
        ]
    }

    /// Names that are taken but not offered: the option and its value.
    pub(super) fn alias(text: &str) -> Option<(&'static str, Option<String>)> {
        let (name, value) = match text.split_once('=') {
            Some((n, v)) => (n.trim(), Some(v.trim().to_string())),
            None => (text.trim(), None),
        };
        let known = [("FixBoundaries", "FixEdges"), ("Distance", "Distance")];
        let found = known.iter().find(|k| k.0.eq_ignore_ascii_case(name))?;
        Some((found.1, value))
    }

    fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "Distance" | "U_Distance" | "V_Distance" => {
                let v = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| format!("{option}: type a distance above 0, as {option}=2"))?;
                if option != "V_Distance" {
                    self.distance[0] = Some(v);
                }
                if option != "U_Distance" {
                    self.distance[1] = Some(v);
                }
            }
            "DirConstraint" => {
                let now = ALONG.iter().position(|a| a.1 == self.along).unwrap_or(0);
                let named = |v: String| ALONG.iter().position(|a| a.0.eq_ignore_ascii_case(&v));
                let next = value.map_or(Some((now + 1) % ALONG.len()), named);
                let next =
                    next.ok_or("DirConstraint must be None, SrfNormal, UTangent or VTangent")?;
                self.along = ALONG[next].1;
            }
            "Copy" => self.copy = yes(value, self.copy).ok_or("Copy must be Yes or No")?,
            _ => self.hold = yes(value, self.hold).ok_or("FixEdges must be Yes or No")?,
        }
        Ok(())
    }

    /// The direction DirConstraint leaves a move at the place.
    fn line(&self, s: &NurbsSurface, at: [f64; 2]) -> Result<Option<P3>, String> {
        if self.along == Along::Any {
            return Ok(None);
        }
        let (_, u, v) = surface_derivs(s, at[0], at[1]).ok_or("has invalid data")?;
        let unit = |d: P3| {
            let n = dist(d, [0.0; 3]);
            (n.is_finite() && n > 1e-12).then(|| d.map(|c| c / n))
        };
        let (along, what) = match self.along {
            Along::U => (unit(u), "U direction"),
            Along::V => (unit(v), "V direction"),
            _ => {
                let n = unit(u).zip(unit(v)).and_then(|(u, v)| cross(u, v));
                (n.and_then(unit), "normal")
            }
        };
        let none = || format!("has no {what} there; use DirConstraint=None or another place");
        along.map(Some).ok_or_else(none)
    }

    /// The place at these parameters, with the options as they are.
    fn take(&self, s: &NurbsSurface, at: [f64; 2]) -> Result<Place, String> {
        let from = srf_point(s, at[0], at[1]).ok_or("has invalid data")?;
        let edit = SoftEdit::new(&record(s), at, self.distances(), self.hold).map_err(|e| {
            let distance = self.told();
            match e {
                Refusal::Invalid => "has invalid data".to_string(),
                Refusal::Far => format!(
                    "has no control point within the distance of {distance} to move there; \
                     type a larger one, or rebuild the surface with more points"
                ),
                Refusal::Held => format!(
                    "has only control points of its fixed edges within the distance of \
                     {distance} there"
                ),
            }
        })?;
        let line = self.line(s, at)?;
        Ok(Place {
            at,
            from,
            line,
            edit,
        })
    }
}

fn record(s: &NurbsSurface) -> SurfaceRecord {
    SurfaceRecord {
        rational: true,
        order: s.order,
        count: s.count,
        knots: s.knots.clone(),
        cvs: s.cvs.clone(),
    }
}

fn moved(s: &NurbsSurface, place: &Place, q: P3) -> NurbsSurface {
    NurbsSurface {
        cvs: place.edit.moved(&s.cvs, sub(q, place.from)),
        ..s.clone()
    }
}

impl App {
    /// The surface of the object, or why it is not taken.
    fn soft_edit_srf_of(&self, id: hd::Id) -> Result<NurbsSurface, &'static str> {
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow");
        }
        let g = self.geometry_of(id).ok_or("is gone")?;
        let trimmed = "is a trimmed surface, which is not implemented yet";
        match g {
            _ if self.trimmed_surface(&id.0).is_some() => Err(trimmed),
            Geometry::Brep { mut faces, edges } => {
                if crate::authority::surface_object(&faces, &edges) {
                    Ok(faces.remove(0).surface)
                } else if faces.len() == 1 {
                    Err(trimmed)
                } else {
                    Err("is a polysurface, which is not implemented yet")
                }
            }
            Geometry::Solid(_) => Err("is a polysurface or a solid, which is not implemented yet"),
            _ => Err("is not a surface"),
        }
    }

    /// The surface with the edits so far.
    fn soft_edit_srf_now(&self) -> Option<(hd::Id, NurbsSurface)> {
        let r = self.crv_tool.as_ref()?;
        let id = r.first?;
        let work = r.soft_edit_srf.work.clone();
        Some((id, work.or_else(|| self.soft_edit_srf_of(id).ok())?))
    }

    pub(super) fn soft_edit_srf_prompt(&self) -> &'static str {
        let r = self.crv_tool.as_ref().expect("running");
        match (r.first.is_some(), r.soft_edit_srf.wants_place()) {
            (false, _) => "Select surface to edit:",
            (true, true) => "Point on surface to move. Press Enter when done:",
            (true, false) => "Point to move to:",
        }
    }

    pub(super) fn soft_edit_srf_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        self.scene.selected.clear();
        let quarter = self
            .soft_edit_srf_of(id)
            .and_then(|s| length(&record(&s)).ok_or("has invalid data"));
        let quarter = match quarter {
            Ok(l) => 0.25 * l,
            Err(e) => {
                let e = format!("SoftEditSrf: '{}' {e}", self.label_of(id));
                return self.curve_tool_say(e, false);
            }
        };
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.soft_edit_srf.quarter = quarter;
        self.ask_curve_tool();
        quiet()
    }

    /// An option. A place in hand is kept, and what moves with it changes.
    pub(super) fn soft_edit_srf_set(&mut self, option: &str, value: Option<String>) -> Changed {
        let now = self.soft_edit_srf_now();
        let s = &mut self.crv_tool.as_mut().expect("running").soft_edit_srf;
        if let Err(e) = s.set(option, value) {
            return self.curve_tool_say(format!("SoftEditSrf: {e}"), false);
        }
        if let (Some(at), Some((id, now))) = (s.place.take().map(|p| p.at), now) {
            match s.take(&now, at) {
                Ok(place) => s.place = Some(place),
                Err(e) => {
                    let e = format!("SoftEditSrf: '{}' {e}", self.label_of(id));
                    return self.curve_tool_say(e, false);
                }
            }
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Where a click takes hold: what was snapped to, else the place of the surface that is
    /// seen there.
    pub(super) fn soft_edit_srf_place(&self, x: f64, y: f64) -> Option<P3> {
        let snapped = self.snapped(x, y);
        if let Some(s) = snapped.as_ref().filter(|s| s.kind.is_some()) {
            return Some(s.point);
        }
        let (_, surface) = self.soft_edit_srf_now()?;
        let (o, d) = self.view_camera(x, y)?.ray(x, y);
        let face = Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        crate::app::step_geom::ray_hit(&face, o, d, 0.0)
            .map(|h| h.point)
            .or(snapped.map(|s| s.point))
    }

    /// The line that the cursor is kept on while a place is moved with a DirConstraint.
    pub(in crate::app) fn soft_edit_srf_axis(&self) -> Option<(P3, P3)> {
        let r = self.crv_tool.as_ref()?;
        let place = r.soft_edit_srf.place.as_ref()?;
        Some((place.from, place.line?))
    }

    /// The place (the nearest one of the surface), then where it goes.
    pub(super) fn soft_edit_srf_point(&mut self, q: P3) -> Changed {
        let Some((id, now)) = self.soft_edit_srf_now() else {
            return self.curve_tool_end("SoftEditSrf: the surface is gone".into(), false);
        };
        let still = 1e-3 * self.model_tolerance();
        let s = &mut self.crv_tool.as_mut().expect("running").soft_edit_srf;
        if let Some(place) = s.place.take() {
            let q = place.target(q);
            // The place was found by a search: it is where it is but for the last digits.
            if dist(q, place.from) <= still {
                let e = "SoftEditSrf: the point is where the place is; nothing moved";
                return self.curve_tool_say(e.into(), false);
            }
            s.work = Some(moved(&now, &place, q));
            s.edits += 1;
            let said = format!(
                "SoftEditSrf: moved by {} with a falloff of {}",
                py_format_g(dist(q, place.from)),
                s.told()
            );
            return self.curve_tool_say(said, false);
        }
        let found = closest_on_nurbs_surface(
            now.order,
            now.count,
            now.knots.clone(),
            &now.cvs,
            now.rational,
            q,
            1e-9,
        );
        let place = found
            .map_err(|_| "has no closest point there".to_string())
            .and_then(|c| s.take(&now, [c.u, c.v]));
        match place {
            Ok(place) => s.place = Some(place),
            Err(e) => {
                let e = format!("SoftEditSrf: '{}' {e}", self.label_of(id));
                return self.curve_tool_say(e, false);
            }
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Display only: the surface with the place in hand at the cursor, else as it is so far.
    pub(super) fn soft_edit_srf_wires(&self, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let Some((_, now)) = self.soft_edit_srf_now() else {
            return Vec::new();
        };
        let s = &self.crv_tool.as_ref().expect("running").soft_edit_srf;
        match (&s.place, cursor) {
            (Some(place), Some(q)) => {
                srf_wires(&moved(&now, place, place.target(q)), Some(place.at))
            }
            _ if s.work.is_some() => srf_wires(&now, None),
            _ => Vec::new(),
        }
    }

    /// Enter: the edits go into the document as ONE Undo step.
    pub(super) fn soft_edit_srf_finish(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let s = &r.soft_edit_srf;
        let (Some(id), Some(work)) = (r.first, s.work.clone()) else {
            return self.curve_tool_end("SoftEditSrf: nothing changed".into(), false);
        };
        let (copy, edits) = (s.copy, s.edits);
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let new = vec![(id, New::Shape(surface_geometry(work)))];
        let done = match copy {
            true => self.bend_copies("SoftEditSrf", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("SoftEditSrf: {e}"), false);
        }
        let what = if copy { "a copy of the" } else { "the" };
        let s = if edits == 1 { "" } else { "s" };
        let said = format!("SoftEditSrf: {what} surface changed ({edits} edit{s})");
        self.curve_tool_end(said, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn last(a: &App) -> hd::Id {
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        last(a)
    }

    /// A flat bicubic square, 10 by 10, with 7 by 7 control points, `slope` up along x.
    fn plane(slope: f64) -> Geometry {
        let k = [0., 0., 0., 2.5, 5., 7.5, 10., 10., 10.];
        let site = |i: usize| k[i..i + 3].iter().sum::<f64>() / 3.0;
        surface_geometry(NurbsSurface {
            order: [4, 4],
            count: [7, 7],
            knots: [k.to_vec(), k.to_vec()],
            cvs: (0..49)
                .flat_map(|i| [site(i / 7), site(i % 7), slope * site(i / 7), 1.0])
                .collect(),
            rational: false,
        })
    }

    fn surface(a: &App, id: hd::Id) -> NurbsSurface {
        a.soft_edit_srf_of(id).unwrap()
    }

    fn z(s: &NurbsSurface, u: f64, v: f64) -> f64 {
        srf_point(s, u, v).unwrap()[2]
    }

    fn run(a: &mut App, id: hd::Id, keys: &str) {
        let name = id.to_uuid_string();
        typed(a, &format!("SelNone\nSoftEditSrf\n{name}\n"));
        if !keys.is_empty() {
            typed(a, &format!("{keys}\n"));
        }
    }

    /// A flat 10 by 10 plane lifted 2 at its centre: the edges stay and 2 is its peak.
    #[test]
    fn a_plane_is_lifted_at_its_centre_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane(0.));
        let (before, n) = (surface(&a, id), undos(&a));
        typed(&mut a, "SoftEditSrf\n");
        assert_eq!(a.prompt(), "Select surface to edit:");
        typed(&mut a, &format!("{}\n", id.to_uuid_string()));
        assert_eq!(
            a.prompt(),
            "Point on surface to move. Press Enter when done ( U_Distance=2.5  V_Distance=2.5  \
             FixEdges=No  DirConstraint=None  Copy=No ):"
        );
        // The nearest place on the surface is taken.
        typed(&mut a, "Distance=6\nFixEdges=Yes\n5,5,1\n");
        assert!(
            a.prompt().starts_with("Point to move to ("),
            "{}",
            a.prompt()
        );
        typed(&mut a, "5,5,2\n");
        assert!(said(&a).contains("SoftEditSrf: moved by 2 with a falloff of 6"));
        assert_eq!((surface(&a, id), undos(&a)), (before.clone(), n), "not yet");
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        assert!(said(&a).ends_with("SoftEditSrf: the surface changed (1 edit)"));
        let after = surface(&a, id);
        assert_eq!((after.order, after.count), (before.order, before.count));
        assert_eq!(after.knots, before.knots);
        assert!((z(&after, 5., 5.) - 2.).abs() < 1e-12);
        for i in 0..=20 {
            let x = f64::from(i) / 2.0;
            for [u, v] in [[x, 0.], [x, 10.], [0., x], [10., x]] {
                assert_eq!(z(&after, u, v), 0.0);
            }
            assert!((0..=20).all(|j| z(&after, x, f64::from(j) / 2.) <= 2. + 1e-12));
        }
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (1, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, id), before);
        typed(&mut a, "Redo\n");
        assert_eq!(surface(&a, id), after);
    }

    /// U_Distance and V_Distance each set their own falloff; the old name FixBoundaries
    /// still holds the edges.
    #[test]
    fn u_and_v_have_their_own_distance() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane(0.));
        run(&mut a, id, "U_Distance=4\nv_distance=2\nFixBoundaries=Yes");
        assert!(
            a.prompt()
                .contains("( U_Distance=4  V_Distance=2  FixEdges=Yes  DirConstraint=None "),
            "{}",
            a.prompt()
        );
        typed(&mut a, "5,5,0\n5,5,2\n\n");
        assert!(said(&a).contains("moved by 2 with a falloff of 4 in U and 2 in V"));
        let after = surface(&a, id);
        let cv = |i: usize, j: usize| after.cvs[4 * (7 * i + j) + 2];
        // The sites of rows 2 to 4 are 2.5, 5 and 7.5: 2.5 is within 4, not within 2.
        assert!(
            cv(2, 3) > 0.1 && cv(4, 3) > 0.1,
            "{} {}",
            cv(2, 3),
            cv(4, 3)
        );
        assert_eq!([cv(3, 2), cv(3, 4)], [0.0; 2]);
        assert!((z(&after, 5., 5.) - 2.).abs() < 1e-12);
    }

    /// DirConstraint takes the point of the line through the place that is nearest to the
    /// picked one; the cursor runs along that line, and the preview shows it.
    #[test]
    fn a_direction_keeps_the_move_on_its_line() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        // z = x: U goes up along (1, 0, 1), V along Y, the normal is (-1, 0, 1).
        let id = put(&mut a, plane(1.));
        let n = undos(&a);
        for (mode, want) in [
            ("None", [7., 6., 9.]),
            ("SrfNormal", [4., 5., 6.]),
            ("UTangent", [8., 5., 8.]),
            ("VTangent", [5., 6., 5.]),
        ] {
            run(&mut a, id, &format!("dirconstraint={mode}\n5,5,5\n7,6,9\n"));
            assert!(a.crv_tool.is_none(), "{mode}: {}", said(&a));
            let p = srf_point(&surface(&a, id), 5., 5.).unwrap();
            assert!(dist(p, want) < 1e-9, "{mode}: {p:?}");
            typed(&mut a, "Undo\n");
        }
        assert_eq!(undos(&a), n);
        // The option changes a place in hand, and goes round without a value.
        typed(&mut a, "ZE\n");
        run(&mut a, id, "5,5,5");
        assert_eq!(a.soft_edit_srf_axis(), None);
        typed(&mut a, "DirConstraint\n");
        assert!(
            a.prompt().contains("DirConstraint=SrfNormal"),
            "{}",
            a.prompt()
        );
        for flag in ["osnap", "grid_snap"] {
            if a.hud.flag(flag) {
                a.hud.toggle(flag);
            }
        }
        let to = [3., 5., 7.];
        let cam = *a.view_camera(400., 300.).expect("a view");
        let (x, y) = crate::snap::project(&cam, to).unwrap();
        let p = a.snapped(x, y).expect("a point").point;
        assert!(dist(p, to) < 1e-3, "{p:?}");
        assert_eq!(
            a.soft_edit_srf_wires(Some([5., 5., 9.])),
            a.soft_edit_srf_wires(Some(to))
        );
        a.curve_tool_click(x, y);
        typed(&mut a, "\n");
        let p = srf_point(&surface(&a, id), 5., 5.).unwrap();
        assert!(dist(p, to) < 1e-3, "{p:?}");
        // A pick square to the line moves nothing.
        run(&mut a, id, "DirConstraint=VTangent\n5,0,5\n9,0,1");
        assert!(said(&a).ends_with("the point is where the place is; nothing moved"));
        a.key(crate::app::Key::Esc, 0, "");
        // Where a side is one point there is no direction along it.
        let Geometry::Brep { mut faces, edges } = plane(0.) else {
            unreachable!()
        };
        for h in faces[0].surface.cvs[..28].chunks_mut(4) {
            h[1] = 5.0;
        }
        let tip = put(&mut a, Geometry::Brep { faces, edges });
        run(&mut a, tip, "DirConstraint=VTangent\n-1,5,0");
        let want = "has no V direction there; use DirConstraint=None or another place";
        assert!(said(&a).ends_with(want), "{}", said(&a));
    }

    /// Two moves on a copy are one Undo step; an option also changes a place in hand.
    #[test]
    fn a_copy_is_moved_twice() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane(0.));
        let (before, n) = (surface(&a, id), undos(&a));
        a.scene.selected = vec![0];
        typed(
            &mut a,
            "SoftEditSrf\nCopy=Yes\nDistance=9\n5,5,0\nDistance=3\n5,5,1\n",
        );
        let once = a
            .crv_tool
            .as_ref()
            .unwrap()
            .soft_edit_srf
            .work
            .clone()
            .unwrap();
        assert_eq!(
            once.cvs[..7 * 4],
            before.cvs[..7 * 4],
            "a distance of 9 gets there"
        );
        typed(&mut a, "0,5,0\n0,5,3\n\n");
        let s = said(&a);
        assert!(
            s.ends_with("SoftEditSrf: a copy of the surface changed (2 edits)"),
            "{s}"
        );
        let new = last(&a);
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, n + 1));
        assert_eq!(
            (a.label_of(new), surface(&a, id)),
            ("SoftEditSrf1".into(), before)
        );
        let after = surface(&a, new);
        assert!((z(&after, 0., 5.) - 3.).abs() < 1e-12);
        assert!(z(&after, 5., 5.) > 0.9);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Esc after a move, and a place left where it is: no Undo step.
    #[test]
    fn what_changes_nothing_records_no_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane(0.));
        let (before, n) = (surface(&a, id), undos(&a));
        run(&mut a, id, "5,5,0\n5,5,2");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        run(&mut a, id, "5,5,0\n5,5,0");
        assert!(said(&a).ends_with("the point is where the place is; nothing moved"));
        typed(&mut a, "\n");
        assert!(said(&a).ends_with("SoftEditSrf: nothing changed"));
        assert!(a.crv_tool.is_none());
        assert_eq!((surface(&a, id), undos(&a)), (before, n));
    }

    /// A click takes the place that is seen, and the preview goes through the cursor.
    #[test]
    fn a_click_takes_the_place_that_is_seen() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane(1.));
        typed(&mut a, "ZE\n");
        run(&mut a, id, "");
        assert!(a.soft_edit_srf_wires(None).is_empty());
        let place = [4., 6., 4.];
        let cam = *a.view_camera(400., 300.).expect("a view");
        let (x, y) = crate::snap::project(&cam, place).unwrap();
        a.curve_tool_click(x, y);
        let s = &a.crv_tool.as_ref().unwrap().soft_edit_srf;
        let from = s.place.as_ref().expect("a place").from;
        assert!(dist(from, place) < 1e-6, "{from:?}");
        let to = [4.5, 6., 7.];
        let near = |w: Vec<Vec<P3>>, p: P3| {
            let gap = |w: &Vec<P3>| {
                let part = |k: &[P3]| {
                    let (e, d) = (sub(k[1], k[0]), sub(p, k[0]));
                    let t = (0..3).map(|c| e[c] * d[c]).sum::<f64>()
                        / (0..3).map(|c| e[c] * e[c]).sum::<f64>();
                    let t = t.clamp(0., 1.);
                    dist(p, std::array::from_fn(|c| k[0][c] + t * e[c]))
                };
                w.windows(2).map(part).fold(f64::INFINITY, f64::min)
            };
            w.iter().map(gap).fold(f64::INFINITY, f64::min)
        };
        assert!(near(a.soft_edit_srf_wires(Some(to)), to) < 0.02);
        typed(&mut a, "4.5,6,7\n");
        assert!(!a.soft_edit_srf_wires(None).is_empty(), "the edits so far");
    }

    /// Refused by name, with nothing changed.
    #[test]
    fn refusals_name_the_object() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, plane(0.));
        let point = put(&mut a, Geometry::Point([19., 0., 0.]));
        let k = vec![0., 10.];
        let four = put(
            &mut a,
            surface_geometry(NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [k.clone(), k],
                cvs: [[0., 0.], [0., 10.], [10., 0.], [10., 10.]]
                    .iter()
                    .flat_map(|p| [p[0], p[1], 5., 1.])
                    .collect(),
                rational: false,
            }),
        );
        let n = undos(&a);
        run(&mut a, point, "");
        let want = format!("SoftEditSrf: '{}' is not a surface", a.label_of(point));
        assert!(said(&a).contains(&want), "{}", said(&a));
        assert_eq!(a.prompt(), "Select surface to edit:");
        a.key(crate::app::Key::Esc, 0, "");
        let (l, m) = (a.label_of(id), a.label_of(four));
        for (id, input, why) in [
            (
                id,
                "U_Distance=0",
                "U_Distance: type a distance above 0, as U_Distance=2".into(),
            ),
            (
                id,
                "V_Distance",
                "V_Distance: type a distance above 0, as V_Distance=2".into(),
            ),
            (
                id,
                "Distance=x",
                "Distance: type a distance above 0, as Distance=2".into(),
            ),
            (id, "Copy=Maybe", "Copy must be Yes or No".into()),
            (
                id,
                "FixBoundaries=Maybe",
                "FixEdges must be Yes or No".into(),
            ),
            (
                id,
                "DirConstraint=Maybe",
                "DirConstraint must be None, SrfNormal, UTangent or VTangent".into(),
            ),
            (
                id,
                "FixEdges=Yes\n0,5,0",
                format!(
                    "'{l}' has only control points of its fixed edges within the distance \
                     of 2.5 there"
                ),
            ),
            (
                four,
                "5,5,5",
                format!(
                    "'{m}' has no control point within the distance of 2.5 to move there; type \
                     a larger one, or rebuild the surface with more points"
                ),
            ),
            (
                four,
                "Distance=9\n5,5,5\nDistance=2",
                format!(
                    "'{m}' has no control point within the distance of 2 to move there; type a \
                     larger one, or rebuild the surface with more points"
                ),
            ),
        ] {
            run(&mut a, id, input);
            let want = format!("SoftEditSrf: {why}");
            assert!(said(&a).ends_with(&want), "{input}: {}", said(&a));
            let r = a.crv_tool.as_ref().expect("another answer can be given");
            assert!(r.soft_edit_srf.wants_place());
            a.key(crate::app::Key::Esc, 0, "");
        }
        assert_eq!(undos(&a), n);
        // A cage: what it holds would not follow.
        let name = id.to_uuid_string();
        typed(
            &mut a,
            &format!("SelNone\nCageEdit\n{name}\n\nBoundingBox\n\n\n\n"),
        );
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        run(&mut a, cage, "");
        assert!(said(&a).contains("is a cage, whose objects would not follow"));
        a.key(crate::app::Key::Esc, 0, "");
        // As the document shows them, without storing one.
        let Geometry::Brep { mut faces, edges } = plane(0.) else {
            unreachable!()
        };
        let two = vec![faces[0].clone(), faces[0].clone()];
        faces[0].uv_loops = vec![Vec::new()];
        let trimmed = Geometry::Brep { faces, edges };
        let shell = Geometry::Brep {
            faces: two,
            edges: Vec::new(),
        };
        for (g, why) in [
            (trimmed, "is a trimmed surface"),
            (shell, "is a polysurface,"),
        ] {
            a.scene.doc.objects[1].geometry = g;
            let e = a.soft_edit_srf_of(point).unwrap_err();
            assert!(e.starts_with(why), "{e}");
        }
    }

    /// Real trimmed surfaces and solids.
    #[cfg(feature = "exact")]
    #[test]
    fn exact_trims_and_solids_are_refused() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        let solid = last(&a);
        typed(&mut a, "SelNone\nCircle\n9,0,0\n2\n");
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "PlanarSrf\n");
        let disc = last(&a);
        let n = undos(&a);
        for (id, why) in [
            (
                solid,
                "is a polysurface or a solid, which is not implemented yet",
            ),
            (disc, "is a trimmed surface, which is not implemented yet"),
        ] {
            let want = format!("SoftEditSrf: '{}' {why}", a.label_of(id));
            run(&mut a, id, "");
            assert!(said(&a).contains(&want), "{want}: {}", said(&a));
            a.key(crate::app::Key::Esc, 0, "");
        }
        assert_eq!(undos(&a), n);
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "softeditsrf" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line("SoftEditSrf").is_some());
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&"SoftEditSrf"));
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("softeditsrf");
        assert_eq!(a.prompt(), "Select surface to edit:");
    }
}
