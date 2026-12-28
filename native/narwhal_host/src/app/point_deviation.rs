//! SPDX-License-Identifier: GPL-3.0-or-later
//! PointDeviation (#1536): the distance from each picked point object to the nearest
//! of the picked curves, surfaces and solids, drawn as hairs while the command runs,
//! with the statistics. The document does not change.
//!
//! Curves are measured on their NURBS form (`pure_core::nearest`), surfaces and solids
//! by the trim-aware exact face query (a point inside a solid is measured to its
//! boundary). Bands and statistics are `pure_core::point_deviation`.
//!
//! OURS: the wording, the three colours and the population standard deviation. Point
//! clouds, control points and meshes are not implemented and are refused by name.
use super::*;
use narwhal_pure_core::point_deviation::{self as pd, Stats};

const NAME: &str = "PointDeviation";
const OPTIONS: [&str; 3] = ["GoodDistance", "BadDistance", "Ignore"];
/// Hair colours of `BAND_GOOD`, `BAND_FAIR` and `BAND_BAD`.
pub(crate) const COLORS: [[f64; 4]; 3] = [
    [0.1, 0.7, 0.2, 1.0],
    [0.95, 0.65, 0.0, 1.0],
    [0.9, 0.1, 0.1, 1.0],
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Points,
    Targets,
    Showing,
}

enum Target {
    Curve(NurbsCurve),
    Faces(std::sync::Arc<[u8]>),
}

#[derive(Default)]
pub(super) struct Session {
    step: Step,
    points: Vec<P3>,
    /// Each point with its closest point on the targets.
    feet: Vec<(P3, P3)>,
    /// Typed `GoodDistance` and `BadDistance` (else 10 and 100 tolerances) and `Ignore`.
    good: Option<f64>,
    bad: Option<f64>,
    ignore: Option<f64>,
    /// The option (in `OPTIONS`) whose value is being typed.
    asking: Option<usize>,
}

impl Session {
    fn limits(&self, tolerance: f64) -> [f64; 3] {
        [
            self.good.unwrap_or(10.0 * tolerance),
            self.bad.unwrap_or(100.0 * tolerance),
            self.ignore.unwrap_or(f64::INFINITY),
        ]
    }

    pub(super) fn picks(&self) -> bool {
        self.step != Step::Showing && self.asking.is_none()
    }

    pub(super) fn options(&self, tolerance: f64) -> Vec<String> {
        if self.asking.is_some() {
            return Vec::new();
        }
        let values = self.limits(tolerance);
        (OPTIONS.into_iter().zip(values))
            .map(|(name, v)| match v.is_finite() {
                true => format!("{name}={}", num(v)),
                false => format!("{name}=None"),
            })
            .collect()
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (self.asking, self.step) {
            (Some(0), _) => "Good distance:",
            (Some(1), _) => "Bad distance:",
            (Some(_), _) => "Ignore distance, or None:",
            (None, Step::Points) => "Select points to measure:",
            (None, Step::Targets) => "Select curves, surfaces or solids to measure to:",
            (None, Step::Showing) => "Point deviation. Press Enter when done:",
        }
    }

    /// False when `value` is no distance (or `None`, for `Ignore`).
    fn set(&mut self, k: usize, value: &str) -> bool {
        let typed = value.trim().parse::<f64>().ok();
        let typed = typed.filter(|v| v.is_finite() && *v >= 0.0);
        if k == 2 && value.trim().eq_ignore_ascii_case("None") {
            self.ignore = None;
            return true;
        }
        let Some(v) = typed else { return false };
        *[&mut self.good, &mut self.bad, &mut self.ignore][k] = Some(v);
        true
    }

    fn summary(&self, tolerance: f64) -> Result<(Vec<u8>, Stats), String> {
        let distances: Vec<f64> = self.feet.iter().map(|(p, q)| dist(*p, *q)).collect();
        let [good, bad, ignore] = self.limits(tolerance);
        pd::summarize(&distances, good, bad, ignore)
            .map_err(|_| "the distances cannot be summarized".into())
    }

    /// The hairs with their colours. Ignored points and points on a target have none.
    fn hairs(&self, tolerance: f64) -> Vec<([f64; 4], [P3; 2])> {
        let Ok((bands, _)) = self.summary(tolerance) else {
            return Vec::new();
        };
        (self.feet.iter().zip(bands))
            .filter(|((p, q), band)| *band != pd::BAND_IGNORED && p != q)
            .map(|((p, q), band)| (COLORS[usize::from(band)], [*p, *q]))
            .collect()
    }

    fn report(&self, tolerance: f64) -> String {
        let s = match self.summary(tolerance) {
            Ok((_, s)) => s,
            Err(e) => return format!("{NAME}: {e}"),
        };
        let all = self.feet.len();
        if s.count == 0 {
            return format!("{NAME}: all points are farther than the Ignore distance");
        }
        let clean = |v: f64| num(if v.abs() < 1e-12 { 0.0 } else { v });
        let ignored = match all - s.count {
            0 => String::new(),
            n => format!(", {n} ignored"),
        };
        format!(
            "{NAME}: {} point{}, minimum {}, maximum {}, mean {}, median {}, standard deviation {}{ignored}",
            s.count,
            if s.count == 1 { "" } else { "s" },
            clean(s.min),
            clean(s.max),
            clean(s.mean),
            clean(s.median),
            clean(s.std_dev),
        )
    }
}

/// The closest point to `p` over all `targets`; the first target wins a tie.
fn closest(targets: &[(String, Target)], p: P3) -> Result<P3, String> {
    let mut best: Option<(f64, P3)> = None;
    for (label, target) in targets {
        let q = match target {
            Target::Curve(c) => {
                let n = nurbs(c).ok_or_else(|| format!("'{label}' cannot be evaluated"))?;
                narwhal_pure_core::nearest::search(&n, p, is_closed(c)).point
            }
            Target::Faces(bytes) => crate::exact::nearest_face_foot(bytes, p)?
                .ok_or_else(|| format!("'{label}' has no face near a point"))?,
        };
        let d = dist(p, q);
        if best.is_none_or(|(b, _)| d < b) {
            best = Some((d, q));
        }
    }
    best.map(|b| b.1).ok_or_else(|| "no targets".into())
}

impl App {
    fn deviation_session(&mut self) -> (&mut Session, f64) {
        let r = self.crv_tool.as_mut().expect("running");
        (&mut r.point_deviation, r.document_tolerance)
    }

    /// The hairs of a running PointDeviation.
    pub(crate) fn point_deviation_hairs(&self) -> Vec<([f64; 4], [P3; 2])> {
        match &self.crv_tool {
            Some(r) if r.kind == Kind::PointDeviation => {
                r.point_deviation.hairs(r.document_tolerance)
            }
            _ => Vec::new(),
        }
    }

    /// The picked points, then the picked targets. A refused object keeps the step.
    pub(super) fn point_deviation_objects(&mut self, ids: &[hd::Id]) -> Changed {
        self.scene.selected.clear();
        match self.deviation_session().0.step {
            Step::Points => {
                let mut points = Vec::new();
                for &id in ids {
                    let Some(Geometry::Point(p)) = self.geometry_of(id) else {
                        let label = self.label_of(id);
                        return self.curve_tool_say(
                            format!("{NAME}: '{label}' is not a point object"),
                            false,
                        );
                    };
                    points.push(p);
                }
                let s = self.deviation_session().0;
                (s.points, s.step) = (points, Step::Targets);
                self.ask_curve_tool();
                quiet()
            }
            Step::Targets => self.point_deviation_measure(ids),
            Step::Showing => quiet(),
        }
    }

    fn point_deviation_measure(&mut self, ids: &[hd::Id]) -> Changed {
        let mut targets = Vec::new();
        for &id in ids {
            let label = self.label_of(id);
            let target = match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => Ok(Target::Curve(c)),
                Some(Geometry::Brep { .. } | Geometry::Solid(_)) => self
                    .exact_shape(id)
                    .map(Target::Faces)
                    .map_err(|e| format!("'{label}': {e}")),
                _ => Err(format!("'{label}' is not a curve, surface or solid")),
            };
            match target {
                Ok(t) => targets.push((label, t)),
                Err(e) => return self.curve_tool_say(format!("{NAME}: {e}"), false),
            }
        }
        let points = std::mem::take(&mut self.deviation_session().0.points);
        let mut feet = Vec::with_capacity(points.len());
        for p in points {
            match closest(&targets, p) {
                Ok(q) => feet.push((p, q)),
                Err(e) => return self.curve_tool_end(format!("{NAME}: {e}"), false),
            }
        }
        let (s, tolerance) = self.deviation_session();
        (s.feet, s.step) = (feet, Step::Showing);
        let report = s.report(tolerance);
        self.curve_tool_say(report, false)
    }

    /// Enter with nothing selected, a typed option value, or any answer while the
    /// hairs are shown.
    pub(super) fn point_deviation_input(&mut self, text: &str) -> Changed {
        let (s, tolerance) = self.deviation_session();
        if let Some(k) = s.asking {
            if !text.is_empty() && !s.set(k, text) {
                return self.curve_tool_say(format!("{} must be a distance", OPTIONS[k]), false);
            }
            s.asking = None;
            let report = (s.step == Step::Showing).then(|| s.report(tolerance));
            return match report {
                Some(report) => self.curve_tool_say(report, false),
                None => {
                    self.ask_curve_tool();
                    quiet()
                }
            };
        }
        let missing = match s.step {
            Step::Points => "no points selected",
            Step::Targets => "no curves, surfaces or solids selected",
            Step::Showing if text.is_empty() => {
                return self.curve_tool_end(String::new(), false);
            }
            Step::Showing => {
                return self.curve_tool_say(format!("Unknown answer \"{text}\""), false)
            }
        };
        self.curve_tool_end(format!("{NAME}: {missing}"), false)
    }

    pub(super) fn point_deviation_option(
        &mut self,
        option: &str,
        value: Option<String>,
    ) -> Changed {
        let Some(k) = OPTIONS.iter().position(|o| *o == option) else {
            return quiet();
        };
        self.deviation_session().0.asking = Some(k);
        match value {
            Some(v) => self.point_deviation_input(&v),
            None => {
                self.ask_curve_tool();
                quiet()
            }
        }
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap()
    }

    /// Draws with `lines` and starts the command; objects are numbered in draw order.
    fn start(lines: &[&str]) -> App {
        let mut a = app();
        for l in lines {
            typed(&mut a, &format!("{l}\n"));
        }
        a.scene.selected.clear();
        typed(&mut a, "PointDeviation\n");
        a
    }

    fn pick(a: &mut App, rows: &[u32]) {
        a.scene.selected = rows.to_vec();
        typed(a, "\n");
    }

    fn feet(a: &App) -> Vec<(P3, P3)> {
        a.crv_tool.as_ref().unwrap().point_deviation.feet.clone()
    }

    /// What the document holds: its objects and Undo steps.
    fn state(a: &App) -> (Vec<crate::document::Object>, usize, usize) {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        (
            a.scene.doc.objects.clone(),
            doc.undo_count(),
            doc.redo_count(),
        )
    }

    const HEIGHTS: [&str; 4] = [
        "Point\n1,1,0",
        "Point\n2,1,1",
        "Point\n3,1,3",
        "Rectangle\n0,0,0\n4,4,0",
    ];

    /// The three heights above a planar surface made from the rectangle.
    fn heights() -> App {
        let mut a = app();
        for l in HEIGHTS {
            typed(&mut a, &format!("{l}\n"));
        }
        a.scene.selected = vec![3];
        a.sync();
        typed(&mut a, "PlanarSrf\n");
        assert_eq!(a.scene.doc.objects.len(), 5, "{}", last(&a));
        assert!(!matches!(
            a.scene.doc.objects[4].geometry,
            Geometry::Curve(_)
        ));
        a.scene.selected.clear();
        a
    }

    /// Acceptance 1 and 3.
    #[test]
    fn point_deviation_heights_above_a_planar_surface() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = heights();
        let before = state(&a);
        typed(&mut a, "PointDeviation\n");
        assert!(a.prompt().starts_with("Select points to measure ("));
        pick(&mut a, &[0, 1, 2]);
        assert!(a.prompt().starts_with("Select curves, surfaces or solids"));
        pick(&mut a, &[4]);
        assert_eq!(
            last(&a),
            "PointDeviation: 3 points, minimum 0, maximum 3, mean 1.333333333, median 1, \
             standard deviation 1.247219129"
        );
        for ((p, q), x) in feet(&a).iter().zip([1.0, 2.0, 3.0]) {
            assert!(dist(*p, [x, 1.0, p[2]]) < 1e-9 && dist(*q, [x, 1.0, 0.0]) < 1e-9);
        }
        // The point on the surface has no hair. The tolerance is 0.01, so by default a
        // distance of 1 is at BadDistance (fair) and 3 is beyond it.
        let hairs = a.point_deviation_hairs();
        assert_eq!(hairs.len(), 2);
        assert_eq!([hairs[0].0, hairs[1].0], [COLORS[1], COLORS[2]]);
        a.sync();
        assert!(!a.hud.marks.hairs.is_empty());
        assert_eq!(state(&a), before);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none() && a.point_deviation_hairs().is_empty());
        a.sync();
        assert!(a.hud.marks.hairs.is_empty());
        assert_eq!(state(&a), before);
    }

    /// Acceptance 2: the radial distance to the circle itself, not to a chord.
    #[test]
    fn point_deviation_around_a_circle_is_exactly_radial() {
        let at: Vec<P3> = [0.1, 1.0, 2.3, 4.0, 5.9]
            .map(|t: f64| [7.0 * t.cos(), 7.0 * t.sin(), 0.0])
            .into();
        let mut a = app();
        for p in &at {
            typed(&mut a, &format!("Point\n{},{},0\n", p[0], p[1]));
        }
        typed(&mut a, "Circle\n0,0,0\n5\n");
        a.scene.selected = vec![0, 1, 2, 3, 4];
        a.sync();
        typed(&mut a, "PointDeviation\n");
        pick(&mut a, &[5]);
        assert_eq!(
            last(&a),
            "PointDeviation: 5 points, minimum 2, maximum 2, mean 2, median 2, \
             standard deviation 0"
        );
        assert!(feet(&a)
            .iter()
            .all(|(p, q)| (dist(*p, *q) - 2.0).abs() < 1e-12));
    }

    /// The nearest target of several, a point inside a solid, the colour bands,
    /// `Ignore`, and the options.
    #[test]
    fn point_deviation_nearest_target_bands_and_options() {
        let mut a = start(&[
            "Point\n5,5,9",
            "Point\n5,5,13",
            "Point\n20,0,1",
            "Box\n0,0,0\n10,10,0\n10",
            "Line\n15,0,0\n25,0,0",
        ]);
        pick(&mut a, &[0, 1, 2]);
        typed(&mut a, "GoodDistance=1\nBadDistance\n");
        assert_eq!(a.prompt(), "Bad distance:");
        typed(&mut a, "far\n");
        assert_eq!(last(&a), "BadDistance must be a distance");
        typed(&mut a, "2\n");
        pick(&mut a, &[3, 4]);
        assert!(last(&a)
            .starts_with("PointDeviation: 3 points, minimum 1, maximum 3, mean 1.666666667"));
        let colors = |a: &App| {
            a.point_deviation_hairs()
                .iter()
                .map(|h| h.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(colors(&a), [COLORS[0], COLORS[2], COLORS[0]]);
        typed(&mut a, "GoodDistance=0.5\n");
        typed(&mut a, "BadDistance=3\n");
        assert_eq!(colors(&a), [COLORS[1]; 3]);
        typed(&mut a, "Ignore=2\n");
        assert!(
            last(&a).ends_with("standard deviation 0, 1 ignored"),
            "{}",
            last(&a)
        );
        assert_eq!(colors(&a).len(), 2);
        typed(&mut a, "Ignore=0\n");
        assert_eq!(
            last(&a),
            "PointDeviation: all points are farther than the Ignore distance"
        );
        typed(&mut a, "Ignore=None\n");
        assert_eq!(colors(&a).len(), 3);
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none() && a.point_deviation_hairs().is_empty());
    }

    /// Refusals by name, and Enter with nothing selected.
    #[test]
    fn point_deviation_refusals() {
        let lines = [
            "Point\n0,0,0",
            "Line\n0,5,0\n5,5,0",
            "MeshBox\n0,0,0\n2,3,0\n4\n1\n1\n1",
        ];
        let mut a = start(&lines);
        let before = state(&a);
        pick(&mut a, &[0, 1]);
        assert!(last(&a).ends_with("is not a point object"), "{}", last(&a));
        assert!(a.prompt().starts_with("Select points"));
        pick(&mut a, &[0]);
        for row in [0, 2] {
            pick(&mut a, &[row]);
            assert!(
                last(&a).ends_with("is not a curve, surface or solid"),
                "{}",
                last(&a)
            );
        }
        pick(&mut a, &[]);
        assert_eq!(
            last(&a),
            "PointDeviation: no curves, surfaces or solids selected"
        );
        assert!(a.crv_tool.is_none());
        typed(&mut a, "PointDeviation\n");
        pick(&mut a, &[]);
        assert_eq!(last(&a), "PointDeviation: no points selected");
        assert!(a.crv_tool.is_none());
        assert_eq!(state(&a), before);
    }
}
