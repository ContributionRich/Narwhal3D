//! SPDX-License-Identifier: GPL-3.0-or-later
//! ModifyRadius (#1580): the picked arcs and circles get a new radius, as ONE Undo step.
//!
//! Each curve is scaled about its own centre by `new / old` (`geom::transform`, an affine
//! map of the homogeneous control points), so it stays the same exact rational arc or
//! circle: centre, plane, angles, degree, knots and weights are kept. A curve that is not
//! an arc or a circle is refused by name and nothing changes.
//!
//! OURS: the options on the command line (Diameter, Circumference and Area say what the
//! typed number is; the full circle's measure for an arc), the default shown (the first
//! curve's), and the wording. A clicked point is not a radius here (type the number).
use super::bend::New;
use super::*;
use narwhal_pure_core::coords_message::py_format_g;

const MEASURES: [&str; 4] = ["Radius", "Diameter", "Circumference", "Area"];

/// What is asked for after the curves.
#[derive(Default)]
pub(super) struct Session {
    copy: bool,
    /// Which of `MEASURES` the typed number is.
    measure: usize,
}

/// The radius of the full circle whose `measure` is `v`.
pub(super) fn radius_of(measure: usize, v: f64) -> f64 {
    match measure {
        1 => v / 2.0,
        2 => v / std::f64::consts::TAU,
        3 => (v / std::f64::consts::PI).sqrt(),
        _ => v,
    }
}

/// The `measure` of a full circle of radius `r`.
fn measure_of(measure: usize, r: f64) -> f64 {
    match measure {
        1 => 2.0 * r,
        2 => std::f64::consts::TAU * r,
        3 => std::f64::consts::PI * r * r,
        _ => r,
    }
}

/// The uniform scale by `k` about `c` (row-major).
pub(super) fn scale_about(c: P3, k: f64) -> [f64; 16] {
    let t = |i: usize| c[i] * (1.0 - k);
    [
        k,
        0.0,
        0.0,
        t(0),
        0.0,
        k,
        0.0,
        t(1),
        0.0,
        0.0,
        k,
        t(2),
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let mut o: Vec<String> = (0..MEASURES.len())
            .filter(|i| *i != self.measure)
            .map(|i| MEASURES[i].to_string())
            .collect();
        o.push(format!("Copy={}", if self.copy { "Yes" } else { "No" }));
        o
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        if let Some(i) = MEASURES.iter().position(|m| m.eq_ignore_ascii_case(option)) {
            self.measure = i;
            return Ok(());
        }
        self.copy = yes(value, self.copy).ok_or("Copy must be Yes or No")?;
        Ok(())
    }
}

impl App {
    /// `(radius, centre)` of every chosen curve, in order.
    fn modify_radius_arcs(&self) -> Vec<(hd::Id, f64, P3)> {
        let r = self.crv_tool.as_ref().expect("running");
        r.set
            .iter()
            .filter_map(|id| match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) => try_get_arc(&c).map(|(rad, ctr)| (*id, rad, ctr)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn modify_radius_prompt(&self) -> String {
        let r = self.crv_tool.as_ref().expect("running");
        let m = r.modify_radius.measure;
        let shown = self
            .modify_radius_arcs()
            .first()
            .map(|(_, rad, _)| format!(" <{}>", py_format_g(measure_of(m, *rad))))
            .unwrap_or_default();
        format!("New {}{shown}:", MEASURES[m].to_ascii_lowercase())
    }

    /// The curves are chosen: every one must be an arc or a circle.
    pub(super) fn modify_radius_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        for id in &ids {
            let arc = match self.geometry_of(*id) {
                Some(Geometry::Curve(c)) => try_get_arc(&c).is_some(),
                _ => false,
            };
            if !arc {
                let name = self.label_of(*id);
                self.scene.selected.clear();
                let e = format!("ModifyRadius: '{name}' is not an arc or a circle");
                return self.curve_tool_say(e, false);
            }
        }
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    /// The typed measure; Enter alone takes the one shown (the first curve's).
    pub(super) fn modify_radius_input(&mut self, text: &str) -> Changed {
        let arcs = self.modify_radius_arcs();
        let r = self.crv_tool.as_ref().expect("running");
        let (m, copy) = (r.modify_radius.measure, r.modify_radius.copy);
        let radius = if text.is_empty() {
            match arcs.first() {
                Some((_, rad, _)) => *rad,
                None => return self.curve_tool_end("ModifyRadius: a curve is gone".into(), false),
            }
        } else {
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() && v > 0.0 => radius_of(m, v),
                _ => {
                    let what = MEASURES[m].to_ascii_lowercase();
                    let e = format!("ModifyRadius: type a {what} above 0, not \"{text}\"");
                    return self.curve_tool_say(e, false);
                }
            }
        };
        if arcs.len() != r.set.len() {
            return self.curve_tool_end("ModifyRadius: a curve is gone".into(), false);
        }
        let new: Vec<(hd::Id, New)> = arcs
            .iter()
            .filter(|(_, rad, _)| (radius / rad - 1.0).abs() > 1e-15)
            .map(|(id, rad, ctr)| (*id, New::Motion(scale_about(*ctr, radius / rad))))
            .collect();
        if new.is_empty() {
            let e = "ModifyRadius: every curve already has that radius; nothing changed";
            return self.curve_tool_end(e.into(), false);
        }
        let n = new.len();
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let done = match copy {
            true => self.bend_copies("ModifyRadius", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("ModifyRadius: {e}"), false);
        }
        let what = format!("{n} curve{}", if n == 1 { "" } else { "s" });
        let what = if copy {
            format!("a copy of {what}")
        } else {
            what
        };
        let said = format!("ModifyRadius: {what} now radius {}", py_format_g(radius));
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

    #[test]
    fn the_measures_convert_to_a_radius() {
        for m in 0..4 {
            assert!(
                (radius_of(m, measure_of(m, 2.5)) - 2.5).abs() < 1e-15,
                "{m}"
            );
        }
        assert_eq!(radius_of(1, 10.0), 5.0);
        assert!((radius_of(3, std::f64::consts::PI * 9.0) - 3.0).abs() < 1e-15);
    }

    /// A circle of radius 3 about (1,2,0) becomes radius 5 about the same centre, still
    /// the exact 9-point rational quadratic with the same weights and knots; ONE Undo.
    #[test]
    fn a_circle_gets_the_new_radius_exactly_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Circle\n1,2,0\n3\n");
        let before = curve(&a, 0);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "ModifyRadius\n");
        assert!(a.prompt().starts_with("New radius <3>"), "{}", a.prompt());
        typed(&mut a, "5\n");
        assert!(
            said(&a).contains("ModifyRadius: 1 curve now radius 5"),
            "{}",
            said(&a)
        );
        let c = curve(&a, 0);
        assert_eq!(
            (c.order, c.knots.clone(), c.rational),
            (3, before.knots.clone(), true)
        );
        let (rad, ctr) = try_get_arc(&c).expect("still a circle");
        assert!((rad - 5.0).abs() < 1e-12, "{rad}");
        assert!(dist(ctr, [1.0, 2.0, 0.0]) < 1e-12, "{ctr:?}");
        for (h0, h1) in before.cvs.chunks(4).zip(c.cvs.chunks(4)) {
            assert_eq!(h0[3], h1[3], "weights kept");
        }
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }

    /// Diameter and Area say what the number is; Copy=Yes keeps the original arc.
    #[test]
    fn diameter_area_and_copy() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n2,0,0\n0,2,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", said(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "ModifyRadius\nDiameter\n");
        assert!(a.prompt().starts_with("New diameter <4>"), "{}", a.prompt());
        typed(&mut a, "10\n");
        let (rad, _) = try_get_arc(&curve(&a, 0)).unwrap();
        assert!((rad - 5.0).abs() < 1e-12, "{rad}");
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "ModifyRadius\nArea\nCopy=Yes\n");
        typed(&mut a, &format!("{}\n", std::f64::consts::PI * 4.0));
        assert!(
            said(&a).contains("a copy of 1 curve now radius 2"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, n + 1));
        let (r0, _) = try_get_arc(&curve(&a, 0)).unwrap();
        let (r1, _) = try_get_arc(&curve(&a, 1)).unwrap();
        assert!(
            (r0 - 5.0).abs() < 1e-12 && (r1 - 2.0).abs() < 1e-12,
            "{r0} {r1}"
        );
    }

    /// A free-form curve is refused by name, nothing changes.
    #[test]
    fn a_free_form_curve_is_refused_by_name() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n1,2,0\n3,-1,0\n4,1,0\n\n");
        let before = curve(&a, 0);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "ModifyRadius\n");
        assert!(
            said(&a).contains("is not an arc or a circle"),
            "{}",
            said(&a)
        );
        assert_eq!((curve(&a, 0), undos(&a)), (before, n));
    }
}
