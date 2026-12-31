//! SPDX-License-Identifier: GPL-3.0-or-later
//! SelBox and SelVolumeSphere (#95).
use super::*;
use crate::app::tests::{app, typed};
use crate::document::{Face, NurbsSurface};

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn put(a: &mut App, g: Geometry) {
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
}

fn line(a: P3, b: P3) -> NurbsCurve {
    NurbsCurve {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        rational: false,
    }
}

/// A point in the box from 0,0,0 to 10,10,10, a line that leaves it, one far away.
fn three() -> App {
    let mut a = app();
    put(&mut a, Geometry::Point([5.0; 3]));
    put(&mut a, Geometry::Curve(line([5.0; 3], [5.0, 5.0, 15.0])));
    put(&mut a, Geometry::Point([5.0, 5.0, 40.0]));
    a.scene.selected.clear();
    a
}

/// What `text` selects, from nothing.
fn picks(a: &mut App, text: &str) -> Vec<u32> {
    a.scene.selected.clear();
    typed(a, &format!("{text}\n"));
    assert!(a.crv_tool.is_none(), "{text}: {}", last(a));
    a.scene.selected.clone()
}

#[test]
fn sel_box_has_four_ways_to_select() {
    let mut a = three();
    for (mode, want) in [
        ("Window", vec![0]),
        ("crossing", vec![0, 1]),
        ("InvertWindow", vec![2]),
        ("InvertCrossing", vec![1, 2]),
    ] {
        let text = format!("SelBox\nSelectionMode={mode}\n0,0\n10,10\n10");
        assert_eq!(picks(&mut a, &text), want, "{mode}");
    }
    let ask = |a: &App| a.curve_tool_prompt().unwrap();
    typed(&mut a, "SelBox\n");
    let first = "First corner of selection box";
    assert_eq!(ask(&a), format!("{first} ( SelectionMode=Window ):"));
    typed(&mut a, "SelectionMode\n");
    assert_eq!(ask(&a), format!("{first} ( SelectionMode=Crossing ):"));
    typed(&mut a, "SelectionMode=Fence\n");
    assert_eq!(
        last(&a),
        "SelectionMode must be one of Window, Crossing, InvertWindow, InvertCrossing"
    );
    typed(&mut a, "\n");
    assert!(a.crv_tool.is_none());
}

#[test]
fn sel_box_goes_down_too_and_takes_a_point_for_its_height() {
    let mut a = three();
    // From above: the base is where its first corner is.
    assert_eq!(picks(&mut a, "SelBox\n10,10,41\n0,0,41\n-2"), [2]);
    assert!(picks(&mut a, "SelBox\n10,10,41\n0,0,41\n2").is_empty());
    assert_eq!(picks(&mut a, "SelBox\n0,0,1\n10,10,1\n77,88,16"), [0, 1]);
    // The line ends at 15: the height is from the base, not from zero.
    assert_eq!(picks(&mut a, "SelBox\n0,0,1\n10,10,1\n77,88,14.5"), [0]);
}

#[test]
fn sel_volume_sphere_takes_a_radius_a_diameter_or_a_point() {
    let mut a = three();
    assert_eq!(picks(&mut a, "SelVolumeSphere\n5,5,5\n10"), [0, 1]);
    assert_eq!(picks(&mut a, "SelVolumeSphere\n5,5,5\n9.9"), [0]);
    assert_eq!(picks(&mut a, "SelVolumeSphere\n5,5,5\nDiameter\n19"), [0]);
    assert_eq!(picks(&mut a, "SelVolumeSphere\n5,5,5\nD\nR\n19"), [0, 1]);
    assert_eq!(picks(&mut a, "SelVolumeSphere\n5,5,5\n5,15,5"), [0, 1]);
    typed(&mut a, "SelVolumeSphere\n");
    let first = "Center of selection sphere ( SelectionMode=Window ):";
    assert_eq!(a.curve_tool_prompt().unwrap(), first);
    typed(&mut a, "0,0,0\n");
    let radius = "Radius ( Diameter  SelectionMode=Window ):";
    assert_eq!(a.curve_tool_prompt().unwrap(), radius);
}

/// Nothing wrong ends the command, and the selection stays.
#[test]
fn no_volume_is_refused_and_asked_for_again() {
    let mut a = three();
    a.scene.selected = vec![2];
    typed(&mut a, "SelBox\n0,0\n0,10\n");
    assert_eq!(last(&a), "SelBox: the base has no area");
    typed(&mut a, "10,10\n0\n");
    assert_eq!(last(&a), "SelBox: the height must not be zero");
    typed(&mut a, "ten\n");
    assert_eq!(last(&a), "Unknown answer \"ten\"");
    typed(&mut a, "10\n");
    assert_eq!(last(&a), "1 object added to selection.");
    assert_eq!(a.scene.selected, [0, 2]);
    typed(&mut a, "SelVolumeSphere\n5,5,5\n-1\n");
    assert_eq!(last(&a), "SelVolumeSphere: the radius must be above zero");
    typed(&mut a, "10\n");
    assert_eq!(last(&a), "1 object added to selection.");
    assert_eq!(a.scene.selected, [0, 1, 2]);
}

#[test]
fn locked_objects_stay_out_and_groups_come_whole() {
    let mut a = three();
    let id = a.scene.doc.objects[0].id;
    a.scene.doc.locked.insert(id);
    let all = "SelVolumeSphere\nSelectionMode=Crossing\n0,0,0\n100";
    assert_eq!(picks(&mut a, all), [1, 2]);
    a.scene.doc.locked.clear();
    a.scene.selected = vec![0, 2];
    typed(&mut a, "Group\n");
    assert_eq!(picks(&mut a, "SelVolumeSphere\n5,5,5\n1"), [0, 2]);
}

fn face(cvs: Vec<f64>) -> Face {
    Face {
        surface: NurbsSurface {
            order: [2, 3],
            count: [2, 3],
            knots: [vec![0.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
            cvs,
            rational: false,
        },
        planar: false,
        outer_loop: Vec::new(),
        inner_loops: Vec::new(),
        uv_loops: Vec::new(),
    }
}

/// How one geometry lies in the sphere about `c`: Window, Crossing.
fn seen(g: &Geometry, c: P3, r: f64) -> [bool; 2] {
    let mut look = Look::new(Volume::sphere(c, r).unwrap(), 1e-3);
    assert!(look_at(&mut look, g, |_| None, 1e-3));
    [Mode::Window, Mode::Crossing].map(|m| look.selected(m))
}

#[test]
fn every_kind_of_object_is_looked_at() {
    // A parabolic sheet, highest at 0.5 over x = 5, y from 0 to 10.
    let mut cvs = Vec::new();
    for y in [0.0, 10.0] {
        for (x, z) in [(0.0, 0.0), (5.0, 1.0), (10.0, 0.0)] {
            cvs.extend([x, y, z, 1.0]);
        }
    }
    let sheet = Geometry::Brep {
        faces: vec![face(cvs.clone())],
        edges: Vec::new(),
    };
    assert_eq!(seen(&sheet, [5.0, 5.0, 1.5], 1.01), [false, true]);
    assert_eq!(seen(&sheet, [5.0, 5.0, 1.5], 0.99), [false; 2]);
    assert_eq!(seen(&sheet, [5.0, 5.0, 0.0], 8.0), [true; 2]);
    // The same sheet cut to the half with x below 5: the sphere is over the other half.
    let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 0.5], [0.0, 0.5], [0.0, 0.0]];
    let side = |w: &[[f64; 2]]| line([w[0][0], w[0][1], 0.0], [w[1][0], w[1][1], 0.0]);
    let mut half = face(cvs);
    half.uv_loops = vec![square.windows(2).map(side).collect()];
    let half = Geometry::Brep {
        faces: vec![half],
        edges: Vec::new(),
    };
    assert_eq!(seen(&half, [8.0, 5.0, 0.3], 1.0), [false; 2]);
    assert_eq!(seen(&half, [2.0, 5.0, 0.3], 1.0), [false, true]);
    // Only an edge reaches the sphere.
    let edge = Geometry::Brep {
        faces: Vec::new(),
        edges: vec![line([0.0; 3], [10.0, 0.0, 0.0])],
    };
    assert_eq!(seen(&edge, [5.0, 0.0, 0.0], 1.0), [false, true]);
    // A vertex that no face uses is not shown, so it does not count.
    let mesh = Geometry::Mesh {
        vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [90.0; 3]],
        triangles: vec![[0, 1, 2]],
    };
    assert_eq!(seen(&mesh, [0.0; 3], 1.0), [true; 2]);
    assert_eq!(seen(&mesh, [0.3, 0.3, 0.0], 0.1), [false, true]);
    assert_eq!(seen(&mesh, [90.0; 3], 1.0), [false; 2]);
    let bare = Geometry::Mesh {
        vertices: vec![[0.0; 3]],
        triangles: Vec::new(),
    };
    assert_eq!(seen(&bare, [0.0; 3], 1.0), [false; 2]);
    let note = |strokes: Vec<Vec<P3>>| Geometry::Annotation {
        lines: vec![vec![[0.0; 3], [4.0, 0.0, 0.0]]],
        text: Some(([20.0, 0.0, 0.0], "8".into())),
        strokes,
        mask: None,
    };
    assert_eq!(seen(&note(Vec::new()), [2.0, 0.0, 0.0], 3.0), [false, true]);
    assert_eq!(
        seen(&note(Vec::new()), [20.0, 0.0, 0.0], 1.0),
        [false, true]
    );
    let drawn = note(vec![vec![[4.0, 0.0, 0.0], [4.5, 0.0, 0.0]]]);
    assert_eq!(seen(&drawn, [2.0, 0.0, 0.0], 3.0), [true; 2]);
}

/// The members of a block instance count as one object.
#[test]
fn an_instance_is_in_when_all_its_members_are() {
    let mut a = three();
    let at = |z| (Geometry::Point([0.0, 0.0, z]), [0; 4]);
    a.scene.doc.objects[2].geometry = Geometry::Instance(vec![at(0.0), at(3.0)]);
    let ball = |mode, r| format!("SelVolumeSphere\nSelectionMode={mode}\n0,0,0\n{r}");
    assert!(picks(&mut a, &ball("Window", 2)).is_empty());
    assert_eq!(picks(&mut a, &ball("Crossing", 2)), [2]);
    assert_eq!(picks(&mut a, &ball("Window", 4)), [2]);
}

#[test]
fn a_solid_is_looked_at_as_displayed_or_named_as_left_out() {
    use crate::exact::{Display, FaceMesh, Source};
    let solid = Geometry::Solid(Source::Recipe("{}".into()));
    let shown = Display {
        faces: vec![FaceMesh {
            surface_type: 0,
            vertices: vec![[0.0; 3], [9.0, 0.0, 0.0], [0.0, 9.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        }],
        edges: vec![vec![[0.0; 3], [0.0, 0.0, 9.0]]],
        ..Default::default()
    };
    let shown = std::sync::Arc::new(shown);
    let at = |c| {
        let mut look = Look::new(Volume::sphere(c, 1.0).unwrap(), 1e-3);
        assert!(look_at(&mut look, &solid, |_| Some(shown.clone()), 1e-3));
        look.selected(Mode::Crossing)
    };
    assert!(at([3.0, 3.0, 0.5]) && at([0.0, 0.0, 8.0]) && !at([3.0, 3.0, 3.0]));

    let mut a = three();
    a.scene.doc.objects[2].geometry = solid.clone();
    typed(
        &mut a,
        "SelBox\nSelectionMode=InvertCrossing\n0,0\n10,10\n10\n",
    );
    let told = "1 object added to selection. 1 solid left out: not displayed yet.";
    assert_eq!(last(&a), told);
    assert_eq!(a.scene.selected, [1]);
    // Neither is a block that has it, whatever its other members.
    let far = Geometry::Point([99.0; 3]);
    a.scene.doc.objects[2].geometry = Geometry::Instance(vec![(far, [0; 4]), (solid, [0; 4])]);
    a.scene.selected.clear();
    typed(
        &mut a,
        "SelBox\nSelectionMode=InvertCrossing\n0,0\n10,10\n10\n",
    );
    assert_eq!(last(&a), told);
    assert_eq!(a.scene.selected, [1]);
}

/// The toolbar button, three clicks and the preview.
#[test]
fn sel_box_takes_clicks_and_shows_the_box() {
    let mut a = three();
    a.run_chrome_command("selbox");
    let axes = a.select_volume_axes();
    let wires = |a: &App, q| {
        let r = a.crv_tool.as_ref().unwrap();
        r.select_volume.wires(Some(q), axes)
    };
    assert!(wires(&a, [1.0; 3]).is_empty());
    for (k, p) in [[0.0, 0.0, 0.0], [10.0, 10.0, 0.0]].into_iter().enumerate() {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
        let r = a.crv_tool.as_ref().unwrap();
        assert_eq!(r.select_volume.points.len(), k + 1, "{}", last(&a));
        assert_eq!(wires(&a, [4.0, 5.0, 6.0]).len(), [1, 6][k]);
    }
    let top = wires(&a, [4.0, 5.0, 6.0])[1].clone();
    assert!(top.iter().all(|p| p[2] == 6.0), "{top:?}");
    typed(&mut a, "10\n");
    assert_eq!(a.scene.selected, [0], "{}", last(&a));
    typed(&mut a, "SelVolumeSphere\n1,2,3\n");
    let circles = wires(&a, [1.0, 2.0, 5.0]);
    assert_eq!(circles.len(), 3);
    for p in circles.iter().flatten() {
        assert!((dist(*p, [1.0, 2.0, 3.0]) - 2.0).abs() < 1e-12);
    }
}
