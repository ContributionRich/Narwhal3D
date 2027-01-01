// SPDX-License-Identifier: GPL-3.0-or-later
//! Connect: two curves extended or trimmed at their picked ends so they meet, run with
//! the curve tools (`curves1`). Surfaces are ConnectSrf's (`srf_edges`).
//!
//! Each picked end is carried along its end tangent to the point where the two tangent
//! lines cross. An end short of that point is extended by an exact straight segment (a
//! polyline's last segment just grows); an end past it is trimmed back exactly when the
//! curve is straight there. Every piece keeps its own exact NURBS; nothing is sampled.
//!
//! OURS (reported): prompts. Options: Join (Yes/No) is implemented; ExtendArcsBy=Arc,
//! ExtendOtherCurvesBy=Smooth and SubCrv say "not implemented yet", as does trimming a
//! curved end back; ends whose tangent lines do not cross are refused by name. One Undo
//! step per run.
use super::effects_curves::{cut, join_all, joined, Made};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::{search, Nurbs};

/// Connect's picks and options so far.
#[derive(Clone, Debug, Default)]
pub(super) struct Connect {
    /// A curve named but its end not yet given (typed input).
    pub(super) chosen: Option<hd::Id>,
    /// (curve, end: 0 start / 1 end) per pick.
    pub(super) picks: Vec<(hd::Id, usize)>,
    /// Join=Yes: the two results become one curve.
    pub(super) join: bool,
}

impl Connect {
    pub(super) fn prompt(&self) -> &'static str {
        match (self.chosen, self.picks.len()) {
            (Some(_), _) => "Point near the end to connect:",
            (None, 0) => "Select first curve near the end to connect:",
            _ => "Select second curve near the end to connect:",
        }
    }

    pub(super) fn shown(&self) -> Vec<String> {
        vec![
            format!("Join={}", if self.join { "Yes" } else { "No" }),
            "ExtendArcsBy=Line".into(),
            "ExtendOtherCurvesBy=Line".into(),
            "SubCrv".into(),
        ]
    }

    pub(super) fn set(&mut self, opt: &str, value: Option<&str>) -> Result<(), String> {
        let v = value.map(str::to_ascii_lowercase);
        match (opt.to_ascii_lowercase().as_str(), v.as_deref()) {
            ("join", Some("yes")) => self.join = true,
            ("join", Some("no")) => self.join = false,
            ("join", None) => self.join = !self.join,
            ("join", _) => return Err("Join must be Yes or No".into()),
            ("extendarcsby", Some("line")) | ("extendothercurvesby", Some("line")) => {}
            ("extendarcsby", _) => {
                return Err("ExtendArcsBy=Arc is not implemented yet (only Line)".into())
            }
            ("extendothercurvesby", _) => {
                return Err("ExtendOtherCurvesBy=Smooth is not implemented yet (only Line)".into())
            }
            ("subcrv", _) => return Err("SubCrv is not implemented yet".into()),
            _ => return Err(format!("unknown option {opt}")),
        }
        Ok(())
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn along(p: P3, d: P3, s: f64) -> P3 {
    [p[0] + s * d[0], p[1] + s * d[1], p[2] + s * d[2]]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn cv(c: &NurbsCurve, k: usize) -> P3 {
    let h = &c.cvs[4 * k..4 * k + 4];
    [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
}

/// A picked end: (parameter, point, unit outward tangent).
fn end_of(c: &NurbsCurve, end: usize) -> Result<(f64, P3, P3), String> {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or("not a valid curve")?;
    let (t0, t1) = n.domain();
    let t = if end == 0 { t0 } else { t1 };
    let [p, d] = n.point_and_tangent(t);
    let l = len(d);
    if l.is_nan() || l <= 1e-300 {
        return Err("the curve has no direction at its picked end".into());
    }
    let s = if end == 0 { -1.0 / l } else { 1.0 / l };
    Ok((t, p, d.map(|v| v * s)))
}

/// Where the tangent lines `pa + s da` and `pb + s db` cross: (point, sa, sb).
fn meet(pa: P3, da: P3, pb: P3, db: P3, tol: f64) -> Result<(P3, f64, f64), &'static str> {
    let w = sub(pa, pb);
    let (b, d, e) = (dot(da, db), dot(da, w), dot(db, w));
    let den = 1.0 - b * b;
    if den < 1e-12 {
        return Err("the picked ends point along parallel lines and never meet");
    }
    let sa = (b * e - d) / den;
    let sb = (e - b * d) / den;
    let (xa, xb) = (along(pa, da, sa), along(pb, db, sb));
    if len(sub(xa, xb)) > tol {
        return Err(
            "the picked ends' extensions pass each other without meeting (not in one plane)",
        );
    }
    Ok((xa, sa, sb))
}

fn line(a: P3, b: P3) -> NurbsCurve {
    NurbsCurve {
        order: 2,
        knots: vec![0.0, len(sub(b, a))],
        cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        rational: false,
    }
}

/// `c` with the control point at its picked end moved to `x` (degree 1: exact).
fn moved_end(c: &NurbsCurve, end: usize, x: P3) -> NurbsCurve {
    let mut m = c.clone();
    let k = if end == 0 { 0 } else { c.cvs.len() / 4 - 1 };
    let w = m.cvs[4 * k + 3];
    m.cvs[4 * k..4 * k + 3].copy_from_slice(&[x[0] * w, x[1] * w, x[2] * w]);
    m
}

/// Every control point on one line within `tol`.
fn straight(c: &NurbsCurve, tol: f64) -> bool {
    let n = c.cvs.len() / 4;
    let (a, b) = (cv(c, 0), cv(c, n - 1));
    let d = sub(b, a);
    let l = len(d);
    l > tol
        && (0..n).all(|k| {
            let w = sub(cv(c, k), a);
            let t = dot(w, d) / (l * l);
            len(sub(w, d.map(|v| v * t))) <= tol
        })
}

/// One curve carried to `x` at its picked end: its pieces in order, start to end.
/// `s` is the signed distance along the outward tangent from the end to `x`.
pub(super) fn connected(
    c: &NurbsCurve,
    end: usize,
    x: P3,
    s: f64,
    tol: f64,
) -> Result<Vec<NurbsCurve>, String> {
    let (_, p, _) = end_of(c, end)?;
    if s.abs() <= tol {
        return Ok(vec![c.clone()]);
    }
    let n = c.cvs.len() / 4;
    if s > 0.0 {
        if c.order == 2 {
            return Ok(vec![moved_end(c, end, x)]);
        }
        return Ok(if end == 0 {
            vec![line(x, p), c.clone()]
        } else {
            vec![c.clone(), line(p, x)]
        });
    }
    // trim back: only along a straight run ending at the picked end
    if c.order == 2 {
        let inner = cv(c, if end == 0 { 1 } else { n - 2 });
        if -s < len(sub(inner, p)) - tol {
            return Ok(vec![moved_end(c, end, x)]);
        }
        return Err("the meeting point lies past the curve's last straight segment".into());
    }
    if !straight(c, tol) {
        return Err(
            "trimming a curved end back to the meeting point is not implemented yet".into(),
        );
    }
    let nc = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or("not a valid curve")?;
    let (t0, t1) = nc.domain();
    let hit = search(&nc, x, false);
    if hit.distance > tol || hit.at_end {
        return Err("the meeting point lies past the curve's other end".into());
    }
    Ok(vec![if end == 0 {
        cut(c, hit.t, t1)?
    } else {
        cut(c, t0, hit.t)?
    }])
}

impl App {
    fn connect_say(&mut self, why: &str) -> Changed {
        self.curve_tool_say(format!("Connect: {why}"), false)
    }

    fn connect_curve(&self, id: hd::Id) -> Result<NurbsCurve, String> {
        let label = self.label_of(id);
        if self.scene.doc.locked.contains(&id.0) {
            return Err(format!("'{label}' is locked"));
        }
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => Ok(c),
            None => Err(format!("No object named '{label}'")),
            _ => Err(format!(
                "'{label}' is not a curve; surfaces are connected with ConnectSrf"
            )),
        }
    }

    /// Connect: curve `id` chosen by name (its end comes next as a point).
    pub(super) fn connect_object(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = ids else {
            return self.connect_say("select one curve at a time");
        };
        if let Err(e) = self.connect_curve(*id) {
            return self.connect_say(&e);
        }
        self.scene.selected.clear();
        self.crv_tool.as_mut().expect("running").connect.chosen = Some(*id);
        self.ask_curve_tool();
        super::exactcmds::quiet()
    }

    fn connect_end(&mut self, id: hd::Id, away: impl Fn(P3) -> f64) -> Changed {
        let c = match self.connect_curve(id) {
            Ok(c) => c,
            Err(e) => return self.connect_say(&e),
        };
        let n = c.cvs.len() / 4;
        let end = usize::from(away(cv(&c, n - 1)) < away(cv(&c, 0)));
        let r = self.crv_tool.as_mut().expect("running");
        r.connect.chosen = None;
        if r.connect.picks.first().is_some_and(|p| p.0 == id) {
            return self.connect_say("pick the OTHER curve");
        }
        r.connect.picks.push((id, end));
        if r.connect.picks.len() == 2 {
            let (picks, join, tol) = (
                r.connect.picks.clone(),
                r.connect.join,
                r.document_tolerance,
            );
            return self.connect_run(&picks, join, tol);
        }
        self.ask_curve_tool();
        super::exactcmds::quiet()
    }

    pub(super) fn connect_click(&mut self, x: f64, y: f64) -> Changed {
        let chosen = self.crv_tool.as_ref().and_then(|r| r.connect.chosen);
        let picked = || {
            let k = self.pick_object(x, y)?;
            Some(hd::Id(self.scene.doc.objects[k as usize].id))
        };
        let (Some(id), Some(cam)) = (chosen.or_else(picked), self.view_camera(x, y).copied())
        else {
            return Changed::default();
        };
        self.connect_end(id, |p| match crate::snap::project(&cam, p) {
            Some(q) => (q.0 - x).hypot(q.1 - y),
            None => f64::INFINITY,
        })
    }

    pub(super) fn connect_point(&mut self, q: P3) -> Changed {
        let Some(id) = self.crv_tool.as_ref().and_then(|r| r.connect.chosen) else {
            return super::exactcmds::quiet();
        };
        self.connect_end(id, |p| len(sub(p, q)))
    }

    fn connect_run(&mut self, picks: &[(hd::Id, usize)], join: bool, tol: f64) -> Changed {
        let [(a, ea), (b, eb)] = [picks[0], picks[1]];
        let made = (|| -> Result<Vec<Made>, String> {
            let (ca, cb) = (self.connect_curve(a)?, self.connect_curve(b)?);
            let (_, pa, da) = end_of(&ca, ea)?;
            let (_, pb, db) = end_of(&cb, eb)?;
            let (x, sa, sb) = meet(pa, da, pb, db, tol)?;
            let ra = connected(&ca, ea, x, sa, tol)?;
            let rb = connected(&cb, eb, x, sb, tol)?;
            if join {
                let all: Vec<NurbsCurve> = ra.into_iter().chain(rb).collect();
                let j = join_all(&all, tol)?.ok_or("the connected curves did not join")?;
                return Ok(vec![Made::from_joined(j)]);
            }
            Ok(vec![joined(&ra)?, joined(&rb)?])
        })();
        let made = match made {
            Ok(m) => m,
            Err(e) => return self.curve_tool_end(format!("Connect: {e}; nothing changed"), false),
        };
        let [Some(name_a), Some(name_b)] = [self.display_name(a), self.display_name(b)] else {
            return self.curve_tool_end("Connect: the curves are gone".into(), false);
        };
        let layer = self.layer_id_of(a);
        match self.commit_exact("Connect", &[name_a, name_b], made, layer, Vec::new()) {
            Ok(names) => self.curve_tool_end(
                format!("Connect: the curves meet ({})", names.join(", ")),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("Connect: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn with(curves: Vec<NurbsCurve>) -> (App, Vec<String>) {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        a.ensure_authority().unwrap();
        for c in curves {
            a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        }
        a.scene.rebuild();
        a.scene.selected.clear();
        let ids = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        (a, ids)
    }

    /// Every curve in the document: (start, end), rounded to 1e-9.
    fn ends(a: &App) -> Vec<(P3, P3)> {
        let r = |p: P3| p.map(|v| (v * 1e9).round() / 1e9 + 0.0);
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some((r(cv(c, 0)), r(cv(c, c.cvs.len() / 4 - 1)))),
                _ => None,
            })
            .collect()
    }

    fn quarter_arc() -> NurbsCurve {
        // (1,0) -> (0,1) about the origin: exact rational degree 2
        let w = std::f64::consts::FRAC_1_SQRT_2;
        NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![1., 0., 0., 1., w, w, 0., w, 0., 1., 0., 1.],
            rational: true,
        }
    }

    #[test]
    fn connect_extends_two_lines_to_their_corner_in_one_undo() {
        let (mut a, ids) = with(vec![
            line([0., 0., 0.], [4., 0., 0.]),
            line([5., 1., 0.], [5., 5., 0.]),
        ]);
        let n = steps(&a);
        typed(&mut a, "Connect\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select first curve near the end to connect ( Join=No  ExtendArcsBy=Line  \
             ExtendOtherCurvesBy=Line  SubCrv ):"
        );
        typed(
            &mut a,
            &format!("{}\n3.9,0,0\n{}\n5,1.2,0\n", ids[0], ids[1]),
        );
        assert!(a.crv_tool.is_none(), "{}", last(&a));
        assert!(
            last(&a).starts_with("Connect: the curves meet"),
            "{}",
            last(&a)
        );
        assert_eq!(steps(&a), n + 1, "one Undo step for both");
        let got = ends(&a);
        assert!(got.contains(&([0., 0., 0.], [5., 0., 0.])), "{got:?}");
        assert!(got.contains(&([5., 0., 0.], [5., 5., 0.])), "{got:?}");
        typed(&mut a, "Undo\n");
        let got = ends(&a);
        assert!(got.contains(&([0., 0., 0.], [4., 0., 0.])), "{got:?}");
    }

    #[test]
    fn connect_trims_an_overshooting_line_and_joins_on_request() {
        let (mut a, ids) = with(vec![
            line([0., 0., 0.], [7., 0., 0.]),
            line([5., 1., 0.], [5., 5., 0.]),
        ]);
        typed(
            &mut a,
            &format!(
                "Connect\nJoin=Yes\n{}\n6.9,0,0\n{}\n5,1.2,0\n",
                ids[0], ids[1]
            ),
        );
        assert!(
            last(&a).starts_with("Connect: the curves meet"),
            "{}",
            last(&a)
        );
        let got = ends(&a);
        assert_eq!(got.len(), 1, "joined into one: {got:?}");
        let (s, e) = got[0];
        let mut pair = [s, e];
        pair.sort_by(|p, q| p[0].total_cmp(&q[0]));
        assert_eq!(pair, [[0., 0., 0.], [5., 5., 0.]]);
    }

    #[test]
    fn connect_extends_an_arc_by_its_tangent_line_exactly() {
        // the arc's (0,1) end heads along -X; the line x=-3 heads up from (-3,-1)
        let (mut a, ids) = with(vec![quarter_arc(), line([-3., -2., 0.], [-3., -1., 0.])]);
        typed(
            &mut a,
            &format!("Connect\n{}\n0,1,0\n{}\n-3,-1,0\n", ids[0], ids[1]),
        );
        assert!(
            last(&a).starts_with("Connect: the curves meet"),
            "{}",
            last(&a)
        );
        let got = ends(&a);
        assert!(got.contains(&([1., 0., 0.], [-3., 1., 0.])), "{got:?}");
        assert!(got.contains(&([-3., -2., 0.], [-3., 1., 0.])), "{got:?}");
        // the arc part is still the exact circle: its midpoint sits at radius 1
        let arc = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                Geometry::Curve(c) if c.rational => Some(c.clone()),
                _ => None,
            })
            .expect("the arc stays rational");
        let n = Nurbs::new(arc.order, &arc.knots, &arc.cvs, true).unwrap();
        let (t0, t1) = n.domain();
        let hit = search(&n, [0.6, 0.8, 0.0], false);
        assert!(
            hit.distance < 1e-12 && hit.t > t0 && hit.t < t1,
            "{}",
            hit.distance
        );
    }

    #[test]
    fn connect_refuses_parallel_ends_surfaces_and_unbuilt_options_by_name() {
        let (mut a, ids) = with(vec![
            line([0., 0., 0.], [4., 0., 0.]),
            line([0., 1., 0.], [4., 1., 0.]),
        ]);
        let n = steps(&a);
        typed(
            &mut a,
            &format!("Connect\n{}\n4,0,0\n{}\n4,1,0\n", ids[0], ids[1]),
        );
        assert!(
            last(&a).contains("parallel lines and never meet"),
            "{}",
            last(&a)
        );
        assert_eq!(steps(&a), n, "nothing recorded");
        for (opt, says) in [
            (
                "ExtendArcsBy=Arc",
                "ExtendArcsBy=Arc is not implemented yet",
            ),
            (
                "ExtendOtherCurvesBy=Smooth",
                "ExtendOtherCurvesBy=Smooth is not implemented yet",
            ),
            ("SubCrv", "SubCrv is not implemented yet"),
        ] {
            typed(&mut a, &format!("Connect\n{opt}\n"));
            assert!(last(&a).contains(says), "{opt}: {}", last(&a));
            a.crv_tool = None;
        }
    }

    #[test]
    fn connect_pure_trim_of_a_curved_end_is_refused_not_faked() {
        // x = (0.5,1): behind the arc's (0,1) end along its -X tangent
        let r = connected(&quarter_arc(), 1, [0.5, 1.0, 0.0], -0.5, 1e-9);
        assert!(r.unwrap_err().contains("not implemented yet"));
    }
}
