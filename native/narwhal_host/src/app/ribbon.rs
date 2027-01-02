//! SPDX-License-Identifier: GPL-3.0-or-later
//! Ribbon (#1459): the surface between an open curve and its offset
//! (`narwhal_pure_core::ribbon`), as ONE Undo step. The faces are built by openNURBS with
//! the curve's own pieces as their edges; nothing is meshed.
//!
//! OURS: a number at the side prompt sets Distance, as in Offset; the options that a choice
//! leaves without use are not shown; every face looks along the normal of the offset plane;
//! the wording.
use super::*;
use crate::app::curves1::approx_deviation;
use crate::app::effects_curves::{brep_made, curve_of_nc, nc_of};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::offset_corners::{
    CORNER_CHAMFER, CORNER_ROUND, CORNER_SHARP, CORNER_SMOOTH,
};
use narwhal_pure_core::ribbon::{ribbon, ribbon_closed, Request, Ribbon};

const CORNERS: [(&str, u32); 4] = [
    ("Sharp", CORNER_SHARP),
    ("Round", CORNER_ROUND),
    ("Smooth", CORNER_SMOOTH),
    ("Chamfer", CORNER_CHAMFER),
];
/// How far apart the openNURBS brep may have an edge and its vertices.
const BREP_TOLERANCE: f64 = 1e-6;

pub(super) struct Session {
    distance: f64,
    corner: usize,
    /// The model tolerance until another one is typed.
    tolerance: Option<f64>,
    through_point: bool,
    both_sides: bool,
    loose: bool,
    in_cplane: bool,
    input_layer: bool,
    /// RibbonOffset SurfaceType=None: the offset curve only, no surface.
    surface_none: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            distance: 1.0,
            corner: 0,
            tolerance: None,
            through_point: false,
            both_sides: false,
            loose: false,
            in_cplane: false,
            input_layer: false,
            surface_none: false,
        }
    }
}

pub(super) fn prompt(r: &Running) -> &'static str {
    match (r.first, r.ribbon.through_point) {
        (None, _) => "Select an open curve:",
        (_, false) => "Side of the curve:",
        (_, true) => "Point to go through:",
    }
}

fn above_zero(option: &str, value: Option<String>) -> Result<f64, String> {
    value
        .and_then(|v| v.parse().ok())
        .filter(|v: &f64| v.is_finite() && *v > 0.0)
        .ok_or(format!("{option} needs a number above 0, as {option}=2"))
}

impl Session {
    /// RibbonOffset (#1910): MEASURED help options "Offset distance" (positive only), "Blend
    /// radius", the offset curve kept, rebuilt or refitted, and the surface method None /
    /// Sweep 2 / Mixed Sweep2 / NetworkSrf, Align cross sections. OURS (flagged): the
    /// implemented subset is Distance, BlendRadius=0 (sharp corners) and SurfaceType=Ruled
    /// (the ruled surface the help says the extra curves come from); every other choice is
    /// refused by name. OutputLayer is Ribbon's.
    pub(super) fn offset_options(&self) -> Vec<String> {
        let layer = if self.input_layer { "Input" } else { "Current" };
        vec![
            format!("Distance={}", py_format_g(self.distance)),
            "BlendRadius=0".to_string(),
            format!(
                "SurfaceType={}",
                if self.surface_none { "None" } else { "Ruled" }
            ),
            format!("OutputLayer={layer}"),
        ]
    }

    pub(super) fn set_offset(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let v = value.clone().unwrap_or_default();
        match option {
            "Distance" | "OutputLayer" => self.set(option, value),
            "BlendRadius" => match v.parse::<f64>() {
                Ok(0.0) => Ok(()),
                Ok(x) if x > 0.0 => Err("a blend radius above 0 is not implemented yet; \
                                         BlendRadius=0 keeps the corners sharp"
                    .into()),
                _ => Err("BlendRadius needs a number, 0 or above".into()),
            },
            "SurfaceType" => match v.to_ascii_lowercase().as_str() {
                "" | "ruled" => {
                    self.surface_none = false;
                    Ok(())
                }
                // MEASURED help: "Creates the offset curve but not the ribbon surface."
                "none" => {
                    self.surface_none = true;
                    Ok(())
                }
                "sweep2" | "addslash" | "mixed" | "aligncrosssections" => Err(format!(
                    "SurfaceType={v} is not implemented yet; Ruled and None are"
                )),
                _ => Err("SurfaceType is Ruled, None or Sweep2".into()),
            },
            "Rebuild" | "Refit" | "Preview" | "OutputCrossSections" | "OutputCurveSegments" => {
                Err(format!("{option} is not implemented yet"))
            }
            _ => Err(format!("unknown option {option}")),
        }
    }

    pub(super) fn options(&self, tolerance: f64) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let mut out = Vec::new();
        if !self.through_point {
            out.push(format!("Distance={}", py_format_g(self.distance)));
        }
        if !self.loose {
            let tolerance = self.tolerance.unwrap_or(tolerance);
            out.push(format!("Corner={}", CORNERS[self.corner].0));
            out.push(format!("Tolerance={}", py_format_g(tolerance)));
        }
        out.push(format!("Loose={}", yn(self.loose)));
        out.push(format!("ThroughPoint={}", yn(self.through_point)));
        out.push(format!("BothSides={}", yn(self.both_sides)));
        out.push(format!("InCPlane={}", yn(self.in_cplane)));
        let layer = if self.input_layer { "Input" } else { "Current" };
        out.push(format!("OutputLayer={layer}"));
        out
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let flag = match option {
            "Distance" => {
                self.distance = above_zero(option, value)?;
                return Ok(());
            }
            "Tolerance" => {
                self.tolerance = Some(above_zero(option, value)?);
                return Ok(());
            }
            "Corner" => {
                self.corner = match value {
                    None => (self.corner + 1) % CORNERS.len(),
                    Some(v) => CORNERS
                        .iter()
                        .position(|(n, _)| n.eq_ignore_ascii_case(&v))
                        .ok_or("Corner is Sharp, Round, Smooth or Chamfer")?,
                };
                return Ok(());
            }
            "OutputLayer" => {
                self.input_layer = match value.map(|v| v.to_ascii_lowercase()).as_deref() {
                    None => !self.input_layer,
                    Some("input") => true,
                    Some("current") => false,
                    Some(_) => return Err("OutputLayer is Current or Input".into()),
                };
                return Ok(());
            }
            "Loose" => &mut self.loose,
            "ThroughPoint" => &mut self.through_point,
            "BothSides" => &mut self.both_sides,
            _ => &mut self.in_cplane,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }
}

impl App {
    /// The curve is chosen: the side is next.
    pub(super) fn ribbon_begin(&mut self, ids: &[hd::Id]) -> Changed {
        self.scene.selected.clear();
        let offset = self
            .crv_tool
            .as_ref()
            .is_some_and(|r| r.kind == Kind::RibbonOffset);
        let cmd = if offset { "RibbonOffset" } else { "Ribbon" };
        let [id] = ids else {
            return self.curve_tool_say(format!("{cmd}: select one curve"), false);
        };
        let what = match self.geometry_of(*id) {
            Some(Geometry::Curve(c)) if offset && is_closed(&c) => {
                self.crv_tool.as_mut().expect("running").first = Some(*id);
                self.ask_curve_tool();
                return quiet();
            }
            Some(Geometry::Curve(_)) if offset => "is open; RibbonOffset takes a closed curve",
            Some(Geometry::Curve(c)) if !is_closed(&c) => {
                self.crv_tool.as_mut().expect("running").first = Some(*id);
                self.ask_curve_tool();
                return quiet();
            }
            Some(Geometry::Curve(_)) => "is closed; only open curves are implemented",
            _ => "is not a curve",
        };
        let name = self.label_of(*id);
        self.curve_tool_say(format!("{cmd}: '{name}' {what}"), false)
    }

    /// A number at the side prompt.
    pub(super) fn ribbon_width(&mut self, width: f64) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if r.ribbon.through_point {
            let e = "Ribbon: ThroughPoint=Yes takes the distance from the point";
            return self.curve_tool_say(e.into(), false);
        }
        match r.ribbon.set("Distance", Some(width.to_string())) {
            Ok(()) => {
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_say(format!("Ribbon: {e}"), false),
        }
    }

    fn ribbon_at(&self, r: &Running, at: P3) -> Result<Ribbon, String> {
        let id = r.first.ok_or("there is no curve")?;
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return Err("the curve is gone".into());
        };
        let s = &r.ribbon;
        let request = Request {
            distance: s.distance,
            through_point: s.through_point,
            both_sides: s.both_sides,
            loose: s.loose,
            corner: CORNERS[s.corner].1,
            tolerance: s.tolerance.unwrap_or(r.document_tolerance),
            normal: s.in_cplane.then(|| self.scene.camera().cplane[3]),
        };
        if r.kind == Kind::RibbonOffset {
            return ribbon_closed(&nc_of(&c), at, &request);
        }
        ribbon(&nc_of(&c), at, &request)
    }

    /// The edges a click at `cursor` would give.
    pub(super) fn ribbon_wires(&self, r: &Running, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let made = cursor.and_then(|q| self.ribbon_at(r, q).ok());
        made.map_or_else(Vec::new, |b| {
            b.shells.iter().flat_map(|s| s.wires()).collect()
        })
    }

    /// The side, or the point to go through, is picked. What cannot be made keeps the prompt.
    pub(super) fn ribbon_run(&mut self, at: P3) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let made = self.ribbon_at(r, at);
        match made.and_then(|b| self.ribbon_add(b)) {
            Ok(said) => self.curve_tool_end(said, true),
            Err(e) => {
                let cmd = self.crv_tool.as_ref().map_or("Ribbon", |r| r.kind.name());
                self.curve_tool_say(format!("{cmd}: {e}. Nothing was created."), false)
            }
        }
    }

    fn ribbon_add(&mut self, b: Ribbon) -> Result<String, String> {
        let r = self.crv_tool.as_ref().expect("running");
        let (input, loose) = (r.ribbon.input_layer, r.ribbon.loose);
        let layer = match (input, r.first, &self.history.authority) {
            (true, Some(id), Some(a)) => a.doc.object(id).map(|o| o.attributes.layer),
            _ => None,
        };
        let none = r.kind == Kind::RibbonOffset && r.ribbon.surface_none;
        let tol = r.ribbon.tolerance.unwrap_or(r.document_tolerance);
        if none {
            let pieces: Vec<NurbsCurve> = b.offset_curves().iter().map(curve_of_nc).collect();
            let made = crate::app::effects_curves::join_chains(&pieces, tol)?
                .into_iter()
                .map(|m| (m, layer))
                .collect();
            let names = self.commit_exact_layered("RibbonOffset", &[], made)?;
            return Ok(format!(
                "Created {} offset curve{} {} away (SurfaceType=None: no surface)",
                names.len(),
                if names.len() == 1 { "" } else { "s" },
                py_format_g(b.distance)
            ));
        }
        let faces: usize = b.shells.iter().map(|s| s.faces.len()).sum();
        let made = b
            .shells
            .iter()
            .map(|s| Ok((brep_made(&s.describe(BREP_TOLERANCE))?, layer)))
            .collect::<Result<Vec<_>, String>>()?;
        let cmd = r.kind.name();
        let names = self.commit_exact_layered(cmd, &[], made)?;
        let one = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let mut said = format!(
            "Created {} of {}, {} wide",
            one(names.len(), "ribbon"),
            one(faces, "face"),
            py_format_g(b.distance)
        );
        if let Some(off) = b.deviation {
            let how = if loose { " (loose)" } else { "" };
            said += &format!(
                "; offset of a free-form curve{how}, {}",
                approx_deviation(off)
            );
        }
        Ok(said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::Face;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, c: NurbsCurve) -> String {
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    fn polyline(p: &[P3]) -> NurbsCurve {
        NurbsCurve {
            order: 2,
            knots: (0..p.len()).map(|i| i as f64).collect(),
            cvs: p.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            rational: false,
        }
    }

    fn line(a: &mut App) -> String {
        put(a, polyline(&[[0.0; 3], [10.0, 0.0, 0.0]]))
    }

    fn bent(a: &mut App) -> String {
        put(
            a,
            polyline(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]),
        )
    }

    /// The faces and edges of the object at `k`, which openNURBS reads back as valid.
    fn brep(a: &App, k: usize) -> (Vec<Face>, usize) {
        let o = &a.scene.doc.objects[k];
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let bytes = doc.geometry_archive(hd::Id(o.id)).unwrap();
        let why = hd::testing::geometry_invalid_reason(&bytes).unwrap();
        assert_eq!(why, None);
        match &o.geometry {
            Geometry::Brep { faces, edges } => (faces.clone(), edges.len()),
            g => panic!("{g:?}"),
        }
    }

    /// The control points of a face without their weights, the curve's row first.
    fn rows(f: &Face) -> [Vec<P3>; 2] {
        let s = &f.surface;
        assert_eq!((s.order[1], s.count[1]), (2, 2), "degree 1 across");
        [0, 1].map(|j| {
            (0..s.count[0])
                .map(|i| {
                    let p = &s.cvs[4 * (2 * i + j)..];
                    [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
                })
                .collect()
        })
    }

    /// RibbonOffset (#1910) acceptance: a circle of radius 10 offset outward by 2 is one
    /// exact flat face whose edges are the circles of radius 10 and 12 (openNURBS reads the
    /// closed face back as valid), ONE Undo step; a zero or negative distance is refused.
    #[test]
    fn ribbon_offset_of_a_circle_is_an_exact_annulus() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n10\n");
        let c = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(&mut a, &format!("RibbonOffset\n{c}\n"));
        let ask = a.curve_tool_prompt().unwrap();
        for w in [
            "Side to offset",
            "Distance=1",
            "BlendRadius=0",
            "SurfaceType=Ruled",
        ] {
            assert!(ask.contains(w), "{ask}");
        }
        for (line, answer) in [
            ("-2", "Distance needs a number above 0"),
            ("0", "Distance needs a number above 0"),
            ("Distance=0", "Distance needs a number above 0"),
            ("BlendRadius=1", "not implemented yet"),
            (
                "SurfaceType=Sweep2",
                "SurfaceType=Sweep2 is not implemented yet",
            ),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(said(&a).contains(answer), "{line}: {}", said(&a));
        }
        assert_eq!(undos(&a), before);
        typed(&mut a, "2\n20,0,0\n");
        assert_eq!(said(&a), "Created 1 ribbon of 1 face, 2 wide");
        let (faces, _) = brep(&a, 1);
        assert_eq!(faces.len(), 1);
        let s = &faces[0].surface;
        assert!(s.rational);
        for j in 0..2 {
            for i in 0..s.count[0] {
                let p = &s.cvs[4 * (2 * i + j)..];
                assert_eq!(p[2], 0.0, "flat");
            }
        }
        // Both rows lie on their circles: the edges are exact circles of 10 and 12.
        let edges: Vec<NurbsCurve> = match &a.scene.doc.objects[1].geometry {
            Geometry::Brep { edges, .. } => edges.clone(),
            g => panic!("{g:?}"),
        };
        let mut radii: Vec<f64> = edges
            .iter()
            .filter(|e| e.rational)
            .map(|e| {
                // The circle form: points of weight 1 on the circle, of weight sqrt(1/2)
                // at the corners of its square (radius r sqrt 2), all in z = 0.
                let w = 0.5f64.sqrt();
                let mut r = f64::NAN;
                for q in e.cvs.chunks(4) {
                    let p = [q[0] / q[3], q[1] / q[3], q[2] / q[3]];
                    let d = (p[0] * p[0] + p[1] * p[1]).sqrt();
                    assert_eq!(p[2], 0.0);
                    if (q[3] - 1.0).abs() < 1e-12 {
                        r = d;
                    } else {
                        assert!((q[3] - w).abs() < 1e-12, "{q:?}");
                        assert!((d - r * 2f64.sqrt()).abs() < 1e-9, "{q:?} {r}");
                    }
                }
                r
            })
            .collect();
        radii.sort_by(f64::total_cmp);
        assert_eq!(radii.len(), 2);
        assert!(
            (radii[0] - 10.0).abs() < 1e-9 && (radii[1] - 12.0).abs() < 1e-9,
            "{radii:?}"
        );
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// MEASURED help SurfaceType=None: "Creates the offset curve but not the ribbon
    /// surface." A closed square 4 x 4 offset 1 outward is one closed curve, no surface.
    #[test]
    fn ribbon_offset_surface_type_none_adds_only_the_offset_curve() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,4,0\n0,4,0\nClose\n");
        let c = a.scene.doc.objects[0].id_string();
        let before = undos(&a);
        typed(&mut a, &format!("RibbonOffset\n{c}\nSurfaceType=None\n"));
        let ask = a.curve_tool_prompt().unwrap();
        assert!(ask.contains("SurfaceType=None"), "{ask}");
        typed(&mut a, "1\n10,2,0\n");
        assert!(
            said(&a).starts_with("Created 1 offset curve 1 away"),
            "{}",
            said(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        let Geometry::Curve(k) = &a.scene.doc.objects[1].geometry else {
            panic!("not a curve: {:?}", a.scene.doc.objects[1].geometry)
        };
        let ends = |i: usize| {
            [
                k.cvs[4 * i] / k.cvs[4 * i + 3],
                k.cvs[4 * i + 1] / k.cvs[4 * i + 3],
            ]
        };
        let n = k.cvs.len() / 4;
        assert_eq!(ends(0), ends(n - 1), "closed");
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for i in 0..n {
            let p = ends(i);
            for j in 0..2 {
                lo[j] = lo[j].min(p[j]);
                hi[j] = hi[j].max(p[j]);
            }
        }
        assert!(
            (lo[0] + 1.0).abs() < 1e-9 && (hi[0] - 5.0).abs() < 1e-9,
            "{lo:?} {hi:?}"
        );
        assert!(
            (lo[1] + 1.0).abs() < 1e-9 && (hi[1] - 5.0).abs() < 1e-9,
            "{lo:?} {hi:?}"
        );
        assert_eq!(undos(&a), before + 1, "one Undo step");
    }

    /// RibbonOffset takes a closed curve only.
    #[test]
    fn ribbon_offset_refuses_an_open_curve() {
        let mut a = app();
        let c = line(&mut a);
        typed(&mut a, &format!("RibbonOffset\n{c}\n"));
        assert!(
            said(&a).contains("is open; RibbonOffset takes a closed curve"),
            "{}",
            said(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn ribbon_of_a_line_is_one_flat_face() {
        let mut a = app();
        let c = line(&mut a);
        let before = undos(&a);
        typed(&mut a, &format!("Ribbon\n{c}\nDistance=2\n4,5\n"));
        assert_eq!(said(&a), "Created 1 ribbon of 1 face, 2 wide");
        let (faces, edges) = brep(&a, 1);
        assert_eq!((faces.len(), edges), (1, 4));
        assert_eq!(faces[0].surface.order, [2, 2]);
        // Corners (0,0), (10,0), (10,2) and (0,2): an area of 20.
        assert_eq!(
            rows(&faces[0]),
            [
                vec![[0.0; 3], [10.0, 0.0, 0.0]],
                vec![[0.0, 2.0, 0.0], [10.0, 2.0, 0.0]]
            ]
        );
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn ribbon_of_an_arc_is_exact() {
        let mut a = app();
        let w = 0.5f64.sqrt();
        let quarter = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![5., 0., 0., 1., 5. * w, 5. * w, 0., w, 0., 5., 0., 1.],
            rational: true,
        };
        let c = put(&mut a, quarter);
        typed(&mut a, &format!("Ribbon\n{c}\n9,9\n"));
        assert_eq!(said(&a), "Created 1 ribbon of 1 face, 1 wide");
        let (faces, _) = brep(&a, 1);
        let s = &faces[0].surface;
        // Degree 2 along, one rational span: no strips.
        assert_eq!((s.order, s.count), ([3, 2], [3, 2]));
        assert_eq!(s.cvs[4 * 2 + 3], w);
        let radius = |j: usize, t: f64| {
            let cvs: Vec<f64> = (0..3)
                .flat_map(|i| s.cvs[4 * (2 * i + j)..][..4].to_vec())
                .collect();
            let p = narwhal_pure_core::nearest::Nurbs::new(3, &s.knots[0], &cvs, true)
                .unwrap()
                .point(t);
            p[0].hypot(p[1])
        };
        // Between concentric arcs of radius 5 and 6 about the origin the area is
        // (36 - 25) * pi / 4 = 1 * pi/2 * 5.5.
        for i in 0..=16 {
            let t = i as f64 / 16.0;
            assert!((radius(0, t) - 5.0).abs() < 1e-12);
            assert!((radius(1, t) - 6.0).abs() < 1e-12);
        }
    }

    #[test]
    fn ribbon_both_sides_is_one_joined_surface() {
        let mut a = app();
        let c = line(&mut a);
        typed(&mut a, &format!("Ribbon\n{c}\n2\nBothSides=Yes\n4,5\n"));
        assert_eq!(said(&a), "Created 1 ribbon of 2 faces, 2 wide");
        assert_eq!(a.scene.doc.objects.len(), 2);
        let (faces, edges) = brep(&a, 1);
        // The curve is an edge of both.
        assert_eq!((faces.len(), edges), (2, 7));
        let far: Vec<f64> = faces.iter().map(|f| rows(f)[1][0][1]).collect();
        assert_eq!(far, [2.0, -2.0]);
    }

    #[test]
    fn ribbon_round_corner_gets_a_third_face() {
        let mut a = app();
        let c = bent(&mut a);
        typed(&mut a, &format!("Ribbon\n{c}\nCorner=Round\n12,-2\n"));
        assert_eq!(said(&a), "Created 1 ribbon of 3 faces, 1 wide");
        let (faces, edges) = brep(&a, 1);
        assert_eq!((faces.len(), edges), (3, 9));
        // The arc's face runs from the corner itself.
        assert_eq!(faces[1].surface.order, [3, 2]);
        let [corner, arc] = rows(&faces[1]);
        assert!(corner.iter().all(|p| dist(*p, [10.0, 0.0, 0.0]) < 1e-12));
        assert!(dist(arc[0], [10.0, -1.0, 0.0]) < 1e-12);
        assert!(dist(arc[2], [11.0, 0.0, 0.0]) < 1e-12);
        // Sharp has two, loose two ribbons.
        typed(&mut a, &format!("Ribbon\n{c}\nCorner=Sharp\n12,-2\n"));
        assert_eq!(said(&a), "Created 1 ribbon of 2 faces, 1 wide");
        let before = undos(&a);
        typed(&mut a, &format!("Ribbon\n{c}\nLoose=Yes\n12,-2\n"));
        assert_eq!(said(&a), "Created 2 ribbons of 2 faces, 1 wide");
        assert_eq!(undos(&a), before + 1);
    }

    #[test]
    fn ribbon_free_form_says_it_is_approximate() {
        let mut a = app();
        let c = put(
            &mut a,
            NurbsCurve {
                order: 4,
                knots: vec![0., 0., 0., 1., 1., 1.],
                cvs: vec![
                    0., 0., 0., 1., 3., 2., 0., 1., 6., -1., 0., 1., 9., 1., 0., 1.,
                ],
                rational: false,
            },
        );
        typed(&mut a, &format!("Ribbon\n{c}\nTolerance=0.01\n4,5\n"));
        let text = said(&a);
        let start = "Created 1 ribbon of 1 face, 1 wide; offset of a free-form curve, approximate: largest deviation ";
        assert!(text.starts_with(start), "{text}");
        let off: f64 = text.rsplit(' ').next().unwrap().parse().unwrap();
        assert!(off > 0.0 && off <= 0.01, "{text}");
        let coarse = brep(&a, 1).0[0].surface.count[0];
        typed(&mut a, &format!("Ribbon\n{c}\nTolerance=1e-5\n4,5\n"));
        assert!(brep(&a, 2).0[0].surface.count[0] > coarse);
        typed(&mut a, &format!("Ribbon\n{c}\nLoose=Yes\n4,5\n"));
        assert!(
            said(&a).contains(" (loose), approximate: largest deviation "),
            "{}",
            said(&a)
        );
        assert_eq!(brep(&a, 3).0[0].surface.count[0], 4);
    }

    #[test]
    fn ribbon_options_and_refusals() {
        let mut a = app();
        let c = line(&mut a);
        typed(&mut a, "Ribbon\n");
        let ask = a.curve_tool_prompt().unwrap();
        assert!(ask.starts_with("Select an open curve:"), "{ask}");
        let ring = put(
            &mut a,
            polyline(&[[0.0; 3], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0], [0.0; 3]]),
        );
        typed(&mut a, &format!("{ring}\n"));
        assert!(said(&a).contains("is closed; only open"), "{}", said(&a));
        a.history
            .add(&mut a.scene.doc, Geometry::Point([1.0; 3]))
            .unwrap();
        a.scene.rebuild();
        let point = a.scene.doc.objects.last().unwrap().id_string();
        typed(&mut a, &format!("{point}\n"));
        assert!(said(&a).ends_with("is not a curve"), "{}", said(&a));
        typed(&mut a, &format!("{c} {ring}\n"));
        assert_eq!(said(&a), "Ribbon: select one curve");
        typed(&mut a, &format!("{c}\n"));
        let shown = |a: &App| a.curve_tool_prompt().unwrap();
        for w in ["Side of", "Distance=1", "Corner=Sharp", "OutputLayer=Curr"] {
            assert!(shown(&a).contains(w), "{}", shown(&a));
        }
        for (line, answer) in [
            ("-3", "Distance needs a number above 0"),
            ("Tolerance=0", "Tolerance needs a number above 0"),
            ("Corner=Blunt", "Corner is Sharp"),
            ("OutputLayer=Top", "OutputLayer is Current or Input"),
            ("BothSides=Maybe", "BothSides must be Yes or No"),
            ("5,0", "pick a point beside the curve. Nothing was created"),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(said(&a).contains(answer), "{line}: {}", said(&a));
        }
        typed(&mut a, "Loose=Yes\nThroughPoint=Yes\n");
        let now = shown(&a);
        assert!(now.starts_with("Point to go through ("), "{now}");
        assert!(!["Distance", "Corner", "Tolerance"]
            .iter()
            .any(|w| now.contains(w)));
        typed(&mut a, "3\n");
        assert!(said(&a).contains("takes the distance from the point"));
        // Before the click the edges are shown.
        assert_eq!(a.curve_tool_wires(Some([4.0, -3.5, 0.0])).len(), 4);
        assert!(a.curve_tool_wires(None).is_empty());
        let count = a.scene.doc.objects.len();
        typed(&mut a, "4,-3.5\n");
        assert_eq!(said(&a), "Created 1 ribbon of 1 face, 3.5 wide");
        assert_eq!(a.scene.doc.objects.len(), count + 1);
        assert!(a.crv_tool.is_none());
    }

    #[test]
    fn ribbon_plane_and_layer() {
        let mut a = app();
        let c = line(&mut a);
        let layer = |a: &App, k: usize| a.layer_id_of(hd::Id(a.scene.doc.objects[k].id));
        let own = layer(&a, 0);
        let authority = a.history.authority.as_mut().unwrap();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Other".into(),
            ..authority.doc.layers()[0].clone()
        };
        let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        authority.set_current_layer(other).unwrap();
        typed(&mut a, &format!("Ribbon\n{c}\n4,5\n"));
        typed(&mut a, &format!("Ribbon\n{c}\nOutputLayer=Input\n4,5\n"));
        assert_eq!((layer(&a, 1), layer(&a, 2)), (Some(other), own));
        // In a construction plane that stands on X the line's other side is up.
        a.scene.camera_mut().cplane =
            [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
        typed(&mut a, &format!("Ribbon\n{c}\nInCPlane=Yes\n4,0,5\n"));
        assert_eq!(rows(&brep(&a, 3).0[0])[1][0], [0.0, 0.0, 1.0]);
    }
}
