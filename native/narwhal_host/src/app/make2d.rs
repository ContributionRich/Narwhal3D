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
//! - ObjectProperties=FromInputObjects copies colour, linetype, print colour and print width
//!   of the source object; MaintainSourceLayers puts each curve on a sublayer of its output
//!   layer named by the source object's full layer path;
//! - SceneSilhouette=Yes puts each object's visible outlines on "Make2D::Silhouettes", which
//!   prints 0.5 mm wide (the help says "object silhouettes in a heavier line weight"; the
//!   outline of the whole scene is not separated from each object's);
//! - GroupOutput=Yes makes one new group per source object;
//! - ClippingPlaneIntersections, ViewportRectangle and RegisterWithPrevious are listed
//!   (MEASURED help options) and Yes says "not implemented yet";
//! - perspective views, meshes, curves and other objects say "not implemented yet" (OURS: an
//!   exact perspective drawing is not proven -- every line must stay the exact image of
//!   its edge, and that is not measured for OCCT's perspective hidden-line removal).
use super::exactcmds::{quiet, Kind, Running};
use super::facecmds::FaceEditMade;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;
use std::sync::Arc;

type P3 = [f64; 3];

/// The default parent layer (OURS name; MEASURED help "Layer name: Set the parent layer of
/// the 2-D drawing output. Different types of curves are categorized by sublayers").
const ROOT: &str = "Make2D";
#[cfg(test)]
const VISIBLE: &str = "Make2D::Visible";
#[cfg(test)]
const HIDDEN: &str = "Make2D::Hidden";
#[cfg(test)]
const SILHOUETTES: &str = "Make2D::Silhouettes";

/// The sublayer a line goes to under the parent layer (OURS names).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Out {
    Visible,
    Hidden,
    Silhouettes,
}

impl Out {
    fn name(self) -> &'static str {
        match self {
            Out::Visible => "Visible",
            Out::Hidden => "Hidden",
            Out::Silhouettes => "Silhouettes",
        }
    }
}
/// OURS: the print width of silhouettes, in millimetres.
const SILHOUETTE_WIDTH: f64 = 0.5;

/// Object properties of the drawing (MEASURED help "Object properties: From input objects
/// -- Copies properties from the input objects. By output layers -- Properties are
/// determined by the output layers. Maintain source layers").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Props {
    /// OURS: the colour, linetype, print colour and print width of the source object, on
    /// the output layers.
    FromInput,
    /// The output layers decide (the default, OURS).
    ByLayers,
    /// OURS: each curve on a sublayer of its output layer named by its source object's
    /// full layer path ("Make2D::Visible::Walls::Outer").
    SourceLayers,
}

#[derive(Clone)]
pub(super) struct Session {
    /// MEASURED "Layer name: Set the parent layer of the 2-D drawing output".
    root: String,
    /// MEASURED "View: Specifies the view to use for the projection. The list includes
    /// standard and named views". None is the active view (OURS default); Some is a
    /// standard view's name.
    view: Option<&'static str>,
    hidden: bool,
    tangent: bool,
    own_layer: bool,
    cplane: bool,
    /// Four views: `Some(first_angle)`.
    four: Option<bool>,
    props: Props,
    /// MEASURED "Scene silhouette: Draws object silhouettes in a heavier line weight".
    silhouette: bool,
    /// MEASURED "Group output: Groups the output curves by the source objects".
    group: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            root: ROOT.into(),
            view: None,
            hidden: false,
            tangent: false,
            own_layer: true,
            cplane: false,
            four: None,
            props: Props::ByLayers,
            silhouette: false,
            group: false,
        }
    }
}

/// MEASURED help options the native Make2D does not draw yet: listed, and Yes is refused by
/// name.
const NOT_YET: [(&str, &str); 3] = [
    (
        "ClippingPlaneIntersections",
        "clipping plane intersections are not implemented yet",
    ),
    (
        "ViewportRectangle",
        "the viewport rectangle applies only to perspective views, which are not implemented yet",
    ),
    (
        "RegisterWithPrevious",
        "registering with the previous drawing is not implemented yet",
    ),
];

impl Session {
    fn shown(&self) -> String {
        let yn = |b| if b { "Yes" } else { "No" };
        format!(
            "( View={}  LayerName={}  ShowHiddenLines={}  ShowTangentEdges={}  CreateHiddenLinesLayer={}  Layout={}  \
             ObjectProperties={}  SceneSilhouette={}  GroupOutput={}  \
             ClippingPlaneIntersections=No  ViewportRectangle=No  RegisterWithPrevious=No )",
            self.view.unwrap_or("Active"),
            self.root,
            yn(self.hidden),
            yn(self.tangent),
            yn(self.own_layer),
            self.layout(),
            match self.props {
                Props::FromInput => "FromInputObjects",
                Props::ByLayers => "ByOutputLayers",
                Props::SourceLayers => "MaintainSourceLayers",
            },
            yn(self.silhouette),
            yn(self.group),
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
        if is("View") {
            let Some(v) = value.as_deref() else {
                return Err(
                    "View is Active or a standard view (Top, Bottom, Left, Right, \
                            Front, Back)"
                        .into(),
                );
            };
            if v == "active" {
                self.view = None;
                return Ok(());
            }
            return match standard_view(v) {
                Some(n) if !n.parallel => Err(format!(
                    "View={}: a perspective view is not implemented yet",
                    n.name
                )),
                Some(n) => {
                    self.view = Some(n.name);
                    Ok(())
                }
                // OURS: the native host has no named views yet.
                None => Err(format!(
                    "View: {v} is not a standard view; named views are not implemented yet"
                )),
            };
        }
        if is("LayerName") {
            let text = text.split_once('=').map(|(_, v)| v.trim()).unwrap_or("");
            let bad = text.split("::").any(|p| p.trim().is_empty());
            if bad {
                return Err("LayerName needs a layer name (a path like Drawings::Plan)".into());
            }
            self.root = text.to_string();
            return Ok(());
        }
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
        if is("ObjectProperties") {
            self.props = match value.as_deref() {
                None => match self.props {
                    Props::FromInput => Props::ByLayers,
                    Props::ByLayers => Props::SourceLayers,
                    Props::SourceLayers => Props::FromInput,
                },
                Some("frominputobjects") => Props::FromInput,
                Some("byoutputlayers") => Props::ByLayers,
                Some("maintainsourcelayers") => Props::SourceLayers,
                Some(_) => {
                    return Err("ObjectProperties is FromInputObjects, ByOutputLayers or \
                                MaintainSourceLayers"
                        .into())
                }
            };
            return Ok(());
        }
        if let Some((name, why)) = NOT_YET.iter().find(|(n, _)| is(n)) {
            return match value.as_deref() {
                Some("no") => Ok(()),
                None | Some("yes") => Err(format!("{name}: {why}")),
                Some(_) => Err(format!("{name} must be Yes or No")),
            };
        }
        let flag = if is("ShowHiddenLines") {
            &mut self.hidden
        } else if is("ShowTangentEdges") {
            &mut self.tangent
        } else if is("CreateHiddenLinesLayer") {
            &mut self.own_layer
        } else if is("SceneSilhouette") {
            &mut self.silhouette
        } else if is("GroupOutput") {
            &mut self.group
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

/// A standard view by name (case-insensitive): Top, Front, Right, Perspective, Bottom,
/// Back or Left.
fn standard_view(name: &str) -> Option<&'static crate::camera::NamedView> {
    (crate::camera::NAMED_VIEWS.iter())
        .chain(crate::camera::OPPOSITE_VIEWS.iter())
        .find(|v| v.name.eq_ignore_ascii_case(name))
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

/// One line of the drawing: the input it comes from, whether it is hidden, whether it is an
/// outline (a silhouette), and the curve.
struct Line {
    child: usize,
    hidden: bool,
    outline: bool,
    curve: NurbsCurve,
}

/// What the drawing consists of.
struct Drawing {
    visible: Vec<Line>,
    hidden: Vec<Line>,
    fitted: usize,
}

/// The records of `view_lines_v1` as a drawing. `shift` is the view's origin in the drawing.
fn drawing(lines: Vec<(usize, NurbsCurve)>, s: &Session, shift: [f64; 2], touch: f64) -> Drawing {
    let (mut kept, mut fitted): (Vec<Line>, usize) = (Vec::new(), 0);
    let mut ready: Vec<(bool, usize, Line)> = Vec::new();
    for (index, mut c) in lines {
        // `index` is 8 * child + kind + 1 (geometry_core view_lines).
        let child = (index - 1) / 8;
        let kind = (index - 1) % 8;
        let (hidden, kind) = (kind >= 4, kind % 4);
        if hidden && !s.hidden || kind == 3 && !s.tangent {
            continue;
        }
        for h in c.cvs.chunks_exact_mut(4) {
            h[0] -= shift[0] * h[3];
            h[1] -= shift[1] * h[3];
        }
        if let Some(curve) = straightened(c) {
            let outline = kind == 1 || kind == 2;
            ready.push((
                hidden,
                kind,
                Line {
                    child,
                    hidden,
                    outline,
                    curve,
                },
            ));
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
            .then(reach(&b.2.curve).total_cmp(&reach(&a.2.curve)))
    });
    for (_, kind, l) in ready {
        match kept.iter_mut().find(|k| covered(&l.curve, &k.curve, touch)) {
            // An outline on an edge (a cylinder's seam seen side on) makes that edge a
            // silhouette too (OURS).
            Some(k) => k.outline |= l.outline && k.hidden == l.hidden,
            None => {
                fitted += usize::from(kind == 2);
                kept.push(l);
            }
        }
    }
    let (hidden, visible): (Vec<_>, Vec<_>) = kept.into_iter().partition(|l| l.hidden);
    Drawing {
        visible,
        hidden,
        fitted,
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// One input of the drawing: its object and its layer's full path.
#[derive(Clone)]
pub(super) struct Source {
    pub(super) id: hd::Id,
    pub(super) layer: String,
}

/// The output layer of a line (OURS names, see the module comment).
fn layer_of(l: &Line, s: &Session, src: &Source) -> (String, Out) {
    let out = if l.hidden && s.own_layer {
        Out::Hidden
    } else if !l.hidden && l.outline && s.silhouette {
        Out::Silhouettes
    } else {
        Out::Visible
    };
    let base = format!("{}::{}", s.root, out.name());
    let path = match s.props {
        Props::SourceLayers => format!("{base}::{}", src.layer),
        _ => base,
    };
    (path, out)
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
        for p in points(&c.curve) {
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
        for h in c.curve.cvs.chunks_exact_mut(4) {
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
    sources: Vec<Source>,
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
        Plan::One(view) => view_drawing(&shapes, view, &s, touch)?,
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
                Some(v) => view_drawing(&shapes, v, &s, touch)?,
                None => {
                    left_out.push("the fourth view (perspective: not implemented yet)".into());
                    empty()
                }
            };
            four_views(
                [
                    view_drawing(&shapes, world(TOP), &s, touch)?,
                    view_drawing(&shapes, world(FRONT), &s, touch)?,
                    view_drawing(&shapes, world(side), &s, touch)?,
                    last,
                ],
                first,
            )
        }
    };
    report(d, &s, &sources, left_out)
}

/// One view's drawing, its origin at the drawing's.
fn view_drawing(
    shapes: &[Arc<[u8]>],
    view: View,
    s: &Session,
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

fn report(
    d: Drawing,
    s: &Session,
    sources: &[Source],
    left_out: Vec<String>,
) -> Result<FaceEditMade, String> {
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
    if s.silhouette {
        let n = d.visible.iter().filter(|l| l.outline).count();
        report += &format!(", {} as silhouettes", count(n, "outline"));
    }
    if d.fitted > 0 {
        report += &format!(
            "; approximate: {} of curved surfaces fitted, not exact",
            count(d.fitted, "outline")
        );
    }
    let mut drawing = Vec::new();
    for l in d.visible.into_iter().chain(d.hidden) {
        let src = sources.get(l.child).ok_or("Make2D: a line of no input")?;
        let (path, out) = layer_of(&l, s, src);
        drawing.push(super::facecmds::Drawn {
            path,
            settings: layer_settings(out),
            archive: crate::authority::encode(&Geometry::Curve(l.curve))?,
            source: src.id,
        });
    }
    let mut m = FaceEditMade::drawn(drawing, report + &tail);
    m.drawn_from_input = s.props == Props::FromInput;
    m.drawn_grouped = s.group;
    Ok(m)
}

/// The settings of a layer Make2D makes: hidden lines are grey; silhouettes print heavier
/// (OURS: 0.5 mm against the default width).
pub(super) fn layer_settings(out: Out) -> hd::Layer {
    let grey = if out == Out::Hidden { 160 } else { 0 };
    hd::Layer {
        id: hd::Id::NIL,
        name: String::new(),
        parent: hd::Id::NIL,
        color: [grey, grey, grey, 255],
        visible: true,
        locked: false,
        plot_color: None,
        plot_weight: if out == Out::Silhouettes {
            SILHOUETTE_WIDTH
        } else {
            0.0
        },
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

    fn make2d_view(&self, cplane: bool, named: Option<&str>) -> Result<View, String> {
        if let Some(n) = named.and_then(standard_view) {
            // MEASURED View option; OURS: Layout=CPlane takes that view's own CPlane.
            if cplane {
                let [origin, x, y, z] = n.cplane;
                return Ok(View {
                    origin,
                    axes: [z, x, y],
                });
            }
            let len = n.rotation.iter().map(|c| c * c).sum::<f64>().sqrt();
            let q = n.rotation.map(|c| c / len);
            let of = |a: P3| crate::camera::rotate(q, a);
            return Ok(View {
                origin: [0.0; 3],
                axes: [
                    of([0.0, 0.0, 1.0]),
                    of([1.0, 0.0, 0.0]),
                    of([0.0, 1.0, 0.0]),
                ],
            });
        }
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
        let s = self.exc.as_ref().expect("running").make2d.clone();
        let plan = match (s.four, self.make2d_view(s.cplane, s.view)) {
            (Some(first), v) => Plan::Four(first, v.ok()),
            (None, Ok(v)) => Plan::One(v),
            (None, Err(e)) => return self.exc_say(format!("Make2D: {e}")),
        };
        let touch = 1e-3 * self.model_tolerance();
        let Some(a) = self.history.authority.as_ref() else {
            let e = "Make2D: no document: edits need the native document";
            return self.exc_end(e.into(), false);
        };
        let (mut inputs, mut sources, mut left_out) = (Vec::new(), Vec::new(), Vec::new());
        for &id in ids {
            let what = match self.geometry_of(id) {
                Some(Geometry::Solid(_) | Geometry::Brep { .. }) => {
                    match a.doc.exact_shape_input(id) {
                        Ok(i) => {
                            inputs.push(i);
                            let layer = (a.doc.object(id))
                                .and_then(|o| a.doc.layer_full_path(o.attributes.layer))
                                .unwrap_or_else(|| "Default".into());
                            sources.push(Source { id, layer });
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
        self.face_edit_spawn(Kind::Make2D, move || {
            made(inputs, sources, plan, s, touch, left_out)
        })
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
        let d = drawing(all.clone(), &s, [0.0; 2], 1e-6);
        assert_eq!((d.visible.len(), d.hidden.len(), d.fitted), (1, 2, 0));
        let d = drawing(all, &Session::default(), [1.0, 2.0], 1e-6);
        assert_eq!((d.visible.len(), d.hidden.len()), (1, 0));
        assert_eq!(points(&d.visible[0].curve), [[-1., -2., 0.], [9., -2., 0.]]);
    }

    #[test]
    fn make2d_options_toggle_take_values_and_refuse_others() {
        let mut s = Session::default();
        assert_eq!(
            s.shown(),
            "( View=Active  LayerName=Make2D  ShowHiddenLines=No  ShowTangentEdges=No  \
             CreateHiddenLinesLayer=Yes  Layout=CurrentView  ObjectProperties=ByOutputLayers  SceneSilhouette=No  \
             GroupOutput=No  ClippingPlaneIntersections=No  ViewportRectangle=No  \
             RegisterWithPrevious=No )"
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
        // The MEASURED help options: properties, silhouettes, groups...
        let mut s = Session::default();
        s.set("ObjectProperties=FromInputObjects").unwrap();
        assert_eq!(s.props, Props::FromInput);
        s.set("objectproperties").unwrap();
        assert_eq!(s.props, Props::ByLayers);
        s.set("ObjectProperties=MaintainSourceLayers").unwrap();
        assert_eq!(s.props, Props::SourceLayers);
        assert!(s.set("ObjectProperties=Layer").is_err());
        s.set("SceneSilhouette=Yes").unwrap();
        s.set("GroupOutput").unwrap();
        assert!(s.silhouette && s.group);
        assert!(s.shown().contains(
            "ObjectProperties=MaintainSourceLayers  SceneSilhouette=Yes  GroupOutput=Yes"
        ));
        // ... and the ones not drawn yet: listed, No accepted, Yes refused by name.
        for (name, _) in NOT_YET {
            assert!(s.shown().contains(&format!("{name}=No")));
            s.set(&format!("{name}=No")).unwrap();
            let e = s.set(&format!("{name}=Yes")).unwrap_err();
            assert!(
                e.starts_with(name) && e.ends_with("not implemented yet"),
                "{e}"
            );
            assert!(s.set(name).is_err());
        }
    }

    #[test]
    fn make2d_output_layers_follow_the_options() {
        let l = |hidden, outline| Line {
            child: 0,
            hidden,
            outline,
            curve: line([0.; 3], [1., 0., 0.]),
        };
        let src = Source {
            id: hd::Id::NIL,
            layer: "Walls::Outer".into(),
        };
        let mut s = Session {
            hidden: true,
            ..Session::default()
        };
        let p = |l: &Line, s: &Session| layer_of(l, s, &src).0;
        assert_eq!(p(&l(false, true), &s), VISIBLE);
        assert_eq!(p(&l(true, true), &s), HIDDEN);
        s.silhouette = true;
        assert_eq!(p(&l(false, true), &s), SILHOUETTES);
        assert_eq!(p(&l(false, false), &s), VISIBLE);
        assert_eq!(
            layer_of(&l(true, true), &s, &src),
            (HIDDEN.into(), Out::Hidden)
        );
        s.props = Props::SourceLayers;
        assert_eq!(p(&l(true, false), &s), "Make2D::Hidden::Walls::Outer");
        s.own_layer = false;
        assert_eq!(p(&l(true, false), &s), "Make2D::Visible::Walls::Outer");
        s.set("LayerName=Drawings::Plan").unwrap();
        assert_eq!(
            p(&l(true, false), &s),
            "Drawings::Plan::Visible::Walls::Outer"
        );
        assert_eq!(
            layer_settings(Out::Silhouettes).plot_weight,
            SILHOUETTE_WIDTH
        );
        assert_eq!(layer_settings(Out::Visible).plot_weight, 0.0);
        assert_eq!(layer_settings(Out::Hidden).color[0], 160);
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
    fn make2d_view_and_layer_name_options_take_values_and_refuse_others() {
        let mut s = Session::default();
        s.set("View=front").unwrap();
        assert_eq!(s.view, Some("Front"));
        s.set("View=Bottom").unwrap();
        assert_eq!(s.view, Some("Bottom"));
        s.set("View=Active").unwrap();
        assert_eq!(s.view, None);
        assert_eq!(
            s.set("View=Perspective").unwrap_err(),
            "View=Perspective: a perspective view is not implemented yet"
        );
        assert_eq!(
            s.set("View=MyView").unwrap_err(),
            "View: myview is not a standard view; named views are not implemented yet"
        );
        assert!(s.set("View").is_err());
        s.set("LayerName=Drawings::Plan").unwrap();
        assert_eq!(s.root, "Drawings::Plan");
        for bad in ["LayerName=", "LayerName", "LayerName=A::::B"] {
            assert!(s.set(bad).is_err(), "{bad}");
        }
        assert_eq!(s.root, "Drawings::Plan");
        assert!(s
            .shown()
            .starts_with("( View=Active  LayerName=Drawings::Plan  "));
    }

    #[test]
    fn make2d_from_a_standard_view_not_the_active_one_on_a_named_parent_layer() {
        let (mut a, ids) = with(&[BOX]);
        view(&mut a, "Top");
        select(&mut a, ids[0]);
        let undos = doc(&a).undo_count();
        typed(&mut a, "Make2D\nView=Front\nLayerName=Sheet1\n\n");
        assert_eq!(last(&a), "Make2D: 4 visible lines");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        assert!(doc(&a).layer_by_path(VISIBLE).is_none());
        let c = on(&a, "Sheet1::Visible");
        assert!(
            near(bounds(&c), [0., 0., 0., 10., 4., 0.]),
            "{:?}",
            bounds(&c)
        );
        // Bottom: right is world X and up is world -Y.
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\nView=Bottom\nLayerName=Sheet2\n\n");
        let c = on(&a, "Sheet2::Visible");
        assert!(
            near(bounds(&c), [0., -10., 0., 10., 0., 0.]),
            "{:?}",
            bounds(&c)
        );
    }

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
    fn make2d_groups_by_source_and_keeps_source_layers_and_properties() {
        let far =
            r#"{"kind":"box","dx":2,"dy":2,"dz":1,"xform":[1,0,0,20,0,1,0,0,0,0,1,0,0,0,0,1]}"#;
        let (mut a, ids) = with(&[BOX, far]);
        // The first box on "Parts::Steel", red by object.
        {
            let au = a.history.authority.as_mut().unwrap();
            let mut t = au.doc.begin("setup");
            let layer = t
                .add_layer_path("Parts::Steel", &layer_settings(Out::Visible))
                .unwrap();
            t.set_object_layer(ids[0], layer).unwrap();
            t.set_object_color(ids[0], 1, [200, 10, 20, 255]).unwrap();
            t.commit();
            a.history.refresh_all(&mut a.scene.doc).unwrap();
            a.scene.rebuild();
        }
        view(&mut a, "Top");
        let groups = doc(&a).groups().len();
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Make2D\nGroupOutput=Yes\n\n");
        assert_eq!(last(&a), "Make2D: 8 visible lines");
        let d = doc(&a);
        assert_eq!(d.groups().len(), groups + 2);
        for g in &d.groups()[groups..] {
            assert_eq!(d.group_members(g.id).len(), 4);
        }
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).groups().len(), groups);
        // MaintainSourceLayers: sublayers named by each source's layer path.
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Make2D\nObjectProperties=MaintainSourceLayers\n\n");
        assert_eq!(on(&a, "Make2D::Visible::Parts::Steel").len(), 4);
        assert_eq!(on(&a, "Make2D::Visible::Default").len(), 4);
        assert!(on(&a, VISIBLE).is_empty());
        typed(&mut a, "Undo\n");
        // FromInputObjects: the red box draws red; the other stays by layer.
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Make2D\nObjectProperties=FromInputObjects\n\n");
        let d = doc(&a);
        let layer = d.layer_by_path(VISIBLE).unwrap();
        let colors: Vec<(u8, [u8; 4])> = (d.object_ids().iter())
            .filter_map(|&id| d.object(id))
            .filter(|o| o.attributes.layer == layer)
            .map(|o| (o.attributes.color_source, o.attributes.color))
            .collect();
        assert_eq!(colors.len(), 8);
        assert_eq!(
            colors
                .iter()
                .filter(|c| *c == &(1, [200, 10, 20, 255]))
                .count(),
            4
        );
        assert_eq!(colors.iter().filter(|c| c.0 == 0).count(), 4);
    }

    #[test]
    fn make2d_scene_silhouettes_are_the_exact_outlines_on_a_heavier_layer() {
        let (mut a, ids) = with(&[r#"{"kind":"cylinder","radius":3,"height":5}"#]);
        view(&mut a, "Front");
        select(&mut a, ids[0]);
        typed(&mut a, "Make2D\nSceneSilhouette=Yes\n\n");
        assert_eq!(
            last(&a),
            "Make2D: 4 visible lines, 2 outlines as silhouettes"
        );
        // The two sides of the cylinder are its outlines: exact lines 5 long at x = -3, 3.
        let s = on(&a, SILHOUETTES);
        assert_eq!(s.len(), 2);
        for c in &s {
            let p = points(c);
            assert_eq!((c.order, p.len()), (2, 2));
            assert!((p[0][0].abs() - 3.0).abs() < 1e-12 && (p[0][0] - p[1][0]).abs() < 1e-12);
            assert!((distance(p[0], p[1]) - 5.0).abs() < 1e-12, "{p:?}");
        }
        assert_eq!(on(&a, VISIBLE).len(), 2);
        let d = doc(&a);
        let l = d.layer(d.layer_by_path(SILHOUETTES).unwrap()).unwrap();
        assert_eq!(l.plot_weight, SILHOUETTE_WIDTH);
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
