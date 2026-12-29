// SPDX-License-Identifier: GPL-3.0-or-later
//! Line's curve modes, which the Line session hands to the host (`LINE_HOST_MODES`):
//!
//! * `Perpendicular`: the start is picked on a curve; the end is picked, and the start
//!   slides along the curve to the foot of the end, so the line meets it at 90 degrees.
//! * `Tangent`: the start is picked on a curve; the end is picked, and the start slides
//!   (from the picked place) to where the line touches the curve.
//! * `Extension`: a curve is picked near the end to extend; the line leaves that end
//!   along the curve's tangent, to the projected pick or a typed length.
//!
//! * `Normal`: the start is picked on a curve; the line leaves it along the curve's
//!   normal there (the curvature direction; on a straight piece, the CPlane normal
//!   crossed with the tangent), to the projected pick or a typed length.
//!
//! MEASURED (help): the steps above. OURS: the prompt wording; the sub-options Point,
//! FromFirstPoint, 2Curves and Planar are not offered yet, and `Normal` from a
//! surface (with its IgnoreTrims) is still "not implemented yet". Each line is ONE Undo record; the selection is unchanged.

use super::curves1::{is_closed, typed_point, under_cursor};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::{search, Nurbs};

type P3 = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Perpendicular,
    Tangent,
    Extension,
    Normal,
}

impl Mode {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "Perpendicular" => Some(Self::Perpendicular),
            "Tangent" => Some(Self::Tangent),
            "Extension" => Some(Self::Extension),
            "Normal" => Some(Self::Normal),
            _ => None,
        }
    }
}

struct Pick {
    curve: NurbsCurve,
    /// The picked curve parameter.
    t: f64,
}

pub(super) struct Running {
    mode: Mode,
    pick: Option<Pick>,
}

fn nurbs(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}
fn sub(a: P3, b: P3) -> P3 {
    [0, 1, 2].map(|k| a[k] - b[k])
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-14 && l.is_finite()).then(|| a.map(|x| x / l))
}

fn redrawn(geometry: bool) -> Changed {
    Changed {
        redraw: true,
        geometry,
        upload: geometry,
    }
}

/// The unit normal of the curve at `t`: the curvature direction, or (where the curve
/// is straight) `cplane_z x tangent`.
fn curve_normal(c: &NurbsCurve, t: f64, cplane_z: P3) -> Option<P3> {
    let n = nurbs(c)?;
    let [_, d1, d2] = n.derivatives(t);
    let tan = unit(d1)?;
    let k = dot(d2, tan);
    let perp = [0, 1, 2].map(|i| d2[i] - k * tan[i]);
    let scale = dot(d1, d1);
    if dot(perp, perp).sqrt() > 1e-10 * scale.max(1e-300) {
        return unit(perp);
    }
    unit(cross(cplane_z, tan))
}

/// The curve end nearer `t`, and the unit direction leaving the curve there.
fn extension_end(c: &NurbsCurve, t: f64) -> Option<(P3, P3)> {
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    let at_end = (t - t0) > (t1 - t);
    let [p, d] = n.point_and_tangent(if at_end { t1 } else { t0 });
    let d = unit(d)?;
    Some((p, if at_end { d } else { d.map(|x| -x) }))
}

/// The curve point whose tangent line passes through `e`, nearest the picked `t`:
/// the root of `((e - C) x C') . n` (with `n` the curve-and-point plane normal),
/// by Newton from `t`; no convergence is no tangent line.
fn tangent_foot(c: &NurbsCurve, t: f64, e: P3, plane: P3) -> Option<P3> {
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    let f = |s: f64| {
        let [p, d1, _] = n.derivatives(s);
        dot(cross(sub(e, p), d1), plane)
    };
    let df = |s: f64| {
        let [p, _, d2] = n.derivatives(s);
        dot(cross(sub(e, p), d2), plane)
    };
    let mut s = t;
    for _ in 0..50 {
        let (v, dv) = (f(s), df(s));
        if dv == 0.0 || !dv.is_finite() {
            break;
        }
        let next = (s - v / dv).clamp(t0, t1);
        if (next - s).abs() <= 1e-15 * (t1 - t0).max(1.0) {
            s = next;
            break;
        }
        s = next;
    }
    let scale = n.derivatives(s)[1];
    let tol = 1e-10
        * dot(scale, scale).sqrt().max(1.0)
        * dot(sub(e, n.point(s)), sub(e, n.point(s))).sqrt().max(1.0);
    if f(s).abs() > tol {
        return None;
    }
    let p = n.point(s);
    (dot(sub(e, p), sub(e, p)).sqrt() > 1e-12).then_some(p)
}

impl App {
    pub(super) fn line_mode_start(&mut self, mode: Mode) {
        self.line_mode = Some(Running { mode, pick: None });
        self.hud.cmd.message(format!("Line: {mode:?}"));
        self.sync();
    }

    pub(super) fn line_mode_prompt(&self) -> Option<String> {
        let r = self.line_mode.as_ref()?;
        Some(
            match (r.mode, r.pick.is_some()) {
                (Mode::Perpendicular, false) => "Start of perpendicular line on a curve:",
                (Mode::Perpendicular, true) => "End of perpendicular line:",
                (Mode::Tangent, false) => "Start of tangent line on a curve:",
                (Mode::Tangent, true) => "End of tangent line:",
                (Mode::Extension, false) => "Select curve to extend near its end:",
                (Mode::Extension, true) => "End of line:",
                (Mode::Normal, false) => "Start of normal line on a curve:",
                (Mode::Normal, true) => "End of normal line. Type a length:",
            }
            .into(),
        )
    }

    pub(super) fn line_mode_cancel(&mut self) -> Changed {
        self.line_mode = None;
        self.hud.cmd.message("Line cancelled");
        self.sync();
        redrawn(false)
    }

    fn line_mode_say(&mut self, text: &str) -> Changed {
        self.hud.cmd.message(format!("Line: {text}"));
        self.sync();
        redrawn(false)
    }

    pub(super) fn line_mode_input(&mut self, line: &str) -> Changed {
        let text = line.trim();
        let Some(r) = self.line_mode.as_ref() else {
            return Changed::default();
        };
        if text.is_empty() {
            return self.line_mode_cancel();
        }
        let (mode, picked) = (r.mode, r.pick.is_some());
        if let Some(p) = typed_point(text) {
            let at = self.runner.cplane.to_world(p[0], p[1], p[2]);
            return if picked {
                self.line_mode_end(at)
            } else {
                self.line_mode_near(at)
            };
        }
        if let (Mode::Normal, true, Ok(d)) = (mode, picked, text.parse::<f64>()) {
            if !(d != 0.0 && d.is_finite()) {
                return self.line_mode_say("the length must not be 0");
            }
            let z = self.runner.cplane.z;
            let pick = self.line_mode.as_ref().and_then(|r| r.pick.as_ref());
            let Some((p, u)) = pick.and_then(|k| {
                let p = nurbs(&k.curve)?.point(k.t);
                Some((p, curve_normal(&k.curve, k.t, z)?))
            }) else {
                return self.line_mode_say("that curve has no normal there");
            };
            return self.line_mode_finish(p, [0, 1, 2].map(|k| p[k] + d * u[k]));
        }
        if let (Mode::Extension, true, Ok(d)) = (mode, picked, text.parse::<f64>()) {
            if !(d > 0.0 && d.is_finite()) {
                return self.line_mode_say("the length must be positive");
            }
            let pick = self.line_mode.as_ref().and_then(|r| r.pick.as_ref());
            let Some((p, u)) = pick.and_then(|k| extension_end(&k.curve, k.t)) else {
                return self.line_mode_say("that curve has no tangent at its end");
            };
            return self.line_mode_finish(p, [0, 1, 2].map(|k| p[k] + d * u[k]));
        }
        self.line_mode_say(&format!("Unknown answer \"{text}\""))
    }

    /// A typed start: the nearest curve, when the point lies on it.
    fn line_mode_near(&mut self, at: P3) -> Changed {
        let mut best: Option<(f64, f64, NurbsCurve)> = None;
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            let Some(n) = nurbs(c).filter(|_| !self.scene.doc.locked.contains(&o.id)) else {
                continue;
            };
            let hit = search(&n, at, is_closed(c));
            if best.as_ref().is_none_or(|b| hit.distance < b.0) {
                best = Some((hit.distance, hit.t, c.clone()));
            }
        }
        match best {
            Some((far, t, curve)) if far <= 1e-6 => self.line_mode_pick(Pick { curve, t }),
            Some(_) => self.line_mode_say("that point is not on a curve"),
            None => self.line_mode_say("there is no curve to pick"),
        }
    }

    pub(super) fn line_mode_click(&mut self, x: f64, y: f64) -> Changed {
        if self.line_mode.as_ref().is_some_and(|r| r.pick.is_some()) {
            return match self.snapped(x, y) {
                Some(s) => self.line_mode_end(s.point),
                None => Changed::default(),
            };
        }
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let o = &self.scene.doc.objects[k as usize];
        let id = hd::Id(o.id);
        let surface = matches!(o.geometry, Geometry::Brep { .. } | Geometry::Solid(_));
        let Geometry::Curve(curve) = &o.geometry else {
            let name = self.label_of(id);
            if surface
                && self
                    .line_mode
                    .as_ref()
                    .is_some_and(|r| r.mode == Mode::Normal)
            {
                return self.line_mode_say(&format!(
                    "a normal line from a surface ('{name}') is not implemented yet"
                ));
            }
            return self.line_mode_say(&format!("'{name}' is not a curve"));
        };
        let curve = curve.clone();
        let Some(t) = self
            .view_camera(x, y)
            .and_then(|cam| under_cursor(cam, &curve, x, y))
        else {
            return Changed::default();
        };
        self.line_mode_pick(Pick { curve, t })
    }

    fn line_mode_pick(&mut self, pick: Pick) -> Changed {
        if let Some(r) = self.line_mode.as_mut() {
            r.pick = Some(pick);
        }
        self.sync();
        redrawn(false)
    }

    /// The end point: the start follows the mode.
    fn line_mode_end(&mut self, e: P3) -> Changed {
        let Some(Running {
            mode,
            pick: Some(pick),
        }) = self.line_mode.as_ref()
        else {
            return Changed::default();
        };
        let start = match mode {
            Mode::Perpendicular => nurbs(&pick.curve).map(|n| {
                let hit = search(&n, e, is_closed(&pick.curve));
                n.point(hit.t)
            }),
            Mode::Tangent => {
                let n = nurbs(&pick.curve);
                let plane = n.and_then(|n| {
                    let [p, d1, _] = n.derivatives(pick.t);
                    unit(cross(d1, sub(e, p)))
                });
                plane.and_then(|pl| tangent_foot(&pick.curve, pick.t, e, pl))
            }
            Mode::Normal => {
                let z = self.runner.cplane.z;
                let s = nurbs(&pick.curve).map(|n| n.point(pick.t));
                match (s, curve_normal(&pick.curve, pick.t, z)) {
                    (Some(s), Some(u)) => {
                        let along = dot(sub(e, s), u);
                        if along.abs() <= 1e-12 {
                            return self.line_mode_say("the line would have no length");
                        }
                        return self.line_mode_finish(s, [0, 1, 2].map(|k| s[k] + along * u[k]));
                    }
                    _ => None,
                }
            }
            Mode::Extension => match extension_end(&pick.curve, pick.t) {
                Some((p, u)) => {
                    let along = dot(sub(e, p), u);
                    if along <= 1e-12 {
                        return self.line_mode_say("the end must lie beyond the curve end");
                    }
                    return self.line_mode_finish(p, [0, 1, 2].map(|k| p[k] + along * u[k]));
                }
                None => None,
            },
        };
        match start {
            Some(s) if dot(sub(e, s), sub(e, s)) > 1e-24 => self.line_mode_finish(s, e),
            _ => self.line_mode_say(match mode {
                Mode::Tangent => "no tangent line from the curve reaches that point",
                _ => "the line would have no length",
            }),
        }
    }

    /// ONE Undo record; the selection stays as it was.
    fn line_mode_finish(&mut self, a: P3, b: P3) -> Changed {
        self.line_mode = None;
        let selected = self.scene.selected_ids();
        let made = self.add_named(
            "Line",
            vec![Geometry::Curve(crate::edit::line_curve(a, b))],
            vec![None],
        );
        self.scene.reselect(&selected);
        self.scene.keep_after_rebuild = selected;
        let ok = made.is_ok();
        self.hud.cmd.message(match made {
            Ok(names) => format!("Created {}", names[0]),
            Err(e) => format!("Line: {e}"),
        });
        self.sync();
        redrawn(ok)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, typed};

    fn line_ends(a: &crate::app::App) -> ([f64; 3], [f64; 3]) {
        match &a.scene.doc.objects.last().expect("an object").geometry {
            crate::document::Geometry::Curve(c) => {
                let n = c.cvs.len();
                (
                    [c.cvs[0], c.cvs[1], c.cvs[2]],
                    [c.cvs[n - 4], c.cvs[n - 3], c.cvs[n - 2]],
                )
            }
            g => panic!("{g:?}"),
        }
    }

    fn close(p: [f64; 3], q: [f64; 3]) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    fn with_circle() -> crate::app::App {
        let mut a = four_views();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        a
    }

    /// Perpendicular: the start slides to the foot of the end on the circle.
    #[test]
    fn perpendicular_from_a_circle() {
        let mut a = with_circle();
        typed(&mut a, "Line\nPerpendicular\n5,0,0\n10,10,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let (s, e) = line_ends(&a);
        let r = 5.0 / 2f64.sqrt();
        assert!(
            close(s, [r, r, 0.0]) && close(e, [10.0, 10.0, 0.0]),
            "{s:?} {e:?}"
        );
        assert_eq!(a.prompt(), "Command:");
    }

    /// Tangent: from (10,0) the circle r=5 is touched at (2.5, +-5 sqrt3/2); the pick
    /// near the top takes the upper one.
    #[test]
    fn tangent_from_a_circle() {
        let mut a = with_circle();
        typed(&mut a, "Line\nTangent\n0,5,0\n10,0,0\n");
        let (s, _) = line_ends(&a);
        assert!(close(s, [2.5, 5.0 * 3f64.sqrt() / 2.0, 0.0]), "{s:?}");
    }

    /// From inside the circle no tangent line exists: nothing is drawn, the prompt stays.
    #[test]
    fn tangent_from_inside_is_refused() {
        let mut a = with_circle();
        typed(&mut a, "Line\nTangent\n0,5,0\n1,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(a.prompt(), "End of tangent line:");
    }

    /// Extension: a typed length leaves the nearer end along the tangent.
    #[test]
    fn extension_of_a_line() {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\nExtension\n3,0,0\n2\n");
        let (s, e) = line_ends(&a);
        assert!(
            close(s, [4.0, 0.0, 0.0]) && close(e, [6.0, 0.0, 0.0]),
            "{s:?} {e:?}"
        );
        typed(&mut a, "Line\nExtension\n1,0,0\n-3,5,0\n");
        let (s, e) = line_ends(&a);
        assert!(
            close(s, [0.0; 3]) && close(e, [-3.0, 0.0, 0.0]),
            "{s:?} {e:?}"
        );
    }

    /// One Undo removes the line; Esc adds nothing.
    #[test]
    fn one_undo_and_esc() {
        let mut a = with_circle();
        typed(&mut a, "Line\nPerpendicular\n5,0,0\n\u{1b}");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Line\nPerpendicular\n5,0,0\n9,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Normal on a circle: the line runs along the radius, to the projected end or a
    /// typed length; one Undo record each.
    #[test]
    fn normal_from_a_circle() {
        let mut a = with_circle();
        typed(&mut a, "Line\nNormal\n");
        assert_eq!(a.prompt(), "Start of normal line on a curve:");
        typed(&mut a, "0,5,0\n");
        assert_eq!(a.prompt(), "End of normal line. Type a length:");
        typed(&mut a, "3,9,0\n");
        let (s, e) = line_ends(&a);
        assert!(
            close(s, [0.0, 5.0, 0.0]) && close(e, [0.0, 9.0, 0.0]),
            "{s:?} {e:?}"
        );
        typed(&mut a, "Line\nNormal\n5,0,0\n2\n");
        let (s, e) = line_ends(&a);
        assert!(close(s, [5.0, 0.0, 0.0]), "{s:?}");
        // The curvature direction points at the centre.
        assert!(close(e, [3.0, 0.0, 0.0]), "{e:?}");
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Off the CPlane the normal is the curvature direction, not a CPlane direction:
    /// on a circle standing in the XZ plane it points at the centre.
    #[test]
    fn normal_from_a_standing_circle() {
        let mut a = four_views();
        typed(&mut a, "Circle\n3Point\n5,0,0\n0,0,5\n-5,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Line\nNormal\n0,0,5\n2\n");
        let (s, e) = line_ends(&a);
        assert!(
            close(s, [0.0, 0.0, 5.0]) && close(e, [0.0, 0.0, 3.0]),
            "{s:?} {e:?}"
        );
    }

    /// On a straight line the normal lies in the CPlane, across the line.
    #[test]
    fn normal_from_a_straight_line() {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\nNormal\n1,0,0\n7,-2,5\n");
        let (s, e) = line_ends(&a);
        assert!(
            close(s, [1.0, 0.0, 0.0]) && close(e, [1.0, -2.0, 0.0]),
            "{s:?} {e:?}"
        );
    }
}
