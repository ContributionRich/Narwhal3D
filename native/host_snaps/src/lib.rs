//! Read-only exact-curve snap queries. See README for supported geometry/mode pairs.
//! No document mutation, display-polyline fallback, IO, or host dependency.
use narwhal_pure_core::nearest::Nurbs;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

pub type Point = [f64; 3];
fn add(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: Point, s: f64) -> Point {
    a.map(|v| v * s)
}
fn dot(a: Point, b: Point) -> f64 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}
fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: Point) -> f64 {
    dot(a, a).sqrt()
}
fn finite(a: Point) -> bool {
    a.into_iter().all(f64::is_finite)
}

/// Enum order is the measured application's persistent-mode tie order, not a Rhino rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    Cen,
    End,
    Int,
    Knot,
    Mid,
    Near,
    Perp,
    Point,
    Quad,
    Tan,
}
impl Mode {
    pub const ALL: [Self; 10] = [
        Self::Cen,
        Self::End,
        Self::Int,
        Self::Knot,
        Self::Mid,
        Self::Near,
        Self::Perp,
        Self::Point,
        Self::Quad,
        Self::Tan,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cen => "Cen",
            Self::End => "End",
            Self::Int => "Int",
            Self::Knot => "Knot",
            Self::Mid => "Mid",
            Self::Near => "Near",
            Self::Perp => "Perp",
            Self::Point => "Point",
            Self::Quad => "Quad",
            Self::Tan => "Tan",
        }
    }
}
#[derive(Clone, Debug)]
pub struct NurbsData {
    pub order: usize,
    pub knots: Vec<f64>,
    /// Homogeneous (x*w,y*w,z*w,w), openNURBS knot convention.
    pub cvs: Vec<f64>,
    pub rational: bool,
    /// Exact trim interval inside the evaluator domain.
    pub trim: [f64; 2],
    pub closed: bool,
    /// Interior corner/segment-break parameters, NOT all NURBS knots.
    pub corners: Vec<f64>,
}
impl NurbsData {
    fn evaluator(&self) -> Option<Nurbs<'_>> {
        Nurbs::new(self.order, &self.knots, &self.cvs, self.rational)
    }
    fn valid(&self) -> bool {
        if self.cvs.len() > 4 * 65536
            || self.knots.len() > 65566
            || self.knots.iter().chain(&self.cvs).any(|v| !v.is_finite())
        {
            return false;
        }
        let Some(n) = self.evaluator() else {
            return false;
        };
        let (a, b) = n.domain();
        a < b
            && self.trim[0].is_finite()
            && self.trim[1].is_finite()
            && a <= self.trim[0]
            && self.trim[0] < self.trim[1]
            && self.trim[1] <= b
            && self
                .corners
                .iter()
                .all(|t| t.is_finite() && self.trim[0] < *t && *t < self.trim[1])
            && self.corners.windows(2).all(|w| w[0] < w[1])
            && (self.rational || self.cvs.chunks_exact(4).all(|cv| cv[3] == 1.0))
            && (!self.closed || norm(sub(n.point(self.trim[0]), n.point(self.trim[1]))) <= 1e-9)
    }
}
#[derive(Clone, Debug)]
pub enum Curve {
    Point(Point),
    Line {
        start: Point,
        end: Point,
    },
    /// Orthonormal plane axes, positive radius; CCW sweep in (0,2pi].
    /// Start angle/sweep are radians. Closed circles have sweep exactly TAU.
    Circle {
        center: Point,
        x: Point,
        y: Point,
        radius: f64,
        start: f64,
        sweep: f64,
    },
    Nurbs(NurbsData),
}
impl Curve {
    fn valid(&self) -> bool {
        match self {
            Self::Point(p) => finite(*p),
            Self::Line { start, end } => {
                finite(*start) && finite(*end) && norm(sub(*end, *start)) > 0.0
            }
            Self::Circle {
                center,
                x,
                y,
                radius,
                start,
                sweep,
            } => {
                finite(*center)
                    && finite(*x)
                    && finite(*y)
                    && radius.is_finite()
                    && *radius > 0.0
                    && start.is_finite()
                    && start.abs() <= TAU
                    && sweep.is_finite()
                    && *sweep > 0.0
                    && *sweep <= TAU
                    && (norm(*x) - 1.0).abs() < 1e-12
                    && (norm(*y) - 1.0).abs() < 1e-12
                    && dot(*x, *y).abs() < 1e-12
            }
            Self::Nurbs(n) => n.valid(),
        }
    }
    pub fn domain(&self) -> [f64; 2] {
        match self {
            Self::Nurbs(n) => n.trim,
            _ => [0.0, 1.0],
        }
    }
    /// PointAt via pure_core's rational evaluator, including analytic circles.
    pub fn point_at(&self, t: f64) -> Result<Point, Error> {
        if !self.valid() || !t.is_finite() || t < self.domain()[0] || t > self.domain()[1] {
            return Err(Error::InvalidGeometry);
        }
        self.evaluate(t)
    }
    // Query admission already validates the full record once; do not rescan CVs per knot.
    fn evaluate(&self, t: f64) -> Result<Point, Error> {
        let p = match self {
            Self::Point(p) => *p,
            Self::Line { start, end } => {
                let cvs = [
                    start[0], start[1], start[2], 1.0, end[0], end[1], end[2], 1.0,
                ];
                Nurbs::new(2, &[0.0, 1.0], &cvs, false).unwrap().point(t)
            }
            Self::Nurbs(n) => n.evaluator().unwrap().point(t),
            Self::Circle {
                center,
                x,
                y,
                radius,
                start,
                sweep,
            } => {
                // Exact rational quadratic quarter-circle, evaluated in local coordinates.
                // Angle -> rational parameter, not linear angle interpolation on a chord.
                let angle = start + t * sweep;
                let quadrant = (angle / FRAC_PI_2).floor();
                let local = angle - quadrant * FRAC_PI_2;
                let h = (local / 2.0).tan();
                let w = 0.5_f64.sqrt();
                let u = h / (w + h * (1.0 - w));
                let cvs = [1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0];
                let q = Nurbs::new(3, &[0.0, 0.0, 1.0, 1.0], &cvs, true)
                    .unwrap()
                    .point(u.clamp(0.0, 1.0));
                let (a, b) = match (quadrant as i64).rem_euclid(4) {
                    0 => (q[0], q[1]),
                    1 => (-q[1], q[0]),
                    2 => (-q[0], -q[1]),
                    _ => (q[1], -q[0]),
                };
                add(*center, mul(add(mul(*x, a), mul(*y, b)), *radius))
            }
        };
        if finite(p) {
            Ok(p)
        } else {
            Err(Error::EvaluationFailed)
        }
    }
    fn angle_parameter(&self, angle: f64) -> Option<f64> {
        if let Self::Circle { start, sweep, .. } = self {
            let a = (angle - start).rem_euclid(TAU);
            if a <= *sweep + 1e-12 {
                Some((a / sweep).clamp(0.0, 1.0))
            } else {
                None
            }
        } else {
            None
        }
    }
}
#[derive(Clone, Debug)]
pub struct Target {
    pub object: u128,
    pub edge: u32,
    pub curve: Curve,
    pub locked: bool,
    /// Host admission must account for hidden/occluded policy using actual scene visibility.
    pub visible: bool,
}
#[derive(Clone, Debug)]
pub struct View {
    /// Row-major world->clip matrix. Coordinates returned in bottom-left physical pixels.
    pub matrix: [f64; 16],
    pub size: [f64; 2],
}
impl View {
    fn valid(&self) -> bool {
        self.matrix.iter().all(|v| v.is_finite())
            && self.size.iter().all(|v| v.is_finite() && *v > 0.0)
    }
    pub fn project(&self, p: Point) -> Option<[f64; 2]> {
        let q: [f64; 4] = std::array::from_fn(|i| {
            self.matrix[i * 4] * p[0]
                + self.matrix[i * 4 + 1] * p[1]
                + self.matrix[i * 4 + 2] * p[2]
                + self.matrix[i * 4 + 3]
        });
        if !self.valid() || !q.into_iter().all(f64::is_finite) || q[3] <= 0.0 {
            return None;
        }
        let xy = [
            (q[0] / q[3] + 1.0) * self.size[0] / 2.0,
            (q[1] / q[3] + 1.0) * self.size[1] / 2.0,
        ];
        xy.into_iter().all(f64::is_finite).then_some(xy)
    }
}
#[derive(Clone, Debug)]
pub struct Query {
    pub view: View,
    pub mouse: [f64; 2],
    pub radius_px: f64,
    pub modes: Vec<Mode>,
    pub base: Option<Point>,
    pub cplane_x: Point,
    pub cplane_y: Point,
    pub snap_to_locked: bool,
    /// World residual tolerance (not a display tessellation tolerance).
    pub tolerance: f64,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    InvalidQuery,
    InvalidGeometry,
    EvaluationFailed,
    TooManyTargets,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Unsupported {
    pub target: usize,
    pub mode: Mode,
    pub reason: &'static str,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub object: u128,
    pub edge: u32,
    pub target: usize,
    pub mode: Mode,
    pub point: Point,
    pub parameter: Option<f64>,
    pub other_target: Option<usize>,
    pub screen: [f64; 2],
    pub distance_px: f64,
}
/// Unsupported requests remain explicit even when another supported snap wins.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub best: Option<Snap>,
    pub unsupported: Vec<Unsupported>,
}

#[allow(clippy::too_many_arguments)]
fn push(
    out: &mut Vec<Snap>,
    targets: &[Target],
    q: &Query,
    i: usize,
    mode: Mode,
    p: Point,
    t: Option<f64>,
    other: Option<usize>,
) {
    if let Some(screen) = q.view.project(p) {
        let d = (screen[0] - q.mouse[0]).hypot(screen[1] - q.mouse[1]);
        if d <= q.radius_px {
            out.push(Snap {
                object: targets[i].object,
                edge: targets[i].edge,
                target: i,
                mode,
                point: p,
                parameter: t,
                other_target: other,
                screen,
                distance_px: d,
            });
        }
    }
}
fn candidate(
    out: &mut Vec<Snap>,
    targets: &[Target],
    q: &Query,
    i: usize,
    m: Mode,
    t: f64,
) -> Result<(), Error> {
    push(
        out,
        targets,
        q,
        i,
        m,
        targets[i].curve.evaluate(t)?,
        Some(t),
        None,
    );
    Ok(())
}
fn refused(out: &mut Vec<Unsupported>, i: usize, m: Mode, reason: &'static str) {
    out.push(Unsupported {
        target: i,
        mode: m,
        reason,
    });
}

/// Bounded query; exact analytic solves for supported line/circle combinations.
/// General NURBS root-finding is refused, never replaced with sampled chords.
pub fn query(targets: &[Target], q: &Query) -> Result<Outcome, Error> {
    if targets.len() > 1024 {
        return Err(Error::TooManyTargets);
    }
    if !q.view.valid()
        || !q.mouse.into_iter().all(f64::is_finite)
        || !q.radius_px.is_finite()
        || q.radius_px < 0.0
        || !q.tolerance.is_finite()
        || q.tolerance <= 0.0
        || q.tolerance > 1.0
        || q.base.is_some_and(|p| !finite(p))
        || !finite(q.cplane_x)
        || !finite(q.cplane_y)
        || (norm(q.cplane_x) - 1.0).abs() > 1e-12
        || (norm(q.cplane_y) - 1.0).abs() > 1e-12
        || dot(q.cplane_x, q.cplane_y).abs() > 1e-12
    {
        return Err(Error::InvalidQuery);
    }
    let admitted = |t: &Target| t.visible && (!t.locked || q.snap_to_locked);
    if targets
        .iter()
        .filter(|t| admitted(t))
        .any(|t| !t.curve.valid())
    {
        return Err(Error::InvalidGeometry);
    }
    let mut found = Vec::new();
    let mut unsupported = Vec::new();
    for (i, target) in targets.iter().enumerate().filter(|(_, t)| admitted(t)) {
        for m in Mode::ALL
            .into_iter()
            .filter(|m| q.modes.contains(m) && *m != Mode::Int && *m != Mode::Near)
        {
            let c = &target.curve;
            if let Curve::Point(p) = c {
                if m == Mode::Point {
                    push(&mut found, targets, q, i, m, *p, None, None);
                }
                continue;
            }
            match m {
                Mode::Point => {}
                Mode::End => {
                    let [a, b] = c.domain();
                    candidate(&mut found, targets, q, i, m, a)?;
                    let closed = matches!(c,Curve::Circle{sweep,..} if *sweep==TAU)
                        || matches!(c,Curve::Nurbs(n) if n.closed);
                    if !closed {
                        candidate(&mut found, targets, q, i, m, b)?;
                    }
                    if let Curve::Nurbs(n) = c {
                        for t in &n.corners {
                            candidate(&mut found, targets, q, i, m, *t)?;
                        }
                    }
                }
                Mode::Knot => {
                    if matches!(c, Curve::Circle { .. }) {
                        refused(
                            &mut unsupported,
                            i,
                            m,
                            "analytic circle lacks source NURBS knot metadata; supply NurbsData",
                        );
                    }
                    if let Curve::Nurbs(n) = c {
                        let mut prev = None;
                        for t in &n.knots {
                            if *t > n.trim[0] && *t < n.trim[1] && prev != Some(*t) {
                                candidate(&mut found, targets, q, i, m, *t)?;
                                prev = Some(*t);
                            }
                        }
                    }
                }
                Mode::Cen => {
                    if let Curve::Circle { center, .. } = c {
                        push(&mut found, targets, q, i, m, *center, None, None);
                    } else if matches!(c, Curve::Nurbs(_)) {
                        refused(
                            &mut unsupported,
                            i,
                            m,
                            "NURBS center classification not implemented",
                        );
                    }
                }
                Mode::Mid => {
                    if matches!(c, Curve::Nurbs(_)) {
                        refused(
                            &mut unsupported,
                            i,
                            m,
                            "NURBS arc-length midpoint not implemented",
                        );
                    } else {
                        candidate(&mut found, targets, q, i, m, 0.5)?;
                    }
                }
                Mode::Quad => match c {
                    Curve::Line { .. } => {
                        candidate(&mut found, targets, q, i, m, 0.0)?;
                        candidate(&mut found, targets, q, i, m, 1.0)?;
                    }
                    Curve::Circle { x, y, .. } => {
                        for axis in [q.cplane_x, q.cplane_y] {
                            let a = dot(*x, axis);
                            let b = dot(*y, axis);
                            if a.hypot(b) > 1e-14 {
                                let angle = b.atan2(a);
                                for angle in [angle + PI, angle] {
                                    if let Some(t) = c.angle_parameter(angle) {
                                        candidate(&mut found, targets, q, i, m, t)?;
                                    }
                                }
                            }
                        }
                    }
                    _ => refused(
                        &mut unsupported,
                        i,
                        m,
                        "NURBS CPlane extrema not implemented",
                    ),
                },
                Mode::Perp | Mode::Tan => {
                    if let Some(base) = q.base {
                        match c {
                            Curve::Line { start, end } => {
                                if m == Mode::Perp {
                                    let d = sub(*end, *start);
                                    let t = dot(sub(base, *start), d) / dot(d, d);
                                    if t > 0.0 && t < 1.0 {
                                        candidate(&mut found, targets, q, i, m, t)?;
                                    }
                                } else {
                                    refused(
                                        &mut unsupported,
                                        i,
                                        m,
                                        "line tangent continuum has no unique snap",
                                    );
                                }
                            }
                            Curve::Circle {
                                center,
                                x,
                                y,
                                radius,
                                ..
                            } => {
                                let v = sub(base, *center);
                                let vx = dot(v, *x);
                                let vy = dot(v, *y);
                                let r = vx.hypot(vy);
                                if m == Mode::Perp {
                                    if r > q.tolerance {
                                        let a = vy.atan2(vx);
                                        for a in [a, a + PI] {
                                            if let Some(t) = c.angle_parameter(a) {
                                                candidate(&mut found, targets, q, i, m, t)?;
                                            }
                                        }
                                    } else {
                                        refused(
                                            &mut unsupported,
                                            i,
                                            m,
                                            "circle perpendicular continuum has no unique snap",
                                        );
                                    }
                                } else if dot(v, cross(*x, *y)).abs() <= q.tolerance && r >= *radius
                                {
                                    let a = vy.atan2(vx);
                                    let d = (radius / r).clamp(-1.0, 1.0).acos();
                                    for a in [a - d, a + d] {
                                        if let Some(t) = c.angle_parameter(a) {
                                            candidate(&mut found, targets, q, i, m, t)?;
                                        }
                                    }
                                }
                            }
                            _ => refused(
                                &mut unsupported,
                                i,
                                m,
                                "general NURBS perpendicular/tangent roots not implemented",
                            ),
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if q.modes.contains(&Mode::Int) {
        for i in 0..targets.len() {
            if !admitted(&targets[i]) || matches!(targets[i].curve, Curve::Point(_)) {
                continue;
            }
            for j in i + 1..targets.len() {
                if !admitted(&targets[j]) || matches!(targets[j].curve, Curve::Point(_)) {
                    continue;
                }
                match intersections(&targets[i].curve, &targets[j].curve, q.tolerance) {
                    Ok(hits) => {
                        for (ta, tb) in hits {
                            let p = targets[i].curve.point_at(ta)?;
                            let b = targets[j].curve.point_at(tb)?;
                            if norm(sub(p, b)) <= q.tolerance
                                && !found.iter().any(|s| {
                                    s.mode == Mode::Int && norm(sub(s.point, p)) < q.tolerance
                                })
                            {
                                push(&mut found, targets, q, i, Mode::Int, p, Some(ta), Some(j));
                            }
                        }
                    }
                    Err(reason) => refused(&mut unsupported, i, Mode::Int, reason),
                }
            }
        }
    }
    // Near is an application fallback, not a universal reference-application rule.
    if found.is_empty() && q.modes.contains(&Mode::Near) {
        for (i, target) in targets.iter().enumerate().filter(|(_, t)| admitted(t)) {
            match near(&target.curve, q) {
                Ok(Some(t)) => candidate(&mut found, targets, q, i, Mode::Near, t)?,
                Ok(None) => {}
                Err(reason) => refused(&mut unsupported, i, Mode::Near, reason),
            }
        }
    }
    // Decimal formatting uses ties-to-even, matching Python round(distance,9)'s
    // decimal decision, without incorrectly rounding distance*1e9 first.
    let rounded = |d: f64| format!("{d:.9}").parse::<f64>().unwrap_or(d);
    let best = found.into_iter().min_by(|a, b| {
        rounded(a.distance_px)
            .total_cmp(&rounded(b.distance_px))
            .then(a.mode.cmp(&b.mode))
    });
    Ok(Outcome { best, unsupported })
}

fn near(c: &Curve, q: &Query) -> Result<Option<f64>, &'static str> {
    match c {
        Curve::Point(_) => Ok(None),
        Curve::Line { start, end } => {
            let (Some(a), Some(b)) = (q.view.project(*start), q.view.project(*end)) else {
                return Err("Near on eye-straddling/behind-eye line not implemented");
            };
            let d = [b[0] - a[0], b[1] - a[1]];
            let l = d[0] * d[0] + d[1] * d[1];
            if l == 0.0 {
                return Ok(Some(0.0));
            }
            let s = (((q.mouse[0] - a[0]) * d[0] + (q.mouse[1] - a[1]) * d[1]) / l).clamp(0.0, 1.0);
            let w = |p: Point| {
                dot([q.view.matrix[12], q.view.matrix[13], q.view.matrix[14]], p)
                    + q.view.matrix[15]
            };
            let t = s * w(*start) / ((1.0 - s) * w(*end) + s * w(*start));
            Ok(Some(t))
        }
        Curve::Circle {
            center,
            x,
            y,
            radius,
            ..
        } => {
            // An orthographic similarity on the circle plane has an analytic screen-nearest point.
            // General projected ellipses/perspective conics require a separate root solver.
            if q.view.matrix[12..15].iter().any(|v| *v != 0.0) {
                return Err("perspective circle Near not implemented");
            }
            let (Some(o), Some(a), Some(b)) = (
                q.view.project(*center),
                q.view.project(add(*center, mul(*x, *radius))),
                q.view.project(add(*center, mul(*y, *radius))),
            ) else {
                return Ok(None);
            };
            let u = [a[0] - o[0], a[1] - o[1]];
            let v = [b[0] - o[0], b[1] - o[1]];
            let uu = u[0] * u[0] + u[1] * u[1];
            let vv = v[0] * v[0] + v[1] * v[1];
            if uu <= 0.0
                || (uu - vv).abs() > 1e-12 * uu
                || (u[0] * v[0] + u[1] * v[1]).abs() > 1e-12 * uu
            {
                return Err("projected ellipse Near not implemented");
            }
            let d = [q.mouse[0] - o[0], q.mouse[1] - o[1]];
            let angle = (d[0] * v[0] + d[1] * v[1]).atan2(d[0] * u[0] + d[1] * u[1]);
            let mut ts = vec![0.0, 1.0];
            if let Some(t) = c.angle_parameter(angle) {
                ts.push(t);
            }
            Ok(ts.into_iter().min_by(|a, b| {
                let distance = |t| {
                    let p = q.view.project(c.point_at(t).unwrap()).unwrap();
                    (p[0] - q.mouse[0]).hypot(p[1] - q.mouse[1])
                };
                distance(*a).total_cmp(&distance(*b))
            }))
        }
        Curve::Nurbs(_) => Err("screen-space general NURBS Near not implemented"),
    }
}

fn intersections(a: &Curve, b: &Curve, tol: f64) -> Result<Vec<(f64, f64)>, &'static str> {
    match (a, b) {
        (Curve::Line { start: p, end: e }, Curve::Line { start: q, end: f }) => {
            let u = sub(*e, *p);
            let v = sub(*f, *q);
            let n = cross(u, v);
            let nn = dot(n, n);
            if nn <= f64::EPSILON * dot(u, u) * dot(v, v) {
                return Err("parallel/overlapping line intersection not implemented");
            }
            let w = sub(*q, *p);
            let s = dot(cross(w, v), n) / nn;
            let t = dot(cross(w, u), n) / nn;
            Ok(
                if (0.0..=1.0).contains(&s)
                    && (0.0..=1.0).contains(&t)
                    && norm(sub(add(*p, mul(u, s)), add(*q, mul(v, t)))) <= tol
                {
                    vec![(s, t)]
                } else {
                    vec![]
                },
            )
        }
        (
            Curve::Line { start, end },
            Curve::Circle {
                center,
                x,
                y,
                radius,
                ..
            },
        ) => {
            let v = sub(*end, *start);
            let w = sub(*start, *center);
            let normal = cross(*x, *y);
            if dot(v, normal).abs() > tol || dot(w, normal).abs() > tol {
                return Err("non-coplanar line/circle intersection not implemented");
            }
            let aa = dot(v, v);
            let bb = 2.0 * dot(w, v);
            let cc = dot(w, w) - radius * radius;
            let d = bb * bb - 4.0 * aa * cc;
            let mut hits = Vec::new();
            if d < 0.0 {
                return Ok(hits);
            }
            for t in [(-bb - d.sqrt()) / (2.0 * aa), (-bb + d.sqrt()) / (2.0 * aa)] {
                if (0.0..=1.0).contains(&t) {
                    let p = sub(add(*start, mul(v, t)), *center);
                    if let Some(s) = b.angle_parameter(dot(p, *y).atan2(dot(p, *x))) {
                        if !hits.contains(&(t, s)) {
                            hits.push((t, s));
                        }
                    }
                }
            }
            Ok(hits)
        }
        (Curve::Circle { .. }, Curve::Line { .. }) => Ok(intersections(b, a, tol)?
            .into_iter()
            .map(|(x, y)| (y, x))
            .collect()),
        _ => Err("circle/circle and general NURBS intersections not implemented"),
    }
}

/// Current application marker kind: one outline box with a mode-specific label.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub mode: Mode,
    pub endpoints: [[f64; 2]; 8],
    pub label_baseline: [f64; 2],
}
impl Marker {
    pub fn label(&self) -> &'static str {
        self.mode.label()
    }
}
pub fn marker(snap: &Snap, half_size: f64, same_pane: bool) -> Result<Option<Marker>, Error> {
    if !half_size.is_finite()
        || half_size <= 0.0
        || half_size > 4096.0
        || !snap.screen.into_iter().all(f64::is_finite)
    {
        return Err(Error::InvalidQuery);
    }
    if !same_pane {
        return Ok(None);
    }
    let [x, y] = snap.screen;
    let h = half_size;
    let a = [x - h, y - h];
    let b = [x + h, y - h];
    let c = [x + h, y + h];
    let d = [x - h, y + h];
    let baseline = [x + h + 4.0, y + h - 2.0];
    let endpoints = [a, b, b, c, c, d, d, a];
    if endpoints
        .iter()
        .flatten()
        .chain(baseline.iter())
        .any(|v| !v.is_finite() || v.abs() > 16777216.0)
    {
        return Err(Error::InvalidQuery);
    }
    Ok(Some(Marker {
        mode: snap.mode,
        endpoints,
        label_baseline: baseline,
    }))
}
