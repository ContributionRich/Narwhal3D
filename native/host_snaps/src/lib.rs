// SPDX-License-Identifier: GPL-3.0-or-later
//! Object snaps (Osnap) for the native host, on EXACT geometry.
//!
//! The host builds a [`Snapper`] from its decoded document (curves, brep edges,
//! points, mesh vertices) whenever the document changes, and calls
//! [`Snapper::query`] per pointer move. Every candidate is evaluated on the
//! document's own NURBS (`pure_core::nearest::Nurbs`); no display polyline or
//! tessellation is ever read. Snapping only returns a location: it never changes
//! document geometry.
//!
//! Behaviour is MEASURED from the current app (`narwhal3d/osnap.py`,
//! `narwhal3d/bridge.py` snap targets, `native/selection_core` static/dynamic snap
//! survivors) and the reference application's help page `user_interface/object_snaps`. Items marked OURS
//! are the app's own choices, kept so the native host behaves like the app.
// `!(x > 0.)` is deliberate: it also rejects NaN.
#![allow(clippy::neg_cmp_op_on_partial_ord)]
mod curve;

use curve::{add, dot, scale, sub};
mod guide;
mod reference;
mod smarttrack;
pub use curve::{Curve, CurveRefusal, MAX_CVS, P3};
pub use guide::Guide;
pub use reference::{ray_line, Fed, Need, RefKind, RefSnap};
pub use smarttrack::{SmartTrack, TrackKind, TrackSnap, TrackUnsupported};

/// The snaps that can persist, in the help's order -- which is also the app's tie
/// order at equal distance (`osnap.PERSISTENT`, `osnap._choose`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    Cen,
    End,
    Int,
    Knot,
    Mid,
    Near,
    Perp,
    Point,
    Quad,
    Tan,
    Vertex,
}

impl Mode {
    pub const ALL: [Mode; 11] = [
        Mode::Cen,
        Mode::End,
        Mode::Int,
        Mode::Knot,
        Mode::Mid,
        Mode::Near,
        Mode::Perp,
        Mode::Point,
        Mode::Quad,
        Mode::Tan,
        Mode::Vertex,
    ];
    /// The name the Osnap control and the snap marker label show.
    pub const fn label(self) -> &'static str {
        match self {
            Mode::Cen => "Cen",
            Mode::End => "End",
            Mode::Int => "Int",
            Mode::Knot => "Knot",
            Mode::Mid => "Mid",
            Mode::Near => "Near",
            Mode::Perp => "Perp",
            Mode::Point => "Point",
            Mode::Quad => "Quad",
            Mode::Tan => "Tan",
            Mode::Vertex => "Vertex",
        }
    }
    /// Case-insensitive name -> mode (the command line is case-insensitive).
    pub fn parse(name: &str) -> Option<Mode> {
        let n = name.trim();
        Mode::ALL
            .into_iter()
            .find(|m| m.label().eq_ignore_ascii_case(n))
    }
    const fn bit(self) -> u16 {
        1 << self as u16
    }
    /// Perp and Tan are "not effective for the first point of a command".
    pub const fn needs_previous_point(self) -> bool {
        matches!(self, Mode::Perp | Mode::Tan)
    }
}

/// A set of modes (bitmask over [`Mode::ALL`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes(u16);

impl Modes {
    pub const NONE: Modes = Modes(0);
    pub fn of(modes: &[Mode]) -> Modes {
        Modes(modes.iter().fold(0, |a, m| a | m.bit()))
    }
    pub fn contains(self, m: Mode) -> bool {
        self.0 & m.bit() != 0
    }
    pub fn insert(&mut self, m: Mode) {
        self.0 |= m.bit()
    }
    pub fn remove(&mut self, m: Mode) {
        self.0 &= !m.bit()
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    /// In [`Mode::ALL`] order.
    pub fn iter(self) -> impl Iterator<Item = Mode> {
        Mode::ALL.into_iter().filter(move |m| self.contains(*m))
    }
}

/// OURS (the app's `osnap.DEFAULT_RADIUS_PX`): the help leaves the shipped value unstated.
pub const DEFAULT_RADIUS_PX: f64 = 10.0;
/// OURS (the app's `osnap.DEFAULT_ENABLED`): every discrete snap on, Near off.
pub const DEFAULT_ENABLED: [Mode; 5] = [Mode::Cen, Mode::End, Mode::Mid, Mode::Point, Mode::Quad];

/// The persistent Osnap control state (`osnap.SnapSettings`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: Modes,
    /// "Clicking Disable suspends all enabled persistent object snaps temporarily."
    pub disabled: bool,
    /// "The Project checkbox ... projects any object snap to the current construction plane."
    pub project: bool,
    pub radius_px: f64,
    /// MEASURED default off (Options > Modeling Aids ships a setting that turns it on).
    pub snap_to_locked: bool,
    /// A one-shot snap (typed `End`, or Shift-click on the Osnap panel): it alone
    /// applies to the NEXT pick, then [`Settings::picked`] clears it.
    pub one_shot: Option<Mode>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: Modes::of(&DEFAULT_ENABLED),
            disabled: false,
            project: false,
            radius_px: DEFAULT_RADIUS_PX,
            snap_to_locked: false,
            one_shot: None,
        }
    }
}

impl Settings {
    pub fn set(&mut self, m: Mode, on: bool) {
        if on {
            self.enabled.insert(m)
        } else {
            self.enabled.remove(m)
        }
    }
    /// Flip one snap; returns whether it is now on.
    pub fn toggle(&mut self, m: Mode) -> bool {
        let on = !self.enabled.contains(m);
        self.set(m, on);
        on
    }
    /// Arm a one-shot snap by name (case-insensitive); None for an unknown name.
    pub fn one_shot(&mut self, name: &str) -> Option<Mode> {
        let m = Mode::parse(name)?;
        self.one_shot = Some(m);
        Some(m)
    }
    /// A point was picked: a one-shot snap is spent.
    pub fn picked(&mut self) {
        self.one_shot = None;
    }
    /// Right-click on a snap: "The object snap is enabled and all the recently
    /// enabled object snaps are disabled."
    pub fn only(&mut self, m: Mode) {
        self.enabled = Modes::of(&[m]);
    }
    /// The snaps for THIS pick. `suspend` is Alt, which INVERTS Disable ("When Disable
    /// is on, checked object snaps are enabled temporarily. When Disable is off, checked
    /// object snaps are disabled temporarily"). `first_point` drops Perp and Tan.
    pub fn active(&self, suspend: bool, first_point: bool) -> Modes {
        if let Some(m) = self.one_shot {
            // OURS: an explicitly typed one-shot applies even with Disable on or Alt
            // held; Perp/Tan still cannot apply to a first point (help).
            return if first_point && m.needs_previous_point() {
                Modes::NONE
            } else {
                Modes::of(&[m])
            };
        }
        if self.disabled != suspend {
            return Modes::NONE;
        }
        let mut m = self.enabled;
        if first_point {
            m.remove(Mode::Perp);
            m.remove(Mode::Tan);
        }
        m
    }
}

/// What one target is, as decoded from the document.
#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    /// A point object: `Point`.
    Point(P3),
    /// A point cloud: `Point` on each point.
    Points(Vec<P3>),
    /// A curve or one brep edge: End, Mid, Cen, Quad, Knot, Near, Perp, Tan, Int.
    Curve(Curve),
    /// A mesh's vertices: `Vertex` ("Snap to a mesh or SubD vertex").
    MeshVertices(Vec<P3>),
}

/// Precomputed, cursor-independent snap facts for one target.
#[derive(Clone, Debug)]
pub struct Target {
    pub object: u128,
    /// Which part of the object: the brep edge index, else 0.
    pub part: u32,
    pub locked: bool,
    geometry: Geometry,
    ends: Vec<(P3, f64)>,
    mids: Vec<(P3, Option<f64>)>,
    center: Option<P3>,
    knots: Vec<(P3, f64)>,
    /// Ellipse (not circle) axis ends: extra Quads when oblique.
    axis_ends: Vec<(P3, f64)>,
    self_ints: Vec<(P3, f64, f64)>,
    control_points: Vec<P3>,
    bbox: [P3; 2],
}

impl Target {
    pub fn new(
        object: u128,
        part: u32,
        geometry: Geometry,
        locked: bool,
    ) -> Result<Target, CurveRefusal> {
        let (mut ends, mut mids, mut center, mut knots) = (vec![], vec![], None, vec![]);
        let (mut axis_ends, mut self_ints) = (vec![], vec![]);
        let pts: Vec<P3> = match &geometry {
            Geometry::Point(p) => vec![*p],
            Geometry::Points(v) | Geometry::MeshVertices(v) => v.clone(),
            Geometry::Curve(c) => {
                ends = c.ends();
                mids = c.mids();
                let cen = c.center();
                center = cen.map(|x| x.0);
                if let Some((p, true)) = cen {
                    // the ends of the ellipse axes: feet of the normals from the centre
                    axis_ends = c.perps(p);
                }
                self_ints = c.self_intersections();
                knots = c.interior_knots();
                let mut v = c.cv_box().to_vec();
                v.extend(center);
                v
            }
        };
        if pts.is_empty() {
            return Err(CurveRefusal::Malformed);
        }
        if pts.iter().flatten().any(|v| !v.is_finite()) {
            return Err(CurveRefusal::NonFinite);
        }
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for p in &pts {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        Ok(Target {
            object,
            part,
            locked,
            geometry,
            ends,
            mids,
            center,
            knots,
            axis_ends,
            self_ints,
            control_points: Vec::new(),
            bbox: [lo, hi],
        })
    }
    /// Displayed control/edit points (points on, or the object's grips shown): the help's
    /// Point snap includes "control point, edit point". The host passes exactly the
    /// points it displays; an empty list turns them off.
    pub fn set_control_points(&mut self, points: Vec<P3>) -> Result<(), CurveRefusal> {
        if points.iter().flatten().any(|v| !v.is_finite()) {
            return Err(CurveRefusal::NonFinite);
        }
        for p in &points {
            for (k, v) in p.iter().enumerate() {
                self.bbox[0][k] = self.bbox[0][k].min(*v);
                self.bbox[1][k] = self.bbox[1][k].max(*v);
            }
        }
        self.control_points = points;
        Ok(())
    }
    pub fn geometry(&self) -> &Geometry {
        &self.geometry
    }
    fn curve(&self) -> Option<&Curve> {
        match &self.geometry {
            Geometry::Curve(c) => Some(c),
            _ => None,
        }
    }
}

/// A pane: row-major world -> clip matrix and its pixel rectangle. Pixels match the
/// native host's `snap::project`: x right from `x0`, y DOWN from `y0`; behind the eye
/// (w <= 1e-12) does not project.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub matrix: [f64; 16],
    pub x0: f64,
    pub y0: f64,
    pub width: f64,
    pub height: f64,
}

impl View {
    pub fn project(&self, p: P3) -> Option<[f64; 2]> {
        let m = &self.matrix;
        let row =
            |r: usize| m[r * 4] * p[0] + m[r * 4 + 1] * p[1] + m[r * 4 + 2] * p[2] + m[r * 4 + 3];
        let w = row(3);
        if !(w > 1e-12) {
            return None;
        }
        let s = [
            self.x0 + (row(0) / w + 1.0) * self.width / 2.0,
            self.y0 + (1.0 - row(1) / w) * self.height / 2.0,
        ];
        s.iter().all(|v| v.is_finite()).then_some(s)
    }
    /// `p` with weight `w` (1 a place, 0 a direction) as homogeneous pixels: the pixel is
    /// `[x / z, y / z]`, in front of the eye when `z > 0`.
    fn homogeneous(&self, p: P3, w: f64) -> P3 {
        let m = &self.matrix;
        let row = |r: usize| {
            m[r * 4] * p[0] + m[r * 4 + 1] * p[1] + m[r * 4 + 2] * p[2] + m[r * 4 + 3] * w
        };
        let z = row(3);
        [
            self.x0 * z + (row(0) + z) * self.width / 2.0,
            self.y0 * z + (z - row(1)) * self.height / 2.0,
            z,
        ]
    }
    /// The size of the pixel rows' linear part: pixels a unit step moves (times `z`).
    fn pixel_scale(&self) -> f64 {
        let m = &self.matrix;
        (0..3)
            .map(|k| (m[k] * self.width / 2.0).hypot(m[4 + k] * self.height / 2.0))
            .fold(0.0, f64::hypot)
    }
    /// Can anything in the world box land within `r` px of `mouse`? Exact: with every
    /// corner in front of the eye a box projects inside its corners' rectangle; a box
    /// reaching the eye plane is never culled (`osnap.box_screen_rect`).
    fn box_reaches(&self, b: &[P3; 2], mouse: [f64; 2], r: f64) -> bool {
        let (mut x0, mut y0) = (f64::INFINITY, f64::INFINITY);
        let (mut x1, mut y1) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for i in 0..8 {
            let p = [b[i & 1][0], b[(i >> 1) & 1][1], b[(i >> 2) & 1][2]];
            match self.project(p) {
                Some(s) => {
                    x0 = x0.min(s[0]);
                    x1 = x1.max(s[0]);
                    y0 = y0.min(s[1]);
                    y1 = y1.max(s[1]);
                }
                None => return true,
            }
        }
        let dx = (x0 - mouse[0]).max(mouse[0] - x1).max(0.);
        let dy = (y0 - mouse[1]).max(mouse[1] - y1).max(0.);
        // OURS: 1 px slack so float noise can only keep more.
        dx.hypot(dy) <= r + 1.0
    }
}

/// The construction plane: origin and orthonormal axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlane {
    pub origin: P3,
    pub x: P3,
    pub y: P3,
}

impl CPlane {
    pub const WORLD_XY: CPlane = CPlane {
        origin: [0.; 3],
        x: [1., 0., 0.],
        y: [0., 1., 0.],
    };
    fn project(&self, p: P3) -> P3 {
        let d = sub(p, self.origin);
        add(
            self.origin,
            add(scale(self.x, dot(d, self.x)), scale(self.y, dot(d, self.y))),
        )
    }
}

/// One pointer query.
#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    pub view: &'a View,
    /// Pointer in the same pixel space as [`View::project`].
    pub mouse: [f64; 2],
    pub cplane: CPlane,
    /// From [`Settings::active`].
    pub modes: Modes,
    pub radius_px: f64,
    /// The previous picked point (Perp/Tan need it; without it they offer nothing).
    pub base: Option<P3>,
    pub snap_to_locked: bool,
    /// Settings::project: drop the snapped point onto the construction plane.
    pub project: bool,
}

/// The snap the marker jumps to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    pub mode: Mode,
    /// Where the pick lands (on the cplane when `project` is on).
    pub point: P3,
    /// The point on the object before any Project.
    pub on_object: P3,
    /// Index into the snapper's targets, its object and part. A place on guides alone
    /// counts the guides on after the targets, with no object (0).
    pub target: usize,
    pub object: u128,
    pub part: u32,
    /// Curve parameter of `on_object` on the target, when it has one.
    pub parameter: Option<f64>,
    /// Int: the other target.
    pub other: Option<usize>,
    /// The place lies on a guide and on no object.
    pub on_guide: bool,
    /// Marker position (pixels) and its pixel distance from the pointer.
    pub screen: [f64; 2],
    pub distance_px: f64,
}

impl Snap {
    /// The marker label. MEASURED (ui_core `ui_snap_marker`, `ui.py:draw_snap_marker`):
    /// every mode draws the same open square; only this label differs.
    pub fn label(&self) -> &'static str {
        self.mode.label()
    }
}

/// Why a query cannot be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryError {
    InvalidView,
    InvalidMouse,
    InvalidRadius,
    InvalidBase,
}

/// The document's snap targets. Rebuild when the document changes.
#[derive(Debug, Default)]
pub struct Snapper {
    targets: Vec<Target>,
    guides: Vec<Guide>,
    /// Int hits per target pair (cursor-independent, so computed once per snapper);
    /// `None`: the pair was refused (no Int, never a stand-in).
    pair_hits: std::sync::Mutex<std::collections::HashMap<(usize, usize), PairHits>>,
}

type PairHits = Option<std::sync::Arc<Vec<(P3, f64, f64)>>>;

impl Clone for Snapper {
    fn clone(&self) -> Self {
        Snapper {
            targets: self.targets.clone(),
            guides: self.guides.clone(),
            pair_hits: Default::default(),
        }
    }
}

impl Snapper {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, t: Target) -> usize {
        self.pair_hits
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.targets.push(t);
        self.targets.len() - 1
    }
    /// The construction guides that Near and Int also find.
    pub fn set_guides(&mut self, guides: &[Guide]) {
        if self.guides != guides {
            self.pair_hits
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.guides = guides.to_vec();
        }
    }
    pub fn guides(&self) -> &[Guide] {
        &self.guides
    }
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }
    pub fn clear(&mut self) {
        self.pair_hits
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.targets.clear()
    }

    /// How many target pairs have their Int hits computed and kept.
    pub fn memoized_pairs(&self) -> usize {
        self.pair_hits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Int hits of targets `i` < `j` (both curves), computed once per snapper.
    fn pair_hits(&self, i: usize, j: usize, ca: &Curve, cb: &Curve) -> PairHits {
        let mut memo = self.pair_hits.lock().unwrap_or_else(|e| e.into_inner());
        memo.entry((i, j))
            .or_insert_with(|| ca.intersections(cb).ok().map(std::sync::Arc::new))
            .clone()
    }

    /// Int hits of target `i` (a curve) with guide `g`, computed once per snapper.
    fn guide_hits(&self, i: usize, g: usize, c: &Curve) -> PairHits {
        let mut memo = self.pair_hits.lock().unwrap_or_else(|e| e.into_inner());
        memo.entry((i, self.targets.len() + g))
            .or_insert_with(|| self.guides[g].meets_curve(c).map(std::sync::Arc::new))
            .clone()
    }

    /// The snap for this pointer, or None. Order of work and choice (MEASURED,
    /// `osnap.best_on_screen` / `_choose`): per target Point/Vertex, End, Mid, Cen,
    /// Quad, Knot; then Perp and Tan by target; then Int by target pair. If any of
    /// those is within the radius, Near is not computed (Near is a fallback, an OURS
    /// inference recorded in the app). Winner: smallest pixel distance rounded to
    /// 1e-9, ties by [`Mode::ALL`] order, then generation order.
    pub fn query(&self, q: &Query) -> Result<Option<Snap>, QueryError> {
        let v = q.view;
        if !v.matrix.iter().all(|x| x.is_finite())
            || ![v.x0, v.y0, v.width, v.height]
                .iter()
                .all(|x| x.is_finite())
            || v.width <= 0.0
            || v.height <= 0.0
        {
            return Err(QueryError::InvalidView);
        }
        if !q.mouse.iter().all(|x| x.is_finite()) {
            return Err(QueryError::InvalidMouse);
        }
        if !(q.radius_px >= 0.0 && q.radius_px.is_finite()) {
            return Err(QueryError::InvalidRadius);
        }
        if q.base.is_some_and(|b| !b.iter().all(|x| x.is_finite())) {
            return Err(QueryError::InvalidBase);
        }
        if q.modes.is_empty() {
            return Ok(None);
        }
        let live: Vec<usize> = (0..self.targets.len())
            .filter(|&i| {
                let t = &self.targets[i];
                (!t.locked || q.snap_to_locked) && v.box_reaches(&t.bbox, q.mouse, q.radius_px)
            })
            .collect();
        let found: std::cell::RefCell<Vec<Snap>> = Default::default();
        let offer = |i: usize, mode: Mode, p: P3, t: Option<f64>, other: Option<usize>| {
            if let Some(s) = v.project(p) {
                let d = (s[0] - q.mouse[0]).hypot(s[1] - q.mouse[1]);
                if d <= q.radius_px {
                    // Past the targets: a guide.
                    let tg = self.targets.get(i);
                    found.borrow_mut().push(Snap {
                        mode,
                        point: p,
                        on_object: p,
                        target: i,
                        object: tg.map_or(0, |t| t.object),
                        part: tg.map_or(0, |t| t.part),
                        parameter: t,
                        other,
                        on_guide: tg.is_none(),
                        screen: s,
                        distance_px: d,
                    });
                }
            }
        };
        let m = q.modes;
        for &i in &live {
            let t = &self.targets[i];
            if m.contains(Mode::Point) {
                for p in &t.control_points {
                    offer(i, Mode::Point, *p, None, None)
                }
            }
            match &t.geometry {
                Geometry::Point(p) if m.contains(Mode::Point) => {
                    offer(i, Mode::Point, *p, None, None)
                }
                Geometry::Points(ps) if m.contains(Mode::Point) => {
                    for p in ps {
                        offer(i, Mode::Point, *p, None, None)
                    }
                }
                Geometry::MeshVertices(ps) if m.contains(Mode::Vertex) => {
                    for p in ps {
                        offer(i, Mode::Vertex, *p, None, None)
                    }
                }
                Geometry::Curve(c) => {
                    if m.contains(Mode::End) {
                        for (p, u) in &t.ends {
                            offer(i, Mode::End, *p, Some(*u), None)
                        }
                    }
                    if m.contains(Mode::Mid) {
                        for (p, u) in &t.mids {
                            offer(i, Mode::Mid, *p, *u, None)
                        }
                    }
                    if m.contains(Mode::Cen) {
                        if let Some(p) = t.center {
                            offer(i, Mode::Cen, p, None, None);
                        }
                    }
                    if m.contains(Mode::Quad) {
                        let mut qs = c.quads(q.cplane.x, q.cplane.y);
                        for (p, u) in &t.axis_ends {
                            if !qs.iter().any(|(x, _)| curve::dist(*x, *p) < 1e-9) {
                                qs.push((*p, *u));
                            }
                        }
                        for (p, u) in qs {
                            offer(i, Mode::Quad, p, Some(u), None);
                        }
                    }
                    if m.contains(Mode::Knot) {
                        for (p, u) in &t.knots {
                            offer(i, Mode::Knot, *p, Some(*u), None)
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(base) = q.base {
            for mode in [Mode::Perp, Mode::Tan] {
                if !m.contains(mode) {
                    continue;
                }
                for &i in &live {
                    if let Some(c) = self.targets[i].curve() {
                        let hits = if mode == Mode::Perp {
                            c.perps(base)
                        } else {
                            c.tans(base)
                        };
                        for (p, u) in hits {
                            offer(i, mode, p, Some(u), None);
                        }
                    }
                }
            }
        }
        if m.contains(Mode::Int) {
            for &i in &live {
                for (p, a, _) in &self.targets[i].self_ints {
                    offer(i, Mode::Int, *p, Some(*a), Some(i));
                }
            }
            let curves: Vec<usize> = live
                .iter()
                .copied()
                .filter(|&i| self.targets[i].curve().is_some())
                .collect();
            for (k, &i) in curves.iter().enumerate() {
                for &j in &curves[k + 1..] {
                    let (a, b) = (&self.targets[i], &self.targets[j]);
                    if !boxes_meet(&a.bbox, &b.bbox, 1e-6) {
                        continue;
                    }
                    // a refused pair offers no Int (never a sampled stand-in)
                    if let (Some(ca), Some(cb)) = (a.curve(), b.curve()) {
                        if let Some(hits) = self.pair_hits(i, j, ca, cb) {
                            for &(p, ta, _) in hits.iter() {
                                offer(i, Mode::Int, p, Some(ta), Some(j));
                            }
                        }
                    }
                }
            }
        }
        let guide = |g: usize| self.targets.len() + g;
        if m.contains(Mode::Int) {
            for (g, line) in self.guides.iter().enumerate() {
                for &i in &live {
                    let Some(c) = self.targets[i].curve() else {
                        continue;
                    };
                    for &(p, t, _) in self.guide_hits(i, g, c).iter().flat_map(|h| h.iter()) {
                        offer(i, Mode::Int, p, Some(t), Some(guide(g)));
                    }
                }
                for (h, other) in self.guides.iter().enumerate().skip(g + 1) {
                    if let Some(p) = line.meets(other) {
                        offer(guide(g), Mode::Int, p, None, Some(guide(h)));
                    }
                }
            }
        }
        if found.borrow().is_empty() && m.contains(Mode::Near) {
            for (g, line) in self.guides.iter().enumerate() {
                if let Some(p) = line.near_screen(v, q.mouse, &q.cplane) {
                    offer(guide(g), Mode::Near, p, None, None);
                }
            }
            for &i in &live {
                if let Some(c) = self.targets[i].curve() {
                    if let Some((p, u)) = c.near(&|p| v.project(p), q.mouse) {
                        offer(i, Mode::Near, p, Some(u), None);
                    }
                }
            }
        }
        let key = |s: &Snap| ((s.distance_px * 1e9).round(), s.mode as u8);
        let mut best: Option<Snap> = None;
        for s in found.into_inner() {
            if best.as_ref().is_none_or(|b| key(&s) < key(b)) {
                best = Some(s);
            }
        }
        if q.project {
            if let Some(s) = best.as_mut() {
                s.point = q.cplane.project(s.on_object);
            }
        }
        Ok(best)
    }
}

fn boxes_meet(a: &[P3; 2], b: &[P3; 2], tol: f64) -> bool {
    (0..3).all(|k| a[0][k] <= b[1][k] + tol && b[0][k] <= a[1][k] + tol)
}
