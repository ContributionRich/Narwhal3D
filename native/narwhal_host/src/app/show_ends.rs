//! SPDX-License-Identifier: GPL-3.0-or-later
//! ShowEnds (#1457): markers at the starts and ends of open curves, the seams of closed
//! ones and the joints of joined curves. An overlay while the command runs; only `Mark`
//! changes the document, with point objects as ONE Undo step.
//!
//! A joint is where two stored segments of a polycurve meet, or a corner of a polyline
//! (alone or as a segment). A corner inside one NURBS segment is not a joint.
//!
//! OURS: the shapes (start triangle, end square, seam octagon, joint cross), the marker
//! zoomed to is drawn twice as large, `Zoom=Next` first goes to the first marker, and the
//! wording. The panel, its right-click and the point colour are not implemented and not
//! offered.
use super::*;
use narwhal_host_document::display::{polycurve_leaves, PolycurveLeaf};
use narwhal_pure_core::coords_message::py_format_g;

const NAME: &str = "ShowEnds";
const TOGGLES: [&str; 4] = ["Starts", "Ends", "Seams", "Joints"];
const ZOOMS: [&str; 4] = ["All", "Current", "Next", "Previous"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Start,
    End,
    Seam,
    Joint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Marker {
    what: What,
    at: P3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    /// Objects are picked, to add to the curves shown.
    #[default]
    Add,
    Remove,
    Options,
    Zoom,
}

pub(super) struct Session {
    curves: Vec<(hd::Id, Vec<Marker>)>,
    show: [bool; 4],
    step: Step,
    /// The marker zoomed to, counted among the ones shown.
    current: Option<usize>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            curves: Vec::new(),
            show: [true; 4],
            step: Step::Add,
            current: None,
        }
    }
}

impl Session {
    pub(super) fn picks(&self) -> bool {
        matches!(self.step, Step::Add | Step::Remove)
    }

    pub(super) fn options(&self) -> Vec<String> {
        match self.step {
            Step::Add | Step::Remove => Vec::new(),
            Step::Zoom => ZOOMS.map(String::from).into(),
            Step::Options => {
                let toggle =
                    |(name, on): (&str, bool)| format!("{name}={}", if on { "Yes" } else { "No" });
                let commands = ["Zoom", "Mark", "AddObjects", "RemoveObjects", "Exit"];
                (TOGGLES.into_iter().zip(self.show).map(toggle))
                    .chain(commands.map(String::from))
                    .collect()
            }
        }
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self.step {
            Step::Add if self.curves.is_empty() => "Select curves to show the ends of:",
            Step::Add => "Select curves to add:",
            Step::Remove => "Select curves to remove:",
            Step::Options => "Curve ends. Press Enter when done:",
            Step::Zoom => "Zoom to markers. Press Enter to go back:",
        }
    }

    /// The markers shown, with their curves, in the order of the curves.
    fn shown(&self) -> Vec<(hd::Id, Marker)> {
        (self.curves.iter())
            .flat_map(|(id, m)| m.iter().map(|m| (*id, *m)))
            .filter(|(_, m)| self.show[m.what as usize])
            .collect()
    }

    /// How many markers of each kind are shown.
    fn counts(&self) -> String {
        let shown = self.shown();
        let of = |what: What| shown.iter().filter(|(_, m)| m.what == what).count();
        [
            (What::Start, "start"),
            (What::End, "end"),
            (What::Seam, "seam"),
            (What::Joint, "joint"),
        ]
        .map(|(what, word)| match of(what) {
            1 => format!("1 {word}"),
            n => format!("{n} {word}s"),
        })
        .join(", ")
    }

    /// The markers as lines, in the plane of the view.
    pub(super) fn wires(&self, camera: &crate::camera::Camera) -> Vec<Vec<P3>> {
        let [right, up, _] = camera.view_axes();
        let mut out = Vec::new();
        for (k, (_, m)) in self.shown().iter().enumerate() {
            let pixels = if self.current == Some(k) { 14.0 } else { 7.0 };
            let size = pixels / camera.pixels_per_unit();
            // Corners at these eighths of a turn, joined in this order.
            let turns: &[&[f64]] = match m.what {
                What::Start => &[&[2.0, 14.0 / 3.0, 22.0 / 3.0, 2.0]],
                What::End => &[&[1.0, 3.0, 5.0, 7.0, 1.0]],
                What::Seam => &[&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 0.0]],
                What::Joint => &[&[1.0, 5.0], &[3.0, 7.0]],
            };
            let corner = |t: &f64| {
                let (s, c) = (t * std::f64::consts::FRAC_PI_4).sin_cos();
                [0, 1, 2].map(|i| m.at[i] + size * (c * right[i] + s * up[i]))
            };
            out.extend(turns.iter().map(|line| line.iter().map(corner).collect()));
        }
        out
    }
}

/// The parameters inside `(lo, hi)` where the curve has a joint: the ends of its stored
/// segments, and the corners of those of degree 1.
fn joints(c: &NurbsCurve, leaves: &[PolycurveLeaf], lo: f64, hi: f64) -> Vec<f64> {
    let tolerance = 1e-9 * (hi - lo);
    let mut out: Vec<f64> = leaves.iter().map(|l| l.domain[0]).collect();
    let degree = c.order - 1;
    for k in c.knots.windows(degree) {
        // A corner of a polyline keeps a knot of full multiplicity in the common degree.
        let (a, b) = (k[0], k[degree - 1]);
        let straight = |l: &PolycurveLeaf| l.degree == 1 && l.domain[0] <= a && a <= l.domain[1];
        if a == b && (degree == 1 || leaves.iter().any(straight)) {
            out.push(a);
        }
    }
    out.retain(|t| *t > lo + tolerance && *t < hi - tolerance);
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| *a - *b <= tolerance);
    out
}

fn markers(c: &NurbsCurve, leaves: &[PolycurveLeaf]) -> Vec<Marker> {
    let Some(n) = nurbs(c) else { return Vec::new() };
    let (lo, hi) = n.domain();
    let marker = |what: What, t: f64| Marker {
        what,
        at: n.point(t),
    };
    let closed = is_closed(c);
    let first = if closed { What::Seam } else { What::Start };
    let mut out = vec![marker(first, lo)];
    out.extend(
        joints(c, leaves, lo, hi)
            .into_iter()
            .map(|t| marker(What::Joint, t)),
    );
    if !closed {
        out.push(marker(What::End, hi));
    }
    out
}

impl App {
    fn show_ends_session(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").show_ends
    }

    /// The markers of `id`, or None when it is no curve.
    fn show_ends_markers(&self, id: hd::Id) -> Option<Vec<Marker>> {
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return None;
        };
        let doc = &self.history.authority.as_ref()?.doc;
        // Anything but a polycurve has no segments to list.
        let leaves = doc.geometry_archive(id).and_then(|a| polycurve_leaves(&a));
        Some(markers(&c, &leaves.unwrap_or_default()))
    }

    /// The curves picked: added to the ones shown, or taken out.
    pub(super) fn show_ends_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let adding = self.show_ends_session().step != Step::Remove;
        let mut refused = Vec::new();
        for &id in ids {
            if !adding {
                self.show_ends_session().curves.retain(|(k, _)| *k != id);
                continue;
            }
            if self
                .show_ends_session()
                .curves
                .iter()
                .any(|(k, _)| *k == id)
            {
                continue;
            }
            match self.show_ends_markers(id) {
                Some(m) => self.show_ends_session().curves.push((id, m)),
                None => refused.push(format!("'{}'", self.label_of(id))),
            }
        }
        self.scene.selected.clear();
        if !refused.is_empty() {
            let (names, are) = (
                refused.join(", "),
                if refused.len() == 1 { "is" } else { "are" },
            );
            self.hud
                .cmd
                .message(format!("{NAME}: {names} {are} not a curve"));
        }
        let s = self.show_ends_session();
        s.current = None;
        s.step = if s.curves.is_empty() {
            Step::Add
        } else {
            Step::Options
        };
        if s.curves.is_empty() {
            self.ask_curve_tool();
            return quiet();
        }
        self.show_ends_say()
    }

    fn show_ends_say(&mut self) -> Changed {
        let counts = self.show_ends_session().counts();
        self.curve_tool_say(format!("{NAME}: {counts}"), false)
    }

    /// Enter, or what is no option, while no objects are asked for.
    pub(super) fn show_ends_input(&mut self, text: &str) -> Changed {
        if !text.is_empty() {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        let s = self.show_ends_session();
        if s.step == Step::Options {
            return self.curve_tool_end(String::new(), false);
        }
        s.step = Step::Options;
        self.ask_curve_tool();
        quiet()
    }

    /// Enter without a selection, when curves are shown already: back to the options.
    pub(super) fn show_ends_goes_back(&self, text: &str) -> bool {
        let r = self.crv_tool.as_ref().expect("running");
        let s = &r.show_ends;
        !s.picks() || (text.is_empty() && !s.curves.is_empty() && self.scene.selected.is_empty())
    }

    pub(super) fn show_ends_option(&mut self, option: &str, value: Option<String>) -> Changed {
        let s = self.show_ends_session();
        if let Some(k) = TOGGLES.iter().position(|t| *t == option) {
            let Some(on) = yes(value, s.show[k]) else {
                return self.curve_tool_say(format!("{option} must be Yes or No"), false);
            };
            s.show[k] = on;
            s.current = None;
            return self.show_ends_say();
        }
        match (option, value) {
            ("Zoom", Some(v)) => {
                let named = ZOOMS.into_iter().find(|z| {
                    let head = z.get(..v.len());
                    !v.is_empty() && head.is_some_and(|h| h.eq_ignore_ascii_case(&v))
                });
                match named {
                    Some(z) => self.show_ends_zoom(z),
                    None => {
                        let e = "Zoom must be All, Current, Next or Previous";
                        self.curve_tool_say(e.into(), false)
                    }
                }
            }
            ("Mark", _) => self.show_ends_mark(),
            ("Exit", _) => self.curve_tool_end(String::new(), false),
            ("Zoom" | "AddObjects" | "RemoveObjects", _) => {
                s.step = match option {
                    "Zoom" => Step::Zoom,
                    "AddObjects" => Step::Add,
                    _ => Step::Remove,
                };
                self.scene.selected.clear();
                self.ask_curve_tool();
                quiet()
            }
            _ => self.show_ends_zoom(option),
        }
    }

    fn show_ends_mark(&mut self) -> Changed {
        let shown = self.show_ends_session().shown();
        let n = shown.len();
        if n == 0 {
            return self.curve_tool_say(format!("{NAME}: no markers are shown"), false);
        }
        let points = shown.iter().map(|(_, m)| Geometry::Point(m.at)).collect();
        if let Err(e) = self.add_named("Point", points, vec![None; n]) {
            return self.curve_tool_say(format!("{NAME}: {e}"), false);
        }
        let s = if n == 1 { "" } else { "s" };
        self.curve_tool_say(format!("{NAME}: {n} point{s} added"), true)
    }

    /// Zooms the active view: to all curves, or to one marker with a tenth of its curve.
    fn show_ends_zoom(&mut self, to: &str) -> Changed {
        let s = self.show_ends_session();
        let shown = s.shown();
        let n = shown.len();
        if n == 0 {
            return self.curve_tool_say(format!("{NAME}: no markers are shown"), false);
        }
        let marker = match (to, s.current) {
            ("All", _) => None,
            ("Next", Some(k)) => Some((k + 1) % n),
            ("Previous", k) => Some((k.unwrap_or(0) + n - 1) % n),
            (_, k) => Some(k.unwrap_or(0)),
        };
        s.current = marker;
        let ids: Vec<hd::Id> = match marker {
            Some(k) => vec![shown[k].0],
            None => s.curves.iter().map(|c| c.0).collect(),
        };
        let objects = self.scene.doc.objects.iter().enumerate();
        let rows: Vec<usize> = objects
            .filter(|(_, o)| ids.contains(&hd::Id(o.id)))
            .map(|(k, _)| k)
            .collect();
        let Some((mut lo, mut hi)) = self.view_bounds(&rows) else {
            return self.curve_tool_say(format!("{NAME}: the curves have no extents"), false);
        };
        let mut message = format!("{NAME}: zoomed to all curves");
        if let Some(k) = marker {
            let (id, m) = shown[k];
            let size = (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max);
            for i in 0..3 {
                (lo[i], hi[i]) = (m.at[i] - size / 20.0, m.at[i] + size / 20.0);
            }
            let what = ["start", "end", "seam", "joint"][m.what as usize];
            let (name, at) = (self.label_of(id), m.at.map(py_format_g).join(", "));
            let k = k + 1;
            message = format!("{NAME}: marker {k} of {n}, {what} of '{name}' at {at}");
        }
        let view = self.scene.active;
        self.scene.views[view].camera.view_all(lo, hi);
        self.curve_tool_say(message, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap()
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn points(a: &App) -> Vec<P3> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Point(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    fn near(p: &[P3], want: &[P3]) {
        assert_eq!(p.len(), want.len(), "{p:?}");
        for (p, q) in p.iter().zip(want) {
            assert!(dist(*p, *q) < 1e-9, "{p:?} {q:?}");
        }
    }

    /// Draws `lines` and starts the command with these objects selected.
    fn start(lines: &[&str], selected: &[u32]) -> App {
        let mut a = app();
        for l in lines {
            typed(&mut a, &format!("{l}\n"));
        }
        a.scene.selected = selected.to_vec();
        typed(&mut a, "ShowEnds\n");
        a
    }

    fn target(a: &App) -> P3 {
        a.scene.camera().target
    }

    /// Acceptance 1: a line has a start and an end, a circle one seam; nothing changes in
    /// the document.
    #[test]
    fn show_ends_of_a_line_and_a_circle() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = start(&["Line\n0,0,0\n10,0,0", "Circle\n20,0,0\n3"], &[0]);
        assert_eq!(last(&a), "ShowEnds: 1 start, 1 end, 0 seams, 0 joints");
        assert_eq!(
            a.prompt(),
            "Curve ends. Press Enter when done ( Starts=Yes  Ends=Yes  Seams=Yes  \
             Joints=Yes  Zoom  Mark  AddObjects  RemoveObjects  Exit ):"
        );
        let shown = a.crv_tool.as_ref().unwrap().show_ends.shown();
        assert_eq!((shown[0].1.what, shown[1].1.what), (What::Start, What::End));
        near(&[shown[0].1.at, shown[1].1.at], &[[0.; 3], [10., 0., 0.]]);
        // A triangle and a square, as large as 7 pixels, around the ends.
        let wires = a.curve_tool_wires(None);
        assert_eq!(wires.iter().map(Vec::len).collect::<Vec<_>>(), [4, 5]);
        let size = 7.0 / a.scene.camera().pixels_per_unit();
        for (w, end) in wires.iter().zip([[0.; 3], [10., 0., 0.]]) {
            assert!(w.iter().all(|p| (dist(*p, end) - size).abs() < 1e-9));
        }
        let n = undos(&a);
        typed(&mut a, "AddObjects\n");
        assert_eq!(a.prompt(), "Select curves to add:");
        a.scene.selected = vec![1, 0];
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ShowEnds: 1 start, 1 end, 1 seam, 0 joints");
        typed(&mut a, "RemoveObjects\n");
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ShowEnds: 0 starts, 0 ends, 1 seam, 0 joints");
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none() && a.curve_tool_wires(None).is_empty());
        assert_eq!(undos(&a), n);
    }

    /// Acceptance 2: the joints of a polyline, also of a closed one.
    #[test]
    fn show_ends_joints_of_polylines() {
        let open = "Polyline\n0,0,0\n4,0,0\n4,4,0\n8,4,0\n";
        let mut a = start(&[open], &[0]);
        assert_eq!(last(&a), "ShowEnds: 1 start, 1 end, 0 seams, 2 joints");
        typed(&mut a, "Starts=No\nEnds=No\nMark\n");
        near(&points(&a), &[[4., 0., 0.], [4., 4., 0.]]);
        let closed = "Polyline\n0,0,0\n4,0,0\n4,4,0\n0,4,0\n0,0,0";
        let a = start(&[closed], &[0]);
        assert_eq!(last(&a), "ShowEnds: 0 starts, 0 ends, 1 seam, 3 joints");
    }

    /// The stored segments of a joined curve: a smooth joint counts, the inner knots of an
    /// arc and of a free-form segment do not, the corners of a polyline segment do.
    #[test]
    fn show_ends_joints_of_a_joined_curve() {
        let knots = |k: &[f64]| k.to_vec();
        let quarter = |t: f64| (t * std::f64::consts::FRAC_PI_2).sin_cos();
        // A line, a smooth half circle in two spans and a polyline with one corner, all
        // written in degree 2.
        let mut cvs: Vec<[f64; 4]> = vec![[-4., 0., 0., 1.], [-2., 0., 0., 1.]];
        for k in 0..4 {
            let (s, c) = quarter(k as f64 / 2.0);
            let w = if k % 2 == 1 { 0.5f64.sqrt() } else { 1.0 };
            let r = if k % 2 == 1 { 2f64.sqrt() } else { 1.0 };
            cvs.push([2. * r * s * w, (2. - 2. * r * c) * w, 0., w]);
        }
        cvs.extend([
            [0., 4., 0., 1.],
            [-1., 4., 0., 1.],
            [-2., 4., 0., 1.],
            [-2., 5., 0., 1.],
            [-2., 6., 0., 1.],
        ]);
        let c = NurbsCurve {
            order: 3,
            knots: knots(&[0., 0., 1., 1., 2., 2., 3., 3., 4., 4., 5., 5.]),
            cvs: cvs.concat(),
            rational: true,
            ..crate::edit::line_curve([0.; 3], [1., 0., 0.])
        };
        let leaf = |a: f64, b: f64, degree: u32| PolycurveLeaf {
            domain: [a, b],
            degree,
        };
        let leaves = [leaf(0., 1., 1), leaf(1., 3., 2), leaf(3., 5., 1)];
        let m = markers(&c, &leaves);
        let at: Vec<P3> = m.iter().map(|m| m.at).collect();
        near(
            &at,
            &[
                [-4., 0., 0.],
                [0.; 3],
                [0., 4., 0.],
                [-2., 4., 0.],
                [-2., 6., 0.],
            ],
        );
        let of = |k: usize| m[k].what;
        assert_eq!((of(0), of(1), of(4)), (What::Start, What::Joint, What::End));
        // Between segments that are all curved only their ends count, not the corner inside.
        let curved = [leaf(0., 1., 2), leaf(1., 3., 2), leaf(3., 5., 2)];
        let m = markers(&c, &curved);
        let at: Vec<P3> = m.iter().map(|m| m.at).collect();
        near(&at, &[[-4., 0., 0.], [0.; 3], [0., 4., 0.], [-2., 6., 0.]]);
        // The same curve as one NURBS curve has no joints.
        assert_eq!(markers(&c, &[]).len(), 2);
    }

    /// Joined in the document: the joints come from what is stored.
    #[test]
    fn show_ends_reads_the_stored_segments() {
        let arc = "Arc\n4,2,0\n4,0,0\n4,4,0";
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, &format!("{arc}\n"));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Join\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "ShowEnds\n");
        assert_eq!(last(&a), "ShowEnds: 1 start, 1 end, 0 seams, 1 joint");
        typed(&mut a, "Starts=No\nEnds=No\nMark\n");
        near(&points(&a), &[[4., 0., 0.]]);
    }

    /// Acceptance 3: only what is shown is marked, as one Undo step, and the command goes on.
    #[test]
    fn show_ends_marks_what_is_shown() {
        let mut a = start(&["Line\n0,0,0\n10,0,0", "Line\n0,5,0\n10,5,0"], &[0, 1]);
        let n = undos(&a);
        typed(&mut a, "Starts=No\n");
        assert_eq!(last(&a), "ShowEnds: 0 starts, 2 ends, 0 seams, 0 joints");
        assert_eq!(a.curve_tool_wires(None).len(), 2);
        typed(&mut a, "Mark\n");
        assert_eq!(last(&a), "ShowEnds: 2 points added");
        near(&points(&a), &[[10., 0., 0.], [10., 5., 0.]]);
        assert_eq!(undos(&a), n + 1);
        assert!(a.crv_tool.is_some());
        typed(&mut a, "Ends=Maybe\n");
        assert_eq!(last(&a), "Ends must be Yes or No");
        typed(&mut a, "Ends\nMark\n");
        assert_eq!(last(&a), "ShowEnds: no markers are shown");
        typed(&mut a, "Zoom=All\n");
        assert_eq!(last(&a), "ShowEnds: no markers are shown");
        typed(&mut a, "Exit\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert!(points(&a).is_empty());
    }

    /// Acceptance 4: the markers in order, around in both directions.
    #[test]
    fn show_ends_zoom_goes_around() {
        let mut a = start(&["Line\n0,0,0\n10,0,0", "Circle\n20,0,0\n3"], &[0, 1]);
        let around = [[0., 0., 0.], [10., 0., 0.], [23., 0., 0.], [0., 0., 0.]];
        typed(&mut a, "Zoom\n");
        assert!(a.prompt().contains("( All  Current  Next  Previous )"));
        for (k, want) in around.iter().enumerate() {
            typed(&mut a, "Next\n");
            near(&[target(&a)], &[*want]);
            assert!(last(&a).starts_with(&format!("ShowEnds: marker {} of 3, ", k % 3 + 1)));
        }
        let distance = a.scene.camera().distance;
        // The marker zoomed to is the larger one.
        let wires = a.curve_tool_wires(None);
        let size = |k: usize, at: P3| dist(wires[k][0], at);
        assert!((size(0, around[0]) / size(1, around[1]) - 2.0).abs() < 1e-9);
        typed(&mut a, "P\n");
        near(&[target(&a)], &[around[2]]);
        assert!(last(&a).contains("marker 3 of 3, seam of '"));
        typed(&mut a, "Previous\nCurrent\n");
        near(&[target(&a)], &[around[1]]);
        assert!(last(&a).ends_with(" at 10, 0, 0"), "{}", last(&a));
        typed(&mut a, "All\n");
        near(&[target(&a)], &[[11.5, 0., 0.]]);
        assert!(a.scene.camera().distance > 5.0 * distance);
        typed(&mut a, "\n");
        assert!(a.prompt().starts_with("Curve ends."));
        typed(&mut a, "Zoom=n\n");
        near(&[target(&a)], &[around[0]]);
        typed(&mut a, "Zoom=Far\n");
        assert_eq!(last(&a), "Zoom must be All, Current, Next or Previous");
    }

    /// Only curves; and what Enter, a click and Esc do at each step.
    #[test]
    fn show_ends_takes_curves_only() {
        let mut a = start(&["Point\n1,1,0", "Line\n0,0,0\n10,0,0"], &[0]);
        assert!(last(&a).ends_with("is not a curve"), "{}", last(&a));
        assert_eq!(a.prompt(), "Select curves to show the ends of:");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ShowEnds: 1 start, 1 end, 0 seams, 0 joints");
        let t = a.hud.cmd.transcript();
        assert!(t[t.len() - 2].ends_with("is not a curve"));
        // A click picks objects only when they are asked for.
        let (x, y) = crate::snap::project(a.scene.camera(), [5., 0., 0.]).unwrap();
        a.click(x, y);
        assert!(a.scene.selected.is_empty());
        typed(&mut a, "five\n");
        assert_eq!(last(&a), "Unknown answer \"five\"");
        typed(&mut a, "RemoveObjects\n\n");
        assert!(a.prompt().starts_with("Curve ends."));
        typed(&mut a, "RemoveObjects\n");
        a.click(x, y);
        assert_eq!(a.scene.selected, [1]);
        typed(&mut a, "\n");
        assert_eq!(a.prompt(), "Select curves to show the ends of:");
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        a.scene.selected = vec![1];
        typed(&mut a, "ShowEnds\n");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none() && a.curve_tool_wires(None).is_empty());
    }
}
