// SPDX-License-Identifier: GPL-3.0-or-later
//! Make2D (#1750), NEW in the native host: the visible, and if asked the hidden, lines of the
//! selected surfaces and polysurfaces as a flat drawing on the world XY plane, in ONE Undo
//! step. OCCT's exact hidden-line removal decides what is seen (geometry_core
//! `view_lines_v1`); every line is the exact projection of its own edge or outline.
//!
//! OURS (reported):
//! - the view's right and up become world X and Y, and its origin (that of the construction
//!   plane for Layout=CPlane) becomes the world origin: from Top a drawing lies on its object;
//! - layers "Make2D::Visible" and "Make2D::Hidden", made when they are missing; with
//!   CreateHiddenLinesLayer=No the hidden lines go to the first one too;
//! - a line that lies on another one is drawn once, the visible one before the hidden one;
//! - outlines of free-form surfaces and of a torus are fitted by OCCT, and the report says so;
//! - perspective views, meshes, curves and other objects say "not implemented yet".
//!
//! MEASURED (help `Make2D`, Projection): "Third angle projection: Creates four views with US
//! (third angle) layout, using world-coordinate orthographic projections ... from World Top,
//! World Front and World Right views"; "First angle projection" the same with World Left, in
//! the European layout. `Layout=ThirdAngle` / `Layout=FirstAngle` (OURS: the value names):
//! Front at the world origin, Top above it (third angle) or below it (first angle), Right
//! (third) or Left (first) to its right; the fourth view is the active view when it is a
//! parallel one, beside the side view and level with Top -- a perspective fourth view is
//! left out and the report says "not implemented yet". OURS: the views stand apart by a
//! fifth of the largest drawing's size. Each move is a translation: every line stays exact.
use super::exactcmds::{quiet, Kind, Running};
use super::facecmds::FaceEditMade;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;
use std::sync::Arc;

type P3 = [f64; 3];

const VISIBLE: &str = "Make2D::Visible";
const HIDDEN: &str = "Make2D::Hidden";

#[derive(Clone, Copy)]
pub(super) struct Session {
    hidden: bool,
    tangent: bool,
    own_layer: bool,
    cplane: bool,
    /// Four views: `Some(first_angle)`.
    four: Option<bool>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            hidden: false,
            tangent: false,
            own_layer: true,
            cplane: false,
            four: None,
        }
    }
}

impl Session {
    fn shown(&self) -> String {
        let yn = |b| if b { "Yes" } else { "No" };
        format!(
            "( ShowHiddenLines={}  ShowTangentEdges={}  CreateHiddenLinesLayer={}  Layout={} )",
            yn(self.hidden),
            yn(self.tangent),
            yn(self.own_layer),
            self.layout()
        )
    }

    fn layout(&self) -> &'static str {
        match (self.four, self.cplane) {
            (Some(true), _) => "FirstAngle",
            (Some(false), _) => "ThirdAngle",
            (None, true) => "CPlane",
            (None, false) => "CurrentView",
        }
    }

    fn set(&mut self, text: &str) -> Result<(), String> {
        let (option, value) = match text.split_once('=') {
            Some((o, v)) => (o.trim(), Some(v.trim().to_lowercase())),
            None => (text.trim(), None),
        };
        let is = |name: &str| option.eq_ignore_ascii_case(name);
        if is("Layout") {
            const ALL: [&str; 4] = ["CurrentView", "CPlane", "ThirdAngle", "FirstAngle"];
            let at = match value.as_deref() {
                None => (ALL.iter().position(|n| *n == self.layout()).unwrap_or(0) + 1) % 4,
                Some(v) => (ALL.iter().position(|n| n.eq_ignore_ascii_case(v)))
                    .ok_or("Layout is CurrentView, CPlane, ThirdAngle or FirstAngle")?,
            };
            self.cplane = at == 1;
            self.four = (at >= 2).then_some(at == 3);
            return Ok(());
        }
        let flag = if is("ShowHiddenLines") {
            &mut self.hidden
        } else if is("ShowTangentEdges") {
            &mut self.tangent
        } else if is("CreateHiddenLinesLayer") {
            &mut self.own_layer
        } else {
            return Err(format!("unknown option {text}"));
        };
        *flag = match value.as_deref() {
            None => !*flag,
            Some("yes") => true,
            Some("no") => false,
            Some(_) => return Err(format!("{option} must be Yes or No")),
        };
        Ok(())
    }
}

/// The view a drawing is made from: its origin, and its axes toward the eye, right and up.
#[derive(Clone, Copy)]
struct View {
    origin: P3,
    axes: [P3; 3],
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A curve's control points without their weights.
fn points(c: &NurbsCurve) -> Vec<P3> {
    (c.cvs.chunks_exact(4))
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

fn distance(a: P3, b: P3) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

fn line(a: P3, b: P3) -> NurbsCurve {
    NurbsCurve {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        rational: false,
    }
}

/// A curve seen from its edge runs to and fro on one straight line: that line, from end to
/// end. Other curves stay as they are; one that is only a point is none.
fn straightened(c: NurbsCurve) -> Option<NurbsCurve> {
    let p = points(&c);
    let largest = p.iter().flatten().fold(0.0f64, |m, v| m.max(v.abs()));
    let touch = f64::max(1e-9, 1e-12 * largest);
    let far = (p.iter()).max_by(|a, b| distance(p[0], **a).total_cmp(&distance(p[0], **b)))?;
    let size = distance(p[0], *far);
    if size <= touch {
        return None;
    }
    let d: P3 = std::array::from_fn(|k| (far[k] - p[0][k]) / size);
    let along = |q: P3| (0..3).map(|k| (q[k] - p[0][k]) * d[k]).sum::<f64>();
    let at = |s: f64| -> P3 { std::array::from_fn(|k| p[0][k] + s * d[k]) };
    if p.iter().any(|&q| distance(q, at(along(q))) > touch) {
        return Some(c);
    }
    // The turning points: where the run along the line changes its sign, halved to rounding.
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?;
    let (t0, t1) = n.domain();
    let speed = |t: f64| dot(n.point_and_tangent(t)[1], d);
    let mut reach = vec![along(n.point(t0)), along(n.point(t1))];
    let steps = 64 * (c.cvs.len() / 4);
    let step = |i: usize| t0 + (t1 - t0) * i as f64 / steps as f64;
    for i in 0..steps {
        let (mut a, mut b) = (step(i), step(i + 1));
        let rising = speed(a) > 0.0;
        if (speed(b) > 0.0) == rising {
            continue;
        }
        for _ in 0..60 {
            let m = 0.5 * (a + b);
            if (speed(m) > 0.0) == rising {
                a = m;
            } else {
                b = m;
            }
        }
        reach.push(along(n.point(a)));
    }
    let lo = reach.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = reach.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some(line(at(lo), at(hi)))
}

/// Does `c` lie on `on`: a line within a line, or the same control points either way round?
fn covered(c: &NurbsCurve, on: &NurbsCurve, touch: f64) -> bool {
    let (p, q) = (points(c), points(on));
    if p.len() == 2 && q.len() == 2 {
        let size = distance(q[0], q[1]);
        let d: P3 = std::array::from_fn(|k| (q[1][k] - q[0][k]) / size);
        return p.iter().all(|&x| {
            let s = (0..3).map(|k| (x[k] - q[0][k]) * d[k]).sum::<f64>();
            let foot: P3 = std::array::from_fn(|k| q[0][k] + s * d[k]);
            (-touch..=size + touch).contains(&s) && distance(x, foot) <= touch
        });
    }
    let same = |i: usize, j: usize| {
        let (w, v) = (c.cvs[4 * i + 3] / c.cvs[3], on.cvs[4 * j + 3] / on.cvs[3]);
        distance(p[i], q[j]) <= touch && (w - v).abs() <= 1e-9
    };
    let n = p.len();
    c.order == on.order
        && n == q.len()
        && ((0..n).all(|i| same(i, i)) || (0..n).all(|i| same(i, n - 1 - i)))
}

/// What the drawing consists of.
struct Drawing {
    visible: Vec<NurbsCurve>,
    hidden: Vec<NurbsCurve>,
    fitted: usize,
}

/// The records of `view_lines_v1` as a drawing. `shift` is the view's origin in the drawing.
fn drawing(lines: Vec<(usize, NurbsCurve)>, s: Session, shift: [f64; 2], touch: f64) -> Drawing {
    let (mut kept, mut fitted): (Vec<(bool, NurbsCurve)>, usize) = (Vec::new(), 0);
    let mut ready: Vec<(bool, usize, NurbsCurve)> = Vec::new();
    for (index, mut c) in lines {
        let kind = (index - 1) % 8;
        let (hidden, kind) = (kind >= 4, kind % 4);
        if hidden && !s.hidden || kind == 3 && !s.tangent {
            continue;
        }
        for h in c.cvs.chunks_exact_mut(4) {
            h[0] -= shift[0] * h[3];
            h[1] -= shift[1] * h[3];
        }
        if let Some(c) = straightened(c) {
            ready.push((hidden, kind, c));
        }
    }
    // Visible before hidden, edges before outlines, long lines before their parts.
    let reach = |c: &NurbsCurve| {
        let p = points(c);
        distance(p[0], p[p.len() - 1])
    };
    ready.sort_by(|a, b| {
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then(reach(&b.2).total_cmp(&reach(&a.2)))
    });
    for (hidden, kind, c) in ready {
        if !kept.iter().any(|(_, k)| covered(&c, k, touch)) {
            fitted += usize::from(kind == 2);
            kept.push((hidden, c));
        }
    }
    let (hidden, visible): (Vec<_>, Vec<_>) = kept.into_iter().partition(|(h, _)| *h);
    let only = |v: Vec<(bool, NurbsCurve)>| v.into_iter().map(|(_, c)| c).collect();
    Drawing {
        visible: only(visible),
        hidden: only(hidden),
        fitted,
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The whole exact work (the worker's in a live session).
/// The world views of a four-view layout (toward the eye, right, up).
const TOP: [P3; 3] = [[0., 0., 1.], [1., 0., 0.], [0., 1., 0.]];
const FRONT: [P3; 3] = [[0., -1., 0.], [1., 0., 0.], [0., 0., 1.]];
const RIGHT: [P3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const LEFT: [P3; 3] = [[-1., 0., 0.], [0., -1., 0.], [0., 0., 1.]];

/// What is drawn from.
#[derive(Clone, Copy)]
enum Plan {
    One(View),
    /// First angle?, and the fourth view (`None`: a perspective one, left out).
    Four(bool, Option<View>),
}

/// The drawing's extent [min x, min y, max x, max y], from its control points.
fn extent(d: &Drawing) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    for c in d.visible.iter().chain(&d.hidden) {
        for p in points(c) {
            let e = b.get_or_insert([p[0], p[1], p[0], p[1]]);
            *e = [
                e[0].min(p[0]),
                e[1].min(p[1]),
                e[2].max(p[0]),
                e[3].max(p[1]),
            ];
        }
    }
    b
}

/// Moves a drawing in its plane (exact: the homogeneous points shift with their weights).
fn moved(mut d: Drawing, by: [f64; 2]) -> Drawing {
    for c in d.visible.iter_mut().chain(d.hidden.iter_mut()) {
        for h in c.cvs.chunks_exact_mut(4) {
            h[0] += by[0] * h[3];
            h[1] += by[1] * h[3];
        }
    }
    d
}

/// The four views, placed: Front at the origin, Top above (third angle) or below (first
/// angle), the side view to the right, the fourth view beside it level with Top.
fn four_views(views: [Drawing; 4], first: bool) -> Drawing {
    let boxes: Vec<Option<[f64; 4]>> = views.iter().map(extent).collect();
    let size = (boxes.iter().flatten())
        .map(|b| (b[2] - b[0]).max(b[3] - b[1]))
        .fold(0.0, f64::max);
    let gap = size / 5.0;
    let front = boxes[1].unwrap_or([0.0; 4]);
    let right = |b: [f64; 4]| front[2] + gap - b[0];
    let above = |b: [f64; 4]| match first {
        false => front[3] + gap - b[1],
        true => front[1] - gap - b[3],
    };
    let [top, front_d, side, fourth] = views;
    let mut shifts = [[0.0; 2]; 4];
    if let Some(b) = boxes[0] {
        shifts[0] = [0.0, above(b)];
    }
    if let Some(b) = boxes[2] {
        shifts[2] = [right(b), 0.0];
    }
    if let Some(b) = boxes[3] {
        let side_w = boxes[2].map_or(0.0, |s| s[2] - s[0]);
        shifts[3] = [front[2] + 2.0 * gap + side_w - b[0], above(b)];
    }
    let mut out = Drawing {
        visible: Vec::new(),
        hidden: Vec::new(),
        fitted: 0,
    };
    for (d, by) in [top, front_d, side, fourth].into_iter().zip(shifts) {
        let d = moved(d, by);
        out.visible.extend(d.visible);
        out.hidden.extend(d.hidden);
        out.fitted += d.fitted;
    }
    out
}

fn made(
    inputs: Vec<hd::ShapeInput>,
    plan: Plan,
    s: Session,
    touch: f64,
    mut left_out: Vec<String>,
) -> Result<FaceEditMade, String> {
    let err = |e: hd::Error| e.message().to_string();
    let shapes = (inputs.into_iter())
        .map(hd::ShapeInput::shape)
        .collect::<Result<Vec<Arc<[u8]>>, _>>()
        .map_err(err)?;
    let d = match plan {
        Plan::One(view) => view_drawing(&shapes, view, s, touch)?,
        Plan::Four(first, fourth) => {
            let world = |axes| View {
                origin: [0.0; 3],
                axes,
            };
            let side = if first { LEFT } else { RIGHT };
            let empty = || Drawing {
                visible: Vec::new(),
                hidden: Vec::new(),
                fitted: 0,
            };
            let last = match fourth {
                Some(v) => view_drawing(&shapes, v, s, touch)?,
                None => {
                    left_out.push("the fourth view (perspective: not implemented yet)".into());
                    empty()
                }
            };
            four_views(
                [
                    view_drawing(&shapes, world(TOP), s, touch)?,
                    view_drawing(&shapes, world(FRONT), s, touch)?,
                    view_drawing(&shapes, world(side), s, touch)?,
                    last,
                ],
                first,
            )
        }
    };
    report(d, s, left_out)
}

/// One view's drawing, its origin at the drawing's.
fn view_drawing(
    shapes: &[Arc<[u8]>],
    view: View,
    s: Session,
    touch: f64,
) -> Result<Drawing, String> {
    let err = |e: hd::Error| e.message().to_string();
    let json = hd::Document::view_lines(shapes, view.axes).map_err(err)?;
    let value: serde_json::Value = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    let lines = (super::print_out::edge_records(&value).into_iter())
        .map(|(index, c)| {
            let curve = NurbsCurve {
                order: c.order,
                knots: c.knots,
                cvs: c.cvs,
                rational: c.rational,
            };
            (index, curve)
        })
        .collect();
    let [_, right, up] = view.axes;
    let shift = [dot(view.origin, right), dot(view.origin, up)];
    Ok(drawing(lines, s, shift, touch))
}

fn report(d: Drawing, s: Session, left_out: Vec<String>) -> Result<FaceEditMade, String> {
    let tail = if left_out.is_empty() {
        String::new()
    } else {
        format!("; left out: {}", left_out.join(", "))
    };
    if d.visible.is_empty() && d.hidden.is_empty() {
        return Ok(FaceEditMade::report_only(format!(
            "Make2D: there is nothing to draw{tail}"
        )));
    }
    let mut report = format!("Make2D: {}", count(d.visible.len(), "visible line"));
    if s.hidden {
        report += &format!(" and {}", count(d.hidden.len(), "hidden line"));
    }
    if d.fitted > 0 {
        report += &format!(
            "; approximate: {} of curved surfaces fitted, not exact",
            count(d.fitted, "outline")
        );
    }
    let archive = |c: NurbsCurve| crate::authority::encode(&Geometry::Curve(c));
    let mut drawing = Vec::new();
    for c in d.visible {
        drawing.push((VISIBLE, archive(c)?));
    }
    let under = if s.own_layer { HIDDEN } else { VISIBLE };
    for c in d.hidden {
        drawing.push((under, archive(c)?));
    }
    Ok(FaceEditMade::drawn(drawing, report + &tail))
}

/// The settings of a layer Make2D makes: hidden lines are grey.
pub(super) fn layer_settings(path: &str) -> hd::Layer {
    let grey = if path == HIDDEN { 160 } else { 0 };
    hd::Layer {
        id: hd::Id::NIL,
        name: String::new(),
        parent: hd::Id::NIL,
        color: [grey, grey, grey, 255],
        visible: true,
        locked: false,
        plot_color: None,
        plot_weight: 0.0,
    }
}

impl App {
    /// Selected objects stay selected: the options come before Enter.
    pub(super) fn make2d_start(&mut self, r: Running) -> Changed {
        self.exc = Some(r);
        self.sync();
        quiet()
    }

    pub(super) fn make2d_prompt(&self, r: &Running) -> String {
        format!(
            "Select objects to draw. Press Enter when done {}:",
            r.make2d.shown()
        )
    }

    pub(super) fn make2d_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            let ids = self.selected_ids();
            if ids.is_empty() {
                return self.exc_end("Make2D cancelled".into(), false);
            }
            return self.make2d_run(&ids);
        }
        match self.exc.as_mut().expect("running").make2d.set(text) {
            Ok(()) => {
                self.sync();
                quiet()
            }
            Err(e) => self.exc_say(format!("Make2D: {e}")),
        }
    }

    fn make2d_view(&self, cplane: bool) -> Result<View, String> {
        let v = (self.scene.views.get(self.scene.active)).ok_or("there is no active view")?;
        if cplane {
            let [origin, x, y, z] = v.camera.cplane;
            return Ok(View {
                origin,
                axes: [z, x, y],
            });
        }
        if !v.camera.parallel {
            return Err(
                "a perspective view is not implemented yet -- use a parallel view \
                        (Top, Front, Right or a parallel projection) or Layout=CPlane"
                    .into(),
            );
        }
        let of = |a: P3| crate::camera::rotate(v.camera.rotation, a);
        Ok(View {
            origin: [0.0; 3],
            axes: [
                of([0.0, 0.0, 1.0]),
                of([1.0, 0.0, 0.0]),
                of([0.0, 1.0, 0.0]),
            ],
        })
    }

    fn make2d_run(&mut self, ids: &[hd::Id]) -> Changed {
        let s = self.exc.as_ref().expect("running").make2d;
        let plan = match (s.four, self.make2d_view(s.cplane)) {
            (Some(first), v) => Plan::Four(first, v.ok()),
            (None, Ok(v)) => Plan::One(v),
            (None, Err(e)) => return self.exc_say(format!("Make2D: {e}")),
        };
        let touch = 1e-3 * self.model_tolerance();
        let Some(a) = self.history.authority.as_ref() else {
            let e = "Make2D: no document: edits need the native document";
            return self.exc_end(e.into(), false);
        };
        let (mut inputs, mut left_out) = (Vec::new(), Vec::new());
        for &id in ids {
            let what = match self.geometry_of(id) {
                Some(Geometry::Solid(_) | Geometry::Brep { .. }) => {
                    match a.doc.exact_shape_input(id) {
                        Ok(i) => {
                            inputs.push(i);
                            continue;
                        }
                        Err(e) => e.message().to_string(),
                    }
                }
                Some(Geometry::Mesh { .. }) => "meshes are not implemented yet".into(),
                Some(Geometry::Curve(_)) => "curves are not implemented yet".into(),
                Some(Geometry::Point(_)) => "points are not implemented yet".into(),
                _ => "objects of this kind are not implemented yet".into(),
            };
            left_out.push(format!("{} ({what})", self.label_of(id)));
        }
        if inputs.is_empty() {
            let e = format!("Make2D: nothing to draw: {}", left_out.join(", "));
            return self.exc_end(e, false);
        }
        self.face_edit_spawn(Kind::Make2D, move || made(inputs, plan, s, touch, left_out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arc() -> NurbsCurve {
        // A half circle of radius 2 in the xz plane, seen along z: to and fro on the x axis.
        let w = 0.5f64.sqrt();
        let p = [
            [2., 0., 1.],
            [2., 2., w],
            [0., 2., 1.],
            [-2., 2., w],
            [-2., 0., 1.],
        ];
        NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2.],
            cvs: (p.iter())
                .flat_map(|q| [q[1] * q[2], 0., 0., q[2]])
                .collect(),
            rational: true,
        }
    }

    #[test]
    fn make2d_a_curve_seen_from_its_edge_is_one_exact_line() {
        let l = straightened(arc()).unwrap();
        let p = points(&l);
        assert_eq!((l.order, p.len()), (2, 2));
        let (lo, hi) = (p[0][0].min(p[1][0]), p[0][0].max(p[1][0]));
        assert!(lo.abs() < 1e-12 && (hi - 2.0).abs() < 1e-12, "{p:?}");
        // Bent as little as a millionth it is no line.
        let mut bent = arc();
        bent.cvs[9] = 1e-6;
        assert_eq!(straightened(bent).unwrap().order, 3);
        assert!(straightened(line([1.; 3], [1.; 3])).is_none());
    }

    #[test]
    fn make2d_draws_lines_on_one_another_once_and_the_visible_one_first() {
        let long = line([0.; 3], [10., 0., 0.]);
        let part = line([7., 0., 0.], [3., 0., 0.]);
        let beside = line([3., 1e-3, 0.], [7., 1e-3, 0.]);
        let over = line([5., 0., 0.], [12., 0., 0.]);
        let s = Session {
            hidden: true,
            ..Session::default()
        };
        let all = vec![
            (5, part),
            (5, beside),
            (5, over),
            (1, long.clone()),
            (5, long),
        ];
        let d = drawing(all.clone(), s, [0.0; 2], 1e-6);
        assert_eq!((d.visible.len(), d.hidden.len(), d.fitted), (1, 2, 0));
        let d = drawing(all, Session::default(), [1.0, 2.0], 1e-6);
        assert_eq!((d.visible.len(), d.hidden.len()), (1, 0));
        assert_eq!(points(&d.visible[0]), [[-1., -2., 0.], [9., -2., 0.]]);
    }

    #[test]
    fn make2d_options_toggle_take_values_and_refuse_others() {
        let mut s = Session::default();
        assert_eq!(
            s.shown(),
            "( ShowHiddenLines=No  ShowTangentEdges=No  CreateHiddenLinesLayer=Yes  \
             Layout=CurrentView )"
        );
        for t in [
            "showhiddenlines",
            "ShowTangentEdges=Yes",
            "CreateHiddenLinesLayer=no",
            "Layout",
        ] {
            s.set(t).unwrap();
        }
        assert!(s.hidden && s.tangent && !s.own_layer && s.cplane);
        s.set("Layout=CurrentView").unwrap();
        assert!(!s.cplane);
        assert_eq!(
            s.set("Layout=4").unwrap_err(),
            "Layout is CurrentView, CPlane, ThirdAngle or FirstAngle"
        );
        for (t, want) in [
            ("Layout", "CPlane"),
            ("Layout", "ThirdAngle"),
            ("Layout", "FirstAngle"),
            ("Layout", "CurrentView"),
            ("Layout=thirdangle", "ThirdAngle"),
            ("Layout=CPlane", "CPlane"),
        ] {
            s.set(t).unwrap();
            assert_eq!(s.layout(), want, "{t}");
        }
        s.set("Layout=CurrentView").unwrap();
        let e = s.set("ShowHiddenLines=2").unwrap_err();
        assert_eq!(e, "ShowHiddenLines must be Yes or No");
        assert_eq!(s.set("Scale=2").unwrap_err(), "unknown option Scale=2");
    }
}

#[cfg(all(test, feature = "exact"))]
mod exact_tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::facecmds::tests::{last, select};
    use super::super::tests::{app, typed};
    use super::*;

    fn with(recipes: &[&str]) -> (App, Vec<hd::Id>) {
        let mut a = app();
        a.ensure_authority().unwrap();
        a.background_exact = false;
        let mut ids = Vec::new();
        for r in recipes {
            let b = crate::exact::replay(r).unwrap();
            let g = Geometry::Solid(crate::exact::Source::Master(b));
            a.history.add(&mut a.scene.doc, g).unwrap();
            ids.push(hd::Id(a.scene.doc.objects.last().unwrap().id));
        }
        a.scene.rebuild();
        a.sync();
        (a, ids)
    }

    fn view(a: &mut App, name: &str) {
        let at = a.scene.views.iter().position(|v| v.name == name);
        a.scene.active = at.expect(name);
    }

    /// The curves on the layer `path`.
    fn on(a: &App, path: &str) -> Vec<NurbsCurve> {
        let Some(layer) = doc(a).layer_by_path(path) else {
            return Vec::new();
        };
        let there = |id: [u8; 16]| {
            let o = doc(a).object(hd::Id(id));
            o.is_some_and(|o| o.attributes.layer == layer)
        };
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) if there(o.id) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn bounds(cs: &[NurbsCurve]) -> [f64; 6] {
        let mut b = [f64::INFINITY; 6];
        for p in cs.iter().flat_map(points) {
            for k in 0..3 {
                b[k] = b[k].min(p[k]);
                b[k + 3] = b[k + 3].min(-p[k]);
            }
        }
        [b[0], b[1], b[2], -b[3], -b[4], -b[5]]
    }

    fn near(a: [f64; 6], b: [f64; 6]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    const BOX: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#;

    #[test]
    fn make2d_of_a_box_from_the_top_is_its_square_in_one_undo_step() {
        let (mut a, ids) = with(&[BOX]);
        view(&mut a, "Top");
        select(&mut a, ids[0]);
        let undos = doc(&a).undo_count();
        typed(&mut a, "Make2D\n\n");
        assert_eq!(last(&a), "Make2D: 4 visible lines");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let c = on(&a, VISIBLE);
        assert_eq!(c.len(), 4);
        for l in &c {
            let p = points(l);
            assert_eq!((l.order, p.len()), (2, 2));
            assert!((distance(p[0], p[1]) - 10.0).abs() < 1e-12, "{p:?}");
        }
        assert!(
            near(bounds(&c), [0., 0., 0., 10., 10., 0.]),
            "{:?}",
            bounds(&c)
        );
        assert!(doc(&a).layer_by_path(HIDDEN).is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).undo_count(), undos);
        assert!(doc(&a).layer_by_path(VISIBLE).is_none() && a.scene.doc.objects.len() == 1);
    }

    #[test]
    fn make2d_puts_hidden_lines_on_their_own_layer_or_with_the_others() {
        // A small box under the large one: from the top it is hidden altogether.
        let low =
            r#"{"kind":"box","dx":2,"dy":2,"dz":1,"xform":[1,0,0,4,0,1,0,4,0,0,1,-5,0,0,0,1]}"#;
        let (mut a, _) = with(&[BOX, low]);
        view(&mut a, "Top");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Make2D\nShowHiddenLines=Yes\n\n");
        assert_eq!(last(&a), "Make2D: 4 visible lines and 4 hidden lines");
        let h = on(&a, HIDDEN);
        assert_eq!((on(&a, VISIBLE).len(), h.len()), (4, 4));
        assert!(
            near(bounds(&h), [4., 4., 0., 6., 6., 0.]),
            "{:?}",
            bounds(&h)
        );
        typed(&mut a, "Undo\n");
        a.scene.selected = vec![0, 1];
        typed(
            &mut a,
            "Make2D\nShowHiddenLines=Yes\nCreateHiddenLinesLayer=No\n\n",
        );
        assert_eq!((on(&a, VISIBLE).len(), on(&a, HIDDEN).len()), (8, 0));
        // A second drawing uses the same layer again.
        a.scene.selected = vec![0];
        typed(&mut a, "Make2D\n\n");
        assert_eq!(on(&a, VISIBLE).len(), 12);
    }

    #[test]
    fn make2d_layout_looks_along_the_construction_plane() {
        let (mut a, ids) = with(&[BOX]);
        view(&mut a, "Front");
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\n\n");
        let b = bounds(&on(&a, VISIBLE));
        assert!(near(b, [0., 0., 0., 10., 4., 0.]), "{b:?}");
        typed(&mut a, "Undo\n");
        // A perspective view is refused, its construction plane is not.
        view(&mut a, "Perspective");
        let active = a.scene.active;
        let c = &mut a.scene.views[active].camera;
        assert!(!c.parallel);
        c.cplane = [[1., 2., 3.], [0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\n\n");
        assert!(
            last(&a).contains("a perspective view is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, "Layout=CPlane\n\n");
        assert_eq!(last(&a), "Make2D: 4 visible lines");
        let b = bounds(&on(&a, VISIBLE));
        assert!(near(b, [-2., -3., 0., 8., 1., 0.]), "{b:?}");
    }

    /// MEASURED Third / First angle projection: World Top, Front and Right (Left), in the US
    /// or European layout; a perspective fourth view is left out by name.
    #[test]
    fn make2d_four_view_layouts() {
        let b10x6x4 = r#"{"kind":"box","dx":10,"dy":6,"dz":4}"#;
        let within = |cs: &[NurbsCurve], r: [f64; 4]| {
            cs.iter()
                .filter(|c| {
                    let b = bounds(std::slice::from_ref(c));
                    b[0] >= r[0] - 1e-9
                        && b[1] >= r[1] - 1e-9
                        && b[3] <= r[2] + 1e-9
                        && b[4] <= r[3] + 1e-9
                })
                .count()
        };
        for (layout, top, side) in [
            ("ThirdAngle", [0., 6., 10., 12.], [12., 0., 18., 4.]),
            ("FirstAngle", [0., -8., 10., -2.], [12., 0., 18., 4.]),
        ] {
            let (mut a, ids) = with(&[b10x6x4]);
            view(&mut a, "Perspective");
            select(&mut a, ids[0]);
            let undos = doc(&a).undo_count();
            typed(&mut a, &format!("Make2D\nLayout={layout}\n\n"));
            assert_eq!(
                last(&a),
                "Make2D: 12 visible lines; left out: the fourth view (perspective: not implemented yet)",
                "{layout}"
            );
            assert_eq!(doc(&a).undo_count(), undos + 1);
            let c = on(&a, VISIBLE);
            assert_eq!(within(&c, [0., 0., 10., 4.]), 4, "{layout}: front");
            assert_eq!(within(&c, top), 4, "{layout}: top");
            assert_eq!(within(&c, side), 4, "{layout}: side");
            assert!(c
                .iter()
                .all(|l| l.order == 2 && bounds(std::slice::from_ref(l))[2] == 0.0));
        }
        // A parallel active view is the fourth: beside the side view, level with Top.
        let (mut a, ids) = with(&[b10x6x4]);
        view(&mut a, "Top");
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\nLayout=ThirdAngle\n\n");
        assert_eq!(last(&a), "Make2D: 16 visible lines");
        assert_eq!(within(&on(&a, VISIBLE), [20., 6., 30., 12.]), 4);
    }

    #[test]
    fn make2d_keeps_circles_exact_and_says_what_is_fitted() {
        let (mut a, ids) = with(&[
            r#"{"kind":"cylinder","radius":3,"height":5}"#,
            r#"{"kind":"torus","major":5,"minor":2}"#,
        ]);
        view(&mut a, "Top");
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\n\n");
        for c in on(&a, VISIBLE) {
            let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
            let (t0, t1) = n.domain();
            for i in 0..=20 {
                let p = n.point(t0 + (t1 - t0) * f64::from(i) / 20.0);
                assert!(
                    (p[0].hypot(p[1]) - 3.0).abs() < 1e-12 && p[2] == 0.0,
                    "{p:?}"
                );
            }
        }
        typed(&mut a, "Undo\n");
        // From the front the circles are lines: a rectangle of 6 by 5.
        view(&mut a, "Front");
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\n\n");
        let c = on(&a, VISIBLE);
        assert_eq!(last(&a), "Make2D: 4 visible lines");
        assert!(c.iter().all(|c| c.order == 2));
        assert!(
            near(bounds(&c), [-3., 0., 0., 3., 5., 0.]),
            "{:?}",
            bounds(&c)
        );
        typed(&mut a, "Undo\n");
        select(&mut a, ids[1]);
        typed(&mut a, "Make2D\n\n");
        assert!(last(&a).contains("; approximate: "), "{}", last(&a));
    }

    #[test]
    fn make2d_names_what_it_leaves_out() {
        let (mut a, _) = with(&[BOX]);
        let c = Geometry::Curve(line([0.; 3], [1., 0., 0.]));
        a.history.add(&mut a.scene.doc, c).unwrap();
        a.scene.rebuild();
        a.sync();
        view(&mut a, "Top");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Make2D\n\n");
        let said = last(&a);
        assert!(
            said.starts_with("Make2D: 4 visible lines; left out: "),
            "{said}"
        );
        assert!(said.ends_with("(curves are not implemented yet)"), "{said}");
        let undos = doc(&a).undo_count();
        a.scene.selected = vec![1];
        typed(&mut a, "Make2D\n\n");
        assert!(
            last(&a).starts_with("Make2D: nothing to draw: "),
            "{}",
            last(&a)
        );
        a.scene.selected.clear();
        typed(&mut a, "Make2D\n\n");
        assert_eq!(last(&a), "Make2D cancelled");
        assert_eq!(doc(&a).undo_count(), undos);
    }

    #[test]
    fn live_make2d_runs_on_the_worker() {
        let (mut a, ids) = with(&[BOX]);
        a.background_exact = true;
        view(&mut a, "Top");
        select(&mut a, ids[0]);
        let before = counters();
        typed(&mut a, "Make2D\n\n");
        assert!(a.exact_job_running());
        assert_eq!(counters(), before, "no OCCT work on the UI thread");
        wait(&mut a);
        assert_eq!(last(&a), "Make2D: 4 visible lines");
    }
}
