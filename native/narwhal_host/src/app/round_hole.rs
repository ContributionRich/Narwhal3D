// SPDX-License-Identifier: GPL-3.0-or-later
//! RoundHole, run by the host itself (NEW in the native host; `shape_cmds` routes its
//! steps here): drills round holes into an exact solid. Each centre picked on the solid
//! makes one exact OCCT Boolean DIFFERENCE of a `cylinder` recipe tool -- and, for a
//! blind hole with a drill point, a `cone` recipe tip -- so the hole wall is ONE
//! analytic CYLINDER face and the tip ONE CONE face (never facets). Each hole is its own
//! Undo record; the command's `Undo` option takes the last one back.
//!
//! OURS (intended, reported): solids only (open surfaces and meshes are refused by
//! name); defaults Radius 1, Depth 1, DrillPointAngle 180 (a flat bottom), Through=No,
//! Direction=SrfNormal; the centre is the foot of the picked or typed point on the
//! solid's nearest exact face, and the tool starts `2 * radius` outside it along the
//! normal; a direction pointing out of the solid at that face is refused by name;
//! Direction=Pick takes two points (a base, then a second point) and drills every next
//! hole along base -> second, the direction remembered with the other options.
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use serde_json::{json, Value};

/// Sticky RoundHole options between runs.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sticky {
    pub radius: f64,
    pub depth: f64,
    /// The drill point's full angle in degrees; 180 is a flat bottom.
    pub angle: f64,
    pub through: bool,
    /// Direction=CPlaneNormal (else SrfNormal).
    pub cplane: bool,
    /// Direction=Pick: the picked unit direction (wins over `cplane`).
    pub pick: Option<P3>,
    /// Direction=Pick in progress: `Some(None)` waits for the base point, `Some(Some(b))`
    /// for the second point.
    pub picking: Option<Option<P3>>,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: the first values offered.
        Self {
            radius: 1.0,
            depth: 1.0,
            angle: 180.0,
            through: false,
            cplane: false,
            pick: None,
            picking: None,
        }
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
    let l = dot(a, a).sqrt();
    (l > 1e-12).then(|| mul(a, 1.0 / l))
}

/// A recipe's row-major placement: local X, Y, Z = `u`, `v`, `d` at `o`.
fn xform(o: P3, d: P3) -> Vec<f64> {
    // Any X perpendicular to the axis: the world axis least along it.
    let w = if d[0].abs() <= d[1].abs() && d[0].abs() <= d[2].abs() {
        [1.0, 0.0, 0.0]
    } else if d[1].abs() <= d[2].abs() {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let u = unit(cross(w, d)).expect("w is not along d");
    let v = cross(d, u);
    vec![
        u[0], v[0], d[0], o[0], u[1], v[1], d[1], o[1], u[2], v[2], d[2], o[2], 0.0, 0.0, 0.0, 1.0,
    ]
}

/// The exact tools of one hole centred `c`, drilled along unit `d` (into the solid):
/// a cylinder from `2 r` outside (`reach` for a through hole) to `depth` (or `reach`)
/// inside, and, for a blind hole with a drill point (`angle` < 180), a cone tip whose
/// base is the cylinder's bottom.
pub(super) fn hole_tools(
    c: P3,
    d: P3,
    r: f64,
    depth: Option<f64>,
    angle: f64,
    reach: f64,
) -> Vec<Value> {
    let back = match depth {
        Some(_) => 2.0 * r,
        None => reach,
    };
    let inside = depth.unwrap_or(reach);
    let mut tools = vec![
        json!({"kind": "cylinder", "radius": r, "height": back + inside,
        "xform": xform(sub(c, mul(d, back)), d)}),
    ];
    if let Some(depth) = depth {
        if angle < 180.0 {
            let h = r / (angle.to_radians() / 2.0).tan();
            tools.push(json!({"kind": "cone", "radius": r, "height": h,
                "xform": xform(add(c, mul(d, depth)), d)}));
        }
    }
    tools
}

/// Parses `x,y,z` (or `x,y` at z 0).
pub(super) fn typed_point(text: &str) -> Option<P3> {
    let v: Vec<f64> = text
        .split(',')
        .map(|s| s.trim().parse::<f64>().ok().filter(|x| x.is_finite()))
        .collect::<Option<_>>()?;
    match v[..] {
        [x, y] => Some([x, y, 0.0]),
        [x, y, z] => Some([x, y, z]),
        _ => None,
    }
}

/// What one RoundHole input line asks for.
#[derive(Debug, PartialEq)]
pub(super) enum Input {
    Done,
    Centre(P3),
    Undo,
    /// An option changed (the prompt is re-asked).
    Set,
    Refused(String),
}

/// Applies an option word (`Radius=2`, `Through=Yes`, ...) or reads a point.
pub(super) fn parse(word: &str, s: &mut Sticky) -> Input {
    if word.is_empty() {
        if s.picking.take().is_some() {
            // Enter while picking the direction keeps the one before.
            return Input::Set;
        }
        return Input::Done;
    }
    if word.eq_ignore_ascii_case("Undo") {
        return Input::Undo;
    }
    if let Some(p) = typed_point(word) {
        return Input::Centre(p);
    }
    let (opt, val) = match word.split_once('=') {
        Some((o, v)) => (o.trim(), v.trim()),
        None => (word, ""),
    };
    let num = || {
        val.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let yes = || match val.to_ascii_lowercase().as_str() {
        "" => Some(None),
        "yes" | "y" => Some(Some(true)),
        "no" | "n" => Some(Some(false)),
        _ => None,
    };
    let o = opt.to_ascii_lowercase();
    match o.as_str() {
        "radius" | "diameter" => match num() {
            Some(v) => {
                s.radius = if o == "radius" { v } else { v / 2.0 };
                Input::Set
            }
            None => Input::Refused(format!("{opt} must be a positive number")),
        },
        "depth" => match num() {
            Some(v) => {
                s.depth = v;
                Input::Set
            }
            None => Input::Refused("Depth must be a positive number".into()),
        },
        "drillpointangle" => match num().filter(|v| *v <= 180.0) {
            Some(v) => {
                s.angle = v;
                Input::Set
            }
            None => Input::Refused("DrillPointAngle must be in (0, 180]".into()),
        },
        "through" => match yes() {
            Some(v) => {
                s.through = v.unwrap_or(!s.through);
                Input::Set
            }
            None => Input::Refused("Through is Yes or No".into()),
        },
        "direction" => match val.to_ascii_lowercase().as_str() {
            "srfnormal" => {
                (s.cplane, s.pick, s.picking) = (false, None, None);
                Input::Set
            }
            "cplanenormal" => {
                (s.cplane, s.pick, s.picking) = (true, None, None);
                Input::Set
            }
            "pick" => {
                s.picking = Some(None);
                Input::Set
            }
            _ => Input::Refused("Direction is SrfNormal, CPlaneNormal or Pick".into()),
        },
        _ => Input::Refused(format!("{word}: not implemented yet")),
    }
}

fn py_g(v: f64) -> String {
    let s = format!("{v}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

/// The centre prompt with the current options.
pub(super) fn prompt(s: &Sticky, made: usize) -> String {
    match s.picking {
        Some(None) => return "Base point of the hole direction:".into(),
        Some(Some(_)) => return "Second point of the hole direction:".into(),
        None => {}
    }
    format!(
        "Centre of the hole{} ( Radius={}  Depth={}  DrillPointAngle={}  Through={}  \
         Direction={}{} ):",
        if made > 0 {
            ". Press Enter when done"
        } else {
            ""
        },
        py_g(s.radius),
        py_g(s.depth),
        py_g(s.angle),
        if s.through { "Yes" } else { "No" },
        if s.pick.is_some() {
            "Pick"
        } else if s.cplane {
            "CPlaneNormal"
        } else {
            "SrfNormal"
        },
        if made > 0 { "  Undo" } else { "" }
    )
}

impl App {
    /// Drills one hole at `q` on the running RoundHole's solid; refusals keep it running.
    pub(super) fn round_hole_at(&mut self, q: P3) -> Changed {
        // Direction=Pick's two points come first.
        match self.roundh_sticky.picking {
            Some(None) => {
                self.roundh_sticky.picking = Some(Some(q));
                self.shapec_reask();
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
            Some(Some(b)) => {
                match unit(sub(q, b)) {
                    Some(d) => {
                        self.roundh_sticky.pick = Some(d);
                        self.roundh_sticky.picking = None;
                    }
                    None => self
                        .hud
                        .cmd
                        .message("RoundHole: the two direction points are the same"),
                }
                self.shapec_reask();
                return Changed {
                    redraw: true,
                    ..Default::default()
                };
            }
            None => {}
        }
        let Some(solid) = self.shapec.as_ref().and_then(|r| r.solid_name()) else {
            return Changed::default();
        };
        match self.round_hole_drill(&solid, q) {
            Ok(next) => {
                self.shapec_drilled(solid, next);
                self.shapec_reask();
                Changed {
                    redraw: true,
                    geometry: true,
                    upload: true,
                }
            }
            Err(e) => {
                self.hud.cmd.message(format!("RoundHole: {e}"));
                self.shapec_reask();
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    /// RoundHole's `Undo` option: the last hole of this run is undone (its own record).
    pub(super) fn round_hole_undo(&mut self) -> Changed {
        let Some(prev) = self.shapec_undrill() else {
            self.hud
                .cmd
                .message("RoundHole: no hole to undo".to_string());
            self.shapec_reask();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        };
        self.history.undo(&mut self.scene.doc);
        self.scene.rebuild();
        self.shapec_set_solid(prev);
        self.shapec_reask();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }
}

impl App {
    /// One RoundHole hole at the point nearest `q` on `solid` (a document name):
    /// the exact result replaces it as ONE Undo record. The new solid's name.
    pub(super) fn round_hole_drill(&mut self, solid: &str, q: P3) -> Result<String, String> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == solid)
            .ok_or_else(|| format!("{solid}: no longer in the document"))?;
        let target = match &o.geometry {
            Geometry::Solid(s) => s.clone(),
            _ => {
                return Err(format!(
                    "{solid}: only an exact solid can be drilled yet -- surfaces and meshes \
                     are not implemented yet"
                ))
            }
        };
        let (id, color) = (o.id, o.color);
        let layer = self.layer_id_of(narwhal_host_document::Id(id));
        let bytes = self
            .history
            .authority
            .as_ref()
            .ok_or("no document")?
            .doc
            .exact_shape_of(narwhal_host_document::Id(id))
            .map_err(|e| e.message().to_string())?;
        let [c, _, _, n] = crate::exact::nearest_face_frame(&bytes, q)?
            .ok_or("no face of the solid is near that point")?;
        let s = self.roundh_sticky.clone();
        let d = if let Some(p) = s.pick {
            p
        } else if s.cplane {
            mul(self.scene.camera().cplane[3], -1.0)
        } else {
            mul(n, -1.0)
        };
        let d = unit(d).ok_or("the hole direction is undefined")?;
        if dot(d, n) >= 0.0 {
            return Err("the hole direction points out of the solid at that face".into());
        }
        let (lo, hi) = crate::exact::tight_bounds(&target)?;
        let diag = dot(sub(hi, lo), sub(hi, lo)).sqrt();
        let centre = mul(add(lo, hi), 0.5);
        let reach = 2.0 * (diag + dot(sub(centre, c), sub(centre, c)).sqrt()) + 1.0;
        let depth = (!s.through).then_some(s.depth);
        let mut tools = Vec::new();
        for t in hole_tools(c, d, s.radius, depth, s.angle, reach) {
            match super::exact_solid("RoundHole", t)? {
                Geometry::Solid(t) => tools.push(t),
                _ => return Err("the hole tool is not a solid".into()),
            }
        }
        let mut operands = vec![&target];
        operands.extend(tools.iter());
        let out = crate::exact::boolean("DIFFERENCE", &operands)?;
        let before = crate::exact::tessellate("RoundHole", &target, 1.0)?;
        let after = crate::exact::tessellate("RoundHole", &out, 1.0)?;
        if after.faces.is_empty() {
            return Err("the result is empty".into());
        }
        // OURS: unchanged faces and bounds mean the tool missed the solid.
        if after.faces.len() == before.faces.len()
            && after.edges.len() == before.edges.len()
            && crate::exact::tight_bounds(&out).ok() == Some((lo, hi))
        {
            return Err("the hole misses the solid; nothing was cut".into());
        }
        self.history.set_new_attrs(
            vec![crate::authority::NewAttrs {
                layer,
                name: None,
                group: None,
            }],
            Vec::new(),
        );
        let names = self.history.replace(
            &mut self.scene.doc,
            &[solid.to_string()],
            vec![Geometry::Solid(out)],
            color,
        )?;
        self.scene.rebuild();
        self.scene.selected.clear();
        names
            .into_iter()
            .next()
            .ok_or_else(|| "the drilled solid is missing".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse_and_stick() {
        let mut s = Sticky::default();
        assert_eq!(parse("Diameter=3", &mut s), Input::Set);
        assert_eq!(s.radius, 1.5);
        assert_eq!(parse("radius=2", &mut s), Input::Set);
        assert_eq!(s.radius, 2.0);
        assert_eq!(parse("Through", &mut s), Input::Set);
        assert!(s.through);
        assert_eq!(parse("Through=No", &mut s), Input::Set);
        assert!(!s.through);
        assert_eq!(parse("DrillPointAngle=118", &mut s), Input::Set);
        assert_eq!(s.angle, 118.0);
        assert!(matches!(
            parse("DrillPointAngle=200", &mut s),
            Input::Refused(_)
        ));
        assert_eq!(parse("Direction=CPlaneNormal", &mut s), Input::Set);
        assert!(s.cplane);
        assert_eq!(parse("Direction=Pick", &mut s), Input::Set);
        assert_eq!(s.picking, Some(None));
        assert_eq!(prompt(&s, 0), "Base point of the hole direction:");
        // Enter while picking keeps the direction before and does not finish.
        assert_eq!(parse("", &mut s), Input::Set);
        assert_eq!((s.picking, s.pick, s.cplane), (None, None, true));
        assert_eq!(parse("1,2,3", &mut s), Input::Centre([1.0, 2.0, 3.0]));
        assert_eq!(parse("", &mut s), Input::Done);
        assert_eq!(parse("undo", &mut s), Input::Undo);
        assert!(matches!(parse("Depth=-1", &mut s), Input::Refused(_)));
    }

    #[test]
    fn tools_start_outside_and_the_tip_sits_at_the_depth() {
        let d = [0.0, 0.0, -1.0];
        let t = hole_tools([5.0, 5.0, 10.0], d, 1.0, Some(3.0), 90.0, 50.0);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0]["kind"], "cylinder");
        assert_eq!(t[0]["height"], 5.0, "2r outside + 3 deep");
        let x = |v: &Value, k: usize| v["xform"][k].as_f64().unwrap();
        assert_eq!([x(&t[0], 3), x(&t[0], 7), x(&t[0], 11)], [5.0, 5.0, 12.0]);
        assert_eq!(
            [x(&t[0], 2), x(&t[0], 6), x(&t[0], 10)],
            d,
            "local Z drills"
        );
        assert_eq!(t[1]["kind"], "cone");
        assert!(
            (t[1]["height"].as_f64().unwrap() - 1.0).abs() < 1e-12,
            "r / tan 45"
        );
        assert_eq!([x(&t[1], 3), x(&t[1], 7), x(&t[1], 11)], [5.0, 5.0, 7.0]);
        // A flat bottom has no tip; a through hole reaches both ways.
        assert_eq!(
            hole_tools([0.0; 3], d, 1.0, Some(3.0), 180.0, 50.0).len(),
            1
        );
        let t = hole_tools([0.0; 3], d, 1.0, None, 118.0, 50.0);
        assert_eq!((t.len(), t[0]["height"].as_f64()), (1, Some(100.0)));
    }

    #[cfg(feature = "exact")]
    mod exact {
        use super::super::super::tests::{app, solid, typed};
        use super::*;
        use serde_json::json;

        /// The exact master summary of the document's one solid.
        fn summary(a: &App) -> serde_json::Map<String, Value> {
            let d = &a.history.authority.as_ref().unwrap().doc;
            let id = d.object_ids()[0];
            (*d.object(id).unwrap().master.as_ref().unwrap().summary).clone()
        }
        fn last(a: &App) -> String {
            a.hud.cmd.transcript().last().cloned().unwrap_or_default()
        }
        fn drilled_box(a: &mut App) -> usize {
            a.ensure_authority().unwrap();
            solid(a, r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#);
            a.scene.selected = vec![0];
            a.history.authority.as_ref().unwrap().doc.undo_count()
        }

        /// A through hole in a 10 box: 7 exact faces {PLANE:6, CYLINDER:1}, airtight,
        /// volume 1000 - pi r^2 10, ONE Undo record.
        #[test]
        fn round_hole_through_is_one_cylinder_face() {
            let mut a = app();
            let undos = drilled_box(&mut a);
            typed(&mut a, "RoundHole\nThrough=Yes\nRadius=1.5\n5,5,10\n\n");
            assert_eq!(
                last(&a),
                "RoundHole: 1 hole drilled",
                "{:?}",
                a.hud.cmd.transcript()
            );
            let s = summary(&a);
            assert_eq!(s["face_types"], json!({"PLANE": 6, "CYLINDER": 1}), "{s:?}");
            assert_eq!(s["airtight"], true);
            let want = 1000.0 - std::f64::consts::PI * 1.5 * 1.5 * 10.0;
            assert!((s["volume"].as_f64().unwrap() - want).abs() < 1e-6, "{s:?}");
            let d = &a.history.authority.as_ref().unwrap().doc;
            assert_eq!(d.undo_count(), undos + 1);
            typed(&mut a, "Undo\n");
            assert_eq!(summary(&a)["face_types"], json!({"PLANE": 6}));
        }

        /// A blind hole with a 118 degree drill point: a CYLINDER wall and a CONE tip,
        /// airtight, volume 1000 - (pi r^2 depth + pi r^2 h / 3).
        #[test]
        fn round_hole_blind_drill_point_is_cylinder_and_cone() {
            let mut a = app();
            drilled_box(&mut a);
            // A point off the face: its foot on the nearest face (the top) is the centre.
            typed(
                &mut a,
                "RoundHole\nDepth=4\nDrillPointAngle=118\n5,5,10.5\n\n",
            );
            let s = summary(&a);
            assert_eq!(
                s["face_types"],
                json!({"PLANE": 6, "CYLINDER": 1, "CONE": 1}),
                "{s:?}"
            );
            assert_eq!(s["airtight"], true);
            let h = 1.0 / (59f64.to_radians()).tan();
            let pi = std::f64::consts::PI;
            let want = 1000.0 - (pi * 4.0 + pi * h / 3.0);
            assert!((s["volume"].as_f64().unwrap() - want).abs() < 1e-6, "{s:?}");
        }

        /// Several holes in one run are one Undo record each; the Undo option takes the last
        /// one back and the run goes on; a miss is refused by name and changes nothing.
        #[test]
        fn round_hole_holes_are_separate_undos_and_undo_option_works() {
            let mut a = app();
            let undos = drilled_box(&mut a);
            typed(&mut a, "RoundHole\nThrough\n3,3,10\n7,7,10\n");
            let d = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
            assert_eq!(d(&a), undos + 2);
            assert_eq!(
                summary(&a)["face_types"],
                json!({"PLANE": 6, "CYLINDER": 2})
            );
            typed(&mut a, "Undo\n");
            assert_eq!(
                summary(&a)["face_types"],
                json!({"PLANE": 6, "CYLINDER": 1})
            );
            typed(&mut a, "Direction=CPlaneNormal\n5,8,10\n\n");
            assert_eq!(
                summary(&a)["face_types"],
                json!({"PLANE": 6, "CYLINDER": 2})
            );
            assert_eq!(last(&a), "RoundHole: 2 holes drilled");
            a.scene.selected = vec![0];
            typed(&mut a, "RoundHole\nThrough=No\nDirection=SrfNormal\n");
            let before = summary(&a);
            let n = d(&a);
            // CPlaneNormal at the bottom face points out of the solid: refused.
            typed(&mut a, "Direction=CPlaneNormal\n5,5,0\n");
            assert!(
                a.hud
                    .cmd
                    .transcript()
                    .iter()
                    .any(|l| l
                        == "RoundHole: the hole direction points out of the solid at that face")
            );
            assert_eq!((summary(&a), d(&a)), (before, n));
            typed(&mut a, "\n");
        }

        /// Direction=Pick: base (0,0,0), second (1,0,-1) drills at 45 degrees. A through
        /// hole at (5,5,10) leaves by the x=10 side, so the wall is 5 sqrt 2 long: the
        /// volume is 1000 - pi r^2 5 sqrt 2 (straight down it would be pi r^2 10).
        #[test]
        fn round_hole_direction_pick_drills_along_the_two_points() {
            let mut a = app();
            drilled_box(&mut a);
            typed(
                &mut a,
                "RoundHole\nThrough=Yes\nRadius=0.5\nDirection=Pick\n0,0,0\n1,0,-1\n",
            );
            assert!(
                a.hud
                    .cmd
                    .transcript()
                    .iter()
                    .any(|l| l.contains("Direction=Pick")),
                "{:?}",
                a.hud.cmd.transcript()
            );
            typed(&mut a, "5,5,10\n\n");
            assert_eq!(
                last(&a),
                "RoundHole: 1 hole drilled",
                "{:?}",
                a.hud.cmd.transcript()
            );
            let s = summary(&a);
            assert_eq!(s["face_types"], json!({"PLANE": 6, "CYLINDER": 1}), "{s:?}");
            assert_eq!(s["airtight"], true);
            let want = 1000.0 - std::f64::consts::PI * 0.25 * 5.0 * 2f64.sqrt();
            assert!((s["volume"].as_f64().unwrap() - want).abs() < 1e-6, "{s:?}");
        }

        /// Open surfaces are refused by name.
        #[test]
        fn round_hole_refuses_non_solids_by_name() {
            let mut a = app();
            drilled_box(&mut a);
            typed(&mut a, "Line\n0,0,0\n1,0,0\n");
            a.scene.selected = vec![1];
            typed(&mut a, "RoundHole\n0,0,0\n");
            assert!(
                a.hud
                    .cmd
                    .transcript()
                    .iter()
                    .any(|l| l.contains("only an exact solid can be drilled")),
                "{:?}",
                a.hud.cmd.transcript()
            );
        }
    }
}
