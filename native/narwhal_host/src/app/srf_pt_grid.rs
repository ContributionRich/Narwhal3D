//! SrfPtGrid (#1371): one exact NURBS surface through a rectangular grid of points.
//!
//! OURS (the whole flow): the number of points in U, then in V, then the points a row at
//! a time (a row runs along U). `DegreeU`, `DegreeV` (lowered to the count minus one),
//! `ClosedU` and `ClosedV` are accepted at every prompt, `Undo` at the point prompts. The
//! last point of the grid creates the surface in one Undo step. The interpolation is
//! `pure_core::srf_pt_grid`; the surface is handed to OCCT as a `brep_data` recipe, so
//! it is never faceted.
//!
//! SrfControlPtGrid (#1480) shares the flow: the points are the CONTROL points of one
//! exact clamped uniform non-rational NURBS surface (OURS: uniform knots on 0..1 per
//! direction, degrees lowered to the count minus one). `ClosedU`/`ClosedV`=Yes say "not
//! implemented yet" for it.
//!
//! Both take `KeepPoints` (reference help: "Retains the point objects"): the typed points
//! are added as point objects in the same Undo step. SrfPtGrid also takes the help's
//! `Closed` at a count prompt: it closes the direction whose count is being asked.
use super::{App, Changed, Kind, Running};
use crate::tess::P3;
use narwhal_pure_core::srf_pt_grid::{self as sg, GridError, GridSurface, MAX_COUNT, MAX_DEGREE};
use serde_json::{json, Value};

/// The running command's answers.
#[derive(Clone, Debug)]
pub(super) struct Grid {
    /// The counts in U and V given so far.
    count: Vec<usize>,
    degree: [usize; 2],
    closed: [bool; 2],
    /// KeepPoints: the typed points are added too.
    keep: bool,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            count: Vec::new(),
            degree: [3, 3],
            closed: [false, false],
            keep: false,
        }
    }
}

const AXIS: [&str; 2] = ["U", "V"];

pub(super) fn options(r: &Running) -> Vec<String> {
    let g = &r.grid;
    let yn = |b: bool| if b { "Yes" } else { "No" };
    let mut out = vec![
        format!("DegreeU={}", g.degree[0]),
        format!("DegreeV={}", g.degree[1]),
    ];
    if r.kind == Kind::SrfPtGrid {
        out.push(format!("ClosedU={}", yn(g.closed[0])));
        out.push(format!("ClosedV={}", yn(g.closed[1])));
    }
    out.push(format!("KeepPoints={}", yn(g.keep)));
    if !r.points.is_empty() {
        out.push("Undo".into());
    }
    out
}

pub(super) fn prompt(r: &Running) -> String {
    match r.grid.count[..] {
        [] => "Number of points in the U direction:".into(),
        [_] => "Number of points in the V direction:".into(),
        [nu, ..] => {
            let n = r.points.len();
            format!("Point {} of row {}:", n % nu + 1, n / nu + 1)
        }
    }
}

pub(super) fn wants_points(r: &Running) -> bool {
    r.grid.count.len() == 2
}

/// The rows picked so far and the columns through them, for the display.
pub(super) fn wires(r: &Running) -> Vec<Vec<P3>> {
    let Some(&nu) = r.grid.count.first() else {
        return Vec::new();
    };
    let mut out: Vec<Vec<P3>> = r.points.chunks(nu).map(<[P3]>::to_vec).collect();
    out.extend((0..nu).map(|i| r.points.iter().skip(i).step_by(nu).copied().collect()));
    out.retain(|w| w.len() > 1);
    out
}

/// The least count of a direction.
fn least(closed: bool) -> usize {
    if closed {
        3
    } else {
        2
    }
}

/// The boundary curves and the one face of `s` as a `brep_data` recipe. A side collapsed
/// to a point has no edge; the two sides of a closed direction are one seam after OCCT's
/// sewing.
fn recipe(s: &GridSurface) -> Value {
    let [cu, cv] = s.count;
    let pole = |i: usize, j: usize| s.poles[i * cv + j];
    // openNURBS knots: the clamped vector without its first and last value.
    let knots = |d: usize| s.knots[d][1..s.knots[d].len() - 1].to_vec();
    let size = s
        .poles
        .iter()
        .map(|p| super::dist(*p, s.poles[0]))
        .fold(0.0, f64::max);
    // In loop order: v min, u max, v max (backwards), u min (backwards).
    let sides: [(usize, Vec<P3>, bool); 4] = [
        (0, (0..cu).map(|i| pole(i, 0)).collect(), false),
        (1, (0..cv).map(|j| pole(cu - 1, j)).collect(), false),
        (0, (0..cu).map(|i| pole(i, cv - 1)).collect(), true),
        (1, (0..cv).map(|j| pole(0, j)).collect(), true),
    ];
    let mut edges: Vec<Value> = Vec::new();
    let mut trims = Vec::new();
    for (d, line, reversed) in sides {
        if line.iter().all(|p| super::dist(*p, line[0]) <= 1e-9 * size) {
            continue;
        }
        trims.push(json!([edges.len(), reversed]));
        edges.push(json!({"degree": s.degree[d], "poles": line,
            "knots": knots(d), "periodic": false}));
    }
    let poles: Vec<&[P3]> = s.poles.chunks(cv).collect();
    let weights = vec![vec![1.0; cv]; cu];
    json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
        "surface": {"degree_u": s.degree[0], "degree_v": s.degree[1], "poles": poles,
            "weights": weights, "knots_u": knots(0), "knots_v": knots(1)},
        "reversed": false,
        "loops": [{"outer": true, "trims": trims}]}]}})
}

impl App {
    /// A count, or a complaint.
    pub(super) fn srf_pt_grid_count(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let r = self.crv_tool.as_mut().expect("running");
        let d = r.grid.count.len();
        let name = r.kind.name();
        // The help's `Closed`: the direction whose count is being asked.
        let (word, value) = match text.split_once('=') {
            Some((w, v)) => (w.trim(), Some(v.trim().to_string())),
            None => (text.trim(), None),
        };
        let closed = ["Closed", "ClosedU", "ClosedV"]
            .into_iter()
            .find(|c| c.eq_ignore_ascii_case(word));
        if let (Some(c), Kind::SrfControlPtGrid) = (closed, r.kind) {
            return self.curve_tool_say(format!("{name}: {c} is not implemented yet"), false);
        }
        if word.eq_ignore_ascii_case("Closed") {
            return self.srf_pt_grid_option(["ClosedU", "ClosedV"][d], value);
        }
        if text.parse::<f64>().is_err() {
            let e = format!(
                "{name}: unknown answer \"{text}\"; type the number of points in {}",
                AXIS[d]
            );
            return self.curve_tool_say(e, false);
        }
        let min = least(r.grid.closed[d]);
        let when = if r.grid.closed[d] { " when closed" } else { "" };
        match text.parse::<usize>() {
            Ok(n) if (min..=MAX_COUNT).contains(&n) => {
                r.grid.count.push(n);
                self.sync();
                super::quiet()
            }
            _ => self.curve_tool_say(
                format!(
                    "{}: the number of points in {} is {min} to {MAX_COUNT}{when}",
                    name, AXIS[d]
                ),
                false,
            ),
        }
    }

    pub(super) fn srf_pt_grid_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        if opt == "Undo" {
            r.points.pop();
            self.sync();
            return super::quiet();
        }
        if opt == "KeepPoints" {
            let Some(keep) = super::yes(value, r.grid.keep) else {
                return self.curve_tool_say(format!("{name}: {opt} must be Yes or No"), false);
            };
            r.grid.keep = keep;
            self.sync();
            return super::quiet();
        }
        if r.kind == Kind::SrfControlPtGrid && !opt.starts_with("Degree") {
            return self.curve_tool_say(format!("{name}: {opt} is not implemented yet"), false);
        }
        let d = usize::from(opt.ends_with('V'));
        if opt.starts_with("Degree") {
            match value.and_then(|v| v.parse::<usize>().ok()) {
                Some(v) if (1..=MAX_DEGREE).contains(&v) => r.grid.degree[d] = v,
                _ => {
                    return self.curve_tool_say(
                        format!("{name}: {opt} is a whole number from 1 to {MAX_DEGREE}"),
                        false,
                    )
                }
            }
        } else {
            let Some(closed) = super::yes(value, r.grid.closed[d]) else {
                return self.curve_tool_say(format!("{name}: {opt} must be Yes or No"), false);
            };
            if closed && r.grid.count.get(d).is_some_and(|&n| n < least(true)) {
                return self.curve_tool_say(
                    format!("{name}: {opt}=Yes needs at least 3 points in {}", AXIS[d]),
                    false,
                );
            }
            r.grid.closed[d] = closed;
        }
        self.sync();
        super::quiet()
    }

    /// The next point; the last one of the grid creates the surface.
    pub(super) fn srf_pt_grid_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.points.push(q);
        let (nu, nv) = (r.grid.count[0], r.grid.count[1]);
        if r.points.len() < nu * nv {
            self.sync();
            return super::quiet();
        }
        let r = self.crv_tool.take().expect("running");
        let name = r.kind.name();
        let built = if r.kind == Kind::SrfControlPtGrid {
            self.srf_control_pt_grid_build(&r.points, &r.grid)
        } else {
            self.srf_pt_grid_build(&r.points, &r.grid)
        };
        match built {
            Ok(msg) => self.curve_tool_end(msg, true),
            Err(e) => self.curve_tool_end(format!("{name}: {e}. Nothing was created."), false),
        }
    }

    fn srf_pt_grid_build(&mut self, points: &[P3], g: &Grid) -> Result<String, String> {
        let count = [g.count[0], g.count[1]];
        let s = sg::interpolate_grid(points, count, g.degree, g.closed).map_err(|e| match e {
            GridError::Coincident(d) => {
                format!("neighbouring points coincide in the {} direction", AXIS[d])
            }
            GridError::NotFinite => "a point is not finite".into(),
            GridError::Collinear => "every point is on one line".into(),
            GridError::Singular => "no surface passes through these points".into(),
            GridError::Count | GridError::Degree => {
                "the counts and options do not fit together".into()
            }
        })?;
        let geometry = super::super::exact_solid("SrfPtGrid", recipe(&s))?;
        self.grid_add("SrfPtGrid", geometry, points, g.keep)?;
        Ok(format!(
            "Created a surface through {} x {} points{}",
            count[0],
            count[1],
            lowered(&s, g)
        ))
    }

    /// The surface, and with KeepPoints the typed points, as ONE Undo record.
    fn grid_add(
        &mut self,
        name: &str,
        surface: crate::document::Geometry,
        points: &[P3],
        keep: bool,
    ) -> Result<(), String> {
        let mut attrs = self.history.named(name, [None]);
        let mut geometry = vec![surface];
        if keep {
            attrs.extend(self.history.named("Point", points.iter().map(|_| None)));
            geometry.extend(points.iter().map(|p| crate::document::Geometry::Point(*p)));
        }
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self
            .history
            .add_all(&mut self.scene.doc, geometry, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        r.map(|_| ())
    }

    /// SrfControlPtGrid: the points (a row along U at a time) are the control points.
    fn srf_control_pt_grid_build(&mut self, points: &[P3], g: &Grid) -> Result<String, String> {
        let s = control_grid(points, [g.count[0], g.count[1]], g.degree)?;
        let geometry = super::super::exact_solid("SrfControlPtGrid", recipe(&s))?;
        self.grid_add("SrfControlPtGrid", geometry, points, g.keep)?;
        Ok(format!(
            "Created a surface on {} x {} control points{}",
            s.count[0],
            s.count[1],
            lowered(&s, g)
        ))
    }
}

/// ", DegreeU lowered to 1" for each direction whose degree was lowered.
fn lowered(s: &GridSurface, g: &Grid) -> String {
    (0..2)
        .filter(|&d| s.degree[d] < g.degree[d])
        .map(|d| format!(", Degree{} lowered to {}", AXIS[d], s.degree[d]))
        .collect()
}

/// The clamped uniform knots (`count + degree + 1` values) on 0..1.
fn uniform_knots(count: usize, degree: usize) -> Vec<f64> {
    let spans = count - degree;
    let mut k = vec![0.0; degree + 1];
    k.extend((1..spans).map(|i| i as f64 / spans as f64));
    k.extend(std::iter::repeat_n(1.0, degree + 1));
    k
}

/// The surface whose control points are `points` (row-major, a row along U), degrees
/// lowered to the counts minus one. Refuses a net with no area (every point on a line).
fn control_grid(
    points: &[P3],
    count: [usize; 2],
    degree: [usize; 2],
) -> Result<GridSurface, String> {
    let [nu, nv] = count;
    if points.len() != nu * nv || nu < 2 || nv < 2 {
        return Err("the counts and options do not fit together".into());
    }
    if points.iter().flatten().any(|c| !c.is_finite()) {
        return Err("a point is not finite".into());
    }
    let size = points
        .iter()
        .map(|p| super::dist(*p, points[0]))
        .fold(0.0, f64::max);
    let far = points
        .iter()
        .copied()
        .max_by(|a, b| super::dist(*a, points[0]).total_cmp(&super::dist(*b, points[0])))
        .unwrap_or(points[0]);
    let a = std::array::from_fn::<f64, 3, _>(|k| far[k] - points[0][k]);
    let off_line = points.iter().any(|p| {
        let b = std::array::from_fn::<f64, 3, _>(|k| p[k] - points[0][k]);
        let c = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt() > 1e-9 * size * size
    });
    if size == 0.0 || !off_line {
        return Err("every point is on one line".into());
    }
    let degree = [degree[0].min(nu - 1), degree[1].min(nv - 1)];
    let poles = (0..nu)
        .flat_map(|i| (0..nv).map(move |j| points[j * nu + i]))
        .collect();
    Ok(GridSurface {
        degree,
        count,
        knots: [uniform_knots(nu, degree[0]), uniform_knots(nv, degree[1])],
        poles,
        params: [Vec::new(), Vec::new()],
    })
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::super::tests::{app, typed};
    use super::*;
    use crate::document::Geometry;
    use narwhal_ui_core::routing::Key;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// A curved, unevenly spaced grid, a row at a time.
    fn curved(nu: usize, nv: usize) -> Vec<P3> {
        (0..nv)
            .flat_map(|j| {
                (0..nu).map(move |i| {
                    let (x, y) = ((i * 2) as f64 + (i * i) as f64 * 0.25, (j * 3) as f64);
                    [x, y, ((i * i + 2 * j) % 5) as f64 * 0.75]
                })
            })
            .collect()
    }

    fn lines(points: &[P3]) -> String {
        points
            .iter()
            .map(|p| format!("{},{},{}\n", p[0], p[1], p[2]))
            .collect()
    }

    /// The exact BinTools shape of the object at `k`.
    fn shape(a: &App, k: usize) -> Vec<u8> {
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .exact_shape_of(id)
            .unwrap()
            .to_vec()
    }

    /// Every point is within 1e-9 of the exact surface OCCT holds.
    fn assert_on_surface(a: &App, k: usize, points: &[P3]) {
        let bytes = shape(a, k);
        for &q in points {
            let [foot, ..] = crate::exact::nearest_face_frame(&bytes, q)
                .unwrap()
                .unwrap_or_else(|| panic!("no face near {q:?}"));
            assert!(super::super::dist(foot, q) <= 1e-9, "{q:?} {foot:?}");
        }
    }

    fn surface(a: &App, k: usize) -> Value {
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &a.scene.doc.objects[k].geometry
        else {
            panic!("{:?} {}", a.scene.doc.objects[k].geometry, last(a))
        };
        serde_json::from_str(j).unwrap()
    }

    #[test]
    fn srfptgrid_passes_through_every_point_of_a_curved_grid_in_one_undo() {
        let mut a = app();
        let points = curved(5, 4);
        typed(&mut a, &format!("SrfPtGrid\n5\n4\n{}", lines(&points)));
        assert_eq!(last(&a), "Created a surface through 5 x 4 points");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let v = surface(&a, 0);
        assert_eq!(v["data"]["faces"][0]["surface"]["degree_u"], 3, "{v}");
        assert_on_surface(&a, 0, &points);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty(), "one record");
        typed(&mut a, "Redo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn srfptgrid_of_a_planar_two_by_two_grid_is_an_exact_plane_patch() {
        let mut a = app();
        typed(&mut a, "SrfPtGrid\n2\n2\n0,0,0\n4,0,0\n0,3,0\n4,3,0\n");
        assert_eq!(
            last(&a),
            "Created a surface through 2 x 2 points, DegreeU lowered to 1, DegreeV lowered to 1"
        );
        let i = crate::exact::inspect_brep(&shape(&a, 0)).unwrap();
        assert_eq!(i.face_count, 1, "{i:?}");
        let d = crate::exact::tessellate(
            "t",
            &crate::exact::Source::Recipe(surface(&a, 0).to_string()),
            0.01,
        )
        .unwrap();
        // OCCT surface type 0: an analytic plane.
        assert_eq!(d.faces[0].surface_type, 0);
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("Area\n{name}\n\n"));
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.starts_with("Area = 12 ")),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }

    #[test]
    fn srfptgrid_closed_directions_share_their_seams() {
        let turn = std::f64::consts::TAU;
        // One seam edge for each closed direction: (edges, vertices).
        for (closed, topology) in [
            ("ClosedU=Yes", (3, 2)),
            ("ClosedU=Yes\nClosedV=Yes", (2, 1)),
        ] {
            let mut a = app();
            let points: Vec<P3> = (0..5)
                .flat_map(|j| {
                    (0..8).map(move |i| {
                        let (s, t) = (turn * i as f64 / 8.0, turn * j as f64 / 5.0);
                        let r = 5.0 + 1.5 * t.cos();
                        [r * s.cos(), r * s.sin(), 1.5 * t.sin()]
                    })
                })
                .collect();
            typed(
                &mut a,
                &format!("SrfPtGrid\n{closed}\n8\n5\n{}", lines(&points)),
            );
            assert_eq!(
                last(&a),
                "Created a surface through 8 x 5 points",
                "{closed}"
            );
            let i = crate::exact::inspect_brep(&shape(&a, 0)).unwrap();
            assert_eq!(i.face_count, 1, "{closed}: {i:?}");
            assert_eq!((i.edge_count, i.vertex_count), topology, "{closed}: {i:?}");
            assert_eq!(
                i.airtight == 1,
                closed.contains("ClosedV"),
                "{closed}: {i:?}"
            );
            assert_on_surface(&a, 0, &points);
        }
    }

    #[test]
    fn srfptgrid_with_one_side_at_a_single_point_passes_through_the_grid() {
        let mut a = app();
        let points: Vec<P3> = vec![
            [0.0, 0.0, 4.0],
            [0.0, 0.0, 4.0],
            [0.0, 0.0, 4.0],
            [2.0, 0.0, 2.0],
            [2.0, 2.0, 2.5],
            [0.0, 2.0, 2.0],
            [4.0, 0.0, 0.0],
            [4.0, 4.0, 1.0],
            [0.0, 4.0, 0.0],
        ];
        typed(&mut a, &format!("SrfPtGrid\n3\n3\n{}", lines(&points)));
        assert!(last(&a).starts_with("Created a surface"), "{}", last(&a));
        assert_on_surface(&a, 0, &points);
    }

    #[test]
    fn srfptgrid_cancelled_part_way_changes_nothing() {
        let mut a = app();
        typed(&mut a, "SrfPtGrid\n3\n2\n0,0,0\n1,0,1\n2,0,0\n0,1,0\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Point 2 of row 2 ( DegreeU=3  DegreeV=3  ClosedU=No  ClosedV=No  KeepPoints=No  Undo ):"
        );
        // Enter does not finish a part grid.
        typed(&mut a, "\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "SrfPtGrid cancelled");
        assert!(a.scene.doc.objects.is_empty());
        assert!(a.curve_tool_prompt().is_none());
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// SrfControlPtGrid: a 3 x 3 net with its middle point raised to z = 4 is the
    /// biquadratic whose middle is at z = 4 B1(1/2)^2 = 1 exactly; the corners lie on it,
    /// the raised control point does not; ONE Undo record.
    #[test]
    fn srfcontrolptgrid_points_are_the_control_points() {
        let mut a = app();
        let net: Vec<P3> = (0..3)
            .flat_map(|j| {
                (0..3).map(move |i| {
                    [
                        i as f64,
                        j as f64 * 2.0,
                        if (i, j) == (1, 1) { 4.0 } else { 0.0 },
                    ]
                })
            })
            .collect();
        typed(&mut a, &format!("SrfControlPtGrid\n3\n3\n{}", lines(&net)));
        assert_eq!(
            last(&a),
            "Created a surface on 3 x 3 control points, DegreeU lowered to 2, DegreeV lowered to 2"
        );
        let v = surface(&a, 0);
        let s = &v["data"]["faces"][0]["surface"];
        assert_eq!(s["poles"][1][1], json!([1.0, 2.0, 4.0]), "{v}");
        assert_eq!(s["poles"][2][0], json!([2.0, 0.0, 0.0]), "row along U: {v}");
        assert_on_surface(&a, 0, &[[0.0, 0.0, 0.0], [2.0, 4.0, 0.0], [1.0, 2.0, 1.0]]);
        let [foot, ..] = crate::exact::nearest_face_frame(&shape(&a, 0), [1.0, 2.0, 4.0])
            .unwrap()
            .unwrap();
        assert!(super::super::dist(foot, [1.0, 2.0, 1.0]) < 1e-9, "{foot:?}");
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty(), "one record");
    }

    /// Uniform clamped knots: 5 control points of degree 3 have one interior knot at 1/2.
    #[test]
    fn srfcontrolptgrid_knots_are_uniform_and_clamped() {
        let mut a = app();
        let net: Vec<P3> = (0..2)
            .flat_map(|j| (0..5).map(move |i| [i as f64, j as f64, (i % 2) as f64]))
            .collect();
        typed(&mut a, &format!("SrfControlPtGrid\n5\n2\n{}", lines(&net)));
        let v = surface(&a, 0);
        let s = &v["data"]["faces"][0]["surface"];
        assert_eq!(
            s["knots_u"],
            json!([0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0]),
            "{v}"
        );
        assert_eq!(s["knots_v"], json!([0.0, 1.0]), "{v}");
        assert_eq!(s["degree_u"], 3);
    }

    /// ClosedU is refused by name; a net on one line makes nothing.
    #[test]
    fn srfcontrolptgrid_refuses_by_name() {
        let mut a = app();
        typed(&mut a, "SrfControlPtGrid\nClosedU=Yes\n");
        assert_eq!(last(&a), "SrfControlPtGrid: ClosedU is not implemented yet");
        typed(&mut a, "2\n2\n0,0,0\n1,0,0\n2,0,0\n3,0,0\n");
        assert_eq!(
            last(&a),
            "SrfControlPtGrid: every point is on one line. Nothing was created."
        );
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn srfptgrid_undo_option_takes_the_last_point_back() {
        let mut a = app();
        typed(
            &mut a,
            "SrfPtGrid\n2\n2\n0,0,0\n4,0,0\n9,9,9\nUndo\n0,3,0\n4,3,0\n",
        );
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_on_surface(&a, 0, &[[4.0, 3.0, 0.0], [0.0, 3.0, 0.0]]);
        let d =
            crate::exact::tight_bounds(&crate::exact::Source::Recipe(surface(&a, 0).to_string()))
                .unwrap();
        assert!(d.1[2].abs() < 1e-6, "{d:?}");
    }

    /// B56: KeepPoints adds the typed points in the same Undo step (both commands); the
    /// help's example script (KeepPoints, 3, Closed, 6, 18 points) makes a surface closed
    /// in V through its points; an unknown word at a count prompt is named.
    #[test]
    fn srfptgrid_keep_points_closed_and_the_help_example() {
        let mut a = app();
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(
            &mut a,
            "SrfPtGrid\nKeepPoints=Yes\n2\n2\n0,0,0\n4,0,0\n0,3,1\n4,3,0\n",
        );
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        let points = |a: &App| -> Vec<P3> {
            (a.scene.doc.objects.iter())
                .filter_map(|o| match o.geometry {
                    Geometry::Point(p) => Some(p),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(points(&a).len(), 4);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty(), "one Undo removes all five");
        let mut a = app();
        typed(
            &mut a,
            "SrfControlPtGrid\nKeepPoints\n2\n2\n0,0,0\n4,0,0\n0,3,1\n4,3,0\n",
        );
        assert_eq!(points(&a).len(), 4, "{}", last(&a));
        let mut a = app();
        let ring = "0,-5,Z 4.33,-2.5,Z 4.33,2.5,Z 0,5,Z -4.33,2.5,Z -4.33,-2.5,Z";
        let pts: String = ["0", "5", "10"].map(|z| ring.replace('Z', z)).join(" ");
        let script = format!("SrfPtGrid KeepPoints 3 Closed 6 {pts}").replace(' ', "\n");
        typed(&mut a, &format!("{script}\n"));
        assert!(
            last(&a).starts_with("Created a surface through 3 x 6 points"),
            "{}",
            last(&a)
        );
        let kept = points(&a);
        assert_eq!(kept.len(), 18);
        assert_on_surface(&a, 0, &kept);
        // Closed in V: only the two end rims are naked.
        let source = crate::exact::Source::Recipe(surface(&a, 0).to_string());
        assert_eq!(crate::exact::naked_edge_ids(&source).unwrap().len(), 2);
        let mut a = app();
        typed(&mut a, "SrfPtGrid\nBogus\n");
        assert!(
            last(&a).contains("unknown answer \"Bogus\""),
            "{}",
            last(&a)
        );
    }

    #[test]
    fn srfptgrid_refuses_by_name_and_changes_nothing() {
        let mut a = app();
        for (input, message) in [
            ("1\n", "SrfPtGrid: the number of points in U is 2 to 200"),
            (
                "ClosedV=Yes\n3\n2\n",
                "SrfPtGrid: the number of points in V is 3 to 200 when closed",
            ),
            (
                "2\n3\nClosedU=Yes\n",
                "SrfPtGrid: ClosedU=Yes needs at least 3 points in U",
            ),
            (
                "DegreeU=0\n",
                "SrfPtGrid: DegreeU is a whole number from 1 to 11",
            ),
            (
                "2\n3\n0,0,0\n0,0,0\n1,1,0\n1,1,0\n0,2,0\n0,2,0\n",
                "SrfPtGrid: neighbouring points coincide in the U direction. Nothing was created.",
            ),
            (
                "2\n2\n0,0,0\n1,0,0\n2,0,0\n3,0,0\n",
                "SrfPtGrid: every point is on one line. Nothing was created.",
            ),
        ] {
            typed(&mut a, &format!("SrfPtGrid\n{input}"));
            assert!(last(&a).contains(message), "{input:?}: {}", last(&a));
            assert!(a.scene.doc.objects.is_empty(), "{input:?}");
            a.key(Key::Esc, 0, "");
        }
    }

    #[test]
    fn srfptgrid_takes_picked_points() {
        let mut a = app();
        typed(&mut a, "SrfPtGrid\n2\n2\n");
        let want = [
            [0.0, 0.0, 0.0],
            [6.0, 0.0, 0.0],
            [0.0, 4.0, 0.0],
            [6.0, 4.0, 0.0],
        ];
        for p in want {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
        }
        assert!(
            last(&a).starts_with("Created a surface"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let (lo, hi) =
            crate::exact::tight_bounds(&crate::exact::Source::Recipe(surface(&a, 0).to_string()))
                .unwrap();
        assert!(
            super::super::dist(lo, want[0]) < 0.2 && super::super::dist(hi, want[3]) < 0.2,
            "{lo:?} {hi:?}"
        );
    }

    #[test]
    fn srfptgrid_surface_survives_save_and_reopen() {
        let mut a = app();
        let points = curved(4, 3);
        typed(&mut a, &format!("SrfPtGrid\n4\n3\n{}", lines(&points)));
        let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
        let dir = std::env::temp_dir().join(format!("nw-srfptgrid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["g.narwhal", "g.3dm"] {
            let path = dir.join(name);
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let (_, shown) = crate::authority::Authority::open(&path).unwrap();
            let o = shown.objects.iter().find(|x| x.id == id.0).unwrap();
            let Geometry::Solid(source) = &o.geometry else {
                panic!("{name}: {:?}", o.geometry)
            };
            let bytes = crate::exact::brep_bytes(source).unwrap();
            for &q in &points {
                let [foot, ..] = crate::exact::nearest_face_frame(&bytes, q)
                    .unwrap()
                    .unwrap();
                assert!(
                    super::super::dist(foot, q) <= 1e-9,
                    "{name}: {q:?} {foot:?}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
