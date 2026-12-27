//! SPDX-License-Identifier: GPL-3.0-or-later
//! MeshTorus (#1454): a closed mesh torus of quads (`narwhal_pure_core::mesh_torus`).
//!
//! The base circle on the construction plane or `Vertical` to it, by its centre and a
//! radius, or by `2Point` or `3Point`; then the second circle. `FixInnerDimension` reads
//! the first radius as the inner one and the second as the outer one.
//!
//! OURS: `Diameter` halves a typed number, a picked point is always on the circle; an
//! answer that gives no torus is refused and asked for again; the wording. `Tangent`,
//! `AroundCurve` and `FitPoints` are not implemented and not offered.
use super::*;
use narwhal_pure_core::mesh_torus::{from_inner, mesh_torus, Circle, Refused, MIN_FACES};

const NAME: &str = "MeshTorus";
/// The segments of the base circle as shown.
const DRAWN: u32 = 64;
/// A preview has no more faces than this.
const PREVIEW_FACES: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum By {
    #[default]
    Center,
    Vertical,
    TwoPoint,
    ThreePoint,
}

#[derive(Clone, Debug)]
pub(super) struct Session {
    by: By,
    /// The points of the base circle so far.
    points: Vec<P3>,
    /// The first circle: the base circle, or with `FixInnerDimension` the inner one.
    first: Option<Circle>,
    diameter: bool,
    fix_inner: bool,
    around: u32,
    vertical: u32,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            by: By::Center,
            points: Vec::new(),
            first: None,
            diameter: false,
            fix_inner: false,
            around: 10,
            vertical: 10,
        }
    }
}

/// The construction plane's axes.
type Axes = [P3; 3];

impl Session {
    /// Is a radius asked for, so that a number is an answer?
    fn asks_radius(&self) -> bool {
        self.first.is_some()
            || (matches!(self.by, By::Center | By::Vertical) && self.points.len() == 1)
    }

    pub(super) fn options(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if self.asks_radius() {
            out.push(if self.diameter { "Radius" } else { "Diameter" }.into());
        } else if self.points.is_empty() {
            let ways = [
                ("Center", By::Center),
                ("Vertical", By::Vertical),
                ("2Point", By::TwoPoint),
                ("3Point", By::ThreePoint),
            ];
            let others = ways.iter().filter(|(_, by)| *by != self.by);
            out.extend(others.map(|(name, _)| (*name).to_string()));
        }
        let fix = if self.fix_inner { "Yes" } else { "No" };
        out.push(format!("FixInnerDimension={fix}"));
        out.push(format!("AroundFaces={}", self.around));
        out.push(format!("VerticalFaces={}", self.vertical));
        out
    }

    pub(super) fn prompt(&self) -> String {
        let size = if self.diameter { "diameter" } else { "radius" };
        if self.first.is_some() {
            let which = if self.fix_inner { "Outer" } else { "Second" };
            return format!("{which} {size}:");
        }
        match (self.by, self.points.len()) {
            (By::Center, 0) => "Center of torus:".into(),
            (By::Vertical, 0) => "Center of vertical torus:".into(),
            (By::Center | By::Vertical, _) if self.fix_inner => format!("Inner {size}:"),
            (By::Center | By::Vertical, _) if self.diameter => "Diameter:".into(),
            (By::Center | By::Vertical, _) => "Radius:".into(),
            (By::TwoPoint, 0) => "Start of diameter:".into(),
            (By::TwoPoint, _) => "End of diameter:".into(),
            (By::ThreePoint, 0) => "First point on circle:".into(),
            (By::ThreePoint, 1) => "Second point on circle:".into(),
            (By::ThreePoint, _) => "Third point on circle:".into(),
        }
    }

    /// The first circle with `q` as the last of its points.
    fn circle(&self, q: P3, axes: Axes) -> Option<Result<Circle, Refused>> {
        Some(match (self.by, &self.points[..]) {
            (By::Center, [c]) => Circle::around(*c, axes, dist(*c, q)),
            (By::Vertical, [c]) => Circle::upright(*c, axes, q),
            (By::TwoPoint, [a]) => Circle::on_diameter(*a, q, axes[2]),
            (By::ThreePoint, [a, b]) => Circle::through(*a, *b, q),
            _ => return None,
        })
    }

    /// The radius of the second circle, or with `FixInnerDimension` the outer one, through `q`.
    fn radius_to(&self, first: &Circle, q: P3) -> f64 {
        if self.fix_inner {
            first.from_axis(q)
        } else {
            first.distance(q)
        }
    }

    fn torus(&self, first: Circle, second: f64) -> Result<(Vec<P3>, Vec<[u32; 4]>), Refused> {
        let (base, minor) = if self.fix_inner {
            from_inner(first, second)?
        } else {
            (first, second)
        };
        let m = mesh_torus(&base, minor, self.around, self.vertical)?;
        Ok((m.vertices, m.faces))
    }

    /// What is known so far, with the cursor as the next answer.
    pub(super) fn wires(&self, cursor: Option<P3>, axes: Axes) -> Vec<Vec<P3>> {
        let drawn = |c: Circle| vec![c.drawn(DRAWN)];
        let Some(first) = self.first else {
            let circle = cursor.and_then(|q| self.circle(q, axes));
            return circle.and_then(Result::ok).map_or_else(Vec::new, drawn);
        };
        let mut out = drawn(first);
        if u64::from(self.around) * u64::from(self.vertical) <= PREVIEW_FACES {
            let torus = cursor.map(|q| self.torus(first, self.radius_to(&first, q)));
            if let Some(Ok((v, faces))) = torus {
                // Two sides of each quad are all edges once.
                let at = |i: u32| v[i as usize];
                out.extend(faces.iter().map(|f| vec![at(f[3]), at(f[0]), at(f[1])]));
            }
        }
        out
    }
}

impl App {
    pub(super) fn mesh_torus_axes(&self) -> Axes {
        let [_, x, y, z] = self.scene.camera().cplane;
        [x, y, z]
    }

    fn mesh_torus_refuse(&mut self, e: Refused) -> Changed {
        self.curve_tool_say(format!("{NAME}: {}; nothing added", e.reason()), false)
    }

    /// A typed answer that is no option.
    pub(super) fn mesh_torus_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let axes = self.mesh_torus_axes();
        let s = &self.crv_tool.as_ref().expect("running").mesh_torus;
        if let (true, Ok(v)) = (s.asks_radius(), text.parse::<f64>()) {
            let radius = if s.diameter { v / 2.0 } else { v };
            if let Some(first) = s.first {
                return self.mesh_torus_build(first, radius);
            }
            let center = s.points[0];
            let made = if s.by == By::Vertical {
                // Along the plane's x axis; the sign of a radius is not a direction.
                let to = [0, 1, 2].map(|i| center[i] + radius.max(0.0) * axes[0][i]);
                Circle::upright(center, axes, to)
            } else {
                Circle::around(center, axes, radius)
            };
            return self.mesh_torus_first(made);
        }
        match typed_point(text) {
            Some(q) => self.mesh_torus_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    pub(super) fn mesh_torus_point(&mut self, q: P3) -> Changed {
        let axes = self.mesh_torus_axes();
        let s = &mut self.crv_tool.as_mut().expect("running").mesh_torus;
        if let Some(first) = s.first {
            let radius = s.radius_to(&first, q);
            return self.mesh_torus_build(first, radius);
        }
        if let Some(made) = s.circle(q, axes) {
            return self.mesh_torus_first(made);
        }
        s.points.push(q);
        self.sync();
        quiet()
    }

    fn mesh_torus_first(&mut self, made: Result<Circle, Refused>) -> Changed {
        match made {
            Ok(c) => {
                self.crv_tool.as_mut().expect("running").mesh_torus.first = Some(c);
                self.sync();
                quiet()
            }
            Err(e) => self.mesh_torus_refuse(e),
        }
    }

    pub(super) fn mesh_torus_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let s = &mut self.crv_tool.as_mut().expect("running").mesh_torus;
        match opt {
            "Center" => s.by = By::Center,
            "Vertical" => s.by = By::Vertical,
            "2Point" => s.by = By::TwoPoint,
            "3Point" => s.by = By::ThreePoint,
            "Diameter" => s.diameter = true,
            "Radius" => s.diameter = false,
            "FixInnerDimension" => match yes(value, s.fix_inner) {
                Some(v) => s.fix_inner = v,
                None => {
                    return self.curve_tool_say(format!("{NAME}: {opt} must be Yes or No"), false)
                }
            },
            _ => {
                let given = value.and_then(|v| v.parse::<u32>().ok());
                let Some(n) = given.filter(|n| *n >= MIN_FACES) else {
                    let what = format!("{NAME}: {opt} is a whole number of at least {MIN_FACES}");
                    return self.curve_tool_say(what, false);
                };
                if opt == "AroundFaces" {
                    s.around = n;
                } else {
                    s.vertical = n;
                }
            }
        }
        self.sync();
        quiet()
    }

    fn mesh_torus_build(&mut self, first: Circle, second: f64) -> Changed {
        let s = &self.crv_tool.as_ref().expect("running").mesh_torus;
        let (vertices, faces) = match s.torus(first, second) {
            Ok(m) => m,
            Err(e) => return self.mesh_torus_refuse(e),
        };
        let count = (vertices.len(), faces.len());
        match self.mesh_torus_add(vertices, &faces) {
            Ok(()) => {
                let (v, f) = count;
                self.curve_tool_end(
                    format!("{NAME}: added a mesh of {v} vertices, {f} quads"),
                    true,
                )
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    /// The display holds triangles only, so the quads go to the document as the object's
    /// own archive, with its vertex normals.
    fn mesh_torus_add(&mut self, vertices: Vec<P3>, faces: &[[u32; 4]]) -> Result<(), String> {
        self.ensure_authority()?;
        let archive = hd::build::mesh_with_vertex_normals(&vertices, faces)
            .map_err(|e| e.message().trim().to_string())?;
        let triangles = (faces.iter())
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect();
        let shown = Geometry::Mesh {
            vertices,
            triangles,
        };
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let added = self.add_named(NAME, vec![shown], vec![None]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        added.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn run(text: &str) -> App {
        let mut a = app();
        typed(&mut a, &format!("MeshTorus\n{text}\n"));
        a
    }

    /// The only object, as displayed and as stored: vertices, quads and vertex normals.
    fn mesh(a: &App) -> (Vec<P3>, Vec<[u32; 4]>, Vec<P3>) {
        assert!(a.crv_tool.is_none(), "{}", last(a));
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(a));
        let o = &a.scene.doc.objects[0];
        let Geometry::Mesh {
            vertices,
            triangles,
        } = &o.geometry
        else {
            panic!()
        };
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let bytes = doc.geometry_archive(hd::Id(o.id)).unwrap();
        let m = hd::testing::mesh_parts(&bytes).unwrap();
        assert_eq!(triangles.len(), 2 * m.faces.len());
        (vertices.clone(), m.faces, m.normals)
    }

    /// The largest difference from `minor` in the distance of the vertices from the circle.
    fn off(v: &[P3], center: P3, axis: P3, major: f64, minor: f64) -> f64 {
        v.iter()
            .map(|p| {
                let d = [0, 1, 2].map(|i| p[i] - center[i]);
                let h: f64 = (0..3).map(|i| d[i] * axis[i]).sum();
                let rho = (d.iter().map(|x| x * x).sum::<f64>() - h * h)
                    .max(0.0)
                    .sqrt();
                ((rho - major).hypot(h) - minor).abs()
            })
            .fold(0.0, f64::max)
    }

    const Z: P3 = [0., 0., 1.];

    /// Acceptance 1 and 2: the counts, closed, on the torus, with outward vertex normals.
    #[test]
    fn mesh_torus_of_eight_by_four_faces() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = run("AroundFaces=8\nVerticalFaces=4\n0,0,0\n5\n1");
        assert_eq!(last(&a), "MeshTorus: added a mesh of 32 vertices, 32 quads");
        let (v, faces, normals) = mesh(&a);
        assert_eq!((v.len(), faces.len(), normals.len()), (32, 32, 32));
        assert!(off(&v, [0.; 3], Z, 5.0, 1.0) < 1e-6);
        // Eight around the outside, four on each second circle.
        let outside = v.iter().filter(|p| p[0].hypot(p[1]) > 5.9);
        assert_eq!(outside.count(), 8);
        let mut edges = std::collections::BTreeSet::new();
        for f in &faces {
            for k in 0..4 {
                assert!(edges.insert((f[k], f[(k + 1) % 4])), "wound alike");
            }
        }
        assert!(
            edges.iter().all(|(a, b)| edges.contains(&(*b, *a))),
            "closed"
        );
        assert_eq!(v.len() + faces.len(), edges.len() / 2);
        for (p, n) in v.iter().zip(&normals) {
            let rho = p[0].hypot(p[1]);
            let out = [p[0] - 5. * p[0] / rho, p[1] - 5. * p[1] / rho, p[2]];
            let along: f64 = (0..3).map(|i| out[i] * n[i]).sum();
            assert!(along > 0.9, "{p:?} {n:?}");
        }
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Acceptance 3: the inner and the outer radius.
    #[test]
    fn mesh_torus_with_the_inner_dimension_fixed() {
        for text in [
            "FixInnerDimension=Yes\n0,0,0\n4\n6",
            "0,0,0\nFixInnerDimension\n0,4,0\n6,0,3",
            "0,0,0\nDiameter\n8\nFixInnerDimension\n12",
        ] {
            let (v, ..) = mesh(&run(text));
            assert_eq!(v.len(), 100);
            assert!(off(&v, [0.; 3], Z, 5.0, 1.0) < 1e-6, "{text}");
        }
        let a = run("FixInnerDimension=Yes\n0,0,0\n4\n3");
        let what =
            "MeshTorus: the outer radius must be larger than the inner radius; nothing added";
        assert_eq!(last(&a), what);
        assert_eq!(a.prompt().split(" (").next(), Some("Outer radius"));
    }

    /// Acceptance 4, and what else gives no torus; the question is asked again.
    #[test]
    fn mesh_torus_refuses_a_second_radius_too_large() {
        let mut a = run("0,0,0\n5\n5");
        assert_eq!(
            last(&a),
            "MeshTorus: the second radius must be smaller than the first, or the torus \
             intersects itself; nothing added"
        );
        assert!(a.scene.doc.objects.is_empty() && a.crv_tool.is_some());
        typed(&mut a, "0\n");
        assert_eq!(
            last(&a),
            "MeshTorus: the second radius must be above zero; nothing added"
        );
        typed(&mut a, "1\n");
        assert_eq!(mesh(&a).0.len(), 100);
        for text in [
            "0,0,0\n0",
            "0,0,0\n-2",
            "Vertical\n0,0,0\n-2",
            "3Point\n0,0,0\n1,1,0\n2,2,0",
        ] {
            let a = run(text);
            assert_eq!(
                last(&a),
                "MeshTorus: that gives no base circle; nothing added",
                "{text}"
            );
            assert!(a.crv_tool.is_some());
        }
    }

    /// Every way to give the base circle.
    #[test]
    fn mesh_torus_base_circles() {
        let cases: [(&str, P3, P3); 7] = [
            ("1,2,3\n4,6,3\n0.5", [1., 2., 3.], Z),
            ("1,2,3\nDiameter\n10\n1", [1., 2., 3.], Z),
            ("1,2,3\nDiameter\nRadius\n5\n6,2,3.5", [1., 2., 3.], Z),
            ("Vertical\n1,2,3\n5\n0.5", [1., 2., 3.], [0., 1., 0.]),
            ("Vertical\n1,2,3\n1,7,3\n0.5", [1., 2., 3.], [1., 0., 0.]),
            ("2Point\n0,0,0\n0,10,0\n0,10.5,0", [0., 5., 0.], Z),
            (
                "3Point\n5,0,0\n0,0,5\n-5,0,0\n5.5,0,0",
                [0.; 3],
                [0., 1., 0.],
            ),
        ];
        for (text, center, axis) in cases {
            let (v, ..) = mesh(&run(text));
            assert!(off(&v, center, axis, 5.0, 0.5) < 1e-6, "{text}");
        }
    }

    /// The plane is the construction plane's; the prompts and options follow the answers.
    #[test]
    fn mesh_torus_on_another_plane_and_its_prompts() {
        let mut a = app();
        a.scene.camera_mut().cplane = [[0.; 3], [0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
        let counts = "FixInnerDimension=No  AroundFaces=10  VerticalFaces=10 ):";
        typed(&mut a, "MeshTorus\n");
        let ways = "Center of torus ( Vertical  2Point  3Point  ";
        assert_eq!(a.prompt(), format!("{ways}{counts}"));
        typed(&mut a, "2Point\n");
        let ways = "Start of diameter ( Center  Vertical  3Point  ";
        assert_eq!(a.prompt(), format!("{ways}{counts}"));
        typed(&mut a, "Center\nVerticalFaces=2\n");
        let what = "MeshTorus: VerticalFaces is a whole number of at least 3";
        assert_eq!(last(&a), what);
        typed(&mut a, "FixInnerDimension=Maybe\n");
        assert_eq!(last(&a), "MeshTorus: FixInnerDimension must be Yes or No");
        typed(&mut a, "0,0,0\n");
        assert_eq!(a.prompt(), format!("Radius ( Diameter  {counts}"));
        assert_eq!(
            a.curve_tool_wires(Some([0., 3., 0.])),
            [a.curve_tool_wires(Some([0., 0., 3.]))[0].clone()]
        );
        typed(&mut a, "Wide\n");
        assert_eq!(last(&a), "Unknown answer \"Wide\"");
        typed(&mut a, "5\n");
        assert_eq!(a.prompt(), format!("Second radius ( Diameter  {counts}"));
        // The base circle, and with the cursor the faces to come.
        assert_eq!(a.curve_tool_wires(None).len(), 1);
        assert_eq!(a.curve_tool_wires(Some([0., 6., 0.])).len(), 101);
        typed(&mut a, "1\n");
        let (v, ..) = mesh(&a);
        assert!(off(&v, [0.; 3], [1., 0., 0.], 5.0, 1.0) < 1e-6);
        typed(&mut a, "MeshTorus\n\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
