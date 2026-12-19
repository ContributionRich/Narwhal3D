//! Deterministic demo fixtures shared by tests, benchmarks, the CLI and the
//! popup's "load example" action.

use crate::math::Vec3;
use crate::nurbs::*;
use crate::spec::*;

/// Polynomial Bezier curve from control points.
pub fn bezier(points: &[Vec3]) -> NurbsCurve {
    let n = points.len().max(2);
    let degree = n - 1;
    let mut knots = vec![0.0; degree + 1];
    knots.extend(std::iter::repeat(1.0).take(degree + 1));
    NurbsCurve::new(degree, knots, points.to_vec())
}

/// A gently curved edge between two corners.
pub fn curved_edge(start: Vec3, end: Vec3, bulge: Vec3) -> NurbsCurve {
    let d = end - start;
    let p1 = start + d * (1.0 / 3.0) + bulge;
    let p2 = start + d * (2.0 / 3.0) + bulge;
    bezier(&[start, p1, p2, end])
}

/// Full rational circle centered at `center` in the plane `z = center.z`
/// (normal +Z), radius `radius`, starting at angle 0.
pub fn circle(center: Vec3, radius: f64, y_scale: f64) -> NurbsCurve {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let c = [
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (-1.0, 1.0),
        (-1.0, 0.0),
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (1.0, 0.0),
    ];
    let control = c
        .iter()
        .map(|(x, y)| {
            Vec3::new(
                center.x + x * radius,
                center.y + y * y_scale * radius,
                center.z,
            )
        })
        .collect();
    NurbsCurve {
        degree: 2,
        knots: vec![
            0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
        ],
        control,
        weights: vec![1.0, s, 1.0, s, 1.0, s, 1.0, s, 1.0],
    }
}

/// Four-sided, slightly warped boundary loop with cubic Bezier edges.
pub fn four_sided() -> PatchSpec {
    let v0 = Vec3::new(0.0, 0.0, 0.0);
    let v1 = Vec3::new(2.0, 0.0, 0.1);
    let v2 = Vec3::new(2.0, 2.0, 0.4);
    let v3 = Vec3::new(0.0, 2.0, 0.05);
    let edges = vec![
        BoundaryEdge::free(curved_edge(v0, v1, Vec3::new(0.0, 0.22, 0.12))).with_name("bottom"),
        BoundaryEdge::free(curved_edge(v1, v2, Vec3::new(0.18, 0.0, 0.16))).with_name("right"),
        BoundaryEdge::free(curved_edge(v2, v3, Vec3::new(0.0, -0.18, 0.12))).with_name("top"),
        BoundaryEdge::free(curved_edge(v3, v0, Vec3::new(-0.15, 0.0, 0.08))).with_name("left"),
    ];
    PatchSpec {
        edges,
        ..Default::default()
    }
}

/// Three-sided (triangular) patch boundary loop; the fourth side collapses.
pub fn three_sided() -> PatchSpec {
    let v0 = Vec3::new(0.0, 0.0, 0.0);
    let v1 = Vec3::new(2.0, 0.0, 0.0);
    let v2 = Vec3::new(0.2, 2.0, 0.1);
    let edges = vec![
        BoundaryEdge::free(curved_edge(v0, v1, Vec3::new(0.0, -0.18, 0.05))).with_name("base"),
        BoundaryEdge::free(curved_edge(v1, v2, Vec3::new(0.16, 0.12, 0.10))).with_name("right"),
        BoundaryEdge::free(curved_edge(v2, v0, Vec3::new(-0.20, 0.0, 0.08))).with_name("left"),
    ];
    PatchSpec {
        edges,
        ..Default::default()
    }
}

/// Five-sided boundary loop: a perturbed pentagon with curved cubic Bezier
/// edges.  The layout groups five edges onto four sides, so one side carries
/// two edges; that junction (vertex 3) is made tangent-continuous so the side
/// is a smooth curve, while the four patch corners are genuine G0 corners.
pub fn five_sided() -> PatchSpec {
    let mut p = Vec::new();
    for k in 0..5 {
        let a = std::f64::consts::TAU * k as f64 / 5.0 + 0.17;
        let r = 1.6 + 0.18 * (k as f64 * 1.7).sin();
        let z = 0.06 * k as f64 + 0.05 * (k as f64 * 1.1).cos();
        p.push(Vec3::new(r * a.cos(), r * a.sin(), z));
    }
    let smooth = |v: usize| v == 3;
    let mut edges = Vec::new();
    for k in 0..5 {
        let cur = p[k];
        let next = p[(k + 1) % 5];
        let prev = p[(k + 4) % 5];
        let after = p[(k + 2) % 5];
        let d = next - cur;
        let t0 = if smooth(k) { (next - prev) * 0.5 } else { d };
        let t1 = if smooth((k + 1) % 5) {
            (after - cur) * 0.5
        } else {
            d
        };
        let bulge = Vec3::new(
            0.06 * (k as f64 * 1.3).sin(),
            0.06 * (k as f64 * 0.7).cos(),
            0.03 * (k as f64 + 1.0),
        );
        let c1 = cur + t0 * (1.0 / 3.0) + bulge;
        let c2 = next - t1 * (1.0 / 3.0) + bulge;
        edges.push(BoundaryEdge::free(bezier(&[cur, c1, c2, next])).with_name(format!("edge{k}")));
    }
    PatchSpec {
        edges,
        ..Default::default()
    }
}

/// Two open rails for a sweep-like two-edge patch.
pub fn sweep_two_edges() -> PatchSpec {
    let a0 = Vec3::new(0.0, 0.0, 0.0);
    let a1 = Vec3::new(2.0, 0.0, 0.1);
    let b0 = Vec3::new(0.0, 1.5, 1.0);
    let b1 = Vec3::new(2.0, 1.5, 0.7);
    PatchSpec {
        edges: vec![
            BoundaryEdge::free(curved_edge(a0, a1, Vec3::new(0.0, 0.1, 0.15))).with_name("rail_a"),
            BoundaryEdge::free(curved_edge(b0, b1, Vec3::new(0.0, -0.12, -0.10)))
                .with_name("rail_b"),
        ],
        ..Default::default()
    }
}

/// Closed polynomial periodic cubic B-spline rail in the plane `z = center.z`.
/// The first three control points are repeated at the end so the curve closes
/// with matching end derivatives; it carries unit weights and is therefore an
/// exact polynomial boundary edge that the solver can represent.
pub fn closed_loop(center: Vec3, radius_x: f64, radius_y: f64, segments: usize) -> NurbsCurve {
    let segments = segments.max(4);
    let mut control: Vec<Vec3> = (0..segments)
        .map(|k| {
            let a = std::f64::consts::TAU * k as f64 / segments as f64;
            Vec3::new(
                center.x + radius_x * a.cos(),
                center.y + radius_y * a.sin(),
                center.z,
            )
        })
        .collect();
    let wrap: Vec<Vec3> = control.iter().take(3).copied().collect();
    control.extend(wrap);
    let degree = 3usize;
    let knots: Vec<f64> = (0..control.len() + degree + 1).map(|i| i as f64).collect();
    NurbsCurve::new(degree, knots, control)
}

/// A closed tube between two closed polynomial rails; `periodic_u` is
/// detected/forced by the layout.
pub fn closed_tube() -> PatchSpec {
    let mut spec = PatchSpec {
        edges: vec![
            BoundaryEdge::free(closed_loop(Vec3::new(0.0, 0.0, 0.0), 1.0, 1.0, 8))
                .with_name("bottom_rail"),
            BoundaryEdge::free(closed_loop(Vec3::new(0.0, 0.0, 1.2), 0.65, 0.65, 8))
                .with_name("top_rail"),
        ],
        ..Default::default()
    };
    spec.settings.periodic_u = true;
    spec
}

/// Flat reference plane `z = z0` covering a generous square.
pub fn plane_surface(z0: f64) -> NurbsSurface {
    let ku = uniform_clamped_knots(1, 1);
    let kv = uniform_clamped_knots(1, 1);
    NurbsSurface::new(
        1,
        1,
        ku.clone(),
        kv,
        vec![
            vec![Vec3::new(-2.0, -2.0, z0), Vec3::new(-2.0, 4.0, z0)],
            vec![Vec3::new(4.0, -2.0, z0), Vec3::new(4.0, 4.0, z0)],
        ],
    )
}

/// A neighbour surface that shares `curve` as its bottom (v = 0) boundary and
/// extends in the -Y direction.  Degree 3 x 3 with gentle transverse
/// curvature so G1 / G2 constraints can be checked against a real surface.
pub fn neighbour_for_bottom(curve: &NurbsCurve, curvature: f64) -> NurbsSurface {
    let p = curve.degree.max(1);
    let knots_u = if curve.degree == p {
        curve.knots.clone()
    } else {
        curve.knots.clone()
    };
    let n_u = curve.control.len();
    let degree_v = 3usize;
    let knots_v = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let mut control = Vec::with_capacity(n_u);
    for i in 0..n_u {
        let b = curve.control[i];
        // Extend outward in -Y, with a quadratic-ish lift in +Z controlled
        // by `curvature`.  The cubic V basis is non-rational.
        let rows = [
            b,
            b + Vec3::new(0.0, -0.6, curvature * 0.35),
            b + Vec3::new(0.0, -1.2, curvature * 1.4),
            b + Vec3::new(0.0, -1.8, curvature * 3.15),
        ];
        control.push(rows.to_vec());
    }
    NurbsSurface {
        degree_u: p,
        degree_v,
        knots_u,
        knots_v,
        control,
        weights: vec![vec![1.0; degree_v + 1]; n_u],
    }
}

/// Four-sided demo with edge 0 matched to a neighbour surface.
pub fn four_sided_with_neighbour(continuity: Continuity, curvature: f64) -> PatchSpec {
    let mut spec = four_sided();
    let nb = neighbour_for_bottom(&spec.edges[0].curve, curvature);
    let name = spec.edges[0].name.clone();
    spec.neighbours.push(NeighbourSurface {
        name: "bottom_neighbour".into(),
        surface: nb,
    });
    spec.edges[0] =
        BoundaryEdge::matched(spec.edges[0].curve.clone(), 0, continuity).with_name(name);
    spec
}

/// Interior guide points / curves for a four-sided demo.
pub fn with_interior_example(mut spec: PatchSpec) -> PatchSpec {
    spec.interior_points = vec![
        InteriorPoint::hard(Vec3::new(0.8, 0.7, 0.35)),
        InteriorPoint::hard(Vec3::new(1.3, 1.4, 0.5)),
    ];
    let guide = curved_edge(
        Vec3::new(0.6, 1.0, 0.3),
        Vec3::new(1.5, 1.1, 0.42),
        Vec3::new(0.0, 0.22, 0.15),
    );
    spec.interior_curves = vec![InteriorCurve::soft(guide, 4.0)
        .with_mode(GuideMode::Tangent)
        .named("guide")];
    spec
}

impl InteriorCurve {
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

/// Demo names shown by the CLI and the popup's example picker.
pub const DEMO_NAMES: [&str; 8] = [
    "four", "three", "five", "sweep", "tube", "four-int", "four-g1", "four-g2",
];

/// Build a demo by name (`four`, `three`, `five`, `sweep`, `tube`,
/// `four-int`, `four-g1`, `four-g2`).
pub fn by_name(name: &str) -> Option<PatchSpec> {
    match name {
        "four" => Some(four_sided()),
        "three" => Some(three_sided()),
        "five" => Some(five_sided()),
        "sweep" => Some(sweep_two_edges()),
        "tube" => Some(closed_tube()),
        "four-int" => Some(with_interior_example(four_sided())),
        "four-g1" => Some(four_sided_with_neighbour(Continuity::G1, 0.2)),
        "four-g2" => Some(four_sided_with_neighbour(Continuity::G2, 0.2)),
        _ => None,
    }
}
