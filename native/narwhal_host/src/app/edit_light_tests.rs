// SPDX-License-Identifier: GPL-3.0-or-later
//! EditLightByLooking and EditLightByHighlight through the app's own typed lines and mouse.

use super::edit_light::mirrored;
use super::tests::{four_views, typed};
use super::App;
use crate::buttons::{Button, Buttons};
use crate::camera::Camera;
use crate::document::Geometry;
use crate::snap;
use crate::tess::P3;
use narwhal_host_chrome::PointerButton;
use narwhal_host_document as hd;
use narwhal_host_document::display::{Light, LIGHT_LINEAR, LIGHT_SPOT};
use narwhal_ui_core::routing::Key;

const TOP: usize = 0;

/// Four views without grid snap, object snaps or Gumball.
fn views() -> App {
    let mut a = four_views();
    for flag in ["gumball", "grid_snap", "ortho", "osnap"] {
        if a.hud.flag(flag) {
            a.hud.toggle(flag);
        }
    }
    a
}

fn perspective(a: &App) -> usize {
    let k = a.scene.views.iter().position(|v| v.name == "Perspective");
    k.expect("a Perspective pane")
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    a.map(|c| c / len(a))
}
#[track_caller]
fn near(a: P3, b: P3, tol: f64) {
    assert!(len(sub(a, b)) < tol, "{a:?} is not {b:?}");
}

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}
/// The document's only light.
fn light(a: &App) -> Light {
    let all = doc(a).lights();
    assert_eq!(all.len(), 1);
    all[0].1.clone()
}
/// The last message, before the prompt that is asked again.
fn last(a: &App) -> String {
    let lines = a.hud.cmd.transcript();
    let n = lines.len();
    let asked = a.shapec.is_some() && lines[n - 1] == a.prompt();
    lines[n - 1 - usize::from(asked)].clone()
}
fn esc(a: &mut App) {
    a.key(Key::Esc, 0, "");
}
fn center(a: &App, k: usize) -> (f64, f64) {
    let c = &a.scene.views[k].camera;
    (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0)
}
fn click(a: &mut App, k: usize, p: P3) {
    let (x, y) = snap::project(&a.scene.views[k].camera, p).unwrap();
    a.cursor(x, y);
    a.click(x, y);
}
/// The middle of the first line of the shown object `k`'s widget.
fn on_widget(a: &App, k: usize) -> P3 {
    let Geometry::Annotation { lines, .. } = &a.scene.doc.objects[k].geometry else {
        panic!("not a widget");
    };
    [0, 1, 2].map(|i| (lines[0][0][i] + lines[0][1][i]) / 2.0)
}
/// A navigation drag with the right button in pane `k`.
fn drag(a: &mut App, k: usize, mods: u32) {
    let from = center(a, k);
    let mut b = Buttons::default();
    assert!(a.nav_press(from.0, from.1, PointerButton::Right).is_none());
    b.press(Button::Right, from.0, from.1, 0.0);
    for s in 1..=40 {
        let (x, y) = (from.0 + s as f64 * 1.7, from.1 + s as f64 * 0.6);
        for (btn, dx, dy) in b.motion(x, y) {
            a.nav_drag(btn, dx, dy, mods);
        }
    }
    b.release(Button::Right, 10.0);
}
fn all_cameras(a: &App) -> Vec<Camera> {
    a.scene.views.iter().map(|v| v.camera).collect()
}

/// A slanted spotlight, the Perspective pane active, and the command at its light pick.
fn with_spot() -> (App, usize) {
    let mut a = views();
    typed(&mut a, "Spotlight\n1,2,0\n2\n6,-4,8\n");
    let k = perspective(&a);
    a.scene.active = k;
    (a, k)
}
fn looking() -> (App, usize) {
    let (mut a, k) = with_spot();
    typed(&mut a, "EditLightByLooking\n");
    assert_eq!(a.prompt(), "Select a spotlight");
    let p = on_widget(&a, 0);
    click(&mut a, k, p);
    assert_eq!(
        a.prompt(),
        "Navigate the view to move the light. Press Enter when done"
    );
    (a, k)
}

#[test]
fn the_view_stands_at_the_light_and_looks_along_it() {
    let (a, k) = looking();
    let (cam, l) = (a.scene.views[k].camera, light(&a));
    assert_eq!(a.scene.active, k);
    near(cam.eye(), l.location, 1e-9);
    near(cam.forward(), unit(l.direction), 1e-9);
    near(cam.eye(), [6.0, -4.0, 8.0], 1e-9);
    assert!(!cam.parallel);
    assert!((cam.half_angle_deg() - l.spot_angle.to_degrees()).abs() < 1e-9);
}

/// A parallel view looks through the light too, and is parallel again afterwards.
#[test]
fn a_parallel_view_turns_to_perspective_and_back() {
    let (mut a, _) = with_spot();
    a.scene.active = TOP;
    let before = all_cameras(&a);
    typed(&mut a, "EditLightByLooking\n");
    let p = on_widget(&a, 0);
    click(&mut a, TOP, p);
    assert!(!a.scene.views[TOP].camera.parallel);
    near(a.scene.views[TOP].camera.eye(), [6.0, -4.0, 8.0], 1e-9);
    typed(&mut a, "\n");
    assert_eq!(all_cameras(&a), before);
}

#[test]
fn orbiting_then_enter_moves_the_light_and_gives_the_view_back() {
    let (mut a, k) = with_spot();
    let before = all_cameras(&a);
    let (old, undo) = (light(&a), doc(&a).undo_count());
    typed(&mut a, "EditLightByLooking\n");
    let p = on_widget(&a, 0);
    click(&mut a, k, p);
    drag(&mut a, k, 0);
    let cam = a.scene.views[k].camera;
    assert!(len(sub(cam.eye(), old.location)) > 0.5, "the orbit moved");
    assert_eq!(light(&a), old, "nothing changes before Enter");
    typed(&mut a, "\n");
    assert_eq!(last(&a), "EditLightByLooking: the light moved");
    let new = light(&a);
    near(new.location, cam.eye(), 1e-9);
    near(unit(new.direction), cam.forward(), 1e-9);
    assert!((len(new.direction) - len(old.direction)).abs() < 1e-9);
    assert_eq!(new.spot_angle, old.spot_angle);
    assert_eq!(all_cameras(&a), before);
    assert_eq!(doc(&a).undo_count(), undo + 1);
    typed(&mut a, "Undo\n");
    assert_eq!(light(&a), old);
    typed(&mut a, "Redo\n");
    assert_eq!(light(&a), new);
}

/// Zooming goes along the light's direction, panning across it; the lens is the view's.
#[test]
fn zoom_pan_and_lens_move_the_light_but_not_its_cone() {
    let (mut a, k) = looking();
    let old = light(&a);
    a.scene.views[k].camera.zoom(3.0);
    typed(&mut a, "\n");
    let new = light(&a);
    near(unit(new.direction), unit(old.direction), 1e-9);
    let tip = |l: &Light| sub(l.location, l.direction.map(|c| -c));
    near(tip(&new), tip(&old), 1e-9);
    assert!(len(new.direction) < 0.9 * len(old.direction));
    typed(&mut a, "EditLightByLooking\n");
    let p = on_widget(&a, 0);
    click(&mut a, k, p);
    a.scene.views[k].camera.pan(40.0, 25.0);
    a.scene.views[k].camera.lens *= 2.0;
    typed(&mut a, "\n");
    let moved = light(&a);
    near(moved.direction, new.direction, 1e-9);
    assert!(len(sub(moved.location, new.location)) > 1e-3);
    assert_eq!(moved.spot_angle, old.spot_angle);
}

#[test]
fn enter_without_navigating_and_escape_change_nothing() {
    for navigate in [false, true] {
        let (mut a, k) = with_spot();
        let before = all_cameras(&a);
        let (old, revision) = (light(&a), doc(&a).revision());
        typed(&mut a, "EditLightByLooking\n");
        let p = on_widget(&a, 0);
        click(&mut a, k, p);
        assert_ne!(all_cameras(&a), before);
        if navigate {
            drag(&mut a, k, 0);
            esc(&mut a);
            assert_eq!(last(&a), "EditLightByLooking cancelled");
        } else {
            typed(&mut a, "\n");
            assert_eq!(last(&a), "EditLightByLooking: nothing changed");
        }
        assert!(a.shapec.is_none());
        assert_eq!(all_cameras(&a), before);
        assert_eq!((light(&a), doc(&a).revision()), (old, revision));
    }
}

/// UndoView goes back to what was before the command, not into it.
#[test]
fn the_look_through_the_light_is_in_no_view_history() {
    let (mut a, k) = with_spot();
    a.settle_views();
    let first = all_cameras(&a);
    a.scene.views[k].camera.zoom(2.0);
    let before = all_cameras(&a);
    typed(&mut a, "EditLightByLooking\n");
    let p = on_widget(&a, 0);
    click(&mut a, k, p);
    drag(&mut a, k, 0);
    drag(&mut a, k, 0);
    typed(&mut a, "\n");
    assert_eq!(all_cameras(&a), before);
    typed(&mut a, "UndoView\n");
    assert_eq!(all_cameras(&a), first);
}

/// Another command from the toolbar ends this one: the view goes back first.
#[test]
fn another_command_gives_the_view_back() {
    let (mut a, k) = with_spot();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let before = all_cameras(&a);
    typed(&mut a, "EditLightByLooking\n");
    let p = on_widget(&a, 0);
    click(&mut a, k, p);
    assert_ne!(all_cameras(&a), before);
    a.run_chrome_command("line");
    assert!(a.shapec.is_none());
    assert_eq!(all_cameras(&a), before);
}

/// Only the view that looks through the light moves it.
#[test]
fn navigating_another_view_moves_no_light() {
    let (mut a, k) = looking();
    let old = light(&a);
    drag(&mut a, TOP, 0);
    let top = a.scene.views[TOP].camera;
    typed(&mut a, "\n");
    assert_eq!(last(&a), "EditLightByLooking: nothing changed");
    assert_eq!(light(&a), old);
    assert_eq!(a.scene.views[TOP].camera, top, "Top stays where it went");
    assert_ne!(k, TOP);
}

#[test]
fn looking_refuses_by_name() {
    let (mut a, k) = with_spot();
    typed(&mut a, "Line\n-5,-5,0\n-2,-5,0\nPointLight\n-4,3,0\n");
    let undo = doc(&a).undo_count();
    let before = all_cameras(&a);
    typed(&mut a, "EditLightByLooking\nNewSpotlight\n");
    assert!(last(&a).contains("NewSpotlight is not implemented yet"));
    click(&mut a, TOP, [-3.5, -5.0, 0.0]);
    assert!(last(&a).contains("is not a light"), "{}", last(&a));
    let p = on_widget(&a, 2);
    click(&mut a, TOP, p);
    assert!(last(&a).contains("is not a spotlight"), "{}", last(&a));
    esc(&mut a);
    // A locked view could not be navigated.
    a.scene.active = k;
    a.scene.views[k].locked = true;
    typed(&mut a, "EditLightByLooking\n");
    let p = on_widget(&a, 0);
    click(&mut a, k, p);
    assert_eq!(
        last(&a),
        "EditLightByLooking: the view is locked; unlock it first"
    );
    a.scene.views[k].locked = false;
    // Text while the view looks through the light.
    typed(&mut a, "EditLightByLooking\n");
    click(&mut a, k, p);
    typed(&mut a, "1,2,3\n");
    assert!(last(&a).contains("navigate the view, then press Enter"));
    esc(&mut a);
    // A locked light, by name.
    let id = a.scene.doc.objects[0].id;
    let name = a.scene.doc.objects[0].id_string();
    a.scene.doc.locked.insert(id);
    for c in ["EditLightByLooking", "EditLightByHighlight"] {
        typed(&mut a, &format!("{c}\n{name}\n"));
        assert!(last(&a).contains("is locked"), "{}", last(&a));
        esc(&mut a);
    }
    assert_eq!(all_cameras(&a), before);
    assert_eq!(doc(&a).undo_count(), undo);
}

/// Linear and rectangular lights say that they are not done yet.
#[test]
fn a_linear_light_is_refused_by_both() {
    let mut a = views();
    typed(&mut a, "PointLight\n1,1,1\n");
    let (id, mut l) = doc(&a).lights()[0].clone();
    l.style = LIGHT_LINEAR;
    l.length = [2.0, 0.0, 0.0];
    a.special_commit("test", |t, _| {
        let o = t.document().object_with_light(id, &l);
        let o = o.map_err(|e| e.message().to_string())?;
        t.replace_object(o).map_err(|e| e.message().to_string())?;
        Ok(1)
    })
    .unwrap();
    assert_eq!(light(&a).style, LIGHT_LINEAR);
    for c in ["EditLightByLooking", "EditLightByHighlight"] {
        a.scene.selected = vec![0];
        typed(&mut a, &format!("{c}\n"));
        assert!(
            last(&a).contains("is a linear light; that is not implemented yet"),
            "{}",
            last(&a)
        );
        esc(&mut a);
    }
}

/// The law of the mirror, by hand: an eye at (0, -3, 4) sees the origin of the plane
/// z = 0; the light must stand on the ray through (0, 3, 4).
#[test]
fn the_light_goes_where_the_point_mirrors_it() {
    let l = Light {
        style: LIGHT_SPOT,
        on: true,
        location: [10.0, 0.0, 0.0],
        direction: [0.0, 0.0, -2.0],
        length: [0.0; 3],
        width: [0.0; 3],
        spot_angle: 0.3,
        color: [255; 4],
        intensity: 1.0,
        name: String::new(),
    };
    let d = [0.0, 0.6, -0.8];
    for n in [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0]] {
        let m = mirrored(&l, [0.0; 3], n, d).unwrap();
        near(m.location, [0.0, 6.0, 8.0], 1e-12);
        near(m.direction, [0.0, -1.2, -1.6], 1e-12);
        assert_eq!(m.spot_angle, l.spot_angle);
    }
    assert!(mirrored(&l, l.location, [0.0, 0.0, 1.0], d).is_none());
}

/// The mirror law for the document's light about `n` at `p`, seen along `d`.
#[track_caller]
fn shines(l: &Light, p: P3, n: P3, d: P3, far: f64) {
    let to = unit(sub(l.location, p));
    let want = [0, 1, 2].map(|i| d[i] - 2.0 * dot(n, d) * n[i]);
    near(to, want, 1e-9);
    assert!((len(sub(l.location, p)) - far).abs() < 1e-9);
}
/// Where the ray through world point `q` in pane `k` starts, and its direction.
fn sight(a: &App, k: usize, q: P3) -> (P3, P3) {
    let c = &a.scene.views[k].camera;
    let (x, y) = snap::project(c, q).unwrap();
    c.ray(x, y)
}
fn on_plane(o: P3, d: P3, z: f64) -> P3 {
    let t = (z - o[2]) / d[2];
    [0, 1, 2].map(|i| o[i] + t * d[i])
}

#[test]
fn a_click_on_a_surface_moves_each_kind_of_light() {
    for (make, turns) in [
        ("PointLight\n3,1,5\n", false),
        ("Spotlight\n1,2,0\n2\n6,-4,8\n", true),
        ("DirectionalLight\n0,0,0\n4,0,6\n", true),
    ] {
        let mut a = views();
        typed(&mut a, make);
        typed(&mut a, "Plane\n-5,-5,0\n5,5,0\n");
        let (k, old) = (perspective(&a), light(&a));
        a.scene.active = k;
        let before = all_cameras(&a);
        let undo = doc(&a).undo_count();
        typed(&mut a, "EditLightByHighlight\n");
        assert_eq!(a.prompt(), "Select a light");
        let p = on_widget(&a, 0);
        click(&mut a, k, p);
        assert_eq!(a.prompt(), "Point on a face for the highlight");
        let (o, d) = sight(&a, k, [-3.0, 1.5, 0.0]);
        click(&mut a, k, [-3.0, 1.5, 0.0]);
        assert_eq!(last(&a), "EditLightByHighlight: the light moved");
        let new = light(&a);
        let p = on_plane(o, d, 0.0);
        near(p, [-3.0, 1.5, 0.0], 1e-9);
        shines(&new, p, [0.0, 0.0, 1.0], d, len(sub(old.location, p)));
        if turns {
            near(unit(new.direction), unit(sub(p, new.location)), 1e-9);
            assert!((len(new.direction) - len(old.direction)).abs() < 1e-9);
        } else {
            assert_eq!(new.direction, old.direction);
        }
        // (The angle of a light without a cone means nothing.)
        let kept = |l: &Light| {
            let angle = (l.style == LIGHT_SPOT).then_some(l.spot_angle);
            (l.style, l.on, angle, l.color, l.intensity, l.name.clone())
        };
        assert_eq!(kept(&new), kept(&old));
        assert_eq!(all_cameras(&a), before);
        assert_eq!(doc(&a).undo_count(), undo + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(light(&a), old);
    }
}

/// In a parallel view the eye is far away: a flat face mirrors straight back.
#[test]
fn in_a_parallel_view_the_light_stands_over_the_point() {
    let mut a = views();
    typed(&mut a, "PointLight\n3,0,4\nPlane\n-5,-5,0\n5,5,0\n");
    a.scene.active = TOP;
    a.scene.selected = vec![0];
    typed(&mut a, "EditLightByHighlight\n0,0,0\n");
    assert_eq!(last(&a), "EditLightByHighlight: the light moved");
    near(light(&a).location, [0.0, 0.0, 5.0], 1e-9);
}

/// The nearest face counts, whatever it is, and a clipping plane takes faces away.
#[test]
fn the_first_shown_face_mirrors() {
    let mut a = views();
    typed(&mut a, "PointLight\n3,0,20\n");
    typed(
        &mut a,
        "Plane\n-5,-5,0\n5,5,0\nMeshBox\nXCount=1\nYCount=1\nZCount=1\n-2,-2,2\n2,2,2\n1\n",
    );
    typed(&mut a, "ClippingPlane\n-9,-9,2.5\n9,9,2.5\n");
    let id = a.scene.doc.objects[0].id_string();
    a.scene.active = TOP;
    let at = |a: &mut App| {
        typed(a, &format!("EditLightByHighlight\n{id}\n"));
        click(a, TOP, [0.5, 0.25, 0.0]);
        assert_eq!(last(a), "EditLightByHighlight: the light moved");
        let l = light(a);
        typed(a, "Undo\n");
        near([l.location[0], l.location[1], 0.0], [0.5, 0.25, 0.0], 1e-9);
        // Straight above the point, at the light's distance to it.
        let far = |z: f64| len(sub([3.0, 0.0, 20.0], [0.5, 0.25, z])) + z;
        [0.0, 2.0, 3.0]
            .into_iter()
            .find(|z| (l.location[2] - far(*z)).abs() < 1e-9)
            .expect("one of the faces")
    };
    // The box's top (z = 3) is clipped away: its floor (z = 2) is the first shown.
    assert_eq!(at(&mut a), 2.0);
    // The clipping plane spares the mesh.
    let mesh = a.scene.doc.objects[2].id;
    a.scene.doc.clips[0].spares.push(mesh);
    assert_eq!(at(&mut a), 3.0);
    // The clipping plane below everything else: only the plane z = 0 is left.
    a.scene.doc.clips[0].spares.clear();
    a.scene.doc.clips[0].equation = [0.0, 0.0, 1.0, -1.0];
    assert_eq!(at(&mut a), 0.0);
    a.scene.doc.clips.clear();
    assert_eq!(at(&mut a), 3.0);
}

#[test]
fn highlight_refuses_by_name() {
    let mut a = views();
    typed(&mut a, "PointLight\n3,0,0\nPlane\n-5,-5,0\n5,5,0\n");
    typed(&mut a, "Line\n-7,-7,0\n-4,-7,0\n");
    a.scene.active = TOP;
    let (old, undo) = (light(&a), doc(&a).undo_count());
    typed(&mut a, "EditLightByHighlight\n");
    for o in ["NewLight", "Type"] {
        typed(&mut a, &format!("{o}=Line\n"));
        assert!(last(&a).contains(&format!("{o} is not implemented yet")));
    }
    click(&mut a, TOP, [-5.5, -7.0, 0.0]);
    assert!(last(&a).contains("is not a light"), "{}", last(&a));
    let p = on_widget(&a, 0);
    click(&mut a, TOP, p);
    click(&mut a, TOP, [-5.5, -7.0, 0.0]);
    assert!(last(&a).contains("no face there"), "{}", last(&a));
    typed(&mut a, "1,1,2\n");
    assert!(last(&a).contains("sees no face at that point"));
    typed(&mut a, "3,0,0\n");
    assert!(last(&a).contains("no distance to keep"), "{}", last(&a));
    assert!(a.shapec.is_some(), "another point can be picked");
    typed(&mut a, "\n");
    assert_eq!(last(&a), "EditLightByHighlight cancelled");
    assert_eq!((light(&a), doc(&a).undo_count()), (old, undo));
}

/// A block in front of everything says so instead of mirroring what is behind it.
#[test]
fn a_block_is_refused_by_name() {
    let mut a = views();
    typed(&mut a, "PointLight\n3,0,9\nPlane\n-5,-5,0\n5,5,0\n");
    typed(
        &mut a,
        "MeshBox\nXCount=1\nYCount=1\nZCount=1\n-2,-2,2\n2,2,2\n1\n",
    );
    a.scene.active = TOP;
    let member = hd::Id(a.scene.doc.objects[2].id);
    let h = a.history.authority.as_mut().unwrap();
    h.step("Block", |t| t.create_block("B", [0.0; 3], &[member]))
        .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    let blocks = a.scene.doc.objects.iter();
    let blocks = blocks.filter(|o| matches!(o.geometry, Geometry::Instance(_)));
    assert_eq!(blocks.count(), 1, "{:?}", a.hud.cmd.transcript());
    let old = light(&a);
    let id = doc(&a).lights()[0].0;
    let k = a.scene.doc.objects.iter().position(|o| o.id == id.0);
    a.scene.selected = vec![k.unwrap() as u32];
    typed(&mut a, "EditLightByHighlight\n");
    click(&mut a, TOP, [0.5, 0.5, 0.0]);
    assert!(
        last(&a).contains("a block is not implemented yet"),
        "{}",
        last(&a)
    );
    assert_eq!(light(&a), old);
    // Beside the block the plane answers.
    click(&mut a, TOP, [4.0, 4.0, 0.0]);
    assert_eq!(last(&a), "EditLightByHighlight: the light moved");
}

/// On an exact sphere the point and the normal are the sphere's, not the drawn facets'.
#[cfg(feature = "exact")]
#[test]
fn an_exact_solid_mirrors_with_its_own_normal() {
    let mut a = views();
    typed(&mut a, "PointLight\n9,-3,6\nSphere\n0,0,0\n2\n");
    let k = perspective(&a);
    a.scene.active = k;
    a.scene.selected = vec![0];
    let eye = a.scene.views[k].camera.eye();
    // A point of the sphere on the eye's side, off its middle.
    let p = unit([eye[0], eye[1] + 0.4 * len(eye), eye[2]]).map(|c| 2.0 * c);
    let (o, d) = sight(&a, k, p);
    typed(&mut a, "EditLightByHighlight\n");
    click(&mut a, k, p);
    assert_eq!(last(&a), "EditLightByHighlight: the light moved");
    // The first meeting of the ray with |q| = 2.
    let b = dot(o, d);
    let t = -b - (b * b - dot(o, o) + 4.0).sqrt();
    let q = [0, 1, 2].map(|i| o[i] + t * d[i]);
    near(q, p, 1e-9);
    let l = light(&a);
    shines(&l, q, unit(q), d, len(sub([9.0, -3.0, 6.0], q)));
}

/// Both are on the menu, enabled, and the menu runs them.
#[test]
fn both_are_on_the_lights_menu() {
    use narwhal_host_chrome::content::MenuRow;
    fn state(rows: &[MenuRow], want: &str) -> Option<bool> {
        rows.iter().find_map(|r| match r {
            MenuRow::Item {
                command: Some(c),
                enabled,
                ..
            } if c == want => Some(*enabled),
            MenuRow::Submenu { rows, .. } => state(rows, want),
            _ => None,
        })
    }
    let mut a = views();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let tools = &menus.iter().find(|(n, _)| n == "Tools").unwrap().1;
    for (c, prompt) in [
        ("editlightbylooking", "Select a spotlight"),
        ("editlightbyhighlight", "Select a light"),
    ] {
        assert_eq!(state(tools, c), Some(true), "{c}");
        a.run_chrome_command(c);
        assert_eq!(a.prompt(), prompt);
        esc(&mut a);
    }
}
