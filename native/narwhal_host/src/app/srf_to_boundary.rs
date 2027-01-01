// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtrudeSrfToBoundary (#1842): a surface is extruded until it meets a boundary surface.
//! `step_cmds` asks for the surface and the boundary; the exact extrusion, its trim by the
//! boundary and every refusal are geometry_core's `extrude_to_boundary` recipe with
//! `covered`, replayed by OCCT. Nothing is ever approximated.
//!
//! * A planar surface runs along its normal, any other along the CPlane Z (as ExtrudeSrf),
//!   towards the side where more of the boundary lies; the other side is tried only when the
//!   boundary cannot end the extrusion on the first (OURS).
//! * `Solid=Yes` (OURS: the start value, as ExtrudeSrfToPoint's) gives an airtight solid, its
//!   lid cut from the boundary; `Solid=No` only the walls.
//! * `DeleteInput=Yes` removes the extruded surface; the boundary always stays (OURS).
//! * The boundary may be a surface, a polysurface or a solid. One that does not cover the
//!   whole extrusion, cuts the surface itself, ends inside the extrusion or folds back over
//!   it is refused by name. Extruding a polysurface is not implemented yet.
//!
//! The result comes on the layer of the extruded surface (OURS).
//!
//! ExtrudeSrf's `ToBoundary` option (#51) builds through the same `extruded`, ExtrudeCrv's
//! through `extruded_curve`.
use super::boolean_bg::{Build, Built};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::exact::Source;
use crate::tess::P3;
use narwhal_host_document as hd;
use serde_json::{json, Value};

pub(super) const CMD: &str = "ExtrudeSrfToBoundary";

/// The options between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub solid: bool,
    pub delete_input: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            solid: true,
            delete_input: false,
        }
    }
}

/// `Solid` or `DeleteInput`, alone (it changes) or `=Yes|No`: whether `word` was one.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    let (name, flag) = if key.eq_ignore_ascii_case("Solid") {
        ("Solid", &mut s.solid)
    } else if key.eq_ignore_ascii_case("DeleteInput") {
        ("DeleteInput", &mut s.delete_input)
    } else {
        return Ok(false);
    };
    *flag = match value {
        None => !*flag,
        Some(v) if v.eq_ignore_ascii_case("Yes") => true,
        Some(v) if v.eq_ignore_ascii_case("No") => false,
        Some(_) => return Err(format!("{CMD}: {name} is Yes or No")),
    };
    Ok(true)
}

pub(super) fn options(s: &Sticky) -> String {
    let word = |b: bool| if b { "Yes" } else { "No" };
    format!(
        "( Solid={}  DeleteInput={} )",
        word(s.solid),
        word(s.delete_input)
    )
}

/// An object's own recipe, or its exact bytes as one.
fn recipe(source: &Source) -> Result<Value, String> {
    match source {
        Source::Recipe(json) => serde_json::from_str(json).map_err(|e| e.to_string()),
        Source::Master(bytes) => Ok(super::intersect::native_master_recipe(bytes)),
    }
}

/// `axis`, turned to the side of the surface where the middle of the boundary lies.
fn towards(axis: P3, surface: (P3, P3), boundary: (P3, P3)) -> P3 {
    let along = |(lo, hi): (P3, P3)| (0..3).map(|i| axis[i] * (lo[i] + hi[i])).sum::<f64>();
    if along(boundary) < along(surface) {
        axis.map(|v| -v)
    } else {
        axis
    }
}

const BEHIND: &str = "the boundary is not reached in this direction";

/// The kernel's reason without the words of the replay around it.
fn reason(e: String) -> String {
    const PREFIX: &str = "extrude_to_boundary: ";
    match e.rfind(PREFIX) {
        Some(at) => e[at + PREFIX.len()..].to_string(),
        None => e,
    }
}

/// Which way `extruded` runs.
#[derive(Clone, Copy, Debug)]
pub(super) enum Way {
    /// Along the plane normal, else this CPlane Z, to the side where the boundary is.
    Nearest(P3),
    /// Along this picked direction only, never against it.
    Picked(P3),
}

/// The exact extrusion of one surface up to `boundary`, for the command `cmd`.
pub(super) fn extruded(
    cmd: &str,
    surface: &Source,
    boundary: &Source,
    way: Way,
    solid: bool,
) -> Result<Geometry, String> {
    let fail = |e: String| format!("{e}. Nothing was changed.");
    let bytes = crate::exact::brep_bytes(surface).map_err(fail)?;
    if crate::exact::inspect_brep(&bytes).map_err(fail)?.face_count != 1 {
        return Err(fail(
            "the surface has more than one face; extruding polysurfaces is not implemented yet"
                .into(),
        ));
    }
    let first = match way {
        Way::Picked(axis) => axis,
        Way::Nearest(cplane_z) => {
            let plane = crate::exact::face_plane(surface, 0).map_err(fail)?;
            let bounds = |s: &Source| crate::exact::tight_bounds(s).map_err(fail);
            let axis = plane.map_or(cplane_z, |frame| frame[3]);
            towards(axis, bounds(surface)?, bounds(boundary)?)
        }
    };
    let source = json!({"source_kind": "shape", "solid": solid,
        "source": recipe(surface).map_err(fail)?});
    trimmed(cmd, source, boundary, first, matches!(way, Way::Picked(_)))
}

/// The exact extrusion of one curve up to `boundary`, for the command `cmd`: along `axis` to
/// the side where the boundary is, or only along it when it was `picked`. A closed planar
/// curve gives a solid when asked; any other curve gives walls, as with a distance.
pub(super) fn extruded_curve(
    cmd: &str,
    curve: &NurbsCurve,
    boundary: &Source,
    axis: P3,
    picked: bool,
    solid: bool,
) -> Result<Geometry, String> {
    let first = if picked {
        axis
    } else {
        let points = crate::tess::sample_curve(curve, 0.0);
        let side = |start: f64, of: fn(f64, f64) -> f64| -> P3 {
            std::array::from_fn(|i| points.iter().map(|p| p[i]).fold(start, of))
        };
        let bounds = (side(f64::MAX, f64::min), side(f64::MIN, f64::max));
        let to = crate::exact::tight_bounds(boundary)
            .map_err(|e| format!("{e}. Nothing was changed."))?;
        towards(axis, bounds, to)
    };
    let profile = super::extrusion_profile(curve);
    let source = if super::closed_planar(curve) {
        json!({"source_kind": "shape", "solid": solid,
            "source": {"kind": "planar_face", "loops": [[profile]]}})
    } else {
        json!({"source_kind": "curve", "solid": false, "source": profile})
    };
    trimmed(cmd, source, boundary, first, picked).map_err(|e| e.replace("the surface", "the curve"))
}

/// Runs the recipe along `first`, then, unless that way was `picked`, along the other way.
fn trimmed(
    cmd: &str,
    source: Value,
    boundary: &Source,
    first: P3,
    picked: bool,
) -> Result<Geometry, String> {
    let fail = |e: String| format!("{e}. Nothing was changed.");
    let boundary = recipe(boundary).map_err(fail)?;
    let run = |dir: P3| {
        let mut r = source.clone();
        r["kind"] = "extrude_to_boundary".into();
        r["covered"] = true.into();
        r["boundary"] = boundary.clone();
        r["dir"] = json!(dir);
        super::exact_solid(cmd, r).map_err(reason)
    };
    run(first).or_else(|e| {
        if picked {
            return Err(fail(e));
        }
        run(first.map(|v| -v)).map_err(|other| fail(if e == BEHIND { other } else { e }))
    })
}

/// The whole build (on a worker in a live session); refusals leave everything as it is.
fn built(
    (name, surface): (String, Source),
    boundary: Source,
    cplane_z: P3,
    s: Sticky,
    color: [u8; 4],
) -> Result<Built, String> {
    let made = extruded(CMD, &surface, &boundary, Way::Nearest(cplane_z), s.solid)?;
    let what = if s.solid { "solid" } else { "surface" };
    Ok(Built {
        made: vec![made],
        remove: if s.delete_input {
            vec![name]
        } else {
            Vec::new()
        },
        color,
        extra: None,
        suffix: Some(format!("{CMD}: 1 {what} created")),
    })
}

impl App {
    /// A pick: the surface (`first`), then the boundary, which builds.
    pub(super) fn srf_to_boundary_pick(&mut self, id: String, first: bool) -> Changed {
        let find = |id: &str| {
            let mut objects = self.scene.doc.objects.iter();
            objects.find(|o| o.id_string() == id)
        };
        let Some(o) = find(&id) else {
            return Changed::default();
        };
        let Geometry::Solid(source) = &o.geometry else {
            let label = self.label_of(hd::Id(o.id));
            return self.step_say(format!("{CMD}: '{label}' is not an exact surface"));
        };
        let source = source.clone();
        if first {
            return self.srf_to_boundary_second(id);
        }
        let surface = (self.shapec.as_ref())
            .and_then(|r| r.step.surface.clone())
            .expect("the surface");
        if surface == id {
            return self.step_say(format!(
                "{CMD}: the boundary must be another object than the surface"
            ));
        }
        let Some((o, Geometry::Solid(from))) = find(&surface).map(|o| (o, &o.geometry)) else {
            return self.shapec_hole_end(format!("{CMD}: the surface is no longer there"));
        };
        let (from, color, layer) = (from.clone(), o.color, self.layer_id_of(hd::Id(o.id)));
        self.step_layers(vec![layer]);
        let z = self.scene.camera().cplane[3];
        let s = self.shapec_sticky.step.to_boundary;
        let build: Build = Box::new(move || built((surface, from), source, z, s, color));
        self.shapec_spawn_or_publish(CMD, build)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    #[test]
    fn the_options_are_read_and_shown() {
        let mut s = Sticky::default();
        assert_eq!(options(&s), "( Solid=Yes  DeleteInput=No )");
        assert_eq!(option("solid", &mut s), Ok(true));
        assert_eq!(option("DeleteInput=yes", &mut s), Ok(true));
        assert_eq!(options(&s), "( Solid=No  DeleteInput=Yes )");
        assert_eq!(option("Solid=Yes", &mut s), Ok(true));
        assert_eq!(option("DeleteInput", &mut s), Ok(true));
        assert_eq!(options(&s), "( Solid=Yes  DeleteInput=No )");
        assert_eq!(option("Surface1", &mut s), Ok(false));
        assert!(option("Solid=maybe", &mut s).is_err());
        assert_eq!(s, Sticky::default());
    }

    /// Acceptance: reachable from the command line, the help and an enabled menu row.
    #[test]
    fn the_command_is_on_the_menu_and_in_the_help() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<(String, bool)> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    label,
                    command,
                    enabled,
                    ..
                } => (command.as_deref() == Some("extrudesrftoboundary"))
                    .then(|| (label.clone(), *enabled)),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let solid = &menus.iter().find(|(n, _)| n == "Solid").unwrap().1;
        let want = ("Extrude Surface to Boundary".to_string(), true);
        assert_eq!(row(solid), Some(want));
        a.run_chrome_command("extrudesrftoboundary");
        let asked = a.prompt();
        assert!(
            asked.contains("Select the surface to extrude ( Solid=Yes  DeleteInput=No )"),
            "{asked}"
        );
        let help = crate::help_lines::HELP.iter().find(|(n, _)| *n == CMD);
        assert!(help.unwrap().1.contains("boundary"));
    }
}

#[cfg(all(test, feature = "exact"))]
mod app_tests {
    use super::super::fillet_to_rail::app_tests::{area, count, said, setup, undos};
    use super::super::tests::{solid, typed};
    use super::*;
    use std::f64::consts::PI;

    /// The 2 x 2 square at z 0 from the origin.
    const SQUARE: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[2,0,0],[2,2,0],[0,2,0],[0,0,0]]}]]}"#;
    /// The plane z = 3 + x / 2 over x and y from -5 to 5.
    const SLOPE: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-5,-5,0.5],[5,-5,5.5],[5,5,5.5],[-5,5,0.5],[-5,-5,0.5]]}]]}"#;
    /// 120 degrees of a cylinder of radius 2 about the Y axis, 5 long, open below.
    const ARCH: &str = r#"{"kind":"extrusion","profile":{"ctype":"arc","center":[0,0,0],"normal":[0,-1,0],"xaxis":[1,0,0],"radius":2,"start":0.5235987755982988,"end":2.6179938779914944},"dir":[0,5,0],"both":false,"solid":false}"#;

    /// The square of side 20 about the origin at height `z`.
    fn level(z: f64) -> String {
        format!(
            r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[[-10,-10,{z}],[10,-10,{z}],[10,10,{z}],[-10,10,{z}],[-10,-10,{z}]]}}]]}}"#
        )
    }

    fn last(a: &App) -> &Geometry {
        &a.scene.doc.objects.last().unwrap().geometry
    }

    fn inspect(g: &Geometry) -> crate::exact::Inspection {
        let Geometry::Solid(s) = g else {
            panic!("not exact: {g:?}")
        };
        crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    fn run(a: &mut App, options: &str, surface: &str, boundary: &str) {
        typed(a, &format!("{CMD}\n{options}{surface}\n{boundary}\n"));
    }

    /// Acceptance: a planar square up to a sloped plane is an airtight solid of six exact
    /// planes, in one Undo step; both inputs stay.
    #[test]
    fn a_square_up_to_a_sloped_plane_is_one_airtight_solid_and_undo_step() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let n = undos(&a);
        run(&mut a, "", &square, &slope);
        assert!(
            said(&a, "ExtrudeSrfToBoundary: 1 solid created"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), count(&a)), (n + 1, 3));
        let i = inspect(last(&a));
        assert_eq!((i.valid, i.airtight, i.face_count), (1, 1, 6));
        assert_eq!(i.kinds[0], 6, "only planes: {:?}", i.kinds);
        assert!((i.volume - 14.0).abs() < 1e-9, "{}", i.volume);
        typed(&mut a, "Undo\n");
        assert_eq!((undos(&a), count(&a)), (n, 2));
    }

    #[test]
    fn solid_no_gives_the_walls_and_delete_input_removes_the_surface_only() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let n = undos(&a);
        run(&mut a, "Solid=No\nDeleteInput=Yes\n", &square, &slope);
        assert!(
            said(&a, "1 surface created"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), count(&a)), (n + 1, 2));
        assert_eq!(a.scene.doc.objects[0].id_string(), slope);
        let i = inspect(last(&a));
        assert_eq!((i.airtight, i.face_count), (0, 4));
        // Two trapezia of 2 by 3 to 4, a wall of 2 x 3 and one of 2 x 4.
        assert!((area(last(&a)) - 28.0).abs() < 1e-7);
        typed(&mut a, "Undo\n");
        assert_eq!(count(&a), 2);
        assert_eq!(a.scene.doc.objects[0].id_string(), square);
        // The options stay for the next run.
        typed(&mut a, &format!("{CMD}\n"));
        assert!(a.prompt().contains("( Solid=No  DeleteInput=Yes )"));
    }

    /// A planar surface runs along its normal, a curved one along the CPlane Z; each towards
    /// the boundary, above or below.
    #[test]
    fn the_surface_runs_towards_the_boundary() {
        let root = 3f64.sqrt();
        for (surface, z, volume, planes) in [
            (SQUARE, 5.0, 20.0, 6),
            (SQUARE, -5.0, 20.0, 6),
            (ARCH, 5.0, 5.0 * (9.0 * root - 4.0 * PI / 3.0), 5),
            (ARCH, -1.0, 5.0 * (3.0 * root + 4.0 * PI / 3.0), 5),
        ] {
            let (mut a, [s, b]) = setup(surface, &level(z));
            run(&mut a, "", &s, &b);
            assert_eq!(count(&a), 3, "{z}: {:?}", a.hud.cmd.transcript());
            let i = inspect(last(&a));
            assert_eq!((i.airtight, i.kinds[0]), (1, planes), "{z}");
            assert_eq!(i.kinds[1], 6 - planes, "the cylinder stays one");
            assert!(
                (i.volume - volume).abs() < 1e-7,
                "{z}: {} {volume}",
                i.volume
            );
        }
        // A wall runs sideways, along its own normal.
        let wall = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,2,0],[0,2,2],[0,0,2],[0,0,0]]}]]}"#;
        let far = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[3,-9,-9],[3,9,-9],[3,9,9],[3,-9,9],[3,-9,-9]]}]]}"#;
        let (mut a, [s, b]) = setup(wall, far);
        run(&mut a, "", &s, &b);
        assert!((inspect(last(&a)).volume - 12.0).abs() < 1e-9);
    }

    /// Most of this boundary is below the square, but only its part above covers it.
    #[test]
    fn the_other_side_is_tried_when_the_first_cannot_end() {
        let hook = r#"{"kind":"extrusion","solid":false,"dir":[0,12,0],"profile":{"ctype":"polyline","points":[[-3,-3,1],[9,-3,1],[9,-3,-20]]}}"#;
        let (mut a, [s, b]) = setup(SQUARE, hook);
        run(&mut a, "", &s, &b);
        assert_eq!(count(&a), 3, "{:?}", a.hud.cmd.transcript());
        assert!((inspect(last(&a)).volume - 4.0).abs() < 1e-9);
    }

    /// A box around the square ends the extrusion on both sides; more of it lies below.
    #[test]
    fn of_two_sides_the_one_with_more_of_the_boundary_is_taken() {
        let around =
            r#"{"kind":"box","dx":20,"dy":20,"dz":8,"xform":[1,0,0,-9,0,1,0,-9,0,0,1,-6,0,0,0,1]}"#;
        let (mut a, [s, b]) = setup(SQUARE, around);
        run(&mut a, "", &s, &b);
        assert_eq!(count(&a), 3, "{:?}", a.hud.cmd.transcript());
        assert!((inspect(last(&a)).volume - 24.0).abs() < 1e-9);
    }

    /// Objects without a recipe (a trimmed or imported surface) work too, and a solid ends
    /// the extrusion where it is met first.
    #[test]
    fn exact_objects_without_a_recipe_and_solids_work() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let master = |a: &App, k: usize| {
            let Geometry::Solid(s) = &a.scene.doc.objects[k].geometry else {
                panic!()
            };
            Geometry::Solid(Source::Master(crate::exact::brep_bytes(s).unwrap()))
        };
        let both = [master(&a, 0), master(&a, 1)];
        for g in both {
            a.history.add(&mut a.scene.doc, g).unwrap();
        }
        a.scene.rebuild();
        let id = |a: &App, k: usize| a.scene.doc.objects[k].id_string();
        let (s, b) = (id(&a, 2), id(&a, 3));
        run(&mut a, "", &s, &b);
        assert_eq!(count(&a), 5, "{:?}", a.hud.cmd.transcript());
        assert!((inspect(last(&a)).volume - 14.0).abs() < 1e-9);
        let slab = solid(
            &mut a,
            r#"{"kind":"box","dx":20,"dy":20,"dz":3,"xform":[1,0,0,-9,0,1,0,-9,0,0,1,1.5,0,0,0,1]}"#,
        );
        run(&mut a, "", &square, &slab);
        assert!((inspect(last(&a)).volume - 6.0).abs() < 1e-9);
        let _ = slope;
    }

    /// Acceptance: what cannot be done is refused by name; nothing changes, no Undo step.
    #[test]
    fn what_is_not_supported_is_refused_by_name() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let aside = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[5,0,3],[9,0,3],[9,9,3],[5,9,3],[5,0,3]]}]]}"#,
        );
        let half = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[1,-5,3],[9,-5,3],[9,9,3],[1,9,3],[1,-5,3]]}]]}"#,
        );
        let through = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-9,-9,-10],[9,-9,8],[9,9,8],[-9,9,-10],[-9,-9,-10]]}]]}"#,
        );
        let cube = solid(&mut a, r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        typed(&mut a, "Line\n0,0,7\n0,10,7\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        let before = (undos(&a), count(&a));
        for (surface, boundary, why) in [
            (&square, &aside, "does not fully cover the extrusion"),
            (&square, &half, "does not fully cover the extrusion"),
            (&square, &through, "the boundary cuts the surface itself"),
            (
                &cube,
                &slope,
                "extruding polysurfaces is not implemented yet",
            ),
            (&line, &line, "is not an exact surface"),
            (&square, &line, "is not an exact surface"),
            (&square, &square, "must be another object than the surface"),
        ] {
            a.hud.cmd.message("--");
            run(&mut a, "", surface, boundary);
            let t = a.hud.cmd.transcript().to_vec();
            let from = t.iter().rposition(|l| l == "--").unwrap();
            assert!(t[from..].iter().any(|l| l.contains(why)), "{why}: {t:?}");
            a.key(crate::app::Key::Esc, 0, "");
            assert_eq!((undos(&a), count(&a)), before, "{why}");
        }
        assert!(
            !said(&a, "extrude_to_boundary"),
            "the recipe's words stay out"
        );
        // Esc at the second pick leaves everything as it is.
        typed(&mut a, &format!("{CMD}\n{square}\n"));
        assert!(a.prompt().contains("Select the boundary surface"));
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!((undos(&a), count(&a)), before);
        assert!(!a.prompt().contains("boundary"));
    }

    #[test]
    fn the_result_takes_the_layer_of_the_surface() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let id = hd::Id(a.scene.doc.objects[0].id);
        let authority = a.history.authority.as_mut().unwrap();
        let first = authority.doc.layers()[0].clone();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Walls".into(),
            ..first
        };
        let layer = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        (authority.step("Layer", |t| t.set_object_layer(id, layer))).unwrap();
        run(&mut a, "", &square, &slope);
        let made = a.scene.doc.objects.last().unwrap();
        assert_eq!(a.layer_id_of(hd::Id(made.id)), Some(layer));
        assert_ne!(
            a.layer_id_of(hd::Id(a.scene.doc.objects[1].id)),
            Some(layer)
        );
    }
}

/// ExtrudeSrf's ToBoundary option (#51).
#[cfg(all(test, feature = "exact"))]
mod extrude_srf_tests {
    use super::super::fillet_to_rail::app_tests::{area, count, said, setup, undos};
    use super::super::tests::{app, solid, typed};
    use super::*;
    use std::f64::consts::PI;

    const SQUARE: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[2,0,0],[2,2,0],[0,2,0],[0,0,0]]}]]}"#;
    /// The disc of radius 2 about the origin.
    const DISC: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":2}]]}"#;
    /// The plane z = 3 + x / 2 over x and y from -5 to 5.
    const SLOPE: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-5,-5,0.5],[5,-5,5.5],[5,5,5.5],[-5,5,0.5],[-5,-5,0.5]]}]]}"#;

    fn inspect(g: &Geometry) -> crate::exact::Inspection {
        let Geometry::Solid(s) = g else {
            panic!("not exact: {g:?}")
        };
        crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    fn last(a: &App) -> &Geometry {
        &a.scene.doc.objects.last().unwrap().geometry
    }

    fn run(a: &mut App, surface: &str, lines: &str, boundary: &str) {
        typed(a, &format!("ExtrudeSrf\n{surface}\n{lines}\n{boundary}\n"));
    }

    /// Acceptance: exact faces, closed-form volume, one Undo step, both inputs stay, and
    /// the button's own words (`_ToBoundary=_Yes`) work.
    #[test]
    fn a_disc_up_to_a_sloped_plane_is_an_exact_cylinder_cut_by_it() {
        for word in ["ToBoundary", "_ToBoundary=_Yes"] {
            let (mut a, [disc, slope]) = setup(DISC, SLOPE);
            let n = undos(&a);
            run(&mut a, &disc, &format!("Solid=Yes\n{word}"), &slope);
            assert!(said(&a, "(ToBoundary)"), "{:?}", a.hud.cmd.transcript());
            assert_eq!((undos(&a), count(&a)), (n + 1, 3));
            let i = inspect(last(&a));
            assert_eq!((i.valid, i.airtight, i.face_count), (1, 1, 3));
            assert_eq!((i.kinds[0], i.kinds[1]), (2, 1), "{:?}", i.kinds);
            // The mean height over the disc is 3.
            assert!((i.volume - 12.0 * PI).abs() < 1e-7, "{}", i.volume);
            typed(&mut a, "Undo\n");
            assert_eq!((undos(&a), count(&a)), (n, 2));
        }
    }

    /// Solid starts at No, as for a distance: only the walls. DeleteInput takes the surface,
    /// never the boundary.
    #[test]
    fn solid_no_gives_the_walls_and_delete_input_removes_the_surface_only() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let n = undos(&a);
        run(&mut a, &square, "DeleteInput=Yes\nToBoundary", &slope);
        assert_eq!((undos(&a), count(&a)), (n + 1, 2));
        assert_eq!(a.scene.doc.objects[0].id_string(), slope);
        let i = inspect(last(&a));
        assert_eq!((i.airtight, i.face_count), (0, 4));
        assert!((area(last(&a)) - 28.0).abs() < 1e-7);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects[0].id_string(), square);
    }

    /// Without Direction the side of the boundary is taken; a picked Direction is followed
    /// as it is, so a boundary behind it is refused.
    #[test]
    fn a_picked_direction_is_followed_and_never_reversed() {
        let below = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-20,-20,-4],[20,-20,-4],[20,20,-4],[-20,20,-4],[-20,-20,-4]]}]]}"#;
        let (mut a, [square, floor]) = setup(SQUARE, below);
        run(&mut a, &square, "Solid=Yes\nToBoundary", &floor);
        assert!((inspect(last(&a)).volume - 16.0).abs() < 1e-9);
        // Down and sideways: the same height, sheared three along x.
        let way = "Solid=Yes\nDirection\n0,0,0\n3,0,-4\nToBoundary";
        run(&mut a, &square, way, &floor);
        assert_eq!(count(&a), 4, "{:?}", a.hud.cmd.transcript());
        assert!((inspect(last(&a)).volume - 16.0).abs() < 1e-9);
        let Geometry::Solid(s) = last(&a) else {
            panic!()
        };
        let (lo, hi) = crate::exact::tight_bounds(s).unwrap();
        assert!((lo[0]).abs() < 1e-6 && (hi[0] - 5.0).abs() < 1e-6, "{hi:?}");
        let before = (undos(&a), count(&a));
        let up = "Solid=Yes\nDirection\n0,0,0\n0,0,1\nToBoundary";
        run(&mut a, &square, up, &floor);
        assert!(
            said(&a, &format!("ExtrudeSrf: {BEHIND}. Nothing was changed.")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), count(&a)), before);
    }

    /// The result keeps its recipe through a save and works in a boolean afterwards.
    #[test]
    fn the_result_survives_save_and_reload_and_booleans() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        run(&mut a, &square, "Solid=Yes\nToBoundary", &slope);
        let dir = std::env::temp_dir().join(format!("nw-srf-to-boundary-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("made.3dm");
        typed(&mut a, &format!("SaveAs {}\n", path.display()));
        assert!(path.exists(), "{:?}", a.hud.cmd.transcript());
        let mut b = app();
        typed(&mut b, &format!("Open {}\n", path.display()));
        assert_eq!(count(&b), 3, "{:?}", b.hud.cmd.transcript());
        let made = (b.scene.doc.objects.iter())
            .find(|o| inspect(&o.geometry).airtight == 1)
            .unwrap();
        let Geometry::Solid(Source::Recipe(recipe)) = &made.geometry else {
            panic!("the recipe was lost")
        };
        assert!(recipe.contains("extrude_to_boundary"));
        assert!((inspect(&made.geometry).volume - 14.0).abs() < 1e-9);
        let made = made.id_string();
        let cube = solid(&mut b, r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        typed(&mut b, &format!("BooleanDifference\n{made}\n\n{cube}\n\n"));
        assert!(
            (inspect(last(&b)).volume - 13.0).abs() < 1e-9,
            "{:?}",
            b.hud.cmd.transcript()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Acceptance: what cannot be done is refused by name; nothing changes, no Undo step.
    #[test]
    fn what_cannot_end_the_extrusion_is_refused_by_name() {
        let (mut a, [square, slope]) = setup(SQUARE, SLOPE);
        let half = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[1,-5,3],[9,-5,3],[9,9,3],[1,9,3],[1,-5,3]]}]]}"#,
        );
        typed(&mut a, "Line\n0,0,7\n0,10,7\n");
        let line = a.scene.doc.objects.last().unwrap().id_string();
        let before = (undos(&a), count(&a));
        for (lines, boundary, why) in [
            ("ToBoundary", &half, "does not fully cover the extrusion"),
            ("ToBoundary", &line, "is not an exact surface"),
            (
                "BothSides=Yes\nToBoundary",
                &slope,
                "ToBoundary cannot be combined with BothSides",
            ),
        ] {
            run(&mut a, &square, lines, boundary);
            assert!(said(&a, why), "{why}: {:?}", a.hud.cmd.transcript());
            assert!(!said(&a, "ExtrudeSrf: ExtrudeSrf:"));
            a.key(crate::app::Key::Esc, 0, "");
            assert_eq!((undos(&a), count(&a)), before, "{why}");
        }
        assert!(!said(&a, "not implemented yet"));
    }
}

/// ExtrudeCrv's ToBoundary option (#51).
#[cfg(all(test, feature = "exact"))]
mod extrude_crv_tests {
    use super::super::fillet_to_rail::app_tests::{area, count, drawn, said, undos};
    use super::super::tests::{app, solid, typed};
    use super::*;
    use std::f64::consts::PI;

    /// The plane z = 3 + x / 2 over x and y from -5 to 5.
    const SLOPE: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-5,-5,0.5],[5,-5,5.5],[5,5,5.5],[-5,5,0.5],[-5,-5,0.5]]}]]}"#;
    const CORNER: &str = "Polyline\n0,0,0\n2,0,0\n2,2,0\n\n";

    /// The boundary and then the curve that `words` draw.
    fn start(boundary: &str, words: &str) -> (App, String, String) {
        let mut a = app();
        a.ensure_authority().unwrap();
        let b = solid(&mut a, boundary);
        let c = drawn(&mut a, words);
        a.scene.selected.clear();
        a.sync();
        (a, c, b)
    }

    fn level(z: f64) -> String {
        format!(
            r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[[-20,-20,{z}],[20,-20,{z}],[20,20,{z}],[-20,20,{z}],[-20,-20,{z}]]}}]]}}"#
        )
    }

    fn last(a: &App) -> &Geometry {
        &a.scene.doc.objects.last().unwrap().geometry
    }

    fn inspect(g: &Geometry) -> crate::exact::Inspection {
        let Geometry::Solid(s) = g else {
            panic!("not exact: {g:?}")
        };
        crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    /// `curves` (names, one a line) selected beforehand, then the command.
    fn run(a: &mut App, curves: &str, lines: &str, boundary: &str) {
        let objects = a.scene.doc.objects.iter().enumerate();
        let named = objects.filter(|(_, o)| curves.lines().any(|n| n == o.id_string()));
        a.scene.selected = named.map(|(k, _)| k as u32).collect();
        a.sync();
        typed(a, &format!("ExtrudeCrv\n{lines}\n{boundary}\n"));
    }

    /// Acceptance: exact faces, closed-form volume, one Undo step, both inputs stay, and the
    /// toolbar's spelling works. Solid starts at Yes, as for a distance.
    #[test]
    fn a_circle_up_to_a_sloped_plane_is_an_exact_cylinder_cut_by_it() {
        for word in ["ToBoundary", "_ToBoundary=_Yes"] {
            let (mut a, circle, slope) = start(SLOPE, "Circle\n0,0,0\n2\n");
            let n = undos(&a);
            run(&mut a, &circle, word, &slope);
            assert!(said(&a, "(ToBoundary)"), "{:?}", a.hud.cmd.transcript());
            assert_eq!((undos(&a), count(&a)), (n + 1, 3));
            let i = inspect(last(&a));
            assert_eq!((i.valid, i.airtight, i.face_count), (1, 1, 3));
            assert_eq!((i.kinds[0], i.kinds[1]), (2, 1), "{:?}", i.kinds);
            assert!((i.volume - 12.0 * PI).abs() < 1e-7, "{}", i.volume);
            typed(&mut a, "Undo\n");
            assert_eq!((undos(&a), count(&a)), (n, 2));
        }
    }

    /// An open curve gives its walls whatever Solid says; a closed one only with Solid=No.
    #[test]
    fn open_curves_and_solid_no_give_the_walls() {
        let (mut a, corner, slope) = start(SLOPE, CORNER);
        run(&mut a, &corner, "ToBoundary", &slope);
        let i = inspect(last(&a));
        assert_eq!((i.airtight, i.face_count, i.kinds[0]), (0, 2, 2));
        assert!((area(last(&a)) - 15.0).abs() < 1e-7);
        let circle = drawn(&mut a, "Circle\n0,0,0\n2\n");
        run(&mut a, &circle, "Solid=No\nToBoundary", &slope);
        let i = inspect(last(&a));
        assert_eq!((i.airtight, i.face_count, i.kinds[1]), (0, 1, 1));
        assert!((area(last(&a)) - 12.0 * PI).abs() < 1e-7);
    }

    /// Two curves in one Undo step; DeleteInput takes both and never the boundary.
    #[test]
    fn several_curves_are_one_step_and_delete_input_keeps_the_boundary() {
        let (mut a, corner, slope) = start(SLOPE, CORNER);
        let circle = drawn(&mut a, "Circle\n-2,-2,0\n1\n");
        let n = undos(&a);
        let both = format!("{corner}\n{circle}");
        run(&mut a, &both, "DeleteInput=Yes\nToBoundary", &slope);
        assert!(
            said(&a, "Created 2 extrusions"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), count(&a)), (n + 1, 3));
        assert_eq!(a.scene.doc.objects[0].id_string(), slope);
        typed(&mut a, "Undo\n");
        assert_eq!((undos(&a), count(&a)), (n, 3));
        assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == corner));
    }

    /// Without Direction the side of the boundary is taken; a picked one is followed as it
    /// is, so a boundary behind it is refused.
    #[test]
    fn a_picked_direction_is_followed_and_never_reversed() {
        let (mut a, corner, floor) = start(&level(-4.0), CORNER);
        run(&mut a, &corner, "ToBoundary", &floor);
        assert!((area(last(&a)) - 16.0).abs() < 1e-7);
        // Down and sideways: the wall along x keeps its area, the other one leans.
        run(
            &mut a,
            &corner,
            "Direction\n0,0,0\n3,0,-4\nToBoundary",
            &floor,
        );
        assert_eq!(count(&a), 4, "{:?}", a.hud.cmd.transcript());
        assert!((area(last(&a)) - 18.0).abs() < 1e-7);
        let before = (undos(&a), count(&a));
        let up = "Direction\n0,0,0\n0,0,1\nToBoundary";
        run(&mut a, &corner, up, &floor);
        assert!(
            said(&a, &format!("ExtrudeCrv: {BEHIND}. Nothing was changed.")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), count(&a)), before);
    }

    /// A box around the curve ends the extrusion on both sides; more of it lies below.
    #[test]
    fn of_two_sides_the_one_with_more_of_the_boundary_is_taken() {
        let around =
            r#"{"kind":"box","dx":20,"dy":20,"dz":8,"xform":[1,0,0,-9,0,1,0,-9,0,0,1,-6,0,0,0,1]}"#;
        let (mut a, corner, around) = start(around, CORNER);
        run(&mut a, &corner, "ToBoundary", &around);
        assert_eq!(count(&a), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(last(&a)) - 24.0).abs() < 1e-7);
    }

    /// At the boundary step a click takes the whole object, also on one of its edges: the
    /// curve step's edge picking is over then.
    #[test]
    fn a_click_on_an_edge_of_the_boundary_takes_the_boundary() {
        let (mut a, corner, slope) = start(SLOPE, CORNER);
        typed(&mut a, &format!("ExtrudeCrv\n{corner}\nToBoundary\n"));
        assert!(a.prompt().starts_with("Select boundary surface"));
        let (x, y) = crate::snap::project(a.scene.camera(), [0.0, -5.0, 3.0]).unwrap();
        assert!(a.edge_curve_at(x, y).is_some(), "the click is on an edge");
        a.click(x, y);
        assert_eq!(count(&a), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(last(&a)) - 15.0).abs() < 1e-7);
        let _ = slope;
    }

    #[test]
    fn the_result_survives_save_and_reload() {
        let (mut a, corner, slope) = start(SLOPE, CORNER);
        run(&mut a, &corner, "ToBoundary", &slope);
        let dir = std::env::temp_dir().join(format!("nw-crv-to-boundary-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("made.3dm");
        typed(&mut a, &format!("SaveAs {}\n", path.display()));
        let mut b = app();
        typed(&mut b, &format!("Open {}\n", path.display()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(count(&b), 3, "{:?}", b.hud.cmd.transcript());
        let kept = b.scene.doc.objects.iter().any(|o| {
            matches!(&o.geometry, Geometry::Solid(Source::Recipe(r))
                if r.contains("extrude_to_boundary") && (area(&o.geometry) - 15.0).abs() < 1e-7)
        });
        assert!(kept, "the recipe was lost");
    }

    /// Acceptance: what cannot be done is refused by name; nothing changes, no Undo step,
    /// and one curve that fails leaves the others undone too.
    #[test]
    fn what_cannot_end_the_extrusion_is_refused_by_name() {
        let half = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[1,-5,3],[9,-5,3],[9,9,3],[1,9,3],[1,-5,3]]}]]}"#;
        let (mut a, corner, half) = start(half, CORNER);
        let circle = drawn(&mut a, "Circle\n0,0,0\n2\n");
        let inside = drawn(&mut a, "Circle\n4,4,0\n1\n");
        let wall = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[1,-5,-5],[1,5,-5],[1,5,5],[1,-5,5],[1,-5,-5]]}]]}"#,
        );
        let before = (undos(&a), count(&a));
        let both = format!("{inside}\n{circle}");
        for (curves, lines, boundary, why) in [
            (
                &corner,
                "ToBoundary",
                &half,
                "does not fully cover the extrusion",
            ),
            (
                &circle,
                "ToBoundary",
                &half,
                "does not fully cover the extrusion",
            ),
            (
                &both,
                "ToBoundary",
                &half,
                "does not fully cover the extrusion",
            ),
            (
                &circle,
                "ToBoundary",
                &wall,
                "the boundary cuts the curve itself",
            ),
            (&corner, "ToBoundary", &circle, "is not an exact surface"),
            (
                &corner,
                "BothSides=Yes\nToBoundary",
                &half,
                "ToBoundary cannot be combined with BothSides",
            ),
            (
                &corner,
                "SplitAtTangents=Yes\nToBoundary",
                &half,
                "SplitAtTangents is not implemented yet with ToBoundary",
            ),
        ] {
            a.hud.cmd.message("--");
            run(&mut a, curves, lines, boundary);
            let t = a.hud.cmd.transcript().to_vec();
            let from = t.iter().rposition(|l| l == "--").unwrap();
            assert!(t[from..].iter().any(|l| l.contains(why)), "{why}: {t:?}");
            a.key(crate::app::Key::Esc, 0, "");
            assert_eq!((undos(&a), count(&a)), before, "{why}");
        }
        assert!(!said(&a, "extrude_to_boundary"));
    }
}
