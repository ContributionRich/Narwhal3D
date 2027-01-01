// SPDX-License-Identifier: GPL-3.0-or-later
//! CSec (#1869): cross-section curves through profile curves. A child module of `curves1`
//! sharing its running-tool state.
//!
//! The profiles are selected in order, then section lines are picked by their start and end.
//! A line cuts every profile along the construction plane's Z axis, between its two ends, as
//! `Section` does; the section is the exact cubic interpolated through the exact crossings,
//! in the profiles' order. Enter adds every section as ONE Undo step; Esc adds nothing.
//!
//! OURS: three or more crossings that are not on one straight line give a closed section,
//! anything else an open one (the command has no options). A profile in the cutting plane is
//! met where it meets the section line itself. A line that misses a profile, or meets one at
//! more than one place, adds nothing and says why; the next line can be picked.
use super::*;
use narwhal_pure_core::symmetry::{crossings, Plane, Refused};

const NAME: &str = "CSec";

#[derive(Clone, Default)]
pub(super) struct Session {
    /// The profiles' names and curves, in the order they were selected.
    profiles: Vec<(String, NurbsCurve)>,
    sections: Vec<Section>,
}

#[derive(Clone)]
struct Section {
    curve: NurbsCurve,
    closed: bool,
}

impl Session {
    pub(super) fn wants_points(&self) -> bool {
        !self.profiles.is_empty()
    }

    pub(super) fn prompt(&self, started: bool) -> &'static str {
        match (self.wants_points(), started, self.sections.is_empty()) {
            (false, ..) => "Select profile curves in order. Press Enter when done:",
            (_, true, _) => "End of section line:",
            (_, _, true) => "Start of section line:",
            _ => "Start of section line. Press Enter when done:",
        }
    }

    /// The sections made so far, and the line from its start to the cursor.
    pub(super) fn wires(&self, start: Option<P3>, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let mut out: Vec<Vec<P3>> = (self.sections.iter())
            .map(|s| crate::tess::sample_curve(&s.curve, 0.0))
            .collect();
        out.extend(start.zip(cursor).map(|(a, b)| vec![a, b]));
        out
    }
}

fn away(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot3(d, d).sqrt()
}
fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A section line from `a` to `b`: the plane through it along the construction plane's Z
/// axis, and the one through it square to that.
struct Cut {
    a: P3,
    u: P3,
    length: f64,
    along_z: Plane,
    across: Plane,
}

impl Cut {
    fn new(a: P3, b: P3, z: P3) -> Option<Self> {
        let length = away(b, a);
        let u = sub(b, a).map(|x| x / length);
        let n = [
            u[1] * z[2] - u[2] * z[1],
            u[2] * z[0] - u[0] * z[2],
            u[0] * z[1] - u[1] * z[0],
        ];
        Some(Self {
            a,
            u,
            length,
            along_z: Plane::through(a, b, z)?,
            across: Plane::through(a, b, n)?,
        })
    }

    /// Where the profile is met, each place once; `Err` when it runs along the line.
    fn meets(&self, c: &NurbsCurve, tolerance: f64) -> Result<Vec<P3>, String> {
        let on = |plane: &Plane| crossings(c.order, &c.knots, &c.cvs, c.rational, plane);
        let along = |p: P3| dot3(sub(p, self.a), self.u);
        let (ts, in_plane) = match on(&self.along_z) {
            Err(Refused::InPlane) => (on(&self.across), true),
            ts => (ts, false),
        };
        let ts = ts.map_err(|e| match e {
            Refused::InPlane => "runs along the section line".to_string(),
            _ => "is not a valid curve".to_string(),
        })?;
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or("is not a valid curve")?;
        let mut out: Vec<P3> = Vec::new();
        for p in ts.into_iter().map(|t| n.point(t)) {
            let s = along(p);
            let on_line = [0, 1, 2].map(|k| self.a[k] + s * self.u[k]);
            if s < -tolerance
                || s > self.length + tolerance
                || (in_plane && away(p, on_line) > tolerance)
                || out.iter().any(|q| away(*q, p) <= tolerance)
            {
                continue;
            }
            out.push(p);
        }
        Ok(out)
    }
}

/// All the points are within `tolerance` of the line through the two that are farthest from
/// each other (nearly).
fn straight(points: &[P3], tolerance: f64) -> bool {
    let farthest = |from: P3| {
        (points.iter().copied())
            .max_by(|p, q| away(*p, from).total_cmp(&away(*q, from)))
            .expect("points")
    };
    let a = farthest(points[0]);
    let b = farthest(a);
    let l = away(b, a);
    let u = sub(b, a).map(|x| x / l);
    (points.iter()).all(|p| {
        let s = dot3(sub(*p, a), u);
        away(*p, [0, 1, 2].map(|k| a[k] + s * u[k])) <= tolerance
    })
}

/// The section of `profiles` at `cut`.
fn section(
    profiles: &[(String, NurbsCurve)],
    cut: &Cut,
    tolerance: f64,
) -> Result<Section, String> {
    let (mut points, mut why) = (Vec::new(), Vec::new());
    for (name, c) in profiles {
        match cut.meets(c, tolerance) {
            Ok(p) => match p[..] {
                [] => why.push(format!("the line misses '{name}'")),
                [p] => points.push(p),
                _ => why.push(format!(
                    "the line meets '{name}' at {} places; choosing one of them is not \
                     implemented yet",
                    p.len()
                )),
            },
            Err(e) => why.push(format!("'{name}' {e}")),
        }
    }
    if !why.is_empty() {
        return Err(why.join("; "));
    }
    let n = points.len();
    if let Some(k) = (0..n).find(|&k| away(points[k], points[(k + 1) % n]) <= tolerance) {
        return Err(format!(
            "'{}' and '{}' meet the line at the same place",
            profiles[k].0,
            profiles[(k + 1) % n].0
        ));
    }
    let closed = !straight(&points, tolerance);
    let curve = super::super::curves3::interpolated(&points, closed)?;
    Ok(Section { curve, closed })
}

impl App {
    /// The object step: every profile must be a curve, and there must be two.
    pub(super) fn csec_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let mut profiles = Vec::new();
        for &id in ids {
            let name = self.label_of(id);
            let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
                return self.curve_tool_say(
                    format!("{NAME}: '{name}' is not a curve; select profile curves"),
                    false,
                );
            };
            profiles.push((name, c));
        }
        if profiles.len() < 2 {
            return self
                .curve_tool_say(format!("{NAME}: select at least two profile curves"), false);
        }
        self.scene.selected.clear();
        self.crv_tool.as_mut().expect("running").csec.profiles = profiles;
        self.ask_curve_tool();
        quiet()
    }

    /// The start, then the end of a section line.
    pub(super) fn csec_point(&mut self, q: P3) -> Changed {
        let z = self.scene.camera().cplane[3];
        let tolerance = self.model_tolerance();
        let r = self.crv_tool.as_mut().expect("running");
        let Some(a) = r.points.first().copied() else {
            r.points.push(q);
            self.ask_curve_tool();
            return quiet();
        };
        let Some(cut) = Cut::new(a, q, z) else {
            return self.curve_tool_say(
                format!(
                    "{NAME}: the section line must not end on its start or run along the \
                     CPlane Z axis; pick another end"
                ),
                false,
            );
        };
        r.points.clear();
        match section(&r.csec.profiles, &cut, tolerance) {
            Ok(s) => {
                r.csec.sections.push(s);
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_say(format!("{NAME}: no section added: {e}"), false),
        }
    }

    /// Enter: every section as ONE Undo step.
    pub(super) fn csec_finish(&mut self) -> Changed {
        let sections = std::mem::take(&mut self.crv_tool.as_mut().expect("running").csec.sections);
        let n = sections.len();
        if n == 0 {
            return self.curve_tool_end(format!("{NAME}: no sections; nothing added"), false);
        }
        let closed = sections.iter().filter(|s| s.closed).count();
        let curves = sections.into_iter().map(|s| Geometry::Curve(s.curve));
        match self.add_named(NAME, curves.collect(), vec![None; n]) {
            Ok(_) => self.curve_tool_end(
                format!(
                    "{NAME}: {n} section curve{} added ({closed} closed, {} open)",
                    if n == 1 { "" } else { "s" },
                    n - closed
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}"), false),
        }
    }
}

#[cfg(test)]
#[path = "csec_tests.rs"]
mod tests;
