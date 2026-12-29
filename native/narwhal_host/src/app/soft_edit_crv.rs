//! SPDX-License-Identifier: GPL-3.0-or-later
//! SoftEditCrv (#1586): a picked place on a curve is moved to a picked point, and the move
//! fades out smoothly along the curve over `Distance`, as ONE Undo step.
//!
//! Only control points move (degree, knots and weights stay), so the result is an exact
//! NURBS edit, never a refit. Control point `i` moves by `d * f(s_i) / S`: `d` the move,
//! `s_i` the arc length along the curve from the picked place to the point's Greville
//! parameter (the shorter way round on a closed curve), `f` the falloff, and
//! `S = sum_j R_j(t) f(s_j)` with `R_j` the curve's own (rational) basis at the picked
//! parameter `t` -- so the picked place lands exactly on the target.
//!
//! OURS: the falloff is the smooth step `1 - 3x^2 + 2x^3` (`x = s / Distance`), zero
//! beyond; the picked place is the exact nearest point of the curve (not snapped to an edit
//! point); the first Distance offered is a quarter of the curve's length; one move per
//! run; FixEnds=Yes keeps the end control points of an open curve where they are.
use super::bend::New;
use super::*;
use narwhal_pure_core::coords_message::py_format_g;

/// The options and what has been picked.
#[derive(Default)]
pub(super) struct Session {
    copy: bool,
    fix_ends: bool,
    /// The typed falloff distance (none: a quarter of the curve's length).
    distance: Option<f64>,
    /// The picked place's parameter, once picked.
    at: Option<f64>,
    /// A quarter of the chosen curve's length (the Distance until one is typed).
    quarter: f64,
}

impl Session {
    pub(super) fn picked(&self) -> bool {
        self.at.is_some()
    }

    pub(super) fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        vec![
            format!("Distance={}", py_format_g(self.distance())),
            format!("Copy={}", yn(self.copy)),
            format!("FixEnds={}", yn(self.fix_ends)),
        ]
    }

    fn distance(&self) -> f64 {
        self.distance.unwrap_or(if self.quarter > 0.0 {
            self.quarter
        } else {
            1.0
        })
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "Distance" => {
                let v = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or("Distance: type a distance above 0, as Distance=2")?;
                self.distance = Some(v);
            }
            "Copy" => self.copy = yes(value, self.copy).ok_or("Copy must be Yes or No")?,
            _ => self.fix_ends = yes(value, self.fix_ends).ok_or("FixEnds must be Yes or No")?,
        }
        Ok(())
    }
}

/// The smooth falloff at `x` (0 at the place, 1 at Distance).
pub(super) fn falloff(x: f64) -> f64 {
    if x >= 1.0 {
        0.0
    } else {
        let x = x.max(0.0);
        1.0 - 3.0 * x * x + 2.0 * x * x * x
    }
}

/// The Greville parameter of every control point (openNURBS knot vector), inside the
/// domain (a periodic curve's wrapped points wrapped back by its period).
fn greville(c: &NurbsCurve, domain: (f64, f64)) -> Vec<f64> {
    let deg = c.order - 1;
    let n = c.cvs.len() / 4;
    let period = domain.1 - domain.0;
    (0..n)
        .map(|i| {
            let g = c.knots[i..i + deg].iter().sum::<f64>() / deg as f64;
            if is_closed(c) && period > 0.0 {
                domain.0 + (g - domain.0).rem_euclid(period)
            } else {
                g.clamp(domain.0, domain.1)
            }
        })
        .collect()
}

/// `c` with its place at parameter `t` moved by `d`, fading out over `distance`.
pub(super) fn soft_edited(
    c: &NurbsCurve,
    t: f64,
    d: P3,
    distance: f64,
    fix_ends: bool,
) -> Result<NurbsCurve, String> {
    let n = nurbs(c).ok_or("is not a valid curve")?;
    let domain = n.domain();
    let length = |u: f64| narwhal_pure_core::xform_affine::length_to(&n, u, false);
    let total = narwhal_pure_core::arclength::ArcLengthTable::new(&n)
        .map(|t| t.total())
        .ok_or("cannot be measured")?;
    let closed = is_closed(c);
    let s0 = length(t).ok_or("cannot be measured")?;
    let count = c.cvs.len() / 4;
    let f: Vec<f64> = greville(c, domain)
        .iter()
        .enumerate()
        .map(|(i, g)| {
            if fix_ends && !closed && (i == 0 || i + 1 == count) {
                return Ok(0.0);
            }
            let mut s = (length(*g).ok_or("cannot be measured")? - s0).abs();
            if closed {
                s = s.min(total - s);
            }
            Ok(falloff(s / distance))
        })
        .collect::<Result<_, &str>>()?;
    // R_j(t): how far the place moves when control point j moves by 1 along x.
    let at = n.point(t);
    let mut sum = 0.0;
    for (j, fj) in f.iter().enumerate() {
        if *fj == 0.0 {
            continue;
        }
        let mut cvs = c.cvs.clone();
        cvs[4 * j] += cvs[4 * j + 3];
        let moved = Nurbs::new(c.order, &c.knots, &cvs, c.rational)
            .ok_or("is not a valid curve")?
            .point(t);
        sum += (moved[0] - at[0]) * fj;
    }
    if sum.abs() < 1e-12 {
        return Err("has no control point within the Distance to move".to_string());
    }
    let mut cvs = c.cvs.clone();
    for (h, fj) in cvs.chunks_exact_mut(4).zip(&f) {
        let k = fj / sum * h[3];
        for a in 0..3 {
            h[a] += k * d[a];
        }
    }
    Ok(NurbsCurve { cvs, ..c.clone() })
}

impl App {
    fn soft_edit_curve(&self) -> Option<(hd::Id, NurbsCurve)> {
        let id = self.crv_tool.as_ref()?.first?;
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => Some((id, c)),
            _ => None,
        }
    }

    pub(super) fn soft_edit_prompt(&self) -> &'static str {
        let r = self.crv_tool.as_ref().expect("running");
        match (r.first.is_some(), r.soft_edit.picked()) {
            (false, _) => "Select curve to edit:",
            (true, false) => "Point on curve to move:",
            (true, true) => "Point to move to:",
        }
    }

    pub(super) fn soft_edit_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        if !matches!(self.geometry_of(id), Some(Geometry::Curve(_))) {
            let e = format!("SoftEditCrv: '{}' is not a curve", self.label_of(id));
            self.scene.selected.clear();
            return self.curve_tool_say(e, false);
        }
        let quarter = match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => nurbs(&c)
                .and_then(|n| narwhal_pure_core::arclength::ArcLengthTable::new(&n))
                .map_or(0.0, |t| t.total() / 4.0),
            _ => 0.0,
        };
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.soft_edit.quarter = quarter;
        self.scene.selected.clear();
        self.ask_curve_tool();
        quiet()
    }

    /// The place on the curve (its nearest point to `q`), then the point to move it to.
    pub(super) fn soft_edit_point(&mut self, q: P3) -> Changed {
        let Some((id, c)) = self.soft_edit_curve() else {
            return self.curve_tool_end("SoftEditCrv: the curve is gone".into(), false);
        };
        let n = nurbs(&c).expect("a valid curve");
        let r = self.crv_tool.as_ref().expect("running");
        let Some(t) = r.soft_edit.at else {
            let t = narwhal_pure_core::nearest::search(&n, q, is_closed(&c)).t;
            self.crv_tool.as_mut().expect("running").soft_edit.at = Some(t);
            self.ask_curve_tool();
            return quiet();
        };
        let (copy, fix_ends) = (r.soft_edit.copy, r.soft_edit.fix_ends);
        let from = n.point(t);
        let d = sub(q, from);
        let distance = r.soft_edit.distance();
        let edited = match soft_edited(&c, t, d, distance, fix_ends) {
            Ok(e) => e,
            Err(e) => {
                let e = format!("SoftEditCrv: '{}' {e}; nothing changed", self.label_of(id));
                return self.curve_tool_end(e, false);
            }
        };
        if edited == c {
            return self.curve_tool_end("SoftEditCrv: nothing moved".into(), false);
        }
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let new = vec![(id, New::Shape(Geometry::Curve(edited)))];
        let done = match copy {
            true => self.bend_copies("SoftEditCrv", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("SoftEditCrv: {e}"), false);
        }
        let what = if copy {
            "a copy of the curve"
        } else {
            "the curve"
        };
        let said = format!(
            "SoftEditCrv: {what} moved by {} with a falloff of {}",
            py_format_g(dist(q, from)),
            py_format_g(distance)
        );
        self.curve_tool_end(said, true)
    }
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

    fn curve(a: &App, i: usize) -> NurbsCurve {
        match &a.scene.doc.objects[i].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// A straight degree-3 curve of 11 control points along x.
    fn straight() -> NurbsCurve {
        let cvs = (0..11)
            .flat_map(|i| [f64::from(i), 0.0, 0.0, 1.0])
            .collect();
        let mut knots = vec![0.0, 0.0];
        knots.extend((0..=8).map(f64::from));
        knots.extend([8.0, 8.0]);
        NurbsCurve {
            order: 4,
            knots,
            cvs,
            rational: false,
        }
    }

    #[test]
    fn the_falloff_is_smooth_and_local() {
        assert_eq!((falloff(0.0), falloff(1.0), falloff(2.0)), (1.0, 0.0, 0.0));
        assert!((falloff(0.5) - 0.5).abs() < 1e-15);
    }

    /// The picked place lands exactly on the target; control points beyond Distance stay;
    /// degree, knots and weights stay.
    #[test]
    fn the_place_lands_on_the_target_and_far_points_stay() {
        let c = straight();
        let t = 4.0;
        let e = soft_edited(&c, t, [0.0, 2.0, 0.0], 3.0, false).unwrap();
        let p = nurbs(&e).unwrap().point(t);
        assert!(
            dist(p, [nurbs(&c).unwrap().point(t)[0], 2.0, 0.0]) < 1e-12,
            "{p:?}"
        );
        assert_eq!((e.order, &e.knots), (c.order, &c.knots));
        for (i, (h0, h1)) in c.cvs.chunks(4).zip(e.cvs.chunks(4)).enumerate() {
            assert_eq!(h0[3], h1[3]);
            let far = (h0[0] - nurbs(&c).unwrap().point(t)[0]).abs() >= 3.0 + 1e-9;
            if far {
                assert_eq!(h0, h1, "control point {i} is beyond the falloff");
            }
        }
        // FixEnds keeps the ends even when the falloff reaches them.
        let e = soft_edited(&c, t, [0.0, 2.0, 0.0], 100.0, true).unwrap();
        assert_eq!(
            (&e.cvs[0..4], &e.cvs[40..44]),
            (&c.cvs[0..4], &c.cvs[40..44])
        );
        let e = soft_edited(&c, t, [0.0, 2.0, 0.0], 100.0, false).unwrap();
        assert_ne!(&e.cvs[0..4], &c.cvs[0..4]);
    }

    /// In the app: pick the curve, a place, a target; ONE Undo, the identity kept.
    #[test]
    fn soft_edit_in_the_app_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(
            &mut a,
            "Curve\n0,0,0\n2,0,0\n4,0,0\n6,0,0\n8,0,0\n10,0,0\n\n",
        );
        let (before, id, n) = (curve(&a, 0), a.scene.doc.objects[0].id, undos(&a));
        let name = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("SoftEditCrv\n{name}\nDistance=4\n5,0,0\n5,1,0\n"),
        );
        assert!(
            said(&a).contains("SoftEditCrv: the curve moved by 1"),
            "{}",
            said(&a)
        );
        let after = curve(&a, 0);
        assert_eq!(a.scene.doc.objects[0].id, id);
        let nb = nurbs(&before).unwrap();
        let t = narwhal_pure_core::nearest::search(&nb, [5.0, 0.0, 0.0], false).t;
        assert!(dist(nurbs(&after).unwrap().point(t), [5.0, 1.0, 0.0]) < 1e-9);
        assert_eq!(
            &after.cvs[0..4],
            &before.cvs[0..4],
            "the start is beyond Distance"
        );
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }
}
