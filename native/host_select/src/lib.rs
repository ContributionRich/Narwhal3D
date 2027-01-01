// SPDX-License-Identifier: GPL-3.0-or-later
//! Mouse selection for the native host: click picks with the app's aperture,
//! visibility and priority rules, the deferred "Choose object" menu for genuine
//! ambiguity, window / crossing rectangles, Shift add / Ctrl remove, groups,
//! sub-object (Ctrl+Shift) picks of brep faces, edges and vertices, and locked /
//! hidden exclusion.
//!
//! Gesture rules come from `ui_core::selection_gesture` (drag direction, modifiers,
//! choices route). Pick rules are ported from `narwhal3d/pick_candidates.py` (`at`),
//! `narwhal3d/select.py` (`apply`) and `ui._sel_drag_end` / `_object_rectangle_hits`.
//! Everything works on DISPLAY data the host already draws (polylines, triangles,
//! points); it reads nothing back into the document.
// `!(x > 0.)` is deliberate: it also rejects NaN.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use narwhal_ui_core::selection_gesture as g;
pub use narwhal_ui_core::selection_gesture::{ChoicesRoute, DragMode, SelectionAction};

use std::collections::{HashMap, HashSet};

pub type P3 = [f64; 3];

mod region;
pub use region::{Region, FENCE_POINT_PX};

/// MEASURED from the app: object click aperture (`ui.CURVE_PICK_PX`).
pub const OBJECT_PICK_PX: f64 = 6.0;
/// The app's sub-object aperture (`ui.SUBOBJECT_PICK_PX`).
pub const SUBOBJECT_PICK_PX: f64 = 10.0;

/// A pane: row-major world -> clip matrix and pixel rectangle; y DOWN from `y0`
/// (the native host's `snap::project`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub matrix: [f64; 16],
    pub x0: f64,
    pub y0: f64,
    pub width: f64,
    pub height: f64,
}

impl View {
    /// Pixel position and depth (clip z / w, smaller is nearer); None behind the eye.
    /// Homogeneous clip coordinates `(x, y, z, w)` of a world point.
    fn clip(&self, p: P3) -> [f64; 4] {
        let m = &self.matrix;
        let row =
            |r: usize| m[r * 4] * p[0] + m[r * 4 + 1] * p[1] + m[r * 4 + 2] * p[2] + m[r * 4 + 3];
        [row(0), row(1), row(2), row(3)]
    }

    /// Window pixel + depth of a clip-space point in front of the eye.
    fn to_screen(&self, c: [f64; 4]) -> Option<[f64; 3]> {
        if !(c[3] > 1e-12) {
            return None;
        }
        let s = [
            self.x0 + (c[0] / c[3] + 1.0) * self.width / 2.0,
            self.y0 + (1.0 - c[1] / c[3]) * self.height / 2.0,
            c[2] / c[3],
        ];
        s.iter().all(|v| v.is_finite()).then_some(s)
    }

    /// A world polygon clipped to the near plane (clip `z >= 0`, the GPU's depth 0..1
    /// convention the host's matrices use), in window pixels + depth. A face reaching
    /// behind the camera (a close zoom on a large face) keeps the part the view draws
    /// instead of being dropped whole.
    fn project_clipped(&self, poly: &[P3]) -> Vec<[f64; 3]> {
        let c: Vec<[f64; 4]> = poly.iter().map(|&p| self.clip(p)).collect();
        let mut out = Vec::with_capacity(c.len() + 1);
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            let (ia, ib) = (a[2] >= 0.0, b[2] >= 0.0);
            if ia {
                out.push(a);
            }
            if ia != ib {
                let t = a[2] / (a[2] - b[2]);
                out.push([0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * t));
            }
        }
        out.into_iter().filter_map(|q| self.to_screen(q)).collect()
    }

    pub fn project(&self, p: P3) -> Option<[f64; 3]> {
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
            row(2) / w,
        ];
        s.iter().all(|v| v.is_finite()).then_some(s)
    }
}

/// What the host draws for one object or one sub-object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub polylines: Vec<Vec<P3>>,
    pub triangles: Vec<[P3; 3]>,
    pub points: Vec<P3>,
    /// Its faces are not drawn filled (an object in Wireframe of its own): they hide
    /// nothing, as every face in a [`Scene::wireframe`] scene.
    pub see_through: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartKind {
    Vertex,
    Edge,
    Face,
}

/// A brep sub-object: its kind and index in the decoded brep (`host_document`
/// `DisplayGeometry::Brep`: `faces[i]`, `edges[i]`, vertex i).
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: PartKind,
    pub index: u32,
    pub display: Display,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: u128,
    pub label: String,
    /// Document group: selecting one member selects the group (commands/group.htm).
    pub group: Option<u64>,
    pub locked: bool,
    pub hidden: bool,
    pub display: Display,
    pub parts: Vec<Part>,
}

/// One pickable thing: an object, or a part of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    Object(u128),
    Part(u128, PartKind, u32),
}

/// A click candidate, in the app's order.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub key: Key,
    pub label: String,
    pub distance_px: f64,
    pub depth: f64,
}

/// Selection state: objects and sub-objects, in selection order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub objects: Vec<u128>,
    pub parts: Vec<(u128, PartKind, u32)>,
}

/// `select.apply`: Add appends new hits, Remove drops them, Replace becomes the hits
/// (so a plain click on nothing clears; Shift/Ctrl on nothing changes nothing).
pub fn apply<T: Eq + std::hash::Hash + Copy>(
    current: &[T],
    hits: &[T],
    action: SelectionAction,
) -> Vec<T> {
    // By hash: a rectangle can catch every vertex of a mesh.
    let once = |v: &mut dyn Iterator<Item = &T>| -> Vec<T> {
        let mut seen = std::collections::HashSet::new();
        v.copied().filter(|x| seen.insert(*x)).collect()
    };
    match action {
        SelectionAction::Add => once(&mut current.iter().chain(hits)),
        SelectionAction::Remove => {
            let gone: std::collections::HashSet<T> = hits.iter().copied().collect();
            once(&mut current.iter().filter(|x| !gone.contains(x)))
        }
        SelectionAction::Replace => once(&mut hits.iter()),
    }
}

/// A press resolves as a single pick when it lands on an object (unless Alt forces a
/// rectangle), or when the hand stays within the click tolerance (#1031).
/// Mirrors `ui_core::selection_gesture::press_is_pick` on branch g37-pick-1031; switch to
/// it once that branch is merged.
pub fn press_is_pick(start: [f64; 2], end: [f64; 2], press_on_object: bool, alt: bool) -> bool {
    (press_on_object && !alt) || g::is_click(start[0], start[1], end[0], end[1])
}

fn seg_dist(p: [f64; 2], a: [f64; 3], b: [f64; 3]) -> (f64, f64) {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l2 = d[0] * d[0] + d[1] * d[1];
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (
        (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1]),
        a[2] + t * (b[2] - a[2]),
    )
}

/// Barycentric depth of the projected triangle at `p`, if `p` is inside it.
fn tri_depth(p: [f64; 2], t: [[f64; 3]; 3]) -> Option<f64> {
    let [a, b, c] = t;
    let den = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if den == 0.0 {
        return None;
    }
    let l1 = ((b[1] - c[1]) * (p[0] - c[0]) + (c[0] - b[0]) * (p[1] - c[1])) / den;
    let l2 = ((c[1] - a[1]) * (p[0] - c[0]) + (a[0] - c[0]) * (p[1] - c[1])) / den;
    let l3 = 1.0 - l1 - l2;
    let e = -1e-12;
    (l1 >= e && l2 >= e && l3 >= e).then(|| l1 * a[2] + l2 * b[2] + l3 * c[2])
}

/// Nearest screen distance and its depth from `mouse` to a display, and a face-interior
/// hit (distance 0) when the cursor lies on a projected triangle.
/// Depth of a world triangle under the pixel `p`, nearest of its visible parts. A
/// triangle partly behind the eye is clipped to the part in front of it (a fan over the
/// clipped polygon) rather than skipped: skipping made a large face unpickable -- and
/// stopped it hiding what lies behind it -- once a close zoom put a corner behind the
/// camera.
fn tri_hit(v: &View, t: &[P3; 3], p: [f64; 2]) -> Option<f64> {
    if let (Some(a), Some(b), Some(c)) = (v.project(t[0]), v.project(t[1]), v.project(t[2])) {
        return tri_depth(p, [a, b, c]);
    }
    let q = v.project_clipped(t);
    (1..q.len().saturating_sub(1))
        .filter_map(|k| tri_depth(p, [q[0], q[k], q[k + 1]]))
        .min_by(f64::total_cmp)
}

fn measure(d: &Display, v: &View, mouse: [f64; 2]) -> Option<(f64, f64, [f64; 2])> {
    let mut best: Option<(f64, f64, [f64; 2])> = None;
    let mut take = |dist: f64, depth: f64, at: [f64; 2]| {
        if best.is_none_or(|b| (dist, depth) < (b.0, b.1)) {
            best = Some((dist, depth, at));
        }
    };
    for line in &d.polylines {
        let pts: Vec<Option<[f64; 3]>> = line.iter().map(|p| v.project(*p)).collect();
        for w in pts.windows(2) {
            if let (Some(a), Some(b)) = (w[0], w[1]) {
                let (dist, depth) = seg_dist(mouse, a, b);
                let dd = [b[0] - a[0], b[1] - a[1]];
                let l2 = dd[0] * dd[0] + dd[1] * dd[1];
                let t = if l2 > 0.0 {
                    (((mouse[0] - a[0]) * dd[0] + (mouse[1] - a[1]) * dd[1]) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                take(dist, depth, [a[0] + t * dd[0], a[1] + t * dd[1]]);
            }
        }
        if pts.len() == 1 {
            if let Some(a) = pts[0] {
                take((mouse[0] - a[0]).hypot(mouse[1] - a[1]), a[2], [a[0], a[1]]);
            }
        }
    }
    for p in &d.points {
        if let Some(a) = v.project(*p) {
            take((mouse[0] - a[0]).hypot(mouse[1] - a[1]), a[2], [a[0], a[1]]);
        }
    }
    for t in &d.triangles {
        if let Some(z) = tri_hit(v, t, mouse) {
            take(0.0, z, mouse);
        }
    }
    best
}

/// The selectable document: objects the host can display.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub objects: Vec<Object>,
    /// Wireframe display: no opaque faces, so nothing is hidden behind a face.
    pub wireframe: bool,
}

impl Scene {
    fn object(&self, id: u128) -> Option<&Object> {
        self.objects.iter().find(|o| o.id == id)
    }

    /// The projected opaque triangles that may cover a pixel within `reach` of `mouse`
    /// (visible objects only, locked included: a locked object is still drawn and still
    /// hides what is behind it).
    fn covers(&self, v: &View, mouse: [f64; 2], reach: f64) -> Vec<[[f64; 3]; 3]> {
        if self.wireframe {
            return Vec::new();
        }
        // One pixel over, far more than any rounding of the points tested against them.
        let reach = reach + 1.0;
        self.objects
            .iter()
            .filter(|o| !o.hidden && !o.display.see_through)
            .flat_map(|o| &o.display.triangles)
            .flat_map(|t| {
                // A triangle partly behind the eye is clipped to its visible part (a fan),
                // so a close-zoomed face still hides what is behind it.
                if let (Some(a), Some(b), Some(c)) =
                    (v.project(t[0]), v.project(t[1]), v.project(t[2]))
                {
                    return vec![[a, b, c]];
                }
                let q = v.project_clipped(t);
                (1..q.len().saturating_sub(1))
                    .map(|k| [q[0], q[k], q[k + 1]])
                    .collect()
            })
            .filter(|t| {
                (0..2).all(|k| {
                    t.iter().any(|p| p[k] >= mouse[k] - reach)
                        && t.iter().any(|p| p[k] <= mouse[k] + reach)
                })
            })
            .collect()
    }

    /// Click candidates at `mouse` (`pick_candidates.at`): within the aperture (6 px
    /// objects, 10 px parts), not hidden, not locked, and VISIBLE at the hit point (not
    /// behind a nearer opaque face; equal depth counts as visible). Order: Vertex, Edge,
    /// Face, Object; then distance, depth, document order.
    pub fn candidates(&self, v: &View, mouse: [f64; 2], parts: bool) -> Vec<Candidate> {
        let tol = if parts {
            SUBOBJECT_PICK_PX
        } else {
            OBJECT_PICK_PX
        };
        let mut rows: Vec<(u8, f64, f64, usize, Candidate)> = Vec::new();
        let mut n = 0usize;
        let mut covers = None;
        for o in self.objects.iter().filter(|o| !o.hidden && !o.locked) {
            let items: Vec<(Key, &Display, String, u8)> = if parts {
                o.parts
                    .iter()
                    .map(|p| {
                        let name = match p.kind {
                            PartKind::Vertex => "vertex",
                            PartKind::Edge => "edge",
                            PartKind::Face => "face",
                        };
                        (
                            Key::Part(o.id, p.kind, p.index),
                            &p.display,
                            format!("{} {} {}", o.label, name, p.index),
                            p.kind as u8,
                        )
                    })
                    .collect()
            } else {
                vec![(Key::Object(o.id), &o.display, o.label.clone(), 3)]
            };
            for (key, d, label, prio) in items {
                n += 1;
                let Some((dist, depth, at)) = measure(d, v, mouse) else {
                    continue;
                };
                if dist > tol {
                    continue;
                }
                // The nearest opaque face at the hit point.
                let front = covers
                    .get_or_insert_with(|| self.covers(v, mouse, tol))
                    .iter()
                    .filter_map(|t| tri_depth(at, *t))
                    .reduce(f64::min);
                if let Some(front) = front {
                    if depth > front + 1e-5 * front.abs().max(1.0) {
                        continue;
                    }
                }
                rows.push((
                    prio,
                    dist,
                    depth,
                    n,
                    Candidate {
                        key,
                        label,
                        distance_px: dist,
                        depth,
                    },
                ));
            }
        }
        rows.sort_by(|a, b| {
            (a.0, a.1, a.2, a.3)
                .partial_cmp(&(b.0, b.1, b.2, b.3))
                .unwrap()
        });
        let mut out: Vec<Candidate> = rows.into_iter().map(|r| r.4).collect();
        if !parts {
            // a group is ONE candidate (`grouped_pick_candidates`), first-seen order
            let mut seen: Vec<u64> = Vec::new();
            out.retain(|c| match c.key {
                Key::Object(id) => match self.object(id).and_then(|o| o.group) {
                    Some(gid) if seen.contains(&gid) => false,
                    Some(gid) => {
                        seen.push(gid);
                        true
                    }
                    None => true,
                },
                _ => true,
            });
        }
        out
    }

    /// `ids` with every group they belong to, without hidden and locked members.
    pub fn expand_groups(&self, ids: &[u128]) -> Vec<u128> {
        // One pass over the objects, however many ids there are.
        let mut group_of: HashMap<u128, Option<u64>> = HashMap::with_capacity(self.objects.len());
        let mut members: HashMap<u64, Vec<u128>> = HashMap::new();
        for o in &self.objects {
            group_of.entry(o.id).or_insert(o.group);
            if let (Some(gid), false, false) = (o.group, o.hidden, o.locked) {
                members.entry(gid).or_default().push(o.id);
            }
        }
        let mut seen: HashSet<u128> = HashSet::with_capacity(ids.len());
        let mut out = Vec::new();
        for id in ids {
            // A group's members enter together, so a second member adds nothing new.
            let add = match group_of.get(id).copied().flatten() {
                Some(gid) => members.remove(&gid).unwrap_or_default(),
                None => vec![*id],
            };
            out.extend(add.into_iter().filter(|m| seen.insert(*m)));
        }
        out
    }

    /// Window / crossing hits (`_object_rectangle_hits`): Window keeps objects whose
    /// projected world box lies inside the rectangle; Crossing keeps objects whose drawn
    /// polylines, points or faces touch it. Hidden and locked objects never; groups expand.
    pub fn rectangle(&self, v: &View, a: [f64; 2], b: [f64; 2], mode: DragMode) -> Vec<u128> {
        let r = g::normalise_rect(a[0], a[1], b[0], b[1]);
        let inside =
            |p: [f64; 3]| p[0] >= r.min_x && p[0] <= r.max_x && p[1] >= r.min_y && p[1] <= r.max_y;
        let mut hits = Vec::new();
        for o in self.objects.iter().filter(|o| !o.hidden && !o.locked) {
            let d = &o.display;
            let mut all = d
                .polylines
                .iter()
                .flatten()
                .chain(d.points.iter())
                .chain(d.triangles.iter().flatten())
                .peekable();
            if all.peek().is_none() {
                continue;
            }
            let hit = match mode {
                DragMode::Window => {
                    let mut lo = [f64::INFINITY; 3];
                    let mut hi = [f64::NEG_INFINITY; 3];
                    for p in all {
                        for k in 0..3 {
                            lo[k] = lo[k].min(p[k]);
                            hi[k] = hi[k].max(p[k]);
                        }
                    }
                    (0..8).all(|i| {
                        let c = [
                            if i & 1 != 0 { hi[0] } else { lo[0] },
                            if i & 2 != 0 { hi[1] } else { lo[1] },
                            if i & 4 != 0 { hi[2] } else { lo[2] },
                        ];
                        v.project(c).is_some_and(inside)
                    })
                }
                DragMode::Crossing => crosses(d, v, &r),
            };
            if hit {
                hits.push(o.id);
            }
        }
        self.expand_groups(&hits)
    }
}

impl Scene {
    /// Sub-objects a rectangle picks (Ctrl+Shift drag): Window keeps parts whose every
    /// drawn point lies inside, Crossing those touching it. Hidden and locked never.
    pub fn rectangle_parts(
        &self,
        v: &View,
        a: [f64; 2],
        b: [f64; 2],
        mode: DragMode,
    ) -> Vec<(u128, PartKind, u32)> {
        let r = g::normalise_rect(a[0], a[1], b[0], b[1]);
        let inside =
            |p: [f64; 3]| p[0] >= r.min_x && p[0] <= r.max_x && p[1] >= r.min_y && p[1] <= r.max_y;
        let mut hits = Vec::new();
        for o in self.objects.iter().filter(|o| !o.hidden && !o.locked) {
            for p in &o.parts {
                let d = &p.display;
                let mut all = d
                    .polylines
                    .iter()
                    .flatten()
                    .chain(d.points.iter())
                    .chain(d.triangles.iter().flatten())
                    .peekable();
                if all.peek().is_none() {
                    continue;
                }
                let hit = match mode {
                    DragMode::Window => all.all(|q| v.project(*q).is_some_and(inside)),
                    DragMode::Crossing => crosses(d, v, &r),
                };
                if hit {
                    hits.push((o.id, p.kind, p.index));
                }
            }
        }
        hits
    }
}

fn crosses(d: &Display, v: &View, r: &g::NormRect) -> bool {
    let inside =
        |p: [f64; 3]| p[0] >= r.min_x && p[0] <= r.max_x && p[1] >= r.min_y && p[1] <= r.max_y;
    let corners = [
        [r.min_x, r.min_y],
        [r.max_x, r.min_y],
        [r.max_x, r.max_y],
        [r.min_x, r.max_y],
    ];
    let seg_hits = |a: [f64; 3], b: [f64; 3]| {
        if inside(a) || inside(b) {
            return true;
        }
        (0..4).any(|i| segs_cross([a[0], a[1]], [b[0], b[1]], corners[i], corners[(i + 1) % 4]))
    };
    for line in &d.polylines {
        if line.iter().filter_map(|p| v.project(*p)).any(inside) {
            return true;
        }
        let pts: Vec<Option<[f64; 3]>> = line.iter().map(|p| v.project(*p)).collect();
        for w in pts.windows(2) {
            if let (Some(a), Some(b)) = (w[0], w[1]) {
                if seg_hits(a, b) {
                    return true;
                }
            }
        }
    }
    if d.points.iter().filter_map(|p| v.project(*p)).any(inside) {
        return true;
    }
    for t in &d.triangles {
        if let (Some(a), Some(b), Some(c)) = (v.project(t[0]), v.project(t[1]), v.project(t[2])) {
            if seg_hits(a, b) || seg_hits(b, c) || seg_hits(c, a) {
                return true;
            }
            // the rectangle wholly inside a face
            if tri_depth(corners[0], [a, b, c]).is_some() {
                return true;
            }
        }
    }
    false
}

fn segs_cross(p: [f64; 2], q: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let o = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let (d1, d2, d3, d4) = (o(a, b, p), o(a, b, q), o(p, q, a), o(p, q, b));
    d1 * d2 <= 0.0 && d3 * d4 <= 0.0 && !(d1 == 0.0 && d2 == 0.0 && d3 == 0.0 && d4 == 0.0)
}

/// What the host must do after a click.
#[derive(Clone, Debug, PartialEq)]
pub enum ClickResult {
    /// The selection changed (or a plain click on nothing cleared it).
    Selected(Selection),
    /// Genuine ambiguity: show the "Choose object" menu with these rows at `anchor`;
    /// nothing changes until a row is confirmed ([`Selector::choose`]); cancel is a no-op.
    Menu {
        candidates: Vec<Candidate>,
        anchor: [f64; 2],
    },
    Unchanged,
}

/// Modifier state for a gesture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Applies gestures to a [`Selection`].
#[derive(Clone, Debug, Default)]
pub struct Selector {
    pub selection: Selection,
}

impl Selector {
    /// A click at `mouse`. Ctrl+Shift picks sub-objects (faces, edges, vertices) and a
    /// single member of a group; otherwise objects (groups whole).
    pub fn click(&mut self, scene: &Scene, v: &View, mouse: [f64; 2], m: Mods) -> ClickResult {
        let parts = m.shift && m.ctrl;
        let cands = scene.candidates(v, mouse, parts);
        let (_, route, ax, ay) = g::resolve_choices_route(
            if parts {
                g::PickMode::Part
            } else {
                g::PickMode::Object
            },
            cands.len(),
            m.shift,
            m.ctrl,
            false,
            false,
            v.x0,
            v.y0,
            mouse[0] - v.x0,
            mouse[1] - v.y0,
        );
        match route {
            ChoicesRoute::OpenMenu => ClickResult::Menu {
                candidates: cands,
                anchor: [ax, ay],
            },
            ChoicesRoute::DirectChooseFirst => self.choose(scene, &cands[0], m),
            ChoicesRoute::DirectClearOrModifier => {
                let action = g::modifier_action(m.shift, m.ctrl);
                let next = apply(&self.selection.objects, &[], action);
                if next == self.selection.objects && action != SelectionAction::Replace {
                    return ClickResult::Unchanged;
                }
                self.selection.objects = next;
                if action == SelectionAction::Replace {
                    self.selection.parts.clear();
                }
                ClickResult::Selected(self.selection.clone())
            }
            ChoicesRoute::NoOp => ClickResult::Unchanged,
        }
    }

    /// Commit one candidate (direct, or the row confirmed in the menu).
    pub fn choose(&mut self, scene: &Scene, c: &Candidate, m: Mods) -> ClickResult {
        match c.key {
            Key::Part(id, kind, index) => {
                // sub-object picks toggle into the part selection; Ctrl+Shift is the gesture
                let k = (id, kind, index);
                if let Some(i) = self.selection.parts.iter().position(|p| *p == k) {
                    self.selection.parts.remove(i);
                } else {
                    self.selection.parts.push(k);
                }
            }
            Key::Object(id) => {
                let action = g::modifier_action(m.shift, m.ctrl);
                let hits = if m.shift && m.ctrl {
                    vec![id]
                } else {
                    scene.expand_groups(&[id])
                };
                if action == SelectionAction::Replace {
                    self.selection.parts.clear();
                }
                self.selection.objects = apply(&self.selection.objects, &hits, action);
            }
        }
        ClickResult::Selected(self.selection.clone())
    }

    /// A finished rectangle drag (press not on an object, or Alt held).
    pub fn rectangle(
        &mut self,
        scene: &Scene,
        v: &View,
        start: [f64; 2],
        end: [f64; 2],
        m: Mods,
    ) -> Selection {
        let mode = g::drag_mode(start[0], end[0]);
        if m.shift && m.ctrl {
            // Ctrl+Shift: the sub-objects the rectangle holds (Window: all of a part
            // inside; Crossing: touching) are added to the part selection; objects stay.
            for k in scene.rectangle_parts(v, start, end, mode) {
                if !self.selection.parts.contains(&k) {
                    self.selection.parts.push(k);
                }
            }
            return self.selection.clone();
        }
        let hits = scene.rectangle(v, start, end, mode);
        let action = g::modifier_action(m.shift, m.ctrl);
        if action == SelectionAction::Replace {
            self.selection.parts.clear();
        }
        self.selection.objects = apply(&self.selection.objects, &hits, action);
        self.selection.clone()
    }

    /// Press -> release dispatch: a pick (click rules) or a rectangle.
    pub fn release(
        &mut self,
        scene: &Scene,
        v: &View,
        start: [f64; 2],
        end: [f64; 2],
        m: Mods,
    ) -> ClickResult {
        let on_object = !scene.candidates(v, start, false).is_empty();
        if press_is_pick(start, end, on_object, m.alt) {
            self.click(scene, v, start, m)
        } else {
            ClickResult::Selected(self.rectangle(scene, v, start, end, m))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 90 small triangles, each with its own point, and 30 bare points, scattered over a
    /// 200 x 200 pixel view at mixed depths; every fourth is in one of 9 groups, some are
    /// locked or hidden.
    fn scattered() -> (Scene, View) {
        let mut seed = 7u64;
        let mut next = |span: f64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 * span
        };
        let mut objects = Vec::new();
        for k in 0..120u64 {
            let c = [next(200.0), next(200.0), next(1.0)];
            let mut display = Display {
                points: vec![c],
                ..Default::default()
            };
            if k % 4 != 1 {
                display.triangles = vec![[(); 3].map(|_| {
                    let d = [next(60.0) - 30.0, next(60.0) - 30.0, next(0.2) - 0.1];
                    [0, 1, 2].map(|i| c[i] + d[i])
                })];
            }
            objects.push(Object {
                id: k as u128,
                label: String::new(),
                group: (k % 4 == 0).then_some(k * 7 % 9),
                locked: k % 11 == 3,
                hidden: k % 13 == 5,
                display,
                parts: vec![],
            });
        }
        // Pixel = (x, 200 - y), depth = z.
        let mut matrix = [0.0; 16];
        (matrix[0], matrix[3]) = (0.01, -1.0);
        (matrix[5], matrix[7]) = (0.01, -1.0);
        (matrix[10], matrix[15]) = (1.0, 1.0);
        let view = View {
            matrix,
            x0: 0.0,
            y0: 0.0,
            width: 200.0,
            height: 200.0,
        };
        let wireframe = false;
        (Scene { objects, wireframe }, view)
    }

    /// The old way: the nearest of ALL the scene's faces at a pixel.
    fn front_of_all(s: &Scene, v: &View, at: [f64; 2]) -> Option<f64> {
        s.objects
            .iter()
            .filter(|o| !o.hidden)
            .flat_map(|o| &o.display.triangles)
            .filter_map(|t| tri_depth(at, t.map(|p| v.project(p).unwrap())))
            .reduce(f64::min)
    }

    #[test]
    fn hidden_candidates_are_those_behind_any_face_of_the_scene() {
        let (mut s, v) = scattered();
        for o in &mut s.objects {
            o.group = None;
        }
        let (mut seen, mut behind) = (0, 0);
        for k in 0..1600 {
            let mouse = [(k % 40) as f64 * 5.0 + 0.5, (k / 40) as f64 * 5.0 + 0.5];
            let mut want: Vec<Key> = Vec::new();
            for o in s.objects.iter().filter(|o| !o.hidden && !o.locked) {
                let Some((dist, depth, at)) = measure(&o.display, &v, mouse) else {
                    continue;
                };
                if dist > OBJECT_PICK_PX {
                    continue;
                }
                match front_of_all(&s, &v, at) {
                    Some(f) if depth > f + 1e-5 * f.abs().max(1.0) => behind += 1,
                    _ => want.push(Key::Object(o.id)),
                }
            }
            seen += want.len();
            let mut got: Vec<Key> = s
                .candidates(&v, mouse, false)
                .iter()
                .map(|c| c.key)
                .collect();
            got.sort_by_key(|k| want.iter().position(|w| w == k));
            assert_eq!(got, want, "at {mouse:?}");
        }
        assert!(seen > 300 && behind > 100, "{seen} {behind}");
    }

    /// The old way: a scan of the scene and of the result for every id.
    #[test]
    fn groups_expand_in_the_order_of_a_plain_scan() {
        let (s, _) = scattered();
        let reversed: Vec<u128> = (0..120).rev().collect();
        for ids in [
            &reversed[..],
            &reversed[40..50],
            &[8, 8, 1, 44, 1, 999],
            &[],
        ] {
            let mut want: Vec<u128> = Vec::new();
            for id in ids {
                let group = s.object(*id).and_then(|o| o.group);
                let members: Vec<u128> = match group {
                    Some(_) => s
                        .objects
                        .iter()
                        .filter(|o| o.group == group && !o.hidden && !o.locked)
                        .map(|o| o.id)
                        .collect(),
                    None => vec![*id],
                };
                for m in members {
                    if !want.contains(&m) {
                        want.push(m);
                    }
                }
            }
            assert_eq!(s.expand_groups(ids), want, "{ids:?}");
        }
    }
}
