// SPDX-License-Identifier: GPL-3.0-or-later
//! EditPtOn and PtOffSelected (#91), NEW in the native host.
//!
//! EditPtOn shows the edit points of the selected curves: points on the curve, one at the
//! Greville parameter of each control point (`narwhal_pure_core::edit_points`). They take the
//! place of the control points everywhere in this host, number for number, so they are drawn,
//! picked, hidden, dragged and moved by the same code; only what a move does to the curve is
//! different: the control points are solved for, so that the picked edit points go where they
//! are moved and the others stay. The degree, the knots and the weights are kept.
//! DERIVED (help: EditPtOn: points on the curve, edited like control points). OURS: a curve
//! shows either its control points or its edit points, whichever was turned on last; the
//! weights stay; SoftTransform takes no edit points along; a cage has none, since its objects
//! follow its control points.
//!
//! PtOffSelected turns off the points (control, edit and solid) of the selected objects and
//! of the objects with a selected point; the others keep theirs (help: PtOffSelected).
//!
//! Both change only what is shown: no geometry, no Undo step.

use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::geom;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::edit_points::{edit_points, move_edit_points, Refused};
use narwhal_pure_core::soft_transform::follow;

/// A curve's id and its new homogeneous control points.
type Edited = ([u8; 16], Vec<f64>);

fn why(e: Refused) -> &'static str {
    match e {
        Refused::Invalid => "has data that cannot be evaluated",
        Refused::NoPoints => {
            "has no separate edit point for every control point (a knot is repeated too often, \
             or the knots run past an open end)"
        }
        Refused::Unsolvable => "cannot be solved for these places",
    }
}

fn points_of(c: &NurbsCurve) -> Result<Vec<P3>, Refused> {
    edit_points(
        c.order,
        &c.knots,
        &c.cvs,
        super::grips::closed_curve_grips(c),
    )
}

fn shown() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

impl App {
    pub(super) fn shows_edit_points(&self, id: &[u8; 16]) -> bool {
        self.edit_points.contains(id)
    }

    /// The edit points of `id`, one for each control point; `None` unless they are on. None
    /// at all once an edit left the curve without them.
    pub(super) fn edit_grips(&self, id: &[u8; 16]) -> Option<Vec<P3>> {
        if !self.shows_edit_points(id) {
            return None;
        }
        let o = self.scene.doc.objects.iter().find(|o| &o.id == id)?;
        match &o.geometry {
            Geometry::Curve(c) => Some(points_of(c).unwrap_or_default()),
            _ => None,
        }
    }

    /// The control points of the curve `c` of `id` once its picked points are moved by their
    /// shares of `m`: its control points, or its edit points when those are on.
    pub(super) fn curve_moved(
        &self,
        id: &[u8; 16],
        c: &NurbsCurve,
        shares: &[f64],
        m: &[f64; 16],
    ) -> Result<Vec<f64>, String> {
        let mut cvs = c.cvs.clone();
        if !self.shows_edit_points(id) {
            super::soft_transform::move_cvs(&mut cvs, shares, m);
            return Ok(cvs);
        }
        let failed = |e| format!("'{}' {}", self.label_of(hd::Id(*id)), why(e));
        let by: Vec<P3> = points_of(c)
            .map_err(failed)?
            .iter()
            .zip(shares)
            .map(|(p, s)| {
                let q = follow(*p, geom::apply(m, *p), *s);
                [0, 1, 2].map(|i| if *s == 0.0 { 0.0 } else { q[i] - p[i] })
            })
            .collect();
        let grips = super::grips::closed_curve_grips(c);
        move_edit_points(c.order, &c.knots, &cvs, grips, &by).map_err(failed)
    }

    /// The new control points of every curve among `all` whose edit points are moved.
    pub(super) fn edited_curves(
        &self,
        all: &super::soft_transform::Shares,
        m: &[f64; 16],
    ) -> Result<Vec<Edited>, String> {
        let mut out = Vec::new();
        for (id, shares) in all.iter().filter(|(id, _)| self.shows_edit_points(id)) {
            let o = self.scene.doc.objects.iter().find(|o| &o.id == id);
            let Some(Geometry::Curve(c)) = o.map(|o| &o.geometry) else {
                return Err("the curve of an edit point is gone".into());
            };
            // It became a cage while its edit points were on.
            if self.cage_binding_of(*id).is_some() {
                let name = self.label_of(hd::Id(*id));
                return Err(format!("'{name}' is a cage; move its control points"));
            }
            out.push((*id, self.curve_moved(id, c, shares, m)?));
        }
        Ok(out)
    }

    /// What the picked points are called in a message.
    pub(super) fn picked_point_word(&self) -> &'static str {
        let edit = |(id, _): &([u8; 16], usize)| self.shows_edit_points(id);
        if self.sel_points.is_empty() || !self.sel_points.iter().any(edit) {
            "control point"
        } else if self.sel_points.iter().all(edit) {
            "edit point"
        } else {
            "point"
        }
    }

    /// For commands that change control points themselves: why the picked points are not any.
    pub(super) fn edit_point_picked(&self) -> Option<String> {
        let (id, _) = (self.sel_points.iter()).find(|(id, _)| self.shows_edit_points(id))?;
        Some(format!(
            "'{}' shows its edit points, and this needs control points (PointsOn shows them); \
             nothing changed",
            self.label_of(hd::Id(*id))
        ))
    }

    /// `id` shows its control points again, where its edit points are on. The picked and
    /// hidden ones were of the other kind.
    pub(super) fn control_points_again(&mut self, id: &[u8; 16]) {
        if self.shows_edit_points(id) {
            self.edit_points.retain(|i| i != id);
            self.forget_points(id);
        }
    }

    fn forget_points(&mut self, id: &[u8; 16]) {
        self.sel_points.retain(|(i, _)| i != id);
        self.hidden_points.retain(|(i, _, _)| i != id);
    }

    /// Turns the points of these objects off, whatever kind they are.
    pub(super) fn points_off(&mut self, ids: &[[u8; 16]]) {
        self.points_on.retain(|id| !ids.contains(id));
        self.solid_points_follow();
        for id in ids {
            self.forget_points(id);
        }
        // Last: a curve still in `points_on` shows no automatic grips to suppress.
        self.suppress_auto_points();
    }

    /// Starts EditPtOn or PtOffSelected by name; `None` for any other word.
    pub(super) fn edit_points_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        if word.eq_ignore_ascii_case("EditPtOn") {
            self.hud.cmd.set_last("EditPtOn");
            self.edit_points_on();
        } else if word.eq_ignore_ascii_case("PtOffSelected") {
            self.hud.cmd.set_last("PtOffSelected");
            self.points_off_selected();
        } else {
            return None;
        }
        self.sync();
        Some(shown())
    }

    fn edit_points_on(&mut self) {
        let (mut on, mut said) = (Vec::new(), Vec::new());
        for hd::Id(id) in self.selected_ids() {
            let name = self.label_of(hd::Id(id));
            let o = self.scene.doc.objects.iter().find(|o| o.id == id);
            match o.map(|o| &o.geometry) {
                Some(Geometry::Curve(_)) if self.cage_binding_of(id).is_some() => said.push(
                    format!("'{name}' is a cage, whose objects follow its control points"),
                ),
                Some(Geometry::Curve(c)) => match points_of(c) {
                    Ok(_) => on.push(id),
                    Err(e) => said.push(format!("'{name}' {}", why(e))),
                },
                _ => said.push(format!("'{name}' is not a curve")),
            }
        }
        if on.is_empty() && said.is_empty() {
            said.push("select curves first".into());
        }
        for s in said {
            self.hud.cmd.message(format!("EditPtOn: {s}"));
        }
        if on.is_empty() {
            return;
        }
        self.cull.forget();
        let n = on.len();
        for id in on {
            if !self.shows_edit_points(&id) {
                self.forget_points(&id);
                self.edit_points.push(id);
            }
            if !self.points_on.contains(&id) {
                self.points_on.push(id);
            }
        }
        let s = if n == 1 { "" } else { "s" };
        let line = format!("EditPtOn: edit points on for {n} curve{s}");
        self.hud.cmd.message(line);
    }

    fn points_off_selected(&mut self) {
        let mut ids: Vec<[u8; 16]> = self.selected_ids().into_iter().map(|i| i.0).collect();
        for (id, _) in &self.sel_points {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        let on = self.shown_points();
        let n = ids.iter().filter(|id| on.contains(id)).count();
        let line = match (ids.len(), n) {
            (0, _) => "select objects or points first".into(),
            (_, 0) => "no points are on for the selected objects".into(),
            (_, 1) => "points off for 1 object".into(),
            _ => format!("points off for {n} objects"),
        };
        self.cull.forget();
        self.points_off(&ids);
        self.hud.cmd.message(format!("PtOffSelected: {line}"));
    }
}
