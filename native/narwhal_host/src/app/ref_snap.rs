//! One-shot object snaps typed at a point prompt (MEASURED help
//! `user_interface/object_snaps`): a persistent snap's name (`End`, `Mid`, ...)
//! applies that snap alone to the next pick; a reference snap (`Between`, `From`,
//! `Along`, `AlongParallel`, `PerpFrom`, `TangentFrom`, `OnCrv`) takes its own picks
//! (`narwhal_host_snaps::RefSnap`) and then places, bases or constrains the command's
//! next pick. Either belongs to the prompt it was typed at and ends with it, like a
//! distance lock. OURS: Esc (or Enter) while a reference still takes its own input
//! cancels only the reference; the command stays at its prompt.

use super::{App, Changed};
use crate::document::Geometry;
use crate::snap::{self, Snapped};
use narwhal_host_snaps::{Curve, Fed, Need, RefKind, RefSnap};

type P3 = [f64; 3];

#[derive(Clone, Debug)]
pub(super) struct RefState {
    key: (String, usize),
    snap: RefSnap,
    /// From's base point for the next pick.
    base: Option<P3>,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    fn ref_key(&self) -> Option<(String, usize)> {
        let prompt = self.runner.prompt()?.to_string();
        Some((prompt, self.runner.preview_points().len()))
    }

    /// The reference in force at the current prompt.
    pub(super) fn ref_live(&self) -> Option<&RefState> {
        let r = self.ref_snap.as_ref()?;
        (Some(&r.key) == self.ref_key().as_ref()).then_some(r)
    }

    /// True while the reference still takes its own picks (they bypass the command).
    pub(super) fn ref_taking_input(&self) -> bool {
        self.ref_live()
            .is_some_and(|r| r.snap.need() != Need::Track)
    }

    /// The prompt the reference shows while it takes its own input.
    pub(super) fn ref_prompt(&self) -> Option<String> {
        self.ref_live()?.snap.prompt().map(str::to_string)
    }

    /// From's base point (replaces the previous point as the Ortho / distance base).
    pub(super) fn ref_base(&self) -> Option<P3> {
        self.ref_live()?.base
    }

    /// A line typed while a command runs: arms a one-shot snap by name. None passes
    /// the line on (not a point prompt, the command reads that text, or no snap name).
    pub(super) fn ref_snap_typed(&mut self, line: &str) -> Option<Changed> {
        let word = line.trim();
        if self.ref_taking_input() && word.is_empty() {
            return Some(self.ref_cancel());
        }
        if word.is_empty() || word.contains(char::is_whitespace) || !self.runner.point_prompt() {
            return None;
        }
        if !self.runner.refuses_text(word) {
            return None;
        }
        if let Some(kind) = RefKind::parse(word) {
            let key = self.ref_key()?;
            self.ref_snap = Some(RefState {
                key,
                snap: RefSnap::new(kind, self.runner.cplane.z),
                base: None,
            });
            return Some(redraw());
        }
        let m = self.osnap.one_shot(word)?;
        self.one_shot_key = self.ref_key();
        self.hud
            .cmd
            .message(format!("{} snap for the next pick", m.label()));
        Some(redraw())
    }

    /// Esc while the reference takes its own input: drop only the reference.
    pub(super) fn ref_cancel(&mut self) -> Changed {
        if let Some(r) = self.ref_snap.take() {
            self.hud
                .cmd
                .message(format!("{} cancelled", r.snap.kind().label()));
        }
        redraw()
    }

    /// A typed persistent one-shot is spent by the next pick, or by leaving its prompt.
    pub(super) fn one_shot_spent(&mut self) {
        self.osnap.picked();
        self.one_shot_key = None;
    }

    /// Keep a typed persistent one-shot only at the prompt it was typed at.
    pub(super) fn one_shot_expire(&mut self) {
        if self.osnap.one_shot.is_some() && self.one_shot_key != self.ref_key() {
            self.one_shot_spent();
        }
    }

    /// The curve whose exact screen projection passes nearest pixel `(x, y)`, within
    /// the snap radius.
    fn ref_curve_at(&self, x: f64, y: f64) -> Option<Curve> {
        let camera = self.view_camera(x, y)?;
        let project = |p: P3| snap::project(camera, p).map(|s| [s.0, s.1]);
        let mut best: Option<(f64, Curve)> = None;
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            let Ok(c) = Curve::new(c.order, c.knots.clone(), c.cvs.clone(), c.rational) else {
                continue;
            };
            let Some((p, _)) = c.near_screen(&project, [x, y]) else {
                continue;
            };
            let Some(s) = project(p) else { continue };
            let d = (s[0] - x).hypot(s[1] - y);
            if d <= self.osnap.radius_px.max(10.0) && best.as_ref().is_none_or(|b| d < b.0) {
                best = Some((d, c));
            }
        }
        best.map(|b| b.1)
    }

    /// A viewport click while the reference takes its own input.
    pub(super) fn ref_click(&mut self, x: f64, y: f64) -> Changed {
        let need = match self.ref_live() {
            Some(r) => r.snap.need(),
            None => return Changed::default(),
        };
        let fed = match need {
            Need::Curve => match self.ref_curve_at(x, y) {
                Some(c) => Ok(self.ref_snap.as_mut().expect("live").snap.set_curve(c)),
                None => {
                    self.hud.cmd.message("No curve there");
                    return redraw();
                }
            },
            Need::Point | Need::OnCurve => {
                let Some(p) = self.snapped(x, y).map(|s| s.point) else {
                    return Changed::default();
                };
                self.ref_snap.as_mut().expect("live").snap.feed_point(p)
            }
            Need::Track => return Changed::default(),
        };
        match fed {
            Err(msg) => {
                self.hud.cmd.message(msg);
                redraw()
            }
            Ok(Fed::Place(p)) => {
                self.ref_snap = None;
                self.hud
                    .cmd
                    .message(format!("> {}", super::world_pick_text(p)));
                let step = self.runner.feed(super::Input::Point(p));
                self.log(step)
            }
            Ok(Fed::Base(p)) => {
                self.ref_snap.as_mut().expect("live").base = Some(p);
                redraw()
            }
            Ok(Fed::More | Fed::Tracking) => redraw(),
        }
    }

    /// `hit` at pixel `(x, y)` under the reference in force: on its tracking line, or
    /// on its curve (OnCrv, and PerpFrom/TangentFrom's point-on-curve step).
    pub(super) fn ref_constrained(&self, x: f64, y: f64, hit: Option<Snapped>) -> Option<Snapped> {
        let Some(r) = self.ref_live() else {
            return hit;
        };
        if matches!(r.snap.need(), Need::Point | Need::Curve) || r.base.is_some() {
            return hit;
        }
        let Some(camera) = self.view_camera(x, y) else {
            return hit;
        };
        let project = |p: P3| snap::project(camera, p).map(|s| [s.0, s.1]);
        let osnap = hit
            .filter(|h| matches!(h.kind, Some(snap::SnapKind::Osnap(_))))
            .map(|h| h.point);
        let point = r
            .snap
            .constrain(camera.ray(x, y), osnap, &project, [x, y])?;
        Some(Snapped { point, kind: None })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};
    use crate::app::App;

    fn top_app() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        for flag in ["osnap", "grid_snap", "ortho"] {
            if a.hud.flag(flag) {
                a.hud.toggle(flag);
            }
        }
        a
    }

    fn px(a: &App, p: [f64; 3]) -> (f64, f64) {
        crate::snap::project(&a.scene.views[0].camera, p).expect("on screen")
    }

    fn click(a: &mut App, p: [f64; 3]) {
        let (x, y) = px(a, p);
        a.cursor(x, y);
        a.click(x, y);
    }

    fn last_point(a: &App) -> [f64; 3] {
        *a.runner.preview_points().last().expect("a picked point")
    }

    fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < tol)
    }

    #[test]
    fn between_feeds_the_midpoint_and_restores_the_prompt() {
        let mut a = top_app();
        typed(&mut a, "Line\n");
        let prompt = a.hud.prompt.clone();
        typed(&mut a, "Between\n");
        assert_eq!(a.hud.prompt.as_deref(), Some("First point for Between"));
        click(&mut a, [0.0, 0.0, 0.0]);
        assert_eq!(a.hud.prompt.as_deref(), Some("Second point for Between"));
        assert!(
            a.runner.preview_points().is_empty(),
            "reference picks bypass Line"
        );
        click(&mut a, [4.0, 2.0, 0.0]);
        assert!(
            close(last_point(&a), [2.0, 1.0, 0.0], 1e-6),
            "{:?}",
            last_point(&a)
        );
        assert_ne!(a.hud.prompt, prompt, "Line moved to its next prompt");
    }

    #[test]
    fn esc_cancels_only_the_reference() {
        let mut a = top_app();
        typed(&mut a, "Line\n");
        let prompt = a.hud.prompt.clone();
        typed(&mut a, "Between\n");
        typed(&mut a, "\u{1b}");
        assert_eq!(a.hud.prompt, prompt);
        assert_eq!(a.runner.active_name(), Some("Line"));
    }

    #[test]
    fn from_bases_a_typed_distance() {
        let mut a = top_app();
        typed(&mut a, "Circle\n");
        typed(&mut a, "From\n");
        assert_eq!(a.hud.prompt.as_deref(), Some("Base point"));
        click(&mut a, [1.0, 1.0, 0.0]);
        typed(&mut a, "4\n");
        click(&mut a, [9.0, 1.0, 0.0]);
        assert!(
            close(last_point(&a), [5.0, 1.0, 0.0], 1e-9),
            "{:?}",
            last_point(&a)
        );
    }

    #[test]
    fn along_constrains_the_next_pick_to_the_line() {
        let mut a = top_app();
        typed(&mut a, "Line\n");
        typed(&mut a, "Along\n");
        click(&mut a, [0.0, 0.0, 0.0]);
        click(&mut a, [1.0, 1.0, 0.0]);
        assert!(a.runner.preview_points().is_empty());
        click(&mut a, [4.0, 0.0, 0.0]);
        assert!(
            close(last_point(&a), [2.0, 2.0, 0.0], 1e-6),
            "{:?}",
            last_point(&a)
        );
        // Spent: the next pick is free.
        click(&mut a, [4.0, 0.0, 0.0]);
        assert!(a.runner.active_name().is_none() || close(last_point(&a), [4.0, 0.0, 0.0], 1e-6));
    }

    #[test]
    fn on_crv_and_tangent_from_track_a_document_curve() {
        let mut a = top_app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Line\n");
        typed(&mut a, "OnCrv\n");
        assert_eq!(a.hud.prompt.as_deref(), Some("Select curve for OnCrv"));
        click(&mut a, [5.0, 20.0, 0.0]);
        assert_eq!(
            a.hud.prompt.as_deref(),
            Some("Select curve for OnCrv"),
            "nothing there"
        );
        click(&mut a, [5.0, 0.0, 0.0]);
        click(&mut a, [3.0, 0.4, 0.0]);
        let p = last_point(&a);
        assert!((p[0] - 3.0).abs() < 1e-3 && p[1].abs() < 1e-12, "{p:?}");
        typed(&mut a, "PerpFrom\n");
        click(&mut a, [6.0, 0.0, 0.0]);
        click(&mut a, [6.0, 0.3, 0.0]);
        assert_eq!(
            a.runner.preview_points().len(),
            1,
            "reference picks bypass Line"
        );
        click(&mut a, [9.0, 4.0, 0.0]);
        let (s, e) = match &a.scene.doc.objects.last().unwrap().geometry {
            crate::document::Geometry::Curve(c) => ([c.cvs[0], c.cvs[1]], [c.cvs[4], c.cvs[5]]),
            g => panic!("{g:?}"),
        };
        assert!((s[0] - 3.0).abs() < 1e-3);
        assert!(
            (e[0] - 6.0).abs() < 1e-3 && (e[1] - 4.0).abs() < 1e-3,
            "{e:?}"
        );
    }

    #[test]
    fn a_name_the_command_reads_is_not_a_snap() {
        let mut a = top_app();
        typed(&mut a, "Line\n");
        typed(&mut a, "Bogus\n");
        assert!(a.ref_snap.is_none());
        assert!(a.osnap.one_shot.is_none());
    }

    #[test]
    fn a_typed_persistent_snap_applies_once() {
        let mut a = top_app();
        typed(&mut a, "Line\n");
        typed(&mut a, "End\n");
        assert_eq!(a.osnap.one_shot, Some(narwhal_host_snaps::Mode::End));
        click(&mut a, [0.0, 0.0, 0.0]);
        assert!(a.osnap.one_shot.is_none(), "spent by the pick");
    }
}
