//! SPDX-License-Identifier: GPL-3.0-or-later
//! PointGrid (#1295): a rectangular grid (or 3-D matrix) of points, as ONE point cloud.
//!
//! MEASURED (help): draw a base rectangle; XPointCount, YPointCount and ZPointCount set
//! the number of points along each direction. The rectangle lies on the active
//! construction plane (through its first corner) and the grid follows that plane's axes.
//! MEASURED (help Steps): "A point cloud object is created with points placed in a
//! rectangular array" -- one point cloud object, not separate points.
//!
//! OURS: the counts start at 10, 10 and 1; with ZPointCount above 1 a height is asked (a number
//! or a point) and the layers span it; a count of 1 puts the points at the first corner
//! along that direction; a direction with more than one point must have a size; more than
//! [`MAX_POINTS`] points are refused; the wording. The cloud is one Undo step.
use super::*;

/// OURS: the largest grid made at once.
pub(super) const MAX_POINTS: usize = 1_000_000;

#[derive(Clone, Debug)]
pub(super) struct Session {
    /// XPointCount, YPointCount and ZPointCount.
    counts: [usize; 3],
    /// The corners of the base rectangle.
    points: Vec<P3>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            counts: [10, 10, 1],
            points: Vec::new(),
        }
    }
}

const NAMES: [&str; 3] = ["XPointCount", "YPointCount", "ZPointCount"];

fn over(p: P3, a: P3, axis: P3) -> f64 {
    let d = sub(p, a);
    d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2]
}

/// The grid's points: `counts` along the axes from `a`, spanning `size` (a count of one
/// stays at `a` along that direction).
pub(super) fn grid(a: P3, axes: [P3; 3], size: [f64; 3], counts: [usize; 3]) -> Vec<P3> {
    let step = |k: usize| {
        if counts[k] > 1 {
            size[k] / (counts[k] - 1) as f64
        } else {
            0.0
        }
    };
    let s = [step(0), step(1), step(2)];
    let mut out = Vec::with_capacity(counts.iter().product());
    for k in 0..counts[2] {
        for j in 0..counts[1] {
            for i in 0..counts[0] {
                let (u, v, w) = (s[0] * i as f64, s[1] * j as f64, s[2] * k as f64);
                out.push(
                    [0, 1, 2].map(|c| a[c] + axes[0][c] * u + axes[1][c] * v + axes[2][c] * w),
                );
            }
        }
    }
    out
}

impl Session {
    fn asks_height(&self) -> bool {
        self.points.len() == 2
    }

    pub(super) fn options(&self) -> Vec<String> {
        if self.asks_height() {
            return Vec::new();
        }
        (0..3)
            .map(|k| format!("{}={}", NAMES[k], self.counts[k]))
            .collect()
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self.points.len() {
            0 => "First corner of rectangle:",
            1 => "Other corner:",
            _ => "Height:",
        }
    }

    pub(super) fn wires(&self, cursor: Option<P3>, axes: [P3; 3]) -> Vec<Vec<P3>> {
        let (Some(&a), Some(q)) = (self.points.first(), cursor) else {
            return Vec::new();
        };
        let b = self.points.get(1).copied().unwrap_or(q);
        let (u, v) = (over(b, a, axes[0]), over(b, a, axes[1]));
        let at = |u: f64, v: f64| [0, 1, 2].map(|c| a[c] + axes[0][c] * u + axes[1][c] * v);
        vec![vec![a, at(u, 0.0), at(u, v), at(0.0, v), a]]
    }
}

impl App {
    fn point_grid_axes(&self) -> [P3; 3] {
        let [_, x, y, z] = self.scene.camera().cplane;
        [x, y, z]
    }

    pub(super) fn point_grid_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let Some(k) = NAMES.iter().position(|n| n.eq_ignore_ascii_case(opt)) else {
            return quiet();
        };
        let Some(v) = value else {
            let now = self.crv_tool.as_ref().expect("running").point_grid.counts[k];
            return self.curve_tool_say(
                format!("{} is {now}; type {}=<count>", NAMES[k], NAMES[k]),
                false,
            );
        };
        match v.trim().parse::<i64>() {
            Ok(n) if n >= 1 => {
                self.crv_tool.as_mut().expect("running").point_grid.counts[k] = n as usize;
                self.sync();
                quiet()
            }
            _ => self.curve_tool_say(
                format!(
                    "PointGrid: {} must be a whole number of 1 or more, not \"{v}\"",
                    NAMES[k]
                ),
                false,
            ),
        }
    }

    pub(super) fn point_grid_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let s = &self.crv_tool.as_ref().expect("running").point_grid;
        if let (true, Ok(h)) = (s.asks_height(), text.parse::<f64>()) {
            return self.point_grid_run(h);
        }
        match typed_point(text) {
            Some(q) => self.point_grid_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    pub(super) fn point_grid_point(&mut self, q: P3) -> Changed {
        let axes = self.point_grid_axes();
        let s = &mut self.crv_tool.as_mut().expect("running").point_grid;
        if s.asks_height() {
            let h = over(q, s.points[0], axes[2]);
            return self.point_grid_run(h);
        }
        if let Some(&a) = s.points.first() {
            for (k, what) in [(0, "width"), (1, "length")] {
                if s.counts[k] > 1 && over(q, a, axes[k]).abs() <= 1e-12 {
                    let msg = format!("PointGrid: the rectangle has no {what}");
                    return self.curve_tool_say(msg, false);
                }
            }
        }
        s.points.push(q);
        if s.points.len() == 2 && s.counts[2] == 1 {
            return self.point_grid_run(0.0);
        }
        self.sync();
        quiet()
    }

    fn point_grid_run(&mut self, height: f64) -> Changed {
        let axes = self.point_grid_axes();
        let s = self.crv_tool.as_ref().expect("running").point_grid.clone();
        if s.counts[2] > 1 && !(height.is_finite() && height.abs() > 1e-12) {
            return self.curve_tool_say("PointGrid: the height must not be zero".into(), false);
        }
        let total = s.counts.iter().try_fold(1usize, |t, &n| t.checked_mul(n));
        if total.is_none_or(|t| t > MAX_POINTS) {
            let msg = format!("PointGrid: more than {MAX_POINTS} points; use smaller counts");
            return self.curve_tool_end(msg, false);
        }
        let (a, b) = (s.points[0], s.points[1]);
        let size = [over(b, a, axes[0]), over(b, a, axes[1]), height];
        let pts = grid(a, axes, size, s.counts);
        let n = pts.len();
        match self.add_named("PointCloud", vec![Geometry::Points(pts)], vec![None]) {
            Ok(_) => self.curve_tool_end(
                format!("PointGrid: added 1 point cloud of {n} points"),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("PointGrid: {e}"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    /// The points of the document's point clouds; no separate point objects exist.
    fn points(a: &App) -> Vec<P3> {
        assert!(
            !a.scene
                .doc
                .objects
                .iter()
                .any(|o| matches!(o.geometry, Geometry::Point(_))),
            "PointGrid makes no separate point objects"
        );
        a.scene
            .doc
            .objects
            .iter()
            .flat_map(|o| match &o.geometry {
                Geometry::Points(p) => p.clone(),
                _ => Vec::new(),
            })
            .collect()
    }
    fn clouds(a: &App) -> usize {
        a.scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Points(_)))
            .count()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn said(a: &App, s: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(s))
    }

    /// Counts 3, 4, 5 over a 2 x 3 rectangle 4 high: 60 points at spacing 1, 1, 1; one
    /// Undo removes them all.
    #[test]
    fn point_grid_counts_and_spacing_in_one_undo() {
        let mut a = app();
        let n = undos(&a);
        typed(&mut a, "PointGrid\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "First corner of rectangle ( XPointCount=10  YPointCount=10  ZPointCount=1 ):"
        );
        typed(
            &mut a,
            "XPointCount=3\nYPointCount=4\nZPointCount=5\n0,0,0\n2,3,0\n4\n",
        );
        let p = points(&a);
        assert_eq!(p.len(), 60, "{:?}", a.hud.cmd.transcript());
        assert_eq!(clouds(&a), 1, "one point cloud object");
        assert!(said(&a, "PointGrid: added 1 point cloud of 60 points"));
        assert_eq!(undos(&a), n + 1);
        for (i, j, k) in [(0, 0, 0), (2, 3, 4), (1, 2, 3)] {
            let want = [f64::from(i), f64::from(j), f64::from(k)];
            assert!(
                p.iter()
                    .any(|q| (0..3).all(|c| (q[c] - want[c]).abs() < 1e-12)),
                "{want:?}"
            );
        }
        assert!(p
            .iter()
            .all(|q| (0..3).all(|c| (q[c] - q[c].round()).abs() < 1e-12)));
        typed(&mut a, "Undo\n");
        assert!(points(&a).is_empty(), "one Undo removes every point");
    }

    /// A zero or negative count, and a rectangle or height of no size, are refused.
    #[test]
    fn point_grid_refuses_zero_counts_and_no_size() {
        let mut a = app();
        for bad in ["XPointCount=0", "YPointCount=-2", "ZPointCount=1.5"] {
            typed(&mut a, &format!("PointGrid\n{bad}\n"));
            assert!(said(&a, "must be a whole number of 1 or more"), "{bad}");
            typed(&mut a, "\n");
        }
        typed(&mut a, "PointGrid\n0,0,0\n0,3,0\n");
        assert!(said(&a, "PointGrid: the rectangle has no width"));
        typed(&mut a, "2,3,0\n");
        assert_eq!(points(&a).len(), 100);
        typed(&mut a, "PointGrid\nZPointCount=2\n0,0,0\n1,1,0\n0\n");
        assert!(said(&a, "PointGrid: the height must not be zero"));
        assert_eq!(points(&a).len(), 100);
    }

    /// The grid follows the active CPlane: turned 90 degrees about Z, X runs along world Y.
    #[test]
    fn point_grid_follows_the_cplane() {
        let mut a = app();
        a.scene.camera_mut().cplane =
            [[0.0; 3], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        typed(
            &mut a,
            "PointGrid\nXPointCount=3\nYPointCount=2\n0,0,0\n0,4,0\n",
        );
        assert!(
            said(&a, "the rectangle has no length"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "-1,4,0\n");
        let p = points(&a);
        assert_eq!(p.len(), 6);
        for want in [[0.0, 2.0, 0.0], [-1.0, 4.0, 0.0], [-1.0, 0.0, 0.0]] {
            assert!(
                p.iter()
                    .any(|q| (0..3).all(|c| (q[c] - want[c]).abs() < 1e-12)),
                "{want:?} in {p:?}"
            );
        }
    }
}
