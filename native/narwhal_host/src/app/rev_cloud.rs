//! SPDX-License-Identifier: GPL-3.0-or-later
//! RevCloud (#1507): a revision cloud. Every picked edge is divided into equal chords no
//! longer than `Length`, and every chord becomes an exact circular arc (rational degree 2,
//! never a polyline) of sweep `Angle`; the arcs join into ONE curve, added as one Undo step.
//!
//! MEASURED (help): pick the start point, continue picking, Enter finishes; options
//! Curve, Angle (90 to 180, the bulge), Divide / Length, Close (after three points), Flip,
//! Undo; counter-clockwise picks bulge away from the centre.
//! OURS: the arcs lie in the active construction plane's direction (its Z is the normal);
//! Angle defaults to 120 and Length to 1 model unit; Flip bulges to the left of travel;
//! the Curve and Divide options are not implemented yet; the wording.
use super::*;

const NAME: &str = "RevCloud";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    pub(super) angle: f64,
    pub(super) length: f64,
    pub(super) flip: bool,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            angle: 120.0,
            length: 1.0,
            flip: false,
        }
    }
}

impl Session {
    pub(super) fn options(&self, picked: usize) -> Vec<String> {
        let mut o = Vec::new();
        if picked == 0 {
            o.push("Curve".to_string());
        }
        o.push(format!("Angle={}", num(self.angle)));
        o.push("Divide".to_string());
        o.push(format!("Length={}", num(self.length)));
        if picked >= 3 {
            o.push("Close".to_string());
        }
        o.push(format!("Flip={}", if self.flip { "Yes" } else { "No" }));
        if picked > 0 {
            o.push("Undo".to_string());
        }
        o
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let number = |v: Option<String>| v.and_then(|v| v.trim().parse::<f64>().ok());
        match option {
            "Angle" => match number(value) {
                Some(a) if (90.0..=180.0).contains(&a) => self.angle = a,
                _ => return Err("Angle: type a number from 90 to 180".into()),
            },
            "Length" => match number(value) {
                Some(l) if l.is_finite() && l > 0.0 => self.length = l,
                _ => return Err("Length: type a number greater than 0".into()),
            },
            "Flip" => match yes(value, self.flip) {
                Some(b) => self.flip = b,
                None => return Err("Flip must be Yes or No".into()),
            },
            _ => {
                return Err(format!(
                    "{NAME}: the {option} option is not implemented yet"
                ))
            }
        }
        Ok(())
    }
}

fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add3(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul3(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross3(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit3(a: P3) -> Option<P3> {
    let l = dot3(a, a).sqrt();
    (l > 1e-12).then(|| mul3(a, 1.0 / l))
}

/// The cloud through `points` (consecutive picks), its arcs bulging to the right of travel
/// about `normal` (to the left with `flip`). Homogeneous CVs, openNURBS knots.
pub(super) fn cloud(points: &[P3], normal: P3, s: Session) -> Result<NurbsCurve, String> {
    let theta = s.angle.to_radians();
    let n = unit3(normal).ok_or("the construction plane has no normal")?;
    let mut cvs: Vec<f64> = Vec::new();
    let mut knots = vec![0.0, 0.0];
    let mut t = 0.0;
    let hcv = |cvs: &mut Vec<f64>, p: P3, w: f64| cvs.extend([p[0] * w, p[1] * w, p[2] * w, w]);
    for pair in points.windows(2) {
        let (p, q) = (pair[0], pair[1]);
        // In the plane: the cloud is drawn on the construction plane's direction.
        let d = sub3(q, p);
        let d = sub3(d, mul3(n, dot3(d, n)));
        let edge = dot3(d, d).sqrt();
        if edge < 1e-9 {
            return Err("two consecutive points are the same".into());
        }
        let k = (edge / s.length - 1e-9).ceil().max(1.0) as usize;
        let u = mul3(d, 1.0 / edge);
        let mut right = cross3(u, n);
        if s.flip {
            right = mul3(right, -1.0);
        }
        for i in 0..k {
            let a = add3(p, mul3(sub3(q, p), i as f64 / k as f64));
            let b = add3(p, mul3(sub3(q, p), (i + 1) as f64 / k as f64));
            let chord = edge / k as f64;
            let r = chord / (2.0 * (theta / 2.0).sin());
            let mid = mul3(add3(a, b), 0.5);
            let c = sub3(mid, mul3(right, r * (theta / 2.0).cos()));
            let x = unit3(sub3(a, c)).ok_or("degenerate arc")?;
            let mut y = cross3(n, x);
            if dot3(y, right) < 0.0 {
                y = mul3(y, -1.0);
            }
            // Spans of at most 90 degrees (a 180 degree arc has two).
            let spans = (theta / std::f64::consts::FRAC_PI_2 - 1e-9).ceil().max(1.0) as usize;
            let phi = theta / spans as f64;
            let w = (phi / 2.0).cos();
            let at =
                |ang: f64, rr: f64| add3(c, add3(mul3(x, rr * ang.cos()), mul3(y, rr * ang.sin())));
            if cvs.is_empty() {
                hcv(&mut cvs, at(0.0, r), 1.0);
            }
            for j in 0..spans {
                let t0 = phi * j as f64;
                hcv(&mut cvs, at(t0 + phi / 2.0, r / w), w);
                // The arc ends exactly on the chord's end (no drift along the cloud).
                let end = if j + 1 == spans { b } else { at(t0 + phi, r) };
                hcv(&mut cvs, end, 1.0);
                t += r * phi;
                knots.extend([t, t]);
            }
        }
    }
    if cvs.is_empty() {
        return Err("pick at least two points".into());
    }
    Ok(NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    })
}

impl App {
    /// Finishes the cloud through the picked points (closed: back to the first).
    pub(super) fn rev_cloud_finish(&mut self, close: bool) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (mut points, s) = (r.points.clone(), r.rev_cloud);
        if points.len() < 2 {
            return self.curve_tool_end(
                format!("{NAME}: pick at least two points; nothing added"),
                false,
            );
        }
        if close {
            points.push(points[0]);
        }
        let normal = self.scene.camera().cplane[3];
        let made = cloud(&points, normal, s).and_then(|c| self.add_curve_exact(NAME, &[], c, None));
        match made {
            Ok(name) => {
                let shape = if close { "closed" } else { "open" };
                self.curve_tool_end(format!("{NAME}: added {shape} revision cloud {name}"), true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn curve(a: &App) -> NurbsCurve {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// A closed 2 by 2 square picked counter-clockwise: 8 exact arcs of 120 degrees each
    /// bulging outward, every point of every arc at its radius from its centre; ONE Undo.
    #[test]
    fn rev_cloud_square_is_exact_outward_arcs() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "RevCloud\n0,0,0\n2,0,0\n2,2,0\n0,2,0\n");
        assert!(a.prompt().contains("Close"), "{}", a.prompt());
        typed(&mut a, "Close\n");
        assert!(a.crv_tool.is_none());
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert!(
            last.starts_with("RevCloud: added closed revision cloud"),
            "{last}"
        );
        let c = curve(&a);
        assert_eq!((c.order, c.rational), (3, true));
        // 8 arcs of 120 degrees: 2 spans each -> 16 spans, 33 CVs.
        assert_eq!(c.cvs.len() / 4, 33);
        let first = [c.cvs[0], c.cvs[1], c.cvs[2]];
        let n = c.cvs.len();
        assert_eq!(first, [c.cvs[n - 4], c.cvs[n - 3], c.cvs[n - 2]], "closed");
        // Each arc: chord 1, theta 120: r = 1/(2 sin 60); two spans of 60 degrees, middle
        // CVs weighted cos 30 at r / cos 30 from the centre: exact circles.
        let r = 1.0 / (2.0 * 60f64.to_radians().sin());
        let w = 30f64.to_radians().cos();
        let cv = |i: usize| {
            let h = &c.cvs[4 * i..4 * i + 4];
            ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3])
        };
        for arc in 0..8 {
            let (p0, p2) = (cv(4 * arc).0, cv(4 * arc + 4).0);
            let (mid, wm) = cv(4 * arc + 2);
            assert_eq!(wm, 1.0);
            let outside =
                mid[0] < -1e-9 || mid[0] > 2.0 + 1e-9 || mid[1] < -1e-9 || mid[1] > 2.0 + 1e-9;
            assert!(outside, "arc {arc} bulges in: {mid:?}");
            let chord_mid = mul3(add3(p0, p2), 0.5);
            let out = unit3(sub3(mid, chord_mid)).unwrap();
            let centre = sub3(chord_mid, mul3(out, r * 60f64.to_radians().cos()));
            let at = |p: P3| dot3(sub3(p, centre), sub3(p, centre)).sqrt();
            for on in [p0, mid, p2] {
                assert!((at(on) - r).abs() < 1e-12, "arc {arc}");
            }
            for ctrl in [4 * arc + 1, 4 * arc + 3] {
                let (p, wc) = cv(ctrl);
                assert!(
                    (wc - w).abs() < 1e-12 && (at(p) - r / w).abs() < 1e-12,
                    "arc {arc}"
                );
            }
        }
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos - 1
        );
    }

    /// Flip bulges inward; Angle 180 makes half circles; Enter leaves the cloud open;
    /// Curve and Divide say they are not implemented yet.
    #[test]
    fn rev_cloud_options() {
        let mut a = app();
        typed(
            &mut a,
            "RevCloud\nFlip\nAngle=180\nLength=2\n0,0,0\n2,0,0\n\n",
        );
        let c = curve(&a);
        assert_eq!(c.cvs.len() / 4, 5, "one half circle of two spans");
        let mid = [
            c.cvs[8] / c.cvs[11],
            c.cvs[9] / c.cvs[11],
            c.cvs[10] / c.cvs[11],
        ];
        assert!(
            (mid[0] - 1.0).abs() < 1e-12 && (mid[1] - 1.0).abs() < 1e-12,
            "{mid:?}"
        );
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert!(
            last.starts_with("RevCloud: added open revision cloud"),
            "{last}"
        );
        typed(&mut a, "RevCloud\nCurve\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "RevCloud: the Curve option is not implemented yet"));
        typed(&mut a, "Divide\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "RevCloud: the Divide option is not implemented yet"));
        typed(&mut a, "Angle=60\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "Angle: type a number from 90 to 180"));
        typed(&mut a, "0,0,0\n\n");
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert_eq!(last, "RevCloud: pick at least two points; nothing added");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
