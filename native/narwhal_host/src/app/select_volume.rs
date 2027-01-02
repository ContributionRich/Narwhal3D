//! SPDX-License-Identifier: GPL-3.0-or-later
//! SelBox and SelVolumeSphere (#95): select what lies in a box or a sphere
//! (`narwhal_pure_core::select_volume`).
//!
//! The box has a rectangle on the construction plane and a height, the sphere a centre
//! and a radius. `SelectionMode` takes what is wholly in (`Window`), in or partly in
//! (`Crossing`), wholly outside (`InvertWindow`) or not wholly in (`InvertCrossing`).
//!
//! Points, curves and untrimmed surfaces are decided from their exact geometry, within
//! the document tolerance; trimmed faces by their exact edges and a mesh made within that
//! tolerance. Exact solids are decided by the display they have.
//!
//! OURS: what is found is added to the selection, as SelWindow does, and a group comes
//! whole; a volume wholly inside a solid does not touch it; the wording.
use super::*;
use narwhal_host_select as hs;
use narwhal_pure_core::select_volume::{Look, Mode, Volume};

/// The segments of a circle as shown.
const DRAWN: u32 = 64;
const MODES: [(&str, Mode); 4] = [
    ("Window", Mode::Window),
    ("Crossing", Mode::Crossing),
    ("InvertWindow", Mode::InvertWindow),
    ("InvertCrossing", Mode::InvertCrossing),
];

#[derive(Clone, Debug, Default)]
pub(super) struct Session {
    sphere: bool,
    /// The corners of the rectangle, or the centre.
    points: Vec<P3>,
    diameter: bool,
    mode: Mode,
}

/// The construction plane's axes.
type Axes = [P3; 3];

/// `p` moved by `d` along `axis`.
fn along(p: P3, axis: P3, d: f64) -> P3 {
    [0, 1, 2].map(|i| p[i] + axis[i] * d)
}

fn over(p: P3, a: P3, axis: P3) -> f64 {
    let d = sub(p, a);
    d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2]
}

impl Session {
    pub(super) fn new(kind: Kind) -> Self {
        Self {
            sphere: kind == Kind::SelVolumeSphere,
            ..Self::default()
        }
    }

    /// Is a number an answer?
    fn asks_size(&self) -> bool {
        self.points.len() == if self.sphere { 1 } else { 2 }
    }

    pub(super) fn options(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.sphere && self.asks_size() {
            out.push(if self.diameter { "Radius" } else { "Diameter" }.to_string());
        }
        let mode = MODES.iter().find(|(_, m)| *m == self.mode);
        out.push(format!("SelectionMode={}", mode.expect("listed").0));
        out
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (self.sphere, self.points.len()) {
            (true, 0) => "Center of selection sphere:",
            (true, _) if self.diameter => "Diameter:",
            (true, _) => "Radius:",
            (false, 0) => "First corner of selection box:",
            (false, 1) => "Opposite corner of the base:",
            (false, _) => "Height:",
        }
    }

    /// The volume with `size` as its height or radius.
    fn volume(&self, size: f64, axes: Axes) -> Option<Volume> {
        match self.points[..] {
            [c] if self.sphere => Volume::sphere(c, size),
            [a, b] => Volume::on_rectangle(a, b, size, axes),
            _ => None,
        }
    }

    /// The height or the radius that a point gives.
    fn size_to(&self, q: P3, axes: Axes) -> f64 {
        if self.sphere {
            dist(self.points[0], q)
        } else {
            over(q, self.points[0], axes[2])
        }
    }

    /// What is known so far, with the cursor as the next answer.
    pub(super) fn wires(&self, cursor: Option<P3>, axes: Axes) -> Vec<Vec<P3>> {
        let Some(q) = cursor else {
            return Vec::new();
        };
        let [x, y, z] = axes;
        match self.points[..] {
            [c] if self.sphere => {
                let r = dist(c, q);
                let circle = |x: P3, y: P3| {
                    let turn = |k| std::f64::consts::TAU * f64::from(k) / f64::from(DRAWN);
                    let at = |k| along(along(c, x, r * turn(k).cos()), y, r * turn(k).sin());
                    (0..=DRAWN).map(at).collect()
                };
                vec![circle(x, y), circle(y, z), circle(z, x)]
            }
            [a, ..] => {
                let b = self.points.get(1).copied().unwrap_or(q);
                let (u, v) = (over(b, a, x), over(b, a, y));
                let base = [
                    a,
                    along(a, x, u),
                    along(along(a, x, u), y, v),
                    along(a, y, v),
                    a,
                ];
                let mut out = vec![base.to_vec()];
                if self.points.len() == 2 {
                    let top = base.map(|p| along(p, z, over(q, a, z)));
                    out.push(top.to_vec());
                    out.extend((0..4).map(|k| vec![base[k], top[k]]));
                }
                out
            }
            [] => Vec::new(),
        }
    }
}

fn look_at_curve(look: &mut Look, c: &NurbsCurve) {
    if !look.curve(c.order, &c.knots, &c.cvs) {
        look.polyline(&crate::tess::sample_curve(c, 0.0));
    }
}

fn look_at_mesh<T: Copy>(look: &mut Look, vertices: &[P3], triangles: &[[T; 3]])
where
    usize: TryFrom<T>,
{
    let at = |i: T| usize::try_from(i).ok().and_then(|i| vertices.get(i));
    let corners = |t: &[T; 3]| Some([*at(t[0])?, *at(t[1])?, *at(t[2])?]);
    // A mesh without faces shows nothing, whatever its vertices.
    if triangles.is_empty() || look.enclosed(vertices.iter().copied()) {
        return;
    }
    for t in triangles.iter().filter_map(corners) {
        if look.settled() {
            return;
        }
        look.triangle(t);
    }
}

/// True when the control points of the whole surface decide where a face of it is.
fn look_at_net(look: &mut Look, cvs: &[f64]) -> bool {
    let good = |c: &[f64]| c[3] > 0.0 && c.iter().all(|v| v.is_finite());
    let net = || cvs.chunks_exact(4);
    net().all(good) && look.enclosed(net().map(|c| [c[0] / c[3], c[1] / c[3], c[2] / c[3]]))
}

/// Shows `look` one geometry. False when it has no display yet.
fn look_at(
    look: &mut Look,
    g: &Geometry,
    exact: impl Fn(&crate::exact::Source) -> Option<std::sync::Arc<crate::exact::Display>>,
    tolerance: f64,
) -> bool {
    match g {
        Geometry::Point(p) => look.point(*p),
        Geometry::Points(ps) => {
            for p in ps {
                if look.settled() {
                    break;
                }
                look.point(*p);
            }
        }
        Geometry::Curve(c) => look_at_curve(look, c),
        Geometry::Brep { faces, edges } => {
            for e in edges {
                look_at_curve(look, e);
            }
            for f in faces {
                if look.settled() {
                    break;
                }
                let s = &f.surface;
                let exact = if f.uv_loops.is_empty() && f.outer_loop.is_empty() {
                    look.surface(s.order, s.count, [&s.knots[0], &s.knots[1]], &s.cvs)
                } else {
                    look_at_net(look, &s.cvs)
                };
                if !exact {
                    let mut mesh = crate::tess::Shaded::default();
                    crate::tess::shade_face(f, tolerance, 0, &mut mesh);
                    look_at_mesh(look, &mesh.positions, &mesh.triangles);
                }
            }
        }
        Geometry::Mesh {
            vertices,
            triangles,
        } => look_at_mesh(look, vertices, triangles),
        Geometry::Annotation {
            lines,
            text,
            strokes,
            mask,
        } => {
            for l in lines.iter().chain(strokes) {
                look.polyline(l);
            }
            if let Some(m) = mask {
                let [a, b, c, d] = m.corners;
                look_at_mesh(look, &[a, b, c, d], &[[0, 1, 2], [0, 2, 3]]);
            }
            if let (Some((at, _)), true) = (text, strokes.is_empty()) {
                look.point(*at);
            }
        }
        Geometry::Solid(s) => {
            let Some(d) = exact(s) else {
                return false;
            };
            for e in &d.edges {
                look.polyline(e);
            }
            for f in &d.faces {
                look_at_mesh(look, &f.vertices, &f.triangles);
            }
        }
        // Not decided from its picture; the caller names it as left out.
        Geometry::SubD(_) => return false,
        // `flatten` gives the members of an instance.
        Geometry::Instance(_) => {}
    }
    true
}

impl App {
    pub(super) fn select_volume_axes(&self) -> Axes {
        let [_, x, y, z] = self.scene.camera().cplane;
        [x, y, z]
    }

    /// A typed answer that is no option.
    pub(super) fn select_volume_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let s = &self.crv_tool.as_ref().expect("running").select_volume;
        if let (true, Ok(v)) = (s.asks_size(), text.parse::<f64>()) {
            let size = if s.sphere && s.diameter { v / 2.0 } else { v };
            return self.select_volume_run(size);
        }
        match typed_point(text) {
            Some(q) => self.select_volume_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    pub(super) fn select_volume_point(&mut self, q: P3) -> Changed {
        let axes = self.select_volume_axes();
        let r = self.crv_tool.as_mut().expect("running");
        let s = &mut r.select_volume;
        if s.asks_size() {
            let size = s.size_to(q, axes);
            return self.select_volume_run(size);
        }
        if let Some(&a) = s.points.first() {
            if over(q, a, axes[0]) == 0.0 || over(q, a, axes[1]) == 0.0 {
                let what = format!("{}: the base has no area", r.kind.name());
                return self.curve_tool_say(what, false);
            }
        }
        s.points.push(q);
        self.sync();
        quiet()
    }

    pub(super) fn select_volume_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let s = &mut self.crv_tool.as_mut().expect("running").select_volume;
        match (opt, value) {
            ("Diameter", _) => s.diameter = true,
            ("Radius", _) => s.diameter = false,
            // Without a value, the next one.
            (_, None) => {
                let now = MODES.iter().position(|(_, m)| *m == s.mode);
                s.mode = MODES[(now.expect("listed") + 1) % MODES.len()].1;
            }
            (_, Some(v)) => match MODES.iter().find(|(n, _)| n.eq_ignore_ascii_case(&v)) {
                Some((_, m)) => s.mode = *m,
                None => {
                    let all = MODES.map(|(n, _)| n).join(", ");
                    return self.curve_tool_say(format!("{opt} must be one of {all}"), false);
                }
            },
        }
        self.sync();
        quiet()
    }

    /// The volume is complete: what lies in it, as asked, is added to the selection.
    fn select_volume_run(&mut self, size: f64) -> Changed {
        let axes = self.select_volume_axes();
        let r = self.crv_tool.as_ref().expect("running");
        let (s, name, tolerance) = (&r.select_volume, r.kind.name(), r.document_tolerance);
        let Some(volume) = s.volume(size, axes) else {
            let what = if s.sphere {
                "the radius must be above zero"
            } else {
                "the height must not be zero"
            };
            return self.curve_tool_say(format!("{name}: {what}"), false);
        };
        let mode = s.mode;
        let doc = &self.scene.doc;
        let n = doc.objects.len();
        let locked = |k: usize| doc.locked.contains(&doc.objects[k].id);
        let mut looks = vec![Look::new(volume, tolerance); n];
        let mut waiting = vec![false; n];
        for (owner, id, g, _) in crate::tess::flatten(doc) {
            let k = owner as usize;
            // What is not looked at is never selected.
            if locked(k) || waiting[k] || looks[k].settled() {
                continue;
            }
            let cache = &self.scene.exact;
            let exact = |s: &_| cache.get_shared(id).or_else(|| cache.member_shared(s));
            waiting[k] = !look_at(&mut looks[k], g, exact, tolerance);
        }
        let hits: Vec<u128> = (0..n)
            .filter(|&k| !waiting[k] && looks[k].selected(mode))
            .map(|k| k as u128)
            .collect();
        let skipped = waiting.iter().filter(|w| **w).count();
        let before = self.scene.selected.len();
        for h in self.whole_groups(&hits) {
            let k = h as u32;
            if !self.scene.selected.contains(&k) {
                self.scene.selected.push(k);
            }
        }
        self.scene.selected.sort_unstable();
        let added = self.scene.selected.len() - before;
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let mut told = format!("{added} object{} added to selection.", plural(added));
        if skipped > 0 {
            told += &format!(
                " {skipped} solid{} left out: not displayed yet.",
                plural(skipped)
            );
        }
        self.curve_tool_end(told, false);
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// `hits` with every group they belong to.
    pub(in crate::app) fn whole_groups(&self, hits: &[u128]) -> Vec<u128> {
        let doc = &self.scene.doc;
        let groups = self.object_groups();
        let object = |(k, group): (usize, Option<u64>)| hs::Object {
            id: k as u128,
            label: String::new(),
            group,
            locked: doc.locked.contains(&doc.objects[k].id),
            hidden: false,
            display: hs::Display::default(),
            parts: Vec::new(),
        };
        let scene = hs::Scene {
            objects: groups.into_iter().enumerate().map(object).collect(),
            wireframe: true,
        };
        scene.expand_groups(hits)
    }
}

#[cfg(test)]
#[path = "select_volume_tests.rs"]
mod tests;
