//! SPDX-License-Identifier: GPL-3.0-or-later
//! SketchConstraint: DRIVE planar sketch curves to a typed constraint value.
//!
//! Naming split (OURS): the `Dim*` commands in `annot` only MEASURE - they
//! create annotation objects for points, curves, surfaces and solids and
//! never move geometry. This command owns the driving half built on the
//! `command_core` dimension core (PR #1275): pick one or two planar curves
//! (or preselect them), toggle the inferred interpretation if the obvious one
//! is wrong, type the target value, and the curves move - as ONE Undo step.
//!
//! v1 scope, all refused by name instead of silently approximated:
//! - curves must lie in the active construction plane (the solver is planar);
//! - lines are exact 2-CV segments, circles/arcs are recognised exactly
//!   (`curves1::try_get_arc`) and rewritten by the similarity their centre
//!   and rim imply, other curves must be endpoint-clamped so their ends are
//!   exact control points;
//! - one constraint is applied per run; constraint objects are not persisted
//!   yet (the value is applied immediately), and picked points are not yet
//!   accepted (preselect or click curves).
//!
//! A solve that cannot be applied (conflict with an existing driving
//! dimension, redundancy, no freedom, non-convergence, or the curve-chord
//! edit) degrades to a reference dimension with a non-modal message and
//! leaves the geometry untouched.
use super::*;
use crate::document::NurbsCurve;
use narwhal_command_core::other_commands::dimension::{DimState, Entity, Point2, Selection};
use narwhal_command_core::other_commands::sketch_constraint::Session as CoreSession;

type ObjId = narwhal_host_document::Id;

/// A running SketchConstraint command.
pub(super) struct Pending {
    /// Picked curve objects, in pick order (also the `Entity` order).
    ids: Vec<ObjId>,
    /// The construction plane captured at start: `[origin, x, y, z]`.
    plane: [P3; 4],
    /// Built once the picks infer successfully.
    session: Option<CoreSession>,
}

fn ends(c: &NurbsCurve) -> (P3, P3) {
    let p = |k: usize| {
        [
            c.cvs[k] / c.cvs[k + 3],
            c.cvs[k + 1] / c.cvs[k + 3],
            c.cvs[k + 2] / c.cvs[k + 3],
        ]
    };
    let last = c.cvs.len() - 4;
    (p(0), p(last))
}

/// Endpoint-clamped: the first and last control points ARE the curve ends.
/// (Stored knots omit the first/last knot, so a clamped curve still shows
/// `order - 1` equal knots at both ends of the stored vector.)
fn clamped(c: &NurbsCurve) -> bool {
    let m = c.order - 1;
    m >= 1
        && c.knots.len() >= 2 * m
        && c.knots[..m].iter().all(|k| *k == c.knots[0])
        && c.knots[c.knots.len() - m..]
            .iter()
            .all(|k| *k == c.knots[c.knots.len() - 1])
}

struct Plane([P3; 4]);

impl Plane {
    fn uv(&self, p: P3) -> (Point2, f64) {
        let [o, x, y, z] = self.0;
        let d = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
        let at = |a: P3| d[0] * a[0] + d[1] * a[1] + d[2] * a[2];
        (Point2::new(at(x), at(y)), at(z))
    }

    fn lift(&self, q: Point2) -> P3 {
        let [o, x, y, _] = self.0;
        [0, 1, 2].map(|i| o[i] + x[i] * q.x + y[i] * q.y)
    }

    /// Every control point of `c` projected, refusing off-plane curves.
    fn project(&self, c: &NurbsCurve, tol: f64, name: &str) -> Result<Vec<Point2>, String> {
        let mut out = Vec::with_capacity(c.cvs.len() / 4);
        for h in c.cvs.chunks_exact(4) {
            let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
            let (uv, off) = self.uv(p);
            if off.abs() > tol {
                return Err(format!(
                    "'{name}' is not in the construction plane; SketchConstraint \
                     only drives planar curves in this version"
                ));
            }
            out.push(uv);
        }
        Ok(out)
    }
}

impl App {
    /// Starts SketchConstraint: preselected curves answer the first prompts;
    /// with nothing selected the command prompt asks for curves by click.
    pub(super) fn sketch_constraint_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        if !word.eq_ignore_ascii_case("SketchConstraint") {
            return None;
        }
        self.hud.cmd.set_last("SketchConstraint");
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("SketchConstraint: {e}"));
            return Some(quiet());
        }
        let plane = self.scene.views[self.scene.active].camera.cplane;
        self.sketching = Some(Pending {
            ids: Vec::new(),
            plane,
            session: None,
        });
        let curves: Vec<ObjId> = self
            .selected_ids()
            .into_iter()
            .filter(|id| matches!(self.geometry_of(*id), Some(Geometry::Curve(_))))
            .collect();
        if curves.len() > 2 {
            self.sketching = None;
            self.hud.cmd.message(
                "SketchConstraint: select one curve, or two (a line and a circle, \
                 two lines, or two circles)"
                    .to_string(),
            );
            self.sync();
            return Some(quiet());
        }
        self.sketching.as_mut().expect("running").ids = curves;
        // Preselected curves begin at once (one: its own length/radius; two:
        // their relationship). Click-picked singles still wait for a second
        // pick or Enter in `sketch_constraint_click`/`_input`.
        if !self.sketching.as_ref().expect("running").ids.is_empty() {
            if let Err(e) = self.sketch_begin() {
                let _p = self.sketching.take().expect("running");
                let msg = format!("SketchConstraint: {e}; nothing changed");
                self.hud.cmd.message(msg);
                self.sync();
                return Some(quiet());
            }
        }
        self.sketch_ask();
        Some(quiet())
    }

    /// Builds the core session from the picked curves, or why not.
    fn sketch_begin(&mut self) -> Result<(), String> {
        let (ids, plane) = {
            let p = self.sketching.as_ref().expect("running");
            (p.ids.clone(), Plane(p.plane))
        };
        let tol = self.model_tolerance();
        let mut entities = Vec::with_capacity(ids.len());
        for id in &ids {
            let c = match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) => c,
                _ => return Err("a picked object is gone".into()),
            };
            entities.push(sketch_entity(&c, &plane, tol, &self.label_of(*id))?);
        }
        let selection =
            Selection::with_tolerance(&entities, tol.max(1e-9)).map_err(|e| e.to_string())?;
        let session = CoreSession::begin(selection, &[], Vec::new()).map_err(|e| e.to_string())?;
        self.sketching.as_mut().expect("running").session = Some(session);
        Ok(())
    }

    fn sketch_ask(&mut self) {
        let Some(p) = self.sketching.as_ref() else {
            return;
        };
        let text = match &p.session {
            Some(s) => {
                let c = s.candidate();
                if c.kind.is_constraint() {
                    format!(
                        "SketchConstraint: {} ( Toggle ) - Enter or Cancel:",
                        c.label
                    )
                } else if c.kind.is_angular() {
                    format!(
                        "SketchConstraint: {} {} deg ( Toggle ) - type a value or Enter:",
                        c.label,
                        super::measure::fmt_g(c.value.to_degrees(), 6)
                    )
                } else {
                    format!(
                        "SketchConstraint: {} {} ( Toggle ) - type a value or Enter:",
                        c.label,
                        super::measure::fmt_g(c.value, 6)
                    )
                }
            }
            None if p.ids.is_empty() => "Select a curve to constrain:".to_string(),
            None => "Select a second curve, or Enter:".to_string(),
        };
        self.sync();
        self.hud.cmd.message(text);
    }

    /// Clicks pick curves (up to two) while no session is running.
    pub(super) fn sketch_constraint_click(&mut self, x: f64, y: f64) -> Changed {
        if self.sketching.as_ref().is_some_and(|p| p.session.is_some()) {
            self.hud
                .cmd
                .message("SketchConstraint: type a value, Toggle, or Cancel".to_string());
            return quiet();
        }
        let id = self
            .pick_object(x, y)
            .and_then(|k| self.scene.doc.objects.get(k as usize))
            .and_then(|o| match &o.geometry {
                Geometry::Curve(_) => Some(narwhal_host_document::Id(o.id)),
                _ => None,
            });
        match id {
            Some(id) => {
                let p = self.sketching.as_mut().expect("running");
                if p.ids.contains(&id) {
                    return quiet();
                }
                p.ids.push(id);
                let full = p.ids.len() == 2;
                if full {
                    if let Err(e) = self.sketch_begin() {
                        self.sketching.as_mut().expect("running").ids.pop();
                        self.hud.cmd.message(format!("SketchConstraint: {e}"));
                    }
                }
                self.sketch_ask();
            }
            None => self.hud.cmd.message("Select a curve".to_string()),
        }
        quiet()
    }

    /// Typed answers: Toggle, a value, or Enter (accept the measured value /
    /// the constraint itself).
    pub(super) fn sketch_constraint_input(&mut self, line: &str) -> Changed {
        let t = line.trim();
        let has_session = self.sketching.as_ref().is_some_and(|p| p.session.is_some());
        if !has_session {
            if t.is_empty() {
                let picked = self
                    .sketching
                    .as_ref()
                    .map(|p| p.ids.len())
                    .unwrap_or_default();
                if picked == 0 {
                    return self.sketch_constraint_cancel();
                }
                if let Err(e) = self.sketch_begin() {
                    self.hud.cmd.message(format!("SketchConstraint: {e}"));
                    self.sketching.as_mut().expect("running").ids.clear();
                    self.sketch_ask();
                    return quiet();
                }
                self.sketch_ask();
                return quiet();
            }
            self.hud.cmd.message(format!("Unknown answer \"{t}\""));
            return quiet();
        }
        if t.eq_ignore_ascii_case("Toggle") {
            let c = self
                .sketching
                .as_mut()
                .expect("running")
                .session
                .as_mut()
                .expect("session")
                .toggle()
                .clone();
            self.hud.cmd.message(format!(
                "SketchConstraint: {} {}",
                c.label,
                if c.kind.is_angular() {
                    format!("{} deg", super::measure::fmt_g(c.value.to_degrees(), 6))
                } else {
                    super::measure::fmt_g(c.value, 6)
                }
            ));
            self.sketch_ask();
            return quiet();
        }
        let (angular, constraint) = {
            let s = &self.sketching.as_ref().expect("running").session;
            let s = s.as_ref().expect("session");
            (s.candidate().kind.is_angular(), s.is_constraint())
        };
        if t.is_empty() {
            return self.sketch_apply(None);
        }
        match t.parse::<f64>() {
            Ok(v) if v.is_finite() => {
                if !angular && !constraint && v < 0.0 {
                    self.hud
                        .cmd
                        .message("SketchConstraint: the value must not be negative".to_string());
                    self.sketch_ask();
                    return quiet();
                }
                self.sketch_apply(Some(if angular { v.to_radians() } else { v }))
            }
            _ => {
                self.hud.cmd.message(format!("Unknown answer \"{t}\""));
                quiet()
            }
        }
    }

    pub(super) fn sketch_constraint_cancel(&mut self) -> Changed {
        self.sketching = None;
        self.hud
            .cmd
            .message("SketchConstraint cancelled".to_string());
        self.sync();
        quiet()
    }

    /// Solves the current candidate and, when it drives, rewrites the picked
    /// curves as ONE Undo step. A degraded dimension changes nothing.
    fn sketch_apply(&mut self, value: Option<f64>) -> Changed {
        let p = self.sketching.take().expect("running");
        let plane = Plane(p.plane);
        let (ids, session) = (p.ids.clone(), p.session.expect("session"));
        let outcome = match value {
            Some(v) => session.apply(v),
            None => session.apply_current(),
        };
        let outcome = match outcome {
            Ok(o) => o,
            Err(e) => {
                self.hud
                    .cmd
                    .message(format!("SketchConstraint: {e}; nothing changed"));
                self.sync();
                return quiet();
            }
        };
        if outcome.spec.state != DimState::Driving {
            let msg = outcome
                .message
                .unwrap_or_else(|| "SketchConstraint: not applied".to_string());
            self.hud.cmd.message(msg);
            self.sync();
            return quiet();
        }
        // Materialise every rewrite BEFORE touching the document, so a
        // write-back refusal changes nothing.
        let tol = self.model_tolerance();
        let mut rewritten: Vec<(ObjId, NurbsCurve)> = Vec::new();
        for edit in &outcome.edits {
            let Some(&id) = sketch_span_id(&session, edit.span.first).and_then(|ix| ids.get(ix))
            else {
                continue;
            };
            let c = match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => c,
                _ => continue,
            };
            match sketch_rewrite(&c, edit.span.kind, &edit.points, &plane, tol) {
                Ok(Some(nc)) => rewritten.push((id, nc)),
                Ok(None) => {}
                Err(e) => {
                    self.hud
                        .cmd
                        .message(format!("SketchConstraint: {e}; nothing changed"));
                    self.sync();
                    return quiet();
                }
            }
        }
        if rewritten.is_empty() {
            self.hud
                .cmd
                .message("SketchConstraint: already at that value; nothing changed".to_string());
            self.sync();
            return quiet();
        }
        let n = rewritten.len();
        let commit = (|| -> Result<(), String> {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let mut made = Vec::with_capacity(rewritten.len());
            for (id, c) in &rewritten {
                let old = a.doc.object(*id).ok_or("no such object")?;
                let attributes = old.attributes.clone();
                let bytes = crate::authority::encode(&Geometry::Curve(c.clone()))?;
                let mut o = a
                    .doc
                    .new_object(bytes, attributes.layer)
                    .map_err(|e| e.message().to_string())?;
                o.attributes = attributes;
                o.id = *id;
                made.push(o);
            }
            a.step("SketchConstraint", |t| {
                made.into_iter().try_for_each(|o| t.replace_object(o))
            })
            .map_err(|e| e.to_string())?;
            Ok(())
        })();
        match commit.and_then(|()| {
            self.history
                .refresh_all(&mut self.scene.doc)
                .map_err(|e| e.to_string())
        }) {
            Ok(()) => {
                self.scene.keep_after_rebuild = self.scene.selected_ids();
                self.scene.rebuild();
                self.hud.cmd.message(format!(
                    "SketchConstraint: {} {} applied to {} object{}",
                    outcome.spec.kind.name(),
                    if outcome.spec.kind.is_angular() {
                        format!(
                            "{} deg",
                            super::measure::fmt_g(outcome.spec.value.to_degrees(), 6)
                        )
                    } else {
                        super::measure::fmt_g(outcome.spec.value, 6)
                    },
                    n,
                    if n == 1 { "" } else { "s" }
                ));
            }
            Err(e) => self.hud.cmd.message(format!("SketchConstraint: {e}")),
        }
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// The entity index owning selection point `first` (spans are in pick order).
fn sketch_span_id(session: &CoreSession, first: usize) -> Option<usize> {
    session
        .selection()
        .spans()
        .iter()
        .position(|s| s.first == first)
}

/// One picked curve as a core `Entity`, in the construction plane.
fn sketch_entity(c: &NurbsCurve, plane: &Plane, tol: f64, name: &str) -> Result<Entity, String> {
    // Off-plane control points refuse here, so every map below stays planar.
    plane.project(c, tol, name)?;
    if let Some((r, centre)) = super::curves1::try_get_arc(c) {
        let (centre, off) = plane.uv(centre);
        if off.abs() > tol {
            return Err(format!(
                "'{name}' is not in the construction plane; SketchConstraint \
                 only drives planar curves in this version"
            ));
        }
        if super::curves1::is_closed(c) {
            return Ok(Entity::Circle {
                center: centre,
                radius: r,
            });
        }
        if !clamped(c) {
            return Err(format!(
                "'{name}' is an arc whose ends are not control points; \
                 SketchConstraint cannot rewrite it exactly in this version"
            ));
        }
        let (a, b) = ends(c);
        return Ok(Entity::Arc {
            center: centre,
            radius: r,
            start: plane.uv(a).0,
            end: plane.uv(b).0,
        });
    }
    if c.order == 2 && c.cvs.len() == 8 {
        let (a, b) = ends(c);
        return Ok(Entity::Line {
            start: plane.uv(a).0,
            end: plane.uv(b).0,
        });
    }
    if !clamped(c) {
        return Err(format!(
            "'{name}' is not endpoint-clamped; SketchConstraint cannot move \
             its ends exactly in this version"
        ));
    }
    let (a, b) = ends(c);
    Ok(Entity::Curve {
        start: plane.uv(a).0,
        end: plane.uv(b).0,
        closed: super::curves1::is_closed(c),
    })
}

/// Writes one entity's solved points back into its exact curve.
/// `Ok(None)` = the solve left this curve where it was.
fn sketch_rewrite(
    c: &NurbsCurve,
    kind: narwhal_command_core::other_commands::dimension::EntityKind,
    pts: &[Point2],
    plane: &Plane,
    tol: f64,
) -> Result<Option<NurbsCurve>, String> {
    use narwhal_command_core::other_commands::dimension::EntityKind;
    let orig = c;
    let mut c = c.clone();
    let set_cv = |c: &mut NurbsCurve, k: usize, q: Point2| {
        let p = plane.lift(q);
        let w = c.cvs[k * 4 + 3];
        c.cvs[k * 4] = p[0] * w;
        c.cvs[k * 4 + 1] = p[1] * w;
        c.cvs[k * 4 + 2] = p[2] * w;
    };
    match kind {
        EntityKind::Line => {
            if pts.len() != 2 || c.cvs.len() != 8 {
                return Err("internal: line edit does not match the curve".into());
            }
            set_cv(&mut c, 0, pts[0]);
            set_cv(&mut c, 1, pts[1]);
        }
        EntityKind::Curve => {
            if pts.len() != 2 {
                return Err("internal: curve edit does not match the curve".into());
            }
            let last = c.cvs.len() / 4 - 1;
            set_cv(&mut c, 0, pts[0]);
            set_cv(&mut c, last, pts[1]);
        }
        EntityKind::Circle | EntityKind::Arc => {
            // The solved centre+rim define a similarity of the plane; a
            // circle/arc stays exact under it. The arc's other endpoint must
            // land where the solve put it, or the rewrite is refused.
            if pts.len() < 2 {
                return Err("internal: arc edit does not match the curve".into());
            }
            let (r_old, centre3) =
                super::curves1::try_get_arc(&c).ok_or("the curve is no longer an arc or circle")?;
            let (centre_old, _) = plane.uv(centre3);
            let rim_old = Point2::new(centre_old.x + r_old, centre_old.y);
            let (centre_new, rim_new) = (pts[0], pts[1]);
            let d_old = (rim_old.x - centre_old.x, rim_old.y - centre_old.y);
            let d_new = (rim_new.x - centre_new.x, rim_new.y - centre_new.y);
            let scale = (d_new.0.hypot(d_new.1)) / r_old;
            if !scale.is_finite() || scale <= 0.0 {
                return Err("the solve produced a degenerate circle".into());
            }
            let cos = (d_old.0 * d_new.0 + d_old.1 * d_new.1) / (r_old * r_old * scale);
            let sin = (d_old.0 * d_new.1 - d_old.1 * d_new.0) / (r_old * r_old * scale);
            let map = |q: Point2| {
                let (dx, dy) = (q.x - centre_old.x, q.y - centre_old.y);
                Point2::new(
                    centre_new.x + scale * (cos * dx - sin * dy),
                    centre_new.y + scale * (sin * dx + cos * dy),
                )
            };
            if kind == EntityKind::Arc {
                if pts.len() != 3 {
                    return Err("internal: arc edit does not match the curve".into());
                }
                let (a, b) = ends(&c);
                let slack = tol.max(1e-7);
                if (map(plane.uv(a).0).x - pts[1].x).abs() > slack
                    || (map(plane.uv(a).0).y - pts[1].y).abs() > slack
                    || (map(plane.uv(b).0).x - pts[2].x).abs() > slack
                    || (map(plane.uv(b).0).y - pts[2].y).abs() > slack
                {
                    return Err("the solve moved this arc in a way this version cannot \
                         rewrite exactly"
                        .into());
                }
            }
            // Rewrite every CV through the similarity, in plane coordinates.
            let mut cvs = Vec::with_capacity(c.cvs.len());
            for h in c.cvs.chunks_exact(4) {
                let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
                let q = plane.lift(map(plane.uv(p).0));
                cvs.extend([q[0] * h[3], q[1] * h[3], q[2] * h[3], h[3]]);
            }
            c.cvs = cvs;
        }
        EntityKind::Point => {
            return Err("points cannot be rewritten by SketchConstraint yet".into())
        }
    }
    Ok((c != *orig).then_some(c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, g: Geometry) -> ObjId {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        narwhal_host_document::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn line(a: &mut App, p: P3, q: P3) -> ObjId {
        put(a, Geometry::Curve(crate::edit::line_curve(p, q)))
    }

    fn select(a: &mut App, ids: &[ObjId]) {
        let at = |id: &ObjId| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    fn cvs(a: &App, id: ObjId) -> Vec<f64> {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c.cvs,
            g => panic!("{g:?}"),
        }
    }

    fn ends_of(a: &App, id: ObjId) -> (P3, P3) {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => ends(&c),
            g => panic!("{g:?}"),
        }
    }

    fn dist(p: P3, q: P3) -> f64 {
        ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
    }

    /// Acceptance: a preselected line driven to length 5 in ONE Undo step;
    /// Undo restores it bit-for-bit. `Dim` still only measures afterwards.
    #[test]
    fn sketch_constraint_drives_a_line_length_in_one_undo() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "must not skip"
        );
        let mut a = app();
        let l = line(&mut a, [0.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
        let before = cvs(&a, l);
        select(&mut a, &[l]);
        let n = undos(&a);
        typed(&mut a, "SketchConstraint\n");
        assert!(a.prompt().contains("Length"), "{}", a.prompt());
        typed(&mut a, "5\n");
        assert!(a.sketching.is_none(), "{}", said(&a));
        let (p, q) = ends_of(&a, l);
        assert!((dist(p, q) - 5.0).abs() <= 1e-7, "{} {p:?} {q:?}", said(&a));
        assert_eq!(undos(&a), n + 1, "{}", said(&a));
        typed(&mut a, "Undo\n");
        assert_eq!(cvs(&a, l), before);
        // The measurement command is untouched by the driving half.
        typed(&mut a, "Dim\n");
        assert_eq!(a.prompt(), "First dimension point:", "{}", said(&a));
    }

    /// Acceptance: Toggle to Horizontal makes a diagonal line horizontal.
    #[test]
    fn sketch_constraint_toggle_applies_a_geometric_constraint() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "must not skip"
        );
        let mut a = app();
        let l = line(&mut a, [0.0, 0.0, 0.0], [2.0, 1.0, 0.0]);
        select(&mut a, &[l]);
        typed(&mut a, "SketchConstraint\nToggle\nToggle\nToggle\n\n");
        let (p, q) = ends_of(&a, l);
        assert!((p[1] - q[1]).abs() <= 1e-9, "{p:?} {q:?} {}", said(&a));
        assert!(a.sketching.is_none());
    }

    /// Acceptance: an arc's radius drives both ends onto the new circle,
    /// centre pinned.
    #[test]
    fn sketch_constraint_drives_an_arc_radius() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "must not skip"
        );
        let mut a = app();
        let s = 0.5f64.sqrt();
        let arc = NurbsCurve {
            order: 3,
            // Stored knots omit the first/last (the host's convention, as in
            // `set_pt`'s bent curve): full vector [0,0,0,1,1,1].
            knots: vec![0.0, 0.0, 1.0, 1.0],
            // Homogeneous: the middle Euclidean CP is (2, 2) at weight cos45.
            cvs: vec![
                2.0,
                0.0,
                0.0,
                1.0,
                2.0 * s,
                2.0 * s,
                0.0,
                s,
                0.0,
                2.0,
                0.0,
                1.0,
            ],
            rational: true,
        };
        let id = put(&mut a, Geometry::Curve(arc));
        select(&mut a, &[id]);
        typed(&mut a, "SketchConstraint\n3\n");
        let (p, q) = ends_of(&a, id);
        for e in [p, q] {
            assert!(
                (dist(e, [0.0, 0.0, 0.0]) - 3.0).abs() <= 1e-7,
                "{e:?} {}",
                said(&a)
            );
        }
        assert!(
            (p[0] - 3.0).abs() <= 1e-7 || (p[1] - 3.0).abs() <= 1e-7,
            "{p:?}"
        );
        assert!(a.sketching.is_none(), "{}", said(&a));
    }

    /// Acceptance: a curve outside the construction plane is refused by name
    /// and nothing changes.
    #[test]
    fn sketch_constraint_refuses_an_off_plane_curve() {
        assert!(
            narwhal_host_document::opennurbs_available(),
            "must not skip"
        );
        let mut a = app();
        let l = line(&mut a, [0.0, 0.0, 1.0], [2.0, 0.0, 1.0]);
        let before = cvs(&a, l);
        select(&mut a, &[l]);
        let _ = undos(&a);
        typed(&mut a, "SketchConstraint\n");
        assert!(
            said(&a).contains("not in the construction plane"),
            "{}",
            said(&a)
        );
        typed(&mut a, "5\n");
        assert_eq!(cvs(&a, l), before);
    }
}
