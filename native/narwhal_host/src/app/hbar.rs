//! SPDX-License-Identifier: GPL-3.0-or-later
//! HBar (#91), the handlebar editor: a place on a curve or an untrimmed surface is picked
//! and shown with the two ends of its tangent, on a surface with those of both directions.
//! A handle is dragged, or clicked or typed and then put to a point. The place takes its
//! tangents along; an end turns and stretches its tangent, and the other end mirrors it
//! (`narwhal_pure_core::handlebar`). That goes on until Enter, as ONE Undo step.
//!
//! Degree, knots and weights stay. Closed curves stay closed and smooth joints smooth.
//!
//! OURS: how long the bar is drawn; that of all moves of the control points the least is
//! taken; the `Undo` option; the wording.
use super::bend::{with_net, New};
use super::end_bulge::srf_wires;
use super::soft_move::nearest;
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::handlebar::{Handle, Handlebar, Refusal};
use narwhal_pure_core::mapped_fit::Net;

/// A click takes the handle within so many pixels of it.
const GRAB: f64 = 10.0;

/// What has been picked and done.
#[derive(Default)]
pub(super) struct Session {
    /// The parameters of the picked place.
    at: Option<[f64; 2]>,
    bar: Option<Handlebar>,
    /// The handle that is being moved.
    held: Option<Handle>,
    /// Where the press that took it was, while the button is down.
    press: Option<[f64; 2]>,
    /// The numbers as they were, then as each move left them.
    nets: Vec<Net>,
}

impl Session {
    fn edits(&self) -> usize {
        self.nets.len().saturating_sub(1)
    }

    pub(super) fn options(&self) -> Vec<String> {
        let undo = (self.edits() > 0).then(|| "Undo".to_string());
        undo.into_iter().collect()
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (&self.bar, self.held) {
            (None, _) => "Point on it for the handlebar:",
            (_, None) => "Handle to move. Press Enter when done:",
            (_, Some(Handle::Place)) => "Point to move the place to:",
            (_, Some(Handle::End { .. })) => "New end of the tangent:",
        }
    }

    /// The numbers and the bar with the held handle at `to`.
    fn with(&self, to: P3) -> Result<(Net, Handlebar), Refusal> {
        let (Some(net), Some(bar), Some(held)) = (self.nets.last(), &self.bar, self.held) else {
            return Err(Refusal::Invalid);
        };
        let cvs = bar.moved(net, held, to)?;
        Ok((Net { cvs, ..net.clone() }, bar.put(held, to)))
    }
}

fn why(e: Refusal) -> &'static str {
    match e {
        Refusal::Invalid => "cannot be edited there",
        Refusal::Seam => "closes in a way that is not implemented yet",
        Refusal::TooMany => "has too many pieces that are smooth where they meet",
        Refusal::NoTangent => "needs a tangent with a length there",
    }
}

fn name_of(handle: Handle) -> &'static str {
    match handle {
        Handle::Place => "the place",
        Handle::End { .. } => "the end of the tangent",
    }
}

impl App {
    fn hbar(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").hbar
    }

    pub(super) fn hbar_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        self.scene.selected.clear();
        let net = match self.soft_move_net(id) {
            Ok((_, net)) => net,
            Err(e) => {
                let e = format!("HBar: '{}' {e}", self.label_of(id));
                return self.curve_tool_say(e, false);
            }
        };
        self.crv_tool.as_mut().expect("running").first = Some(id);
        self.hbar().nets = vec![net];
        self.ask_curve_tool();
        quiet()
    }

    /// The place; then, in turn, a handle and where it goes.
    pub(super) fn hbar_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (id, s) = (r.first.expect("chosen"), &r.hbar);
        let Some(bar) = &s.bar else {
            let at = self.geometry_of(id).and_then(|g| nearest(&g, q));
            let made = at.map(|at| (at, Handlebar::new(&s.nets[0], at)));
            let e = match made {
                Some((at, Ok(bar))) => {
                    let s = self.hbar();
                    (s.at, s.bar) = (Some(at), Some(bar));
                    self.ask_curve_tool();
                    return quiet();
                }
                Some((_, Err(e))) => why(e),
                None => "has no closest point",
            };
            let e = format!("HBar: '{}' {e}", self.label_of(id));
            return self.curve_tool_say(e, false);
        };
        let Some(held) = s.held else {
            let handles = bar.handles();
            let near = handles
                .iter()
                .min_by(|a, b| dist(a.1, q).total_cmp(&dist(b.1, q)));
            self.hbar().held = near.map(|h| h.0);
            self.ask_curve_tool();
            return quiet();
        };
        let from = bar.position(held).expect("held");
        let done = s.with(q).and_then(|(net, _)| {
            let bar = Handlebar::new(&net, s.at.expect("picked"))?;
            Ok((net, bar))
        });
        let what = name_of(held);
        let s = self.hbar();
        (s.held, s.press) = (None, None);
        let (net, bar) = match done {
            Ok(done) => done,
            Err(e) => {
                let e = format!("HBar: '{}' {}", self.label_of(id), why(e));
                return self.curve_tool_say(e, false);
            }
        };
        if s.nets.last().is_some_and(|n| n.cvs == net.cvs) {
            return self.curve_tool_say("HBar: nothing moved".into(), false);
        }
        s.nets.push(net);
        s.bar = Some(bar);
        let said = format!("HBar: moved {what} by {}", py_format_g(dist(from, q)));
        self.curve_tool_say(said, false)
    }

    /// A press in a view: the place that is seen there, a handle, or where the held one goes.
    pub(super) fn hbar_click(&mut self, x: f64, y: f64) -> Changed {
        let s = &self.crv_tool.as_ref().expect("running").hbar;
        let Some(bar) = &s.bar else {
            return match self.seen_place(x, y) {
                Some(p) => self.curve_tool_point(p),
                None => Changed::default(),
            };
        };
        if s.held.is_some() {
            return match self.hbar_target(x, y) {
                Some(p) => self.hbar_put(p),
                None => Changed::default(),
            };
        }
        let Some(cam) = self.view_camera(x, y) else {
            return Changed::default();
        };
        let near = (bar.handles().into_iter())
            .filter_map(|(h, p)| {
                let (px, py) = crate::snap::project(cam, p)?;
                Some((h, (px - x).hypot(py - y)))
            })
            .filter(|(_, away)| *away <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((handle, _)) = near else {
            return self.curve_tool_say("HBar: no handle there; click one of them".into(), false);
        };
        let s = self.hbar();
        (s.held, s.press) = (Some(handle), Some([x, y]));
        self.ask_curve_tool();
        quiet()
    }

    fn hbar_put(&mut self, p: P3) -> Changed {
        let text = crate::app::world_pick_text(p);
        self.hud.cmd.message(format!("> {text}"));
        self.hbar_point(p)
    }

    /// Where the cursor has the held handle: an object snap, else on the plane through the
    /// handle, so that it stays under the cursor also off the construction plane.
    fn hbar_target(&self, x: f64, y: f64) -> Option<P3> {
        let s = &self.crv_tool.as_ref()?.hbar;
        let from = s.bar.as_ref()?.position(s.held?)?;
        self.held_target(from, x, y)
    }

    /// Where the cursor has something held that was at `from` (also Slide's second point).
    pub(super) fn held_target(&self, from: P3, x: f64, y: f64) -> Option<P3> {
        let cam = self.view_camera(x, y)?;
        let snapped = self.snapped(x, y);
        let [o, _, _, n] = cam.cplane;
        let off: f64 = (0..3).map(|c| (from[c] - o[c]) * n[c]).sum();
        // On the construction plane the snapped point has Grid snap in it.
        if snapped.is_some_and(|s| s.kind.is_some()) || off.abs() < 1e-9 {
            if let Some(s) = snapped {
                return Some(s.point);
            }
        }
        self.drag_point_through(cam, x, y, from)
    }

    /// The button let go: away from where it took the handle, that is where the handle goes.
    /// In the same spot it was a click, and the next one says where.
    pub(crate) fn hbar_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let r = self.crv_tool.as_mut().filter(|r| r.kind == Kind::HBar)?;
        let [px, py] = r.hbar.press.take()?;
        if (x - px).hypot(y - py) <= 3.0 {
            return Some(quiet());
        }
        let c = match self.hbar_target(x, y) {
            Some(p) => self.hbar_put(p),
            None => quiet(),
        };
        self.sync();
        Some(c)
    }

    /// The bar and the shape as the moves so far and the cursor have them.
    pub(super) fn hbar_wires(&self) -> Vec<Vec<P3>> {
        let Some(r) = self.crv_tool.as_ref() else {
            return Vec::new();
        };
        let s = &r.hbar;
        let (Some(id), Some(bar), Some(net)) = (r.first, &s.bar, s.nets.last()) else {
            return Vec::new();
        };
        let moving = (s.held.and(self.cursor))
            .and_then(|(x, y)| self.hbar_target(x, y))
            .and_then(|p| s.with(p).ok());
        let changed = moving.is_some() || s.edits() > 0;
        let (net, bar) = moving.unwrap_or_else(|| (net.clone(), bar.clone()));
        let mut out = bar_wires(&bar, self.scene.camera());
        if !changed {
            return out;
        }
        match self.geometry_of(id).map(|g| with_net(g, net)) {
            Some(Geometry::Curve(c)) => {
                if let Some(n) = nurbs(&c) {
                    let (a, b) = n.domain();
                    let at = |i: u32| n.point(a + (b - a) * f64::from(i) / 200.0);
                    out.push((0..=200).map(at).collect());
                }
            }
            Some(Geometry::Brep { faces, .. }) => {
                out.extend(srf_wires(&faces[0].surface, s.at));
            }
            _ => {}
        }
        out
    }

    /// `Undo`: the last move is taken back.
    pub(super) fn hbar_back(&mut self) -> Changed {
        let s = self.hbar();
        if s.edits() > 0 {
            s.nets.pop();
            (s.held, s.press) = (None, None);
            let at = s.at.expect("picked");
            s.bar = s.nets.last().and_then(|n| Handlebar::new(n, at).ok());
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Enter: the moves go into the document as ONE Undo step.
    pub(super) fn hbar_finish(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (edits, net) = (r.hbar.edits(), r.hbar.nets.last().cloned());
        let (Some(id), Some(net), 1..) = (r.first, net, edits) else {
            return self.curve_tool_end("HBar: nothing changed".into(), false);
        };
        let Some(g) = self.geometry_of(id) else {
            return self.curve_tool_end("HBar: the object is gone".into(), false);
        };
        let what = if matches!(g, Geometry::Curve(_)) {
            "curve"
        } else {
            "surface"
        };
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        if let Err(e) = self.bend_in_place(vec![(id, New::Shape(with_net(g, net)))]) {
            return self.curve_tool_end(format!("HBar: {e}"), false);
        }
        let s = if edits == 1 { "" } else { "s" };
        let said = format!("HBar: the {what} changed ({edits} move{s})");
        self.curve_tool_end(said, true)
    }
}

/// The bars, and a square in the plane of the view at every handle.
fn bar_wires(bar: &Handlebar, camera: &crate::camera::Camera) -> Vec<Vec<P3>> {
    let handles = bar.handles();
    let mut out: Vec<Vec<P3>> = handles[1..]
        .chunks(2)
        .map(|ends| ends.iter().map(|e| e.1).collect())
        .collect();
    let [right, up, _] = camera.view_axes();
    let size = 4.0 / camera.pixels_per_unit();
    for (_, p) in handles {
        let corners = [(1., 1.), (-1., 1.), (-1., -1.), (1., -1.), (1., 1.)];
        out.push(
            corners
                .map(|(a, b)| [0, 1, 2].map(|c| p[c] + size * (a * right[c] + b * up[c])))
                .to_vec(),
        );
    }
    out
}

#[cfg(test)]
#[path = "hbar_tests.rs"]
mod tests;
