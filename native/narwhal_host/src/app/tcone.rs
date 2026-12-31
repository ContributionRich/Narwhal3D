//! SPDX-License-Identifier: GPL-3.0-or-later
//! TCone (#1829): a truncated cone from its base centre, base radius, top point and top
//! radius.
//!
//! The solid is the exact geometry_core `truncated_cone` recipe placed in a frame whose
//! z axis runs from the base centre to the top point: one CONE face and two planar discs,
//! airtight. Equal radii give the exact `cylinder` recipe (a CYLINDER face, not a cone).
//! `Solid=No` is the exact revolve of the side line only (one face, both ends open).
//!
//! OURS: `DirectionConstraint=Vertical` (the default) puts the top on the construction
//! plane's normal through the base centre; `None` takes the top point as given;
//! `AroundCurve` is refused as not implemented yet. A radius or a height may be typed as
//! a number or picked as a point (its distance). A zero height or radius, or a top radius
//! of zero (a cone: use Cone), is refused by name. One Undo step; Esc adds nothing.
use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Session {
    pub solid: bool,
    pub vertical: bool,
    base: Option<P3>,
    r1: Option<f64>,
    top: Option<P3>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            solid: true,
            vertical: true,
            base: None,
            r1: None,
            top: None,
        }
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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
    let n = dot(a, a).sqrt();
    (n > 0.0 && n.is_finite()).then(|| [a[0] / n, a[1] / n, a[2] / n])
}

/// The exact recipe of the truncated cone (or cylinder) from `base` to `top`, and the
/// label of what it is. `plane_x`: a direction for the frame's x axis when it is not
/// along the axis.
pub(super) fn recipe(
    base: P3,
    top: P3,
    r1: f64,
    r2: f64,
    solid: bool,
    plane_x: P3,
) -> Result<serde_json::Value, String> {
    let axis = sub(top, base);
    let h = dot(axis, axis).sqrt();
    let z = unit(axis)
        .filter(|_| h > 1e-12)
        .ok_or("TCone: the height must not be zero")?;
    if !(r1.is_finite() && r2.is_finite() && r1 > 1e-12 && r2 > 1e-12) {
        return Err(
            "TCone: both radii must be above zero (a top radius of 0 is a cone: use Cone)".into(),
        );
    }
    let x = unit(sub(
        plane_x,
        [
            z[0] * dot(plane_x, z),
            z[1] * dot(plane_x, z),
            z[2] * dot(plane_x, z),
        ],
    ))
    .or_else(|| unit(cross(z, [0.0, 0.0, 1.0])))
    .or_else(|| unit(cross(z, [0.0, 1.0, 0.0])))
    .ok_or("TCone: no frame for that axis")?;
    let y = cross(z, x);
    if !solid {
        let at = |r: f64, w: f64| [0, 1, 2].map(|i| base[i] + x[i] * r + z[i] * w);
        return Ok(serde_json::json!({"kind": "revolve",
            "profile": {"ctype": "line", "a": at(r1, 0.0), "b": at(r2, h)},
            "origin": base, "axis": z, "angle": 360.0}));
    }
    let xform = crate::geom::from_columns([x, y, z, base]).to_vec();
    if (r1 - r2).abs() <= 1e-12 * r1.max(r2) {
        return Ok(
            serde_json::json!({"kind": "cylinder", "radius": r1, "height": h,
            "xform": xform}),
        );
    }
    Ok(
        serde_json::json!({"kind": "truncated_cone", "radius": r1, "top": r2, "height": h,
        "xform": xform}),
    )
}

impl Session {
    pub fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        match (self.base, self.r1, self.top) {
            (None, _, _) => vec![
                format!("Solid={}", yn(self.solid)),
                format!(
                    "DirectionConstraint={}",
                    if self.vertical { "Vertical" } else { "None" }
                ),
            ],
            _ => Vec::new(),
        }
    }

    pub fn prompt(&self) -> &'static str {
        match (self.base, self.r1, self.top) {
            (None, _, _) => "Center of base:",
            (_, None, _) => "Base radius:",
            (_, _, None) => "End of truncated cone (height):",
            _ => "Top radius:",
        }
    }

    pub fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let v = value.unwrap_or_default();
        if opt.eq_ignore_ascii_case("Solid") {
            self.solid = match v.to_ascii_lowercase().as_str() {
                "yes" => true,
                "no" => false,
                "" => !self.solid,
                _ => return Err("TCone: Solid must be Yes or No".into()),
            };
        } else if opt.eq_ignore_ascii_case("DirectionConstraint") {
            self.vertical = match v.to_ascii_lowercase().as_str() {
                "vertical" => true,
                "none" => false,
                "aroundcurve" => {
                    return Err(
                        "TCone: DirectionConstraint=AroundCurve is not implemented yet".into(),
                    )
                }
                _ => return Err("TCone: DirectionConstraint must be None or Vertical".into()),
            };
        } else {
            return Err(format!("TCone: unknown option {opt}"));
        }
        Ok(())
    }
}

impl App {
    /// A located point.
    pub(super) fn tcone_point(&mut self, q: P3) -> Changed {
        let [_, _, _, cz] = self.scene.camera().cplane;
        let s = &mut self.crv_tool.as_mut().expect("running").tcone;
        match (s.base, s.r1, s.top) {
            (None, _, _) => s.base = Some(q),
            (Some(b), None, _) => return self.tcone_number(dot(sub(q, b), sub(q, b)).sqrt()),
            (Some(b), Some(_), None) => {
                let top = if s.vertical {
                    let h = dot(sub(q, b), cz);
                    [0, 1, 2].map(|i| b[i] + cz[i] * h)
                } else {
                    q
                };
                if dot(sub(top, b), sub(top, b)).sqrt() <= 1e-12 {
                    return self.curve_tool_say("TCone: the height must not be zero".into(), false);
                }
                s.top = Some(top);
            }
            (_, _, Some(t)) => return self.tcone_number(dot(sub(q, t), sub(q, t)).sqrt()),
        }
        self.ask_curve_tool();
        quiet()
    }

    /// A typed number: a radius, or the height along the construction plane's normal.
    fn tcone_number(&mut self, d: f64) -> Changed {
        let [_, cx, _, cz] = self.scene.camera().cplane;
        let s = &mut self.crv_tool.as_mut().expect("running").tcone;
        match (s.base, s.r1, s.top) {
            (Some(_), None, _) => {
                if !(d.is_finite() && d > 1e-12) {
                    return self
                        .curve_tool_say("TCone: the radius must be above zero".into(), false);
                }
                s.r1 = Some(d);
            }
            (Some(b), Some(_), None) => {
                if !(d.is_finite() && d.abs() > 1e-12) {
                    return self.curve_tool_say("TCone: the height must not be zero".into(), false);
                }
                s.top = Some([0, 1, 2].map(|i| b[i] + cz[i] * d));
            }
            (Some(b), Some(r1), Some(t)) => {
                let s = s.clone();
                return match recipe(b, t, r1, d, s.solid, cx)
                    .and_then(|j| super::super::exact_solid("truncatedcone", j))
                {
                    Ok(g) => match self.add_named("TruncatedCone", vec![g], vec![None]) {
                        Ok(_) => {
                            self.curve_tool_end("TCone: created a truncated cone".into(), true)
                        }
                        Err(e) => self.curve_tool_end(format!("TCone: {e}"), false),
                    },
                    Err(e) => self.curve_tool_say(e, false),
                };
            }
            _ => return self.curve_tool_say("TCone: pick the center of the base".into(), false),
        }
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn tcone_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        if let Ok(d) = text.parse::<f64>() {
            if self
                .crv_tool
                .as_ref()
                .expect("running")
                .tcone
                .base
                .is_some()
            {
                return self.tcone_number(d);
            }
        }
        match typed_point(text) {
            Some(q) => self.tcone_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    #[cfg(feature = "exact")]
    use std::f64::consts::PI;

    #[cfg(feature = "exact")]
    fn summary(a: &App) -> serde_json::Value {
        let o = a.scene.doc.objects.last().expect("an object");
        let d = a.history.authority.as_ref().unwrap();
        let h = d.doc.object(hd::Id(o.id)).unwrap().clone();
        assert!(h.geometry.recipe().is_some(), "a recipe solid");
        serde_json::Value::Object(h.master.expect("an OCCT master").summary.as_ref().clone())
    }

    #[cfg(feature = "exact")]
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// r1 = 5, r2 = 2, h = 10: one CONE face and two planes, airtight, with the exact
    /// frustum volume; one Undo removes it.
    #[cfg(feature = "exact")]
    #[test]
    fn tcone_is_one_exact_cone_face_and_two_discs() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "TCone\n1,2,3\n5\n10\n2\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        let m = summary(&a);
        assert_eq!(
            m["face_types"],
            serde_json::json!({"CONE": 1, "PLANE": 2}),
            "{m}"
        );
        assert_eq!(m["airtight"], serde_json::Value::Bool(true));
        let want = PI * 10.0 * (25.0 + 10.0 + 4.0) / 3.0;
        let v = m["volume"].as_f64().unwrap();
        assert!((v - want).abs() < 1e-9 * want, "{v} vs {want}");
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Equal radii make a cylinder face, not a cone; a tilted top point is followed with
    /// DirectionConstraint=None.
    #[cfg(feature = "exact")]
    #[test]
    fn tcone_with_equal_radii_is_a_cylinder_and_follows_a_free_axis() {
        let mut a = app();
        typed(&mut a, "TCone\n0,0,0\n3\n0,0,4\n3\n");
        let m = summary(&a);
        assert_eq!(
            m["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 2}),
            "{m}"
        );
        let mut b = app();
        typed(
            &mut b,
            "TCone\nDirectionConstraint=None\n0,0,0\n2\n3,0,4\n1\n",
        );
        let m = summary(&b);
        let want = PI * 5.0 * (4.0 + 2.0 + 1.0) / 3.0; // height |(3,0,4)| = 5
        let v = m["volume"].as_f64().unwrap();
        assert!((v - want).abs() < 1e-9 * want, "{v} vs {want}");
    }

    /// Bad sizes are refused by name; nothing is added.
    #[test]
    fn tcone_refuses_zero_sizes_by_name() {
        let mut a = app();
        typed(&mut a, "TCone\n0,0,0\n0\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .join("\n")
            .contains("TCone: the radius must be above zero"));
        typed(&mut a, "2\n0\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .join("\n")
            .contains("TCone: the height must not be zero"));
        typed(&mut a, "5\n0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("a top radius of 0 is a cone"), "{t}");
        assert!(a.scene.doc.objects.is_empty());
        let r = recipe([0.; 3], [0., 0., 1.], 1.0, 2.0, false, [1., 0., 0.]).unwrap();
        assert_eq!(r["kind"], "revolve");
    }
}
